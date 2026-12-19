//! Terminal UI drawn with plain ANSI escapes: no TUI framework, one write() per
//! frame, and nothing at all is redrawn when the numbers haven't changed.

use crate::daemon;
use crate::engine::{Engine, View};
use crate::sys;
use std::io::Write;
use std::sync::OnceLock;

static ORIG: OnceLock<libc::termios> = OnceLock::new();

fn restore_terminal() {
    let mut out = std::io::stdout().lock();
    let _ = out.write_all(b"\x1b[0m\x1b[?25h\x1b[?1049l");
    let _ = out.flush();
    if let Some(t) = ORIG.get() {
        unsafe {
            libc::tcsetattr(0, libc::TCSANOW, t);
        }
    }
}

struct Term;

impl Term {
    fn enter() -> Option<Term> {
        unsafe {
            if libc::isatty(0) == 0 || libc::isatty(1) == 0 {
                return None;
            }
            let mut t: libc::termios = std::mem::zeroed();
            if libc::tcgetattr(0, &mut t) != 0 {
                return None;
            }
            let _ = ORIG.set(t);
            let mut raw = t;
            raw.c_lflag &= !(libc::ICANON | libc::ECHO);
            raw.c_cc[libc::VMIN] = 0;
            raw.c_cc[libc::VTIME] = 0;
            libc::tcsetattr(0, libc::TCSANOW, &raw);
        }
        let prev = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            restore_terminal();
            prev(info);
        }));
        let mut out = std::io::stdout().lock();
        let _ = out.write_all(b"\x1b[?1049h\x1b[?25l\x1b[2J");
        let _ = out.flush();
        Some(Term)
    }
}

impl Drop for Term {
    fn drop(&mut self) {
        restore_terminal();
    }
}

fn term_size() -> (usize, usize) {
    unsafe {
        let mut ws: libc::winsize = std::mem::zeroed();
        if libc::ioctl(1, libc::TIOCGWINSZ, &mut ws) == 0 && ws.ws_col > 0 {
            return (ws.ws_col as usize, ws.ws_row as usize);
        }
    }
    (80, 24)
}

enum Source {
    Remote,
    Local(Box<Engine>),
}

pub fn run() -> i32 {
    // Attach to a running daemon if there is one; otherwise measure here.
    let mut src = if daemon::request("GET").is_some_and(|(r, _)| r.starts_with("v=1")) {
        Source::Remote
    } else {
        let paths = sys::paths();
        match daemon::lock_state(&paths.state_dir) {
            Some(lock) => {
                std::mem::forget(lock); // held until exit
                let mut e = Engine::new(paths, 1.0);
                e.auto_rate_if_needed();
                Source::Local(Box::new(e))
            }
            None => {
                eprintln!("wattlite: another wattlite owns {} but isn't answering", paths.state_dir.display());
                return 1;
            }
        }
    };
    let Some(_term) = Term::enter() else {
        eprintln!("wattlite: the UI needs a terminal; use `wattlite status` or `wattlite daemon` instead");
        return 1;
    };
    sys::relax_timers();
    daemon::install_signals(&[libc::SIGINT, libc::SIGTERM, libc::SIGHUP, libc::SIGWINCH]);
    let color = std::env::var_os("NO_COLOR").is_none();
    let mut last_rows: Vec<String> = Vec::new();
    let mut view = View::default();
    let mut next = sys::mono();
    let mut lost = false;
    loop {
        let now = sys::mono();
        if now >= next {
            match &mut src {
                Source::Remote => match daemon::request("GET") {
                    Some((t, _)) => {
                        view = View::from_text(&t);
                        lost = false;
                    }
                    None => lost = true,
                },
                Source::Local(e) => {
                    e.tick();
                    if e.plug_due_in().is_some_and(|d| d <= 0.0) {
                        e.plug_tick();
                    }
                    view = e.view("local");
                }
            }
            let step = match &src {
                Source::Remote => 1.0,
                Source::Local(e) => e.interval,
            };
            next = now + step;
            let (w, h) = term_size();
            let rows = render_rows(&view, w, h, color, lost);
            let mut buf = String::new();
            for (i, r) in rows.iter().enumerate() {
                if last_rows.get(i) != Some(r) {
                    buf.push_str(r);
                }
            }
            if !buf.is_empty() {
                let mut out = std::io::stdout().lock();
                let _ = out.write_all(buf.as_bytes());
                let _ = out.flush();
            }
            last_rows = rows;
        }
        let mut pfd = libc::pollfd { fd: 0, events: libc::POLLIN, revents: 0 };
        let ms = ((next - sys::mono()).max(0.0) * 1000.0).ceil() as i32;
        let r = unsafe { libc::poll(&mut pfd, 1, ms) };
        match daemon::take_signal() {
            libc::SIGINT | libc::SIGTERM | libc::SIGHUP => break,
            libc::SIGWINCH => {
                last_rows.clear();
                let mut out = std::io::stdout().lock();
                let _ = out.write_all(b"\x1b[2J");
                next = sys::mono(); // redraw now
            }
            _ => {}
        }
        if r > 0 {
            let mut buf = [0u8; 16];
            let n = unsafe { libc::read(0, buf.as_mut_ptr() as *mut libc::c_void, buf.len()) };
            if n > 0 && buf[..n as usize].iter().any(|&b| matches!(b, b'q' | b'Q' | 3 | 4) || (b == 0x1b && n == 1)) {
                break;
            }
        }
    }
    if let Source::Local(mut e) = src {
        e.save();
    }
    0
}

// ---------- drawing ----------

const FONT: [[u8; 5]; 10] = [
    [0b111, 0b101, 0b101, 0b101, 0b111],
    [0b010, 0b110, 0b010, 0b010, 0b111],
    [0b111, 0b001, 0b111, 0b100, 0b111],
    [0b111, 0b001, 0b011, 0b001, 0b111],
    [0b101, 0b101, 0b111, 0b001, 0b001],
    [0b111, 0b100, 0b111, 0b001, 0b111],
    [0b111, 0b100, 0b111, 0b101, 0b111],
    [0b111, 0b001, 0b010, 0b010, 0b010],
    [0b111, 0b101, 0b111, 0b101, 0b111],
    [0b111, 0b101, 0b111, 0b001, 0b111],
];

struct Pal {
    on: bool,
}

impl Pal {
    fn rgb(&self, r: u8, g: u8, b: u8) -> String {
        if self.on { format!("\x1b[38;2;{r};{g};{b}m") } else { String::new() }
    }
    fn reset(&self) -> &'static str {
        if self.on { "\x1b[0m" } else { "" }
    }
    fn bold(&self) -> &'static str {
        if self.on { "\x1b[1m" } else { "" }
    }
    fn frame(&self) -> String {
        self.rgb(110, 95, 200)
    }
    fn dim(&self) -> String {
        self.rgb(115, 115, 140)
    }
    fn text(&self) -> String {
        self.rgb(220, 222, 240)
    }
    fn warn(&self) -> String {
        self.rgb(255, 185, 90)
    }
}

fn width(s: &str) -> usize {
    // ANSI escapes take no space; everything we print is one column per char.
    let mut w = 0;
    let mut esc = false;
    for c in s.chars() {
        if esc {
            if c.is_ascii_alphabetic() {
                esc = false;
            }
        } else if c == '\x1b' {
            esc = true;
        } else {
            w += 1;
        }
    }
    w
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut t: String = s.chars().take(max.saturating_sub(1)).collect();
    t.push('…');
    t
}

fn money(cur: &str, v: f64) -> String {
    if v < 10.0 { format!("{cur}{v:.2}") } else { format!("{cur}{v:.1}") }
}

fn bar(frac: f64, cells: usize) -> (String, String) {
    const PART: [char; 8] = [' ', '▏', '▎', '▍', '▌', '▋', '▊', '▉'];
    let eighths = (frac.clamp(0.0, 1.0) * cells as f64 * 8.0).round() as usize;
    let full = eighths / 8;
    let mut fill: String = "█".repeat(full);
    let mut used = full;
    if full < cells && eighths % 8 != 0 {
        fill.push(PART[eighths % 8]);
        used += 1;
    }
    (fill, "─".repeat(cells - used))
}

fn spark(hist: &[f32], cells: usize, rows: usize) -> (Vec<String>, f32) {
    const LV: [char; 9] = [' ', '▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
    let take = &hist[hist.len().saturating_sub(cells)..];
    let max = take.iter().cloned().fold(50.0f32, f32::max);
    let mut lines = vec![String::new(); rows];
    for _ in take.len()..cells {
        for l in lines.iter_mut() {
            l.push(' ');
        }
    }
    for &v in take {
        let level = ((v / max) * (rows * 8) as f32).round() as usize;
        for (r, l) in lines.iter_mut().enumerate() {
            let floor = (rows - 1 - r) * 8;
            l.push(LV[level.saturating_sub(floor).min(8)]);
        }
    }
    (lines, max)
}

#[cfg(test)]
pub fn render(v: &View, cols: usize, rows: usize, color: bool, lost: bool) -> String {
    let mut out = String::from("\x1b[H");
    for r in render_rows(v, cols, rows, color, lost) {
        out.push_str(&r);
    }
    out
}

/// The frame as separate rows, each starting with its own cursor move, so the
/// loop can send only the rows that changed.
pub fn render_rows(v: &View, cols: usize, rows: usize, color: bool, lost: bool) -> Vec<String> {
    let p = Pal { on: color };
    let mut out = String::with_capacity(256);
    if cols < 60 || rows < 22 {
        // Too small for the panel: one tidy line.
        let cost = v.rate.map(|_| format!("  today {}", money(&v.currency, v.today_cost))).unwrap_or_default();
        let line = format!("{}{:.0} W{}  {:.2} kWh today{}", p.bold(), v.wall, p.reset(), v.today_kwh, cost);
        out.push_str("\x1b[1;1H");
        out.push_str(&line);
        out.push_str("\x1b[K\x1b[J");
        return vec![out];
    }
    let w = cols.min(80);
    let iw = w - 2;
    let x0 = (cols - w) / 2 + 1;
    let y0 = if rows > 24 { (rows - 23) / 2 + 1 } else { 1 };
    let mut lines: Vec<String> = Vec::with_capacity(23);
    let f = p.frame();
    let edge = |s: String| -> String {
        let pad = iw.saturating_sub(width(&s));
        format!("{f}│{}{s}{}{f}│{}", p.reset(), " ".repeat(pad), p.reset())
    };

    // Title bar
    let lt = sys::local(sys::now_epoch());
    let title = format!(" {}◆ WattLite{}{f} ", p.rgb(150, 130, 255), f);
    let clock = format!(" {:02}:{:02}:{:02} ", lt.hour, lt.min, lt.sec);
    let fill = iw.saturating_sub(width(&title) + width(&clock) + 1);
    lines.push(format!("{f}╭─{title}{}{}{clock}{f}╮{}", "─".repeat(fill), p.dim(), p.reset()));
    lines.push(edge(String::new()));

    // Big number with a blue-to-violet gradient
    let digits = format!("{:.0}", v.wall.max(0.0));
    let grad = [(90, 170, 255), (110, 150, 255), (135, 130, 255), (160, 115, 250), (185, 100, 240)];
    let side = [
        format!("{}{}watts at the wall{}", p.text(), p.bold(), p.reset()),
        format!("{}{}", p.dim(), truncate(&v.accuracy, iw.saturating_sub(digits.len() * 7 + 8))),
        String::new(),
        format!("{}{}", p.dim(), match v.source.as_str() {
            "plug" => "source: smart plug",
            "psu" => "source: PSU sensor + curve",
            _ => "source: sensors + model",
        }),
        if lost { format!("{}daemon not answering", p.warn()) } else { String::new() },
    ];
    for (r, (cr, cg, cb)) in grad.iter().enumerate() {
        let mut s = String::from("   ");
        s.push_str(&p.rgb(*cr, *cg, *cb));
        for ch in digits.chars() {
            let bits = FONT[(ch as u8 - b'0') as usize % 10][r];
            for b in (0..3).rev() {
                s.push_str(if bits >> b & 1 == 1 { "██" } else { "  " });
            }
            s.push(' ');
        }
        s.push_str(p.reset());
        s.push_str("   ");
        s.push_str(&side[r]);
        lines.push(edge(s));
    }
    lines.push(edge(String::new()));

    // Breakdown bars
    let parts = [
        ("CPU", v.cpu, (80, 180, 255), v.have_cpu),
        ("GPU", v.gpu, (170, 115, 255), v.have_gpu),
        ("Other", v.other, (80, 215, 180), true),
        ("PSU loss", v.loss, (255, 180, 90), true),
    ];
    let cells = iw.saturating_sub(26);
    let total = v.wall.max(1.0);
    for (name, watts, (r, g, b), ok) in parts {
        let (fill, rest) = bar(watts / total, cells);
        let val = if ok { format!("{watts:6.1} W") } else { "   n/a  ".to_string() };
        lines.push(edge(format!(
            "  {}{name:<9}{}{fill}{}{rest} {}{val}",
            p.text(),
            p.rgb(r, g, b),
            p.dim(),
            p.text()
        )));
    }
    lines.push(edge(String::new()));

    // Sparkline of recent wall watts
    let sw = iw.saturating_sub(6);
    let (sp, max) = spark(&v.hist, sw, 2);
    let secs = (sw as f64 * v.interval.max(0.5)).round();
    lines.push(edge(format!("  {}last {}{}peak {:.0} W", p.dim(), if secs >= 120.0 { format!("{:.0} min", secs / 60.0) } else { format!("{secs:.0} s") }, " ".repeat(sw.saturating_sub(20)), max)));
    for s in sp {
        lines.push(edge(format!("  {}{s}", p.rgb(140, 120, 255))));
    }

    // Totals
    lines.push(format!("{f}├{}┤{}", "─".repeat(iw), p.reset()));
    let cost = |c: f64| if v.rate.is_some() { money(&v.currency, c) } else { "—".into() };
    lines.push(edge(format!(
        "  {}Today  {}{}{:8.3} kWh   {:>8}{}    peak {:.0} W",
        p.dim(), p.text(), p.bold(), v.today_kwh, cost(v.today_cost), p.reset(), v.today_peak
    )));
    let pace = match (v.rate, v.projected) {
        (Some(_), Some(pr)) => format!("{}on pace for {}", p.dim(), money(&v.currency, pr)),
        _ => String::new(),
    };
    lines.push(edge(format!(
        "  {}Month  {}{}{:8.3} kWh   {:>8}{}    {pace}",
        p.dim(), p.text(), p.bold(), v.month_kwh, cost(v.month_cost), p.reset()
    )));
    let price = match v.rate {
        Some(r) => {
            let amount = format!("{}{:.4}/kWh", v.currency, r);
            let room = iw.saturating_sub(9 + amount.chars().count() + 3);
            format!("{}{amount}  {}{}", p.text(), p.dim(), truncate(&v.rate_note, room))
        }
        None => format!("{}not set: sudo wattlite rate set <price per kWh>", p.warn()),
    };
    lines.push(edge(format!("  {}Price  {price}", p.dim())));
    let warn = v.warnings.first().map(|w| truncate(w, iw - 4)).unwrap_or_default();
    lines.push(edge(format!("  {}{warn}", p.warn())));

    // Footer
    let left = format!(" {}q{}{f} quit ", p.text(), p.dim());
    let right = format!(
        " {} · every {} s · {:.2}% CPU · {:.1} MB ",
        v.mode,
        v.interval,
        v.self_cpu_pct,
        v.self_rss_kb as f64 / 1024.0
    );
    let fill = iw.saturating_sub(width(&left) + width(&right) + 1);
    lines.push(format!("{f}╰─{}{left}{f}{}{}{right}{f}╯{}", p.dim(), "─".repeat(fill), p.dim(), p.reset()));

    lines
        .iter()
        .enumerate()
        .map(|(i, l)| format!("\x1b[{};{}H{}{}", y0 + i, x0, l, p.reset()))
        .collect()
}

/// One-line text for `wattlite status` and bars like waybar.
pub fn status_line(v: &View) -> String {
    let mut s = format!("{:.0} W  today {:.2} kWh", v.wall, v.today_kwh);
    if v.rate.is_some() {
        s.push_str(&format!(" {}  month {:.1} kWh {}", money(&v.currency, v.today_cost), v.month_kwh, money(&v.currency, v.month_cost)));
        if let Some(pr) = v.projected {
            s.push_str(&format!(" (on pace for {})", money(&v.currency, pr)));
        }
    } else {
        s.push_str(&format!("  month {:.1} kWh", v.month_kwh));
    }
    s
}

pub fn status_json(v: &View) -> String {
    let o = |x: Option<f64>| x.map(|x| format!("{x:.4}")).unwrap_or_else(|| "null".into());
    format!(
        "{{\"watts\":{:.1},\"cpu_watts\":{:.1},\"gpu_watts\":{:.1},\"other_watts\":{:.1},\"psu_loss_watts\":{:.1},\"source\":\"{}\",\"today_kwh\":{:.4},\"today_cost\":{:.4},\"month_kwh\":{:.4},\"month_cost\":{:.4},\"month_projected_cost\":{},\"rate\":{},\"currency\":\"{}\",\"text\":\"{:.0} W\",\"tooltip\":\"{}\"}}",
        v.wall, v.cpu, v.gpu, v.other, v.loss, v.source, v.today_kwh, v.today_cost, v.month_kwh, v.month_cost,
        o(v.projected), o(v.rate), v.currency.replace('"', ""), v.wall, status_line(v).replace('"', "")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bars_and_sparks_fit() {
        for frac in [0.0, 0.01, 0.5, 0.999, 1.0, 2.0] {
            let (a, b) = bar(frac, 30);
            assert_eq!(a.chars().count() + b.chars().count(), 30, "{frac}");
        }
        let (l, _) = spark(&[10.0, 400.0, 200.0], 20, 2);
        assert!(l.iter().all(|s| s.chars().count() == 20));
    }

    #[test]
    fn frame_lines_have_equal_width() {
        let v = View {
            wall: 1234.0,
            cpu: 120.0,
            gpu: 300.0,
            other: 40.0,
            loss: 50.0,
            have_cpu: true,
            have_gpu: true,
            rate: Some(0.1474),
            currency: "$".into(),
            rate_note: "auto: Florida, EIA Electric Power Monthly Table 5.6.A, Sep 2026".into(),
            accuracy: "about ±15-25% (not calibrated)".into(),
            projected: Some(12.3),
            interval: 2.0,
            mode: "daemon".into(),
            hist: (0..400).map(|i| (i % 50) as f32 * 8.0).collect(),
            warnings: vec!["something long ".repeat(10)],
            ..View::default()
        };
        for color in [true, false] {
            let f = render(&v, 100, 30, color, false);
            // Rebuild each positioned line (they all start at column 11) and
            // measure it without escape codes: every one must be 80 wide.
            let mut lines: Vec<String> = Vec::new();
            for seg in f.split("\x1b[").skip(1) {
                if let Some((pos, rest)) = seg.split_once('H') {
                    if pos.ends_with(";11") && pos[..pos.len() - 3].chars().all(|c| c.is_ascii_digit()) {
                        lines.push(rest.to_string());
                        continue;
                    }
                }
                if let Some(l) = lines.last_mut() {
                    l.push_str("\x1b[");
                    l.push_str(seg);
                }
            }
            assert_eq!(lines.len(), 22);
            for l in &lines {
                assert_eq!(width(l), 80, "{l:?}");
            }
        }
    }
}

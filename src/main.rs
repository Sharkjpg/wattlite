mod config;
mod daemon;
mod engine;
mod geo;
mod http;
mod model;
mod sensors;
mod store;
mod sys;
mod tui;

use engine::{Engine, View};
use std::process::exit;

const HELP: &str = "\
wattlite: how much power your Linux PC draws, in watts, kWh and money.

USAGE
  wattlite [--ascii]           terminal UI (attaches to the service if it runs);
                               --ascii for fonts without box/block characters
  wattlite daemon [--quiet]    headless: measure, keep daily/monthly totals, serve clients
  wattlite status [--json]     one line (or JSON for waybar/polybar) from the service
  wattlite sensors             what was found, what can't be read, current readings
  wattlite history             daily totals so far
  wattlite rate                show the electricity price
  wattlite rate set <price> [symbol]   e.g. `wattlite rate set 0.1474 $`
  wattlite rate detect         look the price up again from your IP location
  wattlite calibrate add <watts>       tell it what a wall meter reads right now
  wattlite calibrate show | reset
  wattlite --version

Changing settings of the system service needs sudo. Config: /etc/wattlite/wattlite.conf
for the service, ~/.config/wattlite/wattlite.conf otherwise.
";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let a: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
    let code = match a.as_slice() {
        [] | ["tui"] | ["ui"] => tui::run(false),
        ["--ascii"] | ["tui", "--ascii"] => tui::run(true),
        ["daemon", rest @ ..] => daemon::run(sys::paths(), rest.contains(&"--quiet") || rest.contains(&"-q")),
        ["status", rest @ ..] => status(rest.contains(&"--json")),
        ["sensors"] => sensors_cmd(),
        ["history"] => history(),
        ["rate"] | ["rate", "show"] => rate_show(),
        ["rate", "set", price, rest @ ..] => change(&format!("RATE SET {price} {}", rest.first().unwrap_or(&"")), |e| {
            let p: f64 = price.parse().map_err(|_| format!("'{price}' is not a number"))?;
            e.set_rate(p, rest.first().copied())
        }),
        ["rate", "detect"] => change("RATE DETECT", |e| e.detect_rate()),
        ["calibrate", "add", w] | ["cal", "add", w] => change(&format!("CAL ADD {w}"), |e| {
            let watts: f64 = w.parse().map_err(|_| format!("'{w}' is not a number"))?;
            eprintln!("No service running: measuring here for 10 seconds, keep the load steady...");
            let until = sys::mono() + 10.0;
            while sys::mono() < until {
                std::thread::sleep(std::time::Duration::from_secs(1));
                e.tick();
            }
            e.calibrate_add(watts)
        }),
        ["calibrate", "reset"] | ["cal", "reset"] => change("CAL RESET", |e| e.calibrate_reset()),
        ["calibrate", "show"] | ["cal", "show"] | ["calibrate"] => cal_show(),
        ["-V"] | ["--version"] | ["version"] => {
            println!("wattlite {}", env!("CARGO_PKG_VERSION"));
            0
        }
        ["-h"] | ["--help"] | ["help"] => {
            print!("{HELP}");
            0
        }
        _ => {
            eprint!("{HELP}");
            2
        }
    };
    exit(code);
}

/// Send a change to the running service, or apply it to this user's own config.
fn change(cmd: &str, local: impl FnOnce(&mut Engine) -> Result<String, String>) -> i32 {
    if let Some((reply, path)) = daemon::request(cmd) {
        return match reply.trim_end().split_once('=') {
            Some(("ok", m)) => {
                println!("{m}");
                0
            }
            Some(("err", m)) => {
                eprintln!("wattlite ({}): {m}", path.display());
                1
            }
            _ => {
                eprintln!("wattlite: unexpected reply: {reply}");
                1
            }
        };
    }
    let paths = sys::paths();
    let mut e = Engine::new(paths, 1.0);
    match local(&mut e) {
        Ok(m) => {
            println!("{m}");
            println!("(saved to {}; no service was running)", e.cfg.path.display());
            0
        }
        Err(m) => {
            eprintln!("wattlite: {m}");
            1
        }
    }
}

fn fetch_or_measure() -> (View, bool) {
    if let Some((t, _)) = daemon::request("GET") {
        if t.starts_with("v=1") {
            return (View::from_text(&t), true);
        }
    }
    let mut e = Engine::new(sys::paths(), 1.0);
    std::thread::sleep(std::time::Duration::from_millis(1000));
    e.tick();
    (e.view("one-off"), false)
}

fn status(json: bool) -> i32 {
    let (v, live) = fetch_or_measure();
    if json {
        println!("{}", tui::status_json(&v));
    } else {
        println!("{}", tui::status_line(&v));
        if !live {
            eprintln!("(one-off reading: the service isn't running, so totals aren't being kept)");
        }
    }
    0
}

fn rate_show() -> i32 {
    let (v, live) = if let Some((t, _)) = daemon::request("GET") { (View::from_text(&t), true) } else {
        let e = Engine::new(sys::paths(), 1.0);
        (e.view("local"), false)
    };
    match v.rate {
        Some(r) => println!("{}{r}/kWh ({})", v.currency, v.rate_note),
        None => println!("No price set yet. `wattlite rate detect` looks it up from your IP, or `wattlite rate set <price>`."),
    }
    if !live {
        println!("(from {}; no service running)", sys::paths().config.display());
    }
    0
}

fn sensors_cmd() -> i32 {
    let root = sensors::sysfs_root();
    let mut s = sensors::Sensors::discover(&root);
    let cfg = config::Config::load(&sys::paths().config);
    let m = engine::build_model(&cfg);
    s.sample(0.0);
    let t0 = sys::mono();
    std::thread::sleep(std::time::Duration::from_millis(1000));
    let dt = sys::mono() - t0;
    let e = s.sample(dt);
    println!("Sensors found under {}:", root.display());
    if s.sources.is_empty() {
        println!("  (none readable)");
    }
    for src in &s.sources {
        println!("  {:<22} {:?}  {}", src.label, src.group, src.path.display());
    }
    for p in &s.problems {
        println!("  ! {}", p.what);
    }
    println!();
    println!("Over the last second: CPU {:.1} W, GPU {:.1} W{}", e.cpu / dt, e.gpu / dt, if s.has(sensors::Group::PsuDc) { format!(", PSU DC {:.1} W", e.psu_dc / dt) } else { String::new() });
    println!("Parts with no sensor: {:.0} W ({})", m.other, m.other_why);
    println!("PSU curve: {:.0} W {}{} -> {:.1}% efficient at 150 W, {:.1}% at 400 W", m.psu.watts, m.psu.tier, if m.psu_is_default { " (default)" } else { "" }, m.psu.efficiency(150.0) * 100.0, m.psu.efficiency(400.0) * 100.0);
    let b = m.wall(e.cpu / dt, e.gpu / dt, s.has(sensors::Group::PsuDc).then(|| e.psu_dc / dt));
    println!("Estimated wall power now: {:.0} W", b.wall);
    if !s.has(sensors::Group::Cpu) {
        println!("\nCPU power can't be read as this user. Run `sudo wattlite sensors`, or install the service.");
    }
    0
}

fn history() -> i32 {
    let p = sys::paths();
    let candidates = [std::path::PathBuf::from("/var/lib/wattlite/history.csv"), p.state_dir.join("history.csv")];
    for c in candidates {
        if let Ok(t) = std::fs::read_to_string(&c) {
            print!("{t}");
            return 0;
        }
    }
    println!("No finished days yet. Each day is added after midnight.");
    0
}

fn cal_show() -> i32 {
    let (v, _) = fetch_or_measure();
    println!("Accuracy now: {}", v.accuracy);
    let cal = model::Calibration::parse(&v.cal_bins);
    if cal.is_calibrated() {
        println!("wall = {:.1} + {:.3} x model   (fit error {:.1}%)", cal.a, cal.b, cal.rms_pct);
        println!("  model W   wall W   readings");
        for b in &cal.bins {
            println!("  {:7.0}  {:7.0}   {:.0}", b.model, b.real, b.n);
        }
        if cal.bins.len() < 2 || cal.bins.last().unwrap().model - cal.bins[0].model < 40.0 {
            println!("Only an offset so far: add a reading at a clearly different load (idle vs gaming) to fit the slope too.");
        }
    } else {
        println!("Not calibrated. Read a wall meter at idle and under load and run `sudo wattlite calibrate add <watts>` each time, or set up a Home Assistant plug in the config.");
    }
    0
}

//! The measuring loop shared by the daemon and the stand-alone TUI.

use crate::config::Config;
use crate::geo;
use crate::http;
use crate::model::{Breakdown, Calibration, Model, Psu};
use crate::sensors::{self, Group, Sensors};
use crate::store::{J_PER_KWH, Store};
use crate::sys::{self, Paths};
use std::collections::VecDeque;
use std::time::Duration;

pub const HISTORY: usize = 300;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlugMode {
    Off,
    Calibrate,
    Live,
}

struct Plug {
    url: String,
    token: String,
    mode: PlugMode,
    interval: f64,
    next: f64,
    last_ok: f64,
    watts: f64,
    error: Option<String>,
}

/// 30-second window of paired readings used for automatic calibration.
#[derive(Default)]
struct Window {
    start: f64,
    m: (f64, f64, f64), // n, sum, sum of squares (model raw wall)
    p: (f64, f64, f64), // same for the plug
}

fn push(acc: &mut (f64, f64, f64), v: f64) {
    acc.0 += 1.0;
    acc.1 += v;
    acc.2 += v * v;
}

fn mean_cv(acc: (f64, f64, f64)) -> (f64, f64) {
    let mean = acc.1 / acc.0;
    let var = (acc.2 / acc.0 - mean * mean).max(0.0);
    (mean, var.sqrt() / mean.max(1e-9))
}

pub struct Engine {
    pub paths: Paths,
    pub cfg: Config,
    sensors: Sensors,
    pub model: Model,
    pub store: Store,
    pub interval: f64,
    rate: Option<f64>,
    currency: String,
    rate_note: String,
    plug: Option<Plug>,
    window: Window,
    last_mono: f64,
    last_boot: f64,
    last_save: f64,
    started: f64,
    cpu_at_start: f64,
    pub last: Breakdown,
    pub source: &'static str,
    pub hist: VecDeque<(f32, f32)>, // (wall, raw model wall)
    pub messages: Vec<String>,
    cfg_dirty: bool,
    last_cfg_save: f64,
}

impl Engine {
    pub fn new(paths: Paths, default_interval: f64) -> Engine {
        let cfg = Config::load(&paths.config);
        let root = sensors::sysfs_root();
        let sensors = Sensors::discover(&root);
        let store = Store::open(&paths.state_dir);
        let now = sys::mono();
        let mut e = Engine {
            interval: cfg.get_f64("interval").unwrap_or(default_interval).clamp(0.5, 60.0),
            model: build_model(&cfg),
            paths,
            cfg,
            sensors,
            store,
            rate: None,
            currency: "$".into(),
            rate_note: String::new(),
            plug: None,
            window: Window::default(),
            last_mono: now,
            last_boot: sys::boottime(),
            last_save: now,
            started: now,
            cpu_at_start: sys::self_usage().0,
            last: Breakdown::default(),
            source: "model",
            hist: VecDeque::with_capacity(HISTORY),
            messages: Vec::new(),
            cfg_dirty: false,
            last_cfg_save: now,
        };
        e.load_settings();
        e.sensors.sample(0.0); // prime counters
        e
    }

    /// (Re)read rate and plug settings from the config.
    fn load_settings(&mut self) {
        self.rate = self.cfg.get_f64("rate").filter(|r| *r >= 0.0);
        self.currency = self.cfg.get("currency").unwrap_or("$").to_string();
        self.rate_note = self.cfg.get("rate_source").unwrap_or("set by you").to_string();
        let mode = match self.cfg.get("plug_mode").unwrap_or("calibrate") {
            "off" => PlugMode::Off,
            "live" => PlugMode::Live,
            _ => PlugMode::Calibrate,
        };
        self.plug = match (self.cfg.get("ha_url"), self.cfg.get("ha_token"), self.cfg.get("ha_entity")) {
            (Some(u), Some(t), Some(ent)) if mode != PlugMode::Off => Some(Plug {
                url: format!("{}/api/states/{}", u.trim_end_matches('/'), ent),
                token: t.to_string(),
                mode,
                interval: self.cfg.get_f64("plug_interval").unwrap_or(10.0).clamp(2.0, 3600.0),
                next: 0.0,
                last_ok: f64::NEG_INFINITY,
                watts: 0.0,
                error: None,
            }),
            _ => None,
        };
    }

    pub fn reload(&mut self) {
        self.cfg = Config::load(&self.paths.config);
        self.model = build_model(&self.cfg);
        self.interval = self.cfg.get_f64("interval").unwrap_or(self.interval).clamp(0.5, 60.0);
        self.load_settings();
    }

    /// First start: look up the electricity price from the IP location once and
    /// save it. Later starts never repeat this; `wattlite rate detect` does.
    pub fn auto_rate_if_needed(&mut self) {
        if self.cfg.get("rate").is_some() || self.cfg.get("rate_detect") == Some("off") {
            return;
        }
        match self.detect_rate() {
            Ok(msg) => self.messages.push(msg),
            Err(e) => self.messages.push(format!("Couldn't set the electricity price automatically ({e}). It will try again next start, or run `wattlite rate set <price>`.")),
        }
    }

    pub fn detect_rate(&mut self) -> Result<String, String> {
        let d = geo::detect()?;
        self.cfg.set("rate", &format!("{:.4}", d.rate));
        self.cfg.set("currency", &d.currency);
        self.cfg.set("rate_source", &d.note);
        self.cfg.save().map_err(|e| format!("saving {}: {e}", self.cfg.path.display()))?;
        self.load_settings();
        Ok(format!("Electricity price set to {}{:.4}/kWh, the {} average residential price ({}).", d.currency, d.rate, d.place, geo::SOURCE))
    }

    pub fn set_rate(&mut self, rate: f64, currency: Option<&str>) -> Result<String, String> {
        if !(rate.is_finite() && rate >= 0.0 && rate < 100.0) {
            return Err("price must be a number like 0.15".into());
        }
        self.cfg.set("rate", &format!("{rate}"));
        if let Some(c) = currency {
            self.cfg.set("currency", c);
        }
        self.cfg.set("rate_source", "set by you");
        self.cfg.save().map_err(|e| e.to_string())?;
        self.load_settings();
        Ok(format!("Electricity price set to {}{rate}/kWh.", self.currency))
    }

    /// Mean model (uncalibrated) wall watts over the last `secs` seconds.
    pub fn recent_raw(&self, secs: f64) -> Option<f64> {
        let n = ((secs / self.interval).ceil() as usize).max(1).min(self.hist.len());
        if n == 0 {
            return None;
        }
        Some(self.hist.iter().rev().take(n).map(|x| x.1 as f64).sum::<f64>() / n as f64)
    }

    pub fn calibrate_add(&mut self, real: f64) -> Result<String, String> {
        let m = self.recent_raw(10.0).ok_or("no readings yet, try again in a few seconds")?;
        if !(real > 0.4 * m && real < 2.5 * m) {
            return Err(format!(
                "{real:.0} W is far from the {m:.0} W the sensors suggest right now. Check the meter measures only the PC and that the load was steady, then try again."
            ));
        }
        self.model.cal.add(m, real);
        self.model.cal.store(&mut self.cfg);
        self.cfg.save().map_err(|e| e.to_string())?;
        Ok(format!(
            "Added: model {m:.0} W vs wall {real:.0} W. Now wall = {:.1} + {:.3} x model, fit error {:.1}% over {} calibration point(s).",
            self.model.cal.a, self.model.cal.b, self.model.cal.rms_pct, self.model.cal.bins.len()
        ))
    }

    pub fn calibrate_reset(&mut self) -> Result<String, String> {
        self.model.cal = Calibration::identity();
        self.model.cal.store(&mut self.cfg);
        self.cfg.save().map_err(|e| e.to_string())?;
        Ok("Calibration cleared.".into())
    }

    /// One measurement. Call about every `interval` seconds.
    pub fn tick(&mut self) {
        let now = sys::mono();
        let boot = sys::boottime();
        let dt = now - self.last_mono;
        let slept = (boot - self.last_boot) - dt;
        self.last_mono = now;
        self.last_boot = boot;
        let epoch = sys::now_epoch();
        let lt = sys::local(epoch);
        let rolled = self.store.roll(&lt, epoch);

        if slept > 2.0 {
            // The PC was suspended. Counters may have reset; count the sleep at a
            // small standby draw and start over.
            let standby = self.cfg.get_f64("sleep_watts").unwrap_or(3.0);
            self.store.add(standby * slept, slept, self.rate, 0.0);
            self.sensors.reprime();
            return;
        }
        if dt <= 0.05 {
            return;
        }
        let e = self.sensors.sample(dt);
        let (cpu, gpu) = (e.cpu / dt, e.gpu / dt);
        if !(cpu < 1500.0 && gpu < 1500.0) {
            return; // counter reset or glitch; skip this interval
        }
        let psu = self.sensors.has(Group::PsuDc).then(|| e.psu_dc / dt);
        let mut b = self.model.wall(cpu, gpu, psu);
        self.source = if psu.is_some() { "psu" } else { "model" };
        if let Some(p) = &self.plug {
            if p.mode == PlugMode::Live && now - p.last_ok < 3.0 * p.interval + 5.0 {
                b.wall = p.watts;
                b.loss = (b.wall - b.cpu - b.gpu - b.other).max(0.0);
                self.source = "plug";
            }
        }
        self.last = b;
        self.store.add(b.wall * dt, dt, self.rate, b.wall);
        if self.hist.len() == HISTORY {
            self.hist.pop_front();
        }
        self.hist.push_back((b.wall as f32, b.raw_wall as f32));

        if self.plug.as_ref().is_some_and(|p| p.mode == PlugMode::Calibrate) {
            if self.window.m.0 == 0.0 && self.window.p.0 == 0.0 {
                self.window.start = now;
            }
            push(&mut self.window.m, b.raw_wall);
        }

        if rolled || now - self.last_save >= self.cfg.get_f64("save_interval").unwrap_or(300.0) {
            self.save();
        }
        if self.cfg_dirty && now - self.last_cfg_save >= 120.0 {
            let _ = self.cfg.save();
            self.cfg_dirty = false;
            self.last_cfg_save = now;
        }
    }

    /// Seconds until the plug wants polling again (None = no plug).
    pub fn plug_due_in(&self) -> Option<f64> {
        self.plug.as_ref().map(|p| p.next - sys::mono())
    }

    pub fn plug_tick(&mut self) {
        let now = sys::mono();
        let Some(p) = self.plug.as_mut() else { return };
        p.next = now + p.interval;
        let r = http::get(&p.url, &[("Authorization", &format!("Bearer {}", p.token))], Duration::from_secs(2)).and_then(|body| {
            let state = http::json_field(&body, "state").ok_or("no state in reply")?;
            let v: f64 = state.parse().map_err(|_| format!("plug state is '{state}'"))?;
            let unit = http::json_field(&body, "unit_of_measurement").unwrap_or_else(|| "W".into());
            Ok(if unit.eq_ignore_ascii_case("kW") { v * 1000.0 } else { v })
        });
        match r {
            Ok(w) => {
                p.watts = w;
                p.last_ok = now;
                p.error = None;
                if p.mode == PlugMode::Calibrate {
                    if self.window.m.0 == 0.0 && self.window.p.0 == 0.0 {
                        self.window.start = now;
                    }
                    push(&mut self.window.p, w);
                }
            }
            Err(e) => p.error = Some(e),
        }
        // Close a 30 s window: keep it only if the load was steady on both sides,
        // so lag between the plug and the sensors doesn't skew the fit.
        if now - self.window.start >= 30.0 {
            let w = std::mem::take(&mut self.window);
            if w.m.0 >= 3.0 && w.p.0 >= 2.0 {
                let (mm, mcv) = mean_cv(w.m);
                let (pm, pcv) = mean_cv(w.p);
                if mcv < 0.04 && pcv < 0.06 && pm > 5.0 {
                    self.model.cal.add(mm, pm);
                    self.model.cal.store(&mut self.cfg);
                    self.cfg_dirty = true;
                }
            }
        }
    }

    pub fn save(&mut self) {
        if let Err(e) = self.store.save() {
            self.messages.push(format!("Couldn't save totals: {e}"));
        }
        if self.cfg_dirty {
            let _ = self.cfg.save();
            self.cfg_dirty = false;
            self.last_cfg_save = sys::mono();
        }
        self.last_save = sys::mono();
    }

    pub fn view(&self, mode: &str) -> View {
        let epoch = sys::now_epoch();
        let lt = sys::local(epoch);
        let t = &self.store.t;
        let (cpu_s, rss) = sys::self_usage();
        let up = sys::mono() - self.started;
        let cal = &self.model.cal;
        let accuracy = match self.source {
            "plug" => "measured by your smart plug".to_string(),
            _ if cal.is_calibrated() => format!("calibrated, about {:.0}% error ({} point{})", cal.rms_pct.max(3.0), cal.bins.len(), if cal.bins.len() == 1 { "" } else { "s" }),
            "psu" => "PSU reading, about 8% error until calibrated".to_string(),
            _ => "not calibrated yet: may be 15-25% off".to_string(),
        };
        let mut warn: Vec<String> = self.sensors.problems.iter().map(|p| p.what.clone()).collect();
        if !self.sensors.has(Group::Cpu) && !self.sensors.has(Group::PsuDc) {
            warn.push("No CPU power sensor readable: CPU is missing from the total.".into());
        }
        if let Some(p) = &self.plug {
            if let Some(e) = &p.error {
                warn.push(format!("Plug: {e}"));
            }
        }
        warn.extend(self.messages.iter().cloned());
        View {
            wall: self.last.wall,
            cpu: self.last.cpu,
            gpu: self.last.gpu,
            other: self.last.other,
            loss: self.last.loss,
            source: self.source.to_string(),
            have_cpu: self.sensors.has(Group::Cpu),
            have_gpu: self.sensors.has(Group::Gpu),
            today_kwh: t.day_j / J_PER_KWH,
            today_cost: t.day_cost,
            today_peak: t.day_peak,
            month_kwh: t.month_j / J_PER_KWH,
            month_cost: t.month_cost,
            projected: self.store.projected_month_cost(epoch, &lt),
            rate: self.rate,
            currency: self.currency.clone(),
            rate_note: self.rate_note.clone(),
            accuracy,
            psu: format!("{:.0} W {}{}", self.model.psu.watts, self.model.psu.tier, if self.model.psu_is_default { " (default, set psu_watts/psu_tier)" } else { "" }),
            interval: self.interval,
            mode: mode.to_string(),
            self_cpu_pct: if up > 0.0 { (cpu_s - self.cpu_at_start) / up * 100.0 } else { 0.0 },
            self_rss_kb: rss,
            sensors: self.sensors.sources.iter().map(|s| s.label.clone()).collect::<Vec<_>>().join(", "),
            cal_bins: self.model.cal.to_text(),
            warnings: warn,
            hist: self.hist.iter().map(|x| x.0).collect(),
        }
    }
}

pub fn build_model(cfg: &Config) -> Model {
    let psu_is_default = cfg.get("psu_watts").is_none() && cfg.get("psu_tier").is_none();
    let psu = Psu::new(cfg.get_f64("psu_watts").unwrap_or(750.0), cfg.get("psu_tier").unwrap_or("gold"));
    let (other, other_why) = match cfg.get_f64("other_watts") {
        Some(w) => (w.max(0.0), "set in config".to_string()),
        None => sensors::estimate_other_watts(&sensors::sysfs_root()),
    };
    Model { psu, psu_is_default, other, other_why, cal: Calibration::load(cfg) }
}

/// What a screen or a status line needs. Sent over the socket as key=value text.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct View {
    pub wall: f64,
    pub cpu: f64,
    pub gpu: f64,
    pub other: f64,
    pub loss: f64,
    pub source: String,
    pub have_cpu: bool,
    pub have_gpu: bool,
    pub today_kwh: f64,
    pub today_cost: f64,
    pub today_peak: f64,
    pub month_kwh: f64,
    pub month_cost: f64,
    pub projected: Option<f64>,
    pub rate: Option<f64>,
    pub currency: String,
    pub rate_note: String,
    pub accuracy: String,
    pub psu: String,
    pub interval: f64,
    pub mode: String,
    pub self_cpu_pct: f64,
    pub self_rss_kb: u64,
    pub sensors: String,
    pub cal_bins: String,
    pub warnings: Vec<String>,
    pub hist: Vec<f32>,
}

fn clean(s: &str) -> String {
    s.replace(['\n', '|'], " ")
}

impl View {
    pub fn to_text(&self) -> String {
        use std::fmt::Write;
        let mut s = String::with_capacity(2048);
        let o = |v: Option<f64>| v.map(|x| format!("{x}")).unwrap_or_default();
        let _ = write!(
            s,
            "v=1\nwall={:.2}\ncpu={:.2}\ngpu={:.2}\nother={:.2}\nloss={:.2}\nsource={}\nhave_cpu={}\nhave_gpu={}\ntoday_kwh={:.5}\ntoday_cost={:.5}\ntoday_peak={:.1}\nmonth_kwh={:.5}\nmonth_cost={:.5}\nprojected={}\nrate={}\ncurrency={}\nrate_note={}\naccuracy={}\npsu={}\ninterval={}\nmode={}\nself_cpu_pct={:.4}\nself_rss_kb={}\nsensors={}\ncal_bins={}\nwarnings={}\nhist=",
            self.wall, self.cpu, self.gpu, self.other, self.loss, self.source, self.have_cpu as u8, self.have_gpu as u8,
            self.today_kwh, self.today_cost, self.today_peak, self.month_kwh, self.month_cost,
            o(self.projected), o(self.rate), clean(&self.currency), clean(&self.rate_note), clean(&self.accuracy), clean(&self.psu),
            self.interval, self.mode, self.self_cpu_pct, self.self_rss_kb, clean(&self.sensors), self.cal_bins,
            self.warnings.iter().map(|w| clean(w)).collect::<Vec<_>>().join("|")
        );
        for (i, h) in self.hist.iter().enumerate() {
            if i > 0 {
                s.push(',');
            }
            let _ = write!(s, "{h:.0}");
        }
        s.push('\n');
        s
    }

    pub fn from_text(t: &str) -> View {
        let mut v = View::default();
        for line in t.lines() {
            let Some((k, val)) = line.split_once('=') else { continue };
            let f = || val.parse::<f64>().unwrap_or(0.0);
            match k {
                "wall" => v.wall = f(),
                "cpu" => v.cpu = f(),
                "gpu" => v.gpu = f(),
                "other" => v.other = f(),
                "loss" => v.loss = f(),
                "source" => v.source = val.into(),
                "have_cpu" => v.have_cpu = val == "1",
                "have_gpu" => v.have_gpu = val == "1",
                "today_kwh" => v.today_kwh = f(),
                "today_cost" => v.today_cost = f(),
                "today_peak" => v.today_peak = f(),
                "month_kwh" => v.month_kwh = f(),
                "month_cost" => v.month_cost = f(),
                "projected" => v.projected = val.parse().ok(),
                "rate" => v.rate = val.parse().ok(),
                "currency" => v.currency = val.into(),
                "rate_note" => v.rate_note = val.into(),
                "accuracy" => v.accuracy = val.into(),
                "psu" => v.psu = val.into(),
                "interval" => v.interval = f(),
                "mode" => v.mode = val.into(),
                "self_cpu_pct" => v.self_cpu_pct = f(),
                "self_rss_kb" => v.self_rss_kb = val.parse().unwrap_or(0),
                "sensors" => v.sensors = val.into(),
                "cal_bins" => v.cal_bins = val.into(),
                "warnings" => v.warnings = val.split('|').filter(|w| !w.is_empty()).map(String::from).collect(),
                "hist" => v.hist = val.split(',').filter_map(|x| x.parse().ok()).collect(),
                _ => {}
            }
        }
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn view_round_trip() {
        let v = View {
            wall: 312.5,
            cpu: 80.0,
            gpu: 190.0,
            source: "model".into(),
            have_cpu: true,
            projected: Some(9.5),
            rate: Some(0.1474),
            currency: "$".into(),
            warnings: vec!["a".into(), "b".into()],
            hist: vec![100.0, 200.0],
            ..View::default()
        };
        let w = View::from_text(&v.to_text());
        assert_eq!(w.wall, 312.5);
        assert_eq!(w.projected, Some(9.5));
        assert_eq!(w.rate, Some(0.1474));
        assert_eq!(w.warnings, vec!["a", "b"]);
        assert_eq!(w.hist, vec![100.0, 200.0]);
        assert!(w.have_cpu && !w.have_gpu);
    }
}

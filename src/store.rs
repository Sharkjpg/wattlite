//! Day and month totals, saved every few minutes and on exit. Finished days are
//! appended to history.csv, one line each.

use crate::config::atomic_write;
use crate::sys::{self, LocalTime};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Totals {
    pub day: String,
    pub day_j: f64,
    pub day_cost: f64,
    pub day_peak: f64,
    pub day_secs: f64,
    pub month: String,
    pub month_j: f64,
    pub month_cost: f64,
    pub month_secs: f64,
    /// When this month's measuring started (epoch), for the month projection.
    pub month_first: i64,
}

pub struct Store {
    dir: PathBuf,
    pub t: Totals,
}

pub const J_PER_KWH: f64 = 3.6e6;

impl Store {
    pub fn open(dir: &Path) -> Store {
        let mut t = Totals::default();
        if let Ok(s) = fs::read_to_string(dir.join("totals")) {
            for line in s.lines() {
                let Some((k, v)) = line.split_once('=') else { continue };
                let f = || v.parse::<f64>().unwrap_or(0.0);
                match k {
                    "day" => t.day = v.to_string(),
                    "day_j" => t.day_j = f(),
                    "day_cost" => t.day_cost = f(),
                    "day_peak" => t.day_peak = f(),
                    "day_secs" => t.day_secs = f(),
                    "month" => t.month = v.to_string(),
                    "month_j" => t.month_j = f(),
                    "month_cost" => t.month_cost = f(),
                    "month_secs" => t.month_secs = f(),
                    "month_first" => t.month_first = v.parse().unwrap_or(0),
                    _ => {}
                }
            }
        }
        Store { dir: dir.to_path_buf(), t }
    }

    pub fn save(&self) -> std::io::Result<()> {
        fs::create_dir_all(&self.dir)?;
        let t = &self.t;
        let s = format!(
            "day={}\nday_j={:.1}\nday_cost={:.6}\nday_peak={:.1}\nday_secs={:.1}\nmonth={}\nmonth_j={:.1}\nmonth_cost={:.6}\nmonth_secs={:.1}\nmonth_first={}\n",
            t.day, t.day_j, t.day_cost, t.day_peak, t.day_secs, t.month, t.month_j, t.month_cost, t.month_secs, t.month_first
        );
        atomic_write(&self.dir.join("totals"), s.as_bytes(), 0o644)
    }

    /// Start a new day or month when the local date changes.
    /// Returns true when something rolled over (worth saving right away).
    pub fn roll(&mut self, now: &LocalTime, epoch: i64) -> bool {
        let mut rolled = false;
        let dk = now.day_key();
        if self.t.day != dk {
            if !self.t.day.is_empty() && self.t.day_secs > 0.0 {
                let _ = self.append_history();
            }
            self.t.day = dk;
            self.t.day_j = 0.0;
            self.t.day_cost = 0.0;
            self.t.day_peak = 0.0;
            self.t.day_secs = 0.0;
            rolled = true;
        }
        let mk = now.month_key();
        if self.t.month != mk {
            self.t.month = mk;
            self.t.month_j = 0.0;
            self.t.month_cost = 0.0;
            self.t.month_secs = 0.0;
            self.t.month_first = epoch;
            rolled = true;
        }
        if self.t.month_first == 0 {
            self.t.month_first = epoch;
        }
        rolled
    }

    pub fn add(&mut self, joules: f64, secs: f64, rate: Option<f64>, watts: f64) {
        let cost = rate.map(|r| joules / J_PER_KWH * r).unwrap_or(0.0);
        self.t.day_j += joules;
        self.t.month_j += joules;
        self.t.day_cost += cost;
        self.t.month_cost += cost;
        self.t.day_secs += secs;
        self.t.month_secs += secs;
        if watts > self.t.day_peak {
            self.t.day_peak = watts;
        }
    }

    fn append_history(&self) -> std::io::Result<()> {
        let p = self.dir.join("history.csv");
        let new = !p.exists();
        let mut f = OpenOptions::new().create(true).append(true).open(&p)?;
        if new {
            writeln!(f, "date,kwh,cost,avg_watts,peak_watts,hours_measured")?;
        }
        let t = &self.t;
        let avg = if t.day_secs > 0.0 { t.day_j / t.day_secs } else { 0.0 };
        writeln!(f, "{},{:.4},{:.4},{:.1},{:.1},{:.2}", t.day, t.day_j / J_PER_KWH, t.day_cost, avg, t.day_peak, t.day_secs / 3600.0)
    }

    /// Month cost projected from the pattern so far: cost per elapsed second
    /// since measuring began this month, times the whole month.
    pub fn projected_month_cost(&self, now_epoch: i64, now: &LocalTime) -> Option<f64> {
        let start = sys::month_start_epoch(now.year, now.month);
        let (ny, nm) = sys::next_month(now.year, now.month);
        let end = sys::month_start_epoch(ny, nm);
        let from = self.t.month_first.max(start);
        let elapsed = (now_epoch - from) as f64;
        if elapsed < 3600.0 || self.t.month_cost <= 0.0 {
            return None; // too early to say anything useful
        }
        Some(self.t.month_cost * (end - from) as f64 / elapsed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lt(y: i32, m: u32, d: u32) -> LocalTime {
        LocalTime { year: y, month: m, day: d, hour: 12, min: 0, sec: 0 }
    }

    #[test]
    fn rollover_and_persist() {
        let dir = std::env::temp_dir().join(format!("wattlite-store-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let mut s = Store::open(&dir);
        assert!(s.roll(&lt(2026, 12, 18), 1000));
        s.add(3.6e6, 3600.0, Some(0.15), 250.0);
        assert!((s.t.day_cost - 0.15).abs() < 1e-12);
        s.save().unwrap();
        let mut s = Store::open(&dir);
        assert_eq!(s.t.day, "2026-12-18");
        assert!(s.roll(&lt(2026, 12, 19), 2000));
        assert_eq!(s.t.day_j, 0.0);
        assert!((s.t.month_j - 3.6e6).abs() < 1e-6, "month keeps running");
        let h = fs::read_to_string(dir.join("history.csv")).unwrap();
        assert!(h.lines().nth(1).unwrap().starts_with("2026-12-18,1.0000,0.1500,1000.0,250.0,1.00"), "{h}");
        assert!(s.roll(&lt(2027, 1, 1), 3000));
        assert_eq!(s.t.month_j, 0.0);
        assert_eq!(s.t.month_first, 3000);
        assert!(!s.roll(&lt(2027, 1, 1), 3001));
    }
}

//! Tiny `key = value` config file. Comments and order are kept on save.

use std::fs;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
enum Line {
    Raw(String),
    Kv(String, String),
}

#[derive(Clone, Debug)]
pub struct Config {
    pub path: PathBuf,
    lines: Vec<Line>,
}

pub const TEMPLATE: &str = "\
# WattLite config. Edit by hand or with `wattlite rate ...` / `wattlite calibrate ...`.
#
# Electricity price per kWh. Set automatically from your IP location on first start
# (US states only, EIA average residential price). `wattlite rate detect` re-runs it.
# rate = 0.1474
# currency = $
#
# Sample interval in seconds for the daemon (energy counters make this cheap and exact
# for the CPU; the GPU reading is integrated between samples).
# interval = 2
#
# Power drawn by parts with no sensor (board, RAM, drives, fans, USB). Empty = auto estimate.
# other_watts =
#
# PSU used for the efficiency curve: rated watts and 80 Plus tier
# (none, white, bronze, silver, gold, platinum, titanium).
# psu_watts = 1000
# psu_tier = gold
#
# Optional Home Assistant power plug for calibration or as the live source.
# ha_url = http://192.168.1.20:8123
# ha_token = <long-lived access token>
# ha_entity = sensor.pc_plug_power
# plug_mode = calibrate   # off | calibrate | live
# plug_interval = 10
";

impl Config {
    pub fn load(path: &Path) -> Config {
        // A new file starts from the commented template so it documents itself.
        let text = fs::read_to_string(path).unwrap_or_else(|_| TEMPLATE.to_string());
        Config { path: path.to_path_buf(), lines: parse(&text) }
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.lines.iter().rev().find_map(|l| match l {
            Line::Kv(k, v) if k == key && !v.is_empty() => Some(v.as_str()),
            _ => None,
        })
    }

    pub fn get_f64(&self, key: &str) -> Option<f64> {
        self.get(key).and_then(|v| v.parse::<f64>().ok()).filter(|v| v.is_finite())
    }

    pub fn set(&mut self, key: &str, value: &str) {
        for l in self.lines.iter_mut() {
            if let Line::Kv(k, v) = l {
                if k == key {
                    *v = value.to_string();
                    return;
                }
            }
        }
        self.lines.push(Line::Kv(key.to_string(), value.to_string()));
    }

    pub fn remove(&mut self, key: &str) {
        self.lines.retain(|l| !matches!(l, Line::Kv(k, _) if k == key));
    }

    pub fn save(&self) -> std::io::Result<()> {
        if let Some(dir) = self.path.parent() {
            fs::create_dir_all(dir)?;
        }
        let mut out = String::new();
        for l in &self.lines {
            match l {
                Line::Raw(s) => out.push_str(s),
                Line::Kv(k, v) => {
                    out.push_str(k);
                    out.push_str(" = ");
                    out.push_str(v);
                }
            }
            out.push('\n');
        }
        // The file can hold a Home Assistant token, so keep it owner-only.
        atomic_write(&self.path, out.as_bytes(), 0o600)
    }
}

fn parse(text: &str) -> Vec<Line> {
    text.lines()
        .map(|raw| {
            let t = raw.trim();
            if t.is_empty() || t.starts_with('#') {
                return Line::Raw(raw.to_string());
            }
            match t.split_once('=') {
                Some((k, v)) => {
                    let v = v.split(" #").next().unwrap_or("").trim();
                    Line::Kv(k.trim().to_string(), v.trim_matches('"').to_string())
                }
                None => Line::Raw(raw.to_string()),
            }
        })
        .collect()
}

pub fn atomic_write(path: &Path, data: &[u8], mode: u32) -> std::io::Result<()> {
    let tmp = path.with_extension("tmp");
    {
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(mode)
            .open(&tmp)?;
        f.write_all(data)?;
        f.sync_data()?;
    }
    fs::rename(&tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_set_keep_comments() {
        let mut c = Config { path: PathBuf::from("/nonexistent"), lines: parse("# hi\nrate = 0.12 # note\ncurrency=\"€\"\n") };
        assert_eq!(c.get_f64("rate"), Some(0.12));
        assert_eq!(c.get("currency"), Some("€"));
        c.set("rate", "0.2");
        c.set("psu_tier", "gold");
        assert_eq!(c.get("rate"), Some("0.2"));
        assert_eq!(c.get("psu_tier"), Some("gold"));
        assert!(matches!(&c.lines[0], Line::Raw(s) if s == "# hi"));
        c.remove("rate");
        assert_eq!(c.get("rate"), None);
    }

    #[test]
    fn empty_values_are_none() {
        let c = Config { path: PathBuf::from("/x"), lines: parse("other_watts =\n") };
        assert_eq!(c.get("other_watts"), None);
    }
}

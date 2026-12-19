//! Finds the power sensors Linux exposes and reads them with as little work as
//! possible: every file is opened once and re-read in place with pread().
//!
//! CPU:  RAPL energy counters (powercap). On AMD Zen this is the package
//!       counter the SMU keeps; it is cumulative, so any sample rate is exact.
//!       Fallbacks when RAPL is missing or unreadable: zenpower, amd_energy.
//! GPU:  amdgpu power1_average/power1_input (µW), Intel discrete energy1_input.
//!       Integrated GPUs are skipped: their power is already inside the CPU package.
//! PSU:  Corsair digital PSUs (corsairpsu) report total DC output; when present
//!       it replaces the CPU + GPU + estimate for the DC side.

use std::fs::{self, File};
use std::io;
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    Cpu,
    Gpu,
    PsuDc,
}

#[derive(Debug)]
enum Kind {
    /// Cumulative microjoules that wrap at `range`.
    Counter { range: u64, last: Option<u64> },
    /// Instantaneous or short-average microwatts, integrated with trapezoids.
    Power { last: Option<f64> },
}

#[derive(Debug)]
pub struct Source {
    pub label: String,
    pub group: Group,
    pub path: PathBuf,
    file: File,
    kind: Kind,
}

#[derive(Debug, Default)]
pub struct Problem {
    pub what: String,
}

#[derive(Debug, Default)]
pub struct Sensors {
    pub sources: Vec<Source>,
    /// Sensors that exist but could not be opened (usually permissions).
    pub problems: Vec<Problem>,
}

/// Joules per group over one interval.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Energy {
    pub cpu: f64,
    pub gpu: f64,
    pub psu_dc: f64,
}

pub fn sysfs_root() -> PathBuf {
    std::env::var("WATTLITE_SYSFS").map(PathBuf::from).unwrap_or_else(|_| PathBuf::from("/sys"))
}

fn read_trim(p: &Path) -> Option<String> {
    fs::read_to_string(p).ok().map(|s| s.trim().to_string())
}

fn read_u64_once(p: &Path) -> Option<u64> {
    read_trim(p)?.parse().ok()
}

fn sorted_dir(p: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = fs::read_dir(p).map(|d| d.flatten().map(|e| e.path()).collect()).unwrap_or_default();
    v.sort();
    v
}

/// Re-read one integer from an already open sysfs file. No allocation.
fn pread_u64(f: &File) -> io::Result<u64> {
    let mut buf = [0u8; 32];
    let n = f.read_at(&mut buf, 0)?;
    let mut v: u64 = 0;
    let mut any = false;
    for &b in &buf[..n] {
        match b {
            b'0'..=b'9' => {
                v = v.wrapping_mul(10).wrapping_add((b - b'0') as u64);
                any = true;
            }
            b'\n' | b' ' => break,
            _ => return Err(io::Error::new(io::ErrorKind::InvalidData, "not a number")),
        }
    }
    if any { Ok(v) } else { Err(io::Error::new(io::ErrorKind::InvalidData, "empty")) }
}

impl Sensors {
    pub fn discover(root: &Path) -> Sensors {
        let mut s = Sensors::default();
        s.find_rapl(root);
        let have_cpu = s.sources.iter().any(|x| x.group == Group::Cpu);
        s.find_hwmon(root, have_cpu);
        s
    }

    fn add(&mut self, label: String, group: Group, path: PathBuf, kind: Kind) {
        match File::open(&path) {
            Ok(file) => {
                // A file can open but still refuse reads (some drivers return EINVAL/ENODATA).
                if pread_u64(&file).is_err() {
                    self.problems.push(Problem { what: format!("{label}: {} could not be read", path.display()) });
                    return;
                }
                self.sources.push(Source { label, group, path, file, kind })
            }
            Err(e) => self.problems.push(Problem {
                what: if e.kind() == io::ErrorKind::PermissionDenied {
                    format!("{label}: {} needs root (run the wattlite service)", path.display())
                } else {
                    format!("{label}: {}: {e}", path.display())
                },
            }),
        }
    }

    fn find_rapl(&mut self, root: &Path) {
        let base = root.join("class/powercap");
        let mut zones: Vec<(String, PathBuf)> = Vec::new();
        for dir in sorted_dir(&base) {
            let fname = dir.file_name().and_then(|n| n.to_str()).unwrap_or("").to_string();
            // intel-rapl:N is the package; intel-rapl:N:M are parts of it, except DRAM,
            // which on Intel servers is counted separately. intel-rapl-mmio duplicates
            // the package counter, so it is skipped.
            if !fname.starts_with("intel-rapl:") {
                continue;
            }
            let name = read_trim(&dir.join("name")).unwrap_or_default();
            let depth = fname.matches(':').count();
            if (depth == 1 && (name.starts_with("package") || name == "psys")) || (depth == 2 && name == "dram") {
                zones.push((name, dir));
            }
        }
        // psys covers the whole SoC platform on laptops, so it replaces package + dram.
        if zones.iter().any(|(n, _)| n == "psys") {
            zones.retain(|(n, _)| n == "psys");
        }
        for (name, dir) in zones {
            let range = read_u64_once(&dir.join("max_energy_range_uj")).unwrap_or(u64::MAX);
            self.add(format!("RAPL {name}"), Group::Cpu, dir.join("energy_uj"), Kind::Counter { range, last: None });
        }
    }

    fn find_hwmon(&mut self, root: &Path, have_cpu: bool) {
        for dir in sorted_dir(&root.join("class/hwmon")) {
            let name = read_trim(&dir.join("name")).unwrap_or_default();
            let tag = dir.file_name().and_then(|n| n.to_str()).unwrap_or("hwmon").to_string();
            let first = |files: &[&str]| files.iter().map(|f| dir.join(f)).find(|p| p.exists());
            match name.as_str() {
                "amdgpu" => {
                    if is_amd_apu(&dir) {
                        continue; // its power is already in the CPU package counter
                    }
                    if let Some(p) = first(&["power1_average", "power1_input"]) {
                        self.add(format!("amdgpu ({tag})"), Group::Gpu, p, Kind::Power { last: None });
                    }
                }
                "i915" | "xe" => {
                    // Only discrete Intel GPUs expose hwmon energy.
                    if let Some(p) = first(&["energy1_input"]) {
                        self.add(format!("{name} ({tag})"), Group::Gpu, p, Kind::Counter { range: u64::MAX, last: None });
                    }
                }
                "nouveau" => {
                    if let Some(p) = first(&["power1_input"]) {
                        self.add(format!("nouveau ({tag})"), Group::Gpu, p, Kind::Power { last: None });
                    }
                }
                "corsairpsu" => {
                    if let Some(p) = first(&["power1_input"]) {
                        self.add(format!("Corsair PSU ({tag})"), Group::PsuDc, p, Kind::Power { last: None });
                    }
                }
                "zenpower" if !have_cpu => {
                    for f in ["power1_input", "power2_input"] {
                        if dir.join(f).exists() {
                            self.add(format!("zenpower {f}"), Group::Cpu, dir.join(f), Kind::Power { last: None });
                        }
                    }
                }
                "amd_energy" if !have_cpu => {
                    // Sum the per-socket counters; per-core ones are inside them.
                    for i in 1..=64 {
                        let label = read_trim(&dir.join(format!("energy{i}_label"))).unwrap_or_default();
                        if label.starts_with("Esocket") {
                            self.add(format!("amd_energy {label}"), Group::Cpu, dir.join(format!("energy{i}_input")), Kind::Counter { range: u64::MAX, last: None });
                        }
                    }
                }
                _ => {}
            }
        }
    }

    pub fn has(&self, g: Group) -> bool {
        self.sources.iter().any(|s| s.group == g)
    }

    /// Read every sensor once. `dt` is seconds since the previous call.
    /// The first call only primes the counters and returns zeros.
    pub fn sample(&mut self, dt: f64) -> Energy {
        let mut e = Energy::default();
        for s in self.sources.iter_mut() {
            let v = match pread_u64(&s.file) {
                Ok(v) => v,
                // A failed read: a counter catches up next time (no energy lost);
                // a power reading holds its last value for this interval.
                Err(_) => match &s.kind {
                    Kind::Power { last: Some(w) } => (*w * 1e6) as u64,
                    _ => continue,
                },
            };
            let joules = match &mut s.kind {
                Kind::Counter { range, last } => {
                    let d = match *last {
                        Some(prev) if v >= prev => v - prev,
                        Some(prev) => range.saturating_sub(prev).saturating_add(v), // wrapped
                        None => 0,
                    };
                    *last = Some(v);
                    d as f64 * 1e-6
                }
                Kind::Power { last } => {
                    let w = v as f64 * 1e-6;
                    let j = match *last {
                        Some(prev) => (prev + w) * 0.5 * dt,
                        None => 0.0,
                    };
                    *last = Some(w);
                    j
                }
            };
            match s.group {
                Group::Cpu => e.cpu += joules,
                Group::Gpu => e.gpu += joules,
                Group::PsuDc => e.psu_dc += joules,
            }
        }
        e
    }

    /// Forget previous readings (after suspend, counters may have reset).
    pub fn reprime(&mut self) {
        for s in self.sources.iter_mut() {
            match &mut s.kind {
                Kind::Counter { last, .. } => *last = None,
                Kind::Power { last } => *last = None,
            }
        }
        self.sample(0.0);
    }
}

/// gpu_metrics starts with a header whose format_revision is 1 for discrete
/// cards and 2 or 3 for APUs.
fn is_amd_apu(hwmon: &Path) -> bool {
    let Ok(f) = File::open(hwmon.join("device/gpu_metrics")) else { return false };
    let mut hdr = [0u8; 4];
    match f.read_at(&mut hdr, 0) {
        Ok(4) => matches!(hdr[2], 2 | 3),
        _ => false,
    }
}

/// Rough DC power of parts with no sensor: board/chipset, RAM, drives, fans, USB.
pub fn estimate_other_watts(root: &Path) -> (f64, String) {
    let mut nvme = 0;
    let mut ssd = 0;
    let mut hdd = 0;
    for dev in sorted_dir(&root.join("block")) {
        let n = dev.file_name().and_then(|n| n.to_str()).unwrap_or("").to_string();
        if n.starts_with("loop") || n.starts_with("ram") || n.starts_with("zram") || n.starts_with("dm-") || n.starts_with("sr") || n.starts_with("md") {
            continue;
        }
        if n.starts_with("nvme") {
            nvme += 1;
        } else if read_trim(&dev.join("queue/rotational")).as_deref() == Some("1") {
            hdd += 1;
        } else {
            ssd += 1;
        }
    }
    let mem_gb = fs::read_to_string("/proc/meminfo")
        .ok()
        .and_then(|s| s.lines().next().and_then(|l| l.split_whitespace().nth(1).and_then(|v| v.parse::<f64>().ok())))
        .map(|kb| kb / 1048576.0)
        .unwrap_or(16.0);
    let board = 14.0; // chipset, VRM idle loss, audio, NIC
    let ram = 0.3 * mem_gb.round().max(4.0); // DDR4/DDR5 ~0.3 W per GB at typical use
    let drives = 2.5 * nvme as f64 + 1.0 * ssd as f64 + 6.0 * hdd as f64;
    let fans_usb = 8.0; // case fans, cooler, keyboard/mouse/headset dongles
    let total = board + ram + drives + fans_usb;
    let why = format!(
        "board {board:.0} W + RAM {ram:.0} W ({mem_gb:.0} GB) + drives {drives:.1} W ({nvme} NVMe, {ssd} SSD, {hdd} HDD) + fans/USB {fans_usb:.0} W"
    );
    (total, why)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_root(tag: &str) -> PathBuf {
        let r = std::env::temp_dir().join(format!("wattlite-sensors-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&r);
        let w = |p: &str, v: &str| {
            let p = r.join(p);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, v).unwrap();
        };
        w("class/powercap/intel-rapl:0/name", "package-0\n");
        w("class/powercap/intel-rapl:0/energy_uj", "1000000\n");
        w("class/powercap/intel-rapl:0/max_energy_range_uj", "2000000\n");
        w("class/powercap/intel-rapl:0:0/name", "core\n");
        w("class/powercap/intel-rapl:0:0/energy_uj", "5\n");
        w("class/powercap/intel-rapl-mmio:0/name", "package-0\n");
        w("class/powercap/intel-rapl-mmio:0/energy_uj", "5\n");
        w("class/hwmon/hwmon0/name", "amdgpu\n");
        w("class/hwmon/hwmon0/power1_average", "200000000\n");
        w("class/hwmon/hwmon1/name", "amdgpu\n");
        w("class/hwmon/hwmon1/power1_input", "15000000\n");
        fs::create_dir_all(r.join("class/hwmon/hwmon1/device")).unwrap();
        fs::write(r.join("class/hwmon/hwmon1/device/gpu_metrics"), [64u8, 0, 2, 1, 0, 0]).unwrap();
        w("class/hwmon/hwmon2/name", "zenpower\n");
        w("class/hwmon/hwmon2/power1_input", "50000000\n");
        r
    }

    #[test]
    fn discovers_package_and_dgpu_only() {
        let r = fake_root("disc");
        let s = Sensors::discover(&r);
        let labels: Vec<&str> = s.sources.iter().map(|x| x.label.as_str()).collect();
        assert_eq!(labels, vec!["RAPL package-0", "amdgpu (hwmon0)"], "{labels:?}");
    }

    #[test]
    fn counter_wrap_and_trapezoid() {
        let r = fake_root("wrap");
        let mut s = Sensors::discover(&r);
        assert_eq!(s.sample(1.0), Energy::default());
        // CPU counter wraps: 1_000_000 -> 300_000 with range 2_000_000 => 1.3 J
        fs::write(r.join("class/powercap/intel-rapl:0/energy_uj"), "300000\n").unwrap();
        fs::write(r.join("class/hwmon/hwmon0/power1_average"), "100000000\n").unwrap();
        let e = s.sample(2.0);
        assert!((e.cpu - 1.3).abs() < 1e-9, "{e:?}");
        assert!((e.gpu - 300.0).abs() < 1e-9, "{e:?}"); // (200+100)/2 * 2 s
    }

    #[test]
    fn other_estimate_is_sane() {
        let r = fake_root("other");
        fs::create_dir_all(r.join("block/nvme0n1/queue")).unwrap();
        fs::write(r.join("block/nvme0n1/queue/rotational"), "0\n").unwrap();
        let (w, why) = estimate_other_watts(&r);
        assert!(w > 20.0 && w < 80.0, "{w} {why}");
    }
}

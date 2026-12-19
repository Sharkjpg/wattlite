//! Paths, local time and small OS helpers.

use std::env;
use std::path::PathBuf;

pub struct Paths {
    pub config: PathBuf,
    pub state_dir: PathBuf,
    pub socket: PathBuf,
}

fn is_root() -> bool {
    unsafe { libc::geteuid() == 0 }
}

/// Where the system service keeps its config.
pub const SYSTEM_CONFIG_DIR: &str = "/etc/wattlite";

/// System-wide socket the daemon serves when it runs as a service.
pub const SYSTEM_SOCKET: &str = "/run/wattlite/wattlite.sock";

/// Where this process keeps its config and state. A systemd service gets its
/// directories from the environment; root falls back to /etc and /var/lib;
/// anyone else uses the XDG directories.
pub fn paths() -> Paths {
    if let Ok(p) = env::var("WATTLITE_CONFIG") {
        // Explicit override (tests, portable use).
        let cfg = PathBuf::from(p);
        let dir = cfg.parent().map(|d| d.to_path_buf()).unwrap_or_else(|| PathBuf::from("."));
        return Paths {
            socket: env::var("WATTLITE_SOCKET").map(PathBuf::from).unwrap_or_else(|_| dir.join("wattlite.sock")),
            state_dir: dir,
            config: cfg,
        };
    }
    let first = |v: &str| env::var(v).ok().map(|s| PathBuf::from(s.split(':').next().unwrap_or("")));
    if is_root() || env::var_os("STATE_DIRECTORY").is_some() {
        let cfgdir = first("CONFIGURATION_DIRECTORY").unwrap_or_else(|| PathBuf::from(SYSTEM_CONFIG_DIR));
        let config = cfgdir.join("wattlite.conf");
        return Paths {
            config,
            state_dir: first("STATE_DIRECTORY").unwrap_or_else(|| PathBuf::from("/var/lib/wattlite")),
            socket: first("RUNTIME_DIRECTORY")
                .map(|d| d.join("wattlite.sock"))
                .unwrap_or_else(|| PathBuf::from(SYSTEM_SOCKET)),
        };
    }
    let home = env::var("HOME").map(PathBuf::from).unwrap_or_else(|_| PathBuf::from("."));
    let xdg = |var: &str, fallback: &str| env::var(var).map(PathBuf::from).unwrap_or_else(|_| home.join(fallback));
    let runtime = env::var("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(|_| xdg("XDG_STATE_HOME", ".local/state").join("wattlite"));
    Paths {
        config: xdg("XDG_CONFIG_HOME", ".config").join("wattlite/wattlite.conf"),
        state_dir: xdg("XDG_STATE_HOME", ".local/state").join("wattlite"),
        socket: runtime.join("wattlite.sock"),
    }
}

/// Sockets a client should try, most likely first.
pub fn client_sockets() -> Vec<PathBuf> {
    let mut v = Vec::new();
    if let Ok(s) = env::var("WATTLITE_SOCKET") {
        v.push(PathBuf::from(s));
    }
    v.push(PathBuf::from(SYSTEM_SOCKET));
    let own = paths().socket;
    if !v.contains(&own) {
        v.push(own);
    }
    v
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LocalTime {
    pub year: i32,
    pub month: u32, // 1..=12
    pub day: u32,
    pub hour: u32,
    pub min: u32,
    pub sec: u32,
}

impl LocalTime {
    pub fn day_key(&self) -> String {
        format!("{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }
    pub fn month_key(&self) -> String {
        format!("{:04}-{:02}", self.year, self.month)
    }
}

pub fn now_epoch() -> i64 {
    unsafe { libc::time(std::ptr::null_mut()) as i64 }
}

pub fn local(epoch: i64) -> LocalTime {
    unsafe {
        let t = epoch as _;
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&t, &mut tm);
        LocalTime {
            year: tm.tm_year + 1900,
            month: (tm.tm_mon + 1) as u32,
            day: tm.tm_mday as u32,
            hour: tm.tm_hour as u32,
            min: tm.tm_min as u32,
            sec: tm.tm_sec as u32,
        }
    }
}

/// Epoch of local midnight on the first day of `year-month`.
pub fn month_start_epoch(year: i32, month: u32) -> i64 {
    unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        tm.tm_year = year - 1900;
        tm.tm_mon = month as i32 - 1;
        tm.tm_mday = 1;
        tm.tm_isdst = -1;
        libc::mktime(&mut tm) as i64
    }
}

pub fn next_month(year: i32, month: u32) -> (i32, u32) {
    if month == 12 { (year + 1, 1) } else { (year, month + 1) }
}

/// Clocks: monotonic for intervals, boottime to notice suspend.
pub fn clock(id: libc::clockid_t) -> f64 {
    unsafe {
        let mut ts: libc::timespec = std::mem::zeroed();
        libc::clock_gettime(id, &mut ts);
        ts.tv_sec as f64 + ts.tv_nsec as f64 * 1e-9
    }
}

pub fn mono() -> f64 {
    clock(libc::CLOCK_MONOTONIC)
}

pub fn boottime() -> f64 {
    clock(libc::CLOCK_BOOTTIME)
}

/// Let the kernel batch our timer wakeups with others (fewer CPU wakeups).
pub fn relax_timers() {
    unsafe {
        libc::prctl(libc::PR_SET_TIMERSLACK, 50_000_000 as libc::c_ulong);
    }
}

/// This process's CPU seconds (user + system) and resident memory in KiB.
pub fn self_usage() -> (f64, u64) {
    let cpu = unsafe {
        let mut ru: libc::rusage = std::mem::zeroed();
        libc::getrusage(libc::RUSAGE_SELF, &mut ru);
        ru.ru_utime.tv_sec as f64 + ru.ru_utime.tv_usec as f64 * 1e-6 + ru.ru_stime.tv_sec as f64 + ru.ru_stime.tv_usec as f64 * 1e-6
    };
    let rss = std::fs::read_to_string("/proc/self/statm")
        .ok()
        .and_then(|s| s.split_whitespace().nth(1).and_then(|v| v.parse::<u64>().ok()))
        .map(|pages| pages * (unsafe { libc::sysconf(libc::_SC_PAGESIZE) } as u64) / 1024)
        .unwrap_or(0);
    (cpu, rss)
}

//! Headless mode: measure on a timer, keep totals, answer clients on a Unix socket.
//! Between samples the process sleeps in poll(), so it costs nothing while idle.

use crate::engine::Engine;
use crate::sys::{self, Paths};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::atomic::{AtomicI32, Ordering};
use std::time::Duration;

static SIGNAL: AtomicI32 = AtomicI32::new(0);

extern "C" fn on_signal(sig: libc::c_int) {
    SIGNAL.store(sig, Ordering::SeqCst);
}

pub fn install_signals(sigs: &[libc::c_int]) {
    for &s in sigs {
        unsafe {
            let mut sa: libc::sigaction = std::mem::zeroed();
            sa.sa_sigaction = on_signal as *const () as usize;
            libc::sigemptyset(&mut sa.sa_mask);
            sa.sa_flags = 0; // no SA_RESTART: poll() should wake up
            libc::sigaction(s, &sa, std::ptr::null_mut());
        }
    }
}

pub fn take_signal() -> i32 {
    SIGNAL.swap(0, Ordering::SeqCst)
}

/// One process at a time owns a state directory.
pub fn lock_state(dir: &Path) -> Option<File> {
    fs::create_dir_all(dir).ok()?;
    let f = File::options().create(true).truncate(false).write(true).open(dir.join("lock")).ok()?;
    let r = unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    (r == 0).then_some(f)
}

pub fn run(paths: Paths, quiet: bool) -> i32 {
    sys::relax_timers();
    let Some(_lock) = lock_state(&paths.state_dir) else {
        eprintln!("wattlite: another wattlite is already measuring into {}", paths.state_dir.display());
        return 1;
    };
    if let Some(dir) = paths.socket.parent() {
        let _ = fs::create_dir_all(dir);
    }
    if UnixStream::connect(&paths.socket).is_ok() {
        eprintln!("wattlite: a daemon is already answering on {}", paths.socket.display());
        return 1;
    }
    let _ = fs::remove_file(&paths.socket);
    let listener = match UnixListener::bind(&paths.socket) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("wattlite: can't listen on {}: {e}", paths.socket.display());
            return 1;
        }
    };
    // Anyone may read the numbers; changes are checked per request (peer uid).
    let _ = fs::set_permissions(&paths.socket, fs::Permissions::from_mode(0o666));
    listener.set_nonblocking(true).ok();
    install_signals(&[libc::SIGTERM, libc::SIGINT, libc::SIGHUP]);

    let socket_path = paths.socket.clone();
    let mut eng = Engine::new(paths, 2.0);
    eng.auto_rate_if_needed();
    if !quiet {
        let v = eng.view("daemon");
        eprintln!("wattlite: measuring every {} s with: {}", eng.interval, if v.sensors.is_empty() { "no sensors".into() } else { v.sensors.clone() });
        eprintln!("wattlite: other parts estimated at {:.0} W ({})", eng.model.other, eng.model.other_why);
        for w in &v.warnings {
            eprintln!("wattlite: {w}");
        }
        eng.messages.retain(|m| m.starts_with("Couldn't"));
    }

    let mut next = sys::mono() + eng.interval;
    let lfd = listener.as_raw_fd();
    loop {
        let now = sys::mono();
        let mut wait = next - now;
        if let Some(p) = eng.plug_due_in() {
            wait = wait.min(p);
        }
        let mut pfd = libc::pollfd { fd: lfd, events: libc::POLLIN, revents: 0 };
        let ms = (wait.max(0.0) * 1000.0).ceil() as i32;
        let r = unsafe { libc::poll(&mut pfd, 1, ms) };

        match take_signal() {
            libc::SIGTERM | libc::SIGINT => break,
            libc::SIGHUP => eng.reload(),
            _ => {}
        }
        if r > 0 && pfd.revents & libc::POLLIN != 0 {
            while let Ok((stream, _)) = listener.accept() {
                serve(&mut eng, stream);
            }
        }
        let now = sys::mono();
        if now >= next {
            eng.tick();
            next += eng.interval;
            if next < now {
                next = now + eng.interval; // fell behind (suspend, heavy load)
            }
        }
        if eng.plug_due_in().is_some_and(|d| d <= 0.0) {
            eng.plug_tick();
        }
    }
    eng.save();
    let _ = fs::remove_file(&socket_path);
    0
}

fn peer_uid(s: &UnixStream) -> Option<u32> {
    unsafe {
        let mut cred: libc::ucred = std::mem::zeroed();
        let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
        let r = libc::getsockopt(s.as_raw_fd(), libc::SOL_SOCKET, libc::SO_PEERCRED, &mut cred as *mut _ as *mut libc::c_void, &mut len);
        (r == 0).then_some(cred.uid)
    }
}

fn serve(eng: &mut Engine, mut stream: UnixStream) {
    stream.set_nonblocking(false).ok();
    stream.set_read_timeout(Some(Duration::from_millis(300))).ok();
    stream.set_write_timeout(Some(Duration::from_millis(300))).ok();
    let mut line = String::new();
    {
        let mut r = BufReader::new((&stream).take(512));
        if r.read_line(&mut line).is_err() {
            return;
        }
    }
    let words: Vec<&str> = line.split_whitespace().collect();
    let may_change = peer_uid(&stream).is_some_and(|u| u == 0 || u == unsafe { libc::geteuid() });
    let reply = match words.as_slice() {
        [] | ["GET"] => eng.view("daemon").to_text(),
        _ if !may_change => "err=only root (sudo) can change the running service\n".into(),
        ["RATE", "SET", r, rest @ ..] => answer(r.parse::<f64>().map_err(|_| "bad number".to_string()).and_then(|r| eng.set_rate(r, rest.first().copied()))),
        ["RATE", "DETECT"] => answer(eng.detect_rate()),
        ["CAL", "ADD", w] => answer(w.parse::<f64>().map_err(|_| "bad number".to_string()).and_then(|w| eng.calibrate_add(w))),
        ["CAL", "RESET"] => answer(eng.calibrate_reset()),
        ["RELOAD"] => {
            eng.reload();
            "ok=Reloaded the config.\n".into()
        }
        _ => "err=unknown command\n".into(),
    };
    let _ = stream.write_all(reply.as_bytes());
}

fn answer(r: Result<String, String>) -> String {
    match r {
        Ok(m) => format!("ok={m}\n"),
        Err(e) => format!("err={e}\n"),
    }
}

/// Ask a running daemon. Returns None when nothing is listening.
pub fn request(cmd: &str) -> Option<(String, std::path::PathBuf)> {
    for path in sys::client_sockets() {
        let Ok(mut s) = UnixStream::connect(&path) else { continue };
        s.set_read_timeout(Some(Duration::from_secs(8))).ok();
        if s.write_all(cmd.as_bytes()).is_err() || s.write_all(b"\n").is_err() {
            continue;
        }
        let mut out = String::new();
        if s.read_to_string(&mut out).is_ok() && !out.is_empty() {
            return Some((out, path));
        }
    }
    None
}

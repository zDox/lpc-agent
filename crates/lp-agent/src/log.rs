//! Tiny rotating file logger (`agent.log`, 1 MiB, one `.1` backup). Also echoes to stderr when
//! enabled (console runs).

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;

const MAX_BYTES: u64 = 1 << 20;

struct Sink {
    path: Option<PathBuf>,
    file: Option<File>,
    written: u64,
    echo: bool,
}

static SINK: Mutex<Sink> = Mutex::new(Sink {
    path: None,
    file: None,
    written: 0,
    echo: false,
});

fn open(path: &PathBuf) -> Option<File> {
    if let Some(d) = path.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    OpenOptions::new().create(true).append(true).open(path).ok()
}

/// Start logging to `path`; `echo` also prints to stderr.
pub fn init(path: PathBuf, echo: bool) {
    let mut s = SINK.lock().unwrap_or_else(|e| e.into_inner());
    s.written = std::fs::metadata(&path).map_or(0, |m| m.len());
    s.file = open(&path);
    s.path = Some(path);
    s.echo = echo;
}

/// Close the file for good (it is about to be deleted).
pub fn close() {
    let mut s = SINK.lock().unwrap_or_else(|e| e.into_inner());
    s.file = None;
    s.path = None;
}

fn stamp() -> String {
    let ms = crate::clock::local_ms();
    let secs = ms.div_euclid(1000);
    let (h, m, s) = ((secs / 3600) % 24, (secs / 60) % 60, secs % 60);
    format!(
        "{} {h:02}:{m:02}:{s:02}.{:03}Z",
        secs / 86400,
        ms.rem_euclid(1000)
    )
}

pub fn line(level: &str, msg: &str) {
    let text = format!("{} {level} {msg}\n", stamp());
    let mut s = SINK.lock().unwrap_or_else(|e| e.into_inner());
    if s.echo {
        eprint!("{text}");
    }
    if s.written + text.len() as u64 > MAX_BYTES
        && let Some(p) = s.path.clone()
    {
        s.file = None;
        let mut bak = p.clone().into_os_string();
        bak.push(".1");
        let _ = std::fs::rename(&p, PathBuf::from(bak));
        s.file = open(&p);
        s.written = 0;
    }
    if let Some(f) = s.file.as_mut()
        && f.write_all(text.as_bytes()).is_ok()
    {
        s.written += text.len() as u64;
    }
}

#[macro_export]
macro_rules! info {
    ($($a:tt)*) => { $crate::log::line("INFO", &format!($($a)*)) };
}
#[macro_export]
macro_rules! warn_ {
    ($($a:tt)*) => { $crate::log::line("WARN", &format!($($a)*)) };
}

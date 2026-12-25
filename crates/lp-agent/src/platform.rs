//! Platform glue. Windows: DXGI adapter query, console handling, tray/hotkey message loop
//! (`win.rs`). Elsewhere: stubs so the whole agent still builds and the logic is testable.

#[cfg(not(windows))]
use crate::agent::Core;
#[cfg(not(windows))]
use std::sync::Arc;
#[cfg(not(windows))]
use std::sync::mpsc::Sender;
#[cfg(not(windows))]
use std::time::Instant;

#[cfg(windows)]
pub use crate::win::{
    ask, attach_console, claim_single_instance, dpi_aware, release_single_instance, run_ui, tell,
};

#[cfg(windows)]
pub use crate::win_audio::{can_separate, capture_audio};

/// No loopback capture outside Windows: clips have no sound.
#[cfg(not(windows))]
pub fn capture_audio(
    _source: &crate::audio::Source,
    _clock: &crate::clock::Clock,
    _ring: &crate::audio::SharedAudio,
    _stop: &std::sync::atomic::AtomicBool,
) {
}

#[cfg(windows)]
pub use crate::win_screen::monitors;

#[cfg(not(windows))]
pub fn monitors() -> Vec<crate::screen::Monitor> {
    Vec::new()
}

#[cfg(windows)]
pub fn eyes() -> crate::win_screen::WinEyes {
    crate::win_screen::WinEyes::default()
}

/// Sees nothing.
#[cfg(not(windows))]
pub struct NoEyes;

#[cfg(not(windows))]
impl crate::screen::Eyes for NoEyes {
    fn foreground(&mut self) -> Option<crate::screen::Foreground> {
        None
    }
    fn monitors(&mut self) -> Vec<crate::screen::Monitor> {
        Vec::new()
    }
    fn find_process(&mut self, _: &[String], _: u32) -> Option<u32> {
        None
    }
}

#[cfg(not(windows))]
pub fn eyes() -> NoEyes {
    NoEyes
}

#[cfg(not(windows))]
pub fn dpi_aware() {}

#[cfg(windows)]
use crate::win_info::shell_open;
#[cfg(windows)]
pub use crate::win_info::{delete_own_exe, desktop_dir, pc_facts, set_autostart};

#[cfg(not(windows))]
pub fn pc_facts(_: &std::path::Path) -> crate::check::PcFacts {
    crate::check::PcFacts::default()
}

#[cfg(not(windows))]
pub fn desktop_dir() -> Option<std::path::PathBuf> {
    None
}

#[cfg(not(windows))]
pub fn delete_own_exe() {}

#[cfg(not(windows))]
pub fn release_single_instance() {}

#[cfg(not(windows))]
pub fn set_autostart(_: Option<&str>) -> Result<(), String> {
    Ok(())
}

#[cfg(not(windows))]
fn shell_open(_: &str) {}

/// May the shell open this address? Only web pages and checked Steam join links: anything else
/// (`file:`, `ms-msdt:`, `\\host\share\x.exe`, a program path) would let whoever sent it
/// start a program on this PC.
pub fn safe_url(url: &str) -> bool {
    let lower = url.get(..8).unwrap_or(url).to_ascii_lowercase();
    let web = (lower.starts_with("http://") || lower.starts_with("https://"))
        && url.len() <= 2000
        && !url.chars().any(|c| c.is_control() || c == ' ' || c == '"');
    web || crate::state::safe_join_url(url)
}

/// Open a web page or a Steam join link in the default program; refuses anything else.
pub fn open_url(url: &str) {
    if safe_url(url) {
        shell_open(url);
    } else {
        crate::warn_!("refused to open a link that is not a web page");
    }
}

/// Open a file the agent wrote itself (test clip, check report).
pub fn open_file(path: &std::path::Path) {
    if path.is_absolute() && path.is_file() {
        shell_open(&path.to_string_lossy());
    } else {
        crate::warn_!("cannot open {}: not a file", path.display());
    }
}

#[cfg(not(windows))]
pub fn ask(_: &str, _: &str) -> bool {
    false
}

#[cfg(not(windows))]
pub fn tell(_: &str, _: &str) {}

#[cfg(not(windows))]
pub fn can_separate() -> Result<(), String> {
    Err("only on Windows".into())
}

#[cfg(not(windows))]
pub fn claim_single_instance() -> bool {
    true
}

#[cfg(not(windows))]
pub fn attach_console() {}

/// Non-Windows: no tray, just keep the agent alive until quit.
#[cfg(not(windows))]
pub fn run_ui(core: &Arc<Core>, _hotkey_tx: Sender<Instant>) {
    while !core.quit.load(std::sync::atomic::Ordering::Relaxed) {
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
}

#[cfg(test)]
mod tests {
    use super::safe_url;

    #[test]
    fn only_web_pages_and_join_links_open() {
        assert!(safe_url("http://lanserver.lan/me#c=abc"));
        assert!(safe_url("HTTPS://lanserver.lan/pair#k=x"));
        assert!(safe_url("steam://connect/192.168.1.5:27015"));
        for bad in [
            "C:\\Windows\\System32\\cmd.exe",
            "\\\\host\\share\\x.exe",
            "file:///C:/x.exe",
            "ms-msdt:/id PCWDiagnostic",
            "search-ms:query=x",
            "http://x/\" calc",
            "http",
            "",
        ] {
            assert!(!safe_url(bad), "{bad}");
        }
    }
}

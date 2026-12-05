//! Traces on the player's PC: start with Windows (only until the party is over) and "Remove", which
//! takes everything away again (brief §3f decision 11).

use crate::config::Paths;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// 2027-01-11 00:00 in Berlin: 2027-01-10 is the last day with autostart.
pub const AUTOSTART_END_MS: i64 = 1_799_622_000_000;

/// Argument of the autostart entry: such a start ends at once when the party is over.
pub const AUTOSTART_ARG: &str = "--autostart";

pub fn party_over(now_ms: i64) -> bool {
    now_ms >= AUTOSTART_END_MS
}

pub fn autostart_command(exe: &Path) -> String {
    format!("\"{}\" {AUTOSTART_ARG}", exe.display())
}

/// Called on every start: paired PCs start the agent with Windows, until the party is over.
pub fn refresh_autostart(paired: bool, now_ms: i64) {
    let want = (paired && !party_over(now_ms))
        .then(std::env::current_exe)
        .and_then(Result::ok)
        .map(|e| autostart_command(&e));
    if let Err(e) = crate::platform::set_autostart(want.as_deref()) {
        crate::warn_!("autostart: {e}");
    }
}

/// What the agent created, and nothing else: the folders may have been chosen by hand.
fn own_files(paths: &Paths, exe: Option<&Path>, report: Option<PathBuf>) -> Vec<PathBuf> {
    let d = &paths.data_dir;
    let c = &paths.config_dir;
    let mut v = vec![
        d.join("clips"),
        d.join("bin"),
        paths.mods_dir(),
        d.join("check.ts"),
        d.join("settings.json"),
        d.join("settings.tmp"),
        c.join("device.toml"),
        c.join("device.tmp"),
        c.join("agent.toml"),
        d.join("agent.log.1"),
        d.join("agent.log"),
    ];
    v.push(crate::agent::test_clip_file(paths));
    v.extend(crate::update::data_files(paths));
    if let Some(exe) = exe {
        v.extend(exe.parent().map(|d| d.join("lpc-agent.toml")));
        v.extend(crate::update::program_files(exe));
    }
    v.extend(report);
    v
}

/// Delete the files (retrying while something still holds them), then the folders if they are empty.
/// Returns what is left.
pub fn erase(paths: &Paths, exe: Option<&Path>, report: Option<PathBuf>) -> Vec<PathBuf> {
    let mut left = own_files(paths, exe, report);
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        left.retain(|p| {
            if p.is_dir() {
                let _ = std::fs::remove_dir_all(p);
            } else {
                let _ = std::fs::remove_file(p);
            }
            p.exists()
        });
        if left.is_empty() || Instant::now() > until {
            break;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    let _ = std::fs::remove_dir(&paths.data_dir); // only succeeds if empty
    let _ = std::fs::remove_dir(&paths.config_dir);
    left
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn last_day_is_the_tenth() {
        let hour = 3_600_000;
        assert!(!party_over(AUTOSTART_END_MS - hour));
        assert!(party_over(AUTOSTART_END_MS));
        assert_eq!(
            autostart_command(Path::new("C:/My Files/lpc-agent.exe")),
            "\"C:/My Files/lpc-agent.exe\" --autostart"
        );
    }

    #[test]
    fn erase_takes_only_our_files() {
        let dir = std::env::temp_dir().join(format!("lpc-erase-{}", std::process::id()));
        let paths = Paths {
            config_dir: dir.join("cfg"),
            data_dir: dir.join("data"),
        };
        std::fs::create_dir_all(paths.data_dir.join("clips")).unwrap();
        std::fs::create_dir_all(&paths.config_dir).unwrap();
        for f in ["clips/a.mp4", "agent.log", "holiday.jpg"] {
            std::fs::write(paths.data_dir.join(f), "x").unwrap();
        }
        std::fs::write(paths.config_dir.join("device.toml"), "x").unwrap();
        assert!(erase(&paths, None, None).is_empty());
        assert!(!paths.config_dir.exists());
        let left: Vec<_> = std::fs::read_dir(&paths.data_dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name())
            .collect();
        assert_eq!(left, ["holiday.jpg"]);
        std::fs::remove_dir_all(dir).unwrap();
    }
}

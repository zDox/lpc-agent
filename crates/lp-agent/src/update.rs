//! Self-update (brief §3f decision 13). The controller offers a newer version; the agent checks the
//! signature (made on the host's laptop, public key built in), swaps its own exe between games and
//! starts the new one. The **old process stays** until the new one has reached the controller, and
//! puts itself back if that does not happen, so the rollback never depends on the new version.

use crate::config::Paths;
use ed25519_dalek::{Signature, VerifyingKey};
use lp_api::AgentRelease;
use serde::{Deserialize, Serialize};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Child;
use std::time::{Duration, Instant};

/// `LPC_VERSION` at build time, else the crate's version.
pub const VERSION: &str = match option_env!("LPC_VERSION") {
    Some(v) => v,
    None => env!("CARGO_PKG_VERSION"),
};

/// Argument for the new version's first start.
pub const UPDATED_ARG: &str = "--updated";

const KEY_HEX: &str = include_str!("../update-key.pub");
const MAX_TRIES: u32 = 3;
/// The new version must reach the controller within this time.
const TRIAL: Duration = Duration::from_secs(120);

fn hex<const N: usize>(s: &str) -> Option<[u8; N]> {
    let s = s.trim();
    if s.len() != 2 * N || !s.is_ascii() {
        return None;
    }
    let mut out = [0; N];
    for (i, b) in out.iter_mut().enumerate() {
        *b = u8::from_str_radix(&s[2 * i..2 * i + 2], 16).ok()?;
    }
    Some(out)
}

fn parse(v: &str) -> Option<[u32; 3]> {
    let mut it = v.split('.').map(str::parse::<u32>);
    let out = [it.next()?.ok()?, it.next()?.ok()?, it.next()?.ok()?];
    it.next().is_none().then_some(out)
}

/// Strictly newer: an old, correctly signed version cannot be forced on anyone.
pub fn is_newer(offered: &str, mine: &str) -> bool {
    matches!((parse(offered), parse(mine)), (Some(o), Some(m)) if o > m)
}

/// The signature covers the version as well, so an old exe cannot pose as a new one.
pub fn verify(r: &AgentRelease, exe: &[u8]) -> Result<(), String> {
    verify_with(KEY_HEX, r, exe)
}

fn verify_with(key: &str, r: &AgentRelease, exe: &[u8]) -> Result<(), String> {
    let key = hex::<32>(key)
        .and_then(|k| VerifyingKey::from_bytes(&k).ok())
        .ok_or("bad built-in key")?;
    let sig = hex::<64>(&r.signature).ok_or("unreadable signature")?;
    let mut msg = format!("lpc-agent {}\n", r.version).into_bytes();
    msg.extend_from_slice(exe);
    key.verify_strict(&msg, &Signature::from_bytes(&sig))
        .map_err(|_| "wrong signature".to_string())
}

/// Tries of one version; kept over restarts.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Tries {
    version: String,
    tries: u32,
}

fn tries_file(p: &Paths) -> PathBuf {
    p.data_dir.join("update.json")
}

/// Written by the new version once it has reached the controller.
fn ok_file(p: &Paths) -> PathBuf {
    p.data_dir.join("update-ok")
}

/// Everything the update keeps in the data folder (for "Remove").
pub fn data_files(p: &Paths) -> [PathBuf; 2] {
    [tries_file(p), ok_file(p)]
}

fn tries(p: &Paths, version: &str) -> u32 {
    std::fs::read(tries_file(p))
        .ok()
        .and_then(|b| serde_json::from_slice::<Tries>(&b).ok())
        .filter(|t| t.version == version)
        .map_or(0, |t| t.tries)
}

/// How long to wait before (again) trying this version; `None` = not any more.
pub fn wait_before(p: &Paths, version: &str) -> Option<Duration> {
    let n = tries(p, version);
    (n < MAX_TRIES).then(|| Duration::from_secs(300) * n)
}

/// `lpc-agent.exe` + `.old` etc. in the same folder, so that renaming always works.
fn beside(exe: &Path, ext: &str) -> PathBuf {
    let mut s = OsString::from(exe);
    s.push(".");
    s.push(ext);
    PathBuf::from(s)
}

pub fn program_files(exe: &Path) -> [PathBuf; 3] {
    ["new", "old", "bad"].map(|e| beside(exe, e))
}

/// Put a verified exe next to ours.
pub fn stage(exe: &Path, bytes: &[u8]) -> Result<(), String> {
    let new = beside(exe, "new");
    std::fs::write(&new, bytes).map_err(|e| format!("{}: {e}", new.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&new, std::fs::Permissions::from_mode(0o755));
    }
    Ok(())
}

/// Reached the controller: the old version may go. Cheap when there is nothing to do.
pub fn confirm(p: &Paths) {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    if !program_files(&exe).iter().any(|f| f.exists()) {
        return;
    }
    let _ = std::fs::write(ok_file(p), VERSION);
    let _ = std::fs::remove_file(tries_file(p)).ok();
    let _ = std::thread::Builder::new()
        .name("tidy".into())
        .spawn(move || {
            // the old process needs a moment to notice and end
            for _ in 0..30 {
                let left = program_files(&exe)
                    .iter()
                    .filter(|f| std::fs::remove_file(f).is_err() && f.exists())
                    .count();
                if left == 0 {
                    return;
                }
                std::thread::sleep(Duration::from_secs(1));
            }
        });
}

#[derive(Debug, PartialEq, Eq)]
enum Trial {
    Good,
    /// The player closed it: leave everything as it is.
    Quit,
    Bad(String),
}

fn watch(child: &mut Child, ok: &Path, limit: Duration) -> Trial {
    let until = Instant::now() + limit;
    loop {
        if ok.exists() {
            return Trial::Good;
        }
        match child.try_wait() {
            Ok(Some(s)) if s.success() => return Trial::Quit,
            Ok(Some(s)) => return Trial::Bad(format!("it ended with {s}")),
            _ if Instant::now() >= until => {
                let _ = child.kill();
                let _ = child.wait();
                return Trial::Bad("it did not reach the controller".into());
            }
            _ => std::thread::sleep(Duration::from_millis(250)),
        }
    }
}

/// Swap, start the new version and watch it. `exe`: our own path, taken before anything is renamed
/// (Windows keeps reporting the old name afterwards). Nothing of the agent may run any more.
/// Returns whether the old version has to be started again (it is back at `exe` then).
fn swap_and_watch(p: &Paths, exe: &Path, version: &str, limit: Duration) -> bool {
    let [new, old, bad] = program_files(exe);
    let t = Tries {
        version: version.to_string(),
        tries: tries(p, version) + 1,
    };
    if let Err(e) = std::fs::write(tries_file(p), serde_json::to_vec(&t).unwrap_or_default()) {
        crate::warn_!("update: {e}"); // without the count it could go on forever
        return true;
    }
    let _ = std::fs::remove_file(ok_file(p));
    let _ = std::fs::remove_file(&old);
    if let Err(e) = std::fs::rename(exe, &old) {
        crate::warn_!("update: cannot move the old version away: {e}");
        return true;
    }
    let trial = match std::fs::rename(&new, exe)
        .and_then(|()| crate::proc::detached(exe).arg(UPDATED_ARG).spawn())
    {
        Ok(mut child) => watch(&mut child, &ok_file(p), limit),
        Err(e) => Trial::Bad(format!("cannot start it: {e}")),
    };
    match trial {
        Trial::Good | Trial::Quit => {
            crate::info!("update to {version}: {trial:?}");
            false
        }
        Trial::Bad(why) => {
            crate::warn_!("update to {version} failed, going back: {why}");
            let _ = std::fs::remove_file(&bad);
            // a just ended exe can be locked for a moment (virus scanner)
            for _ in 0..40 {
                if !exe.exists() || std::fs::rename(exe, &bad).is_ok() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(250));
            }
            if let Err(e) = std::fs::rename(&old, exe) {
                crate::warn_!("update: cannot go back: {e}");
                // start the old one under its other name rather than not at all
                let _ = crate::proc::detached(&old).spawn();
                return false;
            }
            let _ = std::fs::remove_file(&bad);
            true
        }
    }
}

/// The last thing `main` does when an update is staged.
pub fn apply(p: &Paths, exe: &Path, version: &str) {
    crate::info!("updating from {VERSION} to {version}");
    crate::platform::release_single_instance();
    if swap_and_watch(p, exe, version, TRIAL)
        && let Err(e) = crate::proc::detached(exe).spawn()
    {
        crate::warn_!("cannot start the old version again: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};

    #[test]
    fn versions() {
        assert!(is_newer("0.2.0", "0.1.9"));
        assert!(is_newer("0.10.0", "0.9.9"));
        for (o, m) in [
            ("0.1.0", "0.1.0"),
            ("0.1.0", "0.2.0"),
            ("x", "0.1.0"),
            ("1.0", "0.1.0"),
            ("1.0.0.0", "0.1.0"),
        ] {
            assert!(!is_newer(o, m), "{o} {m}");
        }
        assert!(parse(VERSION).is_some());
    }

    #[test]
    fn only_our_signature_for_exactly_this_version_and_file() {
        let sk = SigningKey::from_bytes(&[7; 32]);
        let to_hex = |b: &[u8]| b.iter().map(|x| format!("{x:02x}")).collect::<String>();
        let key = to_hex(sk.verifying_key().as_bytes());
        let mut r = AgentRelease {
            version: "1.2.3".into(),
            signature: to_hex(&sk.sign(b"lpc-agent 1.2.3\nEXE").to_bytes()),
        };
        assert_eq!(verify_with(&key, &r, b"EXE"), Ok(()));
        assert!(verify_with(&key, &r, b"EXF").is_err());
        assert!(verify(&r, b"EXE").is_err(), "not the built-in key");
        r.version = "1.2.4".into();
        assert!(verify_with(&key, &r, b"EXE").is_err());
        r.signature = "zz".into();
        assert!(verify_with(&key, &r, b"EXE").is_err());
        assert!(hex::<32>(KEY_HEX).is_some_and(|k| VerifyingKey::from_bytes(&k).is_ok()));
    }

    #[cfg(unix)]
    fn setup(name: &str, new: &str) -> (Paths, PathBuf) {
        let dir = std::env::temp_dir().join(format!("lpc-upd-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let p = Paths {
            config_dir: dir.clone(),
            data_dir: dir.clone(),
        };
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("agent");
        std::fs::write(&exe, "OLD").unwrap();
        stage(
            &exe,
            format!("#!/bin/sh\ncd {}\n{new}\n", dir.display()).as_bytes(),
        )
        .unwrap();
        (p, exe)
    }

    #[cfg(unix)]
    #[test]
    fn good_version_stays() {
        let (p, exe) = setup("good", "echo 9.9.9 > update-ok; sleep 1");
        assert!(!swap_and_watch(&p, &exe, "9.9.9", Duration::from_secs(5)));
        assert!(std::fs::read_to_string(&exe).unwrap().starts_with("#!"));
        std::fs::remove_dir_all(&p.data_dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn crashing_or_lost_version_goes_back_and_is_given_up_after_three_tries() {
        for (n, script) in [
            ("crash", "exit 3"),
            ("lost", "exec sleep 30"),
            ("broken", ""),
        ] {
            let (p, exe) = setup(n, script);
            if n == "broken" {
                stage(&exe, b"\x7fELF nonsense").unwrap();
            }
            for i in 0..3 {
                assert_eq!(wait_before(&p, "9.9.9"), Some(Duration::from_secs(300 * i)));
                let body = std::fs::read(beside(&exe, "new")).unwrap();
                assert!(swap_and_watch(
                    &p,
                    &exe,
                    "9.9.9",
                    Duration::from_millis(600)
                ));
                assert_eq!(std::fs::read_to_string(&exe).unwrap(), "OLD");
                assert!(program_files(&exe).iter().all(|f| !f.exists()));
                stage(&exe, &body).unwrap();
            }
            assert_eq!(wait_before(&p, "9.9.9"), None);
            assert_eq!(wait_before(&p, "9.9.10"), Some(Duration::ZERO));
            std::fs::remove_dir_all(&p.data_dir).unwrap();
        }
    }
}

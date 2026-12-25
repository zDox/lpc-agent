//! Host mods → controller (brief §3f decision 14): a mod appends one JSON object per line to
//! `<data dir>/mods/<game>/<any name>.jsonl`; this module forwards new lines untouched (Among Us
//! lines are encrypted for the controller) and remembers how far the controller has confirmed.
//!
//! Rules for mods: UTF-8, one object per line, every line has its own id, open-append-close per
//! line (or a shared handle), a new file per game session. Times are the PC's clock.

use lp_api::ModBatch;
use std::collections::BTreeMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// Games whose mods write files. The folders must exist before the mod: Lua cannot create them.
pub const GAMES: [&str; 3] = ["among_us", "peak", "chained"];

const MAX_LINES: usize = 200;
const MAX_READ: usize = 256 * 1024;
/// The controller refuses longer lines (400), which would block the file for good: skip them here.
const MAX_LINE: usize = 64 * 1024;
/// A completely sent file is deleted when it has been quiet this long …
const IDLE: Duration = Duration::from_secs(600);
/// … or this long if the mod has started a newer one.
const IDLE_REPLACED: Duration = Duration::from_secs(60);

pub struct ModFiles {
    root: PathBuf,
    /// `<game>/<file>` → confirmed bytes.
    sent: BTreeMap<String, u64>,
}

struct Found {
    game: &'static str,
    name: String,
    path: PathBuf,
    len: u64,
    quiet: Duration,
}

/// Complete lines from `from`, and the position after them. An endless line without a break is
/// skipped, so a broken mod cannot block the rest.
fn read_lines(path: &Path, from: u64) -> std::io::Result<(Vec<String>, u64)> {
    let mut f = std::fs::File::open(path)?;
    f.seek(SeekFrom::Start(from))?;
    let mut buf = Vec::new();
    f.take(MAX_READ as u64).read_to_end(&mut buf)?;
    let mut lines = Vec::new();
    let mut used = 0;
    for part in buf.split_inclusive(|b| *b == b'\n') {
        if part.last() != Some(&b'\n') || lines.len() == MAX_LINES {
            break;
        }
        used += part.len();
        let s = String::from_utf8_lossy(part);
        let s = s.trim_start_matches('\u{feff}').trim();
        if s.len() > MAX_LINE {
            crate::warn_!("{}: line of {} bytes skipped", path.display(), s.len());
        } else if !s.is_empty() {
            lines.push(s.to_string());
        }
    }
    if used == 0 && buf.len() == MAX_READ {
        crate::warn_!("{}: line too long, skipped", path.display());
        used = buf.len();
    }
    Ok((lines, from + used as u64))
}

impl ModFiles {
    pub fn new(root: PathBuf) -> std::io::Result<Self> {
        for g in GAMES {
            std::fs::create_dir_all(root.join(g))?;
        }
        let sent = std::fs::read(root.join("sent.json"))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        Ok(Self { root, sent })
    }

    /// The controller's public key for a host mod that seals its lines (Among Us): written to
    /// `<root>/<game>/controller-key.pem` next to the mod's files; only when it differs (a new
    /// controller key replaces the old one, the mod re-reads the file per line). `Ok(true)` =
    /// written. Not a `.jsonl`, so it is never forwarded.
    pub fn write_controller_key(root: &Path, game: &str, pem: &str) -> std::io::Result<bool> {
        let dir = root.join(game);
        let file = dir.join("controller-key.pem");
        if pem.trim().is_empty() || !pem.contains("PUBLIC KEY") {
            return Err(std::io::Error::other("not a public key"));
        }
        if std::fs::read_to_string(&file).is_ok_and(|old| old == pem) {
            return Ok(false);
        }
        std::fs::create_dir_all(&dir)?;
        let tmp = dir.join("controller-key.tmp");
        std::fs::write(&tmp, pem)?;
        std::fs::rename(&tmp, &file)?;
        Ok(true)
    }

    fn save(&self) {
        let tmp = self.root.join("sent.tmp");
        let r = serde_json::to_vec(&self.sent)
            .map_err(std::io::Error::other)
            .and_then(|b| std::fs::write(&tmp, b))
            .and_then(|()| std::fs::rename(&tmp, self.root.join("sent.json")));
        if let Err(e) = r {
            crate::warn_!("mod files: {e}");
        }
    }

    fn files(&self) -> Vec<Found> {
        let mut v = Vec::new();
        for game in GAMES {
            let Ok(rd) = std::fs::read_dir(self.root.join(game)) else {
                continue;
            };
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                // the file itself, not the directory entry: Windows updates the entry's size late
                let Ok(m) = std::fs::metadata(e.path()) else {
                    continue;
                };
                if !name.ends_with(".jsonl") || !m.is_file() {
                    continue;
                }
                let quiet = m
                    .modified()
                    .ok()
                    .and_then(|t| SystemTime::now().duration_since(t).ok())
                    .unwrap_or_default();
                v.push(Found {
                    game,
                    path: e.path(),
                    name,
                    len: m.len(),
                    quiet,
                });
            }
        }
        v.sort_by(|a, b| a.game.cmp(b.game).then(b.quiet.cmp(&a.quiet)));
        v
    }

    /// Send everything new, oldest file first. `send` returns `Ok` once the controller has stored the
    /// batch; after an error nothing is marked as sent and the next call starts there again.
    /// `offset_ms`: controller clock − PC clock.
    pub fn step<E>(
        &mut self,
        offset_ms: i64,
        send: &mut dyn FnMut(&ModBatch) -> Result<(), E>,
    ) -> Result<usize, E> {
        let files = self.files();
        let mut n = 0;
        for f in &files {
            let key = format!("{}/{}", f.game, f.name);
            let mut at = self.sent.get(&key).copied().unwrap_or(0);
            if at > f.len {
                at = 0; // started over under the same name; ids make repeats harmless
            }
            while at < f.len {
                let Ok((lines, next)) = read_lines(&f.path, at) else {
                    break;
                };
                if next == at {
                    break; // the mod is still writing this line
                }
                if !lines.is_empty() {
                    n += lines.len();
                    send(&ModBatch {
                        game: f.game.to_string(),
                        file: f.name.clone(),
                        offset_ms,
                        lines,
                    })?;
                }
                at = next;
                self.sent.insert(key.clone(), at);
                self.save();
            }
        }
        self.tidy(&files);
        Ok(n)
    }

    fn tidy(&mut self, files: &[Found]) {
        let before = self.sent.len();
        for f in files {
            let key = format!("{}/{}", f.game, f.name);
            let newer = files
                .iter()
                .any(|o| o.game == f.game && o.name != f.name && o.quiet < f.quiet);
            let idle = if newer { IDLE_REPLACED } else { IDLE };
            let done = self.sent.get(&key) == Some(&f.len);
            if done && f.quiet >= idle && std::fs::remove_file(&f.path).is_ok() {
                crate::info!("mod file {key} sent and deleted");
                self.sent.remove(&key);
            }
        }
        // forget files that somebody else deleted
        let root = self.root.clone();
        self.sent.retain(|k, _| root.join(k).exists());
        if self.sent.len() != before {
            self.save();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn dir(n: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("lpc-mod-{n}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    fn append(p: &Path, s: &str) {
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(p)
            .unwrap();
        f.write_all(s.as_bytes()).unwrap();
    }

    fn age(p: &Path, s: u64) {
        let f = std::fs::OpenOptions::new().write(true).open(p).unwrap();
        f.set_modified(SystemTime::now() - Duration::from_secs(s))
            .unwrap();
    }

    #[test]
    fn controller_key_is_written_where_the_mod_reads_it_and_refreshed() {
        let d = dir("key");
        let a = "-----BEGIN PUBLIC KEY-----\nAAA\n-----END PUBLIC KEY-----\n";
        let b = "-----BEGIN PUBLIC KEY-----\nBBB\n-----END PUBLIC KEY-----\n";
        assert!(ModFiles::write_controller_key(&d, "among_us", a).unwrap());
        assert!(!ModFiles::write_controller_key(&d, "among_us", a).unwrap());
        assert_eq!(
            std::fs::read_to_string(d.join("among_us/controller-key.pem")).unwrap(),
            a
        );
        assert!(ModFiles::write_controller_key(&d, "among_us", b).unwrap());
        assert_eq!(
            std::fs::read_to_string(d.join("among_us/controller-key.pem")).unwrap(),
            b
        );
        assert!(ModFiles::write_controller_key(&d, "among_us", "garbage").is_err());
        // never forwarded as a mod file
        let mut m = ModFiles::new(d.clone()).unwrap();
        assert_eq!(m.step::<()>(0, &mut |_| Ok(())), Ok(0));
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn only_complete_lines_and_each_once_also_after_a_restart() {
        let d = dir("lines");
        let mut m = ModFiles::new(d.clone()).unwrap();
        let f = d.join("peak/run1.jsonl");
        append(&f, "{\"id\":1}\r\n\n{\"id\":2}\n{\"id\":");
        let mut got: Vec<String> = Vec::new();
        let mut take = |b: &ModBatch| -> Result<(), ()> {
            assert_eq!((b.game.as_str(), b.offset_ms), ("peak", 42));
            got.extend(b.lines.iter().cloned());
            Ok(())
        };
        assert_eq!(m.step(42, &mut take), Ok(2));
        assert_eq!(m.step(42, &mut take), Ok(0));
        append(&f, "3}\n");
        let mut m = ModFiles::new(d.clone()).unwrap(); // agent restarted
        assert_eq!(m.step(42, &mut take), Ok(1));
        assert_eq!(got, ["{\"id\":1}", "{\"id\":2}", "{\"id\":3}"]);
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn nothing_is_lost_while_the_controller_is_away() {
        let d = dir("away");
        let mut m = ModFiles::new(d.clone()).unwrap();
        let f = d.join("chained/a.jsonl");
        for i in 0..450 {
            append(&f, &format!("{i}\n"));
        }
        let mut got = Vec::new();
        let mut calls = 0;
        // the second batch fails
        let r = m.step(0, &mut |b| {
            calls += 1;
            if calls == 2 {
                return Err("down");
            }
            got.extend(b.lines.clone());
            Ok(())
        });
        assert_eq!((r, got.len()), (Err("down"), 200));
        age(&f, 5000);
        assert!(f.exists(), "unsent files stay");
        m.step::<()>(0, &mut |b| {
            got.extend(b.lines.clone());
            Ok(())
        })
        .unwrap();
        assert_eq!(got, (0..450).map(|i| i.to_string()).collect::<Vec<_>>());
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn sent_files_are_deleted_when_quiet() {
        let d = dir("tidy");
        let mut m = ModFiles::new(d.clone()).unwrap();
        let (a, b) = (d.join("among_us/a.jsonl"), d.join("among_us/b.jsonl"));
        append(&a, "1\n");
        append(&b, "2\n");
        age(&a, 120); // the mod has moved on to b
        m.step::<()>(0, &mut |_| Ok(())).unwrap();
        assert!(!a.exists() && b.exists());
        age(&b, 300);
        m.step::<()>(0, &mut |_| Ok(())).unwrap();
        assert!(b.exists(), "the newest file gets 10 minutes");
        age(&b, 700);
        m.step::<()>(0, &mut |_| Ok(())).unwrap();
        assert!(!b.exists() && m.sent.is_empty());
        // same name again: from the start
        append(&b, "3\n");
        assert_eq!(m.step::<()>(0, &mut |_| Ok(())), Ok(1));
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn endless_line_does_not_block() {
        let d = dir("long");
        let mut m = ModFiles::new(d.clone()).unwrap();
        append(
            &d.join("peak/x.jsonl"),
            &format!("{}\n{{}}\n", "x".repeat(MAX_READ + 10)),
        );
        let mut got = Vec::new();
        m.step::<()>(0, &mut |b| {
            got.extend(b.lines.clone());
            Ok(())
        })
        .unwrap();
        assert_eq!(got.last().unwrap(), "{}");
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn lines_the_controller_would_refuse_are_skipped() {
        let d = dir("big");
        let mut m = ModFiles::new(d.clone()).unwrap();
        append(
            &d.join("peak/x.jsonl"),
            &format!(
                "{{\"id\":\"a\"}}\n{}\n{{\"id\":\"b\"}}\n",
                "y".repeat(MAX_LINE + 1)
            ),
        );
        let mut got = Vec::new();
        m.step::<()>(0, &mut |b| {
            got.extend(b.lines.clone());
            Ok(())
        })
        .unwrap();
        assert_eq!(got, ["{\"id\":\"a\"}", "{\"id\":\"b\"}"]);
        std::fs::remove_dir_all(d).unwrap();
    }
}

//! On-disk clip upload queue: `<dir>/<clip>.mp4` + `<clip>.json` (attempts, next try). Survives
//! restarts; partial files are `*.part` and ignored.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

const MAX_AGE_MS: i64 = 24 * 3600 * 1000;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
struct Meta {
    attempts: u32,
    /// Local clock, ms.
    next_try_ms: i64,
    created_ms: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Pending {
    pub clip: String,
    pub path: PathBuf,
    pub attempts: u32,
}

/// Clip ids come from the controller: only allow a safe file-name alphabet.
pub fn valid_clip_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 80
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Retry delay after `attempts` failures: 5 s, 10 s, 20 s … capped at 5 min.
pub fn backoff_ms(attempts: u32) -> i64 {
    (5_000i64 << attempts.saturating_sub(1).min(6)).min(300_000)
}

pub struct Queue {
    dir: PathBuf,
}

impl Queue {
    pub fn new(dir: &Path) -> std::io::Result<Self> {
        std::fs::create_dir_all(dir)?;
        Ok(Self {
            dir: dir.to_owned(),
        })
    }

    pub fn mp4_path(&self, clip: &str) -> PathBuf {
        self.dir.join(format!("{clip}.mp4"))
    }

    /// Where a remux should write before [`Queue::commit`].
    pub fn part_path(&self, clip: &str) -> PathBuf {
        self.dir.join(format!("{clip}.mp4.part"))
    }

    fn meta_path(&self, clip: &str) -> PathBuf {
        self.dir.join(format!("{clip}.json"))
    }

    fn read_meta(&self, clip: &str) -> Option<Meta> {
        serde_json::from_slice(&std::fs::read(self.meta_path(clip)).ok()?).ok()
    }

    fn write_meta(&self, clip: &str, m: &Meta) -> std::io::Result<()> {
        let s = serde_json::to_vec(m).map_err(std::io::Error::other)?;
        std::fs::write(self.meta_path(clip), s)
    }

    /// Publish a finished `.part` file into the queue, due immediately.
    pub fn commit(&self, clip: &str, now_ms: i64) -> std::io::Result<()> {
        std::fs::rename(self.part_path(clip), self.mp4_path(clip))?;
        self.write_meta(
            clip,
            &Meta {
                attempts: 0,
                next_try_ms: now_ms,
                created_ms: now_ms,
            },
        )
    }

    /// All queued clips (due or not), oldest first by name; stale `.part` files and clips older
    /// than a day are removed.
    pub fn all(&self, now_ms: i64) -> Vec<(Pending, i64)> {
        let mut out = Vec::new();
        let Ok(rd) = std::fs::read_dir(&self.dir) else {
            return out;
        };
        for e in rd.flatten() {
            let p = e.path();
            let Some(name) = p.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if name.ends_with(".mp4.part") {
                // a crash left it behind; a live remux is far younger than a minute
                let old = e
                    .metadata()
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|t| t.elapsed().ok())
                    .is_some_and(|d| d.as_secs() > 120);
                if old {
                    let _ = std::fs::remove_file(&p);
                }
                continue;
            }
            let Some(clip) = name.strip_suffix(".mp4") else {
                continue;
            };
            if !valid_clip_id(clip) {
                continue;
            }
            let meta = self.read_meta(clip).unwrap_or(Meta {
                attempts: 0,
                next_try_ms: now_ms,
                created_ms: now_ms,
            });
            if now_ms - meta.created_ms > MAX_AGE_MS {
                self.remove(clip);
                continue;
            }
            out.push((
                Pending {
                    clip: clip.to_string(),
                    path: p,
                    attempts: meta.attempts,
                },
                meta.next_try_ms,
            ));
        }
        out.sort_by(|a, b| a.0.clip.cmp(&b.0.clip));
        out
    }

    /// Is this clip queued for upload (cut, not yet uploaded)?
    pub fn has(&self, clip: &str) -> bool {
        valid_clip_id(clip) && self.mp4_path(clip).is_file()
    }

    pub fn len(&self) -> usize {
        std::fs::read_dir(&self.dir).map_or(0, |rd| {
            rd.flatten()
                .filter(|e| e.file_name().to_str().is_some_and(|n| n.ends_with(".mp4")))
                .count()
        })
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn due(&self, now_ms: i64) -> Vec<Pending> {
        self.all(now_ms)
            .into_iter()
            .filter(|(_, t)| *t <= now_ms)
            .map(|(p, _)| p)
            .collect()
    }

    pub fn record_failure(&self, p: &Pending, now_ms: i64) -> std::io::Result<()> {
        let attempts = p.attempts + 1;
        let created = self.read_meta(&p.clip).map_or(now_ms, |m| m.created_ms);
        self.write_meta(
            &p.clip,
            &Meta {
                attempts,
                next_try_ms: now_ms + backoff_ms(attempts),
                created_ms: created,
            },
        )
    }

    /// Uploaded: out of the queue, but the video stays for the thumbnail under a `.mp4.part`
    /// name (never listed; swept after two minutes if the thumbnail thread does not delete it).
    pub fn finish(&self, clip: &str) -> Option<PathBuf> {
        let _ = std::fs::remove_file(self.meta_path(clip));
        let keep = self.dir.join(format!("{clip}.thumb.mp4.part"));
        match std::fs::rename(self.mp4_path(clip), &keep) {
            Ok(()) => Some(keep),
            Err(_) => {
                self.remove(clip);
                None
            }
        }
    }

    pub fn remove(&self, clip: &str) {
        let _ = std::fs::remove_file(self.mp4_path(clip));
        let _ = std::fs::remove_file(self.meta_path(clip));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("lp-agent-q-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn id_validation() {
        assert!(valid_clip_id("0194-abc_DEF"));
        assert!(!valid_clip_id("../x"));
        assert!(!valid_clip_id("a/b"));
        assert!(!valid_clip_id(""));
    }

    #[test]
    fn backoff_grows_and_caps() {
        assert_eq!(backoff_ms(1), 5_000);
        assert_eq!(backoff_ms(2), 10_000);
        assert_eq!(backoff_ms(3), 20_000);
        assert_eq!(backoff_ms(20), 300_000);
    }

    #[test]
    fn commit_fail_retry_remove_and_restart() {
        let d = tmp("flow");
        let q = Queue::new(&d).unwrap();
        std::fs::write(q.part_path("c1"), b"mp4").unwrap();
        assert!(q.due(1000).is_empty(), "part files are not queued");
        q.commit("c1", 1000).unwrap();
        let due = q.due(1000);
        assert_eq!(due.len(), 1);
        q.record_failure(&due[0], 1000).unwrap();
        assert!(q.due(1000).is_empty());
        assert!(
            q.due(1000 + 5_000)
                .iter()
                .any(|p| p.clip == "c1" && p.attempts == 1)
        );
        // "restart": a new Queue instance sees the same state
        let q2 = Queue::new(&d).unwrap();
        assert_eq!(q2.len(), 1);
        assert!(q2.has("c1") && !q2.has("c2") && !q2.has("../c1"));
        assert_eq!(q2.due(10_000)[0].attempts, 1);
        q2.remove("c1");
        assert!(q2.is_empty());
        std::fs::remove_dir_all(&d).ok();
    }

    #[test]
    fn mp4_without_meta_is_adopted_and_old_ones_dropped() {
        let d = tmp("adopt");
        let q = Queue::new(&d).unwrap();
        std::fs::write(q.mp4_path("orphan"), b"x").unwrap();
        assert_eq!(q.due(5).len(), 1);
        q.commit_for_test("old", 0);
        assert!(q.due(MAX_AGE_MS + 10).iter().all(|p| p.clip != "old"));
        std::fs::remove_dir_all(&d).ok();
    }

    impl Queue {
        fn commit_for_test(&self, clip: &str, now: i64) {
            std::fs::write(self.part_path(clip), b"x").unwrap();
            self.commit(clip, now).unwrap();
        }
    }

    #[test]
    fn finish_keeps_the_video_out_of_the_queue() {
        let d = tmp("finish");
        let q = Queue::new(&d).unwrap();
        std::fs::write(d.join("c1.mp4"), b"x").unwrap();
        assert_eq!(q.len(), 1);
        let kept = q.finish("c1").unwrap();
        assert!(kept.is_file());
        assert_eq!(q.len(), 0);
        assert!(q.due(i64::MAX / 2).is_empty());
        let _ = std::fs::remove_dir_all(&d);
    }
}

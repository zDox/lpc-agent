//! Is the recording really a picture? Some games (exclusive full screen, protected or HDR output)
//! give a black one although the capture "works". While the game is in front, look at 2 s of the
//! buffer every 5 s until something is visible; if it stays black, use the other way to capture.

use crate::capture::{Backend, CaptureShared};
use crate::check;
use crate::clock::Clock;
use crate::screen::GameView;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const EVERY: Duration = Duration::from_secs(5);
const LOOK_MS: i64 = 2000;

/// Black looks in a row before the first switch (15 s: longer than most black loading screens).
const FIRST_LIMIT: u32 = 3;
const MAX_LIMIT: u32 = 24;

/// What was looked at: monitor and way to capture.
type Key = (String, Backend);

pub struct Judge {
    black: u32,
    limit: u32,
    seen: Option<Key>,
}

impl Judge {
    pub fn new() -> Self {
        Self {
            black: 0,
            limit: FIRST_LIMIT,
            seen: None,
        }
    }

    /// Nothing more to find out until the monitor or the way to capture changes.
    pub fn is_settled(&self, key: &Key) -> bool {
        self.seen.as_ref() == Some(key)
    }

    /// Returns whether to use the other way now. Waits longer each time: the game may just be dark.
    pub fn look(&mut self, key: &Key, black: bool) -> bool {
        if !black {
            self.seen = Some(key.clone());
            (self.black, self.limit) = (0, FIRST_LIMIT);
            return false;
        }
        self.black += 1;
        if self.black < self.limit {
            return false;
        }
        self.black = 0;
        self.limit = (self.limit * 2).min(MAX_LIMIT);
        true
    }
}

pub struct Handle(Arc<AtomicBool>);

impl Drop for Handle {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

pub fn start(
    ffmpeg: PathBuf,
    clock: Arc<Clock>,
    shared: Arc<CaptureShared>,
    view: Arc<GameView>,
) -> Handle {
    let stop = Arc::new(AtomicBool::new(false));
    let s = stop.clone();
    let _ = std::thread::Builder::new()
        .name("black-test".into())
        .spawn(move || {
            let mut judge = Judge::new();
            let mut next = Instant::now() + EVERY;
            while !s.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(200));
                if Instant::now() < next {
                    continue;
                }
                next = Instant::now() + EVERY;
                let (Some(m), Some(how)) = (view.target(), shared.method()) else {
                    continue;
                };
                let key = (m.device, how.backend);
                let now = clock.now_ms();
                if judge.is_settled(&key) || !view.masks(now - LOOK_MS, now).is_empty() {
                    continue;
                }
                let Some(cut) = shared.with_ring(|r| r.cut(now - LOOK_MS, now)) else {
                    continue;
                };
                // no frames or not decodable is not "black": the capture supervisor handles that
                let Ok(sample) = check::glance_at_bytes(&ffmpeg, &cut.ts) else {
                    continue;
                };
                if sample.frames == 0 || s.load(Ordering::Relaxed) {
                    continue;
                }
                if judge.look(&key, sample.is_black()) {
                    crate::warn_!(
                        "the recording is black with {:?}: trying the other way",
                        how.backend
                    );
                    shared.other_backend.fetch_xor(true, Ordering::Relaxed);
                    shared.moved.store(true, Ordering::Relaxed);
                } else if judge.is_settled(&key) {
                    crate::info!("the recording shows a picture ({:?})", how.backend);
                }
            }
        });
    Handle(stop)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switches_after_three_black_looks_and_waits_longer_each_time() {
        let (dda, gfx) = (
            ("1".to_string(), Backend::Dda),
            ("1".to_string(), Backend::Gfx),
        );
        let mut j = Judge::new();
        let until_switch = |j: &mut Judge, k: &Key| (1..).find(|_| j.look(k, true)).unwrap();
        assert_eq!(until_switch(&mut j, &dda), 3);
        assert_eq!(until_switch(&mut j, &gfx), 6);
        assert!(!j.look(&dda, true));
        assert!(!j.look(&dda, false));
        assert!(j.is_settled(&dda) && !j.is_settled(&gfx));
        // another monitor is looked at again
        assert!(!j.is_settled(&("2".to_string(), Backend::Dda)));
        assert_eq!(until_switch(&mut j, &gfx), 3);
    }
}

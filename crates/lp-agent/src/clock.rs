//! Controller clock = local clock + offset, estimated from `GET /api/time` round trips.

use std::sync::atomic::{AtomicI64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// How often the offset is re-estimated.
pub const RESYNC_EVERY_S: u64 = 300;
pub const SAMPLES: usize = 5;

pub fn local_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

/// One round trip: local time before the request, the controller's `now_ms`, local time after.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sample {
    pub t0_ms: i64,
    pub server_ms: i64,
    pub t1_ms: i64,
}

impl Sample {
    /// Offset assuming the answer was produced halfway through the round trip.
    pub fn offset(&self) -> i64 {
        self.server_ms - (self.t0_ms + self.t1_ms) / 2
    }
}

/// Median offset of the samples (the upper median for an even count). `None` if empty.
pub fn median_offset(samples: &[Sample]) -> Option<i64> {
    if samples.is_empty() {
        return None;
    }
    let mut v: Vec<i64> = samples.iter().map(Sample::offset).collect();
    v.sort_unstable();
    Some(v[v.len() / 2])
}

#[derive(Default)]
pub struct Clock {
    offset_ms: AtomicI64,
    synced: std::sync::atomic::AtomicBool,
}

impl Clock {
    /// Controller time now (local time until the first sync).
    pub fn now_ms(&self) -> i64 {
        local_ms() + self.offset_ms.load(Ordering::Relaxed)
    }

    pub fn offset_ms(&self) -> i64 {
        self.offset_ms.load(Ordering::Relaxed)
    }

    pub fn is_synced(&self) -> bool {
        self.synced.load(Ordering::Relaxed)
    }

    pub fn set_offset(&self, ms: i64) {
        self.offset_ms.store(ms, Ordering::Relaxed);
        self.synced.store(true, Ordering::Relaxed);
    }

    /// Take [`SAMPLES`] round trips with `fetch` (returns the controller's now_ms) and store the
    /// median offset. Failed samples are skipped; returns the offset if at least 3 succeeded.
    pub fn sync_with<E>(&self, mut fetch: impl FnMut() -> Result<i64, E>) -> Option<i64> {
        let mut samples = Vec::new();
        for _ in 0..SAMPLES {
            let t0 = local_ms();
            if let Ok(server_ms) = fetch() {
                samples.push(Sample {
                    t0_ms: t0,
                    server_ms,
                    t1_ms: local_ms(),
                });
            }
        }
        if samples.len() < 3 {
            return None;
        }
        let off = median_offset(&samples)?;
        self.set_offset(off);
        Some(off)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offset_is_midpoint_based() {
        // controller is 1000 ms ahead, 40 ms round trip
        let s = Sample {
            t0_ms: 10_000,
            server_ms: 11_020,
            t1_ms: 10_040,
        };
        assert_eq!(s.offset(), 1000);
    }

    #[test]
    fn median_ignores_outlier() {
        let mk = |rtt: i64, off: i64| Sample {
            t0_ms: 0,
            server_ms: off + rtt / 2,
            t1_ms: rtt,
        };
        let s = [
            mk(10, 500),
            mk(12, 502),
            mk(900, 120),
            mk(11, 501),
            mk(10, 499),
        ];
        let m = median_offset(&s).unwrap();
        assert!((499..=502).contains(&m), "{m}");
        assert_eq!(median_offset(&[]), None);
    }

    #[test]
    fn sync_with_needs_three_good_samples() {
        let c = Clock::default();
        let mut n = 0;
        let r = c.sync_with(|| {
            n += 1;
            if n <= 3 {
                Err("down")
            } else {
                Ok(local_ms() + 2_000)
            }
        });
        assert_eq!(r, None); // only 2 succeeded
        assert!(!c.is_synced());
        let r = c.sync_with::<()>(|| Ok(local_ms() + 2_000)).unwrap();
        assert!((1_990..=2_010).contains(&r));
        assert!(c.is_synced());
        assert!((c.now_ms() - local_ms() - 2_000).abs() < 20);
    }
}

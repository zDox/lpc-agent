//! "Auto" recording quality (brief §3f decision 5, user decision 2026-12-05): the agent picks the
//! quality from the GPU usage counters (PDH `\GPU Engine(*)\Utilization Percentage`, no admin
//! rights needed). The frame rate of the game cannot be read without ETW (admin), so the GPU
//! headroom stands in: a GPU that sits at its limit while we record costs the game frames.
//!
//! Ladder 1080p60 -> 720p30 -> off, only downwards while one game runs, back to 1080p60 at the next
//! game start. This module is platform independent; the Windows reader is `win_gpu.rs`.

use std::collections::VecDeque;

/// Mean 3D engine load (percent, busiest GPU) that counts as "saturated" for the first step.
pub const STEP1_MEAN: f64 = 95.0;
/// ... and for the second step (stricter: it switches recording off).
pub const STEP2_MEAN: f64 = 98.0;
/// A single sample at or above this counts as a busy second.
pub const BUSY: f64 = 90.0;
/// At least this share of the samples in the window must be busy.
pub const BUSY_SHARE: f64 = 0.8;
/// Sustained time needed (seconds) for step 1 and step 2; also the dwell after a change.
pub const STEP1_S: u64 = 60;
pub const STEP2_S: u64 = 120;

/// What the agent records in "auto".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Level {
    /// 1080p60 (the configured capture).
    #[default]
    Full,
    /// 720p30.
    Reduced,
    /// Recording off for this game.
    Off,
}

impl Level {
    pub fn label(self) -> &'static str {
        match self {
            Level::Full => "auto: 1080p60",
            Level::Reduced => "auto: 720p30",
            Level::Off => "auto: off (GPU too busy)",
        }
    }
}

/// One reading of the counters: percent of the busiest GPU.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Sample {
    pub three_d: f64,
    /// Video encode engines (information only, logged).
    pub encode: f64,
}

/// Fold the raw instances (`pid_12_luid_0x0_0xABC_phys_0_eng_0_engtype_3D`, percent) into a sample:
/// per GPU (luid) the sum over all processes, capped at 100, then the maximum over GPUs.
pub fn fold(instances: &[(String, f64)]) -> Sample {
    let mut gpus: Vec<(String, f64, f64)> = Vec::new();
    for (name, v) in instances {
        let Some(t) = name.split("engtype_").nth(1) else {
            continue;
        };
        let luid = name
            .split("luid_")
            .nth(1)
            .and_then(|s| s.split("_phys").next())
            .unwrap_or("");
        let i = match gpus.iter().position(|g| g.0 == luid) {
            Some(i) => i,
            None => {
                gpus.push((luid.to_string(), 0.0, 0.0));
                gpus.len() - 1
            }
        };
        if t == "3D" {
            gpus[i].1 += v;
        } else if t.starts_with("VideoEncode") {
            gpus[i].2 += v;
        }
    }
    Sample {
        three_d: gpus.iter().map(|g| g.1.min(100.0)).fold(0.0, f64::max),
        encode: gpus.iter().map(|g| g.2.min(100.0)).fold(0.0, f64::max),
    }
}

/// The decision over time. Time is passed in (seconds, monotonic) so tests need no clock.
#[derive(Debug, Default)]
pub struct Decider {
    level: Level,
    /// (time, 3D percent) of the samples since the last change.
    window: VecDeque<(u64, f64)>,
    since: u64,
}

impl Decider {
    pub fn level(&self) -> Level {
        self.level
    }

    /// New game: back to 1080p60.
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// `None` = nothing to judge right now (not recording, counters unreadable, game not in front):
    /// the window starts over, so only a continuous stretch counts. Returns the new level on a change.
    pub fn feed(&mut self, now: u64, sample: Option<Sample>) -> Option<Level> {
        let Some(s) = sample else {
            self.window.clear();
            return None;
        };
        if self.window.is_empty() {
            self.since = now;
        }
        self.window.push_back((now, s.three_d));
        let (need, mean, next) = match self.level {
            Level::Full => (STEP1_S, STEP1_MEAN, Level::Reduced),
            Level::Reduced => (STEP2_S, STEP2_MEAN, Level::Off),
            Level::Off => return None,
        };
        while self.window.front().is_some_and(|f| now - f.0 > need) {
            self.window.pop_front();
        }
        // a full window of continuous samples (a `None` feed starts it over)
        if now - self.since < need || self.window.len() < (need as usize) * 9 / 10 {
            return None;
        }
        let n = self.window.len() as f64;
        let avg = self.window.iter().map(|w| w.1).sum::<f64>() / n;
        let busy = self.window.iter().filter(|w| w.1 >= BUSY).count() as f64 / n;
        if avg >= mean && busy >= BUSY_SHARE {
            self.level = next;
            self.window.clear();
            return Some(next);
        }
        None
    }
}

#[cfg(not(windows))]
pub struct GpuCounters;

#[cfg(not(windows))]
impl GpuCounters {
    pub fn open() -> Result<Self, String> {
        Err("only on Windows".into())
    }
    pub fn read(&mut self) -> Option<Vec<(String, f64)>> {
        None
    }
}
#[cfg(windows)]
pub use crate::win_gpu::GpuCounters;

/// For "Check my PC": can the counters be read, and what do they say right now?
pub fn probe() -> Result<Sample, String> {
    let mut c = GpuCounters::open()?;
    for _ in 0..3 {
        std::thread::sleep(std::time::Duration::from_millis(700));
        if let Some(v) = c.read() {
            return Ok(fold(&v));
        }
    }
    Err("the counters are there but returned no values".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: f64) -> Option<Sample> {
        Some(Sample {
            three_d: v,
            encode: 0.0,
        })
    }

    fn run(d: &mut Decider, from: u64, secs: u64, v: f64) -> Option<Level> {
        let mut r = None;
        for t in from..from + secs {
            r = d.feed(t, s(v)).or(r);
        }
        r
    }

    #[test]
    fn folds_per_gpu_and_engine() {
        let i = |n: &str, v: f64| (n.to_string(), v);
        let f = fold(&[
            i("pid_1_luid_0x0_0xA_phys_0_eng_0_engtype_3D", 70.0),
            i("pid_2_luid_0x0_0xA_phys_0_eng_0_engtype_3D", 50.0),
            i("pid_2_luid_0x0_0xA_phys_0_eng_1_engtype_Copy", 90.0),
            i("pid_3_luid_0x0_0xB_phys_0_eng_0_engtype_3D", 30.0),
            i("pid_3_luid_0x0_0xA_phys_0_eng_3_engtype_VideoEncode", 12.0),
        ]);
        assert_eq!((f.three_d, f.encode), (100.0, 12.0));
        assert_eq!(fold(&[]), Sample::default());
    }

    #[test]
    fn idle_gpu_never_steps_down() {
        let mut d = Decider::default();
        assert_eq!(run(&mut d, 0, 600, 60.0), None);
        assert_eq!(d.level(), Level::Full);
    }

    #[test]
    fn saturated_for_a_minute_goes_to_720p30_then_off() {
        let mut d = Decider::default();
        assert_eq!(run(&mut d, 0, 40, 100.0), None);
        assert_eq!(run(&mut d, 40, 40, 100.0), Some(Level::Reduced));
        // dwell: nothing for 100 s even though saturated, 98 % needed
        assert_eq!(run(&mut d, 80, 100, 100.0), None);
        assert_eq!(run(&mut d, 180, 40, 100.0), Some(Level::Off));
        assert_eq!(run(&mut d, 220, 600, 100.0), None);
        d.reset();
        assert_eq!(d.level(), Level::Full);
    }

    #[test]
    fn short_peaks_and_pauses_do_not_count() {
        let mut d = Decider::default();
        for t in 0..300u64 {
            // 30 s saturated, 30 s relaxed
            let v = if (t / 30) % 2 == 0 { 100.0 } else { 50.0 };
            assert_eq!(d.feed(t, s(v)), None);
        }
        // a gap (game not in front) restarts the count
        let mut d = Decider::default();
        assert_eq!(run(&mut d, 0, 50, 100.0), None);
        assert_eq!(d.feed(50, None), None);
        assert_eq!(run(&mut d, 51, 50, 100.0), None);
        assert_eq!(run(&mut d, 101, 20, 100.0), Some(Level::Reduced));
    }

    #[test]
    fn second_step_needs_more_than_95() {
        let mut d = Decider::default();
        assert_eq!(run(&mut d, 0, 70, 96.0), Some(Level::Reduced));
        assert_eq!(run(&mut d, 70, 400, 96.0), None);
        assert_eq!(d.level(), Level::Reduced);
    }
}

//! Sound: what the game plays (WASAPI process loopback, `win_audio.rs`; the whole PC where Windows
//! cannot do that) and, if the player wants it, the microphone, each in its own RAM ring, stamped
//! with the controller clock. It is muxed into a clip only when the clip is cut, so an audio
//! problem can never disturb the video capture, and the two cannot drift apart.

use crate::clock::Clock;
use crate::screen::{GameView, Mask};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

pub const RATE: i64 = 48_000;
pub const CHANNELS: usize = 2;

/// Chunks whose timestamp is this close to the end of the previous one are joined seamlessly;
/// a larger difference is a real gap (nothing was playing) or accumulated sound-card drift.
const JOIN_FRAMES: i64 = RATE * 30 / 1000;

struct Chunk {
    /// Position on the controller clock, in frames (1/48000 s).
    start: i64,
    samples: Vec<i16>,
}

impl Chunk {
    fn end(&self) -> i64 {
        self.start + (self.samples.len() / CHANNELS) as i64
    }
}

/// Interleaved stereo s16 at 48 kHz, bounded by seconds. Gaps are silence.
pub struct AudioRing {
    chunks: VecDeque<Chunk>,
    max_frames: i64,
}

impl Default for AudioRing {
    fn default() -> Self {
        Self {
            chunks: VecDeque::new(),
            max_frames: 30 * RATE,
        }
    }
}

impl AudioRing {
    pub fn set_max_seconds(&mut self, s: u32) {
        self.max_frames = i64::from(s) * RATE;
        self.evict();
    }

    pub fn clear(&mut self) {
        self.chunks.clear();
    }

    /// Add samples whose first frame was played at `start_us` (controller clock, microseconds).
    pub fn push(&mut self, start_us: i64, samples: Vec<i16>) {
        if samples.len() < CHANNELS {
            return;
        }
        let mut start = start_us.div_euclid(1000) * (RATE / 1000)
            + start_us.rem_euclid(1000) * (RATE / 1000) / 1000;
        if let Some(prev) = self.chunks.back()
            && (start - prev.end()).abs() <= JOIN_FRAMES
        {
            start = prev.end();
        }
        self.chunks.push_back(Chunk { start, samples });
        self.evict();
    }

    fn evict(&mut self) {
        let Some(newest) = self.chunks.back().map(Chunk::end) else {
            return;
        };
        while self
            .chunks
            .front()
            .is_some_and(|c| c.end() <= newest - self.max_frames)
        {
            self.chunks.pop_front();
        }
    }

    /// Exactly `[start_ms, end_ms)` (controller clock). `None` if nothing was playing in it.
    pub fn extract(&self, start_ms: i64, end_ms: i64) -> Option<Vec<i16>> {
        let from = start_ms * (RATE / 1000);
        let to = end_ms * (RATE / 1000);
        let hit = |c: &&Chunk| c.end() > from && c.start < to;
        if to <= from || !self.chunks.iter().any(|c| hit(&c)) {
            return None;
        }
        let mut out = vec![0i16; (to - from) as usize * CHANNELS];
        for c in self.chunks.iter().filter(hit) {
            let a = c.start.max(from);
            let b = c.end().min(to);
            let n = (b - a) as usize * CHANNELS;
            let src = (a - c.start) as usize * CHANNELS;
            let dst = (a - from) as usize * CHANNELS;
            out[dst..dst + n].copy_from_slice(&c.samples[src..src + n]);
        }
        Some(out)
    }
}

pub type SharedAudio = Arc<Mutex<AudioRing>>;

/// The two rings of a recording.
#[derive(Default, Clone)]
pub struct Sound {
    pub game: SharedAudio,
    pub mic: SharedAudio,
    /// Windows could not separate the game: everything the PC plays is recorded.
    pub whole_pc: Arc<AtomicBool>,
}

impl Sound {
    pub fn set_max_seconds(&self, s: u32) {
        with_ring(&self.game, |r| r.set_max_seconds(s));
        with_ring(&self.mic, |r| r.set_max_seconds(s));
    }

    /// Game and microphone mixed, silent in the completely hidden parts. `None` without any sound.
    pub fn extract(&self, start_ms: i64, end_ms: i64, masks: &[Mask]) -> Option<Vec<i16>> {
        let game = with_ring(&self.game, |r| r.extract(start_ms, end_ms));
        let mic = with_ring(&self.mic, |r| r.extract(start_ms, end_ms));
        let mut out = match (game, mic) {
            (Some(g), Some(m)) => g
                .into_iter()
                .zip(m)
                .map(|(a, b)| a.saturating_add(b))
                .collect(),
            (g, m) => g.or(m)?,
        };
        for m in masks.iter().filter(|m| m.keep.is_none()) {
            let at = |s: f64| ((s * RATE as f64) as usize * CHANNELS).min(out.len());
            let (a, b) = (at(m.from_s), at(m.to_s));
            out[a..b].fill(0);
        }
        Some(out)
    }
}

#[derive(Clone)]
pub enum Source {
    /// The process named by the view (none yet: silence; unknown game: the whole PC).
    Game {
        view: Arc<GameView>,
        whole_pc: Arc<AtomicBool>,
    },
    Mic,
}

pub fn with_ring<R>(a: &SharedAudio, f: impl FnOnce(&mut AudioRing) -> R) -> R {
    f(&mut a.lock().unwrap_or_else(|e| e.into_inner()))
}

/// Running audio capture; `stop` ends it and wipes the buffer (consent rule, as for video).
pub struct AudioHandle {
    stop: Arc<AtomicBool>,
    join: Option<std::thread::JoinHandle<()>>,
    ring: SharedAudio,
}

impl AudioHandle {
    pub fn stop(mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
        with_ring(&self.ring, AudioRing::clear);
    }
}

impl Drop for AudioHandle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

pub fn start(source: Source, clock: Arc<Clock>, ring: SharedAudio) -> AudioHandle {
    let stop = Arc::new(AtomicBool::new(false));
    let (s, r) = (stop.clone(), ring.clone());
    let join = std::thread::Builder::new()
        .name("audio".into())
        .spawn(move || crate::platform::capture_audio(&source, &clock, &r, &s))
        .ok();
    AudioHandle { stop, join, ring }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `ms` milliseconds of a constant value.
    fn tone(ms: usize, v: i16) -> Vec<i16> {
        vec![v; ms * 48 * CHANNELS]
    }

    #[test]
    fn jittery_timestamps_join_without_gaps() {
        let mut r = AudioRing::default();
        for (i, jitter) in [0, 1_500, -2_000, 900, -300].into_iter().enumerate() {
            r.push(1_000_000 + i as i64 * 10_000 + jitter, tone(10, 7));
        }
        let x = r.extract(1000, 1050).unwrap();
        assert_eq!(x.len(), 50 * 48 * CHANNELS);
        assert!(x.iter().all(|s| *s == 7));
    }

    #[test]
    fn gaps_are_silence_at_the_right_place() {
        let mut r = AudioRing::default();
        r.push(1_000_000, tone(100, 5));
        r.push(1_500_000, tone(100, 9)); // 400 ms nothing playing
        let x = r.extract(900, 1700).unwrap();
        let at = |ms: usize| x[(ms - 900) * 48 * CHANNELS + 1];
        assert_eq!(
            [at(950), at(1050), at(1200), at(1550), at(1650)],
            [0, 5, 0, 9, 0]
        );
    }

    #[test]
    fn extract_is_exact_and_none_without_sound() {
        let mut r = AudioRing::default();
        assert!(r.extract(0, 1000).is_none());
        r.push(2_000_000, tone(1000, 1));
        assert!(r.extract(0, 2000).is_none());
        assert!(r.extract(2500, 2500).is_none());
        assert_eq!(r.extract(2300, 2400).unwrap(), tone(100, 1));
    }

    #[test]
    fn bounded_and_cleared() {
        let mut r = AudioRing::default();
        r.set_max_seconds(2);
        for i in 0..500 {
            r.push(i * 10_000, tone(10, 1));
        }
        assert!(r.chunks.len() <= 201, "{}", r.chunks.len());
        assert!(r.extract(0, 2900).is_none());
        assert!(r.extract(3100, 5000).is_some());
        r.clear();
        assert!(r.extract(3100, 5000).is_none());
    }

    #[test]
    fn microphone_is_mixed_in_and_hidden_parts_are_silent() {
        let s = Sound::default();
        with_ring(&s.game, |r| r.push(0, tone(1000, 100)));
        assert_eq!(s.extract(0, 1000, &[]).unwrap()[0], 100);
        with_ring(&s.mic, |r| r.push(500_000, tone(500, i16::MAX)));
        let hide = Mask {
            from_s: 0.1,
            to_s: 0.2,
            keep: None,
        };
        let part = Mask {
            from_s: 0.7,
            to_s: 0.8,
            keep: Some([0.0, 0.0, 0.5, 0.5]),
        };
        let x = s.extract(0, 1000, &[hide, part]).unwrap();
        let at = |ms: usize| x[ms * 48 * CHANNELS];
        assert_eq!([at(50), at(150), at(300)], [100, 0, 100]);
        assert_eq!([at(600), at(750)], [i16::MAX, i16::MAX]);
    }

    #[test]
    fn real_controller_timestamps_do_not_overflow() {
        let mut r = AudioRing::default();
        let now = 1_796_420_000_000_i64;
        r.push(now * 1000, tone(50, 3));
        assert_eq!(r.extract(now, now + 50).unwrap(), tone(50, 3));
    }
}

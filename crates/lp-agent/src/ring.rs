//! RAM ring buffer of MPEG-TS packets grouped into GOPs (keyframe to keyframe), each stamped with
//! the controller-clock time at which its keyframe arrived. Bounded by seconds and bytes.

use crate::mpegts::{PTS_WRAP, PacketKind, TS_PACKET, TsAnalyzer, TsSplitter};
use std::collections::VecDeque;

struct Gop {
    /// Controller clock (ms) when the keyframe packet arrived.
    wall_ms: i64,
    /// PTS of the keyframe (90 kHz), if the PES had one.
    pts: Option<u64>,
    data: Vec<u8>,
    /// (byte offset, PTS) of every video PES start in this GOP, the first being the keyframe at 0.
    pes: Vec<(usize, u64)>,
    /// Which ffmpeg process wrote it ([`Ring::reset_stream`] counts up): a clip never spans two,
    /// their timestamps start over and the time between them has no video.
    run: u32,
}

/// Result of [`Ring::cut`].
#[derive(Debug, Clone, PartialEq)]
pub struct Cut {
    /// PAT + PMT + the GOPs, ready to pipe into a remuxer.
    pub ts: Vec<u8>,
    /// Controller-clock time of the keyframe the clip starts at.
    pub actual_start_ms: i64,
    /// Controller-clock time of the end of the video (wanted end, or the newest video).
    pub actual_end_ms: i64,
    /// The wanted start is older than the oldest buffered keyframe, or before an encoder restart
    /// (clip starts later than asked).
    pub start_older_than_buffer: bool,
    /// The wanted end is newer than the newest buffered video (clip ends earlier than asked).
    pub end_in_future: bool,
}

pub struct Ring {
    splitter: TsSplitter,
    analyzer: TsAnalyzer,
    gops: VecDeque<Gop>,
    bytes: usize,
    max_ms: i64,
    max_bytes: usize,
    pat: Option<Vec<u8>>,
    pmt: Option<Vec<u8>>,
    last_video_ms: Option<i64>,
    run: u32,
}

fn pts_diff(a: u64, b: u64) -> u64 {
    (a.wrapping_sub(b)) & (PTS_WRAP - 1)
}

impl Ring {
    pub fn new(max_seconds: u32, max_bytes: usize) -> Self {
        Self {
            splitter: TsSplitter::default(),
            analyzer: TsAnalyzer::default(),
            gops: VecDeque::new(),
            bytes: 0,
            max_ms: i64::from(max_seconds) * 1000,
            max_bytes,
            pat: None,
            pmt: None,
            last_video_ms: None,
            run: 0,
        }
    }

    pub fn set_max_seconds(&mut self, s: u32) {
        self.max_ms = i64::from(s) * 1000;
        self.evict();
    }

    /// A new ffmpeg process starts: forget half-received bytes of the previous one.
    pub fn reset_stream(&mut self) {
        self.splitter = TsSplitter::default();
        self.run = self.run.wrapping_add(1);
    }

    /// Drop everything (recording stopped: nothing may be kept, consent rule).
    pub fn clear(&mut self) {
        self.gops.clear();
        self.bytes = 0;
        self.last_video_ms = None;
        self.splitter = TsSplitter::default();
        self.analyzer = TsAnalyzer::default();
        self.pat = None;
        self.pmt = None;
    }

    pub fn bytes(&self) -> usize {
        self.bytes
    }

    pub fn gop_count(&self) -> usize {
        self.gops.len()
    }

    /// Seconds of video currently buffered (oldest keyframe to newest video packet).
    pub fn buffered_s(&self) -> f64 {
        match (self.gops.front(), self.last_video_ms) {
            (Some(g), Some(l)) => (l - g.wall_ms).max(0) as f64 / 1000.0,
            _ => 0.0,
        }
    }

    /// Feed raw bytes from ffmpeg's stdout; `now_ms` is the controller clock.
    pub fn feed(&mut self, data: &[u8], now_ms: i64) {
        let mut packets: Vec<[u8; TS_PACKET]> = Vec::new();
        self.splitter.feed(data, |p| {
            let mut a = [0u8; TS_PACKET];
            a.copy_from_slice(p);
            packets.push(a);
        });
        for p in &packets {
            self.push_packet(p, now_ms);
        }
    }

    fn push_packet(&mut self, pkt: &[u8], now_ms: i64) {
        match self.analyzer.analyze(pkt) {
            PacketKind::Pat => self.pat = Some(pkt.to_vec()),
            PacketKind::Pmt => self.pmt = Some(pkt.to_vec()),
            PacketKind::Other => {}
            PacketKind::Video {
                pes_start,
                pts,
                keyframe,
            } => {
                self.last_video_ms = Some(now_ms);
                if pes_start && keyframe {
                    self.gops.push_back(Gop {
                        wall_ms: now_ms,
                        pts,
                        data: Vec::new(),
                        pes: Vec::new(),
                        run: self.run,
                    });
                }
                let Some(g) = self.gops.back_mut() else {
                    return; // before the first keyframe: undecodable, drop
                };
                if pes_start && let Some(p) = pts {
                    g.pes.push((g.data.len(), p));
                }
                g.data.extend_from_slice(pkt);
                self.bytes += pkt.len();
                if keyframe && pes_start {
                    self.evict();
                }
            }
        }
        // Runaway single GOP (encoder never emits keyframes): keep memory bounded.
        if self.gops.len() == 1 && self.bytes > self.max_bytes.saturating_mul(2) {
            self.gops.clear();
            self.bytes = 0;
        }
    }

    fn evict(&mut self) {
        let Some(newest) = self.last_video_ms else {
            return;
        };
        // Keep at least `max_ms` of video: the front GOP goes only if the next one still covers it.
        while self.gops.len() > 1 && self.gops[1].wall_ms <= newest - self.max_ms {
            self.pop_front();
        }
        while self.gops.len() > 1 && self.bytes > self.max_bytes {
            self.pop_front();
        }
    }

    fn pop_front(&mut self) {
        if let Some(g) = self.gops.pop_front() {
            self.bytes -= g.data.len();
        }
    }

    /// Cut `[start_ms, end_ms]` (controller clock): from the last keyframe at or before `start_ms`
    /// (or the oldest one, flagged) to the last video PES starting before `end_ms`.
    /// `None` if nothing is buffered or the window ends before the oldest buffered keyframe.
    pub fn cut(&self, start_ms: i64, end_ms: i64) -> Option<Cut> {
        let first = self.gops.front()?;
        if end_ms < first.wall_ms || end_ms < start_ms {
            return None;
        }
        let start_idx = self.gops.iter().rposition(|g| g.wall_ms <= start_ms);
        let mut older = start_idx.is_none();
        let mut start_idx = start_idx.unwrap_or(0);
        let end_idx = self.gops.iter().rposition(|g| g.wall_ms <= end_ms)?;
        // ffmpeg restarted inside the window: keep the part with the end (the moment itself)
        let end_run = self.gops[end_idx].run;
        if let Some(i) = (start_idx..end_idx)
            .rev()
            .find(|&i| self.gops[i].run != end_run)
        {
            start_idx = i + 1;
            older = true;
        }
        let mut ts = Vec::new();
        if let Some(p) = &self.pat {
            ts.extend_from_slice(p);
        }
        if let Some(p) = &self.pmt {
            ts.extend_from_slice(p);
        }
        for (i, g) in self
            .gops
            .iter()
            .enumerate()
            .take(end_idx + 1)
            .skip(start_idx)
        {
            if i < end_idx {
                ts.extend_from_slice(&g.data);
            } else {
                ts.extend_from_slice(&g.data[..Self::end_offset(g, end_ms)]);
            }
        }
        Some(Cut {
            ts,
            actual_start_ms: self.gops[start_idx].wall_ms,
            actual_end_ms: self.last_video_ms.map_or(end_ms, |l| l.min(end_ms)),
            start_older_than_buffer: older,
            end_in_future: self.last_video_ms.is_none_or(|l| end_ms > l),
        })
    }

    /// Byte offset in `g` at which to stop for a clip ending at `end_ms`: the first video PES that
    /// starts after the end time (by PTS relative to the keyframe), or everything.
    fn end_offset(g: &Gop, end_ms: i64) -> usize {
        let Some(base) = g.pts else {
            return g.data.len();
        };
        let end_ticks = ((end_ms - g.wall_ms).max(0) as u64) * 90;
        for &(off, p) in g.pes.iter().skip(1) {
            if pts_diff(p, base) > end_ticks && pts_diff(p, base) < PTS_WRAP / 2 {
                return off;
            }
        }
        g.data.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mpegts::testgen::*;

    /// Feed a synthetic 60 fps stream: keyframe every `gop` frames, `frames` frames in total,
    /// frame i arrives at `t0 + i * 1000/60` ms. Returns the ring.
    fn fill(ring: &mut Ring, t0: i64, frames: u32, gop: u32) {
        ring.feed(&[pat(), pmt(0x1b)].concat(), t0);
        let mut bytes = Vec::new();
        let mut times = Vec::new();
        for i in 0..frames {
            let t = t0 + i64::from(i) * 1000 / 60;
            let pts = 90_000 + u64::from(i) * 1500;
            bytes.clear();
            if i % gop == 0 {
                bytes.extend(video_start(pts, true, Some(0x65)));
            } else {
                bytes.extend(video_start(pts, false, None));
            }
            bytes.extend(video_cont(1));
            ring.feed(&bytes, t);
            times.push(t);
        }
        // trailing packet so the splitter releases the last real one
        ring.feed(&other(0x200), t0 + i64::from(frames) * 1000 / 60);
    }

    #[test]
    fn groups_gops_and_drops_before_first_keyframe() {
        let mut r = Ring::new(30, 1 << 30);
        r.feed(&[pat(), pmt(0x1b)].concat(), 0);
        r.feed(&video_start(1, false, None), 0); // delta frame before any keyframe
        r.feed(&video_start(2, true, None), 10);
        r.feed(&video_start(3, true, None), 20);
        r.feed(&other(9), 30);
        r.feed(&other(9), 30);
        assert_eq!(r.gop_count(), 2);
    }

    #[test]
    fn bounded_by_seconds_keeps_at_least_the_window() {
        let mut r = Ring::new(10, 1 << 30);
        fill(&mut r, 1_000_000, 60 * 40, 60); // 40 s, 1 s GOPs
        let b = r.buffered_s();
        assert!((10.0..=11.1).contains(&b), "buffered {b}");
    }

    #[test]
    fn bounded_by_bytes() {
        let mut r = Ring::new(1000, 188 * 2 * 60 * 5); // ~5 GOPs of 60 frames x 2 packets
        fill(&mut r, 0, 60 * 40, 60);
        assert!(r.bytes() <= 188 * 2 * 60 * 6, "bytes {}", r.bytes());
        assert!(r.gop_count() >= 4);
    }

    #[test]
    fn cut_starts_at_keyframe_before_start() {
        let mut r = Ring::new(60, 1 << 30);
        fill(&mut r, 1_000_000, 60 * 20, 60);
        // keyframes at t0 + k*1000; ask for start at +5.5 s, end +10 s
        let c = r.cut(1_005_500, 1_010_000).expect("cut");
        assert!(!c.start_older_than_buffer);
        assert!(!c.end_in_future);
        assert_eq!(c.actual_start_ms, 1_005_000);
        // PAT + PMT first
        assert_eq!(c.ts[0], 0x47);
        assert_eq!(c.ts.len() % TS_PACKET, 0);
        // count video PES starts: 5 s .. 10 s => ~300 frames
        let mut a = TsAnalyzer::default();
        let mut frames = 0;
        let mut first_key = None;
        for p in c.ts.chunks(TS_PACKET) {
            if let PacketKind::Video {
                pes_start: true,
                keyframe,
                ..
            } = a.analyze(p)
            {
                first_key.get_or_insert(keyframe);
                frames += 1;
            }
        }
        assert_eq!(first_key, Some(true));
        assert!((298..=303).contains(&frames), "frames {frames}");
    }

    #[test]
    fn cut_flags_old_start_and_future_end() {
        let mut r = Ring::new(5, 1 << 30);
        fill(&mut r, 0, 60 * 20, 60);
        let c = r.cut(0, 100_000).expect("cut");
        assert!(c.start_older_than_buffer);
        assert!(c.end_in_future);
        assert!(c.actual_start_ms > 0);
    }

    #[test]
    fn cut_never_spans_an_encoder_restart() {
        let mut r = Ring::new(60, 1 << 30);
        fill(&mut r, 0, 60 * 10, 60); // keyframes at 0 .. 9 s
        r.reset_stream();
        fill(&mut r, 20_000, 60 * 10, 60); // restarted: keyframes at 20 .. 29 s
        let c = r.cut(5_000, 25_000).expect("cut");
        assert_eq!(c.actual_start_ms, 20_000, "starts after the restart");
        assert!(c.start_older_than_buffer);
        let c = r.cut(21_000, 25_000).expect("cut");
        assert_eq!(c.actual_start_ms, 21_000);
        assert!(!c.start_older_than_buffer);
        // a window entirely before the restart is still cut from the old run
        let c = r.cut(2_000, 5_000).expect("cut");
        assert_eq!(c.actual_start_ms, 2_000);
    }

    #[test]
    fn cut_none_when_empty_or_window_before_buffer() {
        let r = Ring::new(5, 1 << 30);
        assert!(r.cut(0, 10).is_none());
        let mut r = Ring::new(5, 1 << 30);
        fill(&mut r, 100_000, 60 * 3, 60);
        assert!(r.cut(10, 20).is_none());
        assert!(r.cut(100_500, 100_100).is_none());
    }

    #[test]
    fn clear_drops_everything() {
        let mut r = Ring::new(5, 1 << 30);
        fill(&mut r, 0, 120, 60);
        r.clear();
        assert_eq!(r.gop_count(), 0);
        assert_eq!(r.bytes(), 0);
        assert!(r.cut(0, 1000).is_none());
    }

    #[test]
    fn pts_wraparound_in_gop_end_cut() {
        let mut r = Ring::new(60, 1 << 30);
        r.feed(&[pat(), pmt(0x1b)].concat(), 0);
        let base = PTS_WRAP - 3000;
        for i in 0..120u64 {
            let t = (i as i64) * 1000 / 60;
            let p = (base + i * 1500) % PTS_WRAP;
            let pkt = if i == 0 {
                video_start(p, true, None)
            } else {
                video_start(p, false, None)
            };
            r.feed(&pkt, t);
        }
        r.feed(&other(9), 2000);
        r.feed(&other(9), 2000);
        let c = r.cut(0, 500).expect("cut");
        let frames =
            c.ts.chunks(TS_PACKET)
                .filter(|p| {
                    p[1] & 0x40 != 0 && (u16::from(p[1] & 0x1f) << 8 | u16::from(p[2])) == VIDEO_PID
                })
                .count();
        assert!((29..=32).contains(&frames), "frames {frames}");
    }
}

/// Real ffmpeg output through the ring and the remuxer (skipped where ffmpeg/libx264 are missing).
#[cfg(all(test, unix))]
mod ffmpeg_tests {
    use super::*;
    use std::path::Path;
    use std::process::Command;

    #[test]
    fn real_mpegts_from_ffmpeg_cuts_at_keyframes_and_remuxes() {
        let dir = std::env::temp_dir().join(format!("lp-agent-real-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let ts = dir.join("in.ts");
        let ok = Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc=size=320x180:rate=60",
                "-t",
                "8",
                "-c:v",
                "libx264",
                "-g",
                "60",
                "-bf",
                "0",
            ])
            .args(["-pix_fmt", "yuv420p", "-f", "mpegts", "-y"])
            .arg(&ts)
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if !ok {
            eprintln!("skipped: no ffmpeg with libx264");
            return;
        }
        let data = std::fs::read(&ts).unwrap();
        let mut r = Ring::new(30, 1 << 30);
        // arrival model: 8 s of stream delivered at a steady 1 MB/s-ish pace in 4 KiB chunks
        let t0 = 1_000_000i64;
        let n = data.len().div_ceil(4096);
        for (i, ch) in data.chunks(4096).enumerate() {
            r.feed(ch, t0 + (i as i64) * 8000 / n as i64);
        }
        assert!(r.gop_count() >= 6, "gops {}", r.gop_count());
        let c = r.cut(t0 + 2500, t0 + 6000).expect("cut");
        assert!(!c.start_older_than_buffer);
        let clip = dir.join("clip.mp4");
        // a beep from 1 s to 2 s into the clip
        let sound = crate::audio::Sound::default();
        let beep: Vec<i16> = (0..48_000 * 2)
            .map(|i| if (i / 2 / 50) % 2 == 0 { 9000 } else { -9000 })
            .collect();
        crate::audio::with_ring(&sound.game, |a| {
            a.push((c.actual_start_ms + 1000) * 1000, beep)
        });
        let redo = crate::remux::Redo {
            encoder: crate::capture::Encoder::Mf,
            bitrate_mbps: 15,
            gop: 30,
        };
        crate::remux::remux_cut(
            Path::new("ffmpeg"),
            &c,
            &sound,
            0,
            |_, _| Vec::new(),
            redo,
            &clip,
        )
        .expect("remux");
        assert!(!clip.with_extension("wav").exists());
        let pcm = Command::new("ffmpeg")
            .args(["-v", "error", "-i"])
            .arg(&clip)
            .args([
                "-map", "0:a:0", "-f", "s16le", "-ac", "1", "-ar", "48000", "-",
            ])
            .output()
            .unwrap()
            .stdout;
        let loud = |ms: usize| {
            let i = ms * 48 * 2;
            pcm[i..i + 960]
                .chunks(2)
                .any(|b| i16::from_le_bytes([b[0], b[1]]).abs() > 3000)
        };
        assert_eq!(
            [loud(900), loud(1050), loud(1900), loud(2100)],
            [false, true, true, false],
            "beep is not where it was played"
        );
        let probe = Command::new("ffprobe")
            .args([
                "-v",
                "error",
                "-select_streams",
                "v:0",
                "-count_frames",
                "-show_entries",
                "stream=nb_read_frames,codec_name",
                "-of",
                "csv=p=0",
            ])
            .arg(&clip)
            .output();
        if let Ok(o) = probe {
            let s = String::from_utf8_lossy(&o.stdout).trim().to_string();
            let frames: u32 = s
                .split(',')
                .nth(1)
                .and_then(|x| x.parse().ok())
                .unwrap_or(0);
            // keyframe at ~2 s .. 6 s = ~240 frames, +/- timing jitter of the arrival model
            assert!((200..=300).contains(&frames), "ffprobe: {s}");
        }
        std::fs::remove_dir_all(&dir).ok();
    }
}

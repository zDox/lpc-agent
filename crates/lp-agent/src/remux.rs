//! MPEG-TS bytes → MP4 through a short-lived ffmpeg. The video is copied; only if something other
//! than the game was visible, those parts are blacked out and the clip is encoded again. Sound (if
//! any) is encoded to AAC and added here.

use crate::audio::{CHANNELS, RATE, Sound};
use crate::capture::Encoder;
use crate::ring::Cut;
use crate::screen::{Mask, hidden_share};

use std::io::Write;
use std::path::Path;
use std::process::Stdio;

/// How to encode a clip that needs black parts.
#[derive(Debug, Clone, Copy)]
pub struct Redo {
    pub encoder: Encoder,
    pub bitrate_mbps: u32,
    /// Frames between keyframes: without it ffmpeg takes 250, and players cannot seek well.
    pub gop: u32,
}

/// Black boxes over everything that is not the game.
fn mask_filter(masks: &[Mask]) -> String {
    let mut f = Vec::new();
    for m in masks {
        let boxes: Vec<[f32; 4]> = match m.keep {
            None => vec![[0.0, 0.0, 1.0, 1.0]],
            Some([l, t, r, b]) => vec![
                [0.0, 0.0, 1.0, t],
                [0.0, b, 1.0, 1.0],
                [0.0, t, l, b],
                [r, t, 1.0, b],
            ],
        };
        for [l, t, r, b] in boxes {
            if r - l < 0.001 || b - t < 0.001 {
                continue;
            }
            f.push(format!(
                // whole pixels, rounded outwards: rounding down leaves a line at the edge
                "drawbox=x=floor(iw*{l:.4}):y=floor(ih*{t:.4}):w=ceil(iw*{r:.4})-floor(iw*{l:.4}):h=ceil(ih*{b:.4})-floor(ih*{t:.4}):color=black:t=fill:enable='between(t,{:.3},{:.3})'",
                m.from_s, m.to_s
            ));
        }
    }
    f.push("format=nv12".into());
    f.join(",")
}

/// `wav`: sound file starting at the same moment as the video.
pub fn remux_args(wav: Option<&Path>, masks: &[Mask], redo: Redo, out: &Path) -> Vec<String> {
    let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
    let mut a = s(&["-hide_banner", "-loglevel", "error", "-nostdin"]);
    if !masks.is_empty() {
        a.extend(s(&["-threads", "4"])); // decoding: leave the cores to the game
    }
    a.extend(s(&["-f", "mpegts", "-i", "pipe:0"]));
    if let Some(p) = wav {
        a.extend(s(&["-f", "wav", "-i"]));
        a.push(p.to_string_lossy().into_owned());
        a.extend(s(&["-map", "0:v:0", "-map", "1:a:0"]));
        a.extend(s(&["-c:a", "aac", "-b:a", "160k"]));
    }
    if masks.is_empty() {
        a.extend(s(&["-c:v", "copy"]));
    } else {
        a.extend(["-vf".to_string(), mask_filter(masks)]);
        a.extend(redo.encoder.args(redo.bitrate_mbps));
        a.extend(["-g".to_string(), redo.gop.max(1).to_string()]);
    }
    a.extend(s(&["-movflags", "+faststart", "-f", "mp4", "-y"]));
    a.push(out.to_string_lossy().into_owned());
    a
}

/// WAV (s16 stereo 48 kHz): our minimal ffmpeg has no raw PCM demuxer.
fn wav_bytes(samples: &[i16]) -> Vec<u8> {
    let (rate, ch) = (RATE as u32, CHANNELS as u16);
    let len = (samples.len() * 2) as u32;
    let mut v = Vec::with_capacity(44 + samples.len() * 2);
    v.extend(b"RIFF");
    v.extend((36 + len).to_le_bytes());
    v.extend(b"WAVEfmt ");
    v.extend(16u32.to_le_bytes());
    v.extend(1u16.to_le_bytes()); // PCM
    v.extend(ch.to_le_bytes());
    v.extend(rate.to_le_bytes());
    v.extend((rate * u32::from(ch) * 2).to_le_bytes());
    v.extend((ch * 2).to_le_bytes());
    v.extend(16u16.to_le_bytes());
    v.extend(b"data");
    v.extend(len.to_le_bytes());
    v.extend(samples.iter().flat_map(|s| s.to_le_bytes()));
    v
}

/// Write the clip with the sound that was playing during it. Sound is best effort: if adding it
/// fails, the clip is saved without. The masks are not: if they cannot be drawn there is no clip.
pub fn remux_cut(
    ffmpeg: &Path,
    cut: &Cut,
    sound: &Sound,
    video_latency_ms: u32,
    masks_for: impl Fn(i64, i64) -> Vec<Mask>,
    redo: Redo,
    out: &Path,
) -> Result<(), String> {
    let lat = i64::from(video_latency_ms);
    let (from, to) = (cut.actual_start_ms - lat, cut.actual_end_ms - lat);
    let masks = masks_for(from, to);
    let len_s = (to - from) as f64 / 1e3;
    let hidden = hidden_share(&masks, len_s);
    if hidden > 0.95 {
        return Err("the game was not in front during this clip".into());
    }
    if !masks.is_empty() {
        crate::info!("clip: {:.0} % hidden, encoding it again", hidden * 100.0);
    }
    let samples = sound.extract(from, to, &masks);
    if let Some(samples) = samples {
        let wav = out.with_extension("wav");
        let r = std::fs::write(&wav, wav_bytes(&samples))
            .map_err(|e| e.to_string())
            .and_then(|()| remux(ffmpeg, &cut.ts, Some(&wav), &masks, redo, out));
        let _ = std::fs::remove_file(&wav);
        match r {
            Ok(()) => return Ok(()),
            Err(e) => crate::warn_!("clip sound failed, saving without: {e}"),
        }
    }
    remux(ffmpeg, &cut.ts, None, &masks, redo, out)
}

fn remux(
    ffmpeg: &Path,
    ts: &[u8],
    wav: Option<&Path>,
    masks: &[Mask],
    redo: Redo,
    out: &Path,
) -> Result<(), String> {
    let mut child = crate::proc::background(ffmpeg)
        .args(remux_args(wav, masks, redo, out))
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot start {}: {e}", ffmpeg.display()))?;
    crate::proc::tie(&child);
    let mut stdin = child.stdin.take().ok_or("no stdin")?;
    let data = ts.to_vec();
    // Write on a thread: ffmpeg may fill its stderr/pipe while we are still writing.
    let writer = std::thread::spawn(move || stdin.write_all(&data));
    let output = child.wait_with_output().map_err(|e| e.to_string())?;
    let _ = writer.join();
    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "ffmpeg remux failed ({}): {}",
            output.status,
            err.lines().last().unwrap_or("")
        ));
    }
    match std::fs::metadata(out) {
        Ok(m) if m.len() > 0 => Ok(()),
        _ => Err("remux produced no file".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const REDO: Redo = Redo {
        encoder: Encoder::Amf,
        bitrate_mbps: 15,
        gop: 30,
    };

    #[test]
    fn masks_are_drawn_and_need_an_encoder() {
        let m = [
            Mask {
                from_s: 1.0,
                to_s: 2.5,
                keep: None,
            },
            Mask {
                from_s: 4.0,
                to_s: 5.0,
                keep: Some([0.25, 0.0, 0.75, 1.0]),
            },
        ];
        let f = mask_filter(&m);
        assert_eq!(f.matches("drawbox").count(), 3); // all; left and right of the window
        assert!(f.contains("between(t,1.000,2.500)"));
        let a = remux_args(None, &m, REDO, Path::new("o.mp4")).join(" ");
        assert!(a.contains("-c:v h264_amf") && !a.contains("copy"));
        assert!(a.contains("-g 30"), "a keyframe every second: {a}");
    }

    /// A maximised window: title bar and taskbar black down to the last pixel row (2026-12-25).
    #[test]
    fn bars_reach_the_edge() {
        let keep = Some([0.013, 23.0 / 1080.0, 0.987, 1040.0 / 1080.0]);
        let vf = mask_filter(&[Mask {
            from_s: 0.0,
            to_s: 9.0,
            keep,
        }]);
        for (w, h) in [(1280usize, 720usize), (1920, 1080), (1366, 768)] {
            let Ok(o) = std::process::Command::new("ffmpeg")
                .args(["-v", "error", "-nostdin", "-f", "lavfi", "-i"])
                .arg(format!("color=white:s={w}x{h}:r=1:d=1"))
                .args(["-vf", &format!("{vf},format=gray"), "-frames:v", "1"])
                .args(["-f", "rawvideo", "-"])
                .output()
            else {
                return; // no ffmpeg here
            };
            assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
            let px = |x: usize, y: usize| o.stdout[y * w + x];
            for x in 0..w {
                assert!(px(x, 0) < 40 && px(x, h - 1) < 40, "row, {w}x{h} x={x}");
            }
            for y in 0..h {
                assert!(px(0, y) < 40 && px(w - 1, y) < 40, "column, {w}x{h}");
            }
            assert!(px(w / 2, h / 2) > 200, "the game stays visible");
        }
    }

    /// The real filter chain, decoded again (full ffmpeg on Linux, software encoder).
    #[test]
    fn hidden_part_is_really_black() {
        let run = |args: &[&str]| {
            std::process::Command::new("ffmpeg")
                .args(["-v", "error", "-nostdin", "-y"])
                .args(args)
                .output()
        };
        let dir = std::env::temp_dir();
        let path = |n: &str| dir.join(format!("lpc-mask-{}-{n}", std::process::id()));
        let (ts, mp4) = (path("a.ts"), path("b.mp4"));
        let Ok(o) = run(&[
            "-f",
            "lavfi",
            "-i",
            "color=white:s=320x180:r=30:d=4",
            "-f",
            "mpegts",
            ts.to_str().unwrap(),
        ]) else {
            return; // no ffmpeg here
        };
        assert!(o.status.success());
        let masks = [
            Mask {
                from_s: 1.0,
                to_s: 2.0,
                keep: None,
            },
            Mask {
                from_s: 3.0,
                to_s: 4.0,
                keep: Some([0.5, 0.0, 1.0, 1.0]),
            },
        ];
        let vf = mask_filter(&masks);
        assert!(
            run(&[
                "-i",
                ts.to_str().unwrap(),
                "-vf",
                &vf,
                mp4.to_str().unwrap()
            ])
            .unwrap()
            .status
            .success()
        );
        // two pixels (left, right half) per frame
        let gray = run(&[
            "-i",
            mp4.to_str().unwrap(),
            "-vf",
            "scale=2:1:flags=area,format=gray",
            "-f",
            "rawvideo",
            "-",
        ])
        .unwrap()
        .stdout;
        let at = |s: f64| {
            let i = (s * 30.0) as usize * 2;
            (gray[i] > 128, gray[i + 1] > 128)
        };
        assert_eq!(at(0.5), (true, true));
        assert_eq!(at(1.5), (false, false));
        assert_eq!(at(2.5), (true, true));
        assert_eq!(at(3.5), (false, true));
        let _ = std::fs::remove_file(ts);
        let _ = std::fs::remove_file(mp4);
    }

    #[test]
    fn args_shape() {
        let a = remux_args(None, &[], REDO, Path::new("/x/out.mp4"));
        assert_eq!(a.last().unwrap(), "/x/out.mp4");
        assert!(a.windows(2).any(|w| w == ["-c:v", "copy"]));
        assert!(a.iter().any(|s| s == "+faststart"));
    }

    #[test]
    fn missing_ffmpeg_is_an_error_not_a_panic() {
        let r = remux(
            Path::new("/nonexistent/ffmpeg"),
            b"x",
            None,
            &[],
            REDO,
            Path::new("/tmp/never.mp4"),
        );
        assert!(r.is_err());
    }
}

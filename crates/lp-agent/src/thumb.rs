//! Clip thumbnails: one frame from the MP4 with the embedded ffmpeg (which has no JPEG encoder:
//! it hands over raw RGB), encoded to JPEG here. Best effort, never blocks clip uploads.

use std::io::Read;
use std::path::Path;
use std::process::Stdio;

pub const WIDTH: usize = 480;
const QUALITY: u8 = 80;
/// The controller accepts at most 512 KiB.
pub const MAX_BYTES: usize = 512 * 1024;

/// ffmpeg arguments: the frame at about 1 s (`seek`), or the first one.
fn args(clip: &Path, seek: bool) -> Vec<String> {
    let mut a: Vec<String> = vec!["-v".into(), "error".into()];
    if seek {
        a.extend(["-ss".into(), "1".into()]);
    }
    a.extend(["-i".into(), clip.to_string_lossy().into_owned()]);
    for s in [
        "-frames:v",
        "1",
        "-vf",
        "scale=480:-2,format=rgb24",
        "-f",
        "rawvideo",
        "-pix_fmt",
        "rgb24",
        "pipe:1",
    ] {
        a.push(s.into());
    }
    a
}

fn grab(ffmpeg: &Path, clip: &Path, seek: bool) -> Result<Vec<u8>, String> {
    let mut child = crate::proc::background(ffmpeg)
        .args(args(clip, seek))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot start ffmpeg: {e}"))?;
    crate::proc::tie(&child);
    // a frame is ~400 KB: cap what we read, so a broken ffmpeg cannot fill the memory
    let mut raw = Vec::new();
    if let Some(o) = child.stdout.take() {
        let _ = o.take(WIDTH as u64 * 3 * 2000).read_to_end(&mut raw);
    }
    let mut err = String::new();
    if let Some(mut e) = child.stderr.take() {
        let _ = e.read_to_string(&mut err);
    }
    let status = child.wait().map_err(|e| e.to_string())?;
    if !status.success() {
        return Err(err.lines().last().unwrap_or("ffmpeg failed").to_string());
    }
    Ok(raw)
}

/// JPEG of an RGB24 picture `WIDTH` wide; the height follows from the length.
pub fn encode_rgb(raw: &[u8]) -> Result<Vec<u8>, String> {
    let row = WIDTH * 3;
    if raw.is_empty() || !raw.len().is_multiple_of(row) {
        return Err(format!("unexpected frame size {} bytes", raw.len()));
    }
    let h = u16::try_from(raw.len() / row).map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    jpeg_encoder::Encoder::new(&mut out, QUALITY)
        .encode(raw, WIDTH as u16, h, jpeg_encoder::ColorType::Rgb)
        .map_err(|e| e.to_string())?;
    if out.len() > MAX_BYTES {
        return Err(format!("thumbnail too large ({} bytes)", out.len()));
    }
    Ok(out)
}

/// The thumbnail JPEG of a clip file.
pub fn make(ffmpeg: &Path, clip: &Path) -> Result<Vec<u8>, String> {
    let mut raw = grab(ffmpeg, clip, true)?;
    if raw.is_empty() {
        raw = grab(ffmpeg, clip, false)?; // shorter than 1 s: -ss went past the end
    }
    encode_rgb(&raw)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_valid_jpeg() {
        let mut raw = Vec::new();
        for y in 0..270 {
            for x in 0..WIDTH {
                raw.extend([(x % 256) as u8, (y % 256) as u8, 128]);
            }
        }
        let j = encode_rgb(&raw).unwrap();
        assert_eq!(&j[..2], &[0xFF, 0xD8]);
        assert_eq!(&j[j.len() - 2..], &[0xFF, 0xD9]);
        assert!(j.len() < MAX_BYTES);
        assert!(encode_rgb(&raw[..1000]).is_err());
        assert!(encode_rgb(&[]).is_err());
    }

    #[test]
    fn args_seek_one_second() {
        let a = args(Path::new("c.mp4"), true).join(" ");
        assert!(a.contains("-ss 1 -i c.mp4"), "{a}");
        assert!(!args(Path::new("c.mp4"), false).join(" ").contains("-ss"));
    }

    /// With a system ffmpeg (that has the encoders): 1.5 s clip and a 0.5 s clip.
    #[test]
    fn real_ffmpeg_if_present() {
        let dir = std::env::temp_dir().join(format!("lpc-thumb-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (secs, name) in [("1.5", "long.mp4"), ("0.5", "short.mp4")] {
            let f = dir.join(name);
            let Ok(o) = std::process::Command::new("ffmpeg")
                .args(["-v", "error", "-y", "-f", "lavfi", "-i"])
                .arg(format!("testsrc=size=1280x720:rate=30:duration={secs}"))
                .args(["-pix_fmt", "yuv420p"])
                .arg(&f)
                .output()
            else {
                return;
            };
            if !o.status.success() {
                return; // no h264 encoder here
            }
            let j = make(Path::new("ffmpeg"), &f).unwrap();
            assert_eq!(&j[..2], &[0xFF, 0xD8], "{name}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}

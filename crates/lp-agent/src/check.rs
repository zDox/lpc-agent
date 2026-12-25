//! "Check my PC": a 3 s recording with the real pipeline, sound, HDR and the facts about the PC that
//! matter for the party, as a text file the player sends to the host. Works without a controller.

use crate::agent;
use crate::capture::{self, CaptureSpec, Method};
use crate::config::{AgentConfig, Paths};
use crate::screen::Monitor;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Ok,
    Warn,
    Bad,
}

pub type Line = (Level, String);

/// Facts from Windows, collected by `platform::pc_facts`.
#[derive(Debug, Clone, Default)]
pub struct PcFacts {
    pub windows: String,
    pub build: u32,
    pub cpu: String,
    pub ram_mb: u64,
    pub free_disk_mb: u64,
    /// `name, driver version`
    pub gpu_drivers: Vec<String>,
    /// Adapters that are up.
    pub network: Vec<Net>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Net {
    pub name: String,
    pub kind: NetKind,
    pub mbit: u64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum NetKind {
    Cable,
    Wifi,
    /// VPN, virtual machine and similar adapters.
    #[default]
    Virtual,
}

/// What a test recording showed.
#[derive(Debug, Clone, PartialEq)]
pub struct Sample {
    pub frames: usize,
    /// Brightest pixel of the shrunken picture over all frames.
    pub max_luma: u8,
}

impl Sample {
    pub fn is_black(&self) -> bool {
        self.frames > 0 && self.max_luma <= 8
    }
}

const THUMB: (usize, usize) = (32, 18);

/// Decode a recording to tiny grey pictures.
pub fn look_at(ffmpeg: &Path, ts: &Path) -> Result<Sample, String> {
    look_at_bytes(ffmpeg, std::fs::read(ts).map_err(|e| e.to_string())?)
}

pub fn look_at_bytes(ffmpeg: &Path, ts: Vec<u8>) -> Result<Sample, String> {
    decode(ffmpeg, &ts, false)
}

/// Only the keyframes, on one thread: cheap enough to do while a game runs (all frames cost a
/// 2-core CPU visible stutter). All frames if the decoder recognises no keyframe.
pub fn glance_at_bytes(ffmpeg: &Path, ts: &[u8]) -> Result<Sample, String> {
    match decode(ffmpeg, ts, true) {
        Ok(s) if s.frames > 0 => Ok(s),
        _ => decode(ffmpeg, ts, false),
    }
}

fn decode(ffmpeg: &Path, ts: &[u8], keyframes_only: bool) -> Result<Sample, String> {
    let mut cmd = crate::proc::background(ffmpeg);
    cmd.args(["-v", "error"]);
    if keyframes_only {
        cmd.args(["-threads", "1", "-skip_frame", "nokey"]);
    }
    let mut child = cmd
        .args(["-f", "mpegts", "-i", "pipe:0"])
        .args([
            "-vf",
            &format!("scale={}:{}:flags=area,format=gray", THUMB.0, THUMB.1),
            "-fps_mode",
            "passthrough", // count what was decoded, no filling up to 60 fps
            "-f",
            "rawvideo",
            "pipe:1",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    crate::proc::tie(&child);
    let stdin = child.stdin.take();
    let out = std::thread::scope(|s| {
        s.spawn(move || {
            if let Some(mut i) = stdin {
                let _ = i.write_all(ts); // fails if ffmpeg gives up early; its exit code tells why
            }
        });
        child.wait_with_output()
    })
    .map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr)
            .lines()
            .last()
            .unwrap_or("cannot decode")
            .to_string());
    }
    Ok(Sample {
        frames: out.stdout.len() / (THUMB.0 * THUMB.1),
        max_luma: out.stdout.iter().copied().max().unwrap_or(0),
    })
}

/// Record `seconds` of a monitor into `file` with the arguments of the real capture.
pub fn record(
    spec: &CaptureSpec,
    m: &Monitor,
    how: Method,
    seconds: u32,
    file: &Path,
) -> Result<Sample, String> {
    let mut args = capture::ffmpeg_args(spec, m, how);
    args.pop(); // pipe:1
    args.extend(["-t".into(), seconds.to_string(), "-y".into()]);
    let mut child = crate::proc::command(&spec.ffmpeg)
        .args(args)
        .arg(file)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot start ffmpeg: {e}"))?;
    crate::proc::tie(&child);
    let mut err = child.stderr.take().ok_or("no stderr")?;
    let tail = std::thread::spawn(move || {
        let mut s = Vec::new();
        let _ = err.read_to_end(&mut s);
        String::from_utf8_lossy(&s)
            .lines()
            .last()
            .unwrap_or("")
            .to_string()
    });
    let until = Instant::now() + Duration::from_secs(u64::from(seconds) + 12);
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break Some(s),
            Ok(None) if Instant::now() < until => std::thread::sleep(Duration::from_millis(50)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };
    let tail = tail.join().unwrap_or_default();
    match status {
        Some(s) if s.success() => look_at(&spec.ffmpeg, file),
        Some(_) => Err(tail),
        None => Err("ffmpeg hung".into()),
    }
}

fn describe(how: Method) -> String {
    format!("{:?} + {}", how.backend, how.encoder.name())
}

/// Try the ways to record in order until one works.
fn video(
    spec: &CaptureSpec,
    m: &Monitor,
    try_it: &mut dyn FnMut(Method) -> Result<Sample, String>,
) -> Vec<Line> {
    let mut out = Vec::new();
    let all = capture::methods(m.vendor, spec.encoder, capture::first_backend(m.hdr, false));
    for (i, how) in all.iter().enumerate() {
        let name = describe(*how);
        match try_it(*how) {
            Ok(s) if s.is_black() => out.push((
                Level::Warn,
                format!("{name}: the recording is black ({} frames)", s.frames),
            )),
            Ok(s) if s.frames == 0 => out.push((Level::Warn, format!("{name}: no pictures"))),
            Ok(s) => {
                let want = spec.fps as usize * RECORD_S as usize;
                let slow = s.frames * 10 < want * 8;
                let level = if slow || i > 0 {
                    Level::Warn
                } else {
                    Level::Ok
                };
                let note = if slow { " (too slow)" } else { "" };
                out.push((
                    level,
                    format!(
                        "recording works: {name}, {} of {want} frames{note}",
                        s.frames
                    ),
                ));
                return out;
            }
            Err(e) => out.push((Level::Warn, format!("{name}: {e}"))),
        }
    }
    out.push((
        Level::Bad,
        "this PC cannot record clips; everything else still works".into(),
    ));
    out
}

const RECORD_S: u32 = 3;

/// Judge the facts about the PC.
fn judge(f: &PcFacts, monitors: &[Monitor], separate: &Result<(), String>) -> Vec<Line> {
    let mut v = Vec::new();
    if f.build > 0 && f.build < 19041 {
        v.push((
            Level::Warn,
            "Windows is older than version 2004: please install the Windows updates".into(),
        ));
    }
    for m in monitors.iter().filter(|m| m.hdr) {
        v.push((
            Level::Warn,
            format!(
                "HDR is on for {}: switch it off for the party (Settings > Display), clips would look washed out",
                m.device
            ),
        ));
    }
    match separate {
        Ok(()) => v.push((Level::Ok, "clips get only the sound of the game".into())),
        Err(e) => v.push((
            Level::Warn,
            format!("clips get everything this PC plays, also music and voice chat ({e})"),
        )),
    }
    if f.free_disk_mb > 0 && f.free_disk_mb < 10_000 {
        v.push((
            Level::Warn,
            format!("only {} GB free on the disk", f.free_disk_mb / 1000),
        ));
    }
    if !f.network.is_empty() && !f.network.iter().any(|n| n.kind == NetKind::Cable) {
        v.push((
            Level::Warn,
            "no network cable connected right now: bring one, Wi-Fi is too slow for the party"
                .into(),
        ));
    }
    for n in f.network.iter().filter(|n| n.kind == NetKind::Virtual) {
        v.push((
            Level::Warn,
            format!(
                "virtual network adapter \"{}\": VPN programs can hide LAN servers, quit them at the party",
                n.name
            ),
        ));
    }
    v
}

/// The GPU counters behind the automatic quality.
fn gpu_line(r: Result<crate::autoquality::Sample, String>) -> Line {
    match r {
        Ok(s) => (
            Level::Ok,
            format!(
                "GPU load readable (3D {:.0} % right now): the quality picks itself",
                s.three_d
            ),
        ),
        Err(e) => (
            Level::Warn,
            format!(
                "GPU load not readable ({e}): clips stay at 1080p60, the player can still choose"
            ),
        ),
    }
}

pub fn render(host: &str, results: &[Line], facts: &PcFacts, monitors: &[Monitor]) -> String {
    let worst = if results.iter().any(|r| r.0 == Level::Bad) {
        "PROBLEM: see below"
    } else if results.iter().any(|r| r.0 == Level::Warn) {
        "Works, with notes"
    } else {
        "Everything is fine"
    };
    let mut s = format!(
        "LAN Party Controller agent {}: PC check of {host}\r\nResult: {worst}\r\n\r\nPlease send this file to your host.\r\n\r\n",
        crate::update::VERSION
    );
    for (l, t) in results {
        let mark = match l {
            Level::Ok => "[ok]     ",
            Level::Warn => "[note]   ",
            Level::Bad => "[PROBLEM]",
        };
        s.push_str(&format!("{mark} {t}\r\n"));
    }
    s.push_str(&format!(
        "\r\nWindows:  {}\r\nCPU:      {}\r\nRAM:      {:.0} GB\r\nDisk:     {} GB free\r\n",
        facts.windows,
        facts.cpu,
        facts.ram_mb as f64 / 1024.0,
        facts.free_disk_mb / 1000
    ));
    for g in &facts.gpu_drivers {
        s.push_str(&format!("GPU:      {g}\r\n"));
    }
    for m in monitors {
        s.push_str(&format!(
            "Monitor:  {}x{} @ {} Hz{}{}, connected to {}\r\n",
            m.w,
            m.h,
            m.hz,
            if m.hdr { ", HDR on" } else { "" },
            if m.primary { ", main" } else { "" },
            m.gpu
        ));
    }
    for n in &facts.network {
        s.push_str(&format!(
            "Network:  {} ({:?}, {} Mbit/s)\r\n",
            n.name, n.kind, n.mbit
        ));
    }
    s
}

/// Run all tests (about 5 s) and return the report.
pub fn run(cfg: &AgentConfig, paths: &Paths) -> String {
    let spec = agent::capture_spec(cfg);
    let monitors = crate::platform::monitors();
    let facts = crate::platform::pc_facts(&paths.data_dir);
    let mut results = Vec::new();
    match monitors.iter().find(|m| m.primary).or(monitors.first()) {
        Some(m) => {
            let file = paths.data_dir.join("check.ts");
            results.extend(video(&spec, m, &mut |how| {
                let r = record(&spec, m, how, RECORD_S, &file);
                let _ = std::fs::remove_file(&file); // nobody keeps this recording
                r
            }));
        }
        None => results.push((Level::Bad, "no monitor found".into())),
    }
    results.extend(judge(&facts, &monitors, &crate::platform::can_separate()));
    results.push(gpu_line(crate::autoquality::probe()));
    for (l, t) in &results {
        crate::info!("check: {l:?} {t}");
    }
    render(&agent::hostname(), &results, &facts, &monitors)
}

fn file_name() -> String {
    format!("LAN party PC check {}.txt", agent::hostname())
}

/// Where the report goes.
pub fn desktop_file() -> Option<PathBuf> {
    crate::platform::desktop_dir().map(|d| d.join(file_name()))
}

/// Run and save to the desktop (else next to the log).
pub fn run_to_file(cfg: &AgentConfig, paths: &Paths) -> Result<PathBuf, String> {
    let text = run(cfg, paths);
    if let Some(file) = desktop_file()
        && std::fs::write(&file, &text).is_ok()
    {
        return Ok(file);
    }
    let file = paths.data_dir.join(file_name());
    std::fs::write(&file, &text).map_err(|e| e.to_string())?;
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec() -> CaptureSpec {
        agent::capture_spec(&AgentConfig::default())
    }

    fn good() -> Result<Sample, String> {
        Ok(Sample {
            frames: 178,
            max_luma: 200,
        })
    }

    #[test]
    fn gpu_line_says_whether_the_counters_work() {
        let ok = gpu_line(Ok(crate::autoquality::Sample::default()));
        assert_eq!(ok.0, Level::Ok);
        assert_eq!(gpu_line(Err("x".into())).0, Level::Warn);
    }

    #[test]
    fn first_way_works() {
        let amd = Monitor {
            vendor: 0x1002,
            ..Monitor::default()
        };
        let r = video(&spec(), &amd, &mut |_| good());
        assert_eq!((r.len(), r[0].0), (1, Level::Ok));
    }

    #[test]
    fn black_or_broken_ways_are_skipped_and_reported() {
        let nv = Monitor {
            vendor: 0x10DE,
            ..Monitor::default()
        };
        let mut n = 0;
        let r = video(&spec(), &nv, &mut |_| {
            n += 1;
            match n {
                1 => Err("no nvenc".into()),
                2 => Ok(Sample {
                    frames: 180,
                    max_luma: 2,
                }),
                _ => good(),
            }
        });
        assert_eq!(r.len(), 3);
        assert!(r[1].1.contains("black"));
        assert!(r[2].0 == Level::Warn && r[2].1.contains("Gfx"));
        let r = video(&spec(), &nv, &mut |_| Err("x".into()));
        assert_eq!(r.last().unwrap().0, Level::Bad);
    }

    #[test]
    fn report_names_the_problems() {
        let f = PcFacts {
            build: 18363,
            free_disk_mb: 5_000,
            network: vec![Net {
                name: "Tailscale".into(),
                ..Net::default()
            }],
            ..PcFacts::default()
        };
        let m = [Monitor {
            hdr: true,
            ..Monitor::default()
        }];
        let l = judge(&f, &m, &Err("old".into()));
        assert_eq!(l.iter().filter(|x| x.0 == Level::Warn).count(), 6);
        let t = render("pc1", &l, &f, &m);
        assert!(
            t.contains("Works, with notes") && t.contains("HDR is on") && t.contains("Tailscale")
        );
        assert!(render("pc1", &[(Level::Ok, "x".into())], &f, &m).contains("Everything is fine"));
    }

    /// Encode, then look at it through the pipe (full ffmpeg on Linux).
    #[cfg(unix)]
    #[test]
    fn black_and_visible_recordings_are_told_apart() {
        for (src, black) in [("color=black:", true), ("testsrc2=", false)] {
            let o = std::process::Command::new("ffmpeg")
                .args(["-v", "error", "-f", "lavfi", "-i"])
                .arg(format!("{src}s=640x360:r=30:d=1"))
                .args(["-c:v", "mpeg2video", "-f", "mpegts", "pipe:1"])
                .output();
            let Ok(o) = o else { return }; // no ffmpeg here
            let ts = o.stdout;
            let s = look_at_bytes(Path::new("ffmpeg"), ts.clone()).unwrap();
            assert!(s.frames > 20, "{src}: {s:?}");
            let k = glance_at_bytes(Path::new("ffmpeg"), &ts).unwrap();
            assert!(k.frames > 0 && k.frames < 10, "{src}: {k:?}");
            assert_eq!(k.is_black(), black, "{src}: {k:?}");
            assert_eq!(s.is_black(), black, "{src}: {s:?}");
        }
        assert!(look_at_bytes(Path::new("ffmpeg"), b"junk".to_vec()).is_err());
    }
}

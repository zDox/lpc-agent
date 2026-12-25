//! ffmpeg capture process: argument building (verified on AMD, 2026-12-04), the ways to capture and
//! encode (by GPU, with fallbacks), and the supervisor that feeds the ring buffer, detects hangs and restarts ffmpeg.

use crate::audio::AudioHandle;
use crate::clock::Clock;
use crate::ring::Ring;
use crate::screen::Monitor;
use std::io::{BufRead, BufReader, Read};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Encoder {
    Amf,
    Nvenc,
    /// Media Foundation: whatever hardware encoder the GPU driver offers (Intel), else software.
    Mf,
}

impl Encoder {
    pub fn name(self) -> &'static str {
        match self {
            Encoder::Amf => "h264_amf",
            Encoder::Nvenc => "h264_nvenc",
            Encoder::Mf => "h264_mf",
        }
    }

    pub fn from_vendor(vendor_id: u32) -> Self {
        match vendor_id {
            0x1002 => Encoder::Amf,
            0x10DE => Encoder::Nvenc,
            _ => Encoder::Mf,
        }
    }

    /// Rate control and preset, shared by the capture and the re-encoding of masked clips.
    pub fn args(self, bitrate_mbps: u32) -> Vec<String> {
        let b = bitrate_mbps;
        let opts: &[&str] = match self {
            Encoder::Amf => &["-usage", "transcoding", "-rc", "cbr"],
            Encoder::Nvenc => &["-preset", "p4", "-rc", "cbr"],
            Encoder::Mf => &["-rate_control", "cbr"],
        };
        let mut a = vec!["-c:v".to_string(), self.name().to_string()];
        a.extend(opts.iter().map(|x| x.to_string()));
        a.extend(["-b:v".into(), format!("{b}M")]);
        a.extend(["-maxrate".into(), format!("{b}M")]);
        a.extend(["-bufsize".into(), format!("{}M", b * 2)]);
        a
    }
}

/// `amf`, `nvenc`, `mf` (config override); `auto` → `None` (by GPU).
pub fn encoder_setting(setting: &str) -> Result<Option<Encoder>, String> {
    match setting.trim().to_ascii_lowercase().as_str() {
        "amf" | "h264_amf" => Ok(Some(Encoder::Amf)),
        "nvenc" | "h264_nvenc" => Ok(Some(Encoder::Nvenc)),
        "mf" | "h264_mf" => Ok(Some(Encoder::Mf)),
        "auto" | "" => Ok(None),
        other => Err(format!("unknown encoder setting {other:?}")),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backend {
    /// Desktop Duplication: cheapest, measured on AMD.
    Dda,
    /// Windows.Graphics.Capture: second way if Desktop Duplication fails or shows black.
    Gfx,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Method {
    pub backend: Backend,
    pub encoder: Encoder,
}

/// HDR monitors start with Windows.Graphics.Capture: it is the one made to hand out an SDR picture
/// of them. `other`: the recording was black that way.
pub fn first_backend(hdr: bool, other: bool) -> Backend {
    if hdr != other {
        Backend::Gfx
    } else {
        Backend::Dda
    }
}

/// Ways to record a monitor, best first.
pub fn methods(vendor: u32, forced: Option<Encoder>, first_backend: Backend) -> Vec<Method> {
    let first = forced.unwrap_or(Encoder::from_vendor(vendor));
    let mut encoders = vec![first];
    if forced.is_none() && first != Encoder::Mf {
        encoders.push(Encoder::Mf);
    }
    let second = match first_backend {
        Backend::Dda => Backend::Gfx,
        Backend::Gfx => Backend::Dda,
    };
    [first_backend, second]
        .into_iter()
        .flat_map(|backend| {
            encoders
                .iter()
                .map(move |&encoder| Method { backend, encoder })
        })
        .collect()
}

/// Each way gets two tries before the next one; after the last it starts over.
pub fn method_for(all: &[Method], failures: u32) -> Method {
    all[(failures / 2) as usize % all.len()]
}

#[derive(Debug, Clone)]
pub struct CaptureSpec {
    pub ffmpeg: PathBuf,
    /// `None`: by GPU.
    pub encoder: Option<Encoder>,
    pub fps: u32,
    pub bitrate_mbps: u32,
    pub gop_s: u32,
    pub max_height: u32,
}

/// Largest even size with the monitor's shape inside `max_h` lines (and 16:9 of that in width).
/// Never larger than the monitor.
pub fn fit(w: u32, h: u32, max_h: u32) -> (u32, u32) {
    if w == 0 || h == 0 {
        return (max_h * 16 / 9 / 2 * 2, max_h / 2 * 2);
    }
    let max_w = max_h * 16 / 9;
    let scale = (f64::from(max_w) / f64::from(w))
        .min(f64::from(max_h) / f64::from(h))
        .min(1.0);
    let even = |x: u32| (((f64::from(x) * scale / 2.0).round() as u32) * 2).max(2);
    (even(w), even(h))
}

/// ffmpeg arguments: capture as a filter (the `-f lavfi` input needs a decoder our minimal build
/// lacks) → scaled and converted to BT.709 on the GPU → hardware encoder, MPEG-TS on stdout.
pub fn ffmpeg_args(s: &CaptureSpec, m: &Monitor, how: Method) -> Vec<String> {
    let mut a: Vec<String> = ["-hide_banner", "-loglevel", "warning", "-nostdin"]
        .iter()
        .map(|x| x.to_string())
        .collect();
    a.extend([
        "-init_hw_device".into(),
        format!("d3d11va=cap:{}", m.adapter),
        "-filter_hw_device".into(),
        "cap".into(),
        "-filter_complex".into(),
    ]);
    let src = match how.backend {
        Backend::Dda => format!(
            "ddagrab=output_idx={}:framerate={}:draw_mouse=1",
            m.output, s.fps
        ),
        Backend::Gfx => format!("gfxcapture=hmonitor={}:max_framerate={}", m.handle, s.fps),
    };
    let (w, h) = fit(m.w, m.h, s.max_height);
    a.push(format!(
        "{src},scale_d3d11=width={w}:height={h}:format=nv12"
    ));
    a.extend(how.encoder.args(s.bitrate_mbps));
    if how.encoder == Encoder::Mf {
        a.extend(["-hw_encoding".into(), "1".into()]);
    }
    if how.backend == Backend::Gfx {
        // delivers frames only when something changes, at up to the monitor's rate
        a.extend(["-r".into(), s.fps.to_string()]);
    }
    a.extend([
        "-g".into(),
        (s.fps * s.gop_s.max(1)).to_string(),
        "-an".into(),
        "-f".into(),
        "mpegts".into(),
        "pipe:1".into(),
    ]);
    a
}

/// Supervision timings (overridable for tests).
#[derive(Debug, Clone, Copy)]
pub struct Timing {
    /// No bytes for this long while running → kill and restart.
    pub hang: Duration,
    /// Grace for the first bytes after spawn (encoder init).
    pub first_byte: Duration,
    pub backoff_min: Duration,
    pub backoff_max: Duration,
    /// A run shorter than this counts as a failure even with data (an encoder that dies a moment
    /// after its first bytes): the next capture method gets its turn.
    pub good_run: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            hang: Duration::from_secs(5),
            first_byte: Duration::from_secs(15),
            backoff_min: Duration::from_secs(1),
            backoff_max: Duration::from_secs(10),
            good_run: Duration::from_secs(10),
        }
    }
}

/// State shared between the supervisor thread and the rest of the agent.
pub struct CaptureShared {
    pub ring: Mutex<Ring>,
    pub audio: crate::audio::Sound,
    /// An ffmpeg process is alive and delivering data.
    pub running: AtomicBool,
    pub restarts: AtomicU64,
    /// Starts in a row that delivered nothing.
    pub failures: AtomicU32,
    /// The monitor changed: start over (set by the watcher).
    pub moved: AtomicBool,
    /// Not the usual backend first (set by the black test).
    pub other_backend: AtomicBool,
    pub last_error: Mutex<Option<String>>,
    /// How the current ffmpeg records.
    method: Mutex<Option<Method>>,
}

impl CaptureShared {
    pub fn new(ring: Ring) -> Arc<Self> {
        Arc::new(Self {
            ring: Mutex::new(ring),
            audio: crate::audio::Sound::default(),
            running: AtomicBool::new(false),
            restarts: AtomicU64::new(0),
            failures: AtomicU32::new(0),
            moved: AtomicBool::new(false),
            other_backend: AtomicBool::new(false),
            last_error: Mutex::new(None),
            method: Mutex::new(None),
        })
    }

    pub fn method(&self) -> Option<Method> {
        *self.method.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Returns whether it is a different one.
    pub fn set_method(&self, m: Method) -> bool {
        let mut g = self.method.lock().unwrap_or_else(|e| e.into_inner());
        g.replace(m) != Some(m)
    }

    pub fn error(&self) -> Option<String> {
        self.last_error
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn set_error(&self, e: Option<String>) {
        *self.last_error.lock().unwrap_or_else(|e| e.into_inner()) = e;
    }

    /// Length of the video and audio buffers (audio a bit longer: it has no keyframes to round to).
    pub fn set_buffer_seconds(&self, s: u32) {
        self.with_ring(|r| r.set_max_seconds(s));
        self.audio.set_max_seconds(s + 5);
    }

    pub fn with_ring<R>(&self, f: impl FnOnce(&mut Ring) -> R) -> R {
        f(&mut self.ring.lock().unwrap_or_else(|e| e.into_inner()))
    }
}

pub struct CaptureHandle {
    stop: Arc<AtomicBool>,
    join: Option<std::thread::JoinHandle<()>>,
    audio: Vec<AudioHandle>,
}

impl CaptureHandle {
    /// Record the sound as well, for as long as the video.
    pub fn with_audio(mut self, a: AudioHandle) -> Self {
        self.audio.push(a);
        self
    }

    /// Stop ffmpeg and the sound, and wipe both buffers.
    pub fn stop(mut self) {
        self.stop.store(true, Ordering::Relaxed);
        for a in self.audio.drain(..) {
            a.stop();
        }
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

impl Drop for CaptureHandle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// Run the supervisor on its own thread. `make_cmd` builds the (not yet spawned) command each time,
/// given the number of failed starts in a row; `None` = nothing to record yet, ask again.
pub fn start(
    make_cmd: impl Fn(u32) -> Option<Command> + Send + 'static,
    clock: Arc<Clock>,
    shared: Arc<CaptureShared>,
    timing: Timing,
) -> CaptureHandle {
    let stop = Arc::new(AtomicBool::new(false));
    let stop2 = stop.clone();
    let join = std::thread::Builder::new()
        .name("capture".into())
        .spawn(move || supervise(make_cmd, &clock, &shared, timing, &stop2))
        .ok();
    CaptureHandle {
        stop,
        join,
        audio: Vec::new(),
    }
}

fn supervise(
    make_cmd: impl Fn(u32) -> Option<Command>,
    clock: &Arc<Clock>,
    shared: &Arc<CaptureShared>,
    t: Timing,
    stop: &AtomicBool,
) {
    let mut backoff = t.backoff_min;
    let mut first = true;
    while !stop.load(Ordering::Relaxed) {
        if !first {
            shared.restarts.fetch_add(1, Ordering::Relaxed);
            // sleep in small steps so stop stays responsive
            let until = Instant::now() + backoff;
            while Instant::now() < until && !stop.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(50));
            }
            if stop.load(Ordering::Relaxed) {
                break;
            }
        }
        shared.moved.store(false, Ordering::Relaxed);
        let Some(cmd) = make_cmd(shared.failures.load(Ordering::Relaxed)) else {
            first = true;
            std::thread::sleep(Duration::from_millis(50));
            continue;
        };
        first = false;
        let started = Instant::now();
        let got_data = run_once(cmd, clock, shared, t, stop);
        if shared.moved.load(Ordering::Relaxed) {
            // another monitor: the old video must not end up in front of the new one
            shared.running.store(false, Ordering::Relaxed);
            shared.with_ring(Ring::clear);
            shared.failures.store(0, Ordering::Relaxed);
            first = true;
            continue;
        }
        if got_data && started.elapsed() >= t.good_run {
            shared.failures.store(0, Ordering::Relaxed);
        } else if stop.load(Ordering::Relaxed) {
            break;
        } else {
            shared.failures.fetch_add(1, Ordering::Relaxed);
        }
        shared.running.store(false, Ordering::Relaxed);
        backoff = if got_data && started.elapsed() > Duration::from_secs(30) {
            t.backoff_min
        } else {
            (backoff * 2).min(t.backoff_max)
        };
    }
    shared.running.store(false, Ordering::Relaxed);
    shared.with_ring(Ring::clear);
}

/// One ffmpeg lifetime. Returns whether any data was received.
fn run_once(
    mut cmd: Command,
    clock: &Arc<Clock>,
    shared: &Arc<CaptureShared>,
    t: Timing,
    stop: &AtomicBool,
) -> bool {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            let msg = format!("cannot start ffmpeg: {e}");
            crate::warn_!("{msg}");
            shared.set_error(Some(msg));
            return false;
        }
    };
    crate::proc::tie(&child);
    let (Some(mut out), Some(err)) = (child.stdout.take(), child.stderr.take()) else {
        let _ = child.kill();
        let _ = child.wait();
        return false;
    };
    shared.with_ring(Ring::reset_stream);
    let epoch = Instant::now();
    // millis since epoch of the last received chunk; 0 = nothing yet
    let last_data = Arc::new(AtomicU64::new(0));
    let bytes_total = Arc::new(AtomicU64::new(0));
    let reader = {
        let (shared, clock, last, total) = (
            shared.clone(),
            clock.clone(),
            last_data.clone(),
            bytes_total.clone(),
        );
        std::thread::spawn(move || {
            let mut buf = vec![0u8; 64 * 1024];
            loop {
                match out.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let now = clock.now_ms();
                        shared.with_ring(|r| r.feed(&buf[..n], now));
                        total.fetch_add(n as u64, Ordering::Relaxed);
                        last.store(epoch.elapsed().as_millis() as u64 + 1, Ordering::Relaxed);
                    }
                }
            }
        })
    };
    let stderr_tail = Arc::new(Mutex::new(String::new()));
    let err_thread = {
        let tail = stderr_tail.clone();
        std::thread::spawn(move || drain_stderr(err, &tail))
    };

    let mut reason: Option<String> = None;
    loop {
        if stop.load(Ordering::Relaxed) || shared.moved.load(Ordering::Relaxed) {
            break;
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                let tail = stderr_tail
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone();
                reason = Some(
                    format!("ffmpeg exited ({status}) {tail}")
                        .trim()
                        .to_string(),
                );
                break;
            }
            Ok(None) => {}
            Err(e) => {
                reason = Some(format!("ffmpeg wait failed: {e}"));
                break;
            }
        }
        let last = last_data.load(Ordering::Relaxed);
        let since = epoch.elapsed();
        if last == 0 {
            if since > t.first_byte {
                reason = Some("ffmpeg produced no data (start-up timeout)".into());
                break;
            }
        } else {
            shared.running.store(true, Ordering::Relaxed);
            let idle = since.saturating_sub(Duration::from_millis(last - 1));
            if idle > t.hang {
                reason = Some(format!("ffmpeg hung (no data for {} s)", idle.as_secs()));
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let _ = child.kill();
    let _ = child.wait();
    let _ = reader.join();
    let _ = err_thread.join();
    let got = bytes_total.load(Ordering::Relaxed) > 0;
    match reason {
        Some(r) => {
            crate::warn_!("capture: {r}");
            shared.set_error(Some(r));
        }
        None => shared.set_error(None),
    }
    if got && stop.load(Ordering::Relaxed) {
        shared.set_error(None);
    }
    got
}

/// Read ffmpeg's stderr to the end, whatever it contains: if nobody reads it, the pipe fills
/// and ffmpeg stops. Lines go to the log (at most 20 per 10 s) and the last one to `tail`.
fn drain_stderr(err: impl Read, tail: &Mutex<String>) {
    const BURST: u32 = 20;
    let mut r = BufReader::new(err);
    let mut buf = Vec::new();
    let (mut window, mut logged, mut skipped) = (Instant::now(), 0u32, 0u32);
    loop {
        buf.clear();
        match r.read_until(b'\n', &mut buf) {
            Ok(0) => break,
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
        let line = String::from_utf8_lossy(&buf).trim_end().to_string();
        if line.is_empty() {
            continue;
        }
        if window.elapsed() >= Duration::from_secs(10) {
            if skipped > 0 {
                crate::info!("ffmpeg: ({skipped} more lines not logged)");
            }
            (window, logged, skipped) = (Instant::now(), 0, 0);
        }
        if logged < BURST {
            crate::info!("ffmpeg: {line}");
            logged += 1;
        } else {
            skipped += 1;
        }
        *tail.lock().unwrap_or_else(|e| e.into_inner()) = line;
    }
}

/// While data flows the error is stale: clear it once the ring has video again.
pub fn clear_error_if_healthy(shared: &CaptureShared) {
    if shared.running.load(Ordering::Relaxed) && shared.with_ring(|r| r.gop_count()) > 0 {
        shared.set_error(None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use crate::mpegts::testgen::*;

    fn spec() -> CaptureSpec {
        CaptureSpec {
            ffmpeg: "ffmpeg".into(),
            encoder: None,
            fps: 60,
            bitrate_mbps: 15,
            gop_s: 1,
            max_height: 1080,
        }
    }

    #[test]
    fn args_for_a_second_monitor_on_amd() {
        let m = Monitor {
            adapter: 1,
            output: 2,
            w: 2560,
            h: 1440,
            ..Monitor::default()
        };
        let a = ffmpeg_args(&spec(), &m, methods(0x1002, None, Backend::Dda)[0]).join(" ");
        assert!(a.contains("-init_hw_device d3d11va=cap:1 -filter_hw_device cap"));
        assert!(a.contains(
            "ddagrab=output_idx=2:framerate=60:draw_mouse=1,scale_d3d11=width=1920:height=1080:format=nv12"
        ));
        assert!(a.contains(
            "-c:v h264_amf -usage transcoding -rc cbr -b:v 15M -maxrate 15M -bufsize 30M -g 60"
        ));
        assert!(a.ends_with("-an -f mpegts pipe:1"));
    }

    #[test]
    fn sizes_keep_the_shape() {
        assert_eq!(fit(1920, 1080, 1080), (1920, 1080));
        assert_eq!(fit(3840, 2160, 1080), (1920, 1080));
        assert_eq!(fit(3440, 1440, 1080), (1920, 804)); // ultrawide
        assert_eq!(fit(1920, 1200, 1080), (1728, 1080));
        assert_eq!(fit(1280, 1024, 1080), (1280, 1024)); // never enlarged
        assert_eq!(fit(1920, 1080, 720), (1280, 720));
        assert_eq!(fit(0, 0, 1080), (1920, 1080));
    }

    #[test]
    fn every_gpu_has_a_way_and_failures_move_on() {
        let names = |v| {
            methods(v, None, Backend::Dda)
                .iter()
                .map(|m| (m.backend, m.encoder))
                .collect::<Vec<_>>()
        };
        use Backend::*;
        use Encoder::*;
        assert_eq!(
            names(0x10DE),
            [(Dda, Nvenc), (Dda, Mf), (Gfx, Nvenc), (Gfx, Mf)]
        );
        assert_eq!(names(0x8086), [(Dda, Mf), (Gfx, Mf)]);
        let m = methods(0x1002, None, Backend::Dda);
        let seq: Vec<_> = (0..9).map(|n| method_for(&m, n)).collect();
        assert_eq!(
            (seq[0], seq[1], seq[2], seq[4], seq[8]),
            (m[0], m[0], m[1], m[2], m[0])
        );
        assert_eq!(methods(0x8086, Some(Amf), Backend::Dda).len(), 2);
        assert_eq!(encoder_setting("auto"), Ok(None));
        assert_eq!(encoder_setting("NVENC"), Ok(Some(Nvenc)));
        assert!(encoder_setting("quicksync").is_err());
    }

    #[cfg(unix)]
    fn fake_ts_file(name: &str) -> PathBuf {
        let mut v = [pat(), pmt(0x1b)].concat();
        for i in 0..90u64 {
            v.extend(video_start(90_000 + i * 1500, i % 30 == 0, None));
            v.extend(video_cont(2));
        }
        v.extend(other(0x300));
        let p = std::env::temp_dir().join(format!("lp-agent-{name}-{}.ts", std::process::id()));
        std::fs::write(&p, v).unwrap();
        p
    }

    #[cfg(unix)]
    fn fast() -> Timing {
        Timing {
            hang: Duration::from_millis(600),
            first_byte: Duration::from_secs(5),
            backoff_min: Duration::from_millis(100),
            backoff_max: Duration::from_millis(200),
            good_run: Duration::from_secs(2),
        }
    }

    #[test]
    fn stderr_is_read_past_bad_bytes() {
        let tail = Mutex::new(String::new());
        drain_stderr(&b"one\n\xff\xfe bad\r\nboom\n"[..], &tail);
        assert_eq!(*tail.lock().unwrap(), "boom");
    }

    #[cfg(unix)]
    #[test]
    fn short_runs_with_data_move_on_to_the_next_method() {
        let f = fake_ts_file("short");
        let shared = CaptureShared::new(Ring::new(30, 1 << 30));
        let seen = Arc::new(Mutex::new(Vec::new()));
        let (path, log) = (f.clone(), seen.clone());
        // "ffmpeg": a few bytes, then it dies
        let h = start(
            move |failures| {
                log.lock().unwrap().push(failures);
                let mut c = Command::new("sh");
                c.arg("-c").arg(format!("cat {}; exit 1", path.display()));
                Some(c)
            },
            Arc::new(Clock::default()),
            shared.clone(),
            fast(),
        );
        let deadline = Instant::now() + Duration::from_secs(10);
        while seen.lock().unwrap().len() < 4 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
        h.stop();
        let seen = seen.lock().unwrap().clone();
        assert!(seen.len() >= 4 && seen[3] >= 3, "{seen:?}");
        std::fs::remove_file(f).ok();
    }

    #[cfg(unix)]
    #[test]
    fn supervisor_fills_ring_detects_hang_restarts_and_clears_on_stop() {
        let f = fake_ts_file("sup");
        let shared = CaptureShared::new(Ring::new(30, 1 << 30));
        let clock = Arc::new(Clock::default());
        let path = f.clone();
        // "ffmpeg": prints the stream, then hangs
        let h = start(
            move |_| {
                let mut c = Command::new("sh");
                c.arg("-c").arg(format!("cat {}; sleep 30", path.display()));
                Some(c)
            },
            clock,
            shared.clone(),
            fast(),
        );
        let deadline = Instant::now() + Duration::from_secs(10);
        while shared.restarts.load(Ordering::Relaxed) < 2 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(
            shared.restarts.load(Ordering::Relaxed) >= 2,
            "no restart after hang"
        );
        assert!(
            shared.error().is_some_and(|e| e.contains("hung")),
            "{:?}",
            shared.error()
        );
        assert!(shared.with_ring(|r| r.gop_count()) >= 1);
        h.stop();
        assert_eq!(
            shared.with_ring(|r| r.gop_count()),
            0,
            "stop must wipe the buffer"
        );
        assert!(!shared.running.load(Ordering::Relaxed));
        std::fs::remove_file(f).ok();
    }

    #[cfg(unix)]
    #[test]
    fn supervisor_restarts_after_exit_and_reports_missing_binary() {
        let shared = CaptureShared::new(Ring::new(30, 1 << 30));
        let h = start(
            |_| Some(Command::new("/nonexistent/ffmpeg")),
            Arc::new(Clock::default()),
            shared.clone(),
            fast(),
        );
        let deadline = Instant::now() + Duration::from_secs(5);
        while shared.restarts.load(Ordering::Relaxed) < 2 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(shared.error().is_some_and(|e| e.contains("cannot start")));
        h.stop();

        let shared = CaptureShared::new(Ring::new(30, 1 << 30));
        let h = start(
            |_| {
                let mut c = Command::new("sh");
                c.arg("-c")
                    .arg("printf 'x\\377\\376\\n' >&2; echo boom >&2; exit 3");
                Some(c)
            },
            Arc::new(Clock::default()),
            shared.clone(),
            fast(),
        );
        let deadline = Instant::now() + Duration::from_secs(5);
        while shared.restarts.load(Ordering::Relaxed) < 1 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(
            shared
                .error()
                .is_some_and(|e| e.contains("exited") && e.contains("boom")),
            "{:?}",
            shared.error()
        );
        h.stop();
    }
}

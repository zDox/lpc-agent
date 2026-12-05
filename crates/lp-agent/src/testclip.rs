//! A clip straight to a file with the real pipeline (capture, game sound, masks, remux):
//! `lpc-agent capture-test` and the "Test clip" button on the player's page (plan 5.11).

use crate::capture::{self, CaptureSpec};
use crate::clock::Clock;
use crate::config::AgentConfig;
use crate::recorder::Recorder;
use crate::screen::GameView;
use crate::{agent, remux, ring};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Record for `seconds`, then write the last `keep_s` seconds to `out` (MP4). `game`: the exe
/// whose window counts as the game (`None`: the whole monitor, all sound).
pub fn record(
    cfg: &AgentConfig,
    spec: &CaptureSpec,
    game: Option<&str>,
    seconds: u64,
    keep_s: u64,
    out: &Path,
    say: &dyn Fn(&str),
) -> Result<(), String> {
    let clock = Arc::new(Clock::default());
    let buffer = seconds.max(keep_s).max(15) as u32 + 5;
    let shared = capture::CaptureShared::new(ring::Ring::new(
        buffer,
        cfg.max_buffer_mb as usize * 1024 * 1024,
    ));
    shared.set_buffer_seconds(buffer);
    let view = Arc::new(GameView::default());
    let handle = Recorder::start(cfg, spec, game, &clock, &shared, &view);
    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_secs(seconds) {
        std::thread::sleep(Duration::from_millis(200));
    }
    let cut = shared.with_ring(|r| {
        say(&format!(
            "buffered {:.1} s, {} GOPs, {} MB",
            r.buffered_s(),
            r.gop_count(),
            r.bytes() / 1_000_000
        ));
        let end = clock.now_ms();
        r.cut(end - keep_s as i64 * 1000, end)
    });
    let Some(cut) = cut else {
        let err = shared.error();
        handle.stop();
        return Err(format!("nothing recorded ({})", err.unwrap_or_default()));
    };
    say(&format!(
        "cut: {} bytes, video starts at {} ms, start_older_than_buffer={}, end_in_future={}",
        cut.ts.len(),
        cut.actual_start_ms,
        cut.start_older_than_buffer,
        cut.end_in_future
    ));
    if let Some(d) = out.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    let written = remux::remux_cut(
        &spec.ffmpeg,
        &cut,
        &shared.audio,
        cfg.video_latency_ms,
        |from, to| view.masks(from, to),
        agent::redo(&shared, spec),
        out,
    );
    handle.stop(); // after the remux: it wipes the sound buffer
    written.map_err(|e| format!("remux failed: {e}"))
}

//! Everything that runs while a game is recorded: the watcher (which monitor, what may be seen),
//! the video capture and the sound.

use crate::audio::{self, Source};
use crate::blacktest;
use crate::capture::{self, CaptureHandle, CaptureShared, CaptureSpec, Timing};
use crate::clock::Clock;
use crate::config::AgentConfig;
use crate::screen::{self, GameView, WatchHandle};
use std::sync::Arc;
use std::sync::atomic::Ordering;

pub struct Recorder {
    // stop order: the watcher may restart the capture, so it goes first
    watch: WatchHandle,
    capture: CaptureHandle,
    black: blacktest::Handle,
}

impl Recorder {
    /// `game`: id from the controller; `None` = no particular game (primary monitor, everything).
    pub fn start(
        cfg: &AgentConfig,
        spec: &CaptureSpec,
        game: Option<&str>,
        clock: &Arc<Clock>,
        shared: &Arc<CaptureShared>,
        view: &Arc<GameView>,
    ) -> Self {
        let exes = screen::exes_for(game, &cfg.game_exes);
        if game.is_some() && exes.is_empty() {
            crate::warn_!("no executable known for {game:?}: recording the whole primary monitor");
        }
        let moved = shared.clone();
        let watch = screen::start(
            exes,
            crate::platform::eyes(),
            clock.clone(),
            view.clone(),
            move || moved.moved.store(true, Ordering::Relaxed),
        );
        let black = blacktest::start(
            spec.ffmpeg.clone(),
            clock.clone(),
            shared.clone(),
            view.clone(),
        );
        let (spec, v, s) = (spec.clone(), view.clone(), shared.clone());
        shared.failures.store(0, Ordering::Relaxed);
        shared.other_backend.store(false, Ordering::Relaxed);
        let mut capture = capture::start(
            move |failures| {
                let m = v.target()?;
                let first = capture::first_backend(m.hdr, s.other_backend.load(Ordering::Relaxed));
                let all = capture::methods(m.vendor, spec.encoder, first);
                let how = capture::method_for(&all, failures);
                if s.set_method(how) {
                    crate::info!("capture: {:?} with {}", how.backend, how.encoder.name());
                }
                let mut c = crate::proc::command(&spec.ffmpeg);
                c.args(capture::ffmpeg_args(&spec, &m, how));
                Some(c)
            },
            clock.clone(),
            shared.clone(),
            Timing::default(),
        );
        if cfg.audio {
            let game = Source::Game {
                view: view.clone(),
                whole_pc: shared.audio.whole_pc.clone(),
            };
            capture =
                capture.with_audio(audio::start(game, clock.clone(), shared.audio.game.clone()));
        }
        if cfg.mic {
            capture = capture.with_audio(audio::start(
                Source::Mic,
                clock.clone(),
                shared.audio.mic.clone(),
            ));
        }
        Self {
            watch,
            capture,
            black,
        }
    }

    /// Stop everything and wipe the buffers.
    pub fn stop(self) {
        drop(self.black);
        self.watch.stop();
        self.capture.stop();
    }
}

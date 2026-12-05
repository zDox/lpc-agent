//! What is on which monitor: monitors, the game's window, and the history of what could be seen on
//! the recorded monitor (needed to black out everything that is not the game, brief §3f decision 1).

use crate::clock::Clock;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// A monitor as `ddagrab` sees it (adapter + output index).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Monitor {
    pub adapter: u32,
    pub output: u32,
    pub vendor: u32,
    pub gpu: String,
    /// `\\.\DISPLAY1`
    pub device: String,
    /// `HMONITOR`
    pub handle: isize,
    pub w: u32,
    pub h: u32,
    pub hz: u32,
    pub hdr: bool,
    pub primary: bool,
}

/// The foreground window.
#[derive(Debug, Clone, PartialEq)]
pub struct Foreground {
    pub pid: u32,
    /// Executable file name.
    pub exe: String,
    pub monitor: isize,
    /// Part of the monitor its client area covers (left, top, right, bottom; 0..1).
    pub rect: [f32; 4],
}

/// What the recorded monitor shows of the game.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Shown {
    /// Something else is in front: nothing may be seen in a clip.
    Nothing,
    Full,
    /// The game runs in a window: only this part may be seen.
    Part([f32; 4]),
}

impl Shown {
    fn of(rect: [f32; 4]) -> Self {
        let [l, t, r, b] = rect;
        if l <= 0.005 && t <= 0.005 && r >= 0.995 && b >= 0.995 {
            Shown::Full
        } else if r <= l || b <= t {
            Shown::Nothing
        } else {
            Shown::Part(rect)
        }
    }
}

/// A span of a clip (seconds from its start) in which not everything may be seen.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Mask {
    pub from_s: f64,
    pub to_s: f64,
    /// `None`: black and silent. `Some`: black around this part.
    pub keep: Option<[f32; 4]>,
}

/// Safety margin before a focus change (polling interval, capture jitter) …
const PAD_MS: i64 = 250;
/// … and after the game is back: its window is in front before it has drawn anything (0.3 s of
/// desktop measured with a slow window).
const PAD_AFTER_MS: i64 = 750;
const HISTORY_MS: i64 = 700_000;

/// Changes of [`Shown`] over time (controller clock).
#[derive(Debug, Default)]
pub struct Timeline {
    changes: VecDeque<(i64, Shown)>,
}

impl Timeline {
    pub fn clear(&mut self) {
        self.changes.clear();
    }

    pub fn push(&mut self, at_ms: i64, s: Shown) {
        if self.changes.back().is_some_and(|(_, l)| *l == s) {
            return;
        }
        self.changes.push_back((at_ms, s));
        while self.changes.len() > 1 && self.changes[1].0 < at_ms - HISTORY_MS {
            self.changes.pop_front();
        }
    }

    /// Masks for the clip `[from_ms, to_ms]`. Times before the first entry are unknown → hidden.
    pub fn masks(&self, from_ms: i64, to_ms: i64) -> Vec<Mask> {
        let mut spans: Vec<(i64, i64, Shown)> = Vec::new();
        let first = self.changes.front().map_or(i64::MAX, |c| c.0);
        if first.saturating_add(PAD_AFTER_MS) > from_ms {
            spans.push((i64::MIN, first, Shown::Nothing));
        }
        for (i, (at, s)) in self.changes.iter().enumerate() {
            let end = self.changes.get(i + 1).map_or(i64::MAX, |c| c.0);
            spans.push((*at, end, *s));
        }
        let mut out: Vec<Mask> = Vec::new();
        for (a, b, s) in spans {
            let keep = match s {
                Shown::Full => continue,
                Shown::Nothing => None,
                Shown::Part(r) => Some(r),
            };
            let a = a.saturating_sub(PAD_MS).max(from_ms);
            let b = b.saturating_add(PAD_AFTER_MS).min(to_ms);
            if b <= a {
                continue;
            }
            let (from_s, to_s) = ((a - from_ms) as f64 / 1e3, (b - from_ms) as f64 / 1e3);
            match out.last_mut() {
                Some(l) if l.keep == keep && from_s <= l.to_s => l.to_s = l.to_s.max(to_s),
                _ => out.push(Mask { from_s, to_s, keep }),
            }
        }
        if out.len() > MAX_MASKS {
            // wild switching: hide everything from the first to the last switch
            let (from_s, to_s) = (out[0].from_s, out[out.len() - 1].to_s);
            out = vec![Mask {
                from_s,
                to_s,
                keep: None,
            }];
        }
        out
    }
}

/// Keeps ffmpeg's command line far below the Windows limit.
const MAX_MASKS: usize = 40;

/// How much of a clip of `len_s` seconds is completely hidden (0..1).
pub fn hidden_share(masks: &[Mask], len_s: f64) -> f64 {
    let mut end = 0.0f64;
    let mut sum = 0.0;
    for m in masks.iter().filter(|m| m.keep.is_none()) {
        sum += (m.to_s - m.from_s.max(end)).max(0.0);
        end = end.max(m.to_s);
    }
    if len_s > 0.0 { sum / len_s } else { 0.0 }
}

/// Executables per game id. The event is recorded only while one of them runs, and only its window
/// is visible in clips. Extended/overridden by `game_exes` in the agent config.
pub fn default_exes(game: &str) -> &'static [&'static str] {
    match game {
        "cs2" => &["cs2.exe"],
        "trackmania" => &["Trackmania.exe"],
        "manhunt" => &["javaw.exe"],
        "among_us" => &["Among Us.exe"],
        "tabg" => &["TotallyAccurateBattlegrounds.exe", "TABG.exe"],
        "peak" => &["PEAK.exe"],
        "chained" => &["ChainedTogether-Win64-Shipping.exe", "ChainedTogether.exe"],
        "lol" => &["League of Legends.exe"],
        _ => &[],
    }
}

pub fn exes_for(game: Option<&str>, own: &HashMap<String, Vec<String>>) -> Vec<String> {
    let Some(game) = game else {
        return Vec::new();
    };
    match own.get(game) {
        Some(v) => v.clone(),
        None => default_exes(game).iter().map(|s| s.to_string()).collect(),
    }
}

pub fn is_game(exes: &[String], exe: &str) -> bool {
    exes.iter().any(|e| e.eq_ignore_ascii_case(exe))
}

/// Process whose sound belongs into the clips.
pub const PID_NONE: u32 = 0;
/// No executable known for this game: record the whole PC.
pub const PID_ALL: u32 = u32::MAX;

/// Result of watching the game, shared with the capture, the sound and the clip cutter.
#[derive(Default)]
pub struct GameView {
    pub timeline: Mutex<Timeline>,
    /// Monitor to record; `None` until the game was in front once.
    pub target: Mutex<Option<Monitor>>,
    pub pid: AtomicU32,
    /// The executables are unknown: nothing is masked.
    pub unmasked: AtomicBool,
}

impl GameView {
    pub fn target(&self) -> Option<Monitor> {
        self.target
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn set_target(&self, m: Option<Monitor>) {
        *self.target.lock().unwrap_or_else(|e| e.into_inner()) = m;
    }

    pub fn masks(&self, from_ms: i64, to_ms: i64) -> Vec<Mask> {
        if self.unmasked.load(Ordering::Relaxed) {
            return Vec::new();
        }
        self.timeline
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .masks(from_ms, to_ms)
    }

    fn push(&self, at_ms: i64, s: Shown) {
        self.timeline
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(at_ms, s);
    }
}

/// Where the watcher gets its facts from (Windows, or a script in tests).
pub trait Eyes: Send + 'static {
    fn foreground(&mut self) -> Option<Foreground>;
    fn monitors(&mut self) -> Vec<Monitor>;
    /// A running process with one of these names; `current` if it is still one of them.
    fn find_process(&mut self, exes: &[String], current: u32) -> Option<u32>;
}

pub struct Watcher {
    exes: Vec<String>,
    last_scan: Option<Instant>,
}

const SCAN_EVERY: Duration = Duration::from_secs(2);
const POLL: Duration = Duration::from_millis(50);

impl Watcher {
    pub fn new(exes: Vec<String>) -> Self {
        Self {
            exes,
            last_scan: None,
        }
    }

    /// One look at the screen. Returns whether the monitor to record changed.
    pub fn step(&mut self, eyes: &mut dyn Eyes, view: &GameView, now_ms: i64) -> bool {
        if self.exes.is_empty() {
            view.unmasked.store(true, Ordering::Relaxed);
            view.pid.store(PID_ALL, Ordering::Relaxed);
            if view.target().is_some() {
                return false;
            }
            let m = eyes.monitors();
            let m = m.iter().find(|m| m.primary).or(m.first()).cloned();
            let found = m.is_some();
            view.set_target(m);
            return found;
        }
        let fg = eyes.foreground().filter(|f| is_game(&self.exes, &f.exe));
        let Some(fg) = fg else {
            view.push(now_ms, Shown::Nothing);
            if self.last_scan.is_none_or(|t| t.elapsed() >= SCAN_EVERY) {
                self.last_scan = Some(Instant::now());
                let pid = eyes
                    .find_process(&self.exes, view.pid.load(Ordering::Relaxed))
                    .unwrap_or(PID_NONE);
                view.pid.store(pid, Ordering::Relaxed);
            }
            return false;
        };
        view.pid.store(fg.pid, Ordering::Relaxed);
        let mut changed = false;
        if view.target().is_none_or(|t| t.handle != fg.monitor) {
            let m = eyes.monitors().into_iter().find(|m| m.handle == fg.monitor);
            if m.is_some() {
                view.set_target(m);
                changed = true;
            }
        }
        // a game on a monitor that cannot be recorded is not visible in the recording
        let on_target = view.target().is_some_and(|t| t.handle == fg.monitor);
        view.push(
            now_ms,
            if on_target {
                Shown::of(fg.rect)
            } else {
                Shown::Nothing
            },
        );
        changed
    }
}

/// Runs the watcher while recording; `stop` ends it and forgets everything.
pub struct WatchHandle {
    stop: Arc<AtomicBool>,
    join: Option<std::thread::JoinHandle<()>>,
    view: Arc<GameView>,
}

impl WatchHandle {
    pub fn stop(mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
        reset(&self.view);
    }
}

impl Drop for WatchHandle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn reset(view: &GameView) {
    view.timeline
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    view.set_target(None);
    view.pid.store(PID_NONE, Ordering::Relaxed);
    view.unmasked.store(false, Ordering::Relaxed);
}

/// `on_move`: the monitor to record changed (restart the capture).
pub fn start(
    exes: Vec<String>,
    mut eyes: impl Eyes,
    clock: Arc<Clock>,
    view: Arc<GameView>,
    on_move: impl Fn() + Send + 'static,
) -> WatchHandle {
    reset(&view);
    let stop = Arc::new(AtomicBool::new(false));
    let (s, v) = (stop.clone(), view.clone());
    let join = std::thread::Builder::new()
        .name("watch".into())
        .spawn(move || {
            let mut w = Watcher::new(exes);
            while !s.load(Ordering::Relaxed) {
                if w.step(&mut eyes, &v, clock.now_ms()) {
                    if let Some(m) = v.target() {
                        crate::info!("recording {} ({}x{}, {})", m.device, m.w, m.h, m.gpu);
                    }
                    on_move();
                }
                std::thread::sleep(POLL);
            }
        })
        .ok();
    WatchHandle { stop, join, view }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FULL: [f32; 4] = [0.0, 0.0, 1.0, 1.0];

    #[test]
    fn alt_tab_is_hidden_with_a_margin() {
        let mut t = Timeline::default();
        t.push(0, Shown::Full);
        t.push(10_000, Shown::Nothing);
        t.push(12_000, Shown::Full);
        assert_eq!(
            t.masks(5_000, 20_000),
            vec![Mask {
                from_s: 4.75,
                to_s: 7.75,
                keep: None
            }]
        );
        assert!(t.masks(13_000, 20_000).is_empty());
        assert_eq!(t.masks(11_000, 11_500).len(), 1);
    }

    #[test]
    fn unknown_past_is_hidden() {
        let t = Timeline::default();
        assert_eq!(hidden_share(&t.masks(0, 10_000), 10.0), 1.0);
        let mut t = Timeline::default();
        t.push(5_000, Shown::Full);
        let m = t.masks(0, 10_000);
        assert_eq!((m.len(), m[0].from_s, m[0].to_s), (1, 0.0, 5.75));
    }

    #[test]
    fn windowed_game_keeps_its_part_and_many_switches_collapse() {
        let r = [0.1, 0.1, 0.6, 0.7];
        let mut t = Timeline::default();
        t.push(0, Shown::of(r));
        assert_eq!(t.masks(1_000, 2_000)[0].keep, Some(r));
        assert_eq!(hidden_share(&t.masks(1_000, 2_000), 1.0), 0.0);
        let mut t = Timeline::default();
        for i in 0..200 {
            t.push(
                i * 1000,
                if i % 2 == 0 {
                    Shown::Full
                } else {
                    Shown::Nothing
                },
            );
        }
        let m = t.masks(0, 200_000);
        assert_eq!((m.len(), m[0].keep), (1, None));
    }

    #[derive(Default, Clone)]
    struct Script(Arc<Mutex<Scene>>);
    type Scene = (Option<Foreground>, Vec<Monitor>, Option<u32>);
    impl Eyes for Script {
        fn foreground(&mut self) -> Option<Foreground> {
            self.0.lock().unwrap().0.clone()
        }
        fn monitors(&mut self) -> Vec<Monitor> {
            self.0.lock().unwrap().1.clone()
        }
        fn find_process(&mut self, _: &[String], _: u32) -> Option<u32> {
            self.0.lock().unwrap().2
        }
    }

    fn mon(handle: isize, primary: bool) -> Monitor {
        Monitor {
            handle,
            primary,
            ..Monitor::default()
        }
    }

    fn fg(exe: &str, monitor: isize) -> Option<Foreground> {
        Some(Foreground {
            pid: 7,
            exe: exe.into(),
            monitor,
            rect: FULL,
        })
    }

    #[test]
    fn watcher_follows_the_game() {
        let s = Script::default();
        let mut eyes = s.clone();
        s.0.lock().unwrap().1 = vec![mon(1, true), mon(2, false)];
        let view = GameView::default();
        let mut w = Watcher::new(vec!["cs2.exe".into()]);
        // browser in front, game not started: no monitor is recorded
        s.0.lock().unwrap().0 = fg("firefox.exe", 1);
        assert!(!w.step(&mut eyes, &view, 0));
        assert_eq!(view.target(), None);
        assert_eq!(view.pid.load(Ordering::Relaxed), PID_NONE);
        // game on the second monitor
        s.0.lock().unwrap().0 = fg("CS2.exe", 2);
        assert!(w.step(&mut eyes, &view, 1_000));
        assert_eq!(view.target().unwrap().handle, 2);
        assert_eq!(view.pid.load(Ordering::Relaxed), 7);
        assert!(!w.step(&mut eyes, &view, 1_050));
        // alt-tab: hidden, the monitor stays
        s.0.lock().unwrap().0 = fg("discord.exe", 2);
        assert!(!w.step(&mut eyes, &view, 5_000));
        assert_eq!(view.target().unwrap().handle, 2);
        assert_eq!(view.masks(2_000, 4_000), vec![]);
        assert_eq!(view.masks(5_000, 6_000).len(), 1);
        // the game moves to the first monitor
        s.0.lock().unwrap().0 = fg("cs2.exe", 1);
        assert!(w.step(&mut eyes, &view, 9_000));
        assert_eq!(view.target().unwrap().handle, 1);
    }

    #[test]
    fn game_without_known_executable_records_the_primary_monitor() {
        let s = Script::default();
        s.0.lock().unwrap().1 = vec![mon(1, false), mon(2, true)];
        let view = GameView::default();
        let mut w = Watcher::new(exes_for(Some("con"), &HashMap::new()));
        assert!(w.step(&mut s.clone(), &view, 0));
        assert_eq!(view.target().unwrap().handle, 2);
        assert!(view.masks(0, 1_000).is_empty());
        assert_eq!(view.pid.load(Ordering::Relaxed), PID_ALL);
    }

    #[test]
    fn exes_can_be_overridden() {
        let own = HashMap::from([("con".to_string(), vec!["con.exe".to_string()])]);
        assert_eq!(exes_for(Some("con"), &own), ["con.exe"]);
        assert_eq!(exes_for(Some("cs2"), &own), ["cs2.exe"]);
        assert!(exes_for(None, &own).is_empty());
    }
}

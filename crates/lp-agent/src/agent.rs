//! The agent core: controller connection (discovery, clock, WebSocket), recording control,
//! clip saving and the upload loop. Platform independent; the Windows UI only reads [`Status`]
//! and feeds hotkey presses in.

use crate::capture::{self, CaptureShared, CaptureSpec};
use crate::clock::{self, Clock};
use crate::config::{AgentConfig, DeviceState, Paths};
use crate::ctrl::{self, Controller};
use crate::modfile::ModFiles;
use crate::queue::{self, Queue};
use crate::recorder::Recorder;
use crate::ring::Ring;
use crate::screen::GameView;
use crate::state::{RecState, Status, Transition};
use crate::update;
use lp_api::{AgentCommand, AgentMessage, AgentSettings, Quality};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tungstenite::{Message, WebSocket};

pub fn hostname() -> String {
    std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| "unknown".into())
}

/// The configured or unpacked ffmpeg (`main` sets it), else the one next to the agent.
pub fn ffmpeg_path(cfg: &AgentConfig) -> PathBuf {
    if let Some(p) = &cfg.ffmpeg_path {
        return p.clone();
    }
    let name = if cfg!(windows) {
        "ffmpeg.exe"
    } else {
        "ffmpeg"
    };
    std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(|d| d.join(name)))
        .unwrap_or_else(|| PathBuf::from(name))
}

pub fn capture_spec(cfg: &AgentConfig) -> CaptureSpec {
    CaptureSpec {
        ffmpeg: ffmpeg_path(cfg),
        encoder: capture::encoder_setting(&cfg.encoder).unwrap_or_else(|e| {
            crate::warn_!("{e}, choosing by GPU");
            None
        }),
        fps: cfg.fps,
        bitrate_mbps: cfg.bitrate_mbps,
        gop_s: cfg.gop_s,
        max_height: cfg.max_height,
    }
}

/// Encoder for clips with blacked-out parts: the one that records right now.
pub fn redo(shared: &CaptureShared, spec: &CaptureSpec) -> crate::remux::Redo {
    crate::remux::Redo {
        encoder: shared.method().map_or(capture::Encoder::Mf, |m| m.encoder),
        bitrate_mbps: spec.bitrate_mbps,
    }
}

/// Where the test clip goes: the desktop, else the agent's folder. "Remove" deletes it.
pub fn test_clip_file(paths: &Paths) -> PathBuf {
    crate::platform::desktop_dir()
        .unwrap_or_else(|| paths.data_dir.clone())
        .join("LAN party test clip.mp4")
}

pub struct Core {
    pub cfg: AgentConfig,
    pub paths: Paths,
    pub clock: Arc<Clock>,
    pub shared: Arc<CaptureShared>,
    pub view: Arc<GameView>,
    pub status: Arc<Mutex<Status>>,
    pub queue: Arc<Queue>,
    pub quit: Arc<AtomicBool>,
    spec: CaptureSpec,
    /// `None` until paired.
    token: Mutex<Option<String>>,
    /// A PC check is running.
    checking: AtomicBool,
    base: Mutex<Option<String>>,
    /// Version the controller offers.
    latest: Mutex<Option<String>>,
    /// Version that lies verified next to our exe: `main` installs it after the shutdown.
    staged: Mutex<Option<String>>,
    /// Clips being cut right now.
    saving: AtomicU32,
    out_tx: Mutex<Sender<AgentMessage>>,
    out_rx: Mutex<Receiver<AgentMessage>>,
    /// The player's settings (plan 5.11); `settings_gen` counts changes for the UI thread.
    settings: Mutex<AgentSettings>,
    pub settings_gen: AtomicU64,
    /// A short note for the "Clip saved" box, taken by the UI thread.
    notice: Mutex<Option<String>>,
    /// Pairing page while not paired (the tray opens it again).
    pair_url: Mutex<Option<String>>,
}

impl Core {
    pub fn new(
        cfg: AgentConfig,
        paths: Paths,
        spec: CaptureSpec,
        token: Option<String>,
        quit: Arc<AtomicBool>,
    ) -> std::io::Result<Arc<Self>> {
        let queue = Arc::new(Queue::new(&paths.clips_dir())?);
        let settings = crate::settings::load(&paths.data_dir.join("settings.json"), &cfg.hotkey);
        let (tx, rx) = channel();
        let ring = Ring::new(
            cfg.default_buffer_s,
            cfg.max_buffer_mb as usize * 1024 * 1024,
        );
        Ok(Arc::new(Self {
            cfg,
            paths,
            clock: Arc::new(Clock::default()),
            shared: CaptureShared::new(ring),
            view: Arc::default(),
            status: Arc::default(),
            queue,
            quit,
            spec,
            token: Mutex::new(token),
            checking: AtomicBool::new(false),
            base: Mutex::new(None),
            latest: Mutex::new(None),
            staged: Mutex::new(None),
            saving: AtomicU32::new(0),
            out_tx: Mutex::new(tx),
            out_rx: Mutex::new(rx),
            settings: Mutex::new(settings),
            settings_gen: AtomicU64::new(0),
            notice: Mutex::new(None),
            pair_url: Mutex::new(None),
        }))
    }

    fn st(&self) -> std::sync::MutexGuard<'_, Status> {
        self.status.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn status_snapshot(&self) -> Status {
        self.st().clone()
    }

    fn send(&self, m: AgentMessage) {
        let _ = self
            .out_tx
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .send(m);
    }

    fn token(&self) -> Option<String> {
        self.token.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn set_token(&self, t: Option<String>) {
        *self.token.lock().unwrap_or_else(|e| e.into_inner()) = t;
    }

    pub fn settings(&self) -> AgentSettings {
        self.settings
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Show a short note in the "Clip saved" box (UI thread).
    pub fn notify(&self, text: &str) {
        crate::info!("notice: {text}");
        *self.notice.lock().unwrap_or_else(|e| e.into_inner()) = Some(text.to_string());
    }

    pub fn take_notice(&self) -> Option<String> {
        self.notice.lock().unwrap_or_else(|e| e.into_inner()).take()
    }

    /// Tray "Open my page": the player's page, logged in through a one-time link; while not
    /// paired, the pairing page.
    pub fn open_page(self: &Arc<Self>) {
        let me = self.clone();
        let _ = std::thread::Builder::new()
            .name("open".into())
            .spawn(move || {
                let pair = me
                    .pair_url
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone();
                let base = me.base.lock().unwrap_or_else(|e| e.into_inner()).clone();
                let url = match (me.token(), base) {
                    (Some(t), Some(b)) => match Controller::new(&b).phone_link(&t) {
                        Ok(l) => Some(l.url),
                        Err(e) => {
                            crate::warn_!("page link: {e}");
                            Some(format!("{b}/me"))
                        }
                    },
                    (None, _) => pair,
                    (Some(_), None) => None,
                };
                match url {
                    Some(u) => {
                        crate::info!("opening the player's page");
                        crate::platform::open(&u)
                    }
                    None => crate::platform::tell(
                        "LAN Party Controller agent",
                        "The controller is not reachable right now. Is this PC on the party network?",
                    ),
                }
            });
    }

    /// "Test clip" from the player's page: 8 s with the player's quality, the last 6 s go to a
    /// file on the desktop that opens at once. Not uploaded. Not while a game is recorded.
    fn test_clip(self: &Arc<Self>) {
        if self.status_snapshot().capture_running {
            self.notify("Test clips only between games");
            return;
        }
        if self.checking.swap(true, Ordering::Relaxed) {
            return;
        }
        let me = self.clone();
        let _ = std::thread::Builder::new()
            .name("test-clip".into())
            .spawn(move || {
                let settings = me.settings();
                let q = settings.quality;
                let spec =
                    crate::settings::spec_for(&me.spec, q).unwrap_or_else(|| me.spec.clone());
                let cfg = me.cfg_with(&settings);
                let file = test_clip_file(&me.paths);
                crate::info!("test clip ({q:?}) to {}", file.display());
                me.notify("Recording a test clip ...");
                match crate::testclip::record(&cfg, &spec, None, 8, 6, &file, &|t| {
                    crate::info!("test clip: {t}")
                }) {
                    Ok(()) => {
                        me.notify("Test clip saved");
                        crate::platform::open(&file.to_string_lossy());
                    }
                    Err(e) => {
                        crate::warn_!("test clip: {e}");
                        crate::platform::tell(
                            "LAN Party Controller agent",
                            &format!("The test clip did not work: {e}"),
                        );
                    }
                }
                me.checking.store(false, Ordering::Relaxed);
            });
    }

    /// The config with the player's choices applied (the microphone, decision 4).
    fn cfg_with(&self, s: &AgentSettings) -> AgentConfig {
        let mut c = self.cfg.clone();
        c.mic = s.mic;
        c
    }

    fn start_capture(&self, rec: &RecState, capture: &mut Option<Recorder>) {
        if let Some(h) = capture.take() {
            h.stop();
        }
        let settings = self.settings();
        let Some(spec) = crate::settings::spec_for(&self.spec, settings.quality) else {
            crate::info!("recording is off (player's setting)");
            return;
        };
        self.shared.with_ring(Ring::clear);
        self.shared.set_buffer_seconds(rec.buffer_s);
        *capture = Some(Recorder::start(
            &self.cfg_with(&settings),
            &spec,
            rec.game.as_deref(),
            &self.clock,
            &self.shared,
            &self.view,
        ));
    }

    fn apply_settings(&self, new: AgentSettings, rec: &RecState, capture: &mut Option<Recorder>) {
        let old = std::mem::replace(
            &mut *self.settings.lock().unwrap_or_else(|e| e.into_inner()),
            new.clone(),
        );
        if old == new {
            return;
        }
        crate::info!(
            "settings: hotkey {} quality {:?} mic {}",
            new.hotkey,
            new.quality,
            new.mic
        );
        crate::settings::save(&self.paths.data_dir.join("settings.json"), &new);
        self.settings_gen.fetch_add(1, Ordering::Relaxed);
        if (old.quality != new.quality || old.mic != new.mic) && rec.recording {
            if new.quality == Quality::Off {
                if let Some(h) = capture.take() {
                    h.stop();
                }
                self.shared.with_ring(Ring::clear);
            } else {
                self.start_capture(rec, capture);
            }
        }
    }

    /// "Check my PC" on its own thread; `ask` first wants the player's OK.
    pub fn check_pc(self: &Arc<Self>, ask: bool) {
        if self.checking.swap(true, Ordering::Relaxed) {
            return;
        }
        let me = self.clone();
        let _ = std::thread::Builder::new()
            .name("check".into())
            .spawn(move || {
                let title = "LAN Party Controller agent";
                let go = !ask
                    || crate::platform::ask(
                        title,
                        "The party network was not found, so this PC is probably still at home.\n\n\
                         Check now if this PC is ready for the party? It records the screen for 3 seconds \
                         (the recording is deleted at once) and puts a text file on the desktop.",
                    );
                if go && me.status_snapshot().recording {
                    crate::platform::tell(title, "A game is running. Please check this PC later.");
                } else if go {
                    match crate::check::run_to_file(&me.cfg, &me.paths) {
                        Ok(f) => crate::platform::open(&f.to_string_lossy()),
                        Err(e) => crate::warn_!("check: {e}"),
                    }
                }
                me.checking.store(false, Ordering::Relaxed);
            });
    }

    /// "Remove": stop recording, finish the uploads, quit; `main` then deletes everything.
    pub fn remove(self: &Arc<Self>) {
        if self.st().removing {
            return;
        }
        let me = self.clone();
        let _ = std::thread::Builder::new()
            .name("remove".into())
            .spawn(move || {
                let title = "LAN Party Controller agent";
                if !crate::platform::ask(
                    title,
                    "Remove the agent from this PC?\n\nClips that are still waiting are uploaded first. Then the \
                     program, its settings, its log and its clips are deleted. Your games are not touched.",
                ) {
                    return;
                }
                me.st().removing = true;
                update::confirm(&me.paths); // an old version must not come back
                let mut since = Instant::now();
                let mut last = me.queue.len();
                while !me.queue.is_empty() {
                    if me.queue.len() != last {
                        (last, since) = (me.queue.len(), Instant::now());
                    }
                    if since.elapsed() > Duration::from_secs(60) {
                        let q = format!(
                            "{last} clip(s) could not be uploaded (is the party network connected?).\n\n\
                             Delete them anyway? \"No\" keeps trying."
                        );
                        if crate::platform::ask(title, &q) {
                            break;
                        }
                        since = Instant::now();
                    }
                    std::thread::sleep(Duration::from_millis(500));
                }
                crate::info!("removing the agent");
                me.quit.store(true, Ordering::Relaxed);
            });
    }

    fn quitting(&self) -> bool {
        self.quit.load(Ordering::Relaxed)
    }

    /// Spawn the connection and upload threads.
    pub fn start(self: &Arc<Self>, hotkeys: Receiver<Instant>) {
        let c = self.clone();
        let _ = std::thread::Builder::new()
            .name("net".into())
            .spawn(move || c.net_loop(&hotkeys));
        let c = self.clone();
        let _ = std::thread::Builder::new()
            .name("upload".into())
            .spawn(move || c.upload_loop());
        let c = self.clone();
        let _ = std::thread::Builder::new()
            .name("mods".into())
            .spawn(move || c.mod_loop());
        let c = self.clone();
        let _ = std::thread::Builder::new()
            .name("lol".into())
            .spawn(move || c.lol_loop());
        let c = self.clone();
        let _ = std::thread::Builder::new()
            .name("update".into())
            .spawn(move || c.update_loop());
    }

    fn refresh_status(&self, rec: &RecState) {
        let (buffered, gops) = self.shared.with_ring(|r| (r.buffered_s(), r.gop_count()));
        capture::clear_error_if_healthy(&self.shared);
        let err = self.shared.error();
        let running = self.shared.running.load(Ordering::Relaxed);
        let pending = self.queue.len();
        let paired = self.token().is_some();
        let mut s = self.st();
        s.recording = rec.recording;
        s.game = rec.game.clone();
        s.buffered_s = if gops > 0 { buffered } else { 0.0 };
        s.capture_running = running;
        s.waiting_for_game = rec.recording && self.view.target().is_none();
        s.encoder = self.shared.method().map(|m| m.encoder.name().to_string());
        s.error = if rec.recording { err } else { None };
        s.pending_uploads = pending;
        s.paired = paired;
        s.off_by_player = self.settings().quality == Quality::Off;
    }

    // ------------------------------------------------------------ connection

    fn net_loop(self: &Arc<Self>, hotkeys: &Receiver<Instant>) {
        let mut rec = RecState::new(self.cfg.default_buffer_s);
        let mut capture: Option<Recorder> = None;
        let mut dev = DeviceState::load(&self.paths.device_file());
        let mut backoff = Duration::from_secs(1);
        let mut refused = 0;
        let mut pairing_over = false;
        let mut offline_since: Option<Instant> = None;
        while !self.quitting() {
            let away = offline_since.get_or_insert_with(Instant::now).elapsed();
            if rec.recording && away >= Duration::from_secs(self.cfg.offline_limit_s) {
                crate::warn_!(
                    "controller away for {} s: recording stopped",
                    away.as_secs()
                );
                rec.halt();
                if let Some(h) = capture.take() {
                    h.stop();
                }
            }
            let base = ctrl::discover(
                &self.cfg.candidates(),
                dev.last_controller.as_deref(),
                |u| Controller::new(u).health(),
            );
            let Some(base) = base else {
                self.st().connected = false;
                if self.token().is_none() && !dev.check_offered {
                    dev.check_offered = true;
                    let _ = dev.save(&self.paths.device_file());
                    self.check_pc(true);
                }
                self.idle_wait(&mut rec, &mut capture, backoff);
                backoff = (backoff * 2).min(Duration::from_secs(10));
                continue;
            };
            let c = Controller::new(&base);
            if dev.last_controller.as_deref() != Some(&base) {
                dev.last_controller = Some(base.clone());
                let _ = dev.save(&self.paths.device_file());
            }
            if c.time().is_ok() {
                self.clock.sync_with(|| c.time());
            }
            *self.base.lock().unwrap_or_else(|e| e.into_inner()) = Some(base.clone());
            let Some(token) = self.token() else {
                if !pairing_over && let Err(e) = self.pair(&c, &mut dev) {
                    crate::warn_!("pairing: {e}");
                    pairing_over = true; // do not nag: restarting the agent asks again
                }
                self.idle_wait(&mut rec, &mut capture, Duration::from_secs(1));
                continue;
            };
            let r = self.session(&c, &token, hotkeys, &mut rec, &mut capture);
            if !matches!(r, Err(Lost::NotConnected(_) | Lost::Refused)) {
                offline_since = None;
            }
            match r {
                Ok(()) => backoff = Duration::from_secs(1),
                Err(Lost::Refused) => {
                    refused += 1;
                    crate::warn_!("{base} does not know this PC ({refused}x)");
                    if refused >= 3 {
                        // revoked, or a new controller database: pair again
                        refused = 0;
                        rec.halt();
                        if let Some(h) = capture.take() {
                            h.stop();
                        }
                        self.set_token(None);
                        (dev.token, dev.device) = (None, None);
                        let _ = dev.save(&self.paths.device_file());
                    }
                    backoff = Duration::from_secs(3);
                }
                Err(Lost::Other(e) | Lost::NotConnected(e)) => {
                    refused = 0;
                    crate::warn_!("connection to {base} lost: {e}");
                    backoff = (backoff * 2).min(Duration::from_secs(10));
                }
            }
            self.st().connected = false;
            self.idle_wait(&mut rec, &mut capture, backoff);
        }
        if let Some(h) = capture.take() {
            h.stop();
        }
    }

    /// First start: the player picks their name on a page in the browser, the admin approves.
    fn pair(&self, c: &Controller, dev: &mut DeviceState) -> Result<(), String> {
        crate::info!("not paired yet: opening the pairing page");
        let host = hostname();
        let r = crate::pair::ensure_paired(
            c,
            dev,
            &self.paths.device_file(),
            &host,
            &|| {
                crate::pair::browser_chooser(
                    c,
                    &host,
                    &|u| crate::platform::open(u),
                    &|u| {
                        *self.pair_url.lock().unwrap_or_else(|e| e.into_inner()) =
                            Some(u.to_string())
                    },
                    Duration::from_secs(2),
                    &self.quit,
                )
                .map(|(p, key)| (p, Some(key)))
            },
            Duration::from_secs(2),
            &self.quit,
        );
        *self.pair_url.lock().unwrap_or_else(|e| e.into_inner()) = None;
        let token = r?;
        crate::info!("paired");
        self.notify("This PC is paired");
        self.set_token(Some(token));
        crate::install::refresh_autostart(self.cfg.autostart, clock::local_ms());
        Ok(())
    }

    /// Wait while disconnected, keeping the status fresh (capture keeps running meanwhile).
    fn idle_wait(&self, rec: &mut RecState, _capture: &mut Option<Recorder>, d: Duration) {
        let until = Instant::now() + d;
        while Instant::now() < until && !self.quitting() {
            self.refresh_status(rec);
            std::thread::sleep(Duration::from_millis(250));
        }
    }

    fn session(
        self: &Arc<Self>,
        c: &Controller,
        token: &str,
        hotkeys: &Receiver<Instant>,
        rec: &mut RecState,
        capture: &mut Option<Recorder>,
    ) -> Result<(), Lost> {
        let mut ws = connect_ws(&c.ws_url(token)).map_err(|e| match e {
            Lost::Other(e) => Lost::NotConnected(e),
            e => e,
        })?;
        crate::info!("connected to {}", c.base);
        update::confirm(&self.paths);
        {
            let mut s = self.st();
            s.connected = true;
            s.controller = Some(c.base.clone());
        }
        let mut last_status = Instant::now() - Duration::from_secs(60);
        let mut last_sync = Instant::now();
        while !self.quitting() {
            // incoming
            match ws.read() {
                Ok(Message::Text(t)) => match serde_json::from_str::<AgentCommand>(t.as_str()) {
                    Ok(cmd) => self.handle_command(cmd, rec, capture),
                    Err(e) => crate::warn_!("unreadable command: {e}"),
                },
                Ok(Message::Close(_)) => return Err(Lost::Other("closed by controller".into())),
                Ok(_) => {}
                Err(tungstenite::Error::Io(e))
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) => {}
                Err(e) => return Err(Lost::Other(e.to_string())),
            }
            // outgoing
            while let Ok(pressed) = hotkeys.try_recv() {
                let age = pressed.elapsed();
                match crate::hotkey::pressed_at(self.clock.now_ms(), age, rec.buffer_s) {
                    Some(at_ms) => self.send(AgentMessage::Hotkey { at_ms }),
                    None => crate::warn_!(
                        "hotkey press from {} s ago dropped: no longer in the buffer",
                        age.as_secs()
                    ),
                }
            }
            let msgs: Vec<AgentMessage> = self
                .out_rx
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .try_iter()
                .collect();
            for m in msgs {
                let s = serde_json::to_string(&m).map_err(|e| e.to_string())?;
                ws.send(Message::text(s)).map_err(|e| e.to_string())?;
            }
            self.refresh_status(rec);
            if last_status.elapsed() >= Duration::from_secs(10) {
                last_status = Instant::now();
                let st = self.status_snapshot();
                let m = AgentMessage::Status {
                    recording: st.capture_running && rec.recording,
                    buffered_s: st.buffered_s,
                    encoder: st.encoder,
                    error: st.error,
                    version: Some(crate::update::VERSION.to_string()),
                    off_by_player: st.off_by_player,
                };
                ws.send(Message::text(
                    serde_json::to_string(&m).map_err(|e| e.to_string())?,
                ))
                .map_err(|e| e.to_string())?;
            }
            if last_sync.elapsed() >= Duration::from_secs(clock::RESYNC_EVERY_S) {
                last_sync = Instant::now();
                if let Some(off) = self.clock.sync_with(|| c.time()) {
                    crate::info!("clock offset {off} ms");
                }
            }
            let _ = ws.flush();
        }
        let _ = ws.close(None);
        Ok(())
    }

    fn handle_command(
        self: &Arc<Self>,
        cmd: AgentCommand,
        rec: &mut RecState,
        capture: &mut Option<Recorder>,
    ) {
        match &cmd {
            AgentCommand::Config {
                latest_agent_version,
                ..
            } => {
                self.latest
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone_from(latest_agent_version);
                let t = rec.apply(&cmd);
                crate::info!(
                    "config: recording={} buffer={}s game={:?} -> {t:?}",
                    rec.recording,
                    rec.buffer_s,
                    rec.game
                );
                match t {
                    Transition::Start => self.start_capture(rec, capture),
                    Transition::Stop => {
                        if let Some(h) = capture.take() {
                            h.stop();
                        }
                    }
                    Transition::Resize | Transition::None => {}
                }
                if matches!(t, Transition::Resize | Transition::None) && rec.recording {
                    self.shared.set_buffer_seconds(rec.buffer_s);
                }
            }
            AgentCommand::Settings { settings } => {
                self.apply_settings(settings.clone(), rec, capture);
            }
            AgentCommand::TestClip => self.test_clip(),
            AgentCommand::Save {
                clip,
                start_ms,
                end_ms,
                notify,
            } => {
                let (clip, s, e, notify) = (clip.clone(), *start_ms, *end_ms, *notify);
                let me = self.clone();
                let recording = rec.recording;
                self.saving.fetch_add(1, Ordering::Relaxed);
                let _ = std::thread::Builder::new()
                    .name("save".into())
                    .spawn(move || {
                        match me.save_clip(&clip, s, e, recording) {
                            Ok(()) if notify => me.notify("Clip saved"),
                            Ok(()) => {}
                            Err(reason) => {
                                crate::warn_!("save {clip} failed: {reason}");
                                me.send(AgentMessage::SaveFailed { clip, reason });
                            }
                        }
                        me.saving.fetch_sub(1, Ordering::Relaxed);
                    });
            }
        }
    }

    // ------------------------------------------------------------ clips

    /// Wait for the end of the window, cut, remux, queue for upload.
    pub fn save_clip(
        &self,
        clip: &str,
        start_ms: i64,
        end_ms: i64,
        recording: bool,
    ) -> Result<(), String> {
        if self.st().removing {
            return Err("the agent is being removed".into());
        }
        if !queue::valid_clip_id(clip) {
            return Err("invalid clip id".into());
        }
        if !recording {
            return Err("not recording".into());
        }
        // The window may end in the future (events carry "seconds after"): wait, but not forever.
        let deadline = Instant::now() + Duration::from_secs(90);
        while self.clock.now_ms() < end_ms + 400 && Instant::now() < deadline && !self.quitting() {
            std::thread::sleep(Duration::from_millis(100));
        }
        let cut = self
            .shared
            .with_ring(|r| r.cut(start_ms, end_ms))
            .ok_or_else(|| {
                if self.view.target().is_none() {
                    "the game was never in front on this PC"
                } else {
                    "window is outside the buffer"
                }
            })?;
        crate::info!(
            "clip {clip}: {} bytes, starts at keyframe {} ms before the wanted start, older_than_buffer={}, end_in_future={}",
            cut.ts.len(),
            start_ms - cut.actual_start_ms,
            cut.start_older_than_buffer,
            cut.end_in_future
        );
        let part = self.queue.part_path(clip);
        crate::remux::remux_cut(
            &self.spec.ffmpeg,
            &cut,
            &self.shared.audio,
            self.cfg.video_latency_ms,
            |from, to| self.view.masks(from, to),
            redo(&self.shared, &self.spec),
            &part,
        )?;
        self.queue
            .commit(clip, clock::local_ms())
            .map_err(|e| format!("queue: {e}"))
    }

    /// Forward the lines of host mods (empty folders on most PCs).
    /// While a LoL slot is live (and up to 5 min after the game, for the end-of-game stats):
    /// read the local LoL APIs every 2 s and forward new lines (plan 4.5). Works also with
    /// recording off (decision 12).
    fn lol_loop(self: &Arc<Self>) {
        const MAX_PENDING: usize = 100;
        let http = crate::lol::agent();
        let program_data = std::env::var_os("ProgramData")
            .map_or_else(|| self.paths.data_dir.clone(), PathBuf::from);
        let mut reader = crate::lol::Reader::default();
        let mut pending: Vec<lp_api::LolLine> = Vec::new();
        let mut file = String::new();
        let mut last_err = String::new();
        while !self.quitting() {
            std::thread::sleep(Duration::from_secs(2));
            let lol_live = self.status_snapshot().game.as_deref() == Some("lol");
            if !lol_live && reader.file().is_none() && pending.is_empty() {
                continue;
            }
            if lol_live || reader.file().is_some() {
                let live = if lol_live {
                    crate::lol::fetch_live(&http, &self.cfg.lol_live_url)
                } else {
                    Err("slot not live".into())
                };
                let install = crate::lol::install_dir(&program_data);
                let lines = reader.step(self.clock.now_ms(), live, &mut || {
                    crate::lol::fetch_eog(&http, &install)
                });
                if let Some(f) = reader.file() {
                    file = f;
                }
                pending.extend(lines);
                if pending.len() > MAX_PENDING {
                    pending.drain(..pending.len() - MAX_PENDING);
                }
            }
            let base = self.base.lock().unwrap_or_else(|e| e.into_inner()).clone();
            let (Some(base), Some(token)) = (base, self.token()) else {
                continue;
            };
            if pending.is_empty() || !self.clock.is_synced() {
                continue;
            }
            let lines: Vec<String> = pending
                .iter()
                .filter_map(|l| serde_json::to_string(l).ok())
                .collect();
            let batch = lp_api::ModBatch {
                game: "lol".into(),
                file: file.clone(),
                offset_ms: self.clock.offset_ms(),
                lines,
            };
            match Controller::new(&base).mod_lines(&token, &batch) {
                Ok(()) => {
                    pending.clear();
                    last_err.clear();
                }
                Err(e) => {
                    let e = e.to_string();
                    if e != last_err {
                        crate::warn_!("LoL lines not accepted, keeping them: {e}");
                        last_err = e;
                    }
                }
            }
        }
    }

    fn mod_loop(self: &Arc<Self>) {
        let mut files = match ModFiles::new(self.paths.mods_dir()) {
            Ok(f) => f,
            Err(e) => {
                crate::warn_!("mod folders: {e}");
                return;
            }
        };
        let mut last_err = String::new();
        while !self.quitting() {
            let base = self.base.lock().unwrap_or_else(|e| e.into_inner()).clone();
            let mut wait = Duration::from_millis(150);
            if let (Some(base), Some(token), true) = (base, self.token(), self.clock.is_synced()) {
                let c = Controller::new(&base);
                let r = files.step(self.clock.offset_ms(), &mut |b| c.mod_lines(&token, b));
                match r {
                    Ok(_) => last_err.clear(),
                    Err(e) => {
                        let e = e.to_string();
                        if e != last_err {
                            crate::warn_!("mod lines not accepted, keeping them: {e}");
                            last_err = e;
                        }
                        wait = Duration::from_secs(3);
                    }
                }
            }
            std::thread::sleep(wait);
        }
    }

    /// Nothing of the player's would be lost by a restart.
    fn idle(&self) -> bool {
        let s = self.status_snapshot();
        s.connected
            && !s.recording
            && !s.removing
            && self.saving.load(Ordering::Relaxed) == 0
            && !self.checking.load(Ordering::Relaxed)
            && self.queue.is_empty()
    }

    pub fn staged_update(&self) -> Option<String> {
        self.staged
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Take a newer version from the controller between games.
    fn update_loop(self: &Arc<Self>) {
        let started = Instant::now();
        let mut next = started;
        while !self.quitting() {
            std::thread::sleep(Duration::from_secs(1));
            let offered = self
                .latest
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            let Some(v) = offered.filter(|v| update::is_newer(v, update::VERSION)) else {
                continue;
            };
            let Some(wait) = update::wait_before(&self.paths, &v) else {
                continue;
            };
            if Instant::now() < next || started.elapsed() < wait || !self.idle() {
                continue;
            }
            match self.fetch_update() {
                Ok(v) if self.idle() => {
                    *self.staged.lock().unwrap_or_else(|e| e.into_inner()) = Some(v);
                    self.quit.store(true, Ordering::Relaxed);
                }
                Ok(_) => {} // a game has started: again later
                Err(e) => {
                    crate::warn_!("update to {v}: {e}");
                    next = Instant::now() + Duration::from_secs(60);
                }
            }
        }
    }

    fn fetch_update(&self) -> Result<String, String> {
        let base = self
            .base
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .ok_or("no controller")?;
        let c = Controller::new(&base);
        let r = c.release().map_err(|e| e.to_string())?;
        if !update::is_newer(&r.version, update::VERSION) {
            return Err(format!("{} is not newer", r.version));
        }
        let exe = c.release_exe().map_err(|e| e.to_string())?;
        update::verify(&r, &exe)?;
        let me = std::env::current_exe().map_err(|e| e.to_string())?;
        update::stage(&me, &exe)?;
        Ok(r.version)
    }

    fn upload_loop(self: &Arc<Self>) {
        while !self.quitting() {
            let base = self.base.lock().unwrap_or_else(|e| e.into_inner()).clone();
            if let (Some(base), Some(token)) = (base, self.token()) {
                let c = Controller::new(&base);
                for p in self.queue.due(clock::local_ms()) {
                    if self.quitting() {
                        return;
                    }
                    let bytes = match std::fs::read(&p.path) {
                        Ok(b) => b,
                        Err(e) => {
                            crate::warn_!("cannot read {}: {e}", p.path.display());
                            self.queue.remove(&p.clip);
                            continue;
                        }
                    };
                    match c.upload_clip(&token, &p.clip, bytes) {
                        Ok(_) => {
                            crate::info!("uploaded {}", p.clip);
                            self.queue.remove(&p.clip);
                        }
                        Err(e) if e.is_permanent() => {
                            crate::warn_!("upload {} rejected, dropping: {e}", p.clip);
                            self.queue.remove(&p.clip);
                        }
                        Err(e) => {
                            crate::warn_!(
                                "upload {} failed (attempt {}): {e}",
                                p.clip,
                                p.attempts + 1
                            );
                            let _ = self.queue.record_failure(&p, clock::local_ms());
                        }
                    }
                }
            }
            std::thread::sleep(Duration::from_secs(2));
        }
    }
}

enum Lost {
    /// The controller does not accept our token.
    Refused,
    /// Never got through.
    NotConnected(String),
    Other(String),
}

impl From<String> for Lost {
    fn from(e: String) -> Self {
        Lost::Other(e)
    }
}

fn connect_ws(url: &str) -> Result<WebSocket<TcpStream>, Lost> {
    let hostport = url
        .trim_start_matches("ws://")
        .split('/')
        .next()
        .unwrap_or("");
    let hostport = if hostport.contains(':') {
        hostport.to_string()
    } else {
        format!("{hostport}:80")
    };
    let addr = hostport
        .to_socket_addrs()
        .map_err(|e| e.to_string())?
        .next()
        .ok_or_else(|| "no address".to_string())?;
    let stream =
        TcpStream::connect_timeout(&addr, Duration::from_secs(4)).map_err(|e| e.to_string())?;
    let _ = stream.set_nodelay(true);
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .map_err(|e| e.to_string())?;
    let (ws, _) = tungstenite::client(url, stream).map_err(|e| match e {
        tungstenite::HandshakeError::Failure(tungstenite::Error::Http(r))
            if matches!(r.status().as_u16(), 401 | 403) =>
        {
            Lost::Refused
        }
        e => Lost::Other(e.to_string()),
    })?;
    ws.get_ref()
        .set_read_timeout(Some(Duration::from_millis(250)))
        .map_err(|e| e.to_string())?;
    Ok(ws)
}

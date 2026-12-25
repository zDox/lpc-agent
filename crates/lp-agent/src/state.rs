//! Recording state machine (driven by `AgentCommand::Config`) and the shared status shown by the
//! tray icon and sent to the controller.

use lp_api::AgentCommand;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecState {
    pub recording: bool,
    pub buffer_s: u32,
    pub game: Option<String>,
    pub slot: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transition {
    /// Start capturing (or start over for another game).
    Start,
    /// Stop capturing and wipe the buffer (consent: nothing is kept while not live).
    Stop,
    /// Still recording, new buffer length.
    Resize,
    None,
}

impl RecState {
    pub fn new(default_buffer_s: u32) -> Self {
        Self {
            recording: false,
            buffer_s: default_buffer_s,
            game: None,
            slot: None,
        }
    }

    /// Stop without the controller (it was away too long, or does not know this PC any more).
    pub fn halt(&mut self) {
        self.recording = false;
        self.game = None;
        self.slot = None;
    }

    /// Apply a controller command; non-`Config` commands change nothing.
    pub fn apply(&mut self, cmd: &AgentCommand) -> Transition {
        let AgentCommand::Config {
            recording,
            buffer_s,
            game,
            slot,
            ..
        } = cmd
        else {
            return Transition::None;
        };
        let was = self.recording;
        let other_game = self.game != *game;
        let buf_changed = self.buffer_s != *buffer_s;
        self.recording = *recording;
        self.buffer_s = (*buffer_s).clamp(5, 600);
        self.game = game.clone();
        self.slot = slot.clone();
        match (was, *recording) {
            (false, true) => Transition::Start,
            (true, true) if other_game => Transition::Start,
            (true, false) => Transition::Stop,
            (true, true) if buf_changed => Transition::Resize,
            _ => Transition::None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayState {
    Recording,
    Idle,
    Disconnected,
    Error,
}

/// The link of the current slot that joins our game server (tray item "Join <game>").
#[derive(Debug, Clone, PartialEq)]
pub struct JoinLink {
    pub title: String,
    pub url: String,
}

/// Only these links are ever opened (the controller's answer is not trusted for other schemes).
/// Trackmania has no known reliable link, so only Steam's connect link is allowed.
pub fn safe_join_url(url: &str) -> bool {
    url.strip_prefix("steam://connect/").is_some_and(|rest| {
        !rest.is_empty()
            && url.len() <= 300
            && rest
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || ":._-/~%".contains(c))
    })
}

#[derive(Debug, Clone, Default)]
pub struct Status {
    /// Set while the current slot is in warmup or live and has a join link.
    pub join: Option<JoinLink>,
    pub connected: bool,
    pub paired: bool,
    pub controller: Option<String>,
    pub recording: bool,
    pub capture_running: bool,
    /// Live, but the game has not been in front yet: nothing is recorded.
    pub waiting_for_game: bool,
    pub buffered_s: f64,
    pub encoder: Option<String>,
    pub error: Option<String>,
    pub game: Option<String>,
    pub pending_uploads: usize,
    /// "Remove" was chosen: only the uploads are still being finished.
    pub removing: bool,
    /// The player set the quality to off on their page.
    pub off_by_player: bool,
    /// What is recorded: "auto: 1080p60", "auto: 720p30", "high (player): ..."
    pub quality: Option<String>,
}

impl Status {
    pub fn tray_state(&self) -> TrayState {
        if self.recording && self.error.is_some() {
            TrayState::Error
        } else if !self.connected {
            TrayState::Disconnected
        } else if self.recording && self.capture_running {
            TrayState::Recording
        } else {
            TrayState::Idle
        }
    }

    pub fn tooltip(&self) -> String {
        let head = match self.tray_state() {
            TrayState::Recording => format!(
                "LAN Party Controller agent: recording {}",
                self.game.as_deref().unwrap_or("")
            ),
            TrayState::Idle if self.waiting_for_game => format!(
                "LAN Party Controller agent: waiting for {} to start",
                self.game.as_deref().unwrap_or("the game")
            ),
            TrayState::Idle if self.off_by_player => {
                "LAN Party Controller agent: recording off (your setting)".to_string()
            }
            TrayState::Idle => "LAN Party Controller agent: idle (not recording)".to_string(),
            TrayState::Disconnected if self.controller.is_some() && !self.paired => {
                "LAN Party Controller agent: this PC is not paired yet".to_string()
            }
            TrayState::Disconnected => {
                "LAN Party Controller agent: controller not reachable".to_string()
            }
            TrayState::Error => format!(
                "LAN Party Controller agent: error {}",
                self.error.as_deref().unwrap_or("")
            ),
        };
        let head = if self.removing {
            "LAN Party Controller agent: finishing uploads, then removing itself".to_string()
        } else {
            head
        };
        let mut t = head.trim().to_string();
        if self.pending_uploads > 0 {
            t.push_str(&format!(
                " | {} clip(s) waiting for upload",
                self.pending_uploads
            ));
        }
        // Windows tray tooltips are limited to 127 UTF-16 units
        t.chars().take(120).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(recording: bool, buffer_s: u32) -> AgentCommand {
        AgentCommand::Config {
            recording,
            buffer_s,
            game: Some("cs2".into()),
            slot: Some("s1".into()),
            latest_agent_version: None,
        }
    }

    #[test]
    fn transitions() {
        let mut s = RecState::new(30);
        assert_eq!(s.apply(&cfg(false, 30)), Transition::None);
        assert_eq!(s.apply(&cfg(true, 90)), Transition::Start);
        assert_eq!(s.buffer_s, 90);
        assert_eq!(s.apply(&cfg(true, 90)), Transition::None);
        assert_eq!(s.apply(&cfg(true, 45)), Transition::Resize);
        let mut other = cfg(true, 45);
        if let AgentCommand::Config { game, .. } = &mut other {
            *game = Some("lol".into());
        }
        assert_eq!(s.apply(&other), Transition::Start);
        assert_eq!(s.apply(&cfg(false, 45)), Transition::Stop);
        assert!(!s.recording);
        assert_eq!(
            s.apply(&AgentCommand::Save {
                clip: "c".into(),
                start_ms: 0,
                end_ms: 1,
                notify: false,
            }),
            Transition::None
        );
    }

    #[test]
    fn after_a_halt_the_controller_can_start_again() {
        let mut s = RecState::new(30);
        s.apply(&cfg(true, 90));
        s.halt();
        assert!(!s.recording);
        assert_eq!(s.apply(&cfg(true, 90)), Transition::Start);
    }

    #[test]
    fn buffer_is_clamped() {
        let mut s = RecState::new(30);
        s.apply(&cfg(true, 100_000));
        assert_eq!(s.buffer_s, 600);
        s.apply(&cfg(true, 0));
        assert_eq!(s.buffer_s, 5);
    }

    #[test]
    fn tray_states() {
        let mut st = Status::default();
        assert_eq!(st.tray_state(), TrayState::Disconnected);
        st.connected = true;
        assert_eq!(st.tray_state(), TrayState::Idle);
        st.recording = true;
        st.capture_running = true;
        assert_eq!(st.tray_state(), TrayState::Recording);
        st.error = Some("ffmpeg exited".into());
        assert_eq!(st.tray_state(), TrayState::Error);
        assert!(st.tooltip().contains("ffmpeg exited"));
        st.error = None;
        st.pending_uploads = 2;
        assert!(st.tooltip().contains("2 clip(s)"));
    }
}

#[cfg(test)]
mod join_tests {
    use super::safe_join_url;

    #[test]
    fn only_steam_connect_links() {
        assert!(safe_join_url("steam://connect/lanserver.lan:27015"));
        assert!(safe_join_url("steam://connect/10.0.0.5:27015/pw_1"));
        assert!(!safe_join_url("steam://connect/"));
        assert!(!safe_join_url("steam://run/730"));
        assert!(!safe_join_url("https://example.com"));
        assert!(!safe_join_url("steam://connect/a b"));
        assert!(!safe_join_url("steam://connect/a\"b"));
        assert!(!safe_join_url("file:///c:/windows/system32/calc.exe"));
    }
}

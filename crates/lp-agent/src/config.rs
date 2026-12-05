//! Agent configuration (`lpc-agent.toml`) and persisted device state (`device.toml`).

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

pub const DEFAULT_CONTROLLER: &str = "http://lanserver.lan";
pub const DEFAULT_HOTKEY: &str = "F8";

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("{0}: {1}")]
    Io(PathBuf, std::io::Error),
    #[error("{0}: {1}")]
    Parse(PathBuf, String),
}

/// Operator-editable settings. Every field has a default, so the file may be absent or partial.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AgentConfig {
    /// Controller base URLs, tried in order (name first).
    pub controller_urls: Vec<String>,
    /// Controller IP baked in at download time (`192.168.178.42` or with port), tried after the URLs.
    pub controller_ip: Option<String>,
    /// Global hotkey for "save a clip now".
    pub hotkey: String,
    /// `auto` (by GPU, with fallbacks), `amf`, `nvenc`, `mf`.
    pub encoder: String,
    /// ffmpeg binary; default: the one inside the exe, else (development builds) next to the agent.
    pub ffmpeg_path: Option<PathBuf>,
    /// Clips are scaled down to this many lines (never up).
    pub max_height: u32,
    pub fps: u32,
    pub bitrate_mbps: u32,
    /// Keyframe interval in seconds.
    pub gop_s: u32,
    /// Ring buffer length until the controller says otherwise.
    pub default_buffer_s: u32,
    /// Hard memory cap of the ring buffer.
    pub max_buffer_mb: u32,
    /// Record the sound of the game (of the whole PC where Windows cannot separate it).
    pub audio: bool,
    /// Add the microphone (the player's choice, off by default).
    pub mic: bool,
    /// How long a frame takes from the screen to the ring buffer (capture + encoder): the sound
    /// of a clip is taken this much earlier.
    pub video_latency_ms: u32,
    /// Start with Windows once paired, until the party is over.
    pub autostart: bool,
    /// Recording goes on this long without the controller, then stops and is wiped.
    pub offline_limit_s: u64,
    /// Executable names per game id, replacing the built-in ones (`screen::default_exes`).
    pub game_exes: HashMap<String, Vec<String>>,
    /// LoL Live Client Data (`allgamedata`); changed only for tests.
    pub lol_live_url: String,
}

impl Default for AgentConfig {
    fn default() -> Self {
        Self {
            // the second is answered by mDNS (Avahi in the VM) when the DNS server is down
            controller_urls: vec![
                DEFAULT_CONTROLLER.to_string(),
                "http://lanserver.local".into(),
            ],
            controller_ip: None,
            hotkey: DEFAULT_HOTKEY.to_string(),
            encoder: "auto".to_string(),
            ffmpeg_path: None,
            max_height: 1080,
            fps: 60,
            bitrate_mbps: 15,
            gop_s: 1,
            default_buffer_s: 30,
            max_buffer_mb: 400,
            audio: true,
            mic: false,
            video_latency_ms: 40, // measured on AMD (29-58 ms), LOG 2026-12-04
            autostart: true,
            offline_limit_s: 600,
            game_exes: HashMap::new(),
            lol_live_url: crate::lol::LIVE.to_string(),
        }
    }
}

impl AgentConfig {
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        match std::fs::read_to_string(path) {
            Ok(s) => {
                toml::from_str(&s).map_err(|e| ConfigError::Parse(path.to_owned(), e.to_string()))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(ConfigError::Io(path.to_owned(), e)),
        }
    }

    /// Controller base URLs in probing order: configured URLs, then the baked IP.
    pub fn candidates(&self) -> Vec<String> {
        let mut v: Vec<String> = self
            .controller_urls
            .iter()
            .map(|u| normalize_url(u))
            .collect();
        if let Some(ip) = &self.controller_ip {
            let u = normalize_url(ip);
            if !v.contains(&u) {
                v.push(u);
            }
        }
        v
    }
}

/// `host` → `http://host`; trailing slashes removed.
pub fn normalize_url(s: &str) -> String {
    let s = s.trim().trim_end_matches('/');
    if s.starts_with("http://") || s.starts_with("https://") {
        s.to_string()
    } else {
        format!("http://{s}")
    }
}

/// What pairing stores on the PC.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct DeviceState {
    pub device: Option<String>,
    pub token: Option<String>,
    /// Last controller that answered (tried first next time).
    pub last_controller: Option<String>,
    /// The PC check at home was offered once.
    #[serde(default)]
    pub check_offered: bool,
}

impl DeviceState {
    pub fn load(path: &Path) -> Self {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|s| toml::from_str(&s).ok())
            .unwrap_or_default()
    }

    /// Atomic write (temp + rename); the token is a credential, so the file stays in the user's profile.
    pub fn save(&self, path: &Path) -> Result<(), ConfigError> {
        let s = toml::to_string(self)
            .map_err(|e| ConfigError::Parse(path.to_owned(), e.to_string()))?;
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| ConfigError::Io(dir.to_owned(), e))?;
        }
        let tmp = path.with_extension("tmp");
        std::fs::write(&tmp, s).map_err(|e| ConfigError::Io(tmp.clone(), e))?;
        std::fs::rename(&tmp, path).map_err(|e| ConfigError::Io(path.to_owned(), e))
    }
}

/// Directories used by the agent. Override the base with `LP_AGENT_DIR` (tests, portable use).
#[derive(Debug, Clone)]
pub struct Paths {
    /// `%APPDATA%/lan-party`: device state, optional config.
    pub config_dir: PathBuf,
    /// `%LOCALAPPDATA%/lan-party`: log, clips.
    pub data_dir: PathBuf,
}

impl Paths {
    pub fn detect() -> Self {
        if let Some(d) = std::env::var_os("LP_AGENT_DIR") {
            let d = PathBuf::from(d);
            return Self {
                config_dir: d.clone(),
                data_dir: d,
            };
        }
        let env = |k: &str| std::env::var_os(k).map(PathBuf::from);
        let home = env("HOME").unwrap_or_else(|| PathBuf::from("."));
        let config = env("APPDATA")
            .unwrap_or_else(|| env("XDG_CONFIG_HOME").unwrap_or_else(|| home.join(".config")));
        let data = env("LOCALAPPDATA")
            .unwrap_or_else(|| env("XDG_DATA_HOME").unwrap_or_else(|| home.join(".local/share")));
        Self {
            config_dir: config.join("lan-party"),
            data_dir: data.join("lan-party"),
        }
    }

    pub fn device_file(&self) -> PathBuf {
        self.config_dir.join("device.toml")
    }

    pub fn log_file(&self) -> PathBuf {
        self.data_dir.join("agent.log")
    }

    /// Host mods write here (`modfile.rs`).
    pub fn mods_dir(&self) -> PathBuf {
        self.data_dir.join("mods")
    }

    pub fn clips_dir(&self) -> PathBuf {
        self.data_dir.join("clips")
    }

    /// Config file: `lpc-agent.toml` next to the exe wins, else `<config_dir>/agent.toml`.
    pub fn config_file(&self) -> PathBuf {
        if let Ok(exe) = std::env::current_exe()
            && let Some(dir) = exe.parent()
        {
            let p = dir.join("lpc-agent.toml");
            if p.exists() {
                return p;
            }
        }
        self.config_dir.join("agent.toml")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_and_partial_file() {
        let c: AgentConfig =
            toml::from_str("hotkey = \"Ctrl+Shift+F9\"\ncontroller_ip = \"192.168.178.42\"")
                .unwrap();
        assert_eq!(c.hotkey, "Ctrl+Shift+F9");
        assert_eq!(c.fps, 60);
        assert_eq!(
            c.candidates(),
            vec![
                "http://lanserver.lan",
                "http://lanserver.local",
                "http://192.168.178.42"
            ]
        );
    }

    #[test]
    fn candidates_dedupe_and_normalize() {
        let c = AgentConfig {
            controller_urls: vec!["lanserver.lan/".into(), "http://10.0.0.2:8080".into()],
            controller_ip: Some("http://10.0.0.2:8080/".into()),
            ..AgentConfig::default()
        };
        assert_eq!(
            c.candidates(),
            vec!["http://lanserver.lan", "http://10.0.0.2:8080"]
        );
    }

    #[test]
    fn missing_file_is_default_bad_file_is_error() {
        let dir = std::env::temp_dir().join(format!("lp-agent-cfg-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(
            AgentConfig::load(&dir.join("nope.toml")).unwrap(),
            AgentConfig::default()
        );
        let bad = dir.join("bad.toml");
        std::fs::write(&bad, "fps = \"x\"").unwrap();
        assert!(matches!(
            AgentConfig::load(&bad),
            Err(ConfigError::Parse(..))
        ));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn device_state_roundtrip() {
        let dir = std::env::temp_dir().join(format!("lp-agent-dev-{}", std::process::id()));
        let f = dir.join("sub/device.toml");
        assert_eq!(DeviceState::load(&f), DeviceState::default());
        let s = DeviceState {
            device: Some("d1".into()),
            token: Some("t'k".into()),
            last_controller: None,
            check_offered: true,
        };
        s.save(&f).unwrap();
        assert_eq!(DeviceState::load(&f), s);
        std::fs::remove_dir_all(&dir).ok();
    }
}

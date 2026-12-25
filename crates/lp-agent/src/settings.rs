//! The player's settings from their page (plan 5.11; brief §3f decisions 4, 5, 9): kept on the
//! controller per player, mirrored here so the hotkey works before the controller is found.

use crate::autoquality::Level;
use crate::capture::CaptureSpec;
use lp_api::{AgentSettings, Quality};
use std::path::Path;

/// The capture for a quality; `None` = the player turned recording off.
/// `Auto` keeps the configured capture (1080p60 by default); the agent steps it down with
/// [`effective`] from the GPU counters (`autoquality.rs`).
pub fn spec_for(base: &CaptureSpec, q: Quality) -> Option<CaptureSpec> {
    let mut s = base.clone();
    match q {
        Quality::Off => return None,
        Quality::Auto => {}
        Quality::High => {
            s.fps = 60;
            s.max_height = 1080;
        }
        Quality::Low => {
            s.fps = 30;
            s.max_height = 720;
            // 720p30 has a quarter of the pixels per second of 1080p60
            s.bitrate_mbps = (base.bitrate_mbps * 2 / 5).max(4);
        }
    }
    Some(s)
}

/// The quality that is really recorded: the player's choice, or for "auto" what the agent picked.
pub fn effective(q: Quality, auto: Level) -> Quality {
    match (q, auto) {
        (Quality::Auto, Level::Reduced) => Quality::Low,
        (Quality::Auto, Level::Off) => Quality::Off,
        (q, _) => q,
    }
}

/// What /admin and the tray show for the recording quality.
pub fn label(q: Quality, auto: Level) -> String {
    match q {
        Quality::Auto => auto.label().to_string(),
        Quality::High => "high (player): 1080p60".into(),
        Quality::Low => "low (player): 720p30".into(),
        Quality::Off => "off (player)".into(),
    }
}

pub fn load(file: &Path, hotkey: &str) -> AgentSettings {
    std::fs::read_to_string(file)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_else(|| AgentSettings {
            hotkey: hotkey.to_string(),
            ..AgentSettings::default()
        })
}

pub fn save(file: &Path, s: &AgentSettings) {
    if let Ok(t) = serde_json::to_string(s) {
        let tmp = file.with_extension("tmp");
        let _ = std::fs::write(&tmp, t).and_then(|()| std::fs::rename(&tmp, file));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> CaptureSpec {
        CaptureSpec {
            ffmpeg: "ffmpeg".into(),
            encoder: None,
            fps: 60,
            bitrate_mbps: 20,
            gop_s: 1,
            max_height: 1080,
        }
    }

    #[test]
    fn qualities() {
        assert!(spec_for(&base(), Quality::Off).is_none());
        let low = spec_for(&base(), Quality::Low).unwrap();
        assert_eq!((low.fps, low.max_height, low.bitrate_mbps), (30, 720, 8));
        let high = spec_for(&base(), Quality::High).unwrap();
        assert_eq!(
            (high.fps, high.max_height, high.bitrate_mbps),
            (60, 1080, 20)
        );
        let mut b = base();
        b.fps = 50;
        assert_eq!(spec_for(&b, Quality::Auto).unwrap().fps, 50);
    }

    #[test]
    fn auto_follows_the_agents_level_the_player_wins() {
        assert_eq!(effective(Quality::Auto, Level::Full), Quality::Auto);
        assert_eq!(effective(Quality::Auto, Level::Reduced), Quality::Low);
        assert_eq!(effective(Quality::Auto, Level::Off), Quality::Off);
        assert_eq!(effective(Quality::High, Level::Off), Quality::High);
        assert_eq!(label(Quality::Auto, Level::Reduced), "auto: 720p30");
    }

    #[test]
    fn saved_settings_come_back_and_missing_ones_use_the_configured_hotkey() {
        let d = std::env::temp_dir().join(format!("lpc-settings-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let f = d.join("settings.json");
        assert_eq!(load(&f, "Ctrl+Alt+S").hotkey, "Ctrl+Alt+S");
        let s = AgentSettings {
            mic: true,
            hotkey: "F9".into(),
            quality: Quality::Low,
        };
        save(&f, &s);
        assert_eq!(load(&f, "F8"), s);
        std::fs::remove_dir_all(d).unwrap();
    }
}

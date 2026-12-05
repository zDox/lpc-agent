//! League of Legends (plan 4.5, brief §3f decision 15): while a LoL slot is live the agent reads
//! the game's Live Client Data API on this PC (`https://127.0.0.1:2999`, no password) and, after
//! the game, one allowlisted read-only request to the League client (LCU): the end-of-game stats.
//! The LCU password comes from the client's lockfile for each request and is never stored,
//! logged or sent. Lines go to the controller as mod lines of game `lol` (`lp_api::LolLine`).
//!
//! The install folder comes from Riot's metadata file, so no game or client process is opened.

use lp_api::LolLine;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const LIVE: &str = "https://127.0.0.1:2999/liveclientdata/allgamedata";
/// The only LCU request the agent makes.
pub const LCU_EOG: &str = "/lol-end-of-game/v1/eog-stats-block";
/// Game time between snapshots.
const SNAPSHOT_MS: u64 = 30_000;
/// A game time-zero that moved more than this is another game.
const NEW_GAME_MS: i64 = 15_000;
/// How long after the game left the agent asks the client for the end-of-game stats.
const EOG_FOR_MS: i64 = 5 * 60 * 1000;

#[derive(Debug, Clone)]
struct Session {
    key: String,
    zero_wall: i64,
    reporter: String,
    sent_event: i64,
    last_snapshot: Option<u64>,
    last_game_ms: u64,
    /// Controller time the live API was last seen.
    seen_ms: i64,
    ended: bool,
}

/// Turns what the APIs return into lines, each line once.
#[derive(Default)]
pub struct Reader {
    s: Option<Session>,
}

fn reporter(d: &Value) -> Option<String> {
    let a = &d["activePlayer"];
    if let Some(r) = a["riotId"].as_str().filter(|r| r.contains('#')) {
        return Some(r.to_string());
    }
    match (a["riotIdGameName"].as_str(), a["riotIdTagLine"].as_str()) {
        (Some(n), Some(t)) => Some(format!("{n}#{t}")),
        _ => a["summonerName"].as_str().map(str::to_string),
    }
}

fn slug(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect()
}

impl Reader {
    /// Name of the current game's "file" (one per game and PC).
    pub fn file(&self) -> Option<String> {
        self.s.as_ref().map(|s| format!("live-{}", s.key))
    }

    /// One look. `now_ms`: controller clock. `live`: the allgamedata answer (`Err`: no game
    /// running). `eog`: asks the client for the end-of-game block (only called after a game).
    pub fn step(
        &mut self,
        now_ms: i64,
        live: Result<Value, String>,
        eog: &mut dyn FnMut() -> Result<Value, String>,
    ) -> Vec<LolLine> {
        let mut out = Vec::new();
        match live {
            Ok(d) => self.live(now_ms, &d, &mut out),
            Err(_) => {
                let Some(s) = &self.s else { return out };
                if now_ms - s.seen_ms > EOG_FOR_MS {
                    self.s = None;
                    return out;
                }
                if let Ok(block) = eog()
                    && block.get("gameId").is_some()
                {
                    out.push(LolLine::EndOfGame {
                        id: format!("{}-eog", s.key),
                        data: block,
                    });
                    self.s = None;
                }
            }
        }
        out
    }

    fn live(&mut self, now_ms: i64, d: &Value, out: &mut Vec<LolLine>) {
        let Some(game_s) = d["gameData"]["gameTime"].as_f64() else {
            return;
        };
        let game_ms = (game_s * 1000.0).max(0.0) as u64;
        let zero = now_ms - game_ms as i64;
        let who = reporter(d).unwrap_or_default();
        let new_game = match &self.s {
            Some(s) => (s.zero_wall - zero).abs() > NEW_GAME_MS || s.reporter != who,
            None => true,
        };
        if new_game {
            self.s = Some(Session {
                key: format!("{}-{}", slug(&who), zero / 1000),
                zero_wall: zero,
                reporter: who,
                sent_event: -1,
                last_snapshot: None,
                last_game_ms: 0,
                seen_ms: now_ms,
                ended: false,
            });
        }
        let Some(s) = self.s.as_mut() else { return };
        s.seen_ms = now_ms;
        s.last_game_ms = game_ms;
        let events: Vec<Value> = d["events"]["Events"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter(|e| e["EventID"].as_i64().unwrap_or(-1) > s.sent_event)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        let mut ended_now = false;
        if let Some(last) = events.iter().filter_map(|e| e["EventID"].as_i64()).max() {
            ended_now = events.iter().any(|e| e["EventName"] == "GameEnd");
            out.push(LolLine::Events {
                id: format!("{}-ev-{last}", s.key),
                reporter_riot_id: s.reporter.clone(),
                wall_at_game_zero_ms: s.zero_wall,
                events,
            });
            s.sent_event = last;
        }
        let due = s.last_snapshot.is_none_or(|t| game_ms >= t + SNAPSHOT_MS);
        if due || (ended_now && !s.ended) {
            out.push(LolLine::Snapshot {
                id: format!("{}-snap-{game_ms}", s.key),
                game_time_ms: game_ms,
                data: d.clone(),
            });
            s.last_snapshot = Some(game_ms);
        }
        s.ended |= ended_now;
    }
}

/// Install folder from Riot's metadata (`product_install_full_path: "D:/Games/…"`), else the
/// default folder.
pub fn install_dir(program_data: &Path) -> PathBuf {
    let meta = program_data.join(
        "Riot Games/Metadata/league_of_legends.live/league_of_legends.live.product_settings.yaml",
    );
    std::fs::read_to_string(meta)
        .ok()
        .and_then(|t| {
            t.lines().find_map(|l| {
                l.trim()
                    .strip_prefix("product_install_full_path:")
                    .map(|v| PathBuf::from(v.trim().trim_matches('"')))
            })
        })
        .unwrap_or_else(|| PathBuf::from(r"C:\Riot Games\League of Legends"))
}

/// `(port, password)` from the client's lockfile `name:pid:port:password:protocol`. Not kept.
pub fn lockfile(text: &str) -> Option<(u16, String)> {
    let p: Vec<&str> = text.trim().split(':').collect();
    if p.len() < 5 {
        return None;
    }
    Some((p[2].parse().ok()?, p[3].to_string()))
}

/// HTTP for the two local APIs: short timeouts; their certificates are Riot's own on 127.0.0.1,
/// so they are not checked (nothing secret goes anywhere but this PC).
pub fn agent() -> ureq::Agent {
    let cfg = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_millis(1500)))
        .http_status_as_error(false);
    #[cfg(windows)]
    let cfg = cfg.tls_config(
        ureq::tls::TlsConfig::builder()
            .provider(ureq::tls::TlsProvider::NativeTls)
            .disable_verification(true)
            .build(),
    );
    cfg.build().into()
}

fn get_json(r: Result<ureq::http::Response<ureq::Body>, ureq::Error>) -> Result<Value, String> {
    let mut r = r.map_err(|e| e.to_string())?;
    if !r.status().is_success() {
        return Err(format!("status {}", r.status()));
    }
    r.body_mut()
        .with_config()
        .limit(16 * 1024 * 1024)
        .read_to_string()
        .map_err(|e| e.to_string())
        .and_then(|t| serde_json::from_str(&t).map_err(|e| e.to_string()))
}

pub fn fetch_live(a: &ureq::Agent, url: &str) -> Result<Value, String> {
    get_json(a.get(url).call())
}

/// The end-of-game block from the client, reading the lockfile for this one request.
pub fn fetch_eog(a: &ureq::Agent, install: &Path) -> Result<Value, String> {
    let text = std::fs::read_to_string(install.join("lockfile")).map_err(|e| e.to_string())?;
    let (port, pw) = lockfile(&text).ok_or("lockfile not understood")?;
    let auth = base64_basic("riot", &pw);
    get_json(
        a.get(&format!("https://127.0.0.1:{port}{LCU_EOG}"))
            .header("Authorization", &auth)
            .call(),
    )
}

fn base64_basic(user: &str, pw: &str) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let b = format!("{user}:{pw}").into_bytes();
    let mut s = String::from("Basic ");
    for c in b.chunks(3) {
        let n = (u32::from(c[0]) << 16)
            | (u32::from(*c.get(1).unwrap_or(&0)) << 8)
            | u32::from(*c.get(2).unwrap_or(&0));
        for i in 0..4 {
            if i <= c.len() {
                s.push(T[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                s.push('=');
            }
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn data(t: f64, events: &[(i64, &str)]) -> Value {
        json!({
            "activePlayer": {"riotId": "Player#EUW", "summonerName": "Player"},
            "gameData": {"gameTime": t},
            "events": {"Events": events.iter().map(|(i, n)| json!({"EventID": i, "EventName": n, "EventTime": 1.0})).collect::<Vec<_>>()},
        })
    }

    fn ids(v: &[LolLine]) -> Vec<String> {
        v.iter()
            .map(|l| match l {
                LolLine::Events { id, .. }
                | LolLine::Snapshot { id, .. }
                | LolLine::EndOfGame { id, .. } => id.clone(),
            })
            .collect()
    }

    #[test]
    fn events_once_snapshots_every_30_s_and_the_end_of_game_block_after() {
        let mut r = Reader::default();
        let mut no = || Err::<Value, String>("not asked".into());
        let start = 1_800_000_000_000_i64;
        let a = r.step(start + 10_000, Ok(data(10.0, &[(0, "GameStart")])), &mut no);
        assert_eq!(
            ids(&a),
            [
                "Player_EUW-1800000000-ev-0",
                "Player_EUW-1800000000-snap-10000"
            ]
        );
        if let LolLine::Events {
            wall_at_game_zero_ms,
            reporter_riot_id,
            ..
        } = &a[0]
        {
            assert_eq!(
                (*wall_at_game_zero_ms, reporter_riot_id.as_str()),
                (start, "Player#EUW")
            );
        }
        // same events again: nothing new; 20 s later still no snapshot
        let b = r.step(start + 30_000, Ok(data(30.0, &[(0, "GameStart")])), &mut no);
        assert!(b.is_empty(), "{:?}", ids(&b));
        let c = r.step(
            start + 41_000,
            Ok(data(41.0, &[(0, "GameStart"), (1, "ChampionKill")])),
            &mut no,
        );
        assert_eq!(
            ids(&c),
            [
                "Player_EUW-1800000000-ev-1",
                "Player_EUW-1800000000-snap-41000"
            ]
        );
        // game end: last events + a final snapshot at once
        let d = r.step(
            start + 50_000,
            Ok(data(
                50.0,
                &[(0, "GameStart"), (1, "ChampionKill"), (2, "GameEnd")],
            )),
            &mut no,
        );
        assert_eq!(
            ids(&d),
            [
                "Player_EUW-1800000000-ev-2",
                "Player_EUW-1800000000-snap-50000"
            ]
        );
        // game gone: the client does not have the block yet, then it does
        let mut asked = 0;
        let e = r.step(start + 60_000, Err("refused".into()), &mut || {
            asked += 1;
            Err("404".into())
        });
        assert!(e.is_empty() && asked == 1);
        let f = r.step(start + 65_000, Err("refused".into()), &mut || {
            Ok(json!({"gameId": 42}))
        });
        assert_eq!(ids(&f), ["Player_EUW-1800000000-eog"]);
        assert!(r.file().is_none());
    }

    #[test]
    fn a_new_game_starts_a_new_file_and_old_games_are_forgotten() {
        let mut r = Reader::default();
        let mut no = || Err::<Value, String>("x".into());
        r.step(1_000_000, Ok(data(100.0, &[])), &mut no);
        let f1 = r.file().unwrap();
        r.step(2_000_000, Ok(data(5.0, &[])), &mut no);
        assert_ne!(r.file().unwrap(), f1);
        // no game and no client for 5 minutes: forgotten
        r.step(2_000_000 + 6 * 60_000, Err("x".into()), &mut no);
        assert!(r.file().is_none());
    }

    #[test]
    fn install_dir_and_lockfile() {
        let d = std::env::temp_dir().join(format!("lpc-lol-{}", std::process::id()));
        let meta = d.join("Riot Games/Metadata/league_of_legends.live");
        std::fs::create_dir_all(&meta).unwrap();
        assert_eq!(
            install_dir(&d),
            PathBuf::from(r"C:\Riot Games\League of Legends")
        );
        std::fs::write(
            meta.join("league_of_legends.live.product_settings.yaml"),
            "product_install_full_path: \"D:/Games/Riot/Riot Games/League of Legends\"\nproduct_install_root: \"D:/Games\"\n",
        )
        .unwrap();
        assert_eq!(
            install_dir(&d),
            PathBuf::from("D:/Games/Riot/Riot Games/League of Legends")
        );
        std::fs::remove_dir_all(d).unwrap();
        assert_eq!(
            lockfile("LeagueClient:1234:54321:s3cr3t-pw:https"),
            Some((54321, "s3cr3t-pw".into()))
        );
        assert_eq!(lockfile("garbage"), None);
        assert_eq!(base64_basic("riot", "pw"), "Basic cmlvdDpwdw==");
        assert_eq!(base64_basic("a", "bc"), "Basic YTpiYw==");
    }
}

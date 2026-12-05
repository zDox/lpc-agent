//! League of Legends events (Live Client Data API / LCU via the LPC agents).
//!
//! `riot_event_id` is Riot's `EventID` (used for deduplication across agents). Roles:
//! `actor` = killer/stealer, `victim`, `assister`.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Map side.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LolSide {
    Blue,
    Red,
}

/// Per-side numbers from an `allgamedata` snapshot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct LolSideStats {
    pub kills: u32,
    pub towers: u32,
    pub dragons: u32,
    pub barons: u32,
    pub gold: Option<u64>,
}

events! {
    /// LoL events.
    LolEvent {
        /// Game begins. `blue_team` = team id on the blue side (sides swap every game).
        GameStart = "game_start" { blue_team: Option<String>, game_mode: Option<String> },
        /// Game over (winner via LCU).
        GameEnd = "game_end" { winner_side: Option<LolSide>, duration_ms: u64 },
        /// Roles: `actor` = killer, `victim`, `assister`.
        ChampionKill = "champion_kill" { game_time_ms: u64, riot_event_id: Option<u64> },
        /// Roles: `actor`. `streak` 2 to 5. `first_kill_at` = epoch ms of the first kill of the
        /// streak (lets the pentakill clip start exactly there).
        Multikill = "multikill" {
            streak: u8,
            first_kill_at: Option<i64>,
            riot_event_id: Option<u64>,
        },
        /// Envelope `team` = the team that scored the ace. Connector convention: roles `actor` =
        /// the killer of the last kill (the clip rule records the actor).
        Ace = "ace" { riot_event_id: Option<u64> },
        /// Roles: `actor`, `victim`.
        FirstBlood = "first_blood" { riot_event_id: Option<u64> },
        /// Roles: `actor` = killer, `assister`.
        DragonKill = "dragon_kill" {
            dragon_type: Option<String>,
            stolen: bool,
            riot_event_id: Option<u64>,
        },
        BaronKill = "baron_kill" { stolen: bool, riot_event_id: Option<u64> },
        HeraldKill = "herald_kill" { stolen: bool, riot_event_id: Option<u64> },
        /// Other objectives (grubs, Atakhan, ...) when the API reports them.
        ObjectiveKill = "objective_kill" {
            objective: String,
            stolen: bool,
            riot_event_id: Option<u64>,
        },
        /// Roles: `actor` = killer if a champion.
        TurretKilled = "turret_killed" { turret: String, riot_event_id: Option<u64> },
        /// Roles: `actor` = killer if a champion.
        InhibKilled = "inhib_killed" { inhibitor: String, riot_event_id: Option<u64> },
        /// `allgamedata` snapshot every 10 s.
        GameSnapshot = "game_snapshot" {
            game_time_ms: u64,
            blue: LolSideStats,
            red: LolSideStats,
        },
        /// Derived: objective killed by the team that did not start it. Roles: `actor`.
        ObjectiveSteal = "objective_steal" { objective: String },
        /// Derived: kill on a >= 3-kill streak. Roles: `actor`, `victim` = the streaker.
        Shutdown = "shutdown" { killstreak: u32 },
        /// End-of-game numbers of one player (LCU end-of-game block), one event per player and
        /// game. Roles: `actor`. Fields are `None` where the block does not have them.
        PlayerStats = "player_stats" {
            cs: Option<u32>,
            gold: Option<u32>,
            damage_to_champions: Option<u32>,
            vision_score: Option<f64>,
            game_duration_ms: u64,
        },
        /// Derived: team behind by >= X kills wins a fight with >= 3 kills in 15 s; envelope
        /// `team` = the comeback team.
        Comeback = "comeback" { kills_behind: u32, fight_kills: u32 },
    }
}

//! PEAK events (BepInEx host mod). One lobby per team; envelope `team` is the lobby's team.
//!
//! Roles: `actor` = the climber, `victim`, `target` (revived player).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Why a run ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PeakRunEnd {
    Time,
    Summit,
    Wipe,
    /// The game ended the run in another way (neither summit nor wipe).
    Ended,
}

events! {
    /// PEAK events.
    PeakEvent {
        /// Run begins (the mod's start time is the event `ts`).
        RunStart = "run_start" { time_limit_ms: Option<u64> },
        /// Run over. `max_height_m` = team height (highest any member reached). Connector
        /// convention: the team's players are listed as role `member`; on `summit` the climber
        /// who reached it is role `actor`.
        RunEnd = "run_end" { reason: PeakRunEnd, max_height_m: f64, duration_ms: u64 },
        /// Every 5 s per player. Roles: `actor`.
        Height = "height" { height_m: f64 },
        /// Roles: `actor` = first player of the team to enter.
        BiomeReached = "biome_reached" { biome: String },
        /// Roles: `actor`.
        CampfireReached = "campfire_reached" { campfire: Option<String>, height_m: Option<f64> },
        /// Roles: `actor`.
        Fall = "fall" { height_lost_m: f64, survived: bool },
        /// Roles: `victim`.
        Death = "death" { cause: Option<String>, height_m: Option<f64> },
        /// Roles: `actor` = reviver, `target`.
        Revive = "revive" {},
        /// Derived: team record improved by >= 50 m. Roles: `actor` = climber.
        NewTeamRecord = "new_team_record" { height_m: f64, previous_record_m: f64 },
        /// Derived: Roles: `actor`.
        BigFall = "big_fall" { height_lost_m: f64, survived: bool },
        /// Derived: the lead flipped; envelope `team` = new leader.
        LeadChange = "lead_change" { margin_m: f64 },
    }
}

//! Chained Together events (UE4SS Lua height mod on the host). One chain per team; envelope
//! `team` is the chain's team. `height` is the chain height, not per player.
//!
//! Roles: `actor` = player who fell first (if detectable), `member` = chain members.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Why a run ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ChainedRunEnd {
    Time,
    Top,
}

events! {
    /// Chained Together events.
    ChainedEvent {
        /// Run begins.
        RunStart = "run_start" { time_limit_ms: Option<u64> },
        /// Run over. `max_height_m` = chain max height. Connector convention: the chain's
        /// players are listed as role `member`; on `top` the player who reached it is `actor`.
        RunEnd = "run_end" { reason: ChainedRunEnd, max_height_m: f64, duration_ms: u64 },
        /// Chain height every 5 s.
        Height = "height" { height_m: f64 },
        /// Drop >= configured distance. Roles: `actor` = who fell first, if detectable.
        Fall = "fall" {
            height_lost_m: f64,
            from_height_m: Option<f64>,
            fall_duration_ms: Option<u64>,
        },
        /// Derived: team record improved by >= 25 m.
        NewTeamRecord = "new_team_record" { height_m: f64, previous_record_m: f64 },
        /// Derived: fall >= X m. Roles: `actor` if detectable.
        BigFall = "big_fall" { height_lost_m: f64, fall_duration_ms: Option<u64> },
        /// Derived: fall >= Y m. Roles: `member` = all chain members, `actor` if detectable.
        Catastrophe = "catastrophe" { height_lost_m: f64, fall_duration_ms: Option<u64> },
        /// Derived: the lead flipped; envelope `team` = new leader.
        LeadChange = "lead_change" { margin_m: f64 },
    }
}

//! Minecraft Manhunt events (own Paper plugin).
//!
//! Roles: `runner` = the runner, `hunter` = hunters, `actor` = whoever caused something
//! (player attacker), `victim` = the one who died (derived events).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// How a round ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ManhuntResult {
    RunnerSurvived,
    RunnerDied,
}

/// A block position.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Position {
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub dimension: String,
}

events! {
    /// Manhunt events. Roles `runner` and `hunter` are set on every event that has them.
    ManhuntEvent {
        /// Round begins: runner and hunters teleported. Roles: `runner`, `hunter`.
        RoundStart = "round_start" { head_start_ms: u64, round_length_ms: u64 },
        /// World and start of the round (use with `secret` slot_end: a replay plays the same one).
        /// `seed` is text, it does not fit into a JSON number everywhere. Roles: `runner`.
        RoundWorld = "round_world" { world: String, seed: String, start: Position },
        /// Head start over, hunters released. Roles: `runner`.
        HeadstartEnd = "headstart_end" {},
        /// Round over. Roles: `runner`.
        RoundEnd = "round_end" { result: ManhuntResult, survival_time_ms: u64 },
        /// Runner took damage (use with `secret`). Roles: `runner`, `actor` = attacking
        /// player if any.
        RunnerDamage = "runner_damage" {
            cause: String,
            amount: f64,
            health_after: f64,
        },
        /// Roles: `runner`, `actor` = killer if a player.
        RunnerDeath = "runner_death" { cause: String, survival_time_ms: u64 },
        /// Roles: `hunter` = the dead hunter, `actor` = killer if a player (e.g. the runner).
        HunterDeath = "hunter_death" { cause: String },
        /// Periodic runner position for the review map (use with `secret`). Roles: `runner`.
        RunnerPosition = "runner_position" { pos: Position },
        /// Derived: runner survived with at most 2 hearts (4 hp). Roles: `runner`.
        CloseCall = "close_call" { lowest_health: f64 },
        /// Derived: first hit on the runner in the round. Roles: `runner`, `actor` = hunter.
        FirstBlood = "first_blood" { cause: String },
        /// Derived: the runner killed a hunter. Roles: `runner`, `victim` = hunter.
        RunnerKill = "runner_kill" { weapon: Option<String> },
        /// Derived: death by environment. Roles: `victim` (runner or hunter).
        SillyDeath = "silly_death" { cause: String },
    }
}

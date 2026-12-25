//! Among Us events (read-only BepInEx mod on the host).
//!
//! Roles: `crewmate` / `impostor` (in `game_start`, secret), `actor`, `victim`, `caller`,
//! `voter`, `target`, `fixer`, `winner`.
//!
//! What the connector really emits (DESIGN §8.4): public are `meeting_start` (caller only),
//! `meeting_end`, `ejection`, `sabotage` (no actor), `game_end` (no participants, winners are in
//! `player_game`) and `task_progress` when the task bar is always shown; the rest is
//! `secret: slot_end`. `sabotage_fixed` and `vent` exits are not logged by the mod.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Side of a game.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AmongUsSide {
    Crewmates,
    Impostors,
}

/// Why a meeting was called.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MeetingReason {
    Button,
    Body,
}

/// Vent action.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum VentAction {
    Enter,
    Exit,
}

/// Game settings relevant for the display and the rules.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AmongUsSettings {
    pub discussion_time_ms: u64,
    pub voting_time_ms: u64,
    pub confirm_ejects: bool,
    pub anonymous_votes: bool,
    pub task_bar_updates: Option<String>,
    pub impostor_count: Option<u8>,
    pub map: Option<String>,
}

events! {
    /// Among Us events.
    AmongUsEvent {
        /// Game begins. Roles: `crewmate` and `impostor` for every player (secret event).
        GameStart = "game_start" { settings: AmongUsSettings },
        /// Roles: `actor` = impostor, `victim`. Secret.
        Kill = "kill" { room: Option<String> },
        /// Roles: `actor`. Secret.
        Vent = "vent" { action: VentAction },
        /// Roles: `caller`; `target` = reported body's owner when `reason` is body.
        MeetingStart = "meeting_start" {
            reason: MeetingReason,
            discussion_time_ms: u64,
            voting_time_ms: u64,
        },
        /// Roles: `voter`, `target` (absent when `skipped`). Secret until meeting end.
        Vote = "vote" { skipped: bool },
        /// Meeting over. `ejected` false = skip or tie.
        MeetingEnd = "meeting_end" { ejected: bool, tie: bool },
        /// Roles: `target` = ejected player. `role_revealed` only if confirm ejects is on.
        Ejection = "ejection" { role_revealed: Option<String> },
        /// Sabotage started. Roles: `actor` if known.
        Sabotage = "sabotage" { sabotage_type: String, countdown_ms: Option<u64> },
        /// Sabotage fixed. Roles: `fixer` (possibly several).
        SabotageFixed = "sabotage_fixed" { sabotage_type: String },
        /// Roles: none (the mod only reports the totals). Secret unless the task bar is always shown.
        TaskProgress = "task_progress" { tasks_done: u32, tasks_total: u32 },
        /// Public, no participants (the winning players are in the secret `player_game` events).
        GameEnd = "game_end" { winner_side: AmongUsSide, reason: String },
        /// Derived: two kills within 10 s. Roles: `actor`, `victim` (both victims).
        DoubleKill = "double_kill" { first_kill_at: i64, second_kill_at: i64 },
        /// Derived: Roles: `voter`, `target` = impostor.
        CorrectVote = "correct_vote" {},
        /// Derived: a crewmate was ejected. Roles: `target`.
        WrongEject = "wrong_eject" {},
        /// Derived: impostor reports own kill. Roles: `actor` = impostor, `victim` = body.
        SelfReport = "self_report" {},
        /// Derived: an impostor won without ever receiving a vote in that game. Roles: `actor` =
        /// the impostor.
        SmoothCriminal = "smooth_criminal" {},
        /// Derived: one per player and finished game. Roles: `actor`. `role` is `crewmate` or
        /// `impostor`.
        PlayerGame = "player_game" { role: String, survived: bool, won: bool },
        /// Derived: last crewmate/impostor alive wins. Roles: `winner`.
        ClutchWin = "clutch_win" { side: AmongUsSide },
    }
}

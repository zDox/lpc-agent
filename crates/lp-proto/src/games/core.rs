//! Game-agnostic events, used by the controller without game code (DESIGN §2.2).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Slot state, see the slot lifecycle in DESIGN.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LifecycleState {
    Prepare,
    Warmup,
    Live,
    Ended,
    Review,
    /// The admin advanced past review; the schedule moves on.
    Done,
}

/// What a result refers to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ResultScope {
    Slot,
    Match,
}

events! {
    /// Game-agnostic events. `winner_team` is a team id (or `None` for draw/unknown).
    ///
    /// Corrections (`void_event`, `void_round`, `reassign`) deviate from DESIGN §2.2 in the
    /// field names `match_no` / `round_no`: `match` and `round` are reserved payload names.
    CoreEvent {
        /// Slot state change.
        Lifecycle = "lifecycle" { state: LifecycleState },
        /// Match boundary start. Envelope `match` carries the number.
        MatchStart = "match_start" {},
        /// Match boundary end.
        MatchEnd = "match_end" { winner_team: Option<String> },
        /// Round boundary start.
        RoundStart = "round_start" {},
        /// Round boundary end. Connector convention: every player of the round is listed as
        /// role `member` (rules count rounds played per player from it, e.g. CS2 ADR).
        RoundEnd = "round_end" { winner_team: Option<String> },
        /// Player pressed the clip hotkey. Roles: `actor` = player.
        Hotkey = "hotkey" {},
        /// Connector proposal of a result.
        ResultProposed = "result_proposed" {
            scope: ResultScope,
            match_no: Option<u32>,
            winner_team: Option<String>,
            /// Free JSON with the connector's evidence.
            detail: serde_json::Value,
        },
        /// Admin decision. `winner_team` `None` = draw / no point.
        ResultConfirmed = "result_confirmed" {
            scope: ResultScope,
            match_no: Option<u32>,
            winner_team: Option<String>,
            /// Event id of the proposal this confirms.
            proposal: Option<String>,
        },
        /// Correction: ignore the event with this id.
        VoidEvent = "void_event" { target: String, reason: String },
        /// Correction: ignore the events of that round logged before this one (the round played
        /// again under the same number counts).
        VoidRound = "void_round" { match_no: u32, round_no: u32, reason: String },
        /// Correction: ignore everything logged so far for that match (it is played again under
        /// the same number). `match_no` `None` = everything of the slot (restart).
        VoidMatch = "void_match" { match_no: Option<u32>, reason: String },
        /// Correction: undo a result decided so far. Scope `match`: the events of that match
        /// outside its rounds (end, proposal, confirmation), its rounds stay. Scope `slot`:
        /// proposals and confirmations of the slot result.
        ResultReopened = "result_reopened" {
            scope: ResultScope,
            match_no: Option<u32>,
            reason: String,
        },
        /// The admin added this slot during the party: another run of slot `of`.
        SlotAdded = "slot_added" { of: String, title: String, points: u32 },
        /// Correction: swap a participant of one event (`from`/`to` are player ids).
        Reassign = "reassign" { target: String, role: String, from: String, to: String },
        /// Note for the players and the log ("Round 3 is replayed"), shown on the screen.
        Note = "note" { text: String },
        /// Synchronised start: the screen counts down to `go_at` (epoch ms), the only start
        /// signal for the players. The real start time comes from the game data.
        Countdown = "countdown" { go_at: i64, text: String },
    }
}

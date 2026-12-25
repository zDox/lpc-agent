//! Event protocol of the LAN-party controller (v2).
//!
//! The binding contract is `docs/DESIGN.md` §1-§2; per-game event lists come from
//! `docs/BRIEF.md` §5a. One append-only log of [`Event`]s, JSON on the wire.
//!
//! Rules for payloads: players are never payload fields (they are [`Participant`]s with a
//! role, see the `ROLE_*` constants and the per-event docs); payloads carry only non-player
//! facts; durations are `*_ms`, distances/heights metres, timestamps `*_at` epoch ms. Payload
//! field names must not be in [`RESERVED_NAMES`] (checked by a test over the JSON Schema).
//! Unknown JSON fields are accepted (forward compatibility).

#[macro_use]
mod macros;
pub mod games;
mod payload;

pub use payload::Payload;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub use games::among_us::AmongUsEvent;
pub use games::chained::ChainedEvent;
pub use games::con::ConEvent;
pub use games::core::{CoreEvent, LifecycleState, ResultScope};
pub use games::cs2::Cs2Event;
pub use games::lol::LolEvent;
pub use games::manhunt::ManhuntEvent;
pub use games::peak::PeakEvent;
pub use games::tabg::TabgEvent;
pub use games::trackmania::TrackmaniaEvent;

/// Roster player id (e.g. `"p03"`).
pub type PlayerId = String;
/// Team id (e.g. `"a"`).
pub type TeamId = String;
/// Schedule slot id from the config.
pub type SlotId = String;

/// Names no payload field may use: they are top-level in the rule view (DESIGN §3.2).
pub const RESERVED_NAMES: &[&str] = &[
    "id",
    "ts",
    "slot",
    "slot_game",
    "match",
    "round",
    "participants",
    "team",
    "tags",
    "secret",
    "source",
    "seq",
    "game",
    "type",
];

/// Standard participant roles (extendable: roles are plain strings).
/// In-game name as an identity key (Among Us, TABG, Chained Together: games that give us no
/// account id): letters and digits only, lower case, so `Al!ce_01` and `alce01` are the same
/// account. A name without any letter or digit (emoji only) keeps its trimmed lower-case form.
#[must_use]
pub fn norm_name(s: &str) -> String {
    let n: String = s
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect();
    if n.is_empty() {
        s.trim().to_lowercase()
    } else {
        n
    }
}

pub mod roles {
    /// Who did it.
    pub const ACTOR: &str = "actor";
    pub const VICTIM: &str = "victim";
    pub const ASSISTER: &str = "assister";
    pub const FLASH_ASSISTER: &str = "flash_assister";
    pub const RUNNER: &str = "runner";
    pub const HUNTER: &str = "hunter";
    pub const CALLER: &str = "caller";
    pub const VOTER: &str = "voter";
    pub const TARGET: &str = "target";
    pub const FIXER: &str = "fixer";
    pub const WINNER: &str = "winner";
    pub const MEMBER: &str = "member";
}

/// Until when an event is hidden from screen/remote/me.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Secret {
    RoundEnd,
    MatchEnd,
    SlotEnd,
}

/// A player involved in an event, with the role they played in it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Participant {
    pub player: PlayerId,
    /// A role string, see [`roles`].
    pub role: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team: Option<TeamId>,
}

impl Participant {
    pub fn new(player: impl Into<String>, role: impl Into<String>, team: Option<&str>) -> Self {
        Self {
            player: player.into(),
            role: role.into(),
            team: team.map(str::to_owned),
        }
    }
}

/// The event envelope (DESIGN §2.1).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Event {
    /// UUID (v7), set by the reporter; replays reuse it.
    pub id: Uuid,
    /// When it happened: Unix epoch milliseconds UTC.
    pub ts: i64,
    pub slot: SlotId,
    /// 1-based match number; `None` = slot level.
    #[serde(default, rename = "match", skip_serializing_if = "Option::is_none")]
    pub match_no: Option<u32>,
    /// 1-based round number.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub round: Option<u32>,
    #[serde(default)]
    pub participants: Vec<Participant>,
    /// Team the event is about (team-level events).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team: Option<TeamId>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    /// Hidden until then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret: Option<Secret>,
    /// Reporting connector id; set by the controller, ignored on input.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// Log position; set by the controller, ignored on input.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seq: Option<u64>,
    pub payload: Payload,
}

impl Event {
    /// The `game` tag of the payload, e.g. `"cs2"`.
    pub fn game(&self) -> &'static str {
        self.payload.game()
    }

    /// The `type` tag of the payload, e.g. `"kill"`.
    pub fn kind(&self) -> &'static str {
        self.payload.kind()
    }

    /// Participants having the given role.
    pub fn participants_with_role<'a>(
        &'a self,
        role: &'a str,
    ) -> impl Iterator<Item = &'a Participant> + 'a {
        self.participants.iter().filter(move |p| p.role == role)
    }
}

/// JSON Schema of [`Event`] (committed as `schema/event.schema.json`).
pub fn event_schema() -> serde_json::Value {
    serde_json::to_value(schemars::schema_for!(Event)).expect("schema serializes")
}

#[cfg(test)]
mod tests;

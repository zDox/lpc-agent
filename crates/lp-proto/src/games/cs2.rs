//! CS2 events (MatchZy log + own CounterStrikeSharp plugin).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Counter-Strike side.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Cs2Side {
    T,
    Ct,
}

events! {
    /// CS2 events. Round start, match start/end are core events.
    Cs2Event {
        /// Round result. `score_*` are the scores after this round, by side.
        RoundEnd = "round_end" {
            winner_side: Cs2Side,
            reason: String,
            score_t: u32,
            score_ct: u32,
        },
        /// Roles: `actor` = killer, `victim`, `assister`, `flash_assister` (all optional but
        /// actor/victim).
        Kill = "kill" {
            weapon: String,
            headshot: bool,
            wallbang: bool,
            noscope: bool,
            through_smoke: bool,
            attacker_blind: bool,
            distance_m: Option<f64>,
            /// In-game name of an attacker outside the roster (bot, unknown account); with
            /// neither an `actor` nor this the player died by suicide, fall or the bomb.
            #[serde(default, skip_serializing_if = "Option::is_none")]
            attacker_name: Option<String>,
            /// In-game name of a victim outside the roster.
            #[serde(default, skip_serializing_if = "Option::is_none")]
            victim_name: Option<String>,
        },
        /// Roles: `actor` = attacker, `victim`.
        Damage = "damage" {
            weapon: Option<String>,
            damage: u32,
            hitgroup: Option<String>,
            /// Grenade/molotov damage.
            utility: bool,
        },
        /// Roles: `actor` = thrower, `victim` = blinded player.
        Blind = "blind" { duration_ms: u64, enemy: bool },
        /// Roles: `actor` = planter.
        BombPlanted = "bomb_planted" { site: Option<String> },
        /// Roles: `actor` = defuser.
        BombDefused = "bomb_defused" {
            site: Option<String>,
            with_kit: Option<bool>,
            /// Time left on the bomb timer.
            time_left_ms: Option<u64>,
        },
        BombExploded = "bomb_exploded" { site: Option<String> },
        /// End of one map. `scores` by team id (rounds won).
        MapEnd = "map_end" { map: String, scores: BTreeMap<String, u32>, overtime: bool },
        /// End of the series. `scores` by team id (maps won).
        SeriesEnd = "series_end" { scores: BTreeMap<String, u32> },
        /// Derived: 2k to 5k (5 = ace). Roles: `actor`.
        Multikill = "multikill" { count: u8, first_kill_at: i64, last_kill_at: i64 },
        /// Derived: 1vN won, N >= 2. Roles: `actor`.
        Clutch = "clutch" { opponents: u8 },
        /// Derived: first kill of a round. Roles: `actor`, `victim`.
        OpeningKill = "opening_kill" { weapon: String },
        /// Derived: Roles: `actor`, `victim`.
        KnifeKill = "knife_kill" {},
        /// Derived: defuse while enemies are alive and not looking. Roles: `actor`.
        NinjaDefuse = "ninja_defuse" { enemies_alive: u8 },
    }
}

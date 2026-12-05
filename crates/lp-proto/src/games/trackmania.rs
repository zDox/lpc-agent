//! Trackmania events (GBXRemote ModeScript callbacks).
//!
//! Player-bound events use role `actor` = the driver.

use std::collections::BTreeMap;

events! {
    /// Trackmania events. Each map is its own match; match boundaries are core events.
    TrackmaniaEvent {
        /// Round start on a map.
        RoundStart = "round_start" { map: String },
        /// Round end. `team_points` by team id, cumulative for the map.
        RoundEnd = "round_end" { map: String, team_points: BTreeMap<String, u32> },
        /// Roles: `actor`.
        Checkpoint = "checkpoint" { cp_index: u32, race_time_ms: u64 },
        /// Roles: `actor`. `run_started_at` allows whole-run clips.
        Finish = "finish" {
            map: String,
            race_time_ms: u64,
            position: Option<u32>,
            run_started_at: Option<i64>,
        },
        /// Roles: `actor`.
        Respawn = "respawn" { cp_index: Option<u32>, race_time_ms: Option<u64> },
        /// Roles: `actor`.
        GiveUp = "give_up" { cp_index: Option<u32>, race_time_ms: Option<u64> },
        /// End of a map. `team_scores` by team id.
        MapEnd = "map_end" { map: String, team_scores: BTreeMap<String, u32> },
        /// Derived: party-best time of a player on the map. Roles: `actor`.
        /// `rank_on_map` is the position among the party's best times (top-3 clip rule);
        /// 1 = new map record (a tie ranks behind whoever set the time first).
        PersonalBest = "personal_best" {
            map: String,
            race_time_ms: u64,
            previous_best_ms: Option<u64>,
            rank_on_map: Option<u32>,
            run_started_at: Option<i64>,
        },
        /// Derived: new party record on the map. Roles: `actor`.
        MapRecord = "map_record" {
            map: String,
            race_time_ms: u64,
            previous_record_ms: Option<u64>,
            run_started_at: Option<i64>,
        },
        /// Derived: two finishes at most 50 ms apart. Roles: `winner` = faster,
        /// `target` = slower.
        PhotoFinish = "photo_finish" {
            map: String,
            gap_ms: u64,
            race_time_ms: u64,
        },
        /// Derived: best checkpoint split of the party. Roles: `actor`.
        SplitLead = "split_lead" {
            map: String,
            cp_index: u32,
            race_time_ms: u64,
            previous_best_ms: Option<u64>,
        },
        /// Derived: >= 5 respawns in one run. Roles: `actor`.
        RespawnSpree = "respawn_spree" { map: String, respawns: u32, run_started_at: Option<i64> },
    }
}

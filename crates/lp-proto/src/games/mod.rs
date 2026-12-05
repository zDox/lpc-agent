//! Per-game event enums. Each is internally tagged by `type`.
//!
//! Conventions shared by all games:
//! - Players are never payload fields; they are [`crate::Participant`]s with a role.
//! - Durations are `*_ms` (u64), heights/distances are metres (f64), timestamps are `*_at`
//!   (epoch ms, i64).
//! - Optional fields are `Option`: the data source may not provide them.
//! - Payload field names avoid the reserved names, see [`crate::RESERVED_NAMES`].

pub mod among_us;
pub mod chained;
pub mod con;
pub mod core;
pub mod cs2;
pub mod lol;
pub mod manhunt;
pub mod peak;
pub mod tabg;
pub mod trackmania;

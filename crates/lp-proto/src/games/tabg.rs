//! TABG events (BepInEx plugin on the dedicated server). Match boundaries are core events.
//!
//! Roles: `actor` = killer/reviver/attacker, `victim`, `target` (revived player).

events! {
    /// TABG events.
    TabgEvent {
        /// Roles: `actor`, `victim` (downed).
        Knockdown = "knockdown" { weapon: Option<String>, distance_m: Option<f64> },
        /// Roles: `actor`, `victim`.
        Kill = "kill" { weapon: Option<String>, distance_m: Option<f64> },
        /// Roles: `actor` = reviver, `target`.
        Revive = "revive" {},
        /// Roles: `actor`, `victim`.
        Damage = "damage" { weapon: Option<String>, damage: f64 },
        /// Ring phase begins.
        RingPhase = "ring_phase" {
            phase: u32,
            radius_m: Option<f64>,
            closes_in_ms: Option<u64>,
        },
        /// A player is out. Roles: `victim`. `cause` e.g. kill, ring, fall, vehicle.
        Elimination = "elimination" { cause: Option<String>, placement: Option<u32> },
        /// Derived: >= 2 kills within 10 s. Roles: `actor`, `victim` (all).
        Multikill = "multikill" { count: u8, first_kill_at: i64, last_kill_at: i64 },
        /// Derived: a whole squad eliminated; envelope `team` = wiped team.
        /// Roles: `actor` = last killer, `victim` = squad members.
        SquadWipe = "squad_wipe" { squad_size: u8 },
        /// Derived: kill from >= configured distance. Roles: `actor`, `victim`.
        LongShot = "long_shot" { weapon: Option<String>, distance_m: f64 },
        /// Derived: kill with a listed silly weapon or fall/vehicle death.
        /// Roles: `victim`, `actor` if any.
        SillyKill = "silly_kill" { cause: String, weapon: Option<String> },
        /// Derived: last survivor of a squad wins against >= 2. Roles: `actor`.
        Clutch = "clutch" { opponents: u8 },
    }
}

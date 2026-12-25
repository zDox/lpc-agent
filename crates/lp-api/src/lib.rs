//! API contract of the LAN-party controller (v2): every request/response/message body exchanged
//! between the controller, connectors, LPC agents and the web app. Endpoint list and semantics:
//! `docs/DESIGN.md` §5. All timestamps are epoch ms UTC, ids are strings.

use std::collections::BTreeMap;

use lp_proto::{Event, LifecycleState, PlayerId, SlotId, TeamId};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

// ---------------------------------------------------------------- common

/// Error body of every non-2xx response.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ApiError {
    pub error: String,
}

/// `GET /api/time`: controller clock, for agent clock offset (NTP-style, round trip / 2).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct TimeResponse {
    pub now_ms: i64,
}

/// Status of a schedule slot. `Prepare..Review` mirror the lifecycle; `Pending` = not started,
/// `Done` = admin advanced past review.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SlotStatus {
    Pending,
    Prepare,
    Warmup,
    Live,
    Ended,
    Review,
    Done,
}

impl From<LifecycleState> for SlotStatus {
    fn from(s: LifecycleState) -> Self {
        match s {
            LifecycleState::Prepare => Self::Prepare,
            LifecycleState::Warmup => Self::Warmup,
            LifecycleState::Live => Self::Live,
            LifecycleState::Ended => Self::Ended,
            LifecycleState::Review => Self::Review,
            LifecycleState::Done => Self::Done,
        }
    }
}

// ---------------------------------------------------------------- admin

/// `POST /api/admin/login`
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct LoginRequest {
    pub password: String,
}

/// Bearer token for later admin calls (also valid as `?token=` on the WebSocket).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct TokenResponse {
    pub token: String,
}

/// `POST /api/agent/phone-link` (device token): a one-time code that logs the player's phone in
/// as that player. The agent's page shows `url` as a QR code.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PhoneLink {
    pub code: String,
    /// `http://<the address the agent used>/me#c=<code>`.
    pub url: String,
    /// Epoch ms; the code works once, until then.
    pub expires_at: i64,
}

/// `POST /api/me/login`: exchange a phone-link code for a player session token.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PhoneLoginRequest {
    pub code: String,
}

/// `GET /api/me` (player session or device token): who this is.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct MeView {
    pub player: String,
    pub name: String,
    pub team: Option<String>,
    /// The PC (device) the session belongs to; revoking it ends the session.
    pub device: String,
}

/// `POST /api/me/clips/{id}/like`: give or take back the player's 👍.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct LikeRequest {
    pub like: bool,
}

/// `POST /api/me/clips/{id}/caption` (own clips): empty = back to the generated title.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct CaptionRequest {
    pub caption: String,
}

/// Longest caption, in characters.
pub const MAX_CAPTION: usize = 80;

/// `POST /api/admin/slots/{slot}/lifecycle`: move a slot to a state. The controller forwards it
/// to the slot's connector and logs a `core.lifecycle` event. `Done` advances the schedule.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct LifecycleRequest {
    pub status: SlotStatus,
}

/// `POST /api/admin/results/confirm`: confirm (or override) a result; logs `core.result_confirmed`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ConfirmRequest {
    pub slot: SlotId,
    /// None = slot result.
    pub match_no: Option<u32>,
    /// None = draw / no point.
    pub winner_team: Option<TeamId>,
    /// The `core.result_proposed` event this confirms, if any.
    pub proposal: Option<String>,
}

/// `POST /api/admin/connectors/{id}/command`: a server-ops command forwarded to the connector.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ServerOpRequest {
    pub op: ServerOp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ServerOp {
    Start,
    Stop,
    Restart,
    /// Reset the game state for the slot (e.g. reload maps, new world) without changing lifecycle.
    Reset,
}

/// `POST /api/admin/slots/{slot}/op`: change the running game (slot must be live). Numbers are
/// 1-based; `None` = the current one, else the last one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum GameOp {
    /// Void that round and everything after it in its match, then play on from its start.
    ReplayRound {
        match_no: Option<u32>,
        round_no: Option<u32>,
    },
    /// Void that match (map) and play it again.
    ReplayMatch { match_no: Option<u32> },
    /// After the decision: the result is open again, one more win is needed (Bo5 -> Bo7).
    Extend,
    /// After the decision: keep playing for stats, records and clips; the result stays.
    PlayOn,
    /// Drop the running map without a result and play the next one; it moves to the end.
    SkipMap,
    /// Map (id from `ConnectorStatus.maps`) to play after the current one.
    PickMap { map: String },
    /// Round wins needed per map, from now on.
    SetPointsLimit { points: u32 },
    /// Pause the game (as soon as the game allows it, e.g. in the next freeze time).
    Pause,
    /// Go on after a pause; start the map now if it waits for players.
    Resume,
    /// Synchronised start: a countdown on the screen (default 10 s). A connector that lists it
    /// starts the next round at GO; for the other games the players start on GO.
    Countdown {
        seconds: Option<u32>,
        text: Option<String>,
    },
    /// Stop at the end of the running round; go on with `Resume` (user 2026-12-06).
    StopAfterRound,
    /// Stop at the end of the running map (match); go on with `Resume`.
    StopAfterMap,
    /// Forget a `StopAfterRound`/`StopAfterMap` that has not stopped the game yet.
    CancelStop,
    /// Autoplay between rounds/maps (on by default). Off: the game stops at every boundary.
    Autoplay { on: bool },
    /// Move a map that is not played yet to position `to` (index in `LiveProgress.maps`) of the
    /// series (user 2026-12-06: the series as a playlist). Applies at the next map change.
    /// `from` is the index of the map to move (the same map can be in the series more than once;
    /// `map` must be the map at that index, else the op fails; none = the first one not played).
    MoveMap {
        map: String,
        #[serde(default)]
        from: Option<u32>,
        to: u32,
    },
    /// Add a map (id from the game's map list) to the series at `at` (index in
    /// `LiveProgress.maps`; none = at the end).
    AddMap { map: String, at: Option<u32> },
    /// Take a map that is not played yet out of the series. `at` is its index like `from` of
    /// `MoveMap`.
    RemoveMap {
        map: String,
        #[serde(default)]
        at: Option<u32>,
    },
    /// The paused round ends here and its time counts (Manhunt: the runner lost the connection).
    CountRound,
    /// End the preparation of the players now: whoever is not ready gets a random choice
    /// (Manhunt scouting).
    EndScouting,
    /// The next round may start although players are missing.
    AllowMissing { on: bool },
    /// CS2 after the knife round: the winners stay on their side or switch (the admin's choice
    /// overrides the winners' vote).
    KnifeSide { switch: bool },
}

impl GameOp {
    pub fn kind(&self) -> GameOpKind {
        match self {
            GameOp::ReplayRound { .. } => GameOpKind::ReplayRound,
            GameOp::ReplayMatch { .. } => GameOpKind::ReplayMatch,
            GameOp::Extend => GameOpKind::Extend,
            GameOp::PlayOn => GameOpKind::PlayOn,
            GameOp::SkipMap => GameOpKind::SkipMap,
            GameOp::PickMap { .. } => GameOpKind::PickMap,
            GameOp::SetPointsLimit { .. } => GameOpKind::SetPointsLimit,
            GameOp::Pause => GameOpKind::Pause,
            GameOp::Resume => GameOpKind::Resume,
            GameOp::Countdown { .. } => GameOpKind::Countdown,
            GameOp::StopAfterRound => GameOpKind::StopAfterRound,
            GameOp::StopAfterMap => GameOpKind::StopAfterMap,
            GameOp::CancelStop => GameOpKind::CancelStop,
            GameOp::Autoplay { .. } => GameOpKind::Autoplay,
            GameOp::MoveMap { .. } => GameOpKind::MoveMap,
            GameOp::AddMap { .. } => GameOpKind::AddMap,
            GameOp::RemoveMap { .. } => GameOpKind::RemoveMap,
            GameOp::KnifeSide { .. } => GameOpKind::KnifeSide,
            GameOp::CountRound => GameOpKind::CountRound,
            GameOp::EndScouting => GameOpKind::EndScouting,
            GameOp::AllowMissing { .. } => GameOpKind::AllowMissing,
        }
    }
}

/// The [`GameOp`]s a connector can carry out in the game.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum GameOpKind {
    ReplayRound,
    ReplayMatch,
    Extend,
    PlayOn,
    SkipMap,
    PickMap,
    SetPointsLimit,
    Pause,
    Resume,
    /// In warmup: the connector starts the game itself at GO (the lifecycle goes to `live` at
    /// GO) and turns off the game's own start countdown where it can.
    Countdown,
    StopAfterRound,
    StopAfterMap,
    CancelStop,
    Autoplay,
    MoveMap,
    AddMap,
    RemoveMap,
    KnifeSide,
    CountRound,
    EndScouting,
    AllowMissing,
}

/// Where a "stop after" stops.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum StopUnit {
    Round,
    Map,
}

/// A requested stop at the next round/map boundary (`stopped` once the game waits there).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct HoldState {
    pub unit: StopUnit,
    pub stopped: bool,
    /// The map that comes next (for the screen: "Break, next map … soon").
    #[serde(default)]
    pub next_map: Option<String>,
}

/// Where the running game is (admin and screen; no secrets).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct LiveProgress {
    /// The map series in play order.
    #[serde(default)]
    pub maps: Vec<SeriesMap>,
    #[serde(default)]
    pub round: Option<u32>,
    /// Rounds per map, if the game has a fixed number.
    #[serde(default)]
    pub rounds: Option<u32>,
    #[serde(default)]
    pub points_limit: Option<u32>,
    /// Time left on the running map/round at the time of the status (ms).
    #[serde(default)]
    pub time_left_ms: Option<i64>,
    /// Players done with the running round (Trackmania finishes).
    #[serde(default)]
    pub finished: Vec<PlayerId>,
    /// Autoplay between rounds/maps; `None`: the game has no such switch.
    #[serde(default)]
    pub autoplay: Option<bool>,
    /// Where the game is inside the running map, for games with more than "playing".
    #[serde(default)]
    pub stage: Option<LiveStage>,
    /// Name of the map played before the series starts (Trackmania warm-up map, never counts).
    #[serde(default)]
    pub warmup_map: Option<String>,
    /// CS2: the team that won the knife round (set in `SideChoice`).
    #[serde(default)]
    pub knife_winner: Option<TeamId>,
}

/// Stage inside a map (CS2 knife round and side choice, user 2026-12-06).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LiveStage {
    Warmup,
    Knife,
    /// The knife winners choose a side (team in `LiveProgress`-less games: see the feed).
    SideChoice,
    Playing,
    Halftime,
    Overtime,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SeriesMap {
    pub id: String,
    pub name: String,
    pub state: SeriesMapState,
    #[serde(default)]
    pub winner: Option<TeamId>,
    /// Points (round wins) per team on this map.
    #[serde(default)]
    pub points: BTreeMap<TeamId, i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SeriesMapState {
    Played,
    Current,
    Next,
    Skipped,
}

/// One item of a slot's ready check (admin audience).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ReadyCheck {
    pub kind: ReadyCheckKind,
    pub ok: bool,
    /// What is missing: player ids (hosts, players, accounts) or map/server text.
    pub missing: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ReadyCheckKind {
    /// The game's connector is connected (games with one).
    Connector,
    /// The game server runs (games with a server; only checked from prepare on).
    Server,
    /// The slot has its maps (games that use maps).
    Maps,
    /// Host PCs' agents are online (lobby games).
    Hosts,
    /// Every player of the slot has an account of the game's kind.
    Accounts,
    /// Every player is in the game (warmup and live).
    Players,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SlotChecks {
    pub slot: SlotId,
    pub checks: Vec<ReadyCheck>,
}

/// A break between games: the screen shows party-wide highlights (user 2026-12-06).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BreakInfo {
    /// Epoch ms when the break ends, if set.
    pub until_ms: Option<i64>,
    pub text: Option<String>,
}

/// A map the admin can pick.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MapChoice {
    pub id: String,
    pub name: String,
    /// Section in the map picker ("Summer 2026", "Official", "Workshop", "On the server").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    /// Picture URL (`/maps/<game>/<id>`, served by the controller); none: name only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub picture: Option<String>,
}

/// `POST /api/admin/slots/{slot}/again`: put another run of this slot right after it in the
/// schedule. `points` 0 = for fun.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PlayAgainRequest {
    pub points: u32,
}

/// A paired or pending LPC agent device (admin view).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DeviceView {
    pub id: String,
    pub player: PlayerId,
    pub hostname: String,
    pub status: DeviceStatus,
    /// The version from the agent's latest status, else the one it paired with.
    pub agent_version: String,
    pub connected: bool,
    /// Last message from the agent; kept after it disconnects (until the controller restarts).
    pub last_seen_ms: Option<i64>,
    /// From the agent's latest status (connected agents only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recording: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub encoder: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_error: Option<String>,
    /// The player turned recording off (brief §3f decision 5).
    #[serde(default)]
    pub recording_off_by_player: bool,
    /// The recording quality in use, from the agent's latest status.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recording_quality: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DeviceStatus {
    Pending,
    Approved,
    Revoked,
}

// ---------------------------------------------------------------- connectors

/// `POST /api/connector/hello` (bearer: connector token). Sent on every (re)connect.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ConnectorHello {
    /// Connector id = game id (e.g. "trackmania").
    pub connector: String,
    pub version: String,
}

/// Answer to hello: everything the connector needs to resume after a restart.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ConnectorWelcome {
    /// Slots of this connector's game, schedule order, with their current status.
    pub slots: Vec<SlotAssignment>,
    pub now_ms: i64,
}

/// What a connector knows about one of its slots (from the event config).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SlotAssignment {
    pub slot: SlotId,
    pub status: SlotStatus,
    pub format: String,
    pub maps: Vec<String>,
    /// Free per-slot settings table from the config.
    pub settings: Value,
    /// Per-game settings table from the config (`[games.<game>]`).
    pub game_settings: Value,
    pub teams: Vec<TeamRoster>,
    /// Host PCs per team (team id → player id), if configured.
    pub hosts: Vec<(TeamId, PlayerId)>,
}

/// A team with its players and their game identities (for ID → player mapping).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct TeamRoster {
    pub id: TeamId,
    pub name: String,
    pub players: Vec<RosterPlayer>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RosterPlayer {
    pub id: PlayerId,
    pub name: String,
    pub steam64: Option<String>,
    pub minecraft_uuid: Option<String>,
    pub tm_login: Option<String>,
    pub riot_id: Option<String>,
    /// In-game names of the games that give us no account id (matched with `lp_proto::norm_name`).
    #[serde(default)]
    pub among_us_name: Option<String>,
    #[serde(default)]
    pub tabg_name: Option<String>,
    #[serde(default)]
    pub chained_name: Option<String>,
    /// More accounts of the player (several per game are allowed, user 2026-12-06): linked
    /// during the party next to the field above. Use [`RosterPlayer::accounts`] to see all.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub more: Vec<AccountRef>,
}

impl RosterPlayer {
    /// The field of an account kind.
    #[must_use]
    pub fn field(&self, kind: IdentityKind) -> Option<&str> {
        match kind {
            IdentityKind::Steam64 => self.steam64.as_deref(),
            IdentityKind::MinecraftUuid => self.minecraft_uuid.as_deref(),
            IdentityKind::TmLogin => self.tm_login.as_deref(),
            IdentityKind::RiotId => self.riot_id.as_deref(),
            IdentityKind::AmongUsName => self.among_us_name.as_deref(),
            IdentityKind::TabgName => self.tabg_name.as_deref(),
            IdentityKind::ChainedName => self.chained_name.as_deref(),
        }
    }

    /// All accounts of a kind: the field first, then the more ones. Blank values are skipped.
    pub fn accounts(&self, kind: IdentityKind) -> impl Iterator<Item = &str> {
        self.field(kind)
            .into_iter()
            .chain(
                self.more
                    .iter()
                    .filter(move |a| a.kind == kind)
                    .map(|a| a.value.as_str()),
            )
            .filter(|v| !v.trim().is_empty())
    }
}

/// `POST /api/events` (bearer: connector token): a batch of events. Idempotent by event id:
/// replays after a controller restart are answered as duplicates.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct EventBatch {
    pub events: Vec<Event>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct EventBatchResult {
    /// Newly stored, with their assigned `seq`.
    pub accepted: Vec<AcceptedEvent>,
    /// Ids already in the log (ignored).
    pub duplicates: Vec<String>,
    /// Rejected with a reason (e.g. unknown slot, wrong game for this connector).
    pub rejected: Vec<RejectedEvent>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AcceptedEvent {
    pub id: String,
    pub seq: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RejectedEvent {
    pub id: String,
    pub reason: String,
}

/// `POST /api/connector/status` (bearer: connector token), at least every 10 s and on change.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ConnectorStatus {
    pub healthy: bool,
    /// Short human text ("server running, 3/10 players", "container exited 137").
    pub summary: String,
    pub server: ServerState,
    /// What players need to join (shown on the screen in prepare/warmup).
    pub join: Option<JoinInfo>,
    /// Players currently connected to the game (roster ids), if known.
    pub players_online: Vec<PlayerId>,
    /// Last lines of the server log/console, newest last (admin UI).
    pub log_tail: Vec<String>,
    /// Ring-buffer length (seconds) the connector needs agents to keep for its current slot;
    /// used by the controller for games with `clip_buffer_s = "auto"`.
    #[serde(default)]
    pub clip_buffer_s: Option<u32>,
    /// Small game-specific live summary for the screen. PUBLIC audience: connectors must never
    /// put secret information in here (DESIGN §5.2).
    #[serde(default)]
    pub live: Option<Value>,
    /// Game ops this connector carries out itself. The controller handles `replay_round`,
    /// `replay_match` and `extend` for all others by correcting the scores only.
    #[serde(default)]
    pub game_ops: Vec<GameOpKind>,
    /// Why the last game op did not work (cleared by the next one).
    #[serde(default)]
    pub game_op_error: Option<String>,
    /// Why the game cannot start now (players or their start places are missing). The controller
    /// refuses the countdown with this text.
    #[serde(default)]
    pub start_blocked: Option<String>,
    /// Maps for `GameOp::PickMap`.
    #[serde(default)]
    pub maps: Vec<MapChoice>,
    /// People on (or recently turned away from) the server who are not in the roster; the admin
    /// links them with `IdentityRequest`. Admin audience only.
    #[serde(default)]
    pub unknown_players: Vec<UnknownPlayer>,
    /// Where the running game is (map series, round, time left).
    #[serde(default)]
    pub progress: Option<LiveProgress>,
    /// A requested or reached stop at a round/map boundary.
    #[serde(default)]
    pub hold: Option<HoldState>,
}

/// A game account that belongs to nobody in the roster yet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct UnknownPlayer {
    pub kind: IdentityKind,
    /// The account id (`Player.steam64`, `Player.tm_login`, ...).
    pub id: String,
    /// Name in the game.
    pub name: String,
    /// LAN address the game server saw the player come from (no port). The controller links
    /// the account to the player whose LPC agent runs at that address (user 2026-12-06).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ip: Option<String>,
    /// The LPC device the account was seen on, when the connector knows it (the host PC of a
    /// game that runs on a player's PC, the local LoL client).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
    /// Filled by the controller (admin audience): the player at that address or device.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at_pc_of: Option<PlayerId>,
}

impl UnknownPlayer {
    #[must_use]
    pub fn new(kind: IdentityKind, id: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            kind,
            id: id.into(),
            name: name.into(),
            ip: None,
            device: None,
            at_pc_of: None,
        }
    }

    #[must_use]
    pub fn with_ip(mut self, ip: Option<String>) -> Self {
        self.ip = ip;
        self
    }

    #[must_use]
    pub fn with_device(mut self, device: Option<String>) -> Self {
        self.device = device;
        self
    }
}

/// One game account.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct AccountRef {
    pub kind: IdentityKind,
    pub value: String,
}

/// How an account came to a player.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AccountSource {
    /// The roster in the event config.
    File,
    #[default]
    Admin,
    /// Typed in by the player.
    Player,
    /// "That's me" on an account seen in a game.
    Claim,
    /// Seen coming from the player's PC.
    Auto,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum IdentityKind {
    Steam64,
    MinecraftUuid,
    TmLogin,
    RiotId,
    /// The in-game name stands in for an account id in games that never tell one.
    AmongUsName,
    TabgName,
    ChainedName,
}

impl IdentityKind {
    /// Games that identify players by their in-game name (compared with `lp_proto::norm_name`).
    #[must_use]
    pub fn is_name(self) -> bool {
        matches!(self, Self::AmongUsName | Self::TabgName | Self::ChainedName)
    }
}

/// A game account the admin linked to a roster player.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct IdentityView {
    pub player: PlayerId,
    pub kind: IdentityKind,
    pub value: String,
    #[serde(default)]
    pub source: AccountSource,
    /// When it was linked (0 = unknown).
    #[serde(default)]
    pub at_ms: i64,
}

/// `POST /api/admin/players/{player}/identity`: link a game account to a roster player. It
/// overrides the roster file and is taken away from whoever had it before. Connectors get the new
/// roster at once.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct IdentityRequest {
    pub kind: IdentityKind,
    /// `None` = back to the roster file.
    pub value: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ServerState {
    /// No server for this game (P2P / client-side games).
    None,
    Stopped,
    Starting,
    Running,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct JoinInfo {
    /// e.g. "lanserver.lan:2350" or a lobby code.
    pub address: Option<String>,
    pub password: Option<String>,
    /// Free text instructions ("Local tab → LAN Party").
    pub note: Option<String>,
}

/// Controller → connector, over `GET /api/connector/ws` (bearer: connector token).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ConnectorCommand {
    /// Move a slot to a lifecycle state (prepare = start/configure the server; warmup = players
    /// join, frozen; live = events count; ended = stop counting, propose the result; review).
    Lifecycle {
        slot: SlotId,
        state: LifecycleState,
        assignment: SlotAssignment,
    },
    /// Server ops from the admin UI.
    ServerOp { slot: Option<SlotId>, op: ServerOp },
    /// The admin changes the running game.
    GameOp { slot: SlotId, op: GameOp },
    /// Config was reloaded: updated assignments for this connector's slots.
    Config { slots: Vec<SlotAssignment> },
}

// ---------------------------------------------------------------- LPC agents

/// `POST /api/agent/pair` (no auth): the player picked their name on first start.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PairRequest {
    pub player: PlayerId,
    pub hostname: String,
    pub agent_version: String,
    /// The pairing page the name was picked on (its key), so that page can show the approval.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pair_link: Option<String>,
}

/// `POST /api/agent/pair-link` (no auth): first start, the agent asks for a pairing page and
/// opens it in the browser (brief §3f decision 8: no console window).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PairLinkRequest {
    pub hostname: String,
}

/// Answer to `POST /api/agent/pair-link`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PairLink {
    /// Secret of this page; also in the URL.
    pub key: String,
    /// `http://<the address the agent used>/pair#k=<key>`.
    pub url: String,
    /// Epoch ms; afterwards the agent asks for a new page.
    pub expires_at: i64,
}

/// `GET /api/agent/pair-link/{key}` (agent, polls every 2 s): the name picked on the page.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PairLinkState {
    pub player: Option<PlayerId>,
}

/// `GET /api/pair-link/{key}` (the pairing page; the key is the secret).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PairLinkView {
    pub hostname: String,
    pub player: Option<PlayerId>,
    /// Once the agent has asked to pair with the picked name.
    pub device_status: Option<DeviceStatus>,
    pub expires_at: i64,
}

/// `POST /api/pair-link/{key}`: the player picks their name on the page.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PairLinkChoice {
    pub player: PlayerId,
}

/// Recording quality (brief §3f decision 5): the agent picks, the player may override.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Quality {
    /// The agent decides (1080p60, 720p30 if the PC cannot keep up).
    #[default]
    Auto,
    /// 1080p, 60 fps.
    High,
    /// 720p, 30 fps.
    Low,
    /// No recording on this PC; `/admin` shows "recording off by player".
    Off,
}

/// A player's agent settings (decisions 4, 5, 9), stored per player on the controller:
/// `GET`/`PUT /api/me/settings` (player session or device token), sent to the player's agents.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AgentSettings {
    /// Record the microphone too (off by default).
    #[serde(default)]
    pub mic: bool,
    /// Clip hotkey: one key or a combination such as `F8`, `Ctrl+Alt+S`.
    #[serde(default = "default_hotkey")]
    pub hotkey: String,
    #[serde(default)]
    pub quality: Quality,
}

fn default_hotkey() -> String {
    "F8".into()
}

impl Default for AgentSettings {
    fn default() -> Self {
        Self {
            mic: false,
            hotkey: default_hotkey(),
            quality: Quality::Auto,
        }
    }
}

/// Answer to pair and to `GET /api/agent/pair/{device}` (poll every 2 s while pending).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PairResponse {
    pub device: String,
    pub status: DeviceStatus,
    /// Device token, only once approved (bearer for all later agent calls).
    pub token: Option<String>,
}

/// `GET /api/roster` (no auth): names to pick from at pairing.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RosterResponse {
    pub teams: Vec<RosterTeamView>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RosterTeamView {
    pub id: TeamId,
    pub name: String,
    pub players: Vec<PlayerNameView>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PlayerNameView {
    pub id: PlayerId,
    pub name: String,
    /// `/avatars/{id}.jpg?v=…` once the controller has the player's Steam profile picture.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar: Option<String>,
}

/// Controller → agent over `GET /api/agent/ws` (bearer: device token).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AgentCommand {
    /// Sent on connect and on every lifecycle change. `recording` is true only while a slot is
    /// live (consent rule); `buffer_s` = ring buffer length for the current game.
    Config {
        recording: bool,
        buffer_s: u32,
        game: Option<String>,
        slot: Option<SlotId>,
        /// Newest agent version the controller can serve (self-update, M5).
        latest_agent_version: Option<String>,
    },
    /// Save `[start_ms, end_ms]` (controller clock) from the ring buffer and upload it.
    Save {
        clip: String,
        start_ms: i64,
        end_ms: i64,
        /// The player asked for it (hotkey): show "Clip saved" once it is saved (decision 9).
        #[serde(default)]
        notify: bool,
    },
    /// The player's settings: on connect and whenever the player changes them.
    Settings { settings: AgentSettings },
    /// The controller's public key (PEM) for host mods that seal their lines (Among Us, plan 4.2).
    /// Sent on every connect; the agent writes it where the mod reads it.
    ControllerKey { public_key_pem: String },
    /// The player asked for a test clip on their page: record a few seconds now and open it on
    /// the PC (not uploaded).
    TestClip,
}

/// Agent → controller over the same WebSocket.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AgentMessage {
    /// Every 10 s: recording state for the admin UI and the tray consistency check.
    Status {
        recording: bool,
        buffered_s: f64,
        encoder: Option<String>,
        error: Option<String>,
        /// The running agent's version (after a self-update it differs from the one at pairing).
        #[serde(default)]
        version: Option<String>,
        /// The player set the quality to off.
        #[serde(default)]
        off_by_player: bool,
        /// What is recorded, e.g. "auto: 720p30" (the agent's pick from the GPU load) or
        /// "high (player): 1080p60".
        #[serde(default)]
        quality: Option<String>,
        /// The PC's own LAN address towards the controller (game servers see players come from
        /// it; the controller maps it to the player, user 2026-12-06).
        #[serde(default)]
        addresses: Vec<String>,
    },
    /// The player pressed the clip hotkey (controller logs `core.hotkey`, clip rules decide).
    Hotkey { at_ms: i64 },
    /// A save failed (e.g. window older than the buffer).
    SaveFailed { clip: String, reason: String },
}

/// `POST /api/agent/mod-lines` (bearer: device token): what a host mod wrote on this PC. Answered
/// with 2xx only once the lines are stored; the same lines may come again (their ids are the same).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ModBatch {
    /// Game id, e.g. "peak".
    pub game: String,
    /// File of the mod's session.
    pub file: String,
    /// Add to times in the lines (PC clock) to get controller time.
    pub offset_ms: i64,
    /// One JSON object each, exactly as the mod wrote it (Among Us: encrypted for the controller).
    pub lines: Vec<String>,
}

/// `GET /api/agent/release` (no auth): the agent version this controller offers; the program itself
/// is `GET /api/agent/release/lpc-agent.exe`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AgentRelease {
    pub version: String,
    /// Ed25519 over `"lpc-agent <version>\n"` + the exe, hex.
    pub signature: String,
}

/// One line of game `"lol"` in a [`ModBatch`]: what the agent read from the PC's own League
/// client (Live Client Data API / LCU). Times are on the controller clock. The LoL connector
/// gets them through `GET /api/connector/mod-lines` and feeds `lp-lol`'s tracker.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum LolLine {
    /// `Events` array of `/liveclientdata/eventdata` (may repeat events already sent).
    Events {
        id: String,
        /// Riot ID (`Name#TAG`) of the player on this PC.
        reporter_riot_id: String,
        /// Controller time of game time 0.
        wall_at_game_zero_ms: i64,
        events: Vec<Value>,
    },
    /// `/liveclientdata/allgamedata`.
    Snapshot {
        id: String,
        game_time_ms: u64,
        data: Value,
    },
    /// LCU `/lol-end-of-game/v1/eog-stats-block`.
    EndOfGame { id: String, data: Value },
}

/// A stored mod line (`GET /api/admin/mod-lines`, `GET /api/connector/mod-lines`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ModLineView {
    /// Increasing position in the controller's store (cursor for `after_seq`).
    pub seq: i64,
    pub id: String,
    pub game: String,
    pub device: String,
    pub player: String,
    pub file: String,
    /// Controller time of the line (`ts` + the agent's offset), if the line has a `ts`.
    pub ts: Option<i64>,
    pub line: String,
    pub received_ms: i64,
}

/// `GET /api/connector/mod-lines?after_seq=&limit=` (connector token): lines of the
/// connector's game after `after_seq`, oldest first.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ModLinesPage {
    pub lines: Vec<ModLineView>,
    /// Highest `seq` stored for this game (0 = none): where "from now on" starts.
    pub last_seq: i64,
}

/// Answer of `POST /api/agent/mod-lines`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ModLinesStored {
    /// Lines new to the controller.
    pub stored: u32,
    /// Lines it had already (same id).
    pub duplicates: u32,
}

// `POST /api/agent/clips/{clip}` (bearer: device token), body = MP4 bytes,
// `Content-Type: video/mp4`. Answer: `ClipView` of the stored clip.
// `POST /api/agent/clips/{clip}/thumb` (device token, after the upload), body = JPEG ≤ 512 KiB,
// `Content-Type: image/jpeg`. Answer 204; 404/409 = give up.

// ---------------------------------------------------------------- public state (UIs)

/// Full state for the UIs: `GET /api/state` and the first message on `GET /api/ws`.
/// Filtered per audience: the public audience (screen, remote, me) never sees an event or clip
/// whose `secret` condition is not yet met, nor stats/awards derived from such events.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct State {
    pub party: PartyView,
    pub teams: Vec<TeamView>,
    pub slots: Vec<SlotView>,
    /// The slot being played: live, else furthest along, else the first not-done slot.
    pub current_slot: Option<SlotId>,
    /// Newest last, at most 50, filtered per audience.
    pub feed: Vec<Event>,
    pub stats: Vec<StatView>,
    pub awards: Vec<AwardView>,
    pub clips: Vec<ClipView>,
    /// Connector health (public: name, healthy, join info; admin: also log tail).
    pub connectors: Vec<ConnectorView>,
    /// Only in the admin audience.
    pub devices: Vec<DeviceView>,
    /// Accounts linked by the admin, on top of the roster file (admin audience only).
    pub identities: Vec<IdentityView>,
    /// Config warnings/errors of the last reload (admin audience only).
    pub config_messages: Vec<String>,
    pub now_ms: i64,
    /// What the iPad remote set for the main screen.
    #[serde(default)]
    pub screen: ScreenControl,
    /// Ready checks of the current and the next slot (admin audience).
    #[serde(default)]
    pub checks: Vec<SlotChecks>,
}

/// Main screen settings from the iPad remote (DESIGN 5.3 "Screen remote"). The lifecycle drives
/// the screen: every lifecycle change sets `view` back to `auto`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ScreenControl {
    pub view: ScreenView,
    /// Clips to show, in this order (ids); empty = the screen picks (best first).
    pub queue: Vec<String>,
    pub paused: bool,
    /// 0..=100.
    pub volume: u8,
    /// Grows with every "skip": the screen moves to the next clip when it changes.
    pub skip: u32,
    /// Play this clip now; `n` grows with every request (the same clip again restarts it).
    pub play: Option<ClipJump>,
    pub changed_ms: i64,
    /// Queued clips a player suggested from their page (clip id → player); at most
    /// [`MAX_SUGGESTIONS`] of a player's suggestions wait in the queue at once.
    #[serde(default)]
    pub suggested: BTreeMap<String, PlayerId>,
    /// A break between games (cleared when a slot starts to prepare).
    #[serde(default)]
    pub break_info: Option<BreakInfo>,
}

/// Suggestions of one player that may wait in the screen queue at once.
pub const MAX_SUGGESTIONS: usize = 3;

impl Default for ScreenControl {
    fn default() -> Self {
        Self {
            view: ScreenView::Auto,
            queue: vec![],
            paused: false,
            volume: 100,
            skip: 0,
            play: None,
            changed_ms: 0,
            suggested: BTreeMap::new(),
            break_info: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ClipJump {
    pub clip: String,
    pub n: u32,
}

/// What the main screen shows. `auto` = what the slot's lifecycle state calls for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ScreenView {
    Auto,
    /// The live feed of the current game.
    Live,
    /// Team points and results.
    Scores,
    Schedule,
    Stats,
    Highlights,
    Clips,
}

/// `POST /api/screen` (remote or admin token).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum ScreenCommand {
    View {
        view: ScreenView,
    },
    Queue {
        clip: String,
    },
    Unqueue {
        clip: String,
    },
    /// Move a queued clip to position `to` (0 = next; past the end = last).
    Move {
        clip: String,
        to: u32,
    },
    ClearQueue,
    /// Play a clip now (it is put at the front of the queue), or go on after a pause.
    Play {
        clip: Option<String>,
    },
    Pause,
    Skip,
    Volume {
        volume: u8,
    },
    /// A break: party-wide highlights on the screen, optionally until a time.
    Break {
        minutes: Option<u32>,
        text: Option<String>,
    },
    EndBreak,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PartyView {
    pub name: String,
    pub start_ms: i64,
    pub end_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct TeamView {
    pub id: TeamId,
    pub name: String,
    pub color: String,
    /// Party points (sum of confirmed slot wins × slot points).
    pub points: u32,
    pub players: Vec<PlayerNameView>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SlotView {
    pub id: SlotId,
    pub game: String,
    pub title: String,
    pub status: SlotStatus,
    pub planned_start_ms: Option<i64>,
    pub duration_min: u32,
    pub points: u32,
    pub format: String,
    pub maps: Vec<String>,
    /// Actual times from lifecycle events (live start, ended).
    pub started_ms: Option<i64>,
    pub ended_ms: Option<i64>,
    /// Confirmed results per match (match_no → winner, None = draw).
    pub matches: Vec<MatchResultView>,
    /// Matches seen in the events, with their map (games where a match is one map: Trackmania,
    /// CS2), score and end time. Labels: "Map {match_no} · {map}".
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub played: Vec<PlayedMatchView>,
    /// Confirmed slot winner; None while open or on a draw (see `decided`).
    pub winner_team: Option<TeamId>,
    pub decided: bool,
    /// Open connector proposals awaiting the admin (admin audience; public sees them too, they
    /// are not secret, but the UI shows them as "pending").
    pub proposals: Vec<ProposalView>,
    /// Match and round the game is in (or was in last), voided ones left out.
    pub match_no: Option<u32>,
    pub round_no: Option<u32>,
    /// Latest note ("Round 3 is replayed") for the screen.
    pub notice: Option<NoticeView>,
    /// Latest countdown of the slot (the screen shows it until a few seconds after GO).
    pub countdown: Option<CountdownView>,
    /// Host PCs of a mod game (config `hosts`, team id → player id): `/admin` shows them in
    /// prepare and asks before going on when a host's agent is offline.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub hosts: std::collections::BTreeMap<TeamId, PlayerId>,
    /// One line on how to join (`join_hint` in the slot's settings or `[games.<g>]`), shown on
    /// the player page next to the connector's join info.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub join_hint: Option<String>,
    /// Link that starts the game and joins our server (`steam://connect/...` for CS2), for the
    /// player page and the agent's tray menu (user 2026-12-06). None: the game cannot be joined
    /// by a link.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub join_url: Option<String>,
    /// Corrections in effect, newest first; undone with a `void_event` on `event`.
    pub corrections: Vec<CorrectionView>,
    /// Event id of the `core.slot_added` of a slot the admin added; voiding it removes the slot
    /// (only while pending).
    pub added_by: Option<String>,
    /// The planned game settings of the slot: the game's `[games.<g>]` values overlaid with the
    /// slot's `settings` (the defaults of the live settings fields in `/admin`).
    #[serde(default)]
    pub settings: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct NoticeView {
    pub text: String,
    pub ts: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct CountdownView {
    /// Epoch ms of GO (compare with the server clock, `GET /api/time`).
    pub go_at: i64,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct CorrectionView {
    pub event: String,
    pub text: String,
    pub ts: i64,
}

/// A match of a slot as the events show it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PlayedMatchView {
    pub match_no: u32,
    /// Map name (first event of the match with a `map` field).
    pub map: Option<String>,
    /// Played after the series was decided (tag `extra`): no result, no awards.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub extra: bool,
    /// Last reported score per team (`team_scores` / `team_points` of the game's events).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub team_scores: BTreeMap<TeamId, u32>,
    /// Winner: the confirmed result, else the game's `core.match_end`.
    pub winner_team: Option<TeamId>,
    /// Time of the `core.match_end` (None while running).
    pub ended_ms: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct MatchResultView {
    pub match_no: u32,
    pub winner_team: Option<TeamId>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ProposalView {
    /// Event id of the `core.result_proposed`.
    pub event: String,
    pub match_no: Option<u32>,
    pub winner_team: Option<TeamId>,
    pub detail: Value,
}

/// One computed stat value. `slot`/`match_no` None = party level.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct StatView {
    pub stat: String,
    pub subject: String,
    pub slot: Option<SlotId>,
    pub match_no: Option<u32>,
    pub value: f64,
    /// Display unit from the rule (`count`, `ms`, `s`, `m`, `percent`, `ratio`, `points`).
    #[serde(default)]
    pub unit: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AwardView {
    pub award: String,
    pub title: String,
    pub slot: Option<SlotId>,
    pub match_no: Option<u32>,
    /// Player or team ids (ties → several).
    pub subjects: Vec<String>,
    pub value: f64,
    /// Unit of the award's stat.
    #[serde(default)]
    pub unit: Option<String>,
    /// The game's MVP award (rule file `mvp = true`): shown as MVP on the result card.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub mvp: bool,
    /// Round in which the winning value was set (`min`/`max` stats over event values).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub round: Option<u32>,
    /// Best value of the others, for the gap to second (rule `show_gap = true` only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runner_up: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ClipView {
    pub id: String,
    pub rule: String,
    pub title: String,
    pub score: f64,
    /// The event that triggered it.
    pub event: String,
    pub slot: SlotId,
    pub match_no: Option<u32>,
    /// Round of the triggering event.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub round: Option<u32>,
    /// Whose PC recorded it.
    pub player: PlayerId,
    pub start_ms: i64,
    pub end_ms: i64,
    pub status: ClipStatus,
    pub hidden: bool,
    /// The triggering event was voided (replayed round): the clip stays, marked.
    #[serde(default)]
    pub voided: bool,
    /// `/clips/{id}.mp4` once uploaded.
    pub url: Option<String>,
    /// `/clips/{id}.jpg` once the agent sent a thumbnail.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thumb: Option<String>,
    /// Title set by the recording player; replaces `title` everywhere.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caption: Option<String>,
    /// Players who gave it a 👍.
    #[serde(default)]
    pub likes: Vec<PlayerId>,
    /// Order of the clips everywhere: `score` + likes × `party.clip_like_score`.
    #[serde(default)]
    pub rating: f64,
    /// Who is in it: the triggering event's players (actor first, as the connector listed them).
    #[serde(default)]
    pub players: Vec<PlayerId>,
    /// Role of each of `players` in the event (`killer`, `victim`, …), same order.
    #[serde(default)]
    pub roles: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ClipStatus {
    Requested,
    Uploaded,
    Failed,
    /// Deleted by its player on `/me`: the file is gone (also from the export).
    Deleted,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ConnectorView {
    pub id: String,
    pub connected: bool,
    pub last_status_ms: Option<i64>,
    pub status: Option<ConnectorStatus>,
}

/// Body of `POST /api/admin/corrections`: a `core` payload plus the slot it belongs to. The
/// payload's `game` tag may be omitted (`{"type":"void_event",...}`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct CorrectionRequest {
    pub slot: String,
    pub payload: Value,
}

// ---------------------------------------------------------------- setup (config editor)

/// The whole event config as the setup editor (`/admin/setup`) edits it. The controller stores
/// it (its database is the source of truth); `config/event.toml`, the roster file and the rule
/// files only seed it and are offered for import when they change.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SetupDoc {
    pub party: SetupParty,
    pub teams: Vec<SetupTeam>,
    pub players: Vec<SetupPlayer>,
    /// The schedule, in order.
    pub slots: Vec<SetupSlot>,
    /// `[games.<game>]` tables by game.
    pub games: BTreeMap<String, SetupGame>,
    /// Clip, stat and award rules: one TOML text per file.
    pub rules: Vec<SetupRuleFile>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SetupParty {
    pub name: String,
    /// RFC 3339.
    pub start: String,
    pub end: String,
    /// Rating points per 👍 on a clip; `None` = the default (50).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clip_like_score: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SetupTeam {
    pub id: TeamId,
    pub name: String,
    /// `#rrggbb`.
    pub color: String,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, JsonSchema)]
pub struct SetupPlayer {
    pub id: PlayerId,
    pub name: String,
    pub team: TeamId,
    #[serde(default)]
    pub steam64: Option<String>,
    #[serde(default)]
    pub minecraft_uuid: Option<String>,
    #[serde(default)]
    pub tm_login: Option<String>,
    #[serde(default)]
    pub riot_id: Option<String>,
    #[serde(default)]
    pub among_us_name: Option<String>,
    #[serde(default)]
    pub tabg_name: Option<String>,
    #[serde(default)]
    pub chained_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SetupSlot {
    pub id: SlotId,
    pub game: String,
    pub title: String,
    /// Planned start, RFC 3339.
    pub start: Option<String>,
    pub duration_min: u32,
    pub points: u32,
    /// `boN` (N odd), `rounds`, `timed` or `session`.
    pub format: String,
    /// In play order: CS2 map names or `<workshop id>:<name>`, Trackmania campaign positions or
    /// map uids.
    pub maps: Vec<String>,
    /// Connector settings of this slot.
    pub settings: serde_json::Map<String, Value>,
    /// Host PC per team: team id → player id.
    pub hosts: BTreeMap<TeamId, PlayerId>,
}

/// A clip buffer: seconds, or `"auto"` (Trackmania: computed from the maps).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum ClipBufferSetting {
    Seconds(u32),
    Text(String),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SetupGame {
    pub clip_buffer_s: Option<ClipBufferSetting>,
    pub clips_until_slot_end: bool,
    /// Every other key of `[games.<game>]` (connector settings).
    pub extra: serde_json::Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SetupRuleFile {
    /// Relative path like `rules/cs2.toml`.
    pub file: String,
    pub text: String,
}

/// What may change in a slot that has started.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SlotEdit {
    /// Not started: anything, and it can be deleted.
    Any,
    /// Prepare, warm-up, live: title, start, length and points (maps: "Change the game").
    Running,
    /// Ended, in review or done: also points and format (results are recomputed).
    Finished,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SetupSlotState {
    pub slot: SlotId,
    pub status: SlotStatus,
    pub edit: SlotEdit,
    /// Events were logged for this slot (it cannot be deleted).
    pub has_events: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SetupSource {
    /// First start: taken from the config files.
    Seed,
    /// The config files were imported.
    Import,
    /// Saved in the setup editor.
    Ui,
    /// An older version restored.
    Restore,
}

/// One saved version of the config (newest first in [`SetupView::history`]).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SetupVersionView {
    pub id: i64,
    pub created_ms: i64,
    pub source: SetupSource,
    /// What changed against the version before (`party name: A → B`, ...).
    pub summary: Vec<String>,
}

/// `GET /api/admin/setup`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SetupView {
    /// Send it back with a change: a save is refused when the config changed in between (another
    /// admin saved, an account was linked, the files were imported).
    pub base: String,
    pub version: i64,
    /// The config in effect (accounts linked in `/admin` or by players are in the roster).
    pub doc: SetupDoc,
    pub roster_is_example: bool,
    pub slots: Vec<SetupSlotState>,
    /// Games the controller knows.
    pub games: Vec<String>,
    /// Probable mistakes in the current config.
    pub warnings: Vec<String>,
    /// The config files changed since they were last imported (only offered: an import replaces
    /// what was edited here).
    pub files_changed: bool,
    /// Errors of the config files (nothing to import until they are fixed).
    pub file_errors: Vec<String>,
    /// Newest first, at most 50.
    pub history: Vec<SetupVersionView>,
}

/// `PUT /api/admin/setup`: check (`dry_run`) or save the whole config.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SetupSaveRequest {
    pub base: String,
    pub doc: SetupDoc,
    #[serde(default)]
    pub dry_run: bool,
}

/// `POST /api/admin/setup/restore`: make an older version the current one (as a new version).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SetupRestoreRequest {
    pub base: String,
    pub version: i64,
}

/// `POST /api/admin/setup/import`: take the config files as the new version.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SetupImportRequest {
    pub base: String,
}

/// Answer of a check, save, restore or import. `409` when `base` is stale.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SetupResult {
    pub saved: bool,
    /// Why it cannot be saved (nothing was changed).
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
    /// What the save changes / changed.
    pub changes: Vec<String>,
    /// The new state after a save.
    pub view: Option<Box<SetupView>>,
}

/// `GET /api/admin/setup/export`: the current config as files (`./config-pull.sh` writes them
/// back to the repo; the roster goes to `~/.config/lan-party/roster.toml`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SetupExport {
    pub version: i64,
    pub event_toml: String,
    pub roster_toml: String,
    pub rules: Vec<SetupRuleFile>,
}

/// A map to pick in the editor.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct MapOption {
    /// What goes into `SetupSlot.maps`.
    pub id: String,
    pub name: String,
    /// Section in the map picker ("Summer 2026", "Official", "Workshop", "On the server").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    /// Picture URL (`/maps/<game>/<id>`, served by the controller); none: name only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub picture: Option<String>,
}

/// `GET /api/admin/maps?game=`: maps to pick from (CS2 official maps, Trackmania campaign
/// positions). Anything else is typed in and looked up.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct MapCatalog {
    pub game: String,
    pub maps: Vec<MapOption>,
    /// How to enter other maps.
    pub hint: String,
}

/// `GET /api/me/accounts` / `PUT /api/me/accounts` (body: [`IdentityRequest`]): the player's own
/// game accounts and in-game names.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct MyAccounts {
    /// The player's accounts.
    pub accounts: Vec<MyAccount>,
    /// Account kinds the scheduled games use, with the games.
    pub needed: Vec<NeededAccount>,
    /// Accounts seen in a game that belong to nobody yet, of kinds the player has none of
    /// ("Is this you?"; the player's dismissed ones left out).
    pub claimable: Vec<ClaimableAccount>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct MyAccount {
    pub kind: IdentityKind,
    pub value: String,
    /// Display name (Steam name, Minecraft name, name in the game), if known.
    pub name: Option<String>,
    pub source: AccountSource,
    pub at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct NeededAccount {
    pub kind: IdentityKind,
    /// Game ids in schedule order.
    pub games: Vec<String>,
    /// The player has an account of this kind (or the game finds them by their roster name).
    pub ready: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ClaimableAccount {
    pub kind: IdentityKind,
    pub value: String,
    pub name: String,
    /// Game id where it was seen.
    pub game: String,
    pub seen_ms: i64,
}

/// `PUT /api/me/accounts`: add an account by what the player knows: a Steam profile link (or
/// SteamID64), a Minecraft name, a Riot ID, an in-game name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AccountInput {
    pub kind: IdentityKind,
    pub input: String,
}

/// Server → UI messages on `GET /api/ws` (`?token=` admin/remote token optional; none = public).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum UiMessage {
    /// Full state: first message after connect and after every change (debounced ~100 ms).
    State { state: Box<State> },
    /// A newly visible event (for animations / kill feed), in log order.
    Event { event: Box<Event> },
}

/// Root of the UI schema: lists every type the web app uses, so that TypeScript generation
/// (`web`, `npm run gen:types`) emits all of them. Never sent over the wire itself.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct UiTypes {
    pub message: UiMessage,
    pub state: State,
    pub error: ApiError,
    pub login: LoginRequest,
    pub token: TokenResponse,
    pub lifecycle: LifecycleRequest,
    pub confirm: ConfirmRequest,
    pub server_op: ServerOpRequest,
    pub game_op: GameOp,
    pub identity: IdentityRequest,
    pub play_again: PlayAgainRequest,
    pub correction: CorrectionRequest,
    pub screen: ScreenCommand,
    pub me: MeView,
    pub phone_link: PhoneLink,
    pub phone_login: PhoneLoginRequest,
    pub pair_link_view: PairLinkView,
    pub pair_link_choice: PairLinkChoice,
    pub agent_settings: AgentSettings,
    pub roster: RosterResponse,
    pub device: DeviceView,
    pub clip: ClipView,
    pub like: LikeRequest,
    pub caption: CaptionRequest,
    pub event: Event,
    pub setup: SetupView,
    pub setup_save: SetupSaveRequest,
    pub setup_restore: SetupRestoreRequest,
    pub setup_import: SetupImportRequest,
    pub setup_result: SetupResult,
    pub setup_export: SetupExport,
    pub map_catalog: MapCatalog,
    pub map_option: MapOption,
    pub my_accounts: MyAccounts,
    pub account_input: AccountInput,
    pub account_ref: AccountRef,
}

/// JSON Schema of the UI-facing types (committed as `schema/ui.schema.json`).
pub fn ui_schema() -> Value {
    serde_json::to_value(schemars::schema_for!(UiTypes)).unwrap_or(Value::Null)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_json_shape() {
        let c = AgentCommand::Save {
            clip: "c1".into(),
            start_ms: 1,
            end_ms: 2,
            notify: false,
        };
        let v = serde_json::to_value(&c).unwrap();
        assert_eq!(v["type"], "save");
        let back: AgentCommand = serde_json::from_value(v).unwrap();
        assert_eq!(back, c);
    }

    #[test]
    fn ui_schema_is_up_to_date() {
        let path =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../schema/ui.schema.json");
        let mut text = serde_json::to_string_pretty(&ui_schema()).unwrap();
        text.push('\n');
        if std::env::var_os("UPDATE_SCHEMA").is_some_and(|v| v == "1") {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, text).unwrap();
            return;
        }
        let committed = std::fs::read_to_string(&path)
            .unwrap_or_else(|_| panic!("{} missing; run with UPDATE_SCHEMA=1", path.display()));
        let committed: Value = serde_json::from_str(&committed).unwrap();
        assert_eq!(
            committed,
            ui_schema(),
            "schema/ui.schema.json is stale; run `UPDATE_SCHEMA=1 cargo test -p lp-api`"
        );
    }
}

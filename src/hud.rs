//! The desk HUD's view of the resident: one read-only snapshot of session states and quota
//! (`docs/hud-protocol.md`). Pure: time is passed in and nothing here does I/O, so the
//! transports (serial, `GET /v1/hud`) only encode what this module builds.
use crate::{agent::Agent, events::Event, usage::Bucket};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Protocol version carried as `v`.
pub const VERSION: u32 = 1;
/// The most bytes one encoded snapshot may take.
pub const MAX_BYTES: usize = 2048;
/// Seconds without a snapshot or heartbeat after which a device shows its data as stale.
pub const STALE_AFTER_SECS: u64 = 60;
/// Seconds a finished session stays `done` before it reads `idle`.
pub const IDLE_AFTER_SECS: i64 = 600;
/// Sessions kept in memory; the oldest by `since` goes first.
pub const MAX_SESSIONS: usize = 32;
/// Characters of a label.
pub const MAX_LABEL_CHARS: usize = 40;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Working,
    NeedsYou,
    Done,
    Idle,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Session {
    pub id: String,
    pub harness: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub state: State,
    pub since: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Window {
    pub used: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resets: Option<i64>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Quota {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub five_hour: Option<Window>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seven_day: Option<Window>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snapshot {
    pub v: u32,
    pub rev: u64,
    pub now: i64,
    pub stale_after: u64,
    pub sessions: Vec<Session>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub more: usize,
    pub usage: BTreeMap<String, Quota>,
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

impl Snapshot {
    /// The snapshot as one line of JSON.
    pub fn encode(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }
}

/// Which labels a session may carry; both off by default.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Labels {
    pub folder: bool,
    pub session_name: bool,
}

#[derive(Default)]
pub struct Model {
    _labels: Labels,
}

impl Model {
    /// A model with a random per-process salt for session ids.
    pub fn new(labels: Labels) -> Self {
        Self { _labels: labels }
    }

    /// Takes one resident event into the session states.
    pub fn observe(&mut self, _event: &Event, _now: i64) {}

    /// Sets or clears the known name of a session, as `include_session_name` allows.
    pub fn set_name(&mut self, _harness: &str, _session_id: &str, _name: Option<&str>) {}

    /// Sets an agent's quota from its usage bucket; `None` removes it.
    pub fn set_quota(&mut self, _agent: Agent, _bucket: Option<&Bucket>) {}

    /// The snapshot at `now`.
    pub fn snapshot(&mut self, now: i64) -> Snapshot {
        Snapshot {
            v: VERSION,
            rev: 0,
            now,
            stale_after: STALE_AFTER_SECS,
            sessions: Vec::new(),
            more: 0,
            usage: BTreeMap::new(),
        }
    }
}

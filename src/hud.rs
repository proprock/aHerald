//! The desk HUD's view of the resident: one read-only snapshot of session states and quota
//! (`docs/hud-protocol.md`). Pure: time is passed in and nothing here does I/O, so the
//! transports (serial, `GET /v1/hud`) only encode what this module builds.
use crate::{
    agent::Agent,
    config::UsageDisplay,
    events::{Event, Kind, Source},
    usage::Window as UsageWindow,
    usage_service::View,
};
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
/// Characters of a session name or folder.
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
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    pub state: State,
    pub since: i64,
    /// A `needs_you` session whose card was closed in aHerald (AH-355): the device does not take
    /// its screen over for it. Absent when false.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub dismissed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Window {
    pub used: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resets: Option<i64>,
}

/// What the tray's usage line of one agent says (`View::compact`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Quota {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub five_hour: Option<Window>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seven_day: Option<Window>,
    /// `loading`, `unavailable` or `disabled`; absent while the quota is current.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    /// An account without windows that is billed instead, as the tray's spend line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spend: Option<Spend>,
}

/// `Claude enterprise: spend 0.74 / 100.00 USD (0.74%)` in the tray.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Spend {
    /// `spend`, or `extra` for extra usage.
    pub kind: String,
    pub plan: String,
    pub used: String,
    pub limit: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub currency: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub percent: Option<f64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Snapshot {
    pub v: u32,
    pub rev: u64,
    pub now: i64,
    pub stale_after: u64,
    pub sessions: Vec<Session>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub more: usize,
    pub usage: BTreeMap<String, Quota>,
    /// Whether the tray shows quota as `remain`ing or `used`; `used` above is always the used part.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage_display: Option<String>,
    /// The host's offset from UTC in minutes at `now` (daylight saving included), for a device
    /// clock (AH-344). A relay puts its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub utc_offset: Option<i32>,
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

/// Harness keys a snapshot names; any other external harness reads `other`.
const HARNESSES: [&str; 6] = ["claude", "codex", "opencode", "pi", "goose", "crush"];

struct Tracked {
    harness: &'static str,
    session_id: String,
    folder: Option<String>,
    name: Option<String>,
    /// Whether the session was offered for a name lookup.
    offered: bool,
    /// Its wait card was closed in aHerald (AH-355); cleared when the session moves on or waits
    /// again.
    dismissed: bool,
    /// `Done` here may read `Idle` in a snapshot, by age.
    state: State,
    since: i64,
}

pub struct Model {
    labels: Labels,
    salt: u64,
    sessions: Vec<Tracked>,
    quota: BTreeMap<&'static str, Quota>,
    display: UsageDisplay,
    rev: u64,
    last: Option<String>,
    utc_offset: Option<i32>,
}

impl Model {
    /// A model with a random per-process salt for session ids.
    pub fn new(labels: Labels) -> Self {
        use std::hash::{BuildHasher, Hasher};
        let salt = std::collections::hash_map::RandomState::new()
            .build_hasher()
            .finish();
        Self {
            labels,
            salt,
            sessions: Vec::new(),
            quota: BTreeMap::new(),
            display: UsageDisplay::default(),
            rev: 0,
            last: None,
            utc_offset: None,
        }
    }

    /// Takes one resident event into the session states. Internal sources, events without a
    /// session and warnings change nothing.
    pub fn observe(&mut self, event: &Event, now: i64) {
        let Some(harness) = harness(&event.source) else {
            return;
        };
        let Some(session_id) = event.session_id.as_deref() else {
            return;
        };
        let at = self
            .sessions
            .iter()
            .position(|s| s.harness == harness && s.session_id == session_id);
        if event.ended {
            if let Some(at) = at {
                self.sessions.remove(at);
            }
            return;
        }
        let state = if event.activity {
            State::Working
        } else {
            match event.kind {
                Kind::PermissionRequired | Kind::InputRequired => State::NeedsYou,
                Kind::TurnComplete | Kind::Error | Kind::Interrupted => State::Done,
                Kind::ContextWarning | Kind::IdleWarning => return,
            }
        };
        let at = match at {
            Some(at) => at,
            None => {
                if self.sessions.len() >= MAX_SESSIONS
                    && let Some(oldest) =
                        (0..self.sessions.len()).min_by_key(|&i| self.sessions[i].since)
                {
                    self.sessions.remove(oldest);
                }
                self.sessions.push(Tracked {
                    harness,
                    session_id: session_id.to_owned(),
                    folder: None,
                    name: None,
                    offered: false,
                    dismissed: false,
                    state,
                    since: now,
                });
                self.sessions.len() - 1
            }
        };
        let session = &mut self.sessions[at];
        if let Some(folder) = &event.folder {
            session.folder = Some(clean(folder));
        }
        // A new wait is a new card; any other state ends the wait.
        session.dismissed = false;
        if session.state != state {
            session.state = state;
            session.since = now;
        }
    }

    /// Marks a waiting session's card as closed in aHerald (AH-355); returns whether it changed.
    pub fn dismiss(&mut self, source: &Source, session_id: &str) -> bool {
        let Some(harness) = harness(source) else {
            return false;
        };
        match self
            .sessions
            .iter_mut()
            .find(|s| s.harness == harness && s.session_id == session_id)
        {
            Some(session) if session.state == State::NeedsYou && !session.dismissed => {
                session.dismissed = true;
                true
            }
            _ => false,
        }
    }

    /// Sets or clears the known name of a session, as `include_session_name` allows; returns
    /// whether it changed.
    pub fn set_name(&mut self, harness: &str, session_id: &str, name: Option<&str>) -> bool {
        let Some(session) = self
            .sessions
            .iter_mut()
            .find(|s| s.harness == harness && s.session_id == session_id)
        else {
            return false;
        };
        let name = name.map(clean).filter(|n| !n.is_empty());
        if session.name == name {
            return false;
        }
        session.name = name;
        true
    }

    /// The sessions whose name was not looked up yet, as `(harness, session id)`, each once;
    /// nothing without the `session_name` label.
    pub fn pending_names(&mut self) -> Vec<(&'static str, String)> {
        if !self.labels.session_name {
            return Vec::new();
        }
        self.sessions
            .iter_mut()
            .filter_map(|s| {
                (!std::mem::replace(&mut s.offered, true))
                    .then(|| (s.harness, s.session_id.clone()))
            })
            .collect()
    }

    /// Sets an agent's quota from what its usage service says, as the tray's line does: the
    /// primary window as the five-hour one, the secondary as the seven-day one. `None` removes it.
    pub fn set_usage(&mut self, agent: Agent, view: Option<&View>) {
        let Some(view) = view else {
            self.quota.remove(agent.key());
            return;
        };
        let bucket = view.bucket();
        let status = view.status();
        let spend =
            bucket
                .and_then(crate::usage_service::spend_only)
                .map(|(kind, plan, allowance)| {
                    let amount = |value: &Option<String>| clean(value.as_deref().unwrap_or("—"));
                    Spend {
                        kind: kind.to_owned(),
                        plan: clean(&plan),
                        used: amount(&allowance.used),
                        limit: amount(&allowance.limit),
                        currency: allowance
                            .currency
                            .as_deref()
                            .map(clean)
                            .filter(|c| !c.is_empty()),
                        // Two decimals at most, as the tray shows it, so noise does not move `rev`.
                        percent: allowance
                            .percent
                            .filter(|p| p.is_finite())
                            .map(|p| (p * 100.0).round() / 100.0),
                    }
                });
        self.quota.insert(
            agent.key(),
            Quota {
                five_hour: bucket.and_then(|b| b.primary.as_ref()).and_then(window),
                seven_day: bucket.and_then(|b| b.secondary.as_ref()).and_then(window),
                status: (status != "current").then(|| status.to_owned()),
                spend,
            },
        );
    }

    /// How the tray shows quota, `[codex.usage] display`.
    pub fn set_usage_display(&mut self, display: UsageDisplay) {
        self.display = display;
    }

    /// Takes the host's current offset from UTC, in minutes.
    pub fn set_utc_offset(&mut self, offset: Option<i32>) {
        self.utc_offset = offset;
    }

    /// The snapshot at `now`. Its revision moves only when something but `now` changed.
    pub fn snapshot(&mut self, now: i64) -> Snapshot {
        let mut sessions: Vec<Session> = self
            .sessions
            .iter()
            .map(|t| {
                let (state, since) = if t.state == State::Done && now - t.since >= IDLE_AFTER_SECS {
                    (State::Idle, t.since + IDLE_AFTER_SECS)
                } else {
                    (t.state, t.since)
                };
                Session {
                    id: self.hash(t),
                    harness: t.harness.to_owned(),
                    name: t.name.clone().filter(|_| self.labels.session_name),
                    folder: t.folder.clone().filter(|_| self.labels.folder),
                    state,
                    since,
                    dismissed: t.dismissed && state == State::NeedsYou,
                }
            })
            .collect();
        sessions.sort_by(|a, b| {
            urgency(a.state)
                .cmp(&urgency(b.state))
                .then(b.since.cmp(&a.since))
        });
        let mut snapshot = Snapshot {
            v: VERSION,
            rev: self.rev,
            now,
            stale_after: STALE_AFTER_SECS,
            sessions,
            more: 0,
            usage: self
                .quota
                .iter()
                .map(|(k, q)| ((*k).to_owned(), q.clone()))
                .collect(),
            usage_display: Some(
                match self.display {
                    UsageDisplay::Remain => "remain",
                    UsageDisplay::Used => "used",
                }
                .to_owned(),
            ),
            utc_offset: self.utc_offset,
        };
        // Leave room for the largest revision and time a snapshot can carry.
        while snapshot.encode().len() + 40 > MAX_BYTES && snapshot.sessions.pop().is_some() {
            snapshot.more += 1;
        }
        let content = Snapshot {
            rev: 0,
            now: 0,
            ..snapshot.clone()
        }
        .encode();
        if self.last.as_deref() != Some(content.as_str()) {
            self.rev += 1;
            self.last = Some(content);
        }
        snapshot.rev = self.rev;
        snapshot
    }

    fn hash(&self, t: &Tracked) -> String {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        self.salt.hash(&mut hasher);
        t.harness.hash(&mut hasher);
        t.session_id.hash(&mut hasher);
        format!("{:08x}", hasher.finish() as u32)
    }
}

fn harness(source: &Source) -> Option<&'static str> {
    match source {
        Source::ClaudeHook => Some("claude"),
        Source::CodexHook => Some("codex"),
        Source::External(key) => Some(
            HARNESSES
                .iter()
                .find(|h| **h == key.as_str())
                .copied()
                .unwrap_or("other"),
        ),
        Source::Usage | Source::App | Source::Demo => None,
    }
}

fn urgency(state: State) -> u8 {
    match state {
        State::NeedsYou => 0,
        State::Working => 1,
        State::Done => 2,
        State::Idle => 3,
    }
}

fn window(w: &UsageWindow) -> Option<Window> {
    let used = w.used_percent?;
    used.is_finite().then(|| Window {
        used: used.round().clamp(0.0, 100.0) as u8,
        resets: w.resets_at,
    })
}

/// Drawable text, as session names are cleaned elsewhere, cut to [`MAX_LABEL_CHARS`].
fn clean(text: &str) -> String {
    crate::session_source::clean(text)
        .unwrap_or_default()
        .chars()
        .take(MAX_LABEL_CHARS)
        .collect()
}

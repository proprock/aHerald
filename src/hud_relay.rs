//! Relay mode (`[hud] upstream`): this aHerald polls another's `GET /v1/hud` and shows that
//! snapshot as its own, numbering `rev` itself (`docs/hud-protocol.md`, "Relay").
use crate::hud::Snapshot;
use std::time::Duration;

/// Why a poll brought nothing new. None of them names the token.
#[derive(Debug, PartialEq, Eq)]
pub enum PollError {
    Unreachable,
    Unauthorized,
    Status(u16),
    Invalid,
    TooLarge,
}

/// The last snapshot from the upstream, renumbered; pure, with time passed in.
#[derive(Default)]
pub struct Relay {}

impl Relay {
    pub fn new() -> Self {
        Self::default()
    }

    /// The upstream's own `rev` last seen, for `?rev=`; 0 before the first snapshot.
    pub fn upstream_rev(&self) -> u64 {
        0
    }

    /// Takes a `200` reply body received at `now`.
    pub fn accept(&mut self, _body: &[u8], _now: i64) -> Result<(), PollError> {
        Err(PollError::Invalid)
    }

    /// Takes a `204` reply at `now`: the last snapshot is still current.
    pub fn unchanged(&mut self, _now: i64) {}

    /// The snapshot to show at `now`, or `None` before the first one and once the upstream has
    /// not confirmed it for `stale_after` seconds.
    pub fn snapshot(&self, _now: i64) -> Option<Snapshot> {
        None
    }
}

/// The upstream's address and token.
pub struct Upstream {}

impl Upstream {
    /// `url` is `http(s)://HOST:PORT`; the error names neither the token nor the url.
    pub fn new(_url: &str, _token: String) -> Result<Self, String> {
        Err("not implemented".into())
    }
}

/// One poll of the upstream into `relay`, bounded by `timeout`.
pub fn poll(
    _upstream: &Upstream,
    _relay: &mut Relay,
    _now: i64,
    _timeout: Duration,
) -> Result<(), PollError> {
    Err(PollError::Unreachable)
}

//! Relay mode (`[hud] upstream`): this aHerald polls another's `GET /v1/hud` and shows that
//! snapshot as its own, numbering `rev` itself (`docs/hud-protocol.md`, "Relay").
use crate::{
    http_common::Wiped,
    hud::{MAX_BYTES, Snapshot, VERSION},
};
use std::time::Duration;

/// How often the upstream is asked.
pub const POLL_INTERVAL: Duration = Duration::from_secs(10);
/// How long one poll may take.
pub const POLL_TIMEOUT: Duration = Duration::from_secs(5);

/// Why a poll brought nothing new. None of them names the token.
#[derive(Debug, PartialEq, Eq)]
pub enum PollError {
    Unreachable,
    Unauthorized,
    Status(u16),
    Invalid,
    TooLarge,
}

impl PollError {
    /// The text of a card for a problem the user must fix; `None` for an upstream that is only
    /// unreachable, which the device shows as stale.
    pub fn notice(&self) -> Option<String> {
        Some(match self {
            Self::Unreachable => return None,
            Self::Unauthorized => "HUD relay: the upstream refused the token; set the variable named by \
                 [hud] upstream_token to AHERALD_HUD_TOKEN from aherald --remote-info on that computer"
                .into(),
            Self::Status(status) => format!("HUD relay: the upstream answered HTTP {status}"),
            Self::Invalid | Self::TooLarge => {
                "HUD relay: the upstream's reply is not a HUD snapshot; check [hud] upstream".into()
            }
        })
    }
}

/// The last snapshot from the upstream, renumbered; pure, with time passed in.
#[derive(Clone, Default)]
pub struct Relay {
    rev: u64,
    upstream_rev: u64,
    /// The last snapshot without `rev` and `now`, to tell a change.
    key: Option<String>,
    /// The last snapshot and the local time it arrived.
    last: Option<(Snapshot, i64)>,
    fresh_until: i64,
    utc_offset: Option<i32>,
}

impl Relay {
    pub fn new() -> Self {
        Self::default()
    }

    /// The upstream's own `rev` last seen, for `?rev=`; 0 before the first snapshot.
    pub fn upstream_rev(&self) -> u64 {
        self.upstream_rev
    }

    /// Takes a `200` reply body received at `now`.
    pub fn accept(&mut self, body: &[u8], now: i64) -> Result<(), PollError> {
        if body.len() > MAX_BYTES {
            return Err(PollError::TooLarge);
        }
        let snapshot: Snapshot = serde_json::from_slice(body).map_err(|_| PollError::Invalid)?;
        if snapshot.v != VERSION {
            return Err(PollError::Invalid);
        }
        let key = Snapshot {
            rev: 0,
            now: 0,
            ..snapshot.clone()
        }
        .encode();
        if self.key.as_deref() != Some(key.as_str()) {
            self.rev += 1;
            self.key = Some(key);
        }
        self.upstream_rev = snapshot.rev;
        self.fresh_until = now.saturating_add_unsigned(snapshot.stale_after);
        self.last = Some((snapshot, now));
        Ok(())
    }

    /// Takes this host's offset from UTC in minutes, which replaces the upstream's: the device
    /// stands at this desk.
    pub fn set_utc_offset(&mut self, offset: Option<i32>) {
        if offset != self.utc_offset && self.last.is_some() {
            self.rev += 1;
        }
        self.utc_offset = offset;
    }

    /// Takes a `204` reply at `now`: the last snapshot is still current.
    pub fn unchanged(&mut self, now: i64) {
        if let Some((snapshot, _)) = &self.last {
            self.fresh_until = now.saturating_add_unsigned(snapshot.stale_after);
        }
    }

    /// The snapshot to show at `now`, or `None` before the first one and once the upstream has
    /// not confirmed it for `stale_after` seconds.
    pub fn snapshot(&self, now: i64) -> Option<Snapshot> {
        let (snapshot, received) = self.last.as_ref()?;
        if now >= self.fresh_until {
            return None;
        }
        Some(Snapshot {
            rev: self.rev,
            // The upstream's clock, moved on by the time passed here: `since` and `resets` are
            // counted against it.
            now: snapshot
                .now
                .saturating_add(now.saturating_sub(*received).max(0)),
            utc_offset: self.utc_offset,
            ..snapshot.clone()
        })
    }
}

/// The upstream's address and token.
pub struct Upstream {
    secure: bool,
    host: String,
    port: u16,
    /// `Authorization: Bearer <token>`.
    header: Wiped<String>,
}

const ADDRESS: &str = "invalid configuration: hud.upstream must be http://HOST:PORT of the other aHerald's [remote] listener";

/// Checks `[hud] upstream` without a token.
pub fn check_url(url: &str) -> Result<(), String> {
    let target = crate::webhook::parse_url(url).map_err(|_| ADDRESS.to_owned())?;
    let explicit_port = url
        .trim_end_matches('/')
        .rsplit_once(':')
        .is_some_and(|(_, port)| port.parse::<u16>().is_ok());
    if target.path != "/" || !explicit_port {
        return Err(ADDRESS.into());
    }
    Ok(())
}

impl Upstream {
    /// `url` is `http(s)://HOST:PORT`; the error names neither the token nor the url.
    pub fn new(url: &str, token: String) -> Result<Self, String> {
        let token = Wiped(token);
        check_url(url)?;
        let target = crate::webhook::parse_url(url).map_err(|_| ADDRESS.to_owned())?;
        Ok(Self {
            secure: target.secure,
            host: target.host.clone(),
            port: target.port,
            header: Wiped(format!("Authorization: Bearer {}\r\n", token.0.trim())),
        })
    }
}

/// One poll of the upstream into `relay`, bounded by `timeout` and by the snapshot's size.
pub fn poll(
    upstream: &Upstream,
    relay: &mut Relay,
    now: i64,
    timeout: Duration,
) -> Result<(), PollError> {
    let path = format!("/v1/hud?rev={}", relay.upstream_rev());
    let response = crate::https::get_at(
        upstream.secure,
        &upstream.host,
        upstream.port,
        &path,
        &upstream.header.0,
        timeout,
    )
    .map_err(|error| match error {
        crate::https::HttpError::TooLarge => PollError::TooLarge,
        crate::https::HttpError::Network => PollError::Unreachable,
    })?;
    match response.status {
        200 => relay.accept(&response.body, now),
        204 => {
            relay.unchanged(now);
            Ok(())
        }
        401 => Err(PollError::Unauthorized),
        status => Err(PollError::Status(status)),
    }
}

//! `aherald --hud-provision`: gives a HUD device on the serial cable the Wi-Fi network, the address
//! to poll and the HUD token (`docs/hud-protocol.md`, "Provisioning"). The password is typed by the
//! user, held in a zeroing buffer, and never appears in an error, a log or the terminal.
use crate::{
    http_common::Wiped,
    hud_link::{Incoming, Lines, frame, parse_line},
    serial::{Port, Ready, Waker},
};
use std::time::{Duration, Instant};

/// How long the device has to answer.
pub const ANSWER_TIMEOUT: Duration = Duration::from_secs(15);

/// What the device is given.
pub struct Provision {
    ssid: String,
    psk: Wiped<String>,
    url: String,
    token: String,
}

/// How the device answered.
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Provisioned,
    Refused,
    NoAnswer,
}

impl Provision {
    /// Checks the values; the message names the field, never a value.
    pub fn new(ssid: &str, psk: String, url: &str, token: &str) -> Result<Self, String> {
        let psk = Wiped(psk);
        if ssid.is_empty() || ssid.len() > 32 || ssid.chars().any(char::is_control) {
            return Err("the Wi-Fi name must be 1 to 32 bytes without control characters".into());
        }
        let length = psk.0.chars().count();
        if !(psk.0.is_empty() || (8..=63).contains(&length)) || psk.0.chars().any(char::is_control)
        {
            return Err(
                "the Wi-Fi password must be empty (open network) or 8 to 63 characters".into(),
            );
        }
        check_url(url)?;
        if token.len() != 64 || !token.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err("the HUD token must be 64 hexadecimal characters".into());
        }
        Ok(Self {
            ssid: ssid.to_owned(),
            psk,
            url: url.to_owned(),
            token: token.to_owned(),
        })
    }

    /// The provisioning frame, in a zeroing buffer.
    pub fn frame(&self) -> Wiped<String> {
        let json = Wiped(
            serde_json::json!({"provision": {
                "ssid": self.ssid, "psk": self.psk.0, "url": self.url, "token": self.token
            }})
            .to_string(),
        );
        Wiped(frame(&json.0))
    }
}

/// The address a device polls: `http://` and an IP address or name with a port, not loopback.
fn check_url(url: &str) -> Result<(), String> {
    const WHAT: &str =
        "the address must be http://HOST:PORT of this computer on the device's network";
    let rest = url.strip_prefix("http://").ok_or(WHAT)?;
    let rest = rest.strip_suffix('/').unwrap_or(rest);
    let (host, port) = rest.rsplit_once(':').ok_or(WHAT)?;
    let loopback = host == "localhost"
        || host
            .trim_matches(['[', ']'])
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback());
    if host.is_empty()
        || loopback
        || host.contains(['/', '@', '?', '#'])
        || port.parse::<u16>().map_or(true, |p| p == 0)
    {
        return Err(WHAT.into());
    }
    Ok(())
}

/// Opens `port`, sends the provisioning frame and waits for the device's answer.
pub fn run(port: &str, provision: &Provision, timeout: Duration) -> Result<Outcome, String> {
    let answer = exchange(
        port,
        provision.frame().0.as_bytes(),
        timeout,
        |incoming| match incoming {
            Incoming::Provisioned { ok } => Some(ok),
            _ => None,
        },
    )?;
    Ok(match answer {
        Some(true) => Outcome::Provisioned,
        Some(false) => Outcome::Refused,
        None => Outcome::NoAnswer,
    })
}

/// Opens `port` exclusively, writes `request` and waits up to `timeout` for the first line `pick`
/// takes; `None` when none came. Shared by the cable-only records (provisioning, AH-356's networks).
pub fn exchange<T>(
    port: &str,
    request: &[u8],
    timeout: Duration,
    mut pick: impl FnMut(Incoming) -> Option<T>,
) -> Result<Option<T>, String> {
    let mut device = Port::open(port).map_err(|error| {
        if error.kind() == std::io::ErrorKind::ResourceBusy
            || error.raw_os_error() == Some(BUSY)
        {
            format!(
                "the serial port {port} is in use; if aHerald holds it, stop it first with aherald --quit"
            )
        } else {
            format!("cannot open the serial port {port} ({error})")
        }
    })?;
    let waker = Waker::new().map_err(|e| format!("cannot wait on the serial port ({e})"))?;
    device
        .write_all(request, Duration::from_secs(1))
        .map_err(|e| format!("cannot write to the serial port {port} ({e})"))?;
    let deadline = Instant::now() + timeout;
    let mut lines = Lines::default();
    let mut buffer = [0u8; 512];
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Ok(None);
        }
        if device
            .wait(&waker, left)
            .map_err(|e| format!("cannot read the serial port {port} ({e})"))?
            != Ready::Readable
        {
            continue;
        }
        let n = device
            .read(&mut buffer)
            .map_err(|e| format!("cannot read the serial port {port} ({e})"))?;
        for line in lines.push(&buffer[..n]) {
            if let Some(answer) = parse_line(&line).and_then(&mut pick) {
                return Ok(Some(answer));
            }
        }
    }
}

/// The OS code for a port another process holds: EBUSY, or ERROR_ACCESS_DENIED on Windows.
#[cfg(unix)]
const BUSY: i32 = libc::EBUSY;
#[cfg(windows)]
const BUSY: i32 = 5;

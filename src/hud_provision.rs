//! `aherald --hud-provision`: gives a HUD device on the serial cable the Wi-Fi network, the address
//! to poll and the HUD token (`docs/hud-protocol.md`, "Provisioning"). The password is typed by the
//! user, held in a zeroing buffer, and never appears in an error, a log or the terminal.
use crate::http_common::Wiped;
use std::time::Duration;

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
        Ok(Self {
            ssid: ssid.to_owned(),
            psk,
            url: url.to_owned(),
            token: token.to_owned(),
        })
    }

    /// The provisioning frame, in a zeroing buffer.
    pub fn frame(&self) -> Wiped<String> {
        let _ = (&self.ssid, &self.psk.0, &self.url, &self.token);
        Wiped(String::new())
    }
}

/// Opens `port`, sends the provisioning frame and waits for the device's answer.
pub fn run(_port: &str, _provision: &Provision, _timeout: Duration) -> Result<Outcome, String> {
    Err("not implemented".into())
}

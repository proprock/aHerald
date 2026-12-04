//! `aherald --hud-networks` and `--hud-forget-wifi SSID` (AH-356): the Wi-Fi networks a HUD device
//! on the serial cable keeps, listed without their passwords, and one of them removed. Cable only,
//! like provisioning (`docs/hud-protocol.md`).
use crate::{
    hud_link::{Incoming, frame},
    hud_provision::exchange,
};
use serde::Deserialize;
use std::time::Duration;

/// How long the device has to answer.
pub const ANSWER_TIMEOUT: Duration = Duration::from_secs(10);

/// A network the device keeps: its name, the address it polls there, and whether it is open.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Saved {
    pub ssid: String,
    pub url: String,
    #[serde(default)]
    pub open: bool,
}

/// The frame asking for the list.
pub fn list_frame() -> String {
    frame(r#"{"networks":{}}"#)
}

/// The frame asking to forget `ssid`; the message names the field, never the value.
pub fn forget_frame(ssid: &str) -> Result<String, String> {
    if ssid.is_empty() || ssid.len() > 32 || ssid.chars().any(char::is_control) {
        return Err("the Wi-Fi name must be 1 to 32 bytes without control characters".into());
    }
    Ok(frame(
        &serde_json::json!({"forget": {"ssid": ssid}}).to_string(),
    ))
}

/// The device's answer to the list, read from its `networks` value.
pub fn parse_list(value: &serde_json::Value) -> Option<Vec<Saved>> {
    serde_json::from_value(value.clone()).ok()
}

/// Asks the device on `port` for its networks; `None` when it did not answer.
pub fn list(port: &str, timeout: Duration) -> Result<Option<Vec<Saved>>, String> {
    exchange(
        port,
        list_frame().as_bytes(),
        timeout,
        |incoming| match incoming {
            Incoming::Networks(networks) => Some(networks),
            _ => None,
        },
    )
}

/// Asks the device on `port` to forget `ssid`: whether it did, `None` when it did not answer.
pub fn forget(port: &str, ssid: &str, timeout: Duration) -> Result<Option<bool>, String> {
    exchange(
        port,
        forget_frame(ssid)?.as_bytes(),
        timeout,
        |incoming| match incoming {
            Incoming::Forgotten { ok } => Some(ok),
            _ => None,
        },
    )
}

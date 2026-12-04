//! `aherald --hud-networks` and `--hud-forget-wifi SSID` (AH-356): the Wi-Fi networks a HUD device
//! on the serial cable keeps, listed without their passwords, and one of them removed.
use serde::Deserialize;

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
    String::new()
}

/// The frame asking to forget `ssid`; the message names the field, never the value.
pub fn forget_frame(_ssid: &str) -> Result<String, String> {
    Err(String::new())
}

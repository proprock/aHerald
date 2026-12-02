//! The HUD's line framing on a serial link (`docs/hud-protocol.md`, "USB serial"): each message
//! is `AHUD1 <crc32> <json>\n`. Pure, so both ends can be tested without a port.
use crate::hud::Snapshot;

/// The prefix of every frame; a line without it is the device's log.
pub const PREFIX: &str = "AHUD1 ";
/// The longest line kept while reading; a longer one is dropped whole.
pub const MAX_LINE: usize = 4096;

/// What a device may send.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Incoming {
    Hello,
    Provisioned { ok: bool },
}

/// IEEE 802.3 CRC-32, as `zlib.crc32`.
pub fn crc32(_bytes: &[u8]) -> u32 {
    0
}

/// One frame around a JSON text.
pub fn frame(json: &str) -> String {
    json.to_owned()
}

/// The frame of a snapshot.
pub fn snapshot_frame(snapshot: &Snapshot) -> String {
    frame(&snapshot.encode())
}

/// The heartbeat frame at host time `now`.
pub fn heartbeat_frame(now: i64) -> String {
    frame(&format!("{{\"hb\":{now}}}"))
}

/// The message a device line carries, or `None` for a log line, a torn frame or a wrong CRC.
pub fn parse_line(_line: &[u8]) -> Option<Incoming> {
    None
}

/// Collects bytes into lines, keeping at most [`MAX_LINE`] bytes of one.
#[derive(Default)]
pub struct Lines {
    _buffer: Vec<u8>,
}

impl Lines {
    /// Adds bytes and returns the complete lines they finished, without their line ends.
    pub fn push(&mut self, _bytes: &[u8]) -> Vec<Vec<u8>> {
        Vec::new()
    }
}

//! The HUD's line framing on a serial link (`docs/hud-protocol.md`, "USB serial"): each message
//! is `AHUD1 <crc32> <json>\n`. Pure, so both ends can be tested without a port.
use crate::hud::Snapshot;

/// The prefix of every frame; a line without it is the device's log.
pub const PREFIX: &str = "AHUD1 ";
/// The longest line kept while reading; a longer one is dropped whole.
pub const MAX_LINE: usize = 4096;

/// What a device may send.
#[derive(Clone, Debug, PartialEq)]
pub enum Incoming {
    /// Its `caps` name screenshots (`shot`, AH-347), showing a page (`show`, AH-348) and
    /// diagnostics (`diag`, AH-367).
    Hello {
        shot: bool,
        show: bool,
        diag: bool,
        log: bool,
    },
    Provisioned {
        ok: bool,
    },
    /// A reply to a screenshot request.
    Shot(crate::hud_shot::Reply),
    /// The answer to a request to show a page.
    Shown(crate::hud_show::Shown),
    /// A part of the answer to a request for diagnostics (AH-367).
    Diag(crate::hud_diag::Part),
    /// The saved Wi-Fi networks (AH-356), never with a password.
    Networks(Vec<crate::hud_networks::Saved>),
    /// The answer to a request to forget a network (AH-356).
    Forgotten {
        ok: bool,
    },
}

/// IEEE 802.3 CRC-32, as `zlib.crc32`.
pub fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = if crc & 1 == 1 {
                (crc >> 1) ^ 0xedb8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

/// One frame around a JSON text.
pub fn frame(json: &str) -> String {
    format!("{PREFIX}{:08x} {json}\n", crc32(json.as_bytes()))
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
pub fn parse_line(line: &[u8]) -> Option<Incoming> {
    let rest = line.strip_prefix(PREFIX.as_bytes())?;
    let (crc, json) = (rest.get(..8)?, rest.get(8..)?.strip_prefix(b" ")?);
    let crc = u32::from_str_radix(std::str::from_utf8(crc).ok()?, 16).ok()?;
    if crc != crc32(json) {
        return None;
    }
    let value: serde_json::Value = serde_json::from_slice(json).ok()?;
    let object = value.as_object()?;
    if let Some(hello) = object.get("hello").filter(|h| h.is_object()) {
        let caps = hello.get("caps").and_then(serde_json::Value::as_array);
        let cap = |name: &str| caps.is_some_and(|caps| caps.iter().any(|cap| cap == name));
        return Some(Incoming::Hello {
            shot: cap("shot"),
            show: cap("show"),
            diag: cap("diag"),
            log: cap("log"),
        });
    }
    if let Some(shown) = object.get("shown") {
        return crate::hud_show::parse_shown(shown).map(Incoming::Shown);
    }
    // The debug log's pages come as parts like the diagnostics' (AH-367).
    if let Some(diag) = object.get("diag").or_else(|| object.get("log")) {
        return crate::hud_diag::parse_part(diag).map(Incoming::Diag);
    }
    if let Some(shot) = object.get("shot") {
        return crate::hud_shot::parse_reply(shot).map(Incoming::Shot);
    }
    if let Some(networks) = object.get("networks").filter(|n| n.is_array()) {
        return crate::hud_networks::parse_list(networks).map(Incoming::Networks);
    }
    if let Some(ok) = object.get("forgotten").and_then(serde_json::Value::as_bool) {
        return Some(Incoming::Forgotten { ok });
    }
    let ok = object.get("provisioned")?.as_bool()?;
    Some(Incoming::Provisioned { ok })
}

/// Collects bytes into lines, keeping at most [`MAX_LINE`] bytes of one.
#[derive(Default)]
pub struct Lines {
    buffer: Vec<u8>,
    /// The line being read grew past [`MAX_LINE`]: skip to its end.
    overlong: bool,
}

impl Lines {
    /// Adds bytes and returns the complete lines they finished, without their line ends.
    pub fn push(&mut self, bytes: &[u8]) -> Vec<Vec<u8>> {
        let mut done = Vec::new();
        for &byte in bytes {
            if byte == b'\n' {
                let mut line = std::mem::take(&mut self.buffer);
                if line.last() == Some(&b'\r') {
                    line.pop();
                }
                if !std::mem::take(&mut self.overlong) {
                    done.push(line);
                }
            } else if !self.overlong {
                if self.buffer.len() >= MAX_LINE {
                    self.buffer.clear();
                    self.overlong = true;
                } else {
                    self.buffer.push(byte);
                }
            }
        }
        done
    }
}

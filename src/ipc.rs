//! Bounded, versioned local wire frames. No command or arbitrary payload execution.
use serde::{Deserialize, Serialize, de::DeserializeOwned};
/// Large enough for the raw answers `--raw-output` carries (at most `usage_service::RAW_LIMIT`
/// bytes of text, which JSON escaping can make several times longer).
pub const MAX_FRAME: usize = 256 * 1024;
// Activity-only events must not become completion cards in an older resident that
// ignores the new activity field. Mismatched hook/resident builds fail closed.
const VERSION: u16 = 2;
pub fn encode<T: Serialize>(value: &T) -> Result<Vec<u8>, String> {
    let bytes = serde_json::to_vec(value).map_err(|_| "cannot encode IPC message")?;
    if bytes.is_empty() || bytes.len() > MAX_FRAME {
        return Err("IPC message exceeds limit".into());
    }
    let mut out = Vec::with_capacity(bytes.len() + 6);
    out.extend(VERSION.to_le_bytes());
    out.extend((bytes.len() as u32).to_le_bytes());
    out.extend(bytes);
    Ok(out)
}
pub fn frame_length(header: &[u8]) -> Result<usize, String> {
    if header.len() != 6 || u16::from_le_bytes([header[0], header[1]]) != VERSION {
        return Err("incompatible IPC version".into());
    }
    let length = u32::from_le_bytes([header[2], header[3], header[4], header[5]]) as usize;
    if length == 0 || length > MAX_FRAME {
        return Err("invalid IPC length".into());
    }
    Ok(length)
}
pub fn decode<T: DeserializeOwned>(frame: &[u8]) -> Result<T, String> {
    let header = frame.get(..6).ok_or("truncated IPC header")?;
    let length = frame_length(header)?;
    if frame.len() != length + 6 {
        return Err("invalid IPC frame length".into());
    }
    serde_json::from_slice(&frame[6..]).map_err(|_| "invalid IPC message".into())
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    Event {
        event: crate::events::Event,
    },
    Status,
    Quit,
    /// Session name and quota from Claude Code's statusLine (see `statusline`), with the payload
    /// itself for `--raw-output statusline`.
    StatusLine {
        report: crate::statusline::Report,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        raw: Option<String>,
    },
    /// The last unparsed answer of a source, for `aherald --raw-output`.
    RawOutput {
        source: RawSource,
    },
    /// `aherald --hud-screenshot` (AH-347): without `id` starts a screenshot of the HUD on the
    /// serial cable, with it asks how that one stands. Answered at once; never waits for the device.
    HudShot {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<u32>,
    },
    /// `aherald --hud-show` (AH-348): with `show` asks the HUD on the serial cable to show a page,
    /// with `id` asks how that request stands. Answered at once.
    HudShow {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        show: Option<crate::hud_show::Show>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<u32>,
    },
    /// `aherald --hud-diag` (AH-367): without `id` asks the HUD on the serial cable for its
    /// diagnostics, with it asks how that request stands. Answered at once.
    HudDiag {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<u32>,
        /// With it, the debug log from this event on instead of the diagnostics.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from: Option<u64>,
    },
    CodexContext {
        report: crate::codex_context::Report,
    },
    /// A completed Codex model request with no context report (a subagent's, or one without a
    /// token count): activity of its session. An older resident rejects it and loses nothing.
    CodexProgress {
        session_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        turn_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent_id: Option<String>,
    },
}
/// What `--raw-output` can return.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RawSource {
    CodexUsage,
    ClaudeUsage,
    ClaudeStatusLine,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "result", rename_all = "snake_case", deny_unknown_fields)]
pub enum Response {
    Accepted,
    Status {
        pid: u32,
        queued: usize,
        paused: bool,
        sounds: bool,
        visuals: bool,
    },
    Bye,
    Rejected,
    /// `found` is false when there is nothing to show; `note` then says why. Otherwise it
    /// describes where `body` came from (`HTTP 200`), and `age_secs` is how old it is.
    RawOutput {
        found: bool,
        note: String,
        age_secs: u64,
        body: String,
    },
    HudShot {
        shot: crate::hud_shot::ShotReply,
    },
    HudShow {
        show: crate::hud_show::ShowReply,
    },
    HudDiag {
        diag: crate::hud_diag::DiagReply,
    },
}
#[cfg(windows)]
#[path = "windows/pipe.rs"]
pub mod pipe;
#[cfg(unix)]
#[path = "unix/pipe.rs"]
pub mod pipe;

//! Showing a page on the HUD over USB (`docs/hud-protocol.md`, "Show a page (USB only)"; AH-348):
//! the request the command line checks and the device's answer. Pure, so it is tested without a
//! port.
use crate::{hud_link::frame, hud_shot::Failure};
use serde::{Deserialize, Serialize};
use std::time::Duration;

/// The pages a device shows, by their protocol names.
pub const PAGES: [&str; 8] = [
    "home",
    "dashboard",
    "agent",
    "quota",
    "sessions",
    "clock",
    "weather",
    "settings",
];
/// The highest view the command line asks for; the device shows its last one for anything above.
pub const MAX_VIEW: u8 = 15;
/// How long the device may take to show the page and answer.
pub const ANSWER_WAIT: Duration = Duration::from_secs(10);
/// How often the command line asks the resident whether the answer is there.
pub const POLL: Duration = Duration::from_millis(150);

/// How the page is laid out: held one way, or turned by the accelerometer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Layout {
    Landscape,
    Portrait,
    Auto,
}

impl Layout {
    fn name(self) -> &'static str {
        match self {
            Self::Landscape => "landscape",
            Self::Portrait => "portrait",
            Self::Auto => "auto",
        }
    }
}

/// What to show; a field left out stays as it is.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Show {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orientation: Option<Layout>,
}

impl Show {
    /// The request from the command line's words: `page` is a page name or `current`, `view` a
    /// number from 0 and `orientation` `landscape`, `portrait` or `auto`. The error names the bad
    /// value.
    pub fn new(page: &str, view: Option<&str>, orientation: Option<&str>) -> Result<Self, String> {
        let _ = (page, view, orientation);
        Err("not yet".into())
    }

    /// Whether a request that came over IPC (untrusted input) holds only known values.
    pub fn valid(&self) -> bool {
        self.page
            .as_deref()
            .is_none_or(|page| PAGES.contains(&page))
            && self.view.is_none_or(|view| view <= MAX_VIEW)
    }

    /// The host's request frame.
    pub fn request_frame(&self, id: u32) -> String {
        let _ = (id, frame(""));
        String::new()
    }
}

/// What the device shows after a request.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Shown {
    pub id: u32,
    pub page: String,
    pub view: u32,
    pub orientation: String,
    /// The accelerometer decides the orientation.
    pub auto: bool,
}

impl Shown {
    /// One line for the command line.
    pub fn describe(&self) -> String {
        String::new()
    }
}

/// The answer in a device's `shown` record, or `None` when it is not a valid one.
pub fn parse_shown(value: &serde_json::Value) -> Option<Shown> {
    let _ = value;
    None
}

/// Where a request stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Progress {
    Pending,
    Done(Shown),
    Failed(Failure),
}

/// The resident's answer to the command line, over IPC.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub enum ShowReply {
    /// The request is on its way; ask again with `id`.
    Started {
        id: u32,
    },
    Pending,
    Done {
        shown: Shown,
    },
    Failed {
        failure: Failure,
    },
}

impl ShowReply {
    pub fn from_progress(progress: Progress) -> Self {
        match progress {
            Progress::Pending => Self::Pending,
            Progress::Done(shown) => Self::Done { shown },
            Progress::Failed(failure) => Self::Failed { failure },
        }
    }
}

/// The command line's side: starts the request through `ask` (`None` starts it, `Some(id)` asks
/// about it), asks again every [`POLL`] through `pause`, and returns what the device shows or why
/// it does not. `ask` fails only when the resident cannot be reached.
pub fn take(
    mut ask: impl FnMut(Option<u32>) -> Result<ShowReply, String>,
    mut pause: impl FnMut(Duration),
) -> Result<Shown, String> {
    let _ = (ask(None), pause(POLL));
    Err("not yet".into())
}

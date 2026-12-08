//! The HUD's diagnostics over USB (`docs/hud-protocol.md`, "Diagnostics (USB only)"; AH-367): the
//! request, the device's answer in parts, and how the parts become one JSON document. Pure, so it is
//! tested without a port.
use crate::{hud_link::frame, hud_shot::Failure};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::{collections::BTreeMap, time::Duration};

/// How long the device may take to answer with all its parts.
pub const ANSWER_WAIT: Duration = Duration::from_secs(15);
/// How often the command line asks the resident whether the answer is there.
pub const POLL: Duration = Duration::from_millis(150);
/// The most parts one answer may have.
pub const MAX_PARTS: u32 = 32;
/// The longest text value the device may send.
pub const MAX_TEXT: usize = 64;
/// The most items in one array of a part.
pub const MAX_ITEMS: usize = 400;

/// The host's request frame.
pub fn request_frame(_id: u32) -> String {
    String::new()
}

/// One part of the device's answer.
#[derive(Clone, Debug, PartialEq)]
pub struct Part {
    pub id: u32,
    pub part: u32,
    pub of: u32,
    /// Its sections, `id`, `part` and `of` left out.
    pub body: Map<String, Value>,
}

/// The part in a device's `diag` record, or `None` when it is not a valid one.
pub fn parse_part(_value: &Value) -> Option<Part> {
    None
}

/// Puts the parts of one answer together.
#[derive(Clone, Debug)]
pub struct Collect {
    id: u32,
    of: Option<u32>,
    parts: BTreeMap<u32, Map<String, Value>>,
}

impl Collect {
    pub fn new(id: u32) -> Self {
        Self {
            id,
            of: None,
            parts: BTreeMap::new(),
        }
    }

    pub fn id(&self) -> u32 {
        self.id
    }

    /// Takes a part; returns the whole answer once every part is in, or why it cannot be put
    /// together. A part of another answer, or one already taken, changes nothing.
    pub fn take(&mut self, _part: Part) -> Option<Result<Value, Failure>> {
        let _ = (&self.of, &self.parts);
        None
    }
}

/// Where a request stands.
#[derive(Clone, Debug, PartialEq)]
pub enum Progress {
    Pending,
    Done(Value),
    Failed(Failure),
}

/// The resident's answer to the command line, over IPC.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub enum DiagReply {
    /// The request is on its way; ask again with `id`.
    Started {
        id: u32,
    },
    Pending,
    Done {
        diag: Value,
    },
    Failed {
        failure: Failure,
    },
}

impl DiagReply {
    pub fn from_progress(progress: Progress) -> Self {
        match progress {
            Progress::Pending => Self::Pending,
            Progress::Done(diag) => Self::Done { diag },
            Progress::Failed(failure) => Self::Failed { failure },
        }
    }
}

/// The command line's side: starts the request through `ask` (`None` starts it, `Some(id)` asks
/// about it), asks again every [`POLL`] through `pause`, and returns the device's answer or why
/// there is none. `ask` fails only when the resident cannot be reached.
pub fn take(
    _ask: impl FnMut(Option<u32>) -> Result<DiagReply, String>,
    _pause: impl FnMut(Duration),
) -> Result<Value, String> {
    Err("not yet".into())
}

/// One line for the command line: how many power records and problems the answer holds.
pub fn summary(_diag: &Value) -> String {
    String::new()
}

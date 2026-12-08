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
/// The sections that are objects; the others are arrays or single values.
pub const OBJECTS: [&str; 3] = ["system", "battery", "link"];
/// The longest text value the device may send.
pub const MAX_TEXT: usize = 64;
/// The most items in one array of a part.
pub const MAX_ITEMS: usize = 400;

/// The host's request frame.
pub fn request_frame(id: u32) -> String {
    frame(&format!("{{\"diag\":{{\"id\":{id}}}}}"))
}

/// The request for the debug log from event `from` on.
pub fn log_request_frame(id: u32, from: u64) -> String {
    frame(&format!("{{\"log\":{{\"id\":{id},\"from\":{from}}}}}"))
}

/// The most pages one `--hud-log` reads.
pub const MAX_PAGES: usize = 64;

/// One page of the debug log: its events, the oldest the device keeps, the one after the last sent,
/// and whether more follow.
#[derive(Clone, Debug, PartialEq)]
pub struct LogPage {
    pub events: Vec<Value>,
    pub first: u64,
    pub next: u64,
    pub more: bool,
}

/// The page an answer to a log request holds, or `None` when it is not one.
pub fn log_page(answer: &Value) -> Option<LogPage> {
    let events = answer.get("events")?.as_array()?;
    // Each event is [sequence, Unix seconds, milliseconds since its boot, boot, text].
    let event = |e: &Value| {
        e.as_array()
            .is_some_and(|f| f.len() == 5 && f[..4].iter().all(Value::is_u64) && f[4].is_string())
    };
    if !events.iter().all(event) {
        return None;
    }
    Some(LogPage {
        events: events.clone(),
        first: answer.get("first")?.as_u64()?,
        next: answer.get("next")?.as_u64()?,
        more: answer.get("more")?.as_bool()?,
    })
}

/// The events as JSON Lines.
pub fn log_text(events: &[Value]) -> String {
    events.iter().map(|event| format!("{event}\n")).collect()
}

/// The command line's side of `--hud-log`: asks page after page from `since` through `ask`
/// (`None` with the first event starts a request, `Some(id)` asks about it) and returns the events
/// and the number to go on from next time.
pub fn take_log(
    mut ask: impl FnMut(Option<u32>, u64) -> Result<DiagReply, String>,
    mut pause: impl FnMut(Duration),
    since: u64,
) -> Result<(Vec<Value>, u64), String> {
    let mut events = Vec::new();
    let mut from = since;
    for _ in 0..MAX_PAGES {
        let answer = take(|id| ask(id, from), &mut pause)?;
        let page = log_page(&answer).ok_or(Failure::Damaged.message())?;
        events.extend(page.events);
        // A page that does not move on would be asked for again and again.
        let moved = page.next > from;
        if moved {
            from = page.next;
        }
        if !page.more || !moved {
            break;
        }
    }
    Ok((events, from))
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
pub fn parse_part(value: &Value) -> Option<Part> {
    let object = value.as_object()?;
    let number = |key: &str| u32::try_from(object.get(key)?.as_u64()?).ok();
    let id = number("id").filter(|id| *id > 0)?;
    let of = number("of").filter(|of| (1..=MAX_PARTS).contains(of))?;
    let part = number("part").filter(|part| *part < of)?;
    let mut body = Map::new();
    for (key, section) in object {
        if matches!(key.as_str(), "id" | "part" | "of") {
            continue;
        }
        // The protocol's named sections are objects; any other is a value or an array.
        let object_wanted = OBJECTS.contains(&key.as_str());
        if !plain_key(key) || object_wanted != section.is_object() || !plain(section, 0) {
            return None;
        }
        body.insert(key.clone(), section.clone());
    }
    Some(Part { id, part, of, body })
}

/// A section's name, and the names inside it: a short lowercase word.
fn plain_key(key: &str) -> bool {
    (1..=24).contains(&key.len())
        && key
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// A value the device may send: numbers, true or false, null, short printable ASCII text, and
/// arrays and objects of them, no more than three levels below a section.
fn plain(value: &Value, depth: usize) -> bool {
    match value {
        Value::Null | Value::Bool(_) | Value::Number(_) => true,
        Value::String(text) => {
            text.len() <= MAX_TEXT && text.bytes().all(|b| (0x20..0x7f).contains(&b))
        }
        Value::Array(items) => {
            depth < 3 && items.len() <= MAX_ITEMS && items.iter().all(|v| plain(v, depth + 1))
        }
        Value::Object(fields) => {
            depth < 3
                && fields.len() <= MAX_ITEMS
                && fields
                    .iter()
                    .all(|(key, v)| plain_key(key) && plain(v, depth + 1))
        }
    }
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
    pub fn take(&mut self, part: Part) -> Option<Result<Value, Failure>> {
        if part.id != self.id || self.parts.contains_key(&part.part) {
            return None;
        }
        if *self.of.get_or_insert(part.of) != part.of {
            return Some(Err(Failure::Damaged));
        }
        self.parts.insert(part.part, part.body);
        if self.parts.len() < part.of as usize {
            return None;
        }
        let mut whole = Map::new();
        for body in self.parts.values() {
            for (key, section) in body {
                match (whole.get_mut(key), section) {
                    (None, _) => {
                        whole.insert(key.clone(), section.clone());
                    }
                    (Some(Value::Array(joined)), Value::Array(more)) => {
                        joined.extend(more.iter().cloned())
                    }
                    _ => return Some(Err(Failure::Damaged)),
                }
            }
        }
        Some(Ok(Value::Object(whole)))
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
    mut ask: impl FnMut(Option<u32>) -> Result<DiagReply, String>,
    mut pause: impl FnMut(Duration),
) -> Result<Value, String> {
    let unexpected = || "unexpected answer from the resident".to_owned();
    let id = match ask(None)? {
        DiagReply::Started { id } => id,
        DiagReply::Failed { failure } => return Err(failure.message().into()),
        _ => return Err(unexpected()),
    };
    let polls = (ANSWER_WAIT + Duration::from_secs(3)).as_millis() / POLL.as_millis();
    for _ in 0..polls {
        pause(POLL);
        match ask(Some(id))? {
            DiagReply::Pending => {}
            DiagReply::Done { diag } => return Ok(diag),
            DiagReply::Failed { failure } => return Err(failure.message().into()),
            DiagReply::Started { .. } => return Err(unexpected()),
        }
    }
    Err(Failure::Timeout.message().into())
}

/// The answer as the file `--hud-diag` writes: indented JSON ending with a line break.
pub fn to_text(diag: &Value) -> String {
    let mut text = serde_json::to_string_pretty(diag).unwrap_or_else(|_| "{}".into());
    text.push('\n');
    text
}

/// Writes `text` to `path` at once or not at all.
pub fn save_text(text: &str, path: &std::path::Path) -> Result<(), String> {
    crate::atomic_file::write(path, text.as_bytes(), false)
        .map_err(|e| format!("cannot write {}: {e}", path.display()))
}

/// Writes the answer to `path` at once or not at all.
pub fn save(diag: &Value, path: &std::path::Path) -> Result<(), String> {
    crate::atomic_file::write(path, to_text(diag).as_bytes(), false)
        .map_err(|e| format!("cannot write {}: {e}", path.display()))
}

/// One line for the command line: how many power records and problems the answer holds.
pub fn summary(diag: &Value) -> String {
    let count = |key: &str| diag.get(key).and_then(Value::as_array).map_or(0, Vec::len);
    let (power, problems) = (count("power"), count("problems"));
    let plural = |n: usize| if n == 1 { "" } else { "s" };
    format!(
        "{power} power record{}, {problems} problem{}",
        plural(power),
        plural(problems)
    )
}

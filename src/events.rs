use serde::{Deserialize, Serialize};
use std::{io::Read, sync::mpsc, time::Duration};
pub const MAX_INPUT: usize = 65_536;
pub const INPUT_TIMEOUT: Duration = Duration::from_millis(250);
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    TurnComplete,
    PermissionRequired,
    InputRequired,
    Error,
    Interrupted,
    ContextWarning,
    IdleWarning,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Priority {
    High,
    Medium,
    Low,
}
impl Kind {
    pub const ALL: [Self; 7] = [
        Self::TurnComplete,
        Self::PermissionRequired,
        Self::InputRequired,
        Self::Error,
        Self::Interrupted,
        Self::ContextWarning,
        Self::IdleWarning,
    ];
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.name() == name)
    }
    pub fn priority(self) -> Priority {
        match self {
            Self::Error | Self::ContextWarning | Self::IdleWarning => Priority::Medium,
            Self::Interrupted => Priority::Low,
            _ => Priority::High,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::TurnComplete => "turn_complete",
            Self::PermissionRequired => "permission_required",
            Self::InputRequired => "input_required",
            Self::Error => "error",
            Self::Interrupted => "interrupted",
            Self::ContextWarning => "context_warning",
            Self::IdleWarning => "idle_warning",
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    /// Internal, user-requested usage card; never accepted over hook/IPC JSON.
    #[serde(skip)]
    Usage,
    /// aHerald itself, for a problem the user can fix (a refused sound, a missing monitor).
    /// Belongs to no agent; never accepted over hook/IPC JSON.
    #[serde(skip)]
    App,
    CodexHook,
    ClaudeHook,
    /// Any other harness, named by its key (`--notify <key>`); see [`is_harness_key`].
    External(String),
    Demo,
}
impl Source {
    /// The agent that produced a hook event; `None` for internal/demo sources and for
    /// external harnesses, which have no Codex/Claude-specific services.
    pub fn agent(&self) -> Option<crate::agent::Agent> {
        match self {
            Self::CodexHook => Some(crate::agent::Agent::Codex),
            Self::ClaudeHook => Some(crate::agent::Agent::Claude),
            Self::Usage | Self::App | Self::Demo | Self::External(_) => None,
        }
    }
    /// The key that names the source in configuration and in the queue's identity.
    pub fn agent_key(&self) -> &str {
        match self {
            Self::Usage => "usage",
            Self::App => "aherald",
            Self::Demo => "demo",
            Self::External(key) => key,
            Self::CodexHook => "codex",
            Self::ClaudeHook => "claude",
        }
    }
    pub fn label(&self) -> &str {
        match self {
            Self::Usage => "Codex",
            Self::App => "aHerald",
            Self::Demo => "aHerald demo",
            Self::External(key) => harness_label(key),
            Self::CodexHook => "Codex",
            Self::ClaudeHook => "Claude",
        }
    }
    /// Whether this source's waits are one per session and its turn end is told by session
    /// (Claude hooks and every external harness carry no turn id).
    pub fn waits_are_per_session(&self) -> bool {
        match self {
            Self::External(_) => true,
            other => other.agent().is_some_and(|a| a.waits_are_per_session()),
        }
    }
    /// Whether the source's own lifecycle evidence says that `event` ended its session's turn.
    pub fn ends_turn(&self, event: &Event) -> bool {
        match self {
            Self::External(_) => {
                event.ended
                    || matches!(
                        event.kind,
                        Kind::TurnComplete | Kind::Error | Kind::Interrupted
                    )
            }
            other => other.agent().is_some_and(|a| a.ends_turn(event)),
        }
    }
}
/// Display name of a harness: the one its bridge gives it, Crush (no bridge file; set up by hand),
/// or any other key as it is.
fn harness_label(key: &str) -> &str {
    match crate::bridge_setup::Bridge::from_name(key) {
        Some(bridge) => bridge.label(),
        None if key == "crush" => "Crush",
        None => key,
    }
}
/// Keys that other parts of aHerald already use: the two hook-based agents, internal card
/// sources and the reserved words of the `[pets]` tables.
const RESERVED_KEYS: [&str; 7] = [
    "codex",
    "claude",
    "demo",
    "usage",
    "aherald",
    "default",
    "animations",
];
/// A harness key names a card source in configuration: 1..=32 lowercase ASCII letters,
/// digits, `-` or `_`, and none of the [`RESERVED_KEYS`].
pub fn is_harness_key(key: &str) -> bool {
    (1..=32).contains(&key.len())
        && key
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '-' | '_'))
        && !RESERVED_KEYS.contains(&key)
}
/// A key that may own a pet: a built-in agent or a valid external harness name.
pub fn is_pet_owner(key: &str) -> bool {
    matches!(key, "codex" | "claude") || is_harness_key(key)
}
impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Self::TurnComplete => "Turn complete",
            Self::PermissionRequired => "Permission required",
            Self::InputRequired => "Input required",
            Self::Error => "Agent error",
            Self::Interrupted => "Turn interrupted",
            Self::ContextWarning => "Context threshold exceeded",
            Self::IdleWarning => "Session idle reminder",
        }
    }
}
/// Unknown fields are ignored so a resident left running from an older build still accepts
/// events from a newer hook (the request wrapper stays strict).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Event {
    pub kind: Kind,
    pub source: Source,
    pub session_id: Option<String>,
    pub turn_id: Option<String>,
    pub request_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    /// The tool call of `PreToolUse`/`PostToolUse`/`PostToolUseFailure` activity; `None` for
    /// every other event.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_use_id: Option<String>,
    /// Whether tool activity is the call's start (`PreToolUse`) or finish (`PostToolUse`);
    /// `None` for every other event. An older resident ignores it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_phase: Option<ToolPhase>,
    /// Terminal window that hosts the session, recorded by supported hook processes.
    /// Untrusted: re-checked against an executable allowlist before it is activated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window: Option<u64>,
    /// Terminal device of the hook's session (macOS), the evidence that a tab is the session's.
    /// Untrusted: only compared with the selected tab's device, never opened.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tty: Option<String>,
    /// The whole session ended (`SessionEnd`): evidence only, never shown or sounded.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ended: bool,
    /// Lifecycle evidence only: user submission or resumed tool activity, never a card.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub activity: bool,
    /// Last component of the session's working directory, for the card heading. Display
    /// only: never logged, and the full path is not kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    /// Notice text for `Source::App`, or the measured context/idle warning label.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// The session's custom title from Claude's hook (`session_title`, set with `--name`,
    /// `/rename` or a rename in Claude Desktop), cleaned for display. Untrusted: the resident
    /// cleans it again before keeping it. An older resident ignores it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_name: Option<String>,
}
/// The step of a tool call that tool activity reports.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ToolPhase {
    Start,
    Finish,
}
const MAX_FOLDER_CHARS: usize = 40;
const MAX_NOTICE_CHARS: usize = 80;
/// The folder name of a hook's `cwd`: its last component, safe to draw. `None` for roots,
/// drives, share names, empty paths and names that are empty once control and
/// bidirectional-override characters are removed.
pub fn folder_name(cwd: &str) -> Option<String> {
    let trimmed = cwd.trim_end_matches(['/', '\\']);
    let (parent, name) = match trimmed.rfind(['/', '\\']) {
        Some(at) => (&trimmed[..at], &trimmed[at + 1..]),
        None => ("", trimmed),
    };
    // `C:` is a drive; `\\server\share` and `\\server` have no project folder.
    let is_drive = name.len() == 2 && name.ends_with(':');
    let is_share =
        parent == r"\" || (parent.starts_with(r"\\") && !parent[2..].contains(['/', '\\']));
    if is_drive || is_share || name == "." || name == ".." {
        return None;
    }
    let text: String = name
        .chars()
        .filter(|c| !matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let text: String = text.chars().take(MAX_FOLDER_CHARS).collect();
    (!text.is_empty()).then_some(text)
}
impl Event {
    pub fn is_terminal_evidence(&self) -> bool {
        if self.activity {
            return false;
        }
        let turn_ended = self.ended || self.source.ends_turn(self);
        turn_ended && self.session_id.is_some() && self.validate().is_ok()
    }
    pub fn demo(name: &str) -> Result<Self, String> {
        let kind: Kind = serde_json::from_value(serde_json::Value::String(name.into()))
            .map_err(|_| "unknown event")?;
        Ok(Self {
            kind,
            source: Source::Demo,
            session_id: None,
            turn_id: None,
            request_id: None,
            agent_id: None,
            tool_use_id: None,
            tool_phase: None,
            window: None,
            tty: None,
            ended: false,
            activity: false,
            folder: None,
            message: None,
            session_name: None,
        })
    }

    /// An aHerald notice: an error card that belongs to no agent. `message` is cut to one short
    /// line with control characters removed.
    pub fn notice(message: &str) -> Self {
        let line: String = message
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect();
        let line = line.split_whitespace().collect::<Vec<_>>().join(" ");
        Self {
            kind: Kind::Error,
            source: Source::App,
            session_id: None,
            turn_id: None,
            request_id: None,
            agent_id: None,
            tool_use_id: None,
            tool_phase: None,
            window: None,
            tty: None,
            ended: false,
            activity: false,
            folder: None,
            message: Some(line.chars().take(MAX_NOTICE_CHARS).collect()),
            session_name: None,
        }
    }

    /// The big line of the card: the kind, except that an aHerald notice is not an agent error.
    pub fn title(&self) -> &str {
        match (&self.source, self.kind) {
            (Source::App, _) => "aHerald notice",
            (_, Kind::ContextWarning | Kind::IdleWarning) => {
                self.message.as_deref().unwrap_or_else(|| self.kind.label())
            }
            (_, kind) => kind.label(),
        }
    }
    pub fn validate(&self) -> Result<(), String> {
        if self.window == Some(0) {
            return Err("invalid event window".into());
        }
        if self.tool_phase.is_some() && !self.activity {
            return Err("invalid event tool phase".into());
        }
        if let Source::External(key) = &self.source
            && !is_harness_key(key)
        {
            return Err("invalid event harness".into());
        }
        if let Some(tty) = &self.tty
            && !is_terminal_device(tty)
        {
            return Err("invalid event terminal".into());
        }
        for id in [
            &self.session_id,
            &self.turn_id,
            &self.request_id,
            &self.agent_id,
            &self.tool_use_id,
        ]
        .into_iter()
        .flatten()
        {
            if !is_identity(id) {
                return Err("invalid event identity".into());
            }
        }
        Ok(())
    }
}

/// A session, turn, request, agent or tool-call id a hook may carry: 1..=256 bytes, no
/// control characters.
pub fn is_identity(id: &str) -> bool {
    !id.is_empty() && id.len() <= 256 && !id.chars().any(char::is_control)
}

/// The tool call id of `PreToolUse`/`PostToolUse` (and Claude's `PostToolUseFailure`); no other
/// event keeps one.
pub(crate) fn tool_use_id(event_name: &str, id: Option<String>) -> Option<String> {
    tool_phase(event_name).and(id)
}

/// The tool call step of `PreToolUse`/`PostToolUse`/`PostToolUseFailure`; no other event has
/// one. A failed call has finished too.
pub(crate) fn tool_phase(event_name: &str) -> Option<ToolPhase> {
    match event_name {
        "PreToolUse" => Some(ToolPhase::Start),
        "PostToolUse" | "PostToolUseFailure" => Some(ToolPhase::Finish),
        _ => None,
    }
}

/// `/dev/` followed by a plain device name: no traversal, control characters or long names.
pub fn is_terminal_device(path: &str) -> bool {
    path.strip_prefix("/dev/").is_some_and(|name| {
        !name.is_empty()
            && name.len() <= 32
            && !name.split('/').any(|part| part.is_empty() || part == "..")
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '-' | '_' | '.'))
    })
}

/// The event of `aherald --notify <harness> --kind <kind>`. The harness or its bridge states
/// the kind itself; stdin may carry a JSON object of which only `session_id` and the folder
/// (`cwd`, or Goose's `working_dir`) are read. Anything else, or input that is missing,
/// oversized or not an object, leaves the event without a session or folder: a notice is better
/// than none, and nothing from the payload is kept.
pub fn external_event(
    harness: &str,
    kind: Kind,
    activity: bool,
    ended: bool,
    stdin: &[u8],
) -> Event {
    #[derive(Deserialize)]
    struct Fields {
        session_id: Option<serde_json::Value>,
        cwd: Option<serde_json::Value>,
        working_dir: Option<serde_json::Value>,
    }
    let fields = (stdin.len() <= MAX_INPUT)
        .then(|| serde_json::from_slice::<Fields>(stdin).ok())
        .flatten();
    let session_id = fields
        .as_ref()
        .and_then(|f| f.session_id.as_ref()?.as_str())
        .filter(|id| is_identity(id))
        .map(str::to_owned);
    let folder = fields.and_then(|f| hook_folder(f.cwd.or(f.working_dir)));
    Event {
        kind,
        source: Source::External(harness.to_owned()),
        session_id,
        turn_id: None,
        request_id: None,
        agent_id: None,
        tool_use_id: None,
        tool_phase: None,
        window: None,
        tty: None,
        ended,
        activity,
        folder,
        message: None,
        session_name: None,
    }
}
pub fn parse_hook(bytes: &[u8]) -> Result<Option<Event>, String> {
    if bytes.len() > MAX_INPUT {
        return Err("hook input exceeds 64 KiB".into());
    }
    #[derive(Deserialize)]
    struct Hook {
        hook_event_name: String,
        session_id: Option<String>,
        turn_id: Option<String>,
        agent_id: Option<String>,
        tool_use_id: Option<String>,
        cwd: Option<serde_json::Value>,
    }
    let hook: Hook = serde_json::from_slice(bytes).map_err(|_| "invalid hook JSON")?;
    let activity = matches!(
        hook.hook_event_name.as_str(),
        "UserPromptSubmit" | "PreToolUse" | "PostToolUse"
    );
    let ended = hook.hook_event_name == "SessionEnd" && hook.session_id.is_some();
    let kind = match hook.hook_event_name.as_str() {
        "Stop" => Kind::TurnComplete,
        "SessionEnd" if ended => Kind::TurnComplete,
        _ if activity && hook.session_id.is_some() => Kind::TurnComplete,
        "PermissionRequest" => Kind::PermissionRequired,
        "Interrupt" => Kind::Interrupted,
        _ => return Ok(None),
    };
    let event = Event {
        kind,
        source: Source::CodexHook,
        tool_use_id: tool_use_id(&hook.hook_event_name, hook.tool_use_id),
        tool_phase: tool_phase(&hook.hook_event_name),
        session_id: hook.session_id,
        turn_id: hook.turn_id,
        request_id: None,
        agent_id: hook.agent_id,
        window: None,
        tty: None,
        ended,
        activity,
        folder: hook_folder(hook.cwd),
        message: None,
        session_name: None,
    };
    event.validate()?;
    Ok(Some(event))
}

/// The folder for a hook's `cwd`; a missing or non-string value costs only the folder.
pub(crate) fn hook_folder(cwd: Option<serde_json::Value>) -> Option<String> {
    match cwd? {
        serde_json::Value::String(path) => folder_name(&path),
        _ => None,
    }
}

pub fn read_bounded(
    reader: impl Read + Send + 'static,
    timeout: Duration,
) -> Result<Vec<u8>, String> {
    let (tx, rx) = mpsc::sync_channel(1);
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let result = reader
            .take(MAX_INPUT as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| "cannot read hook input".to_owned())
            .and_then(|_| {
                if bytes.len() > MAX_INPUT {
                    Err("hook input exceeds 64 KiB".into())
                } else {
                    Ok(bytes)
                }
            });
        let _ = tx.send(result);
    });
    rx.recv_timeout(timeout)
        .map_err(|_| "hook input deadline exceeded".to_owned())?
}

/// Fixed log word for why a hook input was refused (`read_bounded` and `parse_hook` errors).
pub fn hook_error_code(error: &str) -> &'static str {
    match error {
        "hook input exceeds 64 KiB" => "too_large",
        "hook input deadline exceeded" => "timeout",
        "invalid hook JSON" => "invalid",
        _ => "unreadable",
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_harness_is_drawn_by_the_name_its_bridge_gives_it() {
        for bridge in crate::bridge_setup::Bridge::ALL {
            assert_eq!(harness_label(bridge.key()), bridge.label());
        }
        // Crush has no bridge file (it is set up by hand) but its events arrive by name.
        assert_eq!(harness_label("crush"), "Crush");
        assert_eq!(harness_label("unknown-harness"), "unknown-harness");
    }

    use super::*;

    #[test]
    fn a_terminal_device_must_be_a_short_dev_path_without_control_characters() {
        let mut event = Event::demo("turn_complete").unwrap();
        assert_eq!(event.tty, None);
        assert!(!serde_json::to_string(&event).unwrap().contains("tty"));
        for good in ["/dev/ttys003", "/dev/pts/12"] {
            event.tty = Some(good.into());
            assert!(event.validate().is_ok(), "{good}");
            let json = serde_json::to_string(&event).unwrap();
            assert_eq!(serde_json::from_str::<Event>(&json).unwrap(), event);
        }
        for bad in [
            "",
            "ttys003",
            "/tmp/ttys003",
            "/dev/ttys003\n",
            "/dev/../etc/passwd",
            &format!("/dev/{}", "t".repeat(64)),
        ] {
            event.tty = Some(bad.into());
            assert!(event.validate().is_err(), "{bad:?}");
        }
    }
    #[test]
    fn normalize_ignores_sensitive_and_unknown_fields() {
        let event = parse_hook(br#"{"hook_event_name":"PermissionRequest","session_id":"s","turn_id":"t","tool_input":{"command":"SECRET"},"future":true}"#).unwrap().unwrap();
        assert_eq!(event.kind, Kind::PermissionRequired);
        assert_eq!(event.kind.priority(), Priority::High);
        assert_eq!(event.session_id.as_deref(), Some("s"));
        assert_eq!(event.turn_id.as_deref(), Some("t"));
        assert_eq!(event.request_id, None);
        assert!(!serde_json::to_string(&event).unwrap().contains("SECRET"));
    }
    #[test]
    fn optional_identity_and_event_mapping() {
        for (name, kind) in [
            ("Stop", Kind::TurnComplete),
            ("Interrupt", Kind::Interrupted),
        ] {
            let event = parse_hook(format!(r#"{{"hook_event_name":"{name}"}}"#).as_bytes())
                .unwrap()
                .unwrap();
            assert_eq!(event.kind, kind);
            assert_eq!(event.session_id, None);
        }
        assert_eq!(Kind::Error.priority(), Priority::Medium);
        assert_eq!(Kind::Interrupted.priority(), Priority::Low);
        assert!(
            parse_hook(br#"{"hook_event_name":"PostToolUse"}"#)
                .unwrap()
                .is_none()
        );
    }
    fn claude(json: &str) -> Option<Event> {
        crate::agent::Agent::Claude
            .parse_hook(json.as_bytes())
            .unwrap()
    }
    #[test]
    fn claude_notification_types_map_to_event_kinds() {
        for (ty, kind) in [
            ("permission_prompt", Some(Kind::PermissionRequired)),
            // A reminder about a finished turn; `Stop` already produced its card.
            ("idle_prompt", None),
            ("elicitation_dialog", Some(Kind::InputRequired)),
            ("agent_needs_input", Some(Kind::InputRequired)),
            ("auth_success", None),
            ("future_type", None),
        ] {
            let event = claude(&format!(
                r#"{{"hook_event_name":"Notification","session_id":"s","notification_type":"{ty}","message":"SECRET"}}"#
            ));
            assert_eq!(event.as_ref().map(|e| e.kind), kind, "{ty}");
            if let Some(event) = event {
                assert_eq!(event.source, Source::ClaudeHook);
                assert_eq!(event.session_id.as_deref(), Some("s"));
                assert!(!serde_json::to_string(&event).unwrap().contains("SECRET"));
            }
        }
    }
    #[test]
    fn claude_stop_failure_and_permission_request_events() {
        for (json, kind) in [
            (
                r#"{"hook_event_name":"Stop","session_id":"s"}"#,
                Kind::TurnComplete,
            ),
            (
                r#"{"hook_event_name":"StopFailure","session_id":"s","error":"rate_limit"}"#,
                Kind::Error,
            ),
            (
                r#"{"hook_event_name":"PermissionRequest","session_id":"s","tool_name":"Bash","tool_input":{"command":"SECRET"}}"#,
                Kind::PermissionRequired,
            ),
        ] {
            let event = claude(json).unwrap();
            assert_eq!(event.kind, kind);
            assert_eq!(event.source, Source::ClaudeHook);
            assert!(!serde_json::to_string(&event).unwrap().contains("SECRET"));
        }
        assert!(claude(r#"{"hook_event_name":"PostToolUse"}"#).is_none());
        assert!(
            crate::agent::Agent::Claude.parse_hook(b"{").is_err(),
            "malformed JSON is an error"
        );
    }
    #[test]
    fn an_external_event_takes_only_the_session_and_the_folder_from_stdin() {
        let input = br#"{"session_id":"s-1","cwd":"/home/me/project","prompt":"SECRET","tool_input":{"command":"SECRET"},"last_assistant_message":"SECRET"}"#;
        let event = external_event("crush", Kind::TurnComplete, false, false, input);
        assert_eq!(event.source, Source::External("crush".into()));
        assert_eq!(event.kind, Kind::TurnComplete);
        assert_eq!(event.session_id.as_deref(), Some("s-1"));
        assert_eq!(event.folder.as_deref(), Some("project"));
        assert!(!event.activity && !event.ended);
        assert!(event.validate().is_ok());
        assert!(!serde_json::to_string(&event).unwrap().contains("SECRET"));
        // Goose names the folder `working_dir`.
        let goose = external_event(
            "goose",
            Kind::Error,
            true,
            false,
            br#"{"working_dir":"C:\\work\\app"}"#,
        );
        assert_eq!(goose.folder.as_deref(), Some("app"));
        assert!(goose.activity);
        assert!(external_event("pi", Kind::TurnComplete, false, true, b"{}").ended);
    }
    #[test]
    fn an_external_event_survives_missing_or_hostile_stdin() {
        let long = format!(r#"{{"session_id":"{}"}}"#, "x".repeat(300));
        for input in [
            &b""[..],
            b"not json",
            b"[1,2]",
            br#"{"session_id":42,"cwd":7}"#,
            br#"{"session_id":"a\u0007b"}"#,
            br#"{"session_id":""}"#,
            long.as_bytes(),
        ] {
            let event = external_event("pi", Kind::InputRequired, false, false, input);
            assert_eq!(event.session_id, None, "{input:?}");
            assert_eq!(event.folder, None, "{input:?}");
            assert_eq!(event.kind, Kind::InputRequired);
            assert!(event.validate().is_ok());
        }
        let oversized = vec![b' '; MAX_INPUT + 1];
        assert_eq!(
            external_event("pi", Kind::Error, false, false, &oversized).session_id,
            None
        );
    }
    #[test]
    fn an_external_harness_has_its_own_identity_and_a_label() {
        let opencode = Source::External("opencode".into());
        assert_eq!(opencode.agent(), None);
        assert_eq!(opencode.agent_key(), "opencode");
        assert_eq!(opencode.label(), "OpenCode");
        assert_eq!(Source::External("pi".into()).label(), "Pi");
        // A harness without a table entry is drawn by its key.
        assert_eq!(Source::External("mytool".into()).label(), "mytool");
        assert_ne!(opencode, Source::External("pi".into()));
    }
    #[test]
    fn a_harness_key_is_a_short_plain_name_that_is_not_reserved() {
        for good in ["opencode", "pi", "my-tool_2", &"a".repeat(32)] {
            assert!(is_harness_key(good), "{good}");
        }
        for bad in [
            "",
            "Open Code",
            "OpenCode",
            "a/b",
            "é",
            "a\nb",
            &"a".repeat(33),
            // Codex and Claude have their own hooks; the rest name other card sources or
            // configuration keys.
            "codex",
            "claude",
            "demo",
            "usage",
            "aherald",
            "default",
            "animations",
        ] {
            assert!(!is_harness_key(bad), "{bad:?}");
        }
    }
    #[test]
    fn an_external_event_with_an_invalid_key_is_rejected_and_a_valid_one_survives_the_wire() {
        let mut event = Event::demo("turn_complete").unwrap();
        event.source = Source::External("opencode".into());
        event.session_id = Some("s1".into());
        assert!(event.validate().is_ok());
        let json = serde_json::to_string(&event).unwrap();
        assert!(
            json.contains(r#""source":{"external":"opencode"}"#),
            "{json}"
        );
        assert_eq!(serde_json::from_str::<Event>(&json).unwrap(), event);
        for bad in ["", "Claude", "claude", "a b", "demo"] {
            event.source = Source::External(bad.into());
            assert!(event.validate().is_err(), "{bad:?}");
        }
    }
    #[test]
    fn agent_identity_is_derived_from_source() {
        use crate::agent::Agent;
        assert_eq!(Source::CodexHook.agent(), Some(Agent::Codex));
        assert_eq!(Source::ClaudeHook.agent(), Some(Agent::Claude));
        assert_eq!(Source::Demo.agent(), None);
        assert_eq!(Source::ClaudeHook.agent_key(), "claude");
        assert_eq!(Source::ClaudeHook.label(), "Claude");
        assert_eq!(
            Agent::Codex
                .parse_hook(br#"{"hook_event_name":"Stop"}"#)
                .unwrap()
                .unwrap()
                .source,
            Source::CodexHook
        );
    }
    #[test]
    fn input_errors_and_boundaries() {
        for input in [
            b"{".as_slice(),
            b"[]",
            br#"{"hook_event_name":9}"#,
            br#"{"hook_event_name":"Stop","session_id":7}"#,
        ] {
            assert!(parse_hook(input).is_err());
        }
        assert!(parse_hook(&vec![b' '; MAX_INPUT + 1]).is_err());
        assert_eq!(
            read_bounded(
                std::io::Cursor::new(vec![0; MAX_INPUT]),
                Duration::from_secs(1)
            )
            .unwrap()
            .len(),
            MAX_INPUT
        );
        assert!(
            read_bounded(
                std::io::Cursor::new(vec![0; MAX_INPUT + 1]),
                Duration::from_secs(1)
            )
            .is_err()
        );
    }

    #[test]
    fn a_notice_is_one_clean_short_line_from_aherald_that_never_travels_as_json() {
        let notice = Event::notice("  Sound\ttoo\nlong\u{7}:  a.wav  ");
        assert_eq!(notice.message.as_deref(), Some("Sound too long : a.wav"));
        assert_eq!((notice.kind, &notice.source), (Kind::Error, &Source::App));
        assert_eq!(notice.title(), "aHerald notice");
        assert_eq!(Event::demo("error").unwrap().title(), "Agent error");
        let long = Event::notice(&"x".repeat(500));
        assert_eq!(long.message.unwrap().chars().count(), 80);
        // Like the usage card, it exists only inside the resident.
        assert!(serde_json::to_string(&Event::notice("x")).is_err());
        let wire =
            r#"{"kind":"error","source":"app","session_id":null,"turn_id":null,"request_id":null}"#;
        assert!(serde_json::from_str::<Event>(wire).is_err());
        assert!(notice.session_id.is_none() && notice.agent_id.is_none());
    }
}

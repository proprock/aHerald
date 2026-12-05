//! Supported coding agents: identity, hook parsing and per-agent switches.
//!
//! A concrete enum rather than a plugin system: each new agent adds one variant
//! and one match arm per method.
use crate::{
    config::Config,
    events::{Event, Kind, MAX_INPUT, Source},
};
use serde::Deserialize;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Agent {
    Codex,
    Claude,
}

impl Agent {
    pub const ALL: [Agent; 2] = [Agent::Codex, Agent::Claude];

    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "codex" => Some(Self::Codex),
            "claude" => Some(Self::Claude),
            _ => None,
        }
    }
    pub fn key(self) -> &'static str {
        match self {
            Self::Codex => "codex",
            Self::Claude => "claude",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Codex => "Codex",
            Self::Claude => "Claude",
        }
    }
    pub fn hooks_enabled(self, config: &Config) -> bool {
        match self {
            Self::Codex => config.codex.hooks_enabled,
            Self::Claude => config.claude.hooks_enabled,
        }
    }
    /// Normalizes one hook payload; `Ok(None)` means a valid but irrelevant event.
    pub fn parse_hook(self, bytes: &[u8]) -> Result<Option<Event>, String> {
        match self {
            Self::Codex => crate::events::parse_hook(bytes),
            Self::Claude => parse_claude_hook(bytes),
        }
    }
    /// Whether a session has at most one unresolved wait and its turn end is told by session.
    /// Codex waits are told apart by turn id; Claude hooks carry none.
    pub fn waits_are_per_session(self) -> bool {
        matches!(self, Self::Claude)
    }
    /// Whether session names can be looked up for this agent's cards.
    pub fn names_sessions(self) -> bool {
        matches!(self, Self::Codex)
    }
    /// Whether the hook process records its terminal window for click-to-activate.
    pub fn records_console_window(self) -> bool {
        matches!(self, Self::Claude)
    }
    /// Whether `event` proves that its session's turn (or the whole session) ended.
    pub fn ends_turn(self, event: &Event) -> bool {
        match self {
            // Codex ends are correlated by turn.
            Self::Codex => {
                matches!(event.kind, Kind::TurnComplete | Kind::Interrupted)
                    && event.turn_id.is_some()
            }
            // Stop/StopFailure end the session's turn; a session end ends all of it.
            Self::Claude => event.ended || matches!(event.kind, Kind::TurnComplete | Kind::Error),
        }
    }
    /// Whether the hook contract expects `{}` on stdout for this event.
    pub fn hook_reply(self, event: &Event) -> Option<&'static str> {
        if event.activity || event.ended {
            return None;
        }
        match self {
            Self::Codex if event.kind == Kind::TurnComplete => Some("{}"),
            // Claude Code treats empty stdout and exit 0 as "no decision".
            _ => None,
        }
    }
}

/// Whether `event` is Claude's `Stop` (a shown turn end, not evidence).
pub fn is_claude_stop(event: &Event) -> bool {
    event.source == Source::ClaudeHook
        && event.kind == Kind::TurnComplete
        && !event.activity
        && !event.ended
}

/// Whether a Claude hook payload says work is still going on: a background task other than a
/// `monitor` (which watches indefinitely), or a one-shot scheduled wakeup. Recurring wakeups
/// (`/loop`) never end, so they do not count. Missing or unreadable fields mean not busy.
pub fn claude_has_background_work(bytes: &[u8]) -> bool {
    #[derive(Deserialize)]
    struct Work {
        background_tasks: Option<Vec<serde_json::Value>>,
        session_crons: Option<Vec<serde_json::Value>>,
    }
    let Ok(work) = serde_json::from_slice::<Work>(bytes) else {
        return false;
    };
    let task = |t: &serde_json::Value| t.get("type").and_then(|v| v.as_str()) != Some("monitor");
    let one_shot =
        |c: &serde_json::Value| c.get("recurring").and_then(|v| v.as_bool()) == Some(false);
    work.background_tasks.is_some_and(|t| t.iter().any(task))
        || work.session_crons.is_some_and(|c| c.iter().any(one_shot))
}

fn parse_claude_hook(bytes: &[u8]) -> Result<Option<Event>, String> {
    if bytes.len() > MAX_INPUT {
        return Err("hook input exceeds 64 KiB".into());
    }
    #[derive(Deserialize)]
    struct Hook {
        hook_event_name: String,
        session_id: Option<String>,
        notification_type: Option<String>,
        agent_id: Option<String>,
        tool_use_id: Option<String>,
        cwd: Option<serde_json::Value>,
        /// Documented on `SessionStart` and `UserPromptSubmit`; a wrong type costs only it.
        session_title: Option<serde_json::Value>,
    }
    let hook: Hook = serde_json::from_slice(bytes).map_err(|_| "invalid hook JSON")?;
    let mut ended = false;
    let activity = matches!(
        hook.hook_event_name.as_str(),
        "UserPromptSubmit" | "PreToolUse" | "PostToolUse" | "PostToolUseFailure"
    );
    let kind = match hook.hook_event_name.as_str() {
        "Stop" => Kind::TurnComplete,
        _ if activity && hook.session_id.is_some() => Kind::TurnComplete,
        // The kind is a placeholder: an ended event is evidence only and is never shown.
        // A subagent finishing is not the user's turn ending, so `SubagentStop` stays ignored.
        "SessionEnd" if hook.session_id.is_some() => {
            ended = true;
            Kind::TurnComplete
        }
        "StopFailure" => Kind::Error,
        "PermissionRequest" => Kind::PermissionRequired,
        "Notification" => match hook.notification_type.as_deref() {
            Some("permission_prompt") => Kind::PermissionRequired,
            // `idle_prompt` is Claude's reminder, about a minute after `Stop`, that a finished
            // turn awaits input; the `Stop` card already announced it.
            Some("elicitation_dialog" | "agent_needs_input") => Kind::InputRequired,
            _ => return Ok(None),
        },
        _ => return Ok(None),
    };
    let event = Event {
        kind,
        source: Source::ClaudeHook,
        tool_use_id: crate::events::tool_use_id(&hook.hook_event_name, hook.tool_use_id),
        tool_phase: crate::events::tool_phase(&hook.hook_event_name),
        session_id: hook.session_id,
        turn_id: None,
        request_id: None,
        agent_id: hook.agent_id,
        window: None,
        tty: None,
        ended,
        activity,
        folder: crate::events::hook_folder(hook.cwd),
        message: None,
        session_name: hook
            .session_title
            .as_ref()
            .and_then(serde_json::Value::as_str)
            .and_then(crate::session_source::clean),
    };
    event.validate()?;
    Ok(Some(event))
}

#[cfg(test)]
mod background_work_tests {
    use super::claude_has_background_work as busy;

    #[test]
    fn only_unfinished_non_monitor_work_and_one_shot_wakeups_count() {
        assert!(!busy(br#"{"hook_event_name":"Stop"}"#));
        assert!(!busy(br#"{"background_tasks":[],"session_crons":[]}"#));
        assert!(busy(
            br#"{"background_tasks":[{"id":"1","type":"shell","status":"running"}]}"#
        ));
        assert!(busy(br#"{"background_tasks":[{"type":"subagent"}]}"#));
        assert!(busy(
            br#"{"background_tasks":[{"type":"monitor"},{"type":"workflow"}]}"#
        ));
        assert!(!busy(br#"{"background_tasks":[{"type":"monitor"}]}"#));
        assert!(busy(br#"{"session_crons":[{"recurring":false}]}"#));
        assert!(!busy(
            br#"{"session_crons":[{"recurring":true},{"schedule":"* * * * *"}]}"#
        ));
        assert!(!busy(br#"{"background_tasks":"x","session_crons":3}"#));
        assert!(!busy(b"{"));
    }
}

#[cfg(test)]
mod session_title_tests {
    use super::Agent;

    fn claude(json: &str) -> crate::events::Event {
        Agent::Claude.parse_hook(json.as_bytes()).unwrap().unwrap()
    }

    #[test]
    fn a_custom_session_title_is_read_clean_and_the_prompt_is_not() {
        let event = claude(
            r#"{"hook_event_name":"UserPromptSubmit","session_id":"s","session_title":"  fix\u0007 the <\u202e>parser ","prompt":"SECRET"}"#,
        );
        assert_eq!(event.session_name.as_deref(), Some("fix the <>parser"));
        assert!(!serde_json::to_string(&event).unwrap().contains("SECRET"));
    }

    #[test]
    fn a_missing_blank_or_malformed_title_costs_only_the_name() {
        for json in [
            r#"{"hook_event_name":"UserPromptSubmit","session_id":"s"}"#,
            r#"{"hook_event_name":"UserPromptSubmit","session_id":"s","session_title":" \u0007 "}"#,
            r#"{"hook_event_name":"UserPromptSubmit","session_id":"s","session_title":42}"#,
            r#"{"hook_event_name":"Stop","session_id":"s","session_title":null}"#,
        ] {
            let event = claude(json);
            assert_eq!(event.session_id.as_deref(), Some("s"), "{json}");
            assert_eq!(event.session_name, None, "{json}");
        }
    }
}

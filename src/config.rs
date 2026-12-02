use crate::events::Kind;
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    fs::File,
    io::Read,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    #[serde(skip)]
    pub diagnostic_directory: PathBuf,
    pub general: General,
    pub resident: Resident,
    pub tray: Tray,
    pub notifications: Notifications,
    pub sounds: Sounds,
    pub events: Events,
    pub pets: Pets,
    pub pet_animations: PetAnimations,
    pub codex: Codex,
    pub claude: Claude,
    pub forward: Forward,
    pub remote: Remote,
    pub hud: Hud,
}

/// `[hud]`: the desk HUD device (`docs/hud-protocol.md`). Off by default.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Hud {
    pub enabled: bool,
    /// The device's serial port: `COM5` on Windows, `/dev/ttyACM0` or `/dev/cu.usbserial-1110`
    /// elsewhere. No port, no serial link.
    pub serial_port: Option<String>,
    /// Whether a session may be labelled with its folder name.
    pub include_folder: bool,
    /// Whether a session may be labelled with its known session name.
    pub include_session_name: bool,
    /// Relay mode: another aHerald's `[remote]` address, `http://HOST:PORT`.
    pub upstream: Option<String>,
    /// That host's HUD token, as `${NAME}` of an environment variable; never the token itself.
    pub upstream_token: Option<String>,
}

/// `[remote]`: the listener that takes hook events from agents in containers and virtual
/// machines; see `crate::remote`. Off by default. The token is never written here: it lives in
/// a file beside this configuration (`aherald --remote-info`).
#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Remote {
    pub enabled: bool,
    /// `address:port` to listen on. Loopback by default; a guest on another network needs the
    /// host's address on that network (for example a bridge), never a host name.
    pub bind: String,
}
impl Default for Remote {
    fn default() -> Self {
        Self {
            enabled: false,
            bind: "127.0.0.1:47821".into(),
        }
    }
}
impl Remote {
    pub fn socket_addr(&self) -> Result<std::net::SocketAddr, String> {
        self.bind
            .parse::<std::net::SocketAddr>()
            .ok()
            .filter(|addr| addr.port() != 0)
            .ok_or_else(|| "invalid configuration: remote.bind must be an IP address and a port, like 127.0.0.1:47821".into())
    }
}

/// `[forward]`: sending accepted cards to messengers; see `crate::sink`.
#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Forward {
    /// The initial state of the tray switch; configured sinks do nothing while it is off.
    pub enabled: bool,
    pub sinks: Vec<SinkConfig>,
}
impl Default for Forward {
    fn default() -> Self {
        Self {
            enabled: true,
            sinks: Vec::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum SinkType {
    Webhook,
    Command,
}

/// One `[[forward.sinks]]` entry. Secrets are never held here: the configuration writes
/// `${NAME}` in `url` or `body`, which names an environment variable, and an unknown `token` key
/// is refused.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SinkConfig {
    #[serde(rename = "type")]
    pub kind: SinkType,
    #[serde(default = "default_sink_kinds")]
    pub kinds: Vec<Kind>,
    /// The folder name goes to a third party, so it is sent only when asked for.
    #[serde(default)]
    pub include_folder: bool,
    /// The computer's name (or, failing that, its IP address) goes to a third party, so it is sent
    /// only when asked for. It heads the message, as `host/folder` when the folder is on too.
    #[serde(default)]
    pub include_host: bool,
    /// Whether this destination may receive the session's name when available.
    #[serde(default)]
    pub include_session_name: bool,
    /// Webhook: the address to POST to; `${NAME}` is replaced by an environment variable.
    pub url: Option<String>,
    /// Webhook: the body template; `${NAME}` as above, then `{text}`, `{kind}`, `{harness}` and
    /// `{folder}`, `{host}` and `{session_name}` at each send. Default `{text}`.
    pub body: Option<String>,
    /// Webhook: default `text/plain; charset=utf-8`; it also chooses how the values are escaped.
    pub content_type: Option<String>,
    /// Command: the program and its arguments, one array element each. No shell reads them, so a
    /// value with spaces, quotes or `;` stays one argument. `${NAME}` and the send-time
    /// placeholders work as in a webhook body.
    pub command: Option<Vec<String>>,
    /// Command: the text written to the program's standard input; default nothing.
    pub stdin: Option<String>,
}
impl SinkConfig {
    /// Checks what a type needs and forbids. Messages name the setting, never a value.
    fn validate(&self) -> Result<(), String> {
        let bad = |setting: &str, reason: &str| {
            Err(format!(
                "invalid configuration: forward.sinks.{setting} {reason}"
            ))
        };
        match self.kind {
            SinkType::Webhook => {
                if self.url.is_none() {
                    return bad("url", "is missing");
                }
                for (setting, present) in [
                    ("command", self.command.is_some()),
                    ("stdin", self.stdin.is_some()),
                ] {
                    if present {
                        return bad(setting, "is only for a command sink");
                    }
                }
            }
            SinkType::Command => {
                let Some(command) = &self.command else {
                    return bad("command", "is missing");
                };
                if command
                    .first()
                    .is_none_or(|program| program.trim().is_empty())
                {
                    return bad("command", "must start with the program to run");
                }
                // A user-supplied name can begin with "-" and be read as an option.
                for placeholder in ["{folder}", "{session_name}"] {
                    if command.iter().any(|arg| arg.starts_with(placeholder)) {
                        return bad(
                            "command",
                            &format!("must not start an argument with {placeholder}"),
                        );
                    }
                }
                for (setting, present) in [
                    ("url", self.url.is_some()),
                    ("body", self.body.is_some()),
                    ("content_type", self.content_type.is_some()),
                ] {
                    if present {
                        return bad(setting, "is only for a webhook sink");
                    }
                }
            }
        }
        Ok(())
    }
}
fn default_sink_kinds() -> Vec<Kind> {
    vec![
        Kind::TurnComplete,
        Kind::PermissionRequired,
        Kind::InputRequired,
        Kind::Error,
    ]
}
/// An environment variable name: letters, digits and underscores.
pub(crate) fn is_variable_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && !name.starts_with(|c: char| c.is_ascii_digit())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Per-kind event settings; every kind always has an entry, so indexing cannot fail.
#[derive(Clone, Debug)]
pub struct Events([EventConfig; 7]);
impl Events {
    pub fn iter(&self) -> impl Iterator<Item = (Kind, &EventConfig)> {
        Kind::ALL.into_iter().zip(self.0.iter())
    }
    pub fn iter_mut(&mut self) -> impl Iterator<Item = (Kind, &mut EventConfig)> {
        Kind::ALL.into_iter().zip(self.0.iter_mut())
    }
    pub fn values_mut(&mut self) -> impl Iterator<Item = &mut EventConfig> {
        self.0.iter_mut()
    }
    fn slot(kind: Kind) -> usize {
        Kind::ALL
            .iter()
            .position(|candidate| *candidate == kind)
            .unwrap_or_default()
    }
}
impl Default for Events {
    fn default() -> Self {
        Self(Kind::ALL.map(|kind| EventConfig {
            // Waits for the user stay visible until answered or dismissed.
            duration_ms: if matches!(kind, Kind::PermissionRequired | Kind::InputRequired) {
                0
            } else {
                3000
            },
            ..EventConfig::default()
        }))
    }
}
impl std::ops::Index<Kind> for Events {
    type Output = EventConfig;
    fn index(&self, kind: Kind) -> &EventConfig {
        &self.0[Self::slot(kind)]
    }
}
impl std::ops::IndexMut<Kind> for Events {
    fn index_mut(&mut self, kind: Kind) -> &mut EventConfig {
        &mut self.0[Self::slot(kind)]
    }
}
impl<'de> Deserialize<'de> for Events {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let table = BTreeMap::<String, EventConfig>::deserialize(deserializer)?;
        let mut events = Self::default();
        for (name, event) in table {
            // The message never includes the key; users may type private text there.
            let kind = Kind::from_name(&name)
                .ok_or_else(|| serde::de::Error::custom("unknown event kind"))?;
            events[kind] = event;
        }
        Ok(events)
    }
}
impl Default for Config {
    fn default() -> Self {
        Self {
            diagnostic_directory: PathBuf::from("."),
            general: General::default(),
            resident: Resident::default(),
            tray: Tray::default(),
            notifications: Notifications::default(),
            sounds: Sounds::default(),
            codex: Codex::default(),
            claude: Claude::default(),
            pets: Pets::default(),
            pet_animations: PetAnimations::default(),
            events: Events::default(),
            forward: Forward::default(),
            remote: Remote::default(),
            hud: Hud::default(),
        }
    }
}
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Tray {
    pub graph: TrayGraph,
    pub style: TrayStyle,
}

/// How the quota icon is drawn. `Bw` is a template image that macOS tints black or white to
/// match the menu bar; other platforms draw `Color` whatever is configured.
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum TrayStyle {
    #[default]
    Color,
    Bw,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum TrayGraph {
    #[default]
    Auto,
    Both,
    Claude,
    Codex,
}

/// `[pets]`: `default` is shared; every other key names the harness whose events use that pet.
/// Demo cards use `demo`, then `codex`, so previews keep the supported agent's artwork.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct Pets {
    pub default: Option<PathBuf>,
    #[serde(flatten)]
    pub by_harness: BTreeMap<String, PathBuf>,
}
impl Pets {
    pub fn path(&self, harness: &str) -> Option<&Path> {
        let own = self.by_harness.get(harness);
        let own = if harness == "demo" {
            own.or_else(|| self.by_harness.get("codex"))
        } else {
            own
        };
        own.or(self.default.as_ref()).map(PathBuf::as_path)
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(untagged)]
enum PetStates {
    One(PetAnimation),
    Harness(BTreeMap<String, PetAnimation>),
}

/// `[pet_animations]`: event kind to pet state, shared; `[pet_animations.<harness>]` overrides it.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct PetAnimations(BTreeMap<String, PetStates>);
impl PetAnimations {
    pub fn state(&self, harness: &str, kind: &str) -> Option<PetAnimation> {
        let of = |harness: &str| match self.0.get(harness) {
            Some(PetStates::Harness(map)) => map.get(kind).copied(),
            _ => None,
        };
        let own = of(harness).or_else(|| (harness == "demo").then(|| of("codex")).flatten());
        own.or_else(|| match self.0.get(kind) {
            Some(PetStates::One(state)) => Some(*state),
            _ => None,
        })
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PetAnimation {
    Idle,
    #[serde(rename = "running-right")]
    RunningRight,
    #[serde(rename = "running-left")]
    RunningLeft,
    Waving,
    Jumping,
    Waiting,
    Failed,
    Running,
    Review,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(try_from = "String")]
pub struct Color(pub [u8; 3]);
impl TryFrom<String> for Color {
    type Error = String;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        let bytes = value.as_bytes();
        if bytes.len() != 7 || bytes[0] != b'#' || !bytes[1..].iter().all(u8::is_ascii_hexdigit) {
            return Err("color must be #RRGGBB".into());
        }
        let mut rgb = [0; 3];
        for (index, channel) in rgb.iter_mut().enumerate() {
            *channel = u8::from_str_radix(&value[1 + index * 2..3 + index * 2], 16)
                .map_err(|_| "invalid color")?;
        }
        Ok(Self(rgb))
    }
}
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    #[default]
    Resident,
    Transient,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum LogLevel {
    Off,
    Error,
    #[default]
    Warn,
    Info,
    Debug,
    Trace,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Position {
    #[default]
    Center,
    TopCenter,
    BottomRight,
    NearCursor,
}

/// `"primary"` or a zero-based monitor number written as a string.
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(try_from = "String")]
pub enum Monitor {
    #[default]
    Primary,
    Index(usize),
}
impl TryFrom<String> for Monitor {
    type Error = String;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        if value == "primary" {
            return Ok(Self::Primary);
        }
        value
            .parse::<u32>()
            .map(|index| Self::Index(index as usize))
            .map_err(|_| "monitor must be \"primary\" or a monitor number".into())
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Interpolation {
    #[default]
    Nearest,
    Bilinear,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct General {
    pub mode: Mode,
    pub logging: LogLevel,
    pub deduplicate_ms: u64,
    /// macOS only: read the selected tab of Terminal.app or iTerm2 (needs Automation access)
    /// so a card for the session you are looking at can be suppressed.
    pub detect_terminal_tab: bool,
}
impl Default for General {
    fn default() -> Self {
        Self {
            mode: Mode::default(),
            logging: LogLevel::default(),
            deduplicate_ms: 1500,
            detect_terminal_tab: false,
        }
    }
}
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Resident {
    pub auto_start: bool,
}
#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Notifications {
    pub suppress_when_focused: bool,
    pub background_color: Color,
    /// Outline of the card and its buttons; absent draws no card outline.
    pub border_color: Option<Color>,
    pub visual: Visual,
    pub enabled: bool,
    pub position: Position,
    pub monitor: Monitor,
    pub scale: f64,
    pub fade_in_ms: u64,
    pub fade_out_ms: u64,
    pub click_to_dismiss: bool,
    pub activate_agent_on_click: bool,
    pub interpolation: Interpolation,
}
impl Default for Notifications {
    fn default() -> Self {
        Self {
            suppress_when_focused: true,
            background_color: Color([28, 35, 45]),
            border_color: None,
            visual: Visual::Auto,
            enabled: true,
            position: Position::default(),
            monitor: Monitor::default(),
            scale: 1.0,
            fade_in_ms: 150,
            fade_out_ms: 300,
            click_to_dismiss: true,
            activate_agent_on_click: true,
            interpolation: Interpolation::default(),
        }
    }
}
#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Sounds {
    pub suppress_when_focused: bool,
    pub enabled: bool,
    pub volume: f64,
    pub suppress_repeats: bool,
}
impl Default for Sounds {
    fn default() -> Self {
        Self {
            suppress_when_focused: true,
            enabled: true,
            volume: 0.75,
            suppress_repeats: true,
        }
    }
}
#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct EventConfig {
    pub background_color: Option<Color>,
    pub border_color: Option<Color>,
    pub visual: EventVisual,
    pub enabled: bool,
    pub animation: Option<PathBuf>,
    pub sound: Option<PathBuf>,
    pub sound_enabled: bool,
    #[serde(rename = "duration_sec", deserialize_with = "duration_seconds")]
    pub duration_ms: u64,
    pub color: Option<Color>,
}
fn duration_seconds<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<u64, D::Error> {
    u64::deserialize(deserializer)?
        .checked_mul(1000)
        .ok_or_else(|| serde::de::Error::custom("duration is too large"))
}
impl Default for EventConfig {
    fn default() -> Self {
        Self {
            background_color: None,
            border_color: None,
            visual: EventVisual::Inherit,
            enabled: true,
            animation: None,
            sound: None,
            sound_enabled: true,
            duration_ms: 3000,
            color: None,
        }
    }
}
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Visual {
    #[default]
    Auto,
    Builtin,
    Pet,
}
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum EventVisual {
    #[default]
    Inherit,
    Builtin,
    Pet,
    Custom,
}
/// Opt-in Claude Code quota polling; see `claude_usage` for the token-handling exception.
#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ClaudeUsage {
    pub enabled: bool,
    pub refresh_interval_sec: u64,
    pub source: ClaudeUsageSource,
}
impl Default for ClaudeUsage {
    fn default() -> Self {
        Self {
            enabled: false,
            refresh_interval_sec: 300,
            source: ClaudeUsageSource::Auto,
        }
    }
}

/// Where the Claude quota comes from. `Statusline` never reads the stored login.
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ClaudeUsageSource {
    /// Fresh statusLine quota first, with the login token as a fallback.
    #[default]
    Auto,
    Token,
    Statusline,
}
#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Claude {
    pub hooks_enabled: bool,
    /// Skip the "turn complete" card and sound while Claude Code still has background work.
    pub suppress_while_busy: bool,
    pub usage: ClaudeUsage,
    #[serde(deserialize_with = "deserialize_session_warnings::<_, 55>")]
    pub warnings: SessionWarnings,
    pub statusline: ClaudeStatusLine,
}
/// The line `--statusline` prints when the user has no status line command of their own.
#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ClaudeStatusLine {
    /// Template for `crate::statusline_format`; empty prints nothing.
    pub format: String,
    /// Colour the ready-made segments (`{context_window}`, `{rate_limits.five_hour}`, ...).
    pub color: bool,
    /// Whether `{context_window}` shows the context used or what remains of it.
    pub display_ctx: UsageDisplay,
    /// Whether the quota segments (`{rate_limits.*}`) show what is used or what remains.
    pub display_usage: UsageDisplay,
}
impl Default for ClaudeStatusLine {
    fn default() -> Self {
        Self {
            format: String::new(),
            color: true,
            display_ctx: UsageDisplay::Used,
            display_usage: UsageDisplay::Remain,
        }
    }
}
impl Default for Claude {
    fn default() -> Self {
        Self {
            hooks_enabled: true,
            suppress_while_busy: true,
            usage: ClaudeUsage::default(),
            warnings: SessionWarnings::with_idle(55),
            statusline: ClaudeStatusLine::default(),
        }
    }
}
#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Codex {
    pub hooks_enabled: bool,
    pub input_monitoring: bool,
    /// Allow read-only Codex session name lookups in resident and transient modes.
    pub session_names: bool,
    /// Look up the session name in transient mode. Each card then starts its own
    /// `codex app-server` child (about 140 ms), so it is off unless asked for.
    pub transient_names: bool,
    pub usage: Usage,
    #[serde(deserialize_with = "deserialize_session_warnings::<_, 25>")]
    pub warnings: SessionWarnings,
    /// Seconds a permission request waits in the resident before it becomes a card, so a request
    /// the automatic reviewer answers shows nothing (AH-304); 0 shows it at once. 0..=120.
    pub permission_delay_sec: u64,
}
impl Default for Codex {
    fn default() -> Self {
        Self {
            hooks_enabled: true,
            input_monitoring: false,
            session_names: false,
            transient_names: false,
            permission_delay_sec: 3,
            usage: Usage::default(),
            warnings: SessionWarnings::with_idle(25),
        }
    }
}
/// Context is opt-in. Agent defaults supply idle time; an explicit zero disables it.
#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SessionWarnings {
    pub context_enabled: bool,
    pub idle_enabled: bool,
    pub context_tokens: Option<TokenThreshold>,
    pub idle_minutes: Option<u64>,
}

impl Default for SessionWarnings {
    fn default() -> Self {
        Self {
            context_enabled: true,
            idle_enabled: false,
            context_tokens: None,
            idle_minutes: None,
        }
    }
}

impl SessionWarnings {
    pub fn context_threshold(&self) -> Option<TokenThreshold> {
        self.context_tokens.filter(|_| self.context_enabled)
    }

    pub fn idle_threshold(&self) -> Option<u64> {
        self.idle_minutes.filter(|_| self.idle_enabled)
    }

    fn with_idle(minutes: u64) -> Self {
        Self {
            idle_minutes: Some(minutes),
            ..Self::default()
        }
    }
}

fn deserialize_session_warnings<'de, D: serde::Deserializer<'de>, const MINUTES: u64>(
    deserializer: D,
) -> Result<SessionWarnings, D::Error> {
    let mut warnings = SessionWarnings::deserialize(deserializer)?;
    warnings.idle_minutes = match warnings.idle_minutes {
        None => Some(MINUTES),
        Some(0) => None,
        value => value,
    };
    Ok(warnings)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TokenThreshold(pub u64);

impl<'de> Deserialize<'de> for TokenThreshold {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Wire {
            Integer(u64),
            Text(String),
        }
        let value = match Wire::deserialize(deserializer)? {
            Wire::Integer(n) => Some(n),
            Wire::Text(text) => {
                let (digits, multiplier) = text
                    .strip_suffix('k')
                    .map_or((text.as_str(), 1), |s| (s, 1000));
                if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
                    None
                } else {
                    digits
                        .parse::<u64>()
                        .ok()
                        .and_then(|n| n.checked_mul(multiplier))
                }
            }
        };
        value
            .filter(|n| *n > 0)
            .map(Self)
            .ok_or_else(|| serde::de::Error::custom("invalid token threshold"))
    }
}
#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Usage {
    pub background_color: Option<Color>,
    pub border_color: Option<Color>,
    pub enabled: bool,
    pub refresh_interval_sec: u64,
    pub display: UsageDisplay,
}
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum UsageDisplay {
    Used,
    #[default]
    Remain,
}
impl Default for Usage {
    fn default() -> Self {
        Self {
            background_color: None,
            border_color: None,
            enabled: false,
            refresh_interval_sec: 300,
            display: UsageDisplay::Remain,
        }
    }
}
impl Config {
    pub fn event_background_color(&self, kind: crate::events::Kind) -> Color {
        self.events[kind]
            .background_color
            .unwrap_or(self.notifications.background_color)
    }

    pub fn event_border_color(&self, kind: crate::events::Kind) -> Option<Color> {
        self.events[kind]
            .border_color
            .or(self.notifications.border_color)
    }

    pub fn usage_border_color(&self) -> Option<Color> {
        self.codex
            .usage
            .border_color
            .or(self.notifications.border_color)
    }

    pub fn usage_background_color(&self) -> Color {
        self.codex
            .usage
            .background_color
            .unwrap_or(self.notifications.background_color)
    }

    pub fn event_color(&self, kind: crate::events::Kind) -> Color {
        self.events[kind].color.unwrap_or(Color(match kind {
            Kind::TurnComplete => [65, 210, 140],
            Kind::PermissionRequired => [250, 180, 55],
            Kind::InputRequired => [80, 165, 250],
            Kind::Error => [245, 85, 100],
            Kind::Interrupted => [180, 130, 240],
            Kind::ContextWarning | Kind::IdleWarning => [250, 180, 55],
        }))
    }
    pub fn default_path() -> Result<PathBuf, String> {
        let executable =
            std::env::current_exe().map_err(|e| format!("cannot locate executable: {e}"))?;
        crate::paths::config_dir_with(&executable, |name| std::env::var_os(name))
            .map(|directory| directory.join("config.toml"))
    }
    pub fn parse(text: &str, directory: &Path) -> Result<Self, String> {
        let value: toml::Value = toml::from_str(text).map_err(|error| {
            let line = error.span().map_or(0, |s| {
                text[..s.start.min(text.len())].matches('\n').count() + 1
            });
            match line {
                0 => "invalid TOML syntax".to_owned(),
                line => format!("invalid TOML syntax at line {line}"),
            }
        })?;
        // Only the key path and a fixed reason are reported; values may be private.
        let mut config: Self = toml::from_str(text).map_err(|error| {
            let reason = match error.message() {
                m if m.starts_with("unknown field") => "is not a supported setting",
                m if m.starts_with("invalid type") => "has the wrong type",
                m if m.starts_with("missing field") => "is missing",
                m if m.starts_with("unknown event kind") => "is not a supported event",
                _ => "has an unsupported value",
            };
            match error.span().and_then(|s| field_path(text, s.start)) {
                Some(path) => format!("invalid configuration: {path} {reason}"),
                None => format!("invalid configuration: a setting {reason}"),
            }
        })?;
        config.validate()?;
        config.diagnostic_directory = directory.to_owned();
        // A table that omits `duration_sec` keeps the kind's own default, not the struct's.
        let defaults = Events::default();
        for (kind, event) in config.events.iter_mut() {
            let has_duration = value
                .get("events")
                .and_then(|events| events.get(kind.name()))
                .and_then(|event| event.get("duration_sec"))
                .is_some();
            if !has_duration {
                event.duration_ms = defaults[kind].duration_ms;
            }
        }
        for event in config.events.values_mut() {
            for path in [&mut event.animation, &mut event.sound]
                .into_iter()
                .flatten()
            {
                if path.is_relative() {
                    *path = directory.join(&*path);
                }
            }
        }
        for path in std::iter::once(&mut config.pets.default)
            .flatten()
            .chain(config.pets.by_harness.values_mut())
        {
            if path.is_relative() {
                *path = directory.join(&*path);
            }
        }
        Ok(config)
    }
    pub fn load(path: &Path, explicit: bool) -> Result<Self, String> {
        let _timer = crate::perf::span(crate::perf::Span::ConfigReload);
        let file = match File::open(path) {
            Ok(file) => file,
            Err(error) if !explicit && error.kind() == std::io::ErrorKind::NotFound => {
                crate::default_config::create(path)?;
                File::open(path)
                    .map_err(|e| format!("cannot open configuration {}: {e}", path.display()))?
            }
            Err(e) => return Err(format!("cannot open configuration {}: {e}", path.display())),
        };
        let mut text = String::new();
        file.take(65_537)
            .read_to_string(&mut text)
            .map_err(|e| format!("cannot read configuration {}: {e}", path.display()))?;
        if text.len() > 65_536 {
            return Err("configuration exceeds 64 KiB".into());
        }
        let absolute =
            std::path::absolute(path).map_err(|_| "cannot resolve configuration path")?;
        let mut config = Self::parse(
            &text,
            absolute.parent().ok_or("configuration has no directory")?,
        )?;
        let executable = std::env::current_exe().map_err(|_| "cannot locate executable")?;
        config.diagnostic_directory =
            crate::paths::diagnostic_dir_with(&executable, &absolute, |name| {
                std::env::var_os(name)
            })?;
        Ok(config)
    }
    fn validate(&self) -> Result<(), String> {
        self.remote.socket_addr()?;
        if self.hud.serial_port.as_deref().is_some_and(|port| {
            port.is_empty() || port.len() > 256 || port.chars().any(char::is_control)
        }) {
            return Err("invalid configuration: hud.serial_port must be a device name such as COM5 or /dev/ttyACM0".into());
        }
        match (&self.hud.upstream, &self.hud.upstream_token) {
            (None, None) => {}
            (Some(url), Some(token)) => {
                crate::hud_relay::check_url(url)?;
                let name = token
                    .strip_prefix("${")
                    .and_then(|rest| rest.strip_suffix('}'))
                    .filter(|name| is_variable_name(name));
                if name.is_none() {
                    return Err("invalid configuration: hud.upstream_token must be ${NAME} of an environment variable that holds the token, not the token".into());
                }
            }
            _ => {
                return Err(
                    "invalid configuration: hud.upstream and hud.upstream_token go together".into(),
                );
            }
        }
        for sink in &self.forward.sinks {
            sink.validate()?;
        }
        crate::statusline_format::validate(&self.claude.statusline.format)
            .map_err(|e| format!("invalid configuration: claude.statusline.format {e}"))?;
        for (agent, warnings) in [
            ("claude", &self.claude.warnings),
            ("codex", &self.codex.warnings),
        ] {
            if warnings.idle_minutes.is_some_and(|n| n == 0 || n > 525_600) {
                return Err(format!(
                    "invalid configuration: {agent}.warnings.idle_minutes must be between 1 and 525600"
                ));
            }
        }
        let n = &self.notifications;
        // (valid, setting, requirement); messages never include the offending value.
        let checks = [
            (
                self.general.deduplicate_ms <= 60_000,
                "general.deduplicate_ms",
                "must be at most 60000",
            ),
            (
                n.scale.is_finite() && (0.25..=4.0).contains(&n.scale),
                "notifications.scale",
                "must be between 0.25 and 4",
            ),
            (
                n.fade_in_ms <= 10_000,
                "notifications.fade_in_ms",
                "must be at most 10000",
            ),
            (
                n.fade_out_ms <= 10_000,
                "notifications.fade_out_ms",
                "must be at most 10000",
            ),
            (
                self.sounds.volume.is_finite() && (0.0..=1.0).contains(&self.sounds.volume),
                "sounds.volume",
                "must be between 0 and 1",
            ),
            (
                self.codex.permission_delay_sec <= 120,
                "codex.permission_delay_sec",
                "must be between 0 and 120",
            ),
            (
                (10..=86_400).contains(&self.codex.usage.refresh_interval_sec),
                "codex.usage.refresh_interval_sec",
                "must be between 10 and 86400",
            ),
            // The endpoint is undocumented; stay polite (rate-tray also spaces requests >= 300 s).
            (
                (300..=86_400).contains(&self.claude.usage.refresh_interval_sec),
                "claude.usage.refresh_interval_sec",
                "must be between 300 and 86400",
            ),
            (
                !self.resident.auto_start,
                "resident.auto_start",
                "must be false (autostart is configured manually)",
            ),
        ];
        if let Some((_, setting, requirement)) = checks.iter().find(|(ok, ..)| !ok) {
            return Err(format!("invalid configuration: {setting} {requirement}"));
        }
        for (kind, event) in self.events.iter() {
            let name = kind.name();
            if event.duration_ms > 86_400_000 {
                return Err(format!(
                    "invalid configuration: events.{name}.duration_sec must be at most 86400"
                ));
            }
            if event.visual == EventVisual::Custom && event.animation.is_none() {
                return Err(format!(
                    "invalid configuration: events.{name}.animation is required when visual is \"custom\""
                ));
            }
        }
        let owner_ok = |key: &str| key == "demo" || crate::events::is_pet_owner(key);
        if let Some(key) = self.pets.by_harness.keys().find(|key| !owner_ok(key)) {
            return Err(format!(
                "invalid configuration: pets.{} is not a harness name",
                safe_key(key)
            ));
        }
        for (key, states) in &self.pet_animations.0 {
            let (owner, mapping) = match states {
                PetStates::One(_) => {
                    if Kind::from_name(key).is_none() {
                        return Err(format!(
                            "invalid configuration: pet_animations.{} is not a supported event or harness",
                            safe_key(key)
                        ));
                    }
                    continue;
                }
                PetStates::Harness(map) => (key.as_str(), map),
            };
            if !owner_ok(owner) {
                return Err(format!(
                    "invalid configuration: pet_animations.{} is not a harness name",
                    safe_key(owner)
                ));
            }
            if let Some(name) = mapping.keys().find(|name| Kind::from_name(name).is_none()) {
                return Err(format!(
                    "invalid configuration: pet_animations.{}.{} is not a supported event",
                    safe_key(owner),
                    safe_key(name)
                ));
            }
        }
        Ok(())
    }
}

/// A user-written key is echoed only when it is a plain identifier of sane length.
fn safe_key(key: &str) -> &str {
    if key.len() <= 40
        && key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        key
    } else {
        "<invalid>"
    }
}

/// Dotted key path (`table.key`) of the TOML line containing `offset`, if plain.
fn field_path(text: &str, offset: usize) -> Option<String> {
    let offset = offset.min(text.len());
    let start = text[..offset].rfind('\n').map_or(0, |i| i + 1);
    let end = text[offset..].find('\n').map_or(text.len(), |i| offset + i);
    let line = text[start..end].trim();
    let header = |l: &str| {
        let l = l.trim();
        l.strip_prefix('[')
            .and_then(|l| l.strip_suffix(']'))
            .map(|l| l.trim_matches(['[', ']']).trim().to_owned())
    };
    let table = text[..start].lines().rev().find_map(header);
    let path = match header(line) {
        Some(table) => table,
        None => {
            let key = line.split('=').next()?.trim();
            match table {
                Some(table) if !table.is_empty() => format!("{table}.{key}"),
                _ => key.to_owned(),
            }
        }
    };
    let plain = !path.is_empty()
        && path.len() <= 80
        && path
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'));
    plain.then_some(path)
}

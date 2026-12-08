//! What a resident answers to one IPC request, independent of the window system. The
//! platform residents lock their shared state, call `respond` and carry out the `Effects`.
use crate::{
    config::Config,
    events::Source,
    ipc::{Request, Response},
    queue::{Outcome, Queue},
};

/// The resident state a request reads or changes.
pub trait Controls {
    fn queue(&mut self) -> &mut Queue;
    fn warnings(&mut self) -> &mut crate::session_warnings::Warnings;
    fn paused(&self) -> bool;
    fn sounds(&self) -> bool;
    fn visuals(&self) -> bool;
    fn set_switches(&mut self, paused: bool, sounds: bool, visuals: bool);
    /// Called for each event the queue accepted as a new card, for the messenger sinks. It must
    /// return at once; the default hands it to the resident's sinks (`crate::forward`).
    fn forward(&mut self, event: &crate::events::Event) {
        crate::forward::submit(event);
    }
    /// Called for each valid agent event, activity included, for the desk HUD. It must return at
    /// once; the default hands it to the resident's HUD (`crate::hud_service`).
    fn hud(&mut self, event: &crate::events::Event) {
        crate::hud_service::observe(event);
    }
}

/// The state every resident shares between its event loop and its IPC listener; `ext` carries what
/// only one platform needs (the Windows resident stores the raw handle of its window there).
pub struct Shared<T = ()> {
    pub queue: Queue,
    pub warnings: crate::session_warnings::Warnings,
    pub paused: bool,
    pub sounds: bool,
    pub visuals: bool,
    pub ext: T,
}

impl<T> Shared<T> {
    /// A resident's starting state: an empty queue, not paused, switches as configured.
    pub fn new(config: &Config, ext: T) -> Self {
        Self {
            queue: Queue::new(64, config.general.deduplicate_ms),
            warnings: Default::default(),
            paused: false,
            sounds: config.sounds.enabled,
            visuals: config.notifications.enabled,
            ext,
        }
    }
}

impl<T> Shared<T> {
    /// Whether the resident must wake up by itself: a session warning or a held permission
    /// request is due later. The one predicate all three residents ask.
    pub fn has_deadline(&self) -> bool {
        self.warnings.has_deadline() || self.queue.has_held()
    }
}

impl<T> Controls for Shared<T> {
    fn queue(&mut self) -> &mut Queue {
        &mut self.queue
    }
    fn warnings(&mut self) -> &mut crate::session_warnings::Warnings {
        &mut self.warnings
    }
    fn paused(&self) -> bool {
        self.paused
    }
    fn sounds(&self) -> bool {
        self.sounds
    }
    fn visuals(&self) -> bool {
        self.visuals
    }
    fn set_switches(&mut self, paused: bool, sounds: bool, visuals: bool) {
        (self.paused, self.sounds, self.visuals) = (paused, sounds, visuals);
    }
}

/// Called by native loops even when the presentation queue is empty.
pub fn tick(state: &mut impl Controls, settings: &Config, now: u64) {
    // A held permission request is admitted like any event, which a pause does not stop.
    for event in state.queue().release_due(now) {
        state.forward(&event);
    }
    let paused = state.paused();
    if paused {
        return;
    }
    state.warnings().due(now, false);
    for event in state.warnings().pending() {
        deliver_warning(event, state, settings, now);
    }
}

fn deliver_warning(
    event: crate::events::Event,
    state: &mut impl Controls,
    settings: &Config,
    now: u64,
) {
    let (response, _) = respond(
        Request::Event {
            event: event.clone(),
        },
        state,
        settings,
        now,
    );
    let accepted = matches!(response, Response::Accepted);
    if state.warnings().admission(&event, accepted) {
        crate::operational_log::log(crate::operational_log::Record::QueueRejected);
    }
}

/// Whether an idle resident, with nothing shown, still has to wake up on its own: a usage source
/// (Codex or Claude) refreshes the tray icon and tooltip, and a session warning has a deadline.
/// Without any, it blocks until an event arrives. Shared by the Windows timer and the macOS wait, so
/// they cannot disagree about which usage sources count (AH-232).
pub fn idle_poll_needed(codex_usage: bool, claude_usage: bool, has_deadline: bool) -> bool {
    codex_usage || claude_usage || has_deadline
}

/// Why Apply did not start a replacement resident: the configuration it would run cannot be loaded.
#[derive(Debug)]
pub struct ApplyError(String);

impl ApplyError {
    /// What to tell the user: the running resident stays, and why. The load error follows on a
    /// second line; a notice card folds it into one.
    pub fn message(&self) -> String {
        format!(
            "Apply cancelled; the running configuration stays active.\n{}",
            self.0
        )
    }
}

impl std::fmt::Display for ApplyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Loads the configuration a replacement resident would start with. A replacement that cannot load
/// it would exit silently and leave no resident, so Apply validates first and keeps the running one;
/// a refusal is logged here, once, with the fixed code only (never the error text or the path). The
/// three residents call this instead of each deciding, saying and logging it themselves (AH-233).
pub fn apply_outcome(path: &std::path::Path) -> Result<Config, ApplyError> {
    Config::load(path, true).map_err(|error| {
        crate::operational_log::log(crate::operational_log::Record::InvalidConfiguration);
        ApplyError(error)
    })
}

/// How long an aHerald notice card stays, before its fade-out.
pub const NOTICE_MS: u64 = 8000;

/// What the caller still has to do after the response was decided.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Effects {
    /// Stop the resident.
    pub quit: bool,
    /// Wake the presentation loop: the queue changed or the resident is stopping.
    pub wake: bool,
    /// The queue refused a valid event; log it once the state lock is released.
    pub rejected: bool,
    /// An untrusted input failed validation; never include its contents in diagnostics.
    pub invalid: bool,
    /// A valid event produced no card on purpose; log why (`disabled`, `duplicate`, `obsolete`)
    /// once the state lock is released.
    pub dropped: Option<&'static str>,
}

/// What the caller of [`apply`] still has to do for a tray command, on its own window system.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effect {
    /// A switch (sound, pop-up, pause, a warning) changed: refresh whatever shows it, such as
    /// the configuration copy or the tray's check marks, from the state.
    SwitchesChanged,
    /// Muting or pausing silences what is playing.
    CancelAudio,
    /// Sound is on again: the next sound starts with a fresh cancel flag.
    ResumeAudio,
    /// The card on screen must be drawn again.
    Redraw,
    ToggleMessenger,
    /// Pauses or resumes the desk HUD.
    ToggleHud,
    OpenConfig,
    /// Apply was refused: say this on a notice card; the running resident stays.
    ShowNotice(String),
    /// Apply was accepted: start the replacement resident (`test` shows the test cards).
    Restart {
        test: bool,
    },
    Quit,
    /// The usage line of Claude (`claude`) or Codex was chosen.
    ShowUsage {
        claude: bool,
    },
    ShowAbout,
}

/// What a tray command does to the resident's state, and the effects left for the window system.
/// `now` is the resident clock in milliseconds. The state changes here; nothing else does.
pub fn apply(
    command: crate::tray_menu::Command,
    state: &mut impl Controls,
    config_path: &std::path::Path,
    now: u64,
) -> Vec<Effect> {
    use crate::{events::Kind, tray_menu::Command as C};
    match command {
        C::Sound | C::Visual | C::Pause | C::ContextWarnings | C::IdleWarnings => {
            let paused = state.paused();
            state.queue().tick(now, paused);
            let (mut paused, mut sounds, mut visuals) =
                (state.paused(), state.sounds(), state.visuals());
            match command {
                C::Sound => sounds = !sounds,
                C::Visual => visuals = !visuals,
                C::Pause => paused = !paused,
                _ => {
                    let kind = if command == C::ContextWarnings {
                        Kind::ContextWarning
                    } else {
                        Kind::IdleWarning
                    };
                    let enabled = !state.warnings().enabled(kind);
                    state.warnings().set_enabled(kind, enabled);
                }
            }
            state.set_switches(paused, sounds, visuals);
            let audio = if !sounds || paused {
                Effect::CancelAudio
            } else {
                Effect::ResumeAudio
            };
            vec![Effect::SwitchesChanged, audio, Effect::Redraw]
        }
        C::Messenger => vec![Effect::ToggleMessenger],
        C::Hud => vec![Effect::ToggleHud],
        C::Config => vec![Effect::OpenConfig],
        // A replacement that cannot load its configuration would exit silently and leave no
        // resident: validate first and keep the running one.
        C::Apply | C::ApplyTest => match apply_outcome(config_path) {
            Err(error) => vec![Effect::ShowNotice(error.message())],
            Ok(_) => vec![Effect::Restart {
                test: command == C::ApplyTest,
            }],
        },
        C::Exit => vec![Effect::Quit],
        C::CodexSummary | C::ClaudeSummary => vec![Effect::ShowUsage {
            claude: command == C::ClaudeSummary,
        }],
        C::About => vec![Effect::ShowAbout],
    }
}

/// Carries out [`Effect::CancelAudio`] and [`Effect::ResumeAudio`] on the resident's cancel flag.
pub fn apply_audio_effect(
    effect: &Effect,
    cancel: &mut std::sync::Arc<std::sync::atomic::AtomicBool>,
) {
    use std::sync::atomic::{AtomicBool, Ordering};
    match effect {
        Effect::CancelAudio => cancel.store(true, Ordering::Release),
        Effect::ResumeAudio if cancel.load(Ordering::Acquire) => {
            *cancel = std::sync::Arc::new(AtomicBool::new(false));
        }
        _ => {}
    }
}

/// [`Effect::OpenConfig`]: the editor may block, so it runs on its own thread; a failure is said
/// on a card because the resident has no console.
pub fn open_configuration(path: &std::path::Path) {
    let path = path.to_owned();
    std::thread::spawn(move || {
        if let Err(error) = crate::shell::edit_configuration(&path) {
            crate::notice::post(&error);
            eprintln!("aHerald: {error}");
        }
    });
}

/// [`Effect::Restart`]: starts the replacement with `launch` on its own thread and runs `stopped`
/// once it is up; a failure is said on a card.
pub fn restart(
    test: bool,
    launch: fn(bool) -> Result<(), String>,
    stopped: impl FnOnce() + Send + 'static,
) {
    std::thread::spawn(move || match launch(test) {
        Ok(()) => stopped(),
        Err(error) => {
            crate::notice::post(&format!("Apply failed: {error}"));
            eprintln!("aHerald: {error}");
        }
    });
}

/// Failure episodes belong to one listener. Status polling does not constitute recovery.
#[derive(Default)]
pub struct Diagnostics {
    invalid: bool,
    full: bool,
}
impl Diagnostics {
    pub fn record(&mut self, response: &Response, effects: Effects) {
        use crate::operational_log::{Record, log};
        if effects.invalid && !self.invalid {
            log(Record::InputRejected);
        }
        if effects.rejected && !self.full {
            log(Record::QueueRejected);
        }
        if matches!(response, Response::Accepted) {
            self.invalid = false;
            self.full = false;
        } else {
            self.invalid |= effects.invalid;
            self.full |= effects.rejected;
        }
        if let Some(reason) = effects.dropped {
            log(Record::EventDropped(reason));
        }
    }
}

fn invalid() -> (Response, Effects) {
    (
        Response::Rejected,
        Effects {
            invalid: true,
            ..Effects::default()
        },
    )
}

/// A completed Codex model request as activity of its session, turn and agent; `None` when an
/// id is invalid.
fn codex_progress(
    session_id: &str,
    turn_id: Option<String>,
    agent_id: Option<String>,
) -> Option<crate::events::Event> {
    let mut event = crate::events::Event::demo("turn_complete").ok()?;
    event.source = Source::CodexHook;
    event.session_id = Some(session_id.to_owned());
    event.turn_id = turn_id;
    event.agent_id = agent_id;
    event.activity = true;
    event.validate().ok()?;
    Some(event)
}

/// Activity settles idle reminders and an external harness's waits; it is never a card.
/// Keeps the custom title a Claude hook reported (AH-364): Claude Desktop runs no statusLine,
/// so this is how its sessions get names. Cards and the HUD read it like a statusLine name.
fn remember_claude_title(event: &crate::events::Event) {
    let (Some(name), Some(id)) = (&event.session_name, &event.session_id) else {
        return;
    };
    if event.source != Source::ClaudeHook {
        return;
    }
    let name = crate::statusline::with_store(|store| {
        store.name_session(id.clone(), name);
        store.name(id).map(str::to_owned)
    });
    if let Some(name) = name {
        crate::hud_service::session_name("claude", id, &name);
    }
}

fn observe_activity(
    event: &crate::events::Event,
    state: &mut impl Controls,
    settings: &Config,
    now: u64,
) {
    state.hud(event);
    state.warnings().observe(event, settings, now);
    state.queue().clear_session_warnings(event);
    state.queue().observe_activity(event);
}

/// Puts aHerald's own notices into the resident's queue (see `notice::install`). `wake` runs
/// with the state locked, after a notice was queued, and wakes the presentation loop.
pub fn notice_sink<S: Controls + Send + 'static>(
    state: std::sync::Arc<std::sync::Mutex<S>>,
    settings: Config,
    start: std::time::Instant,
    wake: impl Fn(&S) + Send + Sync + 'static,
) -> impl Fn(crate::events::Event) + Send + Sync + 'static {
    let diagnostics = std::sync::Mutex::new(Diagnostics::default());
    move |event| {
        let Ok(mut state) = state.lock() else { return };
        let now = start.elapsed().as_millis().min(u64::MAX as u128) as u64;
        let (response, effects) = respond(Request::Event { event }, &mut *state, &settings, now);
        if effects.wake {
            wake(&state);
        }
        drop(state);
        diagnostics
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .record(&response, effects);
    }
}

/// How the `[remote]` listener hands an event to this resident: the decision the local pipe
/// makes, on the caller's thread. `wake` runs with the state locked, after the queue changed.
pub fn remote_deliver<S: Controls + Send + 'static>(
    state: std::sync::Arc<std::sync::Mutex<S>>,
    settings: Config,
    start: std::time::Instant,
    wake: impl Fn(&S) + Send + Sync + 'static,
) -> crate::remote::Deliver {
    let diagnostics = std::sync::Mutex::new(Diagnostics::default());
    std::sync::Arc::new(move |request| {
        let Ok(mut state) = state.lock() else {
            return Response::Rejected;
        };
        let now = start.elapsed().as_millis().min(u64::MAX as u128) as u64;
        let (response, effects) = respond(request, &mut *state, &settings, now);
        if effects.wake {
            wake(&state);
        }
        drop(state);
        diagnostics
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .record(&response, effects);
        response
    })
}

/// The last unparsed answer of `source`, or why there is none.
fn raw_output(source: crate::ipc::RawSource, settings: &Config) -> Response {
    use crate::{agent::Agent, ipc::RawSource};
    let unix = crate::usage_service::unix_now();
    let found = |note: &str, at: i64, body: &str| Response::RawOutput {
        found: true,
        note: note.to_owned(),
        age_secs: unix.saturating_sub(at).max(0) as u64,
        body: body.to_owned(),
    };
    let missing = |note: &str| Response::RawOutput {
        found: false,
        note: note.to_owned(),
        age_secs: 0,
        body: String::new(),
    };
    let usage =
        |agent: Agent, enabled: bool, setting: &str| match crate::usage_service::last_raw(agent) {
            Some((note, at, body)) => found(&note, at, &body),
            None if enabled => {
                missing("no answer received yet; usage is refreshed every few minutes")
            }
            None => missing(&format!(
                "usage is off; set {setting} enabled = true and apply"
            )),
        };
    match source {
        RawSource::CodexUsage => usage(Agent::Codex, settings.codex.usage.enabled, "[codex.usage]"),
        RawSource::ClaudeUsage => usage(
            Agent::Claude,
            settings.claude.usage.enabled,
            "[claude.usage]",
        ),
        RawSource::ClaudeStatusLine => crate::statusline::with_store(|store| match store.raw() {
            Some((body, at)) => found("statusLine payload", at, body),
            None => missing(
                "no statusLine report yet; install the wrapper (aherald --install-statusline) \
                 and use Claude Code",
            ),
        }),
    }
}

fn dropped(why: &'static str) -> Effects {
    Effects {
        dropped: Some(why),
        ..Effects::default()
    }
}

/// Decides the answer to `request`. `now` is the resident's clock in milliseconds.
pub fn respond(
    request: Request,
    state: &mut impl Controls,
    settings: &Config,
    now: u64,
) -> (Response, Effects) {
    let answer = respond_with_focus(request, state, settings, now, crate::focus::observe);
    for _ in 0..state.queue().take_auto_resolved() {
        crate::operational_log::log(crate::operational_log::Record::EventDropped(
            "auto_resolved",
        ));
    }
    answer
}

fn respond_with_focus(
    request: Request,
    state: &mut impl Controls,
    settings: &Config,
    now: u64,
    observe: impl Fn(&crate::events::Event, &Config) -> crate::focus::Evidence,
) -> (Response, Effects) {
    match request {
        Request::Status => (
            Response::Status {
                pid: std::process::id(),
                queued: state.queue().items().len(),
                paused: state.paused(),
                sounds: state.sounds(),
                visuals: state.visuals(),
            },
            Effects::default(),
        ),
        Request::StatusLine { report, raw } => {
            // The wrapper already validated the payload, but the pipe is untrusted input.
            if report.session_id.is_empty()
                || report.session_id.len() > 256
                || report.session_id.chars().any(char::is_control)
            {
                return invalid();
            }
            let warning = state.warnings().context(
                crate::agent::Agent::Claude,
                &report.session_id,
                report.context_tokens,
                settings,
            );
            let session_id = report.session_id.clone();
            let name = crate::statusline::with_store(|store| {
                let now = crate::usage_service::unix_now();
                store.record(report, now);
                if let Some(raw) = raw {
                    store.record_raw(raw, now);
                }
                store.name(&session_id).map(str::to_owned)
            });
            // The HUD looked the name up at the session's first event; a later one or a rename
            // reaches it here (AH-346).
            if let Some(name) = name {
                crate::hud_service::session_name("claude", &session_id, &name);
            }
            if let Some(event) = warning {
                deliver_warning(event, state, settings, now);
                return (
                    Response::Accepted,
                    Effects {
                        wake: true,
                        ..Effects::default()
                    },
                );
            }
            (Response::Accepted, Effects::default())
        }
        Request::RawOutput { source } => (raw_output(source, settings), Effects::default()),
        Request::HudShow { show, id } => (
            Response::HudShow {
                show: crate::hud_service::show_reply(show, id),
            },
            Effects::default(),
        ),
        Request::HudDiag { id, from } => (
            Response::HudDiag {
                diag: crate::hud_service::diag_reply(id, from),
            },
            Effects::default(),
        ),
        Request::HudShot { id } => (
            Response::HudShot {
                shot: crate::hud_service::shot_reply(id),
            },
            Effects::default(),
        ),
        Request::CodexContext { report } => {
            if !report.valid() {
                return invalid();
            }
            let Some(progress) = codex_progress(&report.session_id, report.turn_id.clone(), None)
            else {
                return invalid();
            };
            observe_activity(&progress, state, settings, now);
            if let Some(event) = state.warnings().context(
                crate::agent::Agent::Codex,
                &report.session_id,
                Some(report.tokens),
                settings,
            ) {
                deliver_warning(event, state, settings, now);
            }
            (
                Response::Accepted,
                Effects {
                    wake: true,
                    ..Effects::default()
                },
            )
        }
        Request::CodexProgress {
            session_id,
            turn_id,
            agent_id,
        } => {
            let Some(progress) = codex_progress(&session_id, turn_id, agent_id) else {
                return invalid();
            };
            observe_activity(&progress, state, settings, now);
            (
                Response::Accepted,
                Effects {
                    wake: true,
                    ..Effects::default()
                },
            )
        }
        Request::Quit => (
            Response::Bye,
            Effects {
                quit: true,
                wake: true,
                ..Effects::default()
            },
        ),
        Request::Event { event } => {
            if event.validate().is_err() {
                return invalid();
            }
            remember_claude_title(&event);
            if event.activity {
                observe_activity(&event, state, settings, now);
                return (
                    Response::Accepted,
                    Effects {
                        wake: true,
                        ..Effects::default()
                    },
                );
            }
            state.hud(&event);
            state.warnings().observe(&event, settings, now);
            state.queue().clear_session_warnings(&event);
            if event.source == Source::App {
                // The settings of the events belong to the agents: a notice is always shown.
                let duration = NOTICE_MS.saturating_add(settings.notifications.fade_out_ms);
                return if state.queue().push(event, now, duration).is_accepted() {
                    (
                        Response::Accepted,
                        Effects {
                            wake: true,
                            ..Effects::default()
                        },
                    )
                } else {
                    (
                        Response::Rejected,
                        Effects {
                            rejected: true,
                            ..Effects::default()
                        },
                    )
                };
            }
            let setting = &settings.events[event.kind];
            if !setting.enabled {
                // A disabled kind shows nothing but still ends its turn's waits.
                state.queue().observe_terminal(&event);
                return (
                    Response::Accepted,
                    Effects {
                        wake: state.warnings().has_deadline() || event.ended,
                        dropped: Some("disabled"),
                        ..Effects::default()
                    },
                );
            }
            let duration = if setting.duration_ms == 0 {
                0
            } else {
                setting
                    .duration_ms
                    .saturating_add(settings.notifications.fade_out_ms)
            };
            let outputs = crate::focus::outputs(settings, observe(&event, settings));
            let accepted = event.clone();
            let delay_ms = settings.codex.permission_delay_sec.saturating_mul(1000);
            match state
                .queue()
                .push_with_delay(event, now, duration, outputs, delay_ms)
            {
                Outcome::Full | Outcome::Invalid => (
                    Response::Rejected,
                    Effects {
                        rejected: true,
                        ..Effects::default()
                    },
                ),
                Outcome::Duplicate => (Response::Accepted, dropped("duplicate")),
                Outcome::Obsolete => (Response::Accepted, dropped("obsolete")),
                Outcome::Held => (
                    Response::Accepted,
                    Effects {
                        wake: true,
                        ..Effects::default()
                    },
                ),
                outcome @ (Outcome::Queued | Outcome::Resolved) => {
                    if outcome == Outcome::Queued {
                        state.forward(&accepted);
                    }
                    (
                        Response::Accepted,
                        Effects {
                            wake: true,
                            ..Effects::default()
                        },
                    )
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_new_resident_state_follows_the_configured_switches_and_keeps_its_extra() {
        let mut config = Config::default();
        config.sounds.enabled = false;
        config.notifications.enabled = true;
        let mut shared = Shared::new(&config, 42_isize);
        assert_eq!(shared.ext, 42);
        assert!(!shared.paused() && !shared.sounds() && shared.visuals());
        assert!(shared.queue().selected().is_none());
        shared.set_switches(true, true, false);
        assert!(shared.paused() && shared.sounds() && !shared.visuals());
    }

    #[test]
    fn an_idle_resident_polls_for_usage_or_a_warning_deadline_and_for_nothing_else() {
        for codex_usage in [false, true] {
            for claude_usage in [false, true] {
                for has_deadline in [false, true] {
                    assert_eq!(
                        idle_poll_needed(codex_usage, claude_usage, has_deadline),
                        codex_usage || claude_usage || has_deadline,
                        "codex {codex_usage}, claude {claude_usage}, deadline {has_deadline}"
                    );
                }
            }
        }
        // The case that macOS got wrong: Claude usage alone keeps the tray fresh.
        assert!(idle_poll_needed(false, true, false));
        assert!(!idle_poll_needed(false, false, false));
    }

    use super::*;
    use crate::events::Event;

    struct State {
        queue: Queue,
        warnings: crate::session_warnings::Warnings,
        paused: bool,
        sounds: bool,
        visuals: bool,
        forwarded: Vec<Event>,
        hud: Vec<Event>,
    }
    impl Controls for State {
        fn forward(&mut self, event: &Event) {
            self.forwarded.push(event.clone());
        }
        fn hud(&mut self, event: &Event) {
            self.hud.push(event.clone());
        }
        fn warnings(&mut self) -> &mut crate::session_warnings::Warnings {
            &mut self.warnings
        }
        fn queue(&mut self) -> &mut Queue {
            &mut self.queue
        }
        fn paused(&self) -> bool {
            self.paused
        }
        fn sounds(&self) -> bool {
            self.sounds
        }
        fn visuals(&self) -> bool {
            self.visuals
        }
        fn set_switches(&mut self, paused: bool, sounds: bool, visuals: bool) {
            (self.paused, self.sounds, self.visuals) = (paused, sounds, visuals);
        }
    }
    fn state(capacity: usize) -> State {
        State {
            queue: Queue::new(capacity, 0),
            warnings: Default::default(),
            paused: true,
            sounds: false,
            visuals: true,
            forwarded: Vec::new(),
            hud: Vec::new(),
        }
    }
    fn event(kind: &str) -> Event {
        Event::demo(kind).unwrap()
    }
    fn send(state: &mut State, settings: &Config, event: Event) -> (Response, Effects) {
        respond(Request::Event { event }, state, settings, 7)
    }

    fn hook(kind: &str, session: &str) -> Event {
        let mut event = event(kind);
        event.source = Source::ClaudeHook;
        event.session_id = Some(session.into());
        event
    }

    #[test]
    fn activity_waits_and_turn_ends_reach_the_hud_even_when_their_card_is_off() {
        let mut state = state(8);
        let mut settings = Config::default();
        settings.events[crate::events::Kind::TurnComplete].enabled = false;
        let mut activity = hook("turn_complete", "s1");
        activity.activity = true;
        for event in [
            activity,
            hook("permission_required", "s1"),
            hook("turn_complete", "s1"),
        ] {
            send(&mut state, &settings, event);
        }
        let kinds: Vec<_> = state.hud.iter().map(|e| (e.kind, e.activity)).collect();
        use crate::events::Kind::*;
        assert_eq!(
            kinds,
            [
                (TurnComplete, true),
                (PermissionRequired, false),
                (TurnComplete, false)
            ]
        );
    }

    #[test]
    fn codex_progress_reaches_the_hud_as_activity() {
        let mut state = state(8);
        let request = Request::CodexProgress {
            session_id: "c1".into(),
            turn_id: Some("t1".into()),
            agent_id: None,
        };
        respond(request, &mut state, &Config::default(), 7);
        assert_eq!(state.hud.len(), 1);
        assert!(state.hud[0].activity);
    }

    #[test]
    fn an_invalid_event_does_not_reach_the_hud() {
        let mut state = state(8);
        let mut bad = hook("turn_complete", "s1");
        bad.session_id = Some("\u{7}".into());
        send(&mut state, &Config::default(), bad);
        assert!(state.hud.is_empty());
    }

    #[test]
    fn only_a_card_the_queue_accepted_is_forwarded_once() {
        let settings = Config::default();
        let mut s = state(8);
        send(&mut s, &settings, hook("input_required", "a"));
        assert_eq!(s.forwarded.len(), 1);
        assert_eq!(s.forwarded[0].kind.name(), "input_required");
    }

    #[test]
    fn a_disabled_kind_a_full_queue_and_an_aherald_notice_are_not_forwarded() {
        let mut settings = Config::default();
        settings.events[crate::events::Kind::TurnComplete].enabled = false;
        let mut s = state(1);
        send(&mut s, &settings, hook("turn_complete", "a"));
        assert!(s.forwarded.is_empty(), "disabled kind");
        send(&mut s, &settings, hook("permission_required", "a"));
        send(&mut s, &settings, hook("permission_required", "b"));
        assert_eq!(s.forwarded.len(), 1, "the second did not fit the queue");
        send(&mut s, &settings, Event::notice("a problem"));
        assert_eq!(s.forwarded.len(), 1, "an aHerald notice is not forwarded");
    }

    #[test]
    fn activity_and_a_repeated_wait_for_the_same_request_are_not_forwarded() {
        let settings = Config::default();
        let mut s = state(8);
        let mut activity = hook("turn_complete", "a");
        activity.activity = true;
        send(&mut s, &settings, activity);
        assert!(s.forwarded.is_empty(), "activity is evidence, never a card");
        let mut s = State {
            queue: Queue::new(8, 60_000),
            ..state(8)
        };
        send(&mut s, &settings, hook("permission_required", "a"));
        send(&mut s, &settings, hook("permission_required", "a"));
        assert_eq!(s.forwarded.len(), 1, "a duplicate is not a new card");
    }

    #[test]
    fn focused_output_decisions_survive_admission_and_preserve_terminal_evidence() {
        use crate::focus::{Evidence, Outputs, Session};
        for visual in [false, true] {
            for sound in [false, true] {
                for focused in [None, Some(false), Some(true)] {
                    for session in [Session::Same, Session::Different, Session::Unknown] {
                        let mut settings = Config::default();
                        settings.notifications.suppress_when_focused = visual;
                        settings.sounds.suppress_when_focused = sound;
                        let mut s = state(8);
                        let mut wait = event("permission_required");
                        wait.source = Source::ClaudeHook;
                        wait.session_id = Some("session-a".into());
                        let evidence = Evidence {
                            window_focused: focused,
                            session,
                        };
                        let (response, _) = respond_with_focus(
                            Request::Event { event: wait },
                            &mut s,
                            &settings,
                            0,
                            |_, _| evidence,
                        );
                        assert!(matches!(response, Response::Accepted));
                        let expected = if focused == Some(true) && session == Session::Same {
                            Outputs {
                                window: !visual,
                                sound: !sound,
                            }
                        } else {
                            Outputs::default()
                        };
                        assert_eq!(s.queue.items()[0].outputs, expected);
                        let fresh = s.queue.take_unannounced(8);
                        assert_eq!(fresh.len(), usize::from(expected.sound));
                        assert_eq!(s.queue.visible_count(), usize::from(expected.window));
                        assert!(s.queue.take_unannounced(8).is_empty());
                        let mut end = event("turn_complete");
                        end.source = Source::ClaudeHook;
                        end.session_id = Some("session-a".into());
                        // Focus changes cannot resurrect the hidden wait; matching terminal
                        // evidence clears it even if the completion kind is disabled.
                        settings.events[crate::events::Kind::TurnComplete].enabled = false;
                        send(&mut s, &settings, end);
                        assert!(s.queue.items().is_empty());
                    }
                }
            }
        }
    }

    /// AH-347: the screenshot request is answered at once with the HUD's state and leaves the queue
    /// alone; with `[hud]` off it says so.
    #[test]
    fn a_hud_screenshot_request_is_answered_at_once_without_touching_the_queue() {
        use crate::hud_shot::{Failure, ShotReply};
        let mut s = state(8);
        let settings = Config::default();
        for id in [None, Some(1)] {
            let (response, effects) = respond(Request::HudShot { id }, &mut s, &settings, 0);
            match response {
                Response::HudShot { shot } => assert_eq!(
                    shot,
                    ShotReply::Failed {
                        failure: Failure::Off
                    }
                ),
                other => panic!("{other:?}"),
            }
            assert_eq!(effects, Effects::default());
        }
        assert!(s.queue.items().is_empty());
    }

    #[test]
    fn status_reports_the_process_the_queue_and_the_switches() {
        let mut s = state(8);
        let settings = Config::default();
        send(&mut s, &settings, event("turn_complete"));
        let (response, effects) = respond(Request::Status, &mut s, &settings, 0);
        match response {
            Response::Status {
                pid,
                queued,
                paused,
                sounds,
                visuals,
            } => {
                assert_eq!(pid, std::process::id());
                assert_eq!((queued, paused, sounds, visuals), (1, true, false, true));
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(effects, Effects::default());
    }

    #[test]
    fn session_warning_retries_context_and_idle_after_the_queue_has_room() {
        use crate::events::{Kind, Source};
        let settings = Config::parse(
            "[claude.warnings]\nidle_enabled=true\ncontext_tokens=100\nidle_minutes=1",
            std::path::Path::new("."),
        )
        .unwrap();
        for context in [true, false] {
            let mut s = state(1);
            s.paused = false;
            let mut wait = Event::demo("permission_required").unwrap();
            wait.source = Source::ClaudeHook;
            wait.session_id = Some("other-session".into());
            respond(Request::Event { event: wait }, &mut s, &settings, 0);
            if context {
                let report = crate::statusline::parse(br#"{"session_id":"full-queue","context_window":{"current_usage":{"input_tokens":101,"cache_read_input_tokens":0,"cache_creation_input_tokens":0}}}"#).unwrap();
                respond(
                    Request::StatusLine { report, raw: None },
                    &mut s,
                    &settings,
                    0,
                );
            } else {
                let mut stop = Event::demo("turn_complete").unwrap();
                stop.source = Source::ClaudeHook;
                stop.session_id = Some("full-queue".into());
                respond(Request::Event { event: stop }, &mut s, &settings, 0);
                tick(&mut s, &settings, 60_001);
            }
            assert_eq!(s.queue.items().len(), 1);
            s.queue.dismiss();
            tick(&mut s, &settings, 60_002);
            assert_eq!(
                s.queue.items().len(),
                1,
                "a full queue must not consume the warning"
            );
            assert_eq!(
                s.queue.items()[0].event.kind,
                if context {
                    Kind::ContextWarning
                } else {
                    Kind::IdleWarning
                }
            );
            s.queue.dismiss();
            tick(&mut s, &settings, 120_000);
            assert!(
                s.queue.items().is_empty(),
                "delivered warning must not repeat"
            );
        }
    }

    #[test]
    fn session_warning_resident_arms_even_with_completion_disabled_and_wakes_on_activity() {
        use crate::events::{Kind, Source};
        let settings = Config::parse(
            "[claude.warnings]\nidle_enabled=true\nidle_minutes=1\n[events.turn_complete]\nenabled=false",
            std::path::Path::new("."),
        )
        .unwrap();
        let mut s = state(8);
        s.paused = false;
        let mut completion = Event::demo("turn_complete").unwrap();
        completion.source = Source::ClaudeHook;
        completion.session_id = Some("s".into());
        let (_, effects) = respond(
            Request::Event {
                event: completion.clone(),
            },
            &mut s,
            &settings,
            0,
        );
        assert!(
            effects.wake,
            "an empty native loop must arm its deadline timer"
        );
        assert!(s.queue.items().is_empty());
        tick(&mut s, &settings, 60_000);
        assert!(s.queue.items().is_empty());
        tick(&mut s, &settings, 60_001);
        assert_eq!(s.queue.items().len(), 1);
        assert_eq!(s.queue.items()[0].event.kind, Kind::IdleWarning);
        assert_eq!(s.queue.items()[0].event.session_id.as_deref(), Some("s"));
        completion.activity = true;
        respond(
            Request::Event { event: completion },
            &mut s,
            &settings,
            70_000,
        );
        assert!(
            s.queue.items().is_empty(),
            "new activity dismisses a stale idle reminder"
        );
    }

    #[test]
    fn session_warning_context_report_queues_warning_and_keeps_session_name() {
        use crate::events::Kind;
        let settings = Config::parse(
            "[claude.warnings]\ncontext_tokens=100",
            std::path::Path::new("."),
        )
        .unwrap();
        let mut s = state(8);
        let report = crate::statusline::parse(br#"{"session_id":"context-resident-test","session_name":"Example","context_window":{"current_usage":{"input_tokens":101,"cache_read_input_tokens":0,"cache_creation_input_tokens":0}}}"#).unwrap();
        let (reply, effects) = respond(
            Request::StatusLine {
                report: report.clone(),
                raw: None,
            },
            &mut s,
            &settings,
            0,
        );
        assert!(matches!(reply, Response::Accepted));
        assert!(effects.wake);
        assert_eq!(s.queue.items()[0].event.kind, Kind::ContextWarning);
        respond(
            Request::StatusLine { report, raw: None },
            &mut s,
            &settings,
            1,
        );
        assert_eq!(s.queue.items().len(), 1);
        assert_eq!(
            crate::statusline::with_store(|s| s.name("context-resident-test").map(str::to_owned)),
            Some("Example".into())
        );
    }

    #[test]
    fn codex_context_ipc_queues_once_and_rejects_invalid_identity() {
        let settings = Config::parse(
            "[codex.warnings]\ncontext_tokens=100",
            std::path::Path::new("."),
        )
        .unwrap();
        let mut s = state(8);
        let report = crate::codex_context::Report {
            session_id: "codex-context-test".into(),
            tokens: 101,
            turn_id: None,
        };
        let request = Request::CodexContext {
            report: report.clone(),
        };
        let frame = crate::ipc::encode(&request).unwrap();
        let request = crate::ipc::decode(&frame).unwrap();
        let (reply, effects) = respond(request, &mut s, &settings, 0);
        assert!(matches!(reply, Response::Accepted));
        assert!(effects.wake);
        assert_eq!(
            s.queue.items()[0].event.kind,
            crate::events::Kind::ContextWarning
        );
        assert_eq!(s.queue.items()[0].event.source, Source::CodexHook);
        respond(Request::CodexContext { report }, &mut s, &settings, 1);
        assert_eq!(s.queue.items().len(), 1);
        let (reply, _) = respond(
            Request::CodexContext {
                report: crate::codex_context::Report {
                    session_id: "".into(),
                    tokens: 200,
                    turn_id: None,
                },
            },
            &mut s,
            &settings,
            2,
        );
        assert!(matches!(reply, Response::Rejected));
        assert_eq!(s.queue.items().len(), 1);
    }

    /// A `codex_progress` request as a newer hook sends it.
    fn progress(json: serde_json::Value) -> Request {
        serde_json::from_value(json).expect("codex_progress is a request")
    }

    #[test]
    fn codex_progress_dismisses_its_sessions_idle_reminder() {
        use crate::events::Kind;
        let settings = Config::parse(
            "[codex.warnings]\nidle_enabled=true\nidle_minutes=1\n[events.turn_complete]\nenabled=false",
            std::path::Path::new("."),
        )
        .unwrap();
        let mut s = state(8);
        s.paused = false;
        let mut completion = Event::demo("turn_complete").unwrap();
        completion.source = Source::CodexHook;
        completion.session_id = Some("s".into());
        respond(Request::Event { event: completion }, &mut s, &settings, 0);
        tick(&mut s, &settings, 60_001);
        assert_eq!(s.queue.items()[0].event.kind, Kind::IdleWarning);
        let (reply, effects) = respond(
            progress(
                serde_json::json!({"operation":"codex_progress","session_id":"s","turn_id":"t"}),
            ),
            &mut s,
            &settings,
            70_000,
        );
        assert!(matches!(reply, Response::Accepted));
        assert!(effects.wake);
        assert!(s.queue.items().is_empty(), "progress is new activity");
    }

    #[test]
    fn codex_progress_with_a_hostile_identity_is_rejected() {
        let settings = Config::default();
        for json in [
            serde_json::json!({"operation":"codex_progress","session_id":""}),
            serde_json::json!({"operation":"codex_progress","session_id":"s","turn_id":"a\u{7}"}),
            serde_json::json!({"operation":"codex_progress","session_id":"s","agent_id":"x".repeat(257)}),
        ] {
            let (reply, _) = respond(progress(json.clone()), &mut state(8), &settings, 0);
            assert!(matches!(reply, Response::Rejected), "{json}");
        }
    }

    #[test]
    fn quit_says_goodbye_and_asks_for_a_stop_and_a_wake() {
        let (response, effects) = respond(Request::Quit, &mut state(8), &Config::default(), 0);
        assert!(matches!(response, Response::Bye));
        assert_eq!(
            effects,
            Effects {
                quit: true,
                wake: true,
                ..Effects::default()
            }
        );
    }

    #[test]
    fn an_enabled_event_is_queued_and_wakes_the_loop() {
        let mut s = state(8);
        let (response, effects) = send(&mut s, &Config::default(), event("turn_complete"));
        assert!(matches!(response, Response::Accepted));
        assert_eq!(
            effects,
            Effects {
                wake: true,
                ..Effects::default()
            }
        );
        assert_eq!(s.queue.items().len(), 1);
    }

    fn external(harness: &str, kind: &str, session: &str) -> Event {
        crate::events::external_event(
            harness,
            Event::demo(kind).unwrap().kind,
            false,
            false,
            format!(r#"{{"session_id":"{session}"}}"#).as_bytes(),
        )
    }

    #[test]
    fn external_harness_events_queue_per_harness_and_resolve_by_session() {
        let settings = Config::default();
        let mut s = state(8);
        for harness in ["opencode", "pi"] {
            let (response, effects) = send(
                &mut s,
                &settings,
                external(harness, "permission_required", "s1"),
            );
            assert!(matches!(response, Response::Accepted), "{harness}");
            assert!(effects.wake);
        }
        assert_eq!(
            s.queue.items().len(),
            2,
            "the same session id in two harnesses"
        );

        // Resumed activity of one harness resolves only its own wait and still wakes the loop.
        let mut resumed = external("opencode", "turn_complete", "s1");
        resumed.activity = true;
        let (response, effects) = send(&mut s, &settings, resumed);
        assert!(matches!(response, Response::Accepted));
        assert!(effects.wake);
        let left: Vec<&str> = s
            .queue
            .items()
            .iter()
            .map(|i| i.event.source.agent_key())
            .collect();
        assert_eq!(left, ["pi"]);

        // The end of that turn resolves the other wait; a card of the turn itself is shown.
        send(&mut s, &settings, external("pi", "turn_complete", "s1"));
        let kinds: Vec<_> = s.queue.items().iter().map(|i| i.event.kind).collect();
        assert_eq!(kinds, [crate::events::Kind::TurnComplete]);
    }

    #[test]
    fn an_external_event_with_a_reserved_or_invalid_harness_is_rejected() {
        let mut s = state(8);
        for key in ["claude", "Bad Key", ""] {
            let mut event = external("opencode", "turn_complete", "s1");
            event.source = crate::events::Source::External(key.into());
            let (response, effects) = send(&mut s, &Config::default(), event);
            assert!(matches!(response, Response::Rejected), "{key:?}");
            assert!(!effects.wake);
        }
        assert!(s.queue.items().is_empty());
    }

    #[test]
    fn a_timed_event_lives_for_its_duration_plus_the_fade_and_a_persistent_one_forever() {
        let settings = Config::default();
        let mut s = state(8);
        send(&mut s, &settings, event("turn_complete"));
        send(&mut s, &settings, event("permission_required"));
        let fade = settings.notifications.fade_out_ms;
        let durations: Vec<(String, u64)> = s
            .queue
            .items()
            .iter()
            .map(|e| (e.event.kind.name().to_owned(), e.duration))
            .collect();
        assert_eq!(durations.len(), 2);
        for (kind, duration) in durations {
            let configured = settings.events[event(&kind).kind].duration_ms;
            let expected = if configured == 0 {
                0
            } else {
                configured + fade
            };
            assert_eq!(duration, expected, "{kind}");
        }
    }

    #[test]
    fn a_disabled_kind_shows_nothing_and_does_not_wake_the_loop() {
        let mut settings = Config::default();
        let kind = event("turn_complete").kind;
        settings.events[kind].enabled = false;
        let mut s = state(8);
        let (response, effects) = send(&mut s, &settings, event("turn_complete"));
        assert!(matches!(response, Response::Accepted));
        assert_eq!(
            effects,
            Effects {
                dropped: Some("disabled"),
                ..Effects::default()
            }
        );
        assert!(s.queue.items().is_empty());
    }

    #[test]
    fn a_disabled_kind_asks_for_a_debug_line_naming_why_it_was_dropped() {
        let mut settings = Config::default();
        let kind = event("turn_complete").kind;
        settings.events[kind].enabled = false;
        let (_, effects) = send(&mut state(8), &settings, event("turn_complete"));
        assert_eq!(effects.dropped, Some("disabled"));
        assert!(!effects.wake);
    }

    #[test]
    fn a_repeat_inside_the_dedup_window_asks_for_a_debug_line() {
        let settings = Config::default();
        let mut s = State {
            queue: Queue::new(8, 5000),
            ..state(8)
        };
        let (_, first) = send(&mut s, &settings, event("turn_complete"));
        assert_eq!(first.dropped, None);
        let (response, second) = send(&mut s, &settings, event("turn_complete"));
        assert!(matches!(response, Response::Accepted));
        assert_eq!(second.dropped, Some("duplicate"));
        assert!(!second.wake);
    }

    #[test]
    fn a_wait_that_arrives_after_its_turn_ended_asks_for_a_debug_line() {
        let settings = Config::default();
        let mut s = state(8);
        let mut done = event("interrupted");
        done.source = crate::events::Source::CodexHook;
        done.session_id = Some("s".into());
        done.turn_id = Some("t".into());
        let mut late = event("permission_required");
        late.source = crate::events::Source::CodexHook;
        late.session_id = Some("s".into());
        late.turn_id = Some("t".into());
        send(&mut s, &settings, done);
        let (_, effects) = send(&mut s, &settings, late);
        assert_eq!(effects.dropped, Some("obsolete"));
    }

    #[test]
    fn an_invalid_event_is_rejected_and_asks_for_a_log_without_a_wake() {
        let mut bad = event("turn_complete");
        bad.window = Some(0);
        let (response, effects) = send(&mut state(8), &Config::default(), bad);
        assert!(matches!(response, Response::Rejected));
        assert_ne!(effects, Effects::default());
        assert!(!effects.wake);
    }

    #[test]
    fn a_full_queue_rejects_a_valid_event_and_asks_for_it_to_be_logged() {
        let settings = Config::default();
        let mut s = state(1);
        send(&mut s, &settings, event("turn_complete"));
        let (response, effects) = send(&mut s, &settings, event("error"));
        assert!(matches!(response, Response::Rejected));
        assert_eq!(
            effects,
            Effects {
                rejected: true,
                ..Effects::default()
            }
        );
    }

    #[test]
    fn an_aherald_notice_ignores_the_error_card_settings_of_the_agents() {
        let mut settings = Config::default();
        let error = Event::notice("x").kind;
        settings.events[error].enabled = false;
        settings.events[error].duration_ms = 0;
        let mut s = state(8);
        let (response, effects) = send(&mut s, &settings, Event::notice("Sound too long"));
        assert!(matches!(response, Response::Accepted));
        assert!(effects.wake);
        let shown = s.queue.items();
        assert_eq!(shown.len(), 1);
        assert_eq!(
            shown[0].duration,
            NOTICE_MS + settings.notifications.fade_out_ms
        );
    }

    #[test]
    fn the_notice_sink_queues_a_notice_and_wakes_the_loop_once() {
        use std::sync::{
            Arc, Mutex,
            atomic::{AtomicUsize, Ordering},
        };
        let shared = Arc::new(Mutex::new(state(1)));
        let wakes = Arc::new(AtomicUsize::new(0));
        let counter = wakes.clone();
        let sink = notice_sink(
            shared.clone(),
            Config::default(),
            std::time::Instant::now(),
            move |s| {
                assert!(s.paused, "the state is the locked one");
                counter.fetch_add(1, Ordering::SeqCst);
            },
        );
        sink(Event::notice("Sound over 5 s: a.wav"));
        assert_eq!(wakes.load(Ordering::SeqCst), 1);
        let queued = shared.lock().unwrap();
        assert_eq!(queued.queue.items().len(), 1);
        assert_eq!(queued.queue.items()[0].event.source, Source::App);
        drop(queued);
        // The queue is full: the notice is dropped without a wake.
        sink(Event::notice("another"));
        assert_eq!(wakes.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn raw_output_returns_the_kept_answer_or_says_why_there_is_none() {
        use crate::ipc::RawSource;
        let ask = |source, settings: &Config| {
            let mut state = state(8);
            match respond(Request::RawOutput { source }, &mut state, settings, 0).0 {
                Response::RawOutput {
                    found, note, body, ..
                } => (found, note, body),
                other => panic!("{other:?}"),
            }
        };
        // Usage that is switched off says how to switch it on; nothing is invented.
        let off = Config::default();
        assert!(!off.claude.usage.enabled);
        let (found, note, _) = ask(RawSource::ClaudeUsage, &off);
        assert!(
            found || note.contains("[claude.usage] enabled = true"),
            "{note}"
        );
        // A statusLine payload travels with its report and comes back untouched.
        let mut state = state(8);
        let report = crate::statusline::Report {
            session_id: "respond-raw-test".into(),
            session_name: None,
            quota: None,
            context_tokens: None,
        };
        let payload = r#"{"session_id":"respond-raw-test","cost":{"total_cost_usd":0.1}}"#;
        respond(
            Request::StatusLine {
                report,
                raw: Some(payload.into()),
            },
            &mut state,
            &off,
            0,
        );
        let (found, note, body) = ask(RawSource::ClaudeStatusLine, &off);
        assert!(found && body == payload, "{note}");
        // Whatever a usage source last said is returned as it was kept.
        crate::usage_service::keep_raw(crate::agent::Agent::Claude, "HTTP 200", b"{}");
        assert!(ask(RawSource::ClaudeUsage, &off).0);
    }

    #[test]
    fn a_claude_hook_title_names_the_session_for_later_cards() {
        let mut state = state(8);
        let mut event = crate::agent::Agent::Claude
            .parse_hook(
                br#"{"hook_event_name":"UserPromptSubmit","session_id":"respond-title-test"}"#,
            )
            .unwrap()
            .unwrap();
        event.session_name = Some("Renamed\u{7} by hand".into());
        let (response, _) = respond(Request::Event { event }, &mut state, &Config::default(), 0);
        assert!(matches!(response, Response::Accepted));
        assert_eq!(
            crate::session_source::claude_name("respond-title-test").as_deref(),
            Some("Renamed by hand")
        );
        // A Codex event cannot name a Claude session.
        let mut codex = crate::events::parse_hook(
            br#"{"hook_event_name":"Stop","session_id":"respond-title-codex"}"#,
        )
        .unwrap()
        .unwrap();
        codex.session_name = Some("Codex".into());
        respond(
            Request::Event { event: codex },
            &mut state,
            &Config::default(),
            0,
        );
        assert_eq!(
            crate::session_source::claude_name("respond-title-codex"),
            None
        );
    }

    #[test]
    fn a_statusline_report_is_stored_and_acknowledged_without_touching_the_queue() {
        let mut state = state(8);
        let report = crate::statusline::Report {
            session_id: "respond-statusline-test".into(),
            session_name: Some("Named".into()),
            quota: None,
            context_tokens: None,
        };
        let (response, effects) = respond(
            Request::StatusLine {
                report: report.clone(),
                raw: None,
            },
            &mut state,
            &Config::default(),
            0,
        );
        assert!(matches!(response, Response::Accepted));
        assert_eq!(effects, Effects::default());
        assert!(state.queue().items().is_empty());
        let stored =
            crate::statusline::with_store(|s| s.name("respond-statusline-test").map(str::to_owned));
        assert_eq!(stored.as_deref(), Some("Named"));
        let invalid = crate::statusline::Report {
            session_id: String::new(),
            ..report
        };
        let (response, _) = respond(
            Request::StatusLine {
                report: invalid,
                raw: None,
            },
            &mut state,
            &Config::default(),
            0,
        );
        assert!(matches!(response, Response::Rejected));
    }

    mod tray_commands {
        use super::*;
        use crate::{events::Kind, tray_menu::Command};
        use std::path::Path;

        fn run(state: &mut State, command: Command) -> Vec<Effect> {
            apply(command, state, Path::new("missing.toml"), 5)
        }
        fn with(paused: bool, sounds: bool, visuals: bool) -> State {
            State {
                paused,
                sounds,
                visuals,
                ..state(4)
            }
        }

        #[test]
        fn each_switch_flips_alone_and_audio_follows_sound_and_pause() {
            let mut s = with(false, true, true);
            assert_eq!(
                run(&mut s, Command::Sound),
                [Effect::SwitchesChanged, Effect::CancelAudio, Effect::Redraw]
            );
            assert_eq!((s.paused, s.sounds, s.visuals), (false, false, true));
            assert_eq!(run(&mut s, Command::Sound)[1], Effect::ResumeAudio);
            assert_eq!(run(&mut s, Command::Visual)[1], Effect::ResumeAudio);
            assert_eq!((s.paused, s.sounds, s.visuals), (false, true, false));
            assert_eq!(run(&mut s, Command::Pause)[1], Effect::CancelAudio);
            assert!(s.paused);
            assert_eq!(run(&mut s, Command::Pause)[1], Effect::ResumeAudio);
        }

        #[test]
        fn warning_switches_flip_their_kind_only() {
            let mut s = with(false, true, true);
            let before = s.warnings.enabled(Kind::IdleWarning);
            run(&mut s, Command::ContextWarnings);
            assert_eq!(s.warnings.enabled(Kind::IdleWarning), before);
            let context = s.warnings.enabled(Kind::ContextWarning);
            run(&mut s, Command::ContextWarnings);
            assert_ne!(s.warnings.enabled(Kind::ContextWarning), context);
            run(&mut s, Command::IdleWarnings);
            assert_ne!(s.warnings.enabled(Kind::IdleWarning), before);
        }

        #[test]
        fn plain_commands_only_ask_for_their_effect() {
            let mut s = with(false, true, true);
            for (command, effects) in [
                (Command::Messenger, vec![Effect::ToggleMessenger]),
                (Command::Hud, vec![Effect::ToggleHud]),
                (Command::Config, vec![Effect::OpenConfig]),
                (Command::Exit, vec![Effect::Quit]),
                (Command::About, vec![Effect::ShowAbout]),
                (
                    Command::ClaudeSummary,
                    vec![Effect::ShowUsage { claude: true }],
                ),
                (
                    Command::CodexSummary,
                    vec![Effect::ShowUsage { claude: false }],
                ),
            ] {
                assert_eq!(run(&mut s, command), effects, "{command:?}");
            }
            assert_eq!((s.paused, s.sounds, s.visuals), (false, true, true));
        }

        #[test]
        fn apply_restarts_only_with_a_loadable_configuration() {
            let mut s = with(false, true, true);
            let refused = run(&mut s, Command::Apply);
            let [Effect::ShowNotice(message)] = refused.as_slice() else {
                panic!("{refused:?}");
            };
            assert!(message.starts_with("Apply cancelled"), "{message}");
            let dir = std::env::temp_dir().join(format!("aherald-apply-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            let file = dir.join("config.toml");
            std::fs::write(&file, "").unwrap();
            for (command, test) in [(Command::Apply, false), (Command::ApplyTest, true)] {
                assert_eq!(apply(command, &mut s, &file, 5), [Effect::Restart { test }]);
            }
            std::fs::write(&file, "invalid = [").unwrap();
            assert!(matches!(
                apply(Command::ApplyTest, &mut s, &file, 5).as_slice(),
                [Effect::ShowNotice(_)]
            ));
            std::fs::remove_dir_all(dir).unwrap();
        }

        #[test]
        fn audio_effects_cancel_the_flag_and_renew_it_only_once_cancelled() {
            use std::sync::{
                Arc,
                atomic::{AtomicBool, Ordering},
            };
            let mut flag = Arc::new(AtomicBool::new(false));
            let first = flag.clone();
            apply_audio_effect(&Effect::ResumeAudio, &mut flag);
            assert!(
                Arc::ptr_eq(&flag, &first),
                "nothing cancelled, nothing renewed"
            );
            apply_audio_effect(&Effect::CancelAudio, &mut flag);
            assert!(first.load(Ordering::Acquire));
            apply_audio_effect(&Effect::ResumeAudio, &mut flag);
            assert!(!Arc::ptr_eq(&flag, &first) && !flag.load(Ordering::Acquire));
        }
    }
}

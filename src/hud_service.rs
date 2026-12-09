//! The desk HUD in a resident: a [`Hub`] holds the [`crate::hud::Model`], takes events and quota
//! without blocking, and a worker thread sends the snapshot over the serial port when it changes,
//! when the device says hello and as a heartbeat. With no port it sleeps until something changes.
use crate::{
    agent::Agent,
    events::Event,
    hud::{Labels, Model, Snapshot},
    hud_diag::{self, Collect, DiagReply},
    hud_link::{Incoming, Lines, heartbeat_frame, parse_line, snapshot_frame},
    hud_relay::{POLL_INTERVAL, POLL_TIMEOUT, Relay, Upstream, poll},
    hud_shot::{Capture, Failure, MIN_INTERVAL, Progress, ShotReply, request_frame},
    hud_show::{self, Show, ShowReply, Shown},
    serial::{Port, Ready, Waker},
    usage_service::View,
};
use std::{
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

/// How long one frame may take to write before the port is taken for gone.
const WRITE_LIMIT: Duration = Duration::from_secs(1);
/// How long a request waits for the device's hello, and a screenshot is asked again while the device
/// has drawn nothing yet (AH-349): it starts about two seconds after the port's opening resets it.
const START_WAIT: Duration = Duration::from_secs(10);
/// How long a request waits for a hello after the port opened before it goes out anyway (AH-353):
/// where opening the port does not reset the device (Linux), a running device says no hello while
/// snapshots flow. A device the opening resets says it about two seconds later (AH-349).
const HELLO_WAIT: Duration = Duration::from_secs(3);
/// How often a screenshot is asked again after a `no_frame` refusal.
const NO_FRAME_RETRY: Duration = Duration::from_secs(1);

/// How often an unchanged snapshot is confirmed with a heartbeat.
pub const HEARTBEAT: Duration = Duration::from_secs(20);

/// Finds a session's name: `(harness, session id)`, called on the worker thread.
pub type Names = Box<dyn Fn(&str, &str) -> Option<String> + Send>;

pub struct Settings {
    /// The device's serial port; none, no serial link.
    pub serial_port: Option<String>,
    pub labels: Labels,
    pub heartbeat: Duration,
    /// How soon a port that failed to open is tried again: after it on a timer while the port does
    /// not exist (AH-373), else at the next change after it.
    pub retry: Duration,
    pub names: Names,
    /// Shows a problem the user must fix (a port that cannot be opened).
    pub notice: Box<dyn Fn(&str) + Send>,
    /// Relay mode: show this upstream's snapshot instead of local events.
    pub upstream: Option<crate::hud_relay::Upstream>,
}

struct Shared {
    model: Mutex<Model>,
    /// Relay mode: the upstream's snapshot, shown instead of the model's.
    relay: Option<Mutex<Relay>>,
    /// The relay's last poll result, not yet reported by the worker (which owns the notice).
    relay_result: Mutex<Option<Result<(), String>>>,
    /// `None` only when the OS refused one; then there is no worker to wake.
    waker: Option<Waker>,
    stop: AtomicBool,
    /// Switched off from the tray: the port is closed and nothing is sent.
    paused: AtomicBool,
    /// A serial port is configured.
    has_port: bool,
    /// The screenshot in flight or last finished (AH-347).
    shot: Mutex<ShotSlot>,
}

/// The link's screenshot state, shared by the IPC thread that starts and collects a screenshot and
/// the worker that sends the request and takes the reply.
#[derive(Default)]
struct ShotSlot {
    /// The port is open, and since when.
    open: bool,
    opened: Option<Instant>,
    /// Whether the device's last hello since the port opened named screenshots; `None` before one.
    capable: Option<bool>,
    /// The same for showing a page (AH-348).
    show_capable: Option<bool>,
    /// The same for diagnostics and for the debug log (AH-367).
    diag_capable: Option<bool>,
    log_capable: Option<bool>,
    last_id: u32,
    last_start: Option<Instant>,
    /// When the screenshot in flight was asked again after `no_frame`, not before (AH-349).
    retry_at: Option<Instant>,
    /// The device refused the screenshot in flight with `no_frame` at least once.
    no_frame: bool,
    state: ShotState,
    /// The request to show a page in flight or last finished (AH-348).
    show: ShowState,
    /// The request for diagnostics in flight or last finished (AH-367).
    diag: DiagState,
}

#[derive(Default)]
enum DiagState {
    #[default]
    Idle,
    /// Asked for; the worker has not sent the request yet. With a first event, the debug log's.
    Wanted(u32, Instant, Option<u64>),
    /// Sent; its parts are being put together.
    Waiting(Collect, Instant),
    /// Done or failed, until collected.
    Finished(u32, hud_diag::Progress),
}

#[derive(Default)]
enum ShowState {
    #[default]
    Idle,
    /// Asked for; the worker has not sent the request yet.
    Wanted(u32, Show, Instant),
    /// Sent; waiting for the device's answer.
    Waiting(u32, Instant),
    /// Done or failed, until collected.
    Finished(u32, hud_show::Progress),
}

#[derive(Default)]
enum ShotState {
    #[default]
    Idle,
    /// Asked for at the instant given, or asked again after `no_frame`; the worker sends the
    /// request once the device has said hello (AH-349).
    Wanted(u32, Instant),
    /// The request is sent; the reply is being put together.
    Waiting(Capture),
    /// Done or failed, until collected.
    Finished(u32, Progress),
}

pub struct Hub {
    shared: Arc<Shared>,
    worker: Option<JoinHandle<()>>,
    poller: Option<(Arc<Waker>, JoinHandle<()>)>,
}

impl Shared {
    fn wake(&self) {
        if let Some(waker) = &self.waker {
            waker.wake();
        }
    }
}

/// This desk's offset from UTC for the device's clock (AH-344): a relay sends its own, not the
/// upstream's.
fn local_utc_offset() -> Option<i32> {
    Some(crate::operational_log::local_offset_minutes())
}

fn lock<T>(value: &Mutex<T>) -> MutexGuard<'_, T> {
    value.lock().unwrap_or_else(|e| e.into_inner())
}

impl Shared {
    /// What the device is shown now: the relay's snapshot while it is fresh, else the model's.
    fn current(&self) -> Option<Snapshot> {
        let now = unix_now();
        match &self.relay {
            // The relay's offset is set by its poller, its only writer.
            Some(relay) => lock(relay).snapshot(now),
            None => {
                let mut model = lock(&self.model);
                model.set_utc_offset(local_utc_offset());
                Some(model.snapshot(now))
            }
        }
    }
}

impl Hub {
    /// Starts the worker. A waker that cannot be made leaves the hub without a serial link; the
    /// snapshot is still kept.
    pub fn start(mut settings: Settings) -> Self {
        let upstream = settings.upstream.take();
        let waker = match Waker::new() {
            Ok(waker) => Some(waker),
            Err(error) => {
                (settings.notice)(&format!("HUD: cannot start the serial link ({error})"));
                None
            }
        };
        let shared = Arc::new(Shared {
            model: Mutex::new(Model::new(settings.labels)),
            relay: upstream.is_some().then(|| Mutex::new(Relay::new())),
            relay_result: Mutex::new(None),
            waker,
            stop: AtomicBool::new(false),
            paused: AtomicBool::new(false),
            has_port: settings.serial_port.is_some(),
            shot: Mutex::new(ShotSlot::default()),
        });
        let poller = upstream.and_then(|upstream| {
            let wake = match Waker::new() {
                Ok(waker) => Arc::new(waker),
                Err(error) => {
                    (settings.notice)(&format!("HUD relay: cannot start ({error})"));
                    return None;
                }
            };
            let (shared, own) = (shared.clone(), wake.clone());
            Some((
                wake,
                std::thread::spawn(move || relay(&shared, &upstream, &own)),
            ))
        });
        let worker = shared.waker.is_some().then(|| {
            let shared = shared.clone();
            std::thread::spawn(move || work(&shared, settings))
        });
        Self {
            shared,
            worker,
            poller,
        }
    }

    /// Takes a resident event; never blocks on I/O.
    pub fn observe(&self, event: &Event) {
        if self.shared.relay.is_some() {
            return;
        }
        lock(&self.shared.model).observe(event, unix_now());
        self.shared.wake();
    }

    /// Marks a waiting session's card as closed in aHerald (AH-355); never blocks on I/O.
    pub fn dismissed(&self, source: &crate::events::Source, session_id: &str) {
        if self.shared.relay.is_some() {
            return;
        }
        if lock(&self.shared.model).dismiss(source, session_id) {
            self.shared.wake();
        }
    }

    /// Takes a session's name as its harness reported it after the first lookup, such as a Claude
    /// name from a later statusLine report or a rename (AH-346); never blocks on I/O.
    pub fn session_name(&self, harness: &str, session_id: &str, name: &str) {
        if self.shared.relay.is_some() {
            return;
        }
        // statusLine reports come every few seconds; wake the worker only for a change.
        if lock(&self.shared.model).set_name(harness, session_id, Some(name)) {
            self.shared.wake();
        }
    }

    /// Takes an agent's quota; never blocks on I/O.
    pub fn usage(&self, agent: Agent, view: Option<&View>) {
        if self.shared.relay.is_some() {
            return;
        }
        lock(&self.shared.model).set_usage(agent, view);
        self.shared.wake();
    }

    /// Takes how the tray shows quota.
    pub fn usage_display(&self, display: crate::config::UsageDisplay) {
        lock(&self.shared.model).set_usage_display(display);
        self.shared.wake();
    }

    /// The current snapshot; `None` while a relay has none that is fresh.
    pub fn snapshot(&self) -> Option<Snapshot> {
        self.shared.current()
    }

    /// Pauses the link from the tray: the port is let go and nothing is sent until resumed. Events
    /// and quota are still taken, so the device is current again at once.
    pub fn set_paused(&self, paused: bool) {
        self.shared.paused.store(paused, Ordering::Release);
        self.shared.wake();
    }

    pub fn paused(&self) -> bool {
        self.shared.paused.load(Ordering::Acquire)
    }

    /// Asks the device on the cable for its screen (AH-347); never blocks on I/O. Returns the id to
    /// collect it with [`Hub::shot`], or why it cannot be taken now.
    pub fn start_shot(&self) -> Result<u32, Failure> {
        if self.paused() {
            return Err(Failure::Off);
        }
        if !self.shared.has_port {
            return Err(Failure::NoPort);
        }
        let now = Instant::now();
        let id = {
            let mut slot = lock(&self.shared.shot);
            if !slot.open {
                return Err(Failure::NoDevice);
            }
            if slot.capable == Some(false) {
                return Err(Failure::TooOld);
            }
            if matches!(slot.state, ShotState::Wanted(..) | ShotState::Waiting(_)) {
                return Err(Failure::Busy);
            }
            if slot
                .last_start
                .is_some_and(|last| now.saturating_duration_since(last) < MIN_INTERVAL)
            {
                return Err(Failure::TooSoon);
            }
            slot.last_id = slot.last_id.wrapping_add(1).max(1);
            slot.last_start = Some(now);
            slot.state = ShotState::Wanted(slot.last_id, now);
            (slot.retry_at, slot.no_frame) = (None, false);
            slot.last_id
        };
        self.shared.wake();
        Ok(id)
    }

    /// Asks the device on the cable to show a page (AH-348); never blocks on I/O. Returns the id to
    /// collect the answer with [`Hub::show`], or why it cannot be sent now.
    pub fn start_show(&self, show: Show) -> Result<u32, Failure> {
        if self.paused() {
            return Err(Failure::Off);
        }
        if !self.shared.has_port {
            return Err(Failure::NoPort);
        }
        let id = {
            let mut slot = lock(&self.shared.shot);
            if !slot.open {
                return Err(Failure::NoDevice);
            }
            if slot.show_capable == Some(false) {
                return Err(Failure::TooOld);
            }
            if matches!(slot.show, ShowState::Wanted(..) | ShowState::Waiting(..)) {
                return Err(Failure::Busy);
            }
            slot.last_id = slot.last_id.wrapping_add(1).max(1);
            slot.show = ShowState::Wanted(slot.last_id, show, Instant::now());
            slot.last_id
        };
        self.shared.wake();
        Ok(id)
    }

    /// Where the request to show a page `id` stands; a finished one is handed over once.
    pub fn show(&self, id: u32) -> hud_show::Progress {
        use hud_show::Progress as Show;
        let mut slot = lock(&self.shared.shot);
        match &slot.show {
            ShowState::Wanted(wanted, _, since) | ShowState::Waiting(wanted, since)
                if *wanted == id =>
            {
                if since.elapsed() <= hud_show::ANSWER_WAIT {
                    return Show::Pending;
                }
                slot.show = ShowState::Idle;
                Show::Failed(Failure::Timeout)
            }
            ShowState::Finished(finished, _) if *finished == id => {
                match std::mem::take(&mut slot.show) {
                    ShowState::Finished(_, progress) => progress,
                    _ => Show::Failed(Failure::Lost),
                }
            }
            _ => Show::Failed(Failure::Lost),
        }
    }

    /// Asks the device on the cable for its diagnostics (AH-367); never blocks on I/O.
    pub fn start_diag(&self) -> Result<u32, Failure> {
        self.start_request(None)
    }

    /// Asks the device on the cable for its debug log from event `from` on (AH-367).
    pub fn start_log(&self, from: u64) -> Result<u32, Failure> {
        self.start_request(Some(from))
    }

    fn start_request(&self, log_from: Option<u64>) -> Result<u32, Failure> {
        if self.paused() {
            return Err(Failure::Off);
        }
        if !self.shared.has_port {
            return Err(Failure::NoPort);
        }
        let id = {
            let mut slot = lock(&self.shared.shot);
            if !slot.open {
                return Err(Failure::NoDevice);
            }
            let capable = if log_from.is_some() {
                slot.log_capable
            } else {
                slot.diag_capable
            };
            if capable == Some(false) {
                return Err(Failure::TooOld);
            }
            if matches!(slot.diag, DiagState::Wanted(..) | DiagState::Waiting(..)) {
                return Err(Failure::Busy);
            }
            slot.last_id = slot.last_id.wrapping_add(1).max(1);
            slot.diag = DiagState::Wanted(slot.last_id, Instant::now(), log_from);
            slot.last_id
        };
        self.shared.wake();
        Ok(id)
    }

    /// Where the request for diagnostics `id` stands; a finished one is handed over once.
    pub fn diag(&self, id: u32) -> hud_diag::Progress {
        use hud_diag::Progress as Diag;
        let mut slot = lock(&self.shared.shot);
        let waiting = match &slot.diag {
            DiagState::Wanted(wanted, since, _) if *wanted == id => Some(*since),
            DiagState::Waiting(collect, since) if collect.id() == id => Some(*since),
            DiagState::Finished(finished, _) if *finished == id => None,
            _ => return Diag::Failed(Failure::Lost),
        };
        match waiting {
            Some(since) if since.elapsed() <= hud_diag::ANSWER_WAIT => Diag::Pending,
            Some(_) => {
                slot.diag = DiagState::Idle;
                Diag::Failed(Failure::Timeout)
            }
            None => match std::mem::take(&mut slot.diag) {
                DiagState::Finished(_, progress) => progress,
                _ => Diag::Failed(Failure::Lost),
            },
        }
    }

    /// Where the screenshot `id` stands; a finished one is handed over once.
    pub fn shot(&self, id: u32) -> Progress {
        let mut slot = lock(&self.shared.shot);
        match &slot.state {
            ShotState::Wanted(wanted, since) if *wanted == id => {
                // Not sent yet: the device has not said hello, or is asked again after no_frame.
                if since.elapsed() <= START_WAIT {
                    return Progress::Pending;
                }
                let failure = if slot.no_frame {
                    Failure::NoFrame
                } else {
                    Failure::Timeout
                };
                slot.state = ShotState::Idle;
                Progress::Failed(failure)
            }
            ShotState::Waiting(capture) if capture.id() == id => {
                let progress = capture.check(Instant::now());
                if progress != Progress::Pending {
                    slot.state = ShotState::Idle;
                }
                progress
            }
            ShotState::Finished(finished, _) if *finished == id => {
                match std::mem::take(&mut slot.state) {
                    ShotState::Finished(_, progress) => progress,
                    _ => Progress::Failed(Failure::Lost),
                }
            }
            _ => Progress::Failed(Failure::Lost),
        }
    }
}

impl Shared {
    /// Notes whether the port is open; a screenshot in flight on a port that went away is lost.
    fn link_open(&self, open: bool) {
        let mut slot = lock(&self.shot);
        if slot.open == open {
            return;
        }
        slot.open = open;
        slot.opened = open.then(Instant::now);
        slot.capable = None;
        slot.show_capable = None;
        slot.diag_capable = None;
        slot.log_capable = None;
        if !open {
            if let ShowState::Wanted(id, ..) | ShowState::Waiting(id, _) = slot.show {
                slot.show = ShowState::Finished(id, hud_show::Progress::Failed(Failure::Lost));
            }
            let diag = match &slot.diag {
                DiagState::Wanted(id, ..) => Some(*id),
                DiagState::Waiting(collect, _) => Some(collect.id()),
                _ => None,
            };
            if let Some(id) = diag {
                slot.diag = DiagState::Finished(id, hud_diag::Progress::Failed(Failure::Lost));
            }
            let id = match &slot.state {
                ShotState::Wanted(id, _) => Some(*id),
                ShotState::Waiting(capture) => Some(capture.id()),
                _ => None,
            };
            if let Some(id) = id {
                slot.state = ShotState::Finished(id, Progress::Failed(Failure::Lost));
            }
        }
    }

    /// The id of a screenshot to ask the device for now; it then counts as sent. Not before the
    /// device's hello since the port opened, nor before a retry after `no_frame` is due (AH-349).
    fn shot_to_send(&self) -> Option<u32> {
        let mut slot = lock(&self.shot);
        let now = Instant::now();
        let ready = slot.may_send(slot.capable, now) && slot.retry_at.is_none_or(|at| now >= at);
        match std::mem::take(&mut slot.state) {
            ShotState::Wanted(id, _) if ready => {
                slot.state = ShotState::Waiting(Capture::new(id, now));
                Some(id)
            }
            other => {
                slot.state = other;
                None
            }
        }
    }

    /// How long until a waiting request may go out: a screenshot asked again after `no_frame`, or
    /// a request whose short wait for a hello ends (AH-353).
    fn retry_in(&self) -> Option<Duration> {
        let slot = lock(&self.shot);
        let now = Instant::now();
        let hello_due = |capable: Option<bool>| {
            capable
                .is_none()
                .then_some(slot.opened)
                .flatten()
                .map(|at| (at + HELLO_WAIT).saturating_duration_since(now))
        };
        let shot = match slot.state {
            ShotState::Wanted(..) => {
                let retry = slot.retry_at.map(|at| at.saturating_duration_since(now));
                match (retry, hello_due(slot.capable)) {
                    (Some(a), Some(b)) => Some(a.max(b)),
                    (a, b) => a.or(b),
                }
            }
            _ => None,
        };
        let show = match slot.show {
            ShowState::Wanted(..) => hello_due(slot.show_capable),
            _ => None,
        };
        let diag = match slot.diag {
            DiagState::Wanted(_, _, None) => hello_due(slot.diag_capable),
            DiagState::Wanted(_, _, Some(_)) => hello_due(slot.log_capable),
            _ => None,
        };
        [shot, show, diag].into_iter().flatten().min()
    }

    /// The request to show a page to send now; it then counts as sent.
    fn show_to_send(&self) -> Option<(u32, Show)> {
        let mut slot = lock(&self.shot);
        if !slot.may_send(slot.show_capable, Instant::now()) {
            // Not before the device's hello since the port opened (AH-349), or a short wait for it.
            return None;
        }
        match std::mem::take(&mut slot.show) {
            ShowState::Wanted(id, show, since) => {
                slot.show = ShowState::Waiting(id, since);
                Some((id, show))
            }
            other => {
                slot.show = other;
                None
            }
        }
    }

    /// The id of a request for diagnostics to send now; it then counts as sent.
    fn diag_to_send(&self) -> Option<String> {
        let mut slot = lock(&self.shot);
        let capable = match slot.diag {
            DiagState::Wanted(_, _, None) => slot.diag_capable,
            DiagState::Wanted(_, _, Some(_)) => slot.log_capable,
            _ => return None,
        };
        if !slot.may_send(capable, Instant::now()) {
            return None;
        }
        match std::mem::take(&mut slot.diag) {
            DiagState::Wanted(id, since, from) => {
                slot.diag = DiagState::Waiting(Collect::new(id), since);
                Some(match from {
                    Some(from) => hud_diag::log_request_frame(id, from),
                    None => hud_diag::request_frame(id),
                })
            }
            other => {
                slot.diag = other;
                None
            }
        }
    }

    /// Takes a line the device sent: a hello, a part of a screenshot reply or the answer to a
    /// request to show a page.
    fn take_line(&self, incoming: Option<Incoming>) -> bool {
        match incoming {
            Some(Incoming::Hello {
                shot,
                show,
                diag,
                log,
            }) => {
                let mut slot = lock(&self.shot);
                slot.capable = Some(shot);
                slot.show_capable = Some(show);
                slot.diag_capable = Some(diag);
                slot.log_capable = Some(log);
                true
            }
            Some(Incoming::Diag(part)) => {
                let mut slot = lock(&self.shot);
                if let DiagState::Waiting(collect, _) = &mut slot.diag {
                    let id = collect.id();
                    match collect.take(part) {
                        Some(Ok(whole)) => {
                            slot.diag = DiagState::Finished(id, hud_diag::Progress::Done(whole))
                        }
                        Some(Err(failure)) => {
                            slot.diag = DiagState::Finished(id, hud_diag::Progress::Failed(failure))
                        }
                        None => {}
                    }
                }
                false
            }
            Some(Incoming::Shown(shown)) => {
                self.take_shown(shown);
                false
            }
            Some(Incoming::Shot(reply)) => {
                let mut slot = lock(&self.shot);
                if let ShotState::Waiting(capture) = &mut slot.state {
                    let id = capture.id();
                    let now = Instant::now();
                    let progress = capture.take(reply, now);
                    let since = slot.last_start.unwrap_or(now);
                    if progress == Progress::Failed(Failure::NoFrame)
                        && now.saturating_duration_since(since) < START_WAIT
                    {
                        // Nothing drawn yet, just after the device started: ask again (AH-349).
                        slot.state = ShotState::Wanted(id, since);
                        (slot.retry_at, slot.no_frame) = (Some(now + NO_FRAME_RETRY), true);
                    } else if progress != Progress::Pending {
                        slot.state = ShotState::Finished(id, progress);
                    }
                }
                false
            }
            _ => false,
        }
    }
}

impl ShotSlot {
    /// Whether a request may go out: the hello since the port opened named it, or none came within
    /// [`HELLO_WAIT`] (AH-353).
    fn may_send(&self, capable: Option<bool>, now: Instant) -> bool {
        match capable {
            Some(capable) => capable,
            None => self.opened.is_some_and(|at| now >= at + HELLO_WAIT),
        }
    }
}

impl Shared {
    fn take_shown(&self, shown: Shown) {
        let mut slot = lock(&self.shot);
        if let ShowState::Waiting(id, _) = slot.show
            && shown.id == id
        {
            slot.show = ShowState::Finished(id, hud_show::Progress::Done(shown));
        }
    }
}

impl Drop for Hub {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        self.shared.wake();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        if let Some((waker, poller)) = self.poller.take() {
            waker.wake();
            let _ = poller.join();
        }
    }
}

fn unix_now() -> i64 {
    crate::usage_service::unix_now()
}

/// The worker: opens the port when there is something to send, sends what changed, answers a
/// hello, confirms an unchanged snapshot with a heartbeat, and drops the port on an error.
fn work(shared: &Shared, settings: Settings) {
    let Some(waker) = shared.waker.as_ref() else {
        return;
    };
    let Some(path) = settings.serial_port.as_deref() else {
        // No serial link: only the names of new sessions, for `GET /v1/hud`.
        let mut relay_reported = None;
        while !shared.stop.load(Ordering::Acquire) {
            resolve_names(shared, &settings);
            report_relay(shared, &settings, &mut relay_reported);
            waker.wait(None);
        }
        return;
    };
    let mut port: Option<Port> = None;
    let mut last_try: Option<Instant> = None;
    let mut reported: Option<String> = None;
    // Once the device was there, any port that fails is a device unplugged, not a mistake.
    let mut opened_once = false;
    let mut sent: Option<u64> = None;
    let mut last_send = Instant::now();
    let mut hello = false;
    let mut lines = Lines::default();
    let mut buffer = [0u8; 512];
    let mut relay_reported = None;
    while !shared.stop.load(Ordering::Acquire) {
        resolve_names(shared, &settings);
        report_relay(shared, &settings, &mut relay_reported);
        shared.link_open(port.is_some());
        if shared.paused.load(Ordering::Acquire) {
            // Closing the port lets another program take it; resuming opens it again at once.
            (port, last_try) = (None, None);
            waker.wait(None);
            continue;
        }
        let Some(open) = port.as_mut() else {
            let due = last_try.map_or(Duration::ZERO, |t| {
                settings.retry.saturating_sub(t.elapsed())
            });
            if !due.is_zero() {
                waker.wait(Some(due));
                continue;
            }
            last_try = Some(Instant::now());
            match Port::open(path) {
                Ok(opened) => {
                    crate::notice::report_changed_with(&settings.notice, &mut reported, Ok(()));
                    opened_once = true;
                    port = Some(opened);
                    (sent, hello, lines) = (None, false, Lines::default());
                }
                Err(error) => {
                    // The port is a fallback beside Wi-Fi (AH-340): one that does not exist is a
                    // device not plugged in. One that exists but fails is a mistake to fix.
                    if !opened_once && error.kind() != std::io::ErrorKind::NotFound {
                        let text = format!("HUD: cannot open the serial port {path} ({error})");
                        crate::notice::report_changed_with(
                            &settings.notice,
                            &mut reported,
                            Err(text),
                        );
                    }
                    // A port that does not exist is a device not plugged in yet: try again after
                    // `retry`, so data reaches it soon after the cable comes (AH-373). One that
                    // fails otherwise waits for the next change.
                    let absent = error.kind() == std::io::ErrorKind::NotFound;
                    waker.wait(absent.then_some(settings.retry));
                }
            }
            continue;
        };
        // A relay with nothing fresh sends nothing, not even a heartbeat, so the device goes stale.
        let snapshot = shared.current();
        let frame = snapshot.as_ref().and_then(|snapshot| {
            if hello || sent != Some(snapshot.rev) {
                Some(snapshot_frame(snapshot))
            } else if last_send.elapsed() >= settings.heartbeat {
                Some(heartbeat_frame(snapshot.now))
            } else {
                None
            }
        });
        if let (Some(frame), Some(snapshot)) = (frame, &snapshot) {
            if open.write_all(frame.as_bytes(), WRITE_LIMIT).is_err() {
                port = None;
                continue;
            }
            (sent, hello, last_send) = (Some(snapshot.rev), false, Instant::now());
        }
        if let Some((id, show)) = shared.show_to_send()
            && open
                .write_all(show.request_frame(id).as_bytes(), WRITE_LIMIT)
                .is_err()
        {
            port = None;
            continue;
        }
        if let Some(request) = shared.diag_to_send()
            && open.write_all(request.as_bytes(), WRITE_LIMIT).is_err()
        {
            port = None;
            continue;
        }
        if let Some(id) = shared.shot_to_send()
            && open
                .write_all(request_frame(id).as_bytes(), WRITE_LIMIT)
                .is_err()
        {
            port = None;
            continue;
        }
        let mut wait = settings.heartbeat.saturating_sub(last_send.elapsed());
        if let Some(retry) = shared.retry_in() {
            wait = wait.min(retry);
        }
        match open.wait(waker, wait) {
            Ok(Ready::Readable) => loop {
                match open.read(&mut buffer) {
                    Ok(0) => break,
                    Ok(n) => {
                        for line in lines.push(&buffer[..n]) {
                            hello |= shared.take_line(parse_line(&line));
                        }
                    }
                    Err(_) => {
                        port = None;
                        break;
                    }
                }
            },
            Ok(Ready::Woken | Ready::Timeout) => {}
            Err(_) => port = None,
        }
    }
}

/// Polls the upstream until the hub stops, waking the worker after each poll.
fn relay(shared: &Shared, upstream: &Upstream, own: &Waker) {
    let Some(relay) = &shared.relay else {
        return;
    };
    while !shared.stop.load(Ordering::Acquire) {
        // The poll runs on a copy outside the lock, so readers never wait for the network; this
        // thread is the only writer.
        let mut copy = lock(relay).clone();
        copy.set_utc_offset(local_utc_offset());
        let result = poll(upstream, &mut copy, unix_now(), POLL_TIMEOUT);
        *lock(relay) = copy;
        let report = match &result {
            Ok(()) => Some(Ok(())),
            Err(error) => error.notice().map(Err),
        };
        if let Some(report) = report {
            *lock(&shared.relay_result) = Some(report);
        }
        shared.wake();
        own.wait(Some(POLL_INTERVAL));
    }
}

/// Shows the relay's last problem once, from the worker that owns the notice.
fn report_relay(shared: &Shared, settings: &Settings, reported: &mut Option<String>) {
    if let Some(result) = lock(&shared.relay_result).take() {
        crate::notice::report_changed_with(&settings.notice, reported, result);
    }
}

/// Looks up the names of new sessions outside the model's lock.
fn resolve_names(shared: &Shared, settings: &Settings) {
    let pending = lock(&shared.model).pending_names();
    for (harness, id) in pending {
        if let Some(name) = (settings.names)(harness, &id) {
            lock(&shared.model).set_name(harness, &id, Some(&name));
        }
    }
}

/// The resident's hub, while `[hud]` is on.
static RUNNING: Mutex<Option<Hub>> = Mutex::new(None);
/// The last quota of each agent, kept whether or not the HUD runs, so a hub started after the
/// usage services published still shows it.
static LAST_USAGE: Mutex<Vec<(Agent, Option<View>)>> = Mutex::new(Vec::new());

fn running() -> MutexGuard<'static, Option<Hub>> {
    RUNNING.lock().unwrap_or_else(|e| e.into_inner())
}

/// Starts the resident's HUD as configured, replacing one already running.
pub fn start(config: &crate::config::Config) {
    stop();
    let hud = &config.hud;
    if !hud.enabled {
        return;
    }
    let codex = (hud.include_session_name && config.codex.session_names).then(|| {
        crate::session_source::CodexNames::new(crate::app_server::StdioTransport::codex_controlled)
    });
    let names: Names = Box::new(move |harness, id| match harness {
        "claude" => crate::session_source::claude_name(id),
        "codex" => codex.as_ref()?.name(id),
        _ => None,
    });
    let upstream = match relay_upstream(hud, |name| std::env::var(name).ok()) {
        Ok(upstream) => upstream,
        Err(error) => {
            crate::notice::post(&format!("HUD relay: {error}"));
            None
        }
    };
    let hub = Hub::start(Settings {
        serial_port: hud.serial_port.clone(),
        labels: Labels {
            folder: hud.include_folder,
            session_name: hud.include_session_name,
        },
        heartbeat: HEARTBEAT,
        // A port that does not exist is tried this often (AH-373): opening an absent path costs
        // next to nothing, and the device gets its data within about a second of plugging in.
        retry: Duration::from_secs(1),
        names,
        notice: Box::new(crate::notice::post),
        upstream,
    });
    hub.usage_display(config.codex.usage.display);
    for (agent, view) in LAST_USAGE.lock().unwrap_or_else(|e| e.into_inner()).iter() {
        hub.usage(*agent, view.as_ref());
    }
    *running() = Some(hub);
}

/// The configured upstream with its token taken from the environment; the error names the
/// variable, never its value.
fn relay_upstream(
    hud: &crate::config::Hud,
    env: impl Fn(&str) -> Option<String>,
) -> Result<Option<Upstream>, String> {
    let (Some(url), Some(token)) = (&hud.upstream, &hud.upstream_token) else {
        return Ok(None);
    };
    let (token, _) = crate::template::expand_env(token, &env)?;
    Upstream::new(url, token).map(Some)
}

/// Stops the resident's HUD; its worker ends within a moment.
pub fn stop() {
    let hub = running().take();
    drop(hub);
}

/// Hands a resident event to the HUD, if it runs.
pub fn observe(event: &Event) {
    if let Some(hub) = running().as_ref() {
        hub.observe(event);
    }
}

/// Tells the HUD, if it runs, that a session's wait card was closed (AH-355).
pub fn dismissed(source: &crate::events::Source, session_id: &str) {
    if let Some(hub) = running().as_ref() {
        hub.dismissed(source, session_id);
    }
}

/// Hands a session's newly reported name to the HUD, if it runs (AH-346).
pub fn session_name(harness: &str, session_id: &str, name: &str) {
    if let Some(hub) = running().as_ref() {
        hub.session_name(harness, session_id, name);
    }
}

/// Records an agent's quota and hands it to the HUD, if it runs.
pub fn usage(agent: Agent, view: Option<&View>) {
    {
        let mut last = LAST_USAGE.lock().unwrap_or_else(|e| e.into_inner());
        last.retain(|(a, _)| *a != agent);
        last.push((agent, view.cloned()));
    }
    if let Some(hub) = running().as_ref() {
        hub.usage(agent, view);
    }
}

/// What `GET /v1/hud` shows now.
pub fn view() -> crate::remote::HudView {
    use crate::remote::HudView;
    match running().as_ref() {
        Some(hub) if !hub.paused() => match hub.snapshot() {
            Some(snapshot) => HudView::Ready(snapshot),
            None => HudView::Waiting,
        },
        _ => HudView::Off,
    }
}

/// The resident's answer to `--hud-screenshot` (AH-347): `None` starts a screenshot, `Some(id)` asks
/// about it.
pub fn shot_reply(id: Option<u32>) -> ShotReply {
    let guard = running();
    let Some(hub) = guard.as_ref() else {
        return ShotReply::Failed {
            failure: Failure::Off,
        };
    };
    match id {
        None => match hub.start_shot() {
            Ok(id) => ShotReply::Started { id },
            Err(failure) => ShotReply::Failed { failure },
        },
        Some(id) => ShotReply::from_progress(hub.shot(id)),
    }
}

/// The resident's answer to `--hud-diag` (AH-367): without `id` starts a request, with it asks
/// about it.
pub fn diag_reply(id: Option<u32>, from: Option<u64>) -> DiagReply {
    let guard = running();
    let Some(hub) = guard.as_ref() else {
        return DiagReply::Failed {
            failure: Failure::Off,
        };
    };
    match id {
        None => match from.map_or_else(|| hub.start_diag(), |from| hub.start_log(from)) {
            Ok(id) => DiagReply::Started { id },
            Err(failure) => DiagReply::Failed { failure },
        },
        Some(id) => DiagReply::from_progress(hub.diag(id)),
    }
}

/// The resident's answer to `--hud-show` (AH-348): `show` starts a request, `id` asks about it.
pub fn show_reply(show: Option<Show>, id: Option<u32>) -> ShowReply {
    let guard = running();
    let failed = |failure| ShowReply::Failed { failure };
    let Some(hub) = guard.as_ref() else {
        return failed(Failure::Off);
    };
    match (show, id) {
        (Some(show), None) if show.valid() => match hub.start_show(show) {
            Ok(id) => ShowReply::Started { id },
            Err(failure) => failed(failure),
        },
        (None, Some(id)) => ShowReply::from_progress(hub.show(id)),
        _ => failed(Failure::Refused),
    }
}

/// The state of the tray's HUD switch: `None` when `[hud]` is off (the item is then hidden).
pub fn enabled() -> Option<bool> {
    running().as_ref().map(|hub| !hub.paused())
}

/// Flips the tray's HUD switch and returns the new state; `None` when `[hud]` is off.
pub fn toggle() -> Option<bool> {
    let guard = running();
    let hub = guard.as_ref()?;
    hub.set_paused(!hub.paused());
    Some(!hub.paused())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hud(token: &str) -> crate::config::Hud {
        crate::config::Hud {
            upstream: Some("http://10.0.0.5:47821".into()),
            upstream_token: Some(token.into()),
            ..Default::default()
        }
    }

    #[test]
    fn the_upstream_token_comes_from_the_named_variable() {
        let upstream = relay_upstream(&hud("${HUD_UP}"), |name| {
            (name == "HUD_UP").then(|| "a".repeat(64))
        });
        assert!(matches!(upstream, Ok(Some(_))));
    }

    /// AH-340 on every OS (the pseudo-terminal tests in `tests/hud_serial.rs` are Unix only): a
    /// serial port that does not exist is a device not plugged in, and raises no notice.
    #[test]
    fn an_absent_serial_port_raises_no_notice() {
        let absent = if cfg!(windows) {
            r"\\.\aherald-hud-absent-port".to_owned()
        } else {
            std::env::temp_dir()
                .join(format!("aherald-hud-absent-{}", std::process::id()))
                .join("port")
                .to_string_lossy()
                .into_owned()
        };
        let notices = std::sync::Arc::new(Mutex::new(Vec::<String>::new()));
        let seen = notices.clone();
        let hub = Hub::start(Settings {
            serial_port: Some(absent),
            labels: Labels::default(),
            heartbeat: HEARTBEAT,
            retry: Duration::from_millis(20),
            names: Box::new(|_, _| None),
            notice: Box::new(move |text| lock(&seen).push(text.to_owned())),
            upstream: None,
        });
        let mut event = Event::demo("turn_complete").expect("a demo event");
        event.activity = true;
        for i in 0..5 {
            event.session_id = Some(format!("s{i}"));
            hub.observe(&event);
            std::thread::sleep(Duration::from_millis(40));
        }
        drop(hub);
        assert!(lock(&notices).is_empty(), "{:?}", lock(&notices));
    }

    fn quiet_hub(serial_port: Option<String>) -> Hub {
        Hub::start(Settings {
            serial_port,
            labels: Labels::default(),
            heartbeat: HEARTBEAT,
            retry: Duration::from_millis(20),
            names: Box::new(|_, _| None),
            notice: Box::new(|_| {}),
            upstream: None,
        })
    }

    /// AH-347 on every OS: a screenshot needs `[hud]` on, a serial port and a device on it, and says
    /// at once which one is missing.
    #[test]
    fn a_screenshot_says_at_once_what_is_missing() {
        assert_eq!(
            shot_reply(None),
            ShotReply::Failed {
                failure: Failure::Off
            },
            "no hub runs in this test process"
        );
        assert_eq!(quiet_hub(None).start_shot(), Err(Failure::NoPort));
        let absent = std::env::temp_dir()
            .join(format!("aherald-hud-shot-absent-{}", std::process::id()))
            .join("port")
            .to_string_lossy()
            .into_owned();
        let hub = quiet_hub(Some(absent));
        assert_eq!(hub.start_shot(), Err(Failure::NoDevice));
        hub.set_paused(true);
        assert_eq!(hub.start_shot(), Err(Failure::Off));
        assert_eq!(hub.shot(1), Progress::Failed(Failure::Lost));
    }

    /// AH-348: showing a page needs the same as a screenshot and says at once what is missing.
    #[test]
    fn showing_a_page_says_at_once_what_is_missing() {
        let show = || Show::new("clock", None, None).unwrap();
        assert_eq!(
            show_reply(Some(show()), None),
            ShowReply::Failed {
                failure: Failure::Off
            },
            "no hub runs in this test process"
        );
        assert_eq!(quiet_hub(None).start_show(show()), Err(Failure::NoPort));
        let absent = std::env::temp_dir()
            .join(format!("aherald-hud-show-absent-{}", std::process::id()))
            .join("port")
            .to_string_lossy()
            .into_owned();
        let hub = quiet_hub(Some(absent));
        assert_eq!(hub.start_show(show()), Err(Failure::NoDevice));
        hub.set_paused(true);
        assert_eq!(hub.start_show(show()), Err(Failure::Off));
        assert_eq!(hub.show(1), hud_show::Progress::Failed(Failure::Lost));
    }

    #[test]
    fn a_missing_token_variable_is_named_in_the_error() {
        let error = relay_upstream(&hud("${HUD_UP}"), |_| None)
            .err()
            .expect("an error");
        assert!(error.contains("HUD_UP"), "{error}");
    }
}

//! The desk HUD in a resident: a [`Hub`] holds the [`crate::hud::Model`], takes events and quota
//! without blocking, and a worker thread sends the snapshot over the serial port when it changes,
//! when the device says hello and as a heartbeat. With no port it sleeps until something changes.
use crate::{
    agent::Agent,
    events::Event,
    hud::{Labels, Model, Snapshot},
    hud_link::{Incoming, Lines, heartbeat_frame, parse_line, snapshot_frame},
    serial::{Port, Ready, Waker},
    usage::Bucket,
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

/// How often an unchanged snapshot is confirmed with a heartbeat.
pub const HEARTBEAT: Duration = Duration::from_secs(20);

/// Finds a session's name: `(harness, session id)`, called on the worker thread.
pub type Names = Box<dyn Fn(&str, &str) -> Option<String> + Send>;

pub struct Settings {
    /// The device's serial port; none, no serial link.
    pub serial_port: Option<String>,
    pub labels: Labels,
    pub heartbeat: Duration,
    /// How soon a port that failed to open is tried again, at the next change after it.
    pub retry: Duration,
    pub names: Names,
    /// Shows a problem the user must fix (a port that cannot be opened).
    pub notice: Box<dyn Fn(&str) + Send>,
    /// Relay mode: show this upstream's snapshot instead of local events.
    pub upstream: Option<crate::hud_relay::Upstream>,
}

struct Shared {
    model: Mutex<Model>,
    /// `None` only when the OS refused one; then there is no worker to wake.
    waker: Option<Waker>,
    stop: AtomicBool,
}

pub struct Hub {
    shared: Arc<Shared>,
    worker: Option<JoinHandle<()>>,
}

impl Shared {
    fn wake(&self) {
        if let Some(waker) = &self.waker {
            waker.wake();
        }
    }
}

fn lock(model: &Mutex<Model>) -> MutexGuard<'_, Model> {
    model.lock().unwrap_or_else(|e| e.into_inner())
}

impl Hub {
    /// Starts the worker. A waker that cannot be made leaves the hub without a serial link; the
    /// snapshot is still kept.
    pub fn start(settings: Settings) -> Self {
        let waker = match Waker::new() {
            Ok(waker) => Some(waker),
            Err(error) => {
                (settings.notice)(&format!("HUD: cannot start the serial link ({error})"));
                None
            }
        };
        let shared = Arc::new(Shared {
            model: Mutex::new(Model::new(settings.labels)),
            waker,
            stop: AtomicBool::new(false),
        });
        let worker = shared.waker.is_some().then(|| {
            let shared = shared.clone();
            std::thread::spawn(move || work(&shared, settings))
        });
        Self { shared, worker }
    }

    /// Takes a resident event; never blocks on I/O.
    pub fn observe(&self, event: &Event) {
        lock(&self.shared.model).observe(event, unix_now());
        self.shared.wake();
    }

    /// Takes an agent's quota; never blocks on I/O.
    pub fn usage(&self, agent: Agent, bucket: Option<&Bucket>) {
        lock(&self.shared.model).set_quota(agent, bucket);
        self.shared.wake();
    }

    /// The current snapshot; `None` while a relay has none that is fresh.
    pub fn snapshot(&self) -> Option<Snapshot> {
        Some(lock(&self.shared.model).snapshot(unix_now()))
    }
}

impl Drop for Hub {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        self.shared.wake();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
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
        while !shared.stop.load(Ordering::Acquire) {
            resolve_names(shared, &settings);
            waker.wait(None);
        }
        return;
    };
    let mut port: Option<Port> = None;
    let mut last_try: Option<Instant> = None;
    let mut reported: Option<String> = None;
    // Once the device was there, a port that is gone is a device unplugged, not a mistake.
    let mut opened_once = false;
    let mut sent: Option<u64> = None;
    let mut last_send = Instant::now();
    let mut hello = false;
    let mut lines = Lines::default();
    let mut buffer = [0u8; 512];
    while !shared.stop.load(Ordering::Acquire) {
        resolve_names(shared, &settings);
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
                    if !opened_once {
                        let text = format!("HUD: cannot open the serial port {path} ({error})");
                        crate::notice::report_changed_with(
                            &settings.notice,
                            &mut reported,
                            Err(text),
                        );
                    }
                    // Try again at the next change, not on a timer.
                    waker.wait(None);
                }
            }
            continue;
        };
        let snapshot = lock(&shared.model).snapshot(unix_now());
        let frame = if hello || sent != Some(snapshot.rev) {
            Some(snapshot_frame(&snapshot))
        } else if last_send.elapsed() >= settings.heartbeat {
            Some(heartbeat_frame(snapshot.now))
        } else {
            None
        };
        if let Some(frame) = frame {
            if open.write_all(frame.as_bytes(), WRITE_LIMIT).is_err() {
                port = None;
                continue;
            }
            (sent, hello, last_send) = (Some(snapshot.rev), false, Instant::now());
        }
        let wait = settings.heartbeat.saturating_sub(last_send.elapsed());
        match open.wait(waker, wait) {
            Ok(Ready::Readable) => loop {
                match open.read(&mut buffer) {
                    Ok(0) => break,
                    Ok(n) => {
                        for line in lines.push(&buffer[..n]) {
                            hello |= parse_line(&line) == Some(Incoming::Hello);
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
static LAST_USAGE: Mutex<Vec<(Agent, Option<Bucket>)>> = Mutex::new(Vec::new());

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
    let hub = Hub::start(Settings {
        serial_port: hud.serial_port.clone(),
        labels: Labels {
            folder: hud.include_folder,
            session_name: hud.include_session_name,
        },
        heartbeat: HEARTBEAT,
        retry: Duration::from_secs(5),
        names,
        notice: Box::new(crate::notice::post),
        upstream: None,
    });
    for (agent, bucket) in LAST_USAGE.lock().unwrap_or_else(|e| e.into_inner()).iter() {
        hub.usage(*agent, bucket.as_ref());
    }
    *running() = Some(hub);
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

/// Records an agent's quota and hands it to the HUD, if it runs.
pub fn usage(agent: Agent, bucket: Option<&Bucket>) {
    {
        let mut last = LAST_USAGE.lock().unwrap_or_else(|e| e.into_inner());
        last.retain(|(a, _)| *a != agent);
        last.push((agent, bucket.cloned()));
    }
    if let Some(hub) = running().as_ref() {
        hub.usage(agent, bucket);
    }
}

/// The resident's current snapshot, if the HUD runs.
pub fn snapshot() -> Option<Snapshot> {
    running().as_ref().and_then(Hub::snapshot)
}

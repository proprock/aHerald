//! The desk HUD over a serial port (AH-325), with a pseudo-terminal standing in for the device.
#![cfg(unix)]
use aherald::{
    events::{Event, Kind, Source},
    hud::{Labels, Snapshot, State},
    hud_link::{Lines, crc32, frame},
    hud_service::{Hub, Settings},
};
use std::{
    os::fd::{AsRawFd, FromRawFd, OwnedFd},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

const WAIT: Duration = Duration::from_secs(5);

/// The device's end of a pseudo-terminal and the path of the host's end.
struct Device {
    master: OwnedFd,
    _slave: OwnedFd,
    path: String,
    lines: Lines,
    pending: std::collections::VecDeque<Vec<u8>>,
}

impl Device {
    fn new() -> Self {
        let (mut master, mut slave) = (0, 0);
        let mut name = [0 as libc::c_char; 128];
        // SAFETY: the out-pointers are live locals; `name` has room for the slave's path.
        let ok = unsafe {
            libc::openpty(
                &mut master,
                &mut slave,
                name.as_mut_ptr(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        assert_eq!(ok, 0, "openpty failed");
        // SAFETY: openpty returned two new descriptors and a NUL-terminated path.
        let (master, slave, path) = unsafe {
            (
                OwnedFd::from_raw_fd(master),
                OwnedFd::from_raw_fd(slave),
                std::ffi::CStr::from_ptr(name.as_ptr())
                    .to_string_lossy()
                    .into_owned(),
            )
        };
        // SAFETY: plain termios calls on the live slave descriptor, to take echo off before the
        // host opens it.
        unsafe {
            let mut t: libc::termios = std::mem::zeroed();
            libc::tcgetattr(slave.as_raw_fd(), &mut t);
            libc::cfmakeraw(&mut t);
            libc::tcsetattr(slave.as_raw_fd(), libc::TCSANOW, &t);
        }
        Self {
            master,
            _slave: slave,
            path,
            lines: Lines::default(),
            pending: Default::default(),
        }
    }

    /// The next host frame within `limit`, as its JSON value, or `None`.
    fn next(&mut self, limit: Duration) -> Option<serde_json::Value> {
        let deadline = Instant::now() + limit;
        loop {
            if let Some(line) = self.pending.pop_front() {
                let text = String::from_utf8(line).unwrap();
                let rest = text.strip_prefix("AHUD1 ").expect("a frame");
                let (crc, json) = rest.split_at(8);
                let json = &json[1..];
                assert_eq!(
                    u32::from_str_radix(crc, 16).unwrap(),
                    crc32(json.as_bytes())
                );
                return Some(serde_json::from_str(json).unwrap());
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return None;
            }
            let mut fds = [libc::pollfd {
                fd: self.master.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            }];
            // SAFETY: one live pollfd.
            let n = unsafe { libc::poll(fds.as_mut_ptr(), 1, left.as_millis() as i32) };
            if n <= 0 {
                continue;
            }
            let mut buffer = [0u8; 4096];
            // SAFETY: reads into a live buffer from the owned master.
            let n = unsafe {
                libc::read(
                    self.master.as_raw_fd(),
                    buffer.as_mut_ptr().cast(),
                    buffer.len(),
                )
            };
            if n <= 0 {
                continue;
            }
            let lines = self.lines.push(&buffer[..n as usize]);
            self.pending.extend(lines);
        }
    }

    /// The next snapshot frame that has `count` sessions, skipping heartbeats and earlier frames
    /// (the worker may send the empty snapshot before the test's first event).
    fn snapshot_with(&mut self, count: usize, limit: Duration) -> Option<Snapshot> {
        let deadline = Instant::now() + limit;
        while let Some(snapshot) = self.snapshot(deadline.saturating_duration_since(Instant::now()))
        {
            if snapshot.sessions.len() == count {
                return Some(snapshot);
            }
        }
        None
    }

    /// The next snapshot frame, skipping heartbeats.
    fn snapshot(&mut self, limit: Duration) -> Option<Snapshot> {
        let deadline = Instant::now() + limit;
        while let Some(value) = self.next(deadline.saturating_duration_since(Instant::now())) {
            if value.get("v").is_some() {
                return Some(serde_json::from_value(value).unwrap());
            }
        }
        None
    }

    fn send(&self, json: &str) {
        self.send_line(&frame(json));
    }

    /// Writes a whole framed line, which may be longer than the pseudo-terminal's buffer.
    fn send_line(&self, line: &str) {
        let mut bytes = line.as_bytes();
        while !bytes.is_empty() {
            // SAFETY: writes from the live slice to the owned master.
            let n =
                unsafe { libc::write(self.master.as_raw_fd(), bytes.as_ptr().cast(), bytes.len()) };
            assert!(n > 0, "cannot write to the pseudo-terminal");
            bytes = &bytes[n as usize..];
        }
    }
}

fn settings(port: Option<String>, heartbeat: Duration) -> (Settings, Arc<Mutex<Vec<String>>>) {
    let notices = Arc::new(Mutex::new(Vec::new()));
    let seen = notices.clone();
    (
        Settings {
            serial_port: port,
            labels: Labels::default(),
            heartbeat,
            retry: Duration::from_millis(50),
            names: Box::new(|_, _| None),
            notice: Box::new(move |text| seen.lock().unwrap().push(text.to_owned())),
            upstream: None,
        },
        notices,
    )
}

fn activity(session: &str) -> Event {
    let mut e = Event::demo(Kind::TurnComplete.name()).unwrap();
    e.source = Source::ClaudeHook;
    e.session_id = Some(session.into());
    e.activity = true;
    e
}

#[test]
fn a_change_reaches_the_device_as_a_snapshot_frame() {
    let mut device = Device::new();
    let (settings, _) = settings(Some(device.path.clone()), Duration::from_secs(60));
    let hub = Hub::start(settings);
    hub.observe(&activity("s1"));
    let snapshot = device
        .snapshot_with(1, WAIT)
        .expect("a snapshot with the session");
    assert_eq!(snapshot.sessions[0].state, State::Working);
}

#[test]
fn a_hello_gets_the_current_snapshot_again() {
    let mut device = Device::new();
    let (settings, _) = settings(Some(device.path.clone()), Duration::from_secs(60));
    let hub = Hub::start(settings);
    hub.observe(&activity("s1"));
    let first = device
        .snapshot_with(1, WAIT)
        .expect("a snapshot with the session");
    device.send(r#"{"hello":{"fw":"0.1.0","proto":[1],"w":480,"h":800}}"#);
    let again = device.snapshot(WAIT).expect("a snapshot after hello");
    assert_eq!(again.rev, first.rev);
}

#[test]
fn an_unchanged_snapshot_is_confirmed_by_a_heartbeat() {
    let mut device = Device::new();
    let (settings, _) = settings(Some(device.path.clone()), Duration::from_millis(200));
    let hub = Hub::start(settings);
    hub.observe(&activity("s1"));
    device
        .snapshot_with(1, WAIT)
        .expect("a snapshot with the session");
    let beat = device.next(WAIT).expect("a heartbeat");
    assert!(beat.get("hb").and_then(|v| v.as_i64()).is_some(), "{beat}");
}

/// Sends 20 changes to a hub whose port does not open, checks that none of them blocked, and
/// returns the notices it showed once the worker had time for every retry.
fn notices_for_a_port_that_does_not_open(path: &str) -> (Hub, Vec<String>) {
    let (settings, notices) = settings(Some(path.into()), Duration::from_secs(60));
    let hub = Hub::start(settings);
    let started = Instant::now();
    for i in 0..20 {
        hub.observe(&activity(&format!("s{i}")));
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(started.elapsed() < Duration::from_secs(2));
    // Each change after the retry delay is one more attempt; give the last one time to report.
    hub.observe(&activity("last"));
    std::thread::sleep(Duration::from_millis(300));
    let seen = notices.lock().unwrap().clone();
    assert_eq!(hub.snapshot().unwrap().sessions.len(), 21);
    (hub, seen)
}

/// AH-340: the serial port is a fallback beside Wi-Fi, so a device that is not plugged in (its
/// port does not exist) is not a problem to report.
#[test]
fn an_absent_port_is_not_reported_and_never_blocks() {
    let (_hub, notices) = notices_for_a_port_that_does_not_open("/nonexistent/aherald-hud-test");
    assert!(notices.is_empty(), "{notices:?}");
}

/// AH-373: a port that appears after the hub started (the cable plugged in) is opened on a timer,
/// not only at the next change, so the device gets the snapshot while nothing changes.
#[test]
fn a_port_that_appears_later_is_opened_without_a_change() {
    let mut device = Device::new();
    let dir = std::env::temp_dir().join(format!("aherald-hud-later-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let link = dir.join("port");
    let (settings, _) = settings(
        Some(link.to_string_lossy().into_owned()),
        Duration::from_secs(60),
    );
    let hub = Hub::start(settings);
    hub.observe(&activity("s1"));
    // The worker tries, finds no port, and nothing changes after that.
    std::thread::sleep(Duration::from_millis(300));
    std::os::unix::fs::symlink(&device.path, &link).unwrap();
    let snapshot = device.snapshot_with(1, Duration::from_secs(3));
    let _ = std::fs::remove_dir_all(&dir);
    drop(hub);
    assert!(snapshot.is_some(), "the port that appeared was not opened");
}

/// A port just plugged in may refuse the first open, for example until udev has set its permissions
/// or while another program probes it (AH-379).
#[test]
fn a_port_that_refuses_at_first_is_opened_without_a_change() {
    let mut device = Device::new();
    let dir = std::env::temp_dir().join(format!("aherald-hud-refuses-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let port = dir.join("port");
    std::fs::write(&port, b"").unwrap();
    let (settings, _) = settings(
        Some(port.to_string_lossy().into_owned()),
        Duration::from_secs(60),
    );
    let hub = Hub::start(settings);
    hub.observe(&activity("s1"));
    // The worker tries, is refused, and nothing changes after that.
    std::thread::sleep(Duration::from_millis(300));
    std::fs::remove_file(&port).unwrap();
    std::os::unix::fs::symlink(&device.path, &port).unwrap();
    let snapshot = device.snapshot_with(1, Duration::from_secs(3));
    let _ = std::fs::remove_dir_all(&dir);
    drop(hub);
    assert!(snapshot.is_some(), "the port was not tried again");
}

/// A port that exists but cannot be used (here a plain file, which is no terminal) is a mistake to
/// fix, reported once.
#[test]
fn a_port_that_exists_but_cannot_be_opened_is_reported_once() {
    let dir = std::env::temp_dir().join(format!("aherald-hud-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("not-a-port");
    std::fs::write(&path, b"").unwrap();
    let (_hub, notices) = notices_for_a_port_that_does_not_open(path.to_str().unwrap());
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert!(notices[0].contains("HUD"), "{}", notices[0]);
}

#[test]
fn stopping_the_hub_ends_its_worker_promptly() {
    let device = Device::new();
    let (settings, _) = settings(Some(device.path.clone()), Duration::from_secs(60));
    let hub = Hub::start(settings);
    hub.observe(&activity("s1"));
    let started = Instant::now();
    drop(hub);
    assert!(started.elapsed() < Duration::from_secs(1));
}

/// Paused from the tray, the hub lets go of the port, so another program can take it, and keeps
/// taking events; resumed, it opens the port again and sends what changed meanwhile.
#[test]
fn a_paused_hub_lets_the_port_go_and_catches_up_when_resumed() {
    let mut device = Device::new();
    let (settings, _) = settings(Some(device.path.clone()), Duration::from_secs(60));
    let hub = Hub::start(settings);
    hub.observe(&activity("s1"));
    device
        .snapshot_with(1, WAIT)
        .expect("a snapshot with the session");
    hub.set_paused(true);
    assert!(hub.paused());
    let deadline = Instant::now() + WAIT;
    let taken = loop {
        match aherald::serial::Port::open(&device.path) {
            Ok(port) => break port,
            Err(_) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(10)),
            Err(error) => panic!("the paused hub still holds the port: {error}"),
        }
    };
    hub.observe(&activity("s2"));
    drop(taken);
    hub.set_paused(false);
    assert!(!hub.paused());
    device
        .snapshot_with(2, WAIT)
        .expect("the snapshot with both sessions after resuming");
}

mod provisioning {
    use super::*;
    use aherald::hud_provision::{Outcome, Provision, run};

    const TOKEN: &str = "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210";
    const SECRET: &str = "very-secret-psk";

    fn provision() -> Provision {
        Provision::new("Net", SECRET.into(), "http://192.168.1.10:47821", TOKEN).unwrap()
    }

    /// Runs the provisioning against a device that answers with `answer` (or not at all).
    fn against(answer: Option<&'static str>, timeout: Duration) -> Result<Outcome, String> {
        let mut device = Device::new();
        let path = device.path.clone();
        let host = std::thread::spawn(move || run(&path, &provision(), timeout));
        let got = device.next(WAIT).expect("the provisioning frame");
        assert_eq!(got["provision"]["psk"], SECRET);
        if let Some(answer) = answer {
            device.send(answer);
        }
        host.join().unwrap()
    }

    #[test]
    fn a_device_that_accepts_is_provisioned() {
        let outcome = against(Some(r#"{"provisioned":true}"#), WAIT);
        assert_eq!(outcome, Ok(Outcome::Provisioned));
    }

    #[test]
    fn a_device_that_refuses_says_so() {
        let outcome = against(Some(r#"{"provisioned":false,"reason":"no network"}"#), WAIT);
        assert_eq!(outcome, Ok(Outcome::Refused));
    }

    #[test]
    fn a_silent_device_times_out() {
        let outcome = against(None, Duration::from_millis(300));
        assert_eq!(outcome, Ok(Outcome::NoAnswer));
    }

    #[test]
    fn a_port_that_cannot_be_opened_is_an_error_without_the_password() {
        let error = run(
            "/nonexistent/aherald-hud-test",
            &provision(),
            Duration::from_millis(100),
        )
        .unwrap_err();
        assert!(error.contains("/nonexistent/aherald-hud-test"), "{error}");
        assert!(!error.contains(SECRET), "{error}");
    }

    #[test]
    fn a_port_already_held_is_refused_as_busy() {
        let device = Device::new();
        let (settings, _) = settings(Some(device.path.clone()), Duration::from_secs(60));
        let hub = Hub::start(settings);
        hub.observe(&activity("s1"));
        std::thread::sleep(Duration::from_millis(200));
        let error = run(&device.path, &provision(), Duration::from_millis(100)).unwrap_err();
        assert!(error.contains("aherald --quit"), "{error}");
    }
}

#[test]
fn a_relay_whose_upstream_went_quiet_stops_confirming_so_the_device_goes_stale() {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    // One answer with a one-second freshness, then the upstream is gone.
    std::thread::spawn(move || {
        let body = r#"{"v":1,"rev":5,"now":1000,"stale_after":1,"sessions":[],"usage":{}}"#;
        if let Ok((mut stream, _)) = listener.accept() {
            let mut chunk = [0u8; 2048];
            let _ = stream.read(&mut chunk);
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    let mut device = Device::new();
    let (mut settings, _) = settings(Some(device.path.clone()), Duration::from_millis(200));
    settings.upstream = Some(
        aherald::hud_relay::Upstream::new(
            &url,
            "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210".into(),
        )
        .unwrap(),
    );
    let _hub = Hub::start(settings);
    let first = device.snapshot(WAIT).expect("the upstream snapshot");
    assert_eq!(first.rev, 1);
    // Heartbeats while fresh, then silence.
    std::thread::sleep(Duration::from_millis(1300));
    while device.next(Duration::from_millis(50)).is_some() {}
    assert!(device.next(Duration::from_millis(600)).is_none());
}

/// AH-347: a screenshot of the device's screen, asked for through the hub that holds the port.
mod screenshot {
    use super::*;
    use aherald::hud_shot::{Failure, Frame, Progress, reply_frames};

    const CAPS: &str = r#"{"hello":{"fw":"0.3.0","proto":[1],"w":800,"h":480,"caps":["shot"]}}"#;

    /// A hub on a device that has said `hello`, once the hub answered it.
    fn hub_with(hello: &str) -> (Device, Hub) {
        let mut device = Device::new();
        let (settings, _) = settings(Some(device.path.clone()), Duration::from_secs(60));
        let hub = Hub::start(settings);
        hub.observe(&activity("s1"));
        device
            .snapshot_with(1, WAIT)
            .expect("a snapshot with the session");
        device.send(hello);
        device.snapshot(WAIT).expect("the snapshot after hello");
        (device, hub)
    }

    /// The id of the next screenshot request the device gets, skipping other frames.
    fn request(device: &mut Device) -> Option<u32> {
        let deadline = Instant::now() + WAIT;
        while let Some(value) = device.next(deadline.saturating_duration_since(Instant::now())) {
            if let Some(id) = value.get("shot").and_then(serde_json::Value::as_u64) {
                return u32::try_from(id).ok();
            }
        }
        None
    }

    /// How the screenshot `id` ends, polled as the command line does.
    fn outcome(hub: &Hub, id: u32, limit: Duration) -> Progress {
        let deadline = Instant::now() + limit;
        loop {
            let progress = hub.shot(id);
            if progress != Progress::Pending || Instant::now() > deadline {
                return progress;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn a_screenshot_arrives_while_snapshots_keep_flowing() {
        let (mut device, hub) = hub_with(CAPS);
        let id = hub.start_shot().expect("a screenshot starts");
        assert_eq!(request(&mut device), Some(id));
        // A portrait screen, as the device sends it when it stands upright.
        let levels: Vec<u8> = (0..480u32 * 800)
            .map(|i| (((i % 480) / 40 + (i / 480) / 40) % 4) as u8)
            .collect();
        let frame = Frame::from_levels(480, 800, &levels).unwrap();
        let lines = reply_frames(id, &frame);
        assert!(lines.len() > 1, "the test needs more than one chunk");
        device.send_line(&lines[0]);
        // An agent event in the middle of the transfer still reaches the device.
        hub.observe(&activity("s2"));
        device
            .snapshot_with(2, WAIT)
            .expect("a snapshot during the screenshot");
        for line in &lines[1..] {
            device.send_line(line);
        }
        assert_eq!(outcome(&hub, id, WAIT), Progress::Done(frame));
        assert_eq!(
            hub.shot(id),
            Progress::Failed(Failure::Lost),
            "a finished screenshot is handed over once"
        );
    }

    #[test]
    fn one_screenshot_at_a_time_and_not_again_at_once() {
        let (mut device, hub) = hub_with(CAPS);
        let id = hub.start_shot().expect("a screenshot starts");
        assert_eq!(hub.start_shot(), Err(Failure::Busy));
        assert_eq!(request(&mut device), Some(id));
        device.send(&format!(r#"{{"shot":{{"id":{id},"error":"busy"}}}}"#));
        assert_eq!(outcome(&hub, id, WAIT), Progress::Failed(Failure::Busy));
        assert_eq!(hub.start_shot(), Err(Failure::TooSoon));
    }

    /// A hub whose port is open on a device that has not said hello yet: it has just been reset by
    /// the port opening and is still starting.
    fn hub_before_hello() -> (Device, Hub) {
        let mut device = Device::new();
        let (settings, _) = settings(Some(device.path.clone()), Duration::from_secs(60));
        let hub = Hub::start(settings);
        hub.observe(&activity("s1"));
        device
            .snapshot_with(1, WAIT)
            .expect("a snapshot with the session");
        (device, hub)
    }

    /// The device's frames for `limit`, as JSON values.
    fn frames_for(device: &mut Device, limit: Duration) -> Vec<serde_json::Value> {
        let deadline = Instant::now() + limit;
        let mut frames = Vec::new();
        while let Some(value) = device.next(deadline.saturating_duration_since(Instant::now())) {
            frames.push(value);
        }
        frames
    }

    /// AH-349: a request made while the device is still starting (the port's opening resets it)
    /// would be lost; it waits for the hello and then goes out.
    #[test]
    fn a_request_before_the_hello_waits_for_it() {
        let (mut device, hub) = hub_before_hello();
        let id = hub.start_shot().expect("a screenshot waits for the device");
        assert!(
            frames_for(&mut device, Duration::from_millis(600))
                .iter()
                .all(|frame| frame.get("shot").is_none()),
            "nothing is asked before the hello"
        );
        assert_eq!(hub.shot(id), Progress::Pending);
        device.send(CAPS);
        assert_eq!(request(&mut device), Some(id));
        let frame = Frame::from_levels(8, 4, &[3; 32]).unwrap();
        for line in reply_frames(id, &frame) {
            device.send_line(&line);
        }
        assert_eq!(outcome(&hub, id, WAIT), Progress::Done(frame));
    }

    /// AH-353: a device already running when the port opened (on Linux opening the port does not
    /// reset it) says no hello while snapshots keep flowing; the request goes out after a short wait.
    #[test]
    fn a_device_that_says_no_hello_is_asked_after_a_short_wait() {
        let (mut device, hub) = hub_before_hello();
        let id = hub.start_shot().expect("a screenshot waits for the device");
        assert_eq!(request(&mut device), Some(id));
        let frame = Frame::from_levels(8, 4, &[3; 32]).unwrap();
        for line in reply_frames(id, &frame) {
            device.send_line(&line);
        }
        assert_eq!(outcome(&hub, id, WAIT), Progress::Done(frame));
    }

    /// AH-349: just after it starts the device has drawn nothing; it is asked again until it has.
    #[test]
    fn a_device_that_has_drawn_nothing_yet_is_asked_again() {
        let (mut device, hub) = hub_with(CAPS);
        let id = hub.start_shot().expect("a screenshot starts");
        assert_eq!(request(&mut device), Some(id));
        device.send(&format!(r#"{{"shot":{{"id":{id},"error":"no_frame"}}}}"#));
        assert_eq!(hub.shot(id), Progress::Pending);
        assert_eq!(request(&mut device), Some(id), "asked again");
        let frame = Frame::from_levels(8, 4, &[0; 32]).unwrap();
        for line in reply_frames(id, &frame) {
            device.send_line(&line);
        }
        assert_eq!(outcome(&hub, id, WAIT), Progress::Done(frame));
    }

    #[test]
    fn a_device_whose_hello_does_not_name_screenshots_is_refused_at_once() {
        let (_device, hub) = hub_with(r#"{"hello":{"fw":"0.2.0","proto":[1],"w":800,"h":480}}"#);
        assert_eq!(hub.start_shot(), Err(Failure::TooOld));
    }

    #[test]
    fn a_device_that_never_answers_times_out() {
        let (mut device, hub) = hub_with(CAPS);
        let id = hub.start_shot().expect("a screenshot starts");
        assert_eq!(request(&mut device), Some(id));
        assert_eq!(
            outcome(&hub, id, Duration::from_secs(6)),
            Progress::Failed(Failure::Timeout)
        );
    }

    #[test]
    fn a_device_that_goes_away_loses_the_screenshot() {
        let (mut device, hub) = hub_with(CAPS);
        let id = hub.start_shot().expect("a screenshot starts");
        assert_eq!(request(&mut device), Some(id));
        drop(device);
        assert_eq!(outcome(&hub, id, WAIT), Progress::Failed(Failure::Lost));
    }
}

/// AH-348: showing a page, asked for through the hub that holds the port.
mod show {
    use super::*;
    use aherald::{
        hud_shot::Failure,
        hud_show::{Progress, Show, Shown},
    };

    const CAPS: &str =
        r#"{"hello":{"fw":"0.3.0","proto":[1],"w":800,"h":480,"caps":["shot","show"]}}"#;

    fn hub_with(hello: &str) -> (Device, Hub) {
        let mut device = Device::new();
        let (settings, _) = settings(Some(device.path.clone()), Duration::from_secs(60));
        let hub = Hub::start(settings);
        hub.observe(&activity("s1"));
        device
            .snapshot_with(1, WAIT)
            .expect("a snapshot with the session");
        device.send(hello);
        device.snapshot(WAIT).expect("the snapshot after hello");
        (device, hub)
    }

    /// The next request with `key` the device gets, skipping other frames.
    fn request(device: &mut Device, key: &str) -> Option<serde_json::Value> {
        let deadline = Instant::now() + WAIT;
        while let Some(value) = device.next(deadline.saturating_duration_since(Instant::now())) {
            if let Some(found) = value.get(key) {
                return Some(found.clone());
            }
        }
        None
    }

    fn outcome(hub: &Hub, id: u32, limit: Duration) -> Progress {
        let deadline = Instant::now() + limit;
        loop {
            let progress = hub.show(id);
            if progress != Progress::Pending || Instant::now() > deadline {
                return progress;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn weather() -> Show {
        Show::new("weather", Some("1"), Some("portrait")).unwrap()
    }

    #[test]
    fn the_device_gets_the_request_and_its_answer_comes_back() {
        let (mut device, hub) = hub_with(CAPS);
        let id = hub.start_show(weather()).expect("the request starts");
        assert_eq!(hub.start_show(weather()), Err(Failure::Busy));
        let asked = request(&mut device, "show").expect("the request");
        assert_eq!(
            asked,
            serde_json::json!({"id": id, "page": "weather", "view": 1, "orientation": "portrait"})
        );
        // An answer to another request is not this one's.
        device.send(&format!(
            r#"{{"shown":{{"id":{},"page":"home","view":0,"orientation":"landscape","auto":true}}}}"#,
            id + 1
        ));
        device.send(&format!(
            r#"{{"shown":{{"id":{id},"page":"weather","view":1,"orientation":"portrait","auto":false}}}}"#
        ));
        let shown = Shown {
            id,
            page: "weather".into(),
            view: 1,
            orientation: "portrait".into(),
            auto: false,
        };
        assert_eq!(outcome(&hub, id, WAIT), Progress::Done(shown));
        assert_eq!(
            hub.show(id),
            Progress::Failed(Failure::Lost),
            "handed over once"
        );
    }

    /// `--hud-show … --hud-screenshot`: the screenshot is asked for only after the page shows.
    #[test]
    fn a_screenshot_after_the_answer_follows_the_request() {
        let (mut device, hub) = hub_with(CAPS);
        let id = hub.start_show(weather()).unwrap();
        request(&mut device, "show").expect("the request");
        device.send(&format!(
            r#"{{"shown":{{"id":{id},"page":"weather","view":1,"orientation":"portrait","auto":false}}}}"#
        ));
        assert!(matches!(outcome(&hub, id, WAIT), Progress::Done(_)));
        let shot = hub.start_shot().expect("the screenshot starts");
        assert_eq!(
            request(&mut device, "shot").and_then(|v| v.as_u64()),
            Some(u64::from(shot))
        );
    }

    /// AH-349: a request made while the device is still starting waits for its hello.
    #[test]
    fn a_request_before_the_hello_waits_for_it() {
        let mut device = Device::new();
        let (settings, _) = settings(Some(device.path.clone()), Duration::from_secs(60));
        let hub = Hub::start(settings);
        hub.observe(&activity("s1"));
        device
            .snapshot_with(1, WAIT)
            .expect("a snapshot with the session");
        let id = hub
            .start_show(weather())
            .expect("the request waits for the device");
        let deadline = Instant::now() + Duration::from_millis(600);
        while let Some(value) = device.next(deadline.saturating_duration_since(Instant::now())) {
            assert!(
                value.get("show").is_none(),
                "nothing is asked before the hello"
            );
        }
        device.send(CAPS);
        let asked = request(&mut device, "show").expect("the request after the hello");
        assert_eq!(asked["id"], serde_json::json!(id));
        device.send(&format!(
            r#"{{"shown":{{"id":{id},"page":"weather","view":1,"orientation":"portrait","auto":false}}}}"#
        ));
        assert!(matches!(outcome(&hub, id, WAIT), Progress::Done(_)));
    }

    /// AH-353: without a hello since the port opened the request still goes out after a short wait.
    #[test]
    fn a_device_that_says_no_hello_is_asked_after_a_short_wait() {
        let mut device = Device::new();
        let (settings, _) = settings(Some(device.path.clone()), Duration::from_secs(60));
        let hub = Hub::start(settings);
        hub.observe(&activity("s1"));
        device
            .snapshot_with(1, WAIT)
            .expect("a snapshot with the session");
        let id = hub
            .start_show(weather())
            .expect("the request waits for the device");
        let asked = request(&mut device, "show").expect("the request without a hello");
        assert_eq!(asked["id"], serde_json::json!(id));
        device.send(&format!(
            r#"{{"shown":{{"id":{id},"page":"weather","view":1,"orientation":"portrait","auto":false}}}}"#
        ));
        assert!(matches!(outcome(&hub, id, WAIT), Progress::Done(_)));
    }

    #[test]
    fn a_device_whose_hello_does_not_name_it_is_refused_at_once() {
        let (_device, hub) =
            hub_with(r#"{"hello":{"fw":"0.3.0","proto":[1],"w":800,"h":480,"caps":["shot"]}}"#);
        assert_eq!(hub.start_show(weather()), Err(Failure::TooOld));
        assert!(hub.start_shot().is_ok(), "the screenshot is still offered");
    }

    #[test]
    fn a_device_that_goes_away_loses_the_request() {
        let (mut device, hub) = hub_with(CAPS);
        let id = hub.start_show(weather()).unwrap();
        request(&mut device, "show").expect("the request");
        drop(device);
        assert_eq!(outcome(&hub, id, WAIT), Progress::Failed(Failure::Lost));
    }
}

/// AH-367: the device's diagnostics, asked for through the hub that holds the port.
mod diag {
    use super::*;
    use aherald::{hud_diag::Progress, hud_shot::Failure};

    const CAPS: &str =
        r#"{"hello":{"fw":"0.36.0","proto":[1],"w":800,"h":480,"caps":["shot","show","diag"]}}"#;

    fn hub_with(hello: &str) -> (Device, Hub) {
        let mut device = Device::new();
        let (settings, _) = settings(Some(device.path.clone()), Duration::from_secs(60));
        let hub = Hub::start(settings);
        hub.observe(&activity("s1"));
        device
            .snapshot_with(1, WAIT)
            .expect("a snapshot with the session");
        device.send(hello);
        device.snapshot(WAIT).expect("the snapshot after hello");
        (device, hub)
    }

    fn request(device: &mut Device) -> Option<serde_json::Value> {
        let deadline = Instant::now() + WAIT;
        while let Some(value) = device.next(deadline.saturating_duration_since(Instant::now())) {
            if let Some(found) = value.get("diag") {
                return Some(found.clone());
            }
        }
        None
    }

    fn outcome(hub: &Hub, id: u32, limit: Duration) -> Progress {
        let deadline = Instant::now() + limit;
        loop {
            let progress = hub.diag(id);
            if progress != Progress::Pending || Instant::now() > deadline {
                return progress;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn the_device_gets_the_request_and_its_parts_come_back_as_one() {
        let (mut device, hub) = hub_with(CAPS);
        let id = hub.start_diag().expect("the request starts");
        assert_eq!(hub.start_diag(), Err(Failure::Busy));
        assert_eq!(
            request(&mut device).expect("the request"),
            serde_json::json!({"id": id})
        );
        // A part of another answer is not this one's.
        device.send(&format!(
            r#"{{"diag":{{"id":{},"part":0,"of":1,"system":{{"fw":"old"}}}}}}"#,
            id + 1
        ));
        device.send(&format!(
            r#"{{"diag":{{"id":{id},"part":1,"of":2,"power":[[2]]}}}}"#
        ));
        assert_eq!(hub.diag(id), Progress::Pending, "one part is still out");
        device.send(&format!(
            r#"{{"diag":{{"id":{id},"part":0,"of":2,"system":{{"fw":"0.36.0"}},"power":[[1]]}}}}"#
        ));
        assert_eq!(
            outcome(&hub, id, WAIT),
            Progress::Done(serde_json::json!({"system":{"fw":"0.36.0"},"power":[[1],[2]]}))
        );
        assert_eq!(
            hub.diag(id),
            Progress::Failed(Failure::Lost),
            "handed over once"
        );
    }

    /// The debug log is asked for from a sequence number and comes back as `log` parts.
    #[test]
    fn the_log_is_asked_for_from_a_number_and_comes_back() {
        let (mut device, hub) = hub_with(
            r#"{"hello":{"fw":"0.36.0","proto":[1],"w":800,"h":480,"caps":["diag","log"]}}"#,
        );
        let id = hub.start_log(7).expect("the request starts");
        assert_eq!(
            hub.start_diag(),
            Err(Failure::Busy),
            "one request at a time"
        );
        let deadline = Instant::now() + WAIT;
        let mut asked = None;
        while let Some(value) = device.next(deadline.saturating_duration_since(Instant::now())) {
            if let Some(found) = value.get("log") {
                asked = Some(found.clone());
                break;
            }
        }
        assert_eq!(asked, Some(serde_json::json!({"id": id, "from": 7})));
        device.send(&format!(
            r#"{{"log":{{"id":{id},"part":0,"of":1,"first":1,"next":8,"more":false,"events":[[7,0,5,1,"x"]]}}}}"#
        ));
        assert!(matches!(outcome(&hub, id, WAIT), Progress::Done(_)));
    }

    #[test]
    fn a_device_without_the_log_is_refused_at_once() {
        let (_device, hub) = hub_with(CAPS);
        assert_eq!(hub.start_log(0), Err(Failure::TooOld));
    }

    #[test]
    fn a_device_whose_hello_does_not_name_it_is_refused_at_once() {
        let (_device, hub) = hub_with(
            r#"{"hello":{"fw":"0.35.8","proto":[1],"w":800,"h":480,"caps":["shot","show"]}}"#,
        );
        assert_eq!(hub.start_diag(), Err(Failure::TooOld));
        assert!(hub.start_shot().is_ok(), "the screenshot is still offered");
    }

    #[test]
    fn a_device_that_goes_away_loses_the_request() {
        let (mut device, hub) = hub_with(CAPS);
        let id = hub.start_diag().unwrap();
        request(&mut device).expect("the request");
        drop(device);
        assert_eq!(outcome(&hub, id, WAIT), Progress::Failed(Failure::Lost));
    }
}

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
        let bytes = frame(json);
        // SAFETY: writes the live frame to the owned master.
        let n = unsafe { libc::write(self.master.as_raw_fd(), bytes.as_ptr().cast(), bytes.len()) };
        assert_eq!(n as usize, bytes.len());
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

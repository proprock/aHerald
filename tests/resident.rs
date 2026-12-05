#![cfg(windows)]
use aherald::{
    ipc::{Request, Response, pipe},
    local::Scope,
    resident,
};
use std::{path::PathBuf, time::Duration};
mod support;

#[test]
fn codex_permission_webhook_only_sends_a_wait_still_open_at_the_deadline() {
    use std::{io::ErrorKind, net::TcpListener, time::Instant};
    use support::{ResidentFixture, fake_http::serve_request, wait_until};

    const OK: &str = "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    let config = format!(
        r#"
[notifications]
enabled = false
[sounds]
enabled = false
[[forward.sinks]]
type = "webhook"
kinds = ["permission_required"]
include_folder = true
url = "http://127.0.0.1:{port}/bot-test/sendMessage"
content_type = "application/json"
body = '{{"chat_id":"test","text":"{{{{text}}}}"}}'
"#
    );
    let mut fixture = ResidentFixture::new("permission-webhook", &config);
    fixture.start().expect("start the private resident");

    let send = |name: &str, session: &str| {
        let payload = serde_json::json!({
            "hook_event_name": name,
            "session_id": session,
            "turn_id": "turn",
            "tool_use_id": "tool",
            "cwd": format!("C:/fixtures/{session}"),
        });
        let event = aherald::events::parse_hook(payload.to_string().as_bytes())
            .unwrap()
            .expect("recognized Codex hook");
        let reply = pipe::request(
            &fixture.scope,
            &Request::Event { event },
            Duration::from_secs(1),
        )
        .expect("deliver the hook event");
        assert!(matches!(reply, Response::Accepted));
    };

    send("PreToolUse", "auto-approved");
    send("PermissionRequest", "auto-approved");
    send("PostToolUse", "auto-approved");
    let submitted = Instant::now();
    send("PermissionRequest", "human-wait");

    let mut captured = None;
    wait_until(
        Duration::from_secs(8),
        Duration::from_millis(20),
        "permission webhook",
        || match listener.accept() {
            Ok((stream, _)) => {
                assert!(submitted.elapsed() >= Duration::from_secs(3));
                captured = Some(serve_request(stream, OK));
                true
            }
            Err(error) if error.kind() == ErrorKind::WouldBlock => false,
            Err(error) => panic!("cannot accept the webhook: {error}"),
        },
    )
    .expect("the human wait reaches the webhook");
    let captured = captured.unwrap();
    assert!(captured.starts_with("POST /bot-test/sendMessage "));
    assert!(captured.contains("human-wait"));
    assert!(!captured.contains("auto-approved"));
    let duplicate = wait_until(
        Duration::from_millis(250),
        Duration::from_millis(15),
        "duplicate permission webhook",
        || match listener.accept() {
            Ok(_) => true,
            Err(error) if error.kind() == ErrorKind::WouldBlock => false,
            Err(error) => panic!("cannot check for duplicate webhooks: {error}"),
        },
    );
    assert!(duplicate.is_err(), "an unexpected second webhook arrived");
}

#[test]
fn resident_crash_restarts_and_accepts_fresh_events() {
    use windows::Win32::{Foundation::*, System::Threading::*};
    let scope = Scope::current(&format!("resident-crash-{}", std::process::id())).unwrap();
    let root = std::env::temp_dir().join(&scope.namespace);
    std::fs::create_dir_all(&root).unwrap();
    let config = root.join("config.toml");
    std::fs::write(
        &config,
        "[notifications]\nenabled=false\n[sounds]\nenabled=false",
    )
    .unwrap();

    let mut cleanup = support::detached::Cleanup::new(scope.clone(), root);
    let exe = PathBuf::from(env!("CARGO_BIN_EXE_aherald"));
    let pid = match resident::ensure(&exe, &config, &scope).unwrap() {
        Response::Status { pid, .. } => pid,
        _ => panic!(),
    };
    cleanup.0.retain(pid).unwrap();
    // SAFETY: PID was returned by this test's private resident; the handle is
    // closed after a bounded wait. No unrelated process is terminated.
    unsafe {
        let handle = OpenProcess(PROCESS_TERMINATE | PROCESS_SYNCHRONIZE, false, pid).unwrap();
        TerminateProcess(handle, 1).unwrap();
        let result = WaitForSingleObject(handle, 3000);
        CloseHandle(handle).unwrap();
        assert_eq!(result, WAIT_OBJECT_0);
    }
    resident::forward(
        &exe,
        &config,
        &scope,
        &aherald::events::Event::demo("permission_required").unwrap(),
    )
    .unwrap();
    cleanup.0.retain_current().unwrap();
    assert!(matches!(
        pipe::request(&scope, &Request::Status, Duration::from_millis(300)).unwrap(),
        Response::Status { queued: 1, .. }
    ));
}

#[test]
fn disabled_terminal_cards_still_resolve_matching_waits_over_ipc() {
    let root = std::env::temp_dir().join(format!("aherald-resolved-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let config = root.join("config.toml");
    std::fs::write(&config, "[notifications]\nenabled=false\n[sounds]\nenabled=false\n[events.interrupted]\nenabled=false").unwrap();
    let scope = Scope::current(&format!("resolved-test-{}", std::process::id())).unwrap();

    let mut cleanup = support::detached::Cleanup::new(scope.clone(), root);
    resident::ensure(
        &PathBuf::from(env!("CARGO_BIN_EXE_aherald")),
        &config,
        &scope,
    )
    .unwrap();
    cleanup.0.retain_current().unwrap();
    let event = |name: &str| {
        aherald::events::parse_hook(
            format!(r#"{{"hook_event_name":"{name}","session_id":"one","turn_id":"turn-a"}}"#)
                .as_bytes(),
        )
        .unwrap()
        .unwrap()
    };
    for name in [
        "PermissionRequest",
        "PermissionRequest",
        "Interrupt",
        "PermissionRequest",
    ] {
        assert!(matches!(
            pipe::request(
                &scope,
                &Request::Event { event: event(name) },
                Duration::from_millis(500)
            )
            .unwrap(),
            Response::Accepted
        ));
        let expected = if name == "PermissionRequest" {
            None
        } else {
            Some(0)
        };
        if let Some(expected) = expected {
            assert!(
                matches!(pipe::request(&scope, &Request::Status, Duration::from_millis(500)).unwrap(), Response::Status { queued, .. } if queued == expected)
            );
        }
    }
    assert!(matches!(
        pipe::request(&scope, &Request::Status, Duration::from_millis(500)).unwrap(),
        Response::Status { queued: 0, .. }
    ));
}
#[test]
fn resident_startup_races_status_forwarding_and_quit() {
    let root = std::env::temp_dir().join(format!("aherald-resident-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let config = root.join("config.toml");
    std::fs::write(
        &config,
        "[notifications]\nenabled=false\n[sounds]\nenabled=false",
    )
    .unwrap();
    let scope = Scope::current(&format!("resident-test-{}", std::process::id())).unwrap();

    let mut cleanup = support::detached::Cleanup::new(scope.clone(), root);
    let mut jobs = Vec::new();
    for _ in 0..4 {
        let config = config.clone();
        let scope = scope.clone();
        jobs.push(std::thread::spawn(move || {
            resident::ensure(
                &PathBuf::from(env!("CARGO_BIN_EXE_aherald")),
                &config,
                &scope,
            )
            .unwrap()
        }));
    }
    let pids: Vec<_> = jobs
        .into_iter()
        .map(|j| match j.join().unwrap() {
            Response::Status { pid, .. } => pid,
            _ => panic!("expected status"),
        })
        .collect();
    cleanup.0.retain_current().unwrap();
    assert!(pids.iter().all(|p| *p == pids[0]));
    assert!(matches!(
        pipe::request(
            &scope,
            &Request::Event {
                event: aherald::events::Event::demo("permission_required").unwrap()
            },
            Duration::from_millis(300)
        )
        .unwrap(),
        Response::Accepted
    ));
    assert!(matches!(
        pipe::request(&scope, &Request::Quit, Duration::from_millis(300)).unwrap(),
        Response::Bye
    ));
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    while scope.acquire().unwrap().is_none() {
        assert!(std::time::Instant::now() < deadline);
        std::thread::yield_now();
    }
}

#[test]
fn sixteen_concurrent_hooks_reach_one_resident_exactly_once() {
    let root = std::env::temp_dir().join(format!("aherald-burst-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let config = root.join("config.toml");
    // Without the AH-304 delay the requests are cards at once, so `queued` counts them.
    std::fs::write(
        &config,
        "[notifications]\nenabled=false\n[sounds]\nenabled=false\n[codex]\npermission_delay_sec=0",
    )
    .unwrap();
    let scope = Scope::current(&format!("burst-test-{}", std::process::id())).unwrap();

    let mut cleanup = support::detached::Cleanup::new(scope.clone(), root);
    let exe = PathBuf::from(env!("CARGO_BIN_EXE_aherald"));
    // All hooks start together against a cold resident, as parallel subagent hooks do.
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(16));
    let jobs: Vec<_> = (0..16)
        .map(|n| {
            let (exe, config, scope, barrier) =
                (exe.clone(), config.clone(), scope.clone(), barrier.clone());
            std::thread::spawn(move || {
                let event = aherald::events::parse_hook(
                    format!(
                        r#"{{"hook_event_name":"PermissionRequest","session_id":"burst-{n}","turn_id":"turn-{n}"}}"#
                    )
                    .as_bytes(),
                )
                .unwrap()
                .unwrap();
                barrier.wait();
                resident::forward(&exe, &config, &scope, &event)
            })
        })
        .collect();
    for job in jobs {
        job.join().unwrap().expect("every concurrent hook succeeds");
    }
    cleanup.0.retain_current().unwrap();
    assert!(matches!(
        pipe::request(&scope, &Request::Status, Duration::from_millis(500)).unwrap(),
        Response::Status { queued: 16, .. }
    ));
}

#[test]
fn resident_uses_one_window_and_switches_and_dismisses_only_selected_event() {
    use aherald::events::Event;
    use std::time::Instant;
    use windows::Win32::{Foundation::*, UI::WindowsAndMessaging::*};
    let scope = Scope::current(&format!("resident-ui-{}", std::process::id())).unwrap();
    let root = std::env::temp_dir().join(&scope.namespace);
    std::fs::create_dir_all(&root).unwrap();
    let config = root.join("config.toml");
    std::fs::write(
        &config,
        "[sounds]\nenabled=false\n[notifications]\nfade_in_ms=0\nfade_out_ms=0",
    )
    .unwrap();

    let mut cleanup = support::detached::Cleanup::new(scope.clone(), root);
    let pid = match resident::ensure(
        &PathBuf::from(env!("CARGO_BIN_EXE_aherald")),
        &config,
        &scope,
    )
    .unwrap()
    {
        Response::Status { pid, .. } => pid,
        _ => panic!(),
    };
    cleanup.0.retain(pid).unwrap();
    for (kind, session) in [("permission_required", "one"), ("input_required", "two")] {
        let mut event = Event::demo(kind).unwrap();
        event.session_id = Some(session.into());
        pipe::request(
            &scope,
            &Request::Event { event },
            Duration::from_millis(200),
        )
        .unwrap();
    }
    struct Found {
        pid: u32,
        windows: Vec<HWND>,
    }
    unsafe extern "system" fn find(h: HWND, p: LPARAM) -> windows::core::BOOL {
        // SAFETY: EnumWindows passes a valid `h`; `p` is the address of the `Found` that the caller
        // keeps alive for the whole synchronous enumeration.
        unsafe {
            let state = &mut *(p.0 as *mut Found);
            let mut pid = 0;
            GetWindowThreadProcessId(h, Some(&mut pid));
            if pid == state.pid && IsWindowVisible(h).as_bool() {
                state.windows.push(h);
            }
            true.into()
        }
    }
    let deadline = Instant::now() + Duration::from_secs(3);
    let window = loop {
        let mut found = Found {
            pid,
            windows: Vec::new(),
        };
        // SAFETY: `find` matches the callback signature and `found` outlives the synchronous
        // enumeration whose address is passed as `LPARAM`.
        unsafe {
            let _ = EnumWindows(Some(find), LPARAM(&mut found as *mut Found as isize));
        }
        if !found.windows.is_empty() {
            assert_eq!(found.windows.len(), 1);
            break found.windows[0];
        }
        assert!(
            Instant::now() < deadline,
            "resident did not show its single card"
        );
        std::thread::yield_now();
    };
    fn title(h: HWND) -> String {
        let mut text = [0u16; 256];
        // SAFETY: `h` is the window handed to `title` by the test and `text` is a live buffer whose
        // length the call receives.
        let n = unsafe { GetWindowTextW(h, &mut text) };
        String::from_utf16_lossy(&text[..n as usize])
    }
    let deadline = Instant::now() + Duration::from_secs(2);
    while !title(window).contains("1/2") {
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    let deadline = Instant::now() + Duration::from_secs(3);
    let bounds = loop {
        let mut bounds = RECT::default();
        // SAFETY: `window` is the window of the resident under test found above and `bounds` is a
        // live RECT.
        unsafe { GetWindowRect(window, &mut bounds).unwrap() };
        if (bounds.right - bounds.left) * 2 > (bounds.bottom - bounds.top) * 5 {
            break bounds;
        }
        assert!(Instant::now() < deadline, "resident artwork did not load");
        std::thread::yield_now();
    };
    // Centre of the framed "next" arrow in the bottom row (scale 1).
    let x = bounds.right - bounds.left - 32;
    let y = bounds.bottom - bounds.top - 22;
    // SAFETY: `window` is the window of the resident under test found above; the calls query it and
    // post plain values.
    unsafe {
        assert_ne!(GetForegroundWindow(), window);
        PostMessageW(
            Some(window),
            WM_LBUTTONUP,
            WPARAM(0),
            LPARAM(((y << 16) | x) as isize),
        )
        .unwrap();
    }
    let deadline = Instant::now() + Duration::from_secs(2);
    while !title(window).contains("Input required") {
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    assert!(title(window).contains("2/2"));
    // SAFETY: `window` is the window of the resident under test found above; posting a message
    // passes plain values.
    unsafe {
        PostMessageW(
            Some(window),
            WM_LBUTTONUP,
            WPARAM(0),
            LPARAM((90 << 16) | 100),
        )
        .unwrap();
    }
    let deadline = Instant::now() + Duration::from_secs(2);
    while title(window) != "aHerald demo - Permission required" {
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    assert!(title(window).contains("Permission required"));
    assert!(matches!(
        pipe::request(&scope, &Request::Status, Duration::from_millis(200)).unwrap(),
        Response::Status { queued: 1, .. }
    ));
    // SAFETY: `window` is the window of the resident under test found above; posting a message
    // passes plain values.
    unsafe {
        PostMessageW(Some(window), WM_COMMAND, WPARAM(203), LPARAM(0)).unwrap();
    }
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        if matches!(
            pipe::request(&scope, &Request::Status, Duration::from_millis(200)).unwrap(),
            Response::Status { paused: true, .. }
        ) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "tray pause action did not take effect"
        );
    }
    support::window::wait_hidden(window, Duration::from_secs(2)).unwrap();
    // SAFETY: `window` is the window of the resident under test found above.
    assert!(!unsafe { IsWindowVisible(window) }.as_bool());
    let mut event = Event::demo("input_required").unwrap();
    event.session_id = Some("while-paused".into());
    pipe::request(
        &scope,
        &Request::Event { event },
        Duration::from_millis(200),
    )
    .unwrap();
    assert!(matches!(
        pipe::request(&scope, &Request::Status, Duration::from_millis(200)).unwrap(),
        Response::Status {
            queued: 2,
            paused: true,
            ..
        }
    ));
    // SAFETY: `window` is the window of the resident under test found above; posting a message
    // passes plain values.
    unsafe {
        PostMessageW(Some(window), WM_COMMAND, WPARAM(203), LPARAM(0)).unwrap();
    }
    let deadline = Instant::now() + Duration::from_secs(2);
    // SAFETY: `window` is the window of the resident under test found above.
    while !unsafe { IsWindowVisible(window) }.as_bool() {
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    for command in [201, 202] {
        // SAFETY: `window` is the window of the resident under test found above; the resident's GUI
        // thread handles the message while this thread waits.
        unsafe {
            SendMessageW(window, WM_COMMAND, Some(WPARAM(command)), Some(LPARAM(0)));
        }
    }
    assert!(matches!(
        pipe::request(&scope, &Request::Status, Duration::from_millis(200)).unwrap(),
        Response::Status {
            sounds: true,
            visuals: false,
            paused: false,
            queued: 2,
            ..
        }
    ));
    // SAFETY: `window` is the window of the resident under test found above.
    assert!(!unsafe { IsWindowVisible(window) }.as_bool());
    // SAFETY: `window` is the window of the resident under test found above; the resident's GUI
    // thread handles the message while this thread waits.
    unsafe {
        SendMessageW(window, WM_COMMAND, Some(WPARAM(202)), Some(LPARAM(0)));
    }
    // A card reappears once its artwork is ready, at the latest after the wait limit.
    let deadline = Instant::now() + Duration::from_secs(2);
    // SAFETY: `window` is the window of the resident under test found above.
    while !unsafe { IsWindowVisible(window) }.as_bool() {
        assert!(Instant::now() < deadline, "card did not reappear");
        std::thread::yield_now();
    }
    // SAFETY: `window` is the window of the resident under test found above; the resident's GUI
    // thread handles the message while this thread waits.
    unsafe {
        SendMessageW(
            window,
            WM_COMMAND,
            Some(WPARAM(aherald::tray::SUMMARY)),
            Some(LPARAM(0)),
        );
    }
    // SAFETY: `window` is the window of the resident under test found above.
    assert!(unsafe { IsWindowVisible(window) }.as_bool());
    let mut found = Found {
        pid,
        windows: Vec::new(),
    };
    // SAFETY: `find` matches the callback signature and `found` outlives the synchronous
    // enumeration whose address is passed as `LPARAM`.
    unsafe {
        EnumWindows(Some(find), LPARAM(&mut found as *mut _ as isize)).unwrap();
    }
    assert_eq!(
        found.windows,
        vec![window],
        "usage must reuse the notification card"
    );
    assert!(matches!(
        pipe::request(&scope, &Request::Status, Duration::from_millis(200)).unwrap(),
        Response::Status { queued: 3, .. }
    ));
    // SAFETY: `window` is the window of the resident under test found above; the resident's GUI
    // thread handles the message while this thread waits.
    unsafe {
        SendMessageW(
            window,
            WM_COMMAND,
            Some(WPARAM(aherald::tray::SUMMARY)),
            Some(LPARAM(0)),
        );
    }
    assert!(
        title(window).contains("required"),
        "closing usage restores the selected notification"
    );
    // SAFETY: `window` is the window of the resident under test found above; posting a message
    // passes plain values.
    unsafe {
        PostMessageW(Some(window), WM_COMMAND, WPARAM(205), LPARAM(0)).unwrap();
    }
    let deadline = Instant::now() + Duration::from_secs(3);
    while scope.acquire().unwrap().is_none() {
        assert!(
            Instant::now() < deadline,
            "tray exit did not release ownership"
        );
        std::thread::yield_now();
    }
}

fn claude_event(kind: aherald::events::Kind, ended: bool) -> aherald::events::Event {
    aherald::events::Event {
        kind,
        source: aherald::events::Source::ClaudeHook,
        session_id: Some("s".into()),
        turn_id: None,
        request_id: None,
        agent_id: None,
        tool_use_id: None,
        tool_phase: None,
        window: None,
        tty: None,
        ended,
        activity: false,
        folder: None,
        message: None,
        session_name: None,
    }
}

#[test]
fn session_end_clears_a_running_residents_wait_and_never_starts_one() {
    use aherald::events::Kind;
    let scope = Scope::current(&format!("session-end-{}", std::process::id())).unwrap();
    let root = std::env::temp_dir().join(&scope.namespace);
    std::fs::create_dir_all(&root).unwrap();
    let config = root.join("config.toml");
    std::fs::write(
        &config,
        "[notifications]\nenabled=false\n[sounds]\nenabled=false",
    )
    .unwrap();
    let mut cleanup = support::detached::Cleanup::new(scope.clone(), root);
    let exe = PathBuf::from(env!("CARGO_BIN_EXE_aherald"));
    let end = claude_event(Kind::TurnComplete, true);
    // Nothing is running: there is nothing to clear and no resident is launched for it.
    resident::forward_if_running(&scope, &end).unwrap();
    assert!(pipe::request(&scope, &Request::Status, Duration::from_millis(200)).is_err());
    resident::forward(
        &exe,
        &config,
        &scope,
        &claude_event(Kind::PermissionRequired, false),
    )
    .unwrap();
    cleanup.0.retain_current().unwrap();
    let queued = || match pipe::request(&scope, &Request::Status, Duration::from_millis(300)) {
        Ok(Response::Status { queued, .. }) => queued,
        other => panic!("{other:?}"),
    };
    assert_eq!(queued(), 1);
    resident::forward_if_running(&scope, &end).unwrap();
    assert_eq!(queued(), 0);
}

#[test]
fn paused_resident_that_stays_visible_is_rejected_by_the_window_wait() {
    use windows::Win32::{Foundation::*, UI::WindowsAndMessaging::*};
    let mut fixture = support::ResidentFixture::new(
        "paused-visible",
        "[sounds]\nenabled=false\n[notifications]\nfade_in_ms=0\nfade_out_ms=0",
    );
    let pid = fixture.start().unwrap();
    let mut window = HWND::default();
    support::wait_until(
        Duration::from_secs(3),
        Duration::from_millis(5),
        "resident window",
        || {
            window = support::window::resident_window(pid).unwrap_or_default();
            !window.is_invalid()
        },
    )
    .unwrap();
    pipe::request(
        &fixture.scope,
        &Request::Event {
            event: aherald::events::Event::demo("permission_required").unwrap(),
        },
        Duration::from_millis(500),
    )
    .unwrap();
    support::wait_until(
        Duration::from_secs(3),
        Duration::from_millis(5),
        "first visible card",
        // SAFETY: `window` is the window of the resident under test found above.
        || unsafe { IsWindowVisible(window) }.as_bool(),
    )
    .unwrap();
    // Pause a private resident, then simulate a renderer which incorrectly leaves it visible.
    // SAFETY: `window` is the window of the resident under test found above; posting a message
    // passes plain values.
    unsafe {
        PostMessageW(
            Some(window),
            WM_COMMAND,
            WPARAM(aherald::tray::PAUSE),
            LPARAM(0),
        )
        .unwrap();
    }
    support::wait_until(
        Duration::from_secs(2),
        Duration::from_millis(5),
        "paused status",
        || {
            matches!(
                pipe::request(&fixture.scope, &Request::Status, Duration::from_millis(100)),
                Ok(Response::Status { paused: true, .. })
            )
        },
    )
    .unwrap();
    support::window::wait_hidden(window, Duration::from_secs(2)).unwrap();
    // SAFETY: `window` is the window of the resident under test found above.
    unsafe {
        let _ = ShowWindow(window, SW_SHOWNOACTIVATE);
    }
    // SAFETY: `window` is the window of the resident under test found above.
    assert!(unsafe { IsWindowVisible(window) }.as_bool());
    let error = support::window::wait_hidden(window, Duration::from_millis(50)).unwrap_err();
    assert!(error.contains("last visible=true"), "{error}");
    assert!(matches!(
        pipe::request(&fixture.scope, &Request::Status, Duration::from_millis(200)),
        Ok(Response::Status { paused: true, .. })
    ));
}

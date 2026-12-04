//! The desk HUD model (AH-324): session states, labels, quota, revision and the size cap of the
//! snapshot a device reads.
use aherald::{
    agent::Agent,
    config::UsageDisplay,
    events::{Event, Kind, Source},
    hud::{Labels, MAX_BYTES, MAX_SESSIONS, Model, Quota, Snapshot, Spend, State, Window},
    usage::{Allowance, Bucket, Snapshot as UsageSnapshot, Window as UsageWindow},
    usage_service::View,
};
use std::time::Duration;

const T0: i64 = 1_764_672_000;

/// What an agent's usage service says: its bucket once fetched, or the error of a failed fetch.
fn view(agent: Agent, bucket: Option<Bucket>, error: Option<&str>) -> View {
    let mut view = View::for_agent(agent, true, Duration::from_secs(60));
    view.snapshot = bucket.map(|bucket| UsageSnapshot {
        buckets: [(agent.key().to_owned(), bucket)].into(),
        ..UsageSnapshot::default()
    });
    view.error = error.map(str::to_owned);
    view
}

fn event(kind: Kind, source: Source, session: &str) -> Event {
    let mut e = Event::demo(kind.name()).unwrap();
    e.source = source;
    e.session_id = Some(session.into());
    e
}

fn claude(kind: Kind, session: &str) -> Event {
    event(kind, Source::ClaudeHook, session)
}

fn activity(session: &str) -> Event {
    let mut e = claude(Kind::TurnComplete, session);
    e.activity = true;
    e
}

fn ended(session: &str) -> Event {
    let mut e = claude(Kind::TurnComplete, session);
    e.ended = true;
    e
}

fn states(snapshot: &Snapshot) -> Vec<State> {
    snapshot.sessions.iter().map(|s| s.state).collect()
}

#[test]
fn activity_makes_a_session_working_since_that_moment() {
    let mut model = Model::new(Labels::default());
    model.observe(&activity("s1"), T0);
    let snap = model.snapshot(T0 + 5);
    assert_eq!(states(&snap), [State::Working]);
    assert_eq!(snap.sessions[0].since, T0);
    assert_eq!(snap.sessions[0].harness, "claude");
}

#[test]
fn permission_and_input_waits_read_needs_you() {
    let mut model = Model::new(Labels::default());
    model.observe(&claude(Kind::PermissionRequired, "s1"), T0);
    model.observe(&event(Kind::InputRequired, Source::CodexHook, "s2"), T0);
    let snap = model.snapshot(T0);
    assert_eq!(states(&snap), [State::NeedsYou, State::NeedsYou]);
}

#[test]
fn a_turn_end_is_done_and_reads_idle_after_ten_minutes() {
    let mut model = Model::new(Labels::default());
    model.observe(&activity("s1"), T0);
    model.observe(&claude(Kind::TurnComplete, "s1"), T0 + 10);
    assert_eq!(states(&model.snapshot(T0 + 10 + 599)), [State::Done]);
    let later = model.snapshot(T0 + 10 + 600);
    assert_eq!(states(&later), [State::Idle]);
    assert_eq!(later.sessions[0].since, T0 + 10 + 600);
}

#[test]
fn an_error_or_interrupt_ends_the_turn_as_done() {
    let mut model = Model::new(Labels::default());
    model.observe(&claude(Kind::Error, "s1"), T0);
    model.observe(&claude(Kind::Interrupted, "s2"), T0);
    assert_eq!(states(&model.snapshot(T0)), [State::Done, State::Done]);
}

#[test]
fn a_session_end_removes_the_session() {
    let mut model = Model::new(Labels::default());
    model.observe(&activity("s1"), T0);
    model.observe(&ended("s1"), T0 + 1);
    assert!(model.snapshot(T0 + 1).sessions.is_empty());
}

#[test]
fn warnings_neither_create_nor_change_a_session() {
    let mut model = Model::new(Labels::default());
    model.observe(&claude(Kind::ContextWarning, "new"), T0);
    model.observe(&activity("s1"), T0);
    model.observe(&claude(Kind::IdleWarning, "s1"), T0 + 1);
    assert_eq!(states(&model.snapshot(T0 + 1)), [State::Working]);
}

#[test]
fn internal_sources_and_events_without_a_session_are_ignored() {
    let mut model = Model::new(Labels::default());
    model.observe(&event(Kind::TurnComplete, Source::Demo, "d"), T0);
    model.observe(&Event::notice("broken"), T0);
    let mut no_session = claude(Kind::TurnComplete, "x");
    no_session.session_id = None;
    model.observe(&no_session, T0);
    assert!(model.snapshot(T0).sessions.is_empty());
}

#[test]
fn harnesses_are_named_by_key_and_unknown_ones_are_other() {
    let mut model = Model::new(Labels::default());
    model.observe(
        &event(Kind::TurnComplete, Source::External("goose".into()), "g"),
        T0,
    );
    model.observe(
        &event(Kind::TurnComplete, Source::External("my-tool".into()), "m"),
        T0 + 1,
    );
    let snap = model.snapshot(T0 + 1);
    let mut harnesses: Vec<_> = snap.sessions.iter().map(|s| s.harness.as_str()).collect();
    harnesses.sort();
    assert_eq!(harnesses, ["goose", "other"]);
}

#[test]
fn sessions_are_ordered_by_urgency_then_newest_first() {
    let mut model = Model::new(Labels::default());
    model.observe(&claude(Kind::TurnComplete, "done"), T0);
    model.observe(&activity("old-work"), T0 + 1);
    model.observe(&activity("new-work"), T0 + 2);
    model.observe(&claude(Kind::PermissionRequired, "wait"), T0 + 3);
    let snap = model.snapshot(T0 + 4);
    assert_eq!(
        states(&snap),
        [State::NeedsYou, State::Working, State::Working, State::Done]
    );
    assert_eq!(snap.sessions[1].since, T0 + 2);
}

#[test]
fn session_ids_are_short_hashes_stable_per_session() {
    let mut model = Model::new(Labels::default());
    model.observe(&activity("secret-session-id"), T0);
    model.observe(&activity("another"), T0 + 1);
    let first = model.snapshot(T0 + 1);
    for s in &first.sessions {
        assert_eq!(s.id.len(), 8);
        assert!(s.id.chars().all(|c| c.is_ascii_hexdigit()));
        assert!(!first.encode().contains("secret-session-id"));
    }
    assert_ne!(first.sessions[0].id, first.sessions[1].id);
    model.observe(&claude(Kind::TurnComplete, "secret-session-id"), T0 + 2);
    let second = model.snapshot(T0 + 2);
    let ids = |s: &Snapshot| {
        let mut v: Vec<_> = s.sessions.iter().map(|x| x.id.clone()).collect();
        v.sort();
        v
    };
    assert_eq!(ids(&first), ids(&second));
}

#[test]
fn name_and_folder_are_absent_without_their_opt_ins() {
    let mut model = Model::new(Labels::default());
    let mut e = activity("s1");
    e.folder = Some("project".into());
    model.observe(&e, T0);
    model.set_name("claude", "s1", Some("Fix the build"));
    let snap = model.snapshot(T0);
    assert_eq!(snap.sessions[0].name, None);
    assert_eq!(snap.sessions[0].folder, None);
    assert!(!snap.encode().contains("project") && !snap.encode().contains("Fix"));
}

#[test]
fn the_folder_is_sent_with_its_opt_in() {
    let mut model = Model::new(Labels {
        folder: true,
        session_name: false,
    });
    let mut e = activity("s1");
    e.folder = Some("project".into());
    model.observe(&e, T0);
    model.set_name("claude", "s1", Some("Fix the build"));
    let session = model.snapshot(T0).sessions[0].clone();
    assert_eq!(session.folder.as_deref(), Some("project"));
    assert_eq!(session.name, None);
}

#[test]
fn name_and_folder_are_both_sent_with_both_opt_ins_cleaned_and_cut() {
    let mut model = Model::new(Labels {
        folder: true,
        session_name: true,
    });
    let mut e = activity("s1");
    e.folder = Some("project".into());
    model.observe(&e, T0);
    let long = format!("Fix\u{202e} the\nbuild {}", "x".repeat(60));
    model.set_name("claude", "s1", Some(&long));
    let session = model.snapshot(T0).sessions[0].clone();
    let name = session.name.unwrap();
    assert!(name.starts_with("Fix the build "));
    assert_eq!(name.chars().count(), 40);
    assert_eq!(session.folder.as_deref(), Some("project"));
    let encoded = model.snapshot(T0).encode();
    assert!(!encoded.contains("\"label\""), "{encoded}");
}

#[test]
fn quota_comes_from_the_usage_bucket_and_unknown_windows_are_absent() {
    let mut model = Model::new(Labels::default());
    let bucket = Bucket {
        primary: Some(UsageWindow {
            used_percent: Some(23.6),
            window_duration_mins: Some(300),
            resets_at: Some(T0 + 3600),
        }),
        secondary: Some(UsageWindow {
            used_percent: None,
            window_duration_mins: Some(10_080),
            resets_at: Some(T0 + 86_400),
        }),
        ..Bucket::default()
    };
    model.set_usage(
        Agent::Claude,
        Some(&view(Agent::Claude, Some(bucket), None)),
    );
    let snap = model.snapshot(T0);
    assert_eq!(
        snap.usage.get("claude"),
        Some(&Quota {
            five_hour: Some(Window {
                used: 24,
                resets: Some(T0 + 3600)
            }),
            seven_day: None,
            ..Quota::default()
        })
    );
    assert!(!snap.usage.contains_key("codex"));
}

#[test]
fn clearing_an_agents_quota_removes_it() {
    let mut model = Model::new(Labels::default());
    let bucket = Bucket {
        primary: Some(UsageWindow {
            used_percent: Some(5.0),
            window_duration_mins: Some(300),
            resets_at: None,
        }),
        ..Bucket::default()
    };
    model.set_usage(Agent::Codex, Some(&view(Agent::Codex, Some(bucket), None)));
    model.set_usage(Agent::Codex, None);
    assert!(model.snapshot(T0).usage.is_empty());
}

/// Like the tray's `Claude remain: loading`, an agent without quota yet is listed with its status.
#[test]
fn an_agent_still_loading_is_listed_with_its_status() {
    let mut model = Model::new(Labels::default());
    model.set_usage(Agent::Claude, Some(&view(Agent::Claude, None, None)));
    let quota = model.snapshot(T0).usage.remove("claude");
    assert_eq!(
        quota,
        Some(Quota {
            status: Some("loading".into()),
            ..Quota::default()
        })
    );
}

#[test]
fn an_agent_whose_fetch_failed_reads_unavailable() {
    let mut model = Model::new(Labels::default());
    model.set_usage(
        Agent::Codex,
        Some(&view(Agent::Codex, None, Some("HTTP 500"))),
    );
    let quota = model
        .snapshot(T0)
        .usage
        .remove("codex")
        .expect("codex listed");
    assert_eq!(quota.status.as_deref(), Some("unavailable"));
    assert_eq!((quota.five_hour, quota.seven_day), (None, None));
}

fn allowance(used: &str, limit: &str) -> Allowance {
    Allowance {
        used: Some(used.into()),
        limit: Some(limit.into()),
        currency: Some("USD".into()),
        percent: Some(0.74),
        ..Allowance::default()
    }
}

/// Like the tray's `Claude enterprise: spend 0.74 / 100.00 USD (0.74%)`.
#[test]
fn an_account_billed_without_windows_sends_its_spend_line() {
    let mut model = Model::new(Labels::default());
    let bucket = Bucket {
        spend: Some(allowance("0.74", "100.00")),
        extra_usage: Some(allowance("9", "9")),
        ..Bucket::default()
    };
    model.set_usage(
        Agent::Claude,
        Some(&view(Agent::Claude, Some(bucket), None)),
    );
    let quota = model
        .snapshot(T0)
        .usage
        .remove("claude")
        .expect("claude listed");
    assert_eq!(
        quota.spend,
        Some(Spend {
            kind: "spend".into(),
            plan: "enterprise".into(),
            used: "0.74".into(),
            limit: "100.00".into(),
            currency: Some("USD".into()),
            percent: Some(0.74),
        })
    );
    assert_eq!(quota.status, None);
}

#[test]
fn extra_usage_stands_in_when_there_is_no_spend() {
    let mut model = Model::new(Labels::default());
    let bucket = Bucket {
        extra_usage: Some(allowance("3", "50")),
        plan_type: Some("team".into()),
        ..Bucket::default()
    };
    model.set_usage(
        Agent::Claude,
        Some(&view(Agent::Claude, Some(bucket), None)),
    );
    let spend = model
        .snapshot(T0)
        .usage
        .remove("claude")
        .and_then(|q| q.spend);
    let spend = spend.expect("a spend line");
    assert_eq!(
        (spend.kind.as_str(), spend.plan.as_str()),
        ("extra", "team")
    );
}

#[test]
fn the_snapshot_says_whether_the_tray_shows_quota_remaining_or_used() {
    let mut model = Model::new(Labels::default());
    assert_eq!(model.snapshot(T0).usage_display.as_deref(), Some("remain"));
    let rev = model.snapshot(T0).rev;
    model.set_usage_display(UsageDisplay::Used);
    let snap = model.snapshot(T0);
    assert_eq!(snap.usage_display.as_deref(), Some("used"));
    assert_ne!(snap.rev, rev);
}

/// Spend text from the service is cut like labels, so both agents' quota always fits beside
/// sessions: sessions are what gets dropped.
#[test]
fn the_longest_quota_fits_within_the_cap_beside_sessions() {
    let mut model = Model::new(Labels {
        folder: true,
        session_name: false,
    });
    let long = "9".repeat(500);
    for agent in [Agent::Claude, Agent::Codex] {
        let bucket = Bucket {
            spend: Some(Allowance {
                currency: Some(long.clone()),
                ..allowance(&long, &long)
            }),
            plan_type: Some(long.clone()),
            ..Bucket::default()
        };
        model.set_usage(agent, Some(&view(agent, Some(bucket), None)));
    }
    for i in 0..MAX_SESSIONS {
        let mut e = activity(&format!("s{i}"));
        e.folder = Some("f".repeat(40));
        model.observe(&e, T0 + i as i64);
    }
    let snap = model.snapshot(T0 + 100);
    assert!(snap.encode().len() <= MAX_BYTES, "{}", snap.encode().len());
    assert_eq!(snap.usage.len(), 2);
    let spend = snap.usage["codex"].spend.clone().expect("spend kept");
    assert!(spend.used.chars().count() <= 40 && spend.plan.chars().count() <= 40);
    assert!(!snap.sessions.is_empty());
}

#[test]
fn the_revision_starts_at_one_and_changes_only_with_the_content() {
    let mut model = Model::new(Labels::default());
    model.observe(&activity("s1"), T0);
    let first = model.snapshot(T0);
    assert_eq!(first.rev, 1);
    assert_eq!(model.snapshot(T0 + 30).rev, 1);
    model.observe(&claude(Kind::PermissionRequired, "s1"), T0 + 31);
    assert_eq!(model.snapshot(T0 + 31).rev, 2);
}

#[test]
fn the_snapshot_stays_within_its_byte_cap_and_counts_what_it_dropped() {
    let mut model = Model::new(Labels {
        folder: true,
        session_name: false,
    });
    for i in 0..MAX_SESSIONS {
        let mut e = activity(&format!("s{i}"));
        e.folder = Some("f".repeat(40));
        model.observe(&e, T0 + i as i64);
    }
    let snap = model.snapshot(T0 + 100);
    assert!(snap.encode().len() <= MAX_BYTES);
    assert!(snap.more > 0);
    assert_eq!(snap.sessions.len() + snap.more, MAX_SESSIONS);
    // The newest sessions are the ones kept.
    assert_eq!(snap.sessions[0].since, T0 + MAX_SESSIONS as i64 - 1);
}

#[test]
fn the_oldest_session_is_forgotten_past_the_session_limit() {
    let mut model = Model::new(Labels::default());
    for i in 0..=MAX_SESSIONS {
        model.observe(&claude(Kind::TurnComplete, &format!("s{i}")), T0 + i as i64);
    }
    let snap = model.snapshot(T0 + 100);
    assert_eq!(snap.sessions.len() + snap.more, MAX_SESSIONS);
    assert!(snap.sessions.iter().all(|s| s.since > T0));
}

#[test]
fn every_protocol_fixture_round_trips() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/hud");
    let mut seen = 0;
    for entry in std::fs::read_dir(&dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let text = std::fs::read_to_string(&path).unwrap();
        let snapshot: Snapshot = serde_json::from_str(&text).unwrap();
        assert!(snapshot.encode().len() <= MAX_BYTES, "{}", path.display());
        let again: Snapshot = serde_json::from_str(&snapshot.encode()).unwrap();
        assert_eq!(snapshot, again, "{}", path.display());
        seen += 1;
    }
    assert!(seen >= 4, "fixtures missing in {}", dir.display());
}

#[test]
fn each_new_session_is_offered_once_for_a_name_lookup() {
    let mut model = Model::new(Labels {
        folder: false,
        session_name: true,
    });
    model.observe(&activity("s1"), T0);
    assert_eq!(model.pending_names(), [("claude", "s1".to_owned())]);
    model.observe(&claude(Kind::TurnComplete, "s1"), T0 + 1);
    assert!(model.pending_names().is_empty());
}

#[test]
fn no_name_is_looked_up_without_the_session_name_opt_in() {
    let mut model = Model::new(Labels {
        folder: true,
        session_name: false,
    });
    model.observe(&activity("s1"), T0);
    assert!(model.pending_names().is_empty());
}

#[test]
fn a_hub_without_a_serial_port_still_looks_up_session_names() {
    use aherald::hud_service::{HEARTBEAT, Hub, Settings};
    let hub = Hub::start(Settings {
        serial_port: None,
        labels: Labels {
            folder: false,
            session_name: true,
        },
        heartbeat: HEARTBEAT,
        retry: std::time::Duration::from_secs(5),
        names: Box::new(|harness, id| (harness == "claude" && id == "s1").then(|| "Named".into())),
        notice: Box::new(|_| {}),
        upstream: None,
    });
    hub.observe(&activity("s1"));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let label = loop {
        let label = hub.snapshot().unwrap().sessions[0].name.clone();
        if label.is_some() || std::time::Instant::now() > deadline {
            break label;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    };
    assert_eq!(label.as_deref(), Some("Named"));
}

fn named_hub(names: aherald::hud_service::Names) -> aherald::hud_service::Hub {
    use aherald::hud_service::{HEARTBEAT, Hub, Settings};
    Hub::start(Settings {
        serial_port: None,
        labels: Labels {
            folder: false,
            session_name: true,
        },
        heartbeat: HEARTBEAT,
        retry: std::time::Duration::from_secs(5),
        names,
        notice: Box::new(|_| {}),
        upstream: None,
    })
}

// AH-346: the name is looked up once, at a session's first event; a Claude name that a statusLine
// report brings later must still reach the snapshot.
#[test]
fn a_name_reported_after_the_first_event_reaches_the_snapshot() {
    let hub = named_hub(Box::new(|_, _| None));
    hub.observe(&activity("s1"));
    hub.session_name("claude", "s1", "Late name");
    assert_eq!(
        hub.snapshot().unwrap().sessions[0].name.as_deref(),
        Some("Late name")
    );
}

// AH-346: renaming a session in Claude Code reaches the snapshot.
#[test]
fn a_renamed_session_shows_its_new_name() {
    let hub = named_hub(Box::new(|_, _| Some("First".into())));
    hub.observe(&activity("s1"));
    // The worker looks the first name up; wait for it, bounded.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while hub.snapshot().unwrap().sessions[0].name.is_none() && std::time::Instant::now() < deadline
    {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(
        hub.snapshot().unwrap().sessions[0].name.as_deref(),
        Some("First")
    );
    hub.session_name("claude", "s1", "Second");
    assert_eq!(
        hub.snapshot().unwrap().sessions[0].name.as_deref(),
        Some("Second")
    );
}

#[test]
fn a_relaying_hub_shows_the_upstream_snapshot_and_not_local_events() {
    use aherald::hud_service::{HEARTBEAT, Hub, Settings};
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let body = r#"{"v":1,"rev":9,"now":1000,"stale_after":60,"sessions":[{"id":"0000abcd","harness":"codex","state":"needs_you","since":1000}],"usage":{}}"#;
    std::thread::spawn(move || {
        // Answers every poll with the same snapshot.
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let mut chunk = [0u8; 2048];
            let _ = stream.read(&mut chunk);
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    let upstream = aherald::hud_relay::Upstream::new(
        &url,
        "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210".into(),
    )
    .unwrap();
    let hub = Hub::start(Settings {
        serial_port: None,
        labels: Labels::default(),
        heartbeat: HEARTBEAT,
        retry: std::time::Duration::from_secs(5),
        names: Box::new(|_, _| None),
        notice: Box::new(|_| {}),
        upstream: Some(upstream),
    });
    hub.observe(&activity("local"));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let snapshot = loop {
        if let Some(snapshot) = hub.snapshot() {
            break snapshot;
        }
        assert!(std::time::Instant::now() < deadline, "no upstream snapshot");
        std::thread::sleep(std::time::Duration::from_millis(10));
    };
    assert_eq!(snapshot.rev, 1);
    assert_eq!(snapshot.sessions.len(), 1);
    assert_eq!(snapshot.sessions[0].harness, "codex");
}

/// The host's offset from UTC rides in the snapshot for a device clock; a change, such as the
/// switch to daylight saving, is a new revision, and without one the field is absent (AH-344).
#[test]
fn the_utc_offset_is_sent_and_a_change_is_a_new_revision() {
    let mut model = Model::new(Labels::default());
    let without = model.snapshot(T0);
    assert_eq!(without.utc_offset, None);
    assert!(!without.encode().contains("utc_offset"));

    model.set_utc_offset(Some(60));
    let winter = model.snapshot(T0 + 1);
    assert_eq!(winter.utc_offset, Some(60));
    assert!(winter.encode().contains(r#""utc_offset":60"#));
    assert_eq!(winter.rev, without.rev + 1);

    model.set_utc_offset(Some(60));
    assert_eq!(model.snapshot(T0 + 2).rev, winter.rev);

    model.set_utc_offset(Some(120));
    let summer = model.snapshot(T0 + 3);
    assert_eq!(summer.utc_offset, Some(120));
    assert_eq!(summer.rev, winter.rev + 1);

    model.set_utc_offset(Some(-570));
    assert_eq!(model.snapshot(T0 + 4).utc_offset, Some(-570));
}

#[test]
fn a_closed_wait_is_marked_dismissed_until_the_session_moves_on() {
    let mut model = Model::new(Labels::default());
    model.observe(&claude(Kind::PermissionRequired, "s1"), T0);
    let before = model.snapshot(T0);
    assert!(!before.sessions[0].dismissed);
    assert!(!before.encode().contains("dismissed"));
    assert!(model.dismiss(&Source::ClaudeHook, "s1"));
    let closed = model.snapshot(T0 + 1);
    assert_eq!(states(&closed), [State::NeedsYou]);
    assert!(closed.sessions[0].dismissed);
    assert!(closed.encode().contains("\"dismissed\":true"));
    assert!(closed.rev > before.rev);
    model.observe(&activity("s1"), T0 + 2);
    assert!(!model.snapshot(T0 + 2).sessions[0].dismissed);
}

#[test]
fn a_new_wait_after_a_closed_one_is_not_dismissed() {
    let mut model = Model::new(Labels::default());
    model.observe(&claude(Kind::PermissionRequired, "s1"), T0);
    assert!(model.dismiss(&Source::ClaudeHook, "s1"));
    model.observe(&claude(Kind::InputRequired, "s1"), T0 + 1);
    assert!(!model.snapshot(T0 + 1).sessions[0].dismissed);
}

#[test]
fn closing_a_card_of_a_session_that_does_not_wait_changes_nothing() {
    let mut model = Model::new(Labels::default());
    model.observe(&activity("s1"), T0);
    assert!(!model.dismiss(&Source::ClaudeHook, "s1"));
    assert!(!model.dismiss(&Source::ClaudeHook, "unknown"));
    model.observe(&claude(Kind::PermissionRequired, "s2"), T0);
    assert!(!model.dismiss(&Source::CodexHook, "s2"));
    assert!(model.snapshot(T0).sessions.iter().all(|s| !s.dismissed));
}

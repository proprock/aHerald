//! Showing a page on the HUD over USB (AH-348): the request the command line builds and checks, the
//! device's answer, both against the fixtures, and the command line's polling.
use aherald::{
    hud_link::{Incoming, frame, parse_line},
    hud_shot::Failure,
    hud_show::{ANSWER_WAIT, Layout, PAGES, POLL, Show, ShowReply, Shown, take},
};
use std::{path::PathBuf, time::Duration};

fn fixture(name: &str) -> String {
    std::fs::read_to_string(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/hud/show")
            .join(name),
    )
    .unwrap()
}

fn weather_portrait() -> Shown {
    Shown {
        id: 3,
        page: "weather".into(),
        view: 1,
        orientation: "portrait".into(),
        auto: false,
    }
}

#[test]
fn the_request_is_written_as_the_fixture() {
    let show = Show::new("weather", Some("1"), Some("portrait")).unwrap();
    assert_eq!(show.request_frame(3), fixture("request.txt"));
}

#[test]
fn fields_left_out_are_left_out_of_the_request() {
    let show = Show::new("current", None, Some("auto")).unwrap();
    assert_eq!(
        show.request_frame(9),
        frame(r#"{"show":{"id":9,"orientation":"auto"}}"#)
    );
    let page_only = Show::new("home", None, None).unwrap();
    assert_eq!(
        page_only.request_frame(1),
        frame(r#"{"show":{"id":1,"page":"home"}}"#)
    );
}

#[test]
fn every_protocol_page_is_accepted_and_others_are_refused() {
    for page in PAGES {
        assert!(Show::new(page, None, None).is_ok(), "{page}");
    }
    for bad in ["Weather", "calendar", "", "home\""] {
        let error = Show::new(bad, None, None).unwrap_err();
        assert!(error.contains("weather"), "{error}");
    }
}

#[test]
fn the_usage_page_is_called_usage() {
    // The quota page is USAGE on the device's Home, as Claude Code's `/usage` (AH-368,
    // aHerald-hud HUD-062): the command line and the wire call it `usage`, not `quota`.
    let usage = Show::new("usage", None, None).unwrap();
    assert_eq!(
        usage.request_frame(5),
        frame(r#"{"show":{"id":5,"page":"usage"}}"#)
    );
    assert!(Show::new("quota", None, None).is_err());
}

#[test]
fn the_about_page_can_be_asked_for() {
    // The firmware's About page (aHerald-hud HUD-023), opened from its Home tile (AH-351).
    let about = Show::new("about", None, None).unwrap();
    assert_eq!(
        about.request_frame(4),
        frame(r#"{"show":{"id":4,"page":"about"}}"#)
    );
}

#[test]
fn a_bad_view_or_orientation_is_refused_by_name() {
    for view in ["-1", "16", "one", "1.5"] {
        let error = Show::new("clock", Some(view), None).unwrap_err();
        assert!(error.contains("--view"), "{view}: {error}");
    }
    assert_eq!(Show::new("clock", Some("15"), None).unwrap().view, Some(15));
    let error = Show::new("clock", None, Some("upside-down")).unwrap_err();
    assert!(error.contains("--orientation"), "{error}");
    assert_eq!(
        Show::new("clock", None, Some("landscape"))
            .unwrap()
            .orientation,
        Some(Layout::Landscape)
    );
}

#[test]
fn a_request_from_ipc_with_an_unknown_page_is_not_valid() {
    let mut show = Show::new("clock", None, None).unwrap();
    assert!(show.valid());
    show.page = Some("\"},\"provision\":{".into());
    assert!(!show.valid());
    let too_far = Show {
        view: Some(200),
        ..Show::default()
    };
    assert!(!too_far.valid());
}

#[test]
fn the_answer_fixture_is_read() {
    assert_eq!(
        parse_line(fixture("shown.txt").trim_end().as_bytes()),
        Some(Incoming::Shown(weather_portrait()))
    );
}

#[test]
fn a_broken_answer_is_not_read() {
    for json in [
        r#"{"shown":{"page":"weather","view":1,"orientation":"portrait","auto":false}}"#,
        r#"{"shown":{"id":3,"page":"Weather!","view":1,"orientation":"portrait","auto":false}}"#,
        r#"{"shown":{"id":3,"page":"weather","view":-1,"orientation":"portrait","auto":false}}"#,
        r#"{"shown":{"id":3,"page":"weather","view":1,"orientation":"sideways","auto":false}}"#,
        r#"{"shown":{"id":3,"page":"weather","view":1,"orientation":"portrait"}}"#,
    ] {
        assert_eq!(
            parse_line(frame(json).trim_end().as_bytes()),
            None,
            "{json}"
        );
    }
}

#[test]
fn the_answer_reads_as_one_line() {
    assert_eq!(
        weather_portrait().describe(),
        "weather, view 1, portrait (held)"
    );
    let turning = Shown {
        orientation: "landscape_flipped".into(),
        auto: true,
        ..weather_portrait()
    };
    assert_eq!(
        turning.describe(),
        "weather, view 1, landscape flipped (turning with the device)"
    );
}

#[test]
fn the_command_line_polls_until_the_page_shows() {
    let mut answers = vec![
        ShowReply::Started { id: 3 },
        ShowReply::Pending,
        ShowReply::Done {
            shown: weather_portrait(),
        },
    ]
    .into_iter();
    let mut asked = Vec::new();
    let mut pauses = Vec::new();
    let got = take(
        |id| {
            asked.push(id);
            Ok(answers.next().unwrap())
        },
        |pause| pauses.push(pause),
    );
    assert_eq!(got, Ok(weather_portrait()));
    assert_eq!(asked, [None, Some(3), Some(3)]);
    assert_eq!(pauses, [POLL; 2]);
}

#[test]
fn the_command_line_says_why_the_page_does_not_show() {
    let refused = take(
        |_| {
            Ok(ShowReply::Failed {
                failure: Failure::TooOld,
            })
        },
        |_| {},
    );
    assert_eq!(refused, Err(Failure::TooOld.message().to_owned()));
    let mut started = false;
    let mut waited = Duration::ZERO;
    let endless = take(
        |_| {
            Ok(if std::mem::replace(&mut started, true) {
                ShowReply::Pending
            } else {
                ShowReply::Started { id: 1 }
            })
        },
        |pause| waited += pause,
    );
    assert_eq!(endless, Err(Failure::Timeout.message().to_owned()));
    assert!(waited > ANSWER_WAIT && waited < ANSWER_WAIT + Duration::from_secs(5));
}

#[test]
fn the_ipc_request_and_answer_round_trip() {
    use aherald::ipc::{Request, Response, decode, encode};
    let request = Request::HudShow {
        show: Some(Show::new("usage", Some("0"), Some("landscape")).unwrap()),
        id: None,
    };
    let back: Request = decode(&encode(&request).unwrap()).unwrap();
    assert!(
        matches!(back, Request::HudShow { show: Some(ref s), id: None } if s.page.as_deref() == Some("usage")),
        "{back:?}"
    );
    let response = Response::HudShow {
        show: ShowReply::Done {
            shown: weather_portrait(),
        },
    };
    let back: Response = decode(&encode(&response).unwrap()).unwrap();
    assert!(
        matches!(back, Response::HudShow { show: ShowReply::Done { ref shown } } if *shown == weather_portrait()),
        "{back:?}"
    );
}

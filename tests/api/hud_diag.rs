//! The HUD's diagnostics over USB (AH-367): the request, the device's answer in parts against the
//! fixtures, how the parts are checked and put together, and the command line's polling.
use aherald::{
    hud_diag::{
        ANSWER_WAIT, Collect, DiagReply, MAX_ITEMS, MAX_PARTS, MAX_TEXT, POLL, Part, log_page,
        log_request_frame, log_text, parse_part, request_frame, summary, take, take_log,
    },
    hud_link::{Incoming, frame, parse_line},
    hud_shot::Failure,
};
use serde_json::{Value, json};
use std::{path::PathBuf, time::Duration};

fn fixture(name: &str) -> String {
    std::fs::read_to_string(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/hud/diag")
            .join(name),
    )
    .unwrap()
}

fn parts_of_fixture() -> Vec<Part> {
    fixture("reply.txt")
        .lines()
        .map(|line| match parse_line(line.as_bytes()) {
            Some(Incoming::Diag(part)) => part,
            other => panic!("not a diag part: {other:?}"),
        })
        .collect()
}

fn part(value: Value) -> Option<Part> {
    parse_part(&value)
}

#[test]
fn the_request_is_written_as_the_fixture() {
    assert_eq!(request_frame(5), fixture("request.txt"));
}

#[test]
fn the_hello_names_diagnostics() {
    let hello =
        r#"{"hello":{"fw":"0.36.0","proto":[1],"w":800,"h":480,"caps":["shot","show","diag"]}}"#;
    assert_eq!(
        parse_line(frame(hello).trim_end().as_bytes()),
        Some(Incoming::Hello {
            shot: true,
            show: true,
            diag: true,
            log: false
        })
    );
    let older = r#"{"hello":{"fw":"0.35.8","proto":[1],"w":800,"h":480,"caps":["shot","show"]}}"#;
    assert_eq!(
        parse_line(frame(older).trim_end().as_bytes()),
        Some(Incoming::Hello {
            shot: true,
            show: true,
            diag: false,
            log: false
        })
    );
}

#[test]
fn the_fixture_parts_make_one_document() {
    let parts = parts_of_fixture();
    assert_eq!(parts.len(), 3);
    assert_eq!((parts[0].id, parts[0].part, parts[0].of), (5, 0, 3));
    assert!(
        !parts[0].body.contains_key("id"),
        "the frame's own keys are left out"
    );
    let mut collect = Collect::new(5);
    // Parts may come in any order; arrays are joined in the parts' order.
    assert_eq!(collect.take(parts[2].clone()), None);
    assert_eq!(collect.take(parts[0].clone()), None);
    let whole = collect
        .take(parts[1].clone())
        .expect("all parts in")
        .expect("put together");
    assert_eq!(whole["system"]["reset"], json!("deep_sleep"));
    assert_eq!(whole["battery"]["ma"], json!(0));
    assert_eq!(whole["problems_total"], json!(1));
    assert_eq!(whole["power"].as_array().map(Vec::len), Some(2));
    assert_eq!(whole["power_fields"][0], json!("t"));
    assert_eq!(summary(&whole), "2 power records, 1 problem");
}

#[test]
fn arrays_split_over_parts_are_joined_in_order() {
    let mut collect = Collect::new(9);
    let second = part(json!({"id":9,"part":1,"of":2,"power":[[3],[4]]})).unwrap();
    let first = part(json!({"id":9,"part":0,"of":2,"power":[[1],[2]],"problems":[]})).unwrap();
    assert_eq!(collect.take(second), None);
    let whole = collect.take(first).unwrap().unwrap();
    assert_eq!(whole["power"], json!([[1], [2], [3], [4]]));
    assert_eq!(summary(&whole), "4 power records, 0 problems");
}

#[test]
fn a_part_of_another_answer_or_a_repeated_one_changes_nothing() {
    let mut collect = Collect::new(9);
    let other = part(json!({"id":8,"part":0,"of":1,"power":[]})).unwrap();
    assert_eq!(collect.take(other), None);
    let first = part(json!({"id":9,"part":0,"of":2,"power":[[1]]})).unwrap();
    assert_eq!(collect.take(first.clone()), None);
    assert_eq!(collect.take(first), None, "taken once");
    let second = part(json!({"id":9,"part":1,"of":2,"power":[[2]]})).unwrap();
    let whole = collect.take(second).unwrap().unwrap();
    assert_eq!(whole["power"], json!([[1], [2]]));
}

#[test]
fn parts_that_disagree_are_damaged() {
    let mut collect = Collect::new(9);
    collect.take(part(json!({"id":9,"part":0,"of":3,"system":{"fw":"1"}})).unwrap());
    assert_eq!(
        collect.take(part(json!({"id":9,"part":1,"of":2,"link":{}})).unwrap()),
        Some(Err(Failure::Damaged)),
        "another count of parts"
    );
    let mut twice = Collect::new(9);
    twice.take(part(json!({"id":9,"part":0,"of":2,"system":{"fw":"1"}})).unwrap());
    assert_eq!(
        twice.take(part(json!({"id":9,"part":1,"of":2,"system":{"fw":"2"}})).unwrap()),
        Some(Err(Failure::Damaged)),
        "a section that is not an array comes once"
    );
}

#[test]
fn a_part_outside_the_limits_is_not_read() {
    let long = "x".repeat(MAX_TEXT + 1);
    let many: Vec<u32> = (0..=MAX_ITEMS as u32).collect();
    for bad in [
        json!({"part":0,"of":1}),
        json!({"id":0,"part":0,"of":1}),
        json!({"id":1,"part":1,"of":1}),
        json!({"id":1,"part":0,"of":0}),
        json!({"id":1,"part":0,"of":MAX_PARTS + 1}),
        json!({"id":1,"part":0,"of":1,"system":{"fw":long}}),
        json!({"id":1,"part":0,"of":1,"system":{"fw":"bell\u{7}"}}),
        json!({"id":1,"part":0,"of":1,"system":{"fw":"\u{e9}"}}),
        json!({"id":1,"part":0,"of":1,"Sys tem":{}}),
        json!({"id":1,"part":0,"of":1,"power":many}),
        json!({"id":1,"part":0,"of":1,"a":{"b":{"c":{"d":1}}}}),
        json!({"id":1,"part":0,"of":1,"system":"flat"}),
        json!([1, 2]),
    ] {
        assert_eq!(part(bad.clone()), None, "{bad}");
    }
    let fine =
        json!({"id":1,"part":0,"of":1,"system":{"fw":"0.36.0","rssi":null,"ok":true,"v":-1.5}});
    assert!(part(fine).is_some());
}

#[test]
fn the_command_line_polls_until_the_answer_is_in() {
    let answer = json!({"system":{"fw":"0.36.0"},"power":[],"problems":[]});
    let mut answers = vec![
        DiagReply::Started { id: 5 },
        DiagReply::Pending,
        DiagReply::Done {
            diag: answer.clone(),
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
    assert_eq!(got, Ok(answer));
    assert_eq!(asked, [None, Some(5), Some(5)]);
    assert_eq!(pauses, [POLL; 2]);
}

#[test]
fn the_command_line_says_why_there_is_no_answer() {
    let refused = take(
        |_| {
            Ok(DiagReply::Failed {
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
                DiagReply::Pending
            } else {
                DiagReply::Started { id: 1 }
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
    let back: Request = decode(
        &encode(&Request::HudDiag {
            id: Some(4),
            from: None,
        })
        .unwrap(),
    )
    .unwrap();
    assert!(
        matches!(
            back,
            Request::HudDiag {
                id: Some(4),
                from: None
            }
        ),
        "{back:?}"
    );
    let diag = json!({"power":[[1,2]],"system":{"fw":"0.36.0"}});
    let response = Response::HudDiag {
        diag: DiagReply::Done { diag: diag.clone() },
    };
    let back: Response = decode(&encode(&response).unwrap()).unwrap();
    assert!(
        matches!(back, Response::HudDiag { diag: DiagReply::Done { diag: ref got } } if *got == diag),
        "{back:?}"
    );
}

// --- the debug log, page by page (AH-367) --------------------------------------------------------

fn log_fixture(name: &str) -> String {
    std::fs::read_to_string(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/hud/log")
            .join(name),
    )
    .unwrap()
}

#[test]
fn the_log_request_is_written_as_the_fixture() {
    assert_eq!(log_request_frame(6, 0), log_fixture("request.txt"));
    assert_eq!(
        log_request_frame(7, 4_294_967_296),
        frame(r#"{"log":{"id":7,"from":4294967296}}"#)
    );
}

#[test]
fn the_hello_names_the_log() {
    let hello = r#"{"hello":{"fw":"0.36.0","proto":[1],"caps":["diag","log"]}}"#;
    assert!(matches!(
        parse_line(frame(hello).trim_end().as_bytes()),
        Some(Incoming::Hello {
            diag: true,
            log: true,
            ..
        })
    ));
}

#[test]
fn the_log_fixture_is_one_page() {
    let mut collect = Collect::new(6);
    let mut whole = None;
    for line in log_fixture("reply.txt").lines() {
        match parse_line(line.as_bytes()) {
            Some(Incoming::Diag(part)) => whole = collect.take(part).or(whole),
            other => panic!("not a log part: {other:?}"),
        }
    }
    let page = log_page(&whole.unwrap().unwrap()).expect("a page");
    assert_eq!((page.first, page.next, page.more), (1, 4, false));
    assert_eq!(page.events.len(), 3);
    assert_eq!(page.events[2][4], json!("poll: 204 in 120 ms"));
}

#[test]
fn a_page_without_its_counts_or_with_odd_events_is_not_one() {
    for bad in [
        json!({"next":4,"more":false,"events":[]}),
        json!({"first":1,"next":4,"events":[]}),
        json!({"first":1,"next":4,"more":false}),
        json!({"first":1,"next":4,"more":false,"events":[1]}),
        json!({"first":1,"next":4,"more":false,"events":[[1,2,3]]}),
    ] {
        assert_eq!(log_page(&bad), None, "{bad}");
    }
}

#[test]
fn the_command_line_reads_the_log_page_by_page() {
    let page = |events: Value, next: u64, more: bool| DiagReply::Done {
        diag: json!({"first": 1, "next": next, "more": more, "events": events}),
    };
    let mut answers = vec![
        DiagReply::Started { id: 1 },
        page(json!([[5, 0, 10, 1, "a"], [6, 0, 20, 1, "b"]]), 7, true),
        DiagReply::Started { id: 2 },
        page(json!([[7, 0, 30, 1, "c"]]), 8, false),
    ]
    .into_iter();
    let mut asked = Vec::new();
    let (events, next) = take_log(
        |id, from| {
            asked.push((id, from));
            Ok(answers.next().unwrap())
        },
        |_| {},
        5,
    )
    .unwrap();
    assert_eq!(asked, [(None, 5), (Some(1), 5), (None, 7), (Some(2), 7)]);
    assert_eq!(next, 8);
    assert_eq!(
        log_text(&events),
        "[5,0,10,1,\"a\"]\n[6,0,20,1,\"b\"]\n[7,0,30,1,\"c\"]\n"
    );
}

#[test]
fn a_page_that_does_not_move_on_ends_the_log() {
    let mut answers = vec![
        DiagReply::Started { id: 1 },
        DiagReply::Done {
            diag: json!({"first": 1, "next": 5, "more": true, "events": []}),
        },
    ]
    .into_iter();
    let (events, next) = take_log(|_, _| Ok(answers.next().unwrap()), |_| {}, 5).unwrap();
    assert!(events.is_empty());
    assert_eq!(next, 5);
}

#[test]
fn the_ipc_request_for_the_log_round_trips() {
    use aherald::ipc::{Request, decode, encode};
    let request = Request::HudDiag {
        id: None,
        from: Some(9),
    };
    let back: Request = decode(&encode(&request).unwrap()).unwrap();
    assert!(
        matches!(
            back,
            Request::HudDiag {
                id: None,
                from: Some(9)
            }
        ),
        "{back:?}"
    );
}

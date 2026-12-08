//! The HUD's diagnostics over USB (AH-367): the request, the device's answer in parts against the
//! fixtures, how the parts are checked and put together, and the command line's polling.
use aherald::{
    hud_diag::{
        ANSWER_WAIT, Collect, DiagReply, MAX_ITEMS, MAX_PARTS, MAX_TEXT, POLL, Part, parse_part,
        request_frame, summary, take,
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
            diag: true
        })
    );
    let older = r#"{"hello":{"fw":"0.35.8","proto":[1],"w":800,"h":480,"caps":["shot","show"]}}"#;
    assert_eq!(
        parse_line(frame(older).trim_end().as_bytes()),
        Some(Incoming::Hello {
            shot: true,
            show: true,
            diag: false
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
    let back: Request = decode(&encode(&Request::HudDiag { id: Some(4) }).unwrap()).unwrap();
    assert!(matches!(back, Request::HudDiag { id: Some(4) }), "{back:?}");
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

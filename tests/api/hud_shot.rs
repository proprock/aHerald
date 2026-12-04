//! A screenshot of the HUD over USB (AH-347): the reply format against the fixtures of an
//! independent encoder (`scripts/make-hud-shot-fixture.py`), its damage and time limits, the PNG,
//! and the command line's polling.
use aherald::{
    hud_link::{Incoming, frame, parse_line},
    hud_shot::{
        CHUNK_BYTES, Capture, Failure, Frame, GAP, POLL, Progress, Reply, ShotReply, TOTAL,
        reply_frames, request_frame, rle_decode, rle_encode, take,
    },
};
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

fn fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/hud/shot")
}

/// The fixture frame, from its PGM.
fn fixture_frame() -> Frame {
    let pgm = std::fs::read(fixtures().join("frame.pgm")).unwrap();
    let header = b"P5\n158 120\n255\n";
    assert!(pgm.starts_with(header));
    let levels: Vec<u8> = pgm[header.len()..]
        .iter()
        .map(|grey| match grey {
            0 => 0,
            85 => 1,
            170 => 2,
            255 => 3,
            other => panic!("grey {other}"),
        })
        .collect();
    Frame::from_levels(158, 120, &levels).unwrap()
}

fn reply_lines() -> Vec<String> {
    std::fs::read_to_string(fixtures().join("reply.txt"))
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect()
}

fn reply(line: &str) -> Reply {
    match parse_line(line.trim_end().as_bytes()) {
        Some(Incoming::Shot(reply)) => reply,
        other => panic!("not a screenshot reply: {other:?}"),
    }
}

/// Feeds `lines` to a capture for `id` a moment apart and returns where it ends.
fn assemble(id: u32, lines: &[String]) -> Progress {
    let start = Instant::now();
    let mut capture = Capture::new(id, start);
    let mut progress = Progress::Pending;
    for (i, line) in lines.iter().enumerate() {
        progress = capture.take(
            reply(line),
            start + Duration::from_millis(100 * (i as u64 + 1)),
        );
        if progress != Progress::Pending {
            break;
        }
    }
    progress
}

/// The line `line` with its JSON changed by `edit`, framed again with a valid CRC.
fn edited(line: &str, edit: impl FnOnce(&mut serde_json::Value)) -> String {
    let json = line.splitn(3, ' ').nth(2).unwrap();
    let mut value: serde_json::Value = serde_json::from_str(json).unwrap();
    edit(&mut value);
    frame(&value.to_string())
}

#[test]
fn the_fixture_reply_decodes_into_the_fixture_frame() {
    let lines = reply_lines();
    assert_eq!(lines.len(), 2);
    assert_eq!(assemble(7, &lines), Progress::Done(fixture_frame()));
}

#[test]
fn the_encoder_writes_the_fixture_request_and_reply_byte_for_byte() {
    let expected = std::fs::read_to_string(fixtures().join("reply.txt")).unwrap();
    assert_eq!(reply_frames(7, &fixture_frame()).concat(), expected);
    let request = std::fs::read_to_string(fixtures().join("request.txt")).unwrap();
    assert_eq!(request_frame(7), request);
}

#[test]
fn rle1_packs_runs_and_literals_and_round_trips() {
    assert_eq!(
        rle_encode(&[1, 2, 2, 3, 3, 3]),
        [0x02, 1, 2, 2, 0x81, 3],
        "a pair stays literal, three equal bytes are a run"
    );
    assert_eq!(rle_encode(&[9; 130]), [0xff, 9, 0x00, 9]);
    let literal: Vec<u8> = (0..=255u8).cycle().take(200).collect();
    let packed = rle_encode(&literal);
    assert_eq!(packed[0], 0x7f, "a literal holds at most 128 bytes");
    assert_eq!(
        rle_decode(&packed, 200).as_deref(),
        Some(literal.as_slice())
    );

    // A white 800 x 480 screen is about 1.5 KB.
    let white = vec![0xff; 96_000];
    let packed = rle_encode(&white);
    assert!(packed.len() < 1_600, "{}", packed.len());
    assert_eq!(rle_decode(&packed, white.len()), Some(white));
}

#[test]
fn rle1_refuses_a_stream_of_the_wrong_size_or_torn() {
    assert_eq!(rle_decode(&[0x81, 3], 2), None, "too long");
    assert_eq!(rle_decode(&[0x81, 3], 4), None, "too short");
    assert_eq!(rle_decode(&[0x02, 1, 2], 3), None, "a literal cut short");
    assert_eq!(rle_decode(&[0x80], 2), None, "a run without its byte");
    assert_eq!(rle_decode(&[], 0), Some(Vec::new()));
}

#[test]
fn a_reply_to_another_request_is_ignored() {
    assert_eq!(assemble(8, &reply_lines()), Progress::Pending);
}

#[test]
fn a_reordered_or_missing_chunk_drops_the_reply() {
    let lines = reply_lines();
    let reversed: Vec<String> = lines.iter().rev().cloned().collect();
    assert_eq!(assemble(7, &reversed), Progress::Failed(Failure::Damaged));
    let first_twice = vec![lines[0].clone(), lines[0].clone()];
    assert_eq!(
        assemble(7, &first_twice),
        Progress::Failed(Failure::Damaged)
    );
}

#[test]
fn a_wrong_crc_or_a_changed_header_drops_the_reply() {
    let lines = reply_lines();
    let bad_crc = edited(&lines[1], |v| v["shot"]["crc"] = "00000000".into());
    assert_eq!(
        assemble(7, &[lines[0].clone(), bad_crc]),
        Progress::Failed(Failure::Damaged)
    );
    let other_width = edited(&lines[1], |v| v["shot"]["w"] = 160.into());
    assert_eq!(
        assemble(7, &[lines[0].clone(), other_width]),
        Progress::Failed(Failure::Damaged)
    );
}

#[test]
fn a_chunk_that_breaks_the_format_drops_the_reply() {
    let first = &reply_lines()[0];
    type Edit = Box<dyn Fn(&mut serde_json::Value)>;
    let edits: [(&str, Edit); 6] = [
        ("enc", Box::new(|v| v["shot"]["enc"] = "zip".into())),
        ("w", Box::new(|v| v["shot"]["w"] = 801.into())),
        ("n", Box::new(|v| v["shot"]["n"] = 65.into())),
        ("i", Box::new(|v| v["shot"]["i"] = 2.into())),
        ("d", Box::new(|v| v["shot"]["d"] = "not base64!".into())),
        (
            "short",
            Box::new(|v| v["shot"]["d"] = "AAAA".into()), // only the last chunk may be short
        ),
    ];
    for (name, edit) in edits {
        let line = edited(first, edit);
        assert_eq!(reply(&line), Reply::Damaged { id: 7 }, "{name}");
        assert_eq!(
            assemble(7, &[line]),
            Progress::Failed(Failure::Damaged),
            "{name}"
        );
    }
    let long = edited(first, |v| {
        v["shot"]["d"] = "A".repeat(CHUNK_BYTES / 3 * 4 + 4).into();
    });
    assert_eq!(reply(&long), Reply::Damaged { id: 7 });
}

#[test]
fn a_refusal_names_its_reason() {
    for (error, failure) in [
        ("no_frame", Failure::NoFrame),
        ("busy", Failure::Busy),
        ("something new", Failure::Refused),
    ] {
        let line = frame(&format!(r#"{{"shot":{{"id":7,"error":"{error}"}}}}"#));
        assert_eq!(assemble(7, &[line]), Progress::Failed(failure), "{error}");
    }
}

#[test]
fn a_record_without_a_valid_id_is_not_a_reply() {
    for json in [
        r#"{"shot":{"error":"busy"}}"#,
        r#"{"shot":{"id":0,"error":"busy"}}"#,
        r#"{"shot":{"id":4294967296,"error":"busy"}}"#,
        r#"{"shot":7}"#,
    ] {
        assert_eq!(
            parse_line(frame(json).trim_end().as_bytes()),
            None,
            "{json}"
        );
    }
}

#[test]
fn a_silent_or_stalled_device_times_out() {
    let start = Instant::now();
    let silent = Capture::new(7, start);
    assert_eq!(
        silent.check(start + Duration::from_millis(2_900)),
        Progress::Pending
    );
    assert_eq!(
        silent.check(start + Duration::from_millis(3_100)),
        Progress::Failed(Failure::Timeout)
    );

    let mut stalled = Capture::new(7, start);
    let first = start + Duration::from_secs(1);
    assert_eq!(
        stalled.take(reply(&reply_lines()[0]), first),
        Progress::Pending
    );
    assert_eq!(
        stalled.check(first + GAP - Duration::from_millis(100)),
        Progress::Pending
    );
    assert_eq!(
        stalled.check(first + GAP + Duration::from_millis(100)),
        Progress::Failed(Failure::Timeout)
    );
    // A chunk after the limit is too late, even if it is the right one.
    assert_eq!(
        stalled.take(
            reply(&reply_lines()[1]),
            first + GAP + Duration::from_secs(1)
        ),
        Progress::Failed(Failure::Timeout)
    );
    assert_eq!(
        Capture::new(7, start).check(start + TOTAL + Duration::from_secs(1)),
        Progress::Failed(Failure::Timeout)
    );
}

#[test]
fn the_png_shows_the_four_greys_upright() {
    // Two rows of four pixels: black, dark, light, white, then the other way round.
    let frame = Frame::new(4, 2, vec![0b00_01_10_11, 0b11_10_01_00]).unwrap();
    let png = frame.png().unwrap();
    let image = image::load_from_memory(&png).unwrap().into_luma8();
    assert_eq!(image.dimensions(), (4, 2));
    assert_eq!(image.into_raw(), [0, 85, 170, 255, 255, 170, 85, 0]);
}

#[test]
fn a_frame_must_hold_exactly_its_rows() {
    assert!(Frame::new(5, 1, vec![0; 2]).is_some(), "stride rounds up");
    assert!(Frame::new(5, 1, vec![0; 1]).is_none());
    assert!(Frame::new(0, 1, vec![]).is_none());
    assert!(Frame::new(801, 1, vec![0; 201]).is_none());
}

#[test]
fn the_command_line_polls_until_the_frame_is_there() {
    let frame = fixture_frame();
    let done = ShotReply::from_progress(Progress::Done(frame.clone()));
    let mut answers = vec![
        ShotReply::Started { id: 3 },
        ShotReply::Pending,
        ShotReply::Pending,
        done,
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
    assert_eq!(got, Ok(frame));
    assert_eq!(asked, [None, Some(3), Some(3), Some(3)]);
    assert_eq!(pauses, [POLL; 3]);
}

#[test]
fn the_command_line_says_why_there_is_no_frame() {
    let refused = take(
        |_| {
            Ok(ShotReply::Failed {
                failure: Failure::TooOld,
            })
        },
        |_| {},
    );
    assert_eq!(refused, Err(Failure::TooOld.message().to_owned()));

    let mut first = true;
    let late = take(
        |_| {
            Ok(if std::mem::take(&mut first) {
                ShotReply::Started { id: 1 }
            } else {
                ShotReply::Failed {
                    failure: Failure::Timeout,
                }
            })
        },
        |_| {},
    );
    assert_eq!(late, Err(Failure::Timeout.message().to_owned()));

    let unreachable = take(|_| Err("aHerald is not running".into()), |_| {});
    assert_eq!(unreachable, Err("aHerald is not running".to_owned()));

    // A resident that never finishes is given up on after its own limit and a little more.
    let mut waited = Duration::ZERO;
    let mut started = false;
    let endless = take(
        |_| {
            Ok(if std::mem::replace(&mut started, true) {
                ShotReply::Pending
            } else {
                ShotReply::Started { id: 1 }
            })
        },
        |pause| waited += pause,
    );
    assert_eq!(endless, Err(Failure::Timeout.message().to_owned()));
    assert!(waited > TOTAL && waited < TOTAL + Duration::from_secs(10));
}

#[test]
fn every_failure_has_its_own_message() {
    let all = [
        Failure::Off,
        Failure::NoPort,
        Failure::NoDevice,
        Failure::TooOld,
        Failure::Busy,
        Failure::TooSoon,
        Failure::NoFrame,
        Failure::Refused,
        Failure::Timeout,
        Failure::Damaged,
        Failure::Lost,
    ];
    let messages: std::collections::HashSet<_> = all.iter().map(|f| f.message()).collect();
    assert_eq!(messages.len(), all.len());
}

#[test]
fn a_full_incompressible_screen_fits_one_ipc_answer() {
    use aherald::ipc::{Response, decode, encode};
    let mut seed = 1u32;
    let data: Vec<u8> = (0..96_000)
        .map(|_| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (seed >> 16) as u8
        })
        .collect();
    let frame = Frame::new(800, 480, data).unwrap();
    assert!(reply_frames(1, &frame).len() <= 64);
    let response = Response::HudShot {
        shot: ShotReply::from_progress(Progress::Done(frame.clone())),
    };
    let back: Response = decode(&encode(&response).unwrap()).unwrap();
    let Response::HudShot { shot } = back else {
        panic!("{back:?}")
    };
    let got = take(
        {
            let mut first = true;
            move |_| {
                Ok(if std::mem::take(&mut first) {
                    ShotReply::Started { id: 1 }
                } else {
                    shot.clone()
                })
            }
        },
        |_| {},
    );
    assert_eq!(got, Ok(frame));
}

#[test]
fn a_full_screen_reply_round_trips_with_lines_under_the_device_limit() {
    let levels: Vec<u8> = (0..480u32 * 800).map(|i| ((i / 7) % 4) as u8).collect();
    let frame = Frame::from_levels(480, 800, &levels).unwrap();
    let lines = reply_frames(9, &frame);
    assert!(lines.iter().all(|line| line.len() <= 4096));
    assert_eq!(assemble(9, &lines), Progress::Done(frame));
}

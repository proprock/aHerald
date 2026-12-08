//! Serial framing of the desk HUD (AH-325): `AHUD1 <crc32> <json>` lines both ways.
use aherald::hud_link::{Incoming, Lines, MAX_LINE, crc32, frame, heartbeat_frame, parse_line};

#[test]
fn the_crc_is_the_ieee_crc32() {
    assert_eq!(crc32(b"123456789"), 0xcbf4_3926);
    assert_eq!(crc32(b""), 0);
}

#[test]
fn a_frame_carries_the_prefix_the_crc_and_one_line() {
    let json = r#"{"hb":5}"#;
    assert_eq!(
        frame(json),
        format!("AHUD1 {:08x} {json}\n", crc32(json.as_bytes()))
    );
    assert_eq!(heartbeat_frame(5), frame(json));
}

#[test]
fn a_hello_frame_is_read() {
    let json = r#"{"hello":{"fw":"0.1.0","proto":[1],"w":480,"h":800}}"#;
    let line = frame(json);
    assert_eq!(
        parse_line(line.trim_end().as_bytes()),
        Some(Incoming::Hello {
            shot: false,
            show: false,
            diag: false,
            log: false
        })
    );
}

/// AH-347: a hello names in `caps` whether the device takes screenshots; one without `caps` (firmware
/// before HUD-018) does not.
#[test]
fn a_hello_names_whether_the_device_takes_screenshots() {
    for (json, shot) in [
        (
            r#"{"hello":{"fw":"0.3.0","proto":[1],"w":800,"h":480,"caps":["shot"]}}"#,
            true,
        ),
        (
            r#"{"hello":{"fw":"0.3.0","proto":[1],"w":800,"h":480,"caps":["other"]}}"#,
            false,
        ),
        (
            r#"{"hello":{"fw":"0.3.0","proto":[1],"caps":"shot"}}"#,
            false,
        ),
    ] {
        let line = frame(json);
        assert_eq!(
            parse_line(line.trim_end().as_bytes()),
            Some(Incoming::Hello {
                shot,
                show: false,
                diag: false,
                log: false
            }),
            "{json}"
        );
    }
}

#[test]
fn a_provisioning_answer_is_read() {
    let ok = frame(r#"{"provisioned":true}"#);
    let refused = frame(r#"{"provisioned":false,"reason":"no network"}"#);
    assert_eq!(
        parse_line(ok.trim_end().as_bytes()),
        Some(Incoming::Provisioned { ok: true })
    );
    assert_eq!(
        parse_line(refused.trim_end().as_bytes()),
        Some(Incoming::Provisioned { ok: false })
    );
}

#[test]
fn log_lines_wrong_crcs_and_unknown_messages_are_ignored() {
    let json = r#"{"hello":{}}"#;
    let bad_crc = format!("AHUD1 {:08x} {json}", crc32(json.as_bytes()) ^ 1);
    let unknown = frame(r#"{"decision":{"allow":true}}"#);
    for line in [
        b"I (123) boot: ok".as_slice(),
        bad_crc.as_bytes(),
        unknown.trim_end().as_bytes(),
        b"AHUD1 zzzzzzzz {}",
        b"AHUD1 ",
    ] {
        assert_eq!(parse_line(line), None, "{}", String::from_utf8_lossy(line));
    }
}

#[test]
fn lines_are_split_across_reads_and_a_carriage_return_is_dropped() {
    let mut lines = Lines::default();
    assert!(lines.push(b"AHUD1 abc").is_empty());
    let done = lines.push(b"def\r\nlog\nrest");
    assert_eq!(done, [b"AHUD1 abcdef".to_vec(), b"log".to_vec()]);
    assert_eq!(lines.push(b"\n"), [b"rest".to_vec()]);
}

#[test]
fn an_overlong_line_is_dropped_whole() {
    let mut lines = Lines::default();
    let long = vec![b'x'; MAX_LINE + 10];
    assert!(lines.push(&long).is_empty());
    assert_eq!(lines.push(b"tail\nnext\n"), [b"next".to_vec()]);
}

/// AH-348: `"show"` in `caps` names the request that shows a page, apart from screenshots.
#[test]
fn a_hello_names_whether_the_device_shows_pages_on_request() {
    for (caps, shot, show) in [
        (r#"["shot","show"]"#, true, true),
        (r#"["show"]"#, false, true),
        (r#"["shot"]"#, true, false),
    ] {
        let line = frame(&format!(
            r#"{{"hello":{{"fw":"0.3.0","proto":[1],"caps":{caps}}}}}"#
        ));
        assert_eq!(
            parse_line(line.trim_end().as_bytes()),
            Some(Incoming::Hello {
                shot,
                show,
                diag: false,
                log: false
            }),
            "{caps}"
        );
    }
}

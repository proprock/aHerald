//! The saved Wi-Fi networks of a HUD device over USB (AH-356): the requests the command line
//! sends, the device's answers, against the fixtures.
use aherald::{
    hud_link::{Incoming, parse_line},
    hud_networks::{Saved, forget_frame, list_frame},
};
use std::path::PathBuf;

fn fixture(name: &str) -> String {
    std::fs::read_to_string(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/hud/networks")
            .join(name),
    )
    .unwrap()
}

#[test]
fn the_requests_are_written_as_the_fixtures() {
    assert_eq!(list_frame(), fixture("list.txt"));
    assert_eq!(forget_frame("Office guest").unwrap(), fixture("forget.txt"));
}

#[test]
fn a_network_name_is_checked_before_anything_is_sent() {
    assert!(forget_frame("").is_err());
    assert!(forget_frame(&"x".repeat(33)).is_err());
    assert!(forget_frame("bad\nname").is_err());
    assert!(forget_frame(&"x".repeat(32)).is_ok());
}

#[test]
fn the_list_is_read_without_any_password() {
    let line = fixture("networks.txt");
    let expected = vec![
        Saved {
            ssid: "Home".into(),
            url: "http://192.168.1.10:47821".into(),
            open: false,
        },
        Saved {
            ssid: "Office guest".into(),
            url: "http://10.0.0.5:47821".into(),
            open: true,
        },
    ];
    assert_eq!(
        parse_line(line.trim_end().as_bytes()),
        Some(Incoming::Networks(expected))
    );
}

#[test]
fn the_forget_answer_says_whether_the_network_went() {
    let yes = fixture("forgotten.txt");
    let no = fixture("not-forgotten.txt");
    assert_eq!(
        parse_line(yes.trim_end().as_bytes()),
        Some(Incoming::Forgotten { ok: true })
    );
    assert_eq!(
        parse_line(no.trim_end().as_bytes()),
        Some(Incoming::Forgotten { ok: false })
    );
}

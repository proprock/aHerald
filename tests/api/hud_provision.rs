//! Provisioning a HUD device over the cable (AH-327): the record and the checks on its values.
use aherald::{
    hud_link::{Lines, crc32},
    hud_provision::Provision,
};

const TOKEN: &str = "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210";
const URL: &str = "http://192.168.1.10:47821";

fn json_of(frame: &str) -> serde_json::Value {
    let mut lines = Lines::default();
    let line = lines.push(frame.as_bytes()).pop().expect("one line");
    let text = String::from_utf8(line).unwrap();
    let rest = text.strip_prefix("AHUD1 ").unwrap();
    let (crc, json) = rest.split_at(8);
    assert_eq!(
        u32::from_str_radix(crc, 16).unwrap(),
        crc32(&json.as_bytes()[1..])
    );
    serde_json::from_str(&json[1..]).unwrap()
}

#[test]
fn the_frame_carries_the_network_the_address_and_the_token() {
    let provision = Provision::new("Home \"Net\"", "pass word!".into(), URL, TOKEN).unwrap();
    let value = json_of(&provision.frame().0);
    assert_eq!(
        value,
        serde_json::json!({"provision": {
            "ssid": "Home \"Net\"", "psk": "pass word!", "url": URL, "token": TOKEN
        }})
    );
}

#[test]
fn an_open_network_has_an_empty_password() {
    let provision = Provision::new("Cafe", String::new(), URL, TOKEN).unwrap();
    assert_eq!(json_of(&provision.frame().0)["provision"]["psk"], "");
}

#[rstest::rstest]
#[case::empty_ssid("", "password1", URL, TOKEN, "Wi-Fi name")]
#[case::long_ssid(&"s".repeat(33), "password1", URL, TOKEN, "Wi-Fi name")]
#[case::short_password("Net", "short", URL, TOKEN, "Wi-Fi password")]
#[case::long_password("Net", &"p".repeat(64), URL, TOKEN, "Wi-Fi password")]
#[case::not_http("Net", "password1", "https://h:1", TOKEN, "address")]
#[case::no_port("Net", "password1", "http://192.168.1.10", TOKEN, "address")]
#[case::loopback("Net", "password1", "http://127.0.0.1:47821", TOKEN, "address")]
#[case::bad_token("Net", "password1", URL, "xyz", "HUD token")]
fn a_value_the_device_cannot_use_is_refused_without_echoing_it(
    #[case] ssid: &str,
    #[case] psk: &str,
    #[case] url: &str,
    #[case] token: &str,
    #[case] field: &str,
) {
    let error = Provision::new(ssid, psk.into(), url, token)
        .err()
        .expect("refused");
    assert!(error.contains(field), "{error}");
    assert!(!error.contains(psk) || psk.is_empty(), "{error}");
}

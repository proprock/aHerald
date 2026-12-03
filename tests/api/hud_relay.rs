//! Relay mode (AH-328): the pure renumbering and staleness, and polls against a fake upstream.
use aherald::hud_relay::{PollError, Relay, Upstream, poll};
use std::{
    io::{Read, Write},
    net::TcpListener,
    thread::JoinHandle,
    time::Duration,
};

const TOKEN: &str = "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210";

fn body(rev: u64, now: i64, state: &str) -> String {
    format!(
        r#"{{"v":1,"rev":{rev},"now":{now},"stale_after":60,"sessions":[{{"id":"0000abcd","harness":"claude","state":"{state}","since":{now}}}],"usage":{{}}}}"#
    )
}

#[test]
fn the_relay_numbers_rev_itself_and_only_on_a_change() {
    let mut relay = Relay::new();
    relay
        .accept(body(40, 1000, "working").as_bytes(), 100)
        .unwrap();
    assert_eq!(relay.snapshot(100).unwrap().rev, 1);
    assert_eq!(relay.upstream_rev(), 40);
    // The upstream restarted (its rev went back) but shows the same: no new revision here.
    relay
        .accept(body(3, 1000, "working").as_bytes(), 110)
        .unwrap();
    assert_eq!(relay.snapshot(110).unwrap().rev, 1);
    relay
        .accept(body(4, 1005, "needs_you").as_bytes(), 120)
        .unwrap();
    let snapshot = relay.snapshot(120).unwrap();
    assert_eq!(snapshot.rev, 2);
    assert_eq!(snapshot.sessions[0].id, "0000abcd");
}

#[test]
fn the_upstream_clock_moves_on_with_local_time() {
    let mut relay = Relay::new();
    relay
        .accept(body(1, 5000, "working").as_bytes(), 100)
        .unwrap();
    assert_eq!(relay.snapshot(130).unwrap().now, 5030);
}

#[test]
fn the_last_snapshot_is_shown_until_it_is_stale_and_a_204_confirms_it() {
    let mut relay = Relay::new();
    assert!(relay.snapshot(0).is_none());
    relay
        .accept(body(1, 1000, "working").as_bytes(), 100)
        .unwrap();
    assert!(relay.snapshot(159).is_some());
    assert!(relay.snapshot(161).is_none());
    relay.unchanged(150);
    assert!(relay.snapshot(209).is_some());
}

#[rstest::rstest]
#[case::not_json(b"<html>".to_vec())]
#[case::unknown_version(body(1, 1, "working").replace(r#""v":1"#, r#""v":2"#).into_bytes())]
#[case::too_large(format!("{}{}", body(1, 1, "working"), " ".repeat(2048)).into_bytes())]
fn a_reply_that_is_not_a_snapshot_keeps_the_last_one(#[case] reply: Vec<u8>) {
    let mut relay = Relay::new();
    relay
        .accept(body(1, 1000, "working").as_bytes(), 100)
        .unwrap();
    assert!(relay.accept(&reply, 110).is_err());
    let snapshot = relay.snapshot(110).unwrap();
    assert_eq!((snapshot.rev, snapshot.sessions.len()), (1, 1));
}

/// A one-shot upstream that answers `reply` and hands back the request it got.
fn upstream(reply: String) -> (String, JoinHandle<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let thread = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut request = Vec::new();
        let mut chunk = [0u8; 1024];
        while !request.windows(4).any(|w| w == b"\r\n\r\n") {
            match stream.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => request.extend_from_slice(&chunk[..n]),
            }
        }
        let _ = stream.write_all(reply.as_bytes());
        String::from_utf8_lossy(&request).into_owned()
    });
    (url, thread)
}

fn reply(status: &str, body: &str) -> String {
    format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

const TIMEOUT: Duration = Duration::from_secs(5);

#[test]
fn a_changed_upstream_is_taken_and_asked_with_its_token_and_rev() {
    let mut relay = Relay::new();
    relay
        .accept(body(7, 1000, "working").as_bytes(), 100)
        .unwrap();
    let (url, server) = upstream(reply("200 OK", &body(8, 1010, "done")));
    let upstream = Upstream::new(&url, TOKEN.into()).unwrap();
    poll(&upstream, &mut relay, 110, TIMEOUT).unwrap();
    let request = server.join().unwrap();
    assert!(
        request.starts_with("GET /v1/hud?rev=7 HTTP/1.1\r\n"),
        "{request}"
    );
    assert!(
        request
            .to_ascii_lowercase()
            .contains(&format!("authorization: bearer {TOKEN}")),
        "{request}"
    );
    assert_eq!(relay.snapshot(110).unwrap().rev, 2);
}

#[test]
fn an_unchanged_upstream_keeps_the_snapshot_fresh() {
    let mut relay = Relay::new();
    relay
        .accept(body(7, 1000, "working").as_bytes(), 100)
        .unwrap();
    let (url, server) = upstream(reply("204 No Content", ""));
    let upstream = Upstream::new(&url, TOKEN.into()).unwrap();
    poll(&upstream, &mut relay, 150, TIMEOUT).unwrap();
    server.join().unwrap();
    assert_eq!(relay.snapshot(200).unwrap().rev, 1);
}

#[test]
fn an_unreachable_upstream_keeps_the_last_snapshot() {
    let mut relay = Relay::new();
    relay
        .accept(body(7, 1000, "working").as_bytes(), 100)
        .unwrap();
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let upstream = Upstream::new(&format!("http://127.0.0.1:{port}"), TOKEN.into()).unwrap();
    assert_eq!(
        poll(&upstream, &mut relay, 110, TIMEOUT),
        Err(PollError::Unreachable)
    );
    assert_eq!(relay.snapshot(110).unwrap().rev, 1);
}

#[test]
fn a_refused_token_is_reported_and_keeps_the_last_snapshot() {
    let mut relay = Relay::new();
    relay
        .accept(body(7, 1000, "working").as_bytes(), 100)
        .unwrap();
    let (url, server) = upstream(reply("401 Unauthorized", ""));
    let upstream = Upstream::new(&url, TOKEN.into()).unwrap();
    assert_eq!(
        poll(&upstream, &mut relay, 110, TIMEOUT),
        Err(PollError::Unauthorized)
    );
    server.join().unwrap();
    assert_eq!(relay.snapshot(110).unwrap().rev, 1);
}

#[test]
fn an_oversized_reply_is_refused() {
    let mut relay = Relay::new();
    let big = format!("{}{}", body(1, 1, "working"), " ".repeat(4096));
    let (url, server) = upstream(reply("200 OK", &big));
    let upstream = Upstream::new(&url, TOKEN.into()).unwrap();
    assert_eq!(
        poll(&upstream, &mut relay, 110, TIMEOUT),
        Err(PollError::TooLarge)
    );
    server.join().unwrap();
    assert!(relay.snapshot(110).is_none());
}

#[rstest::rstest]
#[case::no_scheme("10.0.0.5:47821")]
#[case::a_path("http://10.0.0.5:47821/v1/hud")]
#[case::a_user("http://me@10.0.0.5:47821")]
fn an_upstream_address_that_is_not_scheme_host_and_port_is_refused(#[case] url: &str) {
    let error = Upstream::new(url, TOKEN.into()).err().expect("refused");
    assert!(error.contains("hud.upstream"), "{error}");
    assert!(!error.contains(TOKEN), "{error}");
}

/// A relay sends its own host's offset from UTC, not the upstream's: the device stands at its desk.
/// A change of it is a new revision (AH-344).
#[test]
fn the_relay_sends_its_own_utc_offset() {
    let mut relay = Relay::new();
    let upstream =
        body(40, 1000, "working").replace(r#","usage":{}"#, r#","usage":{},"utc_offset":-300"#);
    relay.set_utc_offset(Some(60));
    relay.accept(upstream.as_bytes(), 100).unwrap();
    let first = relay.snapshot(100).unwrap();
    assert_eq!(first.utc_offset, Some(60));
    relay.set_utc_offset(Some(60));
    assert_eq!(relay.snapshot(101).unwrap().rev, first.rev);
    relay.set_utc_offset(Some(120));
    let second = relay.snapshot(102).unwrap();
    assert_eq!(second.utc_offset, Some(120));
    assert_eq!(second.rev, first.rev + 1);
    relay.set_utc_offset(None);
    assert_eq!(relay.snapshot(103).unwrap().utc_offset, None);
}

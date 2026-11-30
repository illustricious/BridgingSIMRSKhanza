use super::*;
use crate::fake_server::{Reply, answer, posts, serve};
use serde_json::json;

fn account(url: String) -> Account {
    Account {
        url,
        consumer: "uji".into(),
        secret: "rahasia".into(),
        user_key: "kunci".into(),
    }
}

#[test]
fn every_address_gets_a_turn_to_go_first() {
    let addresses =
        ["10.0.0.3:443", "10.0.0.1:443", "10.0.0.2:443"].map(|a| a.parse::<SocketAddr>().unwrap());
    let first = (0..4)
        .map(|turn| rotated(addresses.to_vec(), turn)[0].to_string())
        .collect::<Vec<_>>();
    assert_eq!(
        first,
        [
            "10.0.0.1:443",
            "10.0.0.2:443",
            "10.0.0.3:443",
            "10.0.0.1:443"
        ]
    );
    assert_eq!(rotated(addresses.to_vec(), 1).len(), 3);
    assert!(rotated(Vec::new(), 5).is_empty());
}

#[test]
fn dropped_connections_are_retried() {
    let mut call = 0;
    let (base, log) = serve(move |_, _, _| {
        call += 1;
        if call < 4 {
            Reply::Lost
        } else {
            answer(200, json!({"metadata":{"code":200}}))
        }
    });
    let (status, body) = post(&account(base), "/x", &json!({}), Duration::from_secs(5)).unwrap();
    assert_eq!(status, 200);
    assert!(body.contains("200"));
    assert_eq!(posts(&log), 4);
}

#[test]
fn network_failure_gives_up_after_four_attempts() {
    let (base, log) = serve(|_, _, _| Reply::Lost);
    assert!(post(&account(base), "/x", &json!({}), Duration::from_secs(5)).is_err());
    assert_eq!(posts(&log), 4);
}

#[test]
fn refusals_are_not_retried() {
    let (base, log) = serve(|_, _, _| answer(500, json!({})));
    let (status, _) = post(&account(base), "/x", &json!({}), Duration::from_secs(5)).unwrap();
    assert_eq!(status, 500);
    assert_eq!(posts(&log), 1);
}

#[test]
fn stop_request_ends_the_retries() {
    let (base, log) = serve(|_, _, _| Reply::Lost);
    crate::TEST_STOP.set(true);
    let result = post(&account(base), "/x", &json!({}), Duration::from_secs(5));
    crate::TEST_STOP.set(false);
    assert!(result.is_err());
    assert_eq!(posts(&log), 1);
}

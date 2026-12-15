//! 推送通道：握手、升级、认证、订阅、事件分发和失败码（对应原 tests/test_push.py）。

mod common;

use common::*;
use hy_protocol::http::Response;
use hy_protocol::push::*;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Default)]
struct Wire {
    incoming: Mutex<VecDeque<String>>,
    sent: Mutex<Vec<String>>,
    paths: Mutex<Vec<(String, String)>>,
}

struct FakeSocket(Arc<Wire>);

impl Socket for FakeSocket {
    fn send_text(&mut self, text: &str) -> Result<(), PushError> {
        self.0.sent.lock().unwrap_or_else(|e| e.into_inner()).push(text.to_owned());
        Ok(())
    }
    fn recv_text(&mut self) -> Result<Option<String>, PushError> {
        std::thread::sleep(Duration::from_millis(1));
        Ok(self.0.incoming.lock().unwrap_or_else(|e| e.into_inner()).pop_front())
    }
    fn close(&mut self) {}
}

struct FakeConnect(Arc<Wire>);

impl Connect for FakeConnect {
    fn connect(&self, host: &str, _port: u16, path: &str, cookie: &str) -> Result<Box<dyn Socket>, PushError> {
        self.0.paths.lock().unwrap_or_else(|e| e.into_inner()).push((format!("{host}{path}"), cookie.to_owned()));
        Ok(Box::new(FakeSocket(self.0.clone())))
    }
}

fn polling(packets: &[&str]) -> Vec<u8> {
    packets.iter().map(|p| format!("{}:{p}", p.chars().count())).collect::<String>().into_bytes()
}

const OPEN: &str = r#"0{"sid":"eio1","upgrades":["websocket"],"pingInterval":25000,"pingTimeout":60000}"#;

fn creds(topics: &[&str]) -> Credentials {
    Credentials {
        origin: "https://newmail.inspur.com".into(),
        cookie: "Coremail.sid=s1".into(),
        sid: "s1".into(),
        username: "u@inspur.com".into(),
        topics: topics.iter().map(|t| (*t).to_owned()).collect(),
        alive: Arc::new(|| true),
    }
}

type States = mpsc::Receiver<(PushState, Option<PushError>)>;
type Running = (PushClient, Arc<Wire>, Arc<Script>, States, mpsc::Receiver<String>);

fn run(handshake: Vec<u8>, incoming: &[&str], credentials: Option<Credentials>) -> Running {
    let wire = Arc::new(Wire::default());
    wire.incoming.lock().unwrap_or_else(|e| e.into_inner()).extend(incoming.iter().map(|s| (*s).to_owned()));
    let script = Arc::new(Script::default());
    script.responses.lock().unwrap_or_else(|e| e.into_inner()).push_back(Ok(Response {
        status: 200,
        headers: vec![],
        body: handshake,
    }));
    let ticks = Arc::new(AtomicU64::new(0));
    let env = Environment {
        http: script.clone(),
        connect: Arc::new(FakeConnect(wire.clone())),
        clock: Arc::new(move || ticks.fetch_add(1, Ordering::SeqCst) as f64 * 0.01),
        random: Arc::new(|| 0.0),
        now_ms: Arc::new(|| 42),
    };
    let (state_tx, states) = mpsc::channel();
    let (change_tx, changes) = mpsc::channel();
    let state_tx = Mutex::new(state_tx);
    let change_tx = Mutex::new(change_tx);
    let client = PushClient::new(
        Arc::new(move || Ok(credentials.clone())),
        Arc::new(move |kind| {
            let _ = change_tx.lock().unwrap_or_else(|e| e.into_inner()).send(kind.to_owned());
        }),
        Arc::new(move |state, code| {
            let _ = state_tx.lock().unwrap_or_else(|e| e.into_inner()).send((state, code));
        }),
        env,
    );
    client.start();
    (client, wire, script, states, changes)
}

fn next_waiting(states: &States) -> Vec<(PushState, Option<PushError>)> {
    let mut seen = Vec::new();
    while let Ok(s) = states.recv_timeout(Duration::from_secs(5)) {
        seen.push(s);
        if s.0 == PushState::Waiting {
            break;
        }
    }
    seen
}

#[test]
fn full_session_authenticates_subscribes_and_dispatches() {
    let topic = "/org/a/user/u/in_mail";
    let (client, wire, script, states, changes) = run(
        polling(&[OPEN, "40"]),
        &[
            "3probe",
            r#"42["ready"]"#,
            &format!(r#"42["message",{{"topic":"{topic}","payload":"{{}}"}}]"#),
            r#"42["message",{"topic":"/other/del_mail"}]"#,
            "41",
        ],
        Some(creds(&[topic])),
    );
    let seen = next_waiting(&states);
    client.stop();
    assert_eq!(
        seen,
        [(PushState::Connecting, None), (PushState::Connected, None), (PushState::Waiting, Some(PushError::Closed))]
    );
    assert_eq!(changes.try_iter().collect::<Vec<_>>(), ["in_mail"]);
    let sent = wire.sent.lock().unwrap_or_else(|e| e.into_inner()).clone();
    assert_eq!(sent[..2], ["2probe", "5"]);
    assert_eq!(sent[2], r#"42["auth",{"clientId":"webmail:s1","sid":"s1","username":"u@inspur.com"}]"#);
    assert_eq!(sent[3], format!(r#"42["subscribe",{{"topic":"{topic}"}}]"#));
    let paths = wire.paths.lock().unwrap_or_else(|e| e.into_inner()).clone();
    assert_eq!(
        paths,
        [(
            "newmail.inspur.com/socket.io/1/websocket/?EIO=3&transport=websocket&sid=eio1".to_owned(),
            "Coremail.sid=s1".to_owned()
        )]
    );
    let handshake = &requests(&script)[0];
    assert_eq!(handshake.url, "https://newmail.inspur.com/socket.io/1/?t=42&EIO=3&transport=polling");
    assert_eq!(client.state(), PushState::Stopped);
}

#[test]
fn failures_end_with_fixed_codes() {
    type Case<'a> = (Vec<u8>, Vec<&'a str>, Option<Credentials>, PushError);
    let cases: Vec<Case<'_>> = vec![
        (polling(&[OPEN]), vec![], None, PushError::SignedOut),
        (polling(&[OPEN]), vec![], Some(creds(&[])), PushError::Disabled),
        (polling(&["40"]), vec![], Some(creds(&["/t"])), PushError::HandshakeRejected),
        (b"garbage".to_vec(), vec![], Some(creds(&["/t"])), PushError::Protocol),
        (polling(&[OPEN, "40"]), vec!["3probe", "44"], Some(creds(&["/t"])), PushError::AuthRejected),
        (polling(&[OPEN]), vec!["3probe", "1"], Some(creds(&["/t"])), PushError::Closed),
    ];
    for (handshake, incoming, credentials, expected) in cases {
        let (client, _, _, states, _) = run(handshake, &incoming, credentials);
        let seen = next_waiting(&states);
        client.stop();
        assert_eq!(seen.last(), Some(&(PushState::Waiting, Some(expected))), "{expected:?}");
    }
}

#[test]
fn unsafe_origin_and_missing_ready_are_refused() {
    let mut c = creds(&["/t"]);
    c.origin = "http://newmail.inspur.com".into();
    let (client, _, _, states, _) = run(polling(&[OPEN]), &[], Some(c));
    assert_eq!(next_waiting(&states).last(), Some(&(PushState::Waiting, Some(PushError::UnsafeOrigin))));
    client.stop();
    // CONNECT 后服务器一直不回 ready：时钟每次前进 0.01 秒，约 2000 次读后判定认证失败。
    let (client, _, _, states, _) = run(polling(&[OPEN, "40"]), &["3probe"], Some(creds(&["/t"])));
    assert_eq!(next_waiting(&states).last(), Some(&(PushState::Waiting, Some(PushError::AuthRejected))));
    client.stop();
}

#[test]
fn replaced_session_is_noticed() {
    let mut c = creds(&["/t"]);
    c.alive = Arc::new(|| false);
    let (client, _, _, states, _) = run(polling(&[OPEN]), &["3probe"], Some(c));
    assert_eq!(next_waiting(&states).last(), Some(&(PushState::Waiting, Some(PushError::SessionChanged))));
    client.stop();
}

#[test]
fn backoff_doubles_to_the_cap_with_jitter() {
    let mut b = Backoff::default();
    let waits: Vec<f64> = (0..10).map(|_| b.next(1.0)).collect();
    assert_eq!(waits[..4], [2.0, 4.0, 8.0, 16.0]);
    assert_eq!(waits[9], 300.0);
    b.reset();
    assert_eq!(b.next(0.0), 1.0);
}

#[test]
fn probe_flood_still_times_out() {
    let flood: Vec<&str> = std::iter::repeat_n("6", 3000).collect();
    let (client, _, _, states, _) = run(polling(&[OPEN]), &flood, Some(creds(&["/t"])));
    assert_eq!(next_waiting(&states).last(), Some(&(PushState::Waiting, Some(PushError::Timeout))));
    client.stop();
}

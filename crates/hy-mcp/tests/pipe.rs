//! 真的命名管道：应用监听、转接一侧连上认证、问答、关掉后连不上；密钥不对的连接被拒。
#![cfg(windows)]

use hy_mcp::host::Host;
use hy_mcp::{Record, wire, wire_client};
use serde_json::{Value, json};
use std::sync::Arc;

#[test]
fn the_app_answers_relays_that_know_the_key() {
    let record = Record::new().expect("record");
    let host = Host::default();
    host.start(&record, Arc::new(|m: &Value| Some(json!({"echo": m["id"]}))));
    let mut pipe = (0..50)
        .find_map(|_| {
            std::thread::sleep(std::time::Duration::from_millis(20));
            wire_client::open(&record.pipe).ok()
        })
        .expect("pipe");
    wire::connect_auth(&mut pipe, record.key.as_bytes()).expect("auth");
    wire::send(&mut pipe, &json!({"id": 7})).expect("send");
    assert_eq!(wire::recv(&mut pipe).ok(), Some(json!({"echo": 7})));

    let mut wrong = wire_client::open(&record.pipe).expect("second");
    assert!(wire::connect_auth(&mut wrong, b"not the key").is_err());

    host.stop();
    std::thread::sleep(std::time::Duration::from_millis(100));
    assert!(wire::send(&mut pipe, &json!({"id": 8})).and_then(|()| wire::recv(&mut pipe)).is_err());
    assert!(wire_client::open(&record.pipe).is_err());
}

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

/// 转接程序本身：stdio 一行一条，经管道转给应用；应用没监听时回说明原因的错误，通知不回。
#[test]
fn the_relay_passes_lines_through() {
    use hy_vault::Protector;
    use std::io::{BufRead, BufReader, Write};
    use std::process::{Command, Stdio};
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("relay");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("dir");
    let record = Record::new().expect("record");
    let sealed = hy_vault::Dpapi.protect(&serde_json::to_vec(&record).expect("json")).expect("dpapi");
    std::fs::write(dir.join(hy_mcp::KEY_FILE), sealed).expect("key");

    let mut relay = Command::new(env!("CARGO_BIN_EXE_hongyan-mcp"))
        .env("HONGYAN_DATA_DIR", &dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("relay");
    let mut input = relay.stdin.take().expect("stdin");
    let mut output = BufReader::new(relay.stdout.take().expect("stdout"));
    let mut ask = |line: &str| {
        writeln!(input, "{line}").expect("write");
        let mut reply = String::new();
        output.read_line(&mut reply).expect("read");
        serde_json::from_str::<Value>(&reply).unwrap_or_default()
    };
    let off = ask(r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#);
    assert!(off["error"]["message"].as_str().is_some_and(|m| m.contains("允许本机 AI 工具读取邮箱")), "{off}");

    let host = Host::default();
    host.start(&record, Arc::new(|m: &Value| hy_mcp::handle(m, Vec::new, |_, _| (json!({}), false), "9")));
    std::thread::sleep(std::time::Duration::from_millis(100));
    let init = ask(r#"{"jsonrpc":"2.0","id":2,"method":"initialize","params":{}}"#);
    assert_eq!(init["result"]["serverInfo"]["version"], "9", "{init}");
    let pong = ask(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}
{"jsonrpc":"2.0","id":3,"method":"ping"}"#);
    assert_eq!((pong["id"].clone(), pong["result"].clone()), (json!(3), json!({})), "the notification got no line");
    host.stop();
    drop(input);
    let _ = relay.wait();
    let _ = std::fs::remove_dir_all(&dir);
}

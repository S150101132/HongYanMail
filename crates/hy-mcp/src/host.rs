//! 应用里的监听：MCP 打开时在 mcp.key 的管道上接转接程序，每个连接一个线程；关掉或换密钥时停。

use crate::Record;
use crate::wire;
use serde_json::{Value, json};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

/// 一条 JSON-RPC 消息 → 回复（None 不回）。
pub type Answer = Arc<dyn Fn(&Value) -> Option<Value> + Send + Sync>;

#[derive(Default)]
pub struct Host {
    running: Mutex<Option<(Record, Arc<AtomicBool>)>>,
}

impl std::fmt::Debug for Host {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let on = self.running.lock().unwrap_or_else(PoisonError::into_inner).is_some();
        f.debug_struct("Host").field("listening", &on).finish()
    }
}

impl Host {
    /// 按这份记录监听（同一份已在监听时什么也不做）。
    pub fn start(&self, record: &Record, answer: Answer) {
        let mut running = self.running.lock().unwrap_or_else(PoisonError::into_inner);
        if running.as_ref().is_some_and(|(r, _)| r == record) {
            return;
        }
        if let Some((old, stop)) = running.take() {
            halt(&old, &stop);
        }
        let stop = Arc::new(AtomicBool::new(false));
        *running = Some((record.clone(), stop.clone()));
        let record = record.clone();
        let _ = std::thread::Builder::new().name("hongyan-mcp".into()).spawn(move || listen(&record, &stop, &answer));
    }

    pub fn stop(&self) {
        if let Some((record, stop)) = self.running.lock().unwrap_or_else(PoisonError::into_inner).take() {
            halt(&record, &stop);
        }
    }
}

/// 等着的 accept 不会因为关掉而返回：设好标志后自己连一次把它叫醒。
fn halt(record: &Record, stop: &AtomicBool) {
    stop.store(true, Ordering::SeqCst);
    let _ = crate::wire_client::open(&record.pipe);
}

#[cfg(windows)]
fn listen(record: &Record, stop: &Arc<AtomicBool>, answer: &Answer) {
    let mut failures = 0;
    while !stop.load(Ordering::SeqCst) {
        let Ok(mut conn) = crate::pipe::accept(&record.pipe) else {
            failures += 1;
            if failures > 20 {
                return; // 管道名被占用等：不空转。
            }
            std::thread::sleep(std::time::Duration::from_millis(200));
            continue;
        };
        failures = 0;
        if stop.load(Ordering::SeqCst) {
            return;
        }
        let (key, stop, answer) = (record.key.clone(), stop.clone(), answer.clone());
        let _ = std::thread::Builder::new().name("hongyan-mcp-relay".into()).spawn(move || {
            if wire::accept_auth(&mut conn, key.as_bytes()).is_err() {
                return; // 密钥不对的转接程序。
            }
            while let Ok(message) = wire::recv(&mut conn) {
                if stop.load(Ordering::SeqCst) {
                    return; // 等这条消息时被关掉了。
                }
                let reply = answer(&message).unwrap_or(Value::Null);
                if wire::send(&mut conn, &reply).is_err() {
                    return;
                }
            }
        });
    }
}

#[cfg(not(windows))]
fn listen(_: &Record, _: &Arc<AtomicBool>, _: &Answer) {}

/// 转接程序拿不到回复时给 AI 工具的错误（固定文字）。
pub fn unavailable(message: &Value, why: &str) -> Option<Value> {
    let id = message.get("id")?;
    Some(json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32000, "message": why}}))
}

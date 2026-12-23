//! 收信的节奏和提醒：排队合并、推送与定时、收信后的预取，以及新邮件和后台发信该提醒什么。

use crate::{Job, NoticeTarget, UserEvent, error_payload};
use hy_app::App;
use hy_core::i18n::pick;
use hy_core::say;
use serde_json::{Map, Value, json};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;
use tao::event_loop::EventLoopProxy;

/// 连着来的几条推送并成一次收信。
const PUSH_DEBOUNCE: Duration = Duration::from_millis(250);
/// 推送连着时，定时收信只是保底。
const PUSH_FALLBACK_SECONDS: u64 = 300;
/// 没有推送时的定时收信间隔。
const POLL_SECONDS: u64 = 60;

/// 推送说有变化：稍等一下再收信。在另一个线程上等，不耽误读后面的推送。
pub fn poll_soon(serial: &mpsc::Sender<Job>) {
    static WAITING: AtomicBool = AtomicBool::new(false);
    if WAITING.swap(true, Ordering::SeqCst) {
        return;
    }
    let serial = serial.clone();
    std::thread::spawn(move || {
        std::thread::sleep(PUSH_DEBOUNCE);
        WAITING.store(false, Ordering::SeqCst);
        ask_poll(&serial);
    });
}

/// 定时收信：推送连着时保底（5 分钟），推送断了用短间隔（60 秒）；没登录时不收。
pub fn keep_polling(app: Arc<App>, pushed: Arc<AtomicBool>, serial: mpsc::Sender<Job>) {
    std::thread::spawn(move || {
        const STEP: u64 = 5;
        let mut waited = 0;
        loop {
            std::thread::sleep(Duration::from_secs(STEP));
            waited += STEP;
            let every = if pushed.load(Ordering::SeqCst) { PUSH_FALLBACK_SECONDS } else { POLL_SECONDS };
            if waited >= every {
                waited = 0;
                if app.account().is_ok() {
                    ask_poll(&serial);
                }
            }
        }
    });
}

/// 已经有一次收信在排队：再来的推送、定时、点“立即收信”都并进去，不排成一串。
static POLL_WAITING: AtomicBool = AtomicBool::new(false);

pub fn ask_poll(serial: &mpsc::Sender<Job>) {
    if !POLL_WAITING.swap(true, Ordering::SeqCst) {
        let _ = serial.send(Job::Poll);
    }
}

fn rows(list: &Value) -> &[Value] {
    list.as_array().map(Vec::as_slice).unwrap_or_default()
}

/// 收件箱的未读数。
fn inbox_unread(polled: &Value) -> i64 {
    rows(&polled["folders"])
        .iter()
        .find(|f| f["id"] == polled["inbox"])
        .map_or(0, |f| f["unread"].as_i64().unwrap_or(0))
}

fn subject(row: &Value) -> &str {
    row["subject"].as_str().filter(|s| !s.is_empty()).unwrap_or_else(|| pick("（无主题）", "(No subject)"))
}

/// 新邮件的提醒：（标题，正文，点开的邮件）；没有新邮件时 None。
fn new_mail(polled: &Value) -> Option<(String, String, String)> {
    let fresh = rows(&polled["new"]);
    let first = fresh.first()?;
    let id = first["id"].as_str()?.to_owned();
    if let [one] = fresh {
        let from = one["fromName"].as_str().unwrap_or_default();
        return Some((say!("新邮件 · {from}", "New mail · {from}"), subject(one).to_owned(), id));
    }
    let n = fresh.len();
    let subjects: Vec<&str> = fresh.iter().take(3).map(subject).collect();
    Some((say!("{n} 封新邮件", "{n} new messages"), subjects.join("\n"), id))
}

/// 后台发信的结果值得提醒什么：（标题，正文，点开看哪里：待发送、草稿箱或不用看）。
pub fn sent_notice(results: &[Value]) -> Option<(String, String, NoticeTarget)> {
    let state = |r: &Value| r["state"].as_str().unwrap_or_default().to_owned();
    let title = || pick("邮件未发出", "Message not sent").to_owned();
    if results.iter().any(|r| state(r) == "Unknown") {
        let text = pick(
            "发送结果待确认。点这里到「待发送」查看。",
            "The result of sending is unknown. Click to check it in To send.",
        );
        return Some((title(), text.to_owned(), NoticeTarget::Pending));
    }
    if results.iter().any(|r| !["Accepted", "Cancelled", "Queued"].contains(&state(r).as_str())) {
        let text = pick(
            "有邮件发送失败，草稿已保留在草稿箱。点这里打开。",
            "A message failed to send. It is kept in Drafts; click to open.",
        );
        return Some((title(), text.to_owned(), NoticeTarget::Drafts));
    }
    let done = results.iter().find(|r| state(r) == "Accepted")?;
    Some((pick("邮件已发送", "Message sent").to_owned(), subject(done).to_owned(), NoticeTarget::None))
}

/// 收一次信；成功后补发离线发件箱（原 internal:poll / internal:flush）。断网时 15 秒后重试。收到了是 true。
pub fn poll(app: &Arc<App>, proxy: &EventLoopProxy<UserEvent>, serial: &mpsc::Sender<Job>) -> bool {
    POLL_WAITING.store(false, Ordering::SeqCst);
    let emit = |name: &str, value: &Value| {
        let _ = proxy.send_event(UserEvent::Event(name.into(), value.to_string()));
    };
    match app.call("poll", &Map::new()) {
        Ok(value) => {
            emit("synced", &value);
            let notify = app.prefs().get("notify").and_then(Value::as_bool).unwrap_or(true);
            let _ = proxy.send_event(UserEvent::Mail(inbox_unread(&value), new_mail(&value).filter(|_| notify)));
            // 新邮件和收件箱最上面的几封现在就下载，打开时不用等。
            let ids: Vec<String> = [&value["new"], &json!(rows(&value["rows"]).iter().take(20).collect::<Vec<_>>())]
                .into_iter()
                .flat_map(|list| rows(list).iter().filter_map(|m| m["id"].as_str().map(str::to_owned)))
                .collect();
            let background = app.clone();
            std::thread::spawn(move || background.prefetch(&ids, 20));
            if let Ok(flushed) = app.call("flushOutbox", &Map::new())
                && flushed["results"].as_array().is_some_and(|r| !r.is_empty())
            {
                emit("outboxFlushed", &flushed);
                if let Some((title, text, open)) = sent_notice(rows(&flushed["results"])) {
                    let _ = proxy.send_event(UserEvent::Sent(title, text, open));
                }
            }
        }
        Err(e) => {
            if hy_core::error::NETWORK.contains(&e.code) {
                let serial = serial.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_secs(15));
                    ask_poll(&serial);
                });
            }
            emit("syncError", &error_payload(&e));
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn new_mail_notice_names_one_or_counts_many() {
        let one = json!({"new": [{"id": "1", "fromName": "Li", "subject": ""}], "inbox": "1", "folders": [{"id": "1", "unread": 4}]});
        assert_eq!(new_mail(&one), Some(("新邮件 · Li".into(), "（无主题）".into(), "1".into())));
        assert_eq!(inbox_unread(&one), 4);
        let mail = |n: u32| json!({"id": n.to_string(), "subject": format!("S{n}")});
        let many = json!({"new": [mail(1), mail(2), mail(3), mail(4)]});
        assert_eq!(new_mail(&many), Some(("4 封新邮件".into(), "S1\nS2\nS3".into(), "1".into())));
        assert_eq!(new_mail(&json!({"new": []})), None);
    }

    #[test]
    fn background_sends_report_failures_first() {
        let r = |state: &str| json!({"state": state, "subject": "S"});
        let ok = sent_notice(&[r("Accepted")]).unwrap();
        assert_eq!((ok.0.as_str(), ok.2), ("邮件已发送", NoticeTarget::None));
        let bad = sent_notice(&[r("Accepted"), r("Error")]).unwrap();
        assert_eq!((bad.0.as_str(), bad.2), ("邮件未发出", NoticeTarget::Drafts));
        assert_eq!(sent_notice(&[r("Unknown")]).unwrap().2, NoticeTarget::Pending);
        assert_eq!(sent_notice(&[r("Queued"), r("Cancelled")]), None);
    }
}

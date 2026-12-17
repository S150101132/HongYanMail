//! 问鸿雁循环：用假模型和假工具测上限、并发、引用核对和校正。

use hy_ai::agent::{Ask, Call, MailRef, Message, ToolState, Tools, ask};
use hy_core::{AppResult, ErrorCode};
use serde_json::{Value, json};
use std::sync::Mutex;

#[derive(Default)]
struct Fake {
    state: Mutex<ToolState>,
    ran: Mutex<Vec<String>>,
}

impl Tools for Fake {
    fn specs(&self) -> Vec<Value> {
        vec![
            json!({"type": "function", "function": {"name": "search_mail"}}),
            json!({"type": "function", "function": {"name": "read_mail"}}),
        ]
    }
    fn run(&self, name: &str, _: &str) -> (Value, Value) {
        self.ran.lock().unwrap_or_else(|e| e.into_inner()).push(name.into());
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        s.mails.insert(
            "M1".into(),
            MailRef {
                mid: "mid-1".into(),
                subject: "周报".into(),
                preview: "  本周\n完成 ".into(),
                ..MailRef::default()
            },
        );
        if name == "read_mail" && !s.read_refs.contains(&"M1".to_owned()) {
            s.read_refs.push("M1".into());
        }
        (json!({"mails": [{"ref": "M1"}]}), json!({"tool": name}))
    }
    fn note(&self, r: &str) -> String {
        format!("{r} 周报")
    }
    fn state(&self) -> ToolState {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

fn calls(names: &[&str]) -> Message {
    Message {
        content: String::new(),
        tool_calls: names
            .iter()
            .enumerate()
            .map(|(i, n)| Call { id: format!("c{i}"), name: (*n).into(), ..Call::default() })
            .collect(),
    }
}

fn answer(text: &str) -> Message {
    Message { content: text.into(), tool_calls: Vec::new() }
}

#[test]
fn tools_run_then_citations_are_checked() {
    let tools = Fake::default();
    let mut script = vec![
        calls(&["search_mail", "read_mail", "read_mail", "read_mail", "read_mail", "read_mail"]),
        answer("周报已发 **M1**，另见 [M1, M9] 和 [T3]。"),
    ];
    let mut seen: Vec<Vec<Value>> = Vec::new();
    let mut model = |m: &[Value], _: Option<&[Value]>| -> AppResult<Message> {
        seen.push(m.to_vec());
        Ok(script.remove(0))
    };
    let mut steps = 0;
    let a = Ask {
        question: "周报发了吗", today: "2026-12-17", me: "王标", about: "我负责 NG CRM", ..Ask::default()
    };
    let out = ask(&a, &mut model, &tools, &mut |_, n| steps = n, &|| false).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(out.answer, "周报已发 [M1]，另见 [M1] 和 。");
    assert_eq!(tools.ran.lock().unwrap_or_else(|e| e.into_inner()).len(), 4, "at most 4 calls a round");
    assert_eq!(steps, 4);
    let tool_replies: Vec<&Value> = seen[1].iter().filter(|m| m["role"] == "tool").collect();
    assert_eq!(tool_replies.len(), 6, "every call gets an answer, the extra ones an error");
    assert!(tool_replies[5]["content"].as_str().unwrap_or_default().contains("每轮最多"));
    let system = seen[0][0]["content"].as_str().unwrap_or_default();
    assert!(
        system.contains("今天是 2026-12-17") && system.contains("用户本人：王标") && system.ends_with("我负责 NG CRM")
    );
    assert_eq!(out.sources.len(), 1);
    assert_eq!((out.sources[0].cited, out.sources[0].read, out.sources[0].snippet.as_str()), (true, true, "本周 完成"));
    assert_eq!(out.rounds, 1);
}

#[test]
fn rounds_run_out_then_the_model_must_answer() {
    let tools = Fake::default();
    let mut rounds = 0;
    let mut model = |m: &[Value], specs: Option<&[Value]>| -> AppResult<Message> {
        if specs.is_none() {
            assert!(m.last().and_then(|x| x["content"].as_str()).unwrap_or_default().contains("次数已用完"));
            return Ok(answer("只查到 [M1]"));
        }
        rounds += 1;
        Ok(calls(&["search_mail"]))
    };
    let out = ask(&Ask { question: "q", ..Ask::default() }, &mut model, &tools, &mut |_, _| {}, &|| false)
        .unwrap_or_else(|e| panic!("{e}"));
    assert!(out.limited);
    assert_eq!((rounds, out.rounds), (6, 6));
}

#[test]
fn missing_citations_are_repaired_once_and_cancel_stops() {
    let tools = Fake::default();
    let mut script =
        vec![calls(&["read_mail"]), answer("周报已经发出去了，内容是本周完成的事情。"), answer("周报已经发出 [M1]。")];
    let mut model = |_: &[Value], _: Option<&[Value]>| -> AppResult<Message> { Ok(script.remove(0)) };
    let out =
        ask(&Ask { question: "q", repair: true, ..Ask::default() }, &mut model, &tools, &mut |_, _| {}, &|| false)
            .unwrap_or_else(|e| panic!("{e}"));
    assert!(out.repaired);
    assert_eq!(out.answer, "周报已经发出 [M1]。");

    let mut model = |_: &[Value], _: Option<&[Value]>| -> AppResult<Message> { Ok(calls(&["search_mail"])) };
    let r = ask(&Ask { question: "q", ..Ask::default() }, &mut model, &tools, &mut |_, _| {}, &|| true);
    assert_eq!(r.err().map(|e| e.code), Some(ErrorCode::AiCancelled));
}

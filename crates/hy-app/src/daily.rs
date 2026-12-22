//! 每日一句：写在窗口标题上。取自金山词霸的转发接口（普通 GET，不带用户的任何信息）；
//! 没取到时用自带的句子，由日期决定，一天里不变（和原系统同一天同一句）。

use crate::{App, guard};
use chrono::{Datelike, NaiveDate};
use hy_core::i18n::{self, Lang};
use hy_llm::Http;
use serde_json::{Map, Value, json};
use std::io::Read;
use std::time::{Duration, Instant};

const URL: &str = "https://api.qhsou.com/api/ciba.php";
const TIMEOUT: Duration = Duration::from_secs(20);
/// 没取到时隔多久再试。
const RETRY: Duration = Duration::from_secs(1800);
const MAX_BYTES: u64 = 200_000;
const MAX_CHARS: usize = 200;
/// 自带的句子（英文、制表符、中文），已按原系统的出现顺序排好。
const BUILT_IN: &str = include_str!("daily.txt");

impl App {
    /// 今天的句子；英文界面只写英文。
    pub fn daily_line(&self) -> String {
        let today = chrono::Local::now().date_naive();
        let (en, zh) = self.saved_sentence(today).unwrap_or_else(|| built_in(today));
        if i18n::current() == Lang::En { en } else { format!("{en}　{zh}") }
    }

    /// 该取就去取一次（会等网络，不在窗口线程上调用）；取到新的一句时 true。
    pub fn refresh_daily(&self) -> bool {
        let today = chrono::Local::now().date_naive();
        if self.account().is_err() || self.saved_sentence(today).is_some() {
            return false;
        }
        {
            let mut tried = guard(&self.daily_tried);
            if tried.is_some_and(|t| t.elapsed() < RETRY) {
                return false;
            }
            *tried = Some(Instant::now());
        }
        let headers = [("User-Agent", "Mozilla/5.0 (Windows NT 10.0; Win64; x64) Hongyan")];
        let Ok((200, body)) = hy_llm::UreqHttp::new(TIMEOUT).send("GET", URL, &headers, None) else { return false };
        let mut text = Vec::new();
        if body.take(MAX_BYTES).read_to_end(&mut text).is_err() {
            return false;
        }
        let Some((en, zh)) = parse(&String::from_utf8_lossy(&text), today) else { return false };
        self.account().is_ok_and(|a| {
            a.cache.set("dailySentence", &json!({"en": en, "zh": zh, "date": today.to_string()})).is_ok()
        })
    }

    fn saved_sentence(&self, today: NaiveDate) -> Option<(String, String)> {
        let saved: Map<String, Value> = self.account().ok()?.cache.get("dailySentence")?;
        let text = |k: &str| saved.get(k).and_then(Value::as_str).map(str::to_owned);
        (text("date")? == today.to_string()).then_some((text("en")?, text("zh")?))
    }
}

fn built_in(day: NaiveDate) -> (String, String) {
    let lines: Vec<&str> = BUILT_IN.lines().collect();
    let n = usize::try_from(day.num_days_from_ce()).unwrap_or(0) % lines.len().max(1);
    lines.get(n).and_then(|l| l.split_once('\t')).map(|(en, zh)| (en.to_owned(), zh.to_owned())).unwrap_or_default()
}

/// 接口总是回它自己的今天：比今天早的还不是今天的句子，晚一点没关系（服务器的钟比沙特快）。
fn parse(answer: &str, today: NaiveDate) -> Option<(String, String)> {
    let answer: Value = serde_json::from_str(answer).ok()?;
    let date: NaiveDate = answer["date"].as_str()?.parse().ok()?;
    let (en, zh) = (clean(answer["en"].as_str()?), clean(answer["zh"].as_str()?));
    let fits = |s: &str| (1..=MAX_CHARS).contains(&s.chars().count());
    (date >= today && fits(&en) && fits(&zh)).then_some((en, zh))
}

/// 外来文字放进窗口标题：一行，不留控制字符和改变方向的字符。
fn clean(text: &str) -> String {
    let hidden = |c: char| matches!(c, '\u{ad}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{e000}'..='\u{f8ff}');
    let plain: String = text.chars().filter(|c| !hidden(*c)).map(|c| if c.is_control() { ' ' } else { c }).collect();
    plain.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn built_in_sentences_follow_the_date() {
        assert_eq!(BUILT_IN.lines().filter(|l| l.split('\t').count() == 2).count(), 60);
        let day = |d| built_in(NaiveDate::from_ymd_opt(2026, 12, d).unwrap());
        assert_ne!(day(21), day(22));
        // 原系统同一天的句子。
        assert_eq!(day(22).0, "Have a safe trip back.");
    }

    #[test]
    fn feed_answers_are_checked() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 22).unwrap();
        let answer = |date: &str, en: &str| json!({"date": date, "en": en, "zh": "你\u{202e}好\n吗"}).to_string();
        assert_eq!(parse(&answer("2026-12-23", " Hi  there "), today), Some(("Hi there".into(), "你好 吗".into())));
        assert_eq!(parse(&answer("2026-12-21", "Old"), today), None);
        assert_eq!(parse(&answer("2026-12-22", &"x".repeat(201)), today), None);
        assert_eq!(parse("<html>", today), None);
    }
}

//! 公司周计划（周报）：本周日总结和下周计划由 AI 写，用户改；改过的另一部分和贴进来的计划不被覆盖。

use crate::App;
use hy_ai::week_report::{self, Part};
use hy_core::consent::{Access, EncryptionState};
use hy_core::error::{AppError, AppResult, ErrorCode};
use hy_tasks::report;
use serde_json::{Map, Value, json};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

const WEEKLY_METHODS: [&str; 3] = ["weeklyOpen", "weeklySave", "weeklyGenerate"];
const SKIP_ROLES: [&str; 5] = ["sent", "drafts", "trash", "spam", "virus"];
static WEEKLY: Mutex<()> = Mutex::new(());

/// 周记录和上周留下的本周计划。
type View = (Map<String, Value>, Option<Vec<Value>>);

fn invalid() -> AppError {
    AppError::new(ErrorCode::WeeklyInvalid)
}

fn day(s: &str) -> AppResult<chrono::NaiveDate> {
    chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").map_err(|_| invalid())
}

/// 0 本周、1 上周；"auto"：周一看上周。
fn week_offset(value: Option<&Value>, today: &str) -> AppResult<i64> {
    use chrono::Datelike;
    match value {
        None | Some(Value::Null) => Ok(0),
        Some(Value::String(s)) if s == "auto" => Ok(i64::from(day(today)?.weekday().number_from_monday() == 1)),
        Some(Value::Number(n)) => n.as_i64().filter(|o| *o == 0 || *o == 1).ok_or_else(invalid),
        Some(_) => Err(invalid()),
    }
}

impl App {
    fn weekly_today(&self) -> String {
        crate::guard(&self.tasks).as_ref().map_or_else(hy_tasks::rules::local_today, |c| c.today())
    }

    /// 可编辑的周记录和日期 →（记录，上周留下的本周计划）。
    fn weekly_view(&self, today: &str, offset: Option<&Value>) -> AppResult<View> {
        use chrono::Datelike;
        let account = self.account()?;
        let offset = week_offset(offset, today)?;
        let target = (day(today)? - chrono::Duration::days(7 * offset)).format("%Y-%m-%d").to_string();
        let (start, end, year, week) = report::week_of(&target).ok_or_else(invalid)?;
        let key = report::week_key(year, week);
        let monday = day(&start)?;
        let (previous, following) =
            ((monday - chrono::Duration::days(7)).iso_week(), (monday + chrono::Duration::days(7)).iso_week());
        let prior: Value = account
            .cache
            .get(&format!("weekly:{}", report::week_key(previous.year(), previous.week())))
            .unwrap_or_else(report::empty);
        let plan =
            report::expand_plan(prior.get("plan").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default());
        let mut record = Map::new();
        for (k, v) in [
            ("key", json!(key)),
            ("year", json!(year)),
            ("week", json!(week)),
            ("from", json!(start)),
            ("to", json!(end)),
            ("nextWeek", json!(following.week())),
            ("offset", json!(offset)),
            ("hasCurrentPlan", json!(plan.is_some())),
        ] {
            record.insert(k.into(), v);
        }
        let saved: Value = account.cache.get(&format!("weekly:{key}")).unwrap_or_else(report::empty);
        if let Value::Object(saved) = saved {
            record.extend(saved);
        }
        Ok((record, plan))
    }

    /// 本周的邮件材料：只有本机缓存的主题和本地日期；加密邮件与理解层同样排除。
    fn weekly_mail(&self, start: &str, end: &str) -> AppResult<(Vec<Value>, Vec<Value>)> {
        let account = self.account()?;
        let roles: std::collections::HashMap<String, Option<&'static str>> =
            account.mail.known_folders().into_iter().map(|f| (f.id, f.role.map(|r| r.as_str()))).collect();
        let mut sent: Vec<String> =
            roles.iter().filter(|(_, r)| **r == Some("sent")).map(|(id, _)| id.clone()).collect();
        if sent.is_empty() {
            sent.push("3".into());
        }
        let epoch = |d: chrono::NaiveDate| {
            d.and_hms_opt(0, 0, 0)
                .and_then(|t| t.and_local_timezone(chrono::Local).earliest())
                .map_or(0.0, |t| t.timestamp() as f64)
        };
        let (first, after) = (epoch(day(start)?), epoch(day(end)? + chrono::Duration::days(1)));
        let mut rows = account.cache.matching(|r| r.ts >= first && r.ts < after && r.mailbox.is_none());
        rows.sort_by(|a, b| a.ts.total_cmp(&b.ts).then_with(|| a.id.cmp(&b.id)));
        let memory = self.memory().ok();
        let (mut sent_rows, mut act_rows) = (Vec::new(), Vec::new());
        for row in rows {
            let flag = |k: &str| row.flags.get(k).copied().unwrap_or(false);
            if flag("draft") || flag("scheduleDelivery") {
                continue;
            }
            let is_sent = sent.contains(&row.fid);
            if !is_sent {
                let Some(memory) = &memory else { continue };
                if roles.get(&row.fid).copied().flatten().is_some_and(|r| SKIP_ROLES.contains(&r)) {
                    continue;
                }
                let card = memory.card(&row.id).unwrap_or(Value::Null);
                if card["kind"] != "act" || card["sure"] != true {
                    continue;
                }
            }
            let state = if flag("encrypted") { EncryptionState::Decrypted } else { EncryptionState::None };
            if self.ai_access(&row.id, state, false) == Access::Ok {
                let date = chrono::DateTime::from_timestamp(row.ts as i64, 0)
                    .map(|d| d.with_timezone(&chrono::Local).format("%Y-%m-%d").to_string())
                    .unwrap_or_default();
                let item = json!({"date": date, "subject": row.subject});
                if is_sent { sent_rows.push(item) } else { act_rows.push(item) }
            }
        }
        Ok((sent_rows, act_rows))
    }

    fn weekly_save(&self, params: &Map<String, Value>) -> AppResult<Value> {
        let record = params.get("record").filter(|r| r["key"].is_string()).ok_or_else(invalid)?;
        let offset = record.get("offset").cloned().unwrap_or(json!(0));
        if !(offset == json!(0) || offset == json!(1)) {
            return Err(invalid());
        }
        let _one = WEEKLY.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let (current, _) = self.weekly_view(&self.weekly_today(), Some(&offset))?;
        if record["key"] != current["key"] {
            return Err(AppError::new(ErrorCode::WeeklyWeekChanged));
        }
        let key = current["key"].as_str().unwrap_or_default().to_owned();
        self.account()?.cache.set(&format!("weekly:{key}"), &report::edits(record)?).map_err(|_| crate::stored())?;
        Ok(json!(true))
    }

    /// 写一部分并保存；另一部分和贴进来的计划里用户改过的保留。
    fn weekly_generate(&self, params: &Map<String, Value>) -> AppResult<Value> {
        // 一开始就登记，读材料的时候点“停止”也算数。
        let req: String = params.get("req").and_then(Value::as_str).unwrap_or_default().chars().take(40).collect();
        let stop = Arc::new(AtomicBool::new(false));
        if req.is_empty() {
            return self.weekly_write(params, &stop);
        }
        crate::guard(&self.ai_running).insert(req.clone(), stop.clone());
        let done = self.weekly_write(params, &stop);
        crate::guard(&self.ai_running).remove(&req);
        done
    }

    fn weekly_write(&self, params: &Map<String, Value>, stop: &AtomicBool) -> AppResult<Value> {
        let part = match params.get("part").and_then(Value::as_str) {
            Some("summary") => Part::Summary,
            Some("plan") => Part::Plan,
            _ => return Err(invalid()),
        };
        let account = self.account()?;
        let today = self.weekly_today();
        let (record, plan) = {
            let _one = WEEKLY.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            self.weekly_view(&today, params.get("offset"))?
        };
        let offset = record["offset"].clone();
        let (start, end) = (
            record["from"].as_str().unwrap_or_default().to_owned(),
            record["to"].as_str().unwrap_or_default().to_owned(),
        );
        let opened = crate::guard(&self.tasks).is_some() || self.data_dir.join("tasks").join("tasks.db").is_file();
        let center = if opened { Some(self.tasks()?) } else { None };
        let center = center.filter(|c| c.mode() != "off");
        let tasks: Vec<hy_tasks::rules::Task> =
            center.as_ref().map(|c| c.store.tasks().into_values().collect()).unwrap_or_default();
        let material = if part == Part::Summary {
            let events = match &center {
                Some(c) => c.store.events(None, None)?,
                None => Vec::new(),
            };
            let current = plan.map_or_else(|| record.get("pastedPlan").cloned().unwrap_or(json!("")), |p| json!(p));
            let mut m = Map::new();
            m.insert("currentPlan".into(), current);
            m.insert("today".into(), json!(today));
            if let Value::Object(g) = report::gather(&tasks, &events, &start, &end) {
                m.extend(g);
            }
            let (sent, act) = self.weekly_mail(&start, &end)?;
            m.insert("sent".into(), json!(sent));
            m.insert("act".into(), json!(act));
            Value::Object(m)
        } else {
            let sunday = day(&end)?;
            let show = |n: i64| (sunday + chrono::Duration::days(n)).format("%Y-%m-%d").to_string();
            json!({"from": show(1), "to": show(7), "unfinished": report::unfinished(&tasks), "days": record.get("days").cloned().unwrap_or(json!([]))})
        };
        let about = self
            .profile_items()
            .map(|items| hy_memory::profile::prompt(&items, &self.projects(), false))
            .unwrap_or_default();
        let messages = hy_ai::material::with_profile(week_report::messages(part, &material), &about);
        let name = if part == Part::Summary { "summary" } else { "plan" };
        let mut generated = Err(AppError::new(ErrorCode::AiBadResponse));
        for attempt in 0..2 {
            if stop.load(Ordering::SeqCst) {
                generated = Err(ErrorCode::AiCancelled.into());
                break;
            }
            // 用不了的回答常常只是一次：再问一次。
            let (result, reason) = match self.ai_call(&messages, week_report::TOKENS, true) {
                Ok(content) => (week_report::parse(part, &content), week_report::shape(&content)),
                Err(e) => (Err(e), "call".to_owned()),
            };
            match result {
                Err(e) if e.code == ErrorCode::AiBadResponse => {
                    self.weekly_log(name, attempt, &reason);
                    generated = Err(e);
                }
                other => {
                    generated = other;
                    break;
                }
            }
        }
        if stop.load(Ordering::SeqCst) {
            return Err(ErrorCode::AiCancelled.into());
        }
        let generated = generated?;
        let _one = WEEKLY.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let still = self.account()?;
        if !std::sync::Arc::ptr_eq(&still, &account) {
            return Err(AppError::new(ErrorCode::NotAuthenticated));
        }
        let (mut record, _) = self.weekly_view(&today, Some(&offset))?;
        if let Value::Object(g) = generated {
            record.extend(g);
        }
        let record = Value::Object(record);
        let key = record["key"].as_str().unwrap_or_default().to_owned();
        account.cache.set(&format!("weekly:{key}"), &report::edits(&record)?).map_err(|_| crate::stored())?;
        Ok(record)
    }

    /// 周报失败记在数据目录：哪部分、第几次、回答的形状，从不记文字。
    fn weekly_log(&self, part: &str, attempt: usize, reason: &str) {
        let line = format!("{part} #{}: {reason}", attempt + 1);
        hy_core::diagnostics::append(&self.data_dir.join("weekly-errors.log"), &line);
    }

    pub(crate) fn weekly_action(&self, method: &str, params: &Map<String, Value>) -> AppResult<Option<Value>> {
        if !WEEKLY_METHODS.contains(&method) {
            return Ok(None);
        }
        match method {
            "weeklyOpen" => {
                let _one = WEEKLY.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                self.weekly_view(&self.weekly_today(), params.get("offset")).map(|(r, _)| Value::Object(r))
            }
            "weeklySave" => self.weekly_save(params),
            _ => self.weekly_generate(params),
        }
        .map(Some)
    }
}

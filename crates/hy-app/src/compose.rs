//! 写信、草稿、发送、发件箱、投递状态、召回、定时邮件的分派（原 backend 的同名方法）。

use crate::{Account, App, Args, guard, to_value};
use hy_core::error::{AppError, AppResult, ErrorCode};
use hy_mail::compose::{Sender, schedule_ms};
use hy_mail::manage::Own;
use hy_mail::sending::Sent;
use serde_json::{Map, Value, json};

const COMPOSE_METHODS: [&str; 20] = [
    "compose",
    "precheck",
    "saveDraft",
    "editServerDraft",
    "listDrafts",
    "restoreDraft",
    "deleteDraft",
    "send",
    "unschedule",
    "cancelSend",
    "heldSends",
    "outbox",
    "outboxRemove",
    "dismissReview",
    "flushOutbox",
    "deliveryStatus",
    "recall",
    "scheduled",
    "editScheduled",
    "reschedule",
];

/// 一次发送的结果，和原 `_dispatch` 同形：失败码给 `failureCode`（排队的不算失败），定时的给 `scheduledAt`。
/// 服务器收下时带上发后跟进（`after`）。
fn sent_value(app: &App, sent: Sent) -> AppResult<Value> {
    let after = sent.accepted.as_ref().filter(|_| sent.state == "Accepted").map(|d| app.after_send(d));
    let scheduled = sent.accepted.as_ref().and_then(|d| schedule_ms(d.schedule_at.as_deref()));
    let failure = sent.failure.clone();
    let queued = sent.state == "Queued";
    let mut out = to_value(sent)?;
    out["failure"] = json!(failure);
    out["failureCode"] = if queued { Value::Null } else { json!(failure) };
    out["scheduledAt"] = json!(scheduled);
    if let Some(after) = after {
        out["after"] = after;
    }
    Ok(out)
}

fn held_rows(held: Vec<(String, String, u64)>) -> Vec<Value> {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64());
    #[allow(clippy::cast_precision_loss)]
    held.into_iter()
        .map(|(id, subject, left)| json!({"localId": id, "subject": subject, "until": now + left as f64 / 1000.0}))
        .collect()
}

impl App {
    fn sender<'a>(&self, account: &'a Account, identities: &'a [String], signature: &'a str) -> Sender<'a> {
        let (addresses, domains) = self.own(account);
        let own = Own { addresses: &addresses, internal_domains: &domains };
        Sender { account: &account.username, identities, signature, names: account.contacts.known_names(&own) }
    }

    /// 发件箱：排队的、结果不确定待核对的、上次退出时还在撤销等待中的；等待中的写成原系统的 `{localId, subject, until}`。
    fn outbox_value(view: hy_mail::sending::OutboxView) -> AppResult<Value> {
        let mut out = to_value(&view)?;
        out["held"] = json!(held_rows(view.held));
        Ok(out)
    }

    /// 本机发送前检查（不联网）：过去的日期、称呼不在主送里、正文里的外部地址。
    fn precheck(&self, params: &Map<String, Value>) -> AppResult<Value> {
        let bad = || AppError::new(ErrorCode::AiInvalidInput);
        let text = params.get("text").and_then(Value::as_str).ok_or_else(bad)?;
        let list = |k: &str| match params.get(k) {
            None => Ok(Vec::new()),
            Some(Value::Array(v)) => Ok(v.clone()),
            Some(_) => Err(bad()),
        };
        let cut = |v: Option<&Value>, n: usize| -> String {
            let text = match v {
                Some(Value::String(s)) => s.clone(),
                None | Some(Value::Null) => String::new(),
                Some(other) => other.to_string(),
            };
            text.chars().take(n).collect()
        };
        let to: Vec<(String, String)> = list("to")?
            .iter()
            .take(200)
            .filter_map(Value::as_object)
            .map(|p| (cut(p.get("name"), 100), cut(p.get("email"), 320)))
            .collect();
        let recipients: Vec<String> = list("recipients")?.iter().take(500).map(|r| cut(Some(r), 320)).collect();
        let text: String = text.chars().take(50_000).collect();
        let today = chrono::Local::now().date_naive();
        let issues = hy_ai::precheck::check(&text, &to, &recipients, &self.internal_domains(), today);
        Ok(json!({"issues": to_value(issues)?}))
    }

    /// 写信与发送；不是这类方法时 None。
    pub(crate) fn compose_action(&self, method: &str, params: &Map<String, Value>) -> AppResult<Option<Value>> {
        if !COMPOSE_METHODS.contains(&method) {
            return Ok(None);
        }
        if method == "precheck" {
            return self.precheck(params).map(Some);
        }
        let a = Args(params);
        let account = self.account()?;
        let account = &*account;
        let mail = &account.mail;
        let identities = guard(&account.identity).0.clone();
        let prefs = self.prefs();
        let signature = prefs.get("signature").and_then(Value::as_str).unwrap_or_default().to_owned();
        let value = match method {
            "compose" => {
                let who = self.sender(account, &identities, &signature);
                let mids: Vec<String> = params
                    .get("mids")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect();
                let text = |k: &str| params.get(k).and_then(Value::as_str);
                mail.compose(&who, &a.str_or("mode", "new")?, text("mid"), text("mailbox"), &mids)?
            }
            "saveDraft" => self.save_draft(account, a.object("value")?, a.bool_or("server", false)?, &identities)?,
            "editServerDraft" => {
                let who = self.sender(account, &identities, &signature);
                mail.edit_server_draft(
                    &who,
                    params.get("mid").and_then(Value::as_str).ok_or(ErrorCode::DraftUnavailable)?,
                )?
            }
            "listDrafts" => to_value(account.drafts.summaries())?,
            "restoreDraft" => {
                let who = Sender {
                    account: &account.username,
                    identities: &identities,
                    signature: &signature,
                    ..Sender::default()
                };
                mail.draft_view(&account.drafts.load(a.str("local_id")?)?, &who)
            }
            "deleteDraft" => {
                account.drafts.delete(a.str("local_id")?)?;
                json!(true)
            }
            "send" => {
                let draft = mail.draft_from_value(a.object("value")?, &identities)?;
                let hold = if a.bool_or("hold", false)? {
                    prefs.get("undoSeconds").and_then(Value::as_u64).unwrap_or(0)
                } else {
                    0
                };
                let can_sign = !self.crypto.unlocked_entries(chrono::Utc::now()).is_empty();
                sent_value(self, account.sending.send(draft, hold, can_sign)?)?
            }
            "unschedule" => json!({"draftId": account.sending.unschedule(a.str("mid")?)?}),
            "cancelSend" => {
                let draft = account.sending.cancel(a.str("local_id")?)?;
                let who = Sender {
                    account: &account.username,
                    identities: &identities,
                    signature: &signature,
                    ..Sender::default()
                };
                mail.draft_view(&draft, &who)
            }
            "heldSends" => json!(held_rows(account.sending.view()?.held)),
            "outbox" => Self::outbox_value(account.sending.view()?)?,
            "outboxRemove" => Self::outbox_value(account.sending.remove_queued(a.str("local_id")?)?)?,
            "dismissReview" => Self::outbox_value(account.sending.dismiss_review(a.str("job_id")?)?)?,
            "flushOutbox" => {
                let results =
                    account.sending.flush()?.into_iter().map(|s| sent_value(self, s)).collect::<AppResult<Vec<_>>>()?;
                json!({"results": results, "queued": account.sending.view()?.queued.len()})
            }
            "deliveryStatus" => to_value(account.sending.delivery_status(a.str("mid")?)?)?,
            "recall" => to_value(account.sending.recall(a.str("mid")?)?)?,
            "scheduled" => json!({"rows": account.sending.scheduled()?}),
            "editScheduled" => {
                let mid = a.str("mid")?;
                let (row, document) = Self::load_scheduled(account, mid)?;
                let draft_id = account.sending.unschedule(mid)?;
                let who = self.sender(account, &identities, &signature);
                let mut value = mail.draft_from_document(&who, &document, &draft_id)?;
                value["scheduleAt"] = json!(row.schedule_at);
                (value["encrypt"], value["sign"], value["fromScheduled"]) = (json!(false), json!(false), json!(true));
                value
            }
            "reschedule" => {
                // 先检查新时间和收件人，再取消原来的定时：失败时原定时邮件还在。
                let mid = a.str("mid")?;
                let at = params.get("schedule_at");
                if hy_mail::compose::schedule_iso(at)?.is_none() {
                    return Err(ErrorCode::InvalidSchedule.into());
                }
                let (_, document) = Self::load_scheduled(account, mid)?;
                let who = self.sender(account, &identities, &signature);
                let mut value = mail.draft_from_document(&who, &document, "")?;
                value["scheduleAt"] = at.cloned().unwrap_or(Value::Null);
                (value["encrypt"], value["sign"]) = (json!(false), json!(false));
                let mut draft = mail.draft_from_value(value.as_object().ok_or(ErrorCode::Internal)?, &identities)?;
                draft.check_schedule(chrono::Utc::now())?;
                if draft.to.is_empty() && draft.cc.is_empty() && draft.bcc.is_empty() {
                    return Err(ErrorCode::RecipientRequired.into());
                }
                draft.revision = 0; // 发送时加一：和原系统的第 1 版一样。
                draft.server_draft_id = account.sending.unschedule(mid)?;
                let draft_id = draft.server_draft_id.clone();
                let subject = draft.subject.clone();
                let mut result = sent_value(self, account.sending.send(draft, 0, false)?)?;
                result["draftId"] = json!(draft_id);
                if result["state"] == "Accepted" {
                    let _ = account.cache.purge(&draft_id);
                    let at = result["scheduledAt"].clone();
                    if let Ok(rows) = account.sending.scheduled()
                        && let Some(found) =
                            rows.iter().find(|r| r.id != mid && json!(r.schedule_at) == at && r.subject == subject)
                    {
                        result["newMid"] = json!(found.id);
                    }
                }
                result
            }
            _ => return Ok(None),
        };
        Ok(Some(value))
    }

    /// 还在等待发出的定时邮件和它的内容；加密邮件证书没解锁时读不到。
    fn load_scheduled(
        account: &Account,
        mid: &str,
    ) -> AppResult<(hy_mail::Row, std::sync::Arc<hy_mail::read::Document>)> {
        let mail = &account.mail;
        if mid.is_empty() || mail.locate(mid).1.is_some() || hy_mail::Mail::local_only(mid) {
            return Err(ErrorCode::DraftUnavailable.into());
        }
        let row = match account.cache.summary(mid) {
            Some(row) => Some(row),
            None => account.sending.scheduled()?.into_iter().find(|r| r.id == mid),
        };
        let row = row
            .filter(|r| r.flag("scheduleDelivery") && r.fid == hy_protocol::client::DRAFTS)
            .ok_or(ErrorCode::NotScheduled)?;
        let document = mail.document(mid)?;
        if document.doc.encryption_state == hy_core::consent::EncryptionState::Locked {
            return Err(ErrorCode::CertLocked.into());
        }
        Ok((row, document))
    }

    /// 撤销等待结束（宿主的计时器调用，界面不能直接调）：没被撤销就发出。
    pub fn release_send(&self, local_id: &str, revision: i64) -> AppResult<Value> {
        let mut value = sent_value(self, self.account()?.sending.release(local_id, revision)?)?;
        hy_core::error::with_text(&mut value);
        Ok(value)
    }

    /// 保存本机草稿（加密）。`server`：从服务器草稿箱打开的草稿同时写回服务器；服务器确认后以服务器那份为准，
    /// 本机副本删掉。服务器失败只报告不抛出，写信窗口保留新的版本号。
    fn save_draft(
        &self,
        account: &Account,
        value: &Map<String, Value>,
        server: bool,
        identities: &[String],
    ) -> AppResult<Value> {
        let mut draft = account.mail.draft_from_value(value, identities)?;
        draft.revision += 1;
        account.drafts.save(&draft)?;
        let saved = json!({"localId": draft.local_id, "revision": draft.revision});
        if !server || draft.server_draft_id.is_empty() {
            return Ok(saved);
        }
        let result = if draft.encryption_required || draft.signature_required {
            Err(AppError::new(ErrorCode::DraftEncryptedLocal)) // 绝不以明文写到服务器。
        } else {
            account.submitter.save_server_draft(&draft)
        };
        let mut out = saved;
        match result {
            Ok(new_id) => {
                account.drafts.delete(&draft.local_id)?;
                out["serverDraftId"] = json!(new_id);
                out["local"] = json!(false);
            }
            Err(e) if matches!(e.code, ErrorCode::SessionExpired | ErrorCode::NotAuthenticated) => return Err(e),
            Err(e) => out["serverErrorCode"] = json!(e.code.as_str()),
        }
        Ok(out)
    }
}

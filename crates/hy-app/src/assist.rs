//! 读信时的 AI：总结这封、回复方向。加密邮件只有用户为这封同意、或一次同意全部且没被排除时才发给 AI。
//! AI 线程只读：邮件没下载就报 AI_MAIL_UNAVAILABLE（打开邮件会下载）。

use crate::memory::About;
use crate::{App, Args, stored, to_value};
use hy_core::consent::{Access, EncryptionState, access};
use hy_core::error::{AppResult, ErrorCode};
use hy_mail::attachments::{AI_TOTAL_CHARS, attachment_texts};
use hy_mail::read::Document;
use serde_json::{Map, Value, json};
use std::sync::Arc;

const ASSIST_METHODS: [&str; 3] = ["summarize", "replyIdeas", "draftReply"];
const MAX_FOLDER_DEPTH: usize = hy_mail::manage::MAX_FOLDER_DEPTH;

impl App {
    /// 加密邮件不用问就能给 AI：一次同意了全部，且它的文件夹（含上级）和发件人（地址或 @域名）都没被排除。
    fn encrypted_ok(&self, mid: &str) -> bool {
        let setting = self.ai_encrypted();
        if setting["allow"] != true {
            return false;
        }
        let Ok(account) = self.account() else { return false };
        let row = account.cache.summary(mid);
        let folders = account.mail.known_folders();
        let excluded: Vec<&str> =
            setting["folders"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
        let mut fid = row.as_ref().map(|r| r.fid.clone()).filter(|f| !f.is_empty());
        for _ in 0..=MAX_FOLDER_DEPTH {
            let Some(id) = fid else { break };
            if excluded.contains(&id.as_str()) {
                return false;
            }
            fid = folders.iter().find(|f| f.id == id).and_then(|f| f.parent.clone());
        }
        let sender = row
            .map(|r| {
                if r.from_email.is_empty() {
                    hy_core::address::parse_list(&r.from).into_iter().next().map(|m| m.address).unwrap_or_default()
                } else {
                    r.from_email
                }
            })
            .unwrap_or_default()
            .to_lowercase();
        let senders = setting["senders"].as_array().cloned().unwrap_or_default();
        !senders.iter().filter_map(Value::as_str).any(|s| sender == s || (s.starts_with('@') && sender.ends_with(s)))
    }

    /// 这封邮件的正文能不能现在给 AI。
    pub(crate) fn ai_access(&self, mid: &str, state: EncryptionState, allowed: bool) -> Access {
        access(state, allowed, || self.encrypted_ok(mid))
    }

    /// 给 AI 用的邮件 →（邮件，是否加密）。不下载。
    pub(crate) fn ai_document(&self, mid: &str, allowed: bool) -> AppResult<(Arc<Document>, bool)> {
        let account = self.account()?;
        if !hy_mail::Mail::local_only(mid)
            && account.mail.cached_document(mid).is_none()
            && !account.cache.has_body(mid)
        {
            return Err(ErrorCode::AiMailUnavailable.into());
        }
        let document = account.mail.document(mid)?;
        let state = document.doc.encryption_state;
        match self.ai_access(mid, state, allowed) {
            Access::Ok => Ok((document, state == EncryptionState::Decrypted)),
            Access::Locked => Err(ErrorCode::CertLocked.into()),
            Access::Ask => Err(ErrorCode::AiEncryptedConfirm.into()),
        }
    }

    fn summarize(&self, mid: &str, allowed: bool, refresh: bool) -> AppResult<Value> {
        let account = self.account()?;
        let client = self.ai_client()?; // 没设置：在碰邮件之前就说。
        let (document, encrypted) = self.ai_document(mid, allowed)?;
        let doc = &document.doc;
        let mut saved: Map<String, Value> = account.cache.get("aiSummaries").unwrap_or_default();
        // 一次同意全部的加密邮件，摘要和解密后的正文一样留在本机缓存；临时同意的不留。
        let keep = self.ai_access(mid, doc.encryption_state, false) == Access::Ok;
        let version = hy_ai::summary::SUMMARY_VERSION;
        if keep && !refresh && saved.get(mid).and_then(|s| s["v"].as_u64()) == Some(u64::from(version)) {
            let mut kept = saved[mid].clone();
            kept["cached"] = json!(true);
            return Ok(kept);
        }
        let date = account.cache.summary(mid).map(|r| r.date).unwrap_or_default();
        let (own, _) = self.own(&account);
        let mut identities = vec![account.username.clone()];
        identities.extend(own.into_iter().filter(|a| *a != account.username));
        let name = crate::guard(&account.identity).1.clone();
        let texts = attachment_texts(doc, None, AI_TOTAL_CHARS);
        let texts: Vec<(&str, &str, bool)> =
            texts.iter().map(|t| (t.name.as_str(), t.text.as_str(), t.truncated)).collect();
        let messages = hy_ai::summary::build_messages(doc, &date, &name, &identities, &texts);
        let seen = self.seen(&[doc], &[], "");
        let about = About { projects: true, seen: Some(seen), attach_bodies: true, ..About::default() };
        let messages = self.with_about(messages, &about);
        let content = self.ai_call(&messages, hy_ai::summary::SUMMARY_TOKENS, true)?;
        let mut result = to_value(hy_ai::summary::parse_summary(&content)?)?;
        result["model"] = json!(client.model());
        result["at"] = json!(chrono::Local::now().format("%Y-%m-%d %H:%M").to_string());
        result["encrypted"] = json!(encrypted);
        result["v"] = json!(version);
        if keep {
            saved.remove(mid);
            saved.insert(mid.to_owned(), result.clone());
            let skip = saved.len().saturating_sub(300);
            let trimmed: Map<String, Value> = saved.into_iter().skip(skip).collect();
            account.cache.set("aiSummaries", &trimmed).map_err(|_| stored())?;
        }
        Ok(result)
    }

    fn reply_ideas(&self, mid: &str, allowed: bool) -> AppResult<Value> {
        let account = self.account()?;
        self.ai_client()?;
        let (document, encrypted) = self.ai_document(mid, allowed)?;
        let doc = &document.doc;
        let date = account.cache.summary(mid).map(|r| r.date).unwrap_or_default();
        let seen = self.seen(&[doc], &[], "");
        let about = About { projects: true, seen: Some(seen), attach_bodies: true, ..About::default() };
        let messages = self.with_about(hy_ai::writing::idea_messages(doc, &date), &about);
        let content = self.ai_call(&messages, hy_ai::writing::IDEA_TOKENS, true)?;
        // 方向可以写给邮件里给出的地址（不是发件人，也不是我）。
        let from = doc.headers.get("from").map(|v| v.join(", ")).unwrap_or_default();
        let mut leave_out: Vec<String> = hy_core::address::parse_list(&from).into_iter().map(|m| m.address).collect();
        leave_out.extend(self.own(&account).0);
        let addresses = hy_ai::writing::mail_addresses(doc, &leave_out);
        Ok(json!({"ideas": to_value(hy_ai::writing::parse_ideas(&content, &addresses)?)?, "encrypted": encrypted}))
    }

    /// 用户的显示名（和它的几部分：'Wang Biao (王标)' → 'Wang Biao'、'王标'）和地址：草稿末尾是这些的行是签名。
    pub(crate) fn my_names(&self) -> Vec<String> {
        let Ok(account) = self.account() else { return Vec::new() };
        let name = crate::guard(&account.identity).1.clone();
        let mut out = vec![name.clone()];
        out.extend(name.split(['(', ')', '（', '）']).map(|p| p.trim().to_owned()));
        out.push(account.username.clone());
        out.extend(crate::guard(&account.identity).0.clone());
        out
    }

    /// 按选的方向写回复正文（流式）。收件人、主题、加密都来自普通回复，AI 只写文字。
    fn draft_reply(&self, params: &Map<String, Value>) -> AppResult<Value> {
        let a = Args(params);
        let mid = a.str_or("mid", "")?;
        let account = self.account()?;
        self.ai_client()?;
        let (document, _) = self.ai_document(&mid, a.bool_or("allow_encrypted", false)?)?;
        let doc = &document.doc;
        let date = account.cache.summary(&mid).map(|r| r.date).unwrap_or_default();
        let messages = hy_ai::writing::draft_messages(doc, &a.str_or("idea", "")?, &a.str_or("note", "")?, &date, &[])?;
        let seen = self.seen(&[doc], &[], "");
        let about = About { projects: true, seen: Some(seen), attach_bodies: true, ..About::default() };
        let messages = self.with_about(messages, &about);
        let text = self.ai_stream(&messages, &a.str_or("req", "")?, hy_ai::writing::WRITE_TOKENS)?;
        Ok(json!({"text": hy_ai::writing::tidy_draft(&text, &self.my_names())}))
    }

    pub(crate) fn assist_action(&self, method: &str, params: &Map<String, Value>) -> AppResult<Option<Value>> {
        if !ASSIST_METHODS.contains(&method) {
            return Ok(None);
        }
        if method == "draftReply" {
            return self.draft_reply(params).map(Some);
        }
        let a = Args(params);
        let mid = a.str_or("mid", "")?;
        let allowed = a.bool_or("allow_encrypted", false)?;
        let value = match method {
            "summarize" => self.summarize(&mid, allowed, a.bool_or("refresh", false)?)?,
            "replyIdeas" => self.reply_ideas(&mid, allowed)?,
            _ => return Ok(None),
        };
        Ok(Some(value))
    }
}

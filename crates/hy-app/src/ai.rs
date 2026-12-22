//! AI 服务设置（ai.bin，本机加密）、按月用量、加密邮件给 AI 的设置，以及调用模型的唯一入口。
//! 各服务商的 Key 分开保存：切回原来的服务商，原来的 Key 回来。

use crate::{App, guard, stored};
use hy_core::error::{AppError, AppResult, ErrorCode};
use hy_llm::Http;
use hy_llm::{ChatClient, DEFAULT_BASE_URL, DEFAULT_MODEL, Usage, check_base_url, check_key, check_model};
use serde_json::{Map, Value, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

const AI_METHODS: [&str; 7] =
    ["aiSettings", "setAiSettings", "aiModels", "aiTest", "aiEncrypted", "setAiEncrypted", "cancelAi"];

/// 调用模型需要的、在 App 里保存的状态。
pub(crate) struct AiState {
    pub(crate) http: Arc<dyn Http>,
    /// （服务地址，模型，Key）→ 客户端；设置变了就换。
    client: Option<((String, String, String), Arc<ChatClient>)>,
}

impl AiState {
    pub(crate) fn new(http: Arc<dyn Http>) -> Self {
        Self { http, client: None }
    }
}

fn month() -> String {
    chrono::Local::now().format("%Y-%m").to_string()
}

fn text<'a>(record: &'a Map<String, Value>, key: &str) -> &'a str {
    record.get(key).and_then(Value::as_str).unwrap_or_default()
}

impl App {
    fn ai_path(&self) -> std::path::PathBuf {
        self.data_dir.join("ai.bin")
    }

    /// 设置记录；读不出来当作空的（不会因此在保存时丢掉 Key：保存总是先读）。
    pub(crate) fn ai_record(&self) -> Map<String, Value> {
        let Ok(sealed) = std::fs::read(self.ai_path()) else { return Map::new() };
        self.protector
            .unprotect(&sealed)
            .ok()
            .and_then(|plain| serde_json::from_slice::<Value>(&plain).ok())
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default()
    }

    /// 整个文件替换：读的人看到的要么是旧的要么是新的。
    fn save_ai(&self, record: &Map<String, Value>) -> AppResult<()> {
        let plain = serde_json::to_vec(record).map_err(|_| stored())?;
        let sealed = self.protector.protect(&plain).map_err(|_| stored())?;
        let path = self.ai_path();
        let temporary = path.with_extension(format!("{}.tmp", hy_core::id::random_hex(16)));
        let result = std::fs::write(&temporary, sealed).and_then(|()| std::fs::rename(&temporary, &path));
        let _ = std::fs::remove_file(&temporary);
        result.map_err(|_| stored())
    }

    pub fn ai_settings(&self) -> Value {
        let record = self.ai_record();
        let usage = record.get("usage").filter(|u| u["month"].as_str() == Some(month().as_str()));
        let n = |k: &str| usage.and_then(|u| u[k].as_u64()).unwrap_or(0);
        let has_key = !text(&record, "key").is_empty();
        let or =
            |k: &str, d: &str| if text(&record, k).is_empty() { d.to_owned() } else { text(&record, k).to_owned() };
        json!({"baseUrl": or("baseUrl", DEFAULT_BASE_URL), "model": or("model", DEFAULT_MODEL), "hasKey": has_key,
            "ready": has_key, "demo": false, "usage": {"tokens": n("tokens"), "calls": n("calls")},
            "actions": record.get("actions") != Some(&Value::Bool(false))})
    }

    fn set_ai_settings(&self, params: &Map<String, Value>) -> AppResult<Value> {
        let _one = guard(&self.ai_lock);
        let mut record = self.ai_record();
        if let Some(base) = params.get("base_url").filter(|v| !v.is_null()) {
            let old = if text(&record, "baseUrl").is_empty() { DEFAULT_BASE_URL } else { text(&record, "baseUrl") };
            let old = old.to_owned();
            let new = check_base_url(base.as_str().unwrap_or_default())?;
            if new != old {
                let key = text(&record, "key").to_owned();
                let keys = record.entry("keys").or_insert_with(|| json!({}));
                if !keys.is_object() {
                    *keys = json!({});
                }
                if !key.is_empty() {
                    keys[&old] = json!(key);
                }
                let back = keys.as_object_mut().and_then(|k| k.remove(&new)).unwrap_or(json!(""));
                record.insert("key".into(), back);
            }
            record.insert("baseUrl".into(), json!(new));
        }
        if let Some(model) = params.get("model").filter(|v| !v.is_null()) {
            record.insert("model".into(), json!(check_model(model.as_str().unwrap_or_default())?));
        }
        let key = params.get("key").and_then(Value::as_str).unwrap_or_default();
        if params.get("clear_key").and_then(Value::as_bool).unwrap_or(false) {
            record.insert("key".into(), json!(""));
        } else if !key.is_empty() {
            record.insert("key".into(), json!(check_key(key)?));
        }
        if let Some(actions) = params.get("actions").and_then(Value::as_bool) {
            record.insert("actions".into(), json!(actions));
        }
        self.save_ai(&record)?;
        Ok(self.ai_settings())
    }

    /// 当前设置的客户端；没有 Key 时 AI_NOT_CONFIGURED（在碰邮件之前就说）。
    pub(crate) fn ai_client(&self) -> AppResult<Arc<ChatClient>> {
        let record = self.ai_record();
        if text(&record, "key").is_empty() {
            return Err(ErrorCode::AiNotConfigured.into());
        }
        let or =
            |k: &str, d: &str| if text(&record, k).is_empty() { d.to_owned() } else { text(&record, k).to_owned() };
        let key = (or("baseUrl", DEFAULT_BASE_URL), or("model", DEFAULT_MODEL), text(&record, "key").to_owned());
        let mut state = guard(&self.ai);
        if let Some((k, client)) = &state.client
            && *k == key
        {
            return Ok(client.clone());
        }
        let client = Arc::new(ChatClient::new(&key.0, &key.1, &key.2, state.http.clone())?);
        state.client = Some((key, client.clone()));
        Ok(client)
    }

    /// 按月计用量（只有次数和 token 数，从不记内容）。数据目录写不进去也不挡住结果。
    pub(crate) fn count_ai(&self, tokens: u64, usage: Option<&Usage>) {
        if let Some(u) = usage {
            self.bump_feedback(&[("promptTokens", u.prompt_tokens as i64), ("cachedTokens", u.cached_tokens as i64)]);
        }
        let _one = guard(&self.ai_lock);
        let mut record = self.ai_record();
        let month = month();
        let mut usage = record
            .get("usage")
            .filter(|u| u["month"].as_str() == Some(month.as_str()))
            .cloned()
            .unwrap_or_else(|| json!({"month": month}));
        usage["tokens"] = json!(usage["tokens"].as_u64().unwrap_or(0) + tokens);
        usage["calls"] = json!(usage["calls"].as_u64().unwrap_or(0) + 1);
        record.insert("usage".into(), usage);
        let _ = self.save_ai(&record);
    }

    /// 一次对话调用（计入用量）。
    pub(crate) fn ai_call(&self, messages: &[Value], max_tokens: u32, json_mode: bool) -> AppResult<String> {
        self.ai_call_at(messages, max_tokens, json_mode, 0.3)
    }

    /// 同上，指定 temperature（0：同样的输入答案不变）。
    pub(crate) fn ai_call_at(
        &self,
        messages: &[Value],
        max_tokens: u32,
        json_mode: bool,
        temperature: f64,
    ) -> AppResult<String> {
        let client = self.ai_client()?;
        let result = client.chat(messages, max_tokens, json_mode, temperature);
        let usage = result.as_ref().ok().map(|(_, u): &(String, Usage)| u);
        self.count_ai(usage.map_or(0, |u| u.total_tokens), usage);
        result.map(|(text, _)| text)
    }

    /// 流式调用：文字按段以 aiStream 事件 {req, delta} 发给页面（最多每 30 毫秒一次）；cancelAi 停下这一个。返回整段文字。
    pub(crate) fn ai_stream(&self, messages: &[Value], req: &str, max_tokens: u32) -> AppResult<String> {
        let client = self.ai_client()?;
        let req: String = req.chars().take(40).collect();
        let stop = Arc::new(AtomicBool::new(false));
        guard(&self.ai_running).insert(req.clone(), stop.clone());
        let mut buffer = String::new();
        let mut last = std::time::Instant::now();
        let flush = |buffer: &mut String| {
            if !buffer.is_empty() {
                self.emit("aiStream", json!({"req": req, "delta": std::mem::take(buffer)}));
            }
        };
        let cancelled = || stop.load(Ordering::SeqCst);
        let result = {
            let mut on_delta = |piece: &str| {
                buffer.push_str(piece);
                if last.elapsed() >= std::time::Duration::from_millis(30) {
                    flush(&mut buffer);
                    last = std::time::Instant::now();
                }
            };
            client.stream(messages, &mut on_delta, &cancelled, max_tokens)
        };
        guard(&self.ai_running).remove(&req);
        flush(&mut buffer);
        self.count_ai(result.as_ref().map_or(0, |(_, t)| *t), None);
        result.map(|(text, _)| text)
    }

    /// 加密邮件给 AI：一次设置代替每封都问；排除的文件夹和发件人仍每次问。
    pub(crate) fn ai_encrypted(&self) -> Value {
        let value: Value = self.account().ok().and_then(|a| a.cache.get("aiEncrypted")).unwrap_or(Value::Null);
        let list = |k: &str| value.get(k).and_then(Value::as_array).cloned().unwrap_or_default();
        json!({"allow": value.get("allow").and_then(Value::as_bool).unwrap_or(false), "folders": list("folders"), "senders": list("senders")})
    }

    fn set_ai_encrypted(&self, params: &Map<String, Value>) -> AppResult<Value> {
        let account = self.account()?;
        let invalid = || AppError::new(ErrorCode::UnderstandInvalid);
        let mut setting = self.ai_encrypted();
        if let Some(allow) = params.get("allow").filter(|v| !v.is_null()) {
            setting["allow"] = json!(allow.as_bool().unwrap_or(false));
        }
        if let Some(folders) = params.get("folders").filter(|v| !v.is_null()) {
            let list = folders.as_array().filter(|l| l.len() <= 100).ok_or_else(invalid)?;
            let mut out: Vec<String> = Vec::new();
            for f in list {
                let f = f.as_str().filter(|f| !f.is_empty() && f.chars().count() <= 200).ok_or_else(invalid)?;
                if !out.iter().any(|o| o == f) {
                    out.push(f.to_owned());
                }
            }
            setting["folders"] = json!(out);
        }
        if let Some(senders) = params.get("senders").filter(|v| !v.is_null()) {
            let list = senders.as_array().filter(|l| l.len() <= 200).ok_or_else(invalid)?;
            let mut out: Vec<String> = Vec::new();
            for s in list {
                let s = s.as_str().ok_or_else(invalid)?.trim().to_lowercase();
                if s.is_empty() {
                    continue;
                }
                // 「名字@域名」或「@域名」（整个域名的人）。
                let ok = s.chars().count() <= 200
                    && !s.chars().any(char::is_whitespace)
                    && s.split_once('@').is_some_and(|(_, domain)| !domain.is_empty() && !domain.contains('@'));
                if !ok {
                    return Err(invalid());
                }
                if !out.contains(&s) {
                    out.push(s);
                }
            }
            setting["senders"] = json!(out);
        }
        account.cache.set("aiEncrypted", &setting).map_err(|_| stored())?;
        Ok(setting)
    }

    pub(crate) fn ai_action(&self, method: &str, params: &Map<String, Value>) -> AppResult<Option<Value>> {
        if !AI_METHODS.contains(&method) {
            return Ok(None);
        }
        let value = match method {
            "aiSettings" => self.ai_settings(),
            "setAiSettings" => self.set_ai_settings(params)?,
            "aiModels" => json!(self.ai_client()?.models()?),
            "aiTest" => {
                self.ai_call(&[json!({"role": "user", "content": "只回复一个字：好"})], 5, false)?;
                self.ai_settings()
            }
            "aiEncrypted" => self.ai_encrypted(),
            "setAiEncrypted" => self.set_ai_encrypted(params)?,
            "cancelAi" => {
                // 给了编号的只停那几个；没给的全停。
                let only = params.get("reqs").and_then(Value::as_array);
                for (req, stop) in guard(&self.ai_running).iter() {
                    if only.is_none_or(|l| l.iter().any(|r| r.as_str() == Some(req))) {
                        stop.store(true, Ordering::SeqCst);
                    }
                }
                json!(true)
            }
            _ => return Ok(None),
        };
        Ok(Some(value))
    }
}

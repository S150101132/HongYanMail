//! 本机只读 MCP 的应用一侧（原系统 backend.mcp_*）：开关（mcp.key）、给转接程序的回复、这次运行的使用次数。
//! 监听由宿主按 mcp_record() 开关（hy_mcp::host::Host）。

use crate::{App, AppResult, stored};
use hy_ai::agent::Tools;
use hy_ai::tools::{AssistantTools, Conversation, Features};
use hy_core::error::{AppError, ErrorCode};
use hy_mcp::{KEY_FILE, Record};
use serde_json::{Map, Value, json};
use std::sync::{Arc, Mutex, PoisonError};

/// 工具的编号（M3 这样）在同一账号的多次调用之间保留；换账号重来。
#[derive(Debug, Default)]
pub(crate) struct McpState {
    conversation: Mutex<Option<(String, Arc<Conversation>)>>,
    used: Mutex<(u64, String)>,
}

impl App {
    fn mcp_path(&self) -> std::path::PathBuf {
        self.data_dir.join(KEY_FILE)
    }

    /// 打开时的管道名和密钥，否则 None（宿主只在有时监听）。试隐藏时也是 None。
    pub fn mcp_record(&self) -> Option<Record> {
        if self.usage.is_hidden("ask.mcp") {
            return None;
        }
        let sealed = std::fs::read(self.mcp_path()).ok()?;
        serde_json::from_slice(&self.protector.unprotect(&sealed).ok()?).ok()
    }

    /// 开关、把转接程序加进 Claude Code 的命令、这次运行的使用次数。
    fn mcp_status(&self) -> Value {
        let (calls, last) = self.mcp.used.lock().unwrap_or_else(PoisonError::into_inner).clone();
        let relay = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.join("hongyan-mcp.exe")));
        let data = std::fs::canonicalize(&self.data_dir).unwrap_or_else(|_| self.data_dir.clone());
        let data = data.display().to_string();
        let command = match relay.filter(|r| r.is_file()) {
            Some(r) => format!(
                "claude mcp add hongyan-rs --scope user -e HONGYAN_DATA_DIR=\"{}\" -- \"{}\"",
                data.trim_start_matches(r"\\?\"),
                r.display()
            ),
            None => String::new(),
        };
        json!({"enabled": self.mcp_record().is_some(), "command": command, "calls": calls, "last": last})
    }

    fn set_mcp(&self, params: &Map<String, Value>) -> AppResult<Value> {
        let Some(enabled) = params.get("enabled").and_then(Value::as_bool) else {
            return Err(AppError::new(ErrorCode::AiInvalidInput));
        };
        if enabled && self.mcp_record().is_none() {
            let record = Record::new().ok_or_else(|| AppError::new(ErrorCode::Internal))?;
            let plain = serde_json::to_vec(&record).map_err(|_| AppError::new(ErrorCode::Internal))?;
            let sealed = self.protector.protect(&plain).map_err(|_| stored())?;
            std::fs::write(self.mcp_path(), sealed).map_err(|_| stored())?;
        } else if !enabled {
            let _ = std::fs::remove_file(self.mcp_path());
            *self.mcp.conversation.lock().unwrap_or_else(PoisonError::into_inner) = None;
        }
        Ok(self.mcp_status())
    }

    /// 转接程序来的一条 MCP 消息 → 回复（None 不回）。
    pub fn mcp_answer(&self, message: &Value) -> Option<Value> {
        let specs = || hy_mcp::tool_specs(&hy_ai::tools::mcp_specs());
        hy_mcp::handle(message, specs, |name, arguments| self.mcp_call(name, arguments), env!("CARGO_PKG_VERSION"))
    }

    fn mcp_call(&self, name: &str, arguments: &Value) -> (Value, bool) {
        let account = match self.account() {
            Ok(a) if self.mcp_record().is_some() => a,
            Ok(_) => return (json!({"code": "MCP_OFF"}), true),
            Err(_) => return (json!({"code": "NOT_AUTHENTICATED"}), true),
        };
        if !hy_ai::tools::mcp_specs().iter().any(|s| s["function"]["name"] == name) {
            return (json!({"error": "没有这个工具"}), true); // 起草、计划和邮件操作只在应用里。
        }
        let conversation = {
            let mut held = self.mcp.conversation.lock().unwrap_or_else(PoisonError::into_inner);
            match held.as_ref() {
                Some((user, c)) if *user == account.username => c.clone(),
                _ => {
                    let c = Arc::new(Conversation::default());
                    *held = Some((account.username.clone(), c.clone()));
                    c
                }
            }
        };
        let Ok(source) = self.ask_source() else { return (json!({"code": "NOT_AUTHENTICATED"}), true) };
        let features = Features { tasks: true, archive: account.archive.on(), ..Features::default() };
        let tools = AssistantTools::new(&source, features, &conversation);
        tools.begin(&[], "", features);
        let (result, _) = tools.run(name, &arguments.to_string());
        if let Some(e) = tools.failure() {
            return (json!({"code": e.code.as_str()}), true);
        }
        let mut used = self.mcp.used.lock().unwrap_or_else(PoisonError::into_inner);
        *used = (used.0 + 1, chrono::Local::now().format("%Y-%m-%d %H:%M").to_string());
        let failed = result.get("error").is_some();
        (result, failed)
    }

    pub(crate) fn mcp_action(&self, method: &str, params: &Map<String, Value>) -> AppResult<Option<Value>> {
        Ok(Some(match method {
            "mcpStatus" => self.mcp_status(),
            "setMcp" => self.set_mcp(params)?,
            _ => return Ok(None),
        }))
    }
}

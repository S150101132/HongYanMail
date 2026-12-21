//! 界面语言的设置（ADR-0006）：存在数据目录的 `language` 文件里（登录前也要用，所以不放在账号的偏好里）。
//! 没设过时按 Windows 界面语言。切换立即作用于 `hy_core::i18n`，界面重新载入后换过来。

use crate::{App, AppResult, invalid, stored};
use hy_core::i18n::{self, Lang};
use serde_json::{Map, Value, json};

const FILE: &str = "language";

impl App {
    /// 启动时调用一次：设过的语言，否则 `system`（Windows 界面语言）。
    pub fn start_language(&self, system: Lang) {
        let saved = std::fs::read_to_string(self.data_dir.join(FILE)).ok();
        i18n::set(saved.and_then(|s| Lang::parse(s.trim())).unwrap_or(system));
    }

    pub(crate) fn lang_action(&self, method: &str, params: &Map<String, Value>) -> AppResult<Option<Value>> {
        if method != "setLanguage" {
            return Ok(None);
        }
        let lang = params.get("language").and_then(Value::as_str).and_then(Lang::parse).ok_or_else(invalid)?;
        std::fs::write(self.data_dir.join(FILE), lang.code()).map_err(|_| stored())?;
        i18n::set(lang);
        Ok(Some(json!({"language": lang.code()})))
    }
}

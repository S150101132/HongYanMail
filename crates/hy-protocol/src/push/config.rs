//! 推送设置：webmail 页面 X.U 配置里的推送开关、主机和订阅主题。
//!
//! webmail 脚本以 `emit('auth', {clientId, sid, username})` 认证，等服务器的 `ready`，
//! 再对每个主题 `emit('subscribe', {topic})`，收到 `emit('message', {topic, payload})`。

use regex::Regex;
use serde_json::{Value, json};
use std::sync::{Arc, LazyLock};

const CONFIG_KEYS: [&str; 8] = [
    "enablePushNotify",
    "onlineHost",
    "onlineTryCount",
    "orgid",
    "dnemail",
    "onlineInMailPath",
    "onlineModMailPath",
    "onlineDelMailPath",
];
const TOPIC_KEYS: [&str; 3] = ["onlineInMailPath", "onlineModMailPath", "onlineDelMailPath"];

/// 页面里挑出的推送设置（其余内容一律不留）。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PushConfig(serde_json::Map<String, Value>);

static ESCAPE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\\(.)").unwrap_or_else(|e| panic!("{e}")));
static PATTERNS: LazyLock<Vec<(&'static str, Regex)>> = LazyLock::new(|| {
    CONFIG_KEYS
        .iter()
        .map(|k| {
            let p = format!(
                r#"["']?{}["']?\s*[:=]\s*("(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|true|false|-?\d+)"#,
                regex::escape(k)
            );
            (*k, Regex::new(&p).unwrap_or_else(|e| panic!("{e}")))
        })
        .collect()
});

impl PushConfig {
    pub fn parse(page: &str) -> Self {
        let mut map = serde_json::Map::new();
        for (key, pattern) in PATTERNS.iter() {
            let Some(raw) = pattern.captures(page).and_then(|c| c.get(1)).map(|m| m.as_str()) else { continue };
            let value = match raw {
                "true" => Value::Bool(true),
                "false" => Value::Bool(false),
                quoted if quoted.starts_with(['"', '\'']) => {
                    Value::String(ESCAPE.replace_all(&quoted[1..quoted.len() - 1], "$1").into_owned())
                }
                number => number.parse::<i64>().map_or(Value::Null, Value::from),
            };
            map.insert((*key).to_owned(), value);
        }
        Self(map)
    }

    pub fn enabled(&self) -> bool {
        self.0.get("enablePushNotify") == Some(&Value::Bool(true))
    }

    pub fn online_host(&self) -> Option<&str> {
        self.0.get("onlineHost").and_then(Value::as_str).filter(|s| !s.is_empty())
    }

    pub fn username(&self) -> String {
        self.0.get("dnemail").and_then(Value::as_str).unwrap_or("").to_owned()
    }

    /// 订阅主题：路径里的 `$org_id$`/`$uid$` 替换为机构和用户；缺值的主题跳过。
    pub fn topics(&self) -> Vec<String> {
        let text = |k: &str| match self.0.get(k) {
            Some(Value::String(s)) => s.clone(),
            Some(Value::Null) | None => String::new(),
            Some(v) => v.to_string(),
        };
        let (org, uid) = (text("orgid"), text("dnemail"));
        TOPIC_KEYS
            .iter()
            .filter_map(|k| self.0.get(*k)?.as_str().filter(|p| !p.is_empty()))
            .filter(|p| !(p.contains("$org_id$") && org.is_empty()) && !(p.contains("$uid$") && uid.is_empty()))
            .map(|p| p.replace("$org_id$", &org).replace("$uid$", &uid))
            .collect()
    }
}

/// 建立一条推送连接所需的一切。`alive()` 在这次登录被替换后变为 false。
#[derive(Clone)]
pub struct Credentials {
    /// `https://host[:port]`，与邮件服务器同源。
    pub origin: String,
    pub cookie: String,
    pub sid: String,
    pub username: String,
    pub topics: Vec<String>,
    pub alive: Arc<dyn Fn() -> bool + Send + Sync>,
}

impl std::fmt::Debug for Credentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // 不输出 sid 和 Cookie。
        f.debug_struct("Credentials").field("origin", &self.origin).field("topics", &self.topics.len()).finish()
    }
}

impl crate::client::Coremail {
    /// 推送所需的一切；推送关闭、未登录或推送主机不同源时为 `None`（上层继续定时收信）。
    pub fn push_credentials(&self) -> hy_core::AppResult<Option<Credentials>> {
        let session = self.session();
        if session.sid().is_none() {
            return Ok(None);
        }
        let config = PushConfig::parse(&session.landing_page()?);
        if !config.enabled() || config.online_host().is_some_and(|h| !session.same_origin(h)) {
            return Ok(None);
        }
        let Some((sid, cookie)) = session.push_cookie() else { return Ok(None) };
        Ok(Some(Credentials {
            origin: session.origin(),
            cookie,
            username: config.username(),
            topics: config.topics(),
            alive: session.still_signed_in_as(sid.clone()),
            sid,
        }))
    }
}

impl Credentials {
    pub fn auth_payload(&self) -> Value {
        json!({"clientId": format!("webmail:{}", self.sid), "sid": self.sid, "username": self.username})
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_is_picked_out_of_the_page() {
        let page = r#"X.U = {enablePushNotify: true, "onlineHost": "https://mail.example.com", orgid:'a',
            dnemail: "u@example.com", onlineInMailPath: "/org/$org_id$/user/$uid$/in_mail",
            onlineModMailPath: '/user/$uid$/mod_mail', onlineDelMailPath: "/x/$missing$", onlineTryCount: -3,
            secret: "never kept"}"#;
        let c = PushConfig::parse(page);
        assert!(c.enabled());
        assert_eq!(c.online_host(), Some("https://mail.example.com"));
        assert_eq!(c.topics(), ["/org/a/user/u@example.com/in_mail", "/user/u@example.com/mod_mail", "/x/$missing$"]);
        assert_eq!(c.0.get("onlineTryCount"), Some(&Value::from(-3)));
        assert!(!c.0.contains_key("secret"));
        let no_org = PushConfig::parse(r#"onlineInMailPath:"/org/$org_id$/in", dnemail:"u""#);
        assert!(no_org.topics().is_empty() && !no_org.enabled());
        assert_eq!(PushConfig::parse(r#"dnemail: "a\"b""#).username(), "a\"b");
    }
}

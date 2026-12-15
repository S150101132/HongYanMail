//! 读登录页：找出登录表单、页面里的字面跳转和会话 id。只做文本扫描，从不执行 JavaScript。

use regex::Regex;
use std::sync::LazyLock;

/// 扫描结果。
#[derive(Debug, Default)]
pub struct Page {
    /// `class` 含 `j-login-form` 的表单的 action；没有这个表单时为 `None`。
    pub action: Option<String>,
    /// 表单内隐藏字段（按出现顺序，同名后者覆盖前者）。
    pub fields: Vec<(String, String)>,
    pub has_password: bool,
    pub fake_password: bool,
    pub scripts: Vec<String>,
}

static TAG: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?s)<!--.*?-->|<(/?)([A-Za-z][A-Za-z0-9-]*)((?:[^>'\x22]|'[^']*'|\x22[^\x22]*\x22)*)>")
        .expect("static regex")
});
static ATTR: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"([^\s=/>"']+)(?:\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s>]+)))?"#).expect("static regex")
});
static SCRIPT_END: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)</script\s*>").expect("static regex"));

/// 宽松地扫描 HTML（与浏览器/HTMLParser 对登录页的解读一致即可）。
pub fn scan(html: &str) -> Page {
    let mut page = Page::default();
    let mut active = false;
    let mut pos = 0;
    while let Some(caps) = TAG.captures_at(html, pos) {
        let Some(whole) = caps.get(0) else { break };
        pos = whole.end();
        let Some(name) = caps.get(2) else { continue }; // comment
        let name = name.as_str().to_ascii_lowercase();
        let closing = caps.get(1).is_some_and(|m| !m.as_str().is_empty());
        if closing {
            if name == "form" {
                active = false;
            }
            continue;
        }
        let attrs = parse_attrs(caps.get(3).map_or("", |m| m.as_str()));
        let attr = |k: &str| attrs.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
        match name.as_str() {
            "script" => {
                let end = SCRIPT_END.find_at(html, pos);
                let stop = end.map_or(html.len(), |m| m.start());
                page.scripts.push(html[pos..stop].to_owned());
                pos = end.map_or(html.len(), |m| m.end());
            }
            "form" if attr("class").is_some_and(|c| c.split_whitespace().any(|c| c == "j-login-form")) => {
                page.action = Some(attr("action").unwrap_or("").to_owned());
                active = true;
            }
            "input" if active => {
                if attr("type").is_some_and(|t| t.eq_ignore_ascii_case("hidden"))
                    && let Some(n) = attr("name").filter(|n| !n.is_empty())
                {
                    let value = attr("value").unwrap_or("").to_owned();
                    match page.fields.iter_mut().find(|(k, _)| k == n) {
                        Some(slot) => slot.1 = value,
                        None => page.fields.push((n.to_owned(), value)),
                    }
                }
                if attr("name") == Some("password") {
                    page.has_password = true;
                }
                if attr("id") == Some("fakePassword") {
                    page.fake_password = true;
                }
            }
            _ => {}
        }
    }
    page
}

fn parse_attrs(text: &str) -> Vec<(String, String)> {
    ATTR.captures_iter(text)
        .filter_map(|c| {
            let name = c.get(1)?.as_str().to_ascii_lowercase();
            let raw = c.get(2).or_else(|| c.get(3)).or_else(|| c.get(4)).map_or("", |m| m.as_str());
            Some((name, unescape_html(raw)))
        })
        .collect()
}

/// HTML 实体解码（属性值用到的那部分）。
pub fn unescape_html(s: &str) -> String {
    if !s.contains('&') {
        return s.to_owned();
    }
    static ENTITY: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"&(?:#[xX]([0-9a-fA-F]{1,6})|#([0-9]{1,7})|(amp|lt|gt|quot|apos|nbsp));?").expect("static regex")
    });
    ENTITY
        .replace_all(s, |c: &regex::Captures<'_>| {
            let code = if let Some(h) = c.get(1) {
                u32::from_str_radix(h.as_str(), 16).ok()
            } else if let Some(d) = c.get(2) {
                d.as_str().parse().ok()
            } else {
                Some(match c.get(3).map_or("", |m| m.as_str()) {
                    "amp" => '&' as u32,
                    "lt" => '<' as u32,
                    "gt" => '>' as u32,
                    "quot" => '"' as u32,
                    "apos" => '\'' as u32,
                    _ => 0xA0,
                })
            };
            code.and_then(char::from_u32).map_or_else(|| "\u{FFFD}".to_owned(), String::from)
        })
        .into_owned()
}

/// 登录表单：页面本身的，或公开页面把模板放在 JavaScript 字符串里时从字符串中解出来的
/// （只解字符串转义，不求值表达式）。
pub fn login_form(html: &str) -> Option<Page> {
    let page = scan(html);
    if page.action.is_some() {
        return Some(page);
    }
    static STRING: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"'((?:\\.|[^'\\])*)'|"((?:\\.|[^"\\])*)""#).expect("static regex"));
    for script in &page.scripts {
        for c in STRING.captures_iter(script) {
            let value = c.get(1).or_else(|| c.get(2)).map_or("", |m| m.as_str());
            if !value.contains("j-login-form") {
                continue;
            }
            let candidate = scan(&unescape_js(value));
            if candidate.action.is_some() {
                return Some(candidate);
            }
        }
    }
    None
}

fn unescape_js(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match it.next() {
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('t') => out.push('\t'),
            Some('u') => {
                let hex: String = it.clone().take(4).collect();
                match (hex.len() == 4).then(|| u32::from_str_radix(&hex, 16).ok()).flatten().and_then(char::from_u32) {
                    Some(ch) => {
                        out.push(ch);
                        for _ in 0..4 {
                            it.next();
                        }
                    }
                    None => out.push('u'),
                }
            }
            Some(other) => out.push(other),
            None => {}
        }
    }
    out
}

/// 脚本里形如 `location.replace('…')` / `location.assign("…")` 的字面目标（不含引号、反斜杠、空白和尖括号）。
pub fn literal_redirects(page: &Page) -> Vec<String> {
    static LOC: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?:window\.)?location\.(?:assign|replace)\s*\(\s*(?:'([^'"\\\s<>]+)'|"([^'"\\\s<>]+)")\s*\)"#)
            .expect("static regex")
    });
    page.scripts
        .iter()
        .flat_map(|s| LOC.captures_iter(s).filter_map(|c| c.get(1).or_else(|| c.get(2)).map(|m| m.as_str().to_owned())))
        .collect()
}

/// 页面是否带有 Coremail 失败代码（`FA_…`）。
pub fn has_failure_code(html: &str) -> bool {
    static FA: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\bFA_[A-Z0-9_]{3,80}\b").expect("static regex"));
    FA.is_match(html)
}

/// 页面脚本中的 `X.s = '…'` 或 `X = {… s: '…' …}`。
pub fn embedded_sid(html: &str) -> Option<String> {
    static XS: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"\bX\.s\s*=\s*(?:'([^'"\s<>]+)'|"([^'"\s<>]+)")"#).expect("static regex"));
    static XOBJ: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"\bX\s*=\s*\{[^{}]*?\bs\s*:\s*(?:'([^'"\s<>]+)'|"([^'"\s<>]+)")"#).expect("static regex")
    });
    [&*XS, &*XOBJ]
        .iter()
        .find_map(|re| re.captures(html).and_then(|c| c.get(1).or_else(|| c.get(2)).map(|m| m.as_str().to_owned())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixture_form() {
        let html = include_str!("../tests/fixtures/public-login-form.html");
        let page = login_form(html).unwrap_or_default();
        assert_eq!(page.action.as_deref(), Some("index.jsp"));
        assert!(page.has_password && !page.fake_password);
        let names: Vec<&str> = page.fields.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(names, ["locale", "signature", "authorizeDevice", "device"]);
        assert_eq!(page.fields[3].1, r#"{"deviceType":"Webmail"}"#);
    }

    #[test]
    fn form_inside_a_script_string() {
        let html = r#"<script>var t = '<form class=\"j-login-form x\" action=\"index.jsp\"><input type=\"hidden\" name=\"locale\" value=\"zh_CN\"><input name=\"password\"></form>';</script>"#;
        let page = login_form(html).unwrap_or_default();
        assert_eq!(page.action.as_deref(), Some("index.jsp"));
        assert_eq!(page.fields, [("locale".to_owned(), "zh_CN".to_owned())]);
        assert!(login_form("<html>nothing</html>").is_none());
    }

    #[test]
    fn redirects_and_sids() {
        let page =
            scan("<script>window.location.replace('/coremail/XT/index.jsp?sid=a');location.assign(\"x y\")</script>");
        assert_eq!(literal_redirects(&page), ["/coremail/XT/index.jsp?sid=a"]);
        assert_eq!(
            embedded_sid("<script>var X = {$: 'main', v: 'b', s: 'own', r: '/c'};</script>").as_deref(),
            Some("own")
        );
        assert_eq!(embedded_sid("X.s = \"s2\";").as_deref(), Some("s2"));
        assert!(has_failure_code("x FA_NEED_VERIFY_CODE y"));
        assert!(!has_failure_code("FA_AB"));
    }

    #[test]
    fn inputs_outside_the_form_are_ignored() {
        let page = scan(
            r#"<input type="hidden" name="a" value="1"><form class="j-login-form" action=""></form><input name="password">"#,
        );
        assert_eq!(page.action.as_deref(), Some(""));
        assert!(page.fields.is_empty() && !page.has_password);
    }
}

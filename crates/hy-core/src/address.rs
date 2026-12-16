//! 邮箱地址：唯一的地址识别与解析（原系统 12+ 处互不一致的正则在这里统一）。
//!
//! 有意区分两个概念：**地址**（`is_address`，收件人、通讯录、资料用）和**发件人模式**
//! （`is_sender_pattern`，黑白名单用，允许 `*@域名`）。语义不同，不合并。

use crate::error::{AppError, ErrorCode};

const FORBIDDEN: &[char] = &['<', '>', '@', ',', ';', '"'];

fn atom_ok(s: &str) -> bool {
    !s.is_empty() && !s.chars().any(|c| c.is_whitespace() || FORBIDDEN.contains(&c))
}

/// 完整邮箱地址：`本地部分@域名.顶级`，不含空白和 `< > @ , ; "`。
pub fn is_address(s: &str) -> bool {
    let Some((local, domain)) = s.split_once('@') else { return false };
    let Some((host, tld)) = domain.rsplit_once('.') else { return false };
    atom_ok(local) && atom_ok(host) && atom_ok(tld) && host.split('.').all(atom_ok)
}

/// 黑白名单条目：完整地址，或 `*@域名` 表示整个域名。
pub fn is_sender_pattern(s: &str) -> bool {
    match s.strip_prefix("*@") {
        Some(domain) => is_address(&format!("x@{domain}")),
        None => is_address(s) && !s.contains('*'),
    }
}

/// 地址的域名（小写）；不是地址时为 `None`。
pub fn domain(address: &str) -> Option<String> {
    is_address(address).then(|| address.rsplit_once('@').map(|(_, d)| d.to_lowercase())).flatten()
}

/// 一个邮箱：显示名（可能为空）和地址（未校验，可能为空）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Mailbox {
    pub name: String,
    pub address: String,
}

/// 解析地址列表文本，例如 `"王, 标" <a@x.com>; b@y.com, 张三 <c@z.com>`。
/// 逗号和分号都是分隔符；引号和尖括号内的分隔符不算。与 Python `getaddresses` 的常见行为一致。
pub fn parse_list(text: &str) -> Vec<Mailbox> {
    let mut out = Vec::new();
    let mut current = String::new();
    let (mut quoted, mut angle) = (false, false);
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' if quoted => {
                current.push(c);
                if let Some(n) = chars.next() {
                    current.push(n);
                }
            }
            '"' => {
                quoted = !quoted;
                current.push(c);
            }
            '<' if !quoted => {
                angle = true;
                current.push(c);
            }
            '>' if !quoted => {
                angle = false;
                current.push(c);
            }
            ',' | ';' if !quoted && !angle => push_mailbox(&mut out, &current),
            _ => current.push(c),
        }
        if matches!(c, ',' | ';') && !quoted && !angle {
            current.clear();
        }
    }
    push_mailbox(&mut out, &current);
    out
}

fn push_mailbox(out: &mut Vec<Mailbox>, item: &str) {
    let item = item.trim();
    if item.is_empty() {
        return;
    }
    let (name, address) = match (item.rfind('<'), item.rfind('>')) {
        (Some(l), Some(r)) if l < r => (item[..l].trim(), item[l + 1..r].trim()),
        _ => ("", item),
    };
    let name = unquote(name);
    out.push(Mailbox { name, address: address.to_owned() });
}

fn unquote(s: &str) -> String {
    let inner = s.strip_prefix('"').and_then(|t| t.strip_suffix('"'));
    match inner {
        Some(t) => {
            let mut out = String::with_capacity(t.len());
            let mut it = t.chars();
            while let Some(c) = it.next() {
                if c == '\\' {
                    if let Some(n) = it.next() {
                        out.push(n);
                    }
                } else {
                    out.push(c);
                }
            }
            out
        }
        None => s.to_owned(),
    }
}

/// 收件人输入 → 去重（不区分大小写，保留首次出现的写法）的地址列表。
/// 含换行或任何一项不是完整地址时返回 `INVALID_RECIPIENT`；空项忽略。
pub fn normalize_recipients<S: AsRef<str>>(values: &[S]) -> Result<Vec<String>, AppError> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for value in values {
        let value = value.as_ref();
        if value.contains(['\r', '\n']) {
            return Err(ErrorCode::InvalidRecipient.into());
        }
        for mailbox in parse_list(value) {
            if !is_address(&mailbox.address) {
                return Err(ErrorCode::InvalidRecipient.into());
            }
            if seen.insert(mailbox.address.to_lowercase()) {
                out.push(mailbox.address);
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses() {
        for ok in ["a@b.co", "wang.biao@inspur.com", "x+y@mail.sub.example.org"] {
            assert!(is_address(ok), "{ok}");
        }
        for bad in ["a@b", "a b@c.d", "<a@b.c>", "a@b.c;", "\"a\"@b.c", "@b.c", "a@.c", "a@b.", "a@b..c"] {
            assert!(!is_address(bad), "{bad}");
        }
        assert_eq!(domain("A@Inspur.COM").as_deref(), Some("inspur.com"));
    }

    #[test]
    fn sender_patterns() {
        assert!(is_sender_pattern("*@spam.example.com"));
        assert!(is_sender_pattern("a@b.c"));
        assert!(!is_sender_pattern("*@nodot"));
        assert!(!is_sender_pattern("a*@b.c"));
    }

    #[test]
    fn list_parsing() {
        let got = parse_list("\"王, 标\" <a@x.com>; b@y.com, 张三 <c@z.com>,,");
        let pairs: Vec<(&str, &str)> = got.iter().map(|m| (m.name.as_str(), m.address.as_str())).collect();
        assert_eq!(pairs, [("王, 标", "a@x.com"), ("", "b@y.com"), ("张三", "c@z.com")]);
    }

    #[test]
    fn normalize() {
        let got = normalize_recipients(&["A@x.com; a@X.com", "", "Bob <b@y.org>"]).unwrap_or_default();
        assert_eq!(got, ["A@x.com", "b@y.org"]);
        assert_eq!(normalize_recipients(&["a@x.com\nb@y.com"]).map_err(|e| e.code), Err(ErrorCode::InvalidRecipient));
        assert_eq!(normalize_recipients(&["not-an-address"]).map_err(|e| e.code), Err(ErrorCode::InvalidRecipient));
    }
}

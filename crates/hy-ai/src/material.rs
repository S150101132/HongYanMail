//! 交给模型的邮件材料：正文纯文本（引用部分缩短）、人（显示名 + 域名）、随机边界。

use hy_core::address::parse_list;
use hy_mime::MessageDocument;
use regex::Regex;
use std::collections::BTreeMap;
use std::sync::LazyLock;

pub const BODY_CHARS: usize = 12000;
pub const QUOTE_CHARS: usize = 6000;

/// 回复或转发下面引用的更早邮件从这里开始。
pub(crate) static QUOTE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?im)^\s*(?:-{2,}\s*(?:原始邮件|转发邮件|Original Message|Forwarded message)\s*-{2,}",
        r"|(?:发件人|From)\s*[:：].{0,200}\n\s*(?:发送时间|日期|Sent|Date)\s*[:：])",
    ))
    .unwrap_or_else(|e| panic!("{e}"))
});

fn take(text: &str, n: usize) -> (String, bool) {
    let mut chars = text.char_indices();
    match chars.nth(n) {
        Some((i, _)) => (text[..i].to_owned(), true),
        None => (text.to_owned(), false),
    }
}

/// 正文纯文本，引用的更早邮件缩短。→（文字，是否截断）
pub fn mail_text(doc: &MessageDocument) -> (String, bool) {
    let raw = match &doc.html {
        Some(h) if !h.is_empty() => hy_mime::html_to_text(h),
        _ => doc.text.clone(),
    };
    let mut text = hy_core::text::tidy(&raw);
    let mut truncated = false;
    if let Some(m) = QUOTE.find(&text).filter(|m| m.start() > 0) {
        let body = text[..m.start()].trim_end().to_owned();
        let (mut earlier, cut) = take(&text[m.start()..], QUOTE_CHARS);
        if cut {
            earlier.push_str("\n……（更早的引用内容已省略）");
            truncated = true;
        }
        text = format!("{body}\n\n{earlier}");
    }
    let (mut short, cut) = take(&text, BODY_CHARS);
    if cut {
        short.push_str("\n……（邮件过长，后面的内容已省略）");
        truncated = true;
    }
    (short, truncated)
}

/// 「张三（inspur.com）」：显示名和地址的域名，不给完整地址。
pub fn who(value: &str, limit: usize) -> String {
    let people: Vec<String> = parse_list(value)
        .into_iter()
        .filter_map(|m| {
            let domain = m.address.rsplit_once('@').map(|(_, d)| d.to_owned()).unwrap_or_default();
            let name = m.name.trim().trim_matches('"').to_owned();
            let name = if name.is_empty() { m.address.split('@').next().unwrap_or_default().to_owned() } else { name };
            match (name.is_empty(), domain.is_empty()) {
                (true, true) => None,
                (_, false) => Some(format!("{name}（{domain}）")),
                (false, true) => Some(name),
            }
        })
        .collect();
    let mut out = people.iter().take(limit).cloned().collect::<Vec<_>>().join("、");
    if people.len() > limit {
        out.push_str(&format!(" 等 {} 人", people.len()));
    }
    out
}

pub(crate) fn header(headers: &BTreeMap<String, Vec<String>>, key: &str) -> String {
    headers.get(key).map(|v| v.join(", ")).unwrap_or_default()
}

/// 用户在这封邮件里的位置：主送（共 N 人）、抄送、未列出（群发或密送）。
pub fn position(doc: &MessageDocument, identities: &[String]) -> String {
    let mine: Vec<String> = identities.iter().filter(|i| !i.is_empty()).map(|i| i.to_lowercase()).collect();
    let field = |k: &str| -> Vec<String> {
        parse_list(&header(&doc.headers, k))
            .into_iter()
            .map(|m| m.address.to_lowercase())
            .filter(|a| !a.is_empty())
            .collect()
    };
    let (to, cc) = (field("to"), field("cc"));
    if to.iter().any(|a| mine.contains(a)) {
        format!("主送（共 {} 人）", to.len())
    } else if cc.iter().any(|a| mine.contains(a)) {
        "抄送".into()
    } else {
        "未列出（群发或密送）".into()
    }
}

/// 邮件猜不到的一对随机边界标记。
#[derive(Clone, Debug)]
pub struct Marks {
    pub open: String,
    pub close: String,
}

impl Marks {
    pub fn new() -> Self {
        let token: String = (0..6).map(|_| format!("{:02x}", fastrand::u8(..))).collect();
        Self { open: format!("<<<MAIL-{token}>>>"), close: format!("<<<END-{token}>>>") }
    }

    /// 材料里如果出现了标记本身，去掉（不让邮件提前“关上”边界）。
    pub fn clean(&self, value: &str) -> String {
        value.replace(&self.open, "").replace(&self.close, "")
    }
}

impl Default for Marks {
    fn default() -> Self {
        Self::new()
    }
}

/// 附件文字（名字、内容、是否截断），放在正文后面。
pub type AttachmentText<'a> = (&'a str, &'a str, bool);

pub fn attachments_material(texts: &[AttachmentText<'_>]) -> String {
    texts
        .iter()
        .map(|(name, text, cut)| {
            format!("\n\n附件「{name}」的内容：\n{text}{}", if *cut { "\n……（附件后面的内容已省略）" } else { "" })
        })
        .collect()
}

/// 主题、人（名字和域名）、时间、附件名、正文。
pub fn mail_material(doc: &MessageDocument, date: &str) -> String {
    let h = |k: &str| header(&doc.headers, k);
    let (text, _) = mail_text(doc);
    let mut lines = vec![format!("主题：{}", h("subject")), format!("发件人：{}", who(&h("from"), 1))];
    if !h("to").is_empty() {
        lines.push(format!("收件人：{}", who(&h("to"), 10)));
    }
    if !h("cc").is_empty() {
        lines.push(format!("抄送：{}", who(&h("cc"), 10)));
    }
    let date = if date.is_empty() { h("date") } else { date.to_owned() };
    if !date.is_empty() {
        lines.push(format!("时间：{date}"));
    }
    let names: Vec<&str> = doc.attachments.iter().take(20).map(|a| a.name.as_str()).collect();
    if !names.is_empty() {
        lines.push(format!("附件：{}", names.join("、")));
    }
    format!("{}\n\n正文：\n{}", lines.join("\n"), if text.is_empty() { "（没有正文）" } else { &text })
}

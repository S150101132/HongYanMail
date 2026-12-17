//! 「总结这封」：邮件 → 纯文本 → 随机边界里的提示 → 校验过的 JSON 摘要。

use crate::json::{line, lines, object};
use crate::material::{AttachmentText, Marks, attachments_material, mail_material, position};
use hy_core::{AppResult, ErrorCode};
use hy_mime::MessageDocument;
use serde::Serialize;
use serde_json::{Value, json};

/// 提示变了就加一；旧版本保存的摘要会重做。
pub const SUMMARY_VERSION: u32 = 5;
pub const SUMMARY_TOKENS: u32 = 800;
const ITEM_CHARS: usize = 200;
const ITEMS: usize = 8;
const WHO_CHARS: usize = 60;
const PROMPT: &str = include_str!("prompts/summary.txt");

pub fn build_messages(
    doc: &MessageDocument,
    date: &str,
    me: &str,
    identities: &[String],
    attachments: &[AttachmentText<'_>],
) -> Vec<Value> {
    let marks = Marks::new();
    let material = marks.clean(&(mail_material(doc, date) + &attachments_material(attachments)));
    let me = marks.clean(if me.is_empty() { "我" } else { me });
    let head = format!(
        "随机边界标记：OPEN={} CLOSE={}\n用户在这封邮件中的位置：{}\n",
        marks.open,
        marks.close,
        position(doc, identities)
    );
    vec![
        json!({"role": "system", "content": PROMPT.replace("{me}", &me)}),
        json!({"role": "user", "content": format!("{head}请总结下面这封邮件。\n{}\n{material}\n{}", marks.open, marks.close)}),
    ]
}

/// 校验过的摘要。界面字段名与原版一致（forMe）。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Summary {
    pub conclusion: String,
    pub points: Vec<String>,
    pub actions: Vec<String>,
    #[serde(rename = "forMe")]
    pub for_me: bool,
    pub who: String,
}

/// 只认纯字符串；模型明确说要求是对用户本人提的、而且确有要求，for_me 才为真。
pub fn parse_summary(content: &str) -> AppResult<Summary> {
    let value = object(content)?;
    let points = lines(value.get("points"), ITEM_CHARS, ITEMS)?;
    let actions = lines(value.get("actions"), ITEM_CHARS, ITEMS)?;
    let conclusion = line(value.get("conclusion"), ITEM_CHARS);
    if conclusion.is_empty() && points.is_empty() {
        return Err(ErrorCode::AiBadResponse.into());
    }
    let for_me = value.get("for_me") == Some(&Value::Bool(true)) && !actions.is_empty();
    let who = if for_me { String::new() } else { line(value.get("who"), WHO_CHARS) };
    Ok(Summary { conclusion, points, actions, for_me, who })
}

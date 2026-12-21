//! 收信规则、标签、假期自动回复：服务器形状 ↔ 设置页形状，以及对应的调用（原 `protocol/rules.py`
//! 和 `coremail.py` 的规则/标签/自动回复部分）。
//!
//! 2026-10-18 在部署上只读实测（analysis/rules-tags-*.json）；增改停删排序用临时规则验证过。
//! - `user:getMailRules` var：`[{id, name, continue, operator:'or'(缺省=全部满足),
//!   condictions:[…], actions:[…]}]`。`condictions` 是服务器自己的拼写。
//! - 自动回复（`user:getAttrs`）：autorepmode、autoreptext、autorep_welcometip、
//!   autorep_condition{begintime, endtime（账号时区 `YYYY-MM-DD HH:MM:SS`）, instation}。
//! - `mbox:listTags` var：`[[id, {color, name?}]]`；默认 9 个标签 id 为 '11'..'19'，只有颜色，
//!   webmail 用颜色名给没名字的标签命名。

use crate::client::{Coremail, Mailbox, TRASH, fid_value, summary};
use crate::transport::Func;
use hy_core::i18n::{self, Lang};
use hy_core::model::MessagePage;
use hy_core::{AppError, AppResult, ErrorCode, names};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::sync::LazyLock;

// 标签 --------------------------------------------------------------------------------

/// webmail 的标签调色板：颜色存为 PALETTE 的下标或十六进制色。
pub const PALETTE: [&str; 9] =
    ["#cc0000", "#2ea962", "#ee791a", "#30aed5", "#e36dad", "#24b3b3", "#f2d230", "#a847d7", "#888888"];
/// 取色器顺序（下标已换成 PALETTE 里的颜色）与对应名字。
const ORDER: [&str; 25] = [
    "#cc0000", "#ee791a", "#ffa83d", "#f2d230", "#2ea962", "#24b3b3", "#71ae1a", "#30aed5", "#a847d7", "#e36dad",
    "#a8babf", "#00536a", "#888888", "#5d5d5d", "#000000", "#840e21", "#cf500d", "#a45c08", "#ac8801", "#00501e",
    "#005d66", "#077007", "#00204f", "#3c176d", "#5e005e",
];
const NAMES: [(&str, &str); 25] = [
    ("红色", "Red"),
    ("橙色", "Orange"),
    ("桃红", "Peach"),
    ("黄色", "Yellow"),
    ("绿色", "Green"),
    ("青色", "Teal"),
    ("橄榄色", "Olive"),
    ("蓝色", "Blue"),
    ("紫色", "Purple"),
    ("粉色", "Pink"),
    ("浅钢灰色", "Light steel"),
    ("钢灰色", "Steel"),
    ("灰色", "Grey"),
    ("深灰色", "Dark grey"),
    ("黑色", "Black"),
    ("深红色", "Dark red"),
    ("深橙色", "Dark orange"),
    ("褐色", "Brown"),
    ("深黄色", "Dark yellow"),
    ("深绿色", "Dark green"),
    ("深青色", "Dark teal"),
    ("深橄榄色", "Dark olive"),
    ("深蓝色", "Dark blue"),
    ("深紫色", "Dark purple"),
    ("深洋红色", "Dark magenta"),
];
/// 部署上的 limitTagCount。
pub const TAG_LIMIT: usize = 100;

static HEX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^#[0-9a-fA-F]{6}$").unwrap_or_else(|e| panic!("{e}")));

fn plain(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    }
}

/// 存储的颜色 → 十六进制。
pub fn tag_color(stored: Option<&Value>) -> String {
    let text = plain(stored);
    let text = text.trim();
    if let Ok(i) = text.parse::<usize>()
        && text.bytes().all(|b| b.is_ascii_digit())
        && let Some(c) = PALETTE.get(i)
    {
        return (*c).to_owned();
    }
    if HEX.is_match(text) { text.to_lowercase() } else { PALETTE[0].to_owned() }
}

/// 取色器给的十六进制 → webmail 存的值（调色板里有的存下标）。
pub fn stored_color(hex: &str) -> AppResult<String> {
    let value = hex.to_lowercase();
    if let Some(i) = PALETTE.iter().position(|c| *c == value) {
        return Ok(i.to_string());
    }
    if HEX.is_match(&value) { Ok(value) } else { Err(ErrorCode::InvalidTag.into()) }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tag {
    pub id: String,
    pub name: String,
    pub color: String,
    pub named: bool,
}

impl Tag {
    pub fn from_server(id: &str, attrs: &Value) -> Self {
        let color = tag_color(attrs.get("color"));
        let given = plain(attrs.get("name"));
        let named = !given.is_empty();
        let name = match given.trim() {
            "" => {
                let (zh, en) = ORDER.iter().position(|c| *c == color).map_or(("", "New"), |i| NAMES[i]);
                match i18n::current() {
                    Lang::Zh => format!("{zh}标签"),
                    Lang::En => format!("{en} tag"),
                }
            }
            n => n.to_owned(),
        };
        Self { id: id.to_owned(), name, color, named }
    }

    /// webmail 的排序键：新建的（`x` + 十六进制毫秒）最新，其余按数字 id，大的在前。
    fn order(&self) -> i128 {
        match self.id.strip_prefix('x') {
            Some(hex) => -i128::from_str_radix(hex, 16).unwrap_or(0),
            None => -self.id.chars().filter(char::is_ascii_digit).collect::<String>().parse::<i128>().unwrap_or(0),
        }
    }
}

/// `mbox:listTags` 的 var → 标签列表（webmail 顺序）。
pub fn tags_view(rows: &Value) -> AppResult<Vec<Tag>> {
    let rows = rows.as_array().ok_or_else(|| AppError::new(ErrorCode::InvalidResponse))?;
    let mut tags: Vec<Tag> = rows
        .iter()
        .filter_map(|row| {
            let row = row.as_array()?;
            let id = match row.first()? {
                Value::String(s) if !s.is_empty() => s.clone(),
                Value::Number(n) if n.is_i64() => n.to_string(),
                _ => return None,
            };
            Some(Tag::from_server(&id, row.get(1).unwrap_or(&Value::Null)))
        })
        .collect();
    tags.sort_by_key(Tag::order);
    Ok(tags)
}

/// 新标签的 id（webmail：`x` + 十六进制毫秒，与现有不重复）。
pub fn new_tag_id(existing: &[String], now_ms: i64) -> AppResult<String> {
    (0..1000)
        .map(|step| format!("x{:x}", now_ms + step))
        .find(|c| !existing.contains(c))
        .ok_or_else(|| AppError::new(ErrorCode::InvalidTag))
}

/// 标签名（规则同文件夹名：`hy_core::names`）。
pub fn clean_tag_name(name: &str) -> AppResult<String> {
    names::clean(name).ok_or_else(|| AppError::new(ErrorCode::InvalidTag))
}

// 规则 --------------------------------------------------------------------------------
// 客户端能编辑的子集：发件人、收件人（收件人/抄送/任一）、主题、附件、大小条件；移动、已读、
// 星标、转发、打标签动作。其他内容的规则 editable=false：只能启停、排序、删除。

const ADDRESS_FIELDS: [&str; 4] = ["from", "to", "cc", "recipients"];
const TEXT_FIELDS: [&str; 5] = ["from", "to", "cc", "recipients", "subject"];
const TEXT_OPS: [&str; 6] = ["contains", "excludes", "=", "!=", "startsWith", "endsWith"];
const SIZE_OPS: [&str; 2] = [">", "<"];
const MAX_TEXT: usize = 1000;
/// 普通附件 + 超大附件（webmail 的“所有附件类型”）。
const ATTACHED: [&str; 2] = ["attached", "linkAttached"];
const RULE_KEYS: [&str; 8] = ["id", "name", "continue", "operator", "disabled", "condictions", "conditions", "actions"];
/// 「对已有邮件执行」允许的动作；转发永不对已有邮件执行。
pub const APPLY_ACTIONS: [&str; 3] = ["move", "read", "flag"];

/// 设置页的一个条件：文本 `{field, op, value}`、附件 `{field:"attachment"}`、大小 `{field:"size", op, value(字节)}`。
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Condition {
    #[serde(default)]
    pub field: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub op: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<Value>,
}

/// 设置页的一个动作：move{folder}、read、flag、forward{to}、tag{tag}。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Action {
    #[serde(rename = "type", default)]
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Counts {
    pub conditions: usize,
    pub actions: usize,
}

/// 设置页看到的规则。
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct RuleView {
    pub id: Value,
    pub name: String,
    pub enabled: bool,
    #[serde(rename = "match")]
    pub match_mode: String,
    pub stop: bool,
    pub conditions: Vec<Condition>,
    pub actions: Vec<Action>,
    pub editable: bool,
    pub counts: Counts,
}

/// 设置页提交的规则。
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct RuleInput {
    pub name: String,
    pub enabled: Option<bool>,
    #[serde(rename = "match")]
    pub match_mode: String,
    pub stop: Option<bool>,
    pub conditions: Vec<Value>,
    pub actions: Vec<Value>,
}

fn text_condition(c: &Map<String, Value>) -> Option<Condition> {
    let field = c.get("field")?.as_str().filter(|f| TEXT_FIELDS.contains(f))?;
    let op = c.get("operator")?.as_str().filter(|o| TEXT_OPS.contains(o))?;
    let operand = c.get("operand")?.as_str()?;
    // webmail 存成 "a, b"，设置页编辑 "a,b"。
    let value = operand.split(',').map(str::trim).filter(|v| !v.is_empty()).collect::<Vec<_>>().join(",");
    Some(Condition { field: field.to_owned(), op: Some(op.to_owned()), value: Some(Value::String(value)) })
}

fn attachment_condition(c: &Map<String, Value>) -> Option<Condition> {
    if c.get("field")?.as_str()? != "flags" || c.get("operator")?.as_str()? != "contains" {
        return None;
    }
    let mut operand: Vec<&str> = match c.get("operand")? {
        Value::Array(items) => items.iter().map(|v| v.as_str()).collect::<Option<_>>()?,
        Value::String(s) => vec![s.as_str()],
        _ => return None,
    };
    operand.sort_unstable();
    (operand == ATTACHED).then(|| Condition { field: "attachment".into(), ..Condition::default() })
}

fn size_condition(c: &Map<String, Value>) -> Option<Condition> {
    // webmail 以 KB 存大小；设置页用字节。
    if c.get("field")?.as_str()? != "size" {
        return None;
    }
    let op = c.get("operator")?.as_str().filter(|o| SIZE_OPS.contains(o))?;
    let kb = c.get("operand")?.as_f64().filter(|v| *v > 0.0)?;
    #[allow(clippy::cast_possible_truncation)]
    let bytes = (kb * 1024.0) as i64;
    Some(Condition { field: "size".into(), op: Some(op.to_owned()), value: Some(Value::from(bytes)) })
}

fn condition_view(c: &Value) -> Option<Condition> {
    let c = c.as_object()?;
    text_condition(c).or_else(|| attachment_condition(c)).or_else(|| size_condition(c))
}

fn action_view(a: &Value) -> Option<Action> {
    let a = a.as_object()?;
    let kind = a.get("type").and_then(Value::as_str)?;
    let value = a.get("value");
    let act = |k: &str| Action { kind: k.to_owned(), ..Action::default() };
    match kind {
        "move" => {
            let target = match a.get("target")? {
                Value::String(s) if !s.is_empty() => s.clone(),
                Value::Number(n) if n.is_i64() => n.to_string(),
                _ => return None,
            };
            Some(Action { folder: Some(target), ..act("move") })
        }
        // 已读/星标：{type:'flags', value:{read|flagged:true}}（webmail 有星标颜色时另加 label0）。
        "flags" => {
            let v = value?.as_object()?;
            if v.len() == 1 && v.get("read") == Some(&Value::Bool(true)) {
                Some(act("read"))
            } else if v.get("flagged") == Some(&Value::Bool(true)) && v.keys().all(|k| k == "flagged" || k == "label0")
            {
                Some(act("flag"))
            } else {
                None
            }
        }
        "forward" => {
            let to = a.get("target")?.as_str().filter(|t| t.contains('@'))?;
            a.keys()
                .all(|k| ["type", "target", "keepLocal"].contains(&k.as_str()))
                .then(|| Action { to: Some(to.to_owned()), ..act("forward") })
        }
        "tags" => match value?.as_array()?.as_slice() {
            [one] => Some(Action { tag: Some(plain(Some(one))), ..act("tag") }),
            _ => None,
        },
        _ => None,
    }
}

/// 服务器的规则 → 设置页的规则。
pub fn rule_view(raw: &Map<String, Value>) -> RuleView {
    let list = |k: &str| raw.get(k).and_then(Value::as_array).cloned().unwrap_or_default();
    let conditions = if raw.contains_key("condictions") { list("condictions") } else { list("conditions") };
    let actions = list("actions");
    let cv: Vec<Option<Condition>> = conditions.iter().map(condition_view).collect();
    let av: Vec<Option<Action>> = actions.iter().map(action_view).collect();
    let name = plain(raw.get("name"));
    let editable = !conditions.is_empty()
        && cv.iter().all(Option::is_some)
        && !actions.is_empty()
        && av.iter().all(Option::is_some)
        && raw.keys().all(|k| RULE_KEYS.contains(&k.as_str()))
        && !name.starts_with("##"); // '##VIP' 是 webmail 的 VIP 规则。
    RuleView {
        id: raw.get("id").cloned().unwrap_or(Value::Null),
        name,
        enabled: raw.get("disabled") != Some(&Value::Bool(true)),
        match_mode: if raw.get("operator").and_then(Value::as_str) == Some("or") { "any" } else { "all" }.into(),
        stop: raw.get("continue") == Some(&Value::Bool(false)),
        counts: Counts { conditions: conditions.len(), actions: actions.len() },
        conditions: cv.into_iter().flatten().collect(),
        actions: av.into_iter().flatten().collect(),
        editable,
    }
}

/// 列表值按服务器的比较方式：地址字段比地址（extractAddress），忽略大小写、顺序和重复。
fn value_key(field: &str, value: &str) -> Vec<String> {
    static ANGLE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<([^<>]+)>").unwrap_or_else(|e| panic!("{e}")));
    let mut items: Vec<String> = value
        .split(',')
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(|v| {
            let v = if ADDRESS_FIELDS.contains(&field) {
                ANGLE.captures_iter(v).last().and_then(|c| c.get(1)).map_or_else(
                    || v.trim_matches(|c| c == '"' || c == '\'' || c == ' ').to_owned(),
                    |m| m.as_str().to_owned(),
                )
            } else {
                v.to_owned()
            };
            v.to_lowercase()
        })
        .collect();
    items.sort();
    items.dedup();
    items
}

/// 两条规则在服务器看来是否相同（不管值列表怎么拼写）。
pub fn same_rule(a: &RuleView, b: &RuleView) -> bool {
    let key = |r: &RuleView| {
        let conditions: Vec<Value> = r
            .conditions
            .iter()
            .map(|c| match (&c.value, TEXT_FIELDS.contains(&c.field.as_str())) {
                (Some(Value::String(v)), true) => {
                    json!({"field": c.field, "op": c.op, "value": value_key(&c.field, v)})
                }
                _ => json!(c),
            })
            .collect();
        (conditions, r.actions.clone(), r.match_mode.clone(), r.stop, r.enabled)
    };
    key(a) == key(b)
}

fn bad_rule() -> AppError {
    AppError::new(ErrorCode::InvalidRule)
}

/// 按 webmail 规则编辑器的方式生成一个服务器条件。
fn condition_server(c: &Value) -> AppResult<Value> {
    let field = c.get("field").and_then(Value::as_str).unwrap_or("");
    let op = c.get("op").and_then(Value::as_str);
    if TEXT_FIELDS.contains(&field) {
        let value = plain(c.get("value"));
        let value = value.trim();
        if value.is_empty() || value.chars().count() > MAX_TEXT {
            return Err(bad_rule());
        }
        let op = op.filter(|o| TEXT_OPS.contains(o)).unwrap_or("contains");
        let mut result =
            json!({"field": field, "operator": op, "operand": value, "ignoreCase": true, "listOfValues": true});
        if ADDRESS_FIELDS.contains(&field)
            && let Some(m) = result.as_object_mut()
        {
            m.insert("forAddress".into(), Value::Bool(true));
            m.insert("extractAddress".into(), Value::Bool(true));
        }
        return Ok(result);
    }
    match field {
        "attachment" => Ok(json!({"field": "flags", "operator": "contains", "operand": ATTACHED})),
        "size" => {
            let bytes = c.get("value").filter(|v| v.is_i64() || v.is_u64()).and_then(Value::as_i64);
            let bytes = bytes.filter(|b| (1024..2 * 1024_i64.pow(3)).contains(b)).ok_or_else(bad_rule)?;
            let op = op.filter(|o| SIZE_OPS.contains(o)).ok_or_else(bad_rule)?;
            #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
            let kb = (bytes as f64 / 1024.0).round_ties_even() as i64;
            Ok(json!({"field": "size", "operator": op, "operand": kb}))
        }
        _ => Err(bad_rule()),
    }
}

fn is_forward_address(to: &str) -> bool {
    static FORWARD: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^[^\s@,;<>]+@[^\s@,;<>]+\.[^\s@,;<>]+$").unwrap_or_else(|e| panic!("{e}")));
    FORWARD.is_match(to)
}

fn action_server(a: &Value, folders: &[String], tags: &[String]) -> AppResult<Value> {
    let field = |k: &str| plain(a.get(k));
    match a.get("type").and_then(Value::as_str).unwrap_or("") {
        "move" => {
            let folder = field("folder");
            if !folders.contains(&folder) {
                return Err(bad_rule());
            }
            Ok(json!({"type": "move", "target": fid_value(&folder)}))
        }
        "read" => Ok(json!({"type": "flags", "value": {"read": true}})),
        "flag" => Ok(json!({"type": "flags", "value": {"flagged": true}})),
        "forward" => {
            let to = field("to");
            let to = to.trim();
            if !is_forward_address(to) {
                return Err(bad_rule());
            }
            // webmail：转发同时在本邮箱保留。
            Ok(json!({"type": "forward", "target": to, "keepLocal": true}))
        }
        "tag" => {
            let tag = field("tag");
            if !tags.contains(&tag) {
                return Err(bad_rule());
            }
            Ok(json!({"type": "tags", "value": [tag]}))
        }
        _ => Err(bad_rule()),
    }
}

/// 设置页的规则 → `user:addMailRules` / `updateMailRules` 的规则。
pub fn rule_server(view: &RuleInput, folders: &[String], tags: &[String], rule_id: Option<&Value>) -> AppResult<Value> {
    let name = view.name.trim();
    if name.is_empty()
        || name.chars().count() > 60
        || !(1..=10).contains(&view.conditions.len())
        || !(1..=6).contains(&view.actions.len())
    {
        return Err(bad_rule());
    }
    let mut result = json!({
        "name": name,
        "continue": view.stop != Some(true),
        "disabled": view.enabled == Some(false),
        "conditions": view.conditions.iter().map(condition_server).collect::<AppResult<Vec<_>>>()?,
        "actions": view.actions.iter().map(|a| action_server(a, folders, tags)).collect::<AppResult<Vec<_>>>()?,
    });
    let m = result.as_object_mut().ok_or_else(bad_rule)?;
    if view.match_mode == "any" {
        m.insert("operator".into(), Value::from("or"));
    }
    if let Some(id) = rule_id {
        m.insert("id".into(), id.clone());
    }
    Ok(result)
}

fn rule_id(id: &Value) -> AppResult<()> {
    if id.is_string() || id.is_i64() || id.is_u64() { Ok(()) } else { Err(bad_rule()) }
}

// 自动回复 ------------------------------------------------------------------------------

pub const AUTOREPLY_ATTRS: [&str; 4] = ["autorepmode", "autoreptext", "autorep_condition", "autorep_welcometip"];
pub const MAX_REPLY: usize = 4000;

static STAMP: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\d{4}-\d\d-\d\d \d\d:\d\d:\d\d$").unwrap_or_else(|e| panic!("{e}")));

/// 设置页的自动回复（时间为账号时区的 `YYYY-MM-DD HH:MM:SS`，空 = 未设置）。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AutoReply {
    pub enabled: bool,
    pub text: String,
    pub start: String,
    pub end: String,
    pub internal_only: bool,
    pub welcome_tip: bool,
    /// 账号时区名（只读，服务器的 time_zone；保存时忽略）。
    #[serde(skip_deserializing)]
    pub zone: String,
}

fn truthy(v: Option<&Value>) -> bool {
    matches!(v, Some(Value::Bool(true)))
        || v.and_then(Value::as_i64) == Some(1)
        || v.and_then(Value::as_str) == Some("1")
}

impl AutoReply {
    pub fn from_server(attrs: &Value) -> Self {
        let cond = attrs.get("autorep_condition").filter(|c| c.is_object());
        let stamp = |k: &str| {
            cond.and_then(|c| c.get(k)).and_then(Value::as_str).filter(|v| STAMP.is_match(v)).unwrap_or("").to_owned()
        };
        Self {
            enabled: truthy(attrs.get("autorepmode")),
            text: plain(attrs.get("autoreptext")),
            start: stamp("begintime"),
            end: stamp("endtime"),
            internal_only: truthy(cond.and_then(|c| c.get("instation"))),
            welcome_tip: truthy(attrs.get("autorep_welcometip")),
            zone: plain(attrs.get("time_zone")),
        }
    }

    /// 校验后转成 `user:setAttrs` 的 attrs。`now` 是账号时区的当前时间（同一格式）。
    pub fn to_server(&self, now: &str) -> AppResult<Value> {
        let bad = || AppError::new(ErrorCode::InvalidAutoreply);
        let text = self.text.trim();
        if [&self.start, &self.end].iter().any(|v| !v.is_empty() && !STAMP.is_match(v)) {
            return Err(bad());
        }
        // webmail：开启时必须有内容和开始时间；结束不能早于开始。
        if text.chars().count() > MAX_REPLY || (self.enabled && (text.is_empty() || self.start.is_empty())) {
            return Err(bad());
        }
        if !self.start.is_empty() && !self.end.is_empty() && self.end < self.start {
            return Err(bad());
        }
        if self.enabled && !self.end.is_empty() && self.end.as_str() < now {
            return Err(ErrorCode::AutoreplyEnded.into());
        }
        Ok(json!({
            "autorepmode": i32::from(self.enabled),
            "autoreptext": text,
            "autorep_condition": {"begintime": self.start, "endtime": self.end, "instation": i32::from(self.internal_only)},
            "autorep_welcometip": i32::from(self.welcome_tip),
        }))
    }
}

// 调用 --------------------------------------------------------------------------------

/// `mbox:manageTags` 的操作。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TagOp {
    Add,
    Update,
    Delete,
}

impl Coremail {
    /// 账号的收信规则（服务器原样，按服务器顺序）。
    pub fn mail_rules(&self) -> AppResult<Vec<Map<String, Value>>> {
        let response = self.read_call(Func::GetMailRules, &json!({}))?;
        match response.get("var") {
            None | Some(Value::Null) => Ok(Vec::new()),
            Some(Value::Array(rows)) => rows
                .iter()
                .map(|r| {
                    r.as_object()
                        .filter(|o| o.get("id").is_some_and(|id| rule_id(id).is_ok()))
                        .cloned()
                        .ok_or_else(|| AppError::new(ErrorCode::InvalidResponse))
                })
                .collect(),
            Some(_) => Err(ErrorCode::InvalidResponse.into()),
        }
    }

    /// webmail：`user:addMailRules {items:[rule]}`，disabled 缺省 false。
    pub fn add_mail_rule(&self, rule: &Map<String, Value>) -> AppResult<()> {
        let mut item = Map::new();
        item.insert("disabled".into(), Value::Bool(false));
        item.extend(rule.clone());
        self.write(Func::AddMailRules, &json!({"items": [item]})).map(drop)
    }

    pub fn update_mail_rule(&self, rule: &Value) -> AppResult<()> {
        rule_id(rule.get("id").unwrap_or(&Value::Null))?;
        self.write(Func::UpdateMailRules, &json!({"items": [rule]})).map(drop)
    }

    pub fn remove_mail_rule(&self, id: &Value) -> AppResult<()> {
        rule_id(id)?;
        self.write(Func::RemoveMailRules, &json!({"ids": [id]})).map(drop)
    }

    /// 与相邻规则交换（webmail 的上移/下移）：`user:adjustMailRuleOrder {id, ref, value:0}`。
    pub fn move_mail_rule(&self, id: &Value, neighbour: &Value) -> AppResult<()> {
        rule_id(id)?;
        rule_id(neighbour)?;
        self.write(Func::AdjustMailRuleOrder, &json!({"id": id, "ref": neighbour, "value": 0})).map(drop)
    }

    /// webmail 的开关只发 `{id, disabled}`。
    pub fn set_mail_rule_disabled(&self, id: &Value, disabled: bool) -> AppResult<()> {
        self.update_mail_rule(&json!({"id": id, "disabled": disabled}))
    }

    /// 文件夹里已被某条规则匹配的邮件，新的在前（webmail 保存规则后用
    /// `mbox:listMessages {fid, ruleConditions:'@<id>'}` 列出）。
    pub fn rule_matches(&self, id: &Value, folder_id: &str, offset: i64, limit: i64) -> AppResult<MessagePage> {
        rule_id(id)?;
        if offset < 0 || !(1..=100).contains(&limit) {
            return Err(bad_rule());
        }
        let rule = format!("@{}", plain(Some(id)));
        let payload = json!({
            "fid": fid_value(folder_id), "ruleConditions": rule, "start": offset, "limit": limit, "mode": "count",
            "order": "date", "desc": true, "returnTotal": true, "summaryWindowSize": 0,
        });
        let response = self.read_call(Func::ListMessages, &payload)?;
        let (rows, total) = match response.get("var") {
            Some(Value::Object(v)) => (v.get("messages"), v.get("total")),
            other => (other, response.get("total")),
        };
        let invalid = || AppError::new(ErrorCode::InvalidResponse);
        let rows = rows.and_then(Value::as_array).ok_or_else(invalid)?;
        let total = total.and_then(Value::as_i64).filter(|t| *t >= 0).ok_or_else(invalid)?;
        let items = rows
            .iter()
            .map(|item| {
                let o = item.as_object().filter(|o| o.get("id").and_then(Value::as_str).is_some_and(|s| !s.is_empty()));
                let o = o.ok_or_else(invalid)?;
                let fid = o.get("fid").map_or_else(|| folder_id.to_owned(), |f| plain(Some(f)));
                Ok(summary(o, &fid))
            })
            .collect::<AppResult<Vec<_>>>()?;
        Ok(MessagePage { items, total: Some(total) })
    }

    pub fn auto_reply(&self) -> AppResult<AutoReply> {
        let mut ids: Vec<&str> = AUTOREPLY_ATTRS.to_vec();
        ids.push("time_zone");
        let response = self.read_call(Func::GetAttrs, &json!({"optionalAttrIds": ids}))?;
        let attrs = response.get("var").filter(|v| v.is_object());
        attrs.map(AutoReply::from_server).ok_or_else(|| AppError::new(ErrorCode::InvalidResponse))
    }

    /// 校验并保存自动回复（webmail 的 updateUser：`user:setAttrs {attrs}`），再读回核对。
    pub fn set_auto_reply(&self, view: &AutoReply) -> AppResult<AutoReply> {
        let attrs = view.to_server(&self.account_now()?)?;
        self.write(Func::SetAttrs, &json!({"attrs": attrs}))?;
        let saved = self.auto_reply()?;
        let expected = AutoReply { zone: saved.zone.clone(), ..AutoReply::from_server(&attrs) };
        if saved == expected { Ok(saved) } else { Err(ErrorCode::AutoreplyUnconfirmed.into()) }
    }

    pub fn list_tags(&self, mailbox: &Mailbox) -> AppResult<Vec<Tag>> {
        let response = self.read_call(Func::ListTags, &mailbox.extend(json!({})))?;
        tags_view(response.get("var").filter(|v| !v.is_null()).unwrap_or(&json!([])))
    }

    /// add/update：`[[id, {name, color}]]`；delete：`[id]`（webmail module 91424）。
    pub fn manage_tags(&self, op: TagOp, payload: &[Value]) -> AppResult<()> {
        if payload.is_empty() {
            return Err(ErrorCode::InvalidTag.into());
        }
        let key = match op {
            TagOp::Add => "add",
            TagOp::Update => "update",
            TagOp::Delete => "delete",
        };
        let mut body = Map::new();
        body.insert(key.into(), Value::from(payload.to_vec()));
        self.write(Func::ManageTags, &Value::Object(body)).map(drop)
    }

    /// `mbox:updateMessageTags {ids, add, delete}`。返回去重后的 id。
    pub fn update_message_tags(
        &self,
        ids: &[String],
        add: &[String],
        remove: &[String],
        mailbox: &Mailbox,
    ) -> AppResult<Vec<String>> {
        let mut unique: Vec<String> = Vec::new();
        for id in ids {
            if !unique.contains(id) {
                unique.push(id.clone());
            }
        }
        if unique.is_empty()
            || unique.len() > 100
            || unique.iter().any(String::is_empty)
            || (add.is_empty() && remove.is_empty())
        {
            return Err(ErrorCode::InvalidMailAction.into());
        }
        let mut body = json!({"ids": unique});
        if let Some(m) = body.as_object_mut() {
            if !add.is_empty() {
                m.insert("add".into(), json!(add));
            }
            if !remove.is_empty() {
                m.insert("delete".into(), json!(remove));
            }
        }
        self.write(Func::UpdateMessageTags, &mailbox.extend(body))?;
        Ok(unique)
    }

    /// 某个标签在各文件夹（除已删除）里的邮件，webmail 标签视图的查法。
    pub fn tagged_messages(&self, tag_id: &str, offset: i64, limit: i64) -> AppResult<MessagePage> {
        if offset < 0 || !(1..=100).contains(&limit) {
            return Err(ErrorCode::InvalidPage.into());
        }
        let fids: Vec<Value> = self
            .list_folders(&Mailbox::own())?
            .iter()
            .filter(|f| f.remote_id != TRASH)
            .map(|f| fid_value(&f.remote_id))
            .collect();
        let payload = json!({
            "fids": fids, "skipLockedFolders": true, "tags": [tag_id], "start": offset, "limit": limit, "mode": "count",
            "order": "date", "desc": true, "returnTotal": true, "returnTag": true,
            "summaryWindowSize": crate::client::SUMMARY_WINDOW,
        });
        let response = self.read_call(Func::ListMessages, &payload)?;
        let invalid = || AppError::new(ErrorCode::InvalidResponse);
        let rows = response.get("var").and_then(Value::as_array).ok_or_else(invalid)?;
        let items = rows
            .iter()
            .map(|item| {
                let o = item.as_object().filter(|o| o.get("id").is_some_and(Value::is_string)).ok_or_else(invalid)?;
                let fid = match o.get("fid") {
                    Some(Value::String(s)) => s.clone(),
                    Some(Value::Number(n)) => n.to_string(),
                    _ => return Err(invalid()),
                };
                Ok(summary(o, &fid))
            })
            .collect::<AppResult<Vec<_>>>()?;
        Ok(MessagePage { items, total: response.get("total").and_then(Value::as_i64) })
    }
}

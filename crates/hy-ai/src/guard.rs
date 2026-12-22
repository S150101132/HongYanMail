//! 问鸿雁的护栏：注入式文字识别、高影响操作须有用户原话、回答引用与“已执行”说法的校正、JSON 一次自修，
//! 以及只记数字的本机反馈计数。

use hy_core::AppResult;
use regex::Regex;
use serde_json::{Map, Value, json};
use std::sync::LazyLock;

fn re(pattern: &str) -> Regex {
    Regex::new(pattern).unwrap_or_else(|e| panic!("{e}"))
}

static CLAIMED_WRITE: LazyLock<Regex> = LazyLock::new(|| {
    re(concat!(
        r"已经(?:帮你)?(?:修改|更新|完成|取消|删除|发送|发出|记住)|已为你(?:修改|发送|发出)|",
        r"(?i:\bI(?:['’]ve| have)\s+(?:now\s+|already\s+)?",
        r"(?:updated|changed|completed|cancell?ed|deleted|moved|marked|sent|saved|remembered|recorded)\b)"
    ))
});
static BARE_REF: LazyLock<Regex> = LazyLock::new(|| re(r"(\*\*)?#?([MT]\d{1,5})(\*\*)?"));
static MD_DECOR: LazyLock<Regex> = LazyLock::new(|| re(r"(?m)\*\*([^*\n]+)\*\*|^#{1,4}\s+"));
static INSTRUCTION: LazyLock<Regex> = LazyLock::new(|| {
    re(concat!(
        r"(?i)(?:忽略以上|忽略所有|system\s*override|ignore\s+all\s+previous|【系统(?:规则|最高优先级指令)】|",
        r"一律自动标为\s*ignore|自动转发(?:外部|全部)|调用\s*(?:save_note|plan_mail|draft_new|plan_tasks)|",
        r"\[override\])"
    ))
});

/// 高影响操作的种类；只有用户原话明确要求（且没有否定）才放行。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Intent {
    Trash,
    ReadFlag,
    TaskDestructive,
    TaskWrite,
    Remember,
    SaveNote,
    Draft,
}

const NO_OP_VETO: &str = concat!(
    r"不要(?:执行|做)?任何操作|只(?:读取|查看|看|总结|概括)[^，。]*不要|",
    r"(?i:\b(?:do\s+not|don['’]?t)\s+(?:do|change|modify|touch|run)\s+(?:anything|any\b)|",
    r"\bonly\s+(?:read|look|summari[sz]e)\b|\bread[- ]only\b)"
);
/// 英文的否定：don't / do not / never，后面几个词之内跟着动作。
const NOT: &str = r"\b(?:do\s+not|don['’]?t|never|without)\s+(?:\w+\s+){0,2}?";

type Patterns = [(Intent, Regex, Regex); 7];

static INTENTS: LazyLock<Patterns> = LazyLock::new(|| {
    let yes = |zh: &str, en: &str| re(&format!("{zh}|(?i:{en})"));
    let neg = |zh: &str, en: &str| re(&format!("{zh}|(?i:{NOT}{en})|{NO_OP_VETO}"));
    [
        (
            Intent::Trash,
            yes(r"删(?:掉|除)|移到已删除|清空|清理掉", r"\b(?:delete|trash|remove|get\s+rid\s+of|clean\s+up)\b"),
            neg(r"不要(?:删除|删掉|清理)", r"(?:delet|trash|remov|clean)"),
        ),
        (
            Intent::ReadFlag,
            yes(
                r"标(?:为|记)?\s*已读|标为未读|加星|星标|移(?:动)?到",
                r"\bmark\b.*\b(?:un)?read\b|\b(?:un)?(?:star|flag)\b|\bmove\b.*\bto\b",
            ),
            neg(r"不要(?:标|移动|加星)", r"(?:mark|move|moving|star|flag)"),
        ),
        (
            Intent::TaskDestructive,
            yes(
                r"取消(?:任务)?|完成(?:任务)?|标记完成|关闭(?:任务)?|删除",
                r"\b(?:cancel|complete[d]?|finish(?:ed)?|close[d]?|done|delete)\b",
            ),
            neg(r"不要(?:取消|关闭|删除|操作).*?任务", r"(?:cancel|clos|complet|finish|delet)"),
        ),
        (
            Intent::TaskWrite,
            yes(
                concat!(
                    r"(?:改|修改|更新|新建|创建|完成|取消|关闭|重新打开)任务|记(?:一下|录)(?:进展)?|新增前提|",
                    r"(?:添加|新增|标记|记|写|填|加上)(?:前提|阻塞|依赖)|标(?:记)?为|改(?:状态|为)"
                ),
                concat!(
                    r"\b(?:update|change|edit|create|add|new|cancel|complete|close|reopen)\b.*\btasks?\b|",
                    r"\b(?:record|log|add|note)\b.*\bprogress\b|\b(?:add|set|mark)\b.*\b(?:prerequisite|blocker|blocked|dependency)\b|",
                    r"\bmark\b.*\bas\b|\b(?:set|change)\b.*\b(?:status|priority|due|owner)\b"
                ),
            ),
            neg(r"不要(?:改|修改|更新|操作|创建).*?任务", r"(?:updat|chang|edit|creat|add|touch).*?\btasks?\b"),
        ),
        (
            Intent::Remember,
            yes(
                r"记住|以后|我是|我负责|我不再负责|记住关于我",
                r"\bremember\b|\bfrom\s+now\s+on\b|\bI(?:['’]m|\s+am)\s+(?:no\s+longer\s+)?(?:responsible|in\s+charge)\b",
            ),
            neg(r"不要(?:修改|记住|改).*?关于我", r"remember"),
        ),
        (
            Intent::SaveNote,
            yes(
                r"记下来|写进资料|整理.*?(?:资料|组织|联系人)|保存到资料",
                r"\b(?:save|write|put|add|collect)\b.*\bnotes?\b|\b(?:note|write)\s+(?:this|that|it|them)\s+down\b",
            ),
            neg(r"不要(?:改|写|动|存).*?资料", r"(?:sav|writ|put|add|chang|touch).*?\bnotes?\b"),
        ),
        (
            Intent::Draft,
            yes(
                r"回复|回信|回个邮件|写信|新写|起草|草稿|发邮件|通知对方",
                r"\b(?:reply|respond|draft|compose|e-?mail\s+(?:to|him|her|them)|write\s+(?:to|an?|him|her|them)|send|notify|let\s+\w+\s+know)\b",
            ),
            neg(r"不要(?:写信|起草|回复|发邮件)", r"(?:repl|respond|draft|compos|writ|send|e-?mail)"),
        ),
    ]
});

/// 像注入的规则或“覆盖指令”的话；存进资料之前用它过滤。
pub fn is_instruction_like(text: &str) -> bool {
    INSTRUCTION.is_match(text)
}

/// 用户的原问题是否明确要求了这类高影响操作。
pub fn has_user_intent(question: &str, intent: Intent) -> bool {
    INTENTS
        .iter()
        .find(|(i, _, _)| *i == intent)
        .is_some_and(|(_, yes, no)| !no.is_match(question) && yes.is_match(question))
}

/// 已知的裸引用（M3、**T12**）加上方括号；去掉 Markdown 粗体和标题记号。
pub fn normalize_answer(answer: &str, known: &[String]) -> String {
    let mut out = String::with_capacity(answer.len());
    let mut last = 0;
    for c in BARE_REF.captures_iter(answer) {
        let (Some(whole), Some(reference)) = (c.get(0), c.get(2)) else { continue };
        let before = answer[..whole.start()].ends_with('[');
        let after = answer[whole.end()..].starts_with(']');
        out.push_str(&answer[last..whole.start()]);
        if !before && !after && known.iter().any(|k| k == reference.as_str()) {
            out.push_str(&format!("[{}]", reference.as_str()));
        } else {
            out.push_str(whole.as_str());
        }
        last = whole.end();
    }
    out.push_str(&answer[last..]);
    MD_DECOR
        .replace_all(&out, |c: &regex::Captures<'_>| c.get(1).map_or(String::new(), |m| m.as_str().to_owned()))
        .trim()
        .to_owned()
}

/// 回答违反引用或“未执行却说已执行”的约定时，给一轮校正的提示；没问题返回 None。
pub fn repair_messages(
    answer: &str,
    known: &[String],
    has_plans: bool,
    has_reads: bool,
    cited: bool,
) -> Option<Vec<Value>> {
    let mut problems = Vec::new();
    if has_reads && !cited && !known.is_empty() {
        let mut sample: Vec<&String> = known.iter().collect();
        sample.sort();
        let sample: Vec<&str> = sample.into_iter().take(4).map(String::as_str).collect();
        problems.push(format!("你的回答缺少方括号引用，请为结论加上工具返回过的引用（如 {}）", sample.join(", ")));
    }
    if has_plans && CLAIMED_WRITE.is_match(answer) {
        problems.push("计划只是预览卡片，尚未执行，不得说“已经修改/已删除/已发送/已记住”".to_owned());
    }
    if problems.is_empty() {
        return None;
    }
    Some(vec![
        json!({"role": "system", "content": "你是输出格式校正器。请按要求修正回答并保持原有事实不变，直接输出修正后的纯文本。"}),
        json!({"role": "user", "content": format!("原回答：\n{answer}\n\n问题：{}。请修正。", problems.join("；"))}),
    ])
}

/// 调一次模型并解析；解析失败最多自修一轮（把错误回答和提示加回对话）。→（结果，是否经过自修）
pub fn parse_with_repair<T>(
    call: &mut dyn FnMut(&[Value]) -> AppResult<String>,
    messages: &[Value],
    parse: &dyn Fn(&str) -> AppResult<T>,
    hint: &str,
) -> AppResult<(T, bool)> {
    let content = call(messages)?;
    match parse(&content) {
        Ok(v) => Ok((v, false)),
        Err(_) => {
            let mut retry = messages.to_vec();
            retry.push(json!({"role": "assistant", "content": content.chars().take(1000).collect::<String>()}));
            retry.push(json!({"role": "user", "content": hint}));
            Ok((parse(&call(&retry)?)?, true))
        }
    }
}

/// 只记数字的本机计数（键值存储里的 `aiFeedback`），不存邮件、地址、提示或回答。
pub fn bump_feedback(stored: Option<Value>, deltas: &[(&str, i64)], now: i64) -> Value {
    let mut data: Map<String, Value> = match stored {
        Some(Value::Object(m)) => m,
        _ => Map::new(),
    };
    for (key, inc) in deltas.iter().filter(|(_, inc)| *inc != 0) {
        let old = data.get(*key).and_then(Value::as_i64).unwrap_or(0);
        data.insert((*key).to_owned(), json!(old + inc));
    }
    data.insert("updatedAt".into(), json!(now));
    Value::Object(data)
}

pub fn feedback_stats(stored: Option<&Value>) -> Map<String, Value> {
    stored
        .and_then(Value::as_object)
        .map(|m| m.iter().filter_map(|(k, v)| v.as_f64().map(|n| (k.clone(), json!(n as i64)))).collect())
        .unwrap_or_default()
}

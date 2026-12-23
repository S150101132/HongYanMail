//! 偏好（原 `prefs` / `set_prefs`）：存在账号的加密缓存里；只收认识的键和同类型的值，越界的拉回范围。

use hy_core::error::{AppError, AppResult, ErrorCode};
use serde_json::{Map, Value, json};

const SIGNATURE_IMAGES: usize = 5;
const SIGNATURE_IMAGE_BYTES: usize = 1024 * 1024;
const SIGNATURE_TEXT: usize = 20_000;
const CLOSE_ACTIONS: [&str; 3] = ["", "tray", "quit"];
const UNDO_CHOICES: [i64; 5] = [0, 5, 10, 20, 30];
/// 邮件正文大小（%），与设置页的选项一致。
const ZOOM_CHOICES: [i64; 8] = [80, 90, 100, 110, 125, 150, 175, 200];
const WIDTH_LIMITS: [(&str, i64, i64); 5] = [
    ("sidebarWidth", 180, 400),
    ("listWidth", 280, 900),
    ("ctTreeWidth", 160, 480),
    ("ctListWidth", 240, 720),
    ("tkListWidth", 320, 900),
];

pub fn defaults() -> Map<String, Value> {
    let value = json!({"theme": "system", "signature": "", "pollSeconds": 60, "notify": true, "density": "comfortable", "markReadOnOpen": true,
        "readingPane": "right", "threads": false, "autostart": false, "precheck": true, "sidebarWidth": 232, "listWidth": 400, "undoSeconds": 10, "bodyZoom": 100,
        "ctTreeWidth": 250, "ctListWidth": 340, "tkListWidth": 460, "tagsOpen": false, "sidebarHidden": false, "closeAction": "", "understand": "",
        "listGist": true, "colorAccent": "", "toolbar": "lean", "surface": "glass", "memoryFacts": false, "notesFromMail": true,
        "hiddenFolders": [], "autoSave": {}, "tables": {}, "toldTray": false});
    value.as_object().cloned().unwrap_or_default()
}

fn table_choices(key: &str) -> Option<Vec<Value>> {
    Some(match key {
        "theme" => vec![json!("auto"), json!("business"), json!("compact"), json!("report")],
        "headAlign" => vec![json!("column"), json!("left"), json!("center")],
        "dateAlign" => vec![json!("center"), json!("left"), json!("right")],
        "keepColors" => vec![json!(true), json!(false)],
        _ => return None,
    })
}

/// Python `type(a) is type(b)`：bool 与 int 不同类，int 与 float 不同类。
fn same_type(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => x.is_f64() == y.is_f64(),
        _ => std::mem::discriminant(a) == std::mem::discriminant(b),
    }
}

/// 开机自动启动（宿主提供：注册表说了算，不存在邮箱账号的偏好里）。
pub trait Autostart: Send + Sync {
    fn enabled(&self) -> bool;
    /// 改完之后的真实状态（公司策略可能不许改）。
    fn set(&self, on: bool) -> bool;
}

/// 存着的偏好补上默认值（只留认识的键）。
pub fn read(stored: Option<Map<String, Value>>) -> Map<String, Value> {
    let mut prefs = defaults();
    for (k, v) in stored.unwrap_or_default() {
        if prefs.contains_key(&k) {
            prefs.insert(k, v);
        }
    }
    prefs
}

/// 签名里的图片和文字在限额内（文字不算图片）。
pub fn check_signature(signature: &str) -> AppResult<()> {
    let (template, images) =
        hy_mime::outgoing::extract_inline(signature).map_err(|_| AppError::new(ErrorCode::InvalidSignature))?;
    if images.len() > SIGNATURE_IMAGES
        || images.iter().map(|i| i.payload.len()).sum::<usize>() > SIGNATURE_IMAGE_BYTES
        || template.chars().count() > SIGNATURE_TEXT
    {
        return Err(AppError::new(ErrorCode::SignatureTooLarge));
    }
    Ok(())
}

/// 把页面送来的值合进当前偏好并校正。
pub fn merge(current: Map<String, Value>, values: &Map<String, Value>) -> AppResult<Map<String, Value>> {
    let defaults = defaults();
    let mut prefs = current;
    for (k, v) in values {
        if defaults.get(k).is_some_and(|d| same_type(d, v)) {
            prefs.insert(k.clone(), v.clone());
        }
    }
    let int = |p: &Map<String, Value>, k: &str| {
        p.get(k).and_then(|v| v.as_i64().or_else(|| v.as_f64().map(|f| f as i64))).unwrap_or(0)
    };
    let text = |p: &Map<String, Value>, k: &str| p.get(k).and_then(Value::as_str).unwrap_or_default().to_owned();
    prefs.insert("pollSeconds".into(), json!(int(&prefs, "pollSeconds").clamp(30, 3600)));
    check_signature(&text(&prefs, "signature"))?;
    let pick = |p: &mut Map<String, Value>, k: &str, allowed: &[&str], fallback: &str| {
        if !allowed.contains(&text(p, k).as_str()) {
            p.insert(k.into(), json!(fallback));
        }
    };
    pick(&mut prefs, "closeAction", &CLOSE_ACTIONS, "");
    pick(&mut prefs, "understand", &["", "on", "off"], "");
    pick(&mut prefs, "toolbar", &["lean", "full"], "lean");
    pick(&mut prefs, "surface", &["standard", "glass"], "glass");
    let accent = text(&prefs, "colorAccent");
    let valid = accent.len() == 7 && accent.starts_with('#') && accent[1..].chars().all(|c| c.is_ascii_hexdigit());
    prefs.insert("colorAccent".into(), json!(if valid { accent.to_lowercase() } else { String::new() }));
    for (k, choices) in [("undoSeconds", &UNDO_CHOICES[..]), ("bodyZoom", &ZOOM_CHOICES[..])] {
        if !choices.contains(&int(&prefs, k)) || prefs.get(k).is_some_and(|v| !v.is_i64()) {
            prefs.insert(k.into(), defaults[k].clone());
        }
    }
    for (k, low, high) in WIDTH_LIMITS {
        prefs.insert(k.into(), json!(int(&prefs, k).clamp(low, high)));
    }
    let tables: Map<String, Value> = prefs
        .get("tables")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter(|(k, v)| table_choices(k).is_some_and(|c| c.contains(v) && same_type(&c[0], v)))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    prefs.insert("tables".into(), Value::Object(tables));
    let mut hidden: Vec<String> = Vec::new();
    for v in prefs.get("hiddenFolders").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str) {
        if (1..=200).contains(&v.chars().count()) && !hidden.iter().any(|h| h == v) {
            hidden.push(v.to_owned());
        }
    }
    hidden.truncate(300);
    prefs.insert("hiddenFolders".into(), json!(hidden));
    let saves: Map<String, Value> = prefs
        .get("autoSave")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter(|(k, v)| {
            (1..=200).contains(&k.chars().count())
                && v.as_str()
                    .is_some_and(|p| (1..=240).contains(&p.chars().count()) && std::path::Path::new(p).is_absolute())
        })
        .take(20)
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    prefs.insert("autoSave".into(), Value::Object(saves));
    Ok(prefs)
}

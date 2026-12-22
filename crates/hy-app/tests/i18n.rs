//! 中英双语（ADR-0006）：界面代码里的 `T('…')`、T`…` 和 index.html 的静态中文都要有英文；译文没有多余的、
//! 占位符一致；已经译过的界面文件里，中文要么包在 T 里，要么列在 `fixtures/chinese_only.txt`（不给人看的，或就该是中文的）。

use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

const WEB: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../web");
/// 后端给的固定中文，界面用 `T(变量)` 换成英文：系统文件夹名、通讯录分组。功能清单（usage.rs）另外按源码核对。
const FROM_BACKEND: [&str; 9] =
    ["草稿箱", "已发送", "垃圾邮件", "病毒邮件", "病毒文件夹", "个人邮箱", "未完成任务", "已完成任务", "已取消任务"];

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn chinese(text: &str) -> bool {
    // 汉字，和全角标点（、。「」（），：；？！）：英文界面里两样都不该出现。
    text.chars().any(|c| matches!(c, '\u{4e00}'..='\u{9fff}' | '\u{3001}'..='\u{300f}' | '\u{ff01}'..='\u{ff1f}'))
}

fn dictionary() -> BTreeMap<String, String> {
    let text = read(&Path::new(WEB).join("i18n/en.js"));
    let (from, to) = (text.find("{\n").unwrap_or(0), text.rfind('}').map_or(0, |i| i + 1));
    let map: Map<String, Value> = serde_json::from_str(&text[from..to]).unwrap_or_else(|e| panic!("i18n/en.js: {e}"));
    map.into_iter().map(|(k, v)| (k, v.as_str().unwrap_or_default().to_owned())).collect()
}

/// 界面脚本（名字用 `/` 分隔），不含字典本身。
fn scripts() -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut dirs = vec![PathBuf::from(WEB)];
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(&dir).unwrap_or_else(|e| panic!("{e}")).flatten() {
            let path = entry.path();
            let name = path.strip_prefix(WEB).unwrap_or(&path).to_string_lossy().replace('\\', "/");
            if path.is_dir() {
                dirs.push(path);
            } else if name.ends_with(".js") && !name.starts_with("i18n") {
                out.push((name, read(&path)));
            }
        }
    }
    out
}

/// 单引号字符串：从开引号后面读到收引号，返回（内容，收引号后的位置）。
fn quoted(s: &[char], mut i: usize) -> (String, usize) {
    let mut out = String::new();
    while i < s.len() && s[i] != '\'' {
        if s[i] == '\\' {
            i += 1;
            out.push(if s[i] == 'n' { '\n' } else { s[i] });
        } else {
            out.push(s[i]);
        }
        i += 1;
    }
    (out, i + 1)
}

/// 模板串：键里 `${…}` 换成 `{0}` `{1}`…；内插的代码另外交回去再扫（里面可能还有 T）。
fn template(s: &[char], mut i: usize) -> (String, Vec<String>, usize) {
    let (mut key, mut inner) = (String::new(), Vec::new());
    while i < s.len() && s[i] != '`' {
        if s[i] == '\\' {
            i += 1;
            key.push(if s[i] == 'n' { '\n' } else { s[i] });
            i += 1;
        } else if s[i] == '$' && s.get(i + 1) == Some(&'{') {
            let start = i + 2;
            i = start;
            let mut depth = 1;
            while depth > 0 {
                match s[i] {
                    '{' => depth += 1,
                    '}' => depth -= 1,
                    '\'' => i = quoted(s, i + 1).1 - 1,
                    '`' => i = template(s, i + 1).2 - 1,
                    _ => {}
                }
                i += 1;
            }
            key.push_str(&format!("{{{}}}", inner.len()));
            inner.push(s[start..i - 1].iter().collect());
        } else {
            key.push(s[i]);
            i += 1;
        }
    }
    (key, inner, i + 1)
}

/// 一段代码里的 T 键，和去掉这些 T 之后剩下的代码。
fn scan(code: &str, keys: &mut BTreeSet<String>) -> String {
    let s: Vec<char> = code.chars().collect();
    let (mut rest, mut i) = (String::new(), 0);
    while i < s.len() {
        let call = s[i] == 'T' && (i == 0 || !(s[i - 1].is_alphanumeric() || matches!(s[i - 1], '_' | '.' | '$')));
        if call && s.get(i + 1) == Some(&'(') && s.get(i + 2) == Some(&'\'') {
            let (key, next) = quoted(&s, i + 3);
            keys.insert(key);
            i = next;
        } else if call && s.get(i + 1) == Some(&'`') {
            let (key, inner, next) = template(&s, i + 2);
            keys.insert(key);
            for part in inner {
                rest.push_str(&scan(&part, keys));
            }
            i = next;
        } else {
            rest.push(s[i]);
            i += 1;
        }
    }
    rest
}

fn strip_comments(code: &str) -> String {
    let mut out = String::new();
    let mut block = false;
    for line in code.lines() {
        let mut line = line;
        if block {
            let Some(end) = line.find("*/") else { continue };
            line = &line[end + 2..];
            block = false;
        }
        if let Some(start) = line.find("/*") {
            block = !line[start..].contains("*/");
            line = &line[..start];
        }
        let end = [" // ", " //\t"].iter().filter_map(|m| line.find(m)).min();
        let line = if line.trim_start().starts_with("//") { "" } else { end.map_or(line, |e| &line[..e]) };
        out.push_str(line);
        out.push('\n');
    }
    out
}

/// index.html 里会显示的中文：文字节点和 i18n.js 处理的那几个属性；`translate="no"` 的不算。
fn page_text() -> BTreeSet<String> {
    let html = read(&Path::new(WEB).join("index.html"));
    let mut out = BTreeSet::new();
    let mut skip = false;
    for piece in html.split('<').skip(1) {
        if piece.starts_with("!--") {
            continue;
        }
        let Some((tag, text)) = piece.split_once('>') else { continue };
        if tag.contains("translate=\"no\"") {
            skip = true;
        }
        if !skip {
            for name in ["title", "placeholder", "aria-label", "data-label", "data-empty"] {
                if let Some((_, value)) = tag.split_once(&format!(" {name}=\"")) {
                    out.insert(value.split('"').next().unwrap_or_default().trim().to_owned());
                }
            }
            out.insert(text.split_whitespace().collect::<Vec<_>>().join(" "));
        }
        if tag == "/label" {
            skip = false;
        }
    }
    out.into_iter()
        .filter(|t| chinese(t))
        .map(|t| t.replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&"))
        .collect()
}

fn placeholders(text: &str) -> BTreeSet<char> {
    text.split('{').skip(1).filter_map(|p| p.chars().next()).filter(char::is_ascii_digit).collect()
}

#[test]
fn every_text_has_an_english_entry_and_no_entry_is_unused() {
    let english = dictionary();
    let mut keys = page_text();
    for (_, code) in scripts() {
        scan(&code, &mut keys);
    }
    let missing: Vec<_> = keys.iter().filter(|k| chinese(k) && !english.contains_key(*k)).collect();
    assert!(missing.is_empty(), "web/i18n/en.js 缺译文，补上：{missing:#?}");
    let usage = read(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src/usage.rs"));
    let unused: Vec<_> = english
        .keys()
        .filter(|k| !keys.contains(*k) && !FROM_BACKEND.contains(&k.as_str()) && !usage.contains(&format!("\"{k}\"")))
        .collect();
    assert!(unused.is_empty(), "web/i18n/en.js 里没人用的译文，删掉：{unused:#?}");
}

#[test]
fn translations_keep_the_placeholders() {
    let broken: Vec<_> = dictionary()
        .into_iter()
        .filter(|(zh, en)| en.trim().is_empty() || placeholders(zh) != placeholders(en))
        .collect();
    assert!(broken.is_empty(), "译文为空，或和原句的 {{0}} {{1}} 对不上：{broken:#?}");
}

#[test]
fn translated_files_have_no_bare_chinese() {
    let allowed = read(&Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/chinese_only.txt"));
    let allowed: Vec<&str> = allowed.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).collect();
    let mut bare = Vec::new();
    for (name, code) in scripts() {
        let mut rest = scan(&strip_comments(&code), &mut BTreeSet::new());
        let prefix = format!("{name} = ");
        for word in allowed.iter().filter_map(|a| a.strip_prefix(&prefix)) {
            rest = rest.replace(&format!("'{word}'"), "''");
        }
        for line in rest.lines().map(str::trim).filter(|l| chinese(l)) {
            let entry = format!("{name}: {line}");
            if !allowed.iter().any(|a| entry.starts_with(a)) {
                bare.push(entry);
            }
        }
    }
    assert!(bare.is_empty(), "这些中文没包在 T(…) 里；不给人看的加进 fixtures/chinese_only.txt：\n{}", bare.join("\n"));
}

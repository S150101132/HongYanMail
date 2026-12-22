//! 界面文字检查（ADR-0006）：代码里的中文字符串要么用 `pick(中, 英)` / `say!(中, 英)` 给出两种语言，
//! 要么所在文件登记在 architecture.toml 的 `[chinese_text]`，写明为什么不是界面文字。

use std::path::Path;

fn is_chinese(c: char) -> bool {
    matches!(c, '\u{3001}'..='\u{300f}' | '\u{4e00}'..='\u{9fff}' | '\u{ff01}'..='\u{ff1f}')
}

/// 字符串是不是双语写法的参数：前面紧跟 `pick(` 或 `say!(`。
fn bilingual(before: &str) -> bool {
    let before = before.trim_end();
    before.ends_with("pick(") || before.ends_with("say!(")
}

/// 源码里只有中文的字符串：（行号，内容）。跳过注释和文件末尾的测试模块。
pub fn literals(source: &str) -> Vec<(usize, String)> {
    let source = source.split("#[cfg(test)]\nmod ").next().unwrap_or_default();
    let (mut found, mut at) = (Vec::new(), 0);
    let line = |at: usize| source[..at].matches('\n').count() + 1;
    while let Some(c) = source[at..].chars().next() {
        let rest = &source[at..];
        if rest.starts_with("//") {
            at += rest.find('\n').unwrap_or(rest.len());
        } else if rest.starts_with("/*") {
            at += rest.find("*/").map_or(rest.len(), |n| n + 2);
        } else if let Some((open, close)) = raw_string(source, at) {
            let len = rest[open..].find(&close).unwrap_or(rest.len() - open);
            let text = &rest[open..open + len];
            if text.contains(is_chinese) && !bilingual(&source[..at]) {
                found.push((line(at), text.to_owned()));
            }
            at = (at + open + len + close.len()).min(source.len());
        } else if c == '"' {
            let mut escaped = false;
            let len = rest[1..]
                .find(|c: char| {
                    let end = c == '"' && !escaped;
                    escaped = c == '\\' && !escaped;
                    end
                })
                .unwrap_or(rest.len() - 1);
            let text = &rest[1..=len];
            if text.contains(is_chinese) && !bilingual(&source[..at]) {
                found.push((line(at), text.to_owned()));
            }
            at = (at + len + 2).min(source.len());
        } else if c == '\'' {
            at += char_literal(rest).unwrap_or(1);
        } else {
            at += c.len_utf8();
        }
    }
    found
}

/// `r"`、`r#"`、`br"` 开头：（开头长度，结束标记）。
fn raw_string(source: &str, at: usize) -> Option<(usize, String)> {
    let rest = &source[at..];
    let body = rest.strip_prefix("br").or_else(|| rest.strip_prefix("cr")).or_else(|| rest.strip_prefix('r'))?;
    if source[..at].ends_with(|c: char| c.is_alphanumeric() || c == '_') {
        return None;
    }
    let hashes = body.chars().take_while(|c| *c == '#').count();
    body[hashes..].starts_with('"').then(|| (rest.len() - body.len() + hashes + 1, format!("\"{}", "#".repeat(hashes))))
}

/// 字符字面量的长度；生命周期（`'a`）没有收尾的引号，返回 None。单个字符都是解析用的，不算界面文字。
fn char_literal(rest: &str) -> Option<usize> {
    let body = &rest[1..];
    if body.starts_with('\\') {
        return body[2..].find('\'').map(|n| n + 4);
    }
    let c = body.chars().next()?;
    body[c.len_utf8()..].starts_with('\'').then(|| c.len_utf8() + 2)
}

/// `allowed`：登记的文件（或以 `/` 结尾的目录）。登记了却已经没有中文的也报，免得名单越积越长。
pub fn check(files: &[(String, String)], allowed: &[String], problems: &mut Vec<String>) {
    let covers =
        |entry: &String, file: &str| entry == file || (entry.ends_with('/') && file.starts_with(entry.as_str()));
    let mut used = vec![false; allowed.len()];
    for (file, source) in files.iter().filter(|(f, _)| f.contains("/src/")) {
        let found = literals(source);
        let Some((line, text)) = found.first() else { continue };
        if let Some(n) = allowed.iter().position(|a| covers(a, file)) {
            used[n] = true;
            continue;
        }
        let shown: String = text.chars().take(30).collect();
        problems.push(format!(
            "`{file}:{line}` has Chinese-only text \"{shown}\" ({} in the file): if people see it, give both languages with hy_core::i18n::pick(zh, en) or say!(zh, en); if it is a prompt, a recognition pattern or stored data, list the file under [chinese_text] in architecture.toml with the reason",
            found.len()
        ));
    }
    for (entry, _) in allowed.iter().zip(used).filter(|(_, u)| !u) {
        problems.push(format!(
            "architecture.toml [chinese_text] lists `{entry}`, which has no Chinese-only text any more: remove it"
        ));
    }
}

/// 工作区 crates 下的全部 Rust 源文件：（相对路径，内容）。
pub fn sources(root: &Path) -> Vec<(String, String)> {
    let (mut stack, mut files) = (vec![root.join("crates")], Vec::new());
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|e| e == "rs") {
                let rel = path.strip_prefix(root).unwrap_or(&path).to_string_lossy().replace('\\', "/");
                files.push((rel, std::fs::read_to_string(&path).unwrap_or_default().replace("\r\n", "\n")));
            }
        }
    }
    files.sort();
    files
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_only_chinese_that_is_not_bilingual() {
        let source = r##"
// "注释"
fn f<'a>(x: &'a str) { pick("中", "en"); say!(
    "共 {n} 封", "{n}"); let q = '"'; let e = "a\"b"; g("漏了"); h(r#"原"样"#); let c = '，'; }
#[cfg(test)]
mod tests { const T: &str = "测试"; }
"##;
        assert_eq!(literals(source), [(4, "漏了".to_owned()), (4, "原\"样".to_owned())]);
    }

    #[test]
    fn reports_new_text_and_stale_entries() {
        let file = |name: &str, text: &str| (format!("crates/a/src/{name}.rs"), format!("f(\"{text}\")"));
        let mut problems = Vec::new();
        check(
            &[file("new", "新"), file("ok", "提示"), file("en", "x")],
            &["crates/a/src/ok.rs".into(), "crates/a/src/en.rs".into()],
            &mut problems,
        );
        assert_eq!(problems.len(), 2);
        assert!(problems[0].contains("new.rs:1") && problems[1].contains("en.rs"));
    }
}

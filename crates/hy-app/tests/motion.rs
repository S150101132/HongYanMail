//! 动效只有一套语言：时长和曲线都用 style.css 里的变量，动画都由 web/motion.js 播。
use std::{fs, path::PathBuf};

fn web(name: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../web").join(name);
    fs::read_to_string(path).unwrap_or_else(|e| panic!("{name}: {e}"))
}

/// 每条 `prop: value;`（去掉注释），连同行号。
fn declarations(css: &str) -> Vec<(usize, String, String)> {
    let mut plain = String::new();
    let mut rest = css;
    while let Some(at) = rest.find("/*") {
        plain.push_str(&rest[..at]);
        let end = rest[at..].find("*/").map_or(rest.len(), |e| at + e + 2);
        plain.extend(rest[at..end].chars().filter(|c| *c == '\n'));
        rest = &rest[end..];
    }
    plain.push_str(rest);
    let mut out = Vec::new();
    let (mut start, mut line) = (0, 1);
    for (i, c) in plain.char_indices() {
        if matches!(c, ';' | '{' | '}') {
            if let Some((prop, value)) = plain[start..i].split_once(':') {
                out.push((line, prop.trim().to_owned(), value.trim().to_owned()));
            }
            start = i + 1;
        }
        if c == '\n' {
            line += 1;
        }
    }
    out
}

/// 直接写死的时间（`.2s`、`150ms`），`0s` 除外。
fn literal_time(value: &str) -> bool {
    value.split([' ', ',', '(', ')']).any(|w| {
        w.strip_suffix("ms")
            .or_else(|| w.strip_suffix('s'))
            .and_then(|n| n.parse::<f64>().ok())
            .is_some_and(|n| n != 0.0)
    })
}

#[test]
fn styles_use_the_motion_tokens() {
    let mut bad = Vec::new();
    for (line, prop, value) in declarations(&web("style.css")) {
        if !(prop.starts_with("transition") || prop.starts_with("animation")) || prop.ends_with("delay") {
            continue;
        }
        if literal_time(&value) || value.contains("cubic-bezier") || value.contains("ease-in-out") {
            bad.push(format!("第 {line} 行 {prop}: {value} —— 时长用 var(--t-*)，曲线用 var(--ease-*)"));
        }
        let layout = ["height ", "width ", "padding ", "margin ", "top ", "left "];
        let moves = value.split(',').any(|v| layout.iter().any(|p| v.trim().starts_with(p)));
        // 滑块的宽高是它自己的，不挤别人；<details> 只能这样开合。
        if prop == "transition" && moves && !value.contains("--ease-spring") && !value.contains("content-visibility") {
            bad.push(format!("第 {line} 行 {prop}: {value} —— 每帧都要重排：改用 MOTION.shift / MOTION.toggle"));
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

#[test]
fn only_motion_js_plays_animations() {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../web");
    let mut bad = Vec::new();
    for file in fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = file.file_name().to_string_lossy().into_owned();
        if !name.ends_with(".js") || name == "motion.js" {
            continue;
        }
        for (i, line) in web(&name).lines().enumerate() {
            if [".animate(", "startViewTransition(", "style.transition"].iter().any(|w| line.contains(w)) {
                bad.push(format!("web/{name}:{} 改用 MOTION 里的函数（motion.js）", i + 1));
            }
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

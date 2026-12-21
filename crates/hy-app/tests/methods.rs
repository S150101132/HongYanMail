//! 原系统 bridge 的每个后端方法（fixtures/bridge_methods.txt，契约快照）要么已接入，要么列在
//! `pending_methods.txt` 里（尚未接入，按领域逐批接）。接入一个就必须从清单里删掉，清单只会变短。
//! 界面里写死的 api('…') 方法名也必须在契约里（后端方法或宿主的 native 方法）。

#[path = "../../hy-mail/tests/common/mod.rs"]
mod common;

use common::{Identity, Scratch};
use hy_app::App;
use hy_core::error::{AppError, ErrorCode};
use serde_json::Map;
use std::collections::BTreeSet;
use std::sync::Arc;

fn listed(file: &str) -> BTreeSet<String> {
    std::fs::read_to_string(file)
        .unwrap_or_else(|e| panic!("{file}: {e}"))
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(str::to_owned)
        .collect()
}

fn page_methods() -> BTreeSet<String> {
    let web = concat!(env!("CARGO_MANIFEST_DIR"), "/../../web");
    let mut names = BTreeSet::new();
    let mut dirs = vec![std::path::PathBuf::from(web)];
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(&dir).unwrap_or_else(|e| panic!("{e}")).flatten() {
            let path = entry.path();
            if path.is_dir() {
                dirs.push(path);
            } else if path.extension().is_some_and(|e| e == "js") {
                let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{e}"));
                for piece in text.split("api('").skip(1) {
                    let name: String = piece.chars().take_while(char::is_ascii_alphanumeric).collect();
                    if piece[name.len()..].starts_with('\'') && !name.is_empty() {
                        names.insert(name);
                    }
                }
            }
        }
    }
    names
}

#[test]
fn every_page_method_is_handled_or_listed_as_pending() {
    let scratch = Scratch::new("methods");
    let app = App::new(&scratch.0, Arc::new(Identity), Box::new(|_| Err(AppError::new(ErrorCode::NetworkError))))
        .unwrap_or_else(|e| panic!("{e:?}"));
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/");
    let pending = listed(&format!("{dir}pending_methods.txt"));
    let bridge = listed(&format!("{dir}fixtures/bridge_methods.txt"));
    let native = listed(&format!("{dir}fixtures/native_methods.txt"));
    let unknown: Vec<String> =
        page_methods().into_iter().filter(|m| !bridge.contains(m) && !native.contains(m)).collect();
    assert!(unknown.is_empty(), "界面调用了契约里没有的方法：{unknown:?}");
    let stale: Vec<&String> = pending.iter().filter(|m| !bridge.contains(*m)).collect();
    assert!(stale.is_empty(), "pending_methods.txt 里有契约里没有的方法：{stale:?}");
    let mut missing = Vec::new();
    let mut done = Vec::new();
    for name in bridge {
        let handled = !matches!(app.call(&name, &Map::new()), Err(e) if e.code == ErrorCode::OperationNotAllowed);
        match (handled, pending.contains(&name)) {
            (false, false) => missing.push(name),
            (true, true) => done.push(name),
            _ => {}
        }
    }
    assert!(missing.is_empty(), "这些后端方法既没接入也不在 pending_methods.txt：{missing:?}");
    assert!(done.is_empty(), "这些方法已接入，请从 pending_methods.txt 删掉：{done:?}");
}

/// 试隐藏一个功能时，原系统在后端也跳过它（如共享邮箱不再轮询）。这样的检查一个都不能漏：
/// 漏了的话界面藏起来了，后台却照做。新功能的检查加到 fixtures/hidden_checks.txt。
#[test]
fn every_hidden_feature_is_checked_in_the_backend() {
    let src = concat!(env!("CARGO_MANIFEST_DIR"), "/src");
    let mut code = String::new();
    for entry in std::fs::read_dir(src).unwrap_or_else(|e| panic!("{e}")).flatten() {
        code.push_str(&std::fs::read_to_string(entry.path()).unwrap_or_default());
    }
    let wanted = listed(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/hidden_checks.txt"));
    let missing: Vec<&String> =
        wanted.iter().filter(|l| !l.ends_with(" pending") && !code.contains(&format!("is_hidden(\"{l}\")"))).collect();
    assert!(missing.is_empty(), "后端没有检查这些试隐藏的功能，加上 self.usage.is_hidden(\"…\")：{missing:?}");
}

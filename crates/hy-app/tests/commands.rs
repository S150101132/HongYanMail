//! Ctrl+K 认的中文和英文搜索说法（web/commands.js 前半段是不碰页面的纯函数，用 node 跑）。
#![allow(clippy::print_stderr)] // 说明为什么跳过。

use std::path::Path;
use std::process::Command;

#[test]
fn search_phrases_are_read_in_both_languages() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let run = Command::new("node").arg(root.join("tests/fixtures/commands.js")).arg(root.join("../../web")).output();
    let Ok(out) = run else {
        eprintln!("跳过：没有安装 node，Ctrl+K 的搜索说法没有检查");
        return;
    };
    assert!(out.status.success(), "{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
}

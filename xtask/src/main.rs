//! `cargo xtask check`：把已确立的架构规范变成机器检查。
//!
//! 规则的唯一来源是仓库根的 `architecture.toml`。失败信息说明怎么修。

#![allow(clippy::print_stdout, clippy::print_stderr)]

mod chinese;

use serde::Deserialize;
use std::collections::BTreeMap;
use std::process::{Command, ExitCode};

#[derive(Deserialize)]
struct Architecture {
    crates: BTreeMap<String, CrateRule>,
    #[serde(default)]
    forbidden: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    unsafe_code: FileRule,
    #[serde(default)]
    chinese_text: FileRule,
}

#[derive(Deserialize, Default)]
struct FileRule {
    #[serde(default)]
    allowed: Vec<String>,
}

#[derive(Deserialize)]
struct CrateRule {
    layer: u32,
    #[allow(dead_code)]
    role: String,
}

#[derive(Deserialize)]
struct Metadata {
    packages: Vec<Package>,
    workspace_members: Vec<String>,
}

#[derive(Deserialize)]
struct Package {
    id: String,
    name: String,
    dependencies: Vec<Dependency>,
}

#[derive(Deserialize)]
struct Dependency {
    name: String,
    kind: Option<String>,
    path: Option<String>,
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("check") => match check() {
            Ok(()) => {
                println!("architecture: ok");
                ExitCode::SUCCESS
            }
            Err(problems) => {
                for p in &problems {
                    eprintln!("architecture: {p}");
                }
                ExitCode::FAILURE
            }
        },
        _ => {
            eprintln!("usage: cargo xtask check");
            ExitCode::from(2)
        }
    }
}

fn check() -> Result<(), Vec<String>> {
    let root = std::env::var("CARGO_MANIFEST_DIR").map_or_else(|_| ".".into(), |d| format!("{d}/.."));
    let arch_text = std::fs::read_to_string(format!("{root}/architecture.toml"))
        .map_err(|e| vec![format!("cannot read architecture.toml: {e}")])?;
    let arch: Architecture =
        toml::from_str(&arch_text).map_err(|e| vec![format!("architecture.toml is invalid: {e}")])?;
    let out = Command::new(std::env::var("CARGO").unwrap_or_else(|_| "cargo".into()))
        .args(["metadata", "--format-version", "1", "--no-deps", "--manifest-path"])
        .arg(format!("{root}/Cargo.toml"))
        .output()
        .map_err(|e| vec![format!("cargo metadata failed: {e}")])?;
    let meta: Metadata =
        serde_json::from_slice(&out.stdout).map_err(|e| vec![format!("cargo metadata output: {e}")])?;
    let mut problems = Vec::new();
    let members: Vec<&Package> = meta.packages.iter().filter(|p| meta.workspace_members.contains(&p.id)).collect();
    for pkg in &members {
        let Some(rule) = arch.crates.get(&pkg.name) else {
            problems.push(format!(
                "crate `{}` is not registered: add [crates.{}] with a layer and role to architecture.toml",
                pkg.name, pkg.name
            ));
            continue;
        };
        for dep in pkg.dependencies.iter().filter(|d| d.kind.as_deref() != Some("dev")) {
            if dep.path.is_some() {
                match arch.crates.get(&dep.name) {
                    Some(target) if target.layer < rule.layer => {}
                    Some(target) => problems.push(format!(
                        "`{}` (layer {}) depends on `{}` (layer {}): dependencies must point to a lower layer; move the shared code down or invert the dependency with a trait",
                        pkg.name, rule.layer, dep.name, target.layer
                    )),
                    None => problems.push(format!("`{}` depends on unregistered workspace crate `{}`", pkg.name, dep.name)),
                }
            }
            for (max_layer, names) in &arch.forbidden {
                let max: u32 = max_layer.parse().unwrap_or(0);
                if rule.layer <= max && names.contains(&dep.name) {
                    problems.push(format!(
                        "`{}` (layer {}) must not depend on `{}`: layers <= {max} stay free of I/O and frameworks; put that code in a higher-layer crate",
                        pkg.name, rule.layer, dep.name
                    ));
                }
            }
        }
    }
    let files = chinese::sources(std::path::Path::new(&root));
    check_unsafe(&files, &arch.unsafe_code.allowed, &mut problems);
    check_batch(std::path::Path::new(&root), &mut problems);
    chinese::check(&files, &arch.chinese_text.allowed, &mut problems);
    for name in arch.crates.keys() {
        if !members.iter().any(|p| &p.name == name) {
            problems.push(format!("architecture.toml lists `{name}`, which is not a workspace crate: remove it"));
        }
    }
    if problems.is_empty() { Ok(()) } else { Err(problems) }
}

/// cmd 按系统代码页读批处理：中文 Windows 上 UTF-8 的中文会把后面的命令弄坏；换行必须是 CRLF，否则找不到标签。
fn check_batch(root: &std::path::Path, problems: &mut Vec<String>) {
    for dir in [root.to_path_buf(), root.join("packaging")] {
        for path in std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()) {
            if path.extension().is_none_or(|e| e != "cmd") {
                continue;
            }
            let bytes = std::fs::read(&path).unwrap_or_default();
            let text = String::from_utf8_lossy(&bytes);
            if !bytes.is_ascii() || text.matches('\n').count() != text.matches("\r\n").count() {
                problems.push(format!(
                    "`{}` must be ASCII with CRLF line ends, or cmd.exe misreads it: write its comments in English",
                    path.display()
                ));
            }
        }
    }
}

/// `unsafe` 只允许出现在 architecture.toml 登记的文件里（工作区 lint 已 deny，这里防止随手 allow）。
fn check_unsafe(files: &[(String, String)], allowed: &[String], problems: &mut Vec<String>) {
    for (rel, text) in files {
        let uses = text.contains("allow(unsafe_code)") || text.contains("unsafe {") || text.contains("unsafe fn");
        if uses && !allowed.contains(rel) {
            problems.push(format!(
                "`{rel}` uses unsafe code: keep unsafe in the files listed under [unsafe_code] allowed in architecture.toml, or add this file there with a reason"
            ));
        }
    }
}

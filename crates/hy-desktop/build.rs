//! 把程序图标和版本信息编进 hongyan.exe（MinGW 的 windres，GNU 工具链本来就要它）。

use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=hongyan.ico");
    println!("cargo:rerun-if-changed=build.rs");
    let var = |k: &str| std::env::var(k).unwrap_or_default();
    if var("CARGO_CFG_TARGET_OS") != "windows" || var("CARGO_CFG_TARGET_ENV") != "gnu" {
        return;
    }
    let (out, version) = (PathBuf::from(var("OUT_DIR")), var("CARGO_PKG_VERSION"));
    let numbers: Vec<&str> = version.split(['.', '-', '+']).take(3).collect();
    let icon = PathBuf::from(var("CARGO_MANIFEST_DIR")).join("hongyan.ico").display().to_string().replace('\\', "/");
    // 产品名用 \x 写法，不靠 windres 猜编码：鸿雁 = U+9E3F U+96C1。
    let script = format!(
        "1 ICON \"{icon}\"\n1 VERSIONINFO\nFILEVERSION {n},0\nPRODUCTVERSION {n},0\nBEGIN\n BLOCK \"StringFileInfo\"\n BEGIN\n  BLOCK \"080404B0\"\n  BEGIN\n   VALUE \"ProductName\", L\"\\x9E3F\\x96C1\"\n   VALUE \"FileDescription\", L\"\\x9E3F\\x96C1\"\n   VALUE \"ProductVersion\", \"{version}\"\n   VALUE \"FileVersion\", \"{version}\"\n  END\n END\n BLOCK \"VarFileInfo\"\n BEGIN\n  VALUE \"Translation\", 0x804, 1200\n END\nEND\n",
        n = numbers.join(","),
    );
    let (source, object) = (out.join("hongyan.rc"), out.join("hongyan.res.o"));
    let done = std::fs::write(&source, script).is_ok()
        && Command::new("windres")
            .arg(&source)
            .args(["-O", "coff", "-o"])
            .arg(&object)
            .status()
            .is_ok_and(|s| s.success());
    if done {
        println!("cargo:rustc-link-arg-bins={}", object.display());
    } else {
        println!("cargo:warning=windres failed: hongyan.exe is built without its icon (MinGW bin must be on PATH)");
    }
}

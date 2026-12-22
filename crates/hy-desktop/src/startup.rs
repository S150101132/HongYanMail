//! 注册表里和这个程序有关的两处：开机自动启动（HKCU Run，和原系统同一个名字），
//! 以及 Windows 11 记着的「托盘收下了哪些程序的图标」（只读）。

use std::path::Path;
use windows_registry::CURRENT_USER;

const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
/// packaging/hongyan.iss 卸载时也按这个名字删。
const NAME: &str = "Hongyan";
const ICONS: &str = r"Control Panel\NotifyIconSettings";

/// 注册表说了算：设置跟着 Windows 账号，不跟邮箱账号。
#[derive(Debug)]
pub struct Autostart {
    key: String,
    command: String,
}

impl Autostart {
    pub fn new(program: &Path) -> Self {
        Self { key: RUN.into(), command: format!("\"{}\" --minimized", program.display()) }
    }

    fn value(&self) -> Option<String> {
        CURRENT_USER.open(&self.key).and_then(|k| k.get_string(NAME)).ok()
    }

    /// 开着但指向别处（程序挪过位置）时改成指向这一份。
    pub fn refresh(&self) {
        if self.value().is_some_and(|v| v != self.command) {
            self.write(true);
        }
    }

    fn write(&self, on: bool) {
        // 公司策略可能不许写；调用方再读一次看真实状态。
        let _ = if on {
            CURRENT_USER.create(&self.key).and_then(|k| k.set_string(NAME, &self.command))
        } else {
            CURRENT_USER.options().read().write().open(&self.key).and_then(|k| k.remove_value(NAME))
        };
    }
}

impl hy_app::prefs::Autostart for Autostart {
    fn enabled(&self) -> bool {
        self.value().is_some()
    }

    fn set(&self, on: bool) -> bool {
        self.write(on);
        self.value().is_some()
    }
}

/// Windows 11 是否收下过这个程序的托盘图标；没有这份记录的系统上是 None。
/// （有些公司电脑的安全软件会拦掉陌生程序的图标，而调用照样报成功。）
pub fn tray_recorded(program: &Path) -> Option<bool> {
    let icons = CURRENT_USER.open(ICONS).ok()?;
    let program = program.to_string_lossy().to_lowercase();
    let names = icons.keys().ok()?;
    Some(
        names
            .filter_map(|n| icons.open(n).and_then(|k| k.get_string("ExecutablePath")).ok())
            .any(|path| same_program(&path, &program)),
    )
}

/// 记录可能写成 `{已知文件夹 GUID}\相对路径`。
fn same_program(recorded: &str, program: &str) -> bool {
    let recorded = recorded.to_lowercase();
    match recorded.strip_prefix('{').and_then(|r| r.split_once('}')) {
        Some((_, rest)) => !rest.is_empty() && program.ends_with(rest),
        None => recorded == program,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hy_app::prefs::Autostart as _;

    #[test]
    fn autostart_writes_reads_and_removes_its_own_value() {
        // 用一个测试专用的键，不碰真正的 Run。
        let key = format!(r"Software\HongyanTest\{}", std::process::id());
        let at = |program: &str| Autostart { key: key.clone(), ..Autostart::new(Path::new(program)) };
        let old = at(r"C:\old\hongyan.exe");
        assert!(!old.enabled());
        if old.set(true) {
            let moved = at(r"D:\new\hongyan.exe");
            moved.refresh();
            assert_eq!(moved.value().as_deref(), Some(r#""D:\new\hongyan.exe" --minimized"#));
            assert!(!moved.set(false));
            old.refresh(); // 关着的不会被打开。
            assert!(!old.enabled());
        }
        let _ = CURRENT_USER.remove_tree(r"Software\HongyanTest");
    }

    #[test]
    fn known_folder_paths_match_by_their_end() {
        let program = r"c:\program files\hongyan\hongyan.exe";
        assert!(same_program(r"C:\Program Files\Hongyan\hongyan.exe", program));
        assert!(same_program(r"{6D809377-6AF0-444B-8957-A3773F02200E}\Hongyan\hongyan.exe", program));
        assert!(!same_program(r"C:\other\hongyan.exe", program));
        assert!(!same_program("{6D809377}", program));
    }
}

//! 每个数据目录只开一个鸿雁：第二次启动时请已开着的那个显示窗口，或打开双击的 .eml，然后自己退出。
//!
//! 谁先建成命名互斥量谁是主人（两次同时启动也不会都当上）；主人听一个命名管道，只认两种请求。
//! 互斥量名和原来的 Python 版不同：两版数据分开，可以同时开着。

use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// 也写在 packaging/hongyan.iss 的 AppMutex 里。
const MUTEX: &str = "Hongyan-rs.SingleInstance";
/// 原来的 Python 版开着时持有的互斥量；复制它的资料时占住，免得复制到一半它启动。
pub const OLD_MUTEX: &str = "Hongyan.SingleInstance";
/// 主人可能还在启动：等它答应的时间。
const WAIT: Duration = Duration::from_secs(3);

#[derive(Debug, PartialEq)]
pub enum Ask {
    Show,
    Open(PathBuf),
}

/// 启动的结果。
pub enum Start {
    /// 这个进程是主人；`Owner` 活着就一直是。
    Owner(Owner),
    /// 已经交给开着的鸿雁，这个进程该退出了。
    HandedOver,
    /// 有一个开着但没有答应。
    Busy,
}

pub struct Owner {
    _mutex: std::os::windows::io::OwnedHandle,
    pipe: String,
}

/// `trial`：用 HONGYAN_DATA_DIR 指定了数据目录的试运行，和平常用的互不相干。
pub fn start(data: &Path, trial: bool, eml: Option<&Path>) -> Start {
    let (mutex, pipe) = names(data, trial);
    if let Some(owner) = own(&mutex, &pipe) {
        return Start::Owner(owner);
    }
    if hand_over(&pipe, eml, WAIT) {
        return Start::HandedOver;
    }
    // 没有答应：可能正在退出，再试一次当主人。
    own(&mutex, &pipe).map_or(Start::Busy, Start::Owner)
}

/// 互斥量和管道的名字。管道名所有用户共用一个空间，带上数据目录（在用户目录下）的散列。
fn names(data: &Path, trial: bool) -> (String, String) {
    let full = std::path::absolute(data).unwrap_or_else(|_| data.to_owned());
    // FNV-1a：只为区分目录，不是安全用途。
    let tag = full
        .to_string_lossy()
        .to_lowercase()
        .bytes()
        .fold(0xcbf2_9ce4_8422_2325_u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3));
    let mutex = if trial { format!("{MUTEX}.{tag:016x}") } else { MUTEX.to_owned() };
    (mutex, format!(r"\\.\pipe\hongyan-window-{tag:016x}"))
}

fn own(mutex: &str, pipe: &str) -> Option<Owner> {
    crate::com::own_mutex(mutex).map(|m| Owner { _mutex: m, pipe: pipe.to_owned() })
}

impl Owner {
    /// 在后台线程上听后来的启动。
    pub fn listen(&self, on: impl Fn(Ask) + Send + Clone + 'static) {
        let pipe = self.pipe.clone();
        std::thread::spawn(move || {
            loop {
                let Ok(mut client) = hy_mcp::pipe::accept(&pipe) else {
                    std::thread::sleep(Duration::from_secs(1));
                    continue;
                };
                let on = on.clone();
                // 每个客户端一个线程：连上不说话的不挡住别的。
                std::thread::spawn(move || {
                    let ask = hy_mcp::wire::recv(&mut client).ok().and_then(|v| parse(&v));
                    let _ = hy_mcp::wire::send(&mut client, &json!(ask.is_some()));
                    if let Some(ask) = ask {
                        on(ask);
                    }
                });
            }
        });
    }
}

/// 请开着的鸿雁接手；它答应了才是 true。
fn hand_over(pipe: &str, eml: Option<&Path>, wait: Duration) -> bool {
    let ask = eml.map_or_else(|| json!({"show": true}), |p| json!({"open": p.to_string_lossy()}));
    crate::com::let_others_take_focus();
    let deadline = Instant::now() + wait;
    loop {
        if let Ok(mut owner) = std::fs::OpenOptions::new().read(true).write(true).open(pipe) {
            return hy_mcp::wire::send(&mut owner, &ask).is_ok()
                && hy_mcp::wire::recv(&mut owner).is_ok_and(|v| v == true);
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn parse(ask: &Value) -> Option<Ask> {
    if let Some(path) = ask["open"].as_str() {
        return eml_path(Path::new(path)).map(Ask::Open);
    }
    (ask["show"] == true).then_some(Ask::Show)
}

/// 存在的 .eml 文件的完整路径；别的都不认。
pub fn eml_path(path: &Path) -> Option<PathBuf> {
    let full = std::path::absolute(path).ok()?;
    (full.extension().is_some_and(|e| e.eq_ignore_ascii_case("eml")) && full.is_file()).then_some(full)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use std::sync::mpsc;

    #[test]
    fn second_start_hands_the_file_to_the_first() {
        let dir =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target").join(format!("single-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mail = dir.join("一封.EML");
        std::fs::write(&mail, b"Subject: x\r\n\r\n").unwrap();
        let mail = eml_path(&mail).unwrap();

        let Start::Owner(owner) = start(&dir, true, None) else { panic!("first start owns") };
        let (tx, rx) = mpsc::channel();
        owner.listen(move |ask| {
            let _ = tx.send(ask);
        });
        assert!(matches!(start(&dir, true, Some(&mail)), Start::HandedOver));
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), Ask::Open(mail));
        assert!(matches!(start(&dir, true, None), Start::HandedOver));
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), Ask::Show);
        // 主人退出后，下一次启动当主人。
        drop(owner);
        let (mutex, pipe) = names(&dir, true);
        assert!(own(&mutex, &pipe).is_some());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn only_existing_eml_files_are_taken() {
        assert_eq!(parse(&json!({"open": env!("CARGO_MANIFEST_DIR")})), None);
        assert_eq!(parse(&json!({"open": "no-such.eml"})), None);
        assert_eq!(parse(&json!("show")), None);
        // 平常用的互斥量名固定（和安装程序一致）；试运行的按目录区分。
        assert_eq!(names(Path::new("a"), false).0, MUTEX);
        assert_ne!(names(Path::new("a"), true), names(Path::new("b"), true));
    }
}

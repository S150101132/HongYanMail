//! AI 工具启动的转接程序：stdio 上一行一条 MCP 消息，经命名管道转给正在运行的鸿雁再转回来。
//! 不存邮件、不登录：鸿雁没开或「允许本机 AI 工具读取邮箱」关着时，每个请求都回一个说明原因的错误。什么都不写。

use hy_mcp::{KEY_FILE, Record, host, wire, wire_client};
use hy_vault::Protector;
use serde_json::Value;
use std::fs::File;
use std::io::{BufRead, Write};
use std::path::PathBuf;

/// 转接程序不知道界面语言，两种都写。
const OFF: &str = "鸿雁没有运行，或没有在「设置 → AI 助手」里打开「允许本机 AI 工具读取邮箱」。请打开后重试。 \
    Hongyan is not running, or “Allow AI tools on this computer to read the mailbox” is off in Settings. Turn it on and try again.";
const DENIED: &str = "鸿雁在运行，但这个程序没有权限连接它（可能被终端安全软件拦截）。请用「设置 → AI 助手」里给出的命令重新添加。 \
     Hongyan is running but this program is not allowed to connect; endpoint security may be blocking it. Add it again with the command shown in Settings.";

/// 鸿雁放数据的地方里的 mcp.key：HONGYAN_DATA_DIR 指定的，否则几个可能位置里最新的一份。
fn key_file() -> Option<PathBuf> {
    let places: Vec<PathBuf> = match std::env::var_os("HONGYAN_DATA_DIR") {
        Some(dir) => vec![dir.into()],
        None => {
            let beside = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.join("HongyanData")));
            let local = std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("CoremailDesktopPreview"));
            beside.into_iter().chain(local).collect()
        }
    };
    places
        .into_iter()
        .map(|p| p.join(KEY_FILE))
        .filter_map(|p| Some((std::fs::metadata(&p).ok()?.modified().ok()?, p)))
        .max()
        .map(|(_, p)| p)
}

fn connect() -> Result<File, &'static str> {
    let path = key_file().ok_or(OFF)?;
    let sealed = std::fs::read(path).map_err(|_| OFF)?;
    let plain = hy_vault::Dpapi.unprotect(&sealed).map_err(|_| OFF)?; // 别的用户的文件，或正在重写。
    let record: Record = serde_json::from_slice(&plain).map_err(|_| OFF)?;
    let mut pipe = wire_client::open(&record.pipe).map_err(|e| {
        if e.kind() == std::io::ErrorKind::PermissionDenied { DENIED } else { OFF } // 没运行，或关了又开（换了密钥）。
    })?;
    wire::connect_auth(&mut pipe, record.key.as_bytes()).map_err(|_| OFF)?;
    Ok(pipe)
}

fn main() {
    let (stdin, mut stdout) = (std::io::stdin(), std::io::stdout());
    let (mut pipe, mut why): (Option<File>, &str) = (None, OFF);
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let Ok(message) = serde_json::from_str::<Value>(&line) else { continue };
        let mut reply = None;
        for _ in 0..2 {
            // 鸿雁可能在上一条之后重启过：再连一次。
            if pipe.is_none() {
                match connect() {
                    Ok(p) => pipe = Some(p),
                    Err(w) => why = w,
                }
            }
            let Some(p) = pipe.as_mut() else { break };
            match wire::send(p, &message).and_then(|()| wire::recv(p)) {
                Ok(r) => {
                    reply = Some(r).filter(|r| !r.is_null());
                    break;
                }
                Err(_) => (pipe, why) = (None, OFF),
            }
        }
        if pipe.is_none() && reply.is_none() {
            reply = host::unavailable(&message, why);
        }
        if let Some(reply) = reply {
            let _ = writeln!(stdout, "{reply}");
            let _ = stdout.flush();
        }
    }
}

//! Windows 命名管道服务端（std 只有客户端）。CreateNamedPipeW / ConnectNamedPipe 必须 unsafe，
//! 登记在 architecture.toml [unsafe_code]。
#![allow(unsafe_code)]

use std::fs::File;
use std::io;
use std::os::windows::io::FromRawHandle;
use windows::Win32::Foundation::ERROR_PIPE_CONNECTED;
use windows::Win32::Storage::FileSystem::PIPE_ACCESS_DUPLEX;
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE,
    PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
};
use windows::core::PCWSTR;

/// 新开一个管道实例，等一个客户端连上（阻塞），连上的一端当文件读写。只接受本机连接。
pub fn accept(name: &str) -> io::Result<File> {
    let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: wide 以 0 结尾、调用期间活着；不传安全描述符（默认：只有本用户、管理员和系统能写）。
    let handle = unsafe {
        CreateNamedPipeW(
            PCWSTR(wide.as_ptr()),
            PIPE_ACCESS_DUPLEX,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            PIPE_UNLIMITED_INSTANCES,
            65536,
            65536,
            0,
            None,
        )
    };
    if handle.is_invalid() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: handle 刚建好、有效、归这里所有；交给 File 负责关闭。
    let file = unsafe { File::from_raw_handle(handle.0) };
    // SAFETY: 同一个有效 handle，同步模式（不传 OVERLAPPED）。
    match unsafe { ConnectNamedPipe(handle, None) } {
        Ok(()) => Ok(file),
        Err(e) if e.code() == ERROR_PIPE_CONNECTED.to_hresult() => Ok(file),
        Err(_) => Err(io::Error::last_os_error()),
    }
}

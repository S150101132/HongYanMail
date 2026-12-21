//! 转接程序一侧打开管道（std 就能当客户端）；所有实例都忙时稍等重试。

use std::fs::{File, OpenOptions};
use std::io;

pub fn open(pipe: &str) -> io::Result<File> {
    let mut tries = 0;
    loop {
        match OpenOptions::new().read(true).write(true).open(pipe) {
            // ERROR_PIPE_BUSY：监听线程正在开下一个实例。
            Err(e) if e.raw_os_error() == Some(231) && tries < 20 => {
                tries += 1;
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            other => return other,
        }
    }
}

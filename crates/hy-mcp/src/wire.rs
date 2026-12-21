//! 应用与转接程序之间的线路：4 字节长度 + 内容的帧；连上后先用 mcp.key 的密钥双向挑战（HMAC-SHA256），
//! 双方都证明知道密钥才传 JSON。任意 Read + Write 上都能用（测试用内存管道）。

use hmac::{KeyInit, Mac};
use serde_json::Value;
use std::io::{self, Read, Write};

const MAX_FRAME: usize = 16 * 1024 * 1024;
type Hmac = hmac::Hmac<sha2::Sha256>;

fn invalid(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what.to_owned())
}

pub fn send_frame(w: &mut impl Write, bytes: &[u8]) -> io::Result<()> {
    let n = u32::try_from(bytes.len())
        .ok()
        .filter(|n| *n as usize <= MAX_FRAME)
        .ok_or_else(|| invalid("frame too large"))?;
    w.write_all(&n.to_be_bytes())?;
    w.write_all(bytes)?;
    w.flush()
}

pub fn recv_frame(r: &mut impl Read) -> io::Result<Vec<u8>> {
    let mut n = [0u8; 4];
    r.read_exact(&mut n)?;
    let n = u32::from_be_bytes(n) as usize;
    if n > MAX_FRAME {
        return Err(invalid("frame too large"));
    }
    let mut bytes = vec![0; n];
    r.read_exact(&mut bytes)?;
    Ok(bytes)
}

pub fn send(w: &mut impl Write, value: &Value) -> io::Result<()> {
    send_frame(w, value.to_string().as_bytes())
}

pub fn recv(r: &mut impl Read) -> io::Result<Value> {
    serde_json::from_slice(&recv_frame(r)?).map_err(|_| invalid("not json"))
}

fn proof(key: &[u8], role: &[u8], challenge: &[u8]) -> io::Result<Hmac> {
    let mut mac = <Hmac as KeyInit>::new_from_slice(key).map_err(|_| invalid("key"))?;
    mac.update(role);
    mac.update(challenge);
    Ok(mac)
}

fn challenge<S: Read + Write>(s: &mut S, key: &[u8], role: &[u8]) -> io::Result<()> {
    let mut c = [0u8; 32];
    getrandom::fill(&mut c).map_err(|_| invalid("random"))?;
    send_frame(s, &c)?;
    let answer = recv_frame(s)?;
    proof(key, role, &c)?
        .verify_slice(&answer)
        .map_err(|_| io::Error::new(io::ErrorKind::PermissionDenied, "wrong key"))
}

fn respond<S: Read + Write>(s: &mut S, key: &[u8], role: &[u8]) -> io::Result<()> {
    let c = recv_frame(s)?;
    send_frame(s, &proof(key, role, &c)?.finalize().into_bytes())
}

/// 应用一侧：先考转接程序，再答它的题。
pub fn accept_auth<S: Read + Write>(s: &mut S, key: &[u8]) -> io::Result<()> {
    challenge(s, key, b"relay")?;
    respond(s, key, b"app")
}

/// 转接程序一侧。
pub fn connect_auth<S: Read + Write>(s: &mut S, key: &[u8]) -> io::Result<()> {
    respond(s, key, b"relay")?;
    challenge(s, key, b"app")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::{Receiver, Sender, channel};

    /// 内存里的一对双向管道。
    struct End(Sender<u8>, Receiver<u8>);
    impl Read for End {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let Some(slot) = buf.first_mut() else { return Ok(0) };
            *slot = self.1.recv().map_err(|_| io::Error::from(io::ErrorKind::UnexpectedEof))?;
            Ok(1)
        }
    }
    impl Write for End {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            buf.iter().try_for_each(|b| self.0.send(*b)).map_err(|_| io::Error::from(io::ErrorKind::BrokenPipe))?;
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    fn pair() -> (End, End) {
        let ((a, b), (c, d)) = (channel(), channel());
        (End(a, d), End(c, b))
    }

    #[test]
    fn both_sides_must_know_the_key() {
        let (mut app, mut relay) = pair();
        let t = std::thread::spawn(move || {
            connect_auth(&mut relay, b"k1")?;
            send(&mut relay, &serde_json::json!({"id": 1}))?;
            recv(&mut relay)
        });
        accept_auth(&mut app, b"k1").expect("auth");
        assert_eq!(recv(&mut app).ok(), Some(serde_json::json!({"id": 1})));
        send(&mut app, &serde_json::json!({"ok": true})).expect("send");
        assert_eq!(t.join().ok().and_then(Result::ok), Some(serde_json::json!({"ok": true})));

        let (mut app, mut relay) = pair();
        let t = std::thread::spawn(move || connect_auth(&mut relay, b"wrong").is_err());
        assert_eq!(accept_auth(&mut app, b"k1").err().map(|e| e.kind()), Some(io::ErrorKind::PermissionDenied));
        drop(app);
        assert_eq!(t.join().ok(), Some(true));
    }
}

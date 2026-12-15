//! 真实的 WebSocket：TCP + 系统证书库 TLS（native-tls，与 HTTP 客户端同一信任来源）+ tungstenite。

use super::channel::{Connect, Socket};
use super::packets::{PushError, PushResult};
use std::io::ErrorKind;
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;
use tungstenite::protocol::WebSocketConfig;
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{Connector, Message, WebSocket};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const READ_TICK: Duration = Duration::from_secs(1);
const MAX_MESSAGE: usize = 1024 * 1024;

/// 默认连接器。
#[derive(Debug, Default)]
pub struct TlsConnect;

struct Tls(WebSocket<MaybeTlsStream<TcpStream>>);

fn io_failure(e: &tungstenite::Error) -> PushError {
    match e {
        tungstenite::Error::ConnectionClosed | tungstenite::Error::AlreadyClosed => PushError::Closed,
        tungstenite::Error::Io(_) | tungstenite::Error::Tls(_) => PushError::Network,
        _ => PushError::Protocol,
    }
}

impl Connect for TlsConnect {
    fn connect(&self, host: &str, port: u16, path: &str, cookie: &str) -> PushResult<Box<dyn Socket>> {
        let addresses = (host, port).to_socket_addrs().map_err(|_| PushError::Network)?;
        let tcp = addresses
            .into_iter()
            .find_map(|a| TcpStream::connect_timeout(&a, CONNECT_TIMEOUT).ok())
            .ok_or(PushError::Network)?;
        tcp.set_read_timeout(Some(CONNECT_TIMEOUT)).map_err(|_| PushError::Network)?;
        tcp.set_write_timeout(Some(CONNECT_TIMEOUT)).map_err(|_| PushError::Network)?;
        let tls = native_tls::TlsConnector::new().map_err(|_| PushError::Network)?;
        let mut request = tungstenite::http::Request::builder()
            .uri(format!("wss://{host}:{port}{path}"))
            .header("Host", if port == 443 { host.to_owned() } else { format!("{host}:{port}") })
            .header("Connection", "Upgrade")
            .header("Upgrade", "websocket")
            .header("Sec-WebSocket-Version", "13")
            .header("Sec-WebSocket-Key", tungstenite::handshake::client::generate_key());
        if !cookie.contains(['\r', '\n']) && !cookie.is_empty() {
            request = request.header("Cookie", cookie);
        }
        let request = request.body(()).map_err(|_| PushError::Protocol)?;
        let config = WebSocketConfig::default().max_message_size(Some(MAX_MESSAGE)).max_frame_size(Some(MAX_MESSAGE));
        let (socket, _) =
            tungstenite::client_tls_with_config(request, tcp, Some(config), Some(Connector::NativeTls(tls))).map_err(
                |e| match e {
                    tungstenite::HandshakeError::Failure(tungstenite::Error::Http(r))
                        if matches!(r.status().as_u16(), 401 | 403) =>
                    {
                        PushError::AuthRejected
                    }
                    tungstenite::HandshakeError::Failure(tungstenite::Error::Io(_) | tungstenite::Error::Tls(_))
                    | tungstenite::HandshakeError::Interrupted(_) => PushError::Network,
                    _ => PushError::HandshakeRejected,
                },
            )?;
        if let MaybeTlsStream::NativeTls(s) = socket.get_ref() {
            s.get_ref().set_read_timeout(Some(READ_TICK)).map_err(|_| PushError::Network)?;
        }
        Ok(Box::new(Tls(socket)))
    }
}

impl Socket for Tls {
    fn send_text(&mut self, text: &str) -> PushResult<()> {
        self.0.send(Message::text(text)).map_err(|e| io_failure(&e))
    }

    /// 每次最多读一帧，再把控制权还给调用方（它要检查停止、心跳和期限）。
    fn recv_text(&mut self) -> PushResult<Option<String>> {
        match self.0.read() {
            Ok(Message::Text(t)) => Ok(Some(t.as_str().to_owned())),
            Ok(Message::Close(_)) => Err(PushError::Closed),
            // tungstenite 已把 pong 排队；立即发出，写失败就断开重连。二进制报文不属于这个通道。
            Ok(Message::Ping(_)) => self.0.flush().map(|()| None).map_err(|e| io_failure(&e)),
            Ok(_) => Ok(None),
            Err(tungstenite::Error::Io(e)) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                Ok(None)
            }
            Err(e) => Err(io_failure(&e)),
        }
    }

    fn close(&mut self) {
        if let MaybeTlsStream::NativeTls(s) = self.0.get_ref() {
            let _ = s.get_ref().set_write_timeout(Some(READ_TICK));
        }
        let _ = self.0.close(None);
        let _ = self.0.flush();
    }
}

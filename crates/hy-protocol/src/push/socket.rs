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
        let address =
            (host, port).to_socket_addrs().map_err(|_| PushError::Network)?.next().ok_or(PushError::Network)?;
        let tcp = TcpStream::connect_timeout(&address, CONNECT_TIMEOUT).map_err(|_| PushError::Network)?;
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
                    tungstenite::HandshakeError::Failure(tungstenite::Error::Io(_) | tungstenite::Error::Tls(_)) => {
                        PushError::Network
                    }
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

    fn recv_text(&mut self) -> PushResult<Option<String>> {
        loop {
            match self.0.read() {
                Ok(Message::Text(t)) => return Ok(Some(t.as_str().to_owned())),
                Ok(Message::Close(_)) => return Err(PushError::Closed),
                // ping 由 tungstenite 排队回 pong；二进制报文不属于这个通道，忽略。
                Ok(_) => {}
                Err(tungstenite::Error::Io(e)) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                    return Ok(None);
                }
                Err(e) => return Err(io_failure(&e)),
            }
        }
    }

    fn close(&mut self) {
        let _ = self.0.close(None);
        let _ = self.0.flush();
    }
}

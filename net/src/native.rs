use crate::transport::{RelaySocket, SocketPoll, WsTransport};
use std::net::TcpStream;
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{Error, Message, WebSocket};

pub struct NativeSocket {
    ws: Option<WebSocket<MaybeTlsStream<TcpStream>>>,
}

/// Connects to `ws://host:port/room`. The handshake blocks (instant against
/// a local relay); reads are non-blocking afterwards so the game loop polls
/// freely. A failed connect yields a transport that reports closed.
pub fn connect(url: &str) -> WsTransport<NativeSocket> {
    let ws = tungstenite::connect(url).ok().map(|(mut ws, _)| {
        if let MaybeTlsStream::Plain(s) = ws.get_mut() {
            s.set_nonblocking(true).ok();
        }
        ws
    });
    WsTransport::new(NativeSocket { ws })
}

impl RelaySocket for NativeSocket {
    fn poll_frame(&mut self) -> SocketPoll {
        let Some(ws) = self.ws.as_mut() else {
            return SocketPoll::Closed;
        };
        let _ = ws.flush();
        match ws.read() {
            Ok(Message::Binary(b)) => SocketPoll::Frame(b.to_vec()),
            Ok(Message::Close(_)) => {
                self.ws = None;
                SocketPoll::Closed
            }
            Ok(_) => SocketPoll::Empty,
            Err(Error::Io(e)) if e.kind() == std::io::ErrorKind::WouldBlock => SocketPoll::Empty,
            Err(_) => {
                self.ws = None;
                SocketPoll::Closed
            }
        }
    }

    fn send_frame(&mut self, bytes: &[u8]) {
        let Some(ws) = self.ws.as_mut() else { return };
        match ws.write(Message::Binary(bytes.to_vec())) {
            Ok(()) => {
                let _ = ws.flush();
            }
            Err(Error::Io(e)) if e.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(_) => self.ws = None,
        }
    }

    fn is_open(&self) -> bool {
        self.ws.is_some()
    }
}

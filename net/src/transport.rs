use crate::{RelayFrame, classify};
use lockstep::{Msg, Transport};
use std::collections::VecDeque;

/// One poll of the underlying socket.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum SocketPoll {
    Frame(Vec<u8>),
    Empty,
    Closed,
}

/// The minimal socket surface WsTransport needs; implemented by the native
/// tungstenite client, the wasm JS shim, and test fakes.
pub trait RelaySocket {
    /// Must consume the frame it returns: `update` polls until `Empty`, so a
    /// frame left at the queue head spins forever.
    fn poll_frame(&mut self) -> SocketPoll;
    fn send_frame(&mut self, bytes: &[u8]);
    fn is_open(&self) -> bool;
}

/// Adapts the relay protocol to `lockstep::Transport`: seats the local
/// player from the hello frame, buffers outgoing frames until the socket
/// opens, and surfaces a lost counterpart as a synthetic `Bye`.
pub struct WsTransport<S: RelaySocket> {
    sock: S,
    local_player: Option<u8>,
    paired: bool,
    gone: bool,
    outbuf: VecDeque<Vec<u8>>,
    inbox: VecDeque<Vec<u8>>,
}

impl<S: RelaySocket> WsTransport<S> {
    pub fn new(sock: S) -> WsTransport<S> {
        WsTransport {
            sock,
            local_player: None,
            paired: false,
            gone: false,
            outbuf: VecDeque::new(),
            inbox: VecDeque::new(),
        }
    }

    /// Drives the socket: drains incoming frames into the transport state
    /// and flushes buffered sends once the socket is open.
    pub fn update(&mut self) {
        loop {
            match self.sock.poll_frame() {
                SocketPoll::Frame(frame) => match classify(&frame) {
                    // Latched: the relay seats a client once, and a replayed
                    // or corrupted hello must not move it.
                    RelayFrame::Hello { player } => {
                        self.local_player.get_or_insert(player);
                    }
                    RelayFrame::Paired => self.paired = true,
                    RelayFrame::Gone => self.remote_left(),
                    RelayFrame::Data(payload) => self.inbox.push_back(payload.to_vec()),
                    RelayFrame::Invalid => {}
                },
                SocketPoll::Empty => break,
                SocketPoll::Closed => {
                    self.remote_left();
                    break;
                }
            }
        }
        self.flush();
    }

    fn flush(&mut self) {
        while self.sock.is_open() {
            let Some(frame) = self.outbuf.pop_front() else {
                break;
            };
            self.sock.send_frame(&frame);
        }
    }

    fn remote_left(&mut self) {
        if self.gone {
            return;
        }
        self.gone = true;
        // 1v1: the counterpart holds the other seat. An unseated transport
        // never had a remote to mourn.
        if let Some(me) = self.local_player {
            self.inbox.push_back(Msg::Bye { player: me ^ 1 }.encode());
        }
    }

    /// The seat the relay assigned, once the hello arrived. 0 hosts.
    pub fn local_player(&self) -> Option<u8> {
        self.local_player
    }

    /// True once both peers are in the room.
    pub fn is_paired(&self) -> bool {
        self.paired
    }

    /// True when the connection failed or the counterpart is gone.
    pub fn is_dead(&self) -> bool {
        self.gone
    }
}

impl<S: RelaySocket> Transport for WsTransport<S> {
    fn send(&mut self, msg: &[u8]) {
        self.outbuf.push_back(msg.to_vec());
        self.flush();
    }

    fn poll(&mut self) -> Option<Vec<u8>> {
        // poll() owns socket upkeep: once the Session takes the transport,
        // this is the only place the socket gets driven.
        self.update();
        self.inbox.pop_front()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{GONE, HELLO, PAIRED, data_frame};
    use std::cell::RefCell;
    use std::rc::Rc;

    #[derive(Default)]
    struct FakeState {
        open: bool,
        closed: bool,
        incoming: VecDeque<Vec<u8>>,
        sent: Vec<Vec<u8>>,
    }

    #[derive(Clone, Default)]
    struct FakeSocket(Rc<RefCell<FakeState>>);

    impl RelaySocket for FakeSocket {
        fn poll_frame(&mut self) -> SocketPoll {
            let mut s = self.0.borrow_mut();
            if let Some(f) = s.incoming.pop_front() {
                return SocketPoll::Frame(f);
            }
            if s.closed {
                SocketPoll::Closed
            } else {
                SocketPoll::Empty
            }
        }

        fn send_frame(&mut self, bytes: &[u8]) {
            self.0.borrow_mut().sent.push(bytes.to_vec());
        }

        fn is_open(&self) -> bool {
            let s = self.0.borrow();
            s.open && !s.closed
        }
    }

    #[test]
    fn hello_and_paired_seat_the_transport() {
        let sock = FakeSocket::default();
        let mut t = WsTransport::new(sock.clone());
        assert_eq!(t.local_player(), None);
        assert!(!t.is_paired());
        {
            let mut s = sock.0.borrow_mut();
            s.open = true;
            s.incoming.push_back(vec![HELLO, 1]);
            s.incoming.push_back(vec![PAIRED]);
        }
        t.update();
        assert_eq!(t.local_player(), Some(1));
        assert!(t.is_paired());
    }

    #[test]
    fn sends_are_buffered_until_the_socket_opens() {
        let sock = FakeSocket::default();
        let mut t = WsTransport::new(sock.clone());
        t.send(&[1, 2, 3]);
        t.update();
        assert!(sock.0.borrow().sent.is_empty(), "socket not open yet");
        sock.0.borrow_mut().open = true;
        t.send(&[4]);
        t.update();
        assert_eq!(
            sock.0.borrow().sent,
            vec![vec![1, 2, 3], vec![4]],
            "buffered frames flush in order"
        );
    }

    #[test]
    fn data_frames_flow_through_poll_untagged() {
        let sock = FakeSocket::default();
        let mut t = WsTransport::new(sock.clone());
        {
            let mut s = sock.0.borrow_mut();
            s.open = true;
            s.incoming.push_back(vec![HELLO, 0]);
            s.incoming.push_back(data_frame(&[9, 9, 9]));
        }
        t.update();
        assert_eq!(t.poll(), Some(vec![9, 9, 9]));
        assert_eq!(t.poll(), None);
    }

    #[test]
    fn gone_synthesizes_a_single_bye_from_the_remote() {
        let sock = FakeSocket::default();
        let mut t = WsTransport::new(sock.clone());
        {
            let mut s = sock.0.borrow_mut();
            s.open = true;
            s.incoming.push_back(vec![HELLO, 0]);
            s.incoming.push_back(vec![PAIRED]);
            s.incoming.push_back(vec![GONE]);
        }
        t.update();
        t.update();
        let bye = Msg::Bye { player: 1 }.encode();
        assert_eq!(t.poll(), Some(bye));
        assert_eq!(t.poll(), None, "one goodbye is enough");
    }

    #[test]
    fn the_seat_is_latched_at_the_first_hello() {
        let sock = FakeSocket::default();
        let mut t = WsTransport::new(sock.clone());
        {
            let mut s = sock.0.borrow_mut();
            s.open = true;
            s.incoming.push_back(vec![HELLO, 1]);
            // A relay would never re-seat; a replayed frame must not either.
            s.incoming.push_back(vec![HELLO, 0]);
        }
        t.update();
        assert_eq!(t.local_player(), Some(1));
    }

    #[test]
    fn invalid_frames_are_dropped_not_forwarded() {
        let sock = FakeSocket::default();
        let mut t = WsTransport::new(sock.clone());
        {
            let mut s = sock.0.borrow_mut();
            s.open = true;
            s.incoming.push_back(vec![HELLO, 0]);
            s.incoming.push_back(vec![]);
            s.incoming.push_back(vec![0x7F, 1, 2]);
            s.incoming.push_back(data_frame(&[4]));
        }
        t.update();
        assert_eq!(t.poll(), Some(vec![4]), "only the tagged frame survives");
        assert_eq!(t.poll(), None);
        assert!(!t.is_dead(), "junk is not a disconnect");
    }

    #[test]
    fn an_unseated_transport_dies_without_synthesizing_a_bye() {
        let sock = FakeSocket::default();
        let mut t = WsTransport::new(sock.clone());
        sock.0.borrow_mut().closed = true;
        t.update();
        assert!(t.is_dead());
        assert_eq!(t.poll(), None, "no seat means no counterpart to mourn");
    }

    #[test]
    fn socket_death_also_synthesizes_the_bye() {
        let sock = FakeSocket::default();
        let mut t = WsTransport::new(sock.clone());
        {
            let mut s = sock.0.borrow_mut();
            s.open = true;
            s.incoming.push_back(vec![HELLO, 1]);
        }
        t.update();
        sock.0.borrow_mut().closed = true;
        t.update();
        let bye = Msg::Bye { player: 0 }.encode();
        assert_eq!(t.poll(), Some(bye));
        assert_eq!(t.poll(), None);
    }
}

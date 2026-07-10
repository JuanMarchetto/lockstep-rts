//! Room table for the dev relay: pairs two peers per room name and routes
//! frames between them. A peer that dies without closing holds its seat
//! until the OS closes the socket — see SPEC-E3's known limitations.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{SyncSender, TrySendError};

/// Outbound backlog per connection. A peer that cannot keep up is dropped
/// rather than allowed to grow the relay's memory without bound.
pub const OUTBOX_CAP: usize = 256;

/// What the relay sends a client. Data is tagged on the wire so a peer's
/// payload can never impersonate a control frame.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Out {
    Data(Vec<u8>),
    Hello(u8),
    Paired,
    Gone,
}

impl Out {
    pub fn encode(&self) -> Vec<u8> {
        match self {
            Out::Data(payload) => net::data_frame(payload),
            Out::Hello(player) => vec![net::HELLO, *player],
            Out::Paired => vec![net::PAIRED],
            Out::Gone => vec![net::GONE],
        }
    }
}

pub type ClientId = u64;

/// A seated connection: a bounded outbox plus a kill switch its own socket
/// thread polls, so a wedged peer can be evicted without enqueueing to it.
#[derive(Clone)]
pub struct Handle {
    out: SyncSender<Out>,
    closed: Arc<AtomicBool>,
}

impl Handle {
    pub fn new(out: SyncSender<Out>, closed: Arc<AtomicBool>) -> Handle {
        Handle { out, closed }
    }

    /// False when the peer is gone or its backlog is full.
    pub fn send(&self, msg: Out) -> bool {
        !matches!(
            self.out.try_send(msg),
            Err(TrySendError::Full(_) | TrySendError::Disconnected(_))
        )
    }

    pub fn kill(&self) {
        self.closed.store(true, Ordering::Relaxed);
    }

    pub fn is_killed(&self) -> bool {
        self.closed.load(Ordering::Relaxed)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum JoinOutcome {
    /// Seat taken; carries the assigned player id and whether the room just
    /// filled (both peers then get the paired frame).
    Seated {
        player: u8,
        filled: bool,
    },
    Refused,
}

struct Member {
    id: ClientId,
    handle: Handle,
}

#[derive(Default)]
struct Room {
    members: Vec<Member>,
}

/// Room table: pairs the first two clients per room name, routes frames to
/// the counterpart, and reports who to notify on departure. Socket-free.
#[derive(Default)]
pub struct Rooms {
    rooms: BTreeMap<String, Room>,
}

impl Rooms {
    pub fn join(&mut self, room: &str, id: ClientId, handle: Handle) -> JoinOutcome {
        let r = self.rooms.entry(room.to_string()).or_default();
        if r.members.len() >= 2 {
            return JoinOutcome::Refused;
        }
        r.members.push(Member { id, handle });
        JoinOutcome::Seated {
            player: (r.members.len() - 1) as u8,
            filled: r.members.len() == 2,
        }
    }

    /// The counterpart's handle — only for a seated caller, so a stale
    /// connection cannot route into a recreated room of the same name.
    pub fn other(&self, room: &str, id: ClientId) -> Option<Handle> {
        let r = self.rooms.get(room)?;
        if !r.members.iter().any(|m| m.id == id) {
            return None;
        }
        r.members
            .iter()
            .find(|m| m.id != id)
            .map(|m| m.handle.clone())
    }

    pub fn members(&self, room: &str) -> Vec<Handle> {
        self.rooms
            .get(room)
            .map(|r| r.members.iter().map(|m| m.handle.clone()).collect())
            .unwrap_or_default()
    }

    /// Removes a client; returns the counterpart to notify, if any. An
    /// emptied or broken room is dropped — room names are reusable.
    pub fn leave(&mut self, room: &str, id: ClientId) -> Option<Handle> {
        let r = self.rooms.get_mut(room)?;
        if !r.members.iter().any(|m| m.id == id) {
            return None;
        }
        let other = r
            .members
            .iter()
            .find(|m| m.id != id)
            .map(|m| m.handle.clone());
        self.rooms.remove(room);
        other
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use net::{RelayFrame, classify};
    use std::sync::mpsc::{Receiver, sync_channel};

    fn seat() -> (Handle, Receiver<Out>) {
        let (tx, rx) = sync_channel(OUTBOX_CAP);
        (Handle::new(tx, Arc::new(AtomicBool::new(false))), rx)
    }

    #[test]
    fn first_two_join_third_is_refused() {
        let mut rooms = Rooms::default();
        let (a, _ra) = seat();
        let (b, _rb) = seat();
        let (c, _rc) = seat();
        assert_eq!(
            rooms.join("x", 1, a),
            JoinOutcome::Seated {
                player: 0,
                filled: false
            }
        );
        assert_eq!(
            rooms.join("x", 2, b),
            JoinOutcome::Seated {
                player: 1,
                filled: true
            }
        );
        assert_eq!(rooms.join("x", 3, c), JoinOutcome::Refused);
    }

    #[test]
    fn rooms_are_independent() {
        let mut rooms = Rooms::default();
        let (a, _ra) = seat();
        let (b, _rb) = seat();
        assert_eq!(
            rooms.join("x", 1, a),
            JoinOutcome::Seated {
                player: 0,
                filled: false
            }
        );
        assert_eq!(
            rooms.join("y", 2, b),
            JoinOutcome::Seated {
                player: 0,
                filled: false
            }
        );
    }

    #[test]
    fn other_routes_to_the_counterpart() {
        let mut rooms = Rooms::default();
        let (a, ra) = seat();
        let (b, rb) = seat();
        rooms.join("x", 1, a);
        rooms.join("x", 2, b);
        assert!(rooms.other("x", 1).unwrap().send(Out::Data(vec![9])));
        assert_eq!(rb.recv().unwrap(), Out::Data(vec![9]));
        assert!(rooms.other("x", 2).unwrap().send(Out::Data(vec![7])));
        assert_eq!(ra.recv().unwrap(), Out::Data(vec![7]));
        assert!(rooms.other("x", 99).is_none(), "strangers route nowhere");
    }

    #[test]
    fn leave_names_the_counterpart_and_frees_the_room() {
        let mut rooms = Rooms::default();
        let (a, _ra) = seat();
        let (b, rb) = seat();
        rooms.join("x", 1, a);
        rooms.join("x", 2, b);
        let notify = rooms.leave("x", 1).unwrap();
        assert!(notify.send(Out::Gone));
        assert_eq!(rb.recv().unwrap(), Out::Gone);
        assert!(rooms.leave("x", 2).is_none(), "room already dropped");
        let (c, _rc) = seat();
        assert_eq!(
            rooms.join("x", 3, c),
            JoinOutcome::Seated {
                player: 0,
                filled: false
            },
            "the name is reusable"
        );
    }

    #[test]
    fn a_full_outbox_refuses_instead_of_growing() {
        let (h, _rx) = seat();
        for _ in 0..OUTBOX_CAP {
            assert!(h.send(Out::Data(vec![0; 8])));
        }
        assert!(!h.send(Out::Data(vec![0; 8])), "backlog must be bounded");
        assert!(!h.is_killed());
        h.kill();
        assert!(h.is_killed());
    }

    #[test]
    fn a_dropped_reader_refuses_sends() {
        let (h, rx) = seat();
        drop(rx);
        assert!(!h.send(Out::Gone));
    }

    // The relay's own frames must land on the shapes `net` classifies, and
    // forwarded payloads must never escape as control frames.
    #[test]
    fn encoded_frames_match_the_client_classifier() {
        assert_eq!(
            classify(&Out::Hello(1).encode()),
            RelayFrame::Hello { player: 1 }
        );
        assert_eq!(classify(&Out::Paired.encode()), RelayFrame::Paired);
        assert_eq!(classify(&Out::Gone.encode()), RelayFrame::Gone);
        let spoof = vec![net::HELLO, 0];
        assert_eq!(
            classify(&Out::Data(spoof.clone()).encode()),
            RelayFrame::Data(&spoof)
        );
    }
}

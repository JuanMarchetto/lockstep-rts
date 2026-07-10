use std::collections::BTreeMap;
use std::sync::mpsc::Sender;

pub const HELLO: u8 = 0xFE;
pub const GONE: u8 = 0xFD;
pub const PAIRED: u8 = 0xFC;

pub fn hello_frame(player: u8) -> Vec<u8> {
    vec![HELLO, player]
}

pub fn paired_frame() -> Vec<u8> {
    vec![PAIRED]
}

pub fn gone_frame() -> Vec<u8> {
    vec![GONE]
}

pub type ClientId = u64;
pub type Outbound = Sender<Vec<u8>>;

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
    out: Outbound,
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
    pub fn join(&mut self, room: &str, id: ClientId, out: Outbound) -> JoinOutcome {
        let r = self.rooms.entry(room.to_string()).or_default();
        if r.members.len() >= 2 {
            return JoinOutcome::Refused;
        }
        r.members.push(Member { id, out });
        JoinOutcome::Seated {
            player: (r.members.len() - 1) as u8,
            filled: r.members.len() == 2,
        }
    }

    /// The counterpart's outbound queue — only for a seated caller, so a
    /// stale connection cannot route into a recreated room of the same name.
    pub fn other(&self, room: &str, id: ClientId) -> Option<Outbound> {
        let r = self.rooms.get(room)?;
        if !r.members.iter().any(|m| m.id == id) {
            return None;
        }
        r.members.iter().find(|m| m.id != id).map(|m| m.out.clone())
    }

    pub fn members(&self, room: &str) -> Vec<Outbound> {
        self.rooms
            .get(room)
            .map(|r| r.members.iter().map(|m| m.out.clone()).collect())
            .unwrap_or_default()
    }

    /// Removes a client; returns the counterpart to notify, if any. An
    /// emptied or broken room is dropped — room names are reusable.
    pub fn leave(&mut self, room: &str, id: ClientId) -> Option<Outbound> {
        let r = self.rooms.get_mut(room)?;
        if !r.members.iter().any(|m| m.id == id) {
            return None;
        }
        let other = r.members.iter().find(|m| m.id != id).map(|m| m.out.clone());
        self.rooms.remove(room);
        other
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::{Receiver, channel};

    fn seat() -> (Outbound, Receiver<Vec<u8>>) {
        channel()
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
        rooms.other("x", 1).unwrap().send(vec![9]).unwrap();
        assert_eq!(rb.recv().unwrap(), vec![9]);
        rooms.other("x", 2).unwrap().send(vec![7]).unwrap();
        assert_eq!(ra.recv().unwrap(), vec![7]);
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
        notify.send(gone_frame()).unwrap();
        assert_eq!(rb.recv().unwrap(), vec![GONE]);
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
}

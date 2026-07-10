//! WebSocket relay transport for the lockstep session.
//!
//! Relay-to-client framing is tagged, so a hostile peer can never forge a
//! control frame: forwarded peer bytes always arrive as `[DATA] ++ payload`,
//! while `[HELLO, seat]`, `[PAIRED]` and `[GONE]` can only come from the
//! relay itself. Client-to-relay frames are raw — the relay never reads them.

// deny, not forbid: the wasm shim needs one FFI module of unsafe.
#![deny(unsafe_code)]
#![deny(clippy::float_arithmetic)]

mod transport;

pub use transport::{RelaySocket, SocketPoll, WsTransport};

#[cfg(not(target_arch = "wasm32"))]
mod native;
#[cfg(not(target_arch = "wasm32"))]
pub use native::{NativeSocket as Socket, connect};

#[cfg(target_arch = "wasm32")]
mod shim;
#[cfg(target_arch = "wasm32")]
pub use shim::{ShimSocket as Socket, connect, location_search};

pub const DATA: u8 = 0x00;
pub const PAIRED: u8 = 0xFC;
pub const GONE: u8 = 0xFD;
pub const HELLO: u8 = 0xFE;

/// The only seats a relay room has.
pub const MAX_SEAT: u8 = 1;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RelayFrame<'a> {
    Hello {
        player: u8,
    },
    Paired,
    Gone,
    Data(&'a [u8]),
    /// Not producible by an honest relay; dropped.
    Invalid,
}

/// Classifies a relay frame. Control frames have exact shapes and can only
/// originate at the relay; everything a peer sends arrives DATA-tagged.
pub fn classify(frame: &[u8]) -> RelayFrame<'_> {
    match frame {
        [HELLO, player] if *player <= MAX_SEAT => RelayFrame::Hello { player: *player },
        [PAIRED] => RelayFrame::Paired,
        [GONE] => RelayFrame::Gone,
        [DATA, payload @ ..] => RelayFrame::Data(payload),
        _ => RelayFrame::Invalid,
    }
}

/// Wraps a client payload as the relay forwards it.
pub fn data_frame(payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len() + 1);
    out.push(DATA);
    out.extend_from_slice(payload);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_frames_classify_by_exact_shape() {
        assert_eq!(classify(&[HELLO, 1]), RelayFrame::Hello { player: 1 });
        assert_eq!(classify(&[PAIRED]), RelayFrame::Paired);
        assert_eq!(classify(&[GONE]), RelayFrame::Gone);
    }

    #[test]
    fn data_frames_carry_the_tag_and_roundtrip() {
        assert_eq!(
            classify(&data_frame(&[1, 2, 3])),
            RelayFrame::Data(&[1, 2, 3])
        );
        assert_eq!(classify(&data_frame(&[])), RelayFrame::Data(&[]));
    }

    #[test]
    fn a_peer_cannot_forge_control_frames() {
        // Whatever a hostile peer sends, the relay tags it as data — the
        // control shapes are unreachable from the peer side.
        for spoof in [vec![HELLO, 0], vec![GONE], vec![PAIRED], vec![HELLO, 9]] {
            match classify(&data_frame(&spoof)) {
                RelayFrame::Data(p) => assert_eq!(p, &spoof[..]),
                other => panic!("peer payload {spoof:?} escaped as {other:?}"),
            }
        }
    }

    #[test]
    fn malformed_and_out_of_range_frames_are_invalid() {
        assert_eq!(classify(&[]), RelayFrame::Invalid, "zero-length frame");
        assert_eq!(classify(&[HELLO]), RelayFrame::Invalid);
        assert_eq!(
            classify(&[HELLO, 2]),
            RelayFrame::Invalid,
            "a room has two seats"
        );
        assert_eq!(classify(&[GONE, 0]), RelayFrame::Invalid);
        assert_eq!(classify(&[0x7F, 1]), RelayFrame::Invalid);
    }
}

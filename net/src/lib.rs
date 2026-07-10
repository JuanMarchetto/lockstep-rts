//! WebSocket relay transport for the lockstep session.
//!
//! The relay protocol is three control frames plus verbatim data: on join
//! the relay sends `[0xFE, player]`, when the room fills both peers get
//! `[0xFC]`, and a departed counterpart surfaces as `[0xFD]`. Everything
//! else forwards untouched between the two peers of a room.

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

pub const HELLO: u8 = 0xFE;
pub const GONE: u8 = 0xFD;
pub const PAIRED: u8 = 0xFC;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RelayFrame<'a> {
    Hello { player: u8 },
    Paired,
    Gone,
    Data(&'a [u8]),
}

/// Classifies a raw relay frame. Control frames have exact lengths; anything
/// else — including a data frame that happens to start with a control byte —
/// is data, because control frames are exactly [tag] or [tag, player].
pub fn classify(frame: &[u8]) -> RelayFrame<'_> {
    match frame {
        [HELLO, player] => RelayFrame::Hello { player: *player },
        [PAIRED] => RelayFrame::Paired,
        [GONE] => RelayFrame::Gone,
        other => RelayFrame::Data(other),
    }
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
    fn near_misses_are_data() {
        assert_eq!(classify(&[HELLO]), RelayFrame::Data(&[HELLO]));
        assert_eq!(
            classify(&[GONE, 0, 1]),
            RelayFrame::Data(&[GONE, 0, 1]),
            "lockstep frames never start with 0xFD, but the classifier must not guess"
        );
        assert_eq!(classify(&[]), RelayFrame::Data(&[]));
        assert_eq!(classify(&[0, 1, 2]), RelayFrame::Data(&[0, 1, 2]));
    }
}

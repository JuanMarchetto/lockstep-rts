//! Deterministic lockstep session layer.
//!
//! The game simulates in fixed ticks; this crate groups ticks into turns,
//! schedules opaque per-player input bytes with a configurable delay, moves
//! them over a pluggable [`Transport`], and cross-checks state hashes to
//! detect desyncs. It never sees the game's command types and owns no
//! determinism duties beyond delivering identical inputs at identical turns.

#![forbid(unsafe_code)]
#![deny(clippy::float_arithmetic)]

mod session;
mod turn;
mod wire;

pub use session::{Event, PairTransport, Session, SessionConfig, Transport, TurnInputs};
pub use turn::{InsertError, MAX_AHEAD, TurnBatch, TurnConfig, TurnScheduler};
pub use wire::{MAX_PAYLOAD, MAX_TURN, Msg, WireError};

pub type PlayerId = u8;

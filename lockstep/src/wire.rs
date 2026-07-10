use crate::PlayerId;

pub const MAX_PAYLOAD: usize = 16 * 1024;
pub const MAX_TURN: u32 = 1 << 30;

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Msg {
    Input {
        player: PlayerId,
        turn: u32,
        payload: Vec<u8>,
    },
    HashReport {
        player: PlayerId,
        tick: u32,
        hash: u64,
    },
    Start {
        protocol: u16,
        player: PlayerId,
        seed: u64,
        app_version: u16,
        content_hash: u64,
        n_players: u8,
        ticks_per_turn: u32,
        input_delay: u32,
        hash_period: u32,
    },
    Bye {
        player: PlayerId,
    },
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum WireError {
    UnknownTag(u8),
    Truncated,
    TrailingBytes,
    Limits,
}

impl Msg {
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        match self {
            Msg::Input {
                player,
                turn,
                payload,
            } => {
                assert!(payload.len() <= MAX_PAYLOAD, "payload exceeds MAX_PAYLOAD");
                out.push(0);
                out.push(*player);
                out.extend_from_slice(&turn.to_le_bytes());
                out.extend_from_slice(&(payload.len() as u16).to_le_bytes());
                out.extend_from_slice(payload);
            }
            Msg::HashReport { player, tick, hash } => {
                out.push(1);
                out.push(*player);
                out.extend_from_slice(&tick.to_le_bytes());
                out.extend_from_slice(&hash.to_le_bytes());
            }
            Msg::Start {
                protocol,
                player,
                seed,
                app_version,
                content_hash,
                n_players,
                ticks_per_turn,
                input_delay,
                hash_period,
            } => {
                out.push(2);
                out.extend_from_slice(&protocol.to_le_bytes());
                out.push(*player);
                out.extend_from_slice(&seed.to_le_bytes());
                out.extend_from_slice(&app_version.to_le_bytes());
                out.extend_from_slice(&content_hash.to_le_bytes());
                out.push(*n_players);
                out.extend_from_slice(&ticks_per_turn.to_le_bytes());
                out.extend_from_slice(&input_delay.to_le_bytes());
                out.extend_from_slice(&hash_period.to_le_bytes());
            }
            Msg::Bye { player } => {
                out.push(3);
                out.push(*player);
            }
        }
        out
    }

    pub fn decode(bytes: &[u8]) -> Result<Msg, WireError> {
        let mut c = Cursor { b: bytes, off: 0 };
        let msg = match c.u8()? {
            0 => {
                let player = c.u8()?;
                let turn = c.u32()?;
                if turn > MAX_TURN {
                    return Err(WireError::Limits);
                }
                let len = usize::from(c.u16()?);
                if len > MAX_PAYLOAD {
                    return Err(WireError::Limits);
                }
                Msg::Input {
                    player,
                    turn,
                    payload: c.take(len)?.to_vec(),
                }
            }
            1 => Msg::HashReport {
                player: c.u8()?,
                tick: c.u32()?,
                hash: c.u64()?,
            },
            2 => Msg::Start {
                protocol: c.u16()?,
                player: c.u8()?,
                seed: c.u64()?,
                app_version: c.u16()?,
                content_hash: c.u64()?,
                n_players: c.u8()?,
                ticks_per_turn: c.u32()?,
                input_delay: c.u32()?,
                hash_period: c.u32()?,
            },
            3 => Msg::Bye { player: c.u8()? },
            tag => return Err(WireError::UnknownTag(tag)),
        };
        if c.off != bytes.len() {
            return Err(WireError::TrailingBytes);
        }
        Ok(msg)
    }
}

struct Cursor<'a> {
    b: &'a [u8],
    off: usize,
}

impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], WireError> {
        let end = self.off.checked_add(n).ok_or(WireError::Truncated)?;
        let slice = self.b.get(self.off..end).ok_or(WireError::Truncated)?;
        self.off = end;
        Ok(slice)
    }

    fn u8(&mut self) -> Result<u8, WireError> {
        Ok(self.take(1)?[0])
    }

    fn u16(&mut self) -> Result<u16, WireError> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into().unwrap()))
    }

    fn u32(&mut self) -> Result<u32, WireError> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }

    fn u64(&mut self) -> Result<u64, WireError> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn samples() -> Vec<Msg> {
        vec![
            Msg::Input {
                player: 1,
                turn: 77,
                payload: vec![1, 2, 3],
            },
            Msg::Input {
                player: 0,
                turn: 0,
                payload: vec![],
            },
            Msg::HashReport {
                player: 0,
                tick: 4090,
                hash: 0xDEAD_BEEF_0123_4567,
            },
            Msg::Start {
                protocol: 1,
                player: 0,
                seed: 20260709,
                app_version: 9,
                content_hash: 42,
                n_players: 2,
                ticks_per_turn: 2,
                input_delay: 2,
                hash_period: 20,
            },
            Msg::Bye { player: 1 },
        ]
    }

    #[test]
    fn roundtrip_preserves_every_variant() {
        for m in samples() {
            assert_eq!(Msg::decode(&m.encode()), Ok(m));
        }
    }

    #[test]
    fn rejects_truncation_at_every_boundary() {
        for m in samples() {
            let bytes = m.encode();
            for len in 0..bytes.len() {
                assert!(
                    Msg::decode(&bytes[..len]).is_err(),
                    "decode succeeded on {len}-byte prefix of {m:?}"
                );
            }
        }
    }

    #[test]
    fn rejects_trailing_bytes_and_unknown_tags() {
        let mut bytes = Msg::Bye { player: 0 }.encode();
        bytes.push(0);
        assert_eq!(Msg::decode(&bytes), Err(WireError::TrailingBytes));
        assert_eq!(Msg::decode(&[200]), Err(WireError::UnknownTag(200)));
    }

    #[test]
    fn payload_at_the_limit_roundtrips() {
        let m = Msg::Input {
            player: 0,
            turn: 1,
            payload: vec![7; MAX_PAYLOAD],
        };
        assert_eq!(Msg::decode(&m.encode()), Ok(m));
    }

    #[test]
    fn rejects_oversized_payload_and_turn() {
        let mut b = vec![0u8, 0];
        b.extend_from_slice(&1u32.to_le_bytes());
        b.extend_from_slice(&(MAX_PAYLOAD as u16 + 1).to_le_bytes());
        b.extend(std::iter::repeat_n(0u8, MAX_PAYLOAD + 1));
        assert_eq!(Msg::decode(&b), Err(WireError::Limits));

        let mut b = vec![0u8, 0];
        b.extend_from_slice(&(MAX_TURN + 1).to_le_bytes());
        b.extend_from_slice(&0u16.to_le_bytes());
        assert_eq!(Msg::decode(&b), Err(WireError::Limits));
    }

    #[test]
    #[should_panic(expected = "payload exceeds MAX_PAYLOAD")]
    fn encode_panics_on_oversized_local_payload() {
        Msg::Input {
            player: 0,
            turn: 1,
            payload: vec![0; MAX_PAYLOAD + 1],
        }
        .encode();
    }
}

#[cfg(test)]
mod prop_tests {
    use super::*;
    use proptest::prelude::*;

    fn arb_msg() -> impl Strategy<Value = Msg> {
        prop_oneof![
            (
                proptest::num::u8::ANY,
                0u32..=MAX_TURN,
                proptest::collection::vec(proptest::num::u8::ANY, 0..64),
            )
                .prop_map(|(player, turn, payload)| Msg::Input {
                    player,
                    turn,
                    payload,
                }),
            (
                proptest::num::u8::ANY,
                proptest::num::u32::ANY,
                proptest::num::u64::ANY,
            )
                .prop_map(|(player, tick, hash)| Msg::HashReport {
                    player,
                    tick,
                    hash
                }),
            (
                proptest::num::u16::ANY,
                proptest::num::u8::ANY,
                proptest::num::u64::ANY,
                proptest::num::u16::ANY,
                proptest::num::u64::ANY,
                (
                    proptest::num::u8::ANY,
                    proptest::num::u32::ANY,
                    proptest::num::u32::ANY,
                    proptest::num::u32::ANY,
                ),
            )
                .prop_map(
                    |(protocol, player, seed, app_version, content_hash, cfg)| Msg::Start {
                        protocol,
                        player,
                        seed,
                        app_version,
                        content_hash,
                        n_players: cfg.0,
                        ticks_per_turn: cfg.1,
                        input_delay: cfg.2,
                        hash_period: cfg.3,
                    },
                ),
            proptest::num::u8::ANY.prop_map(|player| Msg::Bye { player }),
        ]
    }

    proptest! {
        #[test]
        fn roundtrip_is_identity(m in arb_msg()) {
            prop_assert_eq!(Msg::decode(&m.encode()), Ok(m));
        }

        #[test]
        fn decode_arbitrary_bytes_never_panics(
            bytes in proptest::collection::vec(proptest::num::u8::ANY, 0..256),
        ) {
            let _ = Msg::decode(&bytes);
        }

        #[test]
        fn decode_mutated_encodings_never_panics(
            m in arb_msg(),
            idx in proptest::num::usize::ANY,
            val in proptest::num::u8::ANY,
        ) {
            let mut bytes = m.encode();
            let i = idx % bytes.len();
            bytes[i] = val;
            let _ = Msg::decode(&bytes);
        }
    }
}

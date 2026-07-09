use crate::command::{CommandKind, EntityId, PlayerCommand};
use crate::fx::{Fx, Vec2Fx};
use crate::sim::{MAX_MAP_SIDE, SIM_VERSION, Sim, SimConfig};

pub const MAGIC: [u8; 4] = *b"LSRP";
pub const FORMAT_VERSION: u16 = 0;
/// ~14 hours at 20 Hz. Caps the allocation and replay time an untrusted
/// file can demand.
pub const MAX_TICKS: u32 = 1_000_000;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct ReplayHeader {
    pub sim_version: u16,
    pub seed: u64,
    pub map_w: u16,
    pub map_h: u16,
    pub n_units: u16,
    pub n_players: u8,
    pub tick_rate: u8,
    pub n_ticks: u32,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Replay {
    pub header: ReplayHeader,
    pub records: Vec<(u32, PlayerCommand)>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ReplayError {
    BadMagic,
    UnsupportedVersion(u16),
    SimVersionMismatch(u16),
    Truncated,
    RecordOrder,
    Limits,
    TrailingBytes,
}

impl Replay {
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&MAGIC);
        out.extend_from_slice(&FORMAT_VERSION.to_le_bytes());
        out.extend_from_slice(&self.header.sim_version.to_le_bytes());
        out.extend_from_slice(&self.header.seed.to_le_bytes());
        out.extend_from_slice(&self.header.map_w.to_le_bytes());
        out.extend_from_slice(&self.header.map_h.to_le_bytes());
        out.extend_from_slice(&self.header.n_units.to_le_bytes());
        out.push(self.header.n_players);
        out.push(self.header.tick_rate);
        out.extend_from_slice(&self.header.n_ticks.to_le_bytes());
        let n_records = u32::try_from(self.records.len()).expect("records exceed u32");
        out.extend_from_slice(&n_records.to_le_bytes());
        for (tick, cmd) in &self.records {
            out.extend_from_slice(&tick.to_le_bytes());
            out.push(cmd.player);
            match &cmd.kind {
                CommandKind::MoveTo { units, target } => {
                    out.push(0);
                    let n = u16::try_from(units.len()).expect("MoveTo units exceed u16");
                    out.extend_from_slice(&n.to_le_bytes());
                    for id in units {
                        out.extend_from_slice(&id.0.to_le_bytes());
                    }
                    out.extend_from_slice(&target.x.to_bits().to_le_bytes());
                    out.extend_from_slice(&target.y.to_bits().to_le_bytes());
                }
            }
        }
        out
    }

    pub fn decode(bytes: &[u8]) -> Result<Replay, ReplayError> {
        let mut c = Cursor { b: bytes, off: 0 };
        if c.take(4)? != MAGIC {
            return Err(ReplayError::BadMagic);
        }
        let version = c.u16()?;
        if version != FORMAT_VERSION {
            return Err(ReplayError::UnsupportedVersion(version));
        }
        let sim_version = c.u16()?;
        if sim_version != SIM_VERSION {
            return Err(ReplayError::SimVersionMismatch(sim_version));
        }
        let header = ReplayHeader {
            sim_version,
            seed: c.u64()?,
            map_w: c.u16()?,
            map_h: c.u16()?,
            n_units: c.u16()?,
            n_players: c.u8()?,
            tick_rate: c.u8()?,
            n_ticks: c.u32()?,
        };
        if header.map_w < 1
            || header.map_w > MAX_MAP_SIDE
            || header.map_h < 1
            || header.map_h > MAX_MAP_SIDE
            || header.n_ticks > MAX_TICKS
        {
            return Err(ReplayError::Limits);
        }
        let n_records = c.u32()?;
        let mut records = Vec::new();
        let mut prev_tick = 0u32;
        for _ in 0..n_records {
            let tick = c.u32()?;
            if tick < prev_tick || tick >= header.n_ticks {
                return Err(ReplayError::RecordOrder);
            }
            prev_tick = tick;
            let player = c.u8()?;
            let kind = match c.u8()? {
                0 => {
                    let n = c.u16()?;
                    let mut units = Vec::with_capacity(usize::from(n));
                    for _ in 0..n {
                        units.push(EntityId(c.u32()?));
                    }
                    CommandKind::MoveTo {
                        units,
                        target: Vec2Fx::new(Fx::from_bits(c.i32()?), Fx::from_bits(c.i32()?)),
                    }
                }
                _ => return Err(ReplayError::Limits),
            };
            records.push((tick, PlayerCommand { player, kind }));
        }
        if c.off != bytes.len() {
            return Err(ReplayError::TrailingBytes);
        }
        Ok(Replay { header, records })
    }

    /// Replays the full match, invoking `on_tick(tick, state_hash)` after
    /// every tick. This is the single definition of "running a replay" shared
    /// by tests, the golden harness, sim-runner and (later) spectate.
    pub fn run(&self, mut on_tick: impl FnMut(u32, u64)) {
        let mut sim = Sim::new(SimConfig {
            seed: self.header.seed,
            map_w: self.header.map_w,
            map_h: self.header.map_h,
            n_units: self.header.n_units,
        });
        let mut idx = 0;
        let mut batch: Vec<PlayerCommand> = Vec::new();
        for t in 0..self.header.n_ticks {
            batch.clear();
            while idx < self.records.len() && self.records[idx].0 == t {
                batch.push(self.records[idx].1.clone());
                idx += 1;
            }
            sim.tick(&batch);
            on_tick(t, sim.state_hash());
        }
    }
}

struct Cursor<'a> {
    b: &'a [u8],
    off: usize,
}

impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], ReplayError> {
        let end = self.off.checked_add(n).ok_or(ReplayError::Truncated)?;
        let slice = self.b.get(self.off..end).ok_or(ReplayError::Truncated)?;
        self.off = end;
        Ok(slice)
    }

    fn u8(&mut self) -> Result<u8, ReplayError> {
        Ok(self.take(1)?[0])
    }

    fn u16(&mut self) -> Result<u16, ReplayError> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into().unwrap()))
    }

    fn u32(&mut self) -> Result<u32, ReplayError> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }

    fn i32(&mut self) -> Result<i32, ReplayError> {
        Ok(i32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }

    fn u64(&mut self) -> Result<u64, ReplayError> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Replay {
        let target = Vec2Fx::new(Fx::from_num(10), Fx::from_num(20));
        Replay {
            header: ReplayHeader {
                sim_version: SIM_VERSION,
                seed: 99,
                map_w: 64,
                map_h: 64,
                n_units: 10,
                n_players: 1,
                tick_rate: 20,
                n_ticks: 50,
            },
            records: vec![
                (
                    0,
                    PlayerCommand {
                        player: 0,
                        kind: CommandKind::MoveTo {
                            units: vec![EntityId(0), EntityId(3)],
                            target,
                        },
                    },
                ),
                (
                    7,
                    PlayerCommand {
                        player: 0,
                        kind: CommandKind::MoveTo {
                            units: vec![],
                            target,
                        },
                    },
                ),
                (
                    7,
                    PlayerCommand {
                        player: 0,
                        kind: CommandKind::MoveTo {
                            units: vec![EntityId(9)],
                            target: Vec2Fx::new(Fx::from_bits(-5), Fx::from_bits(i32::MAX)),
                        },
                    },
                ),
            ],
        }
    }

    #[test]
    fn roundtrip_preserves_everything() {
        let r = sample();
        assert_eq!(Replay::decode(&r.encode()), Ok(r));
    }

    #[test]
    fn rejects_bad_magic() {
        let mut bytes = sample().encode();
        bytes[0] = b'X';
        assert_eq!(Replay::decode(&bytes), Err(ReplayError::BadMagic));
    }

    #[test]
    fn rejects_truncation_at_every_boundary() {
        let bytes = sample().encode();
        for len in 0..bytes.len() {
            let got = Replay::decode(&bytes[..len]);
            assert!(got.is_err(), "decode succeeded on {len}-byte prefix");
        }
    }

    #[test]
    fn rejects_trailing_bytes() {
        let mut bytes = sample().encode();
        bytes.push(0);
        assert_eq!(Replay::decode(&bytes), Err(ReplayError::TrailingBytes));
    }

    #[test]
    fn rejects_out_of_order_records() {
        let mut r = sample();
        r.records.swap(0, 2);
        assert_eq!(Replay::decode(&r.encode()), Err(ReplayError::RecordOrder));
    }

    #[test]
    fn rejects_record_at_or_past_n_ticks() {
        let mut r = sample();
        r.records[2].0 = r.header.n_ticks;
        assert_eq!(Replay::decode(&r.encode()), Err(ReplayError::RecordOrder));
    }

    #[test]
    fn rejects_excessive_n_ticks() {
        let mut r = sample();
        r.header.n_ticks = MAX_TICKS + 1;
        assert_eq!(Replay::decode(&r.encode()), Err(ReplayError::Limits));
    }

    #[test]
    #[should_panic(expected = "MoveTo units exceed u16")]
    fn encode_panics_on_oversized_unit_list() {
        let mut r = sample();
        let CommandKind::MoveTo { units, .. } = &mut r.records[0].1.kind;
        *units = (0..=u32::from(u16::MAX)).map(EntityId).collect();
        r.encode();
    }

    #[test]
    fn rejects_invalid_map_limits() {
        for (w, h) in [(0, 64), (64, 0), (MAX_MAP_SIDE + 1, 64)] {
            let mut r = sample();
            r.header.map_w = w;
            r.header.map_h = h;
            assert_eq!(Replay::decode(&r.encode()), Err(ReplayError::Limits));
        }
    }

    #[test]
    fn rejects_sim_version_mismatch() {
        let mut r = sample();
        r.header.sim_version = SIM_VERSION + 1;
        assert_eq!(
            Replay::decode(&r.encode()),
            Err(ReplayError::SimVersionMismatch(SIM_VERSION + 1))
        );
    }

    #[test]
    fn run_matches_manually_driven_sim() {
        let r = sample();
        let mut manual = Sim::new(SimConfig {
            seed: r.header.seed,
            map_w: r.header.map_w,
            map_h: r.header.map_h,
            n_units: r.header.n_units,
        });
        let mut expected = Vec::new();
        for t in 0..r.header.n_ticks {
            let batch: Vec<PlayerCommand> = r
                .records
                .iter()
                .filter(|(tick, _)| *tick == t)
                .map(|(_, c)| c.clone())
                .collect();
            manual.tick(&batch);
            expected.push((t, manual.state_hash()));
        }
        let mut got = Vec::new();
        r.run(|t, h| got.push((t, h)));
        assert_eq!(got, expected);
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod prop_tests {
    use super::*;
    use proptest::prelude::*;

    fn arb_replay() -> impl Strategy<Value = Replay> {
        let cmd = (
            proptest::collection::vec((proptest::num::u32::ANY,), 0..6),
            proptest::num::i32::ANY,
            proptest::num::i32::ANY,
            proptest::num::u8::ANY,
        )
            .prop_map(|(ids, tx, ty, player)| PlayerCommand {
                player,
                kind: CommandKind::MoveTo {
                    units: ids.into_iter().map(|(i,)| EntityId(i)).collect(),
                    target: Vec2Fx::new(Fx::from_bits(tx), Fx::from_bits(ty)),
                },
            });
        (
            1u32..300,
            proptest::collection::vec(cmd, 0..12),
            proptest::num::u64::ANY,
        )
            .prop_flat_map(|(n_ticks, cmds, seed)| {
                let n = cmds.len();
                (
                    Just(n_ticks),
                    Just(cmds),
                    Just(seed),
                    proptest::collection::vec(0..n_ticks, n),
                )
            })
            .prop_map(|(n_ticks, cmds, seed, mut ticks)| {
                ticks.sort_unstable();
                Replay {
                    header: ReplayHeader {
                        sim_version: SIM_VERSION,
                        seed,
                        map_w: 64,
                        map_h: 64,
                        n_units: 30,
                        n_players: 1,
                        tick_rate: 20,
                        n_ticks,
                    },
                    records: ticks.into_iter().zip(cmds).collect(),
                }
            })
    }

    proptest! {
        #[test]
        fn roundtrip_is_identity(r in arb_replay()) {
            prop_assert_eq!(Replay::decode(&r.encode()), Ok(r));
        }

        #[test]
        fn decode_arbitrary_bytes_never_panics(
            bytes in proptest::collection::vec(proptest::num::u8::ANY, 0..2048),
        ) {
            let _ = Replay::decode(&bytes);
        }

        #[test]
        fn decode_mutated_encodings_never_panic(
            r in arb_replay(),
            idx in proptest::num::usize::ANY,
            val in proptest::num::u8::ANY,
        ) {
            let mut bytes = r.encode();
            let i = idx % bytes.len();
            bytes[i] = val;
            let _ = Replay::decode(&bytes);
        }
    }
}

use crate::command::{CombatTarget, CommandKind, PlayerCommand};
use crate::fx::{Fx, Vec2Fx};
use crate::sim::{SIM_VERSION, Sim, SimConfig, data_hash};
use crate::store::SlotId;

pub const MAGIC: [u8; 4] = *b"LSRP";
pub const FORMAT_VERSION: u16 = 1;
/// ~14 hours at 20 Hz. Caps the allocation and replay time an untrusted
/// file can demand.
pub const MAX_TICKS: u32 = 1_000_000;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct ReplayHeader {
    pub sim_version: u16,
    pub data_hash: u64,
    pub seed: u64,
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
    DataHashMismatch(u64),
    Truncated,
    RecordOrder,
    Limits,
    TrailingBytes,
}

/// Standalone command-batch codec: `n u16 | (player u8, kind)*` with the
/// exact per-command encoding replay records use — the network layer and
/// the replay file speak the same bytes.
pub fn encode_batch(cmds: &[PlayerCommand]) -> Vec<u8> {
    let mut out = Vec::new();
    let n = u16::try_from(cmds.len()).expect("batch exceeds u16");
    out.extend_from_slice(&n.to_le_bytes());
    for cmd in cmds {
        encode_command(&mut out, cmd);
    }
    out
}

pub fn decode_batch(bytes: &[u8]) -> Result<Vec<PlayerCommand>, ReplayError> {
    let mut c = Cursor { b: bytes, off: 0 };
    let n = c.u16()?;
    let mut cmds = Vec::new();
    for _ in 0..n {
        cmds.push(decode_command(&mut c)?);
    }
    if c.off != bytes.len() {
        return Err(ReplayError::TrailingBytes);
    }
    Ok(cmds)
}

fn encode_command(out: &mut Vec<u8>, cmd: &PlayerCommand) {
    out.push(cmd.player);
    match &cmd.kind {
        CommandKind::Move { units, target } => {
            out.push(0);
            put_ids(out, units);
            out.extend_from_slice(&target.x.to_bits().to_le_bytes());
            out.extend_from_slice(&target.y.to_bits().to_le_bytes());
        }
        CommandKind::Stop { units } => {
            out.push(1);
            put_ids(out, units);
        }
        CommandKind::Gather { units, tile } => {
            out.push(2);
            put_ids(out, units);
            out.extend_from_slice(&tile.0.to_le_bytes());
            out.extend_from_slice(&tile.1.to_le_bytes());
        }
        CommandKind::Train { building, unit } => {
            out.push(3);
            out.extend_from_slice(&building.index.to_le_bytes());
            out.extend_from_slice(&building.generation.to_le_bytes());
            out.push(unit.as_u8());
        }
        CommandKind::CancelQueue { building, slot } => {
            out.push(4);
            out.extend_from_slice(&building.index.to_le_bytes());
            out.extend_from_slice(&building.generation.to_le_bytes());
            out.push(*slot);
        }
        CommandKind::SetRally { building, target } => {
            out.push(5);
            out.extend_from_slice(&building.index.to_le_bytes());
            out.extend_from_slice(&building.generation.to_le_bytes());
            out.extend_from_slice(&target.x.to_bits().to_le_bytes());
            out.extend_from_slice(&target.y.to_bits().to_le_bytes());
        }
        CommandKind::Build {
            units,
            building,
            anchor,
        } => {
            out.push(6);
            put_ids(out, units);
            out.push(building.as_u8());
            out.extend_from_slice(&anchor.0.to_le_bytes());
            out.extend_from_slice(&anchor.1.to_le_bytes());
        }
        CommandKind::Attack { units, target } => {
            out.push(7);
            put_ids(out, units);
            let (tag, id) = match target {
                CombatTarget::Unit(id) => (0u8, id),
                CombatTarget::Building(id) => (1u8, id),
            };
            out.push(tag);
            out.extend_from_slice(&id.index.to_le_bytes());
            out.extend_from_slice(&id.generation.to_le_bytes());
        }
        CommandKind::AgeUp { building } => {
            out.push(8);
            out.extend_from_slice(&building.index.to_le_bytes());
            out.extend_from_slice(&building.generation.to_le_bytes());
        }
        CommandKind::Repair { units, building } => {
            out.push(9);
            put_ids(out, units);
            out.extend_from_slice(&building.index.to_le_bytes());
            out.extend_from_slice(&building.generation.to_le_bytes());
        }
        CommandKind::AttackMove { units, target } => {
            out.push(10);
            put_ids(out, units);
            out.extend_from_slice(&target.x.to_bits().to_le_bytes());
            out.extend_from_slice(&target.y.to_bits().to_le_bytes());
        }
        CommandKind::Garrison { units, building } => {
            out.push(11);
            put_ids(out, units);
            out.extend_from_slice(&building.index.to_le_bytes());
            out.extend_from_slice(&building.generation.to_le_bytes());
        }
        CommandKind::Ungarrison { building } => {
            out.push(12);
            out.extend_from_slice(&building.index.to_le_bytes());
            out.extend_from_slice(&building.generation.to_le_bytes());
        }
    }
}

fn decode_command(c: &mut Cursor) -> Result<PlayerCommand, ReplayError> {
    let player = c.u8()?;
    let kind = match c.u8()? {
        0 => CommandKind::Move {
            units: c.ids()?,
            target: Vec2Fx::new(Fx::from_bits(c.i32()?), Fx::from_bits(c.i32()?)),
        },
        1 => CommandKind::Stop { units: c.ids()? },
        2 => CommandKind::Gather {
            units: c.ids()?,
            tile: (c.u16()?, c.u16()?),
        },
        3 => CommandKind::Train {
            building: c.slot_id()?,
            unit: *sim_data::UNIT_TYPES
                .get(usize::from(c.u8()?))
                .ok_or(ReplayError::Limits)?,
        },
        4 => CommandKind::CancelQueue {
            building: c.slot_id()?,
            slot: c.u8()?,
        },
        5 => CommandKind::SetRally {
            building: c.slot_id()?,
            target: Vec2Fx::new(Fx::from_bits(c.i32()?), Fx::from_bits(c.i32()?)),
        },
        6 => CommandKind::Build {
            units: c.ids()?,
            building: *sim_data::BUILDING_TYPES
                .get(usize::from(c.u8()?))
                .ok_or(ReplayError::Limits)?,
            anchor: (c.u16()?, c.u16()?),
        },
        7 => CommandKind::Attack {
            units: c.ids()?,
            target: match c.u8()? {
                0 => CombatTarget::Unit(c.slot_id()?),
                1 => CombatTarget::Building(c.slot_id()?),
                _ => return Err(ReplayError::Limits),
            },
        },
        8 => CommandKind::AgeUp {
            building: c.slot_id()?,
        },
        9 => CommandKind::Repair {
            units: c.ids()?,
            building: c.slot_id()?,
        },
        10 => CommandKind::AttackMove {
            units: c.ids()?,
            target: Vec2Fx::new(Fx::from_bits(c.i32()?), Fx::from_bits(c.i32()?)),
        },
        11 => CommandKind::Garrison {
            units: c.ids()?,
            building: c.slot_id()?,
        },
        12 => CommandKind::Ungarrison {
            building: c.slot_id()?,
        },
        _ => return Err(ReplayError::Limits),
    };
    Ok(PlayerCommand { player, kind })
}

fn put_ids(out: &mut Vec<u8>, ids: &[SlotId]) {
    let n = u16::try_from(ids.len()).expect("command unit list exceeds u16");
    out.extend_from_slice(&n.to_le_bytes());
    for id in ids {
        out.extend_from_slice(&id.index.to_le_bytes());
        out.extend_from_slice(&id.generation.to_le_bytes());
    }
}

impl Replay {
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&MAGIC);
        out.extend_from_slice(&FORMAT_VERSION.to_le_bytes());
        out.extend_from_slice(&self.header.sim_version.to_le_bytes());
        out.extend_from_slice(&self.header.data_hash.to_le_bytes());
        out.extend_from_slice(&self.header.seed.to_le_bytes());
        out.extend_from_slice(&self.header.n_ticks.to_le_bytes());
        let n_records = u32::try_from(self.records.len()).expect("records exceed u32");
        out.extend_from_slice(&n_records.to_le_bytes());
        for (tick, cmd) in &self.records {
            out.extend_from_slice(&tick.to_le_bytes());
            encode_command(&mut out, cmd);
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
        let file_data_hash = c.u64()?;
        if file_data_hash != data_hash() {
            return Err(ReplayError::DataHashMismatch(file_data_hash));
        }
        let header = ReplayHeader {
            sim_version,
            data_hash: file_data_hash,
            seed: c.u64()?,
            n_ticks: c.u32()?,
        };
        if header.n_ticks > MAX_TICKS {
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
            records.push((tick, decode_command(&mut c)?));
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

    fn slot_id(&mut self) -> Result<SlotId, ReplayError> {
        Ok(SlotId {
            index: self.u32()?,
            generation: self.u32()?,
        })
    }

    fn ids(&mut self) -> Result<Vec<SlotId>, ReplayError> {
        let n = self.u16()?;
        let mut ids = Vec::with_capacity(usize::from(n));
        for _ in 0..n {
            ids.push(SlotId {
                index: self.u32()?,
                generation: self.u32()?,
            });
        }
        Ok(ids)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sid(index: u32, generation: u32) -> SlotId {
        SlotId { index, generation }
    }

    fn sample() -> Replay {
        let target = Vec2Fx::new(Fx::from_num(10), Fx::from_num(20));
        Replay {
            header: ReplayHeader {
                sim_version: SIM_VERSION,
                data_hash: data_hash(),
                seed: 99,
                n_ticks: 50,
            },
            records: vec![
                (
                    0,
                    PlayerCommand {
                        player: 0,
                        kind: CommandKind::Move {
                            units: vec![sid(0, 0), sid(3, 1)],
                            target,
                        },
                    },
                ),
                (
                    7,
                    PlayerCommand {
                        player: 1,
                        kind: CommandKind::Move {
                            units: vec![],
                            target: Vec2Fx::new(Fx::from_bits(-5), Fx::from_bits(i32::MAX)),
                        },
                    },
                ),
                (
                    7,
                    PlayerCommand {
                        player: 0,
                        kind: CommandKind::Stop {
                            units: vec![sid(2, 0)],
                        },
                    },
                ),
                (
                    9,
                    PlayerCommand {
                        player: 1,
                        kind: CommandKind::Gather {
                            units: vec![sid(4, 2)],
                            tile: (100, 27),
                        },
                    },
                ),
                (
                    11,
                    PlayerCommand {
                        player: 0,
                        kind: CommandKind::AttackMove {
                            units: vec![sid(5, 1)],
                            target,
                        },
                    },
                ),
                (
                    12,
                    PlayerCommand {
                        player: 1,
                        kind: CommandKind::Garrison {
                            units: vec![sid(2, 0)],
                            building: sid(0, 0),
                        },
                    },
                ),
                (
                    13,
                    PlayerCommand {
                        player: 1,
                        kind: CommandKind::Ungarrison {
                            building: sid(0, 0),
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
    fn batch_roundtrip_preserves_commands() {
        let cmds: Vec<PlayerCommand> = sample().records.into_iter().map(|(_, c)| c).collect();
        assert_eq!(decode_batch(&encode_batch(&cmds)), Ok(cmds));
        assert_eq!(decode_batch(&encode_batch(&[])), Ok(vec![]));
    }

    #[test]
    fn batch_decode_rejects_garbage_and_trailing_bytes() {
        let cmds = vec![sample().records[0].1.clone()];
        let mut bytes = encode_batch(&cmds);
        bytes.push(0);
        assert_eq!(decode_batch(&bytes), Err(ReplayError::TrailingBytes));
        assert!(decode_batch(&[9]).is_err());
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
            assert!(
                Replay::decode(&bytes[..len]).is_err(),
                "decode succeeded on {len}-byte prefix"
            );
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
    fn rejects_sim_version_mismatch() {
        let mut r = sample();
        r.header.sim_version = SIM_VERSION + 1;
        assert_eq!(
            Replay::decode(&r.encode()),
            Err(ReplayError::SimVersionMismatch(SIM_VERSION + 1))
        );
    }

    #[test]
    fn rejects_data_hash_mismatch() {
        let mut r = sample();
        r.header.data_hash ^= 1;
        assert_eq!(
            Replay::decode(&r.encode()),
            Err(ReplayError::DataHashMismatch(data_hash() ^ 1))
        );
    }

    #[test]
    #[should_panic(expected = "command unit list exceeds u16")]
    fn encode_panics_on_oversized_unit_list() {
        let mut r = sample();
        if let CommandKind::Move { units, .. } = &mut r.records[0].1.kind {
            *units = (0..=u32::from(u16::MAX)).map(|i| sid(i, 0)).collect();
        }
        r.encode();
    }

    #[test]
    fn run_matches_manually_driven_sim() {
        let mut r = sample();
        r.header.n_ticks = 10;
        let mut manual = Sim::new(SimConfig {
            seed: r.header.seed,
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

    fn arb_ids() -> impl Strategy<Value = Vec<SlotId>> {
        proptest::collection::vec(
            (proptest::num::u32::ANY, proptest::num::u32::ANY)
                .prop_map(|(index, generation)| SlotId { index, generation }),
            0..6,
        )
    }

    fn arb_replay() -> impl Strategy<Value = Replay> {
        let cmd = (
            arb_ids(),
            proptest::num::i32::ANY,
            proptest::num::i32::ANY,
            proptest::num::u8::ANY,
            0u8..13,
        )
            .prop_map(|(ids, tx, ty, player, variant)| PlayerCommand {
                player,
                kind: match variant {
                    0 => CommandKind::Move {
                        units: ids,
                        target: Vec2Fx::new(Fx::from_bits(tx), Fx::from_bits(ty)),
                    },
                    1 => CommandKind::Stop { units: ids },
                    2 => CommandKind::Gather {
                        units: ids,
                        tile: (tx as u16, ty as u16),
                    },
                    3 => CommandKind::Train {
                        building: SlotId {
                            index: tx as u32,
                            generation: ty as u32,
                        },
                        unit: sim_data::UNIT_TYPES[usize::from(player) % sim_data::N_UNIT_TYPES],
                    },
                    4 => CommandKind::CancelQueue {
                        building: SlotId {
                            index: tx as u32,
                            generation: ty as u32,
                        },
                        slot: player,
                    },
                    5 => CommandKind::SetRally {
                        building: SlotId {
                            index: tx as u32,
                            generation: ty as u32,
                        },
                        target: Vec2Fx::new(Fx::from_bits(tx), Fx::from_bits(ty)),
                    },
                    6 => CommandKind::Build {
                        units: ids,
                        building: sim_data::BUILDING_TYPES
                            [usize::from(player) % sim_data::N_BUILDING_TYPES],
                        anchor: (tx as u16, ty as u16),
                    },
                    7 => CommandKind::Attack {
                        units: ids,
                        target: if player % 2 == 0 {
                            CombatTarget::Unit(SlotId {
                                index: tx as u32,
                                generation: ty as u32,
                            })
                        } else {
                            CombatTarget::Building(SlotId {
                                index: tx as u32,
                                generation: ty as u32,
                            })
                        },
                    },
                    8 => CommandKind::AgeUp {
                        building: SlotId {
                            index: tx as u32,
                            generation: ty as u32,
                        },
                    },
                    9 => CommandKind::Repair {
                        units: ids,
                        building: SlotId {
                            index: tx as u32,
                            generation: ty as u32,
                        },
                    },
                    10 => CommandKind::AttackMove {
                        units: ids,
                        target: Vec2Fx::new(Fx::from_bits(tx), Fx::from_bits(ty)),
                    },
                    11 => CommandKind::Garrison {
                        units: ids,
                        building: SlotId {
                            index: tx as u32,
                            generation: ty as u32,
                        },
                    },
                    _ => CommandKind::Ungarrison {
                        building: SlotId {
                            index: tx as u32,
                            generation: ty as u32,
                        },
                    },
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
                        data_hash: data_hash(),
                        seed,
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
        fn batch_roundtrip_is_identity(r in arb_replay()) {
            let cmds: Vec<PlayerCommand> = r.records.into_iter().map(|(_, c)| c).collect();
            prop_assert_eq!(decode_batch(&encode_batch(&cmds)), Ok(cmds));
        }

        #[test]
        fn batch_decode_arbitrary_bytes_never_panics(
            bytes in proptest::collection::vec(proptest::num::u8::ANY, 0..2048),
        ) {
            let _ = decode_batch(&bytes);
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

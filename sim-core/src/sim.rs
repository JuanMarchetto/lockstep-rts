use crate::command::{CommandKind, PlayerCommand};
use crate::fx::{Fx, Vec2Fx};
use crate::hash::StateHasher;
use crate::rng::Pcg32;

pub const TICK_RATE: u32 = 20;
pub const SIM_VERSION: u16 = 1;
pub const MAX_MAP_SIDE: u16 = 1024;

const UNIT_SPEED_RAW: i32 = 3277;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct SimConfig {
    pub seed: u64,
    pub map_w: u16,
    pub map_h: u16,
    pub n_units: u16,
}

struct Units {
    pos: Vec<Vec2Fx>,
    target: Vec<Option<Vec2Fx>>,
    speed: Vec<Fx>,
}

pub struct Sim {
    cfg: SimConfig,
    tick_count: u32,
    rng: Pcg32,
    units: Units,
}

impl Sim {
    /// Panics on invalid config (zero-sized or oversized map): a malformed
    /// setup must fail loudly and identically on every peer.
    pub fn new(cfg: SimConfig) -> Self {
        assert!(cfg.map_w >= 1 && cfg.map_w <= MAX_MAP_SIDE);
        assert!(cfg.map_h >= 1 && cfg.map_h <= MAX_MAP_SIDE);
        let mut rng = Pcg32::new(cfg.seed, 0);
        let n = usize::from(cfg.n_units);
        let mut units = Units {
            pos: Vec::with_capacity(n),
            target: vec![None; n],
            speed: vec![Fx::from_bits(UNIT_SPEED_RAW); n],
        };
        for _ in 0..n {
            let x = rng.next_bounded(u32::from(cfg.map_w) << 16);
            let y = rng.next_bounded(u32::from(cfg.map_h) << 16);
            units.pos.push(Vec2Fx::new(
                Fx::from_bits(x as i32),
                Fx::from_bits(y as i32),
            ));
        }
        Sim {
            cfg,
            tick_count: 0,
            rng,
            units,
        }
    }

    pub fn tick(&mut self, commands: &[PlayerCommand]) {
        for cmd in commands {
            self.apply(cmd);
        }
        self.move_units();
        self.tick_count += 1;
    }

    pub fn tick_count(&self) -> u32 {
        self.tick_count
    }

    pub fn positions(&self) -> &[Vec2Fx] {
        &self.units.pos
    }

    pub fn state_hash(&self) -> u64 {
        let mut h = StateHasher::new();
        h.write_u16(SIM_VERSION);
        h.write_u32(self.tick_count);
        let (state, inc) = self.rng.state_for_hash();
        h.write_u64(state);
        h.write_u64(inc);
        h.write_u16(self.cfg.n_units);
        h.write_u16(self.cfg.map_w);
        h.write_u16(self.cfg.map_h);
        for i in 0..self.units.pos.len() {
            h.write_i32(self.units.pos[i].x.to_bits());
            h.write_i32(self.units.pos[i].y.to_bits());
            match self.units.target[i] {
                Some(t) => {
                    h.write_u8(1);
                    h.write_i32(t.x.to_bits());
                    h.write_i32(t.y.to_bits());
                }
                None => {
                    h.write_u8(0);
                    h.write_i32(0);
                    h.write_i32(0);
                }
            }
            h.write_i32(self.units.speed[i].to_bits());
        }
        h.finish()
    }

    fn apply(&mut self, cmd: &PlayerCommand) {
        match &cmd.kind {
            CommandKind::MoveTo { units, target } => {
                let t = self.clamp_to_map(*target);
                for id in units {
                    if let Some(slot) = self.units.target.get_mut(id.0 as usize) {
                        *slot = Some(t);
                    }
                }
            }
        }
    }

    fn clamp_to_map(&self, v: Vec2Fx) -> Vec2Fx {
        let max_x = Fx::from_bits(((u32::from(self.cfg.map_w) << 16) - 1) as i32);
        let max_y = Fx::from_bits(((u32::from(self.cfg.map_h) << 16) - 1) as i32);
        Vec2Fx::new(v.x.clamp(Fx::ZERO, max_x), v.y.clamp(Fx::ZERO, max_y))
    }

    fn move_units(&mut self) {
        for i in 0..self.units.pos.len() {
            let Some(t) = self.units.target[i] else {
                continue;
            };
            let pos = self.units.pos[i];
            let speed = self.units.speed[i];
            let d = t - pos;
            let dist = d.mag();
            if dist <= speed {
                self.units.pos[i] = t;
                self.units.target[i] = None;
            } else {
                // step = d * speed / dist in raw i64: (16+16 frac) / 16 frac = 16 frac.
                // dist > speed >= 0 here, so the division is never by zero.
                let step_x = (i64::from(d.x.to_bits()) * i64::from(speed.to_bits())
                    / i64::from(dist.to_bits())) as i32;
                let step_y = (i64::from(d.y.to_bits()) * i64::from(speed.to_bits())
                    / i64::from(dist.to_bits())) as i32;
                self.units.pos[i] = Vec2Fx::new(
                    Fx::from_bits(pos.x.to_bits().wrapping_add(step_x)),
                    Fx::from_bits(pos.y.to_bits().wrapping_add(step_y)),
                );
            }
        }
    }
}

#[cfg(test)]
impl Sim {
    pub(crate) fn test_set_pos(&mut self, i: usize, v: Vec2Fx) {
        self.units.pos[i] = v;
    }

    pub(crate) fn test_set_target(&mut self, i: usize, v: Option<Vec2Fx>) {
        self.units.target[i] = v;
    }

    pub(crate) fn test_set_speed(&mut self, i: usize, v: Fx) {
        self.units.speed[i] = v;
    }

    pub(crate) fn test_advance_rng(&mut self) {
        self.rng.next_u32();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::EntityId;

    fn cfg() -> SimConfig {
        SimConfig {
            seed: 20_260_709,
            map_w: 64,
            map_h: 64,
            n_units: 50,
        }
    }

    fn fxi(v: i32) -> Fx {
        Fx::from_num(v)
    }

    #[test]
    fn same_config_same_spawn_and_hash() {
        let a = Sim::new(cfg());
        let b = Sim::new(cfg());
        assert_eq!(a.positions(), b.positions());
        assert_eq!(a.state_hash(), b.state_hash());
    }

    #[test]
    fn different_seed_different_hash() {
        let a = Sim::new(cfg());
        let b = Sim::new(SimConfig { seed: 1, ..cfg() });
        assert_ne!(a.state_hash(), b.state_hash());
    }

    #[test]
    fn spawns_inside_map() {
        let sim = Sim::new(cfg());
        assert_eq!(sim.positions().len(), 50);
        for p in sim.positions() {
            assert!(p.x >= Fx::ZERO && p.x < fxi(64));
            assert!(p.y >= Fx::ZERO && p.y < fxi(64));
        }
    }

    #[test]
    fn hash_is_sensitive_to_every_state_field() {
        let base = Sim::new(cfg()).state_hash();

        let mut s = Sim::new(cfg());
        s.test_set_pos(3, Vec2Fx::new(fxi(1), fxi(1)));
        assert_ne!(s.state_hash(), base, "pos not hashed");

        let mut s = Sim::new(cfg());
        s.test_set_target(3, Some(Vec2Fx::new(fxi(1), fxi(1))));
        assert_ne!(s.state_hash(), base, "target not hashed");

        let mut s = Sim::new(cfg());
        s.test_set_speed(3, Fx::from_num(2));
        assert_ne!(s.state_hash(), base, "speed not hashed");

        let mut s = Sim::new(cfg());
        s.tick(&[]);
        assert_ne!(s.state_hash(), base, "tick count not hashed");
    }

    #[test]
    fn hash_is_sensitive_to_map_dims() {
        let zero_units = |w: u16, h: u16| {
            Sim::new(SimConfig {
                seed: 1,
                map_w: w,
                map_h: h,
                n_units: 0,
            })
            .state_hash()
        };
        let (a, b, c) = (zero_units(64, 64), zero_units(64, 65), zero_units(65, 64));
        assert_ne!(a, b);
        assert_ne!(a, c);
        assert_ne!(b, c);
    }

    #[test]
    fn hash_is_sensitive_to_target_value_not_just_presence() {
        let mut a = Sim::new(cfg());
        a.test_set_target(0, Some(Vec2Fx::new(fxi(1), fxi(1))));
        let mut b = Sim::new(cfg());
        b.test_set_target(0, Some(Vec2Fx::new(fxi(2), fxi(1))));
        assert_ne!(a.state_hash(), b.state_hash());
    }

    #[test]
    fn hash_is_sensitive_to_rng_state() {
        let mut sim = Sim::new(cfg());
        let before = sim.state_hash();
        sim.test_advance_rng();
        assert_ne!(sim.state_hash(), before);
    }

    #[test]
    fn zero_units_and_min_map_are_valid() {
        let mut sim = Sim::new(SimConfig {
            seed: 5,
            map_w: 1,
            map_h: 1,
            n_units: 0,
        });
        sim.tick(&[]);
        assert_eq!(sim.positions().len(), 0);
    }

    #[test]
    fn zero_speed_unit_with_target_never_moves_nor_panics() {
        let mut sim = Sim::new(cfg());
        sim.test_set_speed(0, Fx::ZERO);
        let start = sim.positions()[0];
        sim.tick(&[PlayerCommand {
            player: 0,
            kind: CommandKind::MoveTo {
                units: vec![EntityId(0)],
                target: Vec2Fx::new(fxi(60), fxi(60)),
            },
        }]);
        for _ in 0..10 {
            sim.tick(&[]);
        }
        assert_eq!(sim.positions()[0], start);
    }

    #[test]
    fn target_equal_to_position_clears_immediately() {
        let mut with_cmd = Sim::new(cfg());
        let here = with_cmd.positions()[0];
        with_cmd.tick(&[PlayerCommand {
            player: 0,
            kind: CommandKind::MoveTo {
                units: vec![EntityId(0)],
                target: here,
            },
        }]);
        let mut without_cmd = Sim::new(cfg());
        without_cmd.tick(&[]);
        assert_eq!(with_cmd.state_hash(), without_cmd.state_hash());
    }

    #[test]
    fn unit_parked_at_exact_map_corner_stays_put() {
        let mut sim = Sim::new(cfg());
        let corner = Vec2Fx::new(
            Fx::from_bits(((64u32 << 16) - 1) as i32),
            Fx::from_bits(((64u32 << 16) - 1) as i32),
        );
        sim.test_set_pos(0, corner);
        sim.tick(&[PlayerCommand {
            player: 0,
            kind: CommandKind::MoveTo {
                units: vec![EntityId(0)],
                target: Vec2Fx::new(fxi(500), fxi(500)),
            },
        }]);
        for _ in 0..5 {
            sim.tick(&[]);
        }
        assert_eq!(sim.positions()[0], corner);
    }

    #[test]
    fn unit_reaches_target_exactly_and_clears_it() {
        let mut sim = Sim::new(cfg());
        let start = sim.positions()[0];
        let target = Vec2Fx::new(start.x + Fx::ONE, start.y);
        let order = PlayerCommand {
            player: 0,
            kind: CommandKind::MoveTo {
                units: vec![EntityId(0)],
                target,
            },
        };
        sim.tick(core::slice::from_ref(&order));
        assert_ne!(sim.positions()[0], start, "unit did not move");
        for _ in 0..25 {
            sim.tick(&[]);
        }
        assert_eq!(sim.positions()[0], target, "unit did not arrive exactly");
        sim.tick(&[]);
        assert_eq!(sim.positions()[0], target, "unit moved after arrival");
    }

    #[test]
    fn out_of_range_entity_id_is_ignored() {
        let mut with_bad = Sim::new(cfg());
        let mut without = Sim::new(cfg());
        with_bad.tick(&[PlayerCommand {
            player: 0,
            kind: CommandKind::MoveTo {
                units: vec![EntityId(9999)],
                target: Vec2Fx::new(fxi(1), fxi(1)),
            },
        }]);
        without.tick(&[]);
        assert_eq!(with_bad.state_hash(), without.state_hash());
    }

    #[test]
    fn target_outside_map_is_clamped() {
        let mut sim = Sim::new(cfg());
        sim.tick(&[PlayerCommand {
            player: 0,
            kind: CommandKind::MoveTo {
                units: vec![EntityId(0)],
                target: Vec2Fx::new(fxi(500), fxi(-500)),
            },
        }]);
        for _ in 0..3000 {
            sim.tick(&[]);
        }
        let p = sim.positions()[0];
        assert!(p.x >= Fx::ZERO && p.x < fxi(64));
        assert!(p.y >= Fx::ZERO && p.y < fxi(64));
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod prop_tests {
    use super::*;
    use crate::command::EntityId;
    use proptest::prelude::*;

    fn arb_command() -> impl Strategy<Value = PlayerCommand> {
        (
            proptest::collection::vec(0u32..60, 0..8),
            proptest::num::i32::ANY,
            proptest::num::i32::ANY,
        )
            .prop_map(|(ids, txr, tyr)| PlayerCommand {
                player: 0,
                kind: CommandKind::MoveTo {
                    units: ids.into_iter().map(EntityId).collect(),
                    target: Vec2Fx::new(Fx::from_bits(txr), Fx::from_bits(tyr)),
                },
            })
    }

    proptest! {
        #[test]
        fn units_never_leave_the_map(
            map_w in 1u16..=64,
            map_h in 1u16..=64,
            n_units in 0u16..=50,
            cmds in proptest::collection::vec(arb_command(), 1..20),
        ) {
            let mut sim = Sim::new(SimConfig { seed: 3, map_w, map_h, n_units });
            for (i, cmd) in cmds.iter().enumerate() {
                sim.tick(core::slice::from_ref(cmd));
                if i % 3 == 0 {
                    sim.tick(&[]);
                }
            }
            for _ in 0..100 {
                sim.tick(&[]);
            }
            let bx = Fx::from_num(i32::from(map_w));
            let by = Fx::from_num(i32::from(map_h));
            for p in sim.positions() {
                prop_assert!(p.x >= Fx::ZERO && p.x < bx);
                prop_assert!(p.y >= Fx::ZERO && p.y < by);
            }
        }

        #[test]
        fn identical_inputs_produce_identical_hash_streams(
            seed in 0u64..u64::MAX,
            map_w in 1u16..=64,
            map_h in 1u16..=64,
            cmds in proptest::collection::vec(arb_command(), 0..10),
        ) {
            let cfg = SimConfig { seed, map_w, map_h, n_units: 30 };
            let mut a = Sim::new(cfg);
            let mut b = Sim::new(cfg);
            for tick in 0..200u32 {
                let batch: &[PlayerCommand] = if (tick as usize) < cmds.len() {
                    core::slice::from_ref(&cmds[tick as usize])
                } else {
                    &[]
                };
                a.tick(batch);
                b.tick(batch);
                prop_assert_eq!(a.state_hash(), b.state_hash(), "desync at tick {}", tick);
            }
        }

        #[test]
        fn movement_never_overshoots_per_axis(
            seed in proptest::num::u64::ANY,
            txr in proptest::num::i32::ANY,
            tyr in proptest::num::i32::ANY,
        ) {
            let mut sim = Sim::new(SimConfig { seed, map_w: 64, map_h: 64, n_units: 1 });
            sim.tick(&[PlayerCommand {
                player: 0,
                kind: CommandKind::MoveTo {
                    units: vec![EntityId(0)],
                    target: Vec2Fx::new(Fx::from_bits(txr), Fx::from_bits(tyr)),
                },
            }]);
            let max_raw = ((64u32 << 16) - 1) as i32;
            let t = (
                i64::from(txr.clamp(0, max_raw)),
                i64::from(tyr.clamp(0, max_raw)),
            );
            let mut prev = sim.positions()[0];
            for _ in 0..200 {
                sim.tick(&[]);
                let cur = sim.positions()[0];
                let gap = |axis: i64, p: Vec2Fx, get: fn(Vec2Fx) -> Fx| {
                    (axis - i64::from(get(p).to_bits())).abs()
                };
                prop_assert!(gap(t.0, cur, |p| p.x) <= gap(t.0, prev, |p| p.x));
                prop_assert!(gap(t.1, cur, |p| p.y) <= gap(t.1, prev, |p| p.y));
                prev = cur;
            }
        }
    }
}

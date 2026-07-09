use pathing::cache::FlowCache;
use pathing::nav::NavGrid;
use pathing::steer::{TileBuckets, separation};
use sim_data::{BuildingType, GameData, UnitType};

use crate::command::{CommandKind, PlayerCommand};
use crate::fx::{Fx, Vec2Fx};
use crate::hash::StateHasher;
use crate::rng::Pcg32;
use crate::store::{SlotId, Slots};
use crate::terrain::{MAP_SIDE, TerrainGrid, Tile, TilePos};

pub const TICK_RATE: u32 = 20;
pub const SIM_VERSION: u16 = 2;
pub const N_PLAYERS: usize = 2;

const ARRIVE_RAW: i32 = 1 << 14;
const SEPARATION_RADIUS_RAW: i32 = 1 << 15;
const FOREST_YIELD: u16 = 75;
const BERRY_YIELD: u16 = 100;
const FLOW_CACHE_CAPACITY: usize = 64;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct SimConfig {
    pub seed: u64,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct PlayerState {
    pub food: u32,
    pub wood: u32,
    pub age: u8,
    pub pop_used: u32,
    pub pop_cap: u32,
}

#[derive(Default)]
pub struct Units {
    pub slots: Slots,
    pub utype: Vec<UnitType>,
    pub player: Vec<u8>,
    pub pos: Vec<Vec2Fx>,
    pub hp: Vec<u32>,
    pub move_target: Vec<Option<Vec2Fx>>,
}

#[derive(Default)]
pub struct Buildings {
    pub slots: Slots,
    pub btype: Vec<BuildingType>,
    pub player: Vec<u8>,
    /// Top-left tile of the footprint.
    pub anchor: Vec<TilePos>,
    pub hp: Vec<u32>,
}

pub struct Sim {
    data: GameData,
    data_hash: u64,
    terrain: TerrainGrid,
    terrain_hash: u64,
    nav: NavGrid,
    flow: FlowCache,
    buckets: TileBuckets,
    tick_count: u32,
    rng: Pcg32,
    players: [PlayerState; N_PLAYERS],
    units: Units,
    buildings: Buildings,
    /// Remaining resource per tile (Forest/Berries tiles only, 0 elsewhere).
    resources: Vec<u16>,
}

pub fn data_hash() -> u64 {
    let mut h = StateHasher::new();
    for chunk in [
        sim_data::UNITS_RON,
        sim_data::BUILDINGS_RON,
        sim_data::GAME_RON,
    ] {
        h.write_u64(chunk.len() as u64);
        for b in chunk.as_bytes() {
            h.write_u8(*b);
        }
    }
    h.finish()
}

pub fn tile_of(pos: Vec2Fx) -> (u16, u16) {
    let side = i32::from(MAP_SIDE) - 1;
    (
        (pos.x.to_bits() >> 16).clamp(0, side) as u16,
        (pos.y.to_bits() >> 16).clamp(0, side) as u16,
    )
}

pub fn tile_center(x: u16, y: u16) -> Vec2Fx {
    Vec2Fx::new(
        Fx::from_bits(((u32::from(x) << 16) | 0x8000) as i32),
        Fx::from_bits(((u32::from(y) << 16) | 0x8000) as i32),
    )
}

fn clamp_to_map(v: Vec2Fx) -> Vec2Fx {
    let max = Fx::from_bits(((u32::from(MAP_SIDE) << 16) - 1) as i32);
    Vec2Fx::new(v.x.clamp(Fx::ZERO, max), v.y.clamp(Fx::ZERO, max))
}

impl Sim {
    pub fn new(cfg: SimConfig) -> Sim {
        let data = GameData::load();
        let (terrain, starts) = TerrainGrid::generate(cfg.seed);
        let terrain_hash = {
            let mut h = StateHasher::new();
            terrain.hash_into(&mut h);
            h.finish()
        };
        let side = usize::from(MAP_SIDE);
        let mut resources = vec![0u16; side * side];
        for y in 0..MAP_SIDE {
            for x in 0..MAP_SIDE {
                resources[usize::from(y) * side + usize::from(x)] = match terrain.tile(x, y) {
                    Tile::Forest => FOREST_YIELD,
                    Tile::Berries => BERRY_YIELD,
                    Tile::Grass | Tile::Water => 0,
                };
            }
        }
        let nav = NavGrid::from_blocked_fn(MAP_SIDE, MAP_SIDE, |x, y| !terrain.is_passable(x, y));
        let start_player = PlayerState {
            food: data.rules.start_food,
            wood: data.rules.start_wood,
            age: 1,
            pop_used: 0,
            pop_cap: 0,
        };
        let mut sim = Sim {
            data,
            data_hash: data_hash(),
            terrain,
            terrain_hash,
            nav,
            flow: FlowCache::new(FLOW_CACHE_CAPACITY),
            buckets: TileBuckets::new(MAP_SIDE, MAP_SIDE),
            tick_count: 0,
            rng: Pcg32::new(cfg.seed, 0),
            players: [start_player; N_PLAYERS],
            units: Units::default(),
            buildings: Buildings::default(),
            resources,
        };
        for (p, start) in starts.iter().enumerate() {
            sim.spawn_start(p as u8, *start);
        }
        sim
    }

    fn spawn_start(&mut self, player: u8, start: TilePos) {
        self.spawn_building(
            BuildingType::TownCenter,
            player,
            TilePos {
                x: start.x - 1,
                y: start.y - 1,
            },
        );
        let n_villagers = self.data.rules.start_villagers as u16;
        for k in 0..n_villagers {
            self.spawn_unit(
                UnitType::Villager,
                player,
                tile_center(start.x - 1 + k, start.y + 2),
            );
        }
        let n_scouts = self.data.rules.start_scouts as u16;
        for k in 0..n_scouts {
            self.spawn_unit(
                UnitType::Scout,
                player,
                tile_center(start.x + k, start.y + 3),
            );
        }
    }

    fn spawn_unit(&mut self, utype: UnitType, player: u8, pos: Vec2Fx) -> SlotId {
        let stats = self.data.unit(utype);
        let hp = stats.hp;
        let pop = stats.pop;
        self.players[usize::from(player)].pop_used += pop;
        let (id, reused) = self.units.slots.spawn();
        let i = id.index as usize;
        if reused {
            self.units.utype[i] = utype;
            self.units.player[i] = player;
            self.units.pos[i] = pos;
            self.units.hp[i] = hp;
            self.units.move_target[i] = None;
        } else {
            self.units.utype.push(utype);
            self.units.player.push(player);
            self.units.pos.push(pos);
            self.units.hp.push(hp);
            self.units.move_target.push(None);
        }
        id
    }

    fn spawn_building(&mut self, btype: BuildingType, player: u8, anchor: TilePos) -> SlotId {
        let stats = self.data.building(btype);
        let hp = stats.hp;
        let (fw, fh) = stats.footprint;
        let pop_provided = stats.pop_provided;
        for dy in 0..fh {
            for dx in 0..fw {
                self.nav.set_blocked(anchor.x + dx, anchor.y + dy, true);
            }
        }
        self.players[usize::from(player)].pop_cap += pop_provided;
        let (id, reused) = self.buildings.slots.spawn();
        let i = id.index as usize;
        if reused {
            self.buildings.btype[i] = btype;
            self.buildings.player[i] = player;
            self.buildings.anchor[i] = anchor;
            self.buildings.hp[i] = hp;
        } else {
            self.buildings.btype.push(btype);
            self.buildings.player.push(player);
            self.buildings.anchor.push(anchor);
            self.buildings.hp.push(hp);
        }
        id
    }

    pub fn tick(&mut self, commands: &[PlayerCommand]) {
        for cmd in commands {
            self.apply(cmd);
        }
        self.move_units();
        self.tick_count += 1;
    }

    pub fn state_hash(&self) -> u64 {
        let mut h = StateHasher::new();
        h.write_u16(SIM_VERSION);
        h.write_u64(self.data_hash);
        h.write_u64(self.terrain_hash);
        h.write_u32(self.tick_count);
        let (state, inc) = self.rng.state_for_hash();
        h.write_u64(state);
        h.write_u64(inc);
        for p in &self.players {
            h.write_u32(p.food);
            h.write_u32(p.wood);
            h.write_u8(p.age);
            h.write_u32(p.pop_used);
            h.write_u32(p.pop_cap);
        }
        h.write_u32(self.units.slots.live_count());
        for id in self.units.slots.iter_live() {
            let i = id.index as usize;
            h.write_u32(id.index);
            h.write_u32(id.generation);
            h.write_u8(self.units.utype[i].as_u8());
            h.write_u8(self.units.player[i]);
            h.write_i32(self.units.pos[i].x.to_bits());
            h.write_i32(self.units.pos[i].y.to_bits());
            h.write_u32(self.units.hp[i]);
            match self.units.move_target[i] {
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
        }
        h.write_u32(self.buildings.slots.live_count());
        for id in self.buildings.slots.iter_live() {
            let i = id.index as usize;
            h.write_u32(id.index);
            h.write_u32(id.generation);
            h.write_u8(self.buildings.btype[i].as_u8());
            h.write_u8(self.buildings.player[i]);
            h.write_u16(self.buildings.anchor[i].x);
            h.write_u16(self.buildings.anchor[i].y);
            h.write_u32(self.buildings.hp[i]);
        }
        for r in &self.resources {
            h.write_u16(*r);
        }
        h.finish()
    }

    pub fn tick_count(&self) -> u32 {
        self.tick_count
    }

    pub fn terrain(&self) -> &TerrainGrid {
        &self.terrain
    }

    pub fn player(&self, p: u8) -> &PlayerState {
        &self.players[usize::from(p)]
    }

    pub fn resource_at(&self, x: u16, y: u16) -> u16 {
        self.resources[usize::from(y) * usize::from(MAP_SIDE) + usize::from(x)]
    }

    pub fn live_unit_ids(&self, player: u8) -> Vec<SlotId> {
        self.units
            .slots
            .iter_live()
            .filter(|id| self.units.player[id.index as usize] == player)
            .collect()
    }

    pub fn unit_pos(&self, id: SlotId) -> Option<Vec2Fx> {
        self.units
            .slots
            .is_live(id)
            .then(|| self.units.pos[id.index as usize])
    }

    pub fn units_render(&self) -> impl Iterator<Item = (SlotId, UnitType, u8, Vec2Fx)> + '_ {
        self.units.slots.iter_live().map(|id| {
            let i = id.index as usize;
            (
                id,
                self.units.utype[i],
                self.units.player[i],
                self.units.pos[i],
            )
        })
    }

    pub fn buildings_render(
        &self,
    ) -> impl Iterator<Item = (SlotId, BuildingType, u8, TilePos, u32)> + '_ {
        self.buildings.slots.iter_live().map(|id| {
            let i = id.index as usize;
            (
                id,
                self.buildings.btype[i],
                self.buildings.player[i],
                self.buildings.anchor[i],
                self.buildings.hp[i],
            )
        })
    }

    fn apply(&mut self, cmd: &PlayerCommand) {
        match &cmd.kind {
            CommandKind::Move { units, target } => {
                let t = clamp_to_map(*target);
                for id in units {
                    if self.owns_unit(cmd.player, *id) {
                        self.units.move_target[id.index as usize] = Some(t);
                    }
                }
            }
            CommandKind::Stop { units } => {
                for id in units {
                    if self.owns_unit(cmd.player, *id) {
                        self.units.move_target[id.index as usize] = None;
                    }
                }
            }
        }
    }

    fn owns_unit(&self, player: u8, id: SlotId) -> bool {
        self.units.slots.is_live(id) && self.units.player[id.index as usize] == player
    }

    // Sequential in-place update in ascending row order: unit i sees the
    // already-updated positions of lower rows. Deterministic by fixed order.
    fn move_units(&mut self) {
        let Sim {
            units,
            nav,
            flow,
            buckets,
            data,
            ..
        } = self;
        buckets.rebuild(
            units
                .slots
                .iter_live()
                .map(|id| (id.index, units.pos[id.index as usize])),
        );
        let sep_radius = Fx::from_bits(SEPARATION_RADIUS_RAW);
        let live: Vec<u32> = units.slots.iter_live().map(|id| id.index).collect();
        for i in live {
            let i = i as usize;
            let pos = units.pos[i];
            // Push is mutual: idle units also yield to separation, otherwise
            // a parked unit becomes an immovable wall for its own team.
            let (mut vx, mut vy) = (0i64, 0i64);
            if let Some(goal) = units.move_target[i] {
                let d = goal - pos;
                let dist = d.mag();
                if dist.to_bits() <= ARRIVE_RAW {
                    units.move_target[i] = None;
                } else {
                    let speed = Fx::from_bits(data.unit(units.utype[i]).speed_raw);
                    let unit_tile = tile_of(pos);
                    let goal_tile = tile_of(goal);
                    let flow_dir = if unit_tile == goal_tile {
                        None
                    } else {
                        flow.get(nav, goal_tile).dir_at(unit_tile.0, unit_tile.1)
                    };
                    (vx, vy) = match flow_dir {
                        Some(dir) => (
                            (i64::from(dir.x.to_bits()) * i64::from(speed.to_bits())) >> 16,
                            (i64::from(dir.y.to_bits()) * i64::from(speed.to_bits())) >> 16,
                        ),
                        None => {
                            let step = speed.min(dist);
                            (
                                i64::from(d.x.to_bits()) * i64::from(step.to_bits())
                                    / i64::from(dist.to_bits()),
                                i64::from(d.y.to_bits()) * i64::from(step.to_bits())
                                    / i64::from(dist.to_bits()),
                            )
                        }
                    };
                }
            }
            let sep = separation(i as u32, pos, sep_radius, buckets, &units.pos);
            vx += i64::from(sep.x.to_bits()) / 4;
            vy += i64::from(sep.y.to_bits()) / 4;
            if vx == 0 && vy == 0 {
                continue;
            }
            let max_raw = ((u32::from(MAP_SIDE) << 16) - 1) as i32;
            let nx = (i64::from(pos.x.to_bits()) + vx).clamp(0, i64::from(max_raw)) as i32;
            let ny = (i64::from(pos.y.to_bits()) + vy).clamp(0, i64::from(max_raw)) as i32;
            let candidates = [
                Vec2Fx::new(Fx::from_bits(nx), Fx::from_bits(ny)),
                Vec2Fx::new(Fx::from_bits(nx), pos.y),
                Vec2Fx::new(pos.x, Fx::from_bits(ny)),
            ];
            for cand in candidates {
                let (tx, ty) = tile_of(cand);
                if !nav.is_blocked(i32::from(tx), i32::from(ty)) {
                    units.pos[i] = cand;
                    break;
                }
            }
        }
    }
}

#[cfg(test)]
impl Sim {
    pub(crate) fn test_set_unit_pos(&mut self, row: usize, v: Vec2Fx) {
        self.units.pos[row] = v;
    }

    pub(crate) fn test_set_unit_hp(&mut self, row: usize, v: u32) {
        self.units.hp[row] = v;
    }

    pub(crate) fn test_set_move_target(&mut self, row: usize, v: Option<Vec2Fx>) {
        self.units.move_target[row] = v;
    }

    pub(crate) fn test_set_building_hp(&mut self, row: usize, v: u32) {
        self.buildings.hp[row] = v;
    }

    pub(crate) fn test_set_player_food(&mut self, p: usize, v: u32) {
        self.players[p].food = v;
    }

    pub(crate) fn test_set_resource(&mut self, x: u16, y: u16, v: u16) {
        self.resources[usize::from(y) * usize::from(MAP_SIDE) + usize::from(x)] = v;
    }

    pub(crate) fn test_advance_rng(&mut self) {
        self.rng.next_u32();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sim() -> Sim {
        Sim::new(SimConfig { seed: 20_260_709 })
    }

    fn move_cmd(player: u8, units: Vec<SlotId>, target: Vec2Fx) -> PlayerCommand {
        PlayerCommand {
            player,
            kind: CommandKind::Move { units, target },
        }
    }

    #[test]
    fn same_seed_same_hash_different_seed_different() {
        assert_eq!(sim().state_hash(), sim().state_hash());
        assert_ne!(
            sim().state_hash(),
            Sim::new(SimConfig { seed: 1 }).state_hash()
        );
    }

    #[test]
    fn starting_state_matches_game_rules() {
        let s = sim();
        let rules = &GameData::load().rules;
        for p in 0..N_PLAYERS as u8 {
            let ps = s.player(p);
            assert_eq!(ps.food, rules.start_food);
            assert_eq!(ps.wood, rules.start_wood);
            assert_eq!(ps.age, 1);
            let ids = s.live_unit_ids(p);
            assert_eq!(ids.len() as u32, rules.start_villagers + rules.start_scouts);
            assert_eq!(ps.pop_used, rules.start_villagers + rules.start_scouts);
            assert!(ps.pop_cap >= ps.pop_used);
        }
        let tcs = s
            .buildings_render()
            .filter(|(_, b, _, _, _)| *b == BuildingType::TownCenter)
            .count();
        assert_eq!(tcs, 2);
    }

    #[test]
    fn town_center_blocks_navigation_tiles() {
        let s = sim();
        let anchor = s
            .buildings_render()
            .find(|(_, b, pl, _, _)| *b == BuildingType::TownCenter && *pl == 0)
            .map(|(_, _, _, a, _)| a)
            .unwrap();
        assert!(s.nav.is_blocked(i32::from(anchor.x), i32::from(anchor.y)));
        assert!(
            s.nav
                .is_blocked(i32::from(anchor.x) + 2, i32::from(anchor.y) + 2)
        );
    }

    #[test]
    fn hash_is_sensitive_to_every_state_field() {
        let base = sim().state_hash();

        let mut s = sim();
        s.test_set_unit_pos(0, tile_center(60, 60));
        assert_ne!(s.state_hash(), base, "unit pos not hashed");

        let mut s = sim();
        s.test_set_unit_hp(0, 1);
        assert_ne!(s.state_hash(), base, "unit hp not hashed");

        let mut s = sim();
        s.test_set_move_target(0, Some(tile_center(60, 60)));
        assert_ne!(s.state_hash(), base, "move target not hashed");

        let mut s = sim();
        s.test_set_building_hp(0, 1);
        assert_ne!(s.state_hash(), base, "building hp not hashed");

        let mut s = sim();
        s.test_set_player_food(1, 9999);
        assert_ne!(s.state_hash(), base, "player food not hashed");

        let mut s = sim();
        s.test_set_resource(64, 64, 7);
        assert_ne!(s.state_hash(), base, "resource grid not hashed");

        let mut s = sim();
        s.test_advance_rng();
        assert_ne!(s.state_hash(), base, "rng not hashed");

        let mut s = sim();
        s.tick(&[]);
        assert_ne!(s.state_hash(), base, "tick count not hashed");
    }

    #[test]
    fn move_command_advances_own_unit_toward_target() {
        let mut s = sim();
        let ids = s.live_unit_ids(0);
        let start = s.unit_pos(ids[0]).unwrap();
        let target = tile_center(tile_of(start).0 + 6, tile_of(start).1);
        let d0 = (target - start).mag();
        s.tick(&[move_cmd(0, vec![ids[0]], target)]);
        for _ in 0..300 {
            s.tick(&[]);
        }
        let d1 = (target - s.unit_pos(ids[0]).unwrap()).mag();
        assert!(d1 < d0, "unit did not approach target: {d0:?} -> {d1:?}");
        assert!(
            d1 < Fx::ONE,
            "unit should push through idle friends and arrive: {d1:?}"
        );
    }

    #[test]
    fn commanding_enemy_units_is_a_noop() {
        let mut a = sim();
        let mut b = sim();
        let enemy_ids = a.live_unit_ids(1);
        a.tick(&[move_cmd(0, enemy_ids, tile_center(64, 64))]);
        b.tick(&[]);
        assert_eq!(a.state_hash(), b.state_hash());
    }

    #[test]
    fn stale_slot_ids_are_ignored() {
        let mut a = sim();
        let mut b = sim();
        let mut id = a.live_unit_ids(0)[0];
        id.generation += 7;
        a.tick(&[move_cmd(0, vec![id], tile_center(64, 64))]);
        b.tick(&[]);
        assert_eq!(a.state_hash(), b.state_hash());
    }

    #[test]
    fn units_travel_across_the_map_via_flow_fields() {
        let mut s = sim();
        let ids = s.live_unit_ids(0);
        let start = s.unit_pos(ids[0]).unwrap();
        let enemy_tc = s
            .buildings_render()
            .find(|(_, b, p, _, _)| *b == BuildingType::TownCenter && *p == 1)
            .map(|(_, _, _, a, _)| a)
            .unwrap();
        let target = tile_center(enemy_tc.x.saturating_sub(3), enemy_tc.y.saturating_sub(3));
        let d0 = (target - start).mag();
        s.tick(&[move_cmd(0, ids.clone(), target)]);
        for _ in 0..2000 {
            s.tick(&[]);
        }
        let d1 = (target - s.unit_pos(ids[0]).unwrap()).mag();
        assert!(
            d1 < d0 / 4,
            "unit should cross most of the map: {d0:?} -> {d1:?}"
        );
    }

    #[test]
    fn stop_clears_the_move_target() {
        let mut s = sim();
        let ids = s.live_unit_ids(0);
        let far = tile_center(100, 100);
        s.tick(&[move_cmd(0, ids.clone(), far)]);
        s.tick(&[PlayerCommand {
            player: 0,
            kind: CommandKind::Stop { units: ids.clone() },
        }]);
        let before = s.unit_pos(ids[0]).unwrap();
        for _ in 0..20 {
            s.tick(&[]);
        }
        assert_eq!(s.unit_pos(ids[0]).unwrap(), before);
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod prop_tests {
    use super::*;
    use proptest::prelude::*;

    fn arb_cmd() -> impl Strategy<Value = (u8, usize, i32, i32)> {
        (
            0u8..2,
            0usize..8,
            proptest::num::i32::ANY,
            proptest::num::i32::ANY,
        )
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(24))]
        #[test]
        fn units_never_occupy_blocked_tiles(
            seed in proptest::num::u64::ANY,
            cmds in proptest::collection::vec(arb_cmd(), 1..8),
        ) {
            let mut s = Sim::new(SimConfig { seed });
            for (p, nth, txr, tyr) in cmds {
                let ids = s.live_unit_ids(p);
                let picked: Vec<_> = ids.into_iter().skip(nth).take(3).collect();
                let target = Vec2Fx::new(Fx::from_bits(txr), Fx::from_bits(tyr));
                s.tick(&[PlayerCommand { player: p, kind: CommandKind::Move { units: picked, target } }]);
                for _ in 0..30 {
                    s.tick(&[]);
                }
            }
            for p in 0..N_PLAYERS as u8 {
                for id in s.live_unit_ids(p) {
                    let pos = s.unit_pos(id).unwrap();
                    let (tx, ty) = tile_of(pos);
                    prop_assert!(
                        !s.nav.is_blocked(i32::from(tx), i32::from(ty)),
                        "unit on blocked tile {tx},{ty}"
                    );
                    prop_assert!(pos.x >= Fx::ZERO && pos.x < Fx::from_num(i32::from(MAP_SIDE)));
                    prop_assert!(pos.y >= Fx::ZERO && pos.y < Fx::from_num(i32::from(MAP_SIDE)));
                }
            }
        }

        #[test]
        fn identical_inputs_identical_hash_streams(
            seed in proptest::num::u64::ANY,
            txr in proptest::num::i32::ANY,
            tyr in proptest::num::i32::ANY,
        ) {
            let cfg = SimConfig { seed };
            let mut a = Sim::new(cfg);
            let mut b = Sim::new(cfg);
            let target = Vec2Fx::new(Fx::from_bits(txr), Fx::from_bits(tyr));
            let ids = a.live_unit_ids(0);
            let cmd = PlayerCommand { player: 0, kind: CommandKind::Move { units: ids, target } };
            a.tick(core::slice::from_ref(&cmd));
            b.tick(core::slice::from_ref(&cmd));
            for t in 0..100u32 {
                a.tick(&[]);
                b.tick(&[]);
                prop_assert_eq!(a.state_hash(), b.state_hash(), "desync at tick {}", t);
            }
        }
    }
}

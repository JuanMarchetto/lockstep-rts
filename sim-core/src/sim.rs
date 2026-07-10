use pathing::cache::FlowCache;
use pathing::nav::NavGrid;
use pathing::steer::{TileBuckets, separation};
use sim_data::{BuildingType, GameData, ResourceKind, UnitType};

use crate::command::{CombatTarget, CommandKind, PlayerCommand};
use crate::fx::{Fx, Vec2Fx};
use crate::hash::StateHasher;
use crate::rng::Pcg32;
use crate::store::{SlotId, Slots};
use crate::terrain::{MAP_SIDE, TerrainGrid, Tile, TilePos};

pub const TICK_RATE: u32 = 20;
pub const SIM_VERSION: u16 = 14;
pub const N_PLAYERS: usize = 2;

const ARRIVE_RAW: i32 = 1 << 14;
const SEPARATION_RADIUS_RAW: i32 = 1 << 15;
const FOREST_YIELD: u16 = 75;
const BERRY_YIELD: u16 = 100;
const FLOW_CACHE_CAPACITY: usize = 64;
const GATHER_RANGE_RAW: i32 = 78_643;
const RETARGET_RADIUS: i32 = 3;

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

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Task {
    #[default]
    None,
    Gather {
        tile: (u16, u16),
    },
    DropOff {
        resume: (u16, u16),
    },
    Build {
        site: SlotId,
    },
    Garrison {
        building: SlotId,
    },
}

#[derive(Default)]
pub struct Units {
    pub slots: Slots,
    pub utype: Vec<UnitType>,
    pub player: Vec<u8>,
    pub pos: Vec<Vec2Fx>,
    pub hp: Vec<u32>,
    pub move_target: Vec<Option<Vec2Fx>>,
    pub task: Vec<Task>,
    pub carried_kind: Vec<ResourceKind>,
    pub carried: Vec<u16>,
    pub work_timer: Vec<u32>,
    pub combat_target: Vec<Option<CombatTarget>>,
    pub cooldown: Vec<u32>,
    /// Attack-move destination: while set, the unit auto-engages en route
    /// and resumes toward this point when its target dies.
    pub attack_move: Vec<Option<Vec2Fx>>,
    /// The building sheltering this unit; garrisoned units leave the field.
    pub garrisoned_in: Vec<Option<SlotId>>,
}

pub const MAX_QUEUE: usize = 5;

#[derive(Default)]
pub struct Buildings {
    pub slots: Slots,
    pub btype: Vec<BuildingType>,
    pub player: Vec<u8>,
    /// Top-left tile of the footprint.
    pub anchor: Vec<TilePos>,
    pub hp: Vec<u32>,
    /// FIFO production queue: (unit, remaining ticks). Head trains first.
    pub queue: Vec<Vec<(UnitType, u32)>>,
    pub rally: Vec<Option<Vec2Fx>>,
    /// Construction progress in percent-ticks; target = build_time * 100.
    pub progress: Vec<u32>,
    pub complete: Vec<bool>,
    pub cooldown: Vec<u32>,
    /// Remaining research ticks (age-up) — blocks the training queue.
    pub researching: Vec<Option<u32>>,
    pub garrison: Vec<Vec<SlotId>>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MatchResult {
    Winner(u8),
    Draw,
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
    result: Option<MatchResult>,
    fog: [Fog; N_PLAYERS],
    /// Disc offsets per integer radius, shared by every LOS stamp.
    discs: Vec<Vec<(i16, i16)>>,
}

/// One bit per tile; 128*128 tiles = 256 u64 words per grid.
#[derive(Clone)]
pub struct Fog {
    pub explored: Vec<u64>,
    pub visible: Vec<u64>,
}

impl Fog {
    fn new() -> Fog {
        let words = usize::from(MAP_SIDE) * usize::from(MAP_SIDE) / 64;
        Fog {
            explored: vec![0; words],
            visible: vec![0; words],
        }
    }

    fn get(grid: &[u64], x: u16, y: u16) -> bool {
        let idx = usize::from(y) * usize::from(MAP_SIDE) + usize::from(x);
        grid[idx >> 6] & (1u64 << (idx & 63)) != 0
    }

    fn set(grid: &mut [u64], x: u16, y: u16) {
        let idx = usize::from(y) * usize::from(MAP_SIDE) + usize::from(x);
        grid[idx >> 6] |= 1u64 << (idx & 63);
    }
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

fn stamp_disc(grid: &mut [u64], disc: &[(i16, i16)], cx: u16, cy: u16) {
    for (dx, dy) in disc {
        let x = i32::from(cx) + i32::from(*dx);
        let y = i32::from(cy) + i32::from(*dy);
        if x >= 0 && y >= 0 && x < i32::from(MAP_SIDE) && y < i32::from(MAP_SIDE) {
            Fog::set(grid, x as u16, y as u16);
        }
    }
}

fn build_discs(max_radius: i16) -> Vec<Vec<(i16, i16)>> {
    (0..=max_radius)
        .map(|r| {
            let mut disc = Vec::new();
            for dy in -r..=r {
                for dx in -r..=r {
                    if i32::from(dx) * i32::from(dx) + i32::from(dy) * i32::from(dy)
                        <= i32::from(r) * i32::from(r)
                    {
                        disc.push((dx, dy));
                    }
                }
            }
            disc
        })
        .collect()
}

/// Fixed-point reach from a unit to a building it works at or garrisons:
/// half the footprint plus one tile.
fn interact_reach(footprint: (u16, u16)) -> i32 {
    (i32::from(footprint.0.max(footprint.1)) << 16) / 2 + 65536
}

/// Farms are walkable: units gather standing on the plot and never wedge
/// against it returning to a drop-off. Every other building blocks the grid.
fn building_blocks_nav(btype: BuildingType) -> bool {
    !matches!(btype, BuildingType::Farm)
}

fn building_center(anchor: TilePos, footprint: (u16, u16)) -> Vec2Fx {
    Vec2Fx::new(
        Fx::from_bits(((u32::from(anchor.x) << 16) + ((u32::from(footprint.0) << 16) / 2)) as i32),
        Fx::from_bits(((u32::from(anchor.y) << 16) + ((u32::from(footprint.1) << 16) / 2)) as i32),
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
            result: None,
            fog: [Fog::new(), Fog::new()],
            discs: build_discs(12),
        };
        for (p, start) in starts.iter().enumerate() {
            sim.spawn_start(p as u8, *start);
        }
        sim.fog_tick();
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
            self.units.task[i] = Task::None;
            self.units.carried_kind[i] = ResourceKind::Food;
            self.units.carried[i] = 0;
            self.units.work_timer[i] = 0;
            self.units.combat_target[i] = None;
            self.units.cooldown[i] = 0;
            self.units.attack_move[i] = None;
            self.units.garrisoned_in[i] = None;
        } else {
            self.units.utype.push(utype);
            self.units.player.push(player);
            self.units.pos.push(pos);
            self.units.hp.push(hp);
            self.units.move_target.push(None);
            self.units.task.push(Task::None);
            self.units.carried_kind.push(ResourceKind::Food);
            self.units.carried.push(0);
            self.units.work_timer.push(0);
            self.units.combat_target.push(None);
            self.units.cooldown.push(0);
            self.units.attack_move.push(None);
            self.units.garrisoned_in.push(None);
        }
        id
    }

    fn spawn_building(&mut self, btype: BuildingType, player: u8, anchor: TilePos) -> SlotId {
        self.spawn_building_inner(btype, player, anchor, true)
    }

    fn spawn_site(&mut self, btype: BuildingType, player: u8, anchor: TilePos) -> SlotId {
        self.spawn_building_inner(btype, player, anchor, false)
    }

    fn spawn_building_inner(
        &mut self,
        btype: BuildingType,
        player: u8,
        anchor: TilePos,
        complete: bool,
    ) -> SlotId {
        let stats = self.data.building(btype);
        let hp = if complete {
            stats.hp
        } else {
            stats.hp / 10 + 1
        };
        let (fw, fh) = stats.footprint;
        let pop_provided = stats.pop_provided;
        if building_blocks_nav(btype) {
            for dy in 0..fh {
                for dx in 0..fw {
                    self.nav.set_blocked(anchor.x + dx, anchor.y + dy, true);
                }
            }
        }
        if complete {
            self.players[usize::from(player)].pop_cap += pop_provided;
        }
        let (id, reused) = self.buildings.slots.spawn();
        let i = id.index as usize;
        if reused {
            self.buildings.btype[i] = btype;
            self.buildings.player[i] = player;
            self.buildings.anchor[i] = anchor;
            self.buildings.hp[i] = hp;
            self.buildings.queue[i].clear();
            self.buildings.rally[i] = None;
            self.buildings.progress[i] = 0;
            self.buildings.complete[i] = complete;
            self.buildings.cooldown[i] = 0;
            self.buildings.researching[i] = None;
            self.buildings.garrison[i].clear();
        } else {
            self.buildings.btype.push(btype);
            self.buildings.player.push(player);
            self.buildings.anchor.push(anchor);
            self.buildings.hp.push(hp);
            self.buildings.queue.push(Vec::new());
            self.buildings.rally.push(None);
            self.buildings.progress.push(0);
            self.buildings.complete.push(complete);
            self.buildings.cooldown.push(0);
            self.buildings.researching.push(None);
            self.buildings.garrison.push(Vec::new());
        }
        id
    }

    pub fn tick(&mut self, commands: &[PlayerCommand]) {
        for cmd in commands {
            self.apply(cmd);
        }
        self.economy_tick();
        self.construction_tick();
        self.production_tick();
        self.research_tick();
        self.combat_tick();
        self.move_units();
        self.fog_tick();
        self.tick_count += 1;
    }

    fn economy_tick(&mut self) {
        let carry_cap = self.data.rules.carry_capacity as u16;
        let gather_ticks = self.data.rules.gather_ticks_per_unit;
        let live: Vec<u32> = self.units.slots.iter_live().map(|id| id.index).collect();
        for i in live {
            let i = i as usize;
            match self.units.task[i] {
                Task::None => {}
                Task::Gather { tile } => {
                    if self.units.carried[i] >= carry_cap {
                        self.units.task[i] = Task::DropOff { resume: tile };
                        self.units.move_target[i] = None;
                        continue;
                    }
                    if self.resource_at(tile.0, tile.1) == 0 {
                        match self.find_nearby_resource(tile) {
                            Some(next) => {
                                self.units.task[i] = Task::Gather { tile: next };
                                self.units.move_target[i] = Some(tile_center(next.0, next.1));
                            }
                            None => {
                                // A worker holding goods banks them before
                                // idling; a partial load is still a load.
                                if self.units.carried[i] > 0 {
                                    self.units.task[i] = Task::DropOff { resume: tile };
                                } else {
                                    self.units.task[i] = Task::None;
                                }
                                self.units.move_target[i] = None;
                            }
                        }
                        continue;
                    }
                    let d = tile_center(tile.0, tile.1) - self.units.pos[i];
                    if d.mag().to_bits() <= GATHER_RANGE_RAW {
                        self.units.move_target[i] = None;
                        self.units.work_timer[i] += 1;
                        if self.units.work_timer[i] >= gather_ticks {
                            self.units.work_timer[i] = 0;
                            self.take_resource(i, tile);
                        }
                    } else if self.units.move_target[i].is_none() {
                        self.units.move_target[i] = Some(tile_center(tile.0, tile.1));
                    }
                }
                Task::Build { site } => {
                    if !self.buildings.slots.is_live(site)
                        || self.buildings.complete[site.index as usize]
                    {
                        self.units.task[i] = Task::None;
                        self.units.move_target[i] = None;
                        continue;
                    }
                    let b = site.index as usize;
                    let stats = self.data.building(self.buildings.btype[b]);
                    let center = building_center(self.buildings.anchor[b], stats.footprint);
                    let reach = interact_reach(stats.footprint);
                    let d = center - self.units.pos[i];
                    if d.mag().to_bits() <= reach {
                        self.units.move_target[i] = None;
                    } else if self.units.move_target[i].is_none() {
                        self.units.move_target[i] = Some(center);
                    }
                }
                Task::Garrison { building } => {
                    if !self.buildings.slots.is_live(building)
                        || !self.buildings.complete[building.index as usize]
                    {
                        self.units.task[i] = Task::None;
                        self.units.move_target[i] = None;
                        continue;
                    }
                    let b = building.index as usize;
                    let stats = self.data.building(self.buildings.btype[b]);
                    if self.buildings.garrison[b].len() >= usize::from(stats.garrison_capacity) {
                        self.units.task[i] = Task::None;
                        self.units.move_target[i] = None;
                        continue;
                    }
                    let center = building_center(self.buildings.anchor[b], stats.footprint);
                    let reach = interact_reach(stats.footprint);
                    let d = center - self.units.pos[i];
                    if d.mag().to_bits() <= reach {
                        let uid = SlotId {
                            index: i as u32,
                            generation: self.units.slots.gen_of_row(i as u32),
                        };
                        self.units.task[i] = Task::None;
                        self.units.move_target[i] = None;
                        self.units.garrisoned_in[i] = Some(building);
                        self.buildings.garrison[b].push(uid);
                    } else if self.units.move_target[i].is_none() {
                        self.units.move_target[i] = Some(center);
                    }
                }
                Task::DropOff { resume } => {
                    let player = self.units.player[i];
                    let kind = self.units.carried_kind[i];
                    match self.nearest_dropoff(player, kind, self.units.pos[i]) {
                        Some((center, reach_raw)) => {
                            let d = center - self.units.pos[i];
                            if d.mag().to_bits() <= reach_raw {
                                let amount = u32::from(self.units.carried[i]);
                                let p = usize::from(player);
                                match kind {
                                    ResourceKind::Food => self.players[p].food += amount,
                                    ResourceKind::Wood => self.players[p].wood += amount,
                                }
                                self.units.carried[i] = 0;
                                self.units.task[i] = Task::Gather { tile: resume };
                                self.units.move_target[i] = Some(tile_center(resume.0, resume.1));
                            } else if self.units.move_target[i].is_none() {
                                self.units.move_target[i] = Some(center);
                            }
                        }
                        None => {
                            self.units.task[i] = Task::None;
                            self.units.move_target[i] = None;
                        }
                    }
                }
            }
        }
    }

    fn buildings_in_footprint(&self, anchor: (u16, u16), footprint: (u16, u16)) -> Vec<SlotId> {
        let (ax0, ay0) = (u32::from(anchor.0), u32::from(anchor.1));
        let (ax1, ay1) = (ax0 + u32::from(footprint.0), ay0 + u32::from(footprint.1));
        self.buildings
            .slots
            .iter_live()
            .filter(|id| {
                let b = id.index as usize;
                let ba = self.buildings.anchor[b];
                let (bfw, bfh) = self.data.building(self.buildings.btype[b]).footprint;
                let (bx0, by0) = (u32::from(ba.x), u32::from(ba.y));
                let (bx1, by1) = (bx0 + u32::from(bfw), by0 + u32::from(bfh));
                ax0 < bx1 && bx0 < ax1 && ay0 < by1 && by0 < ay1
            })
            .collect()
    }

    fn apply_build(
        &mut self,
        player: u8,
        units: &[SlotId],
        btype: BuildingType,
        anchor: (u16, u16),
    ) {
        let stats = self.data.building(btype);
        let (fw, fh) = stats.footprint;
        let (cost_wood, age) = (stats.cost_wood, stats.age);
        if u32::from(anchor.0) + u32::from(fw) > u32::from(MAP_SIDE)
            || u32::from(anchor.1) + u32::from(fh) > u32::from(MAP_SIDE)
        {
            return;
        }
        for dy in 0..fh {
            for dx in 0..fw {
                let (x, y) = (anchor.0 + dx, anchor.1 + dy);
                if self.terrain.tile(x, y) != Tile::Grass
                    || self.nav.is_blocked(i32::from(x), i32::from(y))
                {
                    return;
                }
            }
        }
        // Walkable farms do not block the grid, so the nav check above cannot
        // catch a footprint overlap. You may pave over your OWN farm (a
        // deliberate reorganisation of your base); everything else blocks the
        // plot. In particular an enemy farm cannot be build-deleted — it must be
        // harvested (the raid) or destroyed by attacking it, not razed for free.
        let overlaps = self.buildings_in_footprint(anchor, (fw, fh));
        let all_own_farms = overlaps.iter().all(|id| {
            let b = id.index as usize;
            self.buildings.btype[b] == BuildingType::Farm && self.buildings.player[b] == player
        });
        if !all_own_farms {
            return;
        }
        let builders: Vec<SlotId> = units
            .iter()
            .copied()
            .filter(|id| {
                self.owns_unit(player, *id)
                    && self.units.utype[id.index as usize] == UnitType::Villager
            })
            .collect();
        if builders.is_empty() {
            return;
        }
        let ps = &mut self.players[usize::from(player)];
        if ps.age < age || ps.wood < cost_wood {
            return;
        }
        ps.wood -= cost_wood;
        for farm in overlaps {
            self.kill_building(farm);
        }
        let site = self.spawn_site(
            btype,
            player,
            TilePos {
                x: anchor.0,
                y: anchor.1,
            },
        );
        for id in builders {
            let i = id.index as usize;
            self.units.task[i] = Task::Build { site };
            self.units.move_target[i] = None;
            self.units.work_timer[i] = 0;
        }
    }

    fn apply_attack(&mut self, player: u8, units: &[SlotId], target: CombatTarget) {
        let valid_enemy = match target {
            CombatTarget::Unit(id) => {
                self.is_targetable_unit(id) && self.units.player[id.index as usize] != player
            }
            CombatTarget::Building(id) => {
                self.buildings.slots.is_live(id)
                    && self.buildings.player[id.index as usize] != player
            }
        };
        if !valid_enemy {
            return;
        }
        for id in units {
            if self.owns_unit(player, *id) && self.attack_of(id.index as usize) > 0 {
                let i = id.index as usize;
                self.units.combat_target[i] = Some(target);
                self.units.task[i] = Task::None;
                self.units.work_timer[i] = 0;
                self.units.attack_move[i] = None;
            }
        }
    }

    fn attack_of(&self, i: usize) -> u32 {
        let stats = self.data.unit(self.units.utype[i]);
        let mut attack = stats.attack;
        if self.players[usize::from(self.units.player[i])].age >= 2 {
            attack += stats.age2_attack_bonus;
        }
        attack
    }

    // Target position, extra reach and a still-valid flag for a combat target.
    fn is_targetable_unit(&self, id: SlotId) -> bool {
        self.units.slots.is_live(id) && self.units.garrisoned_in[id.index as usize].is_none()
    }

    fn resolve_target(&self, target: CombatTarget) -> Option<(Vec2Fx, i32)> {
        match target {
            CombatTarget::Unit(id) => self
                .is_targetable_unit(id)
                .then(|| (self.units.pos[id.index as usize], 1 << 15)),
            CombatTarget::Building(id) => self.buildings.slots.is_live(id).then(|| {
                let b = id.index as usize;
                let fp = self.data.building(self.buildings.btype[b]).footprint;
                (
                    building_center(self.buildings.anchor[b], fp),
                    (i32::from(fp.0.max(fp.1)) << 16) / 2 + (1 << 15),
                )
            }),
        }
    }

    fn deal_damage(&mut self, target: CombatTarget, raw_attack: u32, bonus: u32, pierce: bool) {
        match target {
            CombatTarget::Unit(id) => {
                if !self.units.slots.is_live(id) {
                    return;
                }
                let i = id.index as usize;
                let stats = self.data.unit(self.units.utype[i]);
                let armor = if pierce {
                    stats.armor_pierce
                } else {
                    stats.armor_melee
                };
                let dmg = (raw_attack + bonus).saturating_sub(armor).max(1);
                if self.units.hp[i] <= dmg {
                    self.kill_unit(id);
                } else {
                    self.units.hp[i] -= dmg;
                }
            }
            CombatTarget::Building(id) => {
                if !self.buildings.slots.is_live(id) {
                    return;
                }
                let b = id.index as usize;
                let stats = self.data.building(self.buildings.btype[b]);
                let armor = if pierce {
                    stats.armor_pierce
                } else {
                    stats.armor_melee
                };
                let dmg = (raw_attack + bonus).saturating_sub(armor).max(1);
                if self.buildings.hp[b] <= dmg {
                    self.kill_building(id);
                } else {
                    self.buildings.hp[b] -= dmg;
                }
            }
        }
    }

    fn kill_unit(&mut self, id: SlotId) {
        let i = id.index as usize;
        let pop = self.data.unit(self.units.utype[i]).pop;
        self.players[usize::from(self.units.player[i])].pop_used -= pop;
        self.units.slots.kill(id);
    }

    fn kill_building(&mut self, id: SlotId) {
        let b = id.index as usize;
        let stats = self.data.building(self.buildings.btype[b]);
        let (fw, fh) = stats.footprint;
        let anchor = self.buildings.anchor[b];
        for dy in 0..fh {
            for dx in 0..fw {
                self.nav.set_blocked(anchor.x + dx, anchor.y + dy, false);
            }
        }
        if self.buildings.complete[b] {
            let p = usize::from(self.buildings.player[b]);
            self.players[p].pop_cap = self.players[p].pop_cap.saturating_sub(stats.pop_provided);
        }
        if self.buildings.btype[b] == BuildingType::Farm {
            let idx = usize::from(anchor.y) * usize::from(MAP_SIDE) + usize::from(anchor.x);
            self.resources[idx] = 0;
        }
        for uid in std::mem::take(&mut self.buildings.garrison[b]) {
            self.units.garrisoned_in[uid.index as usize] = None;
            self.kill_unit(uid);
        }
        self.buildings.slots.kill(id);
    }

    fn apply_ageup(&mut self, player: u8, building: SlotId) {
        if !self.owns_building(player, building) {
            return;
        }
        let b = building.index as usize;
        if self.buildings.btype[b] != BuildingType::TownCenter
            || !self.buildings.complete[b]
            || self.buildings.researching[b].is_some()
        {
            return;
        }
        let cost = self.data.rules.age2_cost_food;
        let time = self.data.rules.age2_research_time;
        let ps = &mut self.players[usize::from(player)];
        if ps.age != 1 || ps.food < cost {
            return;
        }
        ps.food -= cost;
        self.buildings.researching[b] = Some(time);
    }

    fn research_tick(&mut self) {
        let live: Vec<u32> = self
            .buildings
            .slots
            .iter_live()
            .map(|id| id.index)
            .collect();
        for b in live {
            let b = b as usize;
            let Some(remaining) = self.buildings.researching[b] else {
                continue;
            };
            if remaining > 0 {
                self.buildings.researching[b] = Some(remaining - 1);
                continue;
            }
            self.buildings.researching[b] = None;
            let player = self.buildings.player[b];
            self.players[usize::from(player)].age = 2;
            let unit_rows: Vec<u32> = self.units.slots.iter_live().map(|id| id.index).collect();
            for i in unit_rows {
                let i = i as usize;
                if self.units.player[i] == player {
                    self.units.hp[i] += self.data.unit(self.units.utype[i]).age2_hp_bonus;
                }
            }
        }
    }

    fn combat_tick(&mut self) {
        let live: Vec<u32> = self.units.slots.iter_live().map(|id| id.index).collect();
        for i in &live {
            let i = *i as usize;
            if self.units.cooldown[i] > 0 {
                self.units.cooldown[i] -= 1;
            }
        }
        let blive: Vec<u32> = self
            .buildings
            .slots
            .iter_live()
            .map(|id| id.index)
            .collect();
        for b in &blive {
            let b = *b as usize;
            if self.buildings.cooldown[b] > 0 {
                self.buildings.cooldown[b] -= 1;
            }
        }

        for i in &live {
            let i = *i as usize;
            if !self.units.slots.is_live(SlotId {
                index: i as u32,
                generation: self.units.slots.gen_of_row(i as u32),
            }) || self.units.garrisoned_in[i].is_some()
            {
                continue;
            }
            let utype = self.units.utype[i];
            let stats_attack = self.attack_of(i);
            if stats_attack == 0 {
                continue;
            }
            let Some(target) = self.units.combat_target[i] else {
                if utype != UnitType::Villager
                    && self.units.task[i] == Task::None
                    && (self.units.move_target[i].is_none() || self.units.attack_move[i].is_some())
                {
                    self.auto_acquire(i);
                }
                continue;
            };
            let Some((tpos, extra_reach)) = self.resolve_target(target) else {
                self.units.combat_target[i] = None;
                if let Some(dest) = self.units.attack_move[i] {
                    self.units.move_target[i] = Some(dest);
                }
                continue;
            };
            let ustats = self.data.unit(utype);
            let range = i64::from(ustats.attack_range_raw) + i64::from(extra_reach);
            let d = tpos - self.units.pos[i];
            if i64::from(d.mag().to_bits()) <= range {
                self.units.move_target[i] = None;
                if self.units.cooldown[i] == 0 {
                    self.units.cooldown[i] = ustats.attack_cooldown;
                    let bonus = match target {
                        CombatTarget::Unit(tid) => {
                            let tclass = self
                                .data
                                .unit(self.units.utype[tid.index as usize])
                                .armor_class;
                            self.data.bonus_vs(utype, tclass)
                        }
                        CombatTarget::Building(_) => {
                            self.data.bonus_vs(utype, sim_data::ArmorClass::Building)
                        }
                    };
                    let pierce = self.data.unit(utype).attack_kind == sim_data::AttackKind::Pierce;
                    self.deal_damage(target, stats_attack, bonus, pierce);
                }
            } else {
                self.units.move_target[i] = Some(tpos);
                // Opportunistic fire: a blocked attacker hits whatever enemy
                // is already within reach instead of idling in the crowd.
                if self.units.cooldown[i] == 0
                    && let Some(nearby) = self.nearest_enemy_in_range(i)
                {
                    {
                        self.units.cooldown[i] = ustats.attack_cooldown;
                        let bonus = match nearby {
                            CombatTarget::Unit(tid) => {
                                let tclass = self
                                    .data
                                    .unit(self.units.utype[tid.index as usize])
                                    .armor_class;
                                self.data.bonus_vs(utype, tclass)
                            }
                            CombatTarget::Building(_) => {
                                self.data.bonus_vs(utype, sim_data::ArmorClass::Building)
                            }
                        };
                        let pierce =
                            self.data.unit(utype).attack_kind == sim_data::AttackKind::Pierce;
                        self.deal_damage(nearby, stats_attack, bonus, pierce);
                    }
                }
            }
        }

        for b in &blive {
            let b = *b as usize;
            let stats = self.data.building(self.buildings.btype[b]);
            // Garrisoned defenders add their arrows; a town center only
            // fires while occupied.
            let arrows = self.buildings.garrison[b].len() as u32;
            let attack = stats.attack + arrows;
            if attack == 0
                || !self.buildings.complete[b]
                || self.buildings.cooldown[b] > 0
                || !self.buildings.slots.is_live(SlotId {
                    index: b as u32,
                    generation: self.buildings.slots.gen_of_row(b as u32),
                })
            {
                continue;
            }
            let (range_raw, cooldown) = if stats.attack > 0 {
                (stats.attack_range_raw, stats.attack_cooldown)
            } else {
                (stats.garrison_range_raw, stats.garrison_cooldown)
            };
            let center = building_center(self.buildings.anchor[b], stats.footprint);
            let range = i64::from(range_raw);
            let player = self.buildings.player[b];
            let mut best: Option<(i64, SlotId)> = None;
            for id in self.units.slots.iter_live() {
                if self.units.player[id.index as usize] == player
                    || self.units.garrisoned_in[id.index as usize].is_some()
                {
                    continue;
                }
                let d = self.units.pos[id.index as usize] - center;
                let sq = i64::from(d.x.to_bits()) * i64::from(d.x.to_bits())
                    + i64::from(d.y.to_bits()) * i64::from(d.y.to_bits());
                if sq <= range * range && best.is_none_or(|(bs, _)| sq < bs) {
                    best = Some((sq, id));
                }
            }
            if let Some((_, victim)) = best {
                self.buildings.cooldown[b] = cooldown;
                self.deal_damage(CombatTarget::Unit(victim), attack, 0, true);
            }
        }

        self.check_match_result();
    }

    fn fog_tick(&mut self) {
        for p in 0..N_PLAYERS as u8 {
            let fog = &mut self.fog[usize::from(p)];
            for w in fog.visible.iter_mut() {
                *w = 0;
            }
        }
        let unit_rows: Vec<u32> = self.units.slots.iter_live().map(|id| id.index).collect();
        for i in unit_rows {
            let i = i as usize;
            if self.units.garrisoned_in[i].is_some() {
                continue;
            }
            let p = usize::from(self.units.player[i]);
            let los = self.data.unit(self.units.utype[i]).los;
            let (tx, ty) = tile_of(self.units.pos[i]);
            stamp_disc(
                &mut self.fog[p].visible,
                &self.discs[usize::from(los).min(self.discs.len() - 1)],
                tx,
                ty,
            );
        }
        let building_rows: Vec<u32> = self
            .buildings
            .slots
            .iter_live()
            .map(|id| id.index)
            .collect();
        for b in building_rows {
            let b = b as usize;
            if !self.buildings.complete[b] {
                continue;
            }
            let p = usize::from(self.buildings.player[b]);
            let stats = self.data.building(self.buildings.btype[b]);
            let los = stats.los;
            let a = self.buildings.anchor[b];
            for dy in 0..stats.footprint.1 {
                for dx in 0..stats.footprint.0 {
                    stamp_disc(
                        &mut self.fog[p].visible,
                        &self.discs[usize::from(los).min(self.discs.len() - 1)],
                        a.x + dx,
                        a.y + dy,
                    );
                }
            }
        }
        for p in 0..N_PLAYERS {
            let fog = &mut self.fog[p];
            for (e, v) in fog.explored.iter_mut().zip(fog.visible.iter()) {
                *e |= v;
            }
        }
    }

    fn nearest_enemy_in_range(&self, i: usize) -> Option<CombatTarget> {
        let me = self.units.player[i];
        let pos = self.units.pos[i];
        let range = i64::from(self.data.unit(self.units.utype[i]).attack_range_raw);
        let mut best: Option<(i64, CombatTarget)> = None;
        let unit_reach = range + (1 << 15);
        for id in self.units.slots.iter_live() {
            if self.units.player[id.index as usize] == me
                || self.units.garrisoned_in[id.index as usize].is_some()
            {
                continue;
            }
            let d = self.units.pos[id.index as usize] - pos;
            let dist = i64::from(d.mag().to_bits());
            if dist <= unit_reach && best.is_none_or(|(bd, _)| dist < bd) {
                best = Some((dist, CombatTarget::Unit(id)));
            }
        }
        for id in self.buildings.slots.iter_live() {
            let b = id.index as usize;
            if self.buildings.player[b] == me {
                continue;
            }
            let fp = self.data.building(self.buildings.btype[b]).footprint;
            let center = building_center(self.buildings.anchor[b], fp);
            let reach = range + (i64::from(fp.0.max(fp.1)) << 16) / 2 + (1 << 15);
            let d = center - pos;
            let dist = i64::from(d.mag().to_bits());
            if dist <= reach && best.is_none_or(|(bd, _)| dist < bd) {
                best = Some((dist, CombatTarget::Building(id)));
            }
        }
        best.map(|(_, t)| t)
    }

    fn auto_acquire(&mut self, i: usize) {
        let my_player = self.units.player[i];
        let los = i64::from(self.data.unit(self.units.utype[i]).los) << 16;
        let pos = self.units.pos[i];
        let mut best: Option<(i64, SlotId)> = None;
        for id in self.units.slots.iter_live() {
            if self.units.player[id.index as usize] == my_player
                || self.units.garrisoned_in[id.index as usize].is_some()
            {
                continue;
            }
            let d = self.units.pos[id.index as usize] - pos;
            let sq = i64::from(d.x.to_bits()) * i64::from(d.x.to_bits())
                + i64::from(d.y.to_bits()) * i64::from(d.y.to_bits());
            if sq <= los * los && best.is_none_or(|(bs, _)| sq < bs) {
                best = Some((sq, id));
            }
        }
        if let Some((_, enemy)) = best {
            self.units.combat_target[i] = Some(CombatTarget::Unit(enemy));
        }
    }

    fn check_match_result(&mut self) {
        if self.result.is_some() {
            return;
        }
        let mut defeated = [true; N_PLAYERS];
        for id in self.buildings.slots.iter_live() {
            defeated[usize::from(self.buildings.player[id.index as usize])] = false;
        }
        for id in self.units.slots.iter_live() {
            if self.units.utype[id.index as usize] == UnitType::Villager {
                defeated[usize::from(self.units.player[id.index as usize])] = false;
            }
        }
        self.result = match (defeated[0], defeated[1]) {
            (true, true) => Some(MatchResult::Draw),
            (true, false) => Some(MatchResult::Winner(1)),
            (false, true) => Some(MatchResult::Winner(0)),
            (false, false) => None,
        };
    }

    fn construction_tick(&mut self) {
        let rows = self.buildings.slots.rows();
        let mut crew = vec![0u32; rows];
        for id in self.units.slots.iter_live() {
            let i = id.index as usize;
            let Task::Build { site } = self.units.task[i] else {
                continue;
            };
            if !self.buildings.slots.is_live(site) || self.buildings.complete[site.index as usize] {
                continue;
            }
            let b = site.index as usize;
            let stats = self.data.building(self.buildings.btype[b]);
            let center = building_center(self.buildings.anchor[b], stats.footprint);
            let reach = interact_reach(stats.footprint);
            let d = center - self.units.pos[i];
            if d.mag().to_bits() <= reach {
                crew[b] += 1;
            }
        }
        let rates = self.data.rules.builder_rate_pct.clone();
        let live: Vec<u32> = self
            .buildings
            .slots
            .iter_live()
            .map(|id| id.index)
            .collect();
        for b in live {
            let b = b as usize;
            if self.buildings.complete[b] || crew[b] == 0 {
                continue;
            }
            let n = (crew[b] as usize).min(rates.len() - 1);
            self.buildings.progress[b] += rates[n];
            let stats = self.data.building(self.buildings.btype[b]);
            if self.buildings.progress[b] >= stats.build_time * 100 {
                self.buildings.complete[b] = true;
                self.buildings.hp[b] = stats.hp;
                self.players[usize::from(self.buildings.player[b])].pop_cap += stats.pop_provided;
                if self.buildings.btype[b] == BuildingType::Farm {
                    let a = self.buildings.anchor[b];
                    let idx = usize::from(a.y) * usize::from(MAP_SIDE) + usize::from(a.x);
                    self.resources[idx] =
                        u16::try_from(self.data.rules.farm_food).expect("farm_food fits u16");
                }
            }
        }
    }

    fn production_tick(&mut self) {
        let pop_ceiling = self.data.rules.pop_ceiling;
        let live: Vec<u32> = self
            .buildings
            .slots
            .iter_live()
            .map(|id| id.index)
            .collect();
        for b in live {
            let b = b as usize;
            let Some(&(unit, remaining)) = self.buildings.queue[b].first() else {
                continue;
            };
            if remaining > 0 {
                self.buildings.queue[b][0].1 = remaining - 1;
                continue;
            }
            let player = self.buildings.player[b];
            let stats = self.data.unit(unit);
            let pop = stats.pop;
            let ps = &self.players[usize::from(player)];
            if ps.pop_used + pop > ps.pop_cap.min(pop_ceiling) {
                continue;
            }
            let anchor = self.buildings.anchor[b];
            let (fw, fh) = self.data.building(self.buildings.btype[b]).footprint;
            let Some(tile) = self.free_tile_around(anchor, fw, fh) else {
                continue;
            };
            let rally = self.buildings.rally[b];
            let id = self.spawn_unit(unit, player, tile_center(tile.0, tile.1));
            if let Some(r) = rally {
                self.units.move_target[id.index as usize] = Some(r);
            }
            self.buildings.queue[b].remove(0);
        }
    }

    /// In-bounds tiles ringing a footprint, in a fixed order.
    fn footprint_ring(&self, anchor: TilePos, fw: u16, fh: u16) -> Vec<(u16, u16)> {
        let x0 = i32::from(anchor.x) - 1;
        let y0 = i32::from(anchor.y) - 1;
        let x1 = i32::from(anchor.x) + i32::from(fw);
        let y1 = i32::from(anchor.y) + i32::from(fh);
        let mut ring = Vec::new();
        for x in x0..=x1 {
            ring.push((x, y0));
        }
        for y in (y0 + 1)..y1 {
            ring.push((x1, y));
            ring.push((x0, y));
        }
        for x in x0..=x1 {
            ring.push((x, y1));
        }
        ring.into_iter()
            .filter(|(x, y)| {
                *x >= 0 && *y >= 0 && *x < i32::from(MAP_SIDE) && *y < i32::from(MAP_SIDE)
            })
            .map(|(x, y)| (x as u16, y as u16))
            .collect()
    }

    fn free_tile_around(&self, anchor: TilePos, fw: u16, fh: u16) -> Option<(u16, u16)> {
        self.footprint_ring(anchor, fw, fh)
            .into_iter()
            .find(|(x, y)| !self.nav.is_blocked(i32::from(*x), i32::from(*y)))
    }

    fn take_resource(&mut self, i: usize, tile: (u16, u16)) {
        let idx = usize::from(tile.1) * usize::from(MAP_SIDE) + usize::from(tile.0);
        let kind = match self.terrain.tile(tile.0, tile.1) {
            Tile::Forest => ResourceKind::Wood,
            _ => ResourceKind::Food,
        };
        if self.units.carried[i] > 0 && self.units.carried_kind[i] != kind {
            self.units.carried[i] = 0;
        }
        self.units.carried_kind[i] = kind;
        self.units.carried[i] += 1;
        self.resources[idx] -= 1;
        if self.resources[idx] == 0 {
            if self.terrain.tile(tile.0, tile.1) == Tile::Forest {
                self.nav.set_blocked(tile.0, tile.1, false);
            }
            let farm = self.buildings.slots.iter_live().find(|id| {
                let b = id.index as usize;
                self.buildings.btype[b] == BuildingType::Farm
                    && self.buildings.anchor[b]
                        == TilePos {
                            x: tile.0,
                            y: tile.1,
                        }
            });
            if let Some(id) = farm {
                self.kill_building(id);
            }
        }
    }

    fn find_nearby_resource(&self, tile: (u16, u16)) -> Option<(u16, u16)> {
        let want = self.terrain.tile(tile.0, tile.1);
        for r in 1..=RETARGET_RADIUS {
            for dy in -r..=r {
                for dx in -r..=r {
                    if dx.abs().max(dy.abs()) != r {
                        continue;
                    }
                    let x = i32::from(tile.0) + dx;
                    let y = i32::from(tile.1) + dy;
                    if x < 0 || y < 0 || x >= i32::from(MAP_SIDE) || y >= i32::from(MAP_SIDE) {
                        continue;
                    }
                    let (x, y) = (x as u16, y as u16);
                    if self.terrain.tile(x, y) == want && self.resource_at(x, y) > 0 {
                        return Some((x, y));
                    }
                }
            }
        }
        None
    }

    fn nearest_dropoff(
        &self,
        player: u8,
        kind: ResourceKind,
        pos: Vec2Fx,
    ) -> Option<(Vec2Fx, i32)> {
        let mut best: Option<(i64, u32)> = None;
        for id in self.buildings.slots.iter_live() {
            let b = id.index as usize;
            if self.buildings.player[b] != player || !self.buildings.complete[b] {
                continue;
            }
            let stats = self.data.building(self.buildings.btype[b]);
            if !stats.drop_off.contains(&kind) {
                continue;
            }
            let center = building_center(self.buildings.anchor[b], stats.footprint);
            let d = center - pos;
            let (dx, dy) = (i64::from(d.x.to_bits()), i64::from(d.y.to_bits()));
            let sq = dx * dx + dy * dy;
            if best.is_none_or(|(bs, _)| sq < bs) {
                best = Some((sq, id.index));
            }
        }
        best.map(|(_, row)| {
            let b = row as usize;
            let stats = self.data.building(self.buildings.btype[b]);
            let center = building_center(self.buildings.anchor[b], stats.footprint);
            let reach = interact_reach(stats.footprint);
            (center, reach)
        })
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
            let (task_tag, ta, tb) = match self.units.task[i] {
                Task::None => (0u8, 0u32, 0u32),
                Task::Gather { tile } => (1, u32::from(tile.0), u32::from(tile.1)),
                Task::DropOff { resume } => (2, u32::from(resume.0), u32::from(resume.1)),
                Task::Build { site } => (3, site.index, site.generation),
                Task::Garrison { building } => (4, building.index, building.generation),
            };
            h.write_u8(task_tag);
            h.write_u32(ta);
            h.write_u32(tb);
            h.write_u8(match self.units.carried_kind[i] {
                ResourceKind::Food => 0,
                ResourceKind::Wood => 1,
            });
            h.write_u16(self.units.carried[i]);
            h.write_u32(self.units.work_timer[i]);
            let (ct_tag, ct_a, ct_b) = match self.units.combat_target[i] {
                None => (0u8, 0u32, 0u32),
                Some(CombatTarget::Unit(id)) => (1, id.index, id.generation),
                Some(CombatTarget::Building(id)) => (2, id.index, id.generation),
            };
            h.write_u8(ct_tag);
            h.write_u32(ct_a);
            h.write_u32(ct_b);
            h.write_u32(self.units.cooldown[i]);
            match self.units.attack_move[i] {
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
            match self.units.garrisoned_in[i] {
                Some(bid) => {
                    h.write_u8(1);
                    h.write_u32(bid.index);
                    h.write_u32(bid.generation);
                }
                None => {
                    h.write_u8(0);
                    h.write_u32(0);
                    h.write_u32(0);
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
            h.write_u32(self.buildings.progress[i]);
            h.write_u8(u8::from(self.buildings.complete[i]));
            h.write_u32(self.buildings.cooldown[i]);
            match self.buildings.researching[i] {
                Some(r) => {
                    h.write_u8(1);
                    h.write_u32(r);
                }
                None => {
                    h.write_u8(0);
                    h.write_u32(0);
                }
            }
            h.write_u8(self.buildings.queue[i].len() as u8);
            for (ut, remaining) in &self.buildings.queue[i] {
                h.write_u8(ut.as_u8());
                h.write_u32(*remaining);
            }
            match self.buildings.rally[i] {
                Some(r) => {
                    h.write_u8(1);
                    h.write_i32(r.x.to_bits());
                    h.write_i32(r.y.to_bits());
                }
                None => {
                    h.write_u8(0);
                    h.write_i32(0);
                    h.write_i32(0);
                }
            }
            h.write_u8(self.buildings.garrison[i].len() as u8);
            for uid in &self.buildings.garrison[i] {
                h.write_u32(uid.index);
                h.write_u32(uid.generation);
            }
        }
        for r in &self.resources {
            h.write_u16(*r);
        }
        for fog in &self.fog {
            for w in &fog.explored {
                h.write_u64(*w);
            }
            for w in &fog.visible {
                h.write_u64(*w);
            }
        }
        match self.result {
            None => {
                h.write_u8(0);
                h.write_u8(0);
            }
            Some(MatchResult::Winner(p)) => {
                h.write_u8(1);
                h.write_u8(p);
            }
            Some(MatchResult::Draw) => {
                h.write_u8(2);
                h.write_u8(0);
            }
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

    pub fn unit_carried(&self, id: SlotId) -> Option<(ResourceKind, u16)> {
        self.units.slots.is_live(id).then(|| {
            let i = id.index as usize;
            (self.units.carried_kind[i], self.units.carried[i])
        })
    }

    pub fn unit_task(&self, id: SlotId) -> Option<Task> {
        self.units
            .slots
            .is_live(id)
            .then(|| self.units.task[id.index as usize])
    }

    pub fn building_complete(&self, id: SlotId) -> Option<bool> {
        self.buildings
            .slots
            .is_live(id)
            .then(|| self.buildings.complete[id.index as usize])
    }

    pub fn building_queue(&self, id: SlotId) -> Option<&[(UnitType, u32)]> {
        self.buildings
            .slots
            .is_live(id)
            .then(|| self.buildings.queue[id.index as usize].as_slice())
    }

    pub fn live_building_ids(&self, player: u8) -> Vec<SlotId> {
        self.buildings
            .slots
            .iter_live()
            .filter(|id| self.buildings.player[id.index as usize] == player)
            .collect()
    }

    pub fn result(&self) -> Option<MatchResult> {
        self.result
    }

    pub fn building_researching(&self, id: SlotId) -> Option<Option<u32>> {
        self.buildings
            .slots
            .is_live(id)
            .then(|| self.buildings.researching[id.index as usize])
    }

    pub fn unit_hp(&self, id: SlotId) -> Option<u32> {
        self.units
            .slots
            .is_live(id)
            .then(|| self.units.hp[id.index as usize])
    }

    pub fn building_hp(&self, id: SlotId) -> Option<u32> {
        self.buildings
            .slots
            .is_live(id)
            .then(|| self.buildings.hp[id.index as usize])
    }

    pub fn is_visible(&self, player: u8, x: u16, y: u16) -> bool {
        Fog::get(&self.fog[usize::from(player)].visible, x, y)
    }

    pub fn is_explored(&self, player: u8, x: u16, y: u16) -> bool {
        Fog::get(&self.fog[usize::from(player)].explored, x, y)
    }

    pub fn explored_words(&self, player: u8) -> &[u64] {
        &self.fog[usize::from(player)].explored
    }

    pub fn nav_blocked(&self, x: u16, y: u16) -> bool {
        self.nav.is_blocked(i32::from(x), i32::from(y))
    }

    pub fn unit_is_idle(&self, id: SlotId) -> Option<bool> {
        self.units.slots.is_live(id).then(|| {
            let i = id.index as usize;
            self.units.task[i] == Task::None
                && self.units.move_target[i].is_none()
                && self.units.combat_target[i].is_none()
                && self.units.garrisoned_in[i].is_none()
        })
    }

    /// How many units shelter inside this building.
    pub fn building_garrison(&self, id: SlotId) -> Option<usize> {
        self.buildings
            .slots
            .is_live(id)
            .then(|| self.buildings.garrison[id.index as usize].len())
    }

    pub fn unit_attack_moving(&self, id: SlotId) -> Option<bool> {
        self.units
            .slots
            .is_live(id)
            .then(|| self.units.attack_move[id.index as usize].is_some())
    }

    pub fn unit_pos(&self, id: SlotId) -> Option<Vec2Fx> {
        self.units
            .slots
            .is_live(id)
            .then(|| self.units.pos[id.index as usize])
    }

    pub fn units_render(&self) -> impl Iterator<Item = (SlotId, UnitType, u8, Vec2Fx)> + '_ {
        self.units
            .slots
            .iter_live()
            .filter(|id| self.units.garrisoned_in[id.index as usize].is_none())
            .map(|id| {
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
                        let i = id.index as usize;
                        self.units.move_target[i] = Some(t);
                        self.units.task[i] = Task::None;
                        self.units.work_timer[i] = 0;
                        self.units.combat_target[i] = None;
                        self.units.attack_move[i] = None;
                    }
                }
            }
            CommandKind::Stop { units } => {
                for id in units {
                    if self.owns_unit(cmd.player, *id) {
                        let i = id.index as usize;
                        self.units.move_target[i] = None;
                        self.units.task[i] = Task::None;
                        self.units.work_timer[i] = 0;
                        self.units.combat_target[i] = None;
                        self.units.attack_move[i] = None;
                    }
                }
            }
            CommandKind::Build {
                units,
                building,
                anchor,
            } => {
                self.apply_build(cmd.player, units, *building, *anchor);
            }
            CommandKind::Attack { units, target } => {
                self.apply_attack(cmd.player, units, *target);
            }
            CommandKind::AgeUp { building } => {
                self.apply_ageup(cmd.player, *building);
            }
            CommandKind::Repair { units, building } => {
                // E1: repair resumes construction of own incomplete sites.
                if !self.owns_building(cmd.player, *building)
                    || self.buildings.complete[building.index as usize]
                {
                    return;
                }
                for id in units {
                    if self.owns_unit(cmd.player, *id)
                        && self.units.utype[id.index as usize] == UnitType::Villager
                    {
                        let i = id.index as usize;
                        self.units.task[i] = Task::Build { site: *building };
                        self.units.move_target[i] = None;
                        self.units.work_timer[i] = 0;
                        self.units.combat_target[i] = None;
                    }
                }
            }
            CommandKind::Train { building, unit } => {
                self.apply_train(cmd.player, *building, *unit);
            }
            CommandKind::CancelQueue { building, slot } => {
                self.apply_cancel(cmd.player, *building, *slot);
            }
            CommandKind::SetRally { building, target } => {
                if self.owns_building(cmd.player, *building) {
                    self.buildings.rally[building.index as usize] = Some(clamp_to_map(*target));
                }
            }
            CommandKind::AttackMove { units, target } => {
                let t = clamp_to_map(*target);
                for id in units {
                    if self.owns_unit(cmd.player, *id) {
                        let i = id.index as usize;
                        self.units.move_target[i] = Some(t);
                        self.units.task[i] = Task::None;
                        self.units.work_timer[i] = 0;
                        self.units.combat_target[i] = None;
                        // Villagers degrade to a plain move, mirroring the
                        // idle auto-acquire exclusion.
                        self.units.attack_move[i] = (self.units.utype[i] != UnitType::Villager
                            && self.attack_of(i) > 0)
                            .then_some(t);
                    }
                }
            }
            CommandKind::Garrison { units, building } => {
                if !self.owns_building(cmd.player, *building)
                    || !self.buildings.complete[building.index as usize]
                {
                    return;
                }
                let btype = self.buildings.btype[building.index as usize];
                if self.data.building(btype).garrison_capacity == 0 {
                    return;
                }
                for id in units {
                    if self.owns_unit(cmd.player, *id) {
                        let i = id.index as usize;
                        self.units.task[i] = Task::Garrison {
                            building: *building,
                        };
                        self.units.move_target[i] = None;
                        self.units.work_timer[i] = 0;
                        self.units.combat_target[i] = None;
                        self.units.attack_move[i] = None;
                    }
                }
            }
            CommandKind::Ungarrison { building } => {
                if !self.owns_building(cmd.player, *building) {
                    return;
                }
                let b = building.index as usize;
                let (fw, fh) = self.data.building(self.buildings.btype[b]).footprint;
                let anchor = self.buildings.anchor[b];
                let list = std::mem::take(&mut self.buildings.garrison[b]);
                // Distinct ring tiles: free_tile_around only sees nav, not
                // units, so without consuming tiles every unit would stack on
                // the same spot.
                let mut ring = self.footprint_ring(anchor, fw, fh).into_iter();
                let mut kept = Vec::new();
                for uid in list {
                    match ring.find(|(x, y)| !self.nav.is_blocked(i32::from(*x), i32::from(*y))) {
                        Some((x, y)) => {
                            let i = uid.index as usize;
                            self.units.pos[i] = tile_center(x, y);
                            self.units.garrisoned_in[i] = None;
                        }
                        None => kept.push(uid),
                    }
                }
                self.buildings.garrison[b] = kept;
            }
            CommandKind::Gather { units, tile } => {
                let (tx, ty) = *tile;
                if tx >= MAP_SIDE || ty >= MAP_SIDE || self.resource_at(tx, ty) == 0 {
                    return;
                }
                for id in units {
                    if self.owns_unit(cmd.player, *id)
                        && self.units.utype[id.index as usize] == UnitType::Villager
                    {
                        let i = id.index as usize;
                        self.units.task[i] = Task::Gather { tile: (tx, ty) };
                        self.units.move_target[i] = Some(tile_center(tx, ty));
                        self.units.work_timer[i] = 0;
                    }
                }
            }
        }
    }

    /// Commandable: alive, owned, and on the field. Sheltered units answer
    /// to nothing but Ungarrison.
    fn owns_unit(&self, player: u8, id: SlotId) -> bool {
        self.units.slots.is_live(id)
            && self.units.player[id.index as usize] == player
            && self.units.garrisoned_in[id.index as usize].is_none()
    }

    fn owns_building(&self, player: u8, id: SlotId) -> bool {
        self.buildings.slots.is_live(id) && self.buildings.player[id.index as usize] == player
    }

    fn apply_train(&mut self, player: u8, building: SlotId, unit: UnitType) {
        if !self.owns_building(player, building) {
            return;
        }
        let b = building.index as usize;
        if !self.buildings.complete[b]
            || self.buildings.researching[b].is_some()
            || self.buildings.queue[b].len() >= MAX_QUEUE
        {
            return;
        }
        if !self
            .data
            .building(self.buildings.btype[b])
            .trains
            .contains(&unit)
        {
            return;
        }
        let stats = self.data.unit(unit);
        let (cost_food, cost_wood, train_time, age) = (
            stats.cost_food,
            stats.cost_wood,
            stats.train_time,
            stats.age,
        );
        let ps = &mut self.players[usize::from(player)];
        if ps.age < age || ps.food < cost_food || ps.wood < cost_wood {
            return;
        }
        ps.food -= cost_food;
        ps.wood -= cost_wood;
        self.buildings.queue[b].push((unit, train_time));
    }

    fn apply_cancel(&mut self, player: u8, building: SlotId, slot: u8) {
        if !self.owns_building(player, building) {
            return;
        }
        let b = building.index as usize;
        if usize::from(slot) >= self.buildings.queue[b].len() {
            return;
        }
        let (unit, _) = self.buildings.queue[b].remove(usize::from(slot));
        let stats = self.data.unit(unit);
        let (cost_food, cost_wood) = (stats.cost_food, stats.cost_wood);
        let ps = &mut self.players[usize::from(player)];
        ps.food += cost_food;
        ps.wood += cost_wood;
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
                .filter(|id| units.garrisoned_in[id.index as usize].is_none())
                .map(|id| (id.index, units.pos[id.index as usize])),
        );
        let sep_radius = Fx::from_bits(SEPARATION_RADIUS_RAW);
        let live: Vec<u32> = units.slots.iter_live().map(|id| id.index).collect();
        for i in live {
            let i = i as usize;
            if units.garrisoned_in[i].is_some() {
                continue;
            }
            let pos = units.pos[i];
            // Push is mutual: idle units also yield to separation, otherwise
            // a parked unit becomes an immovable wall for its own team.
            let (mut vx, mut vy) = (0i64, 0i64);
            if let Some(goal) = units.move_target[i] {
                let d = goal - pos;
                let dist = d.mag();
                if dist.to_bits() <= ARRIVE_RAW {
                    units.move_target[i] = None;
                    // Only arrival at the attack-move destination itself ends
                    // the mode; arriving at a chase waypoint must not.
                    if units.attack_move[i] == Some(goal) {
                        units.attack_move[i] = None;
                    }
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

    pub(crate) fn test_set_task(&mut self, row: usize, t: Task) {
        self.units.task[row] = t;
    }

    pub(crate) fn test_set_carried(&mut self, row: usize, kind: ResourceKind, amount: u16) {
        self.units.carried_kind[row] = kind;
        self.units.carried[row] = amount;
    }

    pub(crate) fn test_set_work_timer(&mut self, row: usize, v: u32) {
        self.units.work_timer[row] = v;
    }

    pub(crate) fn test_set_pop_used(&mut self, p: usize, v: u32) {
        self.players[p].pop_used = v;
    }

    pub(crate) fn test_set_player_wood(&mut self, p: usize, v: u32) {
        self.players[p].wood = v;
    }

    pub(crate) fn test_set_progress(&mut self, row: usize, v: u32) {
        self.buildings.progress[row] = v;
    }

    pub(crate) fn test_set_complete(&mut self, row: usize, v: bool) {
        self.buildings.complete[row] = v;
    }

    pub(crate) fn test_spawn_unit(&mut self, utype: UnitType, player: u8, pos: Vec2Fx) -> SlotId {
        self.spawn_unit(utype, player, pos)
    }

    pub(crate) fn test_set_cooldown(&mut self, row: usize, v: u32) {
        self.units.cooldown[row] = v;
    }

    pub(crate) fn test_set_combat_target(&mut self, row: usize, v: Option<CombatTarget>) {
        self.units.combat_target[row] = v;
    }

    pub(crate) fn test_set_result(&mut self, v: Option<MatchResult>) {
        self.result = v;
    }

    pub(crate) fn test_set_researching(&mut self, row: usize, v: Option<u32>) {
        self.buildings.researching[row] = v;
    }

    pub(crate) fn test_set_age(&mut self, p: usize, v: u8) {
        self.players[p].age = v;
    }

    pub(crate) fn test_set_explored(&mut self, p: usize, x: u16, y: u16) {
        Fog::set(&mut self.fog[p].explored, x, y);
    }

    pub(crate) fn test_set_rally(&mut self, row: usize, v: Option<Vec2Fx>) {
        self.buildings.rally[row] = v;
    }

    pub(crate) fn test_push_queue(&mut self, row: usize, unit: UnitType, remaining: u32) {
        self.buildings.queue[row].push((unit, remaining));
    }

    pub(crate) fn test_spawn_building(
        &mut self,
        btype: BuildingType,
        player: u8,
        anchor: TilePos,
    ) -> SlotId {
        self.spawn_building(btype, player, anchor)
    }

    pub(crate) fn test_set_garrisoned(&mut self, row: usize, v: Option<SlotId>) {
        self.units.garrisoned_in[row] = v;
    }

    pub(crate) fn test_push_garrison(&mut self, row: usize, id: SlotId) {
        self.buildings.garrison[row].push(id);
    }

    pub(crate) fn test_set_attack_move(&mut self, row: usize, v: Option<Vec2Fx>) {
        self.units.attack_move[row] = v;
    }

    pub(crate) fn test_attack_move(&self, row: usize) -> Option<Vec2Fx> {
        self.units.attack_move[row]
    }

    pub(crate) fn test_move_target(&self, row: usize) -> Option<Vec2Fx> {
        self.units.move_target[row]
    }

    pub(crate) fn test_set_nav_blocked(&mut self, x: u16, y: u16, blocked: bool) {
        self.nav.set_blocked(x, y, blocked);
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

    // A dense group ordered through a single one-tile gap must funnel through
    // it, not knot into a standing-wave equilibrium on the approach side.
    #[test]
    fn a_crowd_funnels_through_a_one_tile_gap() {
        let mut s = sim();
        // Clear a corridor, then wall x=40 across the whole map with one gap at
        // y=64 so the only crossing is that tile.
        for y in 56..=72u16 {
            for x in 22..=62u16 {
                s.test_set_nav_blocked(x, y, false);
            }
        }
        for y in 0..MAP_SIDE {
            s.test_set_nav_blocked(40, y, true);
        }
        s.test_set_nav_blocked(40, 64, false);

        let mut ids = Vec::new();
        for k in 0..24u16 {
            let x = 26 + k % 6;
            let y = 61 + k / 6;
            ids.push(s.test_spawn_unit(UnitType::Militia, 0, tile_center(x, y)));
        }
        let target = tile_center(58, 64);
        s.tick(&[move_cmd(0, ids.clone(), target)]);
        for _ in 0..3000 {
            s.tick(&[]);
        }
        let crossed = ids
            .iter()
            .filter(|id| s.unit_pos(**id).is_some_and(|p| (p.x.to_bits() >> 16) > 44))
            .count();
        assert!(
            crossed >= 22,
            "the crowd must funnel through the gap: only {crossed}/24 crossed"
        );
    }

    fn nearest_tile_of(s: &Sim, want: Tile, near: Vec2Fx) -> (u16, u16) {
        let mut best = None;
        let mut best_d = i64::MAX;
        for y in 0..MAP_SIDE {
            for x in 0..MAP_SIDE {
                if s.terrain().tile(x, y) != want {
                    continue;
                }
                let d = tile_center(x, y) - near;
                let (dx, dy) = (i64::from(d.x.to_bits()), i64::from(d.y.to_bits()));
                let sq = dx * dx + dy * dy;
                if sq < best_d {
                    best_d = sq;
                    best = Some((x, y));
                }
            }
        }
        best.expect("map generation guarantees the tile kind exists")
    }

    fn gather_cmd(player: u8, units: Vec<SlotId>, tile: (u16, u16)) -> PlayerCommand {
        PlayerCommand {
            player,
            kind: CommandKind::Gather { units, tile },
        }
    }

    #[test]
    fn villagers_gather_berries_into_food_stockpile() {
        let mut s = sim();
        let start_food = s.player(0).food;
        let villagers = s.live_unit_ids(0);
        let home = s.unit_pos(villagers[0]).unwrap();
        let berry = nearest_tile_of(&s, Tile::Berries, home);
        s.tick(&[gather_cmd(0, villagers[..3].to_vec(), berry)]);
        for _ in 0..4000 {
            s.tick(&[]);
        }
        let rules = &GameData::load().rules;
        assert!(
            s.player(0).food >= start_food + rules.carry_capacity,
            "at least one full trip deposited: {} -> {}",
            start_food,
            s.player(0).food
        );
    }

    #[test]
    fn villagers_gather_wood_from_forest() {
        let mut s = sim();
        let start_wood = s.player(0).wood;
        let villagers = s.live_unit_ids(0);
        let home = s.unit_pos(villagers[0]).unwrap();
        let forest = nearest_tile_of(&s, Tile::Forest, home);
        s.tick(&[gather_cmd(0, villagers[..3].to_vec(), forest)]);
        for _ in 0..4000 {
            s.tick(&[]);
        }
        assert!(
            s.player(0).wood > start_wood,
            "wood should grow: {} -> {}",
            start_wood,
            s.player(0).wood
        );
    }

    #[test]
    fn gather_on_bare_grass_is_a_noop() {
        let mut a = sim();
        let mut b = sim();
        let villagers = a.live_unit_ids(0);
        let home = a.unit_pos(villagers[0]).unwrap();
        let (gx, gy) = tile_of(home);
        assert_eq!(a.terrain().tile(gx, gy), Tile::Grass);
        a.tick(&[gather_cmd(0, villagers, (gx, gy))]);
        b.tick(&[]);
        assert_eq!(a.state_hash(), b.state_hash());
    }

    #[test]
    fn scouts_ignore_gather_commands() {
        let mut a = sim();
        let mut b = sim();
        let scout = *a.live_unit_ids(0).last().unwrap();
        let home = a.unit_pos(scout).unwrap();
        let berry = nearest_tile_of(&a, Tile::Berries, home);
        a.tick(&[gather_cmd(0, vec![scout], berry)]);
        b.tick(&[]);
        assert_eq!(a.state_hash(), b.state_hash());
    }

    #[test]
    fn depleted_forest_tile_unblocks_nav() {
        let mut s = sim();
        let villagers = s.live_unit_ids(0);
        let home = s.unit_pos(villagers[0]).unwrap();
        let forest = nearest_tile_of(&s, Tile::Forest, home);
        s.test_set_resource(forest.0, forest.1, 1);
        s.test_set_unit_pos(0, tile_center(forest.0, forest.1.wrapping_sub(1)));
        assert!(s.nav_blocked(forest.0, forest.1));
        s.tick(&[gather_cmd(0, vec![villagers[0]], forest)]);
        for _ in 0..200 {
            s.tick(&[]);
        }
        assert_eq!(s.resource_at(forest.0, forest.1), 0, "tile should deplete");
        assert!(
            !s.nav_blocked(forest.0, forest.1),
            "depleted forest must unblock"
        );
    }

    #[test]
    fn hash_is_sensitive_to_economy_fields() {
        let base = sim().state_hash();

        let mut s = sim();
        s.test_set_task(0, Task::Gather { tile: (9, 9) });
        assert_ne!(s.state_hash(), base, "task not hashed");

        let mut s = sim();
        s.test_set_task(0, Task::DropOff { resume: (9, 9) });
        assert_ne!(s.state_hash(), base, "task variant not hashed");

        let mut s = sim();
        s.test_set_carried(0, sim_data::ResourceKind::Wood, 0);
        assert_ne!(s.state_hash(), base, "carried kind not hashed");

        let mut s = sim();
        s.test_set_carried(0, sim_data::ResourceKind::Food, 5);
        assert_ne!(s.state_hash(), base, "carried amount not hashed");

        let mut s = sim();
        s.test_set_work_timer(0, 3);
        assert_ne!(s.state_hash(), base, "work timer not hashed");
    }

    fn own_tc(s: &Sim) -> SlotId {
        s.live_building_ids(0)
            .into_iter()
            .find(|id| {
                s.buildings_render()
                    .any(|(bid, bt, _, _, _)| bid == *id && bt == BuildingType::TownCenter)
            })
            .unwrap()
    }

    fn train_cmd(player: u8, building: SlotId, unit: UnitType) -> PlayerCommand {
        PlayerCommand {
            player,
            kind: CommandKind::Train { building, unit },
        }
    }

    fn grass_anchor_near_tc(s: &Sim) -> TilePos {
        let tc = own_tc(s);
        let a = s
            .buildings_render()
            .find(|(id, _, _, _, _)| *id == tc)
            .map(|(_, _, _, a, _)| a)
            .unwrap();
        for dist in 4..40u16 {
            let cand = TilePos {
                x: a.x + dist,
                y: a.y,
            };
            if cand.x + 3 >= MAP_SIDE {
                break;
            }
            let clear = (0..3).all(|dy| {
                (0..3).all(|dx| {
                    !s.nav_blocked(cand.x + dx, cand.y + dy)
                        && s.terrain().tile(cand.x + dx, cand.y + dy) == Tile::Grass
                })
            });
            if clear {
                return cand;
            }
        }
        panic!("no clear 3x3 near TC");
    }

    #[test]
    fn train_villager_deducts_cost_and_spawns_after_train_time() {
        let mut s = sim();
        let tc = own_tc(&s);
        let data = GameData::load();
        let cost = data.unit(UnitType::Villager).cost_food;
        let time = data.unit(UnitType::Villager).train_time;
        let food0 = s.player(0).food;
        let n0 = s.live_unit_ids(0).len();
        let pop0 = s.player(0).pop_used;
        s.tick(&[train_cmd(0, tc, UnitType::Villager)]);
        assert_eq!(s.player(0).food, food0 - cost, "cost deducted at enqueue");
        assert_eq!(s.building_queue(tc).unwrap().len(), 1);
        for _ in 0..=time {
            s.tick(&[]);
        }
        assert_eq!(s.live_unit_ids(0).len(), n0 + 1, "villager spawned");
        assert_eq!(s.player(0).pop_used, pop0 + 1);
        assert!(s.building_queue(tc).unwrap().is_empty());
    }

    #[test]
    fn train_rejects_unaffordable_and_wrong_trainer() {
        let mut a = sim();
        let mut b = sim();
        let tc = own_tc(&a);
        a.test_set_player_food(0, 0);
        b.test_set_player_food(0, 0);
        a.tick(&[train_cmd(0, tc, UnitType::Villager)]);
        b.tick(&[]);
        assert_eq!(
            a.state_hash(),
            b.state_hash(),
            "unaffordable must be a noop"
        );

        let mut a = sim();
        let mut b = sim();
        let tc = own_tc(&a);
        a.tick(&[train_cmd(0, tc, UnitType::Militia)]);
        b.tick(&[]);
        assert_eq!(a.state_hash(), b.state_hash(), "TC does not train militia");
    }

    #[test]
    fn train_rejects_age_gated_units() {
        let mut a = sim();
        let anchor = grass_anchor_near_tc(&a);
        let mut b = sim();
        let ba = a.test_spawn_building(BuildingType::Barracks, 0, anchor);
        b.test_spawn_building(BuildingType::Barracks, 0, anchor);
        a.tick(&[train_cmd(0, ba, UnitType::Cavalry)]);
        b.tick(&[]);
        assert_eq!(a.state_hash(), b.state_hash(), "cavalry needs age 2");

        let mut c = sim();
        let ba = c.test_spawn_building(BuildingType::Barracks, 0, anchor);
        c.tick(&[train_cmd(0, ba, UnitType::Militia)]);
        assert_eq!(c.building_queue(ba).unwrap().len(), 1, "militia is age 1");
    }

    #[test]
    fn queue_caps_and_cancel_refunds() {
        let mut s = sim();
        let tc = own_tc(&s);
        let cost = GameData::load().unit(UnitType::Villager).cost_food;
        s.test_set_player_food(0, cost * 10);
        let food0 = s.player(0).food;
        let cmds: Vec<PlayerCommand> = (0..7)
            .map(|_| train_cmd(0, tc, UnitType::Villager))
            .collect();
        s.tick(&cmds);
        assert_eq!(s.building_queue(tc).unwrap().len(), MAX_QUEUE);
        assert_eq!(
            s.player(0).food,
            food0 - cost * MAX_QUEUE as u32,
            "only queued entries charged"
        );
        s.tick(&[PlayerCommand {
            player: 0,
            kind: CommandKind::CancelQueue {
                building: tc,
                slot: 0,
            },
        }]);
        assert_eq!(s.building_queue(tc).unwrap().len(), MAX_QUEUE - 1);
        assert_eq!(
            s.player(0).food,
            food0 - cost * (MAX_QUEUE as u32 - 1),
            "cancel refunds"
        );
    }

    #[test]
    fn pop_cap_stalls_training_until_space() {
        let mut s = sim();
        let tc = own_tc(&s);
        let time = GameData::load().unit(UnitType::Villager).train_time;
        let n0 = s.live_unit_ids(0).len();
        s.tick(&[train_cmd(0, tc, UnitType::Villager)]);
        let cap = s.player(0).pop_cap;
        s.test_set_pop_used(0, cap);
        for _ in 0..=time + 20 {
            s.tick(&[]);
        }
        assert_eq!(s.live_unit_ids(0).len(), n0, "no spawn while pop-blocked");
        assert_eq!(s.building_queue(tc).unwrap().len(), 1, "entry stays queued");
        s.test_set_pop_used(0, cap - 1);
        for _ in 0..3 {
            s.tick(&[]);
        }
        assert_eq!(s.live_unit_ids(0).len(), n0 + 1, "spawns once pop frees");
    }

    #[test]
    fn rally_point_sends_fresh_units() {
        let mut s = sim();
        let tc = own_tc(&s);
        let time = GameData::load().unit(UnitType::Villager).train_time;
        let rally = tile_center(90, 90);
        s.tick(&[PlayerCommand {
            player: 0,
            kind: CommandKind::SetRally {
                building: tc,
                target: rally,
            },
        }]);
        let before: Vec<SlotId> = s.live_unit_ids(0);
        s.tick(&[train_cmd(0, tc, UnitType::Villager)]);
        for _ in 0..=time + 2 {
            s.tick(&[]);
        }
        let new_id = s
            .live_unit_ids(0)
            .into_iter()
            .find(|id| !before.contains(id))
            .expect("new unit");
        assert_eq!(s.test_move_target(new_id.index as usize), Some(rally));
    }

    #[test]
    fn hash_is_sensitive_to_production_fields() {
        let base = sim().state_hash();

        let mut s = sim();
        s.test_push_queue(0, UnitType::Villager, 100);
        assert_ne!(s.state_hash(), base, "queue not hashed");

        let mut s = sim();
        s.test_set_rally(0, Some(tile_center(3, 3)));
        assert_ne!(s.state_hash(), base, "rally not hashed");
    }

    fn build_cmd(
        player: u8,
        units: Vec<SlotId>,
        building: BuildingType,
        anchor: (u16, u16),
    ) -> PlayerCommand {
        PlayerCommand {
            player,
            kind: CommandKind::Build {
                units,
                building,
                anchor,
            },
        }
    }

    #[test]
    fn villagers_build_a_house_and_pop_cap_grows() {
        let mut s = sim();
        let a = grass_anchor_near_tc(&s);
        let villagers: Vec<SlotId> = s.live_unit_ids(0).into_iter().take(3).collect();
        let wood0 = s.player(0).wood;
        let cap0 = s.player(0).pop_cap;
        let cost = GameData::load().building(BuildingType::House).cost_wood;
        s.tick(&[build_cmd(0, villagers, BuildingType::House, (a.x, a.y))]);
        assert_eq!(s.player(0).wood, wood0 - cost, "wood charged at placement");
        assert!(s.nav_blocked(a.x, a.y), "site blocks nav immediately");
        let site = *s.live_building_ids(0).last().unwrap();
        assert_eq!(s.building_complete(site), Some(false));
        for _ in 0..3000 {
            s.tick(&[]);
            if s.building_complete(site) == Some(true) {
                break;
            }
        }
        assert_eq!(
            s.building_complete(site),
            Some(true),
            "house never finished"
        );
        assert_eq!(
            s.player(0).pop_cap,
            cap0 + 5,
            "pop cap applied at completion"
        );
    }

    #[test]
    fn build_rejects_bad_placement_unaffordable_and_age_gates() {
        let hash_after = |cmd: Option<PlayerCommand>, prep: fn(&mut Sim)| {
            let mut s = sim();
            prep(&mut s);
            match cmd {
                Some(c) => s.tick(core::slice::from_ref(&c)),
                None => s.tick(&[]),
            }
            s.state_hash()
        };
        let s0 = sim();
        let villagers: Vec<SlotId> = s0.live_unit_ids(0).into_iter().take(1).collect();
        let tc_anchor = s0
            .buildings_render()
            .find(|(_, b, pl, _, _)| *b == BuildingType::TownCenter && *pl == 0)
            .map(|(_, _, _, a, _)| a)
            .unwrap();
        let no_prep: fn(&mut Sim) = |_| {};
        let baseline = hash_after(None, no_prep);
        let on_tc = build_cmd(
            0,
            villagers.clone(),
            BuildingType::House,
            (tc_anchor.x, tc_anchor.y),
        );
        assert_eq!(hash_after(Some(on_tc), no_prep), baseline, "occupied tiles");

        let a = grass_anchor_near_tc(&s0);
        let broke: fn(&mut Sim) = |s| s.test_set_player_wood(0, 0);
        let mut s = sim();
        broke(&mut s);
        let base_broke = {
            s.tick(&[]);
            s.state_hash()
        };
        assert_eq!(
            hash_after(
                Some(build_cmd(
                    0,
                    villagers.clone(),
                    BuildingType::House,
                    (a.x, a.y)
                )),
                broke
            ),
            base_broke,
            "unaffordable"
        );

        let tower = build_cmd(0, villagers, BuildingType::Tower, (a.x, a.y));
        assert_eq!(hash_after(Some(tower), no_prep), baseline, "tower is age 2");
    }

    #[test]
    fn more_builders_finish_faster() {
        let finish_ticks = |n: usize| -> u32 {
            let mut s = sim();
            let a = grass_anchor_near_tc(&s);
            let crew: Vec<SlotId> = s.live_unit_ids(0).into_iter().take(n).collect();
            s.tick(&[build_cmd(0, crew, BuildingType::House, (a.x, a.y))]);
            let site = *s.live_building_ids(0).last().unwrap();
            for t in 0..5000u32 {
                s.tick(&[]);
                if s.building_complete(site) == Some(true) {
                    return t;
                }
            }
            panic!("never completed with {n} builders");
        };
        assert!(
            finish_ticks(3) < finish_ticks(1),
            "three builders must beat one"
        );
    }

    #[test]
    fn incomplete_barracks_cannot_train() {
        let mut s = sim();
        let a = grass_anchor_near_tc(&s);
        let v: Vec<SlotId> = s.live_unit_ids(0).into_iter().take(1).collect();
        s.test_set_player_wood(0, 500);
        s.tick(&[build_cmd(0, v, BuildingType::Barracks, (a.x, a.y))]);
        let site = *s.live_building_ids(0).last().unwrap();
        s.tick(&[]);
        let food0 = s.player(0).food;
        s.tick(&[train_cmd(0, site, UnitType::Militia)]);
        assert_eq!(s.player(0).food, food0, "no charge on incomplete building");
        assert!(s.building_queue(site).unwrap().is_empty());
    }

    #[test]
    fn hash_is_sensitive_to_construction_fields() {
        let base = sim().state_hash();

        let mut s = sim();
        s.test_set_progress(0, 55);
        assert_ne!(s.state_hash(), base, "progress not hashed");

        let mut s = sim();
        s.test_set_complete(0, false);
        assert_ne!(s.state_hash(), base, "complete flag not hashed");
    }

    fn attack_cmd(player: u8, units: Vec<SlotId>, target: CombatTarget) -> PlayerCommand {
        PlayerCommand {
            player,
            kind: CommandKind::Attack { units, target },
        }
    }

    #[test]
    fn militia_kills_an_adjacent_villager() {
        let mut s = sim();
        let spot = grass_anchor_near_tc(&s);
        let militia = s.test_spawn_unit(UnitType::Militia, 0, tile_center(spot.x, spot.y));
        let victim = s.test_spawn_unit(UnitType::Villager, 1, tile_center(spot.x + 1, spot.y));
        s.tick(&[attack_cmd(0, vec![militia], CombatTarget::Unit(victim))]);
        let hp0 = s.unit_hp(victim).unwrap();
        for _ in 0..40 {
            s.tick(&[]);
        }
        let hp1 = s.unit_hp(victim);
        assert!(
            hp1.is_none() || hp1.unwrap() < hp0,
            "victim should take damage"
        );
        for _ in 0..400 {
            s.tick(&[]);
        }
        assert!(s.unit_hp(victim).is_none(), "victim should die");
        assert!(
            !s.live_unit_ids(1).contains(&victim),
            "dead unit leaves the roster"
        );
    }

    #[test]
    fn spearman_beats_cavalry_one_on_one() {
        let mut s = sim();
        let spot = grass_anchor_near_tc(&s);
        let spear = s.test_spawn_unit(UnitType::Spearman, 0, tile_center(spot.x, spot.y));
        let cav = s.test_spawn_unit(UnitType::Cavalry, 1, tile_center(spot.x + 1, spot.y));
        s.tick(&[
            attack_cmd(0, vec![spear], CombatTarget::Unit(cav)),
            attack_cmd(1, vec![cav], CombatTarget::Unit(spear)),
        ]);
        for _ in 0..2000 {
            s.tick(&[]);
            if s.unit_hp(cav).is_none() || s.unit_hp(spear).is_none() {
                break;
            }
        }
        assert!(s.unit_hp(cav).is_none(), "cavalry should fall to the spear");
        assert!(s.unit_hp(spear).is_some(), "spearman should survive");
    }

    #[test]
    fn idle_military_auto_acquires_nearby_enemies() {
        let mut s = sim();
        let spot = grass_anchor_near_tc(&s);
        s.test_spawn_unit(UnitType::Militia, 0, tile_center(spot.x, spot.y));
        let intruder = s.test_spawn_unit(UnitType::Scout, 1, tile_center(spot.x + 2, spot.y));
        let hp0 = s.unit_hp(intruder).unwrap();
        for _ in 0..200 {
            s.tick(&[]);
            if s.unit_hp(intruder).is_none_or(|hp| hp < hp0) {
                return;
            }
        }
        panic!("idle militia never engaged the intruder");
    }

    #[test]
    fn villagers_do_not_auto_acquire() {
        let mut s = sim();
        let tcs: Vec<TilePos> = s
            .buildings_render()
            .filter(|(_, b, _, _, _)| *b == BuildingType::TownCenter)
            .map(|(_, _, _, a, _)| a)
            .collect();
        let far = (0..MAP_SIDE)
            .flat_map(|y| (0..MAP_SIDE).map(move |x| (x, y)))
            .find(|(x, y)| {
                s.terrain().tile(*x, *y) == Tile::Grass
                    && !s.nav_blocked(*x, *y)
                    && tcs.iter().all(|tc| {
                        let dx = i32::from(*x) - i32::from(tc.x);
                        let dy = i32::from(*y) - i32::from(tc.y);
                        dx * dx + dy * dy > 20 * 20
                    })
            })
            .unwrap();
        s.test_spawn_unit(UnitType::Villager, 0, tile_center(far.0, far.1));
        let bystander = s.test_spawn_unit(UnitType::Villager, 1, tile_center(far.0 + 1, far.1));
        let hp0 = s.unit_hp(bystander).unwrap();
        for _ in 0..100 {
            s.tick(&[]);
        }
        assert_eq!(s.unit_hp(bystander), Some(hp0), "civilians stay peaceful");
    }

    #[test]
    fn destroying_a_building_unblocks_nav_and_drops_pop_cap() {
        let mut s = sim();
        let a = grass_anchor_near_tc(&s);
        let v: Vec<SlotId> = s.live_unit_ids(0).into_iter().take(1).collect();
        s.tick(&[build_cmd(0, v, BuildingType::House, (a.x, a.y))]);
        let house = *s.live_building_ids(0).last().unwrap();
        for _ in 0..3000 {
            s.tick(&[]);
            if s.building_complete(house) == Some(true) {
                break;
            }
        }
        let cap_with_house = s.player(0).pop_cap;
        let raider = s.test_spawn_unit(UnitType::Ram, 1, tile_center(a.x + 3, a.y + 1));
        s.tick(&[attack_cmd(1, vec![raider], CombatTarget::Building(house))]);
        for _ in 0..4000 {
            s.tick(&[]);
            if s.building_hp(house).is_none() {
                break;
            }
        }
        assert!(
            s.building_hp(house).is_none(),
            "house should fall to the ram"
        );
        assert!(!s.nav_blocked(a.x, a.y), "rubble must unblock nav");
        assert_eq!(s.player(0).pop_cap, cap_with_house - 5);
    }

    #[test]
    fn eliminating_villagers_and_buildings_wins_the_match() {
        let mut s = sim();
        assert_eq!(s.result(), None);
        let enemy_units = s.live_unit_ids(1);
        for id in &enemy_units {
            s.test_set_unit_hp(id.index as usize, 1);
        }
        let enemy_buildings = s.live_building_ids(1);
        for id in &enemy_buildings {
            s.test_set_building_hp(id.index as usize, 1);
        }
        let spot = s
            .buildings_render()
            .find(|(_, b, pl, _, _)| *b == BuildingType::TownCenter && *pl == 1)
            .map(|(_, _, _, a, _)| a)
            .unwrap();
        let mut cmds = Vec::new();
        let mut raiders = Vec::new();
        for (k, id) in enemy_units.iter().enumerate() {
            let m = s.test_spawn_unit(UnitType::Militia, 0, s.unit_pos(*id).unwrap());
            raiders.push(m);
            cmds.push(attack_cmd(0, vec![m], CombatTarget::Unit(*id)));
            let _ = k;
        }
        for id in &enemy_buildings {
            let m = s.test_spawn_unit(UnitType::Militia, 0, tile_center(spot.x, spot.y + 4));
            cmds.push(attack_cmd(0, vec![m], CombatTarget::Building(*id)));
        }
        s.tick(&cmds);
        for _ in 0..2000 {
            s.tick(&[]);
            if s.result().is_some() {
                break;
            }
        }
        assert_eq!(s.result(), Some(MatchResult::Winner(0)));
    }

    #[test]
    fn hash_is_sensitive_to_combat_fields() {
        let base = sim().state_hash();

        let mut s = sim();
        s.test_set_cooldown(0, 9);
        assert_ne!(s.state_hash(), base, "cooldown not hashed");

        let mut s = sim();
        s.test_set_combat_target(
            0,
            Some(CombatTarget::Unit(SlotId {
                index: 4,
                generation: 0,
            })),
        );
        assert_ne!(s.state_hash(), base, "combat target not hashed");

        let mut s = sim();
        s.test_set_result(Some(MatchResult::Winner(1)));
        assert_ne!(s.state_hash(), base, "match result not hashed");
    }

    fn garrison_cmd(player: u8, units: Vec<SlotId>, building: SlotId) -> PlayerCommand {
        PlayerCommand {
            player,
            kind: CommandKind::Garrison { units, building },
        }
    }

    fn ungarrison_cmd(player: u8, building: SlotId) -> PlayerCommand {
        PlayerCommand {
            player,
            kind: CommandKind::Ungarrison { building },
        }
    }

    fn tc_of(s: &Sim, player: u8) -> (SlotId, TilePos) {
        s.buildings_render()
            .find(|(_, bt, pl, _, _)| *bt == BuildingType::TownCenter && *pl == player)
            .map(|(id, _, _, a, _)| (id, a))
            .unwrap()
    }

    #[test]
    fn a_unit_walks_in_garrisons_and_comes_back_out() {
        let mut s = sim();
        let (tc, a) = tc_of(&s, 0);
        let m = s.test_spawn_unit(UnitType::Militia, 0, tile_center(a.x + 8, a.y + 8));
        let pop0 = s.player(0).pop_used;
        s.tick(&[garrison_cmd(0, vec![m], tc)]);
        for _ in 0..600 {
            s.tick(&[]);
            if s.building_garrison(tc) == Some(1) {
                break;
            }
        }
        assert_eq!(s.building_garrison(tc), Some(1), "militia must walk in");
        assert!(
            !s.units_render().any(|(id, ..)| id == m),
            "garrisoned units leave the field"
        );
        assert!(s.unit_hp(m).is_some(), "but they stay alive");
        assert_eq!(s.player(0).pop_used, pop0, "and keep their pop");
        s.tick(&[ungarrison_cmd(0, tc)]);
        s.tick(&[]);
        assert_eq!(s.building_garrison(tc), Some(0));
        let out = s.units_render().find(|(id, ..)| *id == m);
        assert!(out.is_some(), "ungarrisoned units return to the field");
        let (_, _, _, pos) = out.unwrap();
        let (tx, ty) = tile_of(pos);
        assert!(
            tx.abs_diff(a.x).max(ty.abs_diff(a.y)) <= 5,
            "they appear around the building"
        );
    }

    #[test]
    fn garrison_respects_capacity() {
        let mut s = sim();
        let (tc, a) = tc_of(&s, 0);
        let cap = usize::from(
            GameData::load()
                .building(BuildingType::TownCenter)
                .garrison_capacity,
        );
        let units: Vec<SlotId> = (0..cap + 2)
            .map(|k| {
                s.test_spawn_unit(
                    UnitType::Militia,
                    0,
                    tile_center(a.x + 4 + (k % 3) as u16, a.y + 4 + (k / 3) as u16),
                )
            })
            .collect();
        s.tick(&[garrison_cmd(0, units.clone(), tc)]);
        for _ in 0..800 {
            s.tick(&[]);
        }
        assert_eq!(s.building_garrison(tc), Some(cap), "capacity is a wall");
        let outside = units
            .iter()
            .filter(|id| s.units_render().any(|(uid, ..)| uid == **id))
            .count();
        assert_eq!(outside, 2, "the overflow stays on the field");
    }

    #[test]
    fn garrisoned_units_cannot_be_hit() {
        let mut s = sim();
        let (tc, a) = tc_of(&s, 0);
        let v = s.test_spawn_unit(UnitType::Villager, 0, tile_center(a.x + 4, a.y + 1));
        let raider = s.test_spawn_unit(UnitType::Militia, 1, tile_center(a.x + 6, a.y + 1));
        s.tick(&[
            attack_cmd(1, vec![raider], CombatTarget::Unit(v)),
            garrison_cmd(0, vec![v], tc),
        ]);
        let hp0 = s.unit_hp(v).unwrap();
        for _ in 0..400 {
            s.tick(&[]);
        }
        assert_eq!(s.building_garrison(tc), Some(1), "villager made it inside");
        assert_eq!(s.unit_hp(v), Some(hp0), "sheltered units take no hits");
    }

    #[test]
    fn a_garrisoned_town_center_shoots_and_an_empty_one_does_not() {
        let mut s = sim();
        let (tc, a) = tc_of(&s, 0);
        // Park the starting scout far away: only the town center may shoot.
        let own_scout = s
            .units_render()
            .find(|(_, ut, pl, _)| *ut == UnitType::Scout && *pl == 0)
            .map(|(id, ..)| id)
            .unwrap();
        s.test_set_unit_pos(own_scout.index as usize, tile_center(5, 5));
        let scout = s.test_spawn_unit(UnitType::Scout, 1, tile_center(a.x + 4, a.y + 4));
        let hp0 = s.unit_hp(scout).unwrap();
        for _ in 0..200 {
            s.tick(&[]);
        }
        assert_eq!(
            s.unit_hp(scout),
            Some(hp0),
            "an empty town center holds fire"
        );
        let vills: Vec<SlotId> = s.live_unit_ids(0).into_iter().take(3).collect();
        s.tick(&[garrison_cmd(0, vills, tc)]);
        for _ in 0..600 {
            s.tick(&[]);
            if s.unit_hp(scout).is_none_or(|hp| hp < hp0) {
                return;
            }
        }
        panic!("a garrisoned town center must shoot the raider");
    }

    #[test]
    fn the_garrison_dies_with_its_building_and_defeat_follows() {
        let mut s = sim();
        let (tc, a) = tc_of(&s, 1);
        // Every player-1 unit hides in the town center; player 0 razes it.
        let p1_units = s.live_unit_ids(1);
        s.tick(&[garrison_cmd(1, p1_units.clone(), tc)]);
        for _ in 0..600 {
            s.tick(&[]);
            if s.building_garrison(tc) == Some(p1_units.len()) {
                break;
            }
        }
        assert_eq!(s.building_garrison(tc), Some(p1_units.len()));
        assert_eq!(s.result(), None, "hidden villagers postpone defeat");
        let rams: Vec<SlotId> = (0..4)
            .map(|k| s.test_spawn_unit(UnitType::Ram, 0, tile_center(a.x + 4, a.y + k)))
            .collect();
        s.tick(&[attack_cmd(0, rams, CombatTarget::Building(tc))]);
        for _ in 0..8000 {
            s.tick(&[]);
            if s.building_hp(tc).is_none() {
                break;
            }
        }
        assert!(s.building_hp(tc).is_none(), "the town center must fall");
        for id in &p1_units {
            assert!(s.unit_hp(*id).is_none(), "the garrison dies with it");
        }
        s.tick(&[]);
        assert_eq!(s.result(), Some(MatchResult::Winner(0)));
    }

    #[test]
    fn commands_to_garrisoned_units_are_noops() {
        let mut a = sim();
        let mut b = sim();
        let (tc, anchor) = tc_of(&a, 0);
        let ma = a.test_spawn_unit(
            UnitType::Militia,
            0,
            tile_center(anchor.x + 4, anchor.y + 4),
        );
        let mb = b.test_spawn_unit(
            UnitType::Militia,
            0,
            tile_center(anchor.x + 4, anchor.y + 4),
        );
        a.tick(&[garrison_cmd(0, vec![ma], tc)]);
        b.tick(&[garrison_cmd(0, vec![mb], tc)]);
        for _ in 0..300 {
            a.tick(&[]);
            b.tick(&[]);
        }
        assert_eq!(a.building_garrison(tc), Some(1));
        b.tick(&[move_cmd(0, vec![mb], tile_center(5, 5))]);
        a.tick(&[]);
        for _ in 0..100 {
            a.tick(&[]);
            b.tick(&[]);
        }
        assert_eq!(
            a.state_hash(),
            b.state_hash(),
            "orders cannot reach a sheltered unit"
        );
    }

    #[test]
    fn hash_is_sensitive_to_garrison_state() {
        let base = sim().state_hash();
        let mut s = sim();
        s.test_set_garrisoned(
            0,
            Some(SlotId {
                index: 0,
                generation: 0,
            }),
        );
        assert_ne!(s.state_hash(), base, "garrisoned_in not hashed");

        let mut s = sim();
        s.test_push_garrison(
            0,
            SlotId {
                index: 3,
                generation: 0,
            },
        );
        assert_ne!(s.state_hash(), base, "building garrison not hashed");
    }

    fn completed_farm(s: &mut Sim) -> (SlotId, TilePos) {
        let a = grass_anchor_near_tc(s);
        let builders: Vec<SlotId> = s.live_unit_ids(0).into_iter().take(2).collect();
        s.tick(&[build_cmd(0, builders, BuildingType::Farm, (a.x, a.y))]);
        let farm = *s.live_building_ids(0).last().unwrap();
        for _ in 0..3000 {
            s.tick(&[]);
            if s.building_complete(farm) == Some(true) {
                return (farm, a);
            }
        }
        panic!("farm never completed");
    }

    #[test]
    fn a_completed_farm_seeds_food_on_its_anchor() {
        let mut s = sim();
        let (_, a) = completed_farm(&mut s);
        assert_eq!(
            s.resource_at(a.x, a.y),
            GameData::load().rules.farm_food as u16,
            "completion must seed the farm's food"
        );
    }

    #[test]
    fn a_wall_blocks_the_grid_unlike_a_walkable_farm() {
        let mut s = sim();
        let a = grass_anchor_near_tc(&s);
        let builders: Vec<SlotId> = s.live_unit_ids(0).into_iter().take(2).collect();
        s.tick(&[build_cmd(0, builders, BuildingType::Wall, (a.x, a.y))]);
        assert!(
            s.nav_blocked(a.x, a.y),
            "a wall site blocks the grid immediately, unlike a walkable farm"
        );
        let wall = *s.live_building_ids(0).last().unwrap();
        for _ in 0..2500 {
            s.tick(&[]);
            if s.building_complete(wall) == Some(true) {
                break;
            }
        }
        assert_eq!(s.building_complete(wall), Some(true), "the wall completes");
        assert!(s.nav_blocked(a.x, a.y), "a completed wall still blocks");
    }

    #[test]
    fn a_harvested_out_farm_collapses_and_unblocks_nav() {
        let mut s = sim();
        let (farm, a) = completed_farm(&mut s);
        let food0 = s.player(0).food;
        let vills = s.live_unit_ids(0);
        s.tick(&[gather_cmd(0, vills, (a.x, a.y))]);
        for _ in 0..20_000 {
            s.tick(&[]);
            if s.building_hp(farm).is_none() {
                break;
            }
        }
        assert!(
            s.building_hp(farm).is_none(),
            "an exhausted farm must collapse"
        );
        for _ in 0..400 {
            s.tick(&[]);
        }
        assert_eq!(s.resource_at(a.x, a.y), 0);
        assert!(!s.nav_blocked(a.x, a.y), "the plot must clear");
        let gained = s.player(0).food.saturating_sub(food0);
        assert!(
            gained >= u32::from(GameData::load().rules.farm_food as u16) - 10,
            "the farm's food must reach the stockpile, gained {gained}"
        );
    }

    #[test]
    fn an_enemy_can_raid_your_farm_for_food_and_starve_it_down() {
        // Farm raiding is a deliberate feature: an exposed farm is fair
        // economic game, and starving it dry razes it (SPEC-E4).
        let mut s = sim();
        let (farm, a) = completed_farm(&mut s);
        let stock0 = s.player(1).food;
        let raiders: Vec<SlotId> = (0..3)
            .map(|k| {
                s.test_spawn_unit(
                    UnitType::Villager,
                    1,
                    tile_center(a.x.saturating_sub(1), a.y + k),
                )
            })
            .collect();
        let _ = (farm, stock0);
        let food_start = s.resource_at(a.x, a.y);
        s.tick(&[gather_cmd(1, raiders.clone(), (a.x, a.y))]);
        let mut ever_carried = false;
        for _ in 0..1500 {
            s.tick(&[]);
            ever_carried |= raiders
                .iter()
                .any(|id| s.unit_carried(*id).is_some_and(|(_, n)| n > 0));
        }
        assert!(ever_carried, "raiders pick up the enemy's food");
        assert!(
            s.resource_at(a.x, a.y) < food_start,
            "raiding drains the enemy farm ({} left of {food_start})",
            s.resource_at(a.x, a.y)
        );
        // Collapse-when-emptied shares the own-farm path, proven separately.
    }

    #[test]
    fn ungarrison_spreads_units_across_distinct_tiles() {
        let mut s = sim();
        let (tc, a) = tc_of(&s, 0);
        let units: Vec<SlotId> = (0..5)
            .map(|k| s.test_spawn_unit(UnitType::Militia, 0, tile_center(a.x + 4, a.y + 4 + k)))
            .collect();
        s.tick(&[garrison_cmd(0, units.clone(), tc)]);
        for _ in 0..600 {
            s.tick(&[]);
        }
        assert_eq!(s.building_garrison(tc), Some(5));
        s.tick(&[ungarrison_cmd(0, tc)]);
        let mut tiles: Vec<(u16, u16)> = units
            .iter()
            .filter_map(|id| s.unit_pos(*id).map(tile_of))
            .collect();
        tiles.sort_unstable();
        let unique = {
            let mut t = tiles.clone();
            t.dedup();
            t.len()
        };
        assert_eq!(
            unique,
            tiles.len(),
            "released units must not stack: {tiles:?}"
        );
    }

    #[test]
    fn a_destroyed_farm_leaves_no_resource_behind() {
        let mut s = sim();
        let (farm, a) = completed_farm(&mut s);
        let ram = s.test_spawn_unit(UnitType::Ram, 1, tile_center(a.x.saturating_sub(2), a.y));
        s.tick(&[attack_cmd(1, vec![ram], CombatTarget::Building(farm))]);
        for _ in 0..4000 {
            s.tick(&[]);
            if s.building_hp(farm).is_none() {
                break;
            }
        }
        assert!(s.building_hp(farm).is_none(), "ram must raze the farm");
        assert_eq!(s.resource_at(a.x, a.y), 0, "no orphaned food on bare grass");
    }

    fn attack_move_cmd(player: u8, units: Vec<SlotId>, target: Vec2Fx) -> PlayerCommand {
        PlayerCommand {
            player,
            kind: CommandKind::AttackMove { units, target },
        }
    }

    fn stop_cmd(player: u8, units: Vec<SlotId>) -> PlayerCommand {
        PlayerCommand {
            player,
            kind: CommandKind::Stop { units },
        }
    }

    // An open east-west grass corridor (len x 3 tiles) far from both town
    // centers, so combat tests run without TC fire or defender interference.
    fn open_corridor(s: &Sim, len: u16) -> (u16, u16) {
        let tcs: Vec<TilePos> = s
            .buildings_render()
            .filter(|(_, b, _, _, _)| *b == BuildingType::TownCenter)
            .map(|(_, _, _, a, _)| a)
            .collect();
        (1..MAP_SIDE - 1)
            .flat_map(|y| (0..MAP_SIDE - len).map(move |x| (x, y)))
            .find(|&(x, y)| {
                (0..len).all(|dx| {
                    (0..3).all(|dy| {
                        let (tx, ty) = (x + dx, y - 1 + dy);
                        s.terrain().tile(tx, ty) == Tile::Grass && !s.nav_blocked(tx, ty)
                    })
                }) && tcs.iter().all(|tc| {
                    let dx = i32::from(x) + i32::from(len) / 2 - i32::from(tc.x);
                    let dy = i32::from(y) - i32::from(tc.y);
                    dx * dx + dy * dy > 24 * 24
                })
            })
            .expect("no open corridor on this map")
    }

    #[test]
    fn attack_move_engages_enemies_en_route() {
        let mut s = sim();
        let (x, y) = open_corridor(&s, 16);
        // The enemy starts beyond militia LOS (5): only a unit that scans
        // while moving can find it. Idle auto-acquire never would.
        let militia = s.test_spawn_unit(UnitType::Militia, 0, tile_center(x, y));
        let enemy = s.test_spawn_unit(UnitType::Villager, 1, tile_center(x + 8, y));
        let hp0 = s.unit_hp(enemy).unwrap();
        s.tick(&[attack_move_cmd(0, vec![militia], tile_center(x + 15, y))]);
        for _ in 0..600 {
            s.tick(&[]);
            if s.unit_hp(enemy).is_none_or(|hp| hp < hp0) {
                return;
            }
        }
        panic!("attack-moving militia never engaged the enemy on its path");
    }

    #[test]
    fn attack_move_resumes_toward_destination_after_the_kill() {
        let mut s = sim();
        let (x, y) = open_corridor(&s, 12);
        let militia = s.test_spawn_unit(UnitType::Militia, 0, tile_center(x, y));
        let enemy = s.test_spawn_unit(UnitType::Villager, 1, tile_center(x + 4, y + 1));
        s.test_set_unit_hp(enemy.index as usize, 1);
        let dest = tile_center(x + 10, y);
        s.tick(&[attack_move_cmd(0, vec![militia], dest)]);
        for _ in 0..1200 {
            s.tick(&[]);
        }
        assert!(s.unit_hp(enemy).is_none(), "the blocker should die");
        let d = dest - s.unit_pos(militia).unwrap();
        assert!(
            d.mag() < Fx::from_num(2),
            "militia should resume and reach its destination, ended {:?} away",
            d.mag()
        );
        assert_eq!(
            s.test_attack_move(militia.index as usize),
            None,
            "arrival must clear attack-move mode"
        );
        assert_eq!(s.unit_is_idle(militia), Some(true));
    }

    #[test]
    fn attack_move_for_villagers_is_a_plain_move() {
        let mut a = sim();
        let mut b = sim();
        let (x, y) = open_corridor(&a, 12);
        let va = a.test_spawn_unit(UnitType::Villager, 0, tile_center(x, y));
        let vb = b.test_spawn_unit(UnitType::Villager, 0, tile_center(x, y));
        let dest = tile_center(x + 8, y);
        a.tick(&[move_cmd(0, vec![va], dest)]);
        b.tick(&[attack_move_cmd(0, vec![vb], dest)]);
        for _ in 0..400 {
            a.tick(&[]);
            b.tick(&[]);
        }
        assert_eq!(
            a.state_hash(),
            b.state_hash(),
            "villager attack-move must equal plain move"
        );
    }

    #[test]
    fn move_and_stop_commands_cancel_attack_move() {
        let (x, y) = open_corridor(&sim(), 12);
        let dest = tile_center(x + 10, y);
        let back = tile_center(x + 2, y);

        let mut a = sim();
        let mut b = sim();
        let ma = a.test_spawn_unit(UnitType::Militia, 0, tile_center(x, y));
        let mb = b.test_spawn_unit(UnitType::Militia, 0, tile_center(x, y));
        a.tick(&[move_cmd(0, vec![ma], back)]);
        b.tick(&[
            attack_move_cmd(0, vec![mb], dest),
            move_cmd(0, vec![mb], back),
        ]);
        for _ in 0..200 {
            a.tick(&[]);
            b.tick(&[]);
        }
        assert_eq!(
            a.state_hash(),
            b.state_hash(),
            "Move must clear attack-move mode"
        );

        let mut a = sim();
        let mut b = sim();
        let ma = a.test_spawn_unit(UnitType::Militia, 0, tile_center(x, y));
        let mb = b.test_spawn_unit(UnitType::Militia, 0, tile_center(x, y));
        a.tick(&[stop_cmd(0, vec![ma])]);
        b.tick(&[attack_move_cmd(0, vec![mb], dest), stop_cmd(0, vec![mb])]);
        for _ in 0..200 {
            a.tick(&[]);
            b.tick(&[]);
        }
        assert_eq!(
            a.state_hash(),
            b.state_hash(),
            "Stop must clear attack-move mode"
        );
    }

    #[test]
    fn hash_is_sensitive_to_attack_move_state() {
        let base = sim().state_hash();
        let mut s = sim();
        s.test_set_attack_move(0, Some(Vec2Fx::new(Fx::from_num(3), Fx::from_num(4))));
        assert_ne!(s.state_hash(), base, "attack-move destination not hashed");
    }

    fn ageup_cmd(player: u8, building: SlotId) -> PlayerCommand {
        PlayerCommand {
            player,
            kind: CommandKind::AgeUp { building },
        }
    }

    #[test]
    fn ageup_researches_at_tc_and_advances_the_age() {
        let mut s = sim();
        let tc = own_tc(&s);
        let rules = GameData::load().rules;
        s.test_set_player_food(0, rules.age2_cost_food + 100);
        let food0 = s.player(0).food;
        s.tick(&[ageup_cmd(0, tc)]);
        assert_eq!(s.player(0).food, food0 - rules.age2_cost_food);
        assert!(s.building_researching(tc).unwrap().is_some());
        assert_eq!(s.player(0).age, 1, "age flips only at completion");
        for _ in 0..=rules.age2_research_time {
            s.tick(&[]);
        }
        assert_eq!(s.player(0).age, 2);
        assert_eq!(s.building_researching(tc).unwrap(), None);
    }

    #[test]
    fn researching_tc_cannot_train_and_ageup_rejections_hold() {
        let mut s = sim();
        let tc = own_tc(&s);
        let rules = GameData::load().rules;
        s.test_set_player_food(0, rules.age2_cost_food + 500);
        s.tick(&[ageup_cmd(0, tc)]);
        let food_after = s.player(0).food;
        s.tick(&[train_cmd(0, tc, UnitType::Villager)]);
        assert_eq!(
            s.player(0).food,
            food_after,
            "no training while researching"
        );
        assert!(s.building_queue(tc).unwrap().is_empty());

        let mut a = sim();
        let mut b = sim();
        let tc_a = own_tc(&a);
        a.test_set_player_food(0, 0);
        b.test_set_player_food(0, 0);
        a.tick(&[ageup_cmd(0, tc_a)]);
        b.tick(&[]);
        assert_eq!(a.state_hash(), b.state_hash(), "unaffordable age-up");

        let mut a = sim();
        let mut b = sim();
        let tc_a = own_tc(&a);
        a.test_set_age(0, 2);
        b.test_set_age(0, 2);
        a.test_set_player_food(0, 9999);
        b.test_set_player_food(0, 9999);
        a.tick(&[ageup_cmd(0, tc_a)]);
        b.tick(&[]);
        assert_eq!(a.state_hash(), b.state_hash(), "already age 2");
    }

    #[test]
    fn age_two_unlocks_gated_units_and_boosts_veterans() {
        let mut s = sim();
        let a = grass_anchor_near_tc(&s);
        let v: Vec<SlotId> = s.live_unit_ids(0).into_iter().take(1).collect();
        s.test_set_player_wood(0, 500);
        s.tick(&[build_cmd(0, v, BuildingType::Barracks, (a.x, a.y))]);
        let barracks = *s.live_building_ids(0).last().unwrap();
        s.test_set_complete(barracks.index as usize, true);
        let militia = s.test_spawn_unit(UnitType::Militia, 0, tile_center(a.x, a.y + 4));
        let hp_before = s.unit_hp(militia).unwrap();

        let tc = own_tc(&s);
        let rules = GameData::load().rules;
        s.test_set_player_food(0, rules.age2_cost_food + 200);
        s.tick(&[ageup_cmd(0, tc)]);
        for _ in 0..=rules.age2_research_time {
            s.tick(&[]);
        }
        assert_eq!(s.player(0).age, 2);
        let bonus = GameData::load().unit(UnitType::Militia).age2_hp_bonus;
        assert_eq!(
            s.unit_hp(militia),
            Some(hp_before + bonus),
            "veterans get the age bonus retroactively"
        );
        s.test_set_player_food(0, 500);
        s.tick(&[train_cmd(0, barracks, UnitType::Cavalry)]);
        assert_eq!(
            s.building_queue(barracks).unwrap().len(),
            1,
            "cavalry unlocked at age 2"
        );
    }

    #[test]
    fn hash_is_sensitive_to_research_state() {
        let base = sim().state_hash();
        let mut s = sim();
        s.test_set_researching(0, Some(77));
        assert_ne!(s.state_hash(), base, "researching not hashed");
    }

    #[test]
    fn fog_starts_revealed_at_home_and_dark_at_the_enemy_base() {
        let s = sim();
        let anchors: Vec<(u8, TilePos)> = s
            .buildings_render()
            .filter(|(_, b, _, _, _)| *b == BuildingType::TownCenter)
            .map(|(_, _, pl, a, _)| (pl, a))
            .collect();
        for (pl, a) in &anchors {
            assert!(
                s.is_visible(*pl, a.x + 1, a.y + 1),
                "own TC visible to player {pl}"
            );
            assert!(s.is_explored(*pl, a.x + 1, a.y + 1));
            let other = 1 - *pl;
            assert!(
                !s.is_explored(other, a.x + 1, a.y + 1),
                "enemy base must start dark for player {other}"
            );
        }
    }

    #[test]
    fn visible_is_always_a_subset_of_explored_and_explored_grows() {
        let mut s = sim();
        let scout = *s.live_unit_ids(0).last().unwrap();
        s.tick(&[move_cmd(0, vec![scout], tile_center(100, 100))]);
        let mut prev_explored = s.explored_words(0).to_vec();
        for _ in 0..300 {
            s.tick(&[]);
            let now = s.explored_words(0);
            for (p, n) in prev_explored.iter().zip(now.iter()) {
                assert_eq!(p & !n, 0, "explored must never shrink");
            }
            prev_explored = now.to_vec();
        }
        let pop_before: u32 = {
            let fresh = sim();
            fresh.explored_words(0).iter().map(|w| w.count_ones()).sum()
        };
        let pop_after: u32 = s.explored_words(0).iter().map(|w| w.count_ones()).sum();
        assert!(
            pop_after > pop_before + 100,
            "scouting must reveal terrain: {pop_before} -> {pop_after}"
        );
        for y in 0..MAP_SIDE {
            for x in 0..MAP_SIDE {
                if s.is_visible(0, x, y) {
                    assert!(
                        s.is_explored(0, x, y),
                        "visible outside explored at {x},{y}"
                    );
                }
            }
        }
    }

    #[test]
    fn hash_is_sensitive_to_fog() {
        let base = sim().state_hash();
        let mut s = sim();
        s.test_set_explored(0, 120, 3);
        assert_ne!(s.state_hash(), base, "fog not hashed");
    }

    #[test]
    fn repair_resumes_an_orphaned_construction_site() {
        let mut s = sim();
        let a = grass_anchor_near_tc(&s);
        let villagers = s.live_unit_ids(0);
        s.tick(&[build_cmd(
            0,
            vec![villagers[0]],
            BuildingType::House,
            (a.x, a.y),
        )]);
        let site = *s.live_building_ids(0).last().unwrap();
        s.tick(&[move_cmd(0, vec![villagers[0]], tile_center(5, 5))]);
        for _ in 0..600 {
            s.tick(&[]);
        }
        assert_eq!(
            s.building_complete(site),
            Some(false),
            "orphaned site must stall"
        );
        s.tick(&[PlayerCommand {
            player: 0,
            kind: CommandKind::Repair {
                units: vec![villagers[1]],
                building: site,
            },
        }]);
        for _ in 0..3000 {
            s.tick(&[]);
            if s.building_complete(site) == Some(true) {
                return;
            }
        }
        panic!("repair never completed the site");
    }

    #[test]
    fn repair_rejects_enemy_and_complete_buildings() {
        let mut a = sim();
        let mut b = sim();
        let own = a.live_unit_ids(0);
        let enemy_tc = a
            .buildings_render()
            .find(|(_, bt, pl, _, _)| *bt == BuildingType::TownCenter && *pl == 1)
            .map(|(id, _, _, _, _)| id)
            .unwrap();
        a.tick(&[PlayerCommand {
            player: 0,
            kind: CommandKind::Repair {
                units: own.clone(),
                building: enemy_tc,
            },
        }]);
        b.tick(&[]);
        assert_eq!(a.state_hash(), b.state_hash(), "enemy repair is a noop");

        let mut a = sim();
        let mut b = sim();
        let own_tc_id = own_tc(&a);
        let own = a.live_unit_ids(0);
        a.tick(&[PlayerCommand {
            player: 0,
            kind: CommandKind::Repair {
                units: own,
                building: own_tc_id,
            },
        }]);
        b.tick(&[]);
        assert_eq!(a.state_hash(), b.state_hash(), "complete repair is a noop");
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
        fn resources_are_conserved(seed in proptest::num::u64::ANY) {
            let mut s = Sim::new(SimConfig { seed });
            let resources_sum = |s: &Sim| -> u64 {
                let mut total = 0u64;
                for y in 0..MAP_SIDE {
                    for x in 0..MAP_SIDE {
                        total += u64::from(s.resource_at(x, y));
                    }
                }
                total
            };
            let stock_sum = |s: &Sim| -> u64 {
                (0..N_PLAYERS as u8)
                    .map(|p| u64::from(s.player(p).food) + u64::from(s.player(p).wood))
                    .sum()
            };
            let carried_sum = |s: &Sim| -> u64 {
                (0..N_PLAYERS as u8)
                    .flat_map(|p| s.live_unit_ids(p))
                    .map(|id| u64::from(s.unit_carried(id).unwrap().1))
                    .sum()
            };
            let r0 = resources_sum(&s);
            let s0 = stock_sum(&s);
            let mut batch = Vec::new();
            for p in 0..N_PLAYERS as u8 {
                let villagers: Vec<SlotId> = s.live_unit_ids(p).into_iter().take(3).collect();
                let home = s.unit_pos(villagers[0]).unwrap();
                let mut best = (0u16, 0u16);
                let mut best_d = i64::MAX;
                for y in 0..MAP_SIDE {
                    for x in 0..MAP_SIDE {
                        if s.resource_at(x, y) == 0 {
                            continue;
                        }
                        let d = tile_center(x, y) - home;
                        let sq = i64::from(d.x.to_bits()) * i64::from(d.x.to_bits())
                            + i64::from(d.y.to_bits()) * i64::from(d.y.to_bits());
                        if sq < best_d {
                            best_d = sq;
                            best = (x, y);
                        }
                    }
                }
                batch.push(PlayerCommand {
                    player: p,
                    kind: CommandKind::Gather { units: villagers, tile: best },
                });
            }
            s.tick(&batch);
            for _ in 0..500 {
                s.tick(&[]);
            }
            let mined = r0 - resources_sum(&s);
            let gained = stock_sum(&s) - s0;
            prop_assert_eq!(mined, gained + carried_sum(&s), "resources leaked or duplicated");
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

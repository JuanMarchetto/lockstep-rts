#![forbid(unsafe_code)]
#![deny(clippy::float_arithmetic)]

use sim_core::command::{CombatTarget, CommandKind, PlayerCommand};
use sim_core::sim::{Sim, Task, tile_center, tile_of};
use sim_core::store::SlotId;
use sim_core::terrain::{MAP_SIDE, Tile, TilePos};
use sim_data::{BuildingType, GameData, UnitType};

const DECISION_PERIOD: u32 = 25;
const WAVE_PERIOD: u32 = 1500;
const WAVE_SIZE: usize = 6;
const MAX_VILLAGERS: usize = 16;
const FOOD_RESERVE: u32 = 60;
/// A visible enemy this close to the town center (Chebyshev tiles) is a
/// raid: defense preempts patrols and waves.
const DEFEND_RADIUS: u16 = 14;
/// Villagers this close to the intruder run for the town center.
const PANIC_RADIUS: u16 = 7;
/// Ticks a defensive garrison is held after the last real assault before the
/// workers are released back to the economy.
const GARRISON_DECAY: u32 = 250;

/// Scripted build-order bot. Reads the sim through its public view and only
/// targets what its player has explored; emits the same commands a human
/// client would.
/// Difficulty as data: every knob the state machine consults.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct BotProfile {
    pub decision_period: u32,
    pub wave_period: u32,
    pub wave_size: usize,
    pub max_villagers: usize,
    pub defends: bool,
    pub banks_for_age2: bool,
}

impl BotProfile {
    pub const EASY: BotProfile = BotProfile {
        decision_period: 50,
        wave_period: 2400,
        wave_size: 4,
        max_villagers: 10,
        defends: false,
        banks_for_age2: false,
    };
    pub const NORMAL: BotProfile = BotProfile {
        decision_period: DECISION_PERIOD,
        wave_period: WAVE_PERIOD,
        wave_size: WAVE_SIZE,
        max_villagers: MAX_VILLAGERS,
        defends: true,
        banks_for_age2: true,
    };
    pub const HARD: BotProfile = BotProfile {
        decision_period: 15,
        wave_period: 1100,
        wave_size: 9,
        max_villagers: 20,
        defends: true,
        banks_for_age2: true,
    };
}

pub struct Bot {
    player: u8,
    data: GameData,
    next_wave: u32,
    scout_leg: usize,
    explore_leg: usize,
    recall_until: u32,
    garrison_until: u32,
    profile: BotProfile,
}

impl Bot {
    pub fn new(player: u8) -> Bot {
        Bot::with_profile(player, BotProfile::NORMAL)
    }

    pub fn with_profile(player: u8, profile: BotProfile) -> Bot {
        Bot {
            player,
            data: GameData::load(),
            next_wave: profile.wave_period,
            scout_leg: 0,
            explore_leg: 0,
            recall_until: 0,
            garrison_until: 0,
            profile,
        }
    }

    pub fn act(&mut self, sim: &Sim) -> Vec<PlayerCommand> {
        let t = sim.tick_count();
        if t % self.profile.decision_period != u32::from(self.player) {
            return Vec::new();
        }
        let me = self.player;
        let mut cmds = Vec::new();

        let my_tc = sim
            .buildings_render()
            .find(|(id, b, pl, _, _)| {
                *b == BuildingType::TownCenter
                    && *pl == me
                    && sim.building_complete(*id) == Some(true)
            })
            .map(|(id, _, _, a, _)| (id, a));
        let Some((tc_id, tc_anchor)) = my_tc else {
            return self.rally_everything(sim);
        };

        let mut villagers = Vec::new();
        let mut villager_tiles = Vec::new();
        let mut military = Vec::new();
        let mut hurt_scouts = Vec::new();
        let mut food_gatherers = 0u32;
        let mut wood_gatherers = 0u32;
        let scout_hp = self.data.unit(UnitType::Scout).hp;
        for (id, ut, pl, pos) in sim.units_render() {
            if pl != me {
                continue;
            }
            if ut == UnitType::Villager {
                villagers.push(id);
                villager_tiles.push((id, tile_of(pos)));
                if let Some(Task::Gather { tile }) = sim.unit_task(id) {
                    match sim.terrain().tile(tile.0, tile.1) {
                        Tile::Forest => wood_gatherers += 1,
                        _ => food_gatherers += 1,
                    }
                }
            } else {
                military.push(id);
                if ut == UnitType::Scout && sim.unit_hp(id).is_some_and(|hp| hp * 2 < scout_hp) {
                    hurt_scouts.push((id, tile_of(pos)));
                }
            }
        }

        // Defense first: a visible intruder near home pulls threatened
        // villagers to the town center and sends the home guard at it.
        // Raids do not wait for patrol schedules — but an army already
        // marching on the enemy does not turn around for one harasser.
        let mut intruder: Option<(u16, SlotId, (u16, u16))> = None;
        let mut intruders = 0usize;
        for (id, _, pl, pos) in sim.units_render() {
            if !self.profile.defends {
                break;
            }
            if pl == me {
                continue;
            }
            let (tx, ty) = tile_of(pos);
            if !sim.is_visible(me, tx, ty) {
                continue;
            }
            let d = tx.abs_diff(tc_anchor.x).max(ty.abs_diff(tc_anchor.y));
            if d <= DEFEND_RADIUS {
                intruders += 1;
                if intruder.is_none_or(|(bd, ..)| d < bd) {
                    intruder = Some((d, id, (tx, ty)));
                }
            }
        }
        // A real push postpones our own offensive; a lone scout does not.
        let defending = intruders >= 3;
        if let Some((_, threat, threat_tile)) = intruder {
            let guard: Vec<SlotId> = military
                .iter()
                .copied()
                .filter(|id| {
                    sim.unit_pos(*id).is_some_and(|pos| {
                        let (tx, ty) = tile_of(pos);
                        tx.abs_diff(tc_anchor.x).max(ty.abs_diff(tc_anchor.y)) <= DEFEND_RADIUS * 2
                    })
                })
                .collect();
            let panicked: Vec<SlotId> = villager_tiles
                .iter()
                .filter(|(_, (tx, ty))| {
                    tx.abs_diff(threat_tile.0).max(ty.abs_diff(threat_tile.1)) <= PANIC_RADIUS
                })
                .map(|(id, _)| *id)
                .collect();
            let guard_empty = guard.is_empty();
            if defending && guard_empty {
                // Keep the shelter fresh for as long as the assault lasts, even
                // after every nearby worker is already inside — garrisoned units
                // drop out of the panic set, so a timer bumped only while workers
                // are still exposed would dump them back into a live siege.
                self.garrison_until = t + GARRISON_DECAY;
            }
            if !guard_empty {
                cmds.push(PlayerCommand {
                    player: me,
                    kind: CommandKind::Attack {
                        units: guard,
                        target: CombatTarget::Unit(threat),
                    },
                });
            }
            if !panicked.is_empty() {
                if defending && guard_empty {
                    // A real assault with no soldiers home: shelter the workers
                    // inside the town center as a last resort. Its garrison
                    // arrows thin the raiders, and the shelter is transient
                    // (released once the raid decays), so it never becomes the
                    // permanent turtle that stalled an earlier attempt — and
                    // rams now break a turtle regardless.
                    cmds.push(PlayerCommand {
                        player: me,
                        kind: CommandKind::Garrison {
                            units: panicked,
                            building: tc_id,
                        },
                    });
                } else if guard_empty {
                    // A lone raider with no soldiers home: mob it rather than
                    // die one by one while running.
                    self.recall_until = t + 200;
                    cmds.push(PlayerCommand {
                        player: me,
                        kind: CommandKind::Attack {
                            units: panicked,
                            target: CombatTarget::Unit(threat),
                        },
                    });
                } else {
                    // Soldiers are handling the raider: step the workers back.
                    let (hx, hy) = Self::near_walkable(sim, tc_anchor.x + 1, tc_anchor.y + 4);
                    cmds.push(PlayerCommand {
                        player: me,
                        kind: CommandKind::Move {
                            units: panicked,
                            target: tile_center(hx, hy),
                        },
                    });
                }
            }
        } else if t < self.recall_until {
            // The raid is over: mobbed villagers must not chase a faster
            // scout across the map.
            let chasers: Vec<SlotId> = villagers
                .iter()
                .copied()
                .filter(|id| {
                    sim.unit_task(*id) == Some(Task::None) && sim.unit_is_idle(*id) == Some(false)
                })
                .collect();
            if !chasers.is_empty() {
                let (hx, hy) = Self::near_walkable(sim, tc_anchor.x + 1, tc_anchor.y + 4);
                cmds.push(PlayerCommand {
                    player: me,
                    kind: CommandKind::Move {
                        units: chasers,
                        target: tile_center(hx, hy),
                    },
                });
            }
        }

        // Release the garrison once the raid has decayed: sheltered workers
        // return to gathering and the town center stops being a fortress. The
        // wave scheduler is never gated on this, so garrison is defense only.
        if t >= self.garrison_until && sim.building_garrison(tc_id).is_some_and(|n| n > 0) {
            cmds.push(PlayerCommand {
                player: me,
                kind: CommandKind::Ungarrison { building: tc_id },
            });
        }

        // Regroup strays: a soldier that is neither idle, tasked,
        // attack-moving nor near a visible enemy is wedged against an
        // obstacle chasing something it can never reach. Re-dispatch it.
        let visible_enemy_tiles: Vec<(u16, u16)> = sim
            .units_render()
            .filter(|(_, _, pl, pos)| {
                let (tx, ty) = tile_of(*pos);
                *pl != me && sim.is_visible(me, tx, ty)
            })
            .map(|(_, _, _, pos)| tile_of(pos))
            .collect();
        let strays: Vec<SlotId> = military
            .iter()
            .copied()
            .filter(|id| {
                sim.unit_task(*id) == Some(Task::None)
                    && sim.unit_is_idle(*id) == Some(false)
                    && sim.unit_attack_moving(*id) == Some(false)
                    && sim.unit_pos(*id).is_some_and(|pos| {
                        let (ux, uy) = tile_of(pos);
                        visible_enemy_tiles
                            .iter()
                            .all(|(ex, ey)| ux.abs_diff(*ex).max(uy.abs_diff(*ey)) > 6)
                    })
            })
            .collect();
        if !strays.is_empty() {
            let kind = self.hunt_target(sim, strays.clone()).unwrap_or_else(|| {
                let (wx, wy) = Self::near_walkable(
                    sim,
                    MAP_SIDE - 1 - tc_anchor.x,
                    MAP_SIDE - 1 - tc_anchor.y,
                );
                CommandKind::AttackMove {
                    units: strays.clone(),
                    target: tile_center(wx, wy),
                }
            });
            cmds.push(PlayerCommand { player: me, kind });
        }

        // A scraped scout stops sightseeing: limping home beats dying
        // parked in the enemy base.
        for (id, (sx, sy)) in &hurt_scouts {
            if sx.abs_diff(tc_anchor.x).max(sy.abs_diff(tc_anchor.y)) <= 10 {
                continue;
            }
            let (hx, hy) = Self::near_walkable(sim, tc_anchor.x + 1, tc_anchor.y + 4);
            cmds.push(PlayerCommand {
                player: me,
                kind: CommandKind::Move {
                    units: vec![*id],
                    target: tile_center(hx, hy),
                },
            });
        }

        // Idle scouts patrol toward the mirrored base and map quadrants so the
        // economy has explored resources to work with.
        for id in &military {
            if intruder.is_some()
                || hurt_scouts.iter().any(|(hid, _)| hid == id)
                || sim.unit_is_idle(*id) != Some(true)
            {
                continue;
            }
            let waypoints = [
                (MAP_SIDE - 1 - tc_anchor.x, MAP_SIDE - 1 - tc_anchor.y),
                (MAP_SIDE / 2, MAP_SIDE / 2),
                (tc_anchor.x, MAP_SIDE - 1 - tc_anchor.y),
                (MAP_SIDE - 1 - tc_anchor.x, tc_anchor.y),
            ];
            let (wx, wy) = waypoints[self.scout_leg % waypoints.len()];
            let (wx, wy) = Self::near_walkable(sim, wx, wy);
            self.scout_leg += 1;
            cmds.push(PlayerCommand {
                player: me,
                kind: CommandKind::Move {
                    units: vec![*id],
                    target: tile_center(wx, wy),
                },
            });
        }

        // Adopt orphaned construction sites: any incomplete own building with
        // no assigned builder gets the first idle-or-gathering villager.
        let mut busy_building: Vec<SlotId> = Vec::new();
        for id in &villagers {
            if let Some(Task::Build { site }) = sim.unit_task(*id) {
                busy_building.push(site);
            }
        }
        let mut adopted: Vec<SlotId> = Vec::new();
        for (bid, _, pl, _, _) in sim.buildings_render() {
            if pl == me
                && sim.building_complete(bid) == Some(false)
                && !busy_building.contains(&bid)
                && let Some(v) = villagers
                    .iter()
                    .find(|v| !matches!(sim.unit_task(**v), Some(Task::Build { .. })))
            {
                {
                    cmds.push(PlayerCommand {
                        player: me,
                        kind: CommandKind::Repair {
                            units: vec![*v],
                            building: bid,
                        },
                    });
                    adopted.push(bid);
                }
            }
        }

        for id in &villagers {
            if sim.unit_is_idle(*id) != Some(true) {
                continue;
            }
            let want_wood = wood_gatherers * 2 < food_gatherers + 1;
            let (first, second) = if want_wood {
                (Tile::Forest, Tile::Berries)
            } else {
                (Tile::Berries, Tile::Forest)
            };
            let found = self
                .nearest_resource(sim, tc_anchor, first)
                .map(|t| (t, first))
                .or_else(|| {
                    self.nearest_resource(sim, tc_anchor, second)
                        .map(|t| (t, second))
                });
            match found {
                Some((tile, kind)) => {
                    cmds.push(PlayerCommand {
                        player: me,
                        kind: CommandKind::Gather {
                            units: vec![*id],
                            tile,
                        },
                    });
                    match kind {
                        Tile::Forest => wood_gatherers += 1,
                        _ => food_gatherers += 1,
                    }
                }
                None => {
                    // Nothing explored yet: walk a spiral of nearby waypoints
                    // until something turns up.
                    let ring = [
                        (14i32, 0i32),
                        (0, 14),
                        (-14, 0),
                        (0, -14),
                        (14, 14),
                        (-14, 14),
                        (-14, -14),
                        (14, -14),
                    ];
                    let (dx, dy) = ring[self.explore_leg % ring.len()];
                    self.explore_leg += 1;
                    let wx = (i32::from(tc_anchor.x) + dx).clamp(1, i32::from(MAP_SIDE) - 2);
                    let wy = (i32::from(tc_anchor.y) + dy).clamp(1, i32::from(MAP_SIDE) - 2);
                    let (wx, wy) = Self::near_walkable(sim, wx as u16, wy as u16);
                    cmds.push(PlayerCommand {
                        player: me,
                        kind: CommandKind::Move {
                            units: vec![*id],
                            target: tile_center(wx, wy),
                        },
                    });
                }
            }
        }

        let ps = sim.player(me);
        let vill_cost = self.data.unit(UnitType::Villager).cost_food;
        let tc_queue = sim.building_queue(tc_id).map_or(0, |q| q.len());
        let researching = sim.building_researching(tc_id) == Some(None);
        if villagers.len() < self.profile.max_villagers
            && tc_queue < 2
            && researching
            && ps.food >= vill_cost + FOOD_RESERVE
        {
            cmds.push(PlayerCommand {
                player: me,
                kind: CommandKind::Train {
                    building: tc_id,
                    unit: UnitType::Villager,
                },
            });
        }

        let house_cost = self.data.building(BuildingType::House).cost_wood;
        let house_pending = sim.buildings_render().any(|(id, b, pl, _, _)| {
            b == BuildingType::House && pl == me && sim.building_complete(id) == Some(false)
        });
        let free_builder = |sim: &Sim, vs: &[SlotId]| -> Option<SlotId> {
            vs.iter()
                .find(|v| !matches!(sim.unit_task(**v), Some(Task::Build { .. })))
                .copied()
        };
        if ps.pop_cap.saturating_sub(ps.pop_used) < 3
            && !house_pending
            && ps.wood >= house_cost
            && let (Some(builder), Some(anchor)) = (
                free_builder(sim, &villagers),
                self.find_placement(sim, tc_anchor, (2, 2)),
            )
        {
            {
                cmds.push(PlayerCommand {
                    player: me,
                    kind: CommandKind::Build {
                        units: vec![builder],
                        building: BuildingType::House,
                        anchor,
                    },
                });
            }
        }

        // No known food left anywhere reachable: plant a farm by the town
        // center. Food income becomes wood-limited instead of finite.
        let farm_cost = self.data.building(BuildingType::Farm).cost_wood;
        let farm_pending = sim.buildings_render().any(|(id, b, pl, _, _)| {
            b == BuildingType::Farm && pl == me && sim.building_complete(id) == Some(false)
        });
        if t >= 3000
            && self
                .nearest_resource(sim, tc_anchor, Tile::Berries)
                .is_none()
            && !farm_pending
            && ps.wood >= farm_cost + house_cost
            && let (Some(builder), Some(anchor)) = (
                free_builder(sim, &villagers),
                self.find_placement(sim, tc_anchor, (2, 2)),
            )
        {
            cmds.push(PlayerCommand {
                player: me,
                kind: CommandKind::Build {
                    units: vec![builder],
                    building: BuildingType::Farm,
                    anchor,
                },
            });
        }

        let barracks = sim
            .buildings_render()
            .find(|(_, b, pl, _, _)| *b == BuildingType::Barracks && *pl == me)
            .map(|(id, _, _, _, _)| id);
        let barracks_cost = self.data.building(BuildingType::Barracks).cost_wood;
        let barracks_count = sim
            .buildings_render()
            .filter(|(_, b, pl, _, _)| *b == BuildingType::Barracks && *pl == me)
            .count();
        let want_barracks =
            barracks.is_none() || (barracks_count < 2 && ps.wood > barracks_cost + 400);
        if want_barracks
            && ps.wood >= barracks_cost + house_cost
            && villagers.len() > 1
            && let (Some(builder), Some(anchor)) = (
                free_builder(sim, &villagers),
                self.find_placement(sim, tc_anchor, (3, 3)),
            )
        {
            {
                cmds.push(PlayerCommand {
                    player: me,
                    kind: CommandKind::Build {
                        units: vec![builder],
                        building: BuildingType::Barracks,
                        anchor,
                    },
                });
            }
        }

        let all_barracks: Vec<SlotId> = sim
            .buildings_render()
            .filter(|(id, b, pl, _, _)| {
                *b == BuildingType::Barracks
                    && *pl == me
                    && sim.building_complete(*id) == Some(true)
            })
            .map(|(id, _, _, _, _)| id)
            .collect();
        for b in all_barracks {
            if sim.building_queue(b).map_or(0, |q| q.len()) >= 2 {
                continue;
            }
            let unit = if ps.age >= 2 && ps.wood >= 200 {
                UnitType::Ram
            } else if ps.age >= 2 && ps.food >= 200 {
                UnitType::Cavalry
            } else if ps.wood > ps.food {
                UnitType::Spearman
            } else {
                UnitType::Militia
            };
            // A mature economy banks food for age II instead of bleeding it
            // into militia: rams are the only way matches actually end. Gate
            // this on the economy alone, NOT on army size — in a contested game
            // the army attrites and never reaches wave_size, and a bot that
            // waits for a full army to bank never ages up, never builds rams,
            // and can never close out. That deadlock is the residual stall.
            let saving_for_age2 =
                self.profile.banks_for_age2 && ps.age == 1 && villagers.len() >= 12;
            let stats = self.data.unit(unit);
            if !(saving_for_age2 && stats.cost_food > 0)
                && ps.food >= stats.cost_food + FOOD_RESERVE
                && ps.wood >= stats.cost_wood
            {
                cmds.push(PlayerCommand {
                    player: me,
                    kind: CommandKind::Train { building: b, unit },
                });
            }
        }

        if ps.age == 1
            && sim.building_researching(tc_id) == Some(None)
            && ps.food >= self.data.rules.age2_cost_food + 150
        {
            cmds.push(PlayerCommand {
                player: me,
                kind: CommandKind::AgeUp { building: tc_id },
            });
        }

        if !defending && t >= self.next_wave && military.len() >= self.profile.wave_size {
            self.next_wave = t + self.profile.wave_period;
            let (wx, wy) =
                Self::near_walkable(sim, MAP_SIDE - 1 - tc_anchor.x, MAP_SIDE - 1 - tc_anchor.y);
            let kind = self
                .hunt_target(sim, military.clone())
                .unwrap_or(CommandKind::AttackMove {
                    units: military.clone(),
                    target: tile_center(wx, wy),
                });
            cmds.push(PlayerCommand { player: me, kind });
        }

        cmds
    }

    // TC destroyed: send everyone at whatever enemy is known — buildings
    // first, then visible units, else sweep the map hunting for them.
    fn rally_everything(&mut self, sim: &Sim) -> Vec<PlayerCommand> {
        let me = self.player;
        let units = sim.live_unit_ids(me);
        if units.is_empty() {
            return Vec::new();
        }
        if let Some(kind) = self.hunt_target(sim, units.clone()) {
            return vec![PlayerCommand { player: me, kind }];
        }
        let corners = [
            (10u16, 10u16),
            (MAP_SIDE - 10, 10),
            (MAP_SIDE - 10, MAP_SIDE - 10),
            (10, MAP_SIDE - 10),
            (MAP_SIDE / 2, MAP_SIDE / 2),
        ];
        let (wx, wy) = corners[self.scout_leg % corners.len()];
        let (wx, wy) = Self::near_walkable(sim, wx, wy);
        self.scout_leg += 1;
        vec![PlayerCommand {
            player: me,
            kind: CommandKind::AttackMove {
                units,
                target: tile_center(wx, wy),
            },
        }]
    }

    fn hunt_target(&self, sim: &Sim, units: Vec<SlotId>) -> Option<CommandKind> {
        let me = self.player;
        if let Some(b) = sim
            .buildings_render()
            .find(|(_, _, pl, a, _)| *pl != me && sim.is_explored(me, a.x, a.y))
            .map(|(id, _, _, _, _)| id)
        {
            return Some(CommandKind::Attack {
                units,
                target: CombatTarget::Building(b),
            });
        }
        for (id, _, pl, pos) in sim.units_render() {
            if pl == me {
                continue;
            }
            let (tx, ty) = sim_core::sim::tile_of(pos);
            if sim.is_visible(me, tx, ty) {
                return Some(CommandKind::Attack {
                    units,
                    target: CombatTarget::Unit(id),
                });
            }
        }
        None
    }

    /// Movement targets must be standable: a blocked goal (a building
    /// anchor, a forest tile) leaves units rim-hugging forever, never idle,
    /// never re-tasked — and never auto-acquiring.
    fn near_walkable(sim: &Sim, tx: u16, ty: u16) -> (u16, u16) {
        for r in 0i32..8 {
            for dy in -r..=r {
                for dx in -r..=r {
                    if dx.abs().max(dy.abs()) != r {
                        continue;
                    }
                    let x = i32::from(tx) + dx;
                    let y = i32::from(ty) + dy;
                    if x < 0 || y < 0 || x >= i32::from(MAP_SIDE) || y >= i32::from(MAP_SIDE) {
                        continue;
                    }
                    if !sim.nav_blocked(x as u16, y as u16) {
                        return (x as u16, y as u16);
                    }
                }
            }
        }
        (tx, ty)
    }

    fn nearest_resource(&self, sim: &Sim, home: TilePos, kind: Tile) -> Option<(u16, u16)> {
        for r in 1i32..96 {
            for dy in -r..=r {
                for dx in -r..=r {
                    if dx.abs().max(dy.abs()) != r {
                        continue;
                    }
                    let x = i32::from(home.x) + dx;
                    let y = i32::from(home.y) + dy;
                    if x < 0 || y < 0 || x >= i32::from(MAP_SIDE) || y >= i32::from(MAP_SIDE) {
                        continue;
                    }
                    let (x, y) = (x as u16, y as u16);
                    let t = sim.terrain().tile(x, y);
                    let matches = t == kind || (kind == Tile::Berries && t == Tile::Grass);
                    if matches && sim.resource_at(x, y) > 0 && sim.is_explored(self.player, x, y) {
                        return Some((x, y));
                    }
                }
            }
        }
        None
    }

    // Walkable farms no longer block the grid, so nav_blocked alone would let
    // the bot pave a new building over its own farm and waste it. Treat every
    // building footprint (farms included) as occupied when siting.
    fn covered_by_building(&self, sim: &Sim, tx: u16, ty: u16) -> bool {
        sim.buildings_render().any(|(_, bt, _, a, _)| {
            let (fw, fh) = self.data.building(bt).footprint;
            tx >= a.x && tx < a.x + fw && ty >= a.y && ty < a.y + fh
        })
    }

    fn find_placement(&self, sim: &Sim, home: TilePos, size: (u16, u16)) -> Option<(u16, u16)> {
        for r in 4i32..18 {
            for dy in -r..=r {
                for dx in -r..=r {
                    if dx.abs().max(dy.abs()) != r {
                        continue;
                    }
                    let x = i32::from(home.x) + dx;
                    let y = i32::from(home.y) + dy;
                    if x < 0
                        || y < 0
                        || x + i32::from(size.0) >= i32::from(MAP_SIDE)
                        || y + i32::from(size.1) >= i32::from(MAP_SIDE)
                    {
                        continue;
                    }
                    let clear = (0..size.1).all(|fy| {
                        (0..size.0).all(|fx| {
                            let tx = x as u16 + fx;
                            let ty = y as u16 + fy;
                            sim.terrain().tile(tx, ty) == Tile::Grass
                                && !sim.nav_blocked(tx, ty)
                                && !self.covered_by_building(sim, tx, ty)
                        })
                    });
                    if clear {
                        return Some((x as u16, y as u16));
                    }
                }
            }
        }
        None
    }
}

#![forbid(unsafe_code)]
#![deny(clippy::float_arithmetic)]

use sim_core::command::{CombatTarget, CommandKind, PlayerCommand};
use sim_core::sim::{Sim, Task, tile_center};
use sim_core::store::SlotId;
use sim_core::terrain::{MAP_SIDE, Tile, TilePos};
use sim_data::{BuildingType, GameData, UnitType};

const DECISION_PERIOD: u32 = 25;
const WAVE_PERIOD: u32 = 1500;
const WAVE_SIZE: usize = 6;
const MAX_VILLAGERS: usize = 16;
const FOOD_RESERVE: u32 = 60;

/// Scripted build-order bot. Reads the sim through its public view and only
/// targets what its player has explored; emits the same commands a human
/// client would.
pub struct Bot {
    player: u8,
    data: GameData,
    next_wave: u32,
    scout_leg: usize,
    explore_leg: usize,
}

impl Bot {
    pub fn new(player: u8) -> Bot {
        Bot {
            player,
            data: GameData::load(),
            next_wave: WAVE_PERIOD,
            scout_leg: 0,
            explore_leg: 0,
        }
    }

    pub fn act(&mut self, sim: &Sim) -> Vec<PlayerCommand> {
        let t = sim.tick_count();
        if t % DECISION_PERIOD != u32::from(self.player) {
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
        let mut military = Vec::new();
        let mut food_gatherers = 0u32;
        let mut wood_gatherers = 0u32;
        for (id, ut, pl, _) in sim.units_render() {
            if pl != me {
                continue;
            }
            if ut == UnitType::Villager {
                villagers.push(id);
                if let Some(Task::Gather { tile }) = sim.unit_task(id) {
                    match sim.terrain().tile(tile.0, tile.1) {
                        Tile::Forest => wood_gatherers += 1,
                        _ => food_gatherers += 1,
                    }
                }
            } else {
                military.push(id);
            }
        }

        // Idle scouts patrol toward the mirrored base and map quadrants so the
        // economy has explored resources to work with.
        for id in &military {
            if sim.unit_is_idle(*id) != Some(true) {
                continue;
            }
            let waypoints = [
                (MAP_SIDE - 1 - tc_anchor.x, MAP_SIDE - 1 - tc_anchor.y),
                (MAP_SIDE / 2, MAP_SIDE / 2),
                (tc_anchor.x, MAP_SIDE - 1 - tc_anchor.y),
                (MAP_SIDE - 1 - tc_anchor.x, tc_anchor.y),
            ];
            let (wx, wy) = waypoints[self.scout_leg % waypoints.len()];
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
                    cmds.push(PlayerCommand {
                        player: me,
                        kind: CommandKind::Move {
                            units: vec![*id],
                            target: tile_center(wx as u16, wy as u16),
                        },
                    });
                }
            }
        }

        let ps = sim.player(me);
        let vill_cost = self.data.unit(UnitType::Villager).cost_food;
        let tc_queue = sim.building_queue(tc_id).map_or(0, |q| q.len());
        let researching = sim.building_researching(tc_id) == Some(None);
        if villagers.len() < MAX_VILLAGERS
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
            let stats = self.data.unit(unit);
            if ps.food >= stats.cost_food + FOOD_RESERVE && ps.wood >= stats.cost_wood {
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

        if t >= self.next_wave && military.len() >= WAVE_SIZE {
            self.next_wave = t + WAVE_PERIOD;
            let kind =
                self.hunt_target(sim, military.clone())
                    .unwrap_or_else(|| CommandKind::Move {
                        units: military.clone(),
                        target: tile_center(MAP_SIDE - 1 - tc_anchor.x, MAP_SIDE - 1 - tc_anchor.y),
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
        self.scout_leg += 1;
        vec![PlayerCommand {
            player: me,
            kind: CommandKind::Move {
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
                    if sim.terrain().tile(x, y) == kind
                        && sim.resource_at(x, y) > 0
                        && sim.is_explored(self.player, x, y)
                    {
                        return Some((x, y));
                    }
                }
            }
        }
        None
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
                            sim.terrain().tile(tx, ty) == Tile::Grass && !sim.nav_blocked(tx, ty)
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

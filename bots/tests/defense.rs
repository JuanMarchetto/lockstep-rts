use bots::Bot;
use sim_core::command::{CommandKind, PlayerCommand};
use sim_core::sim::{Sim, SimConfig, tile_center};
use sim_core::store::SlotId;
use sim_data::{BuildingType, UnitType};

const SEED: u64 = 20260709;

fn tc_anchor(sim: &Sim, player: u8) -> (u16, u16) {
    sim.buildings_render()
        .find(|(_, bt, pl, _, _)| *bt == BuildingType::TownCenter && *pl == player)
        .map(|(_, _, _, a, _)| (a.x, a.y))
        .unwrap()
}

fn scout_of(sim: &Sim, player: u8) -> SlotId {
    sim.units_render()
        .find(|(_, ut, pl, _)| *ut == UnitType::Scout && *pl == player)
        .map(|(id, ..)| id)
        .unwrap()
}

/// A raiding scout sent into the bot's town must provoke a defense that
/// kills it before it guts the economy.
#[test]
fn a_raided_bot_kills_the_raider_and_keeps_its_villagers() {
    let mut sim = Sim::new(SimConfig { seed: SEED });
    let mut bot = Bot::new(0);
    let home = tc_anchor(&sim, 0);
    let raider = scout_of(&sim, 1);
    sim.tick(&[PlayerCommand {
        player: 1,
        kind: CommandKind::Move {
            units: vec![raider],
            target: tile_center(home.0 + 2, home.1 + 5),
        },
    }]);

    let mut struck_back = false;
    for _ in 0..4000 {
        let cmds = bot.act(&sim);
        struck_back |= cmds
            .iter()
            .any(|c| matches!(&c.kind, CommandKind::Attack { .. }));
        sim.tick(&cmds);
        if struck_back && sim.unit_hp(raider).is_none() {
            break;
        }
    }
    assert!(struck_back, "the bot never fought the raider");
    assert!(
        sim.unit_hp(raider).is_none(),
        "an unsupported raider must die to the defense"
    );
    let villagers_left = sim
        .units_render()
        .filter(|(_, ut, pl, _)| *ut == UnitType::Villager && *pl == 0)
        .count();
    assert!(
        villagers_left >= 3,
        "the raid must not gut the economy: {villagers_left} villagers left"
    );
}

/// The easy profile does not fight back: raids succeed against it.
#[test]
fn an_easy_bot_does_not_defend() {
    let mut sim = Sim::new(SimConfig { seed: SEED });
    let mut bot = Bot::with_profile(0, bots::BotProfile::EASY);
    let home = tc_anchor(&sim, 0);
    let raider = scout_of(&sim, 1);
    sim.tick(&[PlayerCommand {
        player: 1,
        kind: CommandKind::Move {
            units: vec![raider],
            target: tile_center(home.0 + 2, home.1 + 5),
        },
    }]);
    for _ in 0..2000 {
        let cmds = bot.act(&sim);
        assert!(
            !cmds
                .iter()
                .any(|c| matches!(&c.kind, CommandKind::Attack { .. })),
            "easy bots let raiders through"
        );
        sim.tick(&cmds);
    }
    assert!(
        sim.unit_hp(raider).is_some(),
        "the raider must survive easy"
    );
}

// The bot shelters workers in its town center under a real assault and releases
// them afterward — a transient garrison, not a permanent turtle.
#[cfg_attr(debug_assertions, ignore = "full bot matches only in release")]
#[test]
fn the_bot_garrisons_workers_under_assault_then_releases_them() {
    let mut sheltered_then_released = false;
    for seed in [20_260_709u64, 3, 8, 42, 314] {
        let mut sim = Sim::new(SimConfig { seed });
        let mut bots = [Bot::new(0), Bot::new(1)];
        let mut peaked = false;
        for _ in 0..34_000 {
            let mut cmds = Vec::new();
            for b in bots.iter_mut() {
                cmds.extend(b.act(&sim));
            }
            sim.tick(&cmds);
            let garrison = sim
                .buildings_render()
                .filter(|(_, bt, _, _, _)| *bt == BuildingType::TownCenter)
                .filter_map(|(id, _, _, _, _)| sim.building_garrison(id))
                .max()
                .unwrap_or(0);
            if garrison > 0 {
                peaked = true;
            } else if peaked {
                // Sheltered at some point, now empty again: released.
                sheltered_then_released = true;
                break;
            }
            if sim.result().is_some() {
                break;
            }
        }
        if sheltered_then_released {
            break;
        }
    }
    assert!(
        sheltered_then_released,
        "the bot never sheltered workers and released them"
    );
}

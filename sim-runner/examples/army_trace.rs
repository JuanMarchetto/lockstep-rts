// Throwaway diagnostic: for one bot match, a time-series of each side's army
// size, how many sit jammed near map centre, and how many have reached the
// enemy base. Distinguishes a terrain chokepoint jam (army parks at centre,
// never arrives) from under-massing (army stays tiny). Run:
//   cargo run -p sim-runner --release --example army_trace -- <seed> [ticks]
use sim_core::sim::{Sim, SimConfig, tile_of};
use sim_core::terrain::MAP_SIDE;
use sim_data::{BuildingType, UnitType};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let seed: u64 = args.first().and_then(|s| s.parse().ok()).unwrap_or(314);
    let ticks: u32 = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(34000);

    let mut sim = Sim::new(SimConfig { seed });
    let mut players = [bots::Bot::new(0), bots::Bot::new(1)];
    // Enemy town-center anchors captured at t=0 (bases per player).
    let base = |sim: &Sim, p: u8| -> (u16, u16) {
        sim.buildings_render()
            .find(|(_, b, pl, _, _)| *pl == p && *b == BuildingType::TownCenter)
            .map(|(_, _, _, a, _)| (a.x, a.y))
            .unwrap_or((0, 0))
    };
    let enemy_base = [base(&sim, 1), base(&sim, 0)];
    let center = i32::from(MAP_SIDE) / 2;
    println!("seed={seed}  enemy_base(for p0,p1)={enemy_base:?}");
    println!(
        "{:>6}  {:>18}  {:>18}",
        "tick", "p0 mil/jam/atEnemy", "p1 mil/jam/atEnemy"
    );
    for t in 0..ticks {
        let mut batch = Vec::new();
        for bot in players.iter_mut() {
            batch.extend(bot.act(&sim));
        }
        sim.tick(&batch);
        if let Some(r) = sim.result() {
            println!("RESULT {r:?} at t={t}");
            return;
        }
        if t % 2500 == 0 {
            println!(
                "{t:>6}  {:>18}  {:>18}",
                stat(&sim, 0, center, enemy_base[0]),
                stat(&sim, 1, center, enemy_base[1])
            );
        }
    }
    println!("STALL at {ticks}");
}

fn stat(sim: &Sim, p: u8, center: i32, enemy: (u16, u16)) -> String {
    let (mut mil, mut jam, mut at_enemy, mut rams) = (0u32, 0u32, 0u32, 0u32);
    for (_, ut, pl, pos) in sim.units_render() {
        if pl != p || ut == UnitType::Villager {
            continue;
        }
        mil += 1;
        if ut == UnitType::Ram {
            rams += 1;
        }
        let (tx, ty) = tile_of(pos);
        if (i32::from(tx) - center).abs() <= 16 && (i32::from(ty) - center).abs() <= 16 {
            jam += 1;
        }
        if tx.abs_diff(enemy.0).max(ty.abs_diff(enemy.1)) <= 16 {
            at_enemy += 1;
        }
    }
    let age = sim.player(p).age;
    format!("a{age} {mil}/{jam}/{at_enemy} R{rams}")
}

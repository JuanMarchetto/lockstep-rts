// Throwaway diagnostic: sweep bot-vs-bot seeds and classify each match's
// outcome, plus WHY stalls happen — peak army size each side ever fielded vs
// final composition (villagers / military / buildings). Distinguishes a
// chokepoint knot (big peak army, small final, high center pile) from an
// economic stalemate (army never grows). Not part of the shipped CLI. Run:
//   cargo run -p sim-runner --release --example stall_sweep -- 34000 [seeds...]
use sim_core::sim::{MatchResult, Sim, SimConfig, tile_of};
use sim_core::terrain::MAP_SIDE;
use sim_data::UnitType;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let ticks: u32 = args.first().and_then(|s| s.parse().ok()).unwrap_or(34000);
    let seeds: Vec<u64> = if args.len() > 1 {
        args[1..].iter().filter_map(|s| s.parse().ok()).collect()
    } else {
        vec![
            20260709, 1, 2, 3, 7, 42, 100, 777, 2026, 12345, 55555, 99, 8, 13, 314,
        ]
    };

    let center = i32::from(MAP_SIDE) / 2;
    let mut stalls = 0u32;
    println!("ticks={ticks}  seeds={}", seeds.len());
    println!(
        "{:>9} {:>13}  {:>11}  {:>11}  {:>9}  {:>9}",
        "seed", "outcome", "peakMil[0,1]", "endMil[0,1]", "bld[0,1]", "pile"
    );
    for seed in &seeds {
        let mut sim = Sim::new(SimConfig { seed: *seed });
        let mut players = [bots::Bot::new(0), bots::Bot::new(1)];
        let mut decided: i64 = -1;
        let mut result = None;
        let mut peak = [0u32; 2];
        let mut peak_pile = 0u32;
        for t in 0..ticks {
            let mut batch = Vec::new();
            for bot in players.iter_mut() {
                batch.extend(bot.act(&sim));
            }
            sim.tick(&batch);
            let (m0, m1) = military_counts(&sim);
            peak[0] = peak[0].max(m0);
            peak[1] = peak[1].max(m1);
            peak_pile = peak_pile.max(central_pile(&sim, center, 16));
            if decided < 0
                && let Some(r) = sim.result()
            {
                decided = i64::from(t);
                result = Some(r);
                break;
            }
        }
        let (m0, m1) = military_counts(&sim);
        let b0 = sim.live_building_ids(0).len();
        let b1 = sim.live_building_ids(1).len();
        let outcome = match result {
            Some(MatchResult::Winner(p)) => format!("WIN({p})@{decided}"),
            Some(MatchResult::Draw) => format!("DRAW@{decided}"),
            None => {
                stalls += 1;
                "STALL".to_string()
            }
        };
        println!(
            "{seed:>9} {outcome:>13}  {:>11}  {:>11}  {:>9}  {:>9}",
            format!("[{},{}]", peak[0], peak[1]),
            format!("[{m0},{m1}]"),
            format!("[{b0},{b1}]"),
            peak_pile
        );
    }
    println!("stalls: {stalls}/{}", seeds.len());
}

fn military_counts(sim: &Sim) -> (u32, u32) {
    let mut c = [0u32; 2];
    for (_, ut, pl, _) in sim.units_render() {
        if ut != UnitType::Villager {
            c[usize::from(pl)] += 1;
        }
    }
    (c[0], c[1])
}

fn central_pile(sim: &Sim, center: i32, radius: i32) -> u32 {
    let mut n = 0u32;
    for (_, ut, _, pos) in sim.units_render() {
        if ut == UnitType::Villager {
            continue;
        }
        let (tx, ty) = tile_of(pos);
        if (i32::from(tx) - center).abs() <= radius && (i32::from(ty) - center).abs() <= radius {
            n += 1;
        }
    }
    n
}

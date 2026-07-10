use bots::Bot;
use sim_core::sim::{Sim, SimConfig};
use sim_data::UnitType;

/// Diagnostic time series for bot tuning. Run on demand:
/// cargo test -p bots --release --test probe -- --ignored --nocapture
#[ignore = "diagnostic probe, run manually"]
#[test]
fn probe_match_state() {
    let mut sim = Sim::new(SimConfig { seed: 20_260_709 });
    let mut bots = [Bot::new(0), Bot::new(1)];
    for t in 0..60_000u32 {
        let mut batch = Vec::new();
        for b in bots.iter_mut() {
            batch.extend(b.act(&sim));
        }
        sim.tick(&batch);
        if t % 5000 == 0 {
            let count = |p: u8, ut: UnitType| {
                sim.units_render()
                    .filter(|(_, u, pl, _)| *u == ut && *pl == p)
                    .count()
            };
            let mil = |p: u8| {
                sim.units_render()
                    .filter(|(_, u, pl, _)| *u != UnitType::Villager && *pl == p)
                    .count()
            };
            let buildings = |p: u8| sim.live_building_ids(p).len();
            println!(
                "t={t} res={:?} | p0 age{} f{} w{} v{} m{} b{} rams{} | p1 age{} f{} w{} v{} m{} b{} rams{}",
                sim.result(),
                sim.player(0).age,
                sim.player(0).food,
                sim.player(0).wood,
                count(0, UnitType::Villager),
                mil(0),
                buildings(0),
                count(0, UnitType::Ram),
                sim.player(1).age,
                sim.player(1).food,
                sim.player(1).wood,
                count(1, UnitType::Villager),
                mil(1),
                buildings(1),
                count(1, UnitType::Ram),
            );
        }
        if t == 50_000 {
            for (id, ut, pl, pos) in sim.units_render() {
                println!(
                    "  u p{pl} {ut:?} @{:?} task={:?} idle={:?} hp={:?}",
                    sim_core::sim::tile_of(pos),
                    sim.unit_task(id),
                    sim.unit_is_idle(id),
                    sim.unit_hp(id),
                );
            }
        }
        if sim.result().is_some() {
            println!("RESULT at t={t}: {:?}", sim.result());
            return;
        }
    }
}

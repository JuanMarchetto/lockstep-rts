use bots::Bot;
use sim_core::sim::{MatchResult, Sim, SimConfig};

fn run_match(seed: u64, max_ticks: u32) -> (Sim, u32) {
    let mut sim = Sim::new(SimConfig { seed });
    let mut bots = [Bot::new(0), Bot::new(1)];
    for t in 0..max_ticks {
        let mut cmds = Vec::new();
        for bot in bots.iter_mut() {
            cmds.extend(bot.act(&sim));
        }
        sim.tick(&cmds);
        if sim.result().is_some() {
            return (sim, t);
        }
    }
    (sim, max_ticks)
}

#[cfg_attr(debug_assertions, ignore = "full bot match only in release")]
#[test]
fn bots_build_an_economy_and_finish_the_match() {
    let (sim, ticks) = run_match(20_260_709, 60_000);
    for p in 0..2u8 {
        let ps = sim.player(p);
        assert!(
            ps.pop_used > 4 || sim.result() == Some(MatchResult::Winner(1 - p)),
            "player {p} never grew population"
        );
    }
    assert!(
        sim.result().is_some(),
        "bots must finish a match within {ticks} ticks"
    );
}

#[cfg_attr(debug_assertions, ignore = "full bot match only in release")]
#[test]
fn bot_matches_are_deterministic() {
    let (a, ta) = run_match(777, 15_000);
    let (b, tb) = run_match(777, 15_000);
    assert_eq!(ta, tb);
    assert_eq!(
        a.state_hash(),
        b.state_hash(),
        "bot play must be reproducible"
    );
}

//! Regression for the dominant E5 debt: bot-vs-bot matches used to stall at the
//! tick cap because armies plateaued at `wave_size` and attrited without ever
//! massing enough to raze a base (measured ~80% stall across a seed sweep).
//! These seeds resolved for NEITHER side before the army-massing fix.
use bots::Bot;
use sim_core::sim::{Sim, SimConfig};

/// Run a bot-vs-bot match, returning the decision tick or `None` if it stalled.
fn resolves_within(seed: u64, max_ticks: u32) -> Option<u32> {
    let mut sim = Sim::new(SimConfig { seed });
    let mut bots = [Bot::new(0), Bot::new(1)];
    for t in 0..max_ticks {
        let mut cmds = Vec::new();
        for bot in bots.iter_mut() {
            cmds.extend(bot.act(&sim));
        }
        sim.tick(&cmds);
        if sim.result().is_some() {
            return Some(t);
        }
    }
    None
}

/// Seeds that ran to the tick cap with no winner before the E5 fixes: a frozen
/// food economy (farm logistics wedged, both sides pinned at food=65) combined
/// with the age-up deadlock that kept the bot from ever building the rams a
/// closeout needs. Each now resolves comfortably.
const FORMERLY_STALLING: [u64; 3] = [3, 8, 100];

#[cfg_attr(debug_assertions, ignore = "full bot matches only in release")]
#[test]
fn formerly_stalling_seeds_now_resolve() {
    const BUDGET: u32 = 45_000;
    let stalled: Vec<u64> = FORMERLY_STALLING
        .into_iter()
        .filter(|&seed| resolves_within(seed, BUDGET).is_none())
        .collect();
    assert!(
        stalled.is_empty(),
        "these seeds still stall at {BUDGET} ticks: {stalled:?}"
    );
}

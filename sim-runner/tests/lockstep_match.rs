use std::collections::BTreeMap;

use bots::Bot;
use lockstep::{Event, PairTransport, Session, SessionConfig, TurnConfig};
use sim_core::command::PlayerCommand;
use sim_core::replay::{decode_batch, encode_batch};
use sim_core::sim::{SIM_VERSION, Sim, SimConfig, data_hash};

const SEED: u64 = 20260709;
const TPT: u32 = 2;
const DELAY: u32 = 2;
const HASH_PERIOD: u32 = 20;

struct Peer {
    session: Session<PairTransport>,
    sim: Sim,
    bot: Bot,
    consulted_turn: Option<u32>,
    hashes: Vec<u64>,
    events: Vec<Event>,
    nonempty_inputs: usize,
}

impl Peer {
    fn new(player: u8, transport: PairTransport) -> Peer {
        let cfg = SessionConfig {
            local_player: player,
            n_players: 2,
            turn: TurnConfig {
                ticks_per_turn: TPT,
                input_delay: DELAY,
                hash_period: HASH_PERIOD,
            },
            app_version: SIM_VERSION,
            content_hash: data_hash(),
        };
        Peer {
            session: Session::new(cfg, transport),
            sim: Sim::new(SimConfig { seed: SEED }),
            bot: Bot::new(player),
            consulted_turn: None,
            hashes: Vec::new(),
            events: Vec::new(),
            nonempty_inputs: 0,
        }
    }

    /// One scheduling opportunity: pump the wire, consult the bot once per
    /// pending turn, step it if complete, run the sim through the turn.
    fn poll(&mut self) {
        self.session.pump();
        if self.session.seed().is_some() {
            let pending = self.session.next_turn();
            if self.consulted_turn != Some(pending) {
                self.consulted_turn = Some(pending);
                let cmds = self.bot.act(&self.sim);
                if !cmds.is_empty() {
                    assert!(self.session.submit_local(&encode_batch(&cmds)));
                }
            }
        }
        if let Some(step) = self.session.try_step() {
            let mut batch: Vec<PlayerCommand> = Vec::new();
            for (_, payload) in &step.inputs {
                // Empty payload means "no commands this turn" — the session
                // sends it unprompted to keep the pipeline moving.
                if payload.is_empty() {
                    continue;
                }
                self.nonempty_inputs += 1;
                batch.extend(decode_batch(payload).expect("peer sent undecodable commands"));
            }
            for k in 0..TPT {
                self.sim.tick(if k == 0 { batch.as_slice() } else { &[] });
                let t = step.first_tick + k;
                self.hashes.push(self.sim.state_hash());
                if t.is_multiple_of(HASH_PERIOD) {
                    self.session.report_hash(t, self.sim.state_hash());
                }
            }
        }
        self.events.extend(self.session.drain_events());
    }
}

/// The same turn-structured schedule run on a single sim: bots consulted at
/// each turn boundary, commands applied `DELAY` turns later.
fn reference_hashes(n_turns: u32) -> (Vec<u64>, Sim) {
    let mut sim = Sim::new(SimConfig { seed: SEED });
    let mut bots = [Bot::new(0), Bot::new(1)];
    let mut scheduled: BTreeMap<u32, Vec<PlayerCommand>> = BTreeMap::new();
    let mut hashes = Vec::new();
    for turn in 0..n_turns {
        for bot in bots.iter_mut() {
            let cmds = bot.act(&sim);
            scheduled.entry(turn + DELAY).or_default().extend(cmds);
        }
        let batch = scheduled.remove(&turn).unwrap_or_default();
        for k in 0..TPT {
            sim.tick(if k == 0 { batch.as_slice() } else { &[] });
            hashes.push(sim.state_hash());
        }
    }
    (hashes, sim)
}

fn run_lockstep_match(n_turns: u32) {
    let (ta, tb) = PairTransport::pair();
    let mut a = Peer::new(0, ta);
    let mut b = Peer::new(1, tb);
    a.session.start_local(SEED);

    // Deterministic jitter: peers advance unevenly, so turns are stepped at
    // skewed wall-clock orders while staying in lockstep.
    let n_ticks = (n_turns * TPT) as usize;
    let mut lcg: u64 = 0x9E37_79B9_7F4A_7C15;
    while a.hashes.len() < n_ticks || b.hashes.len() < n_ticks {
        lcg = lcg
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        match (lcg >> 33) % 4 {
            0 => a.poll(),
            1 => b.poll(),
            2 => {
                a.poll();
                a.poll();
            }
            _ => {
                b.poll();
                a.poll();
                b.poll();
            }
        }
    }

    let (ref_hashes, ref_sim) = reference_hashes(n_turns);
    assert_eq!(
        a.hashes[..n_ticks],
        b.hashes[..n_ticks],
        "peers diverged from each other"
    );
    assert_eq!(
        a.hashes[..n_ticks],
        ref_hashes[..n_ticks],
        "lockstep pipeline diverged from the direct schedule"
    );
    assert_eq!(a.sim.result(), ref_sim.result());
    let floor = (n_turns / 100) as usize;
    assert!(
        a.nonempty_inputs > floor,
        "real command payloads must flow, saw {} (floor {floor})",
        a.nonempty_inputs
    );
    for peer_events in [&a.events, &b.events] {
        assert!(
            peer_events.iter().all(|e| !matches!(
                e,
                Event::Desync { .. }
                    | Event::ProtocolViolation { .. }
                    | Event::VersionMismatch { .. }
                    | Event::ConfigMismatch { .. }
            )),
            "clean sessions must raise no fault events: {peer_events:?}"
        );
    }
}

#[test]
fn short_lockstep_match_matches_the_direct_schedule() {
    run_lockstep_match(1000);
}

// Gate G3: the full bot-vs-bot match through two lockstep sessions over a
// jittered transport reproduces the single-sim hash stream tick for tick.
#[cfg_attr(debug_assertions, ignore = "full match only in release")]
#[test]
fn g3_full_match_through_lockstep_is_hash_identical() {
    run_lockstep_match(14_000);
}

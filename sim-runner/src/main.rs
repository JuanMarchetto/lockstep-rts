use std::fs;
use std::process::ExitCode;

use sim_core::command::{CommandKind, PlayerCommand};
use sim_core::replay::{MAX_TICKS, Replay, ReplayHeader};
use sim_core::rng::Pcg32;
use sim_core::sim::{SIM_VERSION, Sim, SimConfig, data_hash, tile_center};
use sim_core::terrain::MAP_SIDE;

const USAGE: &str = "usage:
  sim-runner record --seed <u64> --ticks <n> [--bots] --out <file>
  sim-runner run <replay> --hashes-out <file>
  sim-runner verify <replay> <hashes>";

const COMMAND_PERIOD: u32 = 43;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match dispatch(&args) {
        Ok(msg) => {
            println!("{msg}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

fn dispatch(args: &[String]) -> Result<String, String> {
    match args.first().map(String::as_str) {
        Some("record") => cmd_record(&args[1..]),
        Some("run") => cmd_run(&args[1..]),
        Some("verify") => cmd_verify(&args[1..]),
        _ => Err(USAGE.to_string()),
    }
}

fn flag<'a>(args: &'a [String], name: &str) -> Result<&'a str, String> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .map(String::as_str)
        .ok_or_else(|| format!("missing {name}\n{USAGE}"))
}

fn parse<T: std::str::FromStr>(s: &str, what: &str) -> Result<T, String> {
    s.parse().map_err(|_| format!("invalid {what}: {s}"))
}

fn cmd_record(args: &[String]) -> Result<String, String> {
    let seed: u64 = parse(flag(args, "--seed")?, "--seed")?;
    let n_ticks: u32 = parse(flag(args, "--ticks")?, "--ticks")?;
    if n_ticks > MAX_TICKS {
        return Err(format!("--ticks {n_ticks} exceeds MAX_TICKS {MAX_TICKS}"));
    }
    let out = flag(args, "--out")?;
    let replay = if args.iter().any(|a| a == "--bots") {
        bot_replay(seed, n_ticks)
    } else {
        scripted_replay(seed, n_ticks)
    };
    fs::write(out, replay.encode()).map_err(|e| format!("write {out}: {e}"))?;
    Ok(format!(
        "recorded {n_ticks} ticks, {} commands -> {out}",
        replay.records.len()
    ))
}

// Records by simulating: alternating players order their whole army to a
// waypoint from PCG sequence 1 (the sim owns sequence 0), so unit ids in the
// log always match the sim the replay will rebuild.
fn scripted_replay(seed: u64, n_ticks: u32) -> Replay {
    let mut rng = Pcg32::new(seed, 1);
    let mut sim = Sim::new(SimConfig { seed });
    let mut records = Vec::new();
    for t in 0..n_ticks {
        let mut batch = Vec::new();
        if t % COMMAND_PERIOD == 5 {
            let player = ((t / COMMAND_PERIOD) % 2) as u8;
            let units = sim.live_unit_ids(player);
            let target = tile_center(
                rng.next_bounded(u32::from(MAP_SIDE)) as u16,
                rng.next_bounded(u32::from(MAP_SIDE)) as u16,
            );
            let cmd = PlayerCommand {
                player,
                kind: CommandKind::Move { units, target },
            };
            records.push((t, cmd.clone()));
            batch.push(cmd);
        }
        sim.tick(&batch);
    }
    Replay {
        header: ReplayHeader {
            sim_version: SIM_VERSION,
            data_hash: data_hash(),
            seed,
            n_ticks,
        },
        records,
    }
}

// The E1 flagship golden: a full bot-vs-bot match, commands logged as they
// are issued so the replay reproduces the exact game.
fn bot_replay(seed: u64, n_ticks: u32) -> Replay {
    let mut sim = Sim::new(SimConfig { seed });
    let mut players = [bots::Bot::new(0), bots::Bot::new(1)];
    let mut records = Vec::new();
    for t in 0..n_ticks {
        let mut batch = Vec::new();
        for bot in players.iter_mut() {
            batch.extend(bot.act(&sim));
        }
        for cmd in &batch {
            records.push((t, cmd.clone()));
        }
        sim.tick(&batch);
    }
    Replay {
        header: ReplayHeader {
            sim_version: SIM_VERSION,
            data_hash: data_hash(),
            seed,
            n_ticks,
        },
        records,
    }
}

fn load_replay(path: &str) -> Result<Replay, String> {
    let bytes = fs::read(path).map_err(|e| format!("read {path}: {e}"))?;
    Replay::decode(&bytes).map_err(|e| format!("decode {path}: {e:?}"))
}

fn cmd_run(args: &[String]) -> Result<String, String> {
    let replay_path = args.first().ok_or(USAGE)?;
    let out = flag(args, "--hashes-out")?;
    let replay = load_replay(replay_path)?;
    let mut hashes = Vec::with_capacity(replay.header.n_ticks as usize * 8);
    replay.run(|_, h| hashes.extend_from_slice(&h.to_le_bytes()));
    fs::write(out, &hashes).map_err(|e| format!("write {out}: {e}"))?;
    Ok(format!("{} tick hashes -> {out}", replay.header.n_ticks))
}

fn cmd_verify(args: &[String]) -> Result<String, String> {
    let [replay_path, hashes_path] = args else {
        return Err(USAGE.to_string());
    };
    let replay = load_replay(replay_path)?;
    let expected = fs::read(hashes_path).map_err(|e| format!("read {hashes_path}: {e}"))?;
    if expected.len() as u64 != u64::from(replay.header.n_ticks) * 8 {
        return Err(format!(
            "sidecar length {} != {} ticks * 8",
            expected.len(),
            replay.header.n_ticks
        ));
    }
    let mut first_desync: Option<(u32, u64, u64)> = None;
    replay.run(|t, h| {
        if first_desync.is_some() {
            return;
        }
        let off = t as usize * 8;
        let want = u64::from_le_bytes(expected[off..off + 8].try_into().unwrap());
        if h != want {
            first_desync = Some((t, h, want));
        }
    });
    match first_desync {
        Some((t, got, want)) => Err(format!("desync at tick {t}: got {got:#x} want {want:#x}")),
        None => Ok(format!(
            "verified {} ticks, hash-identical",
            replay.header.n_ticks
        )),
    }
}

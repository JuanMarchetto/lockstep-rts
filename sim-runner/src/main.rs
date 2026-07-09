use std::fs;
use std::process::ExitCode;

use sim_core::command::{CommandKind, EntityId, PlayerCommand};
use sim_core::fx::{Fx, Vec2Fx};
use sim_core::replay::{Replay, ReplayHeader};
use sim_core::rng::Pcg32;
use sim_core::sim::{SIM_VERSION, TICK_RATE};

const USAGE: &str = "usage:
  sim-runner record --seed <u64> --ticks <n> --units <n> --out <file>
  sim-runner run <replay> --hashes-out <file>
  sim-runner verify <replay> <hashes>";

const MAP_SIDE: u16 = 64;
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
    if n_ticks > sim_core::replay::MAX_TICKS {
        return Err(format!(
            "--ticks {n_ticks} exceeds MAX_TICKS {}",
            sim_core::replay::MAX_TICKS
        ));
    }
    let n_units: u16 = parse(flag(args, "--units")?, "--units")?;
    let out = flag(args, "--out")?;
    let replay = scripted_replay(seed, n_ticks, n_units);
    fs::write(out, replay.encode()).map_err(|e| format!("write {out}: {e}"))?;
    Ok(format!(
        "recorded {n_ticks} ticks, {} commands -> {out}",
        replay.records.len()
    ))
}

// Waypoint stream lives on PCG sequence 1; the sim owns sequence 0. Same
// seed therefore yields one deterministic scripted match end to end.
fn scripted_replay(seed: u64, n_ticks: u32, n_units: u16) -> Replay {
    let mut rng = Pcg32::new(seed, 1);
    let all_units: Vec<EntityId> = (0..u32::from(n_units)).map(EntityId).collect();
    let mut records = Vec::new();
    let mut t = 5;
    while t < n_ticks {
        let target = Vec2Fx::new(
            Fx::from_bits(rng.next_bounded(u32::from(MAP_SIDE) << 16) as i32),
            Fx::from_bits(rng.next_bounded(u32::from(MAP_SIDE) << 16) as i32),
        );
        records.push((
            t,
            PlayerCommand {
                player: 0,
                kind: CommandKind::MoveTo {
                    units: all_units.clone(),
                    target,
                },
            },
        ));
        t += COMMAND_PERIOD;
    }
    Replay {
        header: ReplayHeader {
            sim_version: SIM_VERSION,
            seed,
            map_w: MAP_SIDE,
            map_h: MAP_SIDE,
            n_units,
            n_players: 1,
            tick_rate: TICK_RATE as u8,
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

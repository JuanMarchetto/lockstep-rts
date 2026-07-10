use std::time::{Duration, Instant};

use lockstep::{Session, SessionConfig, TurnConfig, TurnInputs};
use net::{RelaySocket, WsTransport};

fn cfg(local: u8) -> SessionConfig {
    SessionConfig {
        local_player: local,
        n_players: 2,
        turn: TurnConfig::default(),
        app_version: 1,
        content_hash: 42,
    }
}

fn pump_until<S: RelaySocket>(
    t: &mut WsTransport<S>,
    deadline: Instant,
    ready: impl Fn(&WsTransport<S>) -> bool,
) {
    while !ready(t) {
        assert!(Instant::now() < deadline, "timed out waiting on the relay");
        t.update();
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Kills the relay even when an assertion unwinds out of the test.
struct Relay(std::process::Child);

impl Drop for Relay {
    fn drop(&mut self) {
        self.0.kill().ok();
        self.0.wait().ok();
    }
}

#[test]
fn two_sessions_over_the_live_relay_stay_in_lockstep() {
    let addr = "127.0.0.1:39345";
    let _server = Relay(
        std::process::Command::new(env!("CARGO_BIN_EXE_relay"))
            .arg(addr)
            .spawn()
            .expect("spawn relay"),
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    std::thread::sleep(Duration::from_millis(300));

    let url = format!("ws://{addr}/live-test");
    let mut ta = net::connect(&url);
    let mut tb = net::connect(&url);
    pump_until(&mut ta, deadline, |t| {
        t.local_player().is_some() && t.is_paired()
    });
    pump_until(&mut tb, deadline, |t| {
        t.local_player().is_some() && t.is_paired()
    });
    let (pa, pb) = (ta.local_player().unwrap(), tb.local_player().unwrap());
    assert_eq!((pa, pb), (0, 1), "seats follow join order");

    let mut host = Session::new(cfg(0), ta);
    let mut guest = Session::new(cfg(1), tb);
    host.start_local(7);

    let mut host_turns: Vec<TurnInputs> = Vec::new();
    let mut guest_turns: Vec<TurnInputs> = Vec::new();
    let mut round = 0u8;
    while (host_turns.len() < 12 || guest_turns.len() < 12) && Instant::now() < deadline {
        round = round.wrapping_add(1);
        host.submit_local(&[0, round]);
        guest.submit_local(&[1, round]);
        host.pump();
        guest.pump();
        if let Some(t) = host.try_step() {
            host_turns.push(t);
        }
        if let Some(t) = guest.try_step() {
            guest_turns.push(t);
        }
        std::thread::sleep(Duration::from_millis(5));
    }

    let n = host_turns.len().min(guest_turns.len());
    assert!(n >= 12, "sessions barely stepped: {n}");
    assert_eq!(host_turns[..n], guest_turns[..n]);
    assert!(
        host_turns
            .iter()
            .any(|t| t.inputs.iter().any(|(_, b)| !b.is_empty())),
        "real payloads must cross the wire"
    );
}

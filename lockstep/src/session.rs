use crate::PlayerId;
use crate::turn::{InsertError, TurnConfig, TurnScheduler};
use crate::wire::{MAX_PAYLOAD, MAX_TURN, Msg};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

pub const PROTOCOL: u16 = 1;
/// Unmatched hash reports retained per side before dropping oldest.
const HASH_WINDOW: usize = 64;

pub trait Transport {
    fn send(&mut self, msg: &[u8]);
    fn poll(&mut self) -> Option<Vec<u8>>;
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct SessionConfig {
    pub local_player: PlayerId,
    pub n_players: u8,
    pub turn: TurnConfig,
    /// Compared against the remote `Start`; a mismatch refuses the session.
    pub app_version: u16,
    pub content_hash: u64,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Event {
    Started {
        seed: u64,
    },
    /// Edge-triggered: once per blocking (turn, player).
    Stalled {
        turn: u32,
        waiting_on: PlayerId,
    },
    Desync {
        tick: u32,
        ours: u64,
        theirs: u64,
    },
    VersionMismatch {
        ours: (u16, u64),
        theirs: (u16, u64),
    },
    ConfigMismatch {
        field: &'static str,
        ours: u32,
        theirs: u32,
    },
    ProtocolViolation {
        reason: &'static str,
    },
    PeerLeft {
        player: PlayerId,
    },
}

/// One executable turn: apply `inputs` (sorted by player) at `first_tick`,
/// then tick `ticks_per_turn - 1` more times with empty input.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct TurnInputs {
    pub turn: u32,
    pub first_tick: u32,
    pub inputs: Vec<(PlayerId, Vec<u8>)>,
}

pub struct Session<T: Transport> {
    cfg: SessionConfig,
    transport: T,
    scheduler: TurnScheduler,
    pending_local: Vec<u8>,
    seed: Option<u64>,
    is_host: bool,
    events: Vec<Event>,
    ours: VecDeque<(u32, u64)>,
    theirs: VecDeque<(u32, u64)>,
    desynced: bool,
    last_stall: Option<(u32, PlayerId)>,
    left: bool,
}

impl<T: Transport> Session<T> {
    pub fn new(cfg: SessionConfig, transport: T) -> Session<T> {
        // Configuration is programmer input, not wire input: a bad value is a
        // bug, and every one of these silently deadlocks or panics later.
        assert!(cfg.n_players >= 2, "n_players must be at least 2");
        assert!(
            cfg.local_player < cfg.n_players,
            "local_player must be below n_players"
        );
        assert!(
            cfg.turn.input_delay >= 1,
            "input_delay must be at least 1, or turn 0 waits on itself"
        );
        assert!(
            cfg.turn.input_delay < crate::turn::MAX_AHEAD,
            "input_delay must be below MAX_AHEAD"
        );
        assert!(
            cfg.turn.ticks_per_turn >= 1,
            "ticks_per_turn must be at least 1"
        );
        assert!(cfg.turn.hash_period >= 1, "hash_period must be at least 1");
        Session {
            scheduler: TurnScheduler::new(cfg.n_players, cfg.turn.input_delay),
            cfg,
            transport,
            pending_local: Vec::new(),
            seed: None,
            is_host: false,
            events: Vec::new(),
            ours: VecDeque::new(),
            theirs: VecDeque::new(),
            desynced: false,
            last_stall: None,
            left: false,
        }
    }

    /// Hosts the session: fixes the seed and announces it to the peer.
    /// Only player 0 hosts.
    pub fn start_local(&mut self, seed: u64) {
        if self.cfg.local_player != 0 {
            self.events.push(Event::ProtocolViolation {
                reason: "start_local on a guest",
            });
            return;
        }
        if self.seed.is_some() {
            self.events.push(Event::ProtocolViolation {
                reason: "session already started",
            });
            return;
        }
        self.is_host = true;
        self.seed = Some(seed);
        self.events.push(Event::Started { seed });
        let msg = Msg::Start {
            protocol: PROTOCOL,
            player: self.cfg.local_player,
            seed,
            app_version: self.cfg.app_version,
            content_hash: self.cfg.content_hash,
            n_players: self.cfg.n_players,
            ticks_per_turn: self.cfg.turn.ticks_per_turn,
            input_delay: self.cfg.turn.input_delay,
            hash_period: self.cfg.turn.hash_period,
        };
        self.transport.send(&msg.encode());
    }

    /// The agreed seed, once started.
    pub fn seed(&self) -> Option<u64> {
        self.seed
    }

    /// The next turn this session will step.
    pub fn next_turn(&self) -> u32 {
        self.scheduler.next_turn()
    }

    pub fn config(&self) -> SessionConfig {
        self.cfg
    }

    /// Queues local command bytes for the next stepped turn. Returns false
    /// (dropping the bytes) if the turn payload would exceed MAX_PAYLOAD.
    pub fn submit_local(&mut self, bytes: &[u8]) -> bool {
        if self.pending_local.len() + bytes.len() > MAX_PAYLOAD {
            return false;
        }
        self.pending_local.extend_from_slice(bytes);
        true
    }

    /// Drains the transport into the turn table and event queue.
    pub fn pump(&mut self) {
        while let Some(frame) = self.transport.poll() {
            match Msg::decode(&frame) {
                Ok(msg) => self.handle(msg),
                Err(_) => self.events.push(Event::ProtocolViolation {
                    reason: "undecodable frame",
                }),
            }
        }
    }

    fn handle(&mut self, msg: Msg) {
        // Before Start only Start and Bye are meaningful: on an ordered
        // transport an honest host's Start precedes everything else it sends,
        // and a peer may abandon the lobby at any moment.
        if self.seed.is_none() && !matches!(msg, Msg::Start { .. } | Msg::Bye { .. }) {
            self.events.push(Event::ProtocolViolation {
                reason: "frame before Start",
            });
            return;
        }
        match msg {
            Msg::Input {
                player,
                turn,
                payload,
            } => {
                if player == self.cfg.local_player {
                    self.events.push(Event::ProtocolViolation {
                        reason: "peer spoke for the local player",
                    });
                    return;
                }
                match self.scheduler.insert(player, turn, payload) {
                    Ok(()) => {}
                    // Reliable transports can still redeliver after a step;
                    // late frames for finished turns are not hostile.
                    Err(InsertError::Stale) => {}
                    Err(InsertError::Conflict) => self.events.push(Event::ProtocolViolation {
                        reason: "conflicting duplicate input",
                    }),
                    Err(InsertError::TooFarAhead) => self.events.push(Event::ProtocolViolation {
                        reason: "input beyond scheduling horizon",
                    }),
                    Err(InsertError::UnknownPlayer) => self.events.push(Event::ProtocolViolation {
                        reason: "input for unknown player",
                    }),
                }
            }
            Msg::HashReport { player, tick, hash } => {
                if player == self.cfg.local_player || player >= self.cfg.n_players {
                    self.events.push(Event::ProtocolViolation {
                        reason: "hash report from an invalid player",
                    });
                    return;
                }
                if !tick.is_multiple_of(self.cfg.turn.hash_period) {
                    self.events.push(Event::ProtocolViolation {
                        reason: "hash report off the period grid",
                    });
                    return;
                }
                push_bounded(&mut self.theirs, (tick, hash));
                self.cross_check();
            }
            Msg::Start {
                protocol,
                player,
                seed,
                app_version,
                content_hash,
                n_players,
                ticks_per_turn,
                input_delay,
                hash_period,
            } => {
                if protocol != PROTOCOL {
                    self.events.push(Event::ProtocolViolation {
                        reason: "unknown protocol revision",
                    });
                    return;
                }
                if player != 0 {
                    self.events.push(Event::ProtocolViolation {
                        reason: "Start from a non-host player",
                    });
                    return;
                }
                if self.is_host {
                    self.events.push(Event::ProtocolViolation {
                        reason: "both peers claimed host",
                    });
                    return;
                }
                if let Some(s) = self.seed {
                    if s != seed {
                        self.events.push(Event::ProtocolViolation {
                            reason: "conflicting Start",
                        });
                    }
                    return;
                }
                if (app_version, content_hash) != (self.cfg.app_version, self.cfg.content_hash) {
                    self.events.push(Event::VersionMismatch {
                        ours: (self.cfg.app_version, self.cfg.content_hash),
                        theirs: (app_version, content_hash),
                    });
                    self.say_goodbye();
                    return;
                }
                let theirs = [
                    (
                        "n_players",
                        u32::from(n_players),
                        u32::from(self.cfg.n_players),
                    ),
                    (
                        "ticks_per_turn",
                        ticks_per_turn,
                        self.cfg.turn.ticks_per_turn,
                    ),
                    ("input_delay", input_delay, self.cfg.turn.input_delay),
                    ("hash_period", hash_period, self.cfg.turn.hash_period),
                ];
                for (field, remote, local) in theirs {
                    if remote != local {
                        self.events.push(Event::ConfigMismatch {
                            field,
                            ours: local,
                            theirs: remote,
                        });
                        self.say_goodbye();
                        return;
                    }
                }
                self.seed = Some(seed);
                self.events.push(Event::Started { seed });
            }
            Msg::Bye { player } => {
                if player >= self.cfg.n_players {
                    self.events.push(Event::ProtocolViolation {
                        reason: "goodbye from an invalid player",
                    });
                    return;
                }
                self.events.push(Event::PeerLeft { player });
            }
        }
    }

    /// A refusing peer says goodbye so the other side sees PeerLeft instead
    /// of stalling undiagnosed.
    fn say_goodbye(&mut self) {
        self.transport.send(
            &Msg::Bye {
                player: self.cfg.local_player,
            }
            .encode(),
        );
    }

    /// Steps one turn if its inputs are complete. Stepping turn T sends the
    /// accumulated local input for turn T + input_delay — even when empty,
    /// so the remote never starves.
    pub fn try_step(&mut self) -> Option<TurnInputs> {
        self.seed?;
        // Session lifetime bound: halt symmetrically once the companion
        // input would pass MAX_TURN (years of play at any real turn rate).
        if self
            .scheduler
            .next_turn()
            .checked_add(self.cfg.turn.input_delay)
            .is_none_or(|s| s > MAX_TURN)
        {
            return None;
        }
        let Some((turn, inputs)) = self.scheduler.try_take() else {
            let t = self.scheduler.next_turn();
            if let Some(p) = self.scheduler.waiting_on()
                && self.last_stall != Some((t, p))
            {
                self.last_stall = Some((t, p));
                self.events.push(Event::Stalled {
                    turn: t,
                    waiting_on: p,
                });
            }
            return None;
        };
        self.last_stall = None;
        let scheduled = turn + self.cfg.turn.input_delay;
        let payload = std::mem::take(&mut self.pending_local);
        self.scheduler
            .insert(self.cfg.local_player, scheduled, payload.clone())
            .expect("own future turn must be schedulable");
        self.transport.send(
            &Msg::Input {
                player: self.cfg.local_player,
                turn: scheduled,
                payload,
            }
            .encode(),
        );
        Some(TurnInputs {
            turn,
            first_tick: turn * self.cfg.turn.ticks_per_turn,
            inputs,
        })
    }

    /// Feeds the local state hash for a tick; cross-checks the remote's.
    pub fn report_hash(&mut self, tick: u32, hash: u64) {
        push_bounded(&mut self.ours, (tick, hash));
        self.transport.send(
            &Msg::HashReport {
                player: self.cfg.local_player,
                tick,
                hash,
            }
            .encode(),
        );
        self.cross_check();
    }

    /// The first hash-tick both sides reported with different values raises
    /// Desync exactly once; the session keeps stepping and the consumer
    /// decides whether to halt.
    fn cross_check(&mut self) {
        while let (Some(&(ot, oh)), Some(&(tt, th))) = (self.ours.front(), self.theirs.front()) {
            if ot == tt {
                self.ours.pop_front();
                self.theirs.pop_front();
                if oh != th && !self.desynced {
                    self.desynced = true;
                    self.events.push(Event::Desync {
                        tick: ot,
                        ours: oh,
                        theirs: th,
                    });
                }
            } else if ot < tt {
                self.ours.pop_front();
            } else {
                self.theirs.pop_front();
            }
        }
    }

    /// Announces departure so the peer sees `PeerLeft` instead of stalling
    /// until its socket dies. Idempotent; the session keeps working.
    pub fn leave(&mut self) {
        if self.left {
            return;
        }
        self.left = true;
        self.say_goodbye();
    }

    pub fn drain_events(&mut self) -> Vec<Event> {
        std::mem::take(&mut self.events)
    }
}

fn push_bounded(q: &mut VecDeque<(u32, u64)>, entry: (u32, u64)) {
    if q.len() == HASH_WINDOW {
        q.pop_front();
    }
    q.push_back(entry);
}

/// In-memory transport pair. Messages sit in the destination queue until
/// polled, so tests control interleaving by choosing when to pump.
pub struct PairTransport {
    outbox: Rc<RefCell<VecDeque<Vec<u8>>>>,
    inbox: Rc<RefCell<VecDeque<Vec<u8>>>>,
}

impl PairTransport {
    pub fn pair() -> (PairTransport, PairTransport) {
        let a = Rc::new(RefCell::new(VecDeque::new()));
        let b = Rc::new(RefCell::new(VecDeque::new()));
        (
            PairTransport {
                outbox: b.clone(),
                inbox: a.clone(),
            },
            PairTransport {
                outbox: a,
                inbox: b,
            },
        )
    }
}

impl Transport for PairTransport {
    fn send(&mut self, msg: &[u8]) {
        self.outbox.borrow_mut().push_back(msg.to_vec());
    }

    fn poll(&mut self) -> Option<Vec<u8>> {
        self.inbox.borrow_mut().pop_front()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(local: PlayerId) -> SessionConfig {
        SessionConfig {
            local_player: local,
            n_players: 2,
            turn: TurnConfig::default(),
            app_version: 7,
            content_hash: 0xABCD,
        }
    }

    fn pair() -> (Session<PairTransport>, Session<PairTransport>) {
        let (ta, tb) = PairTransport::pair();
        (Session::new(cfg(0), ta), Session::new(cfg(1), tb))
    }

    fn started_pair() -> (Session<PairTransport>, Session<PairTransport>) {
        let (mut host, mut guest) = pair();
        host.start_local(99);
        guest.pump();
        (host, guest)
    }

    #[test]
    fn handshake_starts_both_sides() {
        let (mut host, mut guest) = pair();
        assert_eq!(guest.try_step(), None, "no stepping before start");
        host.start_local(20260709);
        assert_eq!(host.seed(), Some(20260709));
        assert!(
            host.drain_events()
                .contains(&Event::Started { seed: 20260709 })
        );
        guest.pump();
        assert_eq!(guest.seed(), Some(20260709));
        assert!(
            guest
                .drain_events()
                .contains(&Event::Started { seed: 20260709 })
        );
        assert!(host.try_step().is_some(), "pre-filled turn 0 steps at once");
        assert!(guest.try_step().is_some());
    }

    #[test]
    fn version_mismatch_refuses_the_session() {
        let (ta, tb) = PairTransport::pair();
        let mut host = Session::new(cfg(0), ta);
        let mut guest_cfg = cfg(1);
        guest_cfg.content_hash = 0x9999;
        let mut guest = Session::new(guest_cfg, tb);
        host.start_local(5);
        guest.pump();
        let events = guest.drain_events();
        assert!(
            events
                .iter()
                .any(|e| matches!(e, Event::VersionMismatch { .. })),
            "got {events:?}"
        );
        assert_eq!(guest.seed(), None);
        assert_eq!(guest.try_step(), None);
    }

    #[test]
    fn sessions_exchange_inputs_and_step_identical_turns() {
        let (mut host, mut guest) = started_pair();
        let mut host_turns = Vec::new();
        let mut guest_turns = Vec::new();
        for round in 0u8..12 {
            host.submit_local(&[10, round]);
            guest.submit_local(&[20, round]);
            host.pump();
            guest.pump();
            if let Some(t) = host.try_step() {
                host_turns.push(t);
            }
            if let Some(t) = guest.try_step() {
                guest_turns.push(t);
            }
        }
        assert!(host_turns.len() >= 8, "only stepped {}", host_turns.len());
        let n = host_turns.len().min(guest_turns.len());
        assert_eq!(host_turns[..n], guest_turns[..n]);
        let with_payload = host_turns
            .iter()
            .filter(|t| t.inputs.iter().any(|(_, b)| !b.is_empty()))
            .count();
        assert!(with_payload >= 6, "real payloads must flow: {with_payload}");
        for t in &host_turns {
            assert_eq!(t.first_tick, t.turn * TurnConfig::default().ticks_per_turn);
        }
    }

    #[test]
    fn empty_turns_keep_both_sides_stepping() {
        let (mut host, mut guest) = started_pair();
        let mut host_steps = 0;
        let mut guest_steps = 0;
        for _ in 0..20 {
            host.pump();
            guest.pump();
            if host.try_step().is_some() {
                host_steps += 1;
            }
            if guest.try_step().is_some() {
                guest_steps += 1;
            }
        }
        assert!(
            host_steps >= 18 && guest_steps >= 18,
            "empty inputs must flow: host {host_steps}, guest {guest_steps}"
        );
        assert!(
            host.drain_events()
                .iter()
                .all(|e| !matches!(e, Event::ProtocolViolation { .. })),
            "silence must not be a violation"
        );
    }

    #[test]
    fn submit_over_payload_cap_is_rejected() {
        let (mut host, _guest) = started_pair();
        assert!(host.submit_local(&vec![0; MAX_PAYLOAD]));
        assert!(!host.submit_local(&[1]), "cap crossed, must reject");
    }

    #[test]
    fn desync_event_fires_once_on_hash_divergence() {
        let (mut host, mut guest) = started_pair();
        host.report_hash(20, 111);
        guest.report_hash(20, 111);
        host.pump();
        guest.pump();
        assert!(
            host.drain_events()
                .iter()
                .all(|e| !matches!(e, Event::Desync { .. }))
        );
        host.report_hash(40, 222);
        guest.report_hash(40, 999);
        host.pump();
        guest.pump();
        host.report_hash(60, 5);
        guest.report_hash(60, 6);
        host.pump();
        guest.pump();
        let desyncs: Vec<Event> = host
            .drain_events()
            .into_iter()
            .filter(|e| matches!(e, Event::Desync { .. }))
            .collect();
        assert_eq!(
            desyncs,
            vec![Event::Desync {
                tick: 40,
                ours: 222,
                theirs: 999
            }]
        );
        assert!(
            guest
                .drain_events()
                .iter()
                .any(|e| matches!(e, Event::Desync { tick: 40, .. }))
        );
    }

    #[test]
    fn stall_is_reported_once_per_blocking_turn() {
        let (mut host, mut guest) = started_pair();
        let delay = TurnConfig::default().input_delay;
        for _ in 0..delay {
            assert!(host.try_step().is_some(), "pre-filled window");
        }
        assert_eq!(host.try_step(), None, "guest input never pumped");
        assert_eq!(host.try_step(), None);
        let stalls: Vec<Event> = host
            .drain_events()
            .into_iter()
            .filter(|e| matches!(e, Event::Stalled { .. }))
            .collect();
        assert_eq!(
            stalls,
            vec![Event::Stalled {
                turn: delay,
                waiting_on: 1
            }]
        );
        guest.pump();
        for _ in 0..delay {
            guest.try_step();
        }
        host.pump();
        assert!(host.try_step().is_some(), "resumes when input arrives");
    }

    #[test]
    fn spoofed_input_and_garbage_are_violations_not_panics() {
        let (mut host, mut guest) = started_pair();
        // A frame claiming to be the host's own player id.
        let spoof = Msg::Input {
            player: 0,
            turn: 9,
            payload: vec![1],
        };
        guest.transport.send(&spoof.encode());
        guest.transport.send(&[255, 1, 2]);
        host.pump();
        let events = host.drain_events();
        assert!(
            events
                .iter()
                .filter(|e| matches!(e, Event::ProtocolViolation { .. }))
                .count()
                >= 2,
            "got {events:?}"
        );
    }

    #[test]
    fn bye_surfaces_peer_left() {
        let (mut host, mut guest) = started_pair();
        guest.transport.send(&Msg::Bye { player: 1 }.encode());
        host.pump();
        assert!(host.drain_events().contains(&Event::PeerLeft { player: 1 }));
    }

    #[test]
    fn only_player_zero_may_host() {
        let (_, tb) = PairTransport::pair();
        let mut guest = Session::new(cfg(1), tb);
        guest.start_local(5);
        assert_eq!(guest.seed(), None, "a guest must not self-start");
        assert!(
            guest
                .drain_events()
                .iter()
                .any(|e| matches!(e, Event::ProtocolViolation { .. }))
        );

        let (_, tb) = PairTransport::pair();
        let mut guest = Session::new(cfg(1), tb);
        let from_wrong_player = Msg::Start {
            protocol: PROTOCOL,
            player: 1,
            seed: 5,
            app_version: 7,
            content_hash: 0xABCD,
            n_players: 2,
            ticks_per_turn: 2,
            input_delay: 2,
            hash_period: 20,
        };
        guest
            .transport
            .inbox
            .borrow_mut()
            .push_back(from_wrong_player.encode());
        guest.pump();
        assert_eq!(guest.seed(), None, "Start must come from player 0");
        assert!(
            guest
                .drain_events()
                .iter()
                .any(|e| matches!(e, Event::ProtocolViolation { .. }))
        );
    }

    #[test]
    fn config_mismatch_refuses_and_says_goodbye() {
        let (ta, tb) = PairTransport::pair();
        let mut host = Session::new(cfg(0), ta);
        let mut guest_cfg = cfg(1);
        guest_cfg.turn.input_delay = 3;
        let mut guest = Session::new(guest_cfg, tb);
        host.start_local(5);
        guest.pump();
        let events = guest.drain_events();
        assert!(
            events.iter().any(|e| matches!(
                e,
                Event::ConfigMismatch {
                    field: "input_delay",
                    ours: 3,
                    theirs: 2
                }
            )),
            "got {events:?}"
        );
        assert_eq!(guest.seed(), None);
        host.pump();
        assert!(
            host.drain_events()
                .iter()
                .any(|e| matches!(e, Event::PeerLeft { .. })),
            "a refusing guest must say goodbye so the host can diagnose"
        );
    }

    #[test]
    fn version_mismatch_also_says_goodbye() {
        let (ta, tb) = PairTransport::pair();
        let mut host = Session::new(cfg(0), ta);
        let mut guest_cfg = cfg(1);
        guest_cfg.content_hash = 0x9999;
        let mut guest = Session::new(guest_cfg, tb);
        host.start_local(5);
        guest.pump();
        host.pump();
        assert!(
            host.drain_events()
                .iter()
                .any(|e| matches!(e, Event::PeerLeft { .. }))
        );
    }

    #[test]
    fn frames_before_start_are_violations() {
        let (ta, tb) = PairTransport::pair();
        let mut host = Session::new(cfg(0), ta);
        let mut guest = Session::new(cfg(1), tb);
        host.transport.send(
            &Msg::Input {
                player: 0,
                turn: 5,
                payload: vec![1],
            }
            .encode(),
        );
        host.transport.send(
            &Msg::HashReport {
                player: 0,
                tick: 20,
                hash: 9,
            }
            .encode(),
        );
        guest.pump();
        let violations = guest
            .drain_events()
            .into_iter()
            .filter(|e| matches!(e, Event::ProtocolViolation { .. }))
            .count();
        assert_eq!(violations, 2, "idle sessions accept only Start");
    }

    #[test]
    fn out_of_range_player_ids_are_violations() {
        let (mut host, mut guest) = started_pair();
        guest.transport.send(
            &Msg::HashReport {
                player: 7,
                tick: 20,
                hash: 9,
            }
            .encode(),
        );
        guest.transport.send(&Msg::Bye { player: 7 }.encode());
        host.pump();
        let events = host.drain_events();
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, Event::ProtocolViolation { .. }))
                .count(),
            2,
            "got {events:?}"
        );
        assert!(!events.iter().any(|e| matches!(e, Event::PeerLeft { .. })));
    }

    #[test]
    #[should_panic(expected = "input_delay must be at least 1")]
    fn zero_input_delay_would_self_deadlock() {
        let (ta, _) = PairTransport::pair();
        let mut c = cfg(0);
        c.turn.input_delay = 0;
        Session::new(c, ta);
    }

    #[test]
    #[should_panic(expected = "input_delay must be below MAX_AHEAD")]
    fn input_delay_past_the_horizon_is_rejected() {
        let (ta, _) = PairTransport::pair();
        let mut c = cfg(0);
        c.turn.input_delay = crate::turn::MAX_AHEAD;
        Session::new(c, ta);
    }

    #[test]
    #[should_panic(expected = "local_player must be below n_players")]
    fn local_player_outside_the_roster_is_rejected() {
        let (ta, _) = PairTransport::pair();
        let mut c = cfg(0);
        c.local_player = 2;
        Session::new(c, ta);
    }

    #[test]
    fn leave_tells_the_peer_and_is_idempotent() {
        let (mut host, mut guest) = started_pair();
        host.leave();
        host.leave();
        guest.pump();
        let events = guest.drain_events();
        assert_eq!(
            events
                .iter()
                .filter(|e| **e == Event::PeerLeft { player: 0 })
                .count(),
            1,
            "one goodbye, got {events:?}"
        );
    }

    #[test]
    fn misaligned_hash_ticks_are_violations() {
        let (mut host, mut guest) = started_pair();
        guest.transport.send(
            &Msg::HashReport {
                player: 1,
                tick: 21,
                hash: 9,
            }
            .encode(),
        );
        host.pump();
        assert!(
            host.drain_events()
                .iter()
                .any(|e| matches!(e, Event::ProtocolViolation { .. })),
            "tick 21 is not a hash_period (20) boundary"
        );
    }
}

#[cfg(test)]
mod prop_tests {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        /// Under any interleaving of pump/step/submit on both sides, the two
        /// sessions release identical turn streams (one may trail the other).
        #[test]
        fn arbitrary_interleavings_release_identical_turn_streams(
            ops in proptest::collection::vec((0u8..6, proptest::num::u8::ANY), 1..200),
        ) {
            let (ta, tb) = PairTransport::pair();
            let mk = |p: PlayerId| SessionConfig {
                local_player: p,
                n_players: 2,
                turn: TurnConfig::default(),
                app_version: 1,
                content_hash: 2,
            };
            let mut a = Session::new(mk(0), ta);
            let mut b = Session::new(mk(1), tb);
            a.start_local(7);
            let mut turns_a = Vec::new();
            let mut turns_b = Vec::new();
            for (op, byte) in ops {
                match op {
                    0 => { a.submit_local(&[0, byte]); }
                    1 => { b.submit_local(&[1, byte]); }
                    2 => a.pump(),
                    3 => b.pump(),
                    4 => { if let Some(t) = a.try_step() { turns_a.push(t); } }
                    _ => { if let Some(t) = b.try_step() { turns_b.push(t); } }
                }
            }
            // Drain toward a common frontier. Sessions never stop stepping
            // (empty inputs flow by design), so the bound is a fixed count.
            for _ in 0..100 {
                a.pump();
                b.pump();
                if let Some(t) = a.try_step() { turns_a.push(t); }
                if let Some(t) = b.try_step() { turns_b.push(t); }
            }
            let n = turns_a.len().min(turns_b.len());
            prop_assert!(n > 0);
            prop_assert_eq!(&turns_a[..n], &turns_b[..n]);
            for w in [&turns_a, &turns_b] {
                for (i, t) in w.iter().enumerate() {
                    prop_assert_eq!(t.turn, i as u32);
                }
            }
        }
    }
}

use crate::PlayerId;
use std::collections::BTreeMap;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct TurnConfig {
    pub ticks_per_turn: u32,
    /// Turns between submitting an input and executing it. Turns below this
    /// index are pre-filled empty so a fresh session steps immediately.
    pub input_delay: u32,
    /// Ticks between state-hash reports.
    pub hash_period: u32,
}

impl Default for TurnConfig {
    fn default() -> TurnConfig {
        TurnConfig {
            ticks_per_turn: 2,
            input_delay: 2,
            hash_period: 20,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum InsertError {
    /// The turn already stepped or lies in the pre-filled window.
    Stale,
    /// A different payload was already stored for this (player, turn).
    Conflict,
    /// The turn is beyond the scheduling horizon (memory bound).
    TooFarAhead,
    /// The player id is outside 0..n_players.
    UnknownPlayer,
}

/// How far beyond the next pending turn a peer may schedule inputs. Bounds
/// table memory against a runaway or hostile sender.
pub const MAX_AHEAD: u32 = 256;

/// A released turn: its number and one payload per player, sorted by id.
pub type TurnBatch = (u32, Vec<(PlayerId, Vec<u8>)>);

/// Pure turn table: tracks which (turn, player) inputs have arrived and
/// releases turns in order once complete. Transport-free.
pub struct TurnScheduler {
    n_players: u8,
    input_delay: u32,
    next_turn: u32,
    inputs: BTreeMap<(u32, PlayerId), Vec<u8>>,
}

impl TurnScheduler {
    pub fn new(n_players: u8, input_delay: u32) -> TurnScheduler {
        TurnScheduler {
            n_players,
            input_delay,
            next_turn: 0,
            inputs: BTreeMap::new(),
        }
    }

    /// Stores a player's input for a turn. Identical duplicates are accepted
    /// and ignored; everything else that cannot be stored is a typed error.
    pub fn insert(
        &mut self,
        player: PlayerId,
        turn: u32,
        bytes: Vec<u8>,
    ) -> Result<(), InsertError> {
        if player >= self.n_players {
            return Err(InsertError::UnknownPlayer);
        }
        if turn < self.next_turn.max(self.input_delay) {
            return Err(InsertError::Stale);
        }
        if turn - self.next_turn >= MAX_AHEAD {
            return Err(InsertError::TooFarAhead);
        }
        match self.inputs.get(&(turn, player)) {
            Some(existing) if *existing == bytes => Ok(()),
            Some(_) => Err(InsertError::Conflict),
            None => {
                self.inputs.insert((turn, player), bytes);
                Ok(())
            }
        }
    }

    /// The next turn to step.
    pub fn next_turn(&self) -> u32 {
        self.next_turn
    }

    fn missing(&self, turn: u32) -> Option<PlayerId> {
        if turn < self.input_delay {
            return None;
        }
        (0..self.n_players).find(|p| !self.inputs.contains_key(&(turn, *p)))
    }

    /// Releases the next turn if every player's input is present (turns in
    /// the pre-filled window release with empty inputs). Entries are sorted
    /// by player id, one per player.
    pub fn try_take(&mut self) -> Option<TurnBatch> {
        let turn = self.next_turn;
        if self.missing(turn).is_some() {
            return None;
        }
        let inputs = (0..self.n_players)
            .map(|p| (p, self.inputs.remove(&(turn, p)).unwrap_or_default()))
            .collect();
        self.next_turn += 1;
        Some((turn, inputs))
    }

    /// Lowest player id whose input blocks the next turn, if any.
    pub fn waiting_on(&self) -> Option<PlayerId> {
        self.missing(self.next_turn)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turns_in_the_prefilled_window_step_immediately_with_empty_inputs() {
        let mut s = TurnScheduler::new(2, 2);
        assert_eq!(s.try_take(), Some((0, vec![(0, vec![]), (1, vec![])])));
        assert_eq!(s.try_take(), Some((1, vec![(0, vec![]), (1, vec![])])));
        assert_eq!(s.try_take(), None, "turn 2 needs real inputs");
    }

    #[test]
    fn a_turn_steps_only_when_every_player_submitted() {
        let mut s = TurnScheduler::new(2, 0);
        assert_eq!(s.try_take(), None);
        s.insert(1, 0, vec![9]).unwrap();
        assert_eq!(s.try_take(), None, "player 0 still missing");
        s.insert(0, 0, vec![7]).unwrap();
        assert_eq!(s.try_take(), Some((0, vec![(0, vec![7]), (1, vec![9])])));
        assert_eq!(s.next_turn(), 1);
    }

    #[test]
    fn duplicate_identical_input_is_ignored_conflicting_is_an_error() {
        let mut s = TurnScheduler::new(2, 0);
        s.insert(0, 3, vec![1, 2]).unwrap();
        assert_eq!(s.insert(0, 3, vec![1, 2]), Ok(()));
        assert_eq!(s.insert(0, 3, vec![1, 3]), Err(InsertError::Conflict));
    }

    #[test]
    fn stale_and_out_of_range_inserts_are_rejected() {
        let mut s = TurnScheduler::new(2, 2);
        assert_eq!(
            s.insert(0, 1, vec![]).unwrap_err(),
            InsertError::Stale,
            "pre-filled window is reserved"
        );
        s.try_take();
        s.try_take();
        s.insert(0, 2, vec![4]).unwrap();
        s.insert(1, 2, vec![5]).unwrap();
        s.try_take().unwrap();
        assert_eq!(
            s.insert(0, 2, vec![4]),
            Err(InsertError::Stale),
            "turn already stepped"
        );
        assert_eq!(
            s.insert(0, 3 + MAX_AHEAD, vec![]),
            Err(InsertError::TooFarAhead)
        );
        assert_eq!(s.insert(2, 3, vec![]), Err(InsertError::UnknownPlayer));
    }

    #[test]
    fn waiting_on_names_the_lowest_missing_player() {
        let mut s = TurnScheduler::new(3, 0);
        assert_eq!(s.waiting_on(), Some(0));
        s.insert(0, 0, vec![]).unwrap();
        assert_eq!(s.waiting_on(), Some(1));
        s.insert(2, 0, vec![]).unwrap();
        assert_eq!(s.waiting_on(), Some(1));
        s.insert(1, 0, vec![]).unwrap();
        assert_eq!(s.waiting_on(), None);
    }

    #[test]
    fn released_inputs_are_dropped_from_the_table() {
        let mut s = TurnScheduler::new(1, 0);
        s.insert(0, 0, vec![1; 64]).unwrap();
        s.try_take().unwrap();
        assert!(s.inputs.is_empty(), "stepped turns must not leak memory");
    }
}

#[cfg(test)]
mod prop_tests {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        /// Any insertion order over a window of turns releases consecutive
        /// turns carrying exactly the submitted payloads.
        #[test]
        fn arbitrary_insert_order_releases_turns_in_order(
            order in proptest::collection::vec((0u32..8, 0u8..3), 0..64),
        ) {
            let n_players = 3u8;
            let mut s = TurnScheduler::new(n_players, 0);
            let mut expected: BTreeMap<(u32, PlayerId), Vec<u8>> = BTreeMap::new();
            let mut released = Vec::new();
            for (turn, player) in order {
                let payload = vec![turn as u8, player];
                if expected.contains_key(&(turn, player)) || turn < s.next_turn() {
                    continue;
                }
                s.insert(player, turn, payload.clone()).unwrap();
                expected.insert((turn, player), payload);
                while let Some((t, inputs)) = s.try_take() {
                    released.push((t, inputs));
                }
            }
            let mut prev = None;
            for (t, inputs) in &released {
                if let Some(p) = prev {
                    prop_assert_eq!(*t, p + 1, "turns must release consecutively");
                }
                prev = Some(*t);
                prop_assert_eq!(inputs.len(), usize::from(n_players));
                for (player, payload) in inputs {
                    let want = expected.get(&(*t, *player)).cloned().unwrap_or_default();
                    prop_assert_eq!(payload, &want);
                }
            }
        }
    }
}

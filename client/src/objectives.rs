//! Sequential first-match objectives (vs-bot only). Pure: progress in, goal out.
// Task 2.2 wires this module into rendering; until then the bin crate sees
// every pub item here as unreachable, so clippy's dead_code lint must be
// suppressed at the module level (not just on individual items).
#![allow(dead_code)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Goal {
    SelectUnits,
    Gather,
    BuildHouse,
    TrainVillager,
    ReachAge2,
    DestroyEnemyTc,
}

pub const GOALS: [Goal; 6] = [
    Goal::SelectUnits,
    Goal::Gather,
    Goal::BuildHouse,
    Goal::TrainVillager,
    Goal::ReachAge2,
    Goal::DestroyEnemyTc,
];

#[derive(Clone, Copy, Default)]
pub struct Progress {
    pub selected_any: bool,
    pub food: u32,
    pub wood: u32,
    pub houses_complete: u32,
    pub villagers: u32,
    pub age: u8,
    pub won: bool,
}

pub struct Tutorial {
    idx: usize,
    pub dismissed: bool,
    start: Progress,
}

impl Tutorial {
    pub fn new(start: Progress) -> Tutorial {
        Tutorial {
            idx: 0,
            dismissed: false,
            start,
        }
    }
    pub fn current(&self) -> Option<Goal> {
        if self.dismissed {
            None
        } else {
            GOALS.get(self.idx).copied()
        }
    }
    pub fn advance(&mut self, p: &Progress) {
        while let Some(g) = GOALS.get(self.idx).copied() {
            let done = match g {
                Goal::SelectUnits => p.selected_any,
                Goal::Gather => p.food > self.start.food || p.wood > self.start.wood,
                Goal::BuildHouse => p.houses_complete >= 1,
                Goal::TrainVillager => p.villagers > self.start.villagers,
                Goal::ReachAge2 => p.age >= 2,
                Goal::DestroyEnemyTc => p.won,
            };
            if !done {
                break;
            }
            self.idx += 1;
        }
    }
}

pub fn label(g: Goal) -> &'static str {
    match g {
        Goal::SelectUnits => "Select your villagers (drag or click)",
        Goal::Gather => "Right-click berries or trees to gather",
        Goal::BuildHouse => "Build houses to raise your pop cap",
        Goal::TrainVillager => "Train villagers at the Town Center",
        Goal::ReachAge2 => "Advance to Age 2",
        Goal::DestroyEnemyTc => "Destroy the enemy Town Center to win",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn start() -> Progress {
        Progress {
            food: 200,
            wood: 150,
            villagers: 3,
            age: 1,
            ..Default::default()
        }
    }
    #[test]
    fn goals_advance_in_order_and_completed_goals_never_reopen() {
        let mut t = Tutorial::new(start());
        assert_eq!(t.current(), Some(Goal::SelectUnits));
        t.advance(&Progress {
            selected_any: true,
            ..start()
        });
        assert_eq!(t.current(), Some(Goal::Gather));
        t.advance(&start()); // selection cleared later: stays on Gather
        assert_eq!(t.current(), Some(Goal::Gather));
        t.advance(&Progress {
            wood: 151,
            ..start()
        }); // wood OR food over start counts
        assert_eq!(t.current(), Some(Goal::BuildHouse));
        t.advance(&Progress {
            houses_complete: 1,
            ..start()
        });
        assert_eq!(t.current(), Some(Goal::TrainVillager));
        t.advance(&Progress {
            villagers: 4,
            ..start()
        });
        assert_eq!(t.current(), Some(Goal::ReachAge2));
        t.advance(&Progress { age: 2, ..start() });
        assert_eq!(t.current(), Some(Goal::DestroyEnemyTc));
        t.advance(&Progress {
            won: true,
            ..start()
        });
        assert_eq!(t.current(), None);
    }
    #[test]
    fn multiple_goals_can_complete_in_one_advance_and_dismiss_hides() {
        let mut t = Tutorial::new(start());
        t.advance(&Progress {
            selected_any: true,
            food: 260,
            houses_complete: 1,
            ..start()
        });
        assert_eq!(t.current(), Some(Goal::TrainVillager));
        t.dismissed = true;
        assert_eq!(t.current(), None);
    }
}

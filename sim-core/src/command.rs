use crate::fx::Vec2Fx;
use crate::store::SlotId;

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum CommandKind {
    Move {
        units: Vec<SlotId>,
        target: Vec2Fx,
    },
    Stop {
        units: Vec<SlotId>,
    },
    Gather {
        units: Vec<SlotId>,
        tile: (u16, u16),
    },
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct PlayerCommand {
    pub player: u8,
    pub kind: CommandKind,
}

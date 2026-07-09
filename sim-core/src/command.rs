use crate::fx::Vec2Fx;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct EntityId(pub u32);

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum CommandKind {
    MoveTo {
        units: Vec<EntityId>,
        target: Vec2Fx,
    },
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct PlayerCommand {
    pub player: u8,
    pub kind: CommandKind,
}

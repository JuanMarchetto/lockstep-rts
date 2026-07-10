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
    Train {
        building: SlotId,
        unit: sim_data::UnitType,
    },
    CancelQueue {
        building: SlotId,
        slot: u8,
    },
    SetRally {
        building: SlotId,
        target: Vec2Fx,
    },
    Build {
        units: Vec<SlotId>,
        building: sim_data::BuildingType,
        anchor: (u16, u16),
    },
    Attack {
        units: Vec<SlotId>,
        target: CombatTarget,
    },
    AgeUp {
        building: SlotId,
    },
    Repair {
        units: Vec<SlotId>,
        building: SlotId,
    },
    AttackMove {
        units: Vec<SlotId>,
        target: Vec2Fx,
    },
    Garrison {
        units: Vec<SlotId>,
        building: SlotId,
    },
    Ungarrison {
        building: SlotId,
    },
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CombatTarget {
    Unit(SlotId),
    Building(SlotId),
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct PlayerCommand {
    pub player: u8,
    pub kind: CommandKind,
}

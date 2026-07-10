#![forbid(unsafe_code)]
#![deny(clippy::float_arithmetic)]

use std::collections::BTreeMap;

use serde::Deserialize;

pub const UNITS_RON: &str = include_str!("../data/units.ron");
pub const BUILDINGS_RON: &str = include_str!("../data/buildings.ron");
pub const GAME_RON: &str = include_str!("../data/game.ron");

pub const N_UNIT_TYPES: usize = 7;
pub const N_BUILDING_TYPES: usize = 8;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Deserialize)]
pub enum UnitType {
    Villager,
    Scout,
    Militia,
    Archer,
    Spearman,
    Cavalry,
    Ram,
}

pub const UNIT_TYPES: [UnitType; N_UNIT_TYPES] = [
    UnitType::Villager,
    UnitType::Scout,
    UnitType::Militia,
    UnitType::Archer,
    UnitType::Spearman,
    UnitType::Cavalry,
    UnitType::Ram,
];

impl UnitType {
    pub fn as_u8(self) -> u8 {
        UNIT_TYPES.iter().position(|t| *t == self).unwrap() as u8
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Deserialize)]
pub enum BuildingType {
    TownCenter,
    House,
    Barracks,
    ArcheryRange,
    Tower,
    Mill,
    Farm,
    Wall,
}

pub const BUILDING_TYPES: [BuildingType; N_BUILDING_TYPES] = [
    BuildingType::TownCenter,
    BuildingType::House,
    BuildingType::Barracks,
    BuildingType::ArcheryRange,
    BuildingType::Tower,
    BuildingType::Mill,
    BuildingType::Farm,
    BuildingType::Wall,
];

impl BuildingType {
    pub fn as_u8(self) -> u8 {
        BUILDING_TYPES.iter().position(|t| *t == self).unwrap() as u8
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Deserialize)]
pub enum ArmorClass {
    Civilian,
    Infantry,
    Archer,
    Cavalry,
    Siege,
    Building,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Deserialize)]
pub enum AttackKind {
    Melee,
    Pierce,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Deserialize)]
pub enum ResourceKind {
    Food,
    Wood,
}

#[derive(Clone, PartialEq, Eq, Debug, Deserialize)]
pub struct UnitData {
    pub cost_food: u32,
    pub cost_wood: u32,
    pub train_time: u32,
    pub hp: u32,
    pub attack: u32,
    pub attack_kind: AttackKind,
    pub attack_range_raw: i32,
    pub attack_cooldown: u32,
    pub armor_melee: u32,
    pub armor_pierce: u32,
    pub armor_class: ArmorClass,
    pub bonuses: Vec<(ArmorClass, u32)>,
    pub speed_raw: i32,
    pub los: u16,
    pub pop: u32,
    pub age: u8,
    pub trained_at: BuildingType,
    pub age2_hp_bonus: u32,
    pub age2_attack_bonus: u32,
}

#[derive(Clone, PartialEq, Eq, Debug, Deserialize)]
pub struct BuildingData {
    pub cost_wood: u32,
    pub build_time: u32,
    pub hp: u32,
    pub footprint: (u16, u16),
    pub pop_provided: u32,
    pub armor_melee: u32,
    pub armor_pierce: u32,
    pub age: u8,
    pub drop_off: Vec<ResourceKind>,
    pub trains: Vec<UnitType>,
    pub attack: u32,
    pub attack_range_raw: i32,
    pub attack_cooldown: u32,
    pub los: u16,
    pub garrison_capacity: u8,
    pub garrison_range_raw: i32,
    pub garrison_cooldown: u32,
}

#[derive(Clone, PartialEq, Eq, Debug, Deserialize)]
pub struct GameRules {
    pub start_food: u32,
    pub start_wood: u32,
    pub start_villagers: u32,
    pub start_scouts: u32,
    pub pop_ceiling: u32,
    pub age2_cost_food: u32,
    pub farm_food: u32,
    pub age2_research_time: u32,
    pub gather_ticks_per_unit: u32,
    pub carry_capacity: u32,
    pub builder_rate_pct: Vec<u32>,
    pub repair_wood_per_tick_pct: u32,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct GameData {
    units: BTreeMap<UnitType, UnitData>,
    buildings: BTreeMap<BuildingType, BuildingData>,
    pub rules: GameRules,
}

impl GameData {
    /// Parses the embedded RON. Panics on malformed data — the data files
    /// ship inside the binary, so this is a build defect, not user input.
    pub fn load() -> GameData {
        let units: BTreeMap<UnitType, UnitData> =
            ron::from_str(UNITS_RON).expect("units.ron malformed");
        let buildings: BTreeMap<BuildingType, BuildingData> =
            ron::from_str(BUILDINGS_RON).expect("buildings.ron malformed");
        let rules: GameRules = ron::from_str(GAME_RON).expect("game.ron malformed");
        assert_eq!(units.len(), N_UNIT_TYPES, "units.ron roster incomplete");
        assert_eq!(
            buildings.len(),
            N_BUILDING_TYPES,
            "buildings.ron roster incomplete"
        );
        GameData {
            units,
            buildings,
            rules,
        }
    }

    pub fn unit(&self, t: UnitType) -> &UnitData {
        &self.units[&t]
    }

    pub fn building(&self, t: BuildingType) -> &BuildingData {
        &self.buildings[&t]
    }

    pub fn bonus_vs(&self, attacker: UnitType, target_class: ArmorClass) -> u32 {
        self.unit(attacker)
            .bonuses
            .iter()
            .filter(|(c, _)| *c == target_class)
            .map(|(_, b)| *b)
            .sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn type_indices_are_stable_and_unique() {
        for (i, t) in UNIT_TYPES.iter().enumerate() {
            assert_eq!(usize::from(t.as_u8()), i);
        }
        for (i, t) in BUILDING_TYPES.iter().enumerate() {
            assert_eq!(usize::from(t.as_u8()), i);
        }
    }

    #[test]
    fn loads_full_rosters() {
        let d = GameData::load();
        for t in UNIT_TYPES {
            assert!(d.unit(t).hp > 0, "{t:?} hp");
        }
        for t in BUILDING_TYPES {
            assert!(d.building(t).hp > 0, "{t:?} hp");
        }
    }

    #[test]
    fn every_unit_is_listed_by_its_trainer() {
        let d = GameData::load();
        for t in UNIT_TYPES {
            let trainer = d.unit(t).trained_at;
            assert!(
                d.building(trainer).trains.contains(&t),
                "{trainer:?} does not list {t:?}"
            );
        }
    }

    #[test]
    fn counter_triangle_lives_in_the_bonus_table() {
        let d = GameData::load();
        assert!(d.bonus_vs(UnitType::Archer, ArmorClass::Infantry) > 0);
        assert!(d.bonus_vs(UnitType::Spearman, ArmorClass::Cavalry) > 0);
        assert!(d.bonus_vs(UnitType::Cavalry, ArmorClass::Archer) > 0);
        assert!(d.bonus_vs(UnitType::Ram, ArmorClass::Building) > 0);
        assert_eq!(d.bonus_vs(UnitType::Villager, ArmorClass::Infantry), 0);
    }

    #[test]
    fn stats_are_within_sane_ranges() {
        let d = GameData::load();
        for t in UNIT_TYPES {
            let u = d.unit(t);
            assert!(u.cost_food + u.cost_wood > 0, "{t:?} free");
            assert!(u.train_time > 0);
            assert!((1..=2).contains(&u.age), "{t:?} age {}", u.age);
            assert!(u.speed_raw > 0 && u.speed_raw < 65536, "{t:?} speed");
            assert!(u.pop > 0);
            assert!(u.los > 0);
        }
        for t in BUILDING_TYPES {
            let b = d.building(t);
            assert!(b.cost_wood > 0, "{t:?} free");
            assert!(b.footprint.0 >= 1 && b.footprint.1 >= 1);
            assert!((1..=2).contains(&b.age));
        }
    }

    #[test]
    fn economy_wiring_is_complete() {
        let d = GameData::load();
        let tc = d.building(BuildingType::TownCenter);
        assert!(tc.drop_off.contains(&ResourceKind::Food));
        assert!(tc.drop_off.contains(&ResourceKind::Wood));
        assert!(
            d.building(BuildingType::Mill)
                .drop_off
                .contains(&ResourceKind::Food)
        );
        assert!(d.building(BuildingType::House).pop_provided > 0);
        assert!(d.rules.carry_capacity > 0);
        assert!(d.rules.gather_ticks_per_unit > 0);
        assert!(d.rules.builder_rate_pct.len() >= 3);
        assert_eq!(d.rules.builder_rate_pct[0], 0, "zero builders, zero rate");
    }

    #[test]
    fn towers_shoot_and_houses_do_not() {
        let d = GameData::load();
        assert!(d.building(BuildingType::Tower).attack > 0);
        assert!(d.building(BuildingType::Tower).attack_range_raw > 0);
        assert_eq!(d.building(BuildingType::House).attack, 0);
    }
}

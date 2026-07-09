use std::collections::VecDeque;

use crate::hash::StateHasher;
use crate::rng::Pcg32;

pub const MAP_SIDE: u16 = 128;
const START_CLEAR_RADIUS: i32 = 8;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Tile {
    Grass = 0,
    Forest = 1,
    Berries = 2,
    Water = 3,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct TilePos {
    pub x: u16,
    pub y: u16,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct TerrainGrid {
    w: u16,
    h: u16,
    tiles: Vec<Tile>,
}

impl TerrainGrid {
    /// Deterministic procedural map: point-symmetric (180°) so both players
    /// get mirrored resources. Regenerates with a salt until the two start
    /// positions are mutually reachable.
    pub fn generate(seed: u64) -> (TerrainGrid, [TilePos; 2]) {
        for attempt in 0..64u64 {
            let (grid, starts) = Self::try_generate(seed, attempt);
            if grid.connected(starts[0], starts[1]) {
                return (grid, starts);
            }
        }
        panic!("map generation failed to connect starts for seed {seed}");
    }

    fn try_generate(seed: u64, attempt: u64) -> (TerrainGrid, [TilePos; 2]) {
        let mut rng = Pcg32::new(seed, 2 + attempt);
        let side = usize::from(MAP_SIDE);
        let mut grid = TerrainGrid {
            w: MAP_SIDE,
            h: MAP_SIDE,
            tiles: vec![Tile::Grass; side * side],
        };

        let ax = 28 + rng.next_bounded(9) as u16;
        let ay = 28 + rng.next_bounded(9) as u16;
        let start_a = TilePos { x: ax, y: ay };
        let start_b = TilePos {
            x: MAP_SIDE - 1 - ax,
            y: MAP_SIDE - 1 - ay,
        };

        for _ in 0..3 {
            let cx = rng.next_bounded(u32::from(MAP_SIDE));
            let cy = rng.next_bounded(u32::from(MAP_SIDE));
            grid.stamp_blob(&mut rng, cx as i32, cy as i32, Tile::Water, 50);
        }
        for _ in 0..10 {
            let cx = rng.next_bounded(u32::from(MAP_SIDE));
            let cy = rng.next_bounded(u32::from(MAP_SIDE));
            grid.stamp_blob(&mut rng, cx as i32, cy as i32, Tile::Forest, 45);
        }
        let bx = i32::from(ax) + Self::signed_offset(&mut rng);
        let by = i32::from(ay) + Self::signed_offset(&mut rng);
        grid.stamp_blob(&mut rng, bx, by, Tile::Berries, 14);
        for _ in 0..2 {
            let cx = rng.next_bounded(u32::from(MAP_SIDE));
            let cy = rng.next_bounded(u32::from(MAP_SIDE));
            grid.stamp_blob(&mut rng, cx as i32, cy as i32, Tile::Berries, 10);
        }

        for s in [start_a, start_b] {
            grid.clear_disc(s, START_CLEAR_RADIUS);
        }
        (grid, [start_a, start_b])
    }

    fn signed_offset(rng: &mut Pcg32) -> i32 {
        let mag = 10 + rng.next_bounded(5) as i32;
        if rng.next_bounded(2) == 0 { mag } else { -mag }
    }

    // Stamps the tile and its 180° mirror on every step: symmetry holds by
    // construction, never by post-processing.
    fn stamp_blob(&mut self, rng: &mut Pcg32, cx: i32, cy: i32, kind: Tile, steps: u32) {
        let mut x = cx.clamp(1, i32::from(MAP_SIDE) - 2);
        let mut y = cy.clamp(1, i32::from(MAP_SIDE) - 2);
        for _ in 0..steps {
            self.set(x as u16, y as u16, kind);
            self.set(MAP_SIDE - 1 - x as u16, MAP_SIDE - 1 - y as u16, kind);
            match rng.next_bounded(4) {
                0 => x += 1,
                1 => x -= 1,
                2 => y += 1,
                _ => y -= 1,
            }
            x = x.clamp(1, i32::from(MAP_SIDE) - 2);
            y = y.clamp(1, i32::from(MAP_SIDE) - 2);
        }
    }

    fn clear_disc(&mut self, center: TilePos, radius: i32) {
        for dy in -radius..=radius {
            for dx in -radius..=radius {
                if dx * dx + dy * dy > radius * radius {
                    continue;
                }
                let x = i32::from(center.x) + dx;
                let y = i32::from(center.y) + dy;
                if x >= 0 && y >= 0 && x < i32::from(MAP_SIDE) && y < i32::from(MAP_SIDE) {
                    self.set(x as u16, y as u16, Tile::Grass);
                }
            }
        }
    }

    fn set(&mut self, x: u16, y: u16, kind: Tile) {
        self.tiles[usize::from(y) * usize::from(self.w) + usize::from(x)] = kind;
    }

    fn connected(&self, from: TilePos, to: TilePos) -> bool {
        let side = usize::from(self.w);
        let mut seen = vec![false; side * usize::from(self.h)];
        let mut queue = VecDeque::with_capacity(1024);
        queue.push_back(from);
        seen[usize::from(from.y) * side + usize::from(from.x)] = true;
        while let Some(p) = queue.pop_front() {
            if p == to {
                return true;
            }
            for (dx, dy) in [(0i32, 1i32), (0, -1), (1, 0), (-1, 0)] {
                let x = i32::from(p.x) + dx;
                let y = i32::from(p.y) + dy;
                if x < 0 || y < 0 || x >= i32::from(self.w) || y >= i32::from(self.h) {
                    continue;
                }
                let (x, y) = (x as u16, y as u16);
                let idx = usize::from(y) * side + usize::from(x);
                if !seen[idx] && self.is_passable(x, y) {
                    seen[idx] = true;
                    queue.push_back(TilePos { x, y });
                }
            }
        }
        false
    }

    pub fn width(&self) -> u16 {
        self.w
    }

    pub fn height(&self) -> u16 {
        self.h
    }

    pub fn tile(&self, x: u16, y: u16) -> Tile {
        self.tiles[usize::from(y) * usize::from(self.w) + usize::from(x)]
    }

    pub fn is_passable(&self, x: u16, y: u16) -> bool {
        matches!(self.tile(x, y), Tile::Grass | Tile::Berries)
    }

    pub fn hash_into(&self, hasher: &mut StateHasher) {
        hasher.write_u16(self.w);
        hasher.write_u16(self.h);
        for t in &self.tiles {
            hasher.write_u8(*t as u8);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make(seed: u64) -> (TerrainGrid, [TilePos; 2]) {
        TerrainGrid::generate(seed)
    }

    #[test]
    fn same_seed_same_map_and_starts() {
        let (ga, sa) = make(42);
        let (gb, sb) = make(42);
        assert_eq!(ga, gb);
        assert_eq!(sa, sb);
    }

    #[test]
    fn different_seeds_differ() {
        assert_ne!(make(1).0, make(2).0);
    }

    #[test]
    fn map_is_point_symmetric() {
        let (g, _) = make(7);
        for y in 0..MAP_SIDE {
            for x in 0..MAP_SIDE {
                let (mx, my) = (MAP_SIDE - 1 - x, MAP_SIDE - 1 - y);
                assert_eq!(g.tile(x, y), g.tile(mx, my), "asymmetry at {x},{y}");
            }
        }
    }

    #[test]
    fn starts_are_mirrored_clear_and_on_grass() {
        let (g, [a, b]) = make(9);
        assert_eq!(b.x, MAP_SIDE - 1 - a.x);
        assert_eq!(b.y, MAP_SIDE - 1 - a.y);
        for s in [a, b] {
            for dy in -START_CLEAR_RADIUS..=START_CLEAR_RADIUS {
                for dx in -START_CLEAR_RADIUS..=START_CLEAR_RADIUS {
                    let x = i32::from(s.x) + dx;
                    let y = i32::from(s.y) + dy;
                    if dx * dx + dy * dy <= START_CLEAR_RADIUS * START_CLEAR_RADIUS
                        && x >= 0
                        && y >= 0
                        && x < i32::from(MAP_SIDE)
                        && y < i32::from(MAP_SIDE)
                    {
                        assert_eq!(g.tile(x as u16, y as u16), Tile::Grass);
                    }
                }
            }
        }
    }

    #[test]
    fn map_has_all_resource_kinds() {
        let (g, _) = make(11);
        let mut forest = 0u32;
        let mut berries = 0u32;
        for y in 0..MAP_SIDE {
            for x in 0..MAP_SIDE {
                match g.tile(x, y) {
                    Tile::Forest => forest += 1,
                    Tile::Berries => berries += 1,
                    _ => {}
                }
            }
        }
        assert!(forest >= 200, "forest tiles: {forest}");
        assert!(berries >= 24, "berry tiles: {berries}");
    }

    #[test]
    fn passability_matches_tile_kinds() {
        let (g, _) = make(3);
        for y in 0..MAP_SIDE {
            for x in 0..MAP_SIDE {
                let expected = matches!(g.tile(x, y), Tile::Grass | Tile::Berries);
                assert_eq!(g.is_passable(x, y), expected);
            }
        }
    }

    #[test]
    fn hash_distinguishes_maps() {
        let hash = |g: &TerrainGrid| {
            let mut h = StateHasher::new();
            g.hash_into(&mut h);
            h.finish()
        };
        assert_ne!(hash(&make(1).0), hash(&make(2).0));
        assert_eq!(hash(&make(1).0), hash(&make(1).0));
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod prop_tests {
    use super::*;
    use proptest::prelude::*;

    fn reachable(g: &TerrainGrid, from: TilePos, to: TilePos) -> bool {
        let side = usize::from(MAP_SIDE);
        let mut seen = vec![false; side * side];
        let mut queue = std::collections::VecDeque::new();
        queue.push_back(from);
        seen[usize::from(from.y) * side + usize::from(from.x)] = true;
        while let Some(p) = queue.pop_front() {
            if p == to {
                return true;
            }
            for (dx, dy) in [(0i32, 1i32), (0, -1), (1, 0), (-1, 0)] {
                let x = i32::from(p.x) + dx;
                let y = i32::from(p.y) + dy;
                if x < 0 || y < 0 || x >= i32::from(MAP_SIDE) || y >= i32::from(MAP_SIDE) {
                    continue;
                }
                let (x, y) = (x as u16, y as u16);
                let idx = usize::from(y) * side + usize::from(x);
                if !seen[idx] && g.is_passable(x, y) {
                    seen[idx] = true;
                    queue.push_back(TilePos { x, y });
                }
            }
        }
        false
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]
        #[test]
        fn starts_always_mutually_reachable(seed in proptest::num::u64::ANY) {
            let (g, [a, b]) = TerrainGrid::generate(seed);
            prop_assert!(reachable(&g, a, b));
        }
    }
}

use fxmath::{Fx, Vec2Fx};

use crate::nav::NavGrid;

pub const COST_STRAIGHT: u16 = 2;
pub const COST_DIAGONAL: u16 = 3;
pub const UNREACHABLE: u16 = u16::MAX;
pub const NO_DIR: u8 = u8::MAX;

/// Fixed neighbor order — part of the determinism contract.
pub const OFFSETS: [(i32, i32); 8] = [
    (1, 0),
    (1, 1),
    (0, 1),
    (-1, 1),
    (-1, 0),
    (-1, -1),
    (0, -1),
    (1, -1),
];

const DIAG_RAW: i32 = 46341;

/// Unit vectors matching OFFSETS (y grows downward).
pub const DIRS: [Vec2Fx; 8] = [
    Vec2Fx {
        x: Fx::from_bits(65536),
        y: Fx::from_bits(0),
    },
    Vec2Fx {
        x: Fx::from_bits(DIAG_RAW),
        y: Fx::from_bits(DIAG_RAW),
    },
    Vec2Fx {
        x: Fx::from_bits(0),
        y: Fx::from_bits(65536),
    },
    Vec2Fx {
        x: Fx::from_bits(-DIAG_RAW),
        y: Fx::from_bits(DIAG_RAW),
    },
    Vec2Fx {
        x: Fx::from_bits(-65536),
        y: Fx::from_bits(0),
    },
    Vec2Fx {
        x: Fx::from_bits(-DIAG_RAW),
        y: Fx::from_bits(-DIAG_RAW),
    },
    Vec2Fx {
        x: Fx::from_bits(0),
        y: Fx::from_bits(-65536),
    },
    Vec2Fx {
        x: Fx::from_bits(DIAG_RAW),
        y: Fx::from_bits(-DIAG_RAW),
    },
];

pub struct IntegrationField {
    w: u16,
    h: u16,
    cost: Vec<u16>,
}

impl IntegrationField {
    pub fn cost_at(&self, x: u16, y: u16) -> u16 {
        self.cost[usize::from(y) * usize::from(self.w) + usize::from(x)]
    }
}

/// Dijkstra from the goal outward with a Dial bucket queue (edge costs 2/3,
/// window 4). Diagonal steps require both orthogonal neighbors passable —
/// no corner cutting.
pub fn integrate(nav: &NavGrid, goal: (u16, u16)) -> IntegrationField {
    let w = nav.width();
    let h = nav.height();
    let n = usize::from(w) * usize::from(h);
    let mut cost = vec![UNREACHABLE; n];
    let mut field = IntegrationField {
        w,
        h,
        cost: Vec::new(),
    };
    const WINDOW: usize = 4;
    let mut buckets: [Vec<u32>; WINDOW] = Default::default();
    let goal_idx = usize::from(goal.1) * usize::from(w) + usize::from(goal.0);
    cost[goal_idx] = 0;
    let mut pending: usize = 0;

    // Seed the zero-cost sources.
    //
    // A passable goal, or a blocked goal that TOUCHES open ground (a resource
    // tile on the edge of a forest, a small footprint's edge), is seeded as a
    // single source: the field radiates to that goal's OWN passable neighbours,
    // routing around obstacles to this specific tile — the behaviour gathering
    // relies on (a villager must reach GATHER_RANGE of the *target* tile, not
    // just any nearby edge).
    //
    // Only a FULLY ENCLOSED blocked goal — the centre of any >=3x3 building,
    // whose every neighbour is blocked — needs its connected blocked region
    // flooded and its passable rim seeded, otherwise it integrates to an empty
    // field and drop-off, build, garrison and base assaults silently wedge.
    let blocked = nav.is_blocked(i32::from(goal.0), i32::from(goal.1));
    let touches_open = blocked
        && OFFSETS
            .iter()
            .any(|(ox, oy)| !nav.is_blocked(i32::from(goal.0) + ox, i32::from(goal.1) + oy));
    if !blocked || touches_open {
        buckets[0].push(goal_idx as u32);
        pending = 1;
    } else {
        const MAX_REGION: usize = 512;
        let mut region_seen = vec![false; n];
        region_seen[goal_idx] = true;
        let mut frontier = vec![goal_idx as u32];
        let mut head = 0usize;
        let mut visited = 0usize;
        while head < frontier.len() && visited < MAX_REGION {
            let ci = frontier[head] as usize;
            head += 1;
            visited += 1;
            let cx = (ci % usize::from(w)) as i32;
            let cy = (ci / usize::from(w)) as i32;
            for (ox, oy) in OFFSETS {
                let nx = cx + ox;
                let ny = cy + oy;
                if nx < 0 || ny < 0 || nx >= i32::from(w) || ny >= i32::from(h) {
                    continue;
                }
                let ni = ny as usize * usize::from(w) + nx as usize;
                if nav.is_blocked(nx, ny) {
                    if !region_seen[ni] {
                        region_seen[ni] = true;
                        frontier.push(ni as u32);
                    }
                } else if cost[ni] != 0 {
                    cost[ni] = 0;
                    buckets[0].push(ni as u32);
                    pending += 1;
                }
            }
        }
    }
    let mut current: u32 = 0;

    while pending > 0 {
        while let Some(i) = buckets[current as usize % WINDOW].pop() {
            pending -= 1;
            let i = i as usize;
            if u32::from(cost[i]) != current {
                continue;
            }
            let x = (i % usize::from(w)) as i32;
            let y = (i / usize::from(w)) as i32;
            for (k, (ox, oy)) in OFFSETS.iter().enumerate() {
                let nx = x + ox;
                let ny = y + oy;
                if nav.is_blocked(nx, ny) {
                    continue;
                }
                let diagonal = k % 2 == 1;
                if diagonal && (nav.is_blocked(nx, y) || nav.is_blocked(x, ny)) {
                    continue;
                }
                let edge = if diagonal {
                    COST_DIAGONAL
                } else {
                    COST_STRAIGHT
                };
                let nc = current + u32::from(edge);
                let ni = ny as usize * usize::from(w) + nx as usize;
                if nc < u32::from(cost[ni]) {
                    cost[ni] = nc as u16;
                    buckets[nc as usize % WINDOW].push(ni as u32);
                    pending += 1;
                }
            }
        }
        current += 1;
    }
    field.cost = cost;
    field
}

pub struct FlowField {
    w: u16,
    dir: Vec<u8>,
}

impl FlowField {
    pub fn dir_index_at(&self, x: u16, y: u16) -> u8 {
        self.dir[usize::from(y) * usize::from(self.w) + usize::from(x)]
    }

    pub fn dir_at(&self, x: u16, y: u16) -> Option<Vec2Fx> {
        match self.dir_index_at(x, y) {
            NO_DIR => None,
            i => Some(DIRS[usize::from(i)]),
        }
    }
}

/// Each tile points at its cheapest valid neighbor (first in OFFSETS order
/// wins ties). Goal and unreachable tiles carry NO_DIR.
pub fn flow_from(field: &IntegrationField, nav: &NavGrid) -> FlowField {
    let w = field.w;
    let h = field.h;
    let mut dir = vec![NO_DIR; usize::from(w) * usize::from(h)];
    for y in 0..h {
        for x in 0..w {
            let c = field.cost_at(x, y);
            if c == 0 || c == UNREACHABLE || nav.is_blocked(i32::from(x), i32::from(y)) {
                continue;
            }
            let mut best_cost = c;
            let mut best_dir = NO_DIR;
            for (k, (ox, oy)) in OFFSETS.iter().enumerate() {
                let nx = i32::from(x) + ox;
                let ny = i32::from(y) + oy;
                if nav.is_blocked(nx, ny) {
                    continue;
                }
                if k % 2 == 1
                    && (nav.is_blocked(nx, i32::from(y)) || nav.is_blocked(i32::from(x), ny))
                {
                    continue;
                }
                let nc = field.cost_at(nx as u16, ny as u16);
                if nc < best_cost {
                    best_cost = nc;
                    best_dir = k as u8;
                }
            }
            dir[usize::from(y) * usize::from(w) + usize::from(x)] = best_dir;
        }
    }
    FlowField { w, dir }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dirs_match_offsets_and_are_unit_length() {
        for (i, (ox, oy)) in OFFSETS.iter().enumerate() {
            let d = DIRS[i];
            assert_eq!(d.x.to_bits().signum(), *ox);
            assert_eq!(d.y.to_bits().signum(), *oy);
            let m = d.mag().to_bits();
            assert!((65534..=65537).contains(&m), "dir {i} mag raw {m}");
        }
    }

    #[test]
    fn open_grid_costs_around_goal() {
        let nav = NavGrid::open(3, 3);
        let f = integrate(&nav, (1, 1));
        assert_eq!(f.cost_at(1, 1), 0);
        assert_eq!(f.cost_at(0, 1), COST_STRAIGHT);
        assert_eq!(f.cost_at(1, 0), COST_STRAIGHT);
        assert_eq!(f.cost_at(0, 0), COST_DIAGONAL);
        assert_eq!(f.cost_at(2, 2), COST_DIAGONAL);
    }

    #[test]
    fn corner_cutting_is_forbidden() {
        let nav = NavGrid::from_blocked_fn(3, 3, |x, y| x == 1 && y == 1);
        let f = integrate(&nav, (0, 0));
        assert_eq!(f.cost_at(2, 2), 8, "must go around, not cut the corner");
    }

    #[test]
    fn walled_island_is_unreachable() {
        let nav = NavGrid::from_blocked_fn(5, 5, |x, y| {
            x >= 2 && y >= 2 && (x == 3 || y == 3) && !(x == 4 && y == 4)
        });
        let f = integrate(&nav, (0, 0));
        assert_eq!(f.cost_at(4, 4), UNREACHABLE);
    }

    #[test]
    fn blocked_goal_still_pulls_its_rim() {
        // Blocked goal at the centre of a 5x5 so there are genuine outer tiles
        // beyond the rim.
        let nav = NavGrid::from_blocked_fn(5, 5, |x, y| x == 2 && y == 2);
        let f = integrate(&nav, (2, 2));
        assert_eq!(f.cost_at(2, 2), 0);
        // A 1x1 blocked goal touches open ground, so it radiates from the goal
        // itself: its passable neighbours are one step out, not zero-cost sources
        // (only a fully enclosed goal seeds its rim — see the 3x3 test).
        assert_eq!(
            f.cost_at(1, 2),
            COST_STRAIGHT,
            "the goal's own edge is one step out"
        );
        assert_eq!(f.cost_at(0, 2), 2 * COST_STRAIGHT, "two steps out");
        let flow = flow_from(&f, &nav);
        assert_eq!(
            OFFSETS[usize::from(flow.dir_index_at(0, 2))],
            (1, 0),
            "outer tiles flow toward the goal"
        );
    }

    #[test]
    fn flow_reaches_a_3x3_building_from_outside() {
        // A 3x3 blocked footprint (like a town center). Its center tile's eight
        // neighbors are all blocked, so integrating from the center must still
        // pull the outside world toward the building's passable rim.
        let nav =
            NavGrid::from_blocked_fn(16, 16, |x, y| (5..=7).contains(&x) && (5..=7).contains(&y));
        let f = integrate(&nav, (6, 6)); // center of the footprint
        let flow = flow_from(&f, &nav);
        // A unit standing well outside the building must have a downhill step.
        assert_ne!(
            flow.dir_index_at(2, 6),
            NO_DIR,
            "outside tile has no route to the building: flow field is empty"
        );
        assert_ne!(f.cost_at(2, 6), UNREACHABLE, "outside tile unreachable");
    }

    #[test]
    fn goal_on_a_thick_wall_edge_routes_to_that_edge_not_the_far_side() {
        // A 2-thick, 6-long blocked bar. The goal sits on its SOUTH edge (it
        // touches open ground), like a resource tile a villager must reach the
        // gatherable side of. Seeding the whole region's rim (the earlier bug)
        // would make the NORTH rim a zero-cost source too, wedging a unit that
        // approached from the north. The goal's own edge must stay cheaper.
        let nav =
            NavGrid::from_blocked_fn(12, 12, |x, y| (3..=8).contains(&x) && (5..=6).contains(&y));
        let f = integrate(&nav, (5, 6));
        let south_neighbour = f.cost_at(5, 7); // the goal's own open edge
        let north_rim = f.cost_at(5, 4); // reachable only by going around
        assert!(
            south_neighbour < north_rim,
            "the goal's own edge must be cheaper than the far rim: {south_neighbour} vs {north_rim}"
        );
        let flow = flow_from(&f, &nav);
        assert_ne!(
            flow.dir_index_at(5, 3),
            NO_DIR,
            "a unit on the far side still has a route around the wall"
        );
    }

    #[test]
    fn flow_points_toward_goal_on_open_grid() {
        let nav = NavGrid::open(3, 3);
        let f = integrate(&nav, (1, 1));
        let flow = flow_from(&f, &nav);
        assert_eq!(flow.dir_index_at(1, 1), NO_DIR);
        assert_eq!(OFFSETS[usize::from(flow.dir_index_at(0, 1))], (1, 0));
        assert_eq!(OFFSETS[usize::from(flow.dir_index_at(2, 1))], (-1, 0));
        assert_eq!(OFFSETS[usize::from(flow.dir_index_at(0, 0))], (1, 1));
    }

    #[test]
    fn flow_on_blocked_tiles_is_none() {
        let nav = NavGrid::from_blocked_fn(3, 3, |x, y| x == 1 && y == 1);
        let f = integrate(&nav, (0, 0));
        let flow = flow_from(&f, &nav);
        assert_eq!(flow.dir_index_at(1, 1), NO_DIR);
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod prop_tests {
    use super::*;
    use proptest::prelude::*;

    fn arb_nav() -> impl Strategy<Value = NavGrid> {
        proptest::collection::vec(proptest::bool::weighted(0.25), 16 * 16).prop_map(|blocks| {
            NavGrid::from_blocked_fn(16, 16, |x, y| blocks[usize::from(y) * 16 + usize::from(x)])
        })
    }

    proptest! {
        #[test]
        fn every_reachable_tile_has_an_exact_downhill_step(
            nav in arb_nav(),
            gx in 0u16..16,
            gy in 0u16..16,
        ) {
            if nav.is_blocked(i32::from(gx), i32::from(gy)) {
                // Rim tiles of a blocked goal have no passable downhill step
                // by design; the dedicated rim test covers that case.
                return Ok(());
            }
            let f = integrate(&nav, (gx, gy));
            for y in 0..16u16 {
                for x in 0..16u16 {
                    let c = f.cost_at(x, y);
                    if c == 0 || c == UNREACHABLE || nav.is_blocked(i32::from(x), i32::from(y)) {
                        continue;
                    }
                    let mut best = u32::MAX;
                    for (i, (ox, oy)) in OFFSETS.iter().enumerate() {
                        let nx = i32::from(x) + ox;
                        let ny = i32::from(y) + oy;
                        if nav.is_blocked(nx, ny) {
                            continue;
                        }
                        if i % 2 == 1
                            && (nav.is_blocked(nx, i32::from(y)) || nav.is_blocked(i32::from(x), ny))
                        {
                            continue;
                        }
                        let edge = if i % 2 == 1 { COST_DIAGONAL } else { COST_STRAIGHT };
                        let nc = f.cost_at(nx as u16, ny as u16);
                        if nc != UNREACHABLE {
                            best = best.min(u32::from(nc) + u32::from(edge));
                        }
                    }
                    prop_assert_eq!(u32::from(c), best, "tile {},{} not optimal", x, y);
                }
            }
        }

        #[test]
        fn following_the_flow_always_reaches_the_goal(
            nav in arb_nav(),
            gx in 0u16..16,
            gy in 0u16..16,
            sx in 0u16..16,
            sy in 0u16..16,
        ) {
            let f = integrate(&nav, (gx, gy));
            let flow = flow_from(&f, &nav);
            if f.cost_at(sx, sy) == UNREACHABLE
                || nav.is_blocked(i32::from(sx), i32::from(sy))
                || nav.is_blocked(i32::from(gx), i32::from(gy))
            {
                return Ok(());
            }
            let (mut x, mut y) = (sx, sy);
            for _ in 0..1024 {
                if (x, y) == (gx, gy) {
                    return Ok(());
                }
                let d = flow.dir_index_at(x, y);
                prop_assert_ne!(d, NO_DIR, "stuck at {},{}", x, y);
                let (ox, oy) = OFFSETS[usize::from(d)];
                x = (i32::from(x) + ox) as u16;
                y = (i32::from(y) + oy) as u16;
            }
            prop_assert!(false, "flow never reached goal from {},{}", sx, sy);
        }
    }
}

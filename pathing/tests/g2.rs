use std::time::Instant;

use fxmath::{Fx, Vec2Fx};
use pathing::cache::FlowCache;
use pathing::nav::NavGrid;
use pathing::steer::{TileBuckets, separation};

const SIDE: u16 = 128;
const UNITS: usize = 400;
const TICKS: u32 = 200;
// Gate G2 budget: 2.5 ms/tick strict (local bench); 10 ms here to absorb CI
// runner noise while still catching order-of-magnitude regressions.
const BUDGET_MS_PER_TICK: f64 = 10.0;

fn xorshift(state: &mut u64) -> u64 {
    *state ^= *state << 13;
    *state ^= *state >> 7;
    *state ^= *state << 17;
    *state
}

#[cfg_attr(debug_assertions, ignore = "G2 budget only holds for release builds")]
#[test]
fn g2_400_units_with_pathfinding_stay_under_tick_budget() {
    let mut seed = 0x9E37_79B9_7F4A_7C15u64;
    let nav = {
        let mut blocks = vec![false; usize::from(SIDE) * usize::from(SIDE)];
        for b in blocks.iter_mut() {
            *b = xorshift(&mut seed) % 100 < 12;
        }
        NavGrid::from_blocked_fn(SIDE, SIDE, |x, y| {
            blocks[usize::from(y) * usize::from(SIDE) + usize::from(x)]
        })
    };

    let mut positions: Vec<Vec2Fx> = Vec::with_capacity(UNITS);
    let mut probe = 0u32;
    while positions.len() < UNITS {
        let x = (probe * 37 + 11) % u32::from(SIDE);
        let y = (probe * 61 + 29) % u32::from(SIDE);
        probe += 1;
        if !nav.is_blocked(x as i32, y as i32) {
            positions.push(Vec2Fx::new(
                Fx::from_bits(((x << 16) | 0x8000) as i32),
                Fx::from_bits(((y << 16) | 0x8000) as i32),
            ));
        }
    }
    let start_positions = positions.clone();

    let goals = [(5u16, 5u16), (120, 5), (5, 120), (120, 120)];
    let mut cache = FlowCache::new(64);
    let mut buckets = TileBuckets::new(SIDE, SIDE);
    let speed = Fx::from_bits(6554);
    let radius = Fx::from_bits(1 << 15);

    let started = Instant::now();
    for tick in 0..TICKS {
        buckets.rebuild(positions.iter().enumerate().map(|(i, p)| (i as u32, *p)));
        let flows: Vec<_> = goals
            .iter()
            .map(|&(gx, gy)| {
                let jitter = (tick / 50) as u16 % 4;
                cache.get(&nav, (gx + jitter, gy))
            })
            .collect();
        for i in 0..positions.len() {
            let pos = positions[i];
            let tx = (pos.x.to_bits() >> 16).clamp(0, i32::from(SIDE) - 1) as u16;
            let ty = (pos.y.to_bits() >> 16).clamp(0, i32::from(SIDE) - 1) as u16;
            let flow_dir = flows[i % goals.len()].dir_at(tx, ty);
            let sep = separation(i as u32, pos, radius, &buckets, &positions);
            let (mut vx, mut vy) = match flow_dir {
                Some(d) => (
                    (i64::from(d.x.to_bits()) * i64::from(speed.to_bits())) >> 16,
                    (i64::from(d.y.to_bits()) * i64::from(speed.to_bits())) >> 16,
                ),
                None => (0, 0),
            };
            vx += i64::from(sep.x.to_bits()) / 4;
            vy += i64::from(sep.y.to_bits()) / 4;
            let nx = pos.x.to_bits().wrapping_add(vx as i32);
            let ny = pos.y.to_bits().wrapping_add(vy as i32);
            let ntx = (nx >> 16).clamp(0, i32::from(SIDE) - 1);
            let nty = (ny >> 16).clamp(0, i32::from(SIDE) - 1);
            if !nav.is_blocked(ntx, nty) {
                positions[i] = Vec2Fx::new(Fx::from_bits(nx), Fx::from_bits(ny));
            }
        }
    }
    let elapsed = started.elapsed();

    let moved = positions
        .iter()
        .zip(&start_positions)
        .filter(|(a, b)| a != b)
        .count();
    assert!(
        moved > UNITS / 2,
        "benchmark must actually move units (moved: {moved})"
    );

    let ms_per_tick = elapsed.as_secs_f64() * 1000.0 / f64::from(TICKS);
    assert!(
        ms_per_tick <= BUDGET_MS_PER_TICK,
        "G2 budget blown: {ms_per_tick:.3} ms/tick (budget {BUDGET_MS_PER_TICK} ms)"
    );
    println!("g2: {ms_per_tick:.3} ms/tick for {UNITS} units");
}

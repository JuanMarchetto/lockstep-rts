use std::collections::BTreeMap;

use macroquad::prelude::*;
use sim_core::command::{CommandKind, PlayerCommand};
use sim_core::fx::{Fx, Vec2Fx};
use sim_core::sim::{Sim, SimConfig, TICK_RATE};
use sim_core::terrain::{MAP_SIDE, Tile};

const PX_PER_TILE: f32 = 5.0;
const TICK_DT: f32 = 1.0 / TICK_RATE as f32;
const MAX_PENDING_TIME: f32 = 0.25;

const PLAYER_COLORS: [Color; 2] = [GOLD, SKYBLUE];

fn window_conf() -> Conf {
    Conf {
        window_title: "lockstep-rts e1".to_owned(),
        window_width: (MAP_SIDE as i32) * PX_PER_TILE as i32,
        window_height: (MAP_SIDE as i32) * PX_PER_TILE as i32,
        ..Default::default()
    }
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

fn px(v: Fx) -> f32 {
    let f: f32 = v.to_num();
    f * PX_PER_TILE
}

#[macroquad::main(window_conf)]
async fn main() {
    let mut sim = Sim::new(SimConfig { seed: 20_260_709 });
    let mut prev: BTreeMap<u32, Vec2Fx> = sim
        .units_render()
        .map(|(id, _, _, p)| (id.index, p))
        .collect();
    let mut pending: Vec<PlayerCommand> = Vec::new();
    let mut acc = 0.0f32;

    loop {
        if is_mouse_button_pressed(MouseButton::Left) {
            let (mx, my) = mouse_position();
            pending.push(PlayerCommand {
                player: 0,
                kind: CommandKind::Move {
                    units: sim.live_unit_ids(0),
                    target: Vec2Fx::new(
                        Fx::from_num(mx / PX_PER_TILE),
                        Fx::from_num(my / PX_PER_TILE),
                    ),
                },
            });
        }

        acc = (acc + get_frame_time()).min(MAX_PENDING_TIME);
        while acc >= TICK_DT {
            prev = sim
                .units_render()
                .map(|(id, _, _, p)| (id.index, p))
                .collect();
            sim.tick(&pending);
            pending.clear();
            acc -= TICK_DT;
        }
        let alpha = acc / TICK_DT;

        clear_background(Color::from_rgba(18, 20, 18, 255));
        let terrain = sim.terrain();
        for y in 0..MAP_SIDE {
            for x in 0..MAP_SIDE {
                let color = match terrain.tile(x, y) {
                    Tile::Grass => continue,
                    Tile::Forest => Color::from_rgba(24, 60, 28, 255),
                    Tile::Berries => Color::from_rgba(120, 40, 60, 255),
                    Tile::Water => Color::from_rgba(28, 50, 90, 255),
                };
                draw_rectangle(
                    f32::from(x) * PX_PER_TILE,
                    f32::from(y) * PX_PER_TILE,
                    PX_PER_TILE,
                    PX_PER_TILE,
                    color,
                );
            }
        }

        for (_, _, player, anchor, _) in sim.buildings_render() {
            draw_rectangle(
                f32::from(anchor.x) * PX_PER_TILE,
                f32::from(anchor.y) * PX_PER_TILE,
                3.0 * PX_PER_TILE,
                3.0 * PX_PER_TILE,
                PLAYER_COLORS[usize::from(player)],
            );
        }

        for (id, _, player, pos) in sim.units_render() {
            let p0 = prev.get(&id.index).copied().unwrap_or(pos);
            let x = lerp(px(p0.x), px(pos.x), alpha);
            let y = lerp(px(p0.y), px(pos.y), alpha);
            draw_circle(x, y, 2.0, PLAYER_COLORS[usize::from(player)]);
        }

        draw_text(
            format!("tick {}  hash {:#018x}", sim.tick_count(), sim.state_hash()),
            8.0,
            16.0,
            18.0,
            WHITE,
        );
        next_frame().await
    }
}

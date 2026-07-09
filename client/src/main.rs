use macroquad::prelude::*;
use sim_core::command::{CommandKind, EntityId, PlayerCommand};
use sim_core::fx::{Fx, Vec2Fx};
use sim_core::sim::{Sim, SimConfig, TICK_RATE};

const PX_PER_TILE: f32 = 10.0;
const MAP_SIDE: u16 = 64;
const N_UNITS: u16 = 50;
const TICK_DT: f32 = 1.0 / TICK_RATE as f32;
const MAX_PENDING_TIME: f32 = 0.25;

fn window_conf() -> Conf {
    Conf {
        window_title: "lockstep-rts e0".to_owned(),
        window_width: (MAP_SIDE as i32) * PX_PER_TILE as i32,
        window_height: (MAP_SIDE as i32) * PX_PER_TILE as i32,
        ..Default::default()
    }
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

#[macroquad::main(window_conf)]
async fn main() {
    let mut sim = Sim::new(SimConfig {
        seed: 20_260_709,
        map_w: MAP_SIDE,
        map_h: MAP_SIDE,
        n_units: N_UNITS,
    });
    let mut prev: Vec<Vec2Fx> = sim.positions().to_vec();
    let mut pending: Vec<PlayerCommand> = Vec::new();
    let mut acc = 0.0f32;

    loop {
        if is_mouse_button_pressed(MouseButton::Left) {
            let (mx, my) = mouse_position();
            // Float -> fixed happens once, here at the input boundary; the
            // command carries exact Fx bits from then on.
            pending.push(PlayerCommand {
                player: 0,
                kind: CommandKind::MoveTo {
                    units: (0..u32::from(N_UNITS)).map(EntityId).collect(),
                    target: Vec2Fx::new(
                        Fx::from_num(mx / PX_PER_TILE),
                        Fx::from_num(my / PX_PER_TILE),
                    ),
                },
            });
        }

        acc = (acc + get_frame_time()).min(MAX_PENDING_TIME);
        while acc >= TICK_DT {
            prev.copy_from_slice(sim.positions());
            sim.tick(&pending);
            pending.clear();
            acc -= TICK_DT;
        }

        let alpha = acc / TICK_DT;
        clear_background(Color::from_rgba(24, 26, 27, 255));
        for (p0, p1) in prev.iter().zip(sim.positions()) {
            let x = lerp(p0.x.to_num(), p1.x.to_num(), alpha) * PX_PER_TILE;
            let y = lerp(p0.y.to_num(), p1.y.to_num(), alpha) * PX_PER_TILE;
            draw_circle(x, y, 3.0, GOLD);
        }
        draw_text(
            &format!("tick {}  hash {:#018x}", sim.tick_count(), sim.state_hash()),
            8.0,
            20.0,
            20.0,
            WHITE,
        );
        next_frame().await
    }
}

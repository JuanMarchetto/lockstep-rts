use std::collections::VecDeque;

use bots::Bot;
use lockstep::{Event, Session, SessionConfig, TurnConfig};
use macroquad::prelude::*;
use net::WsTransport;
use sim_core::command::{CombatTarget, CommandKind, PlayerCommand};
use sim_core::fx::{Fx, Vec2Fx};
use sim_core::replay::{decode_batch, encode_batch};
use sim_core::sim::{MatchResult, SIM_VERSION, Sim, SimConfig, TICK_RATE, data_hash, tile_of};
use sim_core::store::SlotId;
use sim_core::terrain::{MAP_SIDE, Tile};
use sim_data::{BuildingType, GameData, UnitType};

const TILE_PX: f32 = 8.0;
const TICK_DT: f32 = 1.0 / TICK_RATE as f32;
const MAX_PENDING_TIME: f32 = 0.25;
const CAM_SPEED: f32 = 480.0;
const MINIMAP_PX: f32 = 160.0;
const PANEL_H: f32 = 88.0;
const DEFAULT_SIGNAL: &str = "ws://127.0.0.1:9345";

const PLAYER_COLORS: [Color; 2] = [GOLD, SKYBLUE];

fn window_conf() -> Conf {
    Conf {
        window_title: "lockstep-rts".to_owned(),
        window_width: 1024,
        window_height: 768,
        ..Default::default()
    }
}

fn fxv(pos: Vec2Fx) -> Vec2 {
    vec2(pos.x.to_num::<f32>(), pos.y.to_num::<f32>())
}

struct Ui {
    cam: Vec2,
    selection: Vec<SlotId>,
    selected_building: Option<SlotId>,
    groups: [Vec<SlotId>; 4],
    drag_start: Option<Vec2>,
    build_mode: Option<BuildingType>,
    attack_move_mode: bool,
    pending: Vec<PlayerCommand>,
}

impl Ui {
    fn new(start: Vec2) -> Ui {
        Ui {
            cam: start,
            selection: Vec::new(),
            selected_building: None,
            groups: Default::default(),
            drag_start: None,
            build_mode: None,
            attack_move_mode: false,
            pending: Vec::new(),
        }
    }
}

fn terrain_texture(sim: &Sim) -> Texture2D {
    let side = usize::from(MAP_SIDE);
    let mut img = Image::gen_image_color(side as u16, side as u16, BLACK);
    for y in 0..MAP_SIDE {
        for x in 0..MAP_SIDE {
            let c = match sim.terrain().tile(x, y) {
                Tile::Grass => Color::from_rgba(46, 58, 38, 255),
                Tile::Forest => Color::from_rgba(24, 44, 24, 255),
                Tile::Berries => Color::from_rgba(120, 44, 64, 255),
                Tile::Water => Color::from_rgba(30, 52, 92, 255),
            };
            img.set_pixel(u32::from(x), u32::from(y), c);
        }
    }
    let tex = Texture2D::from_image(&img);
    tex.set_filter(FilterMode::Nearest);
    tex
}

fn fog_texture(sim: &Sim, me: u8) -> Texture2D {
    let side = usize::from(MAP_SIDE);
    let mut img = Image::gen_image_color(side as u16, side as u16, BLACK);
    for y in 0..MAP_SIDE {
        for x in 0..MAP_SIDE {
            let a = if sim.is_visible(me, x, y) {
                0
            } else if sim.is_explored(me, x, y) {
                110
            } else {
                255
            };
            img.set_pixel(u32::from(x), u32::from(y), Color::from_rgba(6, 8, 6, a));
        }
    }
    let tex = Texture2D::from_image(&img);
    tex.set_filter(FilterMode::Nearest);
    tex
}

fn world_of_mouse(ui: &Ui) -> Vec2 {
    let (mx, my) = mouse_position();
    vec2(mx, my) / TILE_PX + ui.cam
}

fn own_unit_at(sim: &Sim, me: u8, w: Vec2) -> Option<SlotId> {
    let mut best: Option<(f32, SlotId)> = None;
    for (id, _, pl, pos) in sim.units_render() {
        if pl != me {
            continue;
        }
        let d = (fxv(pos) - w).length();
        if d < 0.6 && best.is_none_or(|(bd, _)| d < bd) {
            best = Some((d, id));
        }
    }
    best.map(|(_, id)| id)
}

fn enemy_at(sim: &Sim, data: &GameData, me: u8, w: Vec2) -> Option<CombatTarget> {
    let mut best: Option<(f32, CombatTarget)> = None;
    for (id, _, pl, pos) in sim.units_render() {
        if pl == me {
            continue;
        }
        let (tx, ty) = tile_of(pos);
        if !sim.is_visible(me, tx, ty) {
            continue;
        }
        let d = (fxv(pos) - w).length();
        if d < 0.6 && best.is_none_or(|(bd, _)| d < bd) {
            best = Some((d, CombatTarget::Unit(id)));
        }
    }
    if best.is_none() {
        for (id, bt, pl, a, _) in sim.buildings_render() {
            if pl == me || !sim.is_explored(me, a.x, a.y) {
                continue;
            }
            let fp = data.building(bt).footprint;
            let inside = w.x >= f32::from(a.x)
                && w.x < f32::from(a.x + fp.0)
                && w.y >= f32::from(a.y)
                && w.y < f32::from(a.y + fp.1);
            if inside {
                return Some(CombatTarget::Building(id));
            }
        }
    }
    best.map(|(_, t)| t)
}

fn own_building_at(sim: &Sim, data: &GameData, me: u8, w: Vec2) -> Option<SlotId> {
    for (id, bt, pl, a, _) in sim.buildings_render() {
        if pl != me {
            continue;
        }
        let fp = data.building(bt).footprint;
        if w.x >= f32::from(a.x)
            && w.x < f32::from(a.x + fp.0)
            && w.y >= f32::from(a.y)
            && w.y < f32::from(a.y + fp.1)
        {
            return Some(id);
        }
    }
    None
}

fn selected_villagers(sim: &Sim, ui: &Ui) -> Vec<SlotId> {
    ui.selection
        .iter()
        .copied()
        .filter(|id| {
            sim.units_render()
                .any(|(uid, ut, _, _)| uid == *id && ut == UnitType::Villager)
        })
        .collect()
}

enum Opponent {
    Bot(Box<Bot>),
    Remote(Box<Remote>),
}

struct Remote {
    session: Session<WsTransport<net::Socket>>,
    consulted_turn: Option<u32>,
    queued_ticks: VecDeque<Vec<PlayerCommand>>,
    fault: Option<String>,
    waiting: bool,
}

impl Remote {
    /// Tries to advance the sim one tick through the session. Returns false
    /// when blocked (waiting on the peer, or faulted) — the caller stops
    /// consuming its tick budget.
    fn advance(
        &mut self,
        sim: &mut Sim,
        pending: &mut Vec<PlayerCommand>,
        prev: &mut std::collections::BTreeMap<u32, Vec2Fx>,
    ) -> bool {
        self.session.pump();
        self.collect_events();
        if self.fault.is_some() {
            self.waiting = false;
            return false;
        }
        let pt = self.session.next_turn();
        if self.consulted_turn != Some(pt) {
            self.consulted_turn = Some(pt);
            self.submit_fitting(pending);
        }
        if self.queued_ticks.is_empty()
            && let Some(step) = self.session.try_step()
        {
            match decode_step(&step) {
                Ok(batch) => {
                    self.queued_ticks.push_back(batch);
                    for _ in 1..self.session.config().turn.ticks_per_turn {
                        self.queued_ticks.push_back(Vec::new());
                    }
                }
                Err(msg) => {
                    self.fail(msg);
                    return false;
                }
            }
        }
        let Some(batch) = self.queued_ticks.pop_front() else {
            self.waiting = true;
            return false;
        };
        self.waiting = false;
        *prev = sim
            .units_render()
            .map(|(id, _, _, p)| (id.index, p))
            .collect();
        sim.tick(&batch);
        let t = sim.tick_count() - 1;
        if t.is_multiple_of(self.session.config().turn.hash_period) {
            self.session.report_hash(t, sim.state_hash());
        }
        true
    }

    /// Submits as many leading commands as fit in one turn payload; the rest
    /// ride the next turn. A local overflow must never end the match — after
    /// a long stall a player's clicks pile up, and dropping the game for it
    /// would punish the wrong side.
    fn submit_fitting(&mut self, pending: &mut Vec<PlayerCommand>) {
        if pending.is_empty() {
            return;
        }
        let mut n = pending.len();
        while n > 0 && !self.session.submit_local(&encode_batch(&pending[..n])) {
            n -= 1;
        }
        // A single command larger than the payload cap can never be sent;
        // the pop ceiling puts this out of reach of honest play.
        pending.drain(..n.max(1));
    }

    fn collect_events(&mut self) {
        for e in self.session.drain_events() {
            match e {
                Event::Desync { tick, ours, theirs } => {
                    self.fail(format!(
                        "DESYNC at tick {tick}: {ours:016x} vs {theirs:016x}"
                    ));
                }
                Event::PeerLeft { .. } => self.fail("opponent left the match".to_string()),
                Event::ProtocolViolation { reason } => {
                    self.fail(format!("protocol violation: {reason}"));
                }
                Event::VersionMismatch { .. } | Event::ConfigMismatch { .. } => {
                    self.fail("build mismatch between peers".to_string());
                }
                Event::Started { .. } | Event::Stalled { .. } => {}
            }
        }
    }

    /// Records the first fault and tells the peer, so an opponent whose own
    /// session is healthy sees PeerLeft instead of stalling forever.
    fn fail(&mut self, reason: String) {
        if self.fault.is_some() {
            return;
        }
        self.fault = Some(reason);
        self.session.leave();
    }
}

/// Merges a turn's per-player payloads into one deterministic batch,
/// refusing payloads that speak for another player.
fn decode_step(step: &lockstep::TurnInputs) -> Result<Vec<PlayerCommand>, String> {
    let mut batch = Vec::new();
    for (p, payload) in &step.inputs {
        if payload.is_empty() {
            continue;
        }
        let cmds =
            decode_batch(payload).map_err(|e| format!("bad payload from player {p}: {e:?}"))?;
        if cmds.iter().any(|c| c.player != *p) {
            return Err(format!("player {p} issued commands for someone else"));
        }
        batch.extend(cmds);
    }
    Ok(batch)
}

fn room_config() -> Option<(String, String)> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let args: Vec<String> = std::env::args().collect();
        let room = args
            .iter()
            .position(|a| a == "--room")
            .and_then(|i| args.get(i + 1))?
            .clone();
        let signal = args
            .iter()
            .position(|a| a == "--signal")
            .and_then(|i| args.get(i + 1))
            .cloned()
            .unwrap_or_else(|| DEFAULT_SIGNAL.to_string());
        Some((room, signal))
    }
    #[cfg(target_arch = "wasm32")]
    {
        let search = net::location_search();
        let mut room = None;
        let mut signal = DEFAULT_SIGNAL.to_string();
        for pair in search.trim_start_matches('?').split('&') {
            if let Some(v) = pair.strip_prefix("room=") {
                room = Some(v.to_string());
            }
            if let Some(v) = pair.strip_prefix("signal=") {
                signal = v.to_string();
            }
        }
        Some((room?, signal))
    }
}

fn center_text(msg: &str, size: u16, color: Color, y: f32) {
    let dims = measure_text(msg, None, size, 1.0);
    draw_text(
        msg,
        (screen_width() - dims.width) / 2.0,
        y,
        f32::from(size),
        color,
    );
}

async fn error_screen(msg: String) -> ! {
    loop {
        clear_background(BLACK);
        center_text(&msg, 32, RED, screen_height() / 2.0);
        next_frame().await
    }
}

async fn join_lobby(
    room: &str,
    signal: &str,
) -> Result<(u8, u64, Session<WsTransport<net::Socket>>), String> {
    let mut transport = net::connect(&format!("{signal}/{room}"));
    loop {
        transport.update();
        if transport.is_dead() {
            return Err(format!("could not join room \"{room}\" at {signal}"));
        }
        if transport.local_player().is_some() && transport.is_paired() {
            break;
        }
        clear_background(BLACK);
        center_text(
            &format!("waiting for opponent - room \"{room}\""),
            32,
            WHITE,
            screen_height() / 2.0,
        );
        next_frame().await;
    }
    let me = transport.local_player().unwrap();
    let mut session = Session::new(
        SessionConfig {
            local_player: me,
            n_players: 2,
            turn: TurnConfig::default(),
            app_version: SIM_VERSION,
            content_hash: data_hash(),
        },
        transport,
    );
    if me == 0 {
        // Seed entropy lives outside the deterministic boundary: the host
        // draws it once and the wire carries it to the guest.
        let seed = (get_time() * 1e9) as u64 ^ 0x9E37_79B9_7F4A_7C15;
        session.start_local(seed);
    }
    loop {
        session.pump();
        for e in session.drain_events() {
            match e {
                Event::VersionMismatch { .. } | Event::ConfigMismatch { .. } => {
                    return Err("build mismatch - one side is stale".to_string());
                }
                Event::PeerLeft { .. } => return Err("opponent left the lobby".to_string()),
                _ => {}
            }
        }
        if let Some(seed) = session.seed() {
            return Ok((me, seed, session));
        }
        clear_background(BLACK);
        center_text("starting...", 32, WHITE, screen_height() / 2.0);
        next_frame().await;
    }
}

#[macroquad::main(window_conf)]
async fn main() {
    // The default wasm hook logs an opaque PanicHookInfo; this one keeps
    // the message and location readable in the browser console.
    std::panic::set_hook(Box::new(|info| error!("{info}")));
    let data = GameData::load();
    let (me, seed, mut opponent) = match room_config() {
        Some((room, signal)) => match join_lobby(&room, &signal).await {
            Ok((me, seed, session)) => (
                me,
                seed,
                Opponent::Remote(Box::new(Remote {
                    session,
                    consulted_turn: None,
                    queued_ticks: VecDeque::new(),
                    fault: None,
                    waiting: false,
                })),
            ),
            Err(msg) => error_screen(msg).await,
        },
        None => (0, 20_260_709, Opponent::Bot(Box::new(Bot::new(1)))),
    };
    let mut sim = Sim::new(SimConfig { seed });
    let terrain_tex = terrain_texture(&sim);
    let mut fog_tex = fog_texture(&sim, me);
    let mut fog_age = 0u32;

    let start = sim
        .buildings_render()
        .find(|(_, bt, pl, _, _)| *bt == BuildingType::TownCenter && *pl == me)
        .map(|(_, _, _, a, _)| vec2(f32::from(a.x), f32::from(a.y)))
        .unwrap();
    let view_tiles = vec2(screen_width(), screen_height() - PANEL_H) / TILE_PX;
    let mut ui = Ui::new(start - view_tiles / 2.0);
    let mut prev: std::collections::BTreeMap<u32, Vec2Fx> = sim
        .units_render()
        .map(|(id, _, _, p)| (id.index, p))
        .collect();
    let mut acc = 0.0f32;

    loop {
        let dt = get_frame_time();
        let view_h = screen_height() - PANEL_H;
        let view_tiles = vec2(screen_width(), view_h) / TILE_PX;

        // camera pan
        let mut pan = vec2(0.0, 0.0);
        if is_key_down(KeyCode::Left) {
            pan.x -= 1.0;
        }
        if is_key_down(KeyCode::Right) {
            pan.x += 1.0;
        }
        if is_key_down(KeyCode::Up) {
            pan.y -= 1.0;
        }
        if is_key_down(KeyCode::Down) {
            pan.y += 1.0;
        }
        ui.cam += pan * CAM_SPEED * dt / TILE_PX;
        ui.cam = ui.cam.clamp(
            vec2(0.0, 0.0),
            vec2(f32::from(MAP_SIDE), f32::from(MAP_SIDE)) - view_tiles,
        );

        let mouse = mouse_position();
        let in_minimap = mouse.0 < MINIMAP_PX && mouse.1 > view_h;
        let in_world = mouse.1 < view_h;
        let w = world_of_mouse(&ui);

        // hotkeys
        if let Some(b) = ui.selected_building {
            let trainable: Vec<UnitType> = sim
                .buildings_render()
                .find(|(id, _, _, _, _)| *id == b)
                .map(|(_, bt, _, _, _)| data.building(bt).trains.clone())
                .unwrap_or_default();
            for (key, ut) in [
                (KeyCode::Q, trainable.first().copied()),
                (KeyCode::W, trainable.get(1).copied()),
                (KeyCode::E, trainable.get(2).copied()),
                (KeyCode::R, trainable.get(3).copied()),
            ] {
                if let Some(unit) = ut
                    && is_key_pressed(key)
                {
                    ui.pending.push(PlayerCommand {
                        player: me,
                        kind: CommandKind::Train { building: b, unit },
                    });
                }
            }
            if is_key_pressed(KeyCode::A) {
                ui.pending.push(PlayerCommand {
                    player: me,
                    kind: CommandKind::AgeUp { building: b },
                });
            }
        }
        if !selected_villagers(&sim, &ui).is_empty() {
            for (key, bt) in [
                (KeyCode::Q, BuildingType::House),
                (KeyCode::W, BuildingType::Barracks),
                (KeyCode::E, BuildingType::Mill),
                (KeyCode::R, BuildingType::ArcheryRange),
                (KeyCode::T, BuildingType::Tower),
            ] {
                if is_key_pressed(key) {
                    ui.build_mode = Some(bt);
                }
            }
        }
        if is_key_pressed(KeyCode::A) && !ui.selection.is_empty() {
            ui.attack_move_mode = true;
        }
        if is_key_pressed(KeyCode::Escape) {
            ui.build_mode = None;
            ui.attack_move_mode = false;
        }
        if is_key_pressed(KeyCode::S) {
            ui.pending.push(PlayerCommand {
                player: me,
                kind: CommandKind::Stop {
                    units: ui.selection.clone(),
                },
            });
        }
        for (key, g) in [
            (KeyCode::Key1, 0usize),
            (KeyCode::Key2, 1),
            (KeyCode::Key3, 2),
            (KeyCode::Key4, 3),
        ] {
            if is_key_pressed(key) {
                if is_key_down(KeyCode::LeftControl) || is_key_down(KeyCode::RightControl) {
                    ui.groups[g] = ui.selection.clone();
                } else if !ui.groups[g].is_empty() {
                    ui.selection = ui.groups[g].clone();
                    ui.selected_building = None;
                }
            }
        }

        // mouse
        if is_mouse_button_pressed(MouseButton::Left) {
            if in_minimap {
                let scale = MINIMAP_PX / f32::from(MAP_SIDE);
                let target = vec2(mouse.0 / scale, (mouse.1 - view_h) / scale);
                ui.cam = (target - view_tiles / 2.0).clamp(
                    vec2(0.0, 0.0),
                    vec2(f32::from(MAP_SIDE), f32::from(MAP_SIDE)) - view_tiles,
                );
            } else if in_world {
                if let Some(bt) = ui.build_mode {
                    let anchor = (w.x.floor() as u16, w.y.floor() as u16);
                    ui.pending.push(PlayerCommand {
                        player: me,
                        kind: CommandKind::Build {
                            units: selected_villagers(&sim, &ui),
                            building: bt,
                            anchor,
                        },
                    });
                    ui.build_mode = None;
                } else if ui.attack_move_mode {
                    if !ui.selection.is_empty() {
                        ui.pending.push(PlayerCommand {
                            player: me,
                            kind: CommandKind::AttackMove {
                                units: ui.selection.clone(),
                                target: Vec2Fx::new(Fx::from_num(w.x), Fx::from_num(w.y)),
                            },
                        });
                    }
                    ui.attack_move_mode = false;
                } else {
                    ui.drag_start = Some(vec2(mouse.0, mouse.1));
                }
            }
        }
        if is_mouse_button_released(MouseButton::Left)
            && let Some(start_px) = ui.drag_start.take()
        {
            {
                let end_px = vec2(mouse.0, mouse.1);
                if (end_px - start_px).length() > 6.0 {
                    let a = start_px.min(end_px) / TILE_PX + ui.cam;
                    let b = start_px.max(end_px) / TILE_PX + ui.cam;
                    ui.selection = sim
                        .units_render()
                        .filter(|(_, _, pl, pos)| {
                            let p = fxv(*pos);
                            *pl == me && p.x >= a.x && p.x <= b.x && p.y >= a.y && p.y <= b.y
                        })
                        .map(|(id, _, _, _)| id)
                        .collect();
                    ui.selected_building = None;
                } else if in_world {
                    if let Some(id) = own_unit_at(&sim, me, w) {
                        ui.selection = vec![id];
                        ui.selected_building = None;
                    } else if let Some(b) = own_building_at(&sim, &data, me, w) {
                        ui.selected_building = Some(b);
                        ui.selection.clear();
                    } else {
                        ui.selection.clear();
                        ui.selected_building = None;
                    }
                }
            }
        }
        if is_mouse_button_pressed(MouseButton::Right) && in_world {
            ui.attack_move_mode = false;
            if let Some(b) = ui.selected_building {
                ui.pending.push(PlayerCommand {
                    player: me,
                    kind: CommandKind::SetRally {
                        building: b,
                        target: Vec2Fx::new(Fx::from_num(w.x), Fx::from_num(w.y)),
                    },
                });
            } else if !ui.selection.is_empty() {
                let kind = if let Some(target) = enemy_at(&sim, &data, me, w) {
                    CommandKind::Attack {
                        units: ui.selection.clone(),
                        target,
                    }
                } else {
                    let (tx, ty) = (w.x.floor() as u16, w.y.floor() as u16);
                    let on_resource = tx < MAP_SIDE && ty < MAP_SIDE && sim.resource_at(tx, ty) > 0;
                    let villagers = selected_villagers(&sim, &ui);
                    if on_resource && !villagers.is_empty() {
                        CommandKind::Gather {
                            units: villagers,
                            tile: (tx, ty),
                        }
                    } else {
                        CommandKind::Move {
                            units: ui.selection.clone(),
                            target: Vec2Fx::new(Fx::from_num(w.x), Fx::from_num(w.y)),
                        }
                    }
                };
                ui.pending.push(PlayerCommand { player: me, kind });
            }
        }

        // sim step
        acc = (acc + dt).min(MAX_PENDING_TIME);
        while acc >= TICK_DT {
            let ticked = match &mut opponent {
                Opponent::Bot(bot) => {
                    prev = sim
                        .units_render()
                        .map(|(id, _, _, p)| (id.index, p))
                        .collect();
                    let mut batch = std::mem::take(&mut ui.pending);
                    batch.extend(bot.act(&sim));
                    sim.tick(&batch);
                    true
                }
                Opponent::Remote(r) => r.advance(&mut sim, &mut ui.pending, &mut prev),
            };
            if !ticked {
                break;
            }
            acc -= TICK_DT;
            fog_age += 1;
        }
        let alpha = acc / TICK_DT;
        if fog_age >= 5 {
            fog_tex = fog_texture(&sim, me);
            fog_age = 0;
        }

        // ---- render ----
        clear_background(BLACK);
        let cam_px = ui.cam * TILE_PX;
        let map_px = f32::from(MAP_SIDE) * TILE_PX;
        draw_texture_ex(
            &terrain_tex,
            -cam_px.x,
            -cam_px.y,
            WHITE,
            DrawTextureParams {
                dest_size: Some(vec2(map_px, map_px)),
                ..Default::default()
            },
        );

        for (id, bt, pl, a, hp) in sim.buildings_render() {
            if !sim.is_explored(me, a.x, a.y) {
                continue;
            }
            let fp = data.building(bt).footprint;
            let px = vec2(f32::from(a.x), f32::from(a.y)) * TILE_PX - cam_px;
            let size = vec2(f32::from(fp.0), f32::from(fp.1)) * TILE_PX;
            let mut color = PLAYER_COLORS[usize::from(pl)];
            if sim.building_complete(id) == Some(false) {
                color.a = 0.5;
            }
            draw_rectangle(px.x, px.y, size.x, size.y, color);
            draw_rectangle_lines(px.x, px.y, size.x, size.y, 2.0, DARKGRAY);
            let max_hp = data.building(bt).hp;
            if hp < max_hp {
                let frac = hp as f32 / max_hp as f32;
                draw_rectangle(px.x, px.y - 4.0, size.x * frac, 3.0, GREEN);
            }
            if ui.selected_building == Some(id) {
                draw_rectangle_lines(
                    px.x - 2.0,
                    px.y - 2.0,
                    size.x + 4.0,
                    size.y + 4.0,
                    2.0,
                    WHITE,
                );
            }
        }

        for (id, ut, pl, pos) in sim.units_render() {
            let (tx, ty) = tile_of(pos);
            if pl != me && !sim.is_visible(me, tx, ty) {
                continue;
            }
            let p0 = prev.get(&id.index).map(|p| fxv(*p)).unwrap_or(fxv(pos));
            let p = p0.lerp(fxv(pos), alpha) * TILE_PX - cam_px;
            let r = if ut == UnitType::Ram { 4.0 } else { 3.0 };
            if ui.selection.contains(&id) {
                draw_circle_lines(p.x, p.y, r + 2.0, 1.5, WHITE);
            }
            draw_circle(p.x, p.y, r, PLAYER_COLORS[usize::from(pl)]);
            if ut == UnitType::Villager {
                draw_circle(p.x, p.y, 1.2, DARKBROWN);
            }
        }

        draw_texture_ex(
            &fog_tex,
            -cam_px.x,
            -cam_px.y,
            WHITE,
            DrawTextureParams {
                dest_size: Some(vec2(map_px, map_px)),
                ..Default::default()
            },
        );

        // build ghost
        if let Some(bt) = ui.build_mode {
            let fp = data.building(bt).footprint;
            let anchor = vec2(w.x.floor(), w.y.floor());
            let ok = (0..fp.1).all(|dy| {
                (0..fp.0).all(|dx| {
                    let x = anchor.x as u16 + dx;
                    let y = anchor.y as u16 + dy;
                    x < MAP_SIDE
                        && y < MAP_SIDE
                        && sim.terrain().tile(x, y) == Tile::Grass
                        && !sim.nav_blocked(x, y)
                })
            });
            let px = anchor * TILE_PX - cam_px;
            let size = vec2(f32::from(fp.0), f32::from(fp.1)) * TILE_PX;
            let color = if ok {
                Color::from_rgba(80, 220, 80, 120)
            } else {
                Color::from_rgba(220, 60, 60, 120)
            };
            draw_rectangle(px.x, px.y, size.x, size.y, color);
        }

        // attack-move cursor
        if ui.attack_move_mode && in_world {
            let m = vec2(mouse.0, mouse.1);
            draw_circle_lines(m.x, m.y, 7.0, 1.5, Color::from_rgba(220, 60, 60, 220));
            draw_line(m.x - 10.0, m.y, m.x + 10.0, m.y, 1.0, RED);
            draw_line(m.x, m.y - 10.0, m.x, m.y + 10.0, 1.0, RED);
        }

        // selection drag box
        if let Some(s) = ui.drag_start {
            let m = vec2(mouse.0, mouse.1);
            let a = s.min(m);
            let sz = (s - m).abs();
            draw_rectangle_lines(a.x, a.y, sz.x, sz.y, 1.5, WHITE);
        }

        // ---- panel ----
        draw_rectangle(
            0.0,
            view_h,
            screen_width(),
            PANEL_H,
            Color::from_rgba(16, 16, 20, 255),
        );
        let scale = MINIMAP_PX / f32::from(MAP_SIDE);
        draw_texture_ex(
            &terrain_tex,
            0.0,
            view_h,
            WHITE,
            DrawTextureParams {
                dest_size: Some(vec2(MINIMAP_PX, MINIMAP_PX * 0.55)),
                ..Default::default()
            },
        );
        for (_, _, pl, pos) in sim.units_render() {
            let (tx, ty) = tile_of(pos);
            if pl == me || sim.is_visible(me, tx, ty) {
                let p = fxv(pos);
                draw_rectangle(
                    p.x * scale,
                    view_h + p.y * scale * 0.55,
                    2.0,
                    2.0,
                    PLAYER_COLORS[usize::from(pl)],
                );
            }
        }
        draw_rectangle_lines(
            ui.cam.x * scale,
            view_h + ui.cam.y * scale * 0.55,
            view_tiles.x * scale,
            view_tiles.y * scale * 0.55,
            1.0,
            WHITE,
        );

        let ps = sim.player(me);
        let hud = format!(
            "food {}   wood {}   pop {}/{}   age {}",
            ps.food,
            ps.wood,
            ps.pop_used,
            ps.pop_cap.min(data.rules.pop_ceiling),
            ps.age
        );
        draw_text(hud, MINIMAP_PX + 16.0, view_h + 24.0, 22.0, WHITE);
        let help = if ui.selected_building.is_some() {
            "Q/W/E/R train   A age up   right-click rally"
        } else if !selected_villagers(&sim, &ui).is_empty() {
            "right-click move/gather   Q house W barracks E mill R range T tower   S stop"
        } else if !ui.selection.is_empty() {
            "right-click move/attack   A attack-move   S stop   ctrl+1-4 group"
        } else {
            "left-click/drag select   1-4 recall group   arrows pan"
        };
        draw_text(help, MINIMAP_PX + 16.0, view_h + 50.0, 18.0, GRAY);
        draw_text(
            format!("tick {}   hash {:016x}", sim.tick_count(), sim.state_hash()),
            MINIMAP_PX + 16.0,
            view_h + 74.0,
            16.0,
            DARKGRAY,
        );

        if let Opponent::Remote(r) = &opponent {
            if let Some(msg) = &r.fault {
                center_text(msg, 32, RED, view_h / 2.0 - 60.0);
            } else if r.waiting {
                center_text("waiting for opponent...", 22, GRAY, 30.0);
            }
        }

        if let Some(result) = sim.result() {
            let msg = match result {
                MatchResult::Winner(p) if p == me => "VICTORY",
                MatchResult::Winner(_) => "DEFEAT",
                MatchResult::Draw => "DRAW",
            };
            let dims = measure_text(msg, None, 64, 1.0);
            draw_text(
                msg,
                (screen_width() - dims.width) / 2.0,
                view_h / 2.0,
                64.0,
                if msg == "VICTORY" { GOLD } else { RED },
            );
        }

        next_frame().await
    }
}

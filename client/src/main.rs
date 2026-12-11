mod objectives;

use std::collections::VecDeque;

use bots::{Bot, BotProfile};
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
const MINIMAP_PX: f32 = 100.0;
const PANEL_H: f32 = 116.0;
const BTN: f32 = 36.0;
const DEFAULT_SIGNAL: &str = "ws://127.0.0.1:9345";

const VILLAGER_HELP: &str = "right-click move/gather/resume build   Q house W barracks E mill R range T tower F farm G wall";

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
    zoom: f32,
    selected_resource: Option<(u16, u16)>,
    pending: Vec<PlayerCommand>,
    show_debug: bool,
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
            zoom: 1.0,
            selected_resource: None,
            pending: Vec::new(),
            show_debug: false,
        }
    }
}

/// Sub-pixels per tile: enough for a tree, a berry bush or a wave to read
/// as what it is. Rebuilt periodically so depleted resources fade to ground.
const TERRAIN_SUB: u32 = 4;

fn terrain_texture(sim: &Sim) -> Texture2D {
    let side = u32::from(MAP_SIDE) * TERRAIN_SUB;
    let mut img = Image::gen_image_color(side as u16, side as u16, BLACK);
    let grass_a = Color::from_rgba(46, 58, 38, 255);
    let grass_b = Color::from_rgba(42, 53, 35, 255);
    let canopy = Color::from_rgba(18, 38, 18, 255);
    let trunk = Color::from_rgba(72, 52, 30, 255);
    let bush = Color::from_rgba(28, 46, 26, 255);
    let berry = Color::from_rgba(205, 60, 92, 255);
    let water = Color::from_rgba(30, 52, 92, 255);
    let wave = Color::from_rgba(52, 80, 128, 255);
    for y in 0..u32::from(MAP_SIDE) {
        for x in 0..u32::from(MAP_SIDE) {
            let tile = sim.terrain().tile(x as u16, y as u16);
            let alive = sim.resource_at(x as u16, y as u16) > 0;
            let base = match tile {
                Tile::Water => water,
                Tile::Forest if alive => Color::from_rgba(30, 46, 28, 255),
                _ if (x + y) % 2 == 0 => grass_a,
                _ => grass_b,
            };
            let (px, py) = (x * TERRAIN_SUB, y * TERRAIN_SUB);
            for sy in 0..TERRAIN_SUB {
                for sx in 0..TERRAIN_SUB {
                    img.set_pixel(px + sx, py + sy, base);
                }
            }
            match tile {
                Tile::Forest if alive => {
                    for (sx, sy) in [
                        (1, 0),
                        (2, 0),
                        (0, 1),
                        (1, 1),
                        (2, 1),
                        (3, 1),
                        (1, 2),
                        (2, 2),
                    ] {
                        img.set_pixel(px + sx, py + sy, canopy);
                    }
                    img.set_pixel(px + 1, py + 3, trunk);
                    img.set_pixel(px + 2, py + 3, trunk);
                }
                Tile::Berries if alive => {
                    for (sx, sy) in [(1, 1), (2, 1), (1, 2), (2, 2), (0, 2), (3, 2)] {
                        img.set_pixel(px + sx, py + sy, bush);
                    }
                    img.set_pixel(px + 1, py + 1, berry);
                    img.set_pixel(px + 2, py + 2, berry);
                    img.set_pixel(px + 3, py + 1, berry);
                }
                Tile::Water => {
                    let off = (x % 2) * 2;
                    img.set_pixel(px + off, py + 1, wave);
                    img.set_pixel(px + (off + 1).min(3), py + 1, wave);
                }
                _ => {}
            }
        }
    }
    let tex = Texture2D::from_image(&img);
    tex.set_filter(FilterMode::Nearest);
    tex
}

/// One identifying mark per building type, drawn over the base rectangle.
fn building_glyph(bt: BuildingType, px: Vec2, size: Vec2, z: f32) {
    let dark = Color::from_rgba(24, 22, 20, 220);
    let light = Color::from_rgba(245, 240, 225, 235);
    let c = px + size / 2.0;
    match bt {
        BuildingType::TownCenter => {
            draw_triangle(
                vec2(px.x + 2.0 * z, c.y - 2.0 * z),
                vec2(px.x + size.x - 2.0 * z, c.y - 2.0 * z),
                vec2(c.x, px.y + 2.0 * z),
                dark,
            );
            draw_rectangle(
                c.x - 3.0 * z,
                px.y + size.y - 9.0 * z,
                6.0 * z,
                8.0 * z,
                dark,
            );
        }
        BuildingType::House => {
            draw_triangle(
                vec2(px.x + 1.5 * z, c.y + 2.0 * z),
                vec2(px.x + size.x - 1.5 * z, c.y + 2.0 * z),
                vec2(c.x, px.y + 1.5 * z),
                dark,
            );
        }
        BuildingType::Barracks => {
            draw_line(
                px.x + 4.0 * z,
                px.y + size.y - 5.0 * z,
                px.x + size.x - 5.0 * z,
                px.y + 4.0 * z,
                2.5 * z,
                light,
            );
            draw_line(
                px.x + 4.0 * z,
                px.y + 4.0 * z,
                px.x + size.x - 5.0 * z,
                px.y + size.y - 5.0 * z,
                2.5 * z,
                dark,
            );
        }
        BuildingType::ArcheryRange => {
            draw_circle(c.x, c.y, size.x * 0.30, light);
            draw_circle(c.x, c.y, size.x * 0.19, Color::from_rgba(200, 60, 60, 255));
            draw_circle(c.x, c.y, size.x * 0.08, light);
        }
        BuildingType::Tower => {
            for i in 0..3 {
                let bx = px.x + 2.0 * z + i as f32 * (size.x - 7.0 * z) / 2.0;
                draw_rectangle(bx, px.y + 1.5 * z, 3.0 * z, 3.5 * z, dark);
            }
            draw_rectangle_lines(
                px.x + 3.0 * z,
                px.y + 6.5 * z,
                size.x - 6.0 * z,
                size.y - 8.5 * z,
                1.5 * z,
                dark,
            );
        }
        BuildingType::Farm => {
            for k in 0..3 {
                let y = px.y + size.y * (0.28 + 0.22 * k as f32);
                draw_line(px.x + 3.0 * z, y, px.x + size.x - 3.0 * z, y, 1.5 * z, dark);
            }
        }
        BuildingType::Mill => {
            let r = size.x * 0.42;
            // Turning sails: the one animation in the scene, and it says
            // "this building processes something".
            let spin = get_time() as f32 * 0.9;
            for k in 0..4 {
                let a = spin + k as f32 * std::f32::consts::FRAC_PI_2;
                draw_line(
                    c.x,
                    c.y,
                    c.x + a.cos() * r,
                    c.y + a.sin() * r,
                    2.5 * z,
                    light,
                );
            }
            draw_circle(c.x, c.y, 2.2 * z, dark);
        }
        BuildingType::Wall => {
            draw_rectangle(
                px.x + 1.0 * z,
                px.y + 1.0 * z,
                size.x - 2.0 * z,
                size.y - 2.0 * z,
                dark,
            );
            for k in 1..3 {
                let y = px.y + size.y * (k as f32 / 3.0);
                draw_line(
                    px.x + 1.0 * z,
                    y,
                    px.x + size.x - 1.0 * z,
                    y,
                    0.8 * z,
                    light,
                );
            }
        }
    }
}

/// What the cursor is over, for the tooltip: visible units first (they sit
/// on top), then explored buildings.
fn hover_label(sim: &Sim, data: &GameData, me: u8, w: Vec2) -> Option<String> {
    let mut best: Option<(f32, UnitType)> = None;
    for (_, ut, pl, pos) in sim.units_render() {
        let (tx, ty) = tile_of(pos);
        if pl != me && !sim.is_visible(me, tx, ty) {
            continue;
        }
        let d = (fxv(pos) - w).length();
        if d < 0.9 && best.is_none_or(|(bd, _)| d < bd) {
            best = Some((d, ut));
        }
    }
    if let Some((_, ut)) = best {
        return Some(format!("{ut:?}"));
    }
    for (id, bt, _, a, _) in sim.buildings_render() {
        if !sim.is_explored(me, a.x, a.y) {
            continue;
        }
        let fp = data.building(bt).footprint;
        if w.x >= f32::from(a.x)
            && w.x < f32::from(a.x + fp.0)
            && w.y >= f32::from(a.y)
            && w.y < f32::from(a.y + fp.1)
        {
            let site = sim.building_complete(id) == Some(false);
            return Some(if site {
                format!("{bt:?} (building)")
            } else {
                format!("{bt:?}")
            });
        }
    }
    let (tx, ty) = (w.x.floor() as u16, w.y.floor() as u16);
    if tx < MAP_SIDE && ty < MAP_SIDE && sim.is_explored(me, tx, ty) {
        let left = sim.resource_at(tx, ty);
        if left > 0 {
            let name = match sim.terrain().tile(tx, ty) {
                Tile::Forest => "Forest",
                Tile::Berries => "Berries",
                _ => return None,
            };
            return Some(format!("{name} ({left})"));
        }
    }
    None
}

const STEEL: Color = Color::new(0.88, 0.90, 0.93, 1.0);
const WOOD: Color = Color::new(0.55, 0.39, 0.21, 1.0);

/// Mounted units: capsule body, neck, head, legs. The rider (darker) is
/// what separates cavalry from a scout at a glance.
fn horse(p: Vec2, s: f32, color: Color, rider: bool) {
    draw_circle(p.x - 2.0 * s, p.y + 0.4 * s, 2.2 * s, color);
    draw_circle(p.x + 1.4 * s, p.y + 0.4 * s, 2.2 * s, color);
    draw_rectangle(p.x - 2.0 * s, p.y - 1.8 * s, 3.4 * s, 4.4 * s, color);
    draw_line(
        p.x + 2.2 * s,
        p.y - 0.4 * s,
        p.x + 3.9 * s,
        p.y - 3.0 * s,
        1.8 * s,
        color,
    );
    draw_circle(p.x + 4.2 * s, p.y - 3.2 * s, 1.3 * s, color);
    draw_line(
        p.x - 2.8 * s,
        p.y + 1.8 * s,
        p.x - 2.8 * s,
        p.y + 3.8 * s,
        1.1 * s,
        color,
    );
    draw_line(
        p.x + 2.2 * s,
        p.y + 1.8 * s,
        p.x + 2.2 * s,
        p.y + 3.8 * s,
        1.1 * s,
        color,
    );
    if rider {
        let dark = Color::new(color.r * 0.45, color.g * 0.45, color.b * 0.45, 1.0);
        draw_circle(p.x - 0.6 * s, p.y - 3.2 * s, 1.7 * s, dark);
    }
}

/// Every unit carries the tool of its trade: pick, sword and shield, spear,
/// bow, mount, battering log.
fn unit_marker(ut: UnitType, p: Vec2, color: Color, z: f32) {
    match ut {
        UnitType::Villager => {
            draw_circle(p.x, p.y, 2.8 * z, color);
            draw_line(
                p.x + 0.4 * z,
                p.y + 2.2 * z,
                p.x + 3.6 * z,
                p.y - 3.0 * z,
                1.2 * z,
                WOOD,
            );
            draw_line(
                p.x + 2.4 * z,
                p.y - 3.6 * z,
                p.x + 5.0 * z,
                p.y - 1.8 * z,
                1.6 * z,
                STEEL,
            );
        }
        UnitType::Scout => horse(p, 0.85 * z, color, false),
        UnitType::Militia => {
            draw_rectangle(p.x - 3.0 * z, p.y - 2.6 * z, 5.2 * z, 5.2 * z, color);
            draw_line(
                p.x + 0.8 * z,
                p.y + 2.4 * z,
                p.x + 4.6 * z,
                p.y - 4.2 * z,
                1.4 * z,
                STEEL,
            );
            draw_line(
                p.x + 1.2 * z,
                p.y - 2.2 * z,
                p.x + 3.8 * z,
                p.y - 0.4 * z,
                1.2 * z,
                WOOD,
            );
        }
        UnitType::Spearman => {
            draw_circle(p.x - 0.5 * z, p.y + 0.5 * z, 2.6 * z, color);
            draw_line(
                p.x - 3.8 * z,
                p.y + 4.2 * z,
                p.x + 4.0 * z,
                p.y - 3.6 * z,
                1.2 * z,
                WOOD,
            );
            draw_poly(p.x + 4.6 * z, p.y - 4.2 * z, 3, 1.9 * z, -45.0, STEEL);
        }
        UnitType::Archer => {
            draw_circle(p.x - 0.8 * z, p.y, 2.6 * z, color);
            let r = 4.6 * z;
            let mut prev: Option<Vec2> = None;
            for k in 0..=4 {
                let a = (-58.0_f32 + k as f32 * 29.0).to_radians();
                let q = vec2(p.x + a.cos() * r, p.y + a.sin() * r);
                if let Some(pr) = prev {
                    draw_line(pr.x, pr.y, q.x, q.y, 1.3 * z, WOOD);
                }
                prev = Some(q);
            }
            let a0 = (-58.0_f32).to_radians();
            let a1 = (58.0_f32).to_radians();
            draw_line(
                p.x + a0.cos() * r,
                p.y + a0.sin() * r,
                p.x + a1.cos() * r,
                p.y + a1.sin() * r,
                0.8 * z,
                STEEL,
            );
        }
        UnitType::Cavalry => horse(p, 1.15 * z, color, true),
        UnitType::Ram => {
            draw_rectangle(p.x - 5.0 * z, p.y - 1.2 * z, 10.0 * z, 2.6 * z, WOOD);
            draw_circle(p.x + 5.0 * z, p.y + 0.1 * z, 1.5 * z, STEEL);
            draw_line(
                p.x - 4.2 * z,
                p.y + 1.4 * z,
                p.x - 1.2 * z,
                p.y - 4.2 * z,
                1.3 * z,
                color,
            );
            draw_line(
                p.x - 1.2 * z,
                p.y - 4.2 * z,
                p.x + 1.8 * z,
                p.y + 1.4 * z,
                1.3 * z,
                color,
            );
        }
    }
}

fn unit_radius(ut: UnitType) -> f32 {
    match ut {
        UnitType::Ram => 5.5,
        UnitType::Cavalry => 5.5,
        UnitType::Scout => 4.5,
        UnitType::Archer | UnitType::Spearman => 4.0,
        _ => 3.4,
    }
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
    vec2(mx, my) / (TILE_PX * ui.zoom) + ui.cam
}

fn minimap_pos(tile_x: f32, tile_y: f32, view_h: f32) -> (f32, f32) {
    let scale = MINIMAP_PX / f32::from(MAP_SIDE);
    (tile_x * scale, view_h + tile_y * scale)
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

/// The anchor of a farm whose footprint the cursor is over, if the tile is
/// explored and the farm still has food. Any owner — enemy farms are fair
/// game to raid.
fn farm_at(sim: &Sim, data: &GameData, w: Vec2) -> Option<(u16, u16)> {
    for (_, bt, _, a, _) in sim.buildings_render() {
        if bt != BuildingType::Farm {
            continue;
        }
        let fp = data.building(bt).footprint;
        if w.x >= f32::from(a.x)
            && w.x < f32::from(a.x + fp.0)
            && w.y >= f32::from(a.y)
            && w.y < f32::from(a.y + fp.1)
            && sim.resource_at(a.x, a.y) > 0
        {
            return Some((a.x, a.y));
        }
    }
    None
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

#[derive(Clone, Copy)]
enum PanelAction {
    Build(BuildingType),
    Train(SlotId, UnitType),
    AgeUp(SlotId),
    Stop,
    AttackMove,
    Ungarrison(SlotId),
}

struct PanelButton {
    x: f32,
    action: PanelAction,
    hotkey: char,
    enabled: bool,
    label: String,
}

fn cost_label(name: &str, food: u32, wood: u32) -> String {
    match (food, wood) {
        (0, 0) => name.to_string(),
        (f, 0) => format!("{name} - {f} food"),
        (0, w) => format!("{name} - {w} wood"),
        (f, w) => format!("{name} - {f} food {w} wood"),
    }
}

/// The clickable actions for the current selection; mirrors the hotkeys.
fn panel_buttons(sim: &Sim, data: &GameData, me: u8, ui: &Ui) -> Vec<PanelButton> {
    let ps = sim.player(me);
    let mut out: Vec<PanelButton> = Vec::new();
    if let Some(b) = ui.selected_building {
        let Some((_, bt, ..)) = sim.buildings_render().find(|(id, ..)| *id == b) else {
            return out;
        };
        if sim.building_complete(b) == Some(true) {
            let keys = ['Q', 'W', 'E', 'R'];
            for (i, ut) in data.building(bt).trains.iter().take(4).enumerate() {
                let st = data.unit(*ut);
                out.push(PanelButton {
                    x: 0.0,
                    action: PanelAction::Train(b, *ut),
                    hotkey: keys[i],
                    enabled: ps.age >= st.age && ps.food >= st.cost_food && ps.wood >= st.cost_wood,
                    label: cost_label(&format!("{ut:?}"), st.cost_food, st.cost_wood),
                });
            }
            if bt == BuildingType::TownCenter && ps.age == 1 {
                out.push(PanelButton {
                    x: 0.0,
                    action: PanelAction::AgeUp(b),
                    hotkey: 'A',
                    enabled: ps.food >= data.rules.age2_cost_food,
                    label: cost_label("Age II", data.rules.age2_cost_food, 0),
                });
            }
            if data.building(bt).garrison_capacity > 0 {
                out.push(PanelButton {
                    x: 0.0,
                    action: PanelAction::Ungarrison(b),
                    hotkey: 'U',
                    enabled: sim.building_garrison(b).unwrap_or(0) > 0,
                    label: "Ungarrison".to_string(),
                });
            }
        }
    } else if !ui.selection.is_empty() {
        if !selected_villagers(sim, ui).is_empty() {
            let builds = [
                (BuildingType::House, 'Q'),
                (BuildingType::Barracks, 'W'),
                (BuildingType::Mill, 'E'),
                (BuildingType::ArcheryRange, 'R'),
                (BuildingType::Tower, 'T'),
                (BuildingType::Farm, 'F'),
                (BuildingType::Wall, 'G'),
            ];
            for (bt, key) in builds {
                let st = data.building(bt);
                out.push(PanelButton {
                    x: 0.0,
                    action: PanelAction::Build(bt),
                    hotkey: key,
                    enabled: ps.age >= st.age && ps.wood >= st.cost_wood,
                    label: cost_label(&format!("{bt:?}"), 0, st.cost_wood),
                });
            }
        }
        out.push(PanelButton {
            x: 0.0,
            action: PanelAction::AttackMove,
            hotkey: 'A',
            enabled: true,
            label: "Attack-move".to_string(),
        });
        out.push(PanelButton {
            x: 0.0,
            action: PanelAction::Stop,
            hotkey: 'S',
            enabled: true,
            label: "Stop".to_string(),
        });
    }
    for (i, b) in out.iter_mut().enumerate() {
        b.x = MINIMAP_PX + 16.0 + i as f32 * (BTN + 6.0);
    }
    out
}

/// Three panel lines describing the current selection: what it is, its
/// health, and what it is doing or holding.
fn panel_info(sim: &Sim, data: &GameData, ui: &Ui) -> (String, String, String) {
    if let Some(b) = ui.selected_building {
        let Some((_, bt, ..)) = sim.buildings_render().find(|(id, ..)| *id == b) else {
            return Default::default();
        };
        let hp = sim.building_hp(b).unwrap_or(0);
        let cap = data.building(bt).garrison_capacity;
        let l2 = if cap > 0 {
            format!(
                "hp {hp}/{}   garrison {}/{cap}",
                data.building(bt).hp,
                sim.building_garrison(b).unwrap_or(0)
            )
        } else {
            format!("hp {hp}/{}", data.building(bt).hp)
        };
        let l3 = if sim.building_complete(b) == Some(false) {
            "under construction".to_string()
        } else if let Some(Some(t)) = sim.building_researching(b) {
            format!("researching age II: {}s", t / TICK_RATE + 1)
        } else {
            match sim.building_queue(b) {
                Some(q) if !q.is_empty() => {
                    let (ut, t) = q[0];
                    format!("training {ut:?} {}s   queue {}", t / TICK_RATE + 1, q.len())
                }
                _ => String::new(),
            }
        };
        return (format!("{bt:?}"), l2, l3);
    }
    if let Some((tx, ty)) = ui.selected_resource {
        let left = sim.resource_at(tx, ty);
        let (name, kind) = match sim.terrain().tile(tx, ty) {
            Tile::Forest => ("Forest", "wood"),
            Tile::Berries => ("Berries", "food"),
            _ => return Default::default(),
        };
        return (
            name.to_string(),
            format!("{left} {kind} left"),
            String::new(),
        );
    }
    let live: Vec<_> = ui
        .selection
        .iter()
        .filter_map(|id| {
            sim.units_render()
                .find(|(uid, ..)| uid == id)
                .map(|(_, ut, ..)| (*id, ut))
        })
        .collect();
    match live.as_slice() {
        [] => Default::default(),
        [(id, ut)] => {
            let hp = sim.unit_hp(*id).unwrap_or(0);
            let l2 = format!("hp {hp}/{}", data.unit(*ut).hp);
            let carried = sim.unit_carried(*id).filter(|(_, n)| *n > 0);
            let l3 = if let Some((kind, n)) = carried {
                let k = match kind {
                    sim_data::ResourceKind::Food => "food",
                    sim_data::ResourceKind::Wood => "wood",
                };
                format!("carrying {n} {k}")
            } else {
                match sim.unit_task(*id) {
                    Some(sim_core::sim::Task::Gather { .. }) => "gathering".to_string(),
                    Some(sim_core::sim::Task::DropOff { .. }) => "returning".to_string(),
                    Some(sim_core::sim::Task::Build { .. }) => "building".to_string(),
                    _ if sim.unit_is_idle(*id) == Some(true) => "idle".to_string(),
                    _ => String::new(),
                }
            };
            (format!("{ut:?}"), l2, l3)
        }
        many => {
            let mut counts = [0usize; sim_data::N_UNIT_TYPES];
            for (_, ut) in many {
                counts[usize::from(ut.as_u8())] += 1;
            }
            let comp = sim_data::UNIT_TYPES
                .iter()
                .zip(counts)
                .filter(|(_, n)| *n > 0)
                .map(|(ut, n)| format!("{n} {ut:?}"))
                .collect::<Vec<_>>()
                .join("  ");
            (format!("{} units", many.len()), comp, String::new())
        }
    }
}

/// ?debug=1 in the browser query string enables the dev HUD line (tick and
/// state hash) at startup; F3 toggles it at runtime either way.
#[cfg(any(target_arch = "wasm32", test))]
fn debug_flag(search: &str) -> bool {
    search
        .trim_start_matches('?')
        .split('&')
        .any(|p| p == "debug=1")
}

/// An explicit seed makes a map reproducible: --seed N natively, ?seed=N in
/// the browser. Without one, solo games and hosted matches roll a fresh map.
fn seed_config() -> Option<u64> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let args: Vec<String> = std::env::args().collect();
        args.iter()
            .position(|a| a == "--seed")
            .and_then(|i| args.get(i + 1))
            .and_then(|v| v.parse().ok())
    }
    #[cfg(target_arch = "wasm32")]
    {
        net::location_search()
            .trim_start_matches('?')
            .split('&')
            .find_map(|pair| pair.strip_prefix("seed=").and_then(|v| v.parse().ok()))
    }
}

/// --bot easy|normal|hard natively, ?bot= in the browser.
fn bot_config() -> (BotProfile, &'static str) {
    let name;
    #[cfg(not(target_arch = "wasm32"))]
    {
        let args: Vec<String> = std::env::args().collect();
        name = args
            .iter()
            .position(|a| a == "--bot")
            .and_then(|i| args.get(i + 1))
            .cloned();
    }
    #[cfg(target_arch = "wasm32")]
    {
        name = net::location_search()
            .trim_start_matches('?')
            .split('&')
            .find_map(|pair| pair.strip_prefix("bot=").map(str::to_string));
    }
    match name.as_deref() {
        Some("easy") => (BotProfile::EASY, "easy"),
        Some("hard") => (BotProfile::HARD, "hard"),
        _ => (BotProfile::NORMAL, "normal"),
    }
}

fn entropy_seed() -> u64 {
    (miniquad::date::now() * 1000.0) as u64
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
        let seed = seed_config().unwrap_or_else(entropy_seed);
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
    let mut bot_label = "";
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
        None => {
            let (profile, label) = bot_config();
            bot_label = label;
            (
                0,
                seed_config().unwrap_or_else(entropy_seed),
                Opponent::Bot(Box::new(Bot::with_profile(1, profile))),
            )
        }
    };
    let mut sim = Sim::new(SimConfig { seed });
    let mut terrain_tex = terrain_texture(&sim);
    let mut terrain_age = 0u32;
    let mut fog_tex = fog_texture(&sim, me);
    let mut fog_age = 0u32;

    let start = sim
        .buildings_render()
        .find(|(_, bt, pl, _, _)| *bt == BuildingType::TownCenter && *pl == me)
        .map(|(_, _, _, a, _)| vec2(f32::from(a.x), f32::from(a.y)))
        .unwrap();
    let view_tiles = vec2(screen_width(), screen_height() - PANEL_H) / TILE_PX;
    let mut ui = Ui::new(start - view_tiles / 2.0);
    #[cfg(target_arch = "wasm32")]
    {
        ui.show_debug = debug_flag(&net::location_search());
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        ui.show_debug = std::env::args().any(|a| a == "--debug");
    }
    let mut prev: std::collections::BTreeMap<u32, Vec2Fx> = sim
        .units_render()
        .map(|(id, _, _, p)| (id.index, p))
        .collect();
    let mut acc = 0.0f32;

    loop {
        let dt = get_frame_time();
        let view_h = screen_height() - PANEL_H;
        let mouse = mouse_position();
        let in_minimap = mouse.0 < MINIMAP_PX && mouse.1 > view_h;
        let in_world = mouse.1 < view_h;

        // wheel zoom anchored on the cursor
        let (_, wheel) = mouse_wheel();
        if in_world && wheel != 0.0 {
            let anchor = vec2(mouse.0, mouse.1) / (TILE_PX * ui.zoom) + ui.cam;
            let factor = if wheel > 0.0 { 1.15 } else { 1.0 / 1.15 };
            ui.zoom = (ui.zoom * factor).clamp(1.0, 3.0);
            ui.cam = anchor - vec2(mouse.0, mouse.1) / (TILE_PX * ui.zoom);
        }
        let tile_px = TILE_PX * ui.zoom;
        let view_tiles = vec2(screen_width(), view_h) / tile_px;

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
        ui.cam += pan * CAM_SPEED * dt / tile_px;
        ui.cam = ui.cam.clamp(
            vec2(0.0, 0.0),
            vec2(f32::from(MAP_SIDE), f32::from(MAP_SIDE)) - view_tiles,
        );

        let w = world_of_mouse(&ui);
        let buttons = panel_buttons(&sim, &data, me, &ui);
        let btn_y = view_h + 8.0;
        let hover_btn = buttons.iter().find(|b| {
            mouse.0 >= b.x && mouse.0 < b.x + BTN && mouse.1 >= btn_y && mouse.1 < btn_y + BTN
        });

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
            if is_key_pressed(KeyCode::U) {
                ui.pending.push(PlayerCommand {
                    player: me,
                    kind: CommandKind::Ungarrison { building: b },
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
                (KeyCode::F, BuildingType::Farm),
                (KeyCode::G, BuildingType::Wall),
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
        if is_key_pressed(KeyCode::F3) {
            ui.show_debug = !ui.show_debug;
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
        if is_mouse_button_pressed(MouseButton::Left)
            && !in_world
            && !in_minimap
            && let Some(b) = hover_btn
            && b.enabled
        {
            match b.action {
                PanelAction::Build(bt) => {
                    ui.build_mode = Some(bt);
                    ui.attack_move_mode = false;
                }
                PanelAction::Train(building, unit) => ui.pending.push(PlayerCommand {
                    player: me,
                    kind: CommandKind::Train { building, unit },
                }),
                PanelAction::AgeUp(building) => ui.pending.push(PlayerCommand {
                    player: me,
                    kind: CommandKind::AgeUp { building },
                }),
                PanelAction::Stop => ui.pending.push(PlayerCommand {
                    player: me,
                    kind: CommandKind::Stop {
                        units: ui.selection.clone(),
                    },
                }),
                PanelAction::AttackMove => ui.attack_move_mode = true,
                PanelAction::Ungarrison(building) => ui.pending.push(PlayerCommand {
                    player: me,
                    kind: CommandKind::Ungarrison { building },
                }),
            }
        }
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
                    let a = start_px.min(end_px) / tile_px + ui.cam;
                    let b = start_px.max(end_px) / tile_px + ui.cam;
                    ui.selection = sim
                        .units_render()
                        .filter(|(_, _, pl, pos)| {
                            let p = fxv(*pos);
                            *pl == me && p.x >= a.x && p.x <= b.x && p.y >= a.y && p.y <= b.y
                        })
                        .map(|(id, _, _, _)| id)
                        .collect();
                    ui.selected_building = None;
                    ui.selected_resource = None;
                } else if in_world {
                    ui.selected_resource = None;
                    if let Some(id) = own_unit_at(&sim, me, w) {
                        ui.selection = vec![id];
                        ui.selected_building = None;
                    } else if let Some(b) = own_building_at(&sim, &data, me, w) {
                        ui.selected_building = Some(b);
                        ui.selection.clear();
                    } else {
                        ui.selection.clear();
                        ui.selected_building = None;
                        let (tx, ty) = (w.x.floor() as u16, w.y.floor() as u16);
                        if tx < MAP_SIDE
                            && ty < MAP_SIDE
                            && sim.is_explored(me, tx, ty)
                            && sim.resource_at(tx, ty) > 0
                        {
                            ui.selected_resource = Some((tx, ty));
                        }
                    }
                }
            }
        }
        if is_mouse_button_pressed(MouseButton::Right) && in_world {
            ui.attack_move_mode = false;
            let own_site = own_building_at(&sim, &data, me, w)
                .filter(|b| sim.building_complete(*b) == Some(false));
            if let Some(site) = own_site
                && !selected_villagers(&sim, &ui).is_empty()
            {
                // Villagers sent at an unfinished building resume the work.
                ui.pending.push(PlayerCommand {
                    player: me,
                    kind: CommandKind::Repair {
                        units: selected_villagers(&sim, &ui),
                        building: site,
                    },
                });
            } else if let Some(b) = ui.selected_building {
                ui.pending.push(PlayerCommand {
                    player: me,
                    kind: CommandKind::SetRally {
                        building: b,
                        target: Vec2Fx::new(Fx::from_num(w.x), Fx::from_num(w.y)),
                    },
                });
            } else if !ui.selection.is_empty() {
                let garrison_target = own_building_at(&sim, &data, me, w).filter(|b| {
                    sim.building_complete(*b) == Some(true)
                        && sim
                            .buildings_render()
                            .find(|(id, ..)| id == b)
                            .is_some_and(|(_, bt, ..)| data.building(bt).garrison_capacity > 0)
                });
                let villagers = selected_villagers(&sim, &ui);
                // A click anywhere on a farm's footprint gathers its anchor
                // tile (the only tile with the food) — own farm or a raid on
                // the enemy's; farm harvest wins over Attack for villagers.
                let farm_anchor = farm_at(&sim, &data, w).filter(|_| !villagers.is_empty());
                let kind = if let Some(building) = garrison_target {
                    CommandKind::Garrison {
                        units: ui.selection.clone(),
                        building,
                    }
                } else if let Some((tx, ty)) = farm_anchor {
                    CommandKind::Gather {
                        units: villagers,
                        tile: (tx, ty),
                    }
                } else if let Some(target) = enemy_at(&sim, &data, me, w) {
                    CommandKind::Attack {
                        units: ui.selection.clone(),
                        target,
                    }
                } else {
                    let (tx, ty) = (w.x.floor() as u16, w.y.floor() as u16);
                    let on_resource = tx < MAP_SIDE && ty < MAP_SIDE && sim.resource_at(tx, ty) > 0;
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
            terrain_age += 1;
        }
        // Drop units that left the field (died or garrisoned) from the
        // selection and its control groups, so the panel never counts ghosts.
        let on_field: std::collections::BTreeSet<u32> =
            sim.units_render().map(|(id, ..)| id.index).collect();
        ui.selection.retain(|id| on_field.contains(&id.index));
        for g in &mut ui.groups {
            g.retain(|id| on_field.contains(&id.index));
        }
        let alpha = acc / TICK_DT;
        if fog_age >= 5 {
            fog_tex = fog_texture(&sim, me);
            fog_age = 0;
        }
        if terrain_age >= 20 {
            terrain_tex = terrain_texture(&sim);
            terrain_age = 0;
        }

        // ---- render ----
        clear_background(BLACK);
        let cam_px = ui.cam * tile_px;
        let map_px = f32::from(MAP_SIDE) * tile_px;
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
            let px = vec2(f32::from(a.x), f32::from(a.y)) * tile_px - cam_px;
            let size = vec2(f32::from(fp.0), f32::from(fp.1)) * tile_px;
            let mut color = PLAYER_COLORS[usize::from(pl)];
            if sim.building_complete(id) == Some(false) {
                color.a = 0.5;
            }
            draw_rectangle(px.x, px.y, size.x, size.y, color);
            draw_rectangle_lines(px.x, px.y, size.x, size.y, 2.0, DARKGRAY);
            building_glyph(bt, px, size, ui.zoom);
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
            let p = p0.lerp(fxv(pos), alpha) * tile_px - cam_px;
            let uz = ui.zoom * 1.3;
            if ui.selection.contains(&id) {
                draw_circle_lines(p.x, p.y, unit_radius(ut) * uz + 2.0, 1.5, WHITE);
            }
            // Ground shadow: lifts the figure off any terrain color.
            draw_circle(
                p.x,
                p.y + 1.0 * uz,
                unit_radius(ut) * uz * 0.9,
                Color::from_rgba(8, 8, 10, 130),
            );
            unit_marker(ut, p, PLAYER_COLORS[usize::from(pl)], uz);
            let base_hp = data.unit(ut).hp;
            if let Some(hp) = sim.unit_hp(id)
                && hp < base_hp
            {
                let frac = hp as f32 / base_hp as f32;
                let (bw, by) = (8.0 * ui.zoom, p.y - 7.5 * ui.zoom);
                draw_rectangle(p.x - bw / 2.0, by, bw, 1.5, DARKGRAY);
                draw_rectangle(p.x - bw / 2.0, by, bw * frac, 1.5, GREEN);
            }
        }

        if let Some((tx, ty)) = ui.selected_resource {
            draw_rectangle_lines(
                f32::from(tx) * tile_px - cam_px.x,
                f32::from(ty) * tile_px - cam_px.y,
                tile_px,
                tile_px,
                1.5,
                WHITE,
            );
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
            let (ax, ay) = (anchor.x as i64, anchor.y as i64);
            let (aw, ah) = (i64::from(fp.0), i64::from(fp.1));
            let on_grass = (0..fp.1).all(|dy| {
                (0..fp.0).all(|dx| {
                    let x = anchor.x as u16 + dx;
                    let y = anchor.y as u16 + dy;
                    x < MAP_SIDE && y < MAP_SIDE && sim.terrain().tile(x, y) == Tile::Grass
                })
            });
            // Walkable farms no longer block nav, so overlap must be checked
            // against buildings directly: a solid building or an enemy farm
            // blocks the plot; your own farm is razed and replaced (a warning).
            let mut hits_solid = false;
            let mut replaces_own_farm = false;
            for (_, obt, opl, oa, _) in sim.buildings_render() {
                let (bw, bh) = data.building(obt).footprint;
                let overlap = ax < i64::from(oa.x) + i64::from(bw)
                    && i64::from(oa.x) < ax + aw
                    && ay < i64::from(oa.y) + i64::from(bh)
                    && i64::from(oa.y) < ay + ah;
                if overlap {
                    if obt == BuildingType::Farm && opl == me {
                        replaces_own_farm = true;
                    } else {
                        hits_solid = true;
                    }
                }
            }
            let valid = on_grass && !hits_solid;
            let px = anchor * tile_px - cam_px;
            let size = vec2(f32::from(fp.0), f32::from(fp.1)) * tile_px;
            let color = if !valid {
                Color::from_rgba(220, 60, 60, 120)
            } else if replaces_own_farm {
                Color::from_rgba(230, 205, 55, 140)
            } else {
                Color::from_rgba(80, 220, 80, 120)
            };
            draw_rectangle(px.x, px.y, size.x, size.y, color);
            building_glyph(bt, px, size, ui.zoom);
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

        // hover tooltip
        if in_world
            && ui.build_mode.is_none()
            && ui.drag_start.is_none()
            && let Some(label) = hover_label(&sim, &data, me, w)
        {
            let dims = measure_text(&label, None, 16, 1.0);
            let (tx, ty) = (mouse.0 + 14.0, mouse.1 - 10.0);
            draw_rectangle(
                tx - 3.0,
                ty - 12.0,
                dims.width + 6.0,
                16.0,
                Color::from_rgba(10, 10, 12, 210),
            );
            draw_text(&label, tx, ty, 16.0, WHITE);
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
                dest_size: Some(vec2(MINIMAP_PX, MINIMAP_PX)),
                ..Default::default()
            },
        );
        for (_, _, pl, a, _) in sim.buildings_render() {
            if sim.is_explored(me, a.x, a.y) {
                let (bx, by) = minimap_pos(f32::from(a.x), f32::from(a.y), view_h);
                draw_rectangle(bx, by, 3.0, 3.0, PLAYER_COLORS[usize::from(pl)]);
            }
        }
        for (_, _, pl, pos) in sim.units_render() {
            let (tx, ty) = tile_of(pos);
            if pl == me || sim.is_visible(me, tx, ty) {
                let p = fxv(pos);
                let (ux, uy) = minimap_pos(p.x, p.y, view_h);
                draw_rectangle(ux, uy, 2.0, 2.0, PLAYER_COLORS[usize::from(pl)]);
            }
        }
        let (cam_x, cam_y) = minimap_pos(ui.cam.x, ui.cam.y, view_h);
        draw_rectangle_lines(
            cam_x,
            cam_y,
            view_tiles.x * scale,
            view_tiles.y * scale,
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
        draw_text(hud, MINIMAP_PX + 16.0, view_h + 62.0, 22.0, WHITE);
        for b in &buttons {
            let bg = if b.enabled {
                Color::from_rgba(36, 40, 50, 255)
            } else {
                Color::from_rgba(24, 24, 28, 255)
            };
            draw_rectangle(b.x, btn_y, BTN, BTN, bg);
            draw_rectangle_lines(b.x, btn_y, BTN, BTN, 1.5, DARKGRAY);
            let c = vec2(b.x + BTN / 2.0, btn_y + BTN / 2.0);
            match b.action {
                PanelAction::Build(bt) => building_glyph(
                    bt,
                    vec2(b.x + 5.0, btn_y + 5.0),
                    vec2(BTN - 10.0, BTN - 10.0),
                    1.0,
                ),
                PanelAction::Train(_, ut) => unit_marker(ut, vec2(c.x, c.y + 1.0), GOLD, 2.0),
                PanelAction::AgeUp(_) => {
                    let d = measure_text("II", None, 24, 1.0);
                    draw_text("II", c.x - d.width / 2.0, c.y + 8.0, 24.0, GOLD);
                }
                PanelAction::Stop => draw_rectangle(
                    c.x - 6.0,
                    c.y - 6.0,
                    12.0,
                    12.0,
                    Color::from_rgba(200, 70, 70, 255),
                ),
                PanelAction::AttackMove => {
                    draw_circle_lines(c.x, c.y, 8.0, 1.5, Color::from_rgba(220, 60, 60, 255));
                    draw_line(c.x - 11.0, c.y, c.x + 11.0, c.y, 1.0, RED);
                    draw_line(c.x, c.y - 11.0, c.x, c.y + 11.0, 1.0, RED);
                }
                PanelAction::Ungarrison(_) => {
                    draw_circle_lines(c.x, c.y, 7.0, 1.5, SKYBLUE);
                    draw_line(c.x, c.y - 3.0, c.x, c.y + 7.0, 1.5, SKYBLUE);
                    draw_line(c.x - 4.0, c.y + 3.0, c.x, c.y + 7.0, 1.5, SKYBLUE);
                    draw_line(c.x + 4.0, c.y + 3.0, c.x, c.y + 7.0, 1.5, SKYBLUE);
                }
            }
            draw_text(
                b.hotkey.to_string(),
                b.x + BTN - 10.0,
                btn_y + BTN - 4.0,
                14.0,
                GRAY,
            );
            if !b.enabled {
                draw_rectangle(b.x, btn_y, BTN, BTN, Color::from_rgba(0, 0, 0, 120));
            }
        }
        if let Some(b) = hover_btn {
            draw_rectangle_lines(b.x, btn_y, BTN, BTN, 1.5, WHITE);
            let dims = measure_text(&b.label, None, 16, 1.0);
            let (tx, ty) = (mouse.0 + 14.0, mouse.1 - 10.0);
            draw_rectangle(
                tx - 3.0,
                ty - 12.0,
                dims.width + 6.0,
                16.0,
                Color::from_rgba(10, 10, 12, 210),
            );
            draw_text(&b.label, tx, ty, 16.0, WHITE);
        }

        let (title, info1, info2) = panel_info(&sim, &data, &ui);
        if !title.is_empty() {
            let x0 = screen_width() - 320.0;
            draw_line(
                x0 - 14.0,
                view_h + 10.0,
                x0 - 14.0,
                view_h + 78.0,
                1.0,
                DARKGRAY,
            );
            draw_text(&title, x0, view_h + 26.0, 20.0, WHITE);
            draw_text(&info1, x0, view_h + 48.0, 17.0, LIGHTGRAY);
            draw_text(&info2, x0, view_h + 68.0, 17.0, LIGHTGRAY);
        }
        let help = if ui.selected_building.is_some() {
            "Q/W/E/R train   A age up   right-click rally"
        } else if !selected_villagers(&sim, &ui).is_empty() {
            VILLAGER_HELP
        } else if !ui.selection.is_empty() {
            "right-click move/attack   A attack-move   S stop   ctrl+1-4 group"
        } else {
            "left-click/drag select   1-4 recall group   arrows pan   wheel zoom"
        };
        draw_text(help, MINIMAP_PX + 16.0, view_h + 86.0, 18.0, GRAY);
        let mut status = format!("seed {seed}");
        if !bot_label.is_empty() {
            status.push_str(&format!("   bot {bot_label}"));
        }
        if ui.show_debug {
            status.push_str(&format!(
                "   tick {}   hash {:016x}",
                sim.tick_count(),
                sim.state_hash()
            ));
        }
        draw_text(status, MINIMAP_PX + 16.0, view_h + 108.0, 16.0, DARKGRAY);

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

#[cfg(test)]
mod tests {
    use super::*;

    // Asserts on constants by design: documents the panel-fit invariant so future edits to
    // MINIMAP_PX/PANEL_H trip this test instead of silently breaking layout.
    #[allow(clippy::assertions_on_constants)]
    #[test]
    fn minimap_is_square_and_fits_the_panel() {
        let side = f32::from(MAP_SIDE);
        let (x, y) = minimap_pos(side, side, 0.0);
        assert_eq!(x, MINIMAP_PX);
        assert_eq!(y, MINIMAP_PX);
        assert!(MINIMAP_PX + 12.0 <= PANEL_H);
    }

    #[test]
    fn villager_help_lists_every_build_hotkey() {
        for key in ["Q ", "W ", "E ", "R ", "T ", "F ", "G "] {
            assert!(VILLAGER_HELP.contains(key), "missing hotkey {key}");
        }
    }

    #[test]
    fn debug_flag_parses_query() {
        assert!(debug_flag("?debug=1"));
        assert!(debug_flag("?seed=7&debug=1"));
        assert!(!debug_flag("?seed=7"));
        assert!(!debug_flag(""));
    }
}

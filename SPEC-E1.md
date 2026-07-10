# SPEC E1 — Playable single-player vertical slice

Technical spec for stage E1: the game demo versus bots. Everything here compiles into the same deterministic `sim-core` proven in E0 (see SPEC-E0.md); every rule from E0 (no floats, canonical hash, stable iteration, seeded RNG, LE encoding) carries over unchanged.

**Gate G2 (mid-stage, binary):** 400 units with active pathfinding at 20 ticks/s of sim plus 60 fps of interpolated render on mid-range hardware. There is an automated benchmark for the sim half.

## New crates

```
sim-data/   # balance as data: RON files + typed loader (no logic)
pathing/    # grid, flow fields, steering, push collision (pure, fixed-point)
bots/       # scripted AI: build-order interpreter emitting PlayerCommands
```

`sim-core` depends on `sim-data` and `pathing`. `bots` depends on `sim-core` (reads a bot-visible view, emits commands through the same queue a network peer would).

## Terrain and map

- Tile grid, **128×128** tiles. `Tile: u8` — `Grass` (passable), `Forest` (wood source, blocks movement), `Berries` (food source, passable), `Water` (blocks movement and building).
- Procedural generation from the match seed (PCG stream 2): symmetric-ish scatter of forests/berry patches, two town-center start positions mirrored across the diagonal. Simple and deterministic; fairness polish is not E1.
- Buildings stamp their footprint as blocked tiles while alive.

## Entities

Three archetype stores, each SoA with **generational slots** (entities die in E1):

```rust
struct SlotId { index: u32, gen: u32 }          // per-archetype
enum TargetRef { Unit(SlotId), Building(SlotId), Resource(SlotId), Ground(Vec2Fx) }
```

- **Units**: pos, vel, type (u8 → sim-data row), player, hp, state machine, carried resource (kind + amount), attack cooldown, path handle, control-groupable.
- **Buildings**: type, player, pos (tile-aligned), footprint, hp, production queue (up to 5), rally point, construction progress.
- **Resources**: kind (Food/Wood), tile, remaining amount. Forest tiles and berry patches are resource entities bound to tiles.

Iteration is always index order; dead slots are skipped via a `alive: Vec<bool>` mask and reused with gen bump. Every live field enters `state_hash` in store order (hash spec extends E0's traversal; each new field must be hashed — the field-sensitivity test pattern from E0 extends per archetype).

## sim-data (RON, all integers)

Files embedded with `include_str!`, parsed once in `Sim::new`. `data_hash = xxhash64(concat of RON bytes)` goes into the replay header and the state hash: a replay is only valid against the exact balance it was recorded with.

- `units.ron`: per type — cost (food, wood), train_time_ticks, hp, attack, attack_range (Fx raw), attack_cooldown_ticks, armor_melee, armor_pierce, armor_class, attack_bonuses `[(armor_class, bonus)]`, speed (Fx raw), los_radius_tiles, pop_cost, age_requirement, trained_at (building type).
- `buildings.ron`: cost, build_time_ticks, hp, footprint (w, h), pop_provided, armor, age_requirement, drop_off_for `[resource kinds]`, trains `[unit types]`, attack (towers only) + range + cooldown.
- `game.ron`: starting resources, starting units, pop cap ceiling, age-up cost and research time, gather rates (amount per trip-tick), carry capacity, repair rate, civ bonus multipliers (one civ in E1; multipliers are integer percentages).

Unit roster (7 + 1 free slot) and building roster (6) are exactly the ones frozen in the internal scope doc: villager, scout, militia (+1 tier upgrade at age 2), archer, spearman, cavalry, ram; town center, house, barracks, archery range, tower, mill. The mill is the food drop-off; the TC accepts every resource.

## Pathing (crate `pathing`, the G2 subsystem)

**One integration field per movement order, shared by every unit in that order** — cost scales with commands, not units:

1. `NavGrid`: 128×128 passability bitmap derived from terrain + building footprints; rebuilt incrementally on place/destroy.
2. On `Move`/`Attack`/`Gather` command: run Dijkstra (8-neighbor; integer costs: straight = 2, diagonal = 3) from the goal tile outward → `IntegrationField` (u16 per tile). ~16k cells; deterministic via fixed neighbor order + a bucket queue instead of `BinaryHeap` (monotone integer costs make it exact, deterministic and faster).
3. `FlowField`: per tile, index 0..8 into the 8 fixed direction vectors (fixed-point unit vectors; diagonals use the exact raw constant 46341 ≈ 0.7071 · 2^16). Cached in an LRU of 64 fields keyed by (goal tile, nav generation); invalidated by nav generation bump.
4. Per unit per tick: desired velocity = flow direction at current tile (or straight-line vector inside the goal's tile) → **steering**: desired + separation push from neighbors within 1 tile (spatial buckets = `Vec<Vec<UnitSlot>>` indexed by tile, filled in index order each tick — no hashing) → clamp to speed → integrate.
5. Arrival: within goal radius (formation radius grows with √group size) → stop; stuck detection (no progress N ticks) → re-request or abandon.

**G2 benchmark** (`pathing/benches` + a `#[test]` guard in CI): 400 units, 4 concurrent group orders across the map with obstacles, 200 ticks. Budget: **mean tick ≤ 2.5 ms release native** (20 Hz leaves 50 ms; sim must stay under ~5% so wasm (~2-3× slower) still fits comfortably). The CI test asserts the budget with 4× headroom to absorb runner noise (≤ 10 ms) — the strict number is tracked by the local bench.

## Economy

- Two resources: **Food, Wood**, per player.
- Villager state machine: `Idle → MovingToResource → Gathering(k ticks/unit) → MovingToDropOff → Deposit → back`. Nearest drop-off by integration-field distance (not Euclidean). Forest gathering targets the nearest forest tile of the assigned patch; tile empties → auto-retarget within patch.
- Construction: villager assigned to a `Build` command; site consumes cost on placement (refund on cancel); progress advances per builder-tick (multiple builders stack with diminishing returns from data: `rate = base · n_builders^0.5` approximated by integer table lookup `[100, 100, 141, 173, 200, ...]%`). Repair mirrors construction at data-driven cost trickle.
- Production: building queue (≤5), each entry consumes cost at enqueue (refund on cancel), pops a unit at the rally point when `train_time` elapses; blocked by pop cap (house/TC provide pop, ceiling from `game.ron`).
- Age-up: researched at TC (cost + time from data); while researching, TC can't train; on completion player age = 2, unlocking age-2 units/buildings/upgrade.

## Combat

- `damage_per_hit = max(1, attack + bonus(attacker vs defender.armor_class) − defender_armor_kind)` where `armor_kind` is melee or pierce depending on the attacker. All integers, from sim-data. The counter triangle (archer > infantry, spearman > cavalry, cavalry > archer, ram > buildings) lives entirely in the bonus table.
- Instant-hit at range (no projectile entities in E1); cooldown in ticks; minimum range 0.
- Auto-acquire: idle military units and towers scan for the nearest enemy in LOS every K ticks (deterministic scan in store order, nearest by squared distance with index tiebreak).
- Death: hp ≤ 0 → slot freed (gen bump), corpse is render-only. Buildings leave passability restored.
- Defeat: a player with zero buildings **and** zero villagers loses; the sim raises a terminal `MatchResult` in state (hashable).

## Fog of war

Per player: `explored: BitGrid`, `visible: BitGrid` (128×128). Each tick `visible` is cleared and re-stamped from every own unit/building via precomputed disc offset lists per LOS radius; `explored |= visible`. Lives in the sim (bots read it; hashes like all state — 2×2048 u64 words per player, hashed as words). Client renders unexplored = black, explored-not-visible = dimmed with last-known building ghosts.

## Commands (replay FORMAT_VERSION = 1)

```
Move        { units, target: Ground }
AttackMove  { units, target: Ground }
Attack      { units, target: TargetRef }
Gather      { units, target: Resource }
Build       { units, building_type, tile }
Repair      { units, target: Building }
Train       { building, unit_type }
CancelQueue { building, slot }
SetRally    { building, target }
AgeUp       { building }
Stop        { units }
```

`AttackMove` semantics: military units move toward the target scanning for enemies (same LOS rule as idle auto-acquire), chase and fight whatever they find, then resume toward the stored destination; arrival at the destination ends the mode. Villagers degrade to a plain `Move`. Any subsequent explicit order (`Move`/`Stop`/`Attack`) cancels the mode.

Every command validates ownership (`player` field vs entity owner), aliveness, age requirements and affordability **inside the sim**; invalid commands are no-ops (property: they never mutate state). Encodings extend the E0 record format with one cmd byte per variant; golden replays regenerate (SIM_VERSION bumps with every behavior change during E1 — the byte-identity CLI test forces each regen to be conscious).

## Bots (crate `bots`)

Data-driven script (`bot_standard.ron`): ordered steps — `TrainUntil(villagers, n)`, `AssignGatherRatio(food_pct)`, `BuildAt(house, pop_headroom < 2)`, `Build(barracks, at_age)`, `AgeUpWhen(food ≥ X)`, `TrainArmy(comp, n)`, `AttackWaveEvery(m ticks, min_army)`. The interpreter reads only bot-visible state (own entities + explored/visible fog) and emits `PlayerCommand`s into the same per-tick queue as the human player. One difficulty in E1.

## Client (E1 scope)

- Kenney Medieval RTS sprites (CC0, provenance documented in `client/assets/CREDITS.md`); isometric-lite: plain 2D top-down with sprite billboards is acceptable for E1 (art identity decision is the G-arte gate, out of code scope).
- Selection: click, shift-click, box select; control groups (Ctrl+1..9 assign, 1..9 recall); double-click selects same type on screen.
- Command panel: context buttons (train/build/age-up/rally/stop) + hotkeys; right-click smart command (move/gather/attack by what's under the cursor → translated to the explicit sim command client-side).
- HUD: resources, pop x/y, age; minimap with fog, unit dots by player color, click-to-pan, right-click-to-command.
- Build placement ghost with validity coloring.
- Render interpolation identical to E0; camera pan (edges + arrows + minimap), zoom optional.

## Testing plan (same TDD discipline as E0)

| Layer | Tests |
|---|---|
| pathing | integration-field properties (every reachable tile's cost decreases toward goal; unreachable = ∞), flow always points down-gradient, no unit enters blocked tiles (property over random maps/orders), G2 benchmark guard |
| economy | gather→deposit conservation property (resources mined = stockpile + carried), queue refund invariants, pop cap never exceeded |
| combat | counter-triangle table sanity from data (archer beats militia cost-for-cost, etc. — data test, not code test), damage formula known-answers, auto-acquire determinism |
| fog | explored monotonically grows; visible ⊆ explored; hash sensitivity |
| commands | every command: invalid → state hash unchanged (property, per variant) |
| bots | scripted bot vs scripted bot to 10k ticks: terminates with a MatchResult, replay of it is a golden file (the E1 golden: two bots playing a full match) |
| determinism | E0's hash-stream property extended over full E1 command set; golden regen per SIM_VERSION bump; CI matrix unchanged |

The **E1 golden** replaces the E0 waypoint golden as the flagship CI artifact: a full bot-vs-bot match (seed-fixed) hash-verified across the 5 environments.

## Out of scope for E1 (unchanged from the frozen scope)

Multiplayer networking (E3), the `lockstep` crate extraction (E2), gold/stone, walls beyond palisade slot, market, monks, more civs/ages, ranked matchmaking, map editor, mobile touch, audio (a slot for later), projectile entities, formations beyond arrival radius.

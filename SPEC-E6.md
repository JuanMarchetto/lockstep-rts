# SPEC E6 — walls and gates (draft)

Static defense: a cheap segment that blocks movement, and an opening that lets
the owner's units through but stops the enemy. Two new building types, one
sim-visible rule (owner-passable tiles), and bot behaviour to use them. Lands in
its own commit with a `SIM_VERSION` bump and regenerated goldens.

## Wall (straightforward)

- `BuildingType::Wall`: 1x1 footprint, wood-only and cheap (~5), fast to build,
  high hp for its cost (~200), armor like a tower, no attack, trains nothing,
  drops off nothing, no pop. Blocks the grid like every non-farm building
  (`building_blocks_nav(Wall) == true`).
- Reuses the whole building pipeline: placement (`apply_build`), nav blocking,
  destruction/rubble unblock, the E5 build-overlap rule (you may pave a wall
  over your own farm; not over a solid building or an enemy farm).
- Client: a wall glyph and a build-menu entry; drag-to-build a run of walls is a
  client nicety, not a sim change (each tile is its own `Build` command).
- Because a wall added to `BuildingType` changes `data_hash` and the enum, it is
  a `SIM_VERSION` bump even though its behaviour reuses existing paths. Add
  `Wall` (and `Gate`) at the END of the enum / `BUILDING_TYPES` so replay
  building indices stay stable.

## Gate (owner-passable — the real design work)

The deterministic flow-field model uses one shared nav grid, so "passable to me,
blocked to the enemy" cannot live in nav alone. Design:

- The gate does **not** block nav — it is passable in the grid, so the flow
  field routes everyone toward and through it.
- A new per-tile `gate_owner: Vec<Option<u8>>` (parallel to nav, updated when a
  gate is built or destroyed, hashed as part of sim state) records which player
  owns the gate on each tile.
- In `move_units`, a movement candidate that lands on a tile with an
  `gate_owner` different from the moving unit's player is rejected (the unit
  cannot step onto an enemy gate). The owner's units pass freely.
- Enemies therefore flow up to the gate and pile against it. To get through they
  must destroy it, which requires that units auto-acquire and attack an enemy
  gate/wall in reach. Confirm the auto-acquire path targets buildings (not only
  units); if it does not, that is a prerequisite change.
- Determinism: `gate_owner` is integer state, updated in deterministic order and
  folded into the state hash. The mover check is a single O(1) grid lookup per
  candidate — no float, no ordering change to separation.

Open questions to settle before building gates: does a gate block enemy *fire*
line-of-sight (probably not — it is an opening); can a gate be toggled shut by
its owner, or is it always one-way passable (start with always one-way, no
toggle); do garrisoned/ram units interact with it specially (no).

## Bot walling

- The bot seals the shortest gap between its base and the map edge / a natural
  chokepoint with a run of walls, leaving one gate on the side its army sallies
  from. Trigger it defensively (after repeated raids) rather than always, so it
  does not spend wood it needs for rams.
- It must evaluate the cost of paving a wall over its own farm (E5 already makes
  the bot avoid building on farms; walling should respect the same unless the
  wall is worth more than the farm — a deliberate tradeoff).
- This is the riskiest part: bad wall placement could box in the bot's own army
  or waste wood. Measure the bot-vs-bot stall rate before and after (must not
  regress), exactly as the E5 debts were validated.

## Sequencing

Wall first (self-contained, low risk). Then the `gate_owner` grid + mover check
+ auto-attack-buildings prerequisite. Bot walling last, behind measurement.
Each step: spec-confirmed, TDD, `SIM_VERSION` bump + regenerated golden.

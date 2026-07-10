# SPEC E4 — economic and defensive depth: farms and garrison

Two sim features closing the structural gaps E1 left open: food is finite (berries exhaust, long matches starve), and worker lines are defenseless against early raiders (the town center cannot fight back). Each feature lands in its own commit with its own SIM_VERSION bump and regenerated goldens.

## Farms (SIM_VERSION 10)

A renewable food source that reuses the existing resource pipeline end to end — no second economy code path.

- New `BuildingType::Farm`: villager-built in age 1, costs wood only (60), 2x2 footprint, low hp, no attack, trains nothing, drop-off for nothing.
- **On completion** the farm writes `farm_food` (175) onto the resource grid at its anchor tile. Farm tiles sit on grass, and the gather-kind rule ("Forest → wood, anything else → food") already classifies them as food; `Gather { tile }`, gather range against blocked tiles, drop-off and depletion all work unchanged.
- **On depletion** (anchor resource reaches 0) the farm collapses: the building is removed like a destroyed one (nav unblocks, pop effects none — farms grant no pop). Replanting is building a new farm, so food income becomes wood-limited instead of finite.
- Cancelling/destroying an incomplete or working farm zeroes its remaining anchor resource (no orphaned resource on bare grass).
- Client: farm joins the villager build menu (`F` hotkey, icon: sown rows). Bot: when it wants food gatherers but no explored food resource is reachable, it builds a farm near the town center instead of walking villagers across the map.
- Data: `data_hash` changes with the new RON entry; replays from earlier versions are refused by the existing header checks.
- Tests: build → completion seeds resource; villagers harvest a farm to exhaustion and the building collapses, nav unblocks; food conservation (stockpile gain == farm food spent); hash sensitivity via the resource grid (already covered) plus the collapse path; bot builds a farm when berries run out.

## Garrison (SIM_VERSION 11)

Units can shelter inside key buildings; a garrisoned town center finally shoots back.

### Commands (replay bytes 11 and 12)

```
Garrison   { units, building }   own units into an own, completed building with capacity
Ungarrison { building }          everyone out, placed on free tiles around the footprint
```

### Rules

- Capacity by type: TownCenter 15, Tower 5, everything else 0. Over-capacity garrisons admit units in command order until full; the rest are no-ops.
- A garrisoned unit keeps its slot, hp, and pop, but leaves the field: it does not move, gather, fight, stamp fog, occupy steering buckets, or appear in `units_render`. It cannot be targeted: auto-acquire, explicit `Attack`, tower fire and opportunistic fire all skip it. Commands addressed to a garrisoned unit are no-ops except through `Ungarrison`.
- Garrisoning cancels the unit's task, orders and attack-move mode. Ungarrisoned units appear idle on free tiles ringing the building (the production-spawn placement, deterministic order); if no tile is free the unit stays garrisoned.
- **Building fire**: a completed building with a non-empty garrison fires using the tower attack path with `attack = base_attack + garrison_arrows`, where `garrison_arrows = garrisoned count` (capped at capacity). The town center has `attack: 0` in data but fires at `0 + count` when garrisoned, with tower-like range and cooldown from data (`garrison_range_raw`, `garrison_cooldown` on the building entry; zero for types without garrison).
- **Death**: a building destroyed with units inside kills them all (they never re-enter the field). Kill accounting reuses `kill_unit`.
- Victory check: garrisoned villagers count as alive (their slots are live) — hiding the last villager in a tower postpones defeat until the tower falls.

### State and hash

`Buildings` gains `garrison: Vec<Vec<SlotId>>`; `Units` gains `garrisoned_in: Vec<Option<SlotId>>`. The state hash covers both (count + ids per building, tag + id per unit) with hash-sensitivity tests.

### Client

- Right-click an own garrisonable building with units selected → `Garrison` (smart command precedence: own garrisonable building beats move).
- The building's panel shows `garrison n/cap`; an ungarrison button empties it. Garrisoned units disappear from the field and selection.

### Bot

Raid defense upgrades: threatened villagers garrison the town center when capacity allows (the mob remains the fallback when it does not); the garrisoned TC's arrows handle lone raiders. The bot ungarrisons when no intruder has been visible near home for a while.

### Tests

Garrison/ungarrison round trip (position, idleness, pop); capacity enforcement; untargetability (an attacker with a dead target retargets or idles); TC fires only when garrisoned and damage scales with count; garrison dies with the building; fog contribution stops while garrisoned; victory check with hidden villagers; replay bytes round-trip + proptest arms; hash sensitivity for both new fields; full-match golden regenerated.

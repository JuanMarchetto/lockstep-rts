# SPEC E5 — match resolution: army massing, crowd pathing, transient garrison

E1–E4 left the engine correct but the *demo* unsatisfying: bot-vs-bot matches
rarely end. A headless sweep of 15 seeds (34,000 ticks each, `NORMAL` profile,
via `sim-runner/examples/stall_sweep.rs`) found **80% stall** at the tick cap.
The stalls decompose into three distinct, independently fixable causes, only one
of which was previously on the known-debt list.

## Diagnosis (measured, not assumed)

Every *decided* match shares one signature: the winner's army reaches the enemy
base (mean distance 3–4 tiles, essentially the whole army in contact). Stalls
are the cases where that never happens, for three reasons:

1. **Small-army economy stalemate (dominant, ~60% of matches).** Armies peak at
   2–6 units and attrite; winners peak at 7–17. Both economies stay intact
   (`bld[5,5]`). Root: `wave_size = 6` does triple duty — it halts military
   production (`saving_for_age2`, `bots/src/lib.rs:537`) *and* triggers the
   attack wave — so the army plateaus at ~6 and trickles out every 1500 ticks
   into attrition. This was **not** a documented debt; it is the biggest one.
2. **Chokepoint crowd jam (real but minority, ~13%).** When an army *does* form,
   a group ordered across the map shares one goal point, one flow field, and one
   1–2 tile land bridge through the center water/forest. Separation is symmetric
   radial repulsion with no queue, priority, or memory; in a dense crowd it
   overpowers the forward flow and reaches a standing-wave equilibrium — a ball
   that never funnels through. Reproduced cleanly on seed 2026 (5 of 7 units
   pinned within 16 tiles of map center, zero reaching the enemy).
3. **Weak closeout (all wins are slow).** Victory requires total annihilation
   (every enemy building *and* villager). Only a concentrated ram mass razes a
   1200-hp town center in reasonable time; the bot trickles single rams that get
   focus-fired one at a time. Addressed indirectly by massing (1) and, later,
   the massed-ram escalation that (2)'s fix unblocks.

The **bot-garrison stalemate** (deferred in SPEC-E4) is downstream of all three:
a turtle behind a shooting town center is unbreakable mostly because attacking
armies never mass or arrive. Once matches resolve, a *bounded* garrison is a
tunable survival tool rather than a permanent stalemate.

## Fix A — break the age-up deadlock so the bot can close out (bots only)

With the economy unfrozen (Fix C), armies now form and reach enemy bases, but a
town center has 1200 hp and armor 3: only a ram (2 + 40 vs buildings) razes it in
reasonable time, and rams need age II. The closeout was deadlocked:
`saving_for_age2` — the gate that stops bleeding food into militia so the bot can
bank the 500 food for age II — required `military >= wave_size` as well as a
grown economy. In a contested match the army attrites and never reaches
`wave_size`, so the bot never banks, never ages up, never builds a ram, and can
never end the game (traced: seeds where both sides sit in age I for the whole
match).

- Gate age-II banking on the **economy alone** (`villagers >= 12`), not on army
  size. Once the economy is established the bot banks for age II regardless of
  how the fighting is going, reaches age II, and its ram production (already
  wood-limited, and wood is plentiful once farms sustain food) closes out.
- Bot-only; `SIM_VERSION` unchanged; the flagship golden is regenerated because
  bot commands change.

**Tests.** The release-gated `formerly_stalling_seeds_now_resolve` runs
previously-stalling seeds (a frozen-economy seed and an age-up-deadlock seed) to
`sim.result().is_some()` within a tick budget — RED before, GREEN after. The
`stall_sweep` example measures the broad effect: the bot-vs-bot stall rate falls
from ~80% to ~60% across the sweep and, crucially, matches now progress (bases
fall, rams appear) instead of freezing. The residual stalls are symmetric-AI
mutual-attrition endgames — further siege-concentration and mop-up tuning is
noted as remaining work, not a regression.

## Fix C — pathing to buildings, and walkable farms (sim-core, SIM_VERSION 12 → 13)

The documented "chokepoint crowd jam" was **mis-diagnosed**. A synthetic test —
20 units ordered through a one-tile gap in a straight wall — funnels through
fine under the current separation; a straight gap was never the failure. Tracing
the frozen economies (seed 3: both sides pinned at `food = 65`, farms built but
never harvested, villagers stuck in `DropOff` at a farm's far edge with a
*reachable* path to the town center) exposed the real root cause:

- **The flow field to any building whose footprint is >= 3x3 is empty.** A unit
  reaching a building targets `building_center`, whose tile for a 3x3 town center
  is the fully-enclosed middle — all eight neighbours are blocked. `integrate()`
  seeded only that one tile, so the field never expanded: cost `UNREACHABLE`
  everywhere, `NO_DIR` everywhere. Units fell back to direct steering toward the
  centre and wedged on any building between them and it. In an open field
  (early game, base assault) direct steering happens to reach the rim; once the
  base fills with buildings, workers on the far side of a farm can no longer
  route back to the town-center drop-off. Food income dies, and with it the
  whole game. This silently broke drop-off, build, and garrison pathing.

The fix, in two parts:

1. **`integrate()` seeds the passable rim of a blocked goal region.** When the
   goal tile is blocked, flood-fill its connected blocked region (bounded) and
   seed every passable tile adjacent to it as a zero-cost source. Units then
   flow to the nearest reachable edge of the building from anywhere. Fixed-point
   / integer only; `OFFSETS` order and the bucket-queue Dijkstra are unchanged.
2. **Farms are walkable.** A farm no longer blocks the grid: villagers gather
   standing on the plot and never wedge against it returning to a drop-off.
   Every other building still blocks. Because a walkable farm cannot be caught
   by the nav check, `apply_build` gains an explicit footprint-overlap check:
   you may pave over your **own** farm (it is razed and replaced, a deliberate
   base reorganisation), but a solid building or an **enemy** farm blocks the
   plot — an enemy farm must be harvested (the raid) or destroyed by attacking
   it, never build-deleted for free. The bot's placement search treats every
   building footprint (farms included) as occupied so it never wastes a farm.

Every unit's trajectory changes, so `SIM_VERSION` is bumped 12 → 13 and the
golden + hashes regenerated in the same commit.

**Result (measured).** The economy unfreezes: peak armies rise from 1-6 to 5-9,
bases actually fall (`bld[0,x]`), and formerly-frozen seeds resolve. The
remaining stalls change character entirely — from "no army, nothing happens" to
"war, base razed, but the winner never hunts the last stray villager", which is
the closeout work in Fix A.

**Tests.** `pathing`: integrating from the centre of a 3x3 blocked footprint
gives outside tiles a real downhill step (RED before, GREEN after); the blocked
1x1 rim-pull test updated to the zero-cost-rim behaviour. `sim-core`: a 20-unit
crowd funnels through a one-tile gap (guards against regressing the mover);
farm-walkability and own-farm-replace / enemy-farm-reject covered by the build
and economy tests. Full-match golden regenerated and `verify`-clean.

## Fix D — transient bot garrison with decay (bots only)

Re-enable bot garrison as a **last-resort** survival tool that cannot become a
permanent fortress. This was reverted once because a garrison turtle never
resolved — but that was before Fix A: rams now break a turtle regardless, so a
bounded garrison is safe.

- Villagers within `PANIC_RADIUS` shelter in the town center only when the
  assault is real (`≥ 3` intruders inside `DEFEND_RADIUS`) **and there is no home
  guard** to fight it off. If soldiers are home they fight and the workers merely
  step back — garrison is the fallback when the base would otherwise be overrun.
- The shelter is transient: `garrison_until = t + GARRISON_DECAY` is refreshed
  while the assault persists, and once it lapses the bot emits `Ungarrison` and
  the workers return to the economy. No hard cap is needed — rams end a turtle.
- The wave/offense scheduler is untouched — garrison never gates the attack.
- Bot-only; no `SIM_VERSION` change; golden regenerated.

**Measured:** the bot-vs-bot stall rate is unchanged within noise (≈63% over 30
seeds vs ≈60% before), i.e. garrison does not reintroduce the stalemate, while
giving the bot (and the same behaviour a human benefits from) a real defensive
option.

**Tests.** A release-gated integration test runs bot matches and asserts a town
center is sheltered and then released (`building_garrison` rises above zero and
later returns to zero) — proving the transient garrison fires and decays.

## Sequencing

A → C → D, lowest-risk first. A resolves the majority of stalls with no sim
change. C is the engine correction that unblocks concentrated sieges. D is safe
only once matches resolve. Each lands in its own commit with its own tests and,
where the sim or the bot changes, a regenerated golden; C additionally bumps
`SIM_VERSION`.

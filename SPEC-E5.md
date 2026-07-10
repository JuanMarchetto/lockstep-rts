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

## Fix A — bot masses and concentrates its army (bots only, no SIM_VERSION)

Decouple "keep producing" from "commit the wave", and let the army grow past the
old plateau before it is thrown away.

- Introduce a muster target `M > wave_size`. Military production no longer halts
  for age-2 banking while `military < M`: the `saving_for_age2` gate only applies
  once the army has reached a real mass, so armies climb to `M` instead of
  parking at 6.
- The attack wave commits when the army reaches `M` (or the periodic timer fires
  with at least `wave_size`, as a liveness backstop so a resource-starved bot
  still eventually attacks). Committed armies keep pressing the enemy base via
  the existing `hunt_target` (enemy buildings first), reinforced rather than
  re-thrown.
- No sim change, so `SIM_VERSION` is unchanged. But bot commands drive the
  flagship golden, so the seed-20260709 replay and its hash sidecar are
  regenerated in the same commit.

**Tests.** A release-gated (`#[cfg_attr(debug_assertions, ignore)]`) bot-vs-bot
regression test asserting that representative previously-stalling seeds reach
`sim.result().is_some()` within a tick budget — RED before the change (they hang
to the cap), GREEN after. Backed by the `stall_sweep` example run across a wider
seed set to confirm the stall rate drops broadly and the flagship still resolves
(no overfitting to the test seeds).

## Fix C — chokepoint crowd pathing (sim-core, SIM_VERSION 12 → 13)

Make separation cooperate with the flow instead of fighting it, so a dense crowd
still drains through a 1-tile gap.

- Decompose the separation vector against the unit's flow direction. Keep the
  component **perpendicular** to flow (lateral de-clumping, so units fan out to
  find the gap) but damp or drop the component that **opposes** flow (kills the
  exit-kickback that shoves the next-in-line back out of the throat).
- Cap total separation magnitude to at most the flow step (unit speed), so the
  crowd gradient can never exceed forward progress at the throat.
- Fixed-point only: integer dot/projection (`>>16` truncating), the existing
  `mag()` isqrt for magnitudes, no float. The bucket rebuild order, `for_each_near`
  visit order, and `OFFSETS`/`DIRS` tie-breaks are unchanged — the determinism
  contract holds. Every unit's per-tick trajectory changes, so `SIM_VERSION` is
  bumped 12 → 13 and the golden + hashes regenerated in the same commit.

**Tests.** A new sim test: a wall bisecting the map with a 1-tile gap, ~20 units
ordered across it, ticked ~1500 — assert the group crosses (min group
distance-to-goal falls below a threshold) — RED now (they knot), GREEN after.
Plus a determinism assertion (two identical runs, identical state hash) and a
`steer.rs` unit test that a follower behind a just-passed unit yields net-forward
velocity along the flow.

## Fix D — transient bot garrison with decay (bots only)

Re-enable bot garrison as a *survival* tool that cannot become a permanent
fortress.

- Villagers within `PANIC_RADIUS` garrison the town center **only** while the
  existing intruder detection reports `≥ 3` enemies inside `DEFEND_RADIUS`.
- Track the last-threat tick. Once no intruder is visible for a decay window,
  force `Ungarrison` and resume gathering. A hard continuous-garrison duration
  cap forces re-exposure even under sustained harassment, so a parked harasser
  cannot pin the base forever.
- The wave/offense scheduler is untouched — garrison never gates the attack.
- Bot-only; no `SIM_VERSION` change; golden regenerated.

**Tests.** Inject 3 intruders near the town center → assert `building_garrison`
rises; remove them, tick past the decay window → assert it empties and villagers
re-emit `Gather`; a parked single harasser → assert release at the hard cap; and
the multi-seed resolution test from Fix A still passes (garrison did not
reintroduce stalls).

## Sequencing

A → C → D, lowest-risk first. A resolves the majority of stalls with no sim
change. C is the engine correction that unblocks concentrated sieges. D is safe
only once matches resolve. Each lands in its own commit with its own tests and,
where the sim or the bot changes, a regenerated golden; C additionally bumps
`SIM_VERSION`.

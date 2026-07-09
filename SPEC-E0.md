# SPEC E0 — Spike determinista

Spec técnico del vertical slice E0 (ver ROADMAP.md). Fija los detalles que ARCHITECTURE.md y los ADRs dejan abiertos. Todo lo que no está acá es E1+.

## Objetivo

Probar el riesgo existencial: la misma sim, compilada a native y wasm, produce `state_hash` idéntico tick a tick en x86, wasmtime, Chrome, Firefox y Safari, sobre un replay de 1.000 ticks con 50 unidades en movimiento. **Gate G1 = el workflow de CI en verde.**

## Crates E0

```
lockstep-rts/
├── sim-core/     # sim pura: fixed-point, RNG, unidades, comandos, hash, replay
├── sim-runner/   # CLI headless: corre un replay, emite hashes (native + wasm32-wasip1)
└── client/       # macroquad: 50 círculos interpolados a 60 fps, click-to-move
```

`pathing`, `net-lockstep`, `sim-data`, `bots` y `signaling-server` no existen en E0. El formato de replay vive como módulo de `sim-core` (se extrae en E2 si el crate `lockstep` lo requiere).

## Tipos numéricos (concreta ADR-1)

| Alias | Tipo | Uso |
|---|---|---|
| `Fx` | `fixed::types::I16F16` (32 bits, 16 fraccionales) | posiciones, velocidades, distancias cortas |
| — | `i64`/`u64` sobre raw bits | productos intermedios y magnitudes al cuadrado (sin alias dedicado) |

- Unidad de mundo: **1.0 = 1 tile**. Mapa E0: 64×64 tiles, llano, sin obstáculos.
- Velocidad en tiles/tick. Tick fijo: **20 Hz** (constante `TICK_RATE`).
- Raíz cuadrada: `u64::isqrt` de std (floor exacto, spec'd, determinista en toda plataforma). Prohibido `f32::sqrt`.
- Overflow: los caminos de gameplay usan ops explícitas (`wrapping_*`/`saturating_*`/widening a `i64`); un overflow implícito es bug y se caza con proptest. `mag()` es exacta en el dominio del mapa y satura en `Fx::MAX` fuera de él (nunca wrapea a negativo). CI compara builds release contra release.
- Enforcement: `#![deny(clippy::float_arithmetic)]` en `sim-core` + `disallowed-types` (clippy.toml) para `HashMap`/`HashSet`.

## RNG

PCG32 propio (implementación de referencia de O'Neill, ~20 líneas, solo ops enteras). Un único stream que vive dentro de `Sim`; el seed (`u64`) viaja en el replay. Tests con vectores conocidos de la suite oficial de PCG.

## Estado y storage

E0 tiene un solo arquetipo: la unidad.

```rust
struct Units {           // SoA, iteración siempre en orden de índice
    pos:    Vec<Vec2Fx>,
    target: Vec<Option<Vec2Fx>>,
    speed:  Vec<Fx>,
}
struct EntityId(u32);    // índice directo; generational indices llegan en E1 con el despawn
```

En E0 las unidades no se destruyen (spawn solo en `Sim::new`). El orden de iteración es el orden de spawn, estable por construcción. Cero `HashMap` en estado.

## API de `Sim`

```rust
let mut sim = Sim::new(SimConfig { seed, map_w, map_h, n_units });
sim.tick(&commands);              // &[PlayerCommand], en orden canónico dado por el caller
let h: u64 = sim.state_hash();
sim.tick_count();                 // u32
sim.positions();                  // &[Vec2Fx] para el render (el cliente interpola)
```

- `Sim::new` spawnea `n_units` en posiciones RNG dentro del mapa.
- El orden canónico de comandos es responsabilidad del caller (replay/net); la sim los procesa en el orden del slice.
- Comando E0 único: `MoveTo { player: u8, units: Vec<EntityId>, target: Vec2Fx }`.

## Sistema de movimiento (todo el gameplay de E0)

Por unidad con `target = Some(t)`: `d = t - pos`; si `|d| <= speed`, `pos = t` y `target = None`; si no, `pos += d * speed / |d|` (magnitud vía `isqrt` sobre raw bits en `u64`). Sin colisiones ni pathfinding. El target se clampea a los bordes del mapa al aplicar el comando; con spawn y targets dentro del mapa, el movimiento nunca sale de él (property test).

## `state_hash`

- Backend: **xxHash64 seed 0** (`twox-hash`), envuelto en `StateHasher` propio que escribe todo como bytes little-endian explícitos (nunca hash de structs por layout; nunca `to_ne_bytes`).
- Recorrido canónico: `sim_version, tick_count, rng_state, n_units, map_w, map_h`, luego por unidad en orden de índice: `pos.x.raw, pos.y.raw, target(flag+raw), speed.raw`. Los dims del mapa entran porque determinan el clamp de targets: el hash pinnea todo estado que afecta comportamiento.
- Todo campo nuevo de estado en E1+ DEBE entrar al recorrido (regla permanente; el test de "campo olvidado" es la property `hash cambia si el estado cambia`).

## Formato de replay v0

Binario little-endian, hand-rolled (formato spec'd acá, sin serde):

```
header:  magic b"LSRP" | version:u16 (=0) | sim_version:u16 | seed:u64
         | map_w:u16 | map_h:u16 | n_units:u16 | n_players:u8 | tick_rate:u8
         | n_ticks:u32 | n_records:u32
records: (tick:u32 | player:u8 | cmd:u8 | payload)*   — orden ascendente por tick
payload MoveTo (cmd=0): n:u16 | unit_ids:[u32;n] | tx:i32 | ty:i32   — raw bits de Fx
```

- Sidecar de hashes: `<replay>.hashes` = `n_ticks × u64` (hash post-tick). Es el oráculo golden del CI; el replay queda en KBs.
- `sim_version` se bumpea ante cualquier cambio de comportamiento de la sim; los golden se regeneran en el mismo commit.
- Decode valida magic/versión/límites (mapa 1..=1024, `n_ticks <= MAX_TICKS = 1_000_000`) y rechaza truncados, desordenados y bytes sobrantes (errores tipados, sin panics — hay property test de "decode de bytes arbitrarios nunca paniquea").

## `sim-runner`

```
sim-runner run golden/e0.lsr --hashes-out out.hashes   # corre y emite hashes
sim-runner verify golden/e0.lsr golden/e0.lsr.hashes   # exit 0/1, diff tick a tick
sim-runner record --seed N --ticks 1000 --units 50 --out e0.lsr   # genera el golden (scripted: waypoints RNG)
```

Compila a native y a `wasm32-wasip1` (wasmtime lo corre con acceso al dir de golden files).

## `client` (demo E0)

- macroquad; sim a 20 Hz por acumulador, render a 60 fps interpolando `pos` previa→actual (floats SOLO acá).
- 50 unidades como círculos; click = `MoveTo` de todas las unidades (comandos van a la misma cola que consumiría el replay).
- Sin UI, sin selección, sin fog. Presupuesto wasm ≤3 MB brotli (medición informativa en CI, no gate en E0).

## Testing (TDD)

| Tipo | Qué |
|---|---|
| Known-answer | PCG32 contra vectores oficiales; `mag` en bordes (0, 1 ulp, triple pitagórica, extremos con saturación) |
| Property (proptest) | `mag` = floor exacto de la raíz en el dominio del mapa · movimiento nunca sale del mapa (mapas rectangulares arbitrarios) ni overshootea por eje · roundtrip encode/decode = identidad · decode de bytes arbitrarios/mutados nunca paniquea · dos `Sim` con mismos inputs → misma secuencia de hashes · estado distinto ⇒ hash distinto (campo por campo, incl. RNG y dims de mapa) |
| Golden | `golden/e0.lsr` (1.000 ticks, 50 unidades, ≥20 waypoints distintos distribuidos) + sidecar; test compara tick a tick |
| wasm | los mismos golden tests bajo `wasm-bindgen-test` (replay y sidecar via `include_bytes!`) |
| CLI | integración de `sim-runner` (`CARGO_BIN_EXE`): record determinista y byte-idéntico al golden commiteado, pipeline record→run→verify, verify detecta corrupción con exit 1 y "desync at tick N", sidecar de longitud errónea, `--ticks` > MAX_TICKS rechazado |

## CI (Gate G1 automatizado)

GitHub Actions, todo en release:

| Job | Runner | Qué |
|---|---|---|
| native | ubuntu | fmt + clippy (`-D warnings`) + `cargo test --workspace` (incluye golden) |
| wasmtime | ubuntu | `sim-runner` a wasm32-wasip1 → `verify` del golden |
| chrome / firefox | ubuntu | `wasm-pack test --headless` de sim-core (golden embebido) |
| safari | macos | `wasm-pack test --headless --safari` |
| size | ubuntu | build wasm del client + brotli, tamaño informativo |

Todos los jobs verifican contra el MISMO sidecar commiteado ⇒ igualdad transitiva de los 5 entornos.

## Criterios de aceptación E0

1. `golden/e0.lsr`: 1.000 ticks, 50 unidades, ≥20 comandos MoveTo distribuidos.
2. CI verde en los 5 entornos comparando hash **tick a tick** contra el sidecar.
3. Cliente wasm corre la misma escena a 60 fps con interpolación.
4. `sim-core` compila con `deny(clippy::float_arithmetic)` y sin `HashMap`/`HashSet`.
5. Replay < 100 KB; sidecar = 8 KB exactos.

## Fuera de scope E0

Pathfinding, colisiones, economía, combate, fog, UI de selección, red, bots, mapa procedural variado, audio, arte (círculos alcanza). Ver SCOPE-V0.md.

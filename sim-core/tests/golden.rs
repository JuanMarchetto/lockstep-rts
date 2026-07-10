use sim_core::command::CommandKind;
use sim_core::replay::Replay;

#[cfg(target_arch = "wasm32")]
wasm_bindgen_test::wasm_bindgen_test_configure!(run_in_browser);

const REPLAY_BYTES: &[u8] = include_bytes!("../../golden/e0.lsr");
const HASH_BYTES: &[u8] = include_bytes!("../../golden/e0.lsr.hashes");

// Gate G1: this exact test body runs on native x86, wasmtime (via sim-runner
// verify) and Chrome/Firefox/Safari (via wasm-pack test), all against the
// same committed sidecar.
#[cfg_attr(not(target_arch = "wasm32"), test)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
fn golden_replay_hashes_match_tick_by_tick() {
    let replay = Replay::decode(REPLAY_BYTES).expect("golden replay must decode");
    assert!(
        replay.header.n_ticks >= 20_000,
        "acceptance: a full bot-vs-bot match"
    );
    assert!(
        replay.records.len() >= 500,
        "acceptance: a real command stream, got {}",
        replay.records.len()
    );
    assert!(
        replay.records.last().unwrap().0 > replay.header.n_ticks / 2,
        "acceptance: commands distributed across the match"
    );
    let has_variety = replay
        .records
        .iter()
        .any(|(_, c)| !matches!(&c.kind, CommandKind::Move { .. } | CommandKind::Stop { .. }));
    assert!(has_variety, "acceptance: economy/combat commands present");
    assert_eq!(
        HASH_BYTES.len(),
        replay.header.n_ticks as usize * 8,
        "sidecar length"
    );
    replay.run(|t, h| {
        let off = t as usize * 8;
        let expected = u64::from_le_bytes(HASH_BYTES[off..off + 8].try_into().unwrap());
        assert_eq!(h, expected, "hash divergence at tick {t}");
    });
}

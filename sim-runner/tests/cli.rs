use std::fs;
use std::path::PathBuf;
use std::process::Command;

fn bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_sim-runner"))
}

fn tmp(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name)
}

fn golden_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../golden")
}

fn record_args(seed: &str, ticks: &str, out: &PathBuf, bots: bool) {
    let mut cmd = bin();
    cmd.args(["record", "--seed", seed, "--ticks", ticks]);
    if bots {
        cmd.arg("--bots");
    }
    let status = cmd.arg("--out").arg(out).status().unwrap();
    assert!(status.success());
}

fn record(seed: &str, ticks: &str, out: &PathBuf) {
    record_args(seed, ticks, out, false);
}

#[test]
fn record_is_deterministic_and_matches_committed_golden() {
    let a = tmp("det-a.lsr");
    let b = tmp("det-b.lsr");
    record_args("20260709", "34000", &a, true);
    record_args("20260709", "34000", &b, true);
    let bytes_a = fs::read(&a).unwrap();
    assert_eq!(
        bytes_a,
        fs::read(&b).unwrap(),
        "record is not deterministic"
    );
    assert_eq!(
        bytes_a,
        fs::read(golden_dir().join("e0.lsr")).unwrap(),
        "record no longer reproduces the committed golden — regenerate goldens or fix the drift"
    );
}

#[test]
fn record_run_verify_pipeline_succeeds() {
    let replay = tmp("pipe.lsr");
    let hashes = tmp("pipe.lsr.hashes");
    record("7", "300", &replay);
    let status = bin()
        .arg("run")
        .arg(&replay)
        .arg("--hashes-out")
        .arg(&hashes)
        .status()
        .unwrap();
    assert!(status.success());
    assert_eq!(fs::metadata(&hashes).unwrap().len(), 300 * 8);
    let out = bin()
        .arg("verify")
        .arg(&replay)
        .arg(&hashes)
        .output()
        .unwrap();
    assert!(out.status.success());
}

#[test]
fn verify_fails_with_desync_tick_on_corrupted_sidecar() {
    let replay = tmp("corrupt.lsr");
    let hashes = tmp("corrupt.lsr.hashes");
    record("11", "100", &replay);
    let status = bin()
        .arg("run")
        .arg(&replay)
        .arg("--hashes-out")
        .arg(&hashes)
        .status()
        .unwrap();
    assert!(status.success());
    let mut bytes = fs::read(&hashes).unwrap();
    bytes[42 * 8] ^= 0xff;
    fs::write(&hashes, bytes).unwrap();
    let out = bin()
        .arg("verify")
        .arg(&replay)
        .arg(&hashes)
        .output()
        .unwrap();
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("desync at tick 42"), "stderr was: {stderr}");
}

#[test]
fn verify_rejects_wrong_length_sidecar() {
    let replay = tmp("short.lsr");
    let hashes = tmp("short.lsr.hashes");
    record("13", "50", &replay);
    fs::write(&hashes, [0u8; 24]).unwrap();
    let out = bin()
        .arg("verify")
        .arg(&replay)
        .arg(&hashes)
        .output()
        .unwrap();
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("sidecar length"), "stderr was: {stderr}");
}

#[test]
fn record_rejects_ticks_beyond_max() {
    let out = bin()
        .args(["record", "--seed", "1", "--ticks", "1000001"])
        .arg("--out")
        .arg(tmp("nope.lsr"))
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("MAX_TICKS"));
}

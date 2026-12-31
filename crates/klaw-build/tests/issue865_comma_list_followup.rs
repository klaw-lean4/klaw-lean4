//! Issue #865 / PR #1213 follow-up (NB-1): pin the `parse_args` call site of
//! `validate_comma_list_paths` with child-process runs of the `klaw-build` binary.
//!
//! The unit tests call the helper and `validate_comma_list_paths` directly, so a
//! mutation that deleted the `parse_args` call site (M12) survived them: the CLI
//! no longer rejected an ambiguous comma path and went on to create `--out`.
//! These tests spawn the real binary and assert:
//!   - `all --raw "<comma dir>" --out <out>` exits 2 with the `--raw` error message
//!     and never creates `<out>` (rejection happens before any side effect),
//!   - the optional `--parse-cache` file-list argument is rejected the same way,
//!   - positive control (INV-10): a comma-free `--raw` directory passes `parse_args`
//!     (the run proceeds to out-dir creation and fails later at `env_setup`, exit 1).

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static SEQ: AtomicU64 = AtomicU64::new(0);

fn klaw_build_bin() -> PathBuf {
    if let Some(p) = option_env!("CARGO_BIN_EXE_klaw-build") {
        let pb = PathBuf::from(p);
        if pb.is_file() {
            return pb;
        }
    }
    if let Ok(cur) = std::env::current_exe() {
        let exe_name = format!("klaw-build{}", std::env::consts::EXE_SUFFIX);
        if let Some(profile_dir) = cur.parent().and_then(|p| p.parent()) {
            let cand = profile_dir.join(&exe_name);
            if cand.is_file() {
                return cand;
            }
        }
    }
    panic!(
        "klaw-build binary not found (run `cargo test -p klaw-build` so the bin target is built)"
    );
}

fn mk_temp_dir(tag: &str) -> PathBuf {
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let d = std::env::temp_dir().join(format!("klaw_865_{tag}_{}_{n}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

fn run_all(rust_root: &std::path::Path, args: &[&str]) -> std::process::Output {
    Command::new(klaw_build_bin())
        .env("KLAW_RUST_ROOT", rust_root)
        .env_remove("KLAW_CACHE_DIR")
        .env_remove("KLAW_GPU")
        .env_remove("KLAW_GPU_REMOTE_URL")
        .env_remove("KLAW_KIWI_LIB")
        .env_remove("KLAW_KIWI_MODEL")
        .arg("all")
        .args(args)
        .output()
        .expect("spawn klaw-build all")
}

#[test]
fn all_rejects_ambiguous_comma_list_paths_in_parse_args_before_out_creation() {
    let dir = mk_temp_dir("parse_args_reject");
    let empty_root = dir.join("empty_rust_root");
    fs::create_dir_all(&empty_root).unwrap();
    let raw_dir = dir.join("raw_ok");
    fs::create_dir_all(&raw_dir).unwrap();
    let comma_dir = dir.join("a,b");
    fs::create_dir_all(&comma_dir).unwrap();
    let comma_file = dir.join("t,1.json");
    fs::write(&comma_file, b"{}").unwrap();
    let raw_dir_s = raw_dir.to_str().unwrap().to_string();
    let comma_dir_s = comma_dir.to_str().unwrap().to_string();
    let comma_file_s = comma_file.to_str().unwrap().to_string();

    // 1. Negative: directory list argument `--raw` naming a single comma directory.
    let out_raw = dir.join("out_raw");
    let out_raw_s = out_raw.to_str().unwrap().to_string();
    let o = run_all(&empty_root, &["--raw", &comma_dir_s, "--out", &out_raw_s]);
    let stderr = String::from_utf8_lossy(&o.stderr);
    assert_eq!(o.status.code(), Some(2), "stderr={stderr}");
    assert!(
        stderr.contains("argument --raw:") && stderr.contains("쉼표"),
        "parse_args must name --raw in the ambiguity error: stderr={stderr}"
    );
    assert!(
        !out_raw.exists(),
        "parse_args rejection must happen before --out is created: {}",
        out_raw.display()
    );

    // 2. Negative: optional file list argument `--parse-cache` (read-only mode) naming a
    //    single comma file.
    let out_pc = dir.join("out_parse_cache");
    let out_pc_s = out_pc.to_str().unwrap().to_string();
    let o = run_all(
        &empty_root,
        &[
            "--raw",
            &raw_dir_s,
            "--out",
            &out_pc_s,
            "--parse-cache",
            &comma_file_s,
            "--parse-cache-readonly",
        ],
    );
    let stderr = String::from_utf8_lossy(&o.stderr);
    assert_eq!(o.status.code(), Some(2), "stderr={stderr}");
    assert!(
        stderr.contains("argument --parse-cache:") && stderr.contains("쉼표"),
        "parse_args must name --parse-cache in the ambiguity error: stderr={stderr}"
    );
    assert!(
        !out_pc.exists(),
        "parse_args rejection must happen before --out is created: {}",
        out_pc.display()
    );

    // 3. Positive control (INV-10): comma-free `--raw` passes parse_args; the run
    //    creates `--out` first and only then fails at env_setup (empty rust root, exit 1).
    let out_ok = dir.join("out_ok");
    let out_ok_s = out_ok.to_str().unwrap().to_string();
    let o = run_all(&empty_root, &["--raw", &raw_dir_s, "--out", &out_ok_s]);
    let stderr = String::from_utf8_lossy(&o.stderr);
    assert_ne!(
        o.status.code(),
        Some(2),
        "comma-free --raw must pass parse_args: stderr={stderr}"
    );
    assert!(
        !stderr.contains("쉼표"),
        "comma-free --raw must not hit the comma ambiguity error: stderr={stderr}"
    );
    assert!(
        out_ok.is_dir(),
        "a parse_args-accepted run creates --out before env_setup: stderr={stderr}"
    );

    let _ = fs::remove_dir_all(&dir);
}

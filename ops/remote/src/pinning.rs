//! 입력 고정 · 버전 검증 · 스냅샷 동기화 (#279).

use crate::cas::sha256_hex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;

pub const SYNCING_MARKER: &str = ".syncing";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileEntry {
    pub size: u64,
    pub sha256: String,
}

fn sha256_file(path: &Path) -> Result<String, String> {
    let mut f = fs::File::open(path).map_err(|e| e.to_string())?;
    let mut h = Sha256::new();
    let mut buf = [0u8; 65536];
    loop {
        let n = f.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    let d = h.finalize();
    let mut s = String::with_capacity(64);
    for b in d {
        use std::fmt::Write;
        let _ = write!(&mut s, "{b:02x}");
    }
    Ok(s)
}

fn walk_manifest(root: &Path, cur: &Path, out: &mut BTreeMap<String, FileEntry>) -> Result<(), String> {
    let mut entries: Vec<PathBuf> = fs::read_dir(cur)
        .map_err(|e| e.to_string())?
        .filter_map(|e| e.ok().map(|x| x.path()))
        .collect();
    entries.sort();
    for p in entries {
        if p.file_name().and_then(|x| x.to_str()) == Some(SYNCING_MARKER) {
            continue;
        }
        if p.is_dir() {
            walk_manifest(root, &p, out)?;
        } else if p.is_file() {
            let rel = p.strip_prefix(root).map_err(|e| e.to_string())?.to_string_lossy().replace('\\', "/");
            let size = fs::metadata(&p).map_err(|e| e.to_string())?.len();
            let sha256 = sha256_file(&p)?;
            out.insert(rel, FileEntry { size, sha256 });
        }
    }
    Ok(())
}

/// 스냅샷 디렉터리의 결정적 파일 매니페스트와 단일 해시를 계산한다(`.syncing` 제외).
pub fn snapshot_manifest(snap_dir: &Path) -> Result<(BTreeMap<String, FileEntry>, String), String> {
    let mut entries = BTreeMap::new();
    if snap_dir.is_dir() {
        walk_manifest(snap_dir, snap_dir, &mut entries)?;
    }
    let mut h = Sha256::new();
    for (rel, rec) in &entries {
        h.update(format!("{rel}\0{}\0{}\n", rec.size, rec.sha256).as_bytes());
    }
    let d = h.finalize();
    let mut digest = String::with_capacity(64);
    for b in d {
        use std::fmt::Write;
        let _ = write!(&mut digest, "{b:02x}");
    }
    Ok((entries, digest))
}

fn cmd_stdout(prog: &str, args: &[&str]) -> String {
    Command::new(prog)
        .args(args)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_else(|| "missing".into())
}

/// Rust·Lean 툴체인 버전과 핵심 매니페스트 파일 해시를 묶은 결정적 해시.
pub fn toolchain_hash(repo_root: Option<&Path>) -> String {
    let mut parts = vec![
        format!("rustc={}", cmd_stdout("rustc", &["--version"])),
        format!("cargo={}", cmd_stdout("cargo", &["--version"])),
    ];
    if let Some(rr) = repo_root {
        for rel in [
            "lean/lean-toolchain",
            "rust/Cargo.toml",
            "rust/Cargo.lock",
            "rust/klaw-gpu/Cargo.toml",
            "rust/klaw-gpu/shaders/earley.wgsl",
            "rust/klaw-gpu/shaders/cyk.wgsl",
            "rust/klaw-gpu/shaders/norm_sat.wgsl",
            "rust/klaw-gpu/shaders/kernels.cu",
            "rust/klaw-gpu/shaders/kernels.ptx",
            "ksem/ksem.py",
            "ksem/klawc.py",
        ] {
            let p = rr.join(rel);
            if let Ok(h) = sha256_file(&p) {
                parts.push(format!("file:{rel}={h}"));
            }
        }
    }
    sha256_hex(parts.join("\n").as_bytes())
}

pub fn git_head_commit(repo_root: &Path) -> String {
    Command::new("git")
        .args(["-C", &repo_root.to_string_lossy(), "rev-parse", "HEAD"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default()
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InputPin {
    #[serde(default)]
    pub shard_id: String,
    pub commit: String,
    pub snapshot_hash: String,
    pub toolchain_hash: String,
}

impl InputPin {
    pub fn new(shard_id: &str, commit: &str, snapshot_hash: &str, toolchain_hash: &str) -> Self {
        Self {
            shard_id: shard_id.to_string(),
            commit: commit.to_string(),
            snapshot_hash: snapshot_hash.to_string(),
            toolchain_hash: toolchain_hash.to_string(),
        }
    }
}

/// 워커 고정값이 작업 고정값과 일치하는지 검증한다. 하나라도 다르면 사유 목록을 반환한다.
pub fn verify_pin(worker_pin: &InputPin, job_pin: &InputPin) -> (bool, Vec<&'static str>) {
    let mut diffs = Vec::new();
    if worker_pin.commit.is_empty() || worker_pin.commit != job_pin.commit {
        diffs.push("commit");
    }
    if worker_pin.snapshot_hash.is_empty() || worker_pin.snapshot_hash != job_pin.snapshot_hash {
        diffs.push("snapshot_hash");
    }
    if worker_pin.toolchain_hash.is_empty() || worker_pin.toolchain_hash != job_pin.toolchain_hash {
        diffs.push("toolchain_hash");
    }
    if !job_pin.shard_id.is_empty() && !worker_pin.shard_id.is_empty() && worker_pin.shard_id != job_pin.shard_id {
        diffs.push("shard_id");
    }
    (diffs.is_empty(), diffs)
}

pub fn is_syncing(snap_dir: &Path) -> bool {
    snap_dir.join(SYNCING_MARKER).exists()
}

/// 원본 스냅샷에서 바뀐 부분만 대상으로 맞춘 뒤 양쪽 매니페스트 해시를 대조한다.
pub fn sync_snapshot(src_dir: &Path, dst_dir: &Path, use_rsync: bool) -> (bool, String, String) {
    if fs::create_dir_all(dst_dir).is_err() {
        return (false, String::new(), String::new());
    }
    let marker = dst_dir.join(SYNCING_MARKER);
    if fs::write(&marker, "syncing\n").is_err() {
        return (false, String::new(), String::new());
    }

    let did_rsync = if use_rsync && !cfg!(windows) {
        Command::new("rsync")
            .args([
                "-az",
                "--delete",
                &format!("--exclude={SYNCING_MARKER}"),
                &format!("{}/", src_dir.display()),
                &format!("{}/", dst_dir.display()),
            ])
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    } else {
        false
    };

    if !did_rsync {
        let Ok((src_m, _)) = snapshot_manifest(src_dir) else {
            return (false, String::new(), String::new());
        };
        let Ok((dst_m, _)) = snapshot_manifest(dst_dir) else {
            return (false, String::new(), String::new());
        };
        for (rel, meta) in &src_m {
            if dst_m.get(rel) != Some(meta) {
                let sp = src_dir.join(rel);
                let dp = dst_dir.join(rel);
                if let Some(parent) = dp.parent() {
                    if fs::create_dir_all(parent).is_err() {
                        return (false, String::new(), String::new());
                    }
                }
                if fs::copy(&sp, &dp).is_err() {
                    return (false, String::new(), String::new());
                }
            }
        }
        for rel in dst_m.keys() {
            if !src_m.contains_key(rel) {
                let _ = fs::remove_file(dst_dir.join(rel));
            }
        }
    }

    let Ok((_, src_hash)) = snapshot_manifest(src_dir) else {
        return (false, String::new(), String::new());
    };
    let Ok((_, dst_hash)) = snapshot_manifest(dst_dir) else {
        return (false, String::new(), String::new());
    };
    if src_hash == dst_hash {
        let _ = fs::remove_file(&marker);
        (true, src_hash, dst_hash)
    } else {
        (false, src_hash, dst_hash)
    }
}

pub fn write_manifest_file(snap_dir: &Path, out_path: &Path) -> Result<String, String> {
    let (entries, digest) = snapshot_manifest(snap_dir)?;
    let payload = serde_json::json!({
        "manifest_hash": digest,
        "files": entries,
    });
    let tmp = PathBuf::from(format!("{}.tmp", out_path.display()));
    let text = serde_json::to_string(&payload).map_err(|e| e.to_string())?;
    fs::write(&tmp, text).map_err(|e| e.to_string())?;
    fs::rename(&tmp, out_path).map_err(|e| e.to_string())?;
    Ok(digest)
}

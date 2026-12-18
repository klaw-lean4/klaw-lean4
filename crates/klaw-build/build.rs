use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const FNV_OFFSET: u64 = 0xcbf29ce484222325;
const FNV_PRIME: u64 = 0x100000001b3;

fn fnv1a64(data: &[u8], mut h: u64) -> u64 {
    for &b in data {
        h ^= b as u64;
        h = h.wrapping_mul(FNV_PRIME);
    }
    h
}

fn collect_files(dir: &Path, ext: Option<&str>, out: &mut Vec<PathBuf>) {
    if !dir.is_dir() {
        return;
    }
    let Ok(rd) = fs::read_dir(dir) else { return };
    for entry in rd.flatten() {
        let p = entry.path();
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with(".") || name == "target" || name == ".lake" {
            continue;
        }
        if p.is_dir() {
            collect_files(&p, ext, out);
        } else if p.is_file() {
            if let Some(want) = ext {
                if p.extension().and_then(|s| s.to_str()) != Some(want) {
                    continue;
                }
            }
            out.push(p);
        }
    }
}

fn hash_files(base: &Path, files: &mut Vec<PathBuf>) -> String {
    files.sort();
    files.dedup();
    let mut h = FNV_OFFSET;
    for p in files.iter() {
        println!("cargo:rerun-if-changed={}", p.display());
        let rel = p.strip_prefix(base).unwrap_or(p);
        h = fnv1a64(rel.to_string_lossy().as_bytes(), h);
        h = fnv1a64(b"\0", h);
        if let Ok(bytes) = fs::read(p) {
            h = fnv1a64(&bytes, h);
        }
        h = fnv1a64(b"\n", h);
    }
    format!("{h:016x}")
}

fn main() {
    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    let crate_root = Path::new(&manifest_dir);
    let crates_dir = crate_root.parent().unwrap_or(crate_root);
    let repo_root = crates_dir.parent().unwrap_or(crates_dir);

    let mut build_files = Vec::new();
    collect_files(&crate_root.join("src"), None, &mut build_files);
    if crate_root.join("Cargo.toml").is_file() {
        build_files.push(crate_root.join("Cargo.toml"));
    }
    let build_hash = hash_files(repo_root, &mut build_files);
    println!("cargo:rustc-env=KLAW_BUILD_SRC_HASH={build_hash}");

    let mut lock_files = Vec::new();
    for f in ["repos.lock.json", "Cargo.toml", "Cargo.lock"] {
        let p = repo_root.join(f);
        if p.is_file() {
            lock_files.push(p);
        }
    }
    let lock_hash = hash_files(repo_root, &mut lock_files);

    let mut pipe_files = Vec::new();
    pipe_files.extend(build_files);
    pipe_files.extend(lock_files);
    collect_files(&repo_root.join("lean"), Some("lean"), &mut pipe_files);
    let pipe_ver = hash_files(repo_root, &mut pipe_files);

    println!("cargo:rustc-env=KLAW_PARSE_CACHE_VER={lock_hash}");
    println!("cargo:rustc-env=KLAW_SEM_BASE_VER={lock_hash}");
    println!("cargo:rustc-env=KLAW_REC_SRC_HASH={lock_hash}");
    println!("cargo:rustc-env=KLAW_KNP_SRC_HASH={lock_hash}");
    println!("cargo:rustc-env=KLAW_PIPELINE_BASE_VER={pipe_ver}");

    let git_head = Command::new("git")
        .args(["rev-parse", "--short=12", "HEAD"])
        .current_dir(repo_root)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".into());
    println!("cargo:rustc-env=KLAW_BUILD_GIT_HEAD={git_head}");
}

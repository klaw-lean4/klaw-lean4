use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const FNV_OFFSET: u64 = 0xcbf29ce484222325;

fn fnv1a64(data: &[u8], mut h: u64) -> u64 {
    for &b in data {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

/// 심볼릭 링크는 대상을 따라간다. 링크 파일이 해시에서 빠져 캐시 버전이 동결되던 경로를 막고,
/// 깨진 링크·순환·일반 파일/디렉터리가 아닌 항목은 조용히 빼지 않고 명시 오류로 드러낸다 (#826 재리뷰).
fn entry_kind(p: &Path) -> bool {
    // true = 디렉터리, false = 일반 파일
    let md = fs::metadata(p).unwrap_or_else(|x| panic!("{}: {x}", p.display()));
    if md.is_dir() {
        true
    } else if md.is_file() {
        false
    } else {
        panic!("일반 파일·디렉터리가 아닙니다: {}", p.display());
    }
}

fn enter_dir(dir: &Path, visited: &mut std::collections::HashSet<PathBuf>) {
    let canon = fs::canonicalize(dir).unwrap_or_else(|x| panic!("{}: {x}", dir.display()));
    if !visited.insert(canon) {
        panic!("디렉터리 순환·별칭이 있습니다: {}", dir.display());
    }
}

fn collect_ext(dir: &Path, ext: &str, out: &mut Vec<PathBuf>) {
    collect_ext_in(dir, ext, out, &mut std::collections::HashSet::new());
}

fn collect_ext_in(
    dir: &Path,
    ext: &str,
    out: &mut Vec<PathBuf>,
    visited: &mut std::collections::HashSet<PathBuf>,
) {
    enter_dir(dir, visited);
    let rd = fs::read_dir(dir).unwrap_or_else(|x| panic!("{}: {x}", dir.display()));
    let mut ents: Vec<_> = rd.map(|e| e.expect("read_dir entry").path()).collect();
    ents.sort();
    for p in ents {
        if entry_kind(&p) {
            collect_ext_in(&p, ext, out, visited);
        } else if p.extension().and_then(|s| s.to_str()) == Some(ext) {
            out.push(p);
        }
    }
}

/// 크레이트 안의 모든 일반 파일(소스·규칙 표·build.rs·Cargo.toml)을 해시에 넣는다.
/// include_str! 데이터 파일 변경이 캐시 버전에 반영되지 않던 경로를 막는다 (#768).
fn collect_all(dir: &Path, out: &mut Vec<PathBuf>) {
    collect_all_in(dir, out, &mut std::collections::HashSet::new());
}

fn collect_all_in(
    dir: &Path,
    out: &mut Vec<PathBuf>,
    visited: &mut std::collections::HashSet<PathBuf>,
) {
    enter_dir(dir, visited);
    println!("cargo:rerun-if-changed={}", dir.display());
    let rd = fs::read_dir(dir).unwrap_or_else(|x| panic!("{}: {x}", dir.display()));
    let mut ents: Vec<_> = rd.map(|e| e.expect("read_dir entry").path()).collect();
    ents.sort();
    for p in ents {
        if matches!(p.file_name().and_then(|n| n.to_str()), Some("target" | ".git")) {
            continue;
        }
        if entry_kind(&p) {
            collect_all_in(&p, out, visited);
        } else {
            out.push(p);
        }
    }
}

fn collect_crate(rust_root: &Path, name: &str, out: &mut Vec<PathBuf>) {
    let dir = rust_root.join(name);
    if !dir.join("Cargo.toml").is_file() {
        panic!("크레이트가 없습니다: {}", dir.display());
    }
    collect_all(&dir, out);
}

fn hash_files(base: &Path, files: &mut Vec<PathBuf>) -> String {
    files.sort();
    files.dedup();
    let mut h = FNV_OFFSET;
    for f in files.iter() {
        println!("cargo:rerun-if-changed={}", f.display());
        if let Ok(rel) = f.strip_prefix(base) {
            let rel_str = rel.to_string_lossy().replace('\\', "/");
            h = fnv1a64(rel_str.as_bytes(), h);
            h = fnv1a64(&[0], h);
        }
        let bytes = fs::read(f).unwrap_or_else(|x| panic!("{}: {x}", f.display()));
        h = fnv1a64(&bytes, h);
        h = fnv1a64(&[0xff], h);
    }
    format!("{h:016x}")
}

fn main() {
    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    let root = Path::new(&manifest_dir);
    let rust_root = root.parent().unwrap_or(root);
    let repo_root = rust_root.parent().unwrap_or(rust_root);

    // 0. klaw-build 자체 해시 (기존 KLAW_BUILD_SRC_HASH 호환)
    let mut build_files = Vec::new();
    collect_all(root, &mut build_files);
    let build_hash = hash_files(root, &mut build_files);
    println!("cargo:rustc-env=KLAW_BUILD_SRC_HASH={build_hash}");

    // 1. parse_cache_ver: klaw-xml
    let mut parse_files = Vec::new();
    collect_crate(rust_root, "klaw-xml", &mut parse_files);
    let parse_ver = hash_files(repo_root, &mut parse_files);
    println!("cargo:rustc-env=KLAW_PARSE_CACHE_VER={parse_ver}");

    // 2. sem_base_ver: ksem-front + ksem-earley + klaw-sem + 규칙 표(kb_term_rules.json, norm_rules.json)
    let mut sem_files = Vec::new();
    collect_crate(rust_root, "ksem-front", &mut sem_files);
    collect_crate(rust_root, "ksem-earley", &mut sem_files);
    collect_crate(rust_root, "klaw-sem", &mut sem_files);
    for extra in [
        rust_root.join("ksem-front/data/kb_term_rules.json"),
        rust_root.join("ksem-front/norm_rules.json"),
        rust_root.join("klaw-sem/src/lib.rs"),
        rust_root.join("klaw-sem/src/sem.rs"),
    ] {
        if !extra.is_file() {
            panic!("규칙 표가 없습니다: {}", extra.display());
        }
        sem_files.push(extra);
    }
    let sem_base_ver = hash_files(repo_root, &mut sem_files);
    println!("cargo:rustc-env=KLAW_SEM_BASE_VER={sem_base_ver}");

    // 3. rec_src_hash: klaw-rec
    let mut rec_files = Vec::new();
    collect_crate(rust_root, "klaw-rec", &mut rec_files);
    let rec_hash = hash_files(repo_root, &mut rec_files);
    println!("cargo:rustc-env=KLAW_REC_SRC_HASH={rec_hash}");

    // 4. knp_src_hash: klaw-knp
    let mut knp_files = Vec::new();
    collect_crate(rust_root, "klaw-knp", &mut knp_files);
    let knp_hash = hash_files(repo_root, &mut knp_files);
    println!("cargo:rustc-env=KLAW_KNP_SRC_HASH={knp_hash}");

    // 5. pipeline_base_ver: 전 파이프라인 크레이트 + 규칙 표 + lean/KLawC/**
    let mut pipe_files = Vec::new();
    pipe_files.extend(parse_files);
    pipe_files.extend(sem_files);
    pipe_files.extend(rec_files);
    pipe_files.extend(knp_files);
    for c in [
        "klaw-resolve",
        "klaw-check",
        "klaw-emit",
        "klaw-tables",
        "klaw-num",
        "klaw-norm",
        "klaw-audit",
        "klaw-build",
    ] {
        collect_crate(rust_root, c, &mut pipe_files);
    }
    collect_ext(&repo_root.join("lean/KLawC"), "lean", &mut pipe_files);
    for extra in [rust_root.join("Cargo.toml"), rust_root.join("Cargo.lock")] {
        if !extra.is_file() {
            panic!("워크스페이스 파일이 없습니다: {}", extra.display());
        }
        pipe_files.push(extra);
    }
    let pipe_ver = hash_files(repo_root, &mut pipe_files);
    println!("cargo:rustc-env=KLAW_PIPELINE_BASE_VER={pipe_ver}");

    if let Ok(o) = Command::new("git")
        .args(["rev-parse", "--git-path", "HEAD"])
        .current_dir(repo_root)
        .output()
    {
        if o.status.success() {
            let head_path = PathBuf::from(String::from_utf8_lossy(&o.stdout).trim());
            let abs = if head_path.is_absolute() {
                head_path
            } else {
                repo_root.join(head_path)
            };
            if abs.is_file() {
                println!("cargo:rerun-if-changed={}", abs.display());
            }
        }
    }
    let git_head = Command::new("git")
        .args(["rev-parse", "--short=12", "HEAD"])
        .current_dir(root)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_else(|| "unknown".into());
    println!("cargo:rustc-env=KLAW_BUILD_GIT_HEAD={git_head}");
}

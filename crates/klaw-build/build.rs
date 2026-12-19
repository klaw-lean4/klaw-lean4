mod buildsig;

use std::path::{Path, PathBuf};

fn emit_rerun(paths: &[PathBuf]) {
    let mut seen: Vec<String> = Vec::new();
    for p in paths {
        match buildsig::rerun_line(p) {
            Ok(line) => {
                if seen.iter().any(|x| x == &line) {
                    continue;
                }
                seen.push(line.clone());
                println!("{line}");
            }
            Err(msg) => {
                println!("cargo:warning={msg}");
            }
        }
    }
}

fn fail(msg: &str) -> ! {
    eprintln!("klaw-build build.rs: {msg}");
    println!("cargo:warning=klaw-build build.rs: {msg}");
    std::process::exit(1);
}

fn main() {
    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    let crate_root = Path::new(&manifest_dir);
    let crates_dir = crate_root.parent().unwrap_or(crate_root);
    let repo_root = crates_dir.parent().unwrap_or(crates_dir);

    // 소스 수집: 파일 경로와 디렉터리 경로를 모두 감시한다(#800).
    // 디렉터리 감시가 있어 새 파일 추가·삭제도 빌드 스크립트를 다시 돌린다.
    let src_collected = buildsig::collect_files(&crate_root.join("src"), None, &[]).unwrap_or_else(|m| fail(&m));
    let mut build_files: Vec<PathBuf> = src_collected.files;
    let mut watch: Vec<PathBuf> = src_collected.dirs;
    for f in ["Cargo.toml", "build.rs", "buildsig.rs"] {
        let p = crate_root.join(f);
        if p.is_file() {
            build_files.push(p);
        }
    }
    let build_hash = buildsig::hash_files(repo_root, &build_files).unwrap_or_else(|m| fail(&m));
    println!("cargo:rustc-env=KLAW_BUILD_SRC_HASH={build_hash}");

    let mut lock_files: Vec<PathBuf> = Vec::new();
    for f in ["repos.lock.json", "Cargo.toml", "Cargo.lock"] {
        let p = repo_root.join(f);
        if p.is_file() {
            lock_files.push(p);
        }
    }
    let lock_hash = buildsig::hash_files(repo_root, &lock_files).unwrap_or_else(|m| fail(&m));

    // Lean 파이프라인 입력은 루트 import 목록·매니페스트·툴체인을 포함하고
    // 예제(KLawC/Examples)는 뺀다(#800).
    let lean = buildsig::collect_lean_pipeline(repo_root).unwrap_or_else(|m| fail(&m));
    let mut pipe_files: Vec<PathBuf> = build_files.clone();
    pipe_files.extend(lock_files.iter().cloned());
    pipe_files.extend(lean.files);
    let pipe_ver = buildsig::hash_files(repo_root, &pipe_files).unwrap_or_else(|m| fail(&m));

    println!("cargo:rustc-env=KLAW_PARSE_CACHE_VER={lock_hash}");
    println!("cargo:rustc-env=KLAW_SEM_BASE_VER={lock_hash}");
    println!("cargo:rustc-env=KLAW_REC_SRC_HASH={lock_hash}");
    println!("cargo:rustc-env=KLAW_KNP_SRC_HASH={lock_hash}");
    println!("cargo:rustc-env=KLAW_PIPELINE_BASE_VER={pipe_ver}");

    let git = buildsig::git_info(repo_root);
    for w in &git.warnings {
        println!("cargo:warning={w}");
    }
    println!("cargo:rustc-env=KLAW_BUILD_GIT_HEAD={}", git.head);

    watch.extend(build_files.iter().cloned());
    watch.extend(lock_files.iter().cloned());
    watch.extend(lean.dirs);
    watch.extend(git.watch);
    // build.rs 자체와 소스 루트는 항상 포함(위에서 이미 존재하는 경로만 추가됨).
    if crate_root.join("src").is_dir() {
        watch.push(crate_root.join("src"));
    }
    emit_rerun(&watch);
}

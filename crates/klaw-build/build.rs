mod buildsig;

use std::path::{Path, PathBuf};

fn emit_rerun(paths: &[PathBuf]) {
    let mut seen: Vec<String> = Vec::new();
    for p in paths {
        match buildsig::rerun_line(p) {
            Ok(line) => {
                if seen.contains(&line) {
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

    let repos_lock_path = repo_root.join("repos.lock.json");
    let mut lock_files: Vec<PathBuf> = Vec::new();
    for f in ["repos.lock.json", "Cargo.toml"] {
        let p = repo_root.join(f);
        if p.is_file() {
            lock_files.push(p);
        }
    }
    let revs = if repos_lock_path.is_file() {
        let txt = std::fs::read_to_string(&repos_lock_path).unwrap_or_else(|e| fail(&format!("repos.lock.json 읽기 실패: {e}")));
        buildsig::parse_repos_lock_revs(&txt).unwrap_or_else(|m| fail(&m))
    } else {
        std::collections::BTreeMap::new()
    };
    let rev_of = |name: &str| -> &[u8] {
        revs.get(name).map(|s| s.as_bytes()).unwrap_or(b"")
    };

    // #1016 (PR-1): 단일 lock_hash 대신 단계별 베이스 서명을 저장소 rev 단위로 분리한다.
    // 무관 저장소(klaw-web, klaw-store, klaw-spec)나 Cargo.lock 변경은 parse/sem/rec/knp 키를 깨지 않는다.
    let parse_raw_ver = buildsig::hash_parts(&[b"parse_raw_v2", rev_of("klaw-ingest")]);
    let main_rs_path = crate_root.join("src").join("main.rs");
    let main_rs_src = std::fs::read_to_string(&main_rs_path).unwrap_or_else(|e| fail(&format!("src/main.rs 읽기 실패: {e}")));
    let ctx_fns_norm = buildsig::extract_fn_normalized(&main_rs_src, &["skeleton", "context_view"])
        .unwrap_or_else(|m| fail(&m));
    let parse_ctx_ver = buildsig::hash_parts(&[b"parse_ctx_v2", parse_raw_ver.as_bytes(), ctx_fns_norm.as_bytes()]);
    let sem_base_ver = buildsig::hash_parts(&[b"sem_base_v2", rev_of("klaw-parser"), rev_of("klaw-verify")]);
    let rec_src_hash = buildsig::hash_parts(&[b"rec_src_v2", rev_of("klaw-parser"), rev_of("klaw-verify")]);
    let knp_src_hash = buildsig::hash_parts(&[b"knp_src_v2", rev_of("klaw-parser")]);

    // Lean 파이프라인 입력은 루트 import 목록·매니페스트·툴체인을 포함하고
    // 예제(KLawC/Examples)는 뺀다(#800). 무관 저장소(klaw-web, klaw-store)는 제외한다.
    let lean = buildsig::collect_lean_pipeline(repo_root).unwrap_or_else(|m| fail(&m));
    let mut pipe_files: Vec<PathBuf> = build_files.clone();
    pipe_files.extend(lean.files);
    let pipe_files_hash = buildsig::hash_files(repo_root, &pipe_files).unwrap_or_else(|m| fail(&m));
    let pipe_ver = buildsig::hash_parts(&[
        b"pipe_v2",
        pipe_files_hash.as_bytes(),
        rev_of("klaw-ingest"),
        rev_of("klaw-parser"),
        rev_of("klaw-verify"),
    ]);

    println!("cargo:rustc-env=KLAW_PARSE_CACHE_VER={parse_raw_ver}");
    println!("cargo:rustc-env=KLAW_PARSE_CTX_VER={parse_ctx_ver}");
    println!("cargo:rustc-env=KLAW_SEM_BASE_VER={sem_base_ver}");
    println!("cargo:rustc-env=KLAW_REC_SRC_HASH={rec_src_hash}");
    println!("cargo:rustc-env=KLAW_KNP_SRC_HASH={knp_src_hash}");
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

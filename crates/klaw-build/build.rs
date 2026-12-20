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

    let src_collected = buildsig::collect_files(&crate_root.join("src"), None, &[]).unwrap_or_else(|m| fail(&m));
    let mut build_files: Vec<PathBuf> = src_collected.files;
    let mut watch: Vec<PathBuf> = src_collected.dirs;
    for f in ["Cargo.toml", "build.rs", "buildsig.rs"] {
        let p = crate_root.join(f);
        if !p.is_file() {
            fail(&format!("필수 크레이트 파일이 없습니다: {}", p.display()));
        }
        build_files.push(p);
    }
    let parse_pack_rs_path = crate_root.join("src").join("parse_pack.rs");
    // BLK-2: build_src_hash 는 단계 서명 DAG(laws_set 이하)에 들어간다. parse_pack.rs 의 압축·포맷
    // 구현(레벨/크레이트/재개)을 여기서 해싱하면 압축 파라미터 변경만으로 12단계가 전량 무효화된다.
    // parse_pack.rs 의 AST 의미는 PACK_SEMANTIC_VER+의미 함수로 parse_raw_ver 가 따로 추적하므로,
    // build_src_hash 에서는 parse_pack.rs 를 빼고 나머지 생산 코드만 해싱한다.
    let build_hash_files: Vec<PathBuf> = build_files
        .iter()
        .filter(|p| p.file_name() != parse_pack_rs_path.file_name())
        .cloned()
        .collect();
    let build_hash = buildsig::hash_files(repo_root, &build_hash_files).unwrap_or_else(|m| fail(&m));
    println!("cargo:rustc-env=KLAW_BUILD_SRC_HASH={build_hash}");

    let repos_lock_path = repo_root.join("repos.lock.json");
    let root_cargo_toml_path = repo_root.join("Cargo.toml");
    let root_cargo_lock_path = repo_root.join("Cargo.lock");
    for req in [&repos_lock_path, &root_cargo_toml_path] {
        if !req.is_file() {
            fail(&format!("필수 워크스페이스 파일이 없습니다: {}", req.display()));
        }
    }
    let mut lock_files: Vec<PathBuf> = vec![repos_lock_path.clone(), root_cargo_toml_path.clone()];
    if root_cargo_lock_path.is_file() {
        lock_files.push(root_cargo_lock_path.clone());
    }

    let repos_lock_txt = std::fs::read_to_string(&repos_lock_path)
        .unwrap_or_else(|e| fail(&format!("repos.lock.json 읽기 실패: {e}")));
    let root_cargo_toml_txt = std::fs::read_to_string(&root_cargo_toml_path)
        .unwrap_or_else(|e| fail(&format!("루트 Cargo.toml 읽기 실패: {e}")));
    let parse_pack_rs_src = std::fs::read_to_string(&parse_pack_rs_path)
        .unwrap_or_else(|e| fail(&format!("src/parse_pack.rs 읽기 실패: {e}")));
    let main_rs_path = crate_root.join("src").join("main.rs");
    let main_rs_src = std::fs::read_to_string(&main_rs_path)
        .unwrap_or_else(|e| fail(&format!("src/main.rs 읽기 실패: {e}")));
    let crate_cargo_toml_path = crate_root.join("Cargo.toml");
    let crate_cargo_toml_txt = std::fs::read_to_string(&crate_cargo_toml_path)
        .unwrap_or_else(|e| fail(&format!("크레이트 Cargo.toml 읽기 실패: {e}")));
    let cargo_lock_txt = if root_cargo_lock_path.is_file() {
        std::fs::read_to_string(&root_cargo_lock_path)
            .unwrap_or_else(|e| fail(&format!("루트 Cargo.lock 읽기 실패: {e}")))
    } else {
        String::new()
    };

    let lean = buildsig::collect_lean_pipeline(repo_root).unwrap_or_else(|m| fail(&m));
    let mut pipe_files: Vec<PathBuf> = build_files.clone();
    pipe_files.extend(lean.files);
    pipe_files.push(root_cargo_toml_path);
    if root_cargo_lock_path.is_file() {
        pipe_files.push(root_cargo_lock_path.clone());
    }
    let pipe_files_hash = buildsig::hash_files(repo_root, &pipe_files).unwrap_or_else(|m| fail(&m));

    let sigs = buildsig::compute_stage_base_sigs(
        &repos_lock_txt,
        &root_cargo_toml_txt,
        &crate_cargo_toml_txt,
        &cargo_lock_txt,
        &parse_pack_rs_src,
        &main_rs_src,
        &pipe_files_hash,
    )
    .unwrap_or_else(|m| fail(&m));

    println!("cargo:rustc-env=KLAW_PARSE_CACHE_VER={}", sigs.parse_raw_ver);
    println!("cargo:rustc-env=KLAW_PARSE_CTX_VER={}", sigs.parse_ctx_ver);
    println!("cargo:rustc-env=KLAW_SEM_BASE_VER={}", sigs.sem_base_ver);
    println!("cargo:rustc-env=KLAW_REC_SRC_HASH={}", sigs.rec_src_hash);
    println!("cargo:rustc-env=KLAW_KNP_SRC_HASH={}", sigs.knp_src_hash);
    println!("cargo:rustc-env=KLAW_PIPELINE_BASE_VER={}", sigs.pipeline_base_ver);

    let git = buildsig::git_info(repo_root);
    for w in &git.warnings {
        println!("cargo:warning={w}");
    }
    println!("cargo:rustc-env=KLAW_BUILD_GIT_HEAD={}", git.head);

    watch.extend(build_files.iter().cloned());
    watch.extend(lock_files.iter().cloned());
    // 빌드 시점에 없던 루트 Cargo.lock 이 나중에 생겨도 추적하도록 경로를 항상 감시한다.
    watch.push(root_cargo_lock_path.clone());
    watch.extend(lean.dirs);
    watch.extend(git.watch);
    if crate_root.join("src").is_dir() {
        watch.push(crate_root.join("src"));
    }
    emit_rerun(&watch);
}

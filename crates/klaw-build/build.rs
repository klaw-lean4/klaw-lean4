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

    // #1064 BLK-1: `klaw-pack` 으로 분리된 공통 모듈(`conv`, `pickle`, `pyjson`, `lib` 등)과
    // `crates/klaw-pack/Cargo.toml` 도 `build_hash`/`pipe_files_hash` 서명 입력에 포함한다.
    // (`parse_pack.rs` 만 기존 규칙대로 압축·포맷 구현 분리 대상으로 제외한다.)
    let klaw_pack_root = crates_dir.join("klaw-pack");
    let klaw_pack_src_dir = klaw_pack_root.join("src");
    let klaw_pack_cargo_toml_path = klaw_pack_root.join("Cargo.toml");
    let parse_pack_rs_path = klaw_pack_src_dir.join("parse_pack.rs");
    let conv_rs_path = klaw_pack_src_dir.join("conv.rs");
    let pickle_rs_path = klaw_pack_src_dir.join("pickle.rs");
    let pyjson_rs_path = klaw_pack_src_dir.join("pyjson.rs");
    let pack_lib_rs_path = klaw_pack_src_dir.join("lib.rs");
    for req in [
        &klaw_pack_cargo_toml_path,
        &pack_lib_rs_path,
        &parse_pack_rs_path,
        &conv_rs_path,
        &pickle_rs_path,
        &pyjson_rs_path,
    ] {
        if !req.is_file() {
            fail(&format!("필수 klaw-pack 파일이 없습니다: {}", req.display()));
        }
    }
    let pack_collected = buildsig::collect_files(&klaw_pack_src_dir, None, &[]).unwrap_or_else(|m| fail(&m));
    build_files.extend(pack_collected.files);
    build_files.push(klaw_pack_cargo_toml_path.clone());
    watch.extend(pack_collected.dirs);

    let crate_cargo_toml_path = crate_root.join("Cargo.toml");
    let repos_lock_path = repo_root.join("repos.lock.json");
    let root_cargo_toml_path = repo_root.join("Cargo.toml");
    let root_cargo_lock_path = repo_root.join("Cargo.lock");
    // Cargo.lock 부재를 빈 지문으로 통과시키면 확정 버전이 서명에서 빠진다(fail-closed).
    for req in [&repos_lock_path, &root_cargo_toml_path, &root_cargo_lock_path] {
        if !req.is_file() {
            fail(&format!("필수 워크스페이스 파일이 없습니다: {}", req.display()));
        }
    }
    let lock_files: Vec<PathBuf> = vec![
        repos_lock_path.clone(),
        root_cargo_toml_path.clone(),
        root_cargo_lock_path.clone(),
    ];

    let repos_lock_txt = std::fs::read_to_string(&repos_lock_path)
        .unwrap_or_else(|e| fail(&format!("repos.lock.json 읽기 실패: {e}")));
    let root_cargo_toml_txt = std::fs::read_to_string(&root_cargo_toml_path)
        .unwrap_or_else(|e| fail(&format!("루트 Cargo.toml 읽기 실패: {e}")));
    let pack_lib_rs_src = std::fs::read_to_string(&pack_lib_rs_path)
        .unwrap_or_else(|e| fail(&format!("crates/klaw-pack/src/lib.rs 읽기 실패: {e}")));
    let parse_pack_rs_src = std::fs::read_to_string(&parse_pack_rs_path)
        .unwrap_or_else(|e| fail(&format!("crates/klaw-pack/src/parse_pack.rs 읽기 실패: {e}")));
    let conv_rs_src = std::fs::read_to_string(&conv_rs_path)
        .unwrap_or_else(|e| fail(&format!("crates/klaw-pack/src/conv.rs 읽기 실패: {e}")));
    let pickle_rs_src = std::fs::read_to_string(&pickle_rs_path)
        .unwrap_or_else(|e| fail(&format!("crates/klaw-pack/src/pickle.rs 읽기 실패: {e}")));
    let pyjson_rs_src = std::fs::read_to_string(&pyjson_rs_path)
        .unwrap_or_else(|e| fail(&format!("crates/klaw-pack/src/pyjson.rs 읽기 실패: {e}")));
    let pack_cargo_toml_txt = std::fs::read_to_string(&klaw_pack_cargo_toml_path)
        .unwrap_or_else(|e| fail(&format!("crates/klaw-pack/Cargo.toml 읽기 실패: {e}")));
    let main_rs_path = crate_root.join("src").join("main.rs");
    let main_rs_src = std::fs::read_to_string(&main_rs_path)
        .unwrap_or_else(|e| fail(&format!("src/main.rs 읽기 실패: {e}")));
    let crate_cargo_toml_txt = std::fs::read_to_string(&crate_cargo_toml_path)
        .unwrap_or_else(|e| fail(&format!("크레이트 Cargo.toml 읽기 실패: {e}")));
    let cargo_lock_txt = std::fs::read_to_string(&root_cargo_lock_path)
        .unwrap_or_else(|e| fail(&format!("루트 Cargo.lock 읽기 실패: {e}")));

    // BLK-2 + NB-2 + NB-3 + #1064 BLK-1:
    // - build_src_hash 와 pipeline_ver 는 parse_pack.rs 압축·포맷 구현과 코덱 전용 의존성(zstd/flate2)
    //   변경에 회전하지 않도록 분리하되, klaw-pack 의 비코덱 의미 소스(conv·pickle·pyjson·lib)는 포함한다.
    // - Rust 소스는 토큰 정규화(`strip_rust_for_hash`: 주석·`#[cfg(test)]` 제외, 문법 오류 시 fail-closed)로
    //   해싱해 테스트·주석 수정이 12단계를 불필요하게 무효화하지 않게 한다.
    // - 루트/크레이트/klaw-pack Cargo.toml 및 Cargo.lock 원문 대신 비코덱 의미 의존성의 전이 폐쇄 스펙만 서명에 반영한다.
    let build_hash_files: Vec<PathBuf> = build_files
        .iter()
        .filter(|p| {
            *p != &parse_pack_rs_path
                && *p != &crate_cargo_toml_path
                && *p != &klaw_pack_cargo_toml_path
        })
        .cloned()
        .collect();
    let mut non_codec_key_set: std::collections::BTreeSet<String> =
        buildsig::extract_non_codec_crate_dep_keys(&crate_cargo_toml_txt)
            .unwrap_or_else(|m| fail(&m))
            .into_iter()
            .collect();
    for k in buildsig::extract_non_codec_crate_dep_keys(&pack_cargo_toml_txt)
        .unwrap_or_else(|m| fail(&m))
    {
        non_codec_key_set.insert(k);
    }
    let crate_non_codec_keys: Vec<String> = non_codec_key_set.into_iter().collect();
    let crate_non_codec_refs: Vec<&str> = crate_non_codec_keys.iter().map(String::as_str).collect();
    let crate_non_codec_spec = format!(
        "{}\n{}\n{}\n{}",
        buildsig::extract_toml_dep_specs(&root_cargo_toml_txt, &crate_non_codec_refs)
            .unwrap_or_else(|m| fail(&m)),
        buildsig::extract_toml_dep_specs(&crate_cargo_toml_txt, &crate_non_codec_refs)
            .unwrap_or_else(|m| fail(&m)),
        buildsig::extract_toml_dep_specs(&pack_cargo_toml_txt, &crate_non_codec_refs)
            .unwrap_or_else(|m| fail(&m)),
        buildsig::extract_cargolock_dep_specs(&cargo_lock_txt, &crate_non_codec_refs)
            .unwrap_or_else(|m| fail(&m)),
    );
    let build_hash = buildsig::hash_files_rust_normalized(
        repo_root,
        &build_hash_files,
        &[("crates/klaw-build+klaw-pack/Cargo.toml#non-codec", crate_non_codec_spec.as_bytes())],
    )
    .unwrap_or_else(|m| fail(&m));
    println!("cargo:rustc-env=KLAW_BUILD_SRC_HASH={build_hash}");

    let lean = buildsig::collect_lean_pipeline(repo_root).unwrap_or_else(|m| fail(&m));
    let mut pipe_files: Vec<PathBuf> = build_hash_files;
    pipe_files.extend(lean.files);
    let pipe_files_hash =
        buildsig::hash_files_rust_normalized(repo_root, &pipe_files, &[]).unwrap_or_else(|m| fail(&m));

    let pack_srcs = buildsig::KlawPackSources {
        lib_rs: &pack_lib_rs_src,
        parse_pack_rs: &parse_pack_rs_src,
        conv_rs: &conv_rs_src,
        pickle_rs: &pickle_rs_src,
        pyjson_rs: &pyjson_rs_src,
        pack_cargo_toml: &pack_cargo_toml_txt,
    };
    let sigs = buildsig::compute_stage_base_sigs(
        &repos_lock_txt,
        &root_cargo_toml_txt,
        &crate_cargo_toml_txt,
        &cargo_lock_txt,
        &pack_srcs,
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
    watch.extend(lean.dirs);
    watch.extend(git.watch);
    if crate_root.join("src").is_dir() {
        watch.push(crate_root.join("src"));
    }
    let klaw_pack_src = crates_dir.join("klaw-pack").join("src");
    if klaw_pack_src.is_dir() {
        watch.push(klaw_pack_src);
    }
    emit_rerun(&watch);
}

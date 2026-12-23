//! klaw-emit --laws L.jsonl --refs R.jsonl --faults F.jsonl --out OUT [--kernel DIR] [--jobs N] [--mods FILE]
//!
//! 파이썬 `klawc.emit(laws, refs, faults, out)` 과 같은 파일을 OUT/lean 아래에 쓴다.
//! 반환값(mods)은 JSON 배열 한 줄로 stdout(또는 --mods FILE)에, 요약은 stderr 에 쓴다.
//!
//! klaw-emit checks --in DIR --out OUT [--mutations FILE] [--jobs N]
//!   파이썬 `ksemcheck.emit_checks` 와 같은 Checks/*.lean, check_symbols.json 을 쓴다.
//!   stdout: {"mods": [...], "certs_ok": N, "certs_skipped": M, "certs_over_cap": A, "certs_convert_failed": B, "certs_sat": S, "res_skipped": R}
//! klaw-emit penalty --rows P.jsonl --out OUT
//!   파이썬 `klawc.emit_penalty_targets(rows, out, write_if_changed)` 와 같은 KLawC/PenaltyTargets.lean 을 쓴다
//!   (행이 없으면 지운다). stdout: 반환값(mods) JSON 배열.
//! klaw-emit shards --mods FILE --out OUT
//!   파이썬 `klawc.stage_shards` 와 같은 Shards/*.lean, KLawC.lean 을 쓴다. stdout: 샤드 모듈 이름 JSON 배열.

use std::path::{Path, PathBuf};

fn usage() -> ! {
    eprintln!("usage: klaw-emit checks --in DIR --out OUT [--mutations FILE] [--jobs N]");
    eprintln!("       klaw-emit shards --mods FILE --out OUT");
    eprintln!("       klaw-emit penalty --rows FILE --out OUT");
    eprintln!("       klaw-emit --laws FILE --refs FILE --faults FILE --out DIR [--kernel DIR] [--jobs N] [--mods FILE]");
    eprintln!("       klaw-emit --cache-sig");
    std::process::exit(2);
}

/// 인자 하나를 값으로 받는다. 다음 인자가 없거나 옵션(`--…`)이면 사용법 오류다
/// (예전에는 `--mods --out` 이 `--out` 을 값으로 흡수했다, #823).
fn value(args: &mut std::iter::Peekable<std::vec::IntoIter<String>>) -> PathBuf {
    match args.peek() {
        Some(a) if !a.starts_with("--") => PathBuf::from(args.next().unwrap()),
        _ => usage(),
    }
}

/// 같은 옵션을 두 번 주면 마지막 값이 조용히 이기지 않고 사용법 오류다.
fn set_once<T>(slot: &mut Option<T>, v: T) {
    if slot.is_some() {
        usage();
    }
    *slot = Some(v);
}

const MAX_JOBS: usize = 1024;

fn parse_jobs(v: PathBuf) -> usize {
    let n: usize = v
        .to_str()
        .and_then(|s| s.parse().ok())
        .unwrap_or_else(|| usage());
    // 0 은 스레드 수가 아니라 "기본값"으로 조용히 해석되던 값이다(#823).
    if n == 0 || n > MAX_JOBS {
        eprintln!(
            "klaw-emit: --jobs 는 1 이상 {} 이하여야 한다: {}",
            MAX_JOBS, n
        );
        std::process::exit(2);
    }
    n
}

/// `--jobs` 를 주지 않으면 rayon 기본(코어 수)을 쓴다.
fn pool(jobs: Option<usize>) -> rayon::ThreadPool {
    let b = match jobs {
        Some(n) => rayon::ThreadPoolBuilder::new().num_threads(n),
        None => rayon::ThreadPoolBuilder::new(),
    };
    b.build()
        .unwrap_or_else(|e| die(format!("스레드 풀 생성 실패: {}", e)))
}

fn die(e: String) -> ! {
    eprintln!("klaw-emit: {}", e);
    std::process::exit(1)
}

fn args() -> std::iter::Peekable<std::vec::IntoIter<String>> {
    // args() 는 UTF-8 이 아닌 인자에서 패닉한다. 경로는 UTF-8 이어야 하고, 아니면 사용법 오류다(#823).
    let v: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|a| {
            a.into_string().unwrap_or_else(|_| {
                eprintln!("klaw-emit: 인자가 UTF-8 이 아니다");
                std::process::exit(2);
            })
        })
        .collect();
    v.into_iter().peekable()
}

fn main_checks(mut args: std::iter::Peekable<std::vec::IntoIter<String>>) {
    let (mut input, mut out, mut mutations) = (None, None, None);
    let mut jobs: Option<usize> = None;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--jobs" => set_once(&mut jobs, parse_jobs(value(&mut args))),
            "--in" => set_once(&mut input, value(&mut args)),
            "--out" => set_once(&mut out, value(&mut args)),
            "--mutations" => set_once(&mut mutations, value(&mut args)),
            _ => usage(),
        }
    }
    let (Some(input), Some(out)) = (input, out) else {
        usage()
    };
    let pool = pool(jobs);
    match pool.install(|| klaw_emit::checks::emit_checks(&input, &out, mutations.as_deref())) {
        Ok(st) => {
            println!(
                "{{\"mods\": {}, \"certs_ok\": {}, \"certs_skipped\": {}, \"certs_over_cap\": {}, \"certs_convert_failed\": {}, \"certs_sat\": {}, \"res_skipped\": {}}}",
                klaw_emit::mods_json(&st.mods),
                st.verified_count,
                st.total_count - st.verified_count,
                st.over_cap_count,
                st.convert_failed_count,
                st.sat_count,
                st.res_skipped
            );
            eprintln!(
                "[7 check] 검사 Lean 모듈 {}개, 무모순 인증서 {}개 (건너뜀 {}: 원자 상한 초과 {}, 변환 실패 {}, SAT {}), 해소 쌍 건너뜀 {}, 쓴 파일 {}, 그대로 둔 파일 {}",
                st.mods.len(),
                st.verified_count,
                st.total_count - st.verified_count,
                st.over_cap_count,
                st.convert_failed_count,
                st.sat_count,
                st.res_skipped,
                st.written,
                st.unchanged
            );
        }
        Err(e) => die(e),
    }
}

fn main_shards(mut args: std::iter::Peekable<std::vec::IntoIter<String>>) {
    let (mut mods, mut out) = (None, None);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--mods" => set_once(&mut mods, value(&mut args)),
            "--out" => set_once(&mut out, value(&mut args)),
            _ => usage(),
        }
    }
    let (Some(mods), Some(out)) = (mods, out) else {
        usage()
    };
    // 모듈 목록 파일이 출력 트리 안이면 읽은 뒤 최상위 파일 등으로 덮어쓰거나 정리된다. 막는다(#875).
    if klaw_emit::path_is_within(&mods, &out.join("lean")) {
        die(format!(
            "--mods 경로가 출력 디렉터리 안에 있다: {}",
            mods.display()
        ));
    }
    let text = std::fs::read_to_string(&mods)
        .unwrap_or_else(|e| die(format!("{}: {}", mods.display(), e)));
    let v = klaw_emit::pyval::parse_json(text.trim()).unwrap_or_else(|e| die(e));
    // 모듈 목록 원소는 문자열만 받는다. 숫자·null 을 파이썬 문자열 변환으로 바꾸지 않는다.
    let ms: Vec<String> = v
        .as_list()
        .unwrap_or_else(|e| die(e))
        .iter()
        .map(|m| match m.as_str() {
            Some(t) => t.to_string(),
            None => die(format!(
                "TypeError: 모듈 이름은 문자열이어야 한다 ({})",
                m.type_name()
            )),
        })
        .collect();
    match klaw_emit::checks::shards(&ms, &out) {
        Ok((sh, written)) => {
            println!("{}", klaw_emit::mods_json(&sh));
            eprintln!(
                "[emit] Lean 모듈 {}개, 샤드 {}개 (쓴 파일 {})",
                ms.len(),
                sh.len(),
                written
            );
        }
        Err(e) => die(e),
    }
}

fn main_penalty(mut args: std::iter::Peekable<std::vec::IntoIter<String>>) {
    let (mut rows, mut out) = (None, None);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--rows" => set_once(&mut rows, value(&mut args)),
            "--out" => set_once(&mut out, value(&mut args)),
            _ => usage(),
        }
    }
    let (Some(rows), Some(out)) = (rows, out) else {
        usage()
    };
    match klaw_emit::emit_penalty_targets(&rows, &out) {
        Ok(st) => {
            println!("{}", klaw_emit::mods_json(&st.mods));
            eprintln!(
                "[7 penalty] 벌칙 대상 Lean 정리 {}개 (파일 {})",
                st.rows,
                if st.written { "씀" } else { "그대로" }
            );
        }
        Err(e) => die(e),
    }
}

/// 두 경로가 같은 자리인가(없는 출력 경로도 부모 링크·`..`·`.` 를 풀어 비교한다).
fn same_file(a: &Path, b: &Path) -> bool {
    klaw_emit::same_path(a, b)
}

fn cache_sig_json() -> String {
    let all = env!("KLAW_EMIT_CODE_SEM_HASH");
    let lr = env!("KLAW_EMIT_LAWS_REFS_HASH");
    let cs = env!("KLAW_EMIT_CHECKS_SHARDS_HASH");
    format!(
        "{{\"bin\":\"klaw-emit\",\"schema\":1,\"code_sem_hash\":\"{all}\",\"sub_hashes\":{{\"laws_refs\":\"{lr}\",\"checks_shards\":\"{cs}\"}},\"data_hashes\":{{}}}}"
    )
}

fn main() {
    let mut args = args();
    match args.peek().map(|s| s.as_str()) {
        Some("--cache-sig") => {
            args.next();
            if args.next().is_some() {
                eprintln!("klaw-emit: --cache-sig 는 추가 인자를 받지 않는다");
                usage();
            }
            println!("{}", cache_sig_json());
            return;
        }
        Some("checks") => {
            args.next();
            return main_checks(args);
        }
        Some("penalty") => {
            args.next();
            return main_penalty(args);
        }
        Some("shards") => {
            args.next();
            return main_shards(args);
        }
        _ => {}
    }
    let (mut laws, mut refs, mut faults, mut out, mut mods_out) = (None, None, None, None, None);
    // 기본 커널 위치: 이 크레이트 기준 ../../lean/KLawC
    let mut kernel = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../lean/KLawC");
    let mut kernel_set = false;
    let mut jobs: Option<usize> = None;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--laws" => set_once(&mut laws, value(&mut args)),
            "--refs" => set_once(&mut refs, value(&mut args)),
            "--faults" => set_once(&mut faults, value(&mut args)),
            "--out" => set_once(&mut out, value(&mut args)),
            "--kernel" => {
                if kernel_set {
                    usage();
                }
                kernel_set = true;
                kernel = value(&mut args);
            }
            "--mods" => set_once(&mut mods_out, value(&mut args)),
            "--jobs" => set_once(&mut jobs, parse_jobs(value(&mut args))),
            _ => usage(),
        }
    }
    let (Some(laws), Some(refs), Some(faults), Some(out)) = (laws, refs, faults, out) else {
        usage()
    };
    // --mods 가 입력 파일과 같은 경로면 그 입력을 덮어쓴다. 막는다(#823).
    // 출력 나무 안이면 생성 모듈·커널 복사본을 덮어쓰므로 그 자리도 막는다(#875).
    if let Some(p) = &mods_out {
        for (name, input) in [("--laws", &laws), ("--refs", &refs), ("--faults", &faults)] {
            if same_file(p, input) {
                die(format!(
                    "--mods 경로가 {} 입력과 같다: {}",
                    name,
                    p.display()
                ));
            }
        }
        if klaw_emit::path_is_within(p, &out.join("lean")) {
            die(format!(
                "--mods 경로가 출력 디렉터리 안에 있다: {}",
                p.display()
            ));
        }
        // 커널 원본 트리 안이면 원본 .lean 을 모듈 목록으로 덮어쓰므로 막는다(#875).
        if klaw_emit::path_is_within(p, &kernel) {
            die(format!(
                "--mods 경로가 커널 원본 디렉터리 안에 있다: {}",
                p.display()
            ));
        }
        // checks 단계가 쓰는 심볼 파일을 모듈 목록으로 덮지 않는다.
        if same_file(p, &out.join("check_symbols.json")) {
            die(format!("--mods 경로가 심볼 파일과 같다: {}", p.display()));
        }
    }
    let pool = pool(jobs);
    match pool.install(|| klaw_emit::emit(&laws, &refs, &faults, &out, &kernel)) {
        Ok(st) => {
            let j = klaw_emit::mods_json(&st.mods);
            match mods_out {
                // 임시 파일에 쓰고 이름을 바꾼다(링크를 따라가지 않는다, #823).
                Some(p) => {
                    klaw_emit::write_if_changed(&p, &(j + "\n")).unwrap_or_else(|e| die(e));
                }
                None => println!("{}", j),
            }
            eprintln!(
                "[4 emit] 구조 Lean 모듈 {}개 (법령 {}, 쓴 파일 {}, 그대로 둔 파일 {}, 경고 {}건)",
                st.mods.len(),
                st.laws,
                st.written,
                st.unchanged,
                st.warnings.len()
            );
        }
        Err(e) => {
            eprintln!("klaw-emit: {}", e);
            std::process::exit(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn compile_emit_build_runner(out_dir: &Path, name: &str) -> PathBuf {
        use std::process::Command;
        let build_rs = Path::new(env!("CARGO_MANIFEST_DIR")).join("build.rs");
        let bin_ext = if cfg!(windows) { ".exe" } else { "" };
        let runner = out_dir.join(format!("{name}{bin_ext}"));
        let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".into());
        let status = Command::new(rustc)
            .arg("--edition=2021")
            .arg(&build_rs)
            .arg("-o")
            .arg(&runner)
            .status()
            .expect("compile klaw-emit/build.rs");
        assert!(
            status.success(),
            "klaw-emit/build.rs standalone compile failed"
        );
        runner
    }

    fn run_emit_build_sigs(
        runner: &Path,
        crate_dir: &Path,
    ) -> Result<(String, String, String), (i32, String)> {
        use std::process::Command;
        let out = Command::new(runner)
            .env("CARGO_MANIFEST_DIR", crate_dir)
            .output()
            .expect("run emit_build_runner");
        if !out.status.success() {
            return Err((
                out.status.code().unwrap_or(1),
                String::from_utf8_lossy(&out.stderr).into_owned(),
            ));
        }
        let stdout = String::from_utf8_lossy(&out.stdout);
        let get = |k: &str| -> String {
            stdout
                .lines()
                .find_map(|l| l.strip_prefix(&format!("cargo:rustc-env={k}=")))
                .expect(k)
                .to_string()
        };
        Ok((
            get("KLAW_EMIT_CODE_SEM_HASH"),
            get("KLAW_EMIT_LAWS_REFS_HASH"),
            get("KLAW_EMIT_CHECKS_SHARDS_HASH"),
        ))
    }

    fn init_valid_workspace_fixture(ws_root: &Path) -> PathBuf {
        let crate_dir = ws_root.join("crates/klaw-emit");
        std::fs::create_dir_all(crate_dir.join("src")).unwrap();
        std::fs::write(
            ws_root.join("Cargo.toml"),
            "[workspace]\nmembers = [\"crates/klaw-emit\"]\n",
        )
        .unwrap();
        std::fs::write(
            ws_root.join("Cargo.lock"),
            "version = 4\n\n[[package]]\nname = \"klaw-emit\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        std::fs::write(
            crate_dir.join("Cargo.toml"),
            "[package]\nname = \"klaw-emit\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        std::fs::write(crate_dir.join("src/lib.rs"), "pub fn l() -> u32 { 1 }\n").unwrap();
        std::fs::write(
            crate_dir.join("src/pyval.rs"),
            "pub fn is_q(c: char) -> bool { c == '\"' }\n// comment A\n",
        )
        .unwrap();
        std::fs::write(
            crate_dir.join("src/checks.rs"),
            "#[cfg(test)]\nfn r_typing() {}\npub fn emit_checks() -> u32 { 1 }\n",
        )
        .unwrap();
        std::fs::write(
            crate_dir.join("src/main.rs"),
            "const MAX_JOBS: usize = 1024;\nfn main() {}\n",
        )
        .unwrap();
        crate_dir
    }

    #[test]
    fn inv10_emit_cache_sig_json_schema_and_split_subhashes() {
        let raw = cache_sig_json();
        let v = klaw_emit::pyval::parse_json(&raw).expect("valid JSON");
        assert_eq!(v.get("bin").and_then(|x| x.as_str()), Some("klaw-emit"));
        assert!(matches!(v.get("schema"), Some(klaw_emit::pyval::V::Int(s)) if s == "1"));
        let all = v
            .get("code_sem_hash")
            .and_then(|x| x.as_str())
            .expect("code_sem_hash");
        assert!(all.starts_with("KLW_EMIT_ALL_"));
        let subs = v.get("sub_hashes").expect("sub_hashes");
        let lr = subs
            .get("laws_refs")
            .and_then(|x| x.as_str())
            .expect("laws_refs");
        let cs = subs
            .get("checks_shards")
            .and_then(|x| x.as_str())
            .expect("checks_shards");
        assert!(lr.starts_with("KLW_EMIT_LR_"));
        assert!(cs.starts_with("KLW_EMIT_CS_"));
        assert_ne!(lr, cs);
    }

    #[test]
    fn stage0_repro_emit_build_rs_truncation_quote_char_and_scope() {
        let tmp = std::env::temp_dir().join(format!("klaw_emit_stage0_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let empty_crate = tmp.join("crates/klaw-emit");
        std::fs::create_dir_all(empty_crate.join("src")).unwrap();
        let runner = compile_emit_build_runner(&tmp, "emit_build_runner");

        // 반례 1 (INV-03): 필수 입력 파일 누락 시 빈 문자열 침묵 해싱 대신 실패해야 함
        assert!(
            run_emit_build_sigs(&runner, &empty_crate).is_err(),
            "missing source files must fail klaw-emit/build.rs"
        );

        let crate_dir = init_valid_workspace_fixture(&tmp);
        let (all1, lr1, cs1) = run_emit_build_sigs(&runner, &crate_dir).expect("valid tree");

        // 반례 2 (checks.rs:1101 재현): 중간 #[cfg(test)] 뒤 생산 코드 변경이 checks_shards 해시를 바꿔야 함
        std::fs::write(
            crate_dir.join("src/checks.rs"),
            "#[cfg(test)]\nfn r_typing() {}\npub fn emit_checks() -> u32 { 2 }\n",
        )
        .unwrap();
        let (_, _, cs2) = run_emit_build_sigs(&runner, &crate_dir).unwrap();
        assert_ne!(
            cs1, cs2,
            "production code after #[cfg(test)] in checks.rs must update checks_shards hash"
        );

        // 반례 3 (pyval.rs 문자 리터럴 '\"' 재현): '\"' 뒤 주석 변경으로 laws_refs 해시가 흔들리면 안 됨
        std::fs::write(
            crate_dir.join("src/pyval.rs"),
            "pub fn is_q(c: char) -> bool { c == '\"' }\n// comment B\n",
        )
        .unwrap();
        let (_, lr2, _) = run_emit_build_sigs(&runner, &crate_dir).unwrap();
        assert_eq!(
            lr1, lr2,
            "comment change after `'\"'` char literal must not alter laws_refs hash"
        );

        // 반례 4: 토큰 경계 접힘 금지 (`a && b` vs `a & &b`)
        std::fs::write(
            crate_dir.join("src/lib.rs"),
            "pub fn f(a: bool, b: bool) -> bool { a && b }\n",
        )
        .unwrap();
        let (_, lr_tok1, _) = run_emit_build_sigs(&runner, &crate_dir).unwrap();
        std::fs::write(
            crate_dir.join("src/lib.rs"),
            "pub fn f(a: bool, b: bool) -> bool { a & &b }\n",
        )
        .unwrap();
        let (_, lr_tok2, _) = run_emit_build_sigs(&runner, &crate_dir).unwrap();
        assert_ne!(
            lr_tok1, lr_tok2,
            "`&&` vs `& &` must produce distinct hashes"
        );

        // 반례 5: main.rs 의미 변경도 전체 code_sem_hash 에 반영되어야 함
        let crate_dir = init_valid_workspace_fixture(&tmp);
        std::fs::write(
            crate_dir.join("src/main.rs"),
            "const MAX_JOBS: usize = 512;\nfn main() {}\n",
        )
        .unwrap();
        let (all2, _, _) = run_emit_build_sigs(&runner, &crate_dir).unwrap();
        let _ = std::fs::remove_dir_all(&tmp);
        assert_ne!(
            all1, all2,
            "src/main.rs semantic change must update KLAW_EMIT_CODE_SEM_HASH"
        );
    }

    #[test]
    fn inv10_emit_subhash_isolation_core_propagation_and_extra_module_discovery() {
        let tmp = std::env::temp_dir().join(format!(
            "klaw_emit_inv10_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let crate_dir = init_valid_workspace_fixture(&tmp);
        let runner = compile_emit_build_runner(&tmp, "emit_build_inv10");

        std::fs::write(
            crate_dir.join("src/lib.rs"),
            "pub fn shared() -> u32 { 1 }\n",
        )
        .unwrap();
        std::fs::write(
            crate_dir.join("src/pyval.rs"),
            "pub fn pv() -> u32 { 10 }\n",
        )
        .unwrap();
        std::fs::write(
            crate_dir.join("src/checks.rs"),
            "pub fn chk() -> u32 { 100 }\n",
        )
        .unwrap();
        std::fs::write(crate_dir.join("src/main.rs"), "fn main() {}\n").unwrap();
        std::fs::write(
            crate_dir.join("Cargo.toml"),
            "[package]\nname=\"klaw-emit\"\n# c1\n[dependencies]\nsha2=\"0.10\"\n",
        )
        .unwrap();

        let (all0, lr0, cs0) = run_emit_build_sigs(&runner, &crate_dir).unwrap();

        std::fs::write(
            crate_dir.join("src/checks.rs"),
            "// c\r\n#[ cfg ( test ) ]\r\nfn t() { let _ = 9; }\r\npub   fn   chk() -> u32 { 100 }\r\n",
        )
        .unwrap();
        std::fs::write(
            crate_dir.join("Cargo.toml"),
            "# extra\n[package]\nname=\"klaw-emit\"\n\n[dependencies]\nsha2=\"0.10\"\n",
        )
        .unwrap();
        assert_eq!(
            run_emit_build_sigs(&runner, &crate_dir).unwrap(),
            (all0.clone(), lr0.clone(), cs0.clone())
        );

        std::fs::write(
            crate_dir.join("src/checks.rs"),
            "pub fn chk() -> u32 { 200 }\n",
        )
        .unwrap();
        let (all1, lr1, cs1) = run_emit_build_sigs(&runner, &crate_dir).unwrap();
        assert_eq!(lr1, lr0, "checks.rs edit must keep laws_refs invariant");
        assert_ne!(cs1, cs0);
        assert_ne!(all1, all0);

        std::fs::write(
            crate_dir.join("src/lib.rs"),
            "pub fn shared() -> u32 { 2 }\n",
        )
        .unwrap();
        let (all2, lr2, cs2) = run_emit_build_sigs(&runner, &crate_dir).unwrap();
        assert_ne!(lr2, lr1);
        assert_ne!(
            cs2, cs1,
            "shared lib.rs edit must also invalidate checks_shards"
        );
        assert_ne!(all2, all1);

        std::fs::write(
            crate_dir.join("src/extra_mod.rs"),
            "pub fn helper() -> u32 { 7 }\n",
        )
        .unwrap();
        let (all3, lr3, cs3) = run_emit_build_sigs(&runner, &crate_dir).unwrap();
        assert_ne!(
            lr3, lr2,
            "newly added src/*.rs module must be auto-discovered"
        );
        assert_ne!(cs3, cs2);
        assert_ne!(all3, all2);

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn inv10_toml_inline_comments_and_multiline_strings_preserve_semantics_1157() {
        let tmp = std::env::temp_dir().join(format!(
            "klaw_emit_1157_toml_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let crate_dir = init_valid_workspace_fixture(&tmp);
        let runner = compile_emit_build_runner(&tmp, "emit_build_1157_toml");

        std::fs::write(
            crate_dir.join("Cargo.toml"),
            "[package]\nname = \"klaw-emit\"\nversion = \"0.1.0\"\ndescription = \"\"\"\n  line1 # not a comment\n  line2\n\"\"\"\nnotes = '''\n  raw1 # keep\n'''\nhomepage = \"https://example.org#frag1\"\n",
        )
        .unwrap();
        let base_sigs = run_emit_build_sigs(&runner, &crate_dir).unwrap();

        // 양성(불변): 인라인 주석·다중 줄 닫는 따옴표 뒤 인라인 주석·줄 외곽 공백·CRLF 변경은 서명을 바꾸지 않아야 한다.
        std::fs::write(
            crate_dir.join("Cargo.toml"),
            "  # top comment\r\n  [package]   # section inline\r\n  name = \"klaw-emit\" # pkg name\r\nversion = \"0.1.0\"   # ver\r\n  description = \"\"\"\r\n  line1 # not a comment\r\n  line2\r\n\"\"\"   # after multiline close\r\n  notes = '''\r\n  raw1 # keep\r\n''' # after literal multiline close\r\nhomepage = \"https://example.org#frag1\"   # url comment\r\n",
        )
        .unwrap();
        assert_eq!(
            run_emit_build_sigs(&runner, &crate_dir).unwrap(),
            base_sigs,
            "inline TOML comments, outer indentation, and CRLF must not trigger over-invalidation"
        );

        // 음성 1(의미 변경): 다중 줄 기본 문자열(`"""`) 내부 들여쓰기 차이는 반드시 서명을 바꿔야 한다(과소 무효화 금지).
        std::fs::write(
            crate_dir.join("Cargo.toml"),
            "[package]\nname = \"klaw-emit\"\nversion = \"0.1.0\"\ndescription = \"\"\"\n    line1 # not a comment\n  line2\n\"\"\"\nnotes = '''\n  raw1 # keep\n'''\nhomepage = \"https://example.org#frag1\"\n",
        )
        .unwrap();
        assert_ne!(
            run_emit_build_sigs(&runner, &crate_dir).unwrap(),
            base_sigs,
            "indentation change inside TOML `\"\"\"` multiline string must change signature"
        );

        // 음성 2(의미 변경): 다중 줄 리터럴 문자열(`'''`) 내부 들여쓰기·빈 줄 차이도 서명을 바꿔야 한다.
        std::fs::write(
            crate_dir.join("Cargo.toml"),
            "[package]\nname = \"klaw-emit\"\nversion = \"0.1.0\"\ndescription = \"\"\"\n  line1 # not a comment\n  line2\n\"\"\"\nnotes = '''\n    raw1 # keep\n'''\nhomepage = \"https://example.org#frag1\"\n",
        )
        .unwrap();
        assert_ne!(
            run_emit_build_sigs(&runner, &crate_dir).unwrap(),
            base_sigs,
            "indentation change inside TOML `'''` multiline string must change signature"
        );

        std::fs::write(
            crate_dir.join("Cargo.toml"),
            "[package]\nname = \"klaw-emit\"\nversion = \"0.1.0\"\ndescription = \"\"\"\n  line1 # not a comment\n\n  line2\n\"\"\"\nnotes = '''\n  raw1 # keep\n'''\nhomepage = \"https://example.org#frag1\"\n",
        )
        .unwrap();
        assert_ne!(
            run_emit_build_sigs(&runner, &crate_dir).unwrap(),
            base_sigs,
            "blank line added inside TOML `\"\"\"` multiline string must change signature"
        );

        // 음성 3(의미 변경): 문자열 내부 `#` 뒤 내용이 바뀌면 주석으로 오인해 삼키지 않고 서명을 바꿔야 한다.
        std::fs::write(
            crate_dir.join("Cargo.toml"),
            "[package]\nname = \"klaw-emit\"\nversion = \"0.1.0\"\ndescription = \"\"\"\n  line1 # not a comment\n  line2\n\"\"\"\nnotes = '''\n  raw1 # keep\n'''\nhomepage = \"https://example.org#frag2\"\n",
        )
        .unwrap();
        assert_ne!(
            run_emit_build_sigs(&runner, &crate_dir).unwrap(),
            base_sigs,
            "`#` fragment inside TOML string literal must not be stripped as a comment"
        );

        // 음성 4(구문 오류 폴백): 미닫힘 다중 줄 따옴표는 원문 해시로 폴백해 주석 변경도 그대로 반영한다.
        std::fs::write(
            crate_dir.join("Cargo.toml"),
            "[package] # before1\ndescription = \"\"\"unterminated A\n",
        )
        .unwrap();
        let raw_a = run_emit_build_sigs(&runner, &crate_dir).unwrap();
        std::fs::write(
            crate_dir.join("Cargo.toml"),
            "[package] # before2\ndescription = \"\"\"unterminated A\n",
        )
        .unwrap();
        let raw_b = run_emit_build_sigs(&runner, &crate_dir).unwrap();
        assert_ne!(
            raw_a, raw_b,
            "unclosed TOML multiline string must fail closed to RAW hashing"
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn inv10_cfg_test_struct_fields_tuple_fields_and_enum_variants_avoid_raw_fallback_1157() {
        let tmp = std::env::temp_dir().join(format!(
            "klaw_emit_1157_cfg_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let crate_dir = init_valid_workspace_fixture(&tmp);
        let runner = compile_emit_build_runner(&tmp, "emit_build_1157_cfg");

        let src_v1 = r#"
pub struct Holder<const N: usize> {
    pub prod_a: u32,
    #[allow(dead_code)]
    #[cfg(test)]
    pub test_generic: Vec<Result<u32, [u8; { 1 + 1 }]>>,
    #[cfg(all(unix, test))]
    pub r#type: Option<String>,
    pub prod_b: u64,
    #[cfg(test)]
    pub trailing_test_only: u8
}

pub struct Tup(pub u32, #[cfg(test)] pub Vec<u8>, #[cfg(test)] pub u16);

pub enum Mode {
    Live(u32),
    #[cfg(test)]
    TestUnit,
    #[cfg(test)]
    TestTuple(u8, u16),
    #[cfg(test)]
    TestStruct { x: u8, y: u16 },
    #[cfg(test)]
    TestTrailing
}
// comment alpha
"#;
        std::fs::write(crate_dir.join("src/lib.rs"), src_v1).unwrap();
        let base_sigs = run_emit_build_sigs(&runner, &crate_dir).unwrap();

        // 양성 1(원문 폴백 방지): `#[cfg(test)]` 구조체 필드·튜플 필드·열거형 variant가 있는 파일에서
        // 주석만 바꾸거나 `#[cfg(test)]` 항목 내부 타입/이름만 바꿔도 서명이 불변이어야 한다.
        let src_comment_and_test_changed = r#"
pub struct Holder<const N: usize> {
    pub prod_a: u32,
    #[allow(unused)]
    #[cfg(test)]
    pub test_generic_renamed: Vec<Result<u64, [u16; { 3 + 5 }]>>,
    #[cfg(all(unix, test))]
    pub r#type: Vec<u128>,
    pub prod_b: u64,
    #[cfg(test)]
    pub trailing_changed: String
}

pub struct Tup(pub u32, #[cfg(test)] pub Option<String>, #[cfg(test)] pub u64);

pub enum Mode {
    Live(u32),
    #[cfg(test)]
    TestUnitRenamed,
    #[cfg(test)]
    TestTuple(u32, u64, u128),
    #[cfg(test)]
    TestStruct { z: String },
    #[cfg(test)]
    TestTrailingChanged(u8)
}
// comment beta completely different!
"#;
        std::fs::write(crate_dir.join("src/lib.rs"), src_comment_and_test_changed).unwrap();
        assert_eq!(
            run_emit_build_sigs(&runner, &crate_dir).unwrap(),
            base_sigs,
            "comment and #[cfg(test)] field/variant edits must keep hashes invariant (no RAW fallback)"
        );

        // 음성 1(프로덕션 보존): 스킵된 `#[cfg(test)]` 필드 바로 뒤의 프로덕션 필드(`prod_b`) 변경은 서명을 바꿔야 한다.
        let src_prod_field_changed = src_v1.replace("pub prod_b: u64,", "pub prod_b: u128,");
        std::fs::write(crate_dir.join("src/lib.rs"), src_prod_field_changed).unwrap();
        assert_ne!(
            run_emit_build_sigs(&runner, &crate_dir).unwrap(),
            base_sigs,
            "production field after #[cfg(test)] field must remain hashed"
        );

        // 음성 2(프로덕션 variant 보존): 열거형 프로덕션 variant(`Live(u32)`) 변경은 서명을 바꿔야 한다.
        let src_prod_variant_changed = src_v1.replace("Live(u32),", "Live(u64),");
        std::fs::write(crate_dir.join("src/lib.rs"), src_prod_variant_changed).unwrap();
        assert_ne!(
            run_emit_build_sigs(&runner, &crate_dir).unwrap(),
            base_sigs,
            "production enum variant alongside #[cfg(test)] variants must remain hashed"
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn inv10_cfg_if_macro_token_streams_and_cfg_test_statement_semicolon_1157() {
        let tmp = std::env::temp_dir().join(format!(
            "klaw_emit_1157_macro_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let crate_dir = init_valid_workspace_fixture(&tmp);
        let runner = compile_emit_build_runner(&tmp, "emit_build_1157_macro");

        // 1) cfg_if! 매크로 토큰열: `#[cfg(test)]` 뒤 프로덕션 `else` 분기가 서명에서 사라지면 안 된다(#1168 blk-1).
        let cfg_if_v1 = r#"cfg_if! {
    if #[cfg(unix)] {
        fn prod_unix() {}
    } else if #[cfg(test)] {
        fn test_only() {}
    } else {
        pub fn prod_else() -> u32 { 1 }
    }
}
"#;
        std::fs::write(crate_dir.join("src/lib.rs"), cfg_if_v1).unwrap();
        let cfg_if_base = run_emit_build_sigs(&runner, &crate_dir).unwrap();

        // 양성(불변): 매크로 토큰열의 주석만 바꿔도 서명 불변.
        std::fs::write(
            crate_dir.join("src/lib.rs"),
            cfg_if_v1.replace("cfg_if! {", "// cfg_if macro\ncfg_if! {"),
        )
        .unwrap();
        assert_eq!(
            run_emit_build_sigs(&runner, &crate_dir).unwrap(),
            cfg_if_base,
            "comment-only change inside cfg_if! token stream must keep signatures invariant"
        );

        // 음성(프로덕션 else 보존): `#[cfg(test)]` 뒤 프로덕션 `else` 분기 본문 변경은 반드시 서명을 바꿔야 한다.
        std::fs::write(
            crate_dir.join("src/lib.rs"),
            cfg_if_v1.replace("u32 { 1 }", "u32 { 2 }"),
        )
        .unwrap();
        assert_ne!(
            run_emit_build_sigs(&runner, &crate_dir).unwrap(),
            cfg_if_base,
            "production else branch after #[cfg(test)] in cfg_if! token stream must remain hashed"
        );

        // `#[cfg(test)]` 분기가 먼저 오고 `else if #[cfg(unix)]`·`else` 프로덕션 분기가 뒤따르는 형태.
        let cfg_if_v2 = r#"cfg_if! {
    if #[cfg(test)] {
        fn test_only() {}
    } else if #[cfg(unix)] {
        pub fn prod_unix() -> u32 { 1 }
    } else {
        pub fn prod_else() { work(); }
    }
}
"#;
        std::fs::write(crate_dir.join("src/lib.rs"), cfg_if_v2).unwrap();
        let cfg_if_base2 = run_emit_build_sigs(&runner, &crate_dir).unwrap();
        std::fs::write(
            crate_dir.join("src/lib.rs"),
            cfg_if_v2.replace("u32 { 1 }", "u32 { 2 }"),
        )
        .unwrap();
        assert_ne!(
            run_emit_build_sigs(&runner, &crate_dir).unwrap(),
            cfg_if_base2,
            "production else-if branch after #[cfg(test)] in cfg_if! token stream must remain hashed"
        );
        std::fs::write(
            crate_dir.join("src/lib.rs"),
            cfg_if_v2.replace("fn prod_else() { work(); }", "fn prod_else() { other(); }"),
        )
        .unwrap();
        assert_ne!(
            run_emit_build_sigs(&runner, &crate_dir).unwrap(),
            cfg_if_base2,
            "production final else branch in cfg_if! token stream must remain hashed"
        );

        // 2) macro_rules! 패턴 안 `#[cfg(test)]` 뒤 프래그먼트(`$i:item`)도 토큰열 원형 보존돼야 한다.
        let macro_rules_v1 = r#"macro_rules! pick {
    (#[cfg(test)] $i:item) => { $i };
}
pub fn prod() -> u32 { 1 }
"#;
        std::fs::write(crate_dir.join("src/lib.rs"), macro_rules_v1).unwrap();
        let mr_base = run_emit_build_sigs(&runner, &crate_dir).unwrap();
        std::fs::write(
            crate_dir.join("src/lib.rs"),
            macro_rules_v1.replace("$i:item", "$i:expr"),
        )
        .unwrap();
        assert_ne!(
            run_emit_build_sigs(&runner, &crate_dir).unwrap(),
            mr_base,
            "macro_rules! pattern fragment after #[cfg(test)] must remain hashed"
        );
        std::fs::write(
            crate_dir.join("src/lib.rs"),
            macro_rules_v1.replace("=> { $i }", "=> { $i + 1 }"),
        )
        .unwrap();
        assert_ne!(
            run_emit_build_sigs(&runner, &crate_dir).unwrap(),
            mr_base,
            "macro_rules! body in a stream containing #[cfg(test)] must remain hashed"
        );

        // 2b) `macro_rules!` 가 아닌 미지의 매크로 호출 인자 안의 `#[cfg(test)]` 뒤 토큰도 원형 보존된다
        //     (매크로가 토큰을 리터럴로 해석할 수 있으므로 안쪽을 스킵하면 과소 무효화가 된다).
        let custom_macro_v1 = r#"custom_macro! {
    (#[cfg(test)] $i:item) => { $i };
}
pub fn prod() -> u32 { 1 }
"#;
        std::fs::write(crate_dir.join("src/lib.rs"), custom_macro_v1).unwrap();
        let custom_base = run_emit_build_sigs(&runner, &crate_dir).unwrap();
        std::fs::write(
            crate_dir.join("src/lib.rs"),
            custom_macro_v1.replace("$i:item", "$i:expr"),
        )
        .unwrap();
        assert_ne!(
            run_emit_build_sigs(&runner, &crate_dir).unwrap(),
            custom_base,
            "tokens after #[cfg(test)] inside an unknown macro invocation must remain hashed"
        );
        // 매크로 토큰열 종료 직후의 프로덕션 토큰(`const` → `static`)도 스트림 경계에서 빠지지 않아야 한다.
        let boundary_v1 = "custom_macro! { a b }\nconst P: u32 = 1;\n";
        std::fs::write(crate_dir.join("src/lib.rs"), boundary_v1).unwrap();
        let boundary_base = run_emit_build_sigs(&runner, &crate_dir).unwrap();
        std::fs::write(
            crate_dir.join("src/lib.rs"),
            boundary_v1.replace("const P", "static P"),
        )
        .unwrap();
        assert_ne!(
            run_emit_build_sigs(&runner, &crate_dir).unwrap(),
            boundary_base,
            "production token right after a macro token stream must remain hashed"
        );

        // 대조: `#[cfg(test)]` 가 매크로 아이템 자체에 붙으면 여전히 스킵돼야 한다(과잉 무효화 방지).
        let test_macro_v1 = r#"#[cfg(test)]
macro_rules! t {
    ($x:expr) => { $x + 1 };
}
pub fn prod() -> u32 { 1 }
"#;
        std::fs::write(crate_dir.join("src/lib.rs"), test_macro_v1).unwrap();
        let test_macro_base = run_emit_build_sigs(&runner, &crate_dir).unwrap();
        std::fs::write(
            crate_dir.join("src/lib.rs"),
            test_macro_v1.replace("$x + 1", "$x + 2"),
        )
        .unwrap();
        assert_eq!(
            run_emit_build_sigs(&runner, &crate_dir).unwrap(),
            test_macro_base,
            "#[cfg(test)]-annotated macro_rules! item content must be skipped"
        );

        // 3) `#[cfg(test)] if c { 1 } else { 2 };` 문장: 테스트 전용 분기·조건·세미콜론 유무는 서명 불변.
        let stmt_v1 = r#"fn f() {
    #[cfg(test)]
    if c { 1 } else { 2 };
    prod();
}
"#;
        std::fs::write(crate_dir.join("src/lib.rs"), stmt_v1).unwrap();
        let stmt_base = run_emit_build_sigs(&runner, &crate_dir).unwrap();
        std::fs::write(
            crate_dir.join("src/lib.rs"),
            stmt_v1.replace("if c { 1 } else { 2 }", "if d { 3 } else { 4 }"),
        )
        .unwrap();
        assert_eq!(
            run_emit_build_sigs(&runner, &crate_dir).unwrap(),
            stmt_base,
            "#[cfg(test)] if/else test-only statement must be skipped entirely (else continuation)"
        );
        // validNB-1: 테스트 전용 문장의 끝 `;` 유무로 서명이 갈리지 않아야 한다.
        std::fs::write(
            crate_dir.join("src/lib.rs"),
            stmt_v1.replace("if c { 1 } else { 2 };", "if c { 1 } else { 2 }"),
        )
        .unwrap();
        assert_eq!(
            run_emit_build_sigs(&runner, &crate_dir).unwrap(),
            stmt_base,
            "trailing semicolon of a skipped #[cfg(test)] block-expression statement must not change signature"
        );
        // `else if` 사슬도 끝까지 스킵돼야 한다.
        let stmt_chain = r#"fn f() {
    #[cfg(test)]
    if c { 1 } else if d { 2 } else { 3 };
    prod();
}
"#;
        std::fs::write(crate_dir.join("src/lib.rs"), stmt_chain).unwrap();
        let chain_base = run_emit_build_sigs(&runner, &crate_dir).unwrap();
        std::fs::write(
            crate_dir.join("src/lib.rs"),
            stmt_chain.replace(
                "if c { 1 } else if d { 2 } else { 3 }",
                "if c { 1 } else if d { 9 } else { 8 }",
            ),
        )
        .unwrap();
        assert_eq!(
            run_emit_build_sigs(&runner, &crate_dir).unwrap(),
            chain_base,
            "#[cfg(test)] if/else-if/else chain must be skipped through the final else branch"
        );
        // `#[cfg(test)] S { a: 1 };` 구조체 리터럴 문장도 `;` 유무·내용 변경에 불변.
        let struct_lit = r#"fn f() {
    #[cfg(test)]
    S { a: 1 };
    prod();
}
"#;
        std::fs::write(crate_dir.join("src/lib.rs"), struct_lit).unwrap();
        let struct_lit_base = run_emit_build_sigs(&runner, &crate_dir).unwrap();
        std::fs::write(
            crate_dir.join("src/lib.rs"),
            struct_lit.replace("S { a: 1 };", "S { a: 2 }"),
        )
        .unwrap();
        assert_eq!(
            run_emit_build_sigs(&runner, &crate_dir).unwrap(),
            struct_lit_base,
            "skipped #[cfg(test)] struct-literal statement and its trailing semicolon must not change signature"
        );
        // 음성(프로덕션 보존): 스킵된 문장 뒤 프로덕션 코드 변경은 반드시 서명을 바꿔야 한다.
        std::fs::write(
            crate_dir.join("src/lib.rs"),
            stmt_v1.replace("prod();", "prod2();"),
        )
        .unwrap();
        assert_ne!(
            run_emit_build_sigs(&runner, &crate_dir).unwrap(),
            stmt_base,
            "production statement after skipped #[cfg(test)] if/else statement must remain hashed"
        );

        // 4) 방어 가드(토큰 수준): 매크로 밖에서 `#[cfg(test)] { ... } else { ... }` 토큰열이 와도
        //    `if` 를 포함하지 않는 스킵 세그먼트 뒤의 `else` 분기를 잃지 않는다.
        let guard_v1 = "#[cfg(test)] { aa() } else { bb() }\nprod();\n";
        std::fs::write(crate_dir.join("src/lib.rs"), guard_v1).unwrap();
        let guard_base = run_emit_build_sigs(&runner, &crate_dir).unwrap();
        std::fs::write(
            crate_dir.join("src/lib.rs"),
            guard_v1.replace("{ bb() }", "{ cc() }"),
        )
        .unwrap();
        assert_ne!(
            run_emit_build_sigs(&runner, &crate_dir).unwrap(),
            guard_base,
            "else branch after a brace-only skipped segment must not be swallowed"
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn inv10_cfg_test_generic_params_and_last_item_trailing_comma_1157() {
        let tmp = std::env::temp_dir().join(format!(
            "klaw_emit_1157_gen_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let crate_dir = init_valid_workspace_fixture(&tmp);
        let runner = compile_emit_build_runner(&tmp, "emit_build_1157_gen");

        // BLK1(#6718): `#[cfg(test)]` 제네릭 파라미터 뒤 `>` 를 추적하지 못해 함수 본문·뒤쪽 토큰을
        // 통째로 삼키던 과소 무효화. 테스트 전용 파라미터만 남은 `< >` 는 지워 제네릭이 없던 형태와 같아진다.
        std::fs::write(
            crate_dir.join("src/lib.rs"),
            "pub fn f<#[cfg(test)] T: Clone>(x: u32) -> u32 { 1 }\n",
        )
        .unwrap();
        let fn_base = run_emit_build_sigs(&runner, &crate_dir).unwrap();
        std::fs::write(
            crate_dir.join("src/lib.rs"),
            "pub fn f(x: u32) -> u32 { 1 }\n",
        )
        .unwrap();
        assert_eq!(
            run_emit_build_sigs(&runner, &crate_dir).unwrap(),
            fn_base,
            "skipped #[cfg(test)] fn generic parameter must normalize like the parameterless signature"
        );
        std::fs::write(
            crate_dir.join("src/lib.rs"),
            "// note\npub fn f<#[cfg(test)] U: Copy>(x: u32) -> u32 { 1 }\n",
        )
        .unwrap();
        assert_eq!(
            run_emit_build_sigs(&runner, &crate_dir).unwrap(),
            fn_base,
            "test-only fn generic parameter rename/bound edit must keep signature invariant"
        );
        std::fs::write(
            crate_dir.join("src/lib.rs"),
            "pub fn f<#[cfg(test)] T: Clone>(x: u32) -> u32 { 2 }\n",
        )
        .unwrap();
        assert_ne!(
            run_emit_build_sigs(&runner, &crate_dir).unwrap(),
            fn_base,
            "production body after #[cfg(test)] fn generic parameter must remain hashed"
        );

        // struct 제네릭 파라미터와 뒤따르는 프로덕션 필드.
        std::fs::write(
            crate_dir.join("src/lib.rs"),
            "pub struct S<#[cfg(test)] T: Clone> { pub a: u32 }\n",
        )
        .unwrap();
        let st_base = run_emit_build_sigs(&runner, &crate_dir).unwrap();
        std::fs::write(
            crate_dir.join("src/lib.rs"),
            "pub struct S { pub a: u32 }\n",
        )
        .unwrap();
        assert_eq!(
            run_emit_build_sigs(&runner, &crate_dir).unwrap(),
            st_base,
            "skipped #[cfg(test)] struct generic parameter must preserve the struct body"
        );
        std::fs::write(
            crate_dir.join("src/lib.rs"),
            "pub struct S<#[cfg(test)] T: Clone> { pub a: u64 }\n",
        )
        .unwrap();
        assert_ne!(
            run_emit_build_sigs(&runner, &crate_dir).unwrap(),
            st_base,
            "production struct field after #[cfg(test)] generic parameter must remain hashed"
        );

        // impl 제네릭 파라미터: 스킵 뒤 타깃 타입과 본문이 모두 보존돼야 한다.
        let im_v1 = "pub trait Marker {}\npub struct S<U>(U);\nimpl<#[cfg(test)] T: Clone> Marker for S<u32> { pub fn g(&self) -> u32 { 1 } }\n";
        std::fs::write(crate_dir.join("src/lib.rs"), im_v1).unwrap();
        let im_base = run_emit_build_sigs(&runner, &crate_dir).unwrap();
        std::fs::write(
            crate_dir.join("src/lib.rs"),
            im_v1.replace("impl<#[cfg(test)] T: Clone> Marker", "impl Marker"),
        )
        .unwrap();
        assert_eq!(
            run_emit_build_sigs(&runner, &crate_dir).unwrap(),
            im_base,
            "skipped #[cfg(test)] impl generic parameter must preserve the impl target and body"
        );
        std::fs::write(
            crate_dir.join("src/lib.rs"),
            im_v1.replace("S<u32>", "S<u64>"),
        )
        .unwrap();
        assert_ne!(
            run_emit_build_sigs(&runner, &crate_dir).unwrap(),
            im_base,
            "impl target type after #[cfg(test)] generic parameter must remain hashed"
        );
        std::fs::write(
            crate_dir.join("src/lib.rs"),
            im_v1.replace("u32 { 1 }", "u32 { 2 }"),
        )
        .unwrap();
        assert_ne!(
            run_emit_build_sigs(&runner, &crate_dir).unwrap(),
            im_base,
            "impl body after #[cfg(test)] generic parameter must remain hashed"
        );

        // trait 제네릭 파라미터와 수명 제네릭 파라미터.
        std::fs::write(
            crate_dir.join("src/lib.rs"),
            "pub trait Tr<#[cfg(test)] T: Clone> { fn g() -> u32 { 1 } }\n",
        )
        .unwrap();
        let tr_base = run_emit_build_sigs(&runner, &crate_dir).unwrap();
        std::fs::write(
            crate_dir.join("src/lib.rs"),
            "pub trait Tr<#[cfg(test)] T: Clone> { fn g() -> u32 { 2 } }\n",
        )
        .unwrap();
        assert_ne!(
            run_emit_build_sigs(&runner, &crate_dir).unwrap(),
            tr_base,
            "trait body after #[cfg(test)] generic parameter must remain hashed"
        );
        std::fs::write(
            crate_dir.join("src/lib.rs"),
            "pub fn life<#[cfg(test)] 'a: 'static>(x: &'a u32) -> u32 { 1 }\n",
        )
        .unwrap();
        let lt_base = run_emit_build_sigs(&runner, &crate_dir).unwrap();
        std::fs::write(
            crate_dir.join("src/lib.rs"),
            "pub fn life<#[cfg(test)] 'a>(x: &'a u32) -> u32 { 1 }\n",
        )
        .unwrap();
        assert_eq!(
            run_emit_build_sigs(&runner, &crate_dir).unwrap(),
            lt_base,
            "test-only lifetime generic parameter bound change must keep signature invariant"
        );
        std::fs::write(
            crate_dir.join("src/lib.rs"),
            "pub fn life<#[cfg(test)] 'a: 'static>(x: &'a u32) -> u32 { 2 }\n",
        )
        .unwrap();
        assert_ne!(
            run_emit_build_sigs(&runner, &crate_dir).unwrap(),
            lt_base,
            "production body after #[cfg(test)] lifetime generic parameter must remain hashed"
        );

        // const 제네릭 파라미터: 종전 RAW 폴백 대신 정밀 정규화(주석 변경 불변·본문 변경 검출).
        std::fs::write(
            crate_dir.join("src/lib.rs"),
            "pub fn cg<#[cfg(test)] const N: usize>(x: u32) -> u32 { 1 }\n",
        )
        .unwrap();
        let cg_base = run_emit_build_sigs(&runner, &crate_dir).unwrap();
        std::fs::write(
            crate_dir.join("src/lib.rs"),
            "// comment\npub fn cg<#[cfg(test)] const N: usize>(x: u32) -> u32 { 1 }\n",
        )
        .unwrap();
        assert_eq!(
            run_emit_build_sigs(&runner, &crate_dir).unwrap(),
            cg_base,
            "const generic parameter #[cfg(test)] must not fall back to RAW source hashing"
        );
        std::fs::write(
            crate_dir.join("src/lib.rs"),
            "pub fn cg<#[cfg(test)] const N: usize>(x: u32) -> u32 { 2 }\n",
        )
        .unwrap();
        assert_ne!(
            run_emit_build_sigs(&runner, &crate_dir).unwrap(),
            cg_base,
            "production body after #[cfg(test)] const generic parameter must remain hashed"
        );

        // 다중 제네릭 파라미터·후행 쉼표·내부 제네릭이 `>>` 로 합쳐진 바운드의 정규화.
        std::fs::write(
            crate_dir.join("src/lib.rs"),
            "pub fn multi<U, #[cfg(test)] T: Clone>(x: U) -> u32 { 1 }\n",
        )
        .unwrap();
        let multi_base = run_emit_build_sigs(&runner, &crate_dir).unwrap();
        for variant in [
            "pub fn multi<U, #[cfg(test)] T: Clone,>(x: U) -> u32 { 1 }\n",
            "pub fn multi<#[cfg(test)] T: Clone, U>(x: U) -> u32 { 1 }\n",
            "pub fn multi<U>(x: U) -> u32 { 1 }\n",
        ] {
            std::fs::write(crate_dir.join("src/lib.rs"), variant).unwrap();
            assert_eq!(
                run_emit_build_sigs(&runner, &crate_dir).unwrap(),
                multi_base,
                "test-only generic parameter variants must normalize identically: {variant}"
            );
        }
        std::fs::write(
            crate_dir.join("src/lib.rs"),
            "pub fn multi<U, #[cfg(test)] T: Clone>(x: U) -> u32 { 2 }\n",
        )
        .unwrap();
        assert_ne!(
            run_emit_build_sigs(&runner, &crate_dir).unwrap(),
            multi_base,
            "production body after mixed generic parameters must remain hashed"
        );
        std::fs::write(
            crate_dir.join("src/lib.rs"),
            "pub fn nb<#[cfg(test)] T: Into<u8>>(x: u32) -> u32 { 1 }\n",
        )
        .unwrap();
        let nb_base = run_emit_build_sigs(&runner, &crate_dir).unwrap();
        std::fs::write(
            crate_dir.join("src/lib.rs"),
            "pub fn nb(x: u32) -> u32 { 1 }\n",
        )
        .unwrap();
        assert_eq!(
            run_emit_build_sigs(&runner, &crate_dir).unwrap(),
            nb_base,
            "skipped generic parameter with nested `>>` bound must normalize like the parameterless signature"
        );
        std::fs::write(
            crate_dir.join("src/lib.rs"),
            "pub fn nb<#[cfg(test)] T: Into<u8>>(x: u32) -> u32 { 2 }\n",
        )
        .unwrap();
        assert_ne!(
            run_emit_build_sigs(&runner, &crate_dir).unwrap(),
            nb_base,
            "production body after nested-generic-bound `#[cfg(test)]` parameter must remain hashed"
        );
        std::fs::write(
            crate_dir.join("src/lib.rs"),
            "pub fn nbu<U, #[cfg(test)] T: Into<u8>>(x: U) -> u32 { 1 }\n",
        )
        .unwrap();
        let nbu_base = run_emit_build_sigs(&runner, &crate_dir).unwrap();
        std::fs::write(
            crate_dir.join("src/lib.rs"),
            "pub fn nbu<U>(x: U) -> u32 { 1 }\n",
        )
        .unwrap();
        assert_eq!(
            run_emit_build_sigs(&runner, &crate_dir).unwrap(),
            nbu_base,
            "skipped generic parameter with nested `>>` bound after a kept parameter must collapse cleanly"
        );
        std::fs::write(
            crate_dir.join("src/lib.rs"),
            "pub fn nbu<U, #[cfg(test)] T: Into<u8>>(x: U) -> u32 { 2 }\n",
        )
        .unwrap();
        assert_ne!(
            run_emit_build_sigs(&runner, &crate_dir).unwrap(),
            nbu_base,
            "production body after kept-parameter plus `#[cfg(test)]` `>>`-bound parameter must remain hashed"
        );

        // validNB-1(#6846): 프로덕션 제네릭 파라미터 바운드가 `>` 로 끝나고 후행 `#[cfg(test)]` 파라미터가
        // 제거될 때(`> >`)와 처음부터 `#[cfg(test)]` 파라미터가 없어 렉서가 `>>` 로 묶은 형태가
        // 중첩 깊이(짝수·홀수) 및 선언 종류(`fn`/`struct`/`enum`/`trait`/`impl`/`type`)에 관계없이
        // 동일한 서명을 내야 하며, 프로덕션 바운드·본문·중괄호/대괄호 시프트 변경은 계속 검출해야 한다.
        std::fs::write(
            crate_dir.join("src/lib.rs"),
            "pub fn gclose1<A: Into<u8>, #[cfg(test)] T: Clone>(a: A) -> u32 { 1 }\n",
        )
        .unwrap();
        let gclose1_base = run_emit_build_sigs(&runner, &crate_dir).unwrap();
        for variant in [
            "pub fn gclose1<A: Into<u8>, #[cfg(test)] T: Clone,>(a: A) -> u32 { 1 }\n",
            "pub fn gclose1<A: Into<u8>, #[cfg(test)] T: Into<u16>>(a: A) -> u32 { 1 }\n",
            "pub fn gclose1<A: Into<u8>, #[cfg(test)] T: Into<Vec<Vec<u16>>>>(a: A) -> u32 { 1 }\n",
            "pub fn gclose1<#[cfg(test)] T: Clone, A: Into<u8>>(a: A) -> u32 { 1 }\n",
            "pub fn gclose1<A: Into<u8>>(a: A) -> u32 { 1 }\n",
        ] {
            std::fs::write(crate_dir.join("src/lib.rs"), variant).unwrap();
            assert_eq!(
                run_emit_build_sigs(&runner, &crate_dir).unwrap(),
                gclose1_base,
                "trailing #[cfg(test)] generic param after `>`-ending bound must match single-param `>>` form: {variant}"
            );
        }
        for mutated in [
            "pub fn gclose1<A: Into<u16>>(a: A) -> u32 { 1 }\n",
            "pub fn gclose1<A: Into<u8>, #[cfg(test)] T: Clone>(a: A) -> u32 { 2 }\n",
        ] {
            std::fs::write(crate_dir.join("src/lib.rs"), mutated).unwrap();
            assert_ne!(
                run_emit_build_sigs(&runner, &crate_dir).unwrap(),
                gclose1_base,
                "production bound or body mutation must rotate signature: {mutated}"
            );
        }

        std::fs::write(
            crate_dir.join("src/lib.rs"),
            "pub struct GCloseS<A: Into<u8>, #[cfg(test)] T> { pub a: A }\n\
             pub enum GCloseE<A: Into<Vec<Vec<u8>>>, #[cfg(test)] T> { V(A) }\n\
             pub trait GCloseTr<A: Into<Vec<u8>>, #[cfg(test)] T> { fn m(&self, a: A); }\n\
             pub type GCloseTy<A: Into<Vec<Vec<Vec<u8>>>>, #[cfg(test)] T> = Vec<A>;\n\
             pub struct GHost;\n\
             impl<A: Into<u8>, #[cfg(test)] T> GCloseTr<A> for GHost { fn m(&self, _a: A) {} }\n",
        )
        .unwrap();
        let gclose_decls = run_emit_build_sigs(&runner, &crate_dir).unwrap();
        std::fs::write(
            crate_dir.join("src/lib.rs"),
            "pub struct GCloseS<A: Into<u8>> { pub a: A }\n\
             pub enum GCloseE<A: Into<Vec<Vec<u8>>>> { V(A) }\n\
             pub trait GCloseTr<A: Into<Vec<u8>>> { fn m(&self, a: A); }\n\
             pub type GCloseTy<A: Into<Vec<Vec<Vec<u8>>>>> = Vec<A>;\n\
             pub struct GHost;\n\
             impl<A: Into<u8>> GCloseTr<A> for GHost { fn m(&self, _a: A) {} }\n",
        )
        .unwrap();
        assert_eq!(
            run_emit_build_sigs(&runner, &crate_dir).unwrap(),
            gclose_decls,
            "struct/enum/trait/type/impl declarations across odd/even `>` closing depths must normalize identically"
        );

        // 중괄호·대괄호 const 시프트 연산(`>>`)은 제네릭 각도 괄호 분리 대상이 아니어야 한다.
        std::fs::write(
            crate_dir.join("src/lib.rs"),
            "pub struct CShift<A = [u8; { 8 >> 1 }]>(pub A, pub [u8; 8 >> 1]);\n",
        )
        .unwrap();
        let cshift_base = run_emit_build_sigs(&runner, &crate_dir).unwrap();
        for cshift_mut in [
            "pub struct CShift<A = [u8; { 8 >> 2 }]>(pub A, pub [u8; 8 >> 1]);\n",
            "pub struct CShift<A = [u8; { 8 >> 1 }]>(pub A, pub [u8; 8 >> 2]);\n",
            "pub struct CShift<A = [u8; { 8 > > 1 }]>(pub A, pub [u8; 8 >> 1]);\n",
        ] {
            std::fs::write(crate_dir.join("src/lib.rs"), cshift_mut).unwrap();
            assert_ne!(
                run_emit_build_sigs(&runner, &crate_dir).unwrap(),
                cshift_base,
                "const-generic brace/bracket shift expression must keep `>>` distinct: {cshift_mut}"
            );
        }

        // nb1(#6718): 마지막 필드·튜플 필드·열거형 변형이 `#[cfg(test)]` 로 스킵될 때 앞 항목의
        // 후행 쉼표가 남지 않아야 하며(안전 방향 과잉 무효화 해소), 중간 필드 스킵은 구분자를 보존한다.
        std::fs::write(
            crate_dir.join("src/lib.rs"),
            "pub struct LastF { pub a: u32, #[cfg(test)] pub b: u32 }\n",
        )
        .unwrap();
        let last_field = run_emit_build_sigs(&runner, &crate_dir).unwrap();
        for variant in [
            "pub struct LastF { pub a: u32, #[cfg(test)] pub b: u32, }\n",
            "pub struct LastF { pub a: u32 }\n",
        ] {
            std::fs::write(crate_dir.join("src/lib.rs"), variant).unwrap();
            assert_eq!(
                run_emit_build_sigs(&runner, &crate_dir).unwrap(),
                last_field,
                "trailing #[cfg(test)] field must not leave a trailing comma in the signature: {variant}"
            );
        }
        std::fs::write(
            crate_dir.join("src/lib.rs"),
            "pub struct LastT(pub u32, #[cfg(test)] pub Vec<u8>);\n",
        )
        .unwrap();
        let last_tup = run_emit_build_sigs(&runner, &crate_dir).unwrap();
        for variant in [
            "pub struct LastT(pub u32, #[cfg(test)] pub Vec<u8>,);\n",
            "pub struct LastT(pub u32);\n",
        ] {
            std::fs::write(crate_dir.join("src/lib.rs"), variant).unwrap();
            assert_eq!(
                run_emit_build_sigs(&runner, &crate_dir).unwrap(),
                last_tup,
                "trailing #[cfg(test)] tuple field must not leave a trailing comma: {variant}"
            );
        }
        std::fs::write(
            crate_dir.join("src/lib.rs"),
            "pub enum LastE { A, #[cfg(test)] B }\n",
        )
        .unwrap();
        let last_enum = run_emit_build_sigs(&runner, &crate_dir).unwrap();
        for variant in [
            "pub enum LastE { A, #[cfg(test)] B, }\n",
            "pub enum LastE { A }\n",
        ] {
            std::fs::write(crate_dir.join("src/lib.rs"), variant).unwrap();
            assert_eq!(
                run_emit_build_sigs(&runner, &crate_dir).unwrap(),
                last_enum,
                "trailing #[cfg(test)] enum variant must not leave a trailing comma: {variant}"
            );
        }
        std::fs::write(
            crate_dir.join("src/lib.rs"),
            "pub struct MidF { pub a: u32, #[cfg(test)] pub b: u8, pub c: u64 }\n",
        )
        .unwrap();
        let mid_field = run_emit_build_sigs(&runner, &crate_dir).unwrap();
        std::fs::write(
            crate_dir.join("src/lib.rs"),
            "pub struct MidF { pub a: u32, pub c: u64 }\n",
        )
        .unwrap();
        assert_eq!(
            run_emit_build_sigs(&runner, &crate_dir).unwrap(),
            mid_field,
            "skipped middle #[cfg(test)] field must keep the production separator intact"
        );
        std::fs::write(
            crate_dir.join("src/lib.rs"),
            "pub struct MidF { pub a: u32, #[cfg(test)] pub b: u8, pub c: u128 }\n",
        )
        .unwrap();
        assert_ne!(
            run_emit_build_sigs(&runner, &crate_dir).unwrap(),
            mid_field,
            "production field after skipped middle #[cfg(test)] field must remain hashed"
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn inv10_workspace_manifest_and_lock_fail_closed_and_propagated_1157() {
        let tmp = std::env::temp_dir().join(format!(
            "klaw_emit_1157_ws_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let crate_dir = init_valid_workspace_fixture(&tmp);
        let runner = compile_emit_build_runner(&tmp, "emit_build_1157_ws");

        let base_sigs = run_emit_build_sigs(&runner, &crate_dir).expect("valid workspace");

        // 양성 1: 워크스페이스 `../../Cargo.toml`·`../../Cargo.lock` 주석만 변경 시 서명 불변
        std::fs::write(
            tmp.join("Cargo.toml"),
            "# ws comment\n[workspace]\nmembers = [\"crates/klaw-emit\"] # inline\n",
        )
        .unwrap();
        std::fs::write(
            tmp.join("Cargo.lock"),
            "# lock comment\nversion = 4 # v4\n\n[[package]]\nname = \"klaw-emit\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        assert_eq!(
            run_emit_build_sigs(&runner, &crate_dir).unwrap(),
            base_sigs,
            "comment-only changes in workspace Cargo.toml/Cargo.lock must keep signatures invariant"
        );

        // 양성 2: `../../Cargo.toml` 및 `../../Cargo.lock` 의미 변경은 세 해시 모두 갱신해야 한다.
        std::fs::write(
            tmp.join("Cargo.toml"),
            "[workspace]\nmembers = [\"crates/klaw-emit\"]\nresolver = \"2\"\n",
        )
        .unwrap();
        let after_ws_toml = run_emit_build_sigs(&runner, &crate_dir).unwrap();
        assert_ne!(after_ws_toml.0, base_sigs.0);
        assert_ne!(after_ws_toml.1, base_sigs.1);
        assert_ne!(after_ws_toml.2, base_sigs.2);

        std::fs::write(
            tmp.join("Cargo.lock"),
            "version = 4\n\n[[package]]\nname = \"klaw-emit\"\nversion = \"0.2.0\"\n",
        )
        .unwrap();
        let after_ws_lock = run_emit_build_sigs(&runner, &crate_dir).unwrap();
        assert_ne!(after_ws_lock.0, after_ws_toml.0);
        assert_ne!(after_ws_lock.1, after_ws_toml.1);
        assert_ne!(after_ws_lock.2, after_ws_toml.2);

        // 음성 1(INV-03 fail-closed): `../../Cargo.lock` 누락 시 침묵 생략 대신 실패(exit != 0)해야 한다.
        std::fs::remove_file(tmp.join("Cargo.lock")).unwrap();
        let err_lock = run_emit_build_sigs(&runner, &crate_dir)
            .expect_err("missing ../../Cargo.lock must fail");
        assert!(
            err_lock.1.contains("../../Cargo.lock"),
            "panic message must report missing ../../Cargo.lock, got: {}",
            err_lock.1
        );

        // 음성 2(INV-03 fail-closed): `../../Cargo.toml` 누락 시에도 침묵 생략 대신 실패(exit != 0)해야 한다.
        std::fs::write(tmp.join("Cargo.lock"), "version = 4\n").unwrap();
        std::fs::remove_file(tmp.join("Cargo.toml")).unwrap();
        let err_toml = run_emit_build_sigs(&runner, &crate_dir)
            .expect_err("missing ../../Cargo.toml must fail");
        assert!(
            err_toml.1.contains("../../Cargo.toml"),
            "panic message must report missing ../../Cargo.toml, got: {}",
            err_toml.1
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }
}

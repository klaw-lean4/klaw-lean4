//! klaw-emit --laws L.jsonl --refs R.jsonl --faults F.jsonl --out OUT [--kernel DIR] [--jobs N] [--mods FILE]
//!
//! 파이썬 `klawc.emit(laws, refs, faults, out)` 과 같은 파일을 OUT/lean 아래에 쓴다.
//! 반환값(mods)은 JSON 배열 한 줄로 stdout(또는 --mods FILE)에, 요약은 stderr 에 쓴다.
//!
//! klaw-emit checks --in DIR --out OUT [--mutations FILE] [--jobs N]
//!   파이썬 `ksemcheck.emit_checks` 와 같은 Checks/*.lean, check_symbols.json 을 쓴다.
//!   stdout: {"mods": [...], "certs_ok": N, "certs_skipped": M}
//! klaw-emit penalty --rows P.jsonl --out OUT
//!   파이썬 `klawc.emit_penalty_targets(rows, out, write_if_changed)` 와 같은 KLawC/PenaltyTargets.lean 을 쓴다
//!   (행이 없으면 지운다). stdout: 반환값(mods) JSON 배열.
//! klaw-emit shards --mods FILE --out OUT
//!   파이썬 `klawc.stage_shards` 와 같은 Shards/*.lean, KLawC.lean 을 쓴다. stdout: 샤드 모듈 이름 JSON 배열.

use std::path::PathBuf;

fn usage() -> ! {
    eprintln!("usage: klaw-emit checks --in DIR --out OUT [--mutations FILE] [--jobs N]");
    eprintln!("       klaw-emit shards --mods FILE --out OUT");
    eprintln!("       klaw-emit penalty --rows FILE --out OUT");
    eprintln!("       klaw-emit --laws FILE --refs FILE --faults FILE --out DIR [--kernel DIR] [--jobs N] [--mods FILE]");
    std::process::exit(2);
}

fn die(e: String) -> ! {
    eprintln!("klaw-emit: {}", e);
    std::process::exit(1)
}

fn main_checks(mut args: impl Iterator<Item = String>) {
    let (mut input, mut out, mut mutations) = (None, None, None);
    let mut jobs = 0usize;
    while let Some(a) = args.next() {
        let mut v = || PathBuf::from(args.next().unwrap_or_else(|| usage()));
        match a.as_str() {
            "--jobs" => jobs = v().to_str().and_then(|s| s.parse().ok()).unwrap_or_else(|| usage()),
            "--in" => input = Some(v()),
            "--out" => out = Some(v()),
            "--mutations" => mutations = Some(v()),
            _ => usage(),
        }
    }
    let (Some(input), Some(out)) = (input, out) else { usage() };
    let pool = rayon::ThreadPoolBuilder::new().num_threads(jobs).build().unwrap();
    match pool.install(|| klaw_emit::checks::emit_checks(&input, &out, mutations.as_deref())) {
        Ok(st) => {
            println!(
                "{{\"mods\": {}, \"certs_ok\": {}, \"certs_skipped\": {}}}",
                klaw_emit::mods_json(&st.mods),
                st.certs_ok,
                st.certs_total - st.certs_ok
            );
            eprintln!(
                "[7 check] 검사 Lean 모듈 {}개, 무모순 인증서 {}개 (건너뜀 {}), 쓴 파일 {}, 그대로 둔 파일 {}",
                st.mods.len(),
                st.certs_ok,
                st.certs_total - st.certs_ok,
                st.written,
                st.unchanged
            );
        }
        Err(e) => die(e),
    }
}

fn main_shards(mut args: impl Iterator<Item = String>) {
    let (mut mods, mut out) = (None, None);
    while let Some(a) = args.next() {
        let mut v = || PathBuf::from(args.next().unwrap_or_else(|| usage()));
        match a.as_str() {
            "--mods" => mods = Some(v()),
            "--out" => out = Some(v()),
            _ => usage(),
        }
    }
    let (Some(mods), Some(out)) = (mods, out) else { usage() };
    let text = std::fs::read_to_string(&mods).unwrap_or_else(|e| die(format!("{}: {}", mods.display(), e)));
    let v = klaw_emit::pyval::parse_json(text.trim()).unwrap_or_else(|e| die(e));
    let ms: Vec<String> = v
        .as_list()
        .unwrap_or_else(|e| die(e))
        .iter()
        .map(|m| m.to_py_str())
        .collect();
    match klaw_emit::checks::shards(&ms, &out) {
        Ok((sh, written)) => {
            println!("{}", klaw_emit::mods_json(&sh));
            eprintln!("[emit] Lean 모듈 {}개, 샤드 {}개 (쓴 파일 {})", ms.len(), sh.len(), written);
        }
        Err(e) => die(e),
    }
}

fn main_penalty(mut args: impl Iterator<Item = String>) {
    let (mut rows, mut out) = (None, None);
    while let Some(a) = args.next() {
        let mut v = || PathBuf::from(args.next().unwrap_or_else(|| usage()));
        match a.as_str() {
            "--rows" => rows = Some(v()),
            "--out" => out = Some(v()),
            _ => usage(),
        }
    }
    let (Some(rows), Some(out)) = (rows, out) else { usage() };
    match klaw_emit::emit_penalty_targets(&rows, &out) {
        Ok(st) => {
            println!("{}", klaw_emit::mods_json(&st.mods));
            eprintln!("[7 penalty] 벌칙 대상 Lean 정리 {}개 (파일 {})", st.rows, if st.written { "씀" } else { "그대로" });
        }
        Err(e) => die(e),
    }
}

fn main() {
    let mut args = std::env::args().skip(1).peekable();
    match args.peek().map(|s| s.as_str()) {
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
    let mut jobs = 0usize;
    while let Some(a) = args.next() {
        let mut v = || PathBuf::from(args.next().unwrap_or_else(|| usage()));
        match a.as_str() {
            "--laws" => laws = Some(v()),
            "--refs" => refs = Some(v()),
            "--faults" => faults = Some(v()),
            "--out" => out = Some(v()),
            "--kernel" => kernel = v(),
            "--mods" => mods_out = Some(v()),
            "--jobs" => jobs = v().to_str().and_then(|s| s.parse().ok()).unwrap_or_else(|| usage()),
            _ => usage(),
        }
    }
    let (Some(laws), Some(refs), Some(faults), Some(out)) = (laws, refs, faults, out) else { usage() };
    let pool = rayon::ThreadPoolBuilder::new().num_threads(jobs).build().unwrap();
    match pool.install(|| klaw_emit::emit(&laws, &refs, &faults, &out, &kernel)) {
        Ok(st) => {
            let j = klaw_emit::mods_json(&st.mods);
            match mods_out {
                Some(p) => std::fs::write(&p, j + "\n").unwrap_or_else(|e| {
                    eprintln!("{}: {}", p.display(), e);
                    std::process::exit(1)
                }),
                None => println!("{}", j),
            }
            eprintln!("[4 emit] 구조 Lean 모듈 {}개 (법령 {}, 쓴 파일 {}, 그대로 둔 파일 {})", st.mods.len(), st.laws, st.written, st.unchanged);
        }
        Err(e) => {
            eprintln!("klaw-emit: {}", e);
            std::process::exit(1);
        }
    }
}

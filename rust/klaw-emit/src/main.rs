//! klaw-emit --laws L.jsonl --refs R.jsonl --faults F.jsonl --out OUT [--kernel DIR] [--jobs N] [--mods FILE]
//!
//! 파이썬 `klawc.emit(laws, refs, faults, out)` 과 같은 파일을 OUT/lean 아래에 쓴다.
//! 반환값(mods)은 JSON 배열 한 줄로 stdout(또는 --mods FILE)에, 요약은 stderr 에 쓴다.

use std::path::PathBuf;

fn usage() -> ! {
    eprintln!("usage: klaw-emit --laws FILE --refs FILE --faults FILE --out DIR [--kernel DIR] [--jobs N] [--mods FILE]");
    std::process::exit(2);
}

fn main() {
    let mut args = std::env::args().skip(1);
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

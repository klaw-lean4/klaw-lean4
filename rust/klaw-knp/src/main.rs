//! klaw-knp: 명사구 층 표와 형태소 대조.
//!
//! klaw-knp table  --texts T.jsonl --out K.jsonl [--templates TPL.jsonl] [--jobs N] [--kiwi-lib F] [--kiwi-model D]
//!   T 의 줄마다(JSON 문자열) `ksemcheck._knp_rows` 의 줄을 같은 차례로 쓴다(klaw-rec·klaw-sem 의 --knp 표).
//!   --templates 를 주면 줄마다 {"text","key","res"}(knp._analyze_body 의 열쇠와 결과)를 쓴다: _knp_cache.pkl 용.
//! klaw-knp bodies --texts B.jsonl [--out F] [--jobs N] …
//!   줄마다 템플릿 열쇠 [body, n_refs] 또는 [body, n_refs, pfx] 를 받아 knp._analyze_body 의 결과를 (대조용).
//! klaw-knp tokens --texts T.jsonl [--out F] [--jobs N] …
//!   줄마다 kiwi.tokenize(text) 를 [[form, tag, start, len], …] 로 (kiwipiepy 와 대조용).

use klaw_knp::{row_line, row_of, Analyzer};
use rayon::prelude::*;
use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead, BufReader, BufWriter, Write};

const USAGE: &str = "usage: klaw-knp table|tokens|bodies --texts FILE [--out FILE|-] [--templates FILE] [--jobs N] [--window N] \
[--kiwi-lib FILE] [--kiwi-model DIR]";

fn die(msg: &str) -> ! {
    eprintln!("klaw-knp: {msg}");
    std::process::exit(2)
}

const KNOWN_FLAGS: &[&str] = &[
    "texts",
    "out",
    "templates",
    "jobs",
    "window",
    "kiwi-lib",
    "kiwi-model",
];

fn parse_cli_opts(args: &[String]) -> Result<HashMap<String, String>, String> {
    let mut opt: HashMap<String, String> = HashMap::new();
    let mut i = 0;
    while i < args.len() {
        let raw = &args[i];
        let Some(k) = raw.strip_prefix("--") else {
            return Err(format!("알 수 없는 위치 인자: {raw}\n{USAGE}"));
        };
        if !KNOWN_FLAGS.contains(&k) {
            return Err(format!("지원하지 않는 플래그: {raw}\n{USAGE}"));
        }
        let Some(v) = args.get(i + 1) else {
            return Err(format!("플래그 값이 비어 있음: {raw}\n{USAGE}"));
        };
        if v.starts_with("--") {
            return Err(format!("플래그 값이 누락됨: {raw} (다음 인자: {v})\n{USAGE}"));
        }
        opt.insert(k.to_string(), v.clone());
        i += 2;
    }
    Ok(opt)
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cmd = args.first().cloned().unwrap_or_default();
    if cmd != "table" && cmd != "tokens" && cmd != "bodies" {
        die(USAGE);
    }
    let opt = parse_cli_opts(&args[1..]).unwrap_or_else(|e| die(&e));
    let jobs: usize = opt
        .get("jobs")
        .map(|x| x.parse().unwrap_or_else(|_| die(&format!("잘못된 --jobs 값: {x}"))))
        .unwrap_or(0);
    if jobs > 0 {
        rayon::ThreadPoolBuilder::new().num_threads(jobs).build_global().unwrap();
    }
    let window: usize = opt
        .get("window")
        .map(|x| x.parse().unwrap_or_else(|_| die(&format!("잘못된 --window 값: {x}"))))
        .unwrap_or(4096);
    let an = Analyzer::load(opt.get("kiwi-lib").map(|s| s.as_str()), opt.get("kiwi-model").map(|s| s.as_str()))
        .unwrap_or_else(|e| die(&e));
    let rd = BufReader::new(File::open(opt.get("texts").unwrap_or_else(|| die(USAGE))).unwrap_or_else(|e| die(&format!("texts: {e}"))));
    let mut out: Box<dyn Write> = match opt.get("out").map(|s| s.as_str()) {
        None | Some("-") => Box::new(BufWriter::new(std::io::stdout().lock())),
        Some(p) => Box::new(BufWriter::new(File::create(p).expect("out"))),
    };
    let mut tpl: Option<BufWriter<File>> = opt.get("templates").map(|p| BufWriter::new(File::create(p).expect("templates")));
    let mut lines = rd.lines();
    let mut n = 0usize;
    loop {
        let mut batch: Vec<String> = Vec::with_capacity(window);
        for l in lines.by_ref() {
            let l = l.expect("read texts");
            if l.trim().is_empty() {
                continue;
            }
            if cmd == "bodies" {
                batch.push(l);
                if batch.len() >= window {
                    break;
                }
                continue;
            }
            batch.push(serde_json::from_str::<String>(&l).unwrap_or_else(|e| die(&format!("texts 줄이 JSON 문자열이 아님: {e}"))));
            if batch.len() >= window {
                break;
            }
        }
        if batch.is_empty() {
            break;
        }
        n += batch.len();
        if cmd == "bodies" {
            let res: Vec<String> = batch
                .par_iter()
                .map(|l| {
                    let k: serde_json::Value = serde_json::from_str(l).unwrap_or_else(|e| die(&format!("bodies: {e}")));
                    let body = k[0].as_str().unwrap_or_else(|| die("bodies: body"));
                    let n = k[1].as_u64().unwrap_or_else(|| die("bodies: n_refs")) as usize;
                    let pfx = k.get(2).and_then(|x| x.as_str()).unwrap_or("Qref");
                    let r = klaw_knp::np::analyze_body(&an.kiwi, body, n, pfx).unwrap_or_else(|e| die(&e));
                    serde_json::to_string(&r.to_json()).unwrap()
                })
                .collect();
            for r in res {
                out.write_all(r.as_bytes()).unwrap();
                out.write_all(b"\n").unwrap();
            }
            continue;
        }
        if cmd == "tokens" {
            let res: Vec<String> = batch
                .par_iter()
                .map(|t| {
                    let toks = an.kiwi.tokenize(t).unwrap_or_else(|e| die(&e));
                    let v: Vec<serde_json::Value> =
                        toks.into_iter().map(|k| serde_json::json!([k.form, k.tag, k.start, k.len])).collect();
                    serde_json::to_string(&v).unwrap()
                })
                .collect();
            for r in res {
                out.write_all(r.as_bytes()).unwrap();
                out.write_all(b"\n").unwrap();
            }
            continue;
        }
        let want_tpl = tpl.is_some();
        let res: Vec<(String, Option<String>)> = batch
            .par_iter()
            .map(|t| {
                let a = an.analyze(t).unwrap_or_else(|e| die(&e));
                let line = row_line(t, &row_of(&a.res));
                let tl = want_tpl.then(|| {
                    serde_json::to_string(&serde_json::json!({"text": t, "key": a.key.to_json(), "res": a.template.to_json()})).unwrap()
                });
                (line, tl)
            })
            .collect();
        for (line, tl) in res {
            out.write_all(line.as_bytes()).unwrap();
            out.write_all(b"\n").unwrap();
            if let (Some(w), Some(tl)) = (tpl.as_mut(), tl) {
                w.write_all(tl.as_bytes()).unwrap();
                w.write_all(b"\n").unwrap();
            }
        }
    }
    out.flush().unwrap();
    if let Some(mut w) = tpl {
        w.flush().unwrap();
    }
    eprintln!("klaw-knp: {cmd} texts={n}");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_cli_opts_rejects_unknown_and_dangling_flags() {
        let ok = parse_cli_opts(&["--texts".into(), "a.jsonl".into(), "--jobs".into(), "2".into()]);
        assert!(ok.is_ok());

        let unknown = parse_cli_opts(&["--typo-flag".into(), "123".into()]);
        assert!(unknown.is_err(), "미지원 플래그는 오류여야 함 (#538)");

        let dangling = parse_cli_opts(&["--texts".into(), "--jobs".into(), "2".into()]);
        assert!(dangling.is_err(), "값 누락 플래그는 오류여야 함 (#538)");

        let pos = parse_cli_opts(&["positional".into()]);
        assert!(pos.is_err(), "위치 인자는 오류여야 함 (#538)");
    }
}

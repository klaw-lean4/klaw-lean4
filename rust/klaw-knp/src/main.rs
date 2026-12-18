//! klaw-knp: 명사구 층 표와 형태소 대조.
//!
//! klaw-knp table  --texts T.jsonl --out K.jsonl [--templates TPL.jsonl] [--jobs N] [--kiwi-lib F] [--kiwi-model D]
//!   T 의 줄마다(JSON 문자열) `ksemcheck._knp_rows` 의 줄을 같은 차례로 쓴다(klaw-rec·klaw-sem 의 --knp 표).
//!   --templates 를 주면 줄마다 {"text","key","res"}(knp._analyze_body 의 열쇠와 결과)를 쓴다: _knp_cache.pkl 용.
//! klaw-knp bodies --texts B.jsonl [--out F] [--jobs N] …
//!   줄마다 템플릿 열쇠 [body, n_refs] 또는 [body, n_refs, pfx] 를 받아 knp._analyze_body 의 결과를 (대조용).
//! klaw-knp tokens --texts T.jsonl [--out F] [--jobs N] …
//!   줄마다 kiwi.tokenize(text) 를 [[form, tag, start, len], …] 로 (kiwipiepy 와 대조용).
//!
//! 실행 경계(#755): 입력을 절삭하는 경로 조합(`--out`=`--texts`, `--templates` 가 입력·출력과 같음),
//! 명령에 맞지 않는 `--templates`, 빈 줄, 같은 플래그의 반복, `bodies` 의 잘못된 원소, 거대한 `--jobs`·`--window`
//! 는 조용히 지나가지 않고 종료 코드 2 로 끝난다.

use klaw_knp::{row_line, row_of, Analyzer};
use rayon::prelude::*;
use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};

const USAGE: &str = "usage: klaw-knp table|tokens|bodies --texts FILE [--out FILE|-] [--templates FILE] [--jobs N] [--window N] \
[--kiwi-lib FILE] [--kiwi-model DIR]";

/// 스레드 풀을 만들 수 있는 상한. 이보다 큰 `--jobs` 는 오류다.
const MAX_JOBS: usize = 1024;
/// 배치 크기 상한. 이보다 큰 `--window` 는 오류다(예전에는 그 크기만큼 벡터를 미리 잡다 죽었다).
const MAX_WINDOW: usize = 1_048_576;
/// 배치 벡터의 초기 할당 상한. `--window` 가 커도 이만큼만 미리 잡는다.
const PREALLOC: usize = 4096;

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
        if opt.contains_key(k) {
            return Err(format!("같은 플래그를 두 번 줬습니다: {raw} (앞의 값이 조용히 무시됩니다)\n{USAGE}"));
        }
        opt.insert(k.to_string(), v.clone());
        i += 2;
    }
    Ok(opt)
}

fn parse_jobs(v: Option<&String>) -> Result<usize, String> {
    match v {
        None => Ok(0),
        Some(x) => {
            let n: usize = x.parse().map_err(|_| format!("잘못된 --jobs 값: {x}"))?;
            if n > MAX_JOBS {
                return Err(format!("--jobs 상한({MAX_JOBS})을 넘었습니다: {n}"));
            }
            Ok(n)
        }
    }
}

fn parse_window(v: Option<&String>) -> Result<usize, String> {
    match v {
        None => Ok(4096),
        Some(x) => {
            let n: usize = x.parse().map_err(|_| format!("잘못된 --window 값: {x}"))?;
            if n == 0 {
                return Err("--window 는 1 이상이어야 합니다".into());
            }
            if n > MAX_WINDOW {
                return Err(format!("--window 상한({MAX_WINDOW})을 넘었습니다: {n}"));
            }
            Ok(n)
        }
    }
}

/// 같은 파일을 가리키는가. 아직 없는 경로는 부모를 정규화해 견준다.
/// 서로 다른 이름의 하드링크는 정규화한 경로가 달라도 같은 파일이므로, 둘 다 있으면
/// 장치·inode 도 견준다. 한쪽을 출력으로 만들면 다른 쪽 입력이 절삭되기 때문이다.
fn same_path(a: &Path, b: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if let (Ok(x), Ok(y)) = (std::fs::metadata(a), std::fs::metadata(b)) {
            if x.dev() == y.dev() && x.ino() == y.ino() {
                return true;
            }
        }
    }
    if let (Ok(x), Ok(y)) = (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        return x == y;
    }
    normalize_path(a) == normalize_path(b)
}

fn normalize_path(p: &Path) -> PathBuf {
    let parent = match p.parent() {
        Some(x) if !x.as_os_str().is_empty() => x,
        _ => Path::new("."),
    };
    let base = std::fs::canonicalize(parent).unwrap_or_else(|_| parent.to_path_buf());
    match p.file_name() {
        Some(f) => base.join(f),
        None => base,
    }
}

/// 입력·출력·템플릿 경로가 서로를 절삭하지 않는지, 명령에 맞는지 본다.
fn check_paths(cmd: &str, texts: &Path, out: Option<&Path>, templates: Option<&Path>) -> Result<(), String> {
    let out_file = out.filter(|o| *o != Path::new("-"));
    if let Some(o) = out_file {
        if same_path(texts, o) {
            return Err(format!(
                "--out 와 --texts 가 같은 파일입니다({}): 입력을 연 뒤 출력을 만들면 입력이 0줄이 됩니다",
                o.display()
            ));
        }
    }
    if let Some(t) = templates {
        if cmd != "table" {
            return Err(format!("--templates 는 table 명령에서만 씁니다(지금 {cmd}): 쓰지 않고 파일만 절삭합니다"));
        }
        if same_path(texts, t) {
            return Err(format!("--templates 와 --texts 가 같은 파일입니다({}): 입력을 절삭합니다", t.display()));
        }
        if let Some(o) = out_file {
            if same_path(o, t) {
                return Err(format!("--templates 와 --out 이 같은 파일입니다({}): 두 산출물이 뒤섞입니다", t.display()));
            }
        }
    }
    Ok(())
}

/// `bodies` 의 한 줄 `[body, n_refs]` 또는 `[body, n_refs, pfx]`.
fn parse_body_line(line: &str) -> Result<(String, usize, String), String> {
    let k: serde_json::Value = serde_json::from_str(line).map_err(|e| format!("JSON 이 아님: {e}"))?;
    let a = k.as_array().ok_or("배열이 아님")?;
    if a.len() != 2 && a.len() != 3 {
        return Err(format!("원소가 2개 또는 3개여야 함(지금 {}개)", a.len()));
    }
    let body = a[0].as_str().ok_or("body 가 문자열이 아님")?.to_string();
    let n64 = a[1].as_u64().ok_or("n_refs 가 0 이상의 정수가 아님")?;
    let n = usize::try_from(n64).map_err(|_| format!("n_refs 가 너무 큼: {n64}"))?;
    let pfx = match a.get(2) {
        None => "Qref".to_string(),
        Some(v) => v.as_str().ok_or("pfx 가 문자열이 아님")?.to_string(),
    };
    Ok((body, n, pfx))
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cmd = args.first().cloned().unwrap_or_default();
    if cmd != "table" && cmd != "tokens" && cmd != "bodies" {
        die(USAGE);
    }
    let opt = parse_cli_opts(&args[1..]).unwrap_or_else(|e| die(&e));
    let jobs = parse_jobs(opt.get("jobs")).unwrap_or_else(|e| die(&e));
    if jobs > 0 {
        rayon::ThreadPoolBuilder::new()
            .num_threads(jobs)
            .build_global()
            .unwrap_or_else(|e| die(&format!("스레드 풀을 만들 수 없습니다(--jobs {jobs}): {e}")));
    }
    let window = parse_window(opt.get("window")).unwrap_or_else(|e| die(&e));

    let texts_path = PathBuf::from(opt.get("texts").unwrap_or_else(|| die(USAGE)));
    let out_path = opt.get("out").map(PathBuf::from);
    let tpl_path = opt.get("templates").map(PathBuf::from);
    check_paths(&cmd, &texts_path, out_path.as_deref(), tpl_path.as_deref()).unwrap_or_else(|e| die(&e));

    // 입력을 먼저 연다. 모델을 못 열어 실패하더라도 기존 산출물을 절삭하지 않는다.
    let rd = BufReader::new(
        File::open(&texts_path).unwrap_or_else(|e| die(&format!("texts {}: {e}", texts_path.display()))),
    );
    let an = Analyzer::load(opt.get("kiwi-lib").map(|s| s.as_str()), opt.get("kiwi-model").map(|s| s.as_str()))
        .unwrap_or_else(|e| die(&e));

    let mut out: Box<dyn Write> = match out_path.as_deref() {
        None => Box::new(BufWriter::new(std::io::stdout().lock())),
        Some(p) if p == Path::new("-") => Box::new(BufWriter::new(std::io::stdout().lock())),
        Some(p) => Box::new(BufWriter::new(
            File::create(p).unwrap_or_else(|e| die(&format!("out {}: {e}", p.display()))),
        )),
    };
    let mut tpl: Option<BufWriter<File>> = match tpl_path.as_deref() {
        None => None,
        Some(p) => Some(BufWriter::new(
            File::create(p).unwrap_or_else(|e| die(&format!("templates {}: {e}", p.display()))),
        )),
    };

    let mut lines = rd.lines();
    let mut n = 0usize;
    let mut lineno = 0usize;
    loop {
        // 빈 줄은 위에서 거부하므로 배치 안 줄은 입력에서 연속한다. 병렬 처리 오류에
        // 원래 줄 번호를 붙이려면 배치 첫 줄 번호를 기억해 둔다.
        let batch_first = lineno + 1;
        let mut batch: Vec<String> = Vec::with_capacity(window.min(PREALLOC));
        for l in lines.by_ref() {
            lineno += 1;
            let l = l.unwrap_or_else(|e| die(&format!("texts 줄 {lineno}: {e}")));
            if l.trim().is_empty() {
                // 건너뛰면 입력 N줄이 출력 M줄이 되어 줄 차례 대응이 깨진다.
                die(&format!("texts 줄 {lineno}: 빈 줄입니다(줄 차례를 지키려면 빈 줄을 넣지 마세요)"));
            }
            if cmd == "bodies" {
                batch.push(l);
                if batch.len() >= window {
                    break;
                }
                continue;
            }
            let text = serde_json::from_str::<String>(&l)
                .unwrap_or_else(|e| die(&format!("texts 줄 {lineno}: JSON 문자열이 아님: {e}")));
            batch.push(text);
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
                .enumerate()
                .map(|(i, l)| {
                    let line = batch_first + i;
                    let (body, nrefs, pfx) =
                        parse_body_line(l).unwrap_or_else(|e| die(&format!("bodies 줄 {line}: {e}")));
                    let r = klaw_knp::np::analyze_body(&an.kiwi, &body, nrefs, &pfx)
                        .unwrap_or_else(|e| die(&format!("bodies 줄 {line}: {e}")));
                    serde_json::to_string(&r.to_json()).unwrap()
                })
                .collect();
            for r in res {
                out.write_all(r.as_bytes()).unwrap_or_else(|e| die(&format!("out: {e}")));
                out.write_all(b"\n").unwrap_or_else(|e| die(&format!("out: {e}")));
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
                out.write_all(r.as_bytes()).unwrap_or_else(|e| die(&format!("out: {e}")));
                out.write_all(b"\n").unwrap_or_else(|e| die(&format!("out: {e}")));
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
            out.write_all(line.as_bytes()).unwrap_or_else(|e| die(&format!("out: {e}")));
            out.write_all(b"\n").unwrap_or_else(|e| die(&format!("out: {e}")));
            if let (Some(w), Some(tl)) = (tpl.as_mut(), tl) {
                w.write_all(tl.as_bytes()).unwrap_or_else(|e| die(&format!("templates: {e}")));
                w.write_all(b"\n").unwrap_or_else(|e| die(&format!("templates: {e}")));
            }
        }
    }
    out.flush().unwrap_or_else(|e| die(&format!("out: {e}")));
    if let Some(mut w) = tpl {
        w.flush().unwrap_or_else(|e| die(&format!("templates: {e}")));
    }
    eprintln!("klaw-knp: {cmd} texts={n}");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<HashMap<String, String>, String> {
        let v: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        parse_cli_opts(&v)
    }

    #[test]
    fn parse_cli_opts_rejects_unknown_and_dangling_flags() {
        assert!(parse(&["--texts", "a.jsonl", "--jobs", "2"]).is_ok());

        let unknown = parse(&["--typo-flag", "123"]);
        assert!(unknown.is_err(), "미지원 플래그는 오류여야 함 (#538)");

        let dangling = parse(&["--texts", "--jobs", "2"]);
        assert!(dangling.is_err(), "값 누락 플래그는 오류여야 함 (#538)");

        let pos = parse(&["positional"]);
        assert!(pos.is_err(), "위치 인자는 오류여야 함 (#538)");
    }

    #[test]
    fn parse_cli_opts_rejects_repeated_flag() {
        let r = parse(&["--texts", "a.jsonl", "--texts", "b.jsonl"]);
        assert!(r.is_err(), "같은 플래그의 반복은 마지막 값이 조용히 이기면 안 됨 (#755)");
    }

    #[test]
    fn jobs_and_window_bounds_are_errors_not_panics() {
        assert_eq!(parse_jobs(None).unwrap(), 0);
        assert!(parse_jobs(Some(&"0".to_string())).unwrap() == 0);
        assert!(parse_jobs(Some(&"abc".to_string())).is_err());
        assert!(parse_jobs(Some(&format!("{}0", MAX_JOBS))).is_err(), "거대한 --jobs 는 오류여야 함");

        assert_eq!(parse_window(None).unwrap(), 4096);
        assert!(parse_window(Some(&"0".to_string())).is_err(), "--window 0 은 오류여야 함");
        assert!(parse_window(Some(&"x".to_string())).is_err());
        assert!(parse_window(Some(&format!("{}1", MAX_WINDOW))).is_err(), "거대한 --window 는 오류여야 함");
        assert_eq!(parse_window(Some(&"8".to_string())).unwrap(), 8);
    }

    #[test]
    fn same_path_detects_input_output_collision() {
        let dir = std::env::temp_dir().join(format!("klaw_knp_main_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let a = dir.join("a.jsonl");
        std::fs::write(&a, "{}\n").unwrap();
        let b = dir.join("b.jsonl");

        assert!(same_path(&a, &a));
        assert!(!same_path(&a, &b));
        // 서로 다른 이름의 하드링크도 같은 파일이다
        #[cfg(unix)]
        {
            let hard = dir.join("hard.jsonl");
            std::fs::hard_link(&a, &hard).unwrap();
            assert!(same_path(&a, &hard), "하드링크 입력·출력 충돌을 잡아야 함");
            assert!(check_paths("table", &a, Some(&hard), None).is_err(), "--out 이 입력의 하드링크면 오류여야 함");
        }
        // 아직 없는 경로도 같은 디렉터리 안의 같은 이름이면 같다
        assert!(same_path(&a, &dir.join("./a.jsonl")));

        assert!(check_paths("table", &a, Some(&a), None).is_err(), "--out=--texts 는 오류여야 함");
        assert!(check_paths("table", &a, Some(&b), None).is_ok());
        assert!(check_paths("tokens", &a, Some(&b), Some(&dir.join("t.jsonl"))).is_err(), "tokens 의 --templates 는 오류여야 함");
        assert!(check_paths("bodies", &a, None, Some(&dir.join("t.jsonl"))).is_err(), "bodies 의 --templates 는 오류여야 함");
        assert!(check_paths("table", &a, None, Some(&a)).is_err(), "--templates=--texts 는 오류여야 함");
        assert!(check_paths("table", &a, Some(&b), Some(&b)).is_err(), "--templates=--out 은 오류여야 함");
        assert!(check_paths("table", &a, Some(&b), Some(&dir.join("t.jsonl"))).is_ok());
        // - 는 stdout 이라 파일과 겹치지 않는다
        assert!(check_paths("table", &a, Some(Path::new("-")), None).is_ok());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bodies_lines_are_validated() {
        let ok = parse_body_line(r#"["국세청장의 승인", 0]"#).unwrap();
        assert_eq!(ok, ("국세청장의 승인".to_string(), 0, "Qref".to_string()));
        let ok3 = parse_body_line(r#"["본문", 2, "Qz"]"#).unwrap();
        assert_eq!(ok3, ("본문".to_string(), 2, "Qz".to_string()));

        assert!(parse_body_line(r#"["본문", 0, 3]"#).is_err(), "pfx 가 문자열이 아니면 오류여야 함 (#755)");
        assert!(parse_body_line(r#"["본문", 0, "Q", "extra"]"#).is_err(), "넷째 원소는 오류여야 함 (#755)");
        assert!(parse_body_line(r#"{"body":"본문"}"#).is_err(), "배열이 아니면 오류여야 함");
        assert!(parse_body_line(r#"["본문", -1]"#).is_err(), "n_refs 음수는 오류여야 함");
        assert!(parse_body_line(r#"["본문"]"#).is_err(), "원소가 모자라면 오류여야 함");
        assert!(parse_body_line("not json").is_err());
    }
}

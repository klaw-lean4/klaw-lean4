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
//! 실행 경계(#755, #815): 입력을 절삭하는 경로 조합(`--out`=`--texts`, `--templates` 가 입력·출력과 같음),
//! 명령에 맞지 않는 `--templates`, 빈 줄, 같은 플래그의 반복, `bodies` 의 잘못된 원소, 거대한 `--jobs`·`--window`,
//! 빈 입력, 명시한 빈 `--kiwi-lib`·`--kiwi-model`, UTF-8 이 아닌 인자는 조용히 지나가지 않고 종료 코드 2 로 끝난다.
//! `--out`·`--templates` 파일은 같은 폴더의 임시 파일에 쓰고 모두 성공했을 때만 이름을 바꾼다. 중간에 실패하면
//! 기존 산출물은 그대로 두고 임시 파일을 지운다(예전에는 입력을 검증하기 전에 기존 산출물을 절삭했다).

use klaw_knp::{row_line, row_of, Analyzer};
use rayon::prelude::*;
use std::collections::HashMap;
use std::ffi::OsString;
use std::fs::File;
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};

const USAGE: &str = "usage: klaw-knp table|tokens|bodies --texts FILE [--out FILE|-] [--templates FILE|-] [--jobs N] [--window N] \
[--kiwi-lib FILE] [--kiwi-model DIR]";

/// 스레드 풀을 만들 수 있는 상한. 이보다 큰 `--jobs` 는 오류다.
const MAX_JOBS: usize = 1024;
/// 배치 크기 상한. 이보다 큰 `--window` 는 오류다(예전에는 그 크기만큼 벡터를 미리 잡다 죽었다).
const MAX_WINDOW: usize = 1_048_576;
/// 배치 벡터의 초기 할당 상한. `--window` 가 커도 이만큼만 미리 잡는다.
const PREALLOC: usize = 4096;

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

/// 명시한 경로 인자가 비어 있으면 오류다. 빈 값을 없는 것으로 보면 환경변수·시스템 탐색으로 조용히
/// 폴백해, 사용자가 고른 라이브러리·모델과 다른 것을 쓰게 된다(#815).
fn check_explicit_path(opt: &HashMap<String, String>, flag: &str) -> Result<(), String> {
    if let Some(v) = opt.get(flag) {
        if v.trim().is_empty() {
            return Err(format!("--{flag} 값이 비어 있습니다: 지정하지 않으려면 플래그를 빼세요"));
        }
    }
    Ok(())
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
        if t != Path::new("-") && same_path(texts, t) {
            return Err(format!("--templates 와 --texts 가 같은 파일입니다({}): 입력을 절삭합니다", t.display()));
        }
        if let Some(o) = out_file {
            if t != Path::new("-") && same_path(o, t) {
                return Err(format!("--templates 와 --out 이 같은 파일입니다({}): 두 산출물이 뒤섞입니다", t.display()));
            }
        }
        // `-` 는 표준 출력이다. 둘 다 표준 출력이면 두 산출물이 뒤섞인다.
        if t == Path::new("-") && out.map(|o| o == Path::new("-")).unwrap_or(true) {
            return Err("--templates - 와 --out - 을 함께 쓸 수 없습니다(두 산출물이 한 줄기에 뒤섞입니다)".into());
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
    if n > klaw_knp::np::MAX_REFS {
        return Err(format!("n_refs 가 상한({})을 넘습니다: {n}", klaw_knp::np::MAX_REFS));
    }
    let pfx = match a.get(2) {
        None => "Qref".to_string(),
        Some(v) => v.as_str().ok_or("pfx 가 문자열이 아님")?.to_string(),
    };
    // pfx 는 자리표시자 표기 앞에 붙는 글자열이다. 비었거나 공백·제어 문자를 담으면 자리표시자가
    // `a`·`b` 같은 한 글자가 되거나 본문과 구분되지 않는다(#815).
    if pfx.is_empty() {
        return Err("pfx 가 비었습니다(자리표시자가 `a`·`b` 같은 한 글자가 됩니다)".into());
    }
    if pfx.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(format!("pfx 에 공백이나 제어 문자가 있습니다: {pfx:?}"));
    }
    Ok((body, n, pfx))
}

/// 산출물 하나. 파일이면 같은 폴더의 임시 파일에 쓰고 `commit` 에서 이름을 바꾼다.
/// `commit` 없이 버려지면 임시 파일만 지우므로 기존 산출물이 절삭되지 않는다(#815).
struct Sink {
    w: Option<Box<dyn Write>>,
    tmp: Option<(PathBuf, PathBuf)>,
}

fn tmp_path(p: &Path) -> PathBuf {
    let mut name = OsString::from(".");
    if let Some(n) = p.file_name() {
        name.push(n);
    }
    name.push(format!(".{}.tmp", std::process::id()));
    match p.parent() {
        Some(d) if !d.as_os_str().is_empty() => d.join(name),
        _ => PathBuf::from(name),
    }
}

impl Sink {
    fn open(p: Option<&Path>, label: &str) -> Result<Sink, String> {
        match p {
            None => Ok(Sink { w: Some(Box::new(BufWriter::new(std::io::stdout()))), tmp: None }),
            Some(x) if x == Path::new("-") => {
                Ok(Sink { w: Some(Box::new(BufWriter::new(std::io::stdout()))), tmp: None })
            }
            Some(x) => {
                if x.is_dir() {
                    return Err(format!("{label} {}: 디렉터리입니다", x.display()));
                }
                let tmp = tmp_path(x);
                let f = File::create(&tmp).map_err(|e| format!("{label} {}: {e}", tmp.display()))?;
                Ok(Sink { w: Some(Box::new(BufWriter::new(f))), tmp: Some((tmp, x.to_path_buf())) })
            }
        }
    }

    fn write_line(&mut self, s: &str) -> Result<(), String> {
        let w = self.w.as_mut().ok_or("산출물이 이미 닫혔습니다")?;
        w.write_all(s.as_bytes()).map_err(|e| e.to_string())?;
        w.write_all(b"\n").map_err(|e| e.to_string())
    }

    fn commit(mut self) -> Result<(), String> {
        if let Some(mut w) = self.w.take() {
            w.flush().map_err(|e| e.to_string())?;
        }
        if let Some((ref tmp, ref dst)) = self.tmp {
            std::fs::rename(tmp, dst).map_err(|e| format!("{}: {e}", dst.display()))?;
        }
        self.tmp = None;
        Ok(())
    }
}

impl Drop for Sink {
    fn drop(&mut self) {
        // 파일을 먼저 닫고(버퍼를 버린다) 임시 파일을 지운다. 순서를 바꾸면 윈도우에서 열린 파일을
        // 지우지 못해 임시 파일이 남는다.
        drop(self.w.take());
        if let Some((tmp, _)) = self.tmp.take() {
            let _ = std::fs::remove_file(&tmp);
        }
    }
}

fn args_utf8() -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    for a in std::env::args_os().skip(1) {
        match a.into_string() {
            Ok(s) => out.push(s),
            Err(os) => return Err(format!("명령행 인자가 UTF-8 이 아닙니다: {}", os.to_string_lossy())),
        }
    }
    Ok(out)
}

/// 입력에서 한 배치를 읽는다. 빈 줄은 줄 차례 대응을 깨므로 오류다.
fn read_batch<B: BufRead>(
    lines: &mut std::io::Lines<B>,
    lineno: &mut usize,
    window: usize,
    cmd: &str,
) -> Result<Vec<String>, String> {
    let mut batch: Vec<String> = Vec::with_capacity(window.min(PREALLOC));
    for l in lines.by_ref() {
        *lineno += 1;
        let l = l.map_err(|e| format!("texts 줄 {}: {e}", *lineno))?;
        if l.trim().is_empty() {
            // 건너뛰면 입력 N줄이 출력 M줄이 되어 줄 차례 대응이 깨진다.
            return Err(format!("texts 줄 {}: 빈 줄입니다(줄 차례를 지키려면 빈 줄을 넣지 마세요)", *lineno));
        }
        if cmd == "bodies" {
            batch.push(l);
        } else {
            let text = serde_json::from_str::<String>(&l)
                .map_err(|e| format!("texts 줄 {}: JSON 문자열이 아님: {e}", *lineno))?;
            batch.push(text);
        }
        if batch.len() >= window {
            break;
        }
    }
    Ok(batch)
}

fn run() -> Result<(), String> {
    let args = args_utf8()?;
    let cmd = args.first().cloned().unwrap_or_default();
    if cmd != "table" && cmd != "tokens" && cmd != "bodies" {
        return Err(USAGE.to_string());
    }
    let opt = parse_cli_opts(&args[1..])?;
    let jobs = parse_jobs(opt.get("jobs"))?;
    if jobs > 0 {
        rayon::ThreadPoolBuilder::new()
            .num_threads(jobs)
            .build_global()
            .map_err(|e| format!("스레드 풀을 만들 수 없습니다(--jobs {jobs}): {e}"))?;
    }
    let window = parse_window(opt.get("window"))?;
    check_explicit_path(&opt, "kiwi-lib")?;
    check_explicit_path(&opt, "kiwi-model")?;

    let texts_path = PathBuf::from(opt.get("texts").ok_or(USAGE)?);
    let out_path = opt.get("out").map(PathBuf::from);
    let tpl_path = opt.get("templates").map(PathBuf::from);
    check_paths(&cmd, &texts_path, out_path.as_deref(), tpl_path.as_deref())?;

    // 입력을 먼저 연다. 모델을 못 열어 실패하더라도 기존 산출물을 절삭하지 않는다.
    let rd = BufReader::new(
        File::open(&texts_path).map_err(|e| format!("texts {}: {e}", texts_path.display()))?,
    );
    // 첫 배치를 모델·산출물을 건드리기 전에 읽는다. 빈 입력을 `texts=0` 성공으로 끝내면
    // 기존 산출물을 빈 파일로 만들기 때문이다(#815).
    let mut lineno = 0usize;
    let mut lines = rd.lines();
    let mut batch = read_batch(&mut lines, &mut lineno, window, &cmd)?;
    if batch.is_empty() {
        return Err(format!("texts {}: 줄이 없습니다(빈 파일): 기존 산출물을 건드리지 않습니다", texts_path.display()));
    }

    let an = Analyzer::load(opt.get("kiwi-lib").map(|s| s.as_str()), opt.get("kiwi-model").map(|s| s.as_str()))?;

    let mut out = Sink::open(out_path.as_deref(), "out")?;
    let mut tpl = match tpl_path.as_deref() {
        None => None,
        Some(p) => Some(Sink::open(Some(p), "templates")?),
    };

    let mut n = 0usize;
    loop {
        // 병렬 처리 오류에 원래 줄 번호를 붙이려면 배치 첫 줄 번호를 기억해 둔다.
        let batch_first = lineno + 1 - batch.len();
        if batch.is_empty() {
            break;
        }
        n += batch.len();
        if cmd == "bodies" {
            let res: Vec<Result<String, String>> = batch
                .par_iter()
                .enumerate()
                .map(|(i, l)| {
                    let line = batch_first + i;
                    let (body, nrefs, pfx) = parse_body_line(l).map_err(|e| format!("bodies 줄 {line}: {e}"))?;
                    let r = klaw_knp::np::analyze_body(&an.kiwi, &body, nrefs, &pfx)
                        .map_err(|e| format!("bodies 줄 {line}: {e}"))?;
                    serde_json::to_string(&r.to_json()).map_err(|e| format!("bodies 줄 {line}: {e}"))
                })
                .collect();
            for r in res {
                out.write_line(&r?)?;
            }
            batch = read_batch(&mut lines, &mut lineno, window, &cmd)?;
            continue;
        }
        if cmd == "tokens" {
            let res: Vec<Result<String, String>> = batch
                .par_iter()
                .enumerate()
                .map(|(i, t)| {
                    let line = batch_first + i;
                    let toks = an.kiwi.tokenize(t).map_err(|e| format!("tokens 줄 {line}: {e}"))?;
                    let v: Vec<serde_json::Value> =
                        toks.into_iter().map(|k| serde_json::json!([k.form, k.tag, k.start, k.len])).collect();
                    serde_json::to_string(&v).map_err(|e| format!("tokens 줄 {line}: {e}"))
                })
                .collect();
            for r in res {
                out.write_line(&r?)?;
            }
            batch = read_batch(&mut lines, &mut lineno, window, &cmd)?;
            continue;
        }
        let want_tpl = tpl.is_some();
        let res: Vec<Result<(String, Option<String>), String>> = batch
            .par_iter()
            .enumerate()
            .map(|(i, t)| {
                let line = batch_first + i;
                let a = an.analyze(t).map_err(|e| format!("table 줄 {line}: {e}"))?;
                let row = row_line(t, &row_of(&a.res));
                let tl = match want_tpl {
                    false => None,
                    true => Some(
                        serde_json::to_string(&serde_json::json!({"text": t, "key": a.key.to_json(), "res": a.template.to_json()}))
                            .map_err(|e| format!("table 줄 {line}: {e}"))?,
                    ),
                };
                Ok((row, tl))
            })
            .collect();
        for r in res {
            let (row, tl) = r?;
            out.write_line(&row)?;
            if let (Some(w), Some(tl)) = (tpl.as_mut(), tl) {
                w.write_line(&tl)?;
            }
        }
        // 다음 배치. 마지막이면 빈 벡터를 받아 위에서 빠져나간다.
        batch = read_batch(&mut lines, &mut lineno, window, &cmd)?;
    }
    out.commit()?;
    if let Some(t) = tpl {
        t.commit()?;
    }
    // 남은 캐시를 저장한다. 실패해도 결과에는 영향이 없으니 알리고 끝낸다.
    an.flush();
    eprintln!("klaw-knp: {cmd} texts={n}");
    Ok(())
}

fn main() {
    if let Err(e) = run() {
        eprintln!("klaw-knp: {e}");
        std::process::exit(2);
    }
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
        assert!(check_paths("table", &a, Some(&b), Some(Path::new("-"))).is_ok());
        // 둘 다 stdout 이면 한 줄기에 뒤섞인다
        assert!(check_paths("table", &a, Some(Path::new("-")), Some(Path::new("-"))).is_err());
        assert!(check_paths("table", &a, None, Some(Path::new("-"))).is_err());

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
        // 거대한 n_refs 는 분석 전에 거부한다(#815).
        assert!(parse_body_line(r#"["본문", 4000000000]"#).is_err(), "거대한 n_refs 는 오류여야 함");
        // 빈 pfx 는 자리표시자를 `a`·`b` 같은 한 글자로 만든다(#815).
        assert!(parse_body_line(r#"["본문", 1, ""]"#).is_err(), "빈 pfx 는 오류여야 함");
        assert!(parse_body_line(r#"["본문", 1, "Q ref"]"#).is_err(), "공백이 든 pfx 는 오류여야 함");
    }

    #[test]
    fn explicit_empty_paths_are_errors() {
        let opt = parse(&["--texts", "a", "--kiwi-lib", ""]).unwrap();
        assert!(check_explicit_path(&opt, "kiwi-lib").is_err(), "빈 --kiwi-lib 는 오류여야 함(#815)");
        let opt2 = parse(&["--texts", "a", "--kiwi-model", "  "]).unwrap();
        assert!(check_explicit_path(&opt2, "kiwi-model").is_err(), "공백뿐인 --kiwi-model 은 오류여야 함(#815)");
        let opt3 = parse(&["--texts", "a"]).unwrap();
        assert!(check_explicit_path(&opt3, "kiwi-model").is_ok());
    }

    #[test]
    fn sink_keeps_existing_output_until_commit() {
        let dir = std::env::temp_dir().join(format!("klaw_knp_sink_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("out.jsonl");
        std::fs::write(&p, "이전 산출물\n").unwrap();

        {
            let mut s = Sink::open(Some(&p), "out").unwrap();
            s.write_line("새 줄").unwrap();
            // commit 없이 버린다(오류로 끝난 경우)
        }
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "이전 산출물\n", "실패한 실행이 기존 산출물을 절삭했습니다");

        let mut s = Sink::open(Some(&p), "out").unwrap();
        s.write_line("새 줄").unwrap();
        s.commit().unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "새 줄\n");

        // 디렉터리 대상은 열기 단계에서 거부하고, rename 이 실패해도 Drop 이 임시 파일을 지운다.
        let sub = dir.join("as_dir");
        std::fs::create_dir_all(&sub).unwrap();
        assert!(Sink::open(Some(&sub), "out").is_err(), "디렉터리 대상은 거부해야 합니다");

        let p2 = dir.join("race_dir");
        let mut s2 = Sink::open(Some(&p2), "out").unwrap();
        s2.write_line("새 줄").unwrap();
        std::fs::create_dir_all(&p2).unwrap();
        let expected_tmp = tmp_path(&p2);
        assert!(expected_tmp.exists());
        assert!(s2.commit().is_err(), "대상 자리에 디렉터리가 생기면 commit 은 실패해야 합니다");
        assert!(!expected_tmp.exists(), "commit 실패 뒤 임시 파일이 남으면 안 됩니다");

        let _ = std::fs::remove_dir_all(&dir);
    }
}

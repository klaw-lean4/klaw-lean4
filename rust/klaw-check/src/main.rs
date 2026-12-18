//! klaw-check CLI. 입력·출력은 모두 JSONL(한 줄에 dict 하나, 파이썬 json.dumps(ensure_ascii=False) 형식).
//!
//! klaw-check check --laws F [--laws-wrapped] --refs F --deleg F (--junyong-idx F | --junyong F) [--annex F]
//!     [--date YYYYMMDD] [--detc DIR,DIR --snapshot YYYYMMDD] --faults-out F [--refs-out F] [--ok-out F]
//!     [--stats-out F] [--jobs N]
//!
//! 경계 규칙 (#766):
//! - 출력 경로가 입력 경로와 같거나 출력끼리 같으면 실행하지 않는다(입력 절삭·서로 덮어쓰기 방지).
//! - 산출물은 같은 디렉터리의 임시 파일에 쓰고, 전부를 만든 뒤 한 번에 rename 한다. 확정 중 실패하면
//!   옛 산출물 백업을 되돌리므로 이전 실행의 산출물·통계가 새 산출물과 섞이지 않는다.
//! - 인자는 OsString 으로 읽어 비UTF-8 에서 패닉하지 않고, 중복·옵션 흡수·범위 밖 --jobs 를 명시 오류로 돌려준다.

use klaw_check::py::{dumps, Code};
use klaw_check::serde_json::{self, Map, Value};
use klaw_check::{
    compact_law, detc_file, dup_key, glob_xml, jun_nodes, parse_basis_date, parse_date_arg, Checker,
    LawIn, Wrapped,
};
use rayon::prelude::*;
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

type Obj = Map<String, Value>;
type R<T> = Result<T, String>;

/// --jobs 상한. 이보다 크면 스레드 풀을 만들다 실패하거나 사실상 멈춘다 (#766).
const MAX_JOBS: usize = 1024;

/// 만들어 둔 임시 파일. 오류로 끝나면 지운다(이전 산출물은 손대지 않는다).
static TEMPS: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

fn temp_register(p: &Path) {
    if let Ok(mut v) = TEMPS.lock() {
        v.push(p.to_path_buf());
    }
}
fn temp_forget(p: &Path) {
    if let Ok(mut v) = TEMPS.lock() {
        v.retain(|x| x != p);
    }
}
fn temp_cleanup() {
    if let Ok(mut v) = TEMPS.lock() {
        for p in v.drain(..) {
            let _ = std::fs::remove_file(&p);
        }
    }
}

// ------------------------------------------------------------ 인자

struct Args {
    laws: PathBuf,
    /// Some(true)=wrapped, Some(false)=plain, None=줄마다 가린다
    laws_wrapped: Option<bool>,
    refs: PathBuf,
    deleg: PathBuf,
    junyong_idx: Option<PathBuf>,
    junyong: Option<PathBuf>,
    annex: Option<PathBuf>,
    date: String,
    detc: Vec<PathBuf>,
    snapshot: String,
    faults_out: PathBuf,
    refs_out: Option<PathBuf>,
    ok_out: Option<PathBuf>,
    stats_out: Option<PathBuf>,
    jobs: usize,
}

const USAGE: &str = "사용법: klaw-check check --laws F --refs F --deleg F (--junyong-idx F | --junyong F) [--annex F] [--date D] [--detc DIRS --snapshot D] --faults-out F [--refs-out F] [--ok-out F] [--stats-out F] [--jobs N]";

fn read_opt(
    it: &mut std::iter::Peekable<std::vec::IntoIter<OsString>>,
    name: &str,
    inline: Option<String>,
) -> R<String> {
    if let Some(v) = inline {
        if v.is_empty() {
            return Err(format!("{name} 값이 비었다"));
        }
        return Ok(v);
    }
    match it.peek() {
        None => Err(format!("{name} 에 값이 없다")),
        Some(n) => {
            let s = n
                .to_str()
                .ok_or_else(|| format!("{name} 값이 UTF-8 이 아니다"))?;
            if s.starts_with("--") {
                return Err(format!("{name} 에 값이 없다(다음 옵션을 값으로 먹지 않는다): {s}"));
            }
            let s = s.to_string();
            it.next();
            Ok(s)
        }
    }
}

fn parse_args() -> R<Args> {
    let raw: Vec<OsString> = std::env::args_os().skip(1).collect();
    let mut it = raw.into_iter().peekable();
    match it.next() {
        Some(w) if w.to_str() == Some("check") => {}
        Some(w) => {
            return Err(format!(
                "알 수 없는 명령: {} (check 만 받는다). {USAGE}",
                w.to_string_lossy()
            ))
        }
        None => return Err(USAGE.into()),
    }
    let mut laws: Option<PathBuf> = None;
    let mut laws_wrapped: Option<bool> = None;
    let mut refs: Option<PathBuf> = None;
    let mut deleg: Option<PathBuf> = None;
    let mut junyong_idx: Option<PathBuf> = None;
    let mut junyong: Option<PathBuf> = None;
    let mut annex: Option<PathBuf> = None;
    let mut date = String::new();
    let mut detc_raw: Option<String> = None;
    let mut snapshot = String::new();
    let mut snapshot_seen = false;
    let mut faults_out: Option<PathBuf> = None;
    let mut refs_out: Option<PathBuf> = None;
    let mut ok_out: Option<PathBuf> = None;
    let mut stats_out: Option<PathBuf> = None;
    let mut jobs = 0usize;
    let mut jobs_seen = false;
    let mut seen: HashSet<&'static str> = HashSet::new();
    let once = |k: &'static str, seen: &mut HashSet<&'static str>| -> R<()> {
        if !seen.insert(k) {
            return Err(format!("{k} 를 두 번 주었다(먼저 준 값을 조용히 버리지 않는다)"));
        }
        Ok(())
    };

    while let Some(a) = it.next() {
        let a = a
            .to_str()
            .ok_or_else(|| "인자가 UTF-8 이 아니다".to_string())?
            .to_string();
        let (k, inline) = match a.split_once('=') {
            Some((k, v)) if k.starts_with("--") => (k.to_string(), Some(v.to_string())),
            _ => (a.clone(), None),
        };
        match k.as_str() {
            "--laws" => {
                once("--laws", &mut seen)?;
                laws = Some(PathBuf::from(read_opt(&mut it, &k, inline)?));
            }
            "--laws-wrapped" | "--laws-plain" => {
                once("--laws-wrapped·--laws-plain", &mut seen)?;
                if inline.is_some() {
                    return Err(format!("{k} 는 값을 받지 않는다"));
                }
                laws_wrapped = Some(k == "--laws-wrapped");
            }
            "--refs" => {
                once("--refs", &mut seen)?;
                refs = Some(PathBuf::from(read_opt(&mut it, &k, inline)?));
            }
            "--deleg" => {
                once("--deleg", &mut seen)?;
                deleg = Some(PathBuf::from(read_opt(&mut it, &k, inline)?));
            }
            "--junyong-idx" => {
                once("--junyong-idx·--junyong", &mut seen)?;
                junyong_idx = Some(PathBuf::from(read_opt(&mut it, &k, inline)?));
            }
            "--junyong" => {
                once("--junyong-idx·--junyong", &mut seen)?;
                junyong = Some(PathBuf::from(read_opt(&mut it, &k, inline)?));
            }
            "--annex" => {
                once("--annex", &mut seen)?;
                annex = Some(PathBuf::from(read_opt(&mut it, &k, inline)?));
            }
            "--date" => {
                once("--date", &mut seen)?;
                date = read_opt(&mut it, &k, inline)?;
            }
            "--detc" => {
                once("--detc", &mut seen)?;
                detc_raw = Some(read_opt(&mut it, &k, inline)?);
            }
            "--snapshot" => {
                once("--snapshot", &mut seen)?;
                snapshot = read_opt(&mut it, &k, inline)?;
                snapshot_seen = true;
            }
            "--faults-out" => {
                once("--faults-out", &mut seen)?;
                faults_out = Some(PathBuf::from(read_opt(&mut it, &k, inline)?));
            }
            "--refs-out" => {
                once("--refs-out", &mut seen)?;
                refs_out = Some(PathBuf::from(read_opt(&mut it, &k, inline)?));
            }
            "--ok-out" => {
                once("--ok-out", &mut seen)?;
                ok_out = Some(PathBuf::from(read_opt(&mut it, &k, inline)?));
            }
            "--stats-out" => {
                once("--stats-out", &mut seen)?;
                stats_out = Some(PathBuf::from(read_opt(&mut it, &k, inline)?));
            }
            "--jobs" => {
                once("--jobs", &mut seen)?;
                let v = read_opt(&mut it, &k, inline)?;
                jobs = v
                    .trim()
                    .parse::<usize>()
                    .map_err(|_| format!("--jobs 는 1 이상 {MAX_JOBS} 이하의 정수: '{v}'"))?;
                jobs_seen = true;
            }
            other => return Err(format!("모르는 인자: {other}. {USAGE}")),
        }
    }

    // --detc: 빈 항목을 조용히 접지 않는다(`--detc ,,` 가 --snapshot 요구를 우회하던 자리).
    let mut detc: Vec<PathBuf> = Vec::new();
    if let Some(raw) = detc_raw {
        for part in raw.split(',') {
            if part.is_empty() {
                return Err(format!("--detc 에 빈 항목이 있다: '{raw}'"));
            }
            let p = PathBuf::from(part);
            if !detc.iter().any(|q| q == &p) {
                detc.push(p);
            }
        }
    }

    let laws = laws.ok_or("--laws 는 꼭 있어야 한다")?;
    let refs = refs.ok_or("--refs 는 꼭 있어야 한다")?;
    let deleg = deleg.ok_or("--deleg 는 꼭 있어야 한다")?;
    let faults_out = faults_out.ok_or("--faults-out 는 꼭 있어야 한다")?;
    if junyong_idx.is_some() == junyong.is_some() {
        return Err("--junyong-idx 와 --junyong 가운데 하나만 준다".into());
    }
    if detc.is_empty() {
        if snapshot_seen {
            return Err("--snapshot 은 --detc 와 함께 써야 한다".into());
        }
    } else if !snapshot_seen {
        return Err("--detc 에는 --snapshot YYYYMMDD 가 필요하다".into());
    }
    // 빈 --snapshot 은 날짜 없음(--date "")과 다르다: 준 이상 실제 날짜여야 한다.
    if snapshot_seen && snapshot.trim().is_empty() {
        return Err("--snapshot 에 빈 값을 줄 수 없다(YYYYMMDD 필요)".into());
    }
    if jobs_seen && (jobs == 0 || jobs > MAX_JOBS) {
        return Err(format!("--jobs 는 1 이상 {MAX_JOBS} 이하: {jobs}"));
    }
    Ok(Args {
        laws,
        laws_wrapped,
        refs,
        deleg,
        junyong_idx,
        junyong,
        annex,
        date,
        detc,
        snapshot,
        faults_out,
        refs_out,
        ok_out,
        stats_out,
        jobs,
    })
}

// ------------------------------------------------------------ 입출력

fn open(p: &Path) -> R<BufReader<File>> {
    let f = File::open(p).map_err(|e| format!("{}: {e}", p.display()))?;
    Ok(BufReader::with_capacity(1 << 20, f))
}

/// 같은 디렉터리의 임시 파일에 쓰고 끝에서 rename 하는 출력 (#766).
struct Sink {
    path: PathBuf,
    tmp: PathBuf,
    w: BufWriter<File>,
    lines: usize,
}

impl Sink {
    fn create(path: &Path, what: &str) -> R<Sink> {
        let parent = match path.parent() {
            Some(d) if !d.as_os_str().is_empty() => d.to_path_buf(),
            _ => PathBuf::from("."),
        };
        let name = path
            .file_name()
            .ok_or_else(|| format!("{what} 에 파일 이름이 없다: {}", path.display()))?
            .to_string_lossy()
            .into_owned();
        let mut last = String::new();
        for attempt in 0..100u32 {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let tmp = parent.join(format!(
                ".{name}.klaw-check-{}-{nanos}-{attempt}.tmp",
                std::process::id()
            ));
            match OpenOptions::new().write(true).create_new(true).open(&tmp) {
                Ok(f) => {
                    temp_register(&tmp);
                    return Ok(Sink {
                        path: path.to_path_buf(),
                        tmp,
                        w: BufWriter::with_capacity(1 << 20, f),
                        lines: 0,
                    });
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    last = e.to_string();
                }
                Err(e) => return Err(format!("{what} 를 만들지 못했다: {}: {e}", path.display())),
            }
        }
        Err(format!(
            "{what} 임시 파일을 만들지 못했다: {}: {last}",
            path.display()
        ))
    }

    fn bytes(&mut self, b: &[u8], what: &str) -> R<()> {
        self.w
            .write_all(b)
            .map_err(|e| format!("{what} 쓰기 실패: {}: {e}", self.path.display()))
    }

    fn obj(&mut self, o: &Obj, what: &str) -> R<()> {
        let line = line_of(o);
        self.bytes(line.as_bytes(), what)?;
        self.lines += 1;
        Ok(())
    }

    /// 임시 파일을 비우고 동기화해 확정 준비를 마친다(아직 제자리로 옮기지 않는다).
    fn finish(self) -> R<Prepared> {
        let Sink {
            path, tmp, mut w, ..
        } = self;
        w.flush()
            .map_err(|e| format!("쓰기 실패: {}: {e}", path.display()))?;
        w.get_ref()
            .sync_all()
            .map_err(|e| format!("쓰기 실패: {}: {e}", path.display()))?;
        drop(w);
        Ok(Prepared { path, tmp })
    }
}

/// 확정 준비가 끝난 산출물(임시 파일 + 실제 경로).
struct Prepared {
    path: PathBuf,
    tmp: PathBuf,
}

/// 산출물 전부를 한 번에 확정한다. 모든 임시 파일을 먼저 만들고 비운 뒤,
/// 옛 산출물을 백업으로 옮기고 새 산출물을 제자리로 옮긴다. 중간에 실패하면
/// 이미 놓인 새 산출물을 지우고 백업을 되돌려, 새것·옛것이 섞인 조합을 남기지 않는다.
/// (강제 종료 시에는 백업이 남을 수 있다 — 그 경우에도 새 조합이 완성된 것으로 보지 않는다.)
fn commit_all(sinks: Vec<Sink>) -> R<()> {
    let mut prepared: Vec<Prepared> = Vec::with_capacity(sinks.len());
    for s in sinks {
        prepared.push(s.finish()?);
    }
    // 목적지가 디렉터리면 백업으로 옮겨 버리지 않도록, 무엇도 옮기기 전에 거부한다.
    for p in &prepared {
        if let Ok(m) = std::fs::symlink_metadata(&p.path) {
            if m.file_type().is_dir() {
                return Err(format!("산출물 자리가 디렉터리다: {}", p.path.display()));
            }
        }
    }
    // 옛 산출물을 백업 이름으로 옮긴다.
    let mut backups: Vec<Option<PathBuf>> = Vec::with_capacity(prepared.len());
    for p in &prepared {
        if std::fs::symlink_metadata(&p.path).is_err() {
            backups.push(None);
            continue;
        }
        let parent = match p.path.parent() {
            Some(d) if !d.as_os_str().is_empty() => d.to_path_buf(),
            _ => PathBuf::from("."),
        };
        let name = p
            .path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let mut moved = None;
        let mut last = String::new();
        for attempt in 0..100u32 {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let bak = parent.join(format!(
                ".{name}.klaw-check-{}-{nanos}-{attempt}.bak",
                std::process::id()
            ));
            if std::fs::symlink_metadata(&bak).is_ok() {
                continue;
            }
            match std::fs::rename(&p.path, &bak) {
                Ok(()) => {
                    temp_register(&bak);
                    moved = Some(bak);
                    break;
                }
                Err(e) => {
                    last = e.to_string();
                    break;
                }
            }
        }
        match moved {
            Some(bak) => backups.push(Some(bak)),
            None => {
                restore_backups(&prepared, &backups, backups.len());
                return Err(format!(
                    "이전 산출물을 백업으로 옮기지 못했다: {}: {last}",
                    p.path.display()
                ));
            }
        }
    }
    // 새 산출물을 제자리로 옮긴다. 실패하면 놓인 새것을 지우고 백업을 되돌린다.
    for (idx, p) in prepared.iter().enumerate() {
        if let Err(e) = std::fs::rename(&p.tmp, &p.path) {
            for q in &prepared[..idx] {
                let _ = std::fs::remove_file(&q.path);
            }
            restore_backups(&prepared, &backups, prepared.len());
            return Err(format!(
                "산출물을 옮기지 못했다: {} → {}: {e} (이전 산출물로 되돌렸다)",
                p.tmp.display(),
                p.path.display()
            ));
        }
        temp_forget(&p.tmp);
    }
    for bak in backups.into_iter().flatten() {
        if std::fs::remove_file(&bak).is_ok() {
            temp_forget(&bak);
        }
        // 지우지 못한 백업은 임시 파일 정리(temp_cleanup)에 맡긴다.
    }
    Ok(())
}

/// 백업으로 옮겨 둔 옛 산출물을 제자리로 되돌린다(`upto` 개까지).
fn restore_backups(prepared: &[Prepared], backups: &[Option<PathBuf>], upto: usize) {
    for (p, bak) in prepared.iter().zip(backups.iter()).take(upto) {
        if let Some(bak) = bak {
            if std::fs::rename(bak, &p.path).is_ok() {
                temp_forget(bak);
            }
        }
    }
}

/// 빈 줄을 뺀 줄을 n개씩 묶어 읽는다 (줄 앞 BOM 은 떼어 낸다).
fn windows(p: &Path, n: usize, mut f: impl FnMut(Vec<String>) -> R<()>) -> R<()> {
    let mut buf = Vec::with_capacity(n);
    for line in open(p)?.lines() {
        let mut line = line.map_err(|e| format!("{}: {e}", p.display()))?;
        if line.starts_with('\u{feff}') {
            // 줄 앞 BOM 만 떼어 낸다 (나머지 줄은 그대로 넘긴다: 큰 입력에서 복사를 만들지 않는다).
            line = line.trim_start_matches('\u{feff}').to_string();
        }
        if line.trim().is_empty() {
            continue;
        }
        buf.push(line);
        if buf.len() == n {
            f(std::mem::take(&mut buf))?;
        }
    }
    if !buf.is_empty() {
        f(buf)?;
    }
    Ok(())
}

fn parse_obj(line: &str, what: &str) -> R<Obj> {
    match serde_json::from_str::<Value>(line) {
        Ok(Value::Object(o)) => Ok(o),
        Ok(_) => Err(format!("{what}: dict 가 아닌 줄")),
        Err(e) => Err(format!("{what}: {e}")),
    }
}

fn line_of(o: &Obj) -> String {
    let mut s = String::new();
    dumps(&mut s, &Value::Object(o.clone()));
    s.push('\n');
    s
}

fn check_dup_keys(line: &str, what: &str) -> R<()> {
    match dup_key(line) {
        Ok(Some(k)) => Err(format!("{what}: 같은 객체에 키 '{k}' 가 두 번 있다")),
        Ok(None) => Ok(()),
        // 모양이 깨진 줄은 serde 가 더 정확한 오류로 알려 준다.
        Err(_) => Ok(()),
    }
}

/// `--laws` 한 줄의 꼴. `Some(true)`=wrapped(`{file,law,err}`), `Some(false)`=plain(`{id,...}`).
fn law_shape(o: &Obj) -> Option<bool> {
    let has_law = o.contains_key("law");
    let has_err = o.contains_key("err");
    let has_id = o.contains_key("id");
    if has_id && !has_law && !has_err {
        Some(false)
    } else if (has_law || has_err) && !has_id {
        Some(true)
    } else {
        None
    }
}

// ------------------------------------------------------------ 내부 식별자

#[derive(Default)]
struct Interner(HashMap<String, u32>);
impl Interner {
    fn id(&mut self, s: String) -> R<u32> {
        if let Some(&v) = self.0.get(&s) {
            return Ok(v);
        }
        let n = u32::try_from(self.0.len()).map_err(|_| {
            format!(
                "인용에 나온 법령 이름이 너무 많다(u32 넘침): {}",
                self.0.len()
            )
        })?;
        self.0.insert(s, n);
        Ok(n)
    }
    fn get(&self, s: &str) -> Option<u32> {
        self.0.get(s).copied()
    }
}

// ------------------------------------------------------------ 경로 겹침

fn canon_input(p: &Path, what: &str) -> R<PathBuf> {
    std::fs::canonicalize(p).map_err(|e| format!("{what} 를 찾지 못했다: {}: {e}", p.display()))
}

fn canon_output(p: &Path, what: &str) -> R<PathBuf> {
    if let Ok(c) = std::fs::canonicalize(p) {
        return Ok(c);
    }
    let parent = match p.parent() {
        Some(d) if !d.as_os_str().is_empty() => d,
        _ => Path::new("."),
    };
    let dir = std::fs::canonicalize(parent)
        .map_err(|e| format!("{what} 의 디렉터리를 찾지 못했다: {}: {e}", parent.display()))?;
    let name = p
        .file_name()
        .ok_or_else(|| format!("{what} 에 파일 이름이 없다: {}", p.display()))?;
    Ok(dir.join(name))
}

// ------------------------------------------------------------ 본체

fn run() -> R<()> {
    let a = parse_args()?;
    if a.jobs > 0 {
        rayon::ThreadPoolBuilder::new()
            .num_threads(a.jobs)
            .build_global()
            .map_err(|e| format!("--jobs {} 로 스레드 풀을 만들지 못했다: {e}", a.jobs))?;
    }
    let date = parse_basis_date(&a.date)?;
    let snapshot = parse_date_arg(&a.snapshot, "--snapshot")?;

    // 0. 출력이 입력을 건드리지 않는지 먼저 본다 (#766).
    let mut inputs: Vec<(String, PathBuf)> = Vec::new();
    inputs.push(("--laws".into(), canon_input(&a.laws, "--laws")?));
    inputs.push(("--refs".into(), canon_input(&a.refs, "--refs")?));
    inputs.push(("--deleg".into(), canon_input(&a.deleg, "--deleg")?));
    if let Some(p) = &a.annex {
        inputs.push(("--annex".into(), canon_input(p, "--annex")?));
    }
    if let Some(p) = &a.junyong_idx {
        inputs.push(("--junyong-idx".into(), canon_input(p, "--junyong-idx")?));
    }
    if let Some(p) = &a.junyong {
        inputs.push(("--junyong".into(), canon_input(p, "--junyong")?));
    }
    let mut detc_dirs: Vec<PathBuf> = Vec::new();
    let mut detc_dup_dirs = 0usize;
    for d in &a.detc {
        let c = canon_input(d, "--detc")?;
        if !c.is_dir() {
            return Err(format!("--detc 가 디렉터리가 아니다: {}", d.display()));
        }
        if detc_dirs.iter().any(|q| q == &c) {
            detc_dup_dirs += 1;
            continue;
        }
        detc_dirs.push(c);
    }
    // 부모·자식 디렉터리를 함께 주면 자식 아래 파일이 두 번 세어진다: 자식은 부모에 포함되므로 접는다.
    // (입력 차례는 그대로 둔다.)
    let mut kept_dirs: Vec<PathBuf> = Vec::new();
    for (i, d) in detc_dirs.iter().enumerate() {
        if detc_dirs
            .iter()
            .enumerate()
            .any(|(j, q)| j != i && d.starts_with(q))
        {
            detc_dup_dirs += 1;
            continue;
        }
        kept_dirs.push(d.clone());
    }
    let detc_dirs = kept_dirs;
    if detc_dup_dirs > 0 {
        eprintln!(
            "klaw-check: 경고: --detc 에 같거나 다른 디렉터리에 포함된 디렉터리가 {}번 다시 나왔다 — 한 번만 본다",
            detc_dup_dirs
        );
    }
    let mut outputs: Vec<(&'static str, PathBuf)> = vec![(
        "--faults-out",
        canon_output(&a.faults_out, "--faults-out")?,
    )];
    if let Some(p) = &a.refs_out {
        outputs.push(("--refs-out", canon_output(p, "--refs-out")?));
    }
    if let Some(p) = &a.ok_out {
        outputs.push(("--ok-out", canon_output(p, "--ok-out")?));
    }
    if let Some(p) = &a.stats_out {
        outputs.push(("--stats-out", canon_output(p, "--stats-out")?));
    }
    for (ol, op) in &outputs {
        for (il, ip) in &inputs {
            if op == ip {
                return Err(format!(
                    "출력 {ol} 가 입력 {il} 와 같은 파일이다(입력을 절삭하지 않으려고 멈춘다): {}",
                    op.display()
                ));
            }
        }
        for d in &detc_dirs {
            if op.starts_with(d) {
                return Err(format!(
                    "출력 {ol} 가 --detc 디렉터리 안이다: {}",
                    op.display()
                ));
            }
        }
    }
    for i in 0..outputs.len() {
        for j in (i + 1)..outputs.len() {
            if outputs[i].1 == outputs[j].1 {
                return Err(format!(
                    "출력 {} 와 {} 가 같은 파일이다: {}",
                    outputs[i].0,
                    outputs[j].0,
                    outputs[i].1.display()
                ));
            }
        }
    }
    let want_amend = !detc_dirs.is_empty();

    // 1. 법령: 검사에 쓰는 뼈대만 남긴다 (본문은 버린다)
    let mut laws = Vec::new();
    let mut detail_err: Option<String> = None;
    windows(&a.laws, 256, |buf| {
        let got: Vec<R<Option<klaw_check::Law>>> = buf
            .par_iter()
            .map(|line| {
                check_dup_keys(line, "laws")?;
                let v: Value =
                    serde_json::from_str(line).map_err(|e| format!("laws: {e}"))?;
                let Value::Object(o) = v else {
                    return Err("laws: dict 가 아닌 줄".to_string());
                };
                let wrapped = match a.laws_wrapped {
                    Some(w) => w,
                    None => law_shape(&o).ok_or_else(|| {
                        "laws: 줄이 wrapped({law,err}) 인지 plain(id,…) 인지 가릴 수 없다. \
                         --laws-wrapped 나 --laws-plain 로 지정해야 한다"
                            .to_string()
                    })?,
                };
                if wrapped {
                    let err = o.get("err").cloned();
                    let law = match o.get("law") {
                        None | Some(Value::Null) => None,
                        Some(v) => Some(
                            serde_json::from_value::<LawIn>(v.clone())
                                .map_err(|e| format!("laws: law 칸: {e}"))?,
                        ),
                    };
                    let w = Wrapped { law, err };
                    if let Some(msg) = w.err_message() {
                        return Err(format!("wrapped law error: {msg}"));
                    }
                    match w.law {
                        None => Err(
                            "laws: wrapped 줄에 err 도 law 도 없다(상류가 빈 줄을 만든 것으로 본다)"
                                .to_string(),
                        ),
                        Some(l) => Ok(Some(compact_law(l, &date, want_amend)?)),
                    }
                } else {
                    let l: LawIn = serde_json::from_value(Value::Object(o))
                        .map_err(|e| format!("laws: {e}"))?;
                    Ok(Some(compact_law(l, &date, want_amend)?))
                }
            })
            .collect();
        for g in got {
            match g {
                Ok(Some(l)) => laws.push(l),
                Ok(None) => {}
                Err(e) => {
                    if detail_err.is_none() {
                        detail_err = Some(e);
                    }
                }
            }
        }
        Ok(())
    })?;
    if let Some(e) = detail_err {
        return Err(e);
    }
    if laws.is_empty() {
        return Err(format!(
            "laws: 법령이 0건이다 — 검사할 대상이 없는 것인지 상류가 산출물을 만들지 못한 것인지 구분되지 않는다: {}",
            a.laws.display()
        ));
    }
    let ck = Checker::new(laws, date);
    if !ck.dup_ids.is_empty() {
        let sample: Vec<&str> = ck.dup_ids.iter().take(5).map(|s| s.as_str()).collect();
        eprintln!(
            "klaw-check: 경고: 법령 ID 가 중복됐다 {}건(예: {}) — 하나로 접었다",
            ck.dup_ids.len(),
            sample.join(", ")
        );
    }
    let nlaws = ck.laws.len();
    let mut fo = Sink::create(&a.faults_out, "--faults-out")?;
    let mut nfaults = 0usize;

    // 2. 없는 별표·별지
    if let Some(p) = &a.annex {
        windows(p, 4096, |buf| {
            let got: Vec<R<Option<Obj>>> = buf
                .par_iter()
                .map(|l| {
                    check_dup_keys(l, "annex")?;
                    ck.annex_fault(&parse_obj(l, "annex")?)
                })
                .collect();
            for g in got {
                if let Some(f) = g? {
                    fo.obj(&f, "--faults-out")?;
                    nfaults += 1;
                }
            }
            Ok(())
        })?;
    }
    // 3. 중복 조문번호
    for f in ck.duplicate_faults()? {
        fo.obj(&f, "--faults-out")?;
        nfaults += 1;
    }
    // 3b. 문언 신호 (signal_faults, #142)
    for l in &ck.laws {
        for f in &l.signals {
            fo.obj(f, "--faults-out")?;
            nfaults += 1;
        }
    }
    // 3c. 시행일·유효기간 (period_faults, #221)
    for l in &ck.laws {
        for f in &l.periods {
            fo.obj(f, "--faults-out")?;
            nfaults += 1;
        }
    }
    // 3d. 조항별 효력 기한 (expiry_faults, #214)
    for l in &ck.laws {
        for f in &l.expiries {
            fo.obj(f, "--faults-out")?;
            nfaults += 1;
        }
    }
    // 4. 인용
    let mut jidx_dups = 0usize;
    let jidx: Option<Vec<usize>> = match &a.junyong_idx {
        None => None,
        Some(p) => {
            let mut v: Vec<usize> = vec![];
            let mut seen_idx: HashSet<usize> = HashSet::new();
            windows(p, 1 << 16, |buf| {
                for l in buf {
                    let t = l.trim();
                    let n = t
                        .parse::<usize>()
                        .map_err(|_| format!("junyong-idx: 정수가 아닌 값: {t}"))?;
                    if !seen_idx.insert(n) {
                        jidx_dups += 1;
                        continue;
                    }
                    v.push(n);
                }
                Ok(())
            })?;
            Some(v)
        }
    };
    if jidx_dups > 0 {
        eprintln!(
            "klaw-check: 경고: --junyong-idx 에 같은 번호가 {}번 다시 나왔다 — 한 번만 센다",
            jidx_dups
        );
    }
    let need: HashSet<usize> = jidx.iter().flatten().copied().collect();
    let mut jun_at: HashMap<usize, (klaw_check::Node, klaw_check::Node)> = HashMap::new();
    let mut ids = Interner::default();
    let mut received: HashSet<(u32, u32, Code)> = HashSet::new();
    let mut ro = match &a.refs_out {
        Some(p) => Some(Sink::create(p, "--refs-out")?),
        None => None,
    };
    let mut oo = match &a.ok_out {
        Some(p) => Some(Sink::create(p, "--ok-out")?),
        None => None,
    };
    let (mut nrefs, mut nok, mut next) = (0usize, 0usize, 0usize);
    windows(&a.refs, 8192, |buf| {
        let base = nrefs;
        let got: Vec<R<(String, Option<String>, klaw_check::RefOut, bool)>> = buf
            .par_iter()
            .enumerate()
            .map(|(i, line)| {
                check_dup_keys(line, "refs")?;
                let mut r = parse_obj(line, "refs")?;
                let ext = matches!(r.get("dst"), Some(Value::Null));
                let out = ck.check_ref(&mut r, need.contains(&(base + i)))?;
                let fl = out.fault.as_ref().map(line_of);
                Ok((line_of(&r), fl, out, ext))
            })
            .collect();
        for (i, g) in got.into_iter().enumerate() {
            let (rl, fl, out, ext) = g.map_err(|e| format!("refs[{}]: {e}", base + i))?;
            if let Some(w) = ro.as_mut() {
                w.bytes(rl.as_bytes(), "--refs-out")?;
            }
            if out.ok {
                nok += 1;
                if let Some(w) = oo.as_mut() {
                    w.bytes(rl.as_bytes(), "--ok-out")?;
                }
            }
            next += ext as usize;
            if let Some(fl) = fl {
                fo.bytes(fl.as_bytes(), "--faults-out")?;
                nfaults += 1;
            }
            if let Some((src, dst, art)) = out.recv {
                let k = (ids.id(src)?, ids.id(dst)?, art);
                received.insert(k);
            }
            if let Some(j) = out.jun {
                jun_at.insert(base + i, j);
            }
        }
        nrefs += buf.len();
        Ok(())
    })?;
    // 5. 위임 미이행 후보
    windows(&a.deleg, 4096, |buf| {
        let is_recv = |s: &str, d: &str, art: &Code| match (ids.get(s), ids.get(d)) {
            (Some(x), Some(y)) => received.contains(&(x, y, art.clone())),
            _ => false,
        };
        for l in buf {
            check_dup_keys(&l, "deleg")?;
            if let Some(f) = ck.deleg_fault(&parse_obj(&l, "deleg")?, is_recv)? {
                fo.obj(&f, "--faults-out")?;
                nfaults += 1;
            }
        }
        Ok(())
    })?;
    // 6. 부칙
    for f in ck.addendum_faults() {
        fo.obj(&f, "--faults-out")?;
        nfaults += 1;
    }
    // 7. 준용 순환
    let mut edges: Vec<(klaw_check::Node, klaw_check::Node)> = vec![];
    if let Some(ix) = &jidx {
        for i in ix {
            edges.push(
                jun_at
                    .get(i)
                    .cloned()
                    .ok_or_else(|| format!("junyong-idx {i} 가 refs 밖"))?,
            );
        }
    } else if let Some(p) = &a.junyong {
        windows(p, 4096, |buf| {
            for l in buf {
                check_dup_keys(&l, "junyong")?;
                edges.push(jun_nodes(&parse_obj(&l, "junyong")?)?);
            }
            Ok(())
        })?;
    }
    drop(jun_at);
    let njun = edges.len();
    for f in ck.junyong_faults(&edges) {
        fo.obj(&f, "--faults-out")?;
        nfaults += 1;
    }
    let ncheck = nfaults;
    // 8. 헌재결정례 (stage_check 처럼 결함 목록 뒤에 붙인다)
    let mut seen = 0usize;
    let mut ndetc = 0usize;
    let mut unreadable = 0usize;
    let mut skipped = 0usize;
    let mut skip_samples: Vec<String> = Vec::new();
    for d in &detc_dirs {
        let ds = d
            .to_str()
            .ok_or_else(|| format!("--detc 경로가 UTF-8 이 아니다: {}", d.display()))?;
        let g = glob_xml(ds)?;
        skipped += g.skipped.len();
        for s in &g.skipped {
            if skip_samples.len() < 8 {
                skip_samples.push(s.clone());
            }
        }
        for chunk in g.files.chunks(256) {
            let got: Vec<R<klaw_check::DetcFileOut>> = chunk
                .par_iter()
                .map(|f| detc_file(&ck, f, &snapshot))
                .collect();
            for (g, f) in got.into_iter().zip(chunk) {
                let o = g.map_err(|e| format!("{f}: {e}"))?;
                if o.seen {
                    seen += 1;
                } else {
                    unreadable += 1;
                    if skip_samples.len() < 8 {
                        skip_samples.push(format!(
                            "{} ({})",
                            f,
                            o.skip.as_deref().unwrap_or("까닭 없음")
                        ));
                    }
                }
                for x in o.faults {
                    fo.obj(&x, "--faults-out")?;
                    ndetc += 1;
                }
            }
        }
    }
    if unreadable > 0 || skipped > 0 {
        eprintln!(
            "klaw-check: 경고: 헌재결정례 파일 {}개를 읽지 못했고 {}개를 건너뛰었다(예: {})",
            unreadable,
            skipped,
            skip_samples.join(" / ")
        );
    }
    let stats = format!(
        "{{\"laws\": {nlaws}, \"refs\": {nrefs}, \"refs_external\": {next}, \"refs_ok\": {nok}, \"junyong\": {njun}, \"check_faults\": {ncheck}, \"detc_seen\": {seen}, \"detc_faults\": {ndetc}, \"detc_unreadable\": {unreadable}, \"detc_skipped\": {skipped}, \"junyong_idx_dups\": {jidx_dups}, \"detc_dup_dirs\": {detc_dup_dirs}, \"laws_duplicate_ids\": {}}}\n",
        ck.dup_ids.len()
    );
    // 산출물은 모두 성공한 뒤에야 제자리로 옮긴다 (실패하면 이전 산출물이 그대로 남는다).
    // 통계 임시 파일도 확정 전에 만들어, 통계 자리를 쓸 수 없으면 아무것도 옮기지 않는다.
    let mut sinks = vec![fo];
    if let Some(w) = ro {
        sinks.push(w);
    }
    if let Some(w) = oo {
        sinks.push(w);
    }
    if let Some(p) = &a.stats_out {
        let mut s = Sink::create(p, "--stats-out")?;
        s.bytes(stats.as_bytes(), "--stats-out")?;
        sinks.push(s);
    }
    commit_all(sinks)?;
    Ok(())
}

fn main() {
    let code = match run() {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("klaw-check: {e}");
            2
        }
    };
    temp_cleanup();
    std::process::exit(code);
}

//! 법령 스냅샷 목록 생성·검증 (`scripts/snapshot_manifest.py` Rust 포팅, #155, #366).
//!
//! - `klaw-tools snapshot-manifest build <스냅샷> --date YYYY-MM-DD --out <요약.json> [--files <목록.jsonl.gz>] [--jobs N]`
//! - `klaw-tools snapshot-manifest verify <스냅샷> <요약.json> [--files <목록.jsonl.gz>] [--jobs N]`
//!
//! 무결성 경계(#737):
//! - `--date` 는 실제 달력 날짜(YYYY-MM-DD)만 받는다. 스냅샷 경로에 날짜가 있으면 그 날짜와 같은 값만 받는다.
//! - `verify` 는 루트 `date`·`source`·`schema` 와 대상별 `bodies`·`bytes`·`catalog`·`catalog_sha256`·`sha256` 을
//!   모두 대조하고, 모르는 필드가 있으면 차이로 알린다. `source` 는 빌드가 쓰는 값과 같아야 한다.
//! - `catalog.jsonl` 을 읽을 수 없거나 줄이 JSON 이 아니면 0건으로 삼키지 않고 실패한다.
//! - 집계 해시는 이름 길이를 앞에 적어 파일 이름 속 탭·개행이 행 경계를 흔들지 않게 한다.
//! - 스캔은 대문자 `.XML`, `body`/`list` 하위 중첩 파일, 비UTF-8 이름을 포함한다. 이름이 겹치면(같은 stem)
//!   조용히 덮지 않고 실패한다. 대상이 아닌 최상위 파일·`.`·`_` 로 시작하는 폴더는 건너뛴다고 알린다.
//! - `--files` 목록은 `sha256` 형식을 검사하고, 압축 스트림 뒤 잉여 데이터·두 번째 멤버를 거부한다.
//! - 옵션 값 누락·중복, 스냅샷 본문 아래 출력 경로, 거대한 `--jobs` 는 exit 2 로 거부한다.

use chrono::NaiveDate;
use flate2::write::GzEncoder;
use flate2::{Compression, GzBuilder};
use rayon::prelude::*;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};

const SCHEMA: u64 = 1;
const SOURCE: &str = "law.go.kr Open API (klaw-fetch)";
const MAX_JOBS: usize = 256;
/// `--files` 목록 압축 해제·줄·항목 상한 (#910).
const MAX_FILES_UNCOMPRESSED: u64 = 256 * 1024 * 1024;
const MAX_FILES_LINE: usize = 1024 * 1024;
const MAX_FILES_ITEMS: usize = 2_000_000;
const ROOT_FIELDS: &[&str] = &[
    "bodies", "bytes", "date", "schema", "sha256", "source", "targets",
];
const TARGET_FIELDS: &[&str] = &["bodies", "bytes", "catalog", "catalog_sha256", "sha256"];

fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0xf) as usize] as char);
    }
    out
}

fn is_hex_sha256(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn is_iso_date(s: &str) -> bool {
    if s.len() != 10 {
        return false;
    }
    match NaiveDate::parse_from_str(s, "%Y-%m-%d") {
        Ok(d) => d.format("%Y-%m-%d").to_string() == s,
        Err(_) => false,
    }
}

/// 경로 조각이나 파일 이름에서 `YYYY-MM-DD` 꼴 날짜를 찾는다.
fn date_of_path(p: &Path) -> Option<String> {
    for c in p.components().rev() {
        let s = c.as_os_str().to_string_lossy();
        let s = s.trim_end_matches(".json");
        if is_iso_date(s) {
            return Some(s.to_string());
        }
    }
    None
}

/// 파일 이름 한 조각을 키로 쓸 수 있게 인코딩한다(비UTF-8 이름 보존, 서로 다른 이름이 겹치지 않음).
fn encode_name(name: &OsStr) -> String {
    if let Some(s) = name.to_str() {
        return s.replace('%', "%25");
    }
    let mut out = String::new();
    for &b in name.as_encoded_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub fn sha256_and_size(path: &Path) -> std::io::Result<(String, u64)> {
    let mut f = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    let mut size: u64 = 0;
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        size += n as u64;
    }
    Ok((hex_lower(&hasher.finalize()), size))
}

/// `catalog.jsonl` 의 줄 수와 해시. 없으면 (0, "") 이지만, 읽을 수 없거나 줄이 JSON 이 아니면 실패한다.
fn catalog_stats(path: &Path) -> Result<(u64, String), String> {
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok((0, String::new())),
        Err(e) => return Err(format!("catalog 를 볼 수 없음 {}: {e}", path.display())),
        // 디렉터리·심볼릭 링크·FIFO 등 정규 파일이 아니면 열지 않고 거부한다 (#870).
        Ok(m) if !m.file_type().is_file() => {
            return Err(format!("catalog 가 정규 파일이 아님: {}", path.display()));
        }
        Ok(_) => {}
    }
    let f =
        File::open(path).map_err(|e| format!("catalog 를 열 수 없음 {}: {e}", path.display()))?;
    let mut reader = BufReader::new(f);
    let mut hasher = Sha256::new();
    let mut count = 0u64;
    let mut lineno = 0u64;
    let mut buf = Vec::new();
    loop {
        buf.clear();
        let n = reader
            .read_until(b'\n', &mut buf)
            .map_err(|e| format!("catalog 읽기 실패 {}: {e}", path.display()))?;
        if n == 0 {
            break;
        }
        lineno += 1;
        hasher.update(&buf);
        let text = std::str::from_utf8(&buf)
            .map_err(|_| format!("catalog {}행이 UTF-8 이 아님: {}", lineno, path.display()))?;
        if text.trim().is_empty() {
            continue;
        }
        let v = serde_json::from_str::<Value>(text.trim()).map_err(|e| {
            format!(
                "catalog {}행이 JSON 이 아님({}): {e}",
                lineno,
                path.display()
            )
        })?;
        if !v.is_object() {
            return Err(format!(
                "catalog {}행이 JSON 객체가 아님 ({})",
                lineno,
                path.display()
            ));
        }
        count += 1;
    }
    Ok((count, hex_lower(&hasher.finalize())))
}

type Row = (String, u64, String);

fn join_serial(prefix: &str, rel: &str, stem: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    if !prefix.is_empty() {
        parts.push(prefix);
    }
    if !rel.is_empty() {
        parts.push(rel);
    }
    parts.push(stem);
    parts.join("/")
}

fn collect_xml(
    dir: &Path,
    rel: &str,
    prefix: &str,
    files: &mut Vec<(String, PathBuf)>,
    warnings: &mut Vec<String>,
) -> std::io::Result<()> {
    let rd = match fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(e) => {
            warnings.push(format!("읽을 수 없는 디렉터리: {} ({e})", dir.display()));
            return Ok(());
        }
    };
    let mut entries: Vec<PathBuf> = Vec::new();
    for entry in rd {
        match entry {
            Ok(e) => entries.push(e.path()),
            Err(e) => warnings.push(format!("항목을 읽지 못함 {}: {e}", dir.display())),
        }
    }
    entries.sort();
    for path in entries {
        let meta = match fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(e) => {
                warnings.push(format!("메타데이터를 읽지 못함 {}: {e}", path.display()));
                continue;
            }
        };
        let ft = meta.file_type();
        if ft.is_symlink() {
            warnings.push(format!("심볼릭 링크는 해시하지 않음: {}", path.display()));
            continue;
        }
        if ft.is_dir() {
            let name = path.file_name().map(encode_name).unwrap_or_default();
            let child = if rel.is_empty() {
                name
            } else {
                format!("{rel}/{name}")
            };
            collect_xml(&path, &child, prefix, files, warnings)?;
            continue;
        }
        if !ft.is_file() {
            warnings.push(format!("xml 이 아닌 파일 종류: {}", path.display()));
            continue;
        }
        let is_xml = path
            .extension()
            .map(|e| e.to_string_lossy().eq_ignore_ascii_case("xml"))
            .unwrap_or(false);
        if !is_xml {
            // body/list 안의 비-XML 파일을 조용히 건너뛰어 SAME 으로 남기지 않는다 (#990 리뷰).
            warnings.push(format!(
                "xml 이 아닌 파일은 해시하지 않음: {}",
                path.display()
            ));
            continue;
        }
        let stem = match path.file_stem() {
            Some(s) => encode_name(s),
            None => {
                warnings.push(format!(
                    "파일 이름이 비어 해시하지 않음: {}",
                    path.display()
                ));
                continue;
            }
        };
        if stem.is_empty() {
            warnings.push(format!("빈 stem xml 은 해시하지 않음: {}", path.display()));
            continue;
        }
        files.push((join_serial(prefix, rel, &stem), path));
    }
    Ok(())
}

/// 대상 이름(인코딩된 키)으로 실제 디렉터리를 찾는다(비UTF-8 대상 이름도 다룰 수 있게).
fn target_dir(snap: &Path, tname: &str) -> Option<PathBuf> {
    let rd = fs::read_dir(snap).ok()?;
    for entry in rd.flatten() {
        let name = entry.file_name();
        if encode_name(&name) == tname && entry.path().is_dir() {
            return Some(entry.path());
        }
    }
    None
}

#[allow(dead_code)]
pub fn scan(snap: &Path, jobs: usize) -> std::io::Result<BTreeMap<String, Vec<Row>>> {
    Ok(scan_with_warnings(snap, jobs)?.0)
}

/// 스캔 결과와, 성공으로 삼키면 안 되는 경고(읽을 수 없는 디렉터리·건너뛴 링크·빈 대상 등)를 함께 돌려준다 (#870).
pub fn scan_with_warnings(
    snap: &Path,
    jobs: usize,
) -> std::io::Result<(BTreeMap<String, Vec<Row>>, Vec<String>)> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();
    for entry in fs::read_dir(snap)? {
        let entry = entry?;
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        let ft = entry.file_type()?;
        if ft.is_dir() {
            // 숨김·밑줄 폴더와 최상위 정규 파일은 의도된 제외라 치명 경고로 삼지 않는다 (#990 리뷰).
            if name.starts_with('.') || name.starts_with('_') {
                continue;
            }
            dirs.push(path);
        } else if ft.is_file() {
            continue;
        } else {
            warnings.push(format!(
                "최상위 항목이 파일·디렉터리가 아니어서 건너뜀: {name}"
            ));
        }
    }
    dirs.sort();

    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(jobs.max(1).min(MAX_JOBS))
        .build()
        .map_err(std::io::Error::other)?;

    let mut out = BTreeMap::new();
    for tdir in dirs {
        let tname = tdir.file_name().map(encode_name).unwrap_or_default();
        let mut files: Vec<(String, PathBuf)> = Vec::new();
        let mut twarnings: Vec<String> = Vec::new();
        // 본문(body/**/*.xml)과 목록 전용 타깃(list/**/*.xml)을 함께 해시·집계한다 (#662, #737).
        for (sub, prefix) in [("body", ""), ("list", "list")] {
            let d = tdir.join(sub);
            match fs::symlink_metadata(&d) {
                Ok(m) if m.file_type().is_symlink() => {
                    // body·list 자체가 심볼릭 링크면 링크 밖 파일을 해시하지 않는다 (#870).
                    twarnings.push(format!("{tname}/{sub} 가 심볼릭 링크라 해시하지 않음"));
                }
                Ok(m) if m.is_dir() => {
                    collect_xml(&d, "", prefix, &mut files, &mut twarnings)?;
                }
                Ok(_) => twarnings.push(format!("{tname}/{sub} 가 디렉터리가 아님")),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => twarnings.push(format!("{tname}/{sub} 를 볼 수 없음: {e}")),
            }
        }
        for w in &twarnings {
            warnings.push(w.clone());
        }
        if files.is_empty() {
            warnings.push(format!("{tname}: 해시할 본문·목록 xml 이 없음"));
        }
        files.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        for w in files.windows(2) {
            if w[0].0 == w[1].0 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!("대상 {tname}: serial 이 겹침 ({})", w[0].0),
                ));
            }
        }
        let results: Result<Vec<Row>, std::io::Error> = pool.install(|| {
            files
                .par_iter()
                .map(|(serial, p)| {
                    let (h, sz) = sha256_and_size(p)?;
                    Ok((serial.clone(), sz, h))
                })
                .collect()
        });
        out.insert(tname, results?);
    }
    Ok((out, warnings))
}

fn aggregate(rows: &[Row]) -> String {
    let mut h = Sha256::new();
    for (serial, size, sha) in rows {
        // 이름 길이를 앞에 적는다. 이름에 탭·개행이 있어도 행 경계가 흔들리지 않는다.
        h.update(serial.len().to_string().as_bytes());
        h.update(b":");
        h.update(serial.as_bytes());
        h.update(b"\n");
        h.update(size.to_string().as_bytes());
        h.update(b"\n");
        h.update(sha.as_bytes());
        h.update(b"\n");
    }
    hex_lower(&h.finalize())
}

pub fn summarize(
    snap: &Path,
    date: &str,
    rows: &BTreeMap<String, Vec<Row>>,
) -> Result<Value, String> {
    let mut targets = Map::new();
    let mut total_bodies = 0u64;
    let mut total_bytes = 0u64;
    let mut overall = Sha256::new();

    for (t, rs) in rows {
        let bodies = rs.len() as u64;
        let bytes: u64 = rs.iter().map(|r| r.1).sum();
        let sha = aggregate(rs);
        let dir = target_dir(snap, t).unwrap_or_else(|| snap.join(t));
        let (catalog, catalog_sha) = catalog_stats(&dir.join("catalog.jsonl"))?;
        total_bodies += bodies;
        total_bytes += bytes;
        overall.update(format!("{t}\t{bodies}\t{sha}\t{catalog_sha}\n").as_bytes());
        let mut tobj = Map::new();
        tobj.insert("bodies".into(), json!(bodies));
        tobj.insert("bytes".into(), json!(bytes));
        tobj.insert("catalog".into(), json!(catalog));
        tobj.insert("catalog_sha256".into(), json!(catalog_sha));
        tobj.insert("sha256".into(), json!(sha));
        targets.insert(t.clone(), Value::Object(tobj));
    }

    let mut root = Map::new();
    root.insert("bodies".into(), json!(total_bodies));
    root.insert("bytes".into(), json!(total_bytes));
    root.insert("date".into(), json!(date));
    root.insert("schema".into(), json!(SCHEMA));
    root.insert("sha256".into(), json!(hex_lower(&overall.finalize())));
    root.insert("source".into(), json!(SOURCE));
    root.insert("targets".into(), Value::Object(targets));
    Ok(Value::Object(root))
}

fn write_bytes_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let name = path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "out".into());
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let mut tmp = path.to_path_buf();
    tmp.set_file_name(format!(".{name}.tmp{}.{seq}", std::process::id()));
    {
        use std::io::Write;
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
    }
    fs::rename(&tmp, path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        e
    })
}

fn files_gz_bytes(rows: &BTreeMap<String, Vec<Row>>) -> std::io::Result<Vec<u8>> {
    // mtime=0 으로 gzip 헤더를 고정해 같은 입력이면 같은 바이트가 나오게 한다.
    let mut gz: GzEncoder<Vec<u8>> = GzBuilder::new()
        .mtime(0)
        .write(Vec::new(), Compression::default());
    for (t, rs) in rows {
        for (serial, size, sha) in rs {
            let mut obj = Map::new();
            obj.insert("bytes".into(), json!(size));
            obj.insert("serial".into(), json!(serial));
            obj.insert("sha256".into(), json!(sha));
            obj.insert("target".into(), json!(t));
            let line = serde_json::to_string(&Value::Object(obj)).map_err(std::io::Error::other)?;
            gz.write_all(line.as_bytes())?;
            gz.write_all(b"\n")?;
        }
    }
    gz.finish()
}

pub fn write_files(path: &Path, rows: &BTreeMap<String, Vec<Row>>) -> std::io::Result<()> {
    let raw = files_gz_bytes(rows)?;
    write_bytes_atomic(path, &raw)
}

/// 두 출력 경로가 같은 파일을 가리키는지 본다. 심볼릭 링크·상대 경로·하드링크도 포함한다 (#915).
fn same_output_path(a: &Path, b: &Path) -> bool {
    let norm = |p: &Path| -> PathBuf {
        let abs = if p.is_absolute() {
            p.to_path_buf()
        } else {
            std::env::current_dir()
                .map(|c| c.join(p))
                .unwrap_or_else(|_| p.to_path_buf())
        };
        if let Ok(c) = fs::canonicalize(&abs) {
            return c;
        }
        if let (Some(parent), Some(name)) = (abs.parent(), abs.file_name()) {
            if let Ok(cp) = fs::canonicalize(parent) {
                return cp.join(name);
            }
        }
        abs
    };
    if norm(a) == norm(b) {
        return true;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if let (Ok(ma), Ok(mb)) = (fs::metadata(a), fs::metadata(b)) {
            if ma.dev() == mb.dev() && ma.ino() == mb.ino() {
                return true;
            }
        }
    }
    false
}

/// 최종 경로 옆의 임시 파일에 먼저 쓴다. 최종 경로는 아직 건드리지 않는다 (#915).
fn write_staged(path: &Path, bytes: &[u8], tag: &str) -> std::io::Result<PathBuf> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let name = path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "out".into());
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = path.with_file_name(format!(".{name}.{tag}{}.{seq}", std::process::id()));
    {
        use std::io::Write;
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
    }
    Ok(tmp)
}

pub fn read_files(path: &Path) -> std::io::Result<BTreeMap<(String, String), (u64, String)>> {
    read_files_limited(
        path,
        MAX_FILES_UNCOMPRESSED,
        MAX_FILES_LINE,
        MAX_FILES_ITEMS,
    )
}

fn read_line_limited<R: BufRead>(
    r: &mut R,
    buf: &mut Vec<u8>,
    max_line: usize,
    total: &mut u64,
    max_total: u64,
) -> std::io::Result<usize> {
    let mut n = 0usize;
    loop {
        let avail = r.fill_buf()?;
        if avail.is_empty() {
            return Ok(n);
        }
        let pos = avail.iter().position(|&b| b == b'\n');
        let take_len = pos.map(|i| i + 1).unwrap_or(avail.len());
        if buf.len() + take_len > max_line {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("files 목록 한 줄이 상한({max_line}바이트)을 넘습니다"),
            ));
        }
        if *total + take_len as u64 > max_total {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("files 목록 압축 해제 크기가 상한({max_total}바이트)을 넘습니다"),
            ));
        }
        buf.extend_from_slice(&avail[..take_len]);
        r.consume(take_len);
        *total += take_len as u64;
        n += take_len;
        if pos.is_some() {
            return Ok(n);
        }
    }
}

fn read_files_limited(
    path: &Path,
    max_total: u64,
    max_line: usize,
    max_items: usize,
) -> std::io::Result<BTreeMap<(String, String), (u64, String)>> {
    let file = File::open(path)?;
    let mut br = BufReader::new(file);
    let mut out = BTreeMap::new();
    {
        let mut dec = flate2::bufread::GzDecoder::new(&mut br);
        let mut reader = BufReader::new(&mut dec);
        let mut line: Vec<u8> = Vec::new();
        let mut total: u64 = 0;
        let mut lineno = 0usize;
        loop {
            line.clear();
            let n = read_line_limited(&mut reader, &mut line, max_line, &mut total, max_total)?;
            if n == 0 {
                break;
            }
            lineno += 1;
            if line.last() == Some(&b'\n') {
                line.pop();
                if line.last() == Some(&b'\r') {
                    line.pop();
                }
            }
            let ln = std::str::from_utf8(&line).map_err(|e| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!("files 목록 {lineno}행: UTF-8 오류: {e}"),
                )
            })?;
            if ln.trim().is_empty() {
                continue;
            }
            if out.len() >= max_items {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!("files 목록 항목 수가 상한({max_items})을 넘습니다"),
                ));
            }
            let v: Value = serde_json::from_str(ln).map_err(std::io::Error::other)?;
            let Some(obj) = v.as_object() else {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!("files 목록 {lineno}행: JSON 객체가 아님"),
                ));
            };
            for k in obj.keys() {
                if !["target", "serial", "bytes", "sha256"].contains(&k.as_str()) {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        format!("files 목록 {lineno}행: 모르는 키 '{k}'"),
                    ));
                }
            }
            let Some(target) = v
                .get("target")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            else {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!("files 목록 {lineno}행: 필수 키 'target' 누락"),
                ));
            };
            let Some(serial) = v
                .get("serial")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            else {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!("files 목록 {lineno}행: 필수 키 'serial' 누락"),
                ));
            };
            let Some(bytes) = v.get("bytes").and_then(Value::as_u64) else {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!("files 목록 {lineno}행: 필수 키 'bytes' 누락"),
                ));
            };
            let Some(sha) = v
                .get("sha256")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            else {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!("files 목록 {lineno}행: 필수 키 'sha256' 누락"),
                ));
            };
            if !is_hex_sha256(sha) {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!("files 목록 {lineno}행: sha256 형식이 아님: {sha}"),
                ));
            }
            let key = (target.to_string(), serial.to_string());
            if out.contains_key(&key) {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!("files 목록 {lineno}행: 중복 항목 {}/{}", key.0, key.1),
                ));
            }
            out.insert(key, (bytes, sha.to_string()));
        }
    }
    // 압축 스트림 뒤에 남은 바이트(두 번째 멤버·잉여 데이터)는 조용히 버리지 않는다.
    // #910: 잉여 데이터 전체를 메모리에 모으지 않고 한 바이트만 확인한다.
    let mut one = [0u8; 1];
    if br.read(&mut one)? > 0 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "files 목록 압축 스트림 뒤에 잉여 데이터가 있습니다".to_string(),
        ));
    }
    Ok(out)
}

pub fn verify(
    snap: &Path,
    summary: &Value,
    rows: &BTreeMap<String, Vec<Row>>,
    files: Option<&BTreeMap<(String, String), (u64, String)>>,
    limit: usize,
) -> Vec<String> {
    let mut diffs = Vec::new();
    let Some(root) = summary.as_object() else {
        diffs.push("요약 JSON 최상위가 객체가 아님".into());
        return diffs;
    };
    for k in root.keys() {
        if !ROOT_FIELDS.contains(&k.as_str()) {
            diffs.push(format!("요약에 모르는 루트 필드: {k}"));
        }
    }
    match summary.get("schema").and_then(Value::as_u64) {
        Some(sc) if sc == SCHEMA => {}
        other => diffs.push(format!(
            "루트 schema 불일치 (기대 {SCHEMA}, 실제 {other:?})"
        )),
    }
    let date = summary.get("date").and_then(Value::as_str).unwrap_or("");
    if !is_iso_date(date) {
        diffs.push(format!(
            "루트 date 가 날짜 형식(YYYY-MM-DD)이 아님: {date:?}"
        ));
    } else if let Some(expected) = date_of_path(snap) {
        if expected != date {
            diffs.push(format!(
                "루트 date 불일치 (스냅샷 경로 날짜 {expected}, 요약 {date})"
            ));
        }
    }
    match summary.get("source").and_then(Value::as_str) {
        Some(s) if s == SOURCE => {}
        other => diffs.push(format!(
            "루트 source 불일치 (기대 {SOURCE:?}, 실제 {other:?})"
        )),
    }
    let mine = match summarize(snap, date, rows) {
        Ok(v) => v,
        Err(e) => {
            diffs.push(format!("스냅샷 요약 계산 실패: {e}"));
            return diffs;
        }
    };
    match summary.get("bodies").and_then(Value::as_u64) {
        Some(b) if Some(b) == mine["bodies"].as_u64() => {}
        other => diffs.push(format!(
            "루트 bodies 불일치 (요약 {:?}, 실제 {})",
            other,
            mine["bodies"].as_u64().unwrap_or(0)
        )),
    }
    match summary.get("bytes").and_then(Value::as_u64) {
        Some(b) if Some(b) == mine["bytes"].as_u64() => {}
        other => diffs.push(format!(
            "루트 bytes 불일치 (요약 {:?}, 실제 {})",
            other,
            mine["bytes"].as_u64().unwrap_or(0)
        )),
    }
    match summary.get("sha256").and_then(Value::as_str) {
        Some(s) if Some(s) == mine["sha256"].as_str() => {}
        other => diffs.push(format!(
            "루트 sha256 불일치 (요약 {:?}, 실제 {:?})",
            other,
            mine["sha256"].as_str().unwrap_or("")
        )),
    }

    let want = summary.get("targets").and_then(Value::as_object);
    let got = mine.get("targets").and_then(Value::as_object);
    if want.is_none() {
        diffs.push("요약에 targets 객체가 없음".into());
    }

    let mut all_keys = BTreeSet::new();
    if let Some(w) = want {
        for k in w.keys() {
            all_keys.insert(k.clone());
        }
    }
    if let Some(g) = got {
        for k in g.keys() {
            all_keys.insert(k.clone());
        }
    }
    for t in all_keys {
        let a = want.and_then(|m| m.get(&t));
        let b = got.and_then(|m| m.get(&t));
        match (a, b) {
            (None, Some(bv)) => {
                diffs.push(format!(
                    "{t}: 릴리스 목록에 없는 유형 ({}건)",
                    bv["bodies"].as_u64().unwrap_or(0)
                ));
            }
            (Some(av), None) => {
                diffs.push(format!(
                    "{t}: 받은 스냅샷에 없음 (릴리스 {}건)",
                    av["bodies"].as_u64().unwrap_or(0)
                ));
            }
            (Some(av), Some(bv)) => {
                let Some(av_obj) = av.as_object() else {
                    diffs.push(format!("{t}: 요약 항목이 객체가 아님"));
                    continue;
                };
                for k in av_obj.keys() {
                    if !TARGET_FIELDS.contains(&k.as_str()) {
                        diffs.push(format!("{t}: 요약에 모르는 필드: {k}"));
                    }
                }
                for field in ["bodies", "bytes", "catalog"] {
                    match (
                        av.get(field).and_then(Value::as_u64),
                        bv.get(field).and_then(Value::as_u64),
                    ) {
                        (Some(x), Some(y)) => {
                            if x != y {
                                diffs.push(format!("{t}: {field} 다름 (요약 {x}, 실제 {y})"));
                            }
                        }
                        (None, _) => diffs.push(format!("{t}: 요약에 {field} 필드가 없음")),
                        (_, None) => diffs.push(format!("{t}: 스냅샷 {field} 계산 실패")),
                    }
                }
                match (
                    av.get("catalog_sha256").and_then(Value::as_str),
                    bv.get("catalog_sha256").and_then(Value::as_str),
                ) {
                    (Some(x), Some(y)) => {
                        if x != y {
                            diffs.push(format!("{t}: catalog_sha256 다름"));
                        }
                    }
                    (None, _) => diffs.push(format!("{t}: 요약에 catalog_sha256 필드가 없음")),
                    (_, None) => diffs.push(format!("{t}: 스냅샷 catalog_sha256 계산 실패")),
                }
                if av["sha256"] != bv["sha256"] {
                    diffs.push(format!(
                        "{t}: sha256 다름 (릴리스 {}건 {}B, 받은 것 {}건 {}B)",
                        av["bodies"].as_u64().unwrap_or(0),
                        av["bytes"].as_u64().unwrap_or(0),
                        bv["bodies"].as_u64().unwrap_or(0),
                        bv["bytes"].as_u64().unwrap_or(0)
                    ));
                }
            }
            (None, None) => {}
        }
    }
    if let Some(expected) = files {
        let mut local: BTreeMap<(String, String), (u64, String)> = BTreeMap::new();
        for (t, rs) in rows {
            for (s, n, h) in rs {
                local.insert((t.clone(), s.clone()), (*n, h.clone()));
            }
        }
        let missing: Vec<&(String, String)> = expected
            .keys()
            .filter(|k| !local.contains_key(*k))
            .collect();
        let extra: Vec<&(String, String)> = local
            .keys()
            .filter(|k| !expected.contains_key(*k))
            .collect();
        let changed: Vec<&(String, String)> = expected
            .keys()
            .filter(|k| local.get(*k).map(|v| v != &expected[*k]).unwrap_or(false))
            .collect();
        for (name, ks) in [
            ("없음", missing),
            ("더 있음", extra),
            ("내용 다름", changed),
        ] {
            if !ks.is_empty() {
                let preview: Vec<String> = ks
                    .iter()
                    .take(limit)
                    .map(|(t, s)| format!("{t}/{s}"))
                    .collect();
                let suffix = if ks.len() > limit { " …" } else { "" };
                diffs.push(format!(
                    "파일 {name} {}건: {}{suffix}",
                    ks.len(),
                    preview.join(", ")
                ));
            }
        }
    }
    diffs
}

fn usage() {
    eprintln!(
        "usage:\n\
         \x20 klaw-tools snapshot-manifest build <snapshot> --date YYYY-MM-DD --out <out.json> [--files <files.jsonl.gz>] [--jobs N]\n\
         \x20 klaw-tools snapshot-manifest verify <snapshot> <summary.json> [--files <files.jsonl.gz>] [--jobs N]"
    );
}

/// 옵션 값 하나를 꺼낸다. 다음 인자가 없거나 다른 옵션이면 값으로 삼키지 않고 거부한다.
fn option_value(args: &[String], i: &mut usize, flag: &str) -> Result<String, String> {
    match args.get(*i + 1) {
        None => Err(format!("{flag} 값이 필요합니다")),
        Some(v) if v.starts_with("--") => {
            Err(format!("{flag} 값이 필요한데 다음 인자가 옵션입니다: {v}"))
        }
        Some(v) => {
            *i += 2;
            Ok(v.clone())
        }
    }
}

fn parse_jobs(v: &str) -> Result<usize, String> {
    match v.parse::<usize>() {
        Ok(n) if (1..=MAX_JOBS).contains(&n) => Ok(n),
        Ok(n) => Err(format!("--jobs 값이 범위를 벗어남 (1..={MAX_JOBS}): {n}")),
        Err(_) => Err(format!("잘못된 --jobs 값 (1 이상의 정수 필요): {v}")),
    }
}

/// `..` 와 심볼릭 링크를 풀어 경로를 맞춘다. 없는 꼬리는 그대로 붙인다.
fn resolve_lenient(p: &Path) -> PathBuf {
    let abs = |p: &Path| -> PathBuf {
        if p.is_absolute() {
            p.to_path_buf()
        } else {
            std::env::current_dir()
                .map(|c| c.join(p))
                .unwrap_or_else(|_| p.to_path_buf())
        }
    };
    let full = abs(p);
    let mut cur = full.as_path();
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    loop {
        if let Ok(c) = fs::canonicalize(cur) {
            let mut out = c;
            for t in tail.iter().rev() {
                out.push(t);
            }
            return out;
        }
        match (cur.file_name(), cur.parent()) {
            (Some(n), Some(par)) => {
                tail.push(n.to_os_string());
                cur = par;
            }
            _ => return full,
        }
    }
}

/// 출력 파일이 스냅샷의 `body`·`list` 아래거나 대상 `catalog.jsonl` 이면 스냅샷을 훼손한다 (#870).
fn output_conflict(snap: &Path, out: &Path) -> Option<(String, PathBuf)> {
    let snap_r = resolve_lenient(snap);
    let out_r = resolve_lenient(out);
    let rel = out_r.strip_prefix(&snap_r).ok()?.to_path_buf();
    let mut it = rel.components();
    let target = it.next()?;
    let sub = it.next()?;
    let s = sub.as_os_str();
    if (s == "body" || s == "list") && it.next().is_some() {
        return Some(("스냅샷 body/list 아래에 있습니다".into(), rel));
    }
    if s == "catalog.jsonl" && it.next().is_none() {
        let _ = target;
        return Some(("스냅샷 대상의 catalog.jsonl 입니다".into(), rel));
    }
    None
}

pub fn run(args: &[String]) -> i32 {
    let Some(sub) = args.first().map(String::as_str) else {
        usage();
        return 2;
    };
    let rest = &args[1..];
    match sub {
        "build" => run_build(rest),
        "verify" => run_verify(rest),
        "-h" | "--help" => {
            usage();
            0
        }
        other => {
            eprintln!("알 수 없는 하위 명령: {other}");
            usage();
            2
        }
    }
}

fn run_build(args: &[String]) -> i32 {
    let mut snap: Option<PathBuf> = None;
    let mut date: Option<String> = None;
    let mut out: Option<PathBuf> = None;
    let mut files: Option<PathBuf> = None;
    let mut jobs: usize = 4;
    let mut seen: BTreeSet<&'static str> = BTreeSet::new();

    let mut i = 0;
    while i < args.len() {
        let flag = args[i].clone();
        match flag.as_str() {
            "--date" | "--out" | "--files" | "--jobs" => {
                let key: &'static str = match flag.as_str() {
                    "--date" => "date",
                    "--out" => "out",
                    "--files" => "files",
                    _ => "jobs",
                };
                if !seen.insert(key) {
                    eprintln!("{flag} 가 여러 번 지정되었습니다");
                    return 2;
                }
                let v = match option_value(args, &mut i, &flag) {
                    Ok(v) => v,
                    Err(e) => {
                        eprintln!("{e}");
                        return 2;
                    }
                };
                match flag.as_str() {
                    "--date" => date = Some(v),
                    "--out" => out = Some(PathBuf::from(v)),
                    "--files" => files = Some(PathBuf::from(v)),
                    _ => match parse_jobs(&v) {
                        Ok(n) => jobs = n,
                        Err(e) => {
                            eprintln!("{e}");
                            return 2;
                        }
                    },
                }
            }
            s if s.starts_with('-') => {
                eprintln!("알 수 없는 인자: {s}");
                return 2;
            }
            s => {
                if snap.is_some() {
                    eprintln!("스냅샷 경로가 여러 번 지정되었습니다: {s}");
                    return 2;
                }
                snap = Some(PathBuf::from(s));
                i += 1;
            }
        }
    }

    let (Some(snap), Some(date), Some(out)) = (snap, date, out) else {
        usage();
        return 2;
    };
    if !is_iso_date(&date) {
        eprintln!("--date 는 실제 달력 날짜(YYYY-MM-DD)여야 합니다: {date:?}");
        return 2;
    }
    if let Some(expected) = date_of_path(&snap) {
        if expected != date {
            eprintln!("--date 가 스냅샷 경로의 날짜와 다릅니다 (경로 {expected}, 지정 {date})");
            return 2;
        }
    }
    if !snap.is_dir() {
        eprintln!("스냅샷 디렉터리가 없음: {}", snap.display());
        return 2;
    }
    if let Some((reason, rel)) = output_conflict(&snap, &out) {
        eprintln!("--out 이 {reason}({}): {}", rel.display(), out.display());
        return 2;
    }
    if let Some(fp) = &files {
        if let Some((reason, rel)) = output_conflict(&snap, fp) {
            eprintln!("--files 가 {reason}({}): {}", rel.display(), fp.display());
            return 2;
        }
        // --out 과 --files 가 같은 파일이면 요약을 쓴 뒤 같은 파일을 gzip 목록으로 덮어 요약이 사라진다 (#915).
        if same_output_path(&out, fp) {
            eprintln!(
                "--out 과 --files 가 같은 파일을 가리킵니다: {}",
                out.display()
            );
            return 2;
        }
    }
    let (rows, scan_warnings) = match scan_with_warnings(&snap, jobs) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("스냅샷 스캔 실패: {e}");
            return 1;
        }
    };
    if !scan_warnings.is_empty() {
        for w in &scan_warnings {
            eprintln!("스냅샷 스캔 경고: {w}");
        }
        eprintln!(
            "불완전한 스냅샷은 성공으로 기록하지 않습니다 (경고 {}건)",
            scan_warnings.len()
        );
        return 1;
    }
    if rows.is_empty() || rows.values().all(|v| v.is_empty()) {
        eprintln!("스냅샷에 해시할 대상이 없습니다: {}", snap.display());
        return 1;
    }
    let s = match summarize(&snap, &date, &rows) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("요약 계산 실패: {e}");
            return 1;
        }
    };
    let text = match serde_json::to_string_pretty(&s) {
        Ok(t) => format!("{t}\n"),
        Err(e) => {
            eprintln!("JSON 직렬화 실패: {e}");
            return 1;
        }
    };
    // 두 출력을 모두 임시 파일에 먼저 쓰고, 성공한 뒤에만 최종 경로로 옮긴다 (#915).
    // 파일 목록 쓰기가 실패하면 새 요약과 옛 목록이 섞이지 않게 기존 요약을 되돌린다.
    let tmp_out = match write_staged(&out, text.as_bytes(), "tmp") {
        Ok(p) => p,
        Err(e) => {
            eprintln!("출력 쓰기 실패: {e}");
            return 1;
        }
    };
    let tmp_files = match &files {
        Some(fp) => match files_gz_bytes(&rows).and_then(|b| write_staged(fp, &b, "tmp")) {
            Ok(p) => Some(p),
            Err(e) => {
                let _ = fs::remove_file(&tmp_out);
                eprintln!("파일 목록 쓰기 실패: {e}");
                return 1;
            }
        },
        None => None,
    };
    let backup_out = if files.is_some() && out.exists() {
        let b = out.with_file_name(format!(
            ".{}.bak{}",
            out.file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| "out".into()),
            std::process::id()
        ));
        let _ = fs::remove_file(&b);
        match fs::rename(&out, &b) {
            Ok(()) => Some(b),
            Err(e) => {
                let _ = fs::remove_file(&tmp_out);
                if let Some(tf) = &tmp_files {
                    let _ = fs::remove_file(tf);
                }
                eprintln!("출력 교체 준비 실패: {e}");
                return 1;
            }
        }
    } else {
        None
    };
    if let Err(e) = fs::rename(&tmp_out, &out) {
        if let Some(b) = &backup_out {
            if let Err(re) = fs::rename(b, &out) {
                eprintln!(
                    "기존 요약 복원도 실패({} → {}: {re}) — 백업을 지우지 않고 남긴다",
                    b.display(),
                    out.display()
                );
            }
        }
        let _ = fs::remove_file(&tmp_out);
        if let Some(tf) = &tmp_files {
            let _ = fs::remove_file(tf);
        }
        eprintln!("출력 쓰기 실패: {e}");
        return 1;
    }
    if let (Some(fp), Some(tf)) = (&files, &tmp_files) {
        if let Err(e) = fs::rename(tf, fp) {
            // 방금 놓은 새 요약을 지우고 기존 요약을 되돌린다.
            if let Err(re) = fs::remove_file(&out) {
                eprintln!("새 요약 제거 실패({}: {re})", out.display());
            }
            if let Some(b) = &backup_out {
                if let Err(re) = fs::rename(b, &out) {
                    eprintln!(
                        "기존 요약 복원도 실패({} → {}: {re}) — 백업을 지우지 않고 남긴다",
                        b.display(),
                        out.display()
                    );
                }
            }
            let _ = fs::remove_file(tf);
            eprintln!("파일 목록 쓰기 실패: {e}");
            return 1;
        }
    }
    if let Some(b) = &backup_out {
        let _ = fs::remove_file(b);
    }
    let sha = s["sha256"].as_str().unwrap_or("");
    let prefix = &sha[..sha.len().min(16)];
    println!(
        "{}: 본문 {}건, {}B, sha256 {}…",
        out.display(),
        s["bodies"].as_u64().unwrap_or(0),
        s["bytes"].as_u64().unwrap_or(0),
        prefix
    );
    0
}

fn run_verify(args: &[String]) -> i32 {
    let mut pos: Vec<PathBuf> = Vec::new();
    let mut files: Option<PathBuf> = None;
    let mut jobs: usize = 4;
    let mut seen: BTreeSet<&'static str> = BTreeSet::new();

    let mut i = 0;
    while i < args.len() {
        let flag = args[i].clone();
        match flag.as_str() {
            "--files" | "--jobs" => {
                let key: &'static str = if flag == "--files" { "files" } else { "jobs" };
                if !seen.insert(key) {
                    eprintln!("{flag} 가 여러 번 지정되었습니다");
                    return 2;
                }
                let v = match option_value(args, &mut i, &flag) {
                    Ok(v) => v,
                    Err(e) => {
                        eprintln!("{e}");
                        return 2;
                    }
                };
                if flag == "--files" {
                    files = Some(PathBuf::from(v));
                } else {
                    match parse_jobs(&v) {
                        Ok(n) => jobs = n,
                        Err(e) => {
                            eprintln!("{e}");
                            return 2;
                        }
                    }
                }
            }
            s if s.starts_with('-') => {
                eprintln!("알 수 없는 인자: {s}");
                return 2;
            }
            s => {
                pos.push(PathBuf::from(s));
                i += 1;
            }
        }
    }

    if pos.len() != 2 {
        usage();
        return 2;
    }
    let snap = &pos[0];
    let summary_path = &pos[1];
    if !snap.is_dir() {
        eprintln!("스냅샷 디렉터리가 없음: {}", snap.display());
        return 2;
    }
    let (rows, scan_warnings) = match scan_with_warnings(snap, jobs) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("스냅샷 스캔 실패: {e}");
            return 1;
        }
    };
    let summary_text = match fs::read_to_string(summary_path) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("요약 파일 읽기 실패: {e}");
            return 1;
        }
    };
    let summary: Value = match serde_json::from_str(&summary_text) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("요약 JSON 파싱 실패: {e}");
            return 1;
        }
    };
    let file_map = match &files {
        Some(fp) => match read_files(fp) {
            Ok(m) => Some(m),
            Err(e) => {
                eprintln!("파일 목록 읽기 실패: {e}");
                return 1;
            }
        },
        None => None,
    };
    let mut diffs: Vec<String> = scan_warnings
        .iter()
        .map(|w| format!("스냅샷 스캔 경고: {w}"))
        .collect();
    diffs.extend(verify(snap, &summary, &rows, file_map.as_ref(), 20));
    for d in &diffs {
        println!("DIFF {d}");
    }
    if diffs.is_empty() {
        println!("SNAPSHOT SAME");
        0
    } else {
        println!("SNAPSHOT DIFFERS ({})", diffs.len());
        1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_into(snap: &Path, out: &Path, date: &str) -> i32 {
        run(&[
            "build".into(),
            snap.to_string_lossy().into_owned(),
            "--date".into(),
            date.into(),
            "--out".into(),
            out.to_string_lossy().into_owned(),
        ])
    }

    fn read_summary(p: &Path) -> Value {
        serde_json::from_str(&fs::read_to_string(p).unwrap()).unwrap()
    }

    /// 이슈 737: `--date` 가 날짜 형식이 아니면 기록하지 않고 거부한다.
    #[test]
    fn build_rejects_invalid_date_formats() {
        let root = std::env::temp_dir().join(format!("klaw_snap_date_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let body = root.join("law/body");
        fs::create_dir_all(&body).unwrap();
        fs::write(body.join("000001.xml"), "<법령>가</법령>").unwrap();
        let out = root.join("out.json");
        for bad in ["2026-02-30", "abc", "2026-13-01", "2026-1-2", ""] {
            assert_ne!(build_into(&root, &out, bad), 0, "date={bad}");
            assert!(!out.exists(), "잘못된 날짜로 요약을 썼다: {bad}");
        }
        // 스냅샷 폴더 이름이 날짜면 다른 날짜를 기록하지 않는다.
        let snap = root.join("snap/2026-12-15");
        fs::create_dir_all(snap.join("law/body")).unwrap();
        fs::write(snap.join("law/body/000001.xml"), "<법령>가</법령>").unwrap();
        assert_ne!(build_into(&snap, &out, "2026-12-14"), 0);
        assert_eq!(build_into(&snap, &out, "2026-12-15"), 0);
        let _ = fs::remove_dir_all(&root);
    }

    /// 이슈 737: 대상별 bodies·bytes, 루트 date·source, 모르는 필드 변조를 통과시키지 않는다.
    #[test]
    fn verify_detects_per_target_root_and_unknown_field_tampering() {
        let root = std::env::temp_dir().join(format!("klaw_snap_tamper_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let snap = root.join("snap/2026-12-15");
        fs::create_dir_all(snap.join("law/body")).unwrap();
        fs::write(snap.join("law/body/000001.xml"), "<법령>가</법령>").unwrap();
        fs::write(snap.join("law/catalog.jsonl"), "{\"id\":\"1\"}\n").unwrap();
        let out = root.join("summary.json");
        assert_eq!(build_into(&snap, &out, "2026-12-15"), 0);
        let sum = read_summary(&out);
        let rows = scan(&snap, 1).unwrap();
        let d0 = verify(&snap, &sum, &rows, None, 20);
        assert!(d0.is_empty(), "{d0:?}");

        let mut t = sum.clone();
        t["targets"]["law"]["bodies"] = json!(99);
        assert!(
            verify(&snap, &t, &rows, None, 20)
                .iter()
                .any(|d| d.contains("bodies")),
            "{:?}",
            verify(&snap, &t, &rows, None, 20)
        );

        let mut t = sum.clone();
        t["targets"]["law"]["bytes"] = json!(999999);
        assert!(
            verify(&snap, &t, &rows, None, 20)
                .iter()
                .any(|d| d.contains("bytes")),
            "{:?}",
            verify(&snap, &t, &rows, None, 20)
        );

        let mut t = sum.clone();
        t["date"] = json!("2026-12-16");
        assert!(
            verify(&snap, &t, &rows, None, 20)
                .iter()
                .any(|d| d.contains("date")),
            "{:?}",
            verify(&snap, &t, &rows, None, 20)
        );

        let mut t = sum.clone();
        t["source"] = json!("manual edit");
        assert!(
            verify(&snap, &t, &rows, None, 20)
                .iter()
                .any(|d| d.contains("source")),
            "{:?}",
            verify(&snap, &t, &rows, None, 20)
        );

        let mut t = sum.clone();
        t["extra"] = json!(1);
        assert!(!verify(&snap, &t, &rows, None, 20).is_empty());

        let mut t = sum.clone();
        t["targets"]["law"]["extra"] = json!(1);
        assert!(!verify(&snap, &t, &rows, None, 20).is_empty());

        let _ = fs::remove_dir_all(&root);
    }

    /// 이슈 737: 읽을 수 없는 catalog 를 0건으로 삼키지 않는다.
    #[test]
    fn build_and_verify_reject_unreadable_catalog() {
        let root = std::env::temp_dir().join(format!("klaw_snap_catalog_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let snap = root.join("snap/2026-12-15");
        fs::create_dir_all(snap.join("law/body")).unwrap();
        fs::write(snap.join("law/body/000001.xml"), "<법령>가</법령>").unwrap();
        // catalog.jsonl 자리에 디렉터리를 둔다(읽기 실패).
        fs::create_dir_all(snap.join("law/catalog.jsonl")).unwrap();
        let out = root.join("summary.json");
        assert_ne!(
            build_into(&snap, &out, "2026-12-15"),
            0,
            "읽을 수 없는 catalog 로 요약을 썼다"
        );
        assert!(!out.exists());
        let _ = fs::remove_dir_all(&root);
    }

    /// 이슈 737: 탭·개행이 든 파일 이름이 집계 해시에서 행 경계를 흔들지 않는다.
    #[test]
    fn aggregate_hash_separates_tab_and_newline_serials() {
        // 탭 구분이면 "a\tb" 한 행과 "a", "b" 두 행이 같은 입력이 된다.
        let one: Vec<Row> = vec![("a\tb".to_string(), 0, String::new())];
        let two: Vec<Row> = vec![
            ("a".to_string(), 0, String::new()),
            ("b".to_string(), 0, String::new()),
        ];
        assert_ne!(aggregate(&one), aggregate(&two));
        let _ = one;
        let _ = two;
    }

    /// 이슈 737: 대문자 확장자·중첩 본문·비UTF-8 이름을 조용히 빼지 않는다.
    #[test]
    fn scan_includes_uppercase_nested_and_non_utf8_names() {
        use std::ffi::OsStr;
        let root = std::env::temp_dir().join(format!("klaw_snap_scan_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let body = root.join("law/body");
        fs::create_dir_all(body.join("sub")).unwrap();
        fs::write(body.join("000001.XML"), "<법령>가</법령>").unwrap();
        fs::write(body.join("sub/000002.xml"), "<법령>나</법령>").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            fs::write(
                body.join(OsStr::from_bytes(b"bad\xff.xml")),
                "<법령>다</법령>",
            )
            .unwrap();
        }
        let rows = scan(&root, 1).unwrap();
        #[cfg(unix)]
        assert_eq!(rows["law"].len(), 3, "{:?}", rows["law"]);
        #[cfg(not(unix))]
        assert_eq!(rows["law"].len(), 2, "{:?}", rows["law"]);
        let serials: Vec<&String> = rows["law"].iter().map(|r| &r.0).collect();
        let uniq: std::collections::BTreeSet<&&String> = serials.iter().collect();
        assert_eq!(uniq.len(), serials.len(), "serial 이 겹쳤다: {serials:?}");
        assert!(
            serials.iter().any(|s| s.contains("sub/000002")),
            "{serials:?}"
        );
        let _ = fs::remove_dir_all(&root);
    }

    /// 이슈 737: 같은 stem(대소문자만 다른 확장자)은 조용히 덮지 않고 오류로 알린다.
    #[test]
    fn scan_rejects_duplicate_serials() {
        let root = std::env::temp_dir().join(format!("klaw_snap_dup_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let body = root.join("law/body");
        fs::create_dir_all(&body).unwrap();
        fs::write(body.join("000001.xml"), "<법령>가</법령>").unwrap();
        fs::write(body.join("000001.XML"), "<법령>나</법령>").unwrap();
        assert!(scan(&root, 1).is_err(), "중복 serial 을 통과시켰다");
        let _ = fs::remove_dir_all(&root);
    }

    /// #870: 대상이 하나도 없는 빈 스냅샷은 본문 0건 요약으로 성공 기록되지 않는다.
    #[test]
    fn empty_snapshot_build_fails_870() {
        let root = std::env::temp_dir().join(format!("klaw_snap_empty_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let snap = root.join("snap/2026-12-15");
        fs::create_dir_all(&snap).unwrap();
        let out = root.join("summary.json");
        assert_eq!(build_into(&snap, &out, "2026-12-15"), 1);
        assert!(!out.exists(), "빈 스냅샷을 성공 요약으로 쓰지 않는다");
        let _ = fs::remove_dir_all(&root);
    }

    /// 이슈 737: sha256 형식이 아니거나 압축 스트림 뒤에 잉여 데이터가 있으면 거부한다.
    #[test]
    fn read_files_rejects_bad_sha_and_trailing_data() {
        let root = std::env::temp_dir().join(format!("klaw_snap_files_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();

        let bad_sha = root.join("bad.jsonl.gz");
        {
            let raw = File::create(&bad_sha).unwrap();
            let mut gz = GzBuilder::new().mtime(0).write(raw, Compression::default());
            gz.write_all(b"{\"target\":\"law\",\"serial\":\"1\",\"bytes\":1,\"sha256\":\"zz\"}\n")
                .unwrap();
            gz.finish().unwrap();
        }
        assert!(
            read_files(&bad_sha).is_err(),
            "sha256 형식을 검사하지 않았다"
        );

        let good = root.join("good.jsonl.gz");
        {
            let raw = File::create(&good).unwrap();
            let mut gz = GzBuilder::new().mtime(0).write(raw, Compression::default());
            gz.write_all(
                format!(
                    "{{\"target\":\"law\",\"serial\":\"1\",\"bytes\":1,\"sha256\":\"{}\"}}\n",
                    "a".repeat(64)
                )
                .as_bytes(),
            )
            .unwrap();
            gz.finish().unwrap();
        }
        assert!(read_files(&good).is_ok());
        let trailing = root.join("trailing.jsonl.gz");
        let mut bytes = fs::read(&good).unwrap();
        bytes.extend_from_slice(b"junk");
        fs::write(&trailing, bytes).unwrap();
        assert!(
            read_files(&trailing).is_err(),
            "압축 스트림 뒤 잉여 데이터를 무시했다"
        );
        let _ = fs::remove_dir_all(&root);
    }

    /// 이슈 910: 압축 목록의 줄 길이·해제 크기·항목 수·잉여 데이터 상한.
    #[test]
    fn read_files_enforces_line_size_item_and_trailing_limits() {
        let root = std::env::temp_dir().join(format!("klaw_snap_910_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let write_gz = |name: &str, body: &str| {
            let p = root.join(name);
            let raw = File::create(&p).unwrap();
            let mut gz = GzBuilder::new().mtime(0).write(raw, Compression::default());
            gz.write_all(body.as_bytes()).unwrap();
            gz.finish().unwrap();
            p
        };
        let sha = "a".repeat(64);
        let good =
            format!("{{\"target\":\"law\",\"serial\":\"1\",\"bytes\":1,\"sha256\":\"{sha}\"}}\n");
        let good2 =
            format!("{{\"target\":\"law\",\"serial\":\"2\",\"bytes\":1,\"sha256\":\"{sha}\"}}\n");
        // 한 줄 상한: 유효한 JSON 이지만 상한(120바이트)보다 긴 줄
        let long_line = format!("{{\"target\":\"law\",\"serial\":\"1\",\"bytes\":1,\"sha256\":\"{sha}\",\"pad\":\"{}\"}}\n", "x".repeat(200));
        let p_long = write_gz("long.jsonl.gz", &long_line);
        let err = read_files_limited(&p_long, 100_000, 120, 100)
            .unwrap_err()
            .to_string();
        assert!(err.contains("한 줄"), "{err}");
        // 해제 크기 상한
        let p = write_gz("total.jsonl.gz", &format!("{good}{good2}"));
        let err = read_files_limited(&p, 20, 1024, 100)
            .unwrap_err()
            .to_string();
        assert!(err.contains("상한"), "{err}");
        // 항목 수 상한
        let err = read_files_limited(&p, 100_000, 1024, 1)
            .unwrap_err()
            .to_string();
        assert!(err.contains("항목 수"), "{err}");
        // 정상 레코드는 통과
        assert_eq!(read_files_limited(&p, 100_000, 1024, 2).unwrap().len(), 2);
        // 잉여 데이터는 한 바이트만 확인하고 거부
        let trailing = root.join("trail.jsonl.gz");
        let mut bytes = fs::read(&p).unwrap();
        bytes.extend_from_slice(&[0u8; 10024]);
        fs::write(&trailing, bytes).unwrap();
        assert!(read_files(&trailing).is_err());
        let _ = fs::remove_dir_all(&root);
    }

    /// 이슈 737: 옵션 값 누락·중복·거대한 jobs·스냅샷 본문 안 출력 경로를 거부한다.
    #[test]
    fn run_rejects_option_abuse() {
        let root = std::env::temp_dir().join(format!("klaw_snap_args_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let snap = root.join("snap/2026-12-15");
        fs::create_dir_all(snap.join("law/body")).unwrap();
        fs::write(snap.join("law/body/000001.xml"), "<법령>가</법령>").unwrap();
        let s = snap.to_string_lossy().into_owned();
        let out = root.join("out.json").to_string_lossy().into_owned();

        // 값 자리에 다른 옵션이 오면 그것을 값으로 삼키지 않는다.
        assert_eq!(
            run(&[
                "build".into(),
                s.clone(),
                "--date".into(),
                "--out".into(),
                out.clone()
            ]),
            2
        );
        // 중복 옵션은 마지막 값만 조용히 남기지 않는다.
        assert_eq!(
            run(&[
                "build".into(),
                s.clone(),
                "--date".into(),
                "2026-12-15".into(),
                "--date".into(),
                "2026-12-16".into(),
                "--out".into(),
                out.clone(),
            ]),
            2
        );
        // 거대한 --jobs
        assert_eq!(
            run(&[
                "build".into(),
                s.clone(),
                "--date".into(),
                "2026-12-15".into(),
                "--out".into(),
                out.clone(),
                "--jobs".into(),
                "100000".into(),
            ]),
            2
        );
        // 스냅샷 본문 아래에 출력하면 다음 스캔에서 본문으로 잡힌다.
        let inside = snap
            .join("law/body/summary.json")
            .to_string_lossy()
            .into_owned();
        assert_eq!(
            run(&[
                "build".into(),
                s.clone(),
                "--date".into(),
                "2026-12-15".into(),
                "--out".into(),
                inside,
            ]),
            2
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn build_and_verify_roundtrip() {
        let dir = std::env::temp_dir().join(format!("klaw_snap_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let body = dir.join("law").join("body");
        fs::create_dir_all(&body).unwrap();
        fs::write(body.join("000001.xml"), "<법령>테스트</법령>").unwrap();
        fs::write(dir.join("law").join("catalog.jsonl"), "{\"id\":1}\n\n").unwrap();

        let rows = scan(&dir, 2).unwrap();
        assert_eq!(rows["law"].len(), 1);
        let sum = summarize(&dir, "2026-12-14", &rows).unwrap();
        assert_eq!(sum["bodies"], 1);
        assert_eq!(sum["targets"]["law"]["catalog"], 1);

        let gz = dir.join("files.jsonl.gz");
        write_files(&gz, &rows).unwrap();
        let read_back = read_files(&gz).unwrap();
        assert_eq!(read_back.len(), 1);
        let d0 = verify(&dir, &sum, &rows, Some(&read_back), 20);
        assert!(d0.is_empty(), "{d0:?}");

        // 요약이 같아도 --files 목록 자체가 다르면 실패해야 한다.
        let wrong_files = BTreeMap::from([(
            ("law".to_string(), "999999".to_string()),
            (1, "0".repeat(64)),
        )]);
        let wrong_diffs = verify(&dir, &sum, &rows, Some(&wrong_files), 20);
        assert!(
            wrong_diffs.iter().any(|d| d.contains("파일 없음")),
            "{wrong_diffs:?}"
        );
        assert!(
            wrong_diffs.iter().any(|d| d.contains("파일 더 있음")),
            "{wrong_diffs:?}"
        );

        // catalog가 사라지면 본문 해시가 같아도 실패해야 한다.
        fs::remove_file(dir.join("law").join("catalog.jsonl")).unwrap();
        let catalog_diffs = verify(&dir, &sum, &rows, Some(&read_back), 20);
        assert!(
            catalog_diffs.iter().any(|d| d.contains("catalog 다름")),
            "{catalog_diffs:?}"
        );

        // 요약 JSON에 catalog 필드가 누락된 구형/손상 manifest 도 로컬 catalog 가 없을 때 침묵 통과하지 않아야 한다.
        let mut legacy_sum = sum.clone();
        legacy_sum["targets"]["law"]
            .as_object_mut()
            .unwrap()
            .remove("catalog");
        let legacy_diffs = verify(&dir, &legacy_sum, &rows, Some(&read_back), 20);
        assert!(
            legacy_diffs
                .iter()
                .any(|d| d.contains("요약에 catalog 필드가 없음")),
            "{legacy_diffs:?}"
        );
        fs::write(dir.join("law").join("catalog.jsonl"), "{\"id\":1}\n\n").unwrap();

        // 파일 수정 시 차이를 감지해야 한다.
        fs::write(body.join("000001.xml"), "<법령>변경됨</법령>").unwrap();
        let rows2 = scan(&dir, 2).unwrap();
        let diffs = verify(&dir, &sum, &rows2, Some(&read_back), 20);
        assert!(diffs.iter().any(|d| d.contains("내용 다름")), "{diffs:?}");
        assert!(
            diffs.iter().any(|d| d.contains("루트 sha256 불일치")),
            "{diffs:?}"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn detects_list_xml_catalog_content_root_tampering_dups_and_bad_jobs() {
        let dir = std::env::temp_dir().join(format!("klaw_snap_662_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let law_body = dir.join("law/body");
        let lic_list = dir.join("licbyl/list");
        fs::create_dir_all(&law_body).unwrap();
        fs::create_dir_all(&lic_list).unwrap();
        fs::write(law_body.join("000001.xml"), "<법령>원본</법령>").unwrap();
        fs::write(
            dir.join("law/catalog.jsonl"),
            "{\"id\":\"1\",\"name\":\"A\"}\n",
        )
        .unwrap();
        fs::write(lic_list.join("page_00001.xml"), "<목록>별표1</목록>").unwrap();

        let rows = scan(&dir, 2).unwrap();
        assert_eq!(rows["licbyl"].len(), 1);
        let sum = summarize(&dir, "2026-12-14", &rows).unwrap();
        let d0 = verify(&dir, &sum, &rows, None, 20);
        assert!(d0.is_empty(), "{d0:?}");

        // 1) list/*.xml 삭제 시 탐지
        fs::remove_file(lic_list.join("page_00001.xml")).unwrap();
        let rows_del = scan(&dir, 2).unwrap();
        let d_list = verify(&dir, &sum, &rows_del, None, 20);
        assert!(!d_list.is_empty(), "list/*.xml deletion must fail");
        fs::write(lic_list.join("page_00001.xml"), "<목록>별표1</목록>").unwrap();

        // 2) catalog.jsonl 동일 줄 수 내용 변조 시 탐지
        fs::write(
            dir.join("law/catalog.jsonl"),
            "{\"id\":\"9\",\"name\":\"Z\"}\n",
        )
        .unwrap();
        let rows_cat = scan(&dir, 2).unwrap();
        let d_cat = verify(&dir, &sum, &rows_cat, None, 20);
        assert!(
            d_cat.iter().any(|d| d.contains("catalog_sha256 다름")),
            "{d_cat:?}"
        );
        fs::write(
            dir.join("law/catalog.jsonl"),
            "{\"id\":\"1\",\"name\":\"A\"}\n",
        )
        .unwrap();

        // 3) 루트 필드 변조 및 빈 {} 요약 거부
        let mut tampered = sum.clone();
        tampered["sha256"] = json!("0000");
        tampered["bodies"] = json!(999999);
        tampered["schema"] = json!(999);
        let d_root = verify(&dir, &tampered, &rows, None, 20);
        assert!(
            d_root.iter().any(|d| d.contains("루트 schema 불일치")),
            "{d_root:?}"
        );
        assert!(
            d_root.iter().any(|d| d.contains("루트 bodies 불일치")),
            "{d_root:?}"
        );
        assert!(
            d_root.iter().any(|d| d.contains("루트 sha256 불일치")),
            "{d_root:?}"
        );

        let empty_dir = dir.join("empty_snap");
        fs::create_dir_all(&empty_dir).unwrap();
        let empty_rows = scan(&empty_dir, 1).unwrap();
        assert!(!verify(&empty_dir, &json!({}), &empty_rows, None, 20).is_empty());

        // 4) files.jsonl.gz 중복 키 및 필수 키 누락 거부
        let dup_gz = dir.join("dup.jsonl.gz");
        {
            let raw = File::create(&dup_gz).unwrap();
            let mut gz = GzBuilder::new().mtime(0).write(raw, Compression::default());
            gz.write_all(
                b"{\"target\":\"law\",\"serial\":\"000001\",\"bytes\":1,\"sha256\":\"aa\"}\n",
            )
            .unwrap();
            gz.write_all(
                b"{\"target\":\"law\",\"serial\":\"000001\",\"bytes\":2,\"sha256\":\"bb\"}\n",
            )
            .unwrap();
            gz.finish().unwrap();
        }
        assert!(read_files(&dup_gz).is_err());

        let missing_key_gz = dir.join("missing.jsonl.gz");
        {
            let raw = File::create(&missing_key_gz).unwrap();
            let mut gz = GzBuilder::new().mtime(0).write(raw, Compression::default());
            gz.write_all(b"{\"target\":\"law\",\"bytes\":1}\n").unwrap();
            gz.finish().unwrap();
        }
        assert!(read_files(&missing_key_gz).is_err());

        // 5) 비정상 --jobs 인자 거부 (exit 2)
        assert_eq!(
            run(&[
                "build".into(),
                dir.to_string_lossy().into_owned(),
                "--date".into(),
                "2026-12-14".into(),
                "--out".into(),
                dir.join("out.json").to_string_lossy().into_owned(),
                "--jobs".into(),
                "abc".into(),
            ]),
            2
        );
        assert_eq!(
            run(&[
                "verify".into(),
                dir.to_string_lossy().into_owned(),
                dir.join("out.json").to_string_lossy().into_owned(),
                "--jobs".into(),
                "0".into(),
            ]),
            2
        );

        let _ = fs::remove_dir_all(&dir);
    }

    /// #915: `--out` 과 `--files` 가 같은 파일이면 요약을 gzip 목록으로 덮지 않고 거부한다.
    #[test]
    fn issue_915_build_rejects_same_out_and_files_path() {
        let root = std::env::temp_dir().join(format!("klaw_snap_915_same_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let snap = root.join("snap/2026-12-15");
        fs::create_dir_all(snap.join("law/body")).unwrap();
        fs::write(snap.join("law/body/000001.xml"), "<법령>가</법령>").unwrap();
        let same = root.join("same.json");
        let s = snap.to_string_lossy().into_owned();
        let p = same.to_string_lossy().into_owned();
        let rc = run(&[
            "build".into(),
            s.clone(),
            "--date".into(),
            "2026-12-15".into(),
            "--out".into(),
            p.clone(),
            "--files".into(),
            p.clone(),
        ]);
        assert_eq!(rc, 2, "같은 경로는 사용법 오류로 거부해야 한다");
        assert!(!same.exists(), "같은 경로에 아무것도 쓰면 안 된다");
        // 심볼릭 링크로 같은 파일을 가리켜도 거부한다.
        let sub = root.join("sub");
        fs::create_dir_all(&sub).unwrap();
        let real = sub.join("x.json");
        fs::write(&real, "old").unwrap();
        let link = root.join("link.json");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let rc = run(&[
            "build".into(),
            s.clone(),
            "--date".into(),
            "2026-12-15".into(),
            "--out".into(),
            real.to_string_lossy().into_owned(),
            "--files".into(),
            link.to_string_lossy().into_owned(),
        ]);
        assert_eq!(rc, 2, "심볼릭 링크로 같은 파일을 가리켜도 거부해야 한다");
        assert_eq!(fs::read_to_string(&real).unwrap(), "old");
        // ./ 가 섞인 경로도 같은 파일로 본다.
        let dot = format!("{}/./x.json", sub.display());
        let rc = run(&[
            "build".into(),
            s,
            "--date".into(),
            "2026-12-15".into(),
            "--out".into(),
            real.to_string_lossy().into_owned(),
            "--files".into(),
            dot,
        ]);
        assert_eq!(rc, 2, "./ 가 섞인 같은 파일도 거부해야 한다");
        assert_eq!(fs::read_to_string(&real).unwrap(), "old");
        let _ = fs::remove_dir_all(&root);
    }

    /// #915: 파일 목록을 쓸 수 없으면 요약도 새로 쓰지 않아 새 요약+옛 목록 쌍을 남기지 않는다.
    #[test]
    fn issue_915_build_unwritable_files_keeps_previous_summary() {
        let root =
            std::env::temp_dir().join(format!("klaw_snap_915_partial_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let snap = root.join("snap/2026-12-15");
        fs::create_dir_all(snap.join("law/body")).unwrap();
        fs::write(snap.join("law/body/000001.xml"), "<법령>가</법령>").unwrap();
        let out = root.join("summary.json");
        fs::write(&out, "이전 요약").unwrap();
        // --files 부모 자리에 파일을 두어 쓰기를 실패시킨다.
        let blocker = root.join("blocker");
        fs::write(&blocker, "x").unwrap();
        let bad_files = blocker.join("files.jsonl.gz");
        let rc = run(&[
            "build".into(),
            snap.to_string_lossy().into_owned(),
            "--date".into(),
            "2026-12-15".into(),
            "--out".into(),
            out.to_string_lossy().into_owned(),
            "--files".into(),
            bad_files.to_string_lossy().into_owned(),
        ]);
        assert_ne!(rc, 0, "파일 목록을 쓰지 못했는데 성공하면 안 된다");
        assert_eq!(
            fs::read_to_string(&out).unwrap(),
            "이전 요약",
            "파일 목록 실패 시 기존 요약을 그대로 보존해야 한다"
        );
        // 쓰지 못한 경로에 새 요약 조각(.summary.json.tmp*)도 남지 않는다.
        let leftovers: Vec<_> = fs::read_dir(&root)
            .unwrap()
            .flatten()
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .contains(".summary.json.tmp")
            })
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn scan_warnings_fail_build_and_verify_870() {
        let root = std::env::temp_dir().join(format!("klaw_snap_warn870_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let snap = root.join("snap/2026-12-15");
        fs::create_dir_all(snap.join("law/body")).unwrap();
        fs::write(snap.join("law/body/000001.xml"), "<법령>가</법령>").unwrap();
        #[cfg(unix)]
        {
            fs::write(root.join("outside.xml"), "<법령>밖</법령>").unwrap();
            std::os::unix::fs::symlink(root.join("outside.xml"), snap.join("law/body/link.xml"))
                .unwrap();
        }
        let out = root.join("summary.json");
        assert_eq!(
            build_into(&snap, &out, "2026-12-15"),
            1,
            "경고가 있는 스냅샷을 성공으로 기록한다"
        );
        assert!(!out.exists());
        let (rows, warnings) = scan_with_warnings(&snap, 1).unwrap();
        assert!(
            warnings.iter().any(|w| w.contains("심볼릭 링크")),
            "{warnings:?}"
        );
        let sum = summarize(&snap, "2026-12-15", &rows).unwrap();
        let mut diffs: Vec<String> = warnings
            .iter()
            .map(|w| format!("스냅샷 스캔 경고: {w}"))
            .collect();
        diffs.extend(verify(&snap, &sum, &rows, None, 20));
        assert!(!diffs.is_empty(), "verify 도 경고를 성공으로 삼키지 않는다");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn catalog_rejects_scalars_and_fifo_and_files_rejects_unknown_keys_870() {
        let root = std::env::temp_dir().join(format!("klaw_snap_cat870_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let snap = root.join("snap/2026-12-15");
        fs::create_dir_all(snap.join("law/body")).unwrap();
        fs::write(snap.join("law/body/000001.xml"), "<법령>가</법령>").unwrap();
        fs::write(snap.join("law/catalog.jsonl"), "123\n").unwrap();
        assert!(
            summarize(&snap, "2026-12-15", &scan(&snap, 1).unwrap()).is_err(),
            "스칼라 catalog 행을 건수로 세면 안 된다"
        );
        // FIFO catalog 는 열기 전에 거부한다(열면 멈춘다).
        fs::remove_file(snap.join("law/catalog.jsonl")).unwrap();
        let fifo_made = std::process::Command::new("mkfifo")
            .arg(snap.join("law/catalog.jsonl"))
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if fifo_made {
            let err = catalog_stats(&snap.join("law/catalog.jsonl")).unwrap_err();
            assert!(err.contains("정규 파일이 아님"), "{err}");
            assert!(summarize(&snap, "2026-12-15", &scan(&snap, 1).unwrap()).is_err());
        }
        // --files 목록의 모르는 키는 거부한다.
        let gz = root.join("files.jsonl.gz");
        {
            use flate2::write::GzEncoder;
            use flate2::Compression;
            use std::io::Write;
            let raw = File::create(&gz).unwrap();
            let mut enc = GzEncoder::new(raw, Compression::default());
            enc.write_all(b"{\"target\":\"law\",\"serial\":\"1\",\"bytes\":1,\"sha256\":\"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\",\"extra\":1}\n").unwrap();
            enc.finish().unwrap();
        }
        assert!(read_files(&gz).is_err());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn output_path_checks_catalog_dotdot_and_symlink_parent_870() {
        let root = std::env::temp_dir().join(format!("klaw_snap_out870_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let snap = root.join("snap/2026-12-15");
        fs::create_dir_all(snap.join("law/body")).unwrap();
        fs::write(snap.join("law/body/000001.xml"), "<법령>가</법령>").unwrap();
        let s = snap.to_string_lossy().into_owned();
        let cat = snap.join("law/catalog.jsonl");
        assert_eq!(
            run(&[
                "build".into(),
                s.clone(),
                "--date".into(),
                "2026-12-15".into(),
                "--out".into(),
                cat.to_string_lossy().into_owned()
            ]),
            2
        );
        let dotdot = snap.join("law/../law/body/x.json");
        assert_eq!(
            run(&[
                "build".into(),
                s.clone(),
                "--date".into(),
                "2026-12-15".into(),
                "--out".into(),
                dotdot.to_string_lossy().into_owned()
            ]),
            2
        );
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(snap.join("law"), snap.join("linkdir")).unwrap();
            let via_link = snap.join("linkdir/body/x.json");
            assert_eq!(
                run(&[
                    "build".into(),
                    s.clone(),
                    "--date".into(),
                    "2026-12-15".into(),
                    "--out".into(),
                    via_link.to_string_lossy().into_owned()
                ]),
                2
            );
        }
        let _ = fs::remove_dir_all(&root);
    }
}

#[cfg(test)]
mod review990_tests {
    use super::*;
    #[test]
    fn warning_asymmetry_fixed_990() {
        let dir = std::env::temp_dir().join(format!("klaw_snap990_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("law/body")).unwrap();
        fs::create_dir_all(dir.join("_hidden")).unwrap();
        fs::write(dir.join("README.txt"), "x").unwrap();
        fs::write(dir.join("law/body/1.xml"), "<x/>").unwrap();
        let (_, w) = scan_with_warnings(&dir, 1).unwrap();
        assert!(w.is_empty(), "의도된 제외는 경고가 아니다: {w:?}");
        fs::write(dir.join("law/body/note.txt"), "x").unwrap();
        fs::write(dir.join("law/body/.xml"), "<x/>").unwrap();
        let (_, w) = scan_with_warnings(&dir, 1).unwrap();
        assert_eq!(w.len(), 2, "비-XML·빈 stem 은 경고다: {w:?}");
        let _ = fs::remove_dir_all(&dir);
    }
}

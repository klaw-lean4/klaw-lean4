//! 법령 스냅샷 목록 생성·검증 (`scripts/snapshot_manifest.py` Rust 포팅, #155, #366).
//!
//! - `klaw-tools snapshot-manifest build <스냅샷> --date YYYY-MM-DD --out <요약.json> [--files <목록.jsonl.gz>] [--jobs N]`
//! - `klaw-tools snapshot-manifest verify <스냅샷> <요약.json> [--files <목록.jsonl.gz>] [--jobs N]`

use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use flate2::{Compression, GzBuilder};
use rayon::prelude::*;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};

const SCHEMA: u64 = 1;

fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0xf) as usize] as char);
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

fn count_lines(path: &Path) -> u64 {
    let Ok(f) = File::open(path) else {
        return 0;
    };
    let reader = BufReader::new(f);
    let mut count = 0u64;
    for line in reader.split(b'\n') {
        if let Ok(bytes) = line {
            if bytes.iter().any(|b| !b.is_ascii_whitespace()) {
                count += 1;
            }
        }
    }
    count
}

type Row = (String, u64, String);

pub fn scan(snap: &Path, jobs: usize) -> std::io::Result<BTreeMap<String, Vec<Row>>> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    for entry in fs::read_dir(snap)? {
        let entry = entry?;
        let path = entry.path();
        if path.is_dir() {
            if let Some(name) = path.file_name().and_then(|s| s.to_str()) {
                if !name.starts_with('.') && !name.starts_with('_') {
                    dirs.push(path);
                }
            }
        }
    }
    dirs.sort();

    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(jobs.max(1))
        .build()
        .map_err(std::io::Error::other)?;

    let mut out = BTreeMap::new();
    for tdir in dirs {
        let tname = tdir
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or_default()
            .to_string();
        let body = tdir.join("body");
        let mut files: Vec<PathBuf> = Vec::new();
        if body.is_dir() {
            for e in fs::read_dir(&body)? {
                let p = e?.path();
                if p.extension().and_then(|s| s.to_str()) == Some("xml") {
                    files.push(p);
                }
            }
            files.sort();
        }
        let results: Result<Vec<Row>, std::io::Error> = pool.install(|| {
            files
                .par_iter()
                .map(|p| {
                    let (h, sz) = sha256_and_size(p)?;
                    let stem = p
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or_default()
                        .to_string();
                    Ok((stem, sz, h))
                })
                .collect()
        });
        out.insert(tname, results?);
    }
    Ok(out)
}

fn aggregate(rows: &[Row]) -> String {
    let mut h = Sha256::new();
    for (serial, size, sha) in rows {
        h.update(format!("{serial}\t{size}\t{sha}\n").as_bytes());
    }
    hex_lower(&h.finalize())
}

pub fn summarize(snap: &Path, date: &str, rows: &BTreeMap<String, Vec<Row>>) -> Value {
    let mut targets = Map::new();
    let mut total_bodies = 0u64;
    let mut total_bytes = 0u64;
    let mut overall = Sha256::new();

    for (t, rs) in rows {
        let bodies = rs.len() as u64;
        let bytes: u64 = rs.iter().map(|r| r.1).sum();
        let sha = aggregate(rs);
        let catalog = count_lines(&snap.join(t).join("catalog.jsonl"));
        total_bodies += bodies;
        total_bytes += bytes;
        overall.update(format!("{t}\t{bodies}\t{sha}\n").as_bytes());
        let mut tobj = Map::new();
        tobj.insert("bodies".into(), json!(bodies));
        tobj.insert("bytes".into(), json!(bytes));
        tobj.insert("catalog".into(), json!(catalog));
        tobj.insert("sha256".into(), json!(sha));
        targets.insert(t.clone(), Value::Object(tobj));
    }

    let mut root = Map::new();
    root.insert("bodies".into(), json!(total_bodies));
    root.insert("bytes".into(), json!(total_bytes));
    root.insert("date".into(), json!(date));
    root.insert("schema".into(), json!(SCHEMA));
    root.insert("sha256".into(), json!(hex_lower(&overall.finalize())));
    root.insert("source".into(), json!("law.go.kr Open API (klaw-fetch)"));
    root.insert("targets".into(), Value::Object(targets));
    Value::Object(root)
}

pub fn write_files(path: &Path, rows: &BTreeMap<String, Vec<Row>>) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let raw = File::create(path)?;
    // mtime=0 으로 gzip 헤더를 고정해 같은 입력이면 같은 바이트가 나오게 한다.
    let mut gz: GzEncoder<File> = GzBuilder::new()
        .mtime(0)
        .write(raw, Compression::default());
    for (t, rs) in rows {
        for (serial, size, sha) in rs {
            let mut obj = Map::new();
            obj.insert("bytes".into(), json!(size));
            obj.insert("serial".into(), json!(serial));
            obj.insert("sha256".into(), json!(sha));
            obj.insert("target".into(), json!(t));
            let line = serde_json::to_string(&Value::Object(obj))
                .map_err(std::io::Error::other)?;
            gz.write_all(line.as_bytes())?;
            gz.write_all(b"\n")?;
        }
    }
    gz.finish()?;
    Ok(())
}

pub fn read_files(path: &Path) -> std::io::Result<BTreeMap<(String, String), (u64, String)>> {
    let raw = File::open(path)?;
    let reader = BufReader::new(GzDecoder::new(raw));
    let mut out = BTreeMap::new();
    for line in reader.lines() {
        let ln = line?;
        if ln.trim().is_empty() {
            continue;
        }
        let v: Value = serde_json::from_str(&ln).map_err(std::io::Error::other)?;
        let target = v["target"].as_str().unwrap_or_default().to_string();
        let serial = v["serial"].as_str().unwrap_or_default().to_string();
        let bytes = v["bytes"].as_u64().unwrap_or(0);
        let sha = v["sha256"].as_str().unwrap_or_default().to_string();
        out.insert((target, serial), (bytes, sha));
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
    let date = summary["date"].as_str().unwrap_or("");
    let mine = summarize(snap, date, rows);
    let want = summary["targets"].as_object();
    let got = mine["targets"].as_object();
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
    let mut diffs = Vec::new();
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
                match (av.get("catalog").and_then(Value::as_u64), bv.get("catalog").and_then(Value::as_u64)) {
                    (Some(ac), Some(bc)) => {
                        if ac != bc {
                            diffs.push(format!(
                                "{t}: catalog 다름 (릴리스 {ac}건, 받은 것 {bc}건)"
                            ));
                        }
                    }
                    (None, _) => {
                        diffs.push(format!("{t}: 요약에 catalog 필드가 없음"));
                    }
                    (_, None) => {
                        diffs.push(format!("{t}: 스냅샷 catalog 집계 실패"));
                    }
                }
                if av["sha256"] != bv["sha256"] {
                    diffs.push(format!(
                        "{t}: 다름 (릴리스 {}건 {}B, 받은 것 {}건 {}B)",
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
        let missing: Vec<&(String, String)> =
            expected.keys().filter(|k| !local.contains_key(*k)).collect();
        let extra: Vec<&(String, String)> =
            local.keys().filter(|k| !expected.contains_key(*k)).collect();
        let changed: Vec<&(String, String)> = expected
            .keys()
            .filter(|k| local.get(*k).map(|v| v != &expected[*k]).unwrap_or(false))
            .collect();
        for (name, ks) in [("없음", missing), ("더 있음", extra), ("내용 다름", changed)] {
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

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--date" => {
                i += 1;
                date = args.get(i).cloned();
            }
            "--out" => {
                i += 1;
                out = args.get(i).map(PathBuf::from);
            }
            "--files" => {
                i += 1;
                files = args.get(i).map(PathBuf::from);
            }
            "--jobs" => {
                i += 1;
                if let Some(s) = args.get(i) {
                    jobs = s.parse().unwrap_or(4);
                }
            }
            s if !s.starts_with('-') && snap.is_none() => {
                snap = Some(PathBuf::from(s));
            }
            other => {
                eprintln!("알 수 없는 인자: {other}");
                return 2;
            }
        }
        i += 1;
    }

    let (Some(snap), Some(date), Some(out)) = (snap, date, out) else {
        usage();
        return 2;
    };
    if !snap.is_dir() {
        eprintln!("스냅샷 디렉터리가 없음: {}", snap.display());
        return 2;
    }
    let rows = match scan(&snap, jobs) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("스냅샷 스캔 실패: {e}");
            return 1;
        }
    };
    let s = summarize(&snap, &date, &rows);
    if let Some(parent) = out.parent() {
        if !parent.as_os_str().is_empty() {
            let _ = fs::create_dir_all(parent);
        }
    }
    let text = match serde_json::to_string_pretty(&s) {
        Ok(t) => format!("{t}\n"),
        Err(e) => {
            eprintln!("JSON 직렬화 실패: {e}");
            return 1;
        }
    };
    if let Err(e) = fs::write(&out, text) {
        eprintln!("출력 쓰기 실패: {e}");
        return 1;
    }
    if let Some(fp) = &files {
        if let Err(e) = write_files(fp, &rows) {
            eprintln!("파일 목록 쓰기 실패: {e}");
            return 1;
        }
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

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--files" => {
                i += 1;
                files = args.get(i).map(PathBuf::from);
            }
            "--jobs" => {
                i += 1;
                if let Some(s) = args.get(i) {
                    jobs = s.parse().unwrap_or(4);
                }
            }
            s if !s.starts_with('-') => {
                pos.push(PathBuf::from(s));
            }
            other => {
                eprintln!("알 수 없는 인자: {other}");
                return 2;
            }
        }
        i += 1;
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
    let rows = match scan(snap, jobs) {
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
    let diffs = verify(snap, &summary, &rows, file_map.as_ref(), 20);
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
        let sum = summarize(&dir, "2026-12-14", &rows);
        assert_eq!(sum["bodies"], 1);
        assert_eq!(sum["targets"]["law"]["catalog"], 1);

        let gz = dir.join("files.jsonl.gz");
        write_files(&gz, &rows).unwrap();
        let read_back = read_files(&gz).unwrap();
        assert_eq!(read_back.len(), 1);
        assert!(verify(&dir, &sum, &rows, Some(&read_back), 20).is_empty());

        // 요약이 같아도 --files 목록 자체가 다르면 실패해야 한다.
        let wrong_files = BTreeMap::from([(
            ("law".to_string(), "999999".to_string()),
            (1, "0".repeat(64)),
        )]);
        let wrong_diffs = verify(&dir, &sum, &rows, Some(&wrong_files), 20);
        assert!(wrong_diffs.iter().any(|d| d.contains("파일 없음")), "{wrong_diffs:?}");
        assert!(wrong_diffs.iter().any(|d| d.contains("파일 더 있음")), "{wrong_diffs:?}");

        // catalog가 사라지면 본문 해시가 같아도 실패해야 한다.
        fs::remove_file(dir.join("law").join("catalog.jsonl")).unwrap();
        let catalog_diffs = verify(&dir, &sum, &rows, Some(&read_back), 20);
        assert!(catalog_diffs.iter().any(|d| d.contains("catalog 다름")), "{catalog_diffs:?}");

        // 요약 JSON에 catalog 필드가 누락된 구형/손상 manifest 도 로컬 catalog 가 없을 때 침묵 통과하지 않아야 한다.
        let mut legacy_sum = sum.clone();
        legacy_sum["targets"]["law"]
            .as_object_mut()
            .unwrap()
            .remove("catalog");
        let legacy_diffs = verify(&dir, &legacy_sum, &rows, Some(&read_back), 20);
        assert!(
            legacy_diffs.iter().any(|d| d.contains("요약에 catalog 필드가 없음")),
            "{legacy_diffs:?}"
        );
        fs::write(dir.join("law").join("catalog.jsonl"), "{\"id\":1}\n\n").unwrap();

        // 파일 수정 시 차이를 감지해야 한다.
        fs::write(body.join("000001.xml"), "<법령>변경됨</법령>").unwrap();
        let rows2 = scan(&dir, 2).unwrap();
        let diffs = verify(&dir, &sum, &rows2, Some(&read_back), 20);
        assert_eq!(diffs.len(), 2);
        assert!(diffs[1].contains("내용 다름"));

        let _ = fs::remove_dir_all(&dir);
    }
}

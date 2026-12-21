//! 기존 빌드 산출물(`sem/*.jsonl`, `shards/*.jsonl`)을 재파싱 없이
//! `klaw-verify`(`#35`)/`klaw-store`(`#18`) 호환 v2 머클 매니페스트(`_manifest.jsonl`)로
//! 무손실 원자적 승격하는 도구 (#1018).
//!
//! 사용법: `klaw-tools migrate-cache --build <OUT_DIR>`

use klaw_pack::pickle::PV;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::{BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

struct ScannedEntry {
    file_name: String,
    stem_id: String,
    sha256: String,
    rows: u64,
    byte_len: u64,
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hex = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex
}

fn scan_jsonl_file(path: &Path, require_sem_meta: bool) -> Result<(String, u64, u64), String> {
    let f = File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut reader = BufReader::with_capacity(64 * 1024, f);
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    let mut total_lines = 0u64;
    let mut byte_len = 0u64;
    let mut last_byte: Option<u8> = None;
    let mut first_line: Vec<u8> = Vec::new();
    let mut first_line_done = false;

    loop {
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                let chunk = &buf[..n];
                if !first_line_done {
                    if let Some(pos) = chunk.iter().position(|&b| b == 10u8) {
                        let take = pos.min(4096usize.saturating_sub(first_line.len()));
                        first_line.extend_from_slice(&chunk[..take]);
                        first_line_done = true;
                    } else if first_line.len() < 4096 {
                        let take = chunk.len().min(4096 - first_line.len());
                        first_line.extend_from_slice(&chunk[..take]);
                    }
                }
                hasher.update(chunk);
                byte_len += n as u64;
                total_lines += chunk.iter().filter(|&&b| b == 10u8).count() as u64;
                last_byte = chunk.last().copied();
            }
            Err(ref e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(format!("{}: {e}", path.display())),
        }
    }

    if byte_len > 0 && last_byte != Some(10u8) {
        return Err(format!("{}: JSONL 파일 끝 개행이 없습니다(절단 의심)", path.display()));
    }

    if require_sem_meta {
        if byte_len == 0 || total_lines == 0 {
            return Err(format!(
                "{}: 빈 sem 캐시 파일은 매니페스트에 수록할 수 없습니다 (INV-03/05)",
                path.display()
            ));
        }
        let is_meta = first_line_done
            && serde_json::from_slice::<Value>(&first_line)
                .ok()
                .and_then(|v| v.get("_meta").and_then(|m| m.as_bool()))
                == Some(true);
        if !is_meta {
            return Err(format!(
                "{}: 첫 줄 `_meta: true` 헤더가 없습니다",
                path.display()
            ));
        }
        Ok((sha256_hex(&hasher.finalize()), total_lines - 1, byte_len))
    } else {
        Ok((sha256_hex(&hasher.finalize()), total_lines, byte_len))
    }
}

fn build_manifest_bytes(dir: &Path, is_shard: bool) -> Result<(usize, Vec<u8>), String> {
    let mut names: Vec<String> = Vec::new();
    let rd = fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    for ent in rd {
        let ent = ent.map_err(|e| format!("{}: {e}", dir.display()))?;
        let os_name = ent.file_name();
        let Some(name_str) = os_name.to_str() else {
            return Err(format!(
                "비UTF-8 파일명은 매니페스트에 수록할 수 없습니다 (INV-05): {}",
                ent.path().display()
            ));
        };
        if name_str.starts_with("_") || !name_str.ends_with(".jsonl") {
            continue;
        }
        if is_shard
            && !(name_str.starts_with("norm-")
                || name_str.starts_with("qty-")
                || name_str.starts_with("def-")
                || name_str.starts_with("dl-"))
        {
            return Err(format!(
                "{}: 허용되지 않은 샤드 파일 접두사입니다(norm-/qty-/def-/dl- 만 허용, INV-05)",
                ent.path().display()
            ));
        }
        let p = ent.path();
        let ft = ent
            .file_type()
            .map_err(|e| format!("{}: {e}", p.display()))?;
        if ft.is_dir() {
            return Err(format!(
                "{}: 디렉터리가 .jsonl 확장자를 가집니다 (INV-05)",
                p.display()
            ));
        } else if ft.is_symlink() {
            let meta = fs::metadata(&p).map_err(|e| {
                format!("{}: 깨진 심볼릭 링크 .jsonl 항목입니다 (INV-05): {e}", p.display())
            })?;
            if !meta.is_file() {
                return Err(format!(
                    "{}: 심볼릭 링크 대상이 일반 파일이 아닙니다 (INV-05)",
                    p.display()
                ));
            }
            eprintln!(
                "migrate-cache 경고: 심볼릭 링크 .jsonl 대상을 따라 해싱합니다: {}",
                p.display()
            );
            names.push(name_str.to_string());
        } else if ft.is_file() {
            names.push(name_str.to_string());
        } else {
            return Err(format!(
                "{}: 일반 파일이 아닌 특수 .jsonl 항목입니다 (INV-05)",
                p.display()
            ));
        }
    }
    names.sort();
    if names.is_empty() {
        return Ok((0, Vec::new()));
    }

    let mut entries: Vec<ScannedEntry> = Vec::with_capacity(names.len());
    for name in names {
        let (sha256, rows, byte_len) = scan_jsonl_file(&dir.join(&name), !is_shard)?;
        let stem_id = name
            .strip_suffix(".jsonl")
            .ok_or_else(|| format!("invalid jsonl name: {name}"))?
            .to_string();
        entries.push(ScannedEntry {
            file_name: name,
            stem_id,
            sha256,
            rows,
            byte_len,
        });
    }

    let mut merkle = Sha256::new();
    merkle.update(if is_shard {
        b"klaw-shards-manifest-v1\n".as_slice()
    } else {
        b"klaw-sem-manifest-v1\n".as_slice()
    });

    let mut out = Vec::with_capacity(entries.len() * 140 + 160);
    let mut sum_rows = 0u64;
    let mut sum_bytes = 0u64;
    for e in &entries {
        sum_rows = sum_rows
            .checked_add(e.rows)
            .ok_or_else(|| "manifest row count overflow".to_string())?;
        sum_bytes = sum_bytes
            .checked_add(e.byte_len)
            .ok_or_else(|| "manifest byte count overflow".to_string())?;
        let key_id = if is_shard { &e.file_name } else { &e.stem_id };
        merkle.update(key_id.as_bytes());
        merkle.update(b"\t");
        merkle.update(e.sha256.as_bytes());
        merkle.update(b"\t");
        merkle.update(e.rows.to_string().as_bytes());
        merkle.update(b"\t");
        merkle.update(e.byte_len.to_string().as_bytes());
        merkle.update(b"\n");

        let row_val = if is_shard {
            json!({
                "shard_file": e.file_name,
                "sha256": e.sha256,
                "rows": e.rows,
                "byte_len": e.byte_len,
            })
        } else {
            json!({
                "law_id": e.stem_id,
                "sem_sha256": e.sha256,
                "rows": e.rows,
                "byte_len": e.byte_len,
            })
        };
        serde_json::to_writer(&mut out, &row_val).map_err(|err| err.to_string())?;
        out.push(10u8);
    }

    let merkle_root = sha256_hex(&merkle.finalize());
    let footer = json!({
        "_merkle_root": merkle_root,
        "count": entries.len(),
        "total_rows": sum_rows,
        "total_bytes": sum_bytes,
    });
    serde_json::to_writer(&mut out, &footer).map_err(|err| err.to_string())?;
    out.push(10u8);
    Ok((entries.len(), out))
}

fn stage_temp_file(dir: &Path, bytes: &[u8]) -> Result<PathBuf, String> {
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = dir.join(format!(
        "._manifest.jsonl.tmp-{}-{seq}",
        std::process::id()
    ));
    let res = (|| -> Result<(), String> {
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
            .map_err(|e| format!("{}: {e}", tmp.display()))?;
        f.write_all(bytes).map_err(|e| format!("{}: {e}", tmp.display()))?;
        f.flush().map_err(|e| format!("{}: {e}", tmp.display()))?;
        f.sync_all().map_err(|e| format!("{}: {e}", tmp.display()))?;
        Ok(())
    })();
    if let Err(e) = res {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(tmp)
}

#[cfg(unix)]
fn sync_dir_best_effort(dir: &Path) {
    if let Ok(f) = File::open(dir) {
        let _ = f.sync_all();
    }
}

#[cfg(not(unix))]
fn sync_dir_best_effort(_dir: &Path) {}

/// 레거시 `_parse_cache.pkl` 의 문맥 캐시를 재파싱 없이 `parse_ctx_v2` 256-버킷 Pack으로 승격한다 (#1063).
///
/// klaw-build `stage_parse` 와 같은 변환을 쓴다: `pv_to_json` → `strip_dynamic_fields`
/// (file·future 동적 필드 제거) → `std_line`. 버전이 다르면 `stream_entries` 가 None 을
/// 돌려주므로 아무것도 쓰지 않고 실패한다(INV-03). 손상·빈 입력도 쓰기 전에 거부한다.
/// 모든 항목을 먼저 수집한 뒤 한 번의 `put_batch` 로 넣고, 다시 읽어 바이트를 대조한다.
fn migrate_ctx_pkl(pkl_path: &str, pack_dir: &str, ctx_ver: &str) -> Result<usize, String> {
    use klaw_pack::{conv, parse_pack, pickle, pyjson};
    use std::io::{Error as IoError, ErrorKind};
    let bad = |m: String| IoError::new(ErrorKind::InvalidData, m);
    let refs = pickle::scan(pkl_path).map_err(|e| format!("{pkl_path}: scan 실패: {e}"))?;
    let mut batch: Vec<(String, Vec<u8>)> = Vec::new();
    let mut n_entries = 0usize;
    let seen = pickle::stream_entries(pkl_path, &refs, &|v| v == ctx_ver, &mut |k, v| {
        n_entries += 1;
        let PV::Str(ref sha) = k else {
            return Err(bad("키가 문자열이 아닙니다".to_string()));
        };
        if sha.len() != 64 || !sha.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(bad(format!("키가 64자리 16진수 sha256이 아닙니다: {sha}")));
        }
        let PV::Tuple(ref t) = v else {
            return Err(bad(format!("{sha}: 값이 3-튜플이 아닙니다")));
        };
        if t.len() != 3 || matches!(t[2], PV::None) {
            return Err(bad(format!("{sha}: (raw, skeleton, law) 3-튜플 형식이 아닙니다")));
        }
        let law = conv::pv_to_json(&t[2])
            .map_err(|e| bad(format!("{sha}: pv_to_json 실패: {e}")))?;
        let stripped = parse_pack::strip_dynamic_fields(&law);
        batch.push((sha.clone(), pyjson::std_line(&stripped)));
        Ok(())
    });
    match seen {
        Err(e) => return Err(format!("{pkl_path}: stream_entries 실패: {e}")),
        Ok(None) => {
            return Err(format!("버전 불일치: {pkl_path} 의 버전이 {ctx_ver} 가 아닙니다"))
        }
        Ok(Some(ver)) if ver != ctx_ver => {
            return Err(format!("버전 불일치: {pkl_path} 의 버전이 {ctx_ver} 가 아닙니다"))
        }
        Ok(Some(_)) => {}
    }
    if n_entries == 0 {
        return Err(format!("{pkl_path}: 항목이 없습니다"));
    }
    let store = parse_pack::ParsePackStore::new(PathBuf::from(pack_dir));
    let written = store
        .put_batch(&batch)
        .map_err(|e| format!("{pack_dir}: put_batch 실패: {e}"))?;
    // 재실행 시 이미 같은 바이트로 있는 키는 put_batch가 건너뛰어 0건을 돌려줄 수 있다.
    // 최종 판정은 아래 read-back 검증이 맡는다.
    if written > batch.len() {
        return Err(format!("put_batch가 {written}건을 썼습니다 (기대 최대 {})", batch.len()));
    }
    for (sha, bytes) in &batch {
        match store.get(sha) {
            Some(got) if &got == bytes => {}
            _ => return Err(format!("{sha}: 승격 후 다시 읽은 바이트가 다릅니다")),
        }
    }
    Ok(batch.len())
}

pub fn run(args: &[String]) -> i32 {
    if args.first().map(String::as_str) == Some("-h")
        || args.first().map(String::as_str) == Some("--help")
    {
        println!("usage: klaw-tools migrate-cache [--build <OUT_DIR>] [--ctx-pkl <FILE> --ctx-pack <DIR> --ctx-ver <VER>]");
        return if args.len() == 1 { 0 } else { 2 };
    }
    const USAGE: &str = "usage: klaw-tools migrate-cache [--build <OUT_DIR>] [--ctx-pkl <FILE> --ctx-pack <DIR> --ctx-ver <VER>]";
    let mut build_dir: Option<&str> = None;
    let mut ctx_pkl: Option<&str> = None;
    let mut ctx_pack: Option<&str> = None;
    let mut ctx_ver: Option<&str> = None;
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--build" if i + 1 < args.len() => {
                if build_dir.is_some() {
                    eprintln!("migrate-cache: --build 옵션은 한 번만 지정할 수 있습니다");
                    return 2;
                }
                build_dir = Some(&args[i + 1]);
                i += 2;
            }
            "--ctx-pkl" if i + 1 < args.len() => {
                if ctx_pkl.is_some() {
                    eprintln!("migrate-cache: --ctx-pkl 은 한 번만 지정할 수 있습니다");
                    return 2;
                }
                ctx_pkl = Some(&args[i + 1]);
                i += 2;
            }
            "--ctx-pack" if i + 1 < args.len() => {
                if ctx_pack.is_some() {
                    eprintln!("migrate-cache: --ctx-pack 은 한 번만 지정할 수 있습니다");
                    return 2;
                }
                ctx_pack = Some(&args[i + 1]);
                i += 2;
            }
            "--ctx-ver" if i + 1 < args.len() => {
                if ctx_ver.is_some() {
                    eprintln!("migrate-cache: --ctx-ver 은 한 번만 지정할 수 있습니다");
                    return 2;
                }
                ctx_ver = Some(&args[i + 1]);
                i += 2;
            }
            _ => {
                eprintln!("{USAGE}");
                return 2;
            }
        }
    }
    if build_dir.is_none() && ctx_pkl.is_none() {
        eprintln!("{USAGE}");
        return 2;
    }
    if ctx_pkl.is_some() && (ctx_pack.is_none() || ctx_ver.is_none()) {
        eprintln!("--ctx-pkl 은 --ctx-pack 과 --ctx-ver 와 함께 써야 합니다.");
        return 2;
    }
    if let Some(pkl) = ctx_pkl {
        match migrate_ctx_pkl(pkl, ctx_pack.unwrap(), ctx_ver.unwrap()) {
            Ok(n) => eprintln!("migrate-cache: ctx-pkl {n}건 parse_ctx_v2 Pack 승격 완료"),
            Err(e) => {
                eprintln!("migrate-cache: ctx-pkl 승격 실패: {e}");
                return 1;
            }
        }
        if build_dir.is_none() {
            return 0;
        }
    }
    let Some(root_str) = build_dir else {
        eprintln!("{USAGE}");
        return 2;
    };
    let root = Path::new(root_str);
    if !root.is_dir() {
        eprintln!("migrate-cache: 디렉터리가 없음: {root_str}");
        return 2;
    }
    let sem_dir = root.join("sem");
    let shards_dir = root.join("shards");
    if !sem_dir.is_dir() || !shards_dir.is_dir() {
        eprintln!(
            "migrate-cache: 유효한 빌드 산출물 디렉터리(sem/ 및 shards/)가 없습니다 (INV-03): {root_str}"
        );
        return 2;
    }

    let (sem_n, sem_bytes) = match build_manifest_bytes(&sem_dir, false) {
        Ok(pair) => pair,
        Err(e) => {
            eprintln!("migrate-cache sem FAIL: {e}");
            return 1;
        }
    };
    let (shard_n, shard_bytes) = match build_manifest_bytes(&shards_dir, true) {
        Ok(pair) => pair,
        Err(e) => {
            eprintln!("migrate-cache shards FAIL: {e}");
            return 1;
        }
    };
    if sem_n == 0 || shard_n == 0 {
        eprintln!(
            "migrate-cache: 마이그레이션 대상 .jsonl 산출물이 비어 있습니다 (sem={sem_n}, shards={shard_n}; INV-03)"
        );
        return 2;
    }

    let sem_tmp = match stage_temp_file(&sem_dir, &sem_bytes) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("migrate-cache sem stage FAIL: {e}");
            return 1;
        }
    };
    let shard_tmp = match stage_temp_file(&shards_dir, &shard_bytes) {
        Ok(p) => p,
        Err(e) => {
            let _ = fs::remove_file(&sem_tmp);
            eprintln!("migrate-cache shards stage FAIL: {e}");
            return 1;
        }
    };

    let sem_dst = sem_dir.join("_manifest.jsonl");
    let shard_dst = shards_dir.join("_manifest.jsonl");
    let old_sem_backup = fs::read(&sem_dst).ok();

    if let Err(e) = fs::rename(&sem_tmp, &sem_dst) {
        let _ = fs::remove_file(&sem_tmp);
        let _ = fs::remove_file(&shard_tmp);
        eprintln!("migrate-cache sem rename FAIL: {}: {e}", sem_dst.display());
        return 1;
    }
    if let Err(e) = fs::rename(&shard_tmp, &shard_dst) {
        let _ = fs::remove_file(&shard_tmp);
        match old_sem_backup {
            Some(prev) => {
                if let Err(re) = fs::write(&sem_dst, prev) {
                    eprintln!("migrate-cache 경고: sem 매니페스트 롤백 복원 실패 ({}): {re}", sem_dst.display());
                }
            }
            None => {
                if let Err(re) = fs::remove_file(&sem_dst) {
                    if re.kind() != std::io::ErrorKind::NotFound {
                        eprintln!("migrate-cache 경고: sem 매니페스트 롤백 삭제 실패 ({}): {re}", sem_dst.display());
                    }
                }
            }
        }
        eprintln!("migrate-cache shards rename FAIL: {}: {e}", shard_dst.display());
        return 1;
    }
    sync_dir_best_effort(&sem_dir);
    sync_dir_best_effort(&shards_dir);

    println!("migrate-cache OK (sem={sem_n}, shards={shard_n})");
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inv10_migrate_cache_writes_deterministic_manifests() {
        let root = std::env::temp_dir().join(format!("klaw_migrate_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("sem")).unwrap();
        fs::create_dir_all(root.join("shards")).unwrap();
        fs::write(root.join("sem/002.jsonl"), "{\"_meta\":true}\n{\"id\":2}\n").unwrap();
        fs::write(root.join("sem/001.jsonl"), "{\"_meta\":true}\n{\"id\":1}\n").unwrap();
        fs::write(root.join("shards/norm-0.jsonl"), "{\"n\":1}\n").unwrap();

        let code = run(&["--build".into(), root.to_string_lossy().into_owned()]);
        assert_eq!(code, 0);

        let sem_m = fs::read_to_string(root.join("sem/_manifest.jsonl")).unwrap();
        let lines: Vec<&str> = sem_m.lines().collect();
        assert_eq!(lines.len(), 3);
        assert!(lines[0].contains("\"law_id\":\"001\""));
        assert!(lines[1].contains("\"law_id\":\"002\""));
        assert!(lines[2].contains("\"_merkle_root\""));

        let shards_m = fs::read_to_string(root.join("shards/_manifest.jsonl")).unwrap();
        assert_eq!(shards_m.lines().count(), 2);
        assert!(shards_m.contains("\"shard_file\":\"norm-0.jsonl\""));

        // 재실행 시 동일 바이트(결정론)
        let code2 = run(&["--build".into(), root.to_string_lossy().into_owned()]);
        assert_eq!(code2, 0);
        assert_eq!(fs::read_to_string(root.join("sem/_manifest.jsonl")).unwrap(), sem_m);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn stage0_repro_migrate_cache_rejects_empty_and_matches_v2_merkle_schema() {
        let empty_root = std::env::temp_dir().join(format!("klaw_migrate_empty_{}", std::process::id()));
        let _ = fs::remove_dir_all(&empty_root);
        fs::create_dir_all(&empty_root).unwrap();

        // 반례 1 (INV-03): 마이그레이션 대상 파일이 총 0건이면 종료 코드 0 으로 침묵 통과하면 안 됨
        let empty_code = run(&["--build".into(), empty_root.to_string_lossy().into_owned()]);
        let _ = fs::remove_dir_all(&empty_root);
        assert_ne!(empty_code, 0, "0-file migrate-cache must fail instead of vacuous exit 0");

        // 반례 2 (교차 스키마 계약): klaw-verify#41 / klaw-store#20 과 호환되는 `_merkle_root` 푸터 및 `_` 접두 메타 제외 필수
        let root = std::env::temp_dir().join(format!("klaw_migrate_schema_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("sem")).unwrap();
        fs::create_dir_all(root.join("shards")).unwrap();
        fs::write(root.join("sem/001.jsonl"), "{\"_meta\":true}\n{\"k\":1}\n").unwrap();
        fs::write(root.join("sem/_other_meta.jsonl"), "{\"ignore\":true}\n").unwrap();
        fs::write(root.join("shards/norm-0.jsonl"), "{\"n\":1}\n").unwrap();

        assert_eq!(run(&["--build".into(), root.to_string_lossy().into_owned()]), 0);
        let sem_raw = fs::read_to_string(root.join("sem/_manifest.jsonl")).unwrap();
        let _ = fs::remove_dir_all(&root);

        assert!(
            !sem_raw.contains("_other_meta.jsonl"),
            "`_`-prefixed meta jsonl must be excluded from sem/_manifest.jsonl"
        );
        let last = sem_raw.lines().last().expect("non-empty manifest");
        let v: serde_json::Value = serde_json::from_str(last).expect("valid JSON footer");
        assert!(
            v.get("_merkle_root").and_then(|m| m.as_str()).is_some_and(|s| s.len() == 64),
            "sem/_manifest.jsonl must end with 64-hex `_merkle_root` footer for klaw-store compatibility: {last}"
        );
    }

    #[test]
    fn inv10_migrate_cache_rejects_partial_duplicate_flag_corrupt_and_matches_store_merkle() {
        let root = std::env::temp_dir().join(format!(
            "klaw_migrate_inv10_{}_{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        fs::create_dir_all(root.join("sem")).unwrap();
        fs::create_dir_all(root.join("shards")).unwrap();
        let root_s = root.to_string_lossy().into_owned();

        // 1) 중복 --build 거부
        assert_eq!(
            run(&["--build".into(), root_s.clone(), "--build".into(), root_s.clone()]),
            2
        );

        // 2) 한쪽(shards)이 비어 있으면 종료 2 및 기존 _manifest.jsonl 보존
        fs::write(root.join("sem/_manifest.jsonl"), "OLD_KEEP\n").unwrap();
        fs::write(root.join("sem/001.jsonl"), "{\"_meta\":true}\n{\"a\":1}\n").unwrap();
        assert_eq!(run(&["--build".into(), root_s.clone()]), 2);
        assert_eq!(
            fs::read_to_string(root.join("sem/_manifest.jsonl")).unwrap(),
            "OLD_KEEP\n",
            "failed migration must preserve existing manifest"
        );

        // 3) _meta: true 가 없거나 개행이 잘린 sem 파일은 종료 1 거부 및 기존 매니페스트 보존
        fs::write(root.join("shards/norm-00.jsonl"), "{\"n\":1}\n{\"n\":2}\n").unwrap();
        fs::write(root.join("sem/002.jsonl"), "{\"no_meta\":true}\n").unwrap();
        assert_eq!(run(&["--build".into(), root_s.clone()]), 1);
        assert_eq!(fs::read_to_string(root.join("sem/_manifest.jsonl")).unwrap(), "OLD_KEEP\n");

        // 4) 정상 파일 복구 후 klaw-store(#18) 머클 루트 산식과 100% 일치 검증
        let s1 = "{\"_meta\":true}\n{\"a\":1}\n";
        let s2 = "{\"_meta\":true}\n{\"b\":2}\n{\"c\":3}\n";
        fs::write(root.join("sem/001.jsonl"), s1).unwrap();
        fs::write(root.join("sem/002.jsonl"), s2).unwrap();
        assert_eq!(run(&["--build".into(), root_s.clone()]), 0);

        let sem_raw = fs::read_to_string(root.join("sem/_manifest.jsonl")).unwrap();
        let sem_lines: Vec<Value> = sem_raw
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(sem_lines.len(), 3);
        assert_eq!(sem_lines[0]["law_id"], "001");
        assert_eq!(sem_lines[0]["rows"], 1);
        assert_eq!(sem_lines[0]["byte_len"], s1.len() as u64);
        assert_eq!(sem_lines[1]["law_id"], "002");
        assert_eq!(sem_lines[1]["rows"], 2);
        assert_eq!(sem_lines[1]["byte_len"], s2.len() as u64);
        assert_eq!(sem_lines[2]["count"], 2);
        assert_eq!(sem_lines[2]["total_rows"], 3);
        assert_eq!(sem_lines[2]["total_bytes"], (s1.len() + s2.len()) as u64);

        let mut expected_merkle = Sha256::new();
        expected_merkle.update(b"klaw-sem-manifest-v1\n");
        for item in &sem_lines[..2] {
            let lid = item["law_id"].as_str().unwrap();
            let sha = item["sem_sha256"].as_str().unwrap();
            let rows = item["rows"].as_u64().unwrap();
            let bl = item["byte_len"].as_u64().unwrap();
            expected_merkle.update(format!("{lid}\t{sha}\t{rows}\t{bl}\n").as_bytes());
        }
        assert_eq!(
            sem_lines[2]["_merkle_root"].as_str().unwrap(),
            sha256_hex(&expected_merkle.finalize())
        );

        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let ext_target = root.join("external_sem.jsonl");
            fs::write(&ext_target, "{\"_meta\":true}\n{\"ext\":1}\n").unwrap();
            symlink(&ext_target, root.join("sem/003.jsonl")).unwrap();
            assert_eq!(run(&["--build".into(), root_s.clone()]), 0);
            let after_link = fs::read_to_string(root.join("sem/_manifest.jsonl")).unwrap();
            assert!(after_link.contains("\"law_id\":\"003\""), "valid symlink jsonl must be included");

            fs::remove_file(&ext_target).unwrap();
            assert_eq!(
                run(&["--build".into(), root_s]),
                1,
                "broken symlink jsonl must fail explicitly instead of silent omission"
            );
        }

        let _ = fs::remove_dir_all(&root);
    }
    fn write_ctx_pkl(path: &Path, ver: &str, entries: &[(&str, serde_json::Value)]) {
        use klaw_pack::{conv, pickle};
        let mut w = pickle::Writer::create(path.to_str().unwrap(), ver).unwrap();
        for (sha, law) in entries {
            let law_pv = conv::law_to_pv(law).unwrap();
            let v = pickle::PV::Tuple(vec![pickle::PV::None, pickle::PV::None, law_pv]);
            w.entry(&pickle::PV::Str(sha.to_string()), &v).unwrap();
        }
        w.finish().unwrap();
    }

    fn ctx_test_root(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("klaw_ctx_{name}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn inv10_issue1063_ctx_pkl_to_pack_strips_dynamic_fields() {
        use klaw_pack::{conv, parse_pack, pyjson};
        let root = ctx_test_root("ok");
        let pkl = root.join("parse_cache.pkl");
        let pack = root.join("parse_ctx_v2");
        let sha1 = "a".repeat(64);
        let sha2 = "b".repeat(64);
        let law1 = serde_json::json!({
            "id": 1, "file": "law1.xml",
            "articles": [{"no": "1", "future": true, "text": "x"}]
        });
        let law2 = serde_json::json!({"id": 2, "file": "law2.xml", "articles": []});
        write_ctx_pkl(&pkl, "ctx-v1", &[(sha1.as_str(), law1.clone()), (sha2.as_str(), law2.clone())]);

        assert_eq!(migrate_ctx_pkl(pkl.to_str().unwrap(), pack.to_str().unwrap(), "ctx-v1"), Ok(2));

        let store = parse_pack::ParsePackStore::new(pack.clone());
        for (sha, law) in [(sha1.as_str(), &law1), (sha2.as_str(), &law2)] {
            let expected = pyjson::std_line(&parse_pack::strip_dynamic_fields(law));
            assert_eq!(store.get(sha).as_deref(), Some(expected.as_slice()), "{sha}");
        }
        // 동적 필드(file, future)가 실제로 제거됐다.
        let got: serde_json::Value =
            serde_json::from_slice(&store.get(sha1.as_str()).unwrap()).unwrap();
        assert!(!got.as_object().unwrap().contains_key("file"));
        assert!(!got["articles"][0].as_object().unwrap().contains_key("future"));
        let _ = conv::pv_to_json;
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn inv03_issue1063_ctx_pkl_version_mismatch_writes_nothing() {
        let root = ctx_test_root("ver");
        let pkl = root.join("parse_cache.pkl");
        let pack = root.join("parse_ctx_v2");
        let sha = "c".repeat(64);
        write_ctx_pkl(&pkl, "ctx-v1", &[(sha.as_str(), serde_json::json!({"id": 3}))]);

        let err = migrate_ctx_pkl(pkl.to_str().unwrap(), pack.to_str().unwrap(), "ctx-v2").unwrap_err();
        assert!(err.contains("버전 불일치"), "{err}");
        assert!(!pack.exists() || fs::read_dir(&pack).unwrap().next().is_none());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn inv07_issue1063_ctx_pkl_rejects_malformed_value() {
        use klaw_pack::pickle;
        let root = ctx_test_root("bad");
        let pkl = root.join("parse_cache.pkl");
        let pack = root.join("parse_ctx_v2");
        let sha = "d".repeat(64);
        let mut w = pickle::Writer::create(pkl.to_str().unwrap(), "ctx-v1").unwrap();
        w.entry(&pickle::PV::Str(sha), &pickle::PV::Str("not-a-tuple".into())).unwrap();
        w.finish().unwrap();

        let err = migrate_ctx_pkl(pkl.to_str().unwrap(), pack.to_str().unwrap(), "ctx-v1").unwrap_err();
        assert!(err.contains("3-튜플"), "{err}");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn inv10_issue1063_ctx_pkl_migration_is_idempotent() {
        use klaw_pack::parse_pack;
        let root = ctx_test_root("idem");
        let pkl = root.join("parse_cache.pkl");
        let pack = root.join("parse_ctx_v2");
        let sha = "e".repeat(64);
        write_ctx_pkl(&pkl, "ctx-v1", &[(sha.as_str(), serde_json::json!({"id": 4, "file": "l.xml"}))]);

        assert_eq!(migrate_ctx_pkl(pkl.to_str().unwrap(), pack.to_str().unwrap(), "ctx-v1"), Ok(1));
        let first = parse_pack::ParsePackStore::new(pack.clone()).get(sha.as_str());
        assert_eq!(migrate_ctx_pkl(pkl.to_str().unwrap(), pack.to_str().unwrap(), "ctx-v1"), Ok(1));
        assert_eq!(parse_pack::ParsePackStore::new(pack.clone()).get(sha.as_str()), first);
        let _ = fs::remove_dir_all(&root);
    }

}

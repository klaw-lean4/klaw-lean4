//! 기존 빌드 산출물(`sem/*.jsonl`, `shards/*.jsonl`)을 재파싱 없이
//! v2 매니페스트(`_manifest.jsonl`)로 무손실 승격하는 도구 (#1018).
//!
//! 사용법: `klaw-tools migrate-cache --build <OUT_DIR>`

use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{BufWriter, Read, Write};
use std::path::Path;

fn sha256_file(path: &Path) -> Result<(u64, String), String> {
    let mut f = File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut h = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        let n = f
            .read(&mut buf)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        if n == 0 {
            break;
        }
        total += n as u64;
        h.update(&buf[..n]);
    }
    let digest = h.finalize();
    let mut hex = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{b:02x}");
    }
    Ok((total, hex))
}

fn write_dir_manifest(dir: &Path) -> Result<usize, String> {
    if !dir.is_dir() {
        return Ok(0);
    }
    let mut names: Vec<String> = Vec::new();
    let rd = fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    for ent in rd {
        let ent = ent.map_err(|e| format!("{}: {e}", dir.display()))?;
        let name = ent.file_name().to_string_lossy().into_owned();
        if !name.ends_with(".jsonl") || name == "_manifest.jsonl" {
            continue;
        }
        let ft = ent
            .file_type()
            .map_err(|e| format!("{}: {e}", ent.path().display()))?;
        if ft.is_file() {
            names.push(name);
        }
    }
    names.sort();

    let manifest_path = dir.join("_manifest.jsonl");
    let tmp_path = dir.join(format!("._manifest.jsonl.{}.tmp", std::process::id()));
    let write_res = (|| -> Result<(), String> {
        let f = File::create(&tmp_path).map_err(|e| format!("{}: {e}", tmp_path.display()))?;
        let mut w = BufWriter::new(f);
        for name in &names {
            let (bytes, sha) = sha256_file(&dir.join(name))?;
            let id = name.strip_suffix(".jsonl").unwrap_or(name);
            let line = serde_json::json!({
                "file": name,
                "id": id,
                "bytes": bytes,
                "sha256": sha,
            });
            writeln!(w, "{line}").map_err(|e| e.to_string())?;
        }
        w.flush().map_err(|e| e.to_string())?;
        Ok(())
    })();
    if let Err(e) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(e);
    }
    fs::rename(&tmp_path, &manifest_path)
        .map_err(|e| format!("rename {}: {e}", manifest_path.display()))?;
    Ok(names.len())
}

pub fn run(args: &[String]) -> i32 {
    if args.first().map(String::as_str) == Some("-h")
        || args.first().map(String::as_str) == Some("--help")
    {
        println!("usage: klaw-tools migrate-cache --build <OUT_DIR>");
        return if args.len() == 1 { 0 } else { 2 };
    }
    let mut build_dir: Option<&str> = None;
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--build" if i + 1 < args.len() => {
                build_dir = Some(&args[i + 1]);
                i += 2;
            }
            _ => {
                eprintln!("usage: klaw-tools migrate-cache --build <OUT_DIR>");
                return 2;
            }
        }
    }
    let Some(root_str) = build_dir else {
        eprintln!("usage: klaw-tools migrate-cache --build <OUT_DIR>");
        return 2;
    };
    let root = Path::new(root_str);
    if !root.is_dir() {
        eprintln!("migrate-cache: 디렉터리가 없음: {root_str}");
        return 2;
    }
    let sem_n = match write_dir_manifest(&root.join("sem")) {
        Ok(n) => n,
        Err(e) => {
            eprintln!("migrate-cache sem FAIL: {e}");
            return 1;
        }
    };
    let shard_n = match write_dir_manifest(&root.join("shards")) {
        Ok(n) => n,
        Err(e) => {
            eprintln!("migrate-cache shards FAIL: {e}");
            return 1;
        }
    };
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
        fs::write(root.join("sem/002.jsonl"), "{\"id\":2}\n").unwrap();
        fs::write(root.join("sem/001.jsonl"), "{\"id\":1}\n").unwrap();
        fs::write(root.join("shards/norms.jsonl"), "{\"n\":1}\n").unwrap();

        let code = run(&["--build".into(), root.to_string_lossy().into_owned()]);
        assert_eq!(code, 0);

        let sem_m = fs::read_to_string(root.join("sem/_manifest.jsonl")).unwrap();
        let lines: Vec<&str> = sem_m.lines().collect();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].contains("\"id\":\"001\""));
        assert!(lines[1].contains("\"id\":\"002\""));

        let shards_m = fs::read_to_string(root.join("shards/_manifest.jsonl")).unwrap();
        assert_eq!(shards_m.lines().count(), 1);
        assert!(shards_m.contains("\"id\":\"norms\""));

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
}

//! 전체 코퍼스 빌드 출력 요약 (`scripts/corpus_summary.py` 포팅, #366).
//!
//! 사용법:
//! - `klaw-tools corpus-summary OUT`
//! - `klaw-tools corpus-summary OUT --export DIR`

use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

const DOCS: &[&str] = klaw_xml::kdocs::KINDS;

fn is_abs_path_boundary(prev: Option<char>, rest_after_slash: &str) -> bool {
    match prev {
        None => true,
        Some(c) if c.is_whitespace() => true,
        Some('=' | '(' | '[' | '"' | '\'' | ',' | ';') => true,
        Some(':') => !rest_after_slash.starts_with('/'),
        _ => false,
    }
}

fn is_path_stop(c: char) -> bool {
    c.is_whitespace() || matches!(c, ',' | ';' | ':' | '"' | '\'' | ')' | ']' | '>')
}

fn is_url_stop(c: char) -> bool {
    c.is_whitespace() || matches!(c, ',' | ';' | '"' | '\'' | ')' | ']' | '>')
}

fn scrub_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut i = 0usize;
    let mut prev: Option<char> = None;
    while i < s.len() {
        let ch = s[i..].chars().next().unwrap();
        let ch_len = ch.len_utf8();
        if ch == ':' && s[i + ch_len..].starts_with("//") {
            let scheme_start = s[..i]
                .rfind(|c: char| !c.is_ascii_alphabetic())
                .map_or(0, |p| p + s[p..].chars().next().unwrap().len_utf8());
            let scheme = &s[scheme_start..i];
            if scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https") {
                let mut end = i + ch_len + 2;
                while end < s.len() {
                    let c = s[end..].chars().next().unwrap();
                    if is_url_stop(c) {
                        break;
                    }
                    end += c.len_utf8();
                }
                out.push_str(&s[i..end]);
                prev = s[i..end].chars().last();
                i = end;
                continue;
            }
            out.push_str("://");
            i += ch_len + 2;
            prev = Some('=');
            continue;
        }
        if ch == '/' && is_abs_path_boundary(prev, &s[i + ch_len..]) {
            let mut end = i + ch_len;
            while end < s.len() {
                let c = s[end..].chars().next().unwrap();
                if is_path_stop(c) {
                    break;
                }
                end += c.len_utf8();
            }
            let token = &s[i..end];
            let trimmed = token.trim_end_matches('/');
            if trimmed.is_empty() {
                out.push_str(token);
            } else {
                let base = trimmed.rsplit('/').next().unwrap_or(trimmed);
                out.push_str(base);
            }
            prev = s[i..end].chars().last();
            i = end;
            continue;
        }
        out.push(ch);
        prev = Some(ch);
        i += ch_len;
    }
    out
}

fn load_json(p: &Path) -> Result<Value, String> {
    let text = fs::read_to_string(p).map_err(|e| format!("{}: {e}", p.display()))?;
    serde_json::from_str(&text).map_err(|e| format!("{}: {e}", p.display()))
}

fn summaries(out: &Path, part: &str) -> Vec<PathBuf> {
    let top = out.join(part).join("summary.json");
    if top.is_file() {
        return vec![top];
    }
    let dir = out.join(part);
    let Ok(rd) = fs::read_dir(&dir) else {
        return vec![];
    };
    let mut found = Vec::new();
    for entry in rd.flatten() {
        let name = entry.file_name();
        let s = name.to_string_lossy();
        let bytes = s.as_bytes();
        if bytes.len() >= 2 && bytes[0] == b'p' && bytes[1..].iter().all(u8::is_ascii_digit) {
            let p = entry.path().join("summary.json");
            if p.is_file() {
                found.push(p);
            }
        }
    }
    found.sort();
    found
}

/// 문자열 속 절대 경로를 마지막 이름만 남긴다(공개 기록에 서버 경로가 남지 않게).
pub fn scrub(v: &Value) -> Value {
    match v {
        Value::Object(m) => {
            let mut out = Map::new();
            for (k, val) in m {
                out.insert(k.clone(), scrub(val));
            }
            Value::Object(out)
        }
        Value::Array(arr) => Value::Array(arr.iter().map(scrub).collect()),
        Value::String(s) => Value::String(scrub_str(s)),
        _ => v.clone(),
    }
}

pub fn report(out: &Path) -> Result<String, String> {
    if !out.is_dir() {
        return Err(format!("빌드 출력 디렉터리가 없음: {}", out.display()));
    }
    let mut lines = Vec::new();
    let st_path = out.join("build_status.json");
    let mut shards = 0usize;
    let mut found_any = false;
    if st_path.is_file() {
        found_any = true;
        let s = load_json(&st_path)?;
        let res = scrub(s.get("result").unwrap_or(&Value::String("?".into())));
        let res_str = res.as_str().map(String::from).unwrap_or_else(|| res.to_string());
        lines.push(format!("- 결과: {res_str}"));
        if let Some(steps) = s.get("steps").and_then(|v| v.as_array()) {
            for x in steps {
                let name = x.get("name").and_then(|v| v.as_str()).unwrap_or("?");
                let secs = x.get("seconds").and_then(|v| v.as_f64()).unwrap_or(0.0);
                let rc = x.get("rc").and_then(|v| v.as_i64()).unwrap_or(0);
                let rc_note = if rc != 0 { format!(", 종료 코드 {rc}") } else { String::new() };
                lines.push(format!("  - {name}: {:.0}분{rc_note}", secs / 60.0));
            }
        }
        shards = s.get("ordin_shards").and_then(|v| v.as_array()).map_or(0, |a| a.len());
    }
    let mut parts: Vec<&str> = vec!["law", "admrul", "ordin"];
    parts.extend_from_slice(DOCS);
    for part in parts {
        let files = summaries(out, part);
        if files.is_empty() && (DOCS.contains(&part) || part == "admrul") {
            continue;
        }
        if files.is_empty() {
            lines.push(format!("- {part}: 결과 없음"));
            continue;
        }
        found_any = true;
        let mut rows = Vec::with_capacity(files.len());
        for f in &files {
            rows.push(load_json(f)?);
        }
        let mut faults: BTreeMap<String, i64> = BTreeMap::new();
        let mut refs_sum: i64 = 0;
        for r in &rows {
            refs_sum += r.get("refs").and_then(|v| v.as_i64()).unwrap_or(0);
            if let Some(fm) = r.get("faults").and_then(|v| v.as_object()) {
                for (k, v) in fm {
                    *faults.entry(k.clone()).or_insert(0) += v.as_i64().unwrap_or(0);
                }
            }
        }
        let laws_n: i64 = if part == "ordin" && shards > 0 {
            rows.iter()
                .filter_map(|r| r.get("laws").and_then(|v| v.as_i64()))
                .max()
                .unwrap_or(0)
        } else {
            rows.iter()
                .filter_map(|r| r.get("laws").and_then(|v| v.as_i64()))
                .sum()
        };
        let note = if part == "ordin" && shards > 0 {
            let completed_shards = if rows.len() == 1 {
                rows[0]
                    .get("shards")
                    .and_then(|v| v.as_array())
                    .map(|a| a.len())
                    .unwrap_or(1)
            } else {
                rows.len()
            };
            let partial = if completed_shards < shards { ", 일부만" } else { "" };
            format!(" (조각 {completed_shards}/{shards}개{partial}, 법령 수는 문맥 포함)")
        } else {
            String::new()
        };
        let f_str = faults.iter().map(|(k, v)| format!("{k} {v}")).collect::<Vec<_>>().join(", ");
        lines.push(format!("- {part}{note}: 법령 {laws_n}, 인용 {refs_sum}, 진단 {f_str}"));
    }
    if !found_any {
        return Err(format!("요약할 빌드 결과가 없음: {}", out.display()));
    }
    Ok(lines.join("\n"))
}

pub fn export(out: &Path, dest: &Path) -> Result<(), String> {
    if !out.is_dir() {
        return Err(format!("빌드 출력 디렉터리가 없음: {}", out.display()));
    }
    let mut files = Vec::new();
    let st = out.join("build_status.json");
    if st.is_file() {
        files.push(st);
    }
    let mut parts: Vec<&str> = vec!["law", "admrul", "ordin"];
    parts.extend_from_slice(DOCS);
    for part in parts {
        files.extend(summaries(out, part));
    }
    if files.is_empty() {
        return Err(format!("내보낼 빌드 요약이 없음: {}", out.display()));
    }
    for f in files {
        let rel = f.strip_prefix(out).map_err(|e| e.to_string())?;
        let target = dest.join(rel);
        if let Some(p) = target.parent() {
            fs::create_dir_all(p).map_err(|e| e.to_string())?;
        }
        let v = scrub(&load_json(&f)?);
        let text = serde_json::to_string_pretty(&v).map_err(|e| e.to_string())?;
        fs::write(&target, text).map_err(|e| e.to_string())?;
    }
    Ok(())
}

pub fn run(args: &[String]) -> i32 {
    let mut out_dir: Option<String> = None;
    let mut export_dir: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--export" => {
                if i + 1 < args.len() {
                    export_dir = Some(args[i + 1].clone());
                    i += 2;
                } else {
                    eprintln!("--export 옵션 뒤에 디렉터리 경로가 필요합니다.");
                    return 2;
                }
            }
            "-h" | "--help" => {
                eprintln!("usage: klaw-tools corpus-summary OUT [--export DIR]");
                return 0;
            }
            s if !s.starts_with('-') && out_dir.is_none() => {
                out_dir = Some(s.to_string());
                i += 1;
            }
            other => {
                eprintln!("알 수 없는 인자: {other}");
                return 2;
            }
        }
    }
    let Some(out) = out_dir else {
        eprintln!("usage: klaw-tools corpus-summary OUT [--export DIR]");
        return 2;
    };
    let out_p = Path::new(&out);
    if let Some(dest) = export_dir {
        match export(out_p, Path::new(&dest)) {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("corpus-summary export 실패: {e}");
                1
            }
        }
    } else {
        match report(out_p) {
            Ok(s) => {
                println!("{s}");
                0
            }
            Err(e) => {
                eprintln!("corpus-summary 실패: {e}");
                1
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn scrub_strips_absolute_paths_and_report_aggregates_shards() {
        let scrubbed = scrub(&json!({
            "path": "/tmp/foo/bar/snap.xml",
            "inline": "failed at /var/tmp/run/out/law, rc=1",
            "flag": "--out=/opt/klaw/build/",
            "fault": "A/danglingArticle",
            "ratio": "1/4",
            "shard": "조각 2/2개",
            "rel": "ordin/p00/summary.json",
            "url": "https://www.law.go.kr/DRF/lawSearch.do",
            "port_url": "http://example.com:8080/api/v1",
            "file_url": "file:///var/tmp/secret/snap.xml",
            "path_env": "PATH=/usr/local/bin:/opt/klaw/bin;",
            "div": "10 / 20",
            "ok": "plain"
        }));
        assert_eq!(scrubbed["path"], "snap.xml");
        assert_eq!(scrubbed["inline"], "failed at law, rc=1");
        assert_eq!(scrubbed["flag"], "--out=build");
        assert_eq!(scrubbed["fault"], "A/danglingArticle");
        assert_eq!(scrubbed["ratio"], "1/4");
        assert_eq!(scrubbed["shard"], "조각 2/2개");
        assert_eq!(scrubbed["rel"], "ordin/p00/summary.json");
        assert_eq!(scrubbed["url"], "https://www.law.go.kr/DRF/lawSearch.do");
        assert_eq!(scrubbed["port_url"], "http://example.com:8080/api/v1");
        assert_eq!(scrubbed["file_url"], "file://snap.xml");
        assert_eq!(scrubbed["path_env"], "PATH=bin:bin;");
        assert_eq!(scrubbed["div"], "10 / 20");
        assert_eq!(scrubbed["ok"], "plain");

        let dir = std::env::temp_dir().join(format!("klaw_cs_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("law")).unwrap();
        fs::create_dir_all(dir.join("ordin/p00")).unwrap();
        fs::create_dir_all(dir.join("ordin/p01")).unwrap();
        fs::write(
            dir.join("build_status.json"),
            r#"{"result":"ok","ordin_shards":["p00","p01"],"steps":[{"name":"law","seconds":120,"rc":0}]}"#,
        ).unwrap();
        fs::write(dir.join("law/summary.json"), r#"{"laws":10,"refs":5,"faults":{"A":1}}"#).unwrap();
        fs::write(dir.join("ordin/p00/summary.json"), r#"{"laws":20,"refs":3,"faults":{"B":2}}"#).unwrap();
        fs::write(dir.join("ordin/p01/summary.json"), r#"{"laws":20,"refs":4,"faults":{"B":1,"C":3}}"#).unwrap();

        let txt = report(&dir).unwrap();
        assert!(txt.contains("- 결과: ok"));
        assert!(txt.contains("- law: 법령 10, 인용 5, 진단 A 1"));
        assert!(txt.contains("- ordin (조각 2/2개, 법령 수는 문맥 포함): 법령 20, 인용 7, 진단 B 3, C 3"));

        // 병합된 ordin/summary.json 이 있어도 완료 조각 수를 오판하지 않는다.
        fs::write(
            dir.join("ordin/summary.json"),
            r#"{"laws":20,"refs":7,"faults":{"B":3,"C":3},"shards":["p00","p01"]}"#,
        ).unwrap();
        let merged_txt = report(&dir).unwrap();
        assert!(merged_txt.contains("- ordin (조각 2/2개, 법령 수는 문맥 포함): 법령 20, 인용 7, 진단 B 3, C 3"));
        assert!(!merged_txt.contains("일부만"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn report_and_export_include_three_digit_shards() {
        let dir = std::env::temp_dir().join(format!("klaw_cs_p100_{}", std::process::id()));
        let exp = std::env::temp_dir().join(format!("klaw_cs_p100_exp_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&exp);
        fs::create_dir_all(dir.join("ordin/p00")).unwrap();
        fs::create_dir_all(dir.join("ordin/p100")).unwrap();
        fs::write(
            dir.join("ordin/p00/summary.json"),
            r#"{"laws":10,"refs":2,"faults":{"A":1}}"#,
        )
        .unwrap();
        fs::write(
            dir.join("ordin/p100/summary.json"),
            r#"{"laws":7,"refs":5,"faults":{"A":2,"B":1}}"#,
        )
        .unwrap();

        let txt = report(&dir).unwrap();
        assert!(txt.contains("- ordin: 법령 17, 인용 7, 진단 A 3, B 1"), "{txt}");

        export(&dir, &exp).unwrap();
        assert!(exp.join("ordin/p00/summary.json").is_file());
        assert!(exp.join("ordin/p100/summary.json").is_file());

        // build_status.json 에 ordin_shards 가 기록된 문맥 포함 샤드 출력에서도 p100 을 누락하지 않는다.
        fs::write(
            dir.join("build_status.json"),
            r#"{"result":"ok","ordin_shards":["p00","p100"],"steps":[]}"#,
        )
        .unwrap();
        fs::write(
            dir.join("ordin/p00/summary.json"),
            r#"{"laws":20,"refs":2,"faults":{"A":1}}"#,
        )
        .unwrap();
        fs::write(
            dir.join("ordin/p100/summary.json"),
            r#"{"laws":20,"refs":5,"faults":{"A":2,"B":1}}"#,
        )
        .unwrap();
        let txt_with_status = report(&dir).unwrap();
        assert!(
            txt_with_status.contains("- ordin (조각 2/2개, 법령 수는 문맥 포함): 법령 20, 인용 7, 진단 A 3, B 1"),
            "{txt_with_status}"
        );

        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&exp);
    }

    #[test]
    fn export_rejects_missing_or_empty_build_output() {
        let root = std::env::temp_dir().join(format!("klaw_cs_export_missing_{}", std::process::id()));
        let dest = root.join("dest");
        let _ = fs::remove_dir_all(&root);
        assert!(export(&root.join("missing"), &dest).is_err());
        assert!(report(&root.join("missing")).is_err());
        assert_eq!(run(&[root.join("missing").to_string_lossy().into_owned()]), 1);
        assert!(!dest.exists());
        fs::create_dir_all(root.join("empty")).unwrap();
        assert!(export(&root.join("empty"), &dest).is_err());
        assert!(report(&root.join("empty")).is_err());
        assert!(!dest.exists());

        // admrul 요약이 report 및 --export 양쪽에 포함돼야 한다 (#665).
        let with_adm = root.join("with_admrul");
        fs::create_dir_all(with_adm.join("admrul")).unwrap();
        fs::write(
            with_adm.join("admrul/summary.json"),
            r#"{"laws":12,"refs":34,"faults":{"M":5}}"#,
        )
        .unwrap();
        let rep = report(&with_adm).unwrap();
        assert!(rep.contains("- admrul: 법령 12, 인용 34, 진단 M 5"), "{rep}");
        export(&with_adm, &dest).unwrap();
        assert!(dest.join("admrul/summary.json").is_file());

        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn fetch_all_sh_forwards_targets_env_and_positional_args() {
        use std::os::unix::fs::PermissionsExt;
        use std::process::Command;

        let repo_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let tmp = std::env::temp_dir().join(format!("klaw_fetch_wrap_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let fetch_dir = tmp.join("scripts/fetch");
        let bin_dir = tmp.join("rust/target/release");
        fs::create_dir_all(&fetch_dir).unwrap();
        fs::create_dir_all(&bin_dir).unwrap();

        for name in ["fetch_all.sh", "fetch_all_rs.sh"] {
            let src = fs::read_to_string(repo_root.join("scripts/fetch").join(name)).unwrap();
            fs::write(fetch_dir.join(name), src.replace("\r\n", "\n")).unwrap();
        }
        let stub = bin_dir.join("klaw-fetch");
        fs::write(&stub, "#!/usr/bin/env bash\nprintf 'ARG:%s\\n' \"$@\"\n").unwrap();
        fs::set_permissions(&stub, fs::Permissions::from_mode(0o755)).unwrap();

        let out = Command::new("bash")
            .arg(fetch_dir.join("fetch_all.sh"))
            .args(["snap/2026-12-15", "3.5", "2"])
            .env("KLAW_OC", "test_secret_key")
            .env("KLAW_FETCH_TARGETS", "law  admrul, ordin ")
            .output()
            .unwrap();
        assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(stdout.contains("ARG:--snapshot\nARG:snap/2026-12-15\n"), "{stdout}");
        assert!(stdout.contains("ARG:--rps\nARG:3.5\nARG:--workers\nARG:2\n"), "{stdout}");
        assert!(stdout.contains("ARG:--targets\nARG:law,admrul,ordin\n"), "{stdout}");
        assert!(stdout.contains("ARG:--include-nts\n"), "default should enable --include-nts: {stdout}");
        assert!(!stdout.contains("test_secret_key"), "OC leaked in argv: {stdout}");

        let out_default = Command::new("bash")
            .arg(fetch_dir.join("fetch_all.sh"))
            .args(["--oc", "test_secret_key", "snap/2026-12-15"])
            .env_remove("KLAW_FETCH_TARGETS")
            .output()
            .unwrap();
        assert!(out_default.status.success());
        let stdout_def = String::from_utf8_lossy(&out_default.stdout);
        assert!(stdout_def.contains("ARG:--tier\nARG:all\n"), "{stdout_def}");
        assert!(stdout_def.contains("ARG:--include-nts\n"), "{stdout_def}");
        assert!(!stdout_def.contains("test_secret_key"), "OC leaked in argv: {stdout_def}");

        let out_no_nts = Command::new("bash")
            .arg(fetch_dir.join("fetch_all.sh"))
            .args(["--oc", "test_secret_key", "--no-nts", "snap/2026-12-15"])
            .env_remove("KLAW_FETCH_TARGETS")
            .output()
            .unwrap();
        assert!(out_no_nts.status.success());
        let stdout_no_nts = String::from_utf8_lossy(&out_no_nts.stdout);
        assert!(!stdout_no_nts.contains("ARG:--include-nts\n"), "{stdout_no_nts}");

        let _ = fs::remove_dir_all(&tmp);
    }
}

//! 프로젝트 사이트(site/) 생성 파일 추출기 (`scripts/site_data.py` Rust 포팅, #216, #366).
//!
//! - `klaw-tools site-data [--root DIR] [--commit SHA] [--check]`

use regex::{Captures, Regex};
use serde_json::json;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const REPO_URL: &str = "https://github.com/klaw-lean4/klaw-lean4";
const RAW_BASE_URL: &str = "https://raw.githubusercontent.com/klaw-lean4/klaw-lean4/main";

fn parse_num(cell: &str) -> Option<u64> {
    let re = Regex::new(r"^\s*([\d,]+)").unwrap();
    let m = re.captures(cell)?;
    m[1].replace(',', "").parse::<u64>().ok()
}

fn fmt_commas(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().rev().enumerate() {
        if i > 0 && i % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out.chars().rev().collect()
}

fn parse_table(lines: &[&str]) -> Result<(Vec<String>, Vec<Vec<String>>), String> {
    let mut rows: Vec<&str> = Vec::new();
    for ln in lines {
        if ln.trim_start().starts_with('|') {
            rows.push(ln);
        } else if !rows.is_empty() {
            break;
        }
    }
    if rows.len() < 3 {
        return Err("코퍼스 보고 블록에 표가 없음".into());
    }
    let split = |ln: &str| -> Vec<String> {
        ln.trim()
            .trim_matches('|')
            .split('|')
            .map(|c| c.trim().to_string())
            .collect()
    };
    let header = split(rows[0]);
    let mut body = Vec::new();
    for r in &rows[2..] {
        let cols = split(r);
        if cols.len() != header.len() {
            return Err(format!("표의 열 수가 다름: {}", cols.first().cloned().unwrap_or_default()));
        }
        body.push(cols);
    }
    Ok((header, body))
}

fn rel_to_github(md: &str, root: Option<&Path>) -> String {
    let re = Regex::new(r#"(!?\[[^\]]*\])\(([^)\s]+)((?:\s+(?:"[^"]*"|'[^']*'))?)\)"#).unwrap();
    re.replace_all(md, |caps: &Captures| {
        let prefix = &caps[1];
        let target = &caps[2];
        let title = &caps[3];
        if target.starts_with("http://")
            || target.starts_with("https://")
            || target.starts_with("mailto:")
            || target.starts_with('#')
        {
            caps[0].to_string()
        } else {
            let trimmed = target.trim_start_matches("./");
            if prefix.starts_with('!') {
                format!("{prefix}({RAW_BASE_URL}/{trimmed}{title})")
            } else {
                let rel_no_frag = trimmed.split('#').next().unwrap_or(trimmed);
                let is_dir = trimmed.ends_with('/')
                    || root.is_some_and(|r| !rel_no_frag.is_empty() && r.join(rel_no_frag).is_dir());
                let kind = if is_dir { "tree" } else { "blob" };
                format!("{prefix}({REPO_URL}/{kind}/main/{trimmed}{title})")
            }
        }
    })
    .into_owned()
}

fn wrap_raw(md: &str) -> String {
    format!("{{% raw %}}\n{}\n{{% endraw %}}\n", md.replace("{% endraw %}", ""))
}

struct CorpusData {
    header: Vec<String>,
    rows: Vec<Vec<String>>,
    note: String,
    snapshot: Option<String>,
    reanalyzed: Option<String>,
    totals: [(&'static str, Option<u64>); 5],
}

fn parse_corpus(readme: &str) -> Result<CorpusData, String> {
    let block_re = Regex::new(
        r"(?s)<!-- AUTO_CORPUS_REPORT_START -->(.*?)<!-- AUTO_CORPUS_REPORT_END -->",
    )
    .unwrap();
    let Some(caps) = block_re.captures(readme) else {
        return Err("README.md 에 AUTO_CORPUS_REPORT 블록이 없음".into());
    };
    let block = caps[1].trim_matches('\n');
    let lines: Vec<&str> = block.lines().collect();
    let (header, rows) = parse_table(&lines)?;
    let last_tbl = lines
        .iter()
        .enumerate()
        .filter(|(_, ln)| ln.trim_start().starts_with('|'))
        .map(|(i, _)| i)
        .max()
        .unwrap_or(0);
    let note = lines[last_tbl + 1..]
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ");

    let snap_re = Regex::new(r"입력 스냅샷:\s*\*\*(\d{4}-\d{2}-\d{2})\*\*").unwrap();
    let rean_re = Regex::new(r"코퍼스 재분석 완료:\s*\*\*(\d{4}-\d{2}-\d{2})\*\*").unwrap();
    let snapshot = snap_re.captures(block).map(|c| c[1].to_string());
    let reanalyzed = rean_re.captures(block).map(|c| c[1].to_string());

    let col: HashMap<&str, usize> = header
        .iter()
        .enumerate()
        .map(|(i, h)| (h.as_str(), i))
        .collect();
    let total = |prefix: &str| -> Option<u64> {
        let idx = col.iter().find(|(h, _)| h.starts_with(prefix)).map(|(_, &i)| i)?;
        let sum: u64 = rows.iter().filter_map(|r| parse_num(&r[idx])).sum();
        Some(sum)
    };

    Ok(CorpusData {
        header: header.clone(),
        rows: rows.clone(),
        note,
        snapshot,
        reanalyzed,
        totals: [
            ("laws", total("법령")),
            ("valid_refs", total("유효 인용")),
            ("roundtrip", total("원문 왕복")),
            ("ir", total("IR 파싱")),
            ("audited", total("Lean 감사")),
        ],
    })
}

fn fence_delim(line: &str) -> Option<(char, usize)> {
    let trimmed = line.trim_start();
    let ch = trimmed.chars().next()?;
    if ch != '`' && ch != '~' {
        return None;
    }
    let count = trimmed.chars().take_while(|&c| c == ch).count();
    if count >= 3 {
        Some((ch, count))
    } else {
        None
    }
}

fn transform_changelog(text: &str, root: Option<&Path>) -> String {
    let heading_re = Regex::new(r"^(#{2,5}) ").unwrap();
    // 코드블록 외부의 첫 `## ` 절부터 추출한다.
    let lines: Vec<&str> = text.split('\n').collect();
    let mut start_idx = 0usize;
    let mut in_fence: Option<(char, usize)> = None;
    for (i, line) in lines.iter().enumerate() {
        if let Some((fch, fcnt)) = in_fence {
            if let Some((ch, cnt)) = fence_delim(line) {
                if ch == fch && cnt >= fcnt && line.trim().chars().all(|c| c == ch) {
                    in_fence = None;
                }
            }
            continue;
        }
        if let Some(d) = fence_delim(line) {
            in_fence = Some(d);
            continue;
        }
        if line.starts_with("## ") {
            start_idx = i;
            break;
        }
    }

    let mut out = Vec::with_capacity(lines.len().saturating_sub(start_idx));
    let mut fence: Option<(char, usize)> = None;
    for line in &lines[start_idx..] {
        if let Some((fch, fcnt)) = fence {
            if let Some((ch, cnt)) = fence_delim(line) {
                if ch == fch && cnt >= fcnt && line.trim().chars().all(|c| c == ch) {
                    fence = None;
                }
            }
            out.push((*line).to_string());
            continue;
        }
        if let Some(d) = fence_delim(line) {
            fence = Some(d);
            out.push((*line).to_string());
            continue;
        }
        let shifted = heading_re.replace(line, "#$1 ");
        out.push(rel_to_github(&shifted, root));
    }
    out.join("\n")
}

fn head_commit(root: &Path) -> String {
    Command::new("git")
        .args(["-C", &root.to_string_lossy(), "rev-parse", "HEAD"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default()
}

pub fn run(args: &[String]) -> i32 {
    let mut root = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let mut commit = String::new();
    let mut check_only = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--root" => {
                i += 1;
                if let Some(s) = args.get(i) {
                    root = PathBuf::from(s);
                }
            }
            "--commit" => {
                i += 1;
                if let Some(s) = args.get(i) {
                    commit = s.clone();
                }
            }
            "--check" => check_only = true,
            "-h" | "--help" => {
                eprintln!("usage: klaw-tools site-data [--root DIR] [--commit SHA] [--check]");
                return 0;
            }
            other => {
                eprintln!("알 수 없는 인자: {other}");
                return 2;
            }
        }
        i += 1;
    }

    let readme = match fs::read_to_string(root.join("README.md")) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("README.md 읽기 실패: {e}");
            return 1;
        }
    };
    let corpus = match parse_corpus(&readme) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("site-data 실패: {e}");
            return 1;
        }
    };
    let bd_re = Regex::new(r"<!-- AUTO_BUILD_DATE -->(.*?)<!-- /AUTO_BUILD_DATE -->").unwrap();
    let check_date = bd_re.captures(&readme).map(|c| c[1].trim().to_string());
    let version = match fs::read_to_string(root.join("VERSION")) {
        Ok(s) if !s.trim().is_empty() => s.trim().to_string(),
        Ok(_) => {
            eprintln!("VERSION 파일이 비어 있습니다");
            return 1;
        }
        Err(e) => {
            eprintln!("VERSION 읽기 실패: {e}");
            return 1;
        }
    };
    let commit_sha = if commit.is_empty() {
        head_commit(&root)
    } else {
        commit
    };
    if commit_sha.trim().is_empty() {
        eprintln!("커밋 SHA 를 확인할 수 없습니다 (--commit 지정 또는 git 저장소 필요)");
        return 1;
    }

    let mut totals_map = serde_json::Map::new();
    let mut totals_fmt = serde_json::Map::new();
    for (k, v) in corpus.totals {
        let Some(n) = v else {
            eprintln!("README.md AUTO_CORPUS_REPORT 표에 필수 집계 열이 없습니다: {k}");
            return 1;
        };
        totals_map.insert(k.into(), json!(n));
        totals_fmt.insert(k.into(), json!(fmt_commas(n)));
    }
    let meta = json!({
        "version": version,
        "snapshot": corpus.snapshot,
        "reanalyzed": corpus.reanalyzed,
        "check_date": check_date,
        "commit": commit_sha,
        "totals": totals_map,
        "totals_fmt": totals_fmt,
    });

    let changelog_src = match fs::read_to_string(root.join("CHANGELOG.md")) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("CHANGELOG.md 읽기 실패: {e}");
            return 1;
        }
    };
    let log = transform_changelog(&changelog_src, Some(&root));
    let corpus_json = json!({
        "header": corpus.header,
        "rows": corpus.rows,
        "note": corpus.note,
    });

    let meta_str = serde_json::to_string_pretty(&meta).unwrap();
    let corpus_str = serde_json::to_string_pretty(&corpus_json).unwrap();
    let note_str = wrap_raw(&corpus.note);
    let log_str = wrap_raw(&log);

    let site = root.join("site");
    let data = site.join("_data/generated");
    let inc = site.join("_includes/generated");
    let img = site.join("assets/img");

    let expected_files = [
        (data.join("meta.json"), meta_str.as_str()),
        (data.join("corpus.json"), corpus_str.as_str()),
        (inc.join("corpus-note.md"), note_str.as_str()),
        (inc.join("changelog.md"), log_str.as_str()),
    ];

    if check_only {
        let mut mismatches = Vec::new();
        for (path, expected) in &expected_files {
            match fs::read_to_string(path) {
                Ok(actual) if actual == *expected => {}
                Ok(_) => mismatches.push(format!("불일치: {}", path.display())),
                Err(e) => mismatches.push(format!("누락/읽기 실패 ({}): {e}", path.display())),
            }
        }
        if !mismatches.is_empty() {
            for m in &mismatches {
                eprintln!("site-data --check 실패: {m}");
            }
            return 1;
        }
        println!("{meta_str}");
        return 0;
    }

    for d in [&data, &inc, &img] {
        if let Err(e) = fs::create_dir_all(d) {
            eprintln!("디렉터리 생성 실패 ({}): {e}", d.display());
            return 1;
        }
    }
    for (path, content) in &expected_files {
        if let Err(e) = fs::write(path, content) {
            eprintln!("{} 쓰기 실패: {e}", path.display());
            return 1;
        }
    }
    for svg in ["logo.svg", "banner-light.svg", "banner-dark.svg"] {
        let src = root.join("assets").join(svg);
        if src.exists() {
            let _ = fs::copy(&src, img.join(svg));
        }
    }
    let laws_str = corpus.totals[0]
        .1
        .map(fmt_commas)
        .unwrap_or_else(|| "?".into());
    println!(
        "site_data: 코드 v{}, 스냅샷 {}, 법령 {}",
        meta["version"].as_str().unwrap_or(""),
        meta["snapshot"].as_str().unwrap_or("None"),
        laws_str
    );
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fmt_commas_and_rel_links() {
        assert_eq!(fmt_commas(1234567), "1,234,567");
        assert_eq!(
            rel_to_github(
                "보기 [문서](docs/RIGOR.md), [커널](lean/), ![배너](assets/banner-light.svg), [외부](https://example.com)",
                None,
            ),
            format!(
                "보기 [문서]({REPO_URL}/blob/main/docs/RIGOR.md), [커널]({REPO_URL}/tree/main/lean/), ![배너]({RAW_BASE_URL}/assets/banner-light.svg), [외부](https://example.com)"
            )
        );
    }

    #[test]
    fn transform_changelog_preserves_fenced_code_comments() {
        let md = "# Changelog\n\n## [1.0.0] - 2026-01-01\n\n```sh\n## keep this comment\n```\n\n### 변경\n- [커널](lean/) ![로고](assets/logo.svg)\n";
        let out = transform_changelog(md, None);
        assert!(out.contains("### [1.0.0] - 2026-01-01"), "{out}");
        assert!(out.contains("\n## keep this comment\n"), "{out}");
        assert!(out.contains("#### 변경"), "{out}");
        assert!(out.contains(&format!("({REPO_URL}/tree/main/lean/)")), "{out}");
        assert!(out.contains(&format!("({RAW_BASE_URL}/assets/logo.svg)")), "{out}");
    }

    #[test]
    fn check_mode_verifies_generated_files_and_required_meta() {
        let dir = std::env::temp_dir().join(format!("klaw_site_data_659_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let readme = "\
<!-- AUTO_BUILD_DATE -->2026-12-16<!-- /AUTO_BUILD_DATE -->
<!-- AUTO_CORPUS_REPORT_START -->
입력 스냅샷: **2026-12-14** · 코퍼스 재분석 완료: **2026-12-16**

| 구분 | 법령 | 유효 인용 | 원문 왕복 | IR 파싱 | Lean 감사 |
|---|---:|---:|---:|---:|---:|
| 법률 | 10 | 20 | 30 | 40 | 50 |
<!-- AUTO_CORPUS_REPORT_END -->
";
        fs::write(dir.join("README.md"), readme).unwrap();
        fs::write(dir.join("CHANGELOG.md"), "# Changelog\n\n## [1.0.0]\n- ok\n").unwrap();
        let root_s = dir.to_string_lossy().into_owned();

        // VERSION 없으면 실패해야 한다.
        assert_eq!(run(&["--root".into(), root_s.clone(), "--commit".into(), "abc1234".into(), "--check".into()]), 1);

        fs::write(dir.join("VERSION"), "1.0.0\n").unwrap();
        // commit 없으면 (비 git 디렉터리) 실패해야 한다.
        assert_eq!(run(&["--root".into(), root_s.clone(), "--check".into()]), 1);
        // 산출물이 디스크에 없으면 --check 실패해야 한다.
        assert_eq!(run(&["--root".into(), root_s.clone(), "--commit".into(), "abc1234".into(), "--check".into()]), 1);

        // 생성 후 --check 통과
        assert_eq!(run(&["--root".into(), root_s.clone(), "--commit".into(), "abc1234".into()]), 0);
        assert_eq!(run(&["--root".into(), root_s.clone(), "--commit".into(), "abc1234".into(), "--check".into()]), 0);

        // 산출물 변조 시 --check 실패
        fs::write(dir.join("site/_data/generated/meta.json"), "{}\n").unwrap();
        assert_eq!(run(&["--root".into(), root_s.clone(), "--commit".into(), "abc1234".into(), "--check".into()]), 1);

        // 필수 표 열 누락 시 실패
        fs::write(dir.join("README.md"), readme.replace("Lean 감사", "기타")).unwrap();
        assert_eq!(run(&["--root".into(), root_s, "--commit".into(), "abc1234".into()]), 1);

        let _ = fs::remove_dir_all(&dir);
    }
}

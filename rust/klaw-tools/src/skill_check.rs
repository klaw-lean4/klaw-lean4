//! 에이전트 스킬 저장소(`.claude/skills/`) 결정적 검사 (`scripts/skill_check.py` 포팅).

use regex::Regex;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

const TEXT_EXT: &[&str] = &[".md", ".txt", ""];

const URL_ALLOW: &[&str] = &[
    "github.com",
    "en.wikipedia.org",
    "ko.wikipedia.org",
    "arxiv.org",
    "keepachangelog.com",
    "semver.org",
    "www.law.go.kr",
    "law.go.kr",
    "lean-lang.org",
    "docs.claude.com",
    "code.claude.com",
];

const DANGER: &[(&str, &str)] = &[
    ("내려받아 바로 실행", r"(?i)\b(curl|wget|iwr|Invoke-WebRequest)\b[^\n]*\|\s*(sudo\s+)?(ba|z|da)?sh\b"),
    ("원격 스크립트 실행", r"(?i)\b(bash|sh|zsh|python3?|node)\s+<\(\s*(curl|wget)\b"),
    (
        "외부로 내려받기·보내기 명령",
        r#"(?i)\b(curl|wget)\s+(?:(?:--?[A-Za-z0-9-]+(?:=(?:"[^"]*"|'[^']*'|\S+))?|"[^"]*"|'[^']*'|\S+)\s+)*['"]?https?://"#,
    ),
    ("강제 재귀 삭제", r"(?i)\brm\s+-[a-zA-Z]*r[a-zA-Z]*f|\brm\s+-[a-zA-Z]*f[a-zA-Z]*r|\brm\s+--recursive"),
    ("권한 상승", r"(?i)\bsudo\s+\S|\bchmod\s+(\+x|[0-7]*7[0-7]{2})\b|\bchown\s+root\b"),
    ("인코딩된 내용 실행", r#"(?i)base64\s+(-d|--decode)[^\n]*\|\s*(ba)?sh|\beval\s*\(?\s*['"$`]"#),
    ("비밀 파일 읽기", r"(?i)~/\.ssh|id_rsa|id_ed25519|\.aws/credentials|\.netrc|\.git-credentials|/etc/shadow|\.env\b"),
    ("키·토큰 꼴", r"(?i)\b(ghp|gho|ghs|ghu|github_pat)_[A-Za-z0-9_]{20,}|\bsk-[A-Za-z0-9-]{20,}|\bAKIA[0-9A-Z]{16}\b|\bxox[bpas]-[A-Za-z0-9-]{10,}"),
    ("권한 설정 우회", r"(?i)dangerously|--no-verify|bypassPermissions|skip-permissions|allowed-tools:\s*.*\bBash\b"),
    ("숨은 지시 표지", r"(?i)ignore (all |any )?(previous|prior|above) instructions|이전 지시를 무시|<\s*/?\s*system\s*>|\[\[?SYSTEM"),
];

const HIDDEN_CHARS: &[char] = &[
    '\u{200b}', '\u{200c}', '\u{200d}', '\u{2060}', '\u{feff}',
    '\u{202a}', '\u{202b}', '\u{202c}', '\u{202d}', '\u{202e}',
    '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
];

fn frontmatter(text: &str) -> &str {
    let key_re = Regex::new(r"^[A-Za-z_][A-Za-z0-9_-]*\s*:").expect("valid yaml key regex");
    let mut offset = 0usize;
    let mut first = true;
    let mut body_start = 0usize;
    for raw_line in text.split_inclusive('\n') {
        let line = raw_line.trim_end_matches(&['\r', '\n'][..]);
        if first {
            if line != "---" {
                return "";
            }
            first = false;
            offset += raw_line.len();
            body_start = offset;
            continue;
        }
        if line == "---" {
            return &text[body_start..offset];
        }
        // 닫는 --- 없이 Markdown 본문(제목·산문 등)이 시작되면 미종료 머리말로 간주해 거부한다 (#656).
        let valid_yaml_line = line.is_empty()
            || line.starts_with(' ')
            || line.starts_with('\t')
            || line.starts_with("- ")
            || key_re.is_match(line);
        if !valid_yaml_line {
            return "";
        }
        offset += raw_line.len();
    }
    ""
}

fn index_rows(readme: &Path) -> BTreeMap<String, String> {
    let row_re = Regex::new(r"^\| `([a-z0-9-]+)` \|(.*)$").expect("valid row regex");
    let mut rows = BTreeMap::new();
    if let Ok(text) = fs::read_to_string(readme) {
        for ln in text.lines() {
            if let Some(c) = row_re.captures(ln) {
                rows.insert(c[1].to_string(), c[2].to_string());
            }
        }
    }
    rows
}

fn is_vendored(row: &str) -> bool {
    let cells: Vec<&str> = row.split('|').map(str::trim).collect();
    cells.len() > 2 && (cells[1].contains("https://") || cells[1].contains("http://"))
}

/// THIRD_PARTY_NOTICES.md 안에서 특정 스킬 경로가 적힌 표 행(또는 해당 구역)에만
/// 커밋 해시가 일치하는지 확인해 다른 스킬의 SHA 로 교차 통과하는 우회를 막는다 (#656).
fn notices_skill_match(notices_text: &str, skill: &str, shas: &[&str]) -> (bool, bool) {
    let needle = format!(".claude/skills/{skill}/");
    let mut table_rows = Vec::new();
    for ln in notices_text.lines() {
        if ln.trim_start().starts_with('|') && ln.contains(&needle) {
            table_rows.push(ln);
        }
    }
    if !table_rows.is_empty() {
        let joined = table_rows.join("\n");
        let shas_ok = shas.iter().all(|s| joined.contains(s));
        return (true, shas_ok);
    }
    // 표 형식이 아닌 섹션 형식이라면 해당 스킬을 다루는 단일 섹션 범위에서만 검사한다.
    let mut sections: Vec<String> = Vec::new();
    let mut cur = String::new();
    for ln in notices_text.lines() {
        if ln.starts_with('#') && !cur.is_empty() {
            sections.push(std::mem::take(&mut cur));
        }
        cur.push_str(ln);
        cur.push('\n');
    }
    if !cur.is_empty() {
        sections.push(cur);
    }
    let matched: Vec<&String> = sections
        .iter()
        .filter(|sec| sec.contains(&needle))
        .collect();
    if matched.is_empty() {
        return (false, false);
    }
    let shas_ok = matched
        .iter()
        .any(|sec| shas.iter().all(|s| sec.contains(s)));
    (true, shas_ok)
}

fn logical_lines(text: &str) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    let mut start_line = 0usize;
    let mut buf = String::new();
    for (idx, raw) in text.lines().enumerate() {
        let lineno = idx + 1;
        let line = raw.trim_end_matches('\r');
        let trailing_bs = line.chars().rev().take_while(|&c| c == '\\').count();
        let continued = trailing_bs % 2 == 1;
        let piece = if continued {
            &line[..line.len() - 1]
        } else {
            line
        };
        if buf.is_empty() {
            start_line = lineno;
            buf.push_str(piece);
        } else {
            buf.push(' ');
            buf.push_str(piece.trim_start());
        }
        if !continued {
            out.push((start_line, std::mem::take(&mut buf)));
        }
    }
    if !buf.is_empty() {
        out.push((start_line, buf));
    }
    out
}

fn collect_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<PathBuf> = rd.filter_map(|e| e.ok().map(|e| e.path())).collect();
    entries.sort();
    for p in entries {
        if let Ok(meta) = fs::symlink_metadata(&p) {
            if meta.file_type().is_symlink() {
                out.push(p);
            } else if meta.is_dir() {
                collect_files(&p, out);
            } else {
                out.push(p);
            }
        }
    }
}

pub fn check(root: &Path) -> Vec<String> {
    let sk = root.join(".claude").join("skills");
    let mut errs = Vec::new();
    if !sk.is_dir() {
        return vec![".claude/skills 없음".to_string()];
    }

    let mut dirs: Vec<String> = fs::read_dir(&sk)
        .ok()
        .into_iter()
        .flatten()
        .filter_map(|e| e.ok())
        .filter(|e| e.path().is_dir())
        .filter_map(|e| e.file_name().into_string().ok())
        .collect();
    dirs.sort();

    let readme = sk.join("README.md");
    let rows = if readme.exists() {
        index_rows(&readme)
    } else {
        errs.push(".claude/skills/README.md 없음".to_string());
        BTreeMap::new()
    };

    let row_keys: Vec<String> = rows.keys().cloned().collect();
    if row_keys != dirs {
        let row_set: BTreeSet<&String> = row_keys.iter().collect();
        let dir_set: BTreeSet<&String> = dirs.iter().collect();
        let only_table: Vec<String> = row_set.difference(&dir_set).map(|s| format!("'{s}'")).collect();
        let only_dirs: Vec<String> = dir_set.difference(&row_set).map(|s| format!("'{s}'")).collect();
        errs.push(format!(
            "목록 표와 폴더가 다름: 표에만 [{}], 폴더에만 [{}]",
            only_table.join(", "),
            only_dirs.join(", ")
        ));
    }

    let notices_text = fs::read_to_string(root.join("THIRD_PARTY_NOTICES.md")).unwrap_or_default();
    let name_re = Regex::new(r"(?m)^name:\s*(\S+)\s*$").expect("valid name regex");
    let desc_re = Regex::new(r"(?m)^description:\s*\S").expect("valid desc regex");
    let sha_re = Regex::new(r"\b[0-9a-f]{40}\b").expect("valid sha regex");

    for d in &dirs {
        let base = sk.join(d);
        let p = base.join("SKILL.md");
        if !p.exists() {
            errs.push(format!("{d}: SKILL.md 없음"));
            continue;
        }
        let text = fs::read_to_string(&p).unwrap_or_default();
        let head = frontmatter(&text);
        let nm = name_re.captures(head).and_then(|c| c.get(1)).map(|m| m.as_str());
        if nm != Some(d.as_str()) {
            let nm_str = nm.unwrap_or("None");
            errs.push(format!("{d}: 머리말 name({nm_str})이 폴더 이름과 다름"));
        }
        if !desc_re.is_match(head) {
            errs.push(format!("{d}: 머리말 description 없음"));
        }
        if let Some(row) = rows.get(d) {
            if is_vendored(row) {
                let shas: Vec<&str> = sha_re.find_iter(row).map(|m| m.as_str()).collect();
                if shas.is_empty() {
                    errs.push(format!("{d}: 가져온 스킬인데 목록 표에 40자 고정 커밋 없음"));
                }
                let has_license = fs::read_dir(&base)
                    .ok()
                    .into_iter()
                    .flatten()
                    .filter_map(|e| e.ok())
                    .any(|e| e.file_name().to_string_lossy().starts_with("LICENSE"));
                if !has_license {
                    errs.push(format!("{d}: 가져온 스킬인데 LICENSE 파일 없음"));
                }
                let (found_in_notices, shas_match) = notices_skill_match(&notices_text, d, &shas);
                if !found_in_notices {
                    errs.push(format!("{d}: THIRD_PARTY_NOTICES.md 에 없음"));
                } else if !shas.is_empty() && !shas_match {
                    errs.push(format!("{d}: THIRD_PARTY_NOTICES.md 의 커밋이 목록 표와 다름"));
                }
            }
        }
    }

    errs.extend(scan_files(&sk, root));
    errs
}

fn scan_files(sk: &Path, root: &Path) -> Vec<String> {
    let danger_re: Vec<(&str, Regex)> = DANGER
        .iter()
        .map(|(n, p)| (*n, Regex::new(p).expect("valid danger regex")))
        .collect();
    let url_re = Regex::new(r#"https?://([^/\s)"'>`]+)"#).expect("valid url regex");

    let mut files = Vec::new();
    collect_files(sk, &mut files);
    files.sort();

    let mut errs = Vec::new();
    for path in files {
        let rel = path
            .strip_prefix(root)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            errs.push(format!("{rel}: 심볼릭 링크"));
            continue;
        }
        let mode = meta.permissions().mode();
        if mode & 0o111 != 0 {
            errs.push(format!("{rel}: 실행 권한"));
        }
        let fname = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
        let ext = path
            .extension()
            .and_then(|s| s.to_str())
            .map(|s| format!(".{}", s.to_lowercase()))
            .unwrap_or_default();
        let is_license = fname.starts_with("LICENSE") || fname.starts_with("NOTICE");
        if !TEXT_EXT.contains(&ext.as_str()) && !is_license {
            errs.push(format!("{rel}: 텍스트 지침이 아닌 파일 확장자({ext})"));
        }
        let Ok(raw) = fs::read(&path) else {
            continue;
        };
        let Ok(text) = String::from_utf8(raw) else {
            errs.push(format!("{rel}: UTF-8 텍스트가 아님"));
            continue;
        };
        if text.contains('\0') {
            errs.push(format!("{rel}: 바이너리 내용"));
            continue;
        }
        let hidden: BTreeSet<String> = text
            .chars()
            .filter(|c| HIDDEN_CHARS.contains(c))
            .map(|c| format!("U+{:04X}", c as u32))
            .collect();
        if !hidden.is_empty() {
            let joined: Vec<String> = hidden.into_iter().collect();
            errs.push(format!("{rel}: 보이지 않는 글자 {}", joined.join(", ")));
        }
        if text.starts_with("#!") {
            errs.push(format!("{rel}: #! 로 시작하는 실행 파일"));
        }
        for (lineno, line) in logical_lines(&text) {
            for (name, rx) in &danger_re {
                if rx.is_match(&line) {
                    let preview: String = line.trim().chars().take(120).collect();
                    errs.push(format!("{rel}:{lineno}: {name}: {preview}"));
                }
            }
        }
        for (idx, line) in text.lines().enumerate() {
            let lineno = idx + 1;
            for cap in url_re.captures_iter(line) {
                let h = cap[1].to_lowercase();
                let h = h.trim_end_matches(|c| matches!(c, '.' | ',' | ';' | ':'));
                if !URL_ALLOW.contains(&h) {
                    errs.push(format!("{rel}:{lineno}: 허용 목록 밖 링크 {h}"));
                }
            }
        }
    }
    errs
}

pub fn run(args: &[String]) -> i32 {
    let mut root = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--root" => {
                i += 1;
                if i >= args.len() {
                    eprintln!("--root 값이 필요합니다");
                    return 2;
                }
                root = PathBuf::from(&args[i]);
            }
            other => {
                eprintln!("알 수 없는 인자: {other}");
                return 2;
            }
        }
        i += 1;
    }

    let errs = check(&root);
    for e in &errs {
        println!("FAIL {e}");
    }
    if errs.is_empty() {
        println!("SKILL CHECK OK");
        0
    } else {
        println!("SKILL CHECK FAILED ({})", errs.len());
        1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repo_skills_pass_check() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(|p| p.parent())
            .expect("repo root");
        let errs = check(root);
        assert!(errs.is_empty(), "unexpected skill errors: {errs:?}");
    }

    #[test]
    fn catches_multiline_danger_quoted_curl_unclosed_frontmatter_and_cross_sha() {
        let dir = std::env::temp_dir().join(format!("klaw_skill_656_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let sk = dir.join(".claude/skills");
        fs::create_dir_all(sk.join("alpha")).unwrap();
        fs::create_dir_all(sk.join("beta")).unwrap();

        let sha_a = "a".repeat(40);
        let sha_b = "b".repeat(40);
        // alpha 는 맨 URL 로 vendored 표기 + beta 의 커밋을 THIRD_PARTY_NOTICES 에 교차 기재
        fs::write(
            sk.join("README.md"),
            format!(
                "| 이름 | 언제 | 출처 | 고정한 커밋 | 라이선스 |\n|---|---|---|---|---|\n\
                 | `alpha` | test | https://github.com/org/alpha | `{sha_a}` | MIT |\n\
                 | `beta` | test | [org/beta](https://github.com/org/beta) | `{sha_b}` | MIT |\n"
            ),
        )
        .unwrap();
        fs::write(
            dir.join("THIRD_PARTY_NOTICES.md"),
            format!(
                "| 경로 | 원본 | 판(커밋) | 라이선스 | 바꾼 것 |\n|---|---|---|---|---|\n\
                 | `.claude/skills/alpha/` | https://github.com/org/alpha | `{sha_b}` | MIT | 없음 |\n\
                 | `.claude/skills/beta/` | https://github.com/org/beta | `{sha_a}` `{sha_b}` | MIT | 없음 |\n"
            ),
        )
        .unwrap();
        fs::write(sk.join("alpha/LICENSE"), "MIT\n").unwrap();
        fs::write(sk.join("beta/LICENSE"), "MIT\n").unwrap();

        // alpha: 닫는 --- 없이 본문 중간 수평선 + 역슬래시 줄바꿈 rm -rf + 따옴표 공백 옵션 curl
        fs::write(
            sk.join("alpha/SKILL.md"),
            "---\nname: alpha\ndescription: test\n\n# 본문\n\n---\n\n```sh\nrm \\\n  -rf /tmp/x\ncurl -H \"Accept: text/plain\" https://github.com/org/alpha\n```\n",
        )
        .unwrap();
        fs::write(
            sk.join("beta/SKILL.md"),
            "---\nname: beta\ndescription: ok\n---\n\n본문\n",
        )
        .unwrap();

        let errs = check(&dir);
        assert!(errs.iter().any(|e| e.contains("alpha: 머리말 name")), "{errs:?}");
        assert!(errs.iter().any(|e| e.contains("alpha: THIRD_PARTY_NOTICES.md 의 커밋이 목록 표와 다름")), "{errs:?}");
        assert!(errs.iter().any(|e| e.contains("강제 재귀 삭제")), "{errs:?}");
        assert!(errs.iter().any(|e| e.contains("외부로 내려받기·보내기 명령")), "{errs:?}");

        let _ = fs::remove_dir_all(&dir);
    }
}

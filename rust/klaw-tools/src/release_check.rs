//! 릴리스 기준 검사와 릴리스 준비 (`scripts/release_check.py` Rust 포팅, #155, #366).
//!
//! - `klaw-tools release-check check [--head REV] [--allow-major] [--worktree]`
//! - `klaw-tools release-check bump [--head REV]`
//! - `klaw-tools release-check prepare X.Y.Z --data D --build-commit S [--date D]`
//! - `klaw-tools release-check notes [X.Y.Z]`

use regex::Regex;
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// 같은 데이터에서 판정 결과(발견, 등급, IR, 생성 Lean)를 바꿀 수 있는 경로.
const RESULT_PATHS: &[&str] = &[
    "rust",
    "lean/KLawC",
    "lean/KLawC.lean",
    "lean/lakefile.toml",
    "lean/lake-manifest.json",
    "lean/lean-toolchain",
    "pilot",
];

type Semver = (u64, u64, u64);

#[derive(Debug, Clone)]
struct Section {
    ver: String,
    date: Option<String>,
    data: Option<String>,
    line: usize,
    body: String,
    build: Option<String>,
}

fn git_cmd(root: &Path, args: &[&str]) -> Result<String, String> {
    let out = Command::new("git")
        .args(args)
        .current_dir(root)
        .output()
        .map_err(|e| format!("git 실행 실패: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

fn git_ok(root: &Path, args: &[&str]) -> bool {
    Command::new("git")
        .args(args)
        .current_dir(root)
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

pub fn parse_version(text: &str) -> Result<Semver, String> {
    let s = text.trim();
    let re = Regex::new(r"^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)$").unwrap();
    let Some(c) = re.captures(s) else {
        return Err(format!("버전 형식이 X.Y.Z 가 아님: {s:?}"));
    };
    Ok((
        c[1].parse().unwrap(),
        c[2].parse().unwrap(),
        c[3].parse().unwrap(),
    ))
}

fn fmt_ver(v: Semver) -> String {
    format!("{}.{}.{}", v.0, v.1, v.2)
}

fn show_file(root: &Path, rev: Option<&str>, rel: &str) -> Result<String, String> {
    if let Some(r) = rev {
        git_cmd(root, &["show", &format!("{r}:{rel}")])
    } else {
        fs::read_to_string(root.join(rel)).map_err(|e| format!("{rel} 읽기 실패: {e}"))
    }
}

fn read_version(root: &Path, rev: Option<&str>) -> Result<String, String> {
    Ok(show_file(root, rev, "VERSION")?.trim().to_string())
}

fn release_tags(root: &Path) -> Result<Vec<(Semver, String)>, String> {
    let out = git_cmd(root, &["tag", "-l", "v*"])?;
    let mut tags: Vec<(Semver, String)> = out
        .split_whitespace()
        .filter_map(|name| parse_version(&name[1..]).ok().map(|v| (v, name.to_string())))
        .collect();
    tags.sort();
    Ok(tags)
}

fn previous_tag(root: &Path, head: &str) -> Result<Option<(Semver, String)>, String> {
    git_cmd(root, &["rev-parse", "--verify", "--quiet", &format!("{head}^{{commit}}")])
        .map_err(|e| format!("릴리스 머리 {head} 를 찾지 못함: {e}"))?;
    // `git tag --merged <head> v*` 단일 호출로 조상 태그만 한 번에 모아 태그 수에 비례하는 프로세스 생성을 없앤다.
    let out = git_cmd(root, &["tag", "--merged", head, "-l", "v*"])?;
    let mut tags: Vec<(Semver, String)> = out
        .split_whitespace()
        .filter_map(|name| parse_version(&name[1..]).ok().map(|v| (v, name.to_string())))
        .collect();
    tags.sort();
    Ok(tags.pop())
}

fn result_paths_changed(root: &Path, a: &str, b: &str) -> Result<Vec<String>, String> {
    let mut args = vec!["diff", "--name-only", a, b, "--"];
    args.extend_from_slice(RESULT_PATHS);
    let out = git_cmd(root, &args)?;
    let mut files: Vec<String> = out.lines().map(str::trim).filter(|s| !s.is_empty()).map(String::from).collect();
    files.sort();
    Ok(files)
}

fn result_paths_changed_worktree(root: &Path, base: &str) -> Result<Vec<String>, String> {
    let mut set = std::collections::BTreeSet::new();
    let mut diff_args = vec!["diff", "--name-only", base, "--"];
    diff_args.extend_from_slice(RESULT_PATHS);
    let diff_out = git_cmd(root, &diff_args)?;
    for line in diff_out.lines().map(str::trim).filter(|s| !s.is_empty()) {
        set.insert(line.to_string());
    }
    let mut untracked_args = vec!["ls-files", "--others", "--exclude-standard", "--"];
    untracked_args.extend_from_slice(RESULT_PATHS);
    let untracked_out = git_cmd(root, &untracked_args)?;
    for line in untracked_out.lines().map(str::trim).filter(|s| !s.is_empty()) {
        set.insert(line.to_string());
    }
    Ok(set.into_iter().collect())
}

fn is_valid_iso_date(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return false;
    }
    let (Ok(y), Ok(m), Ok(d)) = (
        s[0..4].parse::<u32>(),
        s[5..7].parse::<u32>(),
        s[8..10].parse::<u32>(),
    ) else {
        return false;
    };
    let leap = (y % 4 == 0 && y % 100 != 0) || (y % 400 == 0);
    let max_d = match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => if leap { 29 } else { 28 },
        _ => return false,
    };
    (1..=max_d).contains(&d)
}

fn is_hex64_lower(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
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

fn required_bump(prev: Option<Semver>, changed: &[String]) -> &'static str {
    if prev.is_none() {
        "first"
    } else if !changed.is_empty() {
        "minor"
    } else {
        "patch"
    }
}

fn next_version(prev: Semver, level: &str) -> Semver {
    if level == "minor" {
        (prev.0, prev.1 + 1, 0)
    } else {
        (prev.0, prev.1, prev.2 + 1)
    }
}

fn bump_ok(prev: Semver, new: Semver, level: &str, allow_major: bool) -> Option<String> {
    if new <= prev {
        return Some(format!(
            "VERSION {} 이 지난 태그 v{} 보다 크지 않음",
            fmt_ver(new),
            fmt_ver(prev)
        ));
    }
    if new.0 != prev.0 && !allow_major {
        return Some(format!(
            "MAJOR 가 바뀜({} → {}): 1.0.0 조건이 정해지기 전에는 --allow-major 가 필요",
            prev.0, new.0
        ));
    }
    if level == "minor" && new.0 == prev.0 && new.1 == prev.1 {
        return Some("결과 경로가 바뀌었으므로 MINOR 이상을 올려야 함".into());
    }
    None
}

fn changelog_sections(text: &str) -> Vec<Section> {
    let sec_re = Regex::new(
        r"^## \[([^\]]+)\](?: - (\d{4}-\d{2}-\d{2}))?(?: · 데이터 (\d{4}-\d{2}-\d{2}))?\s*$",
    )
    .unwrap();
    let build_re = Regex::new(r"^- 빌드 커밋: `([0-9a-f]{7,40})`").unwrap();

    let lines: Vec<&str> = text.lines().collect();
    let mut headers: Vec<(usize, String, Option<String>, Option<String>)> = Vec::new();
    let mut in_fence: Option<(char, usize)> = None;
    for (i, ln) in lines.iter().enumerate() {
        if let Some((fch, fcnt)) = in_fence {
            if let Some((ch, cnt)) = fence_delim(ln) {
                if ch == fch && cnt >= fcnt && ln.trim().chars().all(|c| c == ch) {
                    in_fence = None;
                }
            }
            continue;
        }
        if let Some(d) = fence_delim(ln) {
            in_fence = Some(d);
            continue;
        }
        if let Some(c) = sec_re.captures(ln) {
            headers.push((
                i,
                c[1].to_string(),
                c.get(2).map(|m| m.as_str().to_string()),
                c.get(3).map(|m| m.as_str().to_string()),
            ));
        }
    }

    let mut out = Vec::new();
    for (k, (line, ver, date, data)) in headers.iter().enumerate() {
        let end = headers.get(k + 1).map(|h| h.0).unwrap_or(lines.len());
        let body = lines[*line + 1..end].join("\n").trim_matches('\n').to_string();
        let build = body
            .lines()
            .find_map(|ln| build_re.captures(ln).map(|c| c[1].to_string()));
        out.push(Section {
            ver: ver.clone(),
            date: date.clone(),
            data: data.clone(),
            line: *line,
            body,
            build,
        });
    }
    out
}

fn find_section<'a>(secs: &'a [Section], ver: &str) -> Option<&'a Section> {
    secs.iter().find(|s| s.ver == ver)
}

fn readme_snapshot(text: &str) -> Option<String> {
    let re = Regex::new(
        r"(?s)<!-- AUTO_CORPUS_REPORT_START -->.*?입력 스냅샷: \*\*(\d{4}-\d{2}-\d{2})\*\*",
    )
    .unwrap();
    re.captures(text).map(|c| c[1].to_string())
}

fn run_check_impl(root: &Path, head: &str, allow_major: bool, worktree: bool) -> Vec<(bool, String)> {
    let rev = if worktree { None } else { Some(head) };
    let mut res = Vec::new();
    let (ver_text, new_ver) = match read_version(root, rev).and_then(|v| {
        let parsed = parse_version(&v)?;
        Ok((v, parsed))
    }) {
        Ok(pair) => {
            res.push((true, format!("VERSION = {}", pair.0)));
            pair
        }
        Err(e) => {
            return vec![(false, format!("VERSION 을 읽지 못함: {e}"))];
        }
    };

    let tag = format!("v{ver_text}");
    let tags = match release_tags(root) {
        Ok(tags) => tags,
        Err(e) => {
            res.push((false, format!("릴리스 태그 조회 실패: {e}")));
            return res;
        }
    };
    let exists = tags.iter().any(|(_, n)| n == &tag);
    res.push((
        !exists,
        if !exists {
            format!("태그 {tag} 가 아직 없음")
        } else {
            format!("태그 {tag} 가 이미 있음")
        },
    ));

    match previous_tag(root, head) {
        Err(e) => res.push((false, format!("지난 릴리스 태그 확인 실패: {e}"))),
        Ok(None) => res.push((true, "지난 릴리스 태그 없음: 첫 릴리스".into())),
        Ok(Some((prev_v, prev_name))) => {
            let changed = match if worktree {
                result_paths_changed_worktree(root, &prev_name)
            } else {
                result_paths_changed(root, &prev_name, head)
            } {
                Ok(changed) => changed,
                Err(e) => {
                    res.push((false, format!("결과 경로 변경 조회 실패: {e}")));
                    return res;
                }
            };
            let level = required_bump(Some(prev_v), &changed);
            let why = bump_ok(prev_v, new_ver, level, allow_major);
            let suffix = why.as_ref().map(|w| format!(" — {w}")).unwrap_or_default();
            res.push((
                why.is_none(),
                format!(
                    "올림 폭: {prev_name} → v{ver_text}, 결과 경로 변경 {}개, 필요 {level}{suffix}",
                    changed.len()
                ),
            ));
        }
    }

    let Ok(log) = show_file(root, rev, "CHANGELOG.md") else {
        res.push((false, "CHANGELOG.md 없음".into()));
        return res;
    };
    let secs = changelog_sections(&log);
    res.push((
        secs.iter().any(|s| s.ver == "Unreleased"),
        "CHANGELOG 에 [Unreleased] 절이 있음".into(),
    ));
    let Some(sec) = find_section(&secs, &ver_text) else {
        res.push((
            false,
            format!("CHANGELOG 에 [{ver_text}] 절이 없음 (klaw-tools release-check prepare 로 만듦)"),
        ));
        return res;
    };
    let dates_valid = sec.date.as_deref().is_some_and(is_valid_iso_date)
        && sec.data.as_deref().is_some_and(is_valid_iso_date);
    res.push((
        dates_valid,
        format!(
            "[{ver_text}] 절 제목에 유효한 릴리스 날짜와 데이터 날짜: {} · {}",
            sec.date.as_deref().unwrap_or("None"),
            sec.data.as_deref().unwrap_or("None")
        ),
    ));
    let non_empty_body = sec.body.lines().any(|ln| {
        let t = ln.trim();
        !t.is_empty() && !t.starts_with("- 빌드 커밋:") && !t.starts_with("- 비교:")
    });
    res.push((non_empty_body, format!("[{ver_text}] 절에 변경 내용이 있음")));

    let snap = show_file(root, rev, "README.md")
        .ok()
        .and_then(|r| readme_snapshot(&r));
    res.push((
        snap.is_some() && snap == sec.data,
        format!(
            "README 코퍼스 보고의 입력 스냅샷({})과 CHANGELOG 데이터 날짜({})가 같음",
            snap.as_deref().unwrap_or("None"),
            sec.data.as_deref().unwrap_or("None")
        ),
    ));

    let data_date = sec.data.as_deref().unwrap_or("");
    let snap_rel = format!("data/snapshots/{data_date}.json");
    match show_file(root, rev, &snap_rel)
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
    {
        Some(v) if v.is_object() => {
            let bodies = v.get("bodies").and_then(Value::as_u64).unwrap_or(0);
            let targets_ok = v
                .get("targets")
                .and_then(Value::as_object)
                .is_some_and(|m| !m.is_empty());
            let sha_ok = v.get("sha256").and_then(Value::as_str).is_some_and(is_hex64_lower);
            let ok = is_valid_iso_date(data_date)
                && v.get("date").and_then(Value::as_str) == Some(data_date)
                && sha_ok
                && bodies > 0
                && targets_ok;
            res.push((
                ok,
                format!(
                    "스냅샷 목록 {snap_rel} 이 유효하고 날짜가 맞음 (본문 {bodies}건)"
                ),
            ));
        }
        _ => {
            res.push((
                false,
                format!("스냅샷 목록 {snap_rel} 이 없거나 올바르지 않음 (klaw-tools snapshot-manifest build 로 만듦)"),
            ));
        }
    }

    let Some(sha) = sec.build.as_deref() else {
        res.push((
            false,
            format!("[{ver_text}] 절에 '- 빌드 커밋: `<sha>`' 줄이 없음"),
        ));
        return res;
    };
    if !git_ok(root, &["rev-parse", "--verify", "--quiet", &format!("{sha}^{{commit}}")]) {
        res.push((
            false,
            format!("빌드 커밋 {sha} 를 저장소에서 찾지 못함 (fetch-depth: 0 인지 확인)"),
        ));
        return res;
    }
    let anc = git_ok(root, &["merge-base", "--is-ancestor", sha, head]);
    let short = &sha[..sha.len().min(12)];
    res.push((anc, format!("빌드 커밋 {short} 이 릴리스 머리의 조상")));
    let changed = match if worktree {
        result_paths_changed_worktree(root, sha)
    } else {
        result_paths_changed(root, sha, head)
    } {
        Ok(changed) => changed,
        Err(e) => {
            res.push((false, format!("결과 경로 변경 조회 실패: {e}")));
            return res;
        }
    };
    let suffix = if changed.is_empty() {
        String::new()
    } else {
        format!(
            " — {}개: {}",
            changed.len(),
            changed.iter().take(8).cloned().collect::<Vec<_>>().join(", ")
        )
    };
    res.push((
        changed.is_empty(),
        format!("빌드 커밋과 릴리스 머리 사이 결과 경로 변경 없음{suffix}"),
    ));
    res
}

fn prepare(root: &Path, ver: &str, data: &str, build: &str, date: &str) -> Result<(), String> {
    parse_version(ver)?;
    for d in [data, date] {
        if !is_valid_iso_date(d) {
            return Err(format!("유효한 YYYY-MM-DD 달력 날짜가 아님: {d:?}"));
        }
    }
    let full = git_cmd(root, &["rev-parse", "--verify", &format!("{build}^{{commit}}")])?
        .trim()
        .to_string();
    let path = root.join("CHANGELOG.md");
    let text = fs::read_to_string(&path).map_err(|e| format!("CHANGELOG.md 읽기 실패: {e}"))?;
    let secs = changelog_sections(&text);
    if find_section(&secs, ver).is_some() {
        return Err(format!("CHANGELOG 에 [{ver}] 절이 이미 있음"));
    }
    let Some(unrel) = find_section(&secs, "Unreleased") else {
        return Err("CHANGELOG 에 [Unreleased] 절이 없음".into());
    };
    if unrel.body.trim().is_empty() {
        return Err("[Unreleased] 절이 비어 있음: 빈 릴리스는 만들지 않음".into());
    }
    let prev = previous_tag(root, "HEAD")?;
    let compare = prev
        .as_ref()
        .map(|(_, name)| format!("`{name}...v{ver}`"))
        .unwrap_or_else(|| "첫 릴리스".into());
    let lines: Vec<&str> = text.lines().collect();
    let nxt = secs
        .iter()
        .find(|s| s.line > unrel.line)
        .map(|s| s.line)
        .unwrap_or(lines.len());

    let mut out: Vec<String> = lines[..unrel.line].iter().map(|s| (*s).to_string()).collect();
    out.push("## [Unreleased]".into());
    out.push(String::new());
    out.push(format!("## [{ver}] - {date} · 데이터 {data}"));
    out.push(String::new());
    out.push(format!("- 빌드 커밋: `{full}`"));
    out.push(format!("- 비교: {compare}"));
    out.push(String::new());
    out.push(unrel.body.trim_matches('\n').to_string());
    out.push(String::new());
    out.extend(lines[nxt..].iter().map(|s| (*s).to_string()));

    let mut joined = out.join("\n").trim_end_matches('\n').to_string();
    joined.push('\n');
    fs::write(&path, joined).map_err(|e| format!("CHANGELOG.md 쓰기 실패: {e}"))?;
    fs::write(root.join("VERSION"), format!("{ver}\n"))
        .map_err(|e| format!("VERSION 쓰기 실패: {e}"))?;
    Ok(())
}

fn today_iso() -> String {
    Command::new("date")
        .arg("+%Y-%m-%d")
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "1970-01-01".into())
}

fn usage() {
    eprintln!(
        "usage:\n\
         \x20 klaw-tools release-check check [--head REV] [--allow-major] [--worktree] [--root DIR]\n\
         \x20 klaw-tools release-check bump [--head REV] [--root DIR]\n\
         \x20 klaw-tools release-check prepare X.Y.Z --data D --build-commit S [--date D] [--root DIR]\n\
         \x20 klaw-tools release-check notes [X.Y.Z] [--root DIR]"
    );
}

pub fn run(args: &[String]) -> i32 {
    let Some(sub) = args.first().map(String::as_str) else {
        usage();
        return 2;
    };
    let rest = &args[1..];
    match sub {
        "check" => cmd_check(rest),
        "bump" => cmd_bump(rest),
        "prepare" => cmd_prepare(rest),
        "notes" => cmd_notes(rest),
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

fn default_root() -> PathBuf {
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

fn cmd_check(args: &[String]) -> i32 {
    let mut head = "HEAD".to_string();
    let mut allow_major = false;
    let mut worktree = false;
    let mut root = default_root();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--head" => {
                i += 1;
                if let Some(s) = args.get(i) {
                    head = s.clone();
                }
            }
            "--allow-major" => allow_major = true,
            "--worktree" => worktree = true,
            "--root" => {
                i += 1;
                if let Some(s) = args.get(i) {
                    root = PathBuf::from(s);
                }
            }
            other => {
                eprintln!("알 수 없는 인자: {other}");
                return 2;
            }
        }
        i += 1;
    }
    let res = run_check_impl(&root, &head, allow_major, worktree);
    let mut bad = 0usize;
    for (ok, msg) in &res {
        println!("{}{}", if *ok { "ok   " } else { "FAIL " }, msg);
        if !*ok {
            bad += 1;
        }
    }
    if bad == 0 {
        println!("RELEASE CHECK OK");
        0
    } else {
        println!("RELEASE CHECK FAILED ({bad})");
        1
    }
}

fn cmd_bump(args: &[String]) -> i32 {
    let mut head = "HEAD".to_string();
    let mut root = default_root();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--head" => {
                i += 1;
                if let Some(s) = args.get(i) {
                    head = s.clone();
                }
            }
            "--root" => {
                i += 1;
                if let Some(s) = args.get(i) {
                    root = PathBuf::from(s);
                }
            }
            other => {
                eprintln!("알 수 없는 인자: {other}");
                return 2;
            }
        }
        i += 1;
    }
    match previous_tag(&root, &head) {
        Err(e) => {
            eprintln!("release-check bump 실패: {e}");
            1
        }
        Ok(None) => {
            println!("first 0.1.0");
            0
        }
        Ok(Some((prev_v, prev_name))) => {
            let changed = match result_paths_changed(&root, &prev_name, &head) {
                Ok(changed) => changed,
                Err(e) => {
                    eprintln!("release-check bump 실패: 결과 경로 변경 조회 실패: {e}");
                    return 1;
                }
            };
            let level = required_bump(Some(prev_v), &changed);
            println!("{level} {}", fmt_ver(next_version(prev_v, level)));
            0
        }
    }
}

fn cmd_prepare(args: &[String]) -> i32 {
    let mut ver: Option<String> = None;
    let mut data: Option<String> = None;
    let mut build: Option<String> = None;
    let mut date = today_iso();
    let mut root = default_root();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--data" => {
                i += 1;
                data = args.get(i).cloned();
            }
            "--build-commit" => {
                i += 1;
                build = args.get(i).cloned();
            }
            "--date" => {
                i += 1;
                if let Some(s) = args.get(i) {
                    date = s.clone();
                }
            }
            "--root" => {
                i += 1;
                if let Some(s) = args.get(i) {
                    root = PathBuf::from(s);
                }
            }
            s if !s.starts_with('-') && ver.is_none() => ver = Some(s.to_string()),
            other => {
                eprintln!("알 수 없는 인자: {other}");
                return 2;
            }
        }
        i += 1;
    }
    let (Some(ver), Some(data), Some(build)) = (ver, data, build) else {
        usage();
        return 2;
    };
    match prepare(&root, &ver, &data, &build, &date) {
        Ok(()) => {
            println!("VERSION={ver}, CHANGELOG [{ver}] 절을 만듦");
            0
        }
        Err(e) => {
            eprintln!("prepare 실패: {e}");
            1
        }
    }
}

fn cmd_notes(args: &[String]) -> i32 {
    let mut ver: Option<String> = None;
    let mut root = default_root();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--root" => {
                i += 1;
                if let Some(s) = args.get(i) {
                    root = PathBuf::from(s);
                }
            }
            s if !s.starts_with('-') && ver.is_none() => ver = Some(s.to_string()),
            other => {
                eprintln!("알 수 없는 인자: {other}");
                return 2;
            }
        }
        i += 1;
    }
    let ver = match ver {
        Some(v) => v,
        None => match read_version(&root, None) {
            Ok(v) => v,
            Err(e) => {
                eprintln!("{e}");
                return 1;
            }
        },
    };
    let text = match fs::read_to_string(root.join("CHANGELOG.md")) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("CHANGELOG.md 읽기 실패: {e}");
            return 1;
        }
    };
    let secs = changelog_sections(&text);
    let Some(sec) = find_section(&secs, &ver) else {
        eprintln!("CHANGELOG 에 [{ver}] 절이 없음");
        return 1;
    };
    println!("{}", sec.body);
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_and_bump_rules() {
        assert_eq!(parse_version("0.1.0").unwrap(), (0, 1, 0));
        assert!(parse_version("01.0.0").is_err());
        assert!(bump_ok((0, 1, 0), (0, 1, 1), "minor", false).is_some());
        assert!(bump_ok((0, 1, 0), (0, 2, 0), "minor", false).is_none());
        assert!(bump_ok((0, 1, 0), (1, 0, 0), "minor", false).is_some());
        assert!(bump_ok((0, 1, 0), (1, 0, 0), "minor", true).is_none());
    }

    #[test]
    fn parse_changelog_sections() {
        let md = "# Changelog\n\n## [Unreleased]\n\n- 신규 기능\n\n## [0.1.0] - 2026-12-10 · 데이터 2026-12-09\n\n- 빌드 커밋: `1234567890abcdef`\n- 첫 릴리스\n";
        let secs = changelog_sections(md);
        assert_eq!(secs.len(), 2);
        assert_eq!(secs[0].ver, "Unreleased");
        assert_eq!(secs[1].ver, "0.1.0");
        assert_eq!(secs[1].date.as_deref(), Some("2026-12-10"));
        assert_eq!(secs[1].data.as_deref(), Some("2026-12-09"));
        assert_eq!(secs[1].build.as_deref(), Some("1234567890abcdef"));
    }

    #[test]
    fn bump_rejects_invalid_head() {
        let root = std::env::temp_dir().join(format!("klaw_release_invalid_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let code = cmd_bump(&[
            "--root".into(),
            root.to_string_lossy().into_owned(),
            "--head".into(),
            "no-such-rev".into(),
        ]);
        assert_eq!(code, 1);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn previous_tag_picks_highest_merged_semver_only() {
        let root = std::env::temp_dir().join(format!("klaw_release_merged_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let run_git = |args: &[&str]| {
            let st = Command::new("git").args(args).current_dir(&root).status().unwrap();
            assert!(st.success(), "git {args:?} failed");
        };
        run_git(&["init", "-q"]);
        run_git(&["config", "user.email", "test@example.invalid"]);
        run_git(&["config", "user.name", "Test"]);
        fs::write(root.join("f.txt"), "1\n").unwrap();
        run_git(&["add", "."]);
        run_git(&["commit", "-qm", "c1"]);
        run_git(&["tag", "v0.1.0"]);
        fs::write(root.join("f.txt"), "2\n").unwrap();
        run_git(&["commit", "-am", "c2", "-q"]);
        run_git(&["tag", "v0.2.0"]);
        run_git(&["checkout", "-qb", "side", "v0.1.0"]);
        fs::write(root.join("side.txt"), "s\n").unwrap();
        run_git(&["add", "."]);
        run_git(&["commit", "-qm", "side"]);
        run_git(&["tag", "v0.9.0"]);

        // v0.2.0 에서는 다른 갈래의 v0.9.0 을 건너뛰고 조상 중 최고 버전인 v0.2.0 을 골라야 한다.
        assert_eq!(
            previous_tag(&root, "v0.2.0").unwrap(),
            Some(((0, 2, 0), "v0.2.0".into()))
        );
        // side 갈래에서는 v0.2.0 이 조상이 아니며 v0.9.0 이 선택된다.
        assert_eq!(
            previous_tag(&root, "side").unwrap(),
            Some(((0, 9, 0), "v0.9.0".into()))
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn worktree_code_diff_fenced_headers_empty_body_and_invalid_dates_fail() {
        let root = std::env::temp_dir().join(format!("klaw_release_663_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("rust")).unwrap();
        fs::create_dir_all(root.join("data/snapshots")).unwrap();
        let run_git = |args: &[&str]| {
            let st = Command::new("git").args(args).current_dir(&root).status().unwrap();
            assert!(st.success(), "git {args:?} failed");
        };
        run_git(&["init", "-q"]);
        run_git(&["config", "user.email", "test@example.invalid"]);
        run_git(&["config", "user.name", "Test"]);
        fs::write(root.join("rust/lib.rs"), "pub fn a() {}\n").unwrap();
        fs::write(root.join("VERSION"), "0.1.0\n").unwrap();
        fs::write(
            root.join("README.md"),
            "<!-- AUTO_CORPUS_REPORT_START -->\n입력 스냅샷: **2026-12-14**\n<!-- AUTO_CORPUS_REPORT_END -->\n",
        )
        .unwrap();
        let valid_sha = "a".repeat(64);
        fs::write(
            root.join("data/snapshots/2026-12-14.json"),
            format!("{{\"date\":\"2026-12-14\",\"bodies\":10,\"sha256\":\"{valid_sha}\",\"targets\":{{\"law\":{{}}}}}}"),
        )
        .unwrap();
        fs::write(
            root.join("CHANGELOG.md"),
            "# Changelog\n\n## [Unreleased]\n\n- 문서 수정\n\n## [0.1.0] - 2026-12-14 · 데이터 2026-12-14\n\n- 첫 릴리스\n",
        )
        .unwrap();
        run_git(&["add", "."]);
        run_git(&["commit", "-qm", "init"]);
        run_git(&["tag", "v0.1.0"]);
        let head_sha = git_cmd(&root, &["rev-parse", "HEAD"]).unwrap().trim().to_string();

        // 1) 불가능한 날짜는 prepare 에서 거부돼야 한다.
        assert!(prepare(&root, "0.1.1", "2026-99-99", &head_sha, "2026-12-15").is_err());
        assert!(prepare(&root, "0.1.1", "2026-02-29", &head_sha, "2026-12-15").is_err());

        // 정상 prepare 후 --worktree 통과 확인
        prepare(&root, "0.1.1", "2026-12-14", &head_sha, "2026-12-15").unwrap();
        let ok_res = run_check_impl(&root, "HEAD", false, true);
        assert!(ok_res.iter().all(|(ok, _)| *ok), "{ok_res:?}");

        // 2) 워킹트리에서 rust/lib.rs 수정 시 --worktree 가 변경을 탐지해 실패해야 한다.
        fs::write(root.join("rust/lib.rs"), "pub fn a() { let _ = 1; }\n").unwrap();
        let wt_res = run_check_impl(&root, "HEAD", false, true);
        assert!(wt_res.iter().any(|(ok, m)| !ok && m.contains("필요 minor")), "{wt_res:?}");
        assert!(wt_res.iter().any(|(ok, m)| !ok && m.contains("빌드 커밋과 릴리스 머리 사이")), "{wt_res:?}");
        fs::write(root.join("rust/lib.rs"), "pub fn a() {}\n").unwrap();

        // 3) 펜스 코드 블록 안의 ## [...] 헤더는 절 경계로 자르지 않는다.
        let fenced_md = "# Changelog\n\n## [Unreleased]\n\n## [0.1.1] - 2026-12-15 · 데이터 2026-12-14\n\n```md\n## [0.0.0] - 2020-01-01\n```\n\n- 유지될 본문\n";
        let secs = changelog_sections(fenced_md);
        assert_eq!(secs.len(), 2, "{secs:?}");
        assert!(secs[1].body.contains("유지될 본문"), "{:?}", secs[1].body);

        // 4) - 빌드 커밋 / - 비교 줄만 남은 빈 절과 0건·불량 해시 스냅샷 거부
        fs::write(
            root.join("CHANGELOG.md"),
            format!("# Changelog\n\n## [Unreleased]\n\n## [0.1.1] - 2026-12-15 · 데이터 2026-12-14\n\n- 빌드 커밋: `{head_sha}`\n- 비교: `v0.1.0...v0.1.1`\n"),
        )
        .unwrap();
        fs::write(
            root.join("data/snapshots/2026-12-14.json"),
            r#"{"date":"2026-12-14","bodies":0,"sha256":"x"}"#,
        )
        .unwrap();
        let bad_res = run_check_impl(&root, "HEAD", false, true);
        assert!(bad_res.iter().any(|(ok, m)| !ok && m.contains("절에 변경 내용이 있음")), "{bad_res:?}");
        assert!(bad_res.iter().any(|(ok, m)| !ok && m.contains("스냅샷 목록")), "{bad_res:?}");

        let _ = fs::remove_dir_all(&root);
    }
}

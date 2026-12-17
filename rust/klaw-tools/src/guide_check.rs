//! 해설 문서(docs/guide) 형식·색인·신선도 검사 (`scripts/guide_check.py` Rust 포팅, #366).
//!
//! - `klaw-tools guide-check [--root DIR] [--write] [--check-pdf] [--strict] [--affected [BASE]]`

use regex::Regex;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

pub const LANGS: [&str; 2] = ["ko", "en"];
const REQUIRED: [&str; 9] = [
    "id",
    "order",
    "lang",
    "title",
    "summary",
    "updated",
    "basis_commit",
    "sources",
    "keywords",
];
const TOC_START: &str = "<!-- guide-toc:start -->";
const TOC_END: &str = "<!-- guide-toc:end -->";

#[derive(Debug, Clone)]
pub struct Chapter {
    pub id: String,
    pub order: u32,
    pub title: String,
    pub summary: String,
    pub updated: String,
    pub basis_commit: String,
    pub sources: Vec<String>,
    pub keywords: Vec<String>,
    pub file: String,
    pub body: String,
}

#[derive(Debug, Clone)]
enum FmVal {
    Scalar(String),
    Int(u32),
    List(Vec<String>),
}

pub fn git(root: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new("git").args(args).current_dir(root).output().ok()?;
    if out.status.success() {
        Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
    } else {
        None
    }
}

fn parse_scalar(raw: &str) -> FmVal {
    let v = raw.trim();
    if v.len() >= 2 {
        let b = v.as_bytes();
        if (b[0] == b'"' && b[b.len() - 1] == b'"') || (b[0] == b'\'' && b[b.len() - 1] == b'\'') {
            return FmVal::Scalar(v[1..v.len() - 1].to_string());
        }
    }
    if !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()) {
        if let Ok(n) = v.parse::<u32>() {
            return FmVal::Int(n);
        }
    }
    FmVal::Scalar(v.to_string())
}

fn scalar_str(val: &FmVal) -> Option<String> {
    match val {
        FmVal::Scalar(s) => Some(s.clone()),
        FmVal::Int(n) => Some(n.to_string()),
        FmVal::List(_) => None,
    }
}

fn parse_front_matter(text: &str) -> Result<Option<(HashMap<String, FmVal>, String)>, String> {
    if !text.starts_with("---") {
        return Ok(None);
    }
    let lines: Vec<&str> = text.lines().collect();
    let Some(end) = (1..lines.len()).find(|&i| lines[i].trim() == "---") else {
        return Ok(None);
    };
    let item_re = Regex::new(r"^\s+-\s+(.*)$").unwrap();
    let kv_re = Regex::new(r"^([A-Za-z_][A-Za-z0-9_]*):\s*(.*)$").unwrap();
    let mut meta: HashMap<String, FmVal> = HashMap::new();
    let mut cur_key: Option<String> = None;

    for &ln in &lines[1..end] {
        let trimmed = ln.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some(c) = item_re.captures(ln) {
            if let Some(k) = &cur_key {
                let item = match parse_scalar(&c[1]) {
                    FmVal::Scalar(s) => s,
                    FmVal::Int(n) => n.to_string(),
                    FmVal::List(_) => String::new(),
                };
                match meta.entry(k.clone()) {
                    std::collections::hash_map::Entry::Occupied(mut e) => {
                        if let FmVal::List(v) = e.get_mut() {
                            v.push(item);
                        }
                    }
                    std::collections::hash_map::Entry::Vacant(e) => {
                        e.insert(FmVal::List(vec![item]));
                    }
                }
                continue;
            }
        }
        let Some(c) = kv_re.captures(ln) else {
            return Err(format!("머리말을 읽을 수 없는 줄: {ln:?}"));
        };
        let key = c[1].to_string();
        let val = &c[2];
        if val.is_empty() {
            meta.insert(key.clone(), FmVal::List(Vec::new()));
        } else {
            meta.insert(key.clone(), parse_scalar(val));
        }
        cur_key = Some(key);
    }
    let body = lines[end + 1..].join("\n").trim_start_matches('\n').to_string();
    Ok(Some((meta, body)))
}

pub fn load_chapters(root: &Path) -> (BTreeMap<String, Vec<Chapter>>, Vec<String>) {
    let guide = root.join("docs/guide");
    let file_re = Regex::new(r"^(\d{2})-([a-z0-9-]+)\.md$").unwrap();
    let date_re = Regex::new(r"^\d{4}-\d{2}-\d{2}$").unwrap();
    let h1_re = Regex::new(r"(?m)^# \S").unwrap();

    let mut chapters: BTreeMap<String, Vec<Chapter>> = BTreeMap::new();
    let mut errors = Vec::new();

    for lang in LANGS {
        let d = guide.join(lang);
        let mut list = Vec::new();
        if !d.is_dir() {
            errors.push(format!("{lang}/ 디렉터리가 없음"));
            chapters.insert(lang.into(), list);
            continue;
        }
        let mut names: Vec<String> = fs::read_dir(&d)
            .into_iter()
            .flatten()
            .filter_map(|e| e.ok())
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|fnm| fnm.ends_with(".md"))
            .collect();
        names.sort();

        for fnm in names {
            let rel = format!("docs/guide/{lang}/{fnm}");
            let Some(caps) = file_re.captures(&fnm) else {
                errors.push(format!("{rel}: 파일 이름은 'NN-이름.md' 꼴이어야 함"));
                continue;
            };
            let text = match fs::read_to_string(d.join(&fnm)) {
                Ok(t) => t,
                Err(e) => {
                    errors.push(format!("{rel}: 읽기 실패: {e}"));
                    continue;
                }
            };
            let (meta, body) = match parse_front_matter(&text) {
                Ok(Some(v)) => v,
                Ok(None) => {
                    errors.push(format!("{rel}: 머리말(--- … ---)이 없음"));
                    continue;
                }
                Err(e) => {
                    errors.push(format!("{rel}: {e}"));
                    continue;
                }
            };
            let missing: Vec<&str> = REQUIRED
                .iter()
                .copied()
                .filter(|k| !meta.contains_key(*k))
                .collect();
            if !missing.is_empty() {
                errors.push(format!("{rel}: 머리말 필수 칸 없음 {missing:?}"));
                continue;
            }
            let mut sources = Vec::new();
            let mut keywords = Vec::new();
            for (k, dst) in [("sources", &mut sources), ("keywords", &mut keywords)] {
                match meta.get(k) {
                    Some(FmVal::List(v)) if !v.is_empty() => *dst = v.clone(),
                    _ => errors.push(format!("{rel}: '{k}' 는 비어 있지 않은 목록이어야 함")),
                }
            }
            let id = scalar_str(&meta["id"]).unwrap_or_default();
            let order = match &meta["order"] {
                FmVal::Int(n) => *n,
                FmVal::Scalar(s) => s.parse().unwrap_or(u32::MAX),
                _ => u32::MAX,
            };
            let fm_lang = scalar_str(&meta["lang"]).unwrap_or_default();
            let title = scalar_str(&meta["title"]).unwrap_or_default();
            let summary = scalar_str(&meta["summary"]).unwrap_or_default();
            let updated = scalar_str(&meta["updated"]).unwrap_or_default();
            let basis_commit = scalar_str(&meta["basis_commit"]).unwrap_or_default();

            if fm_lang != lang {
                errors.push(format!("{rel}: lang 이 '{lang}' 가 아님"));
            }
            if !date_re.is_match(&updated) {
                errors.push(format!("{rel}: updated 는 YYYY-MM-DD"));
            }
            let file_order: u32 = caps[1].parse().unwrap_or(u32::MAX);
            if order != file_order {
                errors.push(format!(
                    "{rel}: order({order})가 파일 번호({})와 다름",
                    &caps[1]
                ));
            }
            if id != caps[2] {
                errors.push(format!("{rel}: id({id})가 파일 이름({})과 다름", &caps[2]));
            }
            if !h1_re.is_match(&body) {
                errors.push(format!("{rel}: 본문에 '# 제목' 이 없음"));
            }
            list.push(Chapter {
                id,
                order,
                title,
                summary,
                updated,
                basis_commit,
                sources,
                keywords,
                file: rel,
                body,
            });
        }
        chapters.insert(lang.into(), list);
    }
    (chapters, errors)
}

fn check_pairs(chapters: &BTreeMap<String, Vec<Chapter>>) -> Vec<String> {
    let mut by: BTreeMap<&str, HashMap<&str, &Chapter>> = BTreeMap::new();
    let mut ids: BTreeSet<&str> = BTreeSet::new();
    for lang in LANGS {
        let mut m = HashMap::new();
        if let Some(list) = chapters.get(lang) {
            for c in list {
                m.insert(c.id.as_str(), c);
                ids.insert(c.id.as_str());
            }
        }
        by.insert(lang, m);
    }
    let mut errors = Vec::new();
    for id in ids {
        let have: Vec<&str> = LANGS
            .iter()
            .copied()
            .filter(|l| by[l].contains_key(id))
            .collect();
        if have.len() != LANGS.len() {
            errors.push(format!(
                "장 '{id}': {} 에만 있음 (ko·en 짝이 필요)",
                have.join(", ")
            ));
            continue;
        }
        let ko = by["ko"][id];
        let en = by["en"][id];
        if ko.order != en.order {
            errors.push(format!("장 '{id}': ko·en order 가 다름"));
        }
        let mut ks = ko.sources.clone();
        let mut es = en.sources.clone();
        ks.sort();
        es.sort();
        if ks != es {
            errors.push(format!("장 '{id}': ko·en sources 가 다름"));
        }
    }
    errors
}

fn check_sources(root: &Path, chapters: &BTreeMap<String, Vec<Chapter>>) -> Vec<String> {
    let mut errors = Vec::new();
    for lang in LANGS {
        if let Some(list) = chapters.get(lang) {
            for c in list {
                for s in &c.sources {
                    if !root.join(s).exists() {
                        errors.push(format!("{}: sources 경로가 없음: {s}", c.file));
                    }
                }
            }
        }
    }
    errors
}

fn build_index(chapters: &BTreeMap<String, Vec<Chapter>>) -> Value {
    let mut by: BTreeMap<&str, HashMap<&str, &Chapter>> = BTreeMap::new();
    for lang in LANGS {
        let mut m = HashMap::new();
        if let Some(list) = chapters.get(lang) {
            for c in list {
                m.insert(c.id.as_str(), c);
            }
        }
        by.insert(lang, m);
    }
    let mut ko_sorted: Vec<&Chapter> = chapters
        .get("ko")
        .map(|v| v.iter().collect())
        .unwrap_or_default();
    ko_sorted.sort_by_key(|c| c.order);

    let mut out = Vec::new();
    let mut rev: BTreeMap<String, Vec<String>> = BTreeMap::new();

    for c in ko_sorted {
        let Some(&ko) = by["ko"].get(c.id.as_str()) else {
            continue;
        };
        let Some(&en) = by["en"].get(c.id.as_str()) else {
            continue;
        };
        let mut srcs = c.sources.clone();
        srcs.sort();
        out.push(json!({
            "id": c.id,
            "order": c.order,
            "title": {"ko": ko.title, "en": en.title},
            "summary": {"ko": ko.summary, "en": en.summary},
            "files": {"ko": ko.file, "en": en.file},
            "updated": {"ko": ko.updated, "en": en.updated},
            "basis_commit": {"ko": ko.basis_commit, "en": en.basis_commit},
            "sources": srcs,
            "keywords": {"ko": ko.keywords, "en": en.keywords},
        }));
        for s in &c.sources {
            rev.entry(s.clone()).or_default().push(c.id.clone());
        }
    }
    let mut s2c = Map::new();
    for (k, mut v) in rev {
        v.sort();
        s2c.insert(k, json!(v));
    }

    sort_json_keys(json!({
        "schema": 1,
        "about": "docs/guide 장(章) 색인. klaw-tools guide-check --write 가 각 장의 머리말에서 만든다. 손으로 고치지 말 것.",
        "how_to_use": [
            "소스 파일을 바꿨으면 source_to_chapters 에서 그 파일을 찾아 해당 장을 다시 읽고 고친다.",
            "장을 고쳤으면 머리말의 updated·basis_commit 을 고치고 CHANGELOG.md 에 한 줄 남긴다.",
            "그다음 rust/target/release/klaw-tools guide-check --write 를 돌린다. PDF 는 CI(guide-pdf)가 산출물로 만든다.",
        ],
        "pdf_artifact": "GitHub Actions (guide-pdf)",
        "pdf_build_cmd": "rust/target/release/klaw-tools guide-build",
        "chapters": out,
        "source_to_chapters": Value::Object(s2c),
    }))
}

fn sort_json_keys(v: Value) -> Value {
    match v {
        Value::Object(m) => {
            let mut entries: Vec<(String, Value)> =
                m.into_iter().map(|(k, val)| (k, sort_json_keys(val))).collect();
            entries.sort_by(|a, b| a.0.cmp(&b.0));
            let mut out = Map::new();
            for (k, val) in entries {
                out.insert(k, val);
            }
            Value::Object(out)
        }
        Value::Array(arr) => Value::Array(arr.into_iter().map(sort_json_keys).collect()),
        other => other,
    }
}

fn build_toc(index: &Value) -> String {
    let mut rows = vec![
        "| # | 장 (한국어) | Chapter (English) | 갱신 / Updated |".to_string(),
        "|---|---|---|---|".to_string(),
    ];
    if let Some(chs) = index["chapters"].as_array() {
        for c in chs {
            let order = c["order"].as_u64().unwrap_or(0);
            let ko = c["files"]["ko"].as_str().unwrap_or("");
            let en = c["files"]["en"].as_str().unwrap_or("");
            let ko_rel = ko.strip_prefix("docs/guide/").unwrap_or(ko);
            let en_rel = en.strip_prefix("docs/guide/").unwrap_or(en);
            let title_ko = c["title"]["ko"].as_str().unwrap_or("");
            let title_en = c["title"]["en"].as_str().unwrap_or("");
            let upd = c["updated"]["ko"].as_str().unwrap_or("");
            rows.push(format!(
                "| {order:02} | [{title_ko}]({ko_rel}) | [{title_en}]({en_rel}) | {upd} |"
            ));
        }
    }
    rows.join("\n")
}

fn replace_toc(readme_text: &str, toc: &str) -> String {
    let pat = format!(
        "(?s){}.*?{}",
        regex::escape(TOC_START),
        regex::escape(TOC_END)
    );
    let re = Regex::new(&pat).unwrap();
    let replacement = format!("{TOC_START}\n{toc}\n{TOC_END}");
    re.replace(readme_text, replacement.as_str()).into_owned()
}

pub fn source_hash(root: &Path, lang: &str) -> String {
    let guide = root.join("docs/guide");
    let mut h = Sha256::new();
    let lang_dir = guide.join(lang);
    let mut files: Vec<String> = fs::read_dir(&lang_dir)
        .into_iter()
        .flatten()
        .filter_map(|e| e.ok())
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|fnm| fnm.ends_with(".md"))
        .collect();
    files.sort();
    for fnm in files {
        h.update(fnm.as_bytes());
        if let Ok(raw) = fs::read(lang_dir.join(&fnm)) {
            let norm = strip_cr(&raw);
            h.update(&norm);
        }
    }
    let chg = guide.join("CHANGELOG.md");
    if let Ok(raw) = fs::read(&chg) {
        let norm = strip_cr(&raw);
        h.update(&norm);
    }
    let digest = h.finalize();
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(64);
    for &b in digest.as_slice() {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0xf) as usize] as char);
    }
    out
}

fn strip_cr(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\r' && bytes.get(i + 1) == Some(&b'\n') {
            out.push(b'\n');
            i += 2;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    out
}

enum StaleReason {
    MissingCommit,
    NotAncestor,
    Commits(Vec<String>),
}

fn staleness(root: &Path, chapters: &BTreeMap<String, Vec<Chapter>>) -> Vec<(String, String, StaleReason)> {
    // 1) 유일한 basis_commit별로 존재/조상 여부 및 커밋 목록(최신순)을 한 번씩만 조회한다.
    let mut basis_status: HashMap<String, Result<Vec<String>, StaleReason>> = HashMap::new();
    let mut all_commits_order: Vec<String> = Vec::new();
    let mut all_commits_set: BTreeSet<String> = BTreeSet::new();

    for lang in LANGS {
        let Some(list) = chapters.get(lang) else {
            continue;
        };
        for c in list {
            let basis = &c.basis_commit;
            if basis_status.contains_key(basis) {
                continue;
            }
            let obj = format!("{basis}^{{commit}}");
            if git(root, &["cat-file", "-e", &obj]).is_none() {
                basis_status.insert(basis.clone(), Err(StaleReason::MissingCommit));
                continue;
            }
            if git(root, &["merge-base", "--is-ancestor", basis, "HEAD"]).is_none() {
                basis_status.insert(basis.clone(), Err(StaleReason::NotAncestor));
                continue;
            }
            let range = format!("{basis}..HEAD");
            let rev_out = git(root, &["rev-list", "--no-merges", &range]).unwrap_or_default();
            let hashes: Vec<String> = rev_out
                .lines()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from)
                .collect();
            for h in &hashes {
                if all_commits_set.insert(h.clone()) {
                    all_commits_order.push(h.clone());
                }
            }
            basis_status.insert(basis.clone(), Ok(hashes));
        }
    }

    // 2) 합집합 커밋 전체의 제목과 변경 파일 목록을 단 1회 git diff-tree --stdin 으로 읽는다.
    let mut commit_info: HashMap<String, (String, BTreeSet<String>)> = HashMap::new();
    if !all_commits_order.is_empty() {
        use std::io::Write;
        use std::process::Stdio;
        if let Ok(mut child) = Command::new("git")
            .args([
                "-c",
                "diff.renames=false",
                "diff-tree",
                "--stdin",
                "--root",
                "--no-commit-id",
                "--name-only",
                "-r",
                "--no-renames",
                "--format====%H\t%h %s",
            ])
            .current_dir(root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
        {
            if let Some(mut stdin) = child.stdin.take() {
                let payload = format!("{}\n", all_commits_order.join("\n"));
                let _ = stdin.write_all(payload.as_bytes());
            }
            if let Ok(out) = child.wait_with_output() {
                if out.status.success() {
                    let stdout = String::from_utf8_lossy(&out.stdout);
                    let mut cur_hash: Option<String> = None;
                    for ln in stdout.lines() {
                        if let Some(rest) = ln.strip_prefix("===") {
                            let (h, label) = rest.split_once('\t').unwrap_or((rest, ""));
                            let h_str = h.to_string();
                            commit_info.insert(h_str.clone(), (label.to_string(), BTreeSet::new()));
                            cur_hash = Some(h_str);
                        } else if !ln.trim().is_empty() {
                            if let Some(ref h) = cur_hash {
                                if let Some((_, files)) = commit_info.get_mut(h) {
                                    files.insert(ln.trim().to_string());
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    // 3) 메모리에서 각 장의 sources 와 대조한다.
    let mut out = Vec::new();
    for lang in LANGS {
        let Some(list) = chapters.get(lang) else {
            continue;
        };
        for c in list {
            let basis = &c.basis_commit;
            match basis_status.get(basis) {
                Some(Err(StaleReason::MissingCommit)) => {
                    out.push((c.file.clone(), basis.clone(), StaleReason::MissingCommit));
                }
                Some(Err(StaleReason::NotAncestor)) => {
                    out.push((c.file.clone(), basis.clone(), StaleReason::NotAncestor));
                }
                Some(Ok(hashes)) => {
                    let mut commits = Vec::new();
                    for h in hashes {
                        let Some((label, touched)) = commit_info.get(h) else {
                            continue;
                        };
                        if touched.contains(&c.file) {
                            continue;
                        }
                        let hit = c.sources.iter().any(|s| {
                            let s_trim = s.trim_end_matches('/');
                            let prefix = format!("{s_trim}/");
                            touched.contains(s_trim)
                                || touched.iter().any(|f| f.starts_with(&prefix))
                        });
                        if hit {
                            commits.push(label.clone());
                        }
                    }
                    if !commits.is_empty() {
                        out.push((c.file.clone(), basis.clone(), StaleReason::Commits(commits)));
                    }
                }
                _ => {}
            }
        }
    }
    out
}

fn affected(root: &Path, chapters: &BTreeMap<String, Vec<Chapter>>, base: &str) -> i32 {
    let range = format!("{base}...HEAD");
    let changed = git(root, &["diff", "--name-only", &range])
        .or_else(|| git(root, &["diff", "--name-only", base]));
    let Some(changed) = changed else {
        eprintln!("기준 '{base}' 와 비교할 수 없습니다.");
        return 2;
    };
    let files: Vec<&str> = changed
        .lines()
        .filter(|f| !f.is_empty() && !f.starts_with("docs/guide/"))
        .collect();
    let mut hits: HashMap<&str, BTreeSet<&str>> = HashMap::new();
    let Some(ko_list) = chapters.get("ko") else {
        println!("바뀐 소스가 설명된 장이 없습니다.");
        return 0;
    };
    for c in ko_list {
        for s in &c.sources {
            let prefix = format!("{}/", s.trim_end_matches('/'));
            for &f in &files {
                if f == s || f.starts_with(&prefix) {
                    hits.entry(c.id.as_str()).or_default().insert(f);
                }
            }
        }
    }
    if hits.is_empty() {
        println!("바뀐 소스가 설명된 장이 없습니다.");
        return 0;
    }
    println!("다시 읽고 고칠 장 (ko·en 둘 다):");
    let mut matched: Vec<&Chapter> = ko_list
        .iter()
        .filter(|c| hits.contains_key(c.id.as_str()))
        .collect();
    matched.sort_by_key(|c| c.order);
    for c in matched {
        let list: Vec<&str> = hits[c.id.as_str()].iter().copied().collect();
        println!("  {:02}-{}: {}", c.order, c.id, list.join(", "));
    }
    0
}

pub fn run(args: &[String]) -> i32 {
    let mut root = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let mut write = false;
    let mut check_pdf = false;
    let mut strict = false;
    let mut affected_base: Option<String> = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--root" => {
                i += 1;
                if let Some(s) = args.get(i) {
                    root = PathBuf::from(s);
                }
            }
            "--write" => write = true,
            "--check-pdf" => check_pdf = true,
            "--strict" => strict = true,
            "--affected" => {
                if let Some(next) = args.get(i + 1) {
                    if !next.starts_with('-') {
                        i += 1;
                        affected_base = Some(next.clone());
                    } else {
                        affected_base = Some("origin/develop".into());
                    }
                } else {
                    affected_base = Some("origin/develop".into());
                }
            }
            "-h" | "--help" => {
                eprintln!(
                    "usage: klaw-tools guide-check [--root DIR] [--write] [--check-pdf] [--strict] [--affected [BASE]]"
                );
                return 0;
            }
            other => {
                eprintln!("알 수 없는 인자: {other}");
                return 2;
            }
        }
        i += 1;
    }

    let (chapters, mut errors) = load_chapters(&root);
    if let Some(base) = affected_base {
        for e in &errors {
            println!("FAIL: {e}");
        }
        let code = affected(&root, &chapters, &base);
        return if errors.is_empty() { code } else { 1 };
    }

    errors.extend(check_pairs(&chapters));
    errors.extend(check_sources(&root, &chapters));

    let guide = root.join("docs/guide");
    let index = build_index(&chapters);
    let index_text = format!("{}\n", serde_json::to_string_pretty(&index).unwrap());
    let index_path = guide.join("index.json");
    let readme_path = guide.join("README.md");
    let readme = fs::read_to_string(&readme_path).unwrap_or_default();
    if !readme.contains(TOC_START) || !readme.contains(TOC_END) {
        errors.push("docs/guide/README.md 에 목차 표지(guide-toc:start/end)가 없음".into());
    }
    let new_readme = replace_toc(&readme, &build_toc(&index));

    if write && errors.is_empty() {
        if let Err(e) = fs::write(&index_path, &index_text) {
            eprintln!("index.json 쓰기 실패: {e}");
            return 1;
        }
        if let Err(e) = fs::write(&readme_path, &new_readme) {
            eprintln!("README.md 쓰기 실패: {e}");
            return 1;
        }
        println!("index.json 과 README 목차를 다시 만들었습니다.");
    } else {
        let cur = fs::read_to_string(&index_path).unwrap_or_default();
        if cur.replace("\r\n", "\n") != index_text {
            errors.push("docs/guide/index.json 이 머리말과 다름 (klaw-tools guide-check --write)".into());
        }
        if readme.replace("\r\n", "\n") != new_readme.replace("\r\n", "\n") {
            errors.push("docs/guide/README.md 목차가 머리말과 다름 (klaw-tools guide-check --write)".into());
        }
    }

    let mut warnings = Vec::new();
    for (file, basis, reason) in staleness(&root, &chapters) {
        match reason {
            StaleReason::MissingCommit => warnings.push(format!(
                "{file}: 기준 커밋 {basis} 을 이 클론에서 찾을 수 없어 신선도를 판정하지 못함"
            )),
            StaleReason::NotAncestor => warnings.push(format!(
                "{file}: 기준 커밋 {basis} 이 현재 브랜치(HEAD)의 조상이 아님 (develop 커밋으로 적어야 함)"
            )),
            StaleReason::Commits(cs) => warnings.push(format!(
                "{file}: 기준 커밋 {basis} 뒤에 설명 대상 소스가 바뀜 ({}건, 최근: {})",
                cs.len(),
                cs[0]
            )),
        }
    }

    let pdf_issues = check_pdf_manifest(&root, &guide, check_pdf);
    if check_pdf {
        errors.extend(pdf_issues);
    } else {
        warnings.extend(pdf_issues);
    }

    for e in &errors {
        println!("FAIL: {e}");
    }
    for w in &warnings {
        println!("WARN: {w}");
    }
    let n: usize = chapters.values().map(Vec::len).sum();
    if !errors.is_empty() || (strict && !warnings.is_empty()) {
        println!(
            "guide check FAILED ({n}개 장, 오류 {}, 경고 {})",
            errors.len(),
            warnings.len()
        );
        1
    } else {
        println!("guide check ok ({n}개 장, 경고 {})", warnings.len());
        0
    }
}

fn is_safe_pdf_filename(name: &str) -> bool {
    let mut comps = Path::new(name).components();
    matches!(comps.next(), Some(std::path::Component::Normal(_))) && comps.next().is_none()
}

fn check_pdf_manifest(root: &Path, guide: &Path, check_pdf: bool) -> Vec<String> {
    let mut pdf_issues = Vec::new();
    let pdf_dir = guide.join("pdf");
    let man_path = pdf_dir.join("manifest.json");
    if !man_path.exists() {
        if check_pdf {
            pdf_issues.push("docs/guide/pdf/manifest.json 이 없음 (klaw-tools guide-build)".into());
        }
        return pdf_issues;
    }
    let raw = match fs::read_to_string(&man_path) {
        Ok(s) => s,
        Err(e) => {
            pdf_issues.push(format!(
                "docs/guide/pdf/manifest.json 을 읽지 못함: {e} (klaw-tools guide-build)"
            ));
            return pdf_issues;
        }
    };
    let man: Value = match serde_json::from_str::<Value>(&raw) {
        Ok(v) if v.is_object() => v,
        Ok(_) => {
            pdf_issues.push(
                "docs/guide/pdf/manifest.json 최상위가 JSON 객체가 아님 (klaw-tools guide-build)"
                    .into(),
            );
            return pdf_issues;
        }
        Err(e) => {
            pdf_issues.push(format!(
                "docs/guide/pdf/manifest.json JSON 구문이 올바르지 않음: {e} (klaw-tools guide-build)"
            ));
            return pdf_issues;
        }
    };

    let mut seen_pdfs: HashMap<String, &str> = HashMap::new();
    for lang in LANGS {
        let Some(ent) = man.get(lang).filter(|v| v.is_object()) else {
            pdf_issues.push(format!(
                "pdf/klaw-guide-{lang}.pdf 가 아직 만들어지지 않음 (klaw-tools guide-build)"
            ));
            continue;
        };
        if ent["source_sha256"].as_str() != Some(source_hash(root, lang).as_str()) {
            pdf_issues.push(format!(
                "pdf/klaw-guide-{lang}.pdf 가 지금 원문보다 오래됨 (klaw-tools guide-build)"
            ));
        }
        let default_name = format!("klaw-guide-{lang}.pdf");
        let pdf_name = match ent.get("pdf") {
            Some(v) => match v.as_str() {
                Some(s) if !s.is_empty() => s,
                _ => {
                    pdf_issues.push(format!(
                        "docs/guide/pdf/manifest.json 의 pdf 파일명이 올바르지 않음 ({lang})"
                    ));
                    continue;
                }
            },
            None => &default_name,
        };
        if !is_safe_pdf_filename(pdf_name) {
            pdf_issues.push(format!(
                "docs/guide/pdf/manifest.json 의 pdf 파일명이 올바르지 않음 ({lang}: {pdf_name})"
            ));
            continue;
        }
        if let Some(prev_lang) = seen_pdfs.insert(pdf_name.to_string(), lang) {
            pdf_issues.push(format!(
                "docs/guide/pdf/manifest.json 의 pdf 파일명이 중복됨 ({prev_lang}, {lang}: {pdf_name})"
            ));
            continue;
        }
        if let Err(e) = crate::guide_build::verify_pdf_output(&pdf_dir.join(pdf_name)) {
            pdf_issues.push(format!("pdf/{pdf_name} 검증 실패: {e}"));
        }
    }
    pdf_issues
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn front_matter_parsing() {
        let md = "---\nid: intro\norder: 01\nlang: ko\ntitle: \"소개\"\nsummary: 요약\nupdated: 2026-12-14\nbasis_commit: abcdef123456\nsources:\n  - rust/klaw-build/src/main.rs\nkeywords:\n  - 소개\n---\n\n# 소개\n\n본문\n";
        let (meta, body) = parse_front_matter(md).unwrap().unwrap();
        assert_eq!(scalar_str(&meta["id"]).as_deref(), Some("intro"));
        assert!(body.starts_with("# 소개"));
    }

    fn setup_fake_guide_root(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "klaw-guide-check-test-{}-{tag}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        let guide = root.join("docs/guide");
        fs::create_dir_all(guide.join("ko")).unwrap();
        fs::create_dir_all(guide.join("en")).unwrap();
        fs::create_dir_all(guide.join("pdf")).unwrap();
        fs::write(guide.join("ko/01-intro.md"), "# 소개\n").unwrap();
        fs::write(guide.join("en/01-intro.md"), "# Intro\n").unwrap();
        root
    }

    #[test]
    fn check_pdf_manifest_validates_json_and_pdf_files() {
        let root = setup_fake_guide_root("valid-and-corrupt");
        let guide = root.join("docs/guide");
        let pdf_dir = guide.join("pdf");

        // 정상 manifest + 정상 PDF 헤더
        let h_ko = source_hash(&root, "ko");
        let h_en = source_hash(&root, "en");
        fs::write(pdf_dir.join("klaw-guide-ko.pdf"), b"%PDF-1.7\nbody\n").unwrap();
        fs::write(pdf_dir.join("klaw-guide-en.pdf"), b"%PDF-1.7\nbody\n").unwrap();
        let valid_man = serde_json::json!({
            "ko": { "pdf": "klaw-guide-ko.pdf", "source_sha256": h_ko },
            "en": { "pdf": "klaw-guide-en.pdf", "source_sha256": h_en }
        });
        fs::write(pdf_dir.join("manifest.json"), valid_man.to_string()).unwrap();
        assert!(check_pdf_manifest(&root, &guide, true).is_empty());

        // 해시는 같아도 실제 PDF가 HTML 등으로 덮였으면 검증 실패
        fs::write(pdf_dir.join("klaw-guide-ko.pdf"), b"<!DOCTYPE html>").unwrap();
        let html_issues = check_pdf_manifest(&root, &guide, true);
        assert!(html_issues.iter().any(|m| m.contains("검증 실패")), "{html_issues:?}");

        // PDF 파일 누락
        fs::remove_file(pdf_dir.join("klaw-guide-ko.pdf")).unwrap();
        let missing_issues = check_pdf_manifest(&root, &guide, true);
        assert!(missing_issues.iter().any(|m| m.contains("생성되지 않음")), "{missing_issues:?}");

        // 경로 이탈 파일명 거부
        let traversal_man = serde_json::json!({
            "ko": { "pdf": "../klaw-guide-ko.pdf", "source_sha256": h_ko },
            "en": { "pdf": "klaw-guide-en.pdf", "source_sha256": h_en }
        });
        fs::write(pdf_dir.join("manifest.json"), traversal_man.to_string()).unwrap();
        let trav_issues = check_pdf_manifest(&root, &guide, true);
        assert!(trav_issues.iter().any(|m| m.contains("파일명이 올바르지 않음")), "{trav_issues:?}");

        // #630: ko/en 이 같은 PDF 파일명을 가리키면 거부
        let dup_man = serde_json::json!({
            "ko": { "pdf": "klaw-guide-en.pdf", "source_sha256": h_ko },
            "en": { "pdf": "klaw-guide-en.pdf", "source_sha256": h_en }
        });
        fs::write(pdf_dir.join("manifest.json"), dup_man.to_string()).unwrap();
        let dup_issues = check_pdf_manifest(&root, &guide, true);
        assert!(dup_issues.iter().any(|m| m.contains("중복됨")), "{dup_issues:?}");

        // 손상된 manifest.json 을 조용히 통과시키지 않고 오류로 보고
        fs::write(pdf_dir.join("manifest.json"), "{broken json").unwrap();
        let bad_json = check_pdf_manifest(&root, &guide, true);
        assert!(bad_json.iter().any(|m| m.contains("JSON 구문이 올바르지 않음")), "{bad_json:?}");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn affected_returns_failure_when_chapter_load_fails() {
        let root = setup_fake_guide_root("affected-load-fail");
        // setup_fake_guide_root의 장은 머리말이 없어 load_chapters가 FAIL을 낸다.
        for args in [
            ["init", "-q"].as_slice(),
            ["config", "user.email", "test@example.invalid"].as_slice(),
            ["config", "user.name", "Test"].as_slice(),
            ["add", "."].as_slice(),
            ["commit", "-qm", "init"].as_slice(),
        ] {
            let status = std::process::Command::new("git")
                .args(args)
                .current_dir(&root)
                .status()
                .unwrap();
            assert!(status.success());
        }
        let code = run(&[
            "--root".into(),
            root.to_string_lossy().into_owned(),
            "--affected".into(),
            "HEAD".into(),
        ]);
        assert_eq!(code, 1);
        let _ = fs::remove_dir_all(&root);
    }
}

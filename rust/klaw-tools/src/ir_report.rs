//! 사람이 읽는 현황 보고서(IR 보고서) 생성기 (`scripts/ir_report.py` Rust 포팅, #285, #366).
//!
//! 사용:
//!   klaw-tools ir-report github --out github.json [--repo owner/repo]
//!   klaw-tools ir-report apply DIR FILE.json...
//!   klaw-tools ir-report render DIR [--date YYYY-MM-DD] [--days 7] [--github FILE] [--findings FILE] [--comment-file FILE]
//!   klaw-tools ir-report guard DIR
//!   klaw-tools ir-report comment REPORT.md

use chrono::{DateTime, Duration, NaiveDate, TimeZone, Utc};
use regex::Regex;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use crate::{ir_findings, ir_metrics as M, sensitive_guard};

const REPO: &str = "klaw-lean4/klaw-lean4";
const URL: &str = "https://github.com/klaw-lean4/klaw-lean4";
const START: &str = "<!-- 코멘트 시작: 이 줄과 끝 줄 사이만 사람이 고칩니다 -->";
const END: &str = "<!-- 코멘트 끝 -->";
const GRADE_NOTE: &str = "A 구조 결함(커널 확인), B 모든 상황에서 충돌, C 증인이 있거나 읽기에 따라 충돌, M 기계적 신호";

fn corpus_name(c: &str) -> &str {
    match c {
        "law" | "law_admrul" => "법령·행정규칙",
        "ordin" => "자치법규",
        "admrul" => "행정규칙",
        "detc" => "헌재결정례",
        "decc" => "행정심판례",
        "expc" => "법령해석례",
        "licbyl" => "별표·서식 목록",
        "prec" => "판례",
        "trty" => "조약",
        other => other,
    }
}

fn level_name(k: &str) -> &str {
    match k {
        "0" => "헌법",
        "1" => "법률",
        "2" => "대통령령",
        "3" => "총리령·부령",
        "4" => "행정규칙",
        "5" => "조례",
        "6" => "규칙",
        other => other,
    }
}

fn reason_name(k: &str) -> &str {
    match k {
        "unknownPredicate" => "모르는 술어",
        "grammar" => "문법에 맞는 읽기가 없음",
        "tooLong" => "문장이 너무 김",
        "itemGrammar" => "각 호의 문법",
        other => other,
    }
}

fn kind_name(k: &str) -> &str {
    match k {
        "danglingArticle" => "없는 조 인용",
        "danglingPara" => "없는 항 인용",
        "danglingItem" => "없는 호 인용",
        "danglingMok" => "없는 목 인용",
        "danglingAnnex" => "없는 별표·서식 인용",
        "deletedArticle" => "삭제된 조 인용",
        "deletedPara" => "삭제된 항 인용",
        "duplicateArticle" => "같은 조 번호가 둘",
        "addendumDangling" => "부칙의 없는 조 인용",
        "delegationUnreceived" => "위임 미이행 후보",
        "junyongCycle" => "준용 순환",
        "unconstitutionalInForce" => "위헌 결정 조문이 남음",
        "unconstitutionalAmendedAfter" => "위헌 결정 뒤 개정됨",
        other => other,
    }
}

pub fn esc(s: &str) -> String {
    let collapsed = s.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out = String::with_capacity(collapsed.len());
    for c in collapsed.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '|' => out.push_str("&#124;"),
            '{' => out.push_str("&#123;"),
            '}' => out.push_str("&#125;"),
            '[' => out.push_str("&#91;"),
            ']' => out.push_str("&#93;"),
            '*' => out.push_str("&#42;"),
            '`' => out.push_str("&#96;"),
            '@' => out.push_str("&#64;"),
            _ => out.push(c),
        }
    }
    out
}

fn fmt_comma(v: i64) -> String {
    let neg = v < 0;
    let s = v.unsigned_abs().to_string();
    let bytes = s.as_bytes();
    let mut out = String::new();
    for (i, &b) in bytes.iter().enumerate() {
        if i > 0 && (bytes.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(b as char);
    }
    if neg { format!("-{out}") } else { out }
}

fn fmt_opt(v: Option<i64>) -> String {
    v.map(fmt_comma).unwrap_or_else(|| "모름".into())
}

fn pct(a: Option<i64>, b: Option<i64>) -> Option<f64> {
    let (a, b) = (a?, b?);
    if b == 0 { None } else { Some(100.0 * (a as f64) / (b as f64)) }
}

fn p2(v: Option<f64>) -> String {
    match v {
        None => "모름".into(),
        Some(x) => {
            let capped = if (x - 100.0).abs() < 1e-12 { 100.0 } else { x.min(99.99) };
            format!("{capped:.2}%")
        }
    }
}

fn diff_f64(new: Option<f64>, old: Option<f64>, is_pct: bool) -> String {
    let (Some(n), Some(o)) = (new, old) else {
        return "비교할 값 없음".into();
    };
    let d = n - o;
    if is_pct {
        if (d * 100.0).round() == 0.0 {
            "변화 없음".into()
        } else {
            format!("{d:+.2}%p")
        }
    } else {
        let di = d.round() as i64;
        if di == 0 {
            "변화 없음".into()
        } else if di > 0 {
            format!("+{}", fmt_comma(di))
        } else {
            fmt_comma(di)
        }
    }
}

fn table(head: &[&str], rows: &[Vec<String>], right: &[usize]) -> String {
    let mut lines = Vec::with_capacity(rows.len() + 2);
    lines.push(format!("| {} |", head.join(" | ")));
    let sep: Vec<&str> = (0..head.len())
        .map(|i| if right.contains(&i) { "---:" } else { "---" })
        .collect();
    lines.push(format!("|{}|", sep.join("|")));
    for r in rows {
        lines.push(format!("| {} |", r.join(" | ")));
    }
    lines.join("\n")
}

fn commit_link(sha: &str) -> String {
    let short: String = sha.chars().take(7).collect();
    format!("[`{short}`]({URL}/commit/{sha})")
}

pub fn fetch_github(repo: &str) -> Value {
    let at = Utc::now().with_timezone(&M::kst()).format("%Y-%m-%dT%H:%M:%S%:z").to_string();
    let mut items = Vec::new();
    let mut page = 1usize;
    loop {
        let out = Command::new("gh")
            .args(["api", &format!("repos/{repo}/issues?state=all&per_page=100&page={page}")])
            .output();
        let Ok(o) = out else {
            return json!({"at": at, "error": "GitHub API 를 읽지 못함"});
        };
        if !o.status.success() {
            return json!({"at": at, "error": "GitHub API 를 읽지 못함"});
        }
        let Ok(Value::Array(arr)) = serde_json::from_slice::<Value>(&o.stdout) else {
            return json!({"at": at, "error": "GitHub API 를 읽지 못함"});
        };
        let count = arr.len();
        for x in arr {
            let mut labels: Vec<String> = x
                .get("labels")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|lb| lb.get("name").and_then(Value::as_str).map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();
            labels.sort();
            items.push(json!({
                "number": x.get("number").cloned().unwrap_or(Value::Null),
                "title": x.get("title").cloned().unwrap_or(Value::Null),
                "created": x.get("created_at").cloned().unwrap_or(Value::Null),
                "closed": x.get("closed_at").cloned().unwrap_or(Value::Null),
                "pr": x.get("pull_request").is_some(),
                "merged": x.get("pull_request").and_then(|p| p.get("merged_at")).cloned().unwrap_or(Value::Null),
                "labels": labels,
                "milestone": x.get("milestone").and_then(|m| m.get("title")).cloned().unwrap_or(Value::Null),
            }));
        }
        if count < 100 {
            items.sort_by_key(|x| x.get("number").and_then(Value::as_i64).unwrap_or(0));
            return json!({"at": at, "items": items});
        }
        page += 1;
    }
}

pub fn chart(title: &str, points: &BTreeMap<String, Vec<Option<f64>>>, labels: &[String], is_pct: bool) -> String {
    let (w, h, left, right, top, bottom) = (720.0_f64, 280.0_f64, 72.0_f64, 130.0_f64, 64.0_f64, 40.0_f64);
    let series_colors = ["#257de0", "#f47230", "#00b894", "#f2a600"];
    let mut lo = f64::INFINITY;
    let mut hi = f64::NEG_INFINITY;
    for vs in points.values() {
        for v in vs.iter().flatten() {
            lo = lo.min(*v);
            hi = hi.max(*v);
        }
    }
    if !lo.is_finite() {
        lo = 0.0;
        hi = 1.0;
    }
    let pad = if (hi - lo) > 0.0 {
        (hi - lo) * 0.15
    } else if hi.abs() > 0.0 {
        hi.abs() * 0.01
    } else {
        1.0
    };
    lo = (lo - pad).max(0.0);
    hi += pad;
    let k = (labels.len().saturating_sub(1)).max(1) as f64;
    let x_pos = |i: usize| {
        left + (w - left - right) * if labels.len() > 1 { i as f64 / k } else { 0.5 }
    };
    let y_pos = |v: f64| h - bottom - (h - top - bottom) * (v - lo) / (hi - lo);
    let fmt = |v: f64| {
        if is_pct {
            format!("{v:.2}%")
        } else {
            fmt_comma(v.round() as i64)
        }
    };

    let mut o = vec![
        format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {w} {h}" width="{w}" height="{h}" role="img" aria-label="{}" font-family="system-ui, sans-serif">"##,
            esc(title)
        ),
        format!(r##"<rect width="{w}" height="{h}" fill="#ffffff"/>"##),
        format!(
            r##"<text x="16.0" y="24.0" fill="#191919" font-size="15" text-anchor="start" font-weight="600">{}</text>"##,
            esc(title)
        ),
    ];
    for i in 0..4 {
        let v = lo + (hi - lo) * (i as f64) / 3.0;
        let y = y_pos(v);
        o.push(format!(
            r##"<line x1="{left}" x2="{}" y1="{y:.1}" y2="{y:.1}" stroke="#e4e4e4"/>"##,
            w - right
        ));
        o.push(format!(
            r##"<text x="{:.1}" y="{:.1}" fill="#666666" font-size="12" text-anchor="end">{}</text>"##,
            left - 8.0,
            y + 4.0,
            esc(&fmt(v))
        ));
    }
    let step = labels.len().div_ceil(6).max(1);
    for (i, s) in labels.iter().enumerate() {
        if (labels.len() - 1 - i) % step == 0 {
            o.push(format!(
                r##"<text x="{:.1}" y="{:.1}" fill="#666666" font-size="12" text-anchor="middle">{}</text>"##,
                x_pos(i),
                h - 14.0,
                esc(s)
            ));
        }
    }
    let mut ends: Vec<(f64, f64, String)> = Vec::new();
    let mut lx = 16.0;
    for (j, (s, vs)) in points.iter().enumerate() {
        let c = series_colors[j % series_colors.len()];
        if points.len() > 1 {
            o.push(format!(r##"<rect x="{lx}" y="36" width="10" height="10" rx="2" fill="{c}"/>"##));
            o.push(format!(
                r##"<text x="{:.1}" y="45.0" fill="#666666" font-size="12" text-anchor="start">{}</text>"##,
                lx + 16.0,
                esc(s)
            ));
            lx += 40.0 + 13.0 * (s.chars().count() as f64);
        }
        let mut run = Vec::new();
        for (i, v) in vs.iter().enumerate() {
            if let Some(val) = v {
                run.push(format!("{:.1},{:.1}", x_pos(i), y_pos(*val)));
            } else {
                if run.len() > 1 {
                    o.push(format!(
                        r##"<polyline points="{}" fill="none" stroke="{c}" stroke-width="2"/>"##,
                        run.join(" ")
                    ));
                }
                run.clear();
            }
        }
        if run.len() > 1 {
            o.push(format!(
                r##"<polyline points="{}" fill="none" stroke="{c}" stroke-width="2"/>"##,
                run.join(" ")
            ));
        }
        let mut last_known = None;
        for (i, v) in vs.iter().enumerate() {
            if let Some(val) = v {
                o.push(format!(
                    r##"<circle cx="{:.1}" cy="{:.1}" r="4" fill="{c}" stroke="#ffffff" stroke-width="2"/>"##,
                    x_pos(i),
                    y_pos(*val)
                ));
                last_known = Some((i, *val));
            }
        }
        if let Some((i, val)) = last_known {
            ends.push((y_pos(val) + 4.0, x_pos(i) + 10.0, fmt(val)));
        }
    }
    ends.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    let mut prev: Option<f64> = None;
    for (mut y, x, lbl) in ends {
        if let Some(py) = prev {
            y = y.max(py + 15.0);
        }
        prev = Some(y);
        o.push(format!(
            r##"<text x="{x:.1}" y="{y:.1}" fill="#191919" font-size="13" text-anchor="start">{}</text>"##,
            esc(&lbl)
        ));
    }
    o.push("</svg>".into());
    o.join("\n") + "\n"
}

pub fn read_comment(path: &Path) -> Result<Option<String>, String> {
    if !path.is_file() {
        return Ok(None);
    }
    let text = fs::read_to_string(path).map_err(|e| e.to_string())?;
    let sc = text.matches(START).count();
    let ec = text.matches(END).count();
    if sc != 1 || ec != 1 {
        return Err(format!(
            "{}: 코멘트의 시작·끝 줄이 없거나 여러 번 나옴. 사람이 쓴 글을 잃지 않게 멈춤",
            path.display()
        ));
    }
    let si = text.find(START).unwrap();
    let ei = text.find(END).unwrap();
    if si > ei {
        return Err(format!("{}: 코멘트 시작·끝 순서 오류", path.display()));
    }
    let inner = &text[si + START.len()..ei];
    Ok(Some(inner.trim_matches('\n').to_string()))
}

pub fn apply(dir: &Path, items: &[Value]) -> Result<(), String> {
    let data = dir.join("data");
    for it in items {
        let typ = it.get("type").and_then(Value::as_str).unwrap_or("");
        if typ == "build" {
            let row = it.get("row").ok_or("row 없음")?;
            M::upsert(&data.join("metrics.jsonl"), row)?;
            let rows = M::read_rows(&data.join("metrics.jsonl"))?;
            if let Some(last) = rows.last() {
                if M::row_key(last) == M::row_key(row) {
                    let mut b = it
                        .get("detail")
                        .and_then(Value::as_object)
                        .cloned()
                        .unwrap_or_default();
                    b.insert("commit".into(), row.get("commit").cloned().unwrap_or(Value::Null));
                    b.insert(
                        "findings_in_build".into(),
                        it.get("findings_in_build").cloned().unwrap_or(json!({})),
                    );
                    let txt = serde_json::to_string_pretty(&Value::Object(b)).unwrap_or_default() + "\n";
                    M::write_atomic(&data.join("build.json"), &txt)?;
                }
            }
        } else if typ == "failure" && M::is_sha40(it.get("commit").and_then(Value::as_str).unwrap_or("")) {
            let mut old = M::records(&data.join("failures.jsonl")).unwrap_or_default();
            let f = json!({
                "at": it.get("at").cloned().unwrap_or(Value::Null),
                "commit": it.get("commit").cloned().unwrap_or(Value::Null),
                "snapshot": it.get("snapshot").cloned().unwrap_or(Value::Null),
            });
            if !old.contains(&f) {
                old.push(f);
                old.sort_by(|a, b| {
                    a.get("at")
                        .and_then(Value::as_str)
                        .cmp(&b.get("at").and_then(Value::as_str))
                });
                let body = old
                    .iter()
                    .map(|x| serde_json::to_string(x).unwrap_or_default() + "\n")
                    .collect::<String>();
                M::write_atomic(&data.join("failures.jsonl"), &body)?;
            }
        } else {
            return Err("빌드 기록의 꼴이 아님".into());
        }
    }
    Ok(())
}

pub fn guard_dir(dir: &Path) -> Vec<String> {
    let mut hits = Vec::new();
    fn walk(root: &Path, cur: &Path, hits: &mut Vec<String>) {
        let Ok(rd) = fs::read_dir(cur) else { return };
        let mut ents: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
        ents.sort();
        for p in ents {
            if p.file_name().and_then(|s| s.to_str()) == Some(".git") {
                continue;
            }
            if p.is_dir() {
                walk(root, &p, hits);
            } else if p.is_file() {
                if let Ok(bytes) = fs::read(&p) {
                    let text = String::from_utf8_lossy(&bytes);
                    let found = sensitive_guard::check("Write", &json!({"content": text}));
                    let rel = p.strip_prefix(root).unwrap_or(&p).display();
                    for lbl in found {
                        hits.push(format!("{rel}: {lbl}"));
                    }
                }
            }
        }
    }
    walk(dir, dir, &mut hits);
    hits
}

fn known_limits(readme: &str) -> String {
    let mut out = Vec::new();
    static RX_LIM: OnceLock<Regex> = OnceLock::new();
    let rx_lim = RX_LIM.get_or_init(|| Regex::new(r"(?ms)^### 한계\n(.*?)(?:^#|\z)").unwrap());
    if let Some(c) = rx_lim.captures(readme) {
        out.push(c[1].trim().to_string());
    }
    let text = if out.is_empty() {
        "문서에서 한계 절을 찾지 못했습니다.".to_string()
    } else {
        out.join("\n\n")
    };
    let text = text.replace("{{", "&#123;&#123;").replace("{%", "&#123;%");
    text.lines()
        .map(|ln| format!("> {ln}").trim_end().to_string())
        .collect::<Vec<_>>()
        .join("\n")
}

fn char_slice(s: &str, start: usize, end: usize) -> String {
    if end <= start {
        return String::new();
    }
    s.chars().skip(start).take(end - start).collect()
}

pub fn render(
    dir: &Path,
    day: NaiveDate,
    github: Option<Value>,
    findings: &[Value],
    days: i64,
    comment_override: Option<String>,
) -> Result<String, String> {
    let reports = dir.join("reports");
    let comment = match comment_override {
        Some(c) => c,
        None => read_comment(&reports.join("latest.md"))?.unwrap_or_default(),
    };
    let errs = ir_findings::check(findings);
    if !errs.is_empty() {
        return Err(format!("발견 목록 검사 실패: {}", errs.join("; ")));
    }
    let data = dir.join("data");
    let build = M::load_obj(&data.join("build.json")).unwrap_or_default();
    let known = build
        .get("findings_in_build")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let mut marked = String::new();
    for f in findings {
        let mut obj = f.as_object().cloned().unwrap_or_default();
        let id = obj.get("id").and_then(Value::as_str).unwrap_or("");
        obj.insert("in_build".into(), known.get(id).cloned().unwrap_or(Value::Null));
        marked.push_str(&serde_json::to_string(&Value::Object(obj)).unwrap_or_default());
        marked.push('\n');
    }
    M::write_atomic(&data.join("findings.jsonl"), &marked)?;

    let kst = M::kst();
    let end_dt = kst
        .from_local_datetime(&(day + Duration::days(1)).and_hms_opt(0, 0, 0).unwrap())
        .unwrap();
    let start_dt = end_dt - Duration::days(days);
    let rows: Vec<Value> = M::read_rows(&data.join("metrics.jsonl"))?
        .into_iter()
        .filter(|r| {
            r.get("finished")
                .and_then(Value::as_str)
                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                .map(|dt| dt < end_dt)
                .unwrap_or(false)
        })
        .collect();
    let gh = github.unwrap_or_else(|| json!({"at": null, "error": "읽지 않음"}));
    let mut used: BTreeSet<&str> = BTreeSet::new();
    let mut charts: BTreeMap<String, String> = BTreeMap::new();

    let build_line = if let Some(r) = rows.last() {
        used.insert("m");
        let fin = r.get("finished").and_then(Value::as_str).unwrap_or("");
        let commit = r.get("commit").and_then(Value::as_str).unwrap_or("");
        let sdate = r
            .get("snapshot")
            .and_then(|s| s.get("date"))
            .and_then(Value::as_str)
            .unwrap_or("날짜 모름");
        format!(
            "빌드 지표는 {}에 끝난 전체 빌드(커밋 {}, 법령 스냅샷 {sdate})의 값입니다.[^m]",
            char_slice(fin, 0, 10),
            commit_link(commit)
        )
    } else {
        "아직 기록된 전체 빌드가 없습니다.".into()
    };

    let rate_of = |r: &Value, a: &str, b: &str| -> Option<f64> {
        let corps = r.get("corpora")?.as_object()?;
        let mut sa = 0i64;
        let mut sb = 0i64;
        for m in corps.values() {
            sa += m.get(a)?.as_i64()?;
            sb += m.get(b)?.as_i64()?;
        }
        pct(Some(sa), Some(sb))
    };
    let total_of = |r: &Value, k: &str| -> Option<i64> {
        let corps = r.get("corpora")?.as_object()?;
        let mut s = 0i64;
        for m in corps.values() {
            s += m.get(k)?.as_i64()?;
        }
        Some(s)
    };

    let last_r = rows.last();
    let prev_r = if rows.len() > 1 { Some(&rows[rows.len() - 2]) } else { None };
    let since = prev_r
        .and_then(|p| p.get("finished").and_then(Value::as_str))
        .map(|s| format!("앞 빌드({})", char_slice(s, 0, 10)))
        .unwrap_or_default();
    used.insert("m");
    used.insert("f");
    used.insert("g");
    let v_refs = last_r.and_then(|r| rate_of(r, "refs_ok", "refs"));
    let p_refs = prev_r.and_then(|r| rate_of(r, "refs_ok", "refs"));
    let v_parse = last_r.and_then(|r| rate_of(r, "parsed", "units"));
    let p_parse = prev_r.and_then(|r| rate_of(r, "parsed", "units"));
    let v_audit = last_r.and_then(|r| total_of(r, "audit_declarations"));
    let p_audit = prev_r.and_then(|r| total_of(r, "audit_declarations"));
    let sum_rows = vec![
        vec![
            "유효 인용률".into(),
            p2(v_refs),
            if prev_r.is_none() { "첫 보고".into() } else { format!("{} · {since}", diff_f64(v_refs, p_refs, true)) },
            "[^m]".into(),
        ],
        vec![
            "IR 파싱률".into(),
            p2(v_parse),
            if prev_r.is_none() { "첫 보고".into() } else { format!("{} · {since}", diff_f64(v_parse, p_parse, true)) },
            "[^m]".into(),
        ],
        vec![
            "공리 감사를 통과한 Lean 선언".into(),
            fmt_opt(v_audit),
            if prev_r.is_none() {
                "첫 보고".into()
            } else {
                format!("{} · {since}", diff_f64(v_audit.map(|x| x as f64), p_audit.map(|x| x as f64), false))
            },
            "[^m]".into(),
        ],
    ];
    let summary = format!(
        "{}\n\n유효 인용률은 인용한 조·항·호가 실제로 있는 비율이고, IR 파싱률은 문장을 규범 형식으로 읽은 비율입니다. 공리 감사 선언 수는 빌드 실행마다 센 수의 합이라 고유한 선언의 수보다 큽니다.",
        table(&["지표", "값", "증감 · 비교한 때", "출처"], &sum_rows, &[1])
    );

    let series = if rows.is_empty() {
        "기록된 전체 빌드가 없습니다.".into()
    } else {
        let slice = &rows[rows.len().saturating_sub(12)..];
        let labels: Vec<String> = slice
            .iter()
            .map(|r| {
                let s = r.get("finished").and_then(Value::as_str).unwrap_or("");
                if s.chars().count() >= 10 {
                    char_slice(s, 5, 10)
                } else {
                    s.to_string()
                }
            })
            .collect();
        let mut corp_names: Vec<String> = Vec::new();
        for r in slice {
            if let Some(cs) = r.get("corpora").and_then(Value::as_object) {
                for k in cs.keys() {
                    if !corp_names.contains(k) {
                        corp_names.push(k.clone());
                    }
                }
            }
        }
        let mut out_parts = Vec::new();
        for (slug, title, is_pct) in [
            ("refs", "유효 인용률 (%)", true),
            ("parse", "IR 파싱률 (%)", true),
            ("audit", "공리 감사를 통과한 Lean 선언 수", false),
        ] {
            let mut pts: BTreeMap<String, Vec<Option<f64>>> = BTreeMap::new();
            let mut any = false;
            for c in &corp_names {
                let vs: Vec<Option<f64>> = slice
                    .iter()
                    .map(|r| {
                        let m = r.get("corpora")?.get(c)?;
                        match slug {
                            "refs" => pct(m.get("refs_ok").and_then(Value::as_i64), m.get("refs").and_then(Value::as_i64)),
                            "parse" => pct(m.get("parsed").and_then(Value::as_i64), m.get("units").and_then(Value::as_i64)),
                            _ => m.get("audit_declarations").and_then(Value::as_i64).map(|x| x as f64),
                        }
                    })
                    .collect();
                if vs.iter().any(Option::is_some) {
                    any = true;
                }
                pts.insert(corpus_name(c).to_string(), vs);
            }
            if any {
                charts.insert(format!("{slug}.svg"), chart(title, &pts, &labels, is_pct));
                out_parts.push(format!("![빌드별 {title}](charts/{day}/{slug}.svg)"));
            }
        }
        out_parts.push(format!("등급: {GRADE_NOTE}.[^m]"));
        out_parts.join("\n\n")
    };

    let fields = if build.is_empty() {
        "빌드의 세부 기록이 없습니다.".into()
    } else {
        used.insert("b");
        let mut body = Vec::new();
        if let Some(levels) = build.get("levels").and_then(Value::as_object) {
            for (c, lv) in levels {
                if let Some(lvo) = lv.as_object() {
                    for (k, v) in lvo {
                        let ok = v.get("ok").and_then(Value::as_i64).unwrap_or(0);
                        let fail = v.get("fail").and_then(Value::as_i64).unwrap_or(0);
                        body.push(vec![
                            corpus_name(c).into(),
                            level_name(k).into(),
                            fmt_comma(ok + fail),
                            p2(pct(Some(ok), Some(ok + fail))),
                        ]);
                    }
                }
            }
        }
        format!(
            "### 법령 위계별 파싱\n\n{}\n\n신호 수는 대조하지 않은 후보입니다.[^b]",
            table(&["코퍼스", "위계", "문장 단위", "IR 파싱률"], &body, &[2, 3])
        )
    };

    let finding_section = format!("대조 끝난 발견 {}건[^f]", findings.len());
    let readme = fs::read_to_string("README.md").unwrap_or_default();
    used.insert("l");
    let limits = format!(
        "### 알려진 한계\n\nklaw-lean4 README의 글입니다.[^l]\n\n{}",
        known_limits(&readme)
    );
    let progress = if gh.get("items").is_some() {
        format!("GitHub 기록 기준 ({} ~ {}).[^g]", start_dt.date_naive(), day)
    } else {
        format!(
            "갱신 실패({})[^g]",
            gh.get("at").and_then(Value::as_str).unwrap_or("읽지 않음")
        )
    };

    let mut source_lines = Vec::new();
    for k in &used {
        let desc = match *k {
            "m" => "이 보고서 레포의 `data/metrics.jsonl`".to_string(),
            "b" => "이 보고서 레포의 `data/build.json`".to_string(),
            "f" => format!("klaw-lean4의 [`docs/ir-report/findings.jsonl`]({URL}/blob/develop/docs/ir-report/findings.jsonl)"),
            "g" => format!("[{REPO}]({URL}) 의 이슈와 PR"),
            "l" => format!("klaw-lean4의 [`README.md`]({URL}/blob/develop/README.md) \"한계\" 절"),
            _ => continue,
        };
        source_lines.push(format!("[^{k}]: {desc}"));
    }
    let sources = source_lines.join("\n");

    let mut parts_map = BTreeMap::new();
    parts_map.insert("date", day.to_string());
    parts_map.insert("period", format!("{}부터 {day}까지 {days}일", start_dt.date_naive()));
    parts_map.insert("build_line", build_line);
    parts_map.insert("summary", summary);
    parts_map.insert("series", series);
    parts_map.insert("fields", fields);
    parts_map.insert("findings", finding_section);
    parts_map.insert("limits", limits);
    parts_map.insert("progress", progress);
    parts_map.insert("comment", format!("{START}\n{comment}\n{END}"));
    parts_map.insert("sources", sources);

    let tpl = fs::read_to_string("docs/ir-report/template.md")
        .unwrap_or_else(|_| "# klaw-lean4 현황 보고서 ({{date}})\n\n{{period}}\n\n{{build_line}}\n\n{{summary}}\n\n{{series}}\n\n{{fields}}\n\n{{findings}}\n\n{{limits}}\n\n{{progress}}\n\n{{comment}}\n\n{{sources}}\n".into());
    static RX_VAR: OnceLock<Regex> = OnceLock::new();
    let rx_var = RX_VAR.get_or_init(|| Regex::new(r"\{\{(\w+)\}\}").unwrap());
    let text = rx_var
        .replace_all(&tpl, |c: &regex::Captures| {
            parts_map.get(&c[1]).cloned().unwrap_or_default()
        })
        .into_owned();

    for (fname, svg) in charts {
        M::write_atomic(&reports.join("charts").join(day.to_string()).join(fname), &svg)?;
    }
    M::write_atomic(&reports.join(format!("{day}.md")), &text)?;
    M::write_atomic(&reports.join("latest.md"), &text)?;
    let _ = (reason_name, kind_name);
    Ok(text)
}

pub fn run(args: &[String]) -> i32 {
    if args.is_empty() || args[0] == "-h" || args[0] == "--help" {
        eprintln!("usage: klaw-tools ir-report <github|apply|render|guard|comment> [options]");
        return if args.is_empty() { 2 } else { 0 };
    }
    let cmd = args[0].as_str();
    match cmd {
        "github" => {
            let mut repo = REPO.to_string();
            let mut out: Option<PathBuf> = None;
            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "--repo" if i + 1 < args.len() => { repo = args[i + 1].clone(); i += 2; }
                    "--out" if i + 1 < args.len() => { out = Some(PathBuf::from(&args[i + 1])); i += 2; }
                    other => { eprintln!("ir-report github: 알 수 없는 인자: {other}"); return 2; }
                }
            }
            let Some(out_path) = out else { eprintln!("--out 필요"); return 2; };
            let got = fetch_github(&repo);
            let txt = serde_json::to_string_pretty(&got).unwrap_or_default() + "\n";
            if let Err(e) = M::write_atomic(&out_path, &txt) {
                eprintln!("ir-report: {e}");
                return 1;
            }
            if let Some(err) = got.get("error").and_then(Value::as_str) {
                eprintln!("{err}");
                return 1;
            }
            0
        }
        "apply" => {
            if args.len() < 3 {
                eprintln!("usage: klaw-tools ir-report apply DIR FILE.json...");
                return 2;
            }
            let dir = Path::new(&args[1]);
            let mut items = Vec::new();
            for p in &args[2..] {
                match fs::read_to_string(p).and_then(|s| {
                    serde_json::from_str::<Value>(&s)
                        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
                }) {
                    Ok(v) => items.push(v),
                    Err(e) => { eprintln!("ir-report: {p}: {e}"); return 1; }
                }
            }
            if let Err(e) = apply(dir, &items) {
                eprintln!("ir-report: {e}");
                return 1;
            }
            0
        }
        "render" => {
            if args.len() < 2 {
                eprintln!("usage: klaw-tools ir-report render DIR [--date YYYY-MM-DD] [--days 7] [--github FILE] [--findings FILE] [--comment-file FILE]");
                return 2;
            }
            let dir = PathBuf::from(&args[1]);
            let mut day = Utc::now().with_timezone(&M::kst()).date_naive();
            let mut days = 7i64;
            let mut github_path: Option<PathBuf> = None;
            let mut findings_path = PathBuf::from("docs/ir-report/findings.jsonl");
            let mut comment_file: Option<PathBuf> = None;
            let mut i = 2;
            while i < args.len() {
                match args[i].as_str() {
                    "--date" if i + 1 < args.len() => {
                        match NaiveDate::parse_from_str(&args[i + 1], "%Y-%m-%d") {
                            Ok(d) => day = d,
                            Err(e) => { eprintln!("--date 오류: {e}"); return 2; }
                        }
                        i += 2;
                    }
                    "--days" if i + 1 < args.len() => {
                        days = args[i + 1].parse().unwrap_or(7);
                        i += 2;
                    }
                    "--github" if i + 1 < args.len() => { github_path = Some(PathBuf::from(&args[i + 1])); i += 2; }
                    "--findings" if i + 1 < args.len() => { findings_path = PathBuf::from(&args[i + 1]); i += 2; }
                    "--comment-file" if i + 1 < args.len() => { comment_file = Some(PathBuf::from(&args[i + 1])); i += 2; }
                    other => { eprintln!("ir-report render: 알 수 없는 인자: {other}"); return 2; }
                }
            }
            let gh = github_path.and_then(|p| fs::read_to_string(p).ok()).and_then(|s| serde_json::from_str(&s).ok());
            let findings = ir_findings::load(&findings_path).unwrap_or_default();
            let comment = comment_file.and_then(|p| fs::read_to_string(p).ok()).map(|s| s.trim_matches('\n').to_string());
            match render(&dir, day, gh, &findings, days, comment) {
                Ok(_) => { println!("reports/{day}.md"); 0 }
                Err(e) => { eprintln!("ir-report: {e}"); 1 }
            }
        }
        "guard" => {
            let Some(d) = args.get(1) else { eprintln!("usage: klaw-tools ir-report guard DIR"); return 2; };
            let hits = guard_dir(Path::new(d));
            if !hits.is_empty() {
                eprintln!("민감 정보로 보이는 것이 있음:\n{}", hits.join("\n"));
                return 2;
            }
            println!("민감 정보 검사 통과");
            0
        }
        "comment" => {
            let Some(f) = args.get(1) else { eprintln!("usage: klaw-tools ir-report comment FILE"); return 2; };
            match read_comment(Path::new(f)) {
                Ok(c) => { println!("{}", c.unwrap_or_default()); 0 }
                Err(e) => { eprintln!("ir-report: {e}"); 1 }
            }
        }
        other => {
            eprintln!("ir-report: 알 수 없는 명령: {other}");
            2
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chart_generates_svg_and_escapes() {
        let mut pts = BTreeMap::new();
        pts.insert("법령".into(), vec![Some(90.5), Some(92.1)]);
        let svg = chart("유효 인용률 (%)", &pts, &["12-10".into(), "12-14".into()], true);
        assert!(svg.starts_with("<svg ") && svg.contains("polyline") && svg.contains("92.10%"));
    }

    #[test]
    fn esc_neutralizes_markdown_and_liquid() {
        assert_eq!(esc("a|b<c>{{x}}@u"), "a&#124;b&lt;c&gt;&#123;&#123;x&#125;&#125;&#64;u");
    }

    #[test]
    fn char_slice_and_render_handle_non_ascii_timestamps_without_panic() {
        assert_eq!(char_slice("2026-12-15T09:00:00+09:00", 5, 10), "12-15");
        assert_eq!(char_slice("2026년12월15일", 0, 10), "2026년12월15");
        assert_eq!(char_slice("2026년12월15일", 5, 10), "12월15");
        assert_eq!(char_slice("짧음", 0, 10), "짧음");

        let dir = std::env::temp_dir().join(format!("klaw_ir_rep_utf8_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("data")).unwrap();
        fs::write(
            dir.join("data/metrics.jsonl"),
            "{\"schema\":1,\"finished\":\"2026-12-14T12:00:00+09:00\",\"commit\":\"624477f93a0c70630ffc9a602e28c9d19f12b674\",\"snapshot\":{\"date\":\"2026-12-14\",\"sha256\":null},\"corpora\":{\"law\":{\"laws\":10,\"refs\":20,\"refs_ok\":19,\"units\":10,\"parsed\":10,\"audit_declarations\":100}},\"build\":{\"seconds\":60,\"peak_bytes\":null}}\n",
        )
        .unwrap();
        let day = NaiveDate::from_ymd_opt(2026, 12, 15).unwrap();
        let _ = render(&dir, day, None, &[], 7, None);
        let _ = fs::remove_dir_all(&dir);
    }
}

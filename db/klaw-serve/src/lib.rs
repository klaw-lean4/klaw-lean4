//! `#388` Part 5 (Plane 2): `db/openapi.yaml` 읽기 전용 HTTP 질의 서버 및 시점 분리 라우터.
//!
//! - 기준일(`as_of`) 미지정 시 Plane 1 로컬 정규 저장소(`klaw-store`: `KlawGraph` CSR/CSC + 세대 매니페스트)로 응답한다.
//! - 기준일(`as_of=YYYY-MM-DD`) 지정 시 Plane 2 시점 백엔드(`Plane2Snapshot` 또는 PostgreSQL 17 `psql` 어댑터)로만
//!   라우팅하여 시점 불일치(temporal skew)를 원천 차단한다.

use klaw_query::{dot_fold, load_abbreviations_if_present, load_jsonl_vec};
use klaw_store::graph::{EdgeKind, KlawGraph};
use klaw_store::ingest::{StoredConflict, StoredNorm};
use klaw_store::manifest::{verify_store, LawManifestRow, StoreManifest};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};

// ============================================================
// OpenAPI 3.1 응답 스키마 (`db/openapi.yaml` 1:1 대응)
// ============================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HealthStatus {
    pub ok: bool,
    pub plane1_generation: u64,
    pub snap_date: String,
    pub plane2_pg_enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LawVersion {
    pub mst: String,
    pub law_id: String,
    pub kind: String,
    pub level: String,
    pub name: String,
    pub promulgated: Option<String>,
    pub effective: String,
    pub valid: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArticleItem {
    pub mst: String,
    pub law_id: String,
    pub part: String,
    pub jo: i32,
    pub jo_br: i32,
    pub ord: i32,
    pub title: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImpactClosureResponse {
    pub target_law_id: String,
    pub as_of: Option<String>,
    pub plane: String,
    pub impacted_law_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImpactHop {
    pub hop: usize,
    pub law_id: String,
    pub via_kind: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerifyFinding {
    pub id: u64,
    pub snap_date: String,
    pub law_id: String,
    pub peer_law_id: Option<String>,
    pub finding_kind: String,
    pub grade: String,
    pub lean_theorem: String,
    pub summary: String,
}

// ============================================================
// 날짜·식별자·URL 유틸리티
// ============================================================

/// `YYYY-MM-DD` 형식 및 달력 유효성 검증 후 `(year, month, day)` 정수를 반환한다.
pub fn parse_iso_date(s: &str) -> Result<(i32, u32, u32), String> {
    let b = s.as_bytes();
    if !s.is_ascii() || b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return Err(format!("유효하지 않은 YYYY-MM-DD 날짜 형식: {s}"));
    }
    let y: i32 = s[0..4]
        .parse()
        .map_err(|_| format!("유효하지 않은 연도: {s}"))?;
    let m: u32 = s[5..7]
        .parse()
        .map_err(|_| format!("유효하지 않은 월: {s}"))?;
    let d: u32 = s[8..10]
        .parse()
        .map_err(|_| format!("유효하지 않은 일: {s}"))?;
    if !(1..=12).contains(&m) {
        return Err(format!("월 범위 오류(1..12): {s}"));
    }
    let leap = (y % 4 == 0 && y % 100 != 0) || (y % 400 == 0);
    let max_d = match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => unreachable!(),
    };
    if d < 1 || d > max_d {
        return Err(format!("일 범위 오류(1..{max_d}): {s}"));
    }
    Ok((y, m, d))
}

/// `YYYYMMDD` 또는 `YYYY-MM-DD` 문자열을 ISO `YYYY-MM-DD`로 정규화한다.
pub fn normalize_date_str(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if parse_iso_date(trimmed).is_ok() {
        return Some(trimmed.to_string());
    }
    let digits: String = trimmed.chars().filter(|c| c.is_ascii_digit()).collect();
    if digits.len() == 8 {
        let cand = format!("{}-{}-{}", &digits[0..4], &digits[4..6], &digits[6..8]);
        if parse_iso_date(&cand).is_ok() {
            return Some(cand);
        }
    }
    None
}

/// PostgreSQL 반개구간 `daterange` (`[YYYY-MM-DD,YYYY-MM-DD)` 또는 `[YYYY-MM-DD,)`) 포함 여부를 판정한다.
pub fn daterange_contains(valid: &str, as_of: &str) -> bool {
    let Ok(target) = parse_iso_date(as_of) else {
        return false;
    };
    let t = valid.trim();
    if t.len() < 3 {
        return false;
    }
    let inc_lo = t.starts_with('[');
    let inc_hi = t.ends_with(']');
    let inner = &t[1..t.len() - 1];
    let Some((lo_s, hi_s)) = inner.split_once(',') else {
        return false;
    };
    let lo_s = lo_s.trim();
    if !lo_s.is_empty() {
        let Ok(lo) = parse_iso_date(lo_s) else {
            return false;
        };
        if inc_lo {
            if target < lo {
                return false;
            }
        } else if target <= lo {
            return false;
        }
    }
    let hi_s = hi_s.trim();
    if !hi_s.is_empty() && hi_s != "infinity" {
        let Ok(hi) = parse_iso_date(hi_s) else {
            return false;
        };
        if inc_hi {
            if target > hi {
                return false;
            }
        } else if target >= hi {
            return false;
        }
    }
    true
}

/// URL 경로·쿼리 퍼센트 디코딩 (UTF-8 검증 포함).
pub fn percent_decode(input: &str, plus_as_space: bool) -> Result<String, String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' if plus_as_space => {
                out.push(b' ');
                i += 1;
            }
            b'%' => {
                if i + 2 >= bytes.len() {
                    return Err(format!("불완전한 퍼센트 인코딩: {input}"));
                }
                let hi = (bytes[i + 1] as char)
                    .to_digit(16)
                    .ok_or_else(|| format!("잘못된 hex 문자: {input}"))?;
                let lo = (bytes[i + 2] as char)
                    .to_digit(16)
                    .ok_or_else(|| format!("잘못된 hex 문자: {input}"))?;
                out.push(((hi << 4) | lo) as u8);
                i += 3;
            }
            ch => {
                out.push(ch);
                i += 1;
            }
        }
    }
    String::from_utf8(out).map_err(|_| "UTF-8 디코딩 실패".to_string())
}

fn parse_query_map(raw_query: Option<&str>) -> Result<BTreeMap<String, String>, String> {
    let mut map = BTreeMap::new();
    let Some(q) = raw_query else {
        return Ok(map);
    };
    for pair in q.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k_raw, v_raw) = pair.split_once('=').unwrap_or((pair, ""));
        let k = percent_decode(k_raw, true)?;
        let v = percent_decode(v_raw, true)?;
        map.insert(k, v);
    }
    Ok(map)
}

fn edge_kind_str(k: EdgeKind) -> &'static str {
    match k {
        EdgeKind::Cite => "cite",
        EdgeKind::Junyong => "junyong",
        EdgeKind::Delegate => "delegate",
        EdgeKind::Amend => "amend",
    }
}

fn classify_kind_and_level(raw_kind: &str, name: &str) -> (String, String) {
    let rk = raw_kind.trim();
    if rk == "admrul" || rk.contains("훈령") || rk.contains("예규") || rk.contains("고시") || rk.contains("행정규칙") {
        return ("admrul".into(), "행정규칙".into());
    }
    if rk == "ordin" || rk.contains("조례") || rk.contains("자치") {
        let lvl = if rk.contains("규칙") || name.ends_with("규칙") {
            "규칙"
        } else {
            "조례"
        };
        return ("ordin".into(), lvl.into());
    }
    let lvl = if rk.contains("헌법") || name.contains("헌법") {
        "헌법"
    } else if rk.contains("대통령령") || name.ends_with("시행령") {
        "대통령령"
    } else if rk.contains("총리령") || rk.contains("부령") || rk.contains("규칙") || name.ends_with("시행규칙") {
        "총리령·부령"
    } else {
        "법률"
    };
    ("law".into(), lvl.into())
}

fn normalize_finding_kind(raw: &str) -> String {
    match raw {
        "conflict" | "qty_conflict" | "def_conflict" | "typing" | "deleg" | "cap" | "bracket"
        | "fault" => raw.to_string(),
        other if other.contains("Deleg") || other.contains("deleg") => "deleg".into(),
        other if other.contains("cap") || other.contains("Cap") => "cap".into(),
        other if other.contains("bracket") || other.contains("Bracket") => "bracket".into(),
        _ => "fault".into(),
    }
}

// ============================================================
// Plane 2 시점 백엔드 (오프라인 스냅샷 + PostgreSQL 17 `psql` 어댑터)
// ============================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TemporalEdge {
    pub src_law_id: String,
    pub dst_law_id: String,
    pub edge_kind: String,
    pub valid: String,
}

/// 오프라인·CI 결정적 검증 및 경량 시점 이력 서빙용 Plane 2 스냅샷 번들.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Plane2Snapshot {
    #[serde(default)]
    pub versions: Vec<LawVersion>,
    #[serde(default)]
    pub articles: Vec<ArticleItem>,
    #[serde(default)]
    pub edges: Vec<TemporalEdge>,
    #[serde(default)]
    pub findings: Vec<VerifyFinding>,
}

impl Plane2Snapshot {
    pub fn load_json(path: &Path) -> Result<Self, String> {
        let raw = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        serde_json::from_str(&raw).map_err(|e| format!("{}: {e}", path.display()))
    }
}

pub enum Plane2Backend {
    Snapshot(Plane2Snapshot),
    Psql { psql_cmd: String },
}

fn sql_quote_literal(s: &str) -> String {
    format!("'{}'", s.replace('\0', "").replace('\'', "''"))
}

fn split_cmd_tokens(raw: &str) -> Result<Vec<String>, String> {
    let mut tokens = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    for ch in raw.chars() {
        match (quote, ch) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), c) => cur.push(c),
            (None, '\'' | '"') => quote = Some(ch),
            (None, c) if c.is_whitespace() => {
                if !cur.is_empty() {
                    tokens.push(std::mem::take(&mut cur));
                }
            }
            (None, c) => cur.push(c),
        }
    }
    if quote.is_some() {
        return Err("닫히지 않은 따옴표가 포함된 --pg-psql 명령".into());
    }
    if !cur.is_empty() {
        tokens.push(cur);
    }
    Ok(tokens)
}

fn run_psql_json_lines(psql_cmd: &str, sql: &str) -> Result<Vec<String>, String> {
    let tokens = split_cmd_tokens(psql_cmd)?;
    let Some((prog, rest)) = tokens.split_first() else {
        return Err("빈 --pg-psql 명령".into());
    };
    let mut cmd = Command::new(prog);
    for arg in rest {
        cmd.arg(arg);
    }
    cmd.args(["-X", "-A", "-t", "-q"]);
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| format!("psql 실행 실패: {e}"))?;
    if let Some(mut sin) = child.stdin.take() {
        let preamble = "SET standard_conforming_strings = on;\nSET default_transaction_read_only = on;\n";
        sin.write_all(preamble.as_bytes())
            .and_then(|_| sin.write_all(sql.as_bytes()))
            .map_err(|e| format!("psql stdin 쓰기 실패: {e}"))?;
    }
    let out = child
        .wait_with_output()
        .map_err(|e| format!("psql 대기 실패: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "psql 종료 오류({}): {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(String::from)
        .collect())
}

impl Plane2Backend {
    pub fn get_law(&self, law_id: &str, as_of: &str) -> Result<Option<LawVersion>, String> {
        match self {
            Self::Snapshot(snap) => Ok(snap
                .versions
                .iter()
                .find(|v| v.law_id == law_id && daterange_contains(&v.valid, as_of))
                .cloned()),
            Self::Psql { psql_cmd } => {
                let sql = format!(
                    "SELECT row_to_json(t) FROM (\
                     SELECT lv.mst, lv.law_id, l.kind, l.level, lv.name, \
                            lv.promulgated::text AS promulgated, lv.effective::text AS effective, \
                            lv.valid::text AS valid \
                     FROM law_version lv JOIN law l ON l.law_id = lv.law_id \
                     WHERE lv.law_id = {} AND lv.valid @> {}::date \
                     ORDER BY lv.effective DESC, lv.mst DESC LIMIT 1\
                     ) t;\n",
                    sql_quote_literal(law_id),
                    sql_quote_literal(as_of)
                );
                let lines = run_psql_json_lines(psql_cmd, &sql)?;
                match lines.first() {
                    Some(ln) => serde_json::from_str::<LawVersion>(ln)
                        .map(Some)
                        .map_err(|e| format!("PG LawVersion 역직렬화 실패: {e}")),
                    None => Ok(None),
                }
            }
        }
    }

    pub fn list_articles(&self, law_id: &str, as_of: &str) -> Result<Option<Vec<ArticleItem>>, String> {
        match self {
            Self::Snapshot(snap) => {
                let Some(ver) = snap
                    .versions
                    .iter()
                    .find(|v| v.law_id == law_id && daterange_contains(&v.valid, as_of))
                else {
                    return Ok(None);
                };
                let mut items: Vec<ArticleItem> = snap
                    .articles
                    .iter()
                    .filter(|a| a.mst == ver.mst)
                    .cloned()
                    .collect();
                items.sort_by(|a, b| {
                    a.part
                        .cmp(&b.part)
                        .then_with(|| a.jo.cmp(&b.jo))
                        .then_with(|| a.jo_br.cmp(&b.jo_br))
                        .then_with(|| a.ord.cmp(&b.ord))
                });
                Ok(Some(items))
            }
            Self::Psql { psql_cmd } => {
                if self.get_law(law_id, as_of)?.is_none() {
                    return Ok(None);
                }
                let sql = format!(
                    "SELECT row_to_json(t) FROM (\
                     SELECT a.mst, a.law_id, a.part, a.jo, a.jo_br, a.ord, a.title, a.text \
                     FROM article a \
                     WHERE a.law_id = {} AND a.valid @> {}::date \
                     ORDER BY a.part ASC, a.jo ASC, a.jo_br ASC, a.ord ASC\
                     ) t;\n",
                    sql_quote_literal(law_id),
                    sql_quote_literal(as_of)
                );
                let lines = run_psql_json_lines(psql_cmd, &sql)?;
                let mut out = Vec::with_capacity(lines.len());
                for ln in lines {
                    out.push(
                        serde_json::from_str::<ArticleItem>(&ln)
                            .map_err(|e| format!("PG ArticleItem 역직렬화 실패: {e}"))?,
                    );
                }
                Ok(Some(out))
            }
        }
    }

    /// `002_deps.sql` `impact_law_closure` 와 동일한 1-컬럼 `UNION` 역방향 도달 폐포.
    pub fn impact_closure(&self, target_law_id: &str, as_of: &str) -> Result<Vec<String>, String> {
        match self {
            Self::Snapshot(snap) => {
                let mut rev_adj: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
                for e in &snap.edges {
                    if !e.dst_law_id.is_empty() && daterange_contains(&e.valid, as_of) {
                        rev_adj
                            .entry(e.dst_law_id.as_str())
                            .or_default()
                            .insert(e.src_law_id.as_str());
                    }
                }
                let mut visited: BTreeSet<String> = BTreeSet::new();
                let mut q: VecDeque<String> = VecDeque::new();
                visited.insert(target_law_id.to_string());
                q.push_back(target_law_id.to_string());
                while let Some(cur) = q.pop_front() {
                    if let Some(srcs) = rev_adj.get(cur.as_str()) {
                        for &src in srcs {
                            if visited.insert(src.to_string()) {
                                q.push_back(src.to_string());
                            }
                        }
                    }
                }
                Ok(visited.into_iter().collect())
            }
            Self::Psql { psql_cmd } => {
                let sql = format!(
                    "SELECT impacted_law_id FROM impact_law_closure({}, {}::date) ORDER BY impacted_law_id ASC;\n",
                    sql_quote_literal(target_law_id),
                    sql_quote_literal(as_of)
                );
                run_psql_json_lines(psql_cmd, &sql)
            }
        }
    }

    /// `002_deps.sql` `shortest_impact_path` 와 동일한 결정적 역방향 레벨 BFS.
    pub fn shortest_path(
        &self,
        target_law_id: &str,
        from_law_id: &str,
        as_of: &str,
        max_hops: usize,
    ) -> Result<Vec<ImpactHop>, String> {
        match self {
            Self::Snapshot(snap) => {
                let mut edges: Vec<(String, String, String)> = snap
                    .edges
                    .iter()
                    .filter(|e| !e.dst_law_id.is_empty() && daterange_contains(&e.valid, as_of))
                    .map(|e| (e.src_law_id.clone(), e.dst_law_id.clone(), e.edge_kind.clone()))
                    .collect();
                Ok(bfs_shortest_reverse_path(
                    target_law_id,
                    from_law_id,
                    max_hops,
                    &mut edges,
                ))
            }
            Self::Psql { psql_cmd } => {
                let sql = format!(
                    "SELECT row_to_json(t) FROM (\
                     SELECT hop, law_id, via_kind FROM shortest_impact_path({}, {}, {}::date, {})\
                     ) t;\n",
                    sql_quote_literal(target_law_id),
                    sql_quote_literal(from_law_id),
                    sql_quote_literal(as_of),
                    max_hops
                );
                let lines = run_psql_json_lines(psql_cmd, &sql)?;
                let mut out = Vec::with_capacity(lines.len());
                for ln in lines {
                    out.push(
                        serde_json::from_str::<ImpactHop>(&ln)
                            .map_err(|e| format!("PG ImpactHop 역직렬화 실패: {e}"))?,
                    );
                }
                Ok(out)
            }
        }
    }
}

/// `002_deps.sql` `shortest_impact_path` 와 완전히 동일한 타이브레이킹(`ORDER BY src ASC, dst ASC, kind ASC`) 역방향 BFS.
fn bfs_shortest_reverse_path(
    target_law_id: &str,
    from_law_id: &str,
    max_hops: usize,
    edges: &mut Vec<(String, String, String)>,
) -> Vec<ImpactHop> {
    if target_law_id.is_empty() || from_law_id.is_empty() || target_law_id == from_law_id {
        return Vec::new();
    }
    edges.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)).then_with(|| a.2.cmp(&b.2)));
    edges.dedup();

    let mut visited: Vec<String> = vec![target_law_id.to_string()];
    let mut visited_set: BTreeSet<String> = [target_law_id.to_string()].into_iter().collect();
    let mut parent_idx: Vec<usize> = vec![0];
    let mut via_kind: Vec<String> = vec![String::new()];
    let mut frontier: BTreeSet<String> = [target_law_id.to_string()].into_iter().collect();
    let mut hop = 0usize;
    let mut found_idx: Option<usize> = None;

    while hop < max_hops && !frontier.is_empty() && found_idx.is_none() {
        hop += 1;
        let mut next_frontier = BTreeSet::new();
        for (src, dst, kind) in edges.iter() {
            if !frontier.contains(dst) || visited_set.contains(src) {
                continue;
            }
            let p_pos = visited.iter().position(|x| x == dst).unwrap_or(0);
            visited.push(src.clone());
            visited_set.insert(src.clone());
            parent_idx.push(p_pos);
            via_kind.push(kind.clone());
            next_frontier.insert(src.clone());
            if src == from_law_id {
                found_idx = Some(visited.len() - 1);
                break;
            }
        }
        frontier = next_frontier;
    }

    let Some(mut cur) = found_idx else {
        return Vec::new();
    };
    let mut chain: Vec<(String, String)> = Vec::new();
    while cur > 0 {
        chain.push((visited[cur].clone(), via_kind[cur].clone()));
        cur = parent_idx[cur];
    }
    chain.reverse();
    chain
        .into_iter()
        .enumerate()
        .map(|(idx, (lid, vk))| ImpactHop {
            hop: idx + 1,
            law_id: lid,
            via_kind: vk,
        })
        .collect()
}

// ============================================================
// Plane 1 + Plane 2 통합 애플리케이션 상태 및 HTTP 라우터
// ============================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PortalWorkerNode {
    pub worker_id: String,
    pub worker: String,
    pub online: bool,
    pub last_heartbeat_age_sec: u64,
    pub cpu_pct: f64,
    pub free_disk_gb: f64,
    pub gpu: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gpu_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gpu_backend: Option<String>,
    pub gpu_busy: bool,
    pub vram_free_mb: u64,
    pub active_leases: u64,
    pub completed_jobs: u64,
    pub audit_pass_rate: f64,
    pub last_seen: f64,
    #[serde(skip_serializing, default)]
    pub last_seen_secs: f64,
}

#[derive(Debug, Clone)]
pub struct PortalWorkerMetrics {
    pub audit_sample_bps: u64,
    pub determinism_failures: u64,
    pub min_idle_vram_mb: u64,
    pub heartbeat_interval_sec: u64,
}

impl Default for PortalWorkerMetrics {
    fn default() -> Self {
        Self {
            audit_sample_bps: 100,
            determinism_failures: 0,
            min_idle_vram_mb: 2048,
            heartbeat_interval_sec: 30,
        }
    }
}

pub struct ServeState {
    pub manifest: StoreManifest,
    pub graph: KlawGraph,
    pub manifest_by_id: BTreeMap<String, LawManifestRow>,
    pub bare_to_law_id: BTreeMap<String, String>,
    pub abrv_to_law_id: BTreeMap<String, String>,
    pub norms_by_law: BTreeMap<String, Vec<StoredNorm>>,
    pub findings: Vec<VerifyFinding>,
    pub plane2: Option<Plane2Backend>,
    pub openapi_yaml: Option<String>,
    pub portal_jobs: Mutex<Vec<serde_json::Value>>,
    pub portal_reviews: Mutex<Vec<serde_json::Value>>,
    pub reviews_file: Option<PathBuf>,
    pub reviews_file_explicit: bool,
    pub coordinator_state_path: Option<PathBuf>,
    pub portal_workers: Mutex<BTreeMap<String, PortalWorkerNode>>,
    pub portal_worker_metrics: Mutex<PortalWorkerMetrics>,
}

impl ServeState {
    pub fn load(
        store_dir: &Path,
        plane2: Option<Plane2Backend>,
        openapi_path: Option<&Path>,
    ) -> Result<Self, String> {
        let default_reviews = store_dir.join("portal_reviews.jsonl");
        Self::load_with_options(
            store_dir,
            plane2,
            openapi_path,
            Some(default_reviews),
            false,
            None,
        )
    }

    pub fn load_with_options(
        store_dir: &Path,
        plane2: Option<Plane2Backend>,
        openapi_path: Option<&Path>,
        reviews_file: Option<PathBuf>,
        reviews_file_explicit: bool,
        coordinator_state_path: Option<PathBuf>,
    ) -> Result<Self, String> {
        let (manifest, graph) = verify_store(store_dir)?;
        let rows: Vec<LawManifestRow> =
            load_jsonl_vec(&store_dir.join(&manifest.laws_manifest_file))?;
        let mut manifest_by_id = BTreeMap::new();
        let mut bare_to_law_id = BTreeMap::new();
        for r in rows {
            if !r.superseded {
                bare_to_law_id
                    .entry(r.bare_id.clone())
                    .or_insert_with(|| r.law_id.clone());
                manifest_by_id.insert(r.law_id.clone(), r);
            }
        }

        let norms: Vec<StoredNorm> = match &manifest.norms_file {
            Some(nf) => load_jsonl_vec(&store_dir.join(nf))?,
            None => Vec::new(),
        };
        let mut norms_by_law: BTreeMap<String, Vec<StoredNorm>> = BTreeMap::new();
        for n in norms {
            norms_by_law.entry(n.law_id.clone()).or_default().push(n);
        }

        let raw_conflicts: Vec<StoredConflict> = match &manifest.conflicts_file {
            Some(cf) => load_jsonl_vec(&store_dir.join(cf))?,
            None => Vec::new(),
        };
        let snap_iso =
            normalize_date_str(&manifest.snap_date).unwrap_or_else(|| "2026-12-14".into());
        let mut findings = Vec::with_capacity(raw_conflicts.len());
        for (idx, c) in raw_conflicts.into_iter().enumerate() {
            let grade = match c.grade.as_str() {
                "A" | "B" | "C" | "M" => c.grade,
                _ => "M".into(),
            };
            findings.push(VerifyFinding {
                id: (idx + 1) as u64,
                snap_date: snap_iso.clone(),
                law_id: c.law_a,
                peer_law_id: if c.law_b.trim().is_empty() {
                    None
                } else {
                    Some(c.law_b)
                },
                finding_kind: normalize_finding_kind(&c.conflict_kind),
                grade,
                lean_theorem: c.lean_theorem,
                summary: c.summary,
            });
        }
        if let Some(Plane2Backend::Snapshot(snap)) = &plane2 {
            if findings.is_empty() && !snap.findings.is_empty() {
                findings = snap.findings.clone();
            }
        }

        let mut abrv_to_law_id = BTreeMap::new();
        for a in load_abbreviations_if_present(store_dir, &manifest) {
            let folded = dot_fold(&a.abrv);
            if !folded.is_empty() {
                abrv_to_law_id.entry(folded).or_insert_with(|| a.law_id.clone());
            }
            abrv_to_law_id.entry(a.abrv).or_insert(a.law_id);
        }

        let openapi_yaml = match openapi_path {
            Some(p) if p.is_file() => Some(fs::read_to_string(p).map_err(|e| e.to_string())?),
            _ => None,
        };

        let loaded_reviews = match &reviews_file {
            Some(p) if p.is_file() => load_reviews_jsonl(p)?,
            _ => Vec::new(),
        };

        let resolved_coord = coordinator_state_path.or_else(|| {
            let cand = store_dir.join("remote_coord").join("state.json");
            if cand.is_file() {
                Some(cand)
            } else {
                None
            }
        });

        Ok(Self {
            manifest,
            graph,
            manifest_by_id,
            bare_to_law_id,
            abrv_to_law_id,
            norms_by_law,
            findings,
            plane2,
            openapi_yaml,
            portal_jobs: Mutex::new(Vec::new()),
            portal_reviews: Mutex::new(loaded_reviews),
            reviews_file,
            reviews_file_explicit,
            coordinator_state_path: resolved_coord,
            portal_workers: Mutex::new(BTreeMap::new()),
            portal_worker_metrics: Mutex::new(PortalWorkerMetrics::default()),
        })
    }

    fn resolve_plane1_law_id(&self, raw_id: &str) -> String {
        if self.graph.find_law_idx(raw_id).is_some() {
            return raw_id.to_string();
        }
        if let Some(mapped) = self.bare_to_law_id.get(raw_id) {
            return mapped.clone();
        }
        if let Some((_, bare)) = raw_id.split_once(':') {
            if let Some(mapped) = self.bare_to_law_id.get(bare) {
                return mapped.clone();
            }
        }
        if let Some(mapped) = self.abrv_to_law_id.get(raw_id) {
            return mapped.clone();
        }
        let folded = dot_fold(raw_id);
        if !folded.is_empty() {
            if let Some(mapped) = self.abrv_to_law_id.get(&folded) {
                return mapped.clone();
            }
        }
        raw_id.to_string()
    }

    fn plane1_law_version(&self, raw_id: &str) -> Option<LawVersion> {
        let lid = self.resolve_plane1_law_id(raw_id);
        let idx = self.graph.find_law_idx(&lid)? as usize;
        let node = &self.graph.laws[idx];
        let mrow = self.manifest_by_id.get(&node.law_id);
        let eff = normalize_date_str(&node.effective)
            .or_else(|| mrow.and_then(|r| normalize_date_str(&r.effective)))
            .or_else(|| normalize_date_str(&self.manifest.snap_date))
            .unwrap_or_else(|| "2026-12-14".into());
        let prom = mrow.and_then(|r| normalize_date_str(&r.promulgated));
        let (kind, level) = classify_kind_and_level(&node.kind, &node.name);
        let mst = if !node.mst.is_empty() {
            node.mst.clone()
        } else {
            mrow.map(|r| r.mst.clone()).unwrap_or_else(|| node.law_id.clone())
        };
        Some(LawVersion {
            mst,
            law_id: node.law_id.clone(),
            kind,
            level,
            name: node.name.clone(),
            promulgated: prom,
            valid: format!("[{eff},)"),
            effective: eff,
        })
    }

    fn plane1_articles(&self, raw_id: &str) -> Option<Vec<ArticleItem>> {
        let lid = self.resolve_plane1_law_id(raw_id);
        let law_idx = self.graph.find_law_idx(&lid)?;
        let node = &self.graph.laws[law_idx as usize];
        let mst = if !node.mst.is_empty() {
            node.mst.clone()
        } else {
            node.law_id.clone()
        };

        let mut texts_by_jo: BTreeMap<(u32, u16), Vec<String>> = BTreeMap::new();
        if let Some(norms) = self.norms_by_law.get(&node.law_id) {
            for n in norms {
                if !n.text.is_empty() {
                    let entry = texts_by_jo.entry((n.jo, n.jo_br)).or_default();
                    if !entry.contains(&n.text) {
                        entry.push(n.text.clone());
                    }
                }
            }
        }

        let mut seen_keys = BTreeSet::new();
        let mut out = Vec::new();
        for a in self.graph.arts.iter().filter(|a| a.law_idx == law_idx) {
            seen_keys.insert((a.jo, a.jo_br, a.ord));
            let text = texts_by_jo
                .get(&(a.jo, a.jo_br))
                .map(|v| v.join("\n"))
                .unwrap_or_default();
            out.push(ArticleItem {
                mst: mst.clone(),
                law_id: node.law_id.clone(),
                part: "본칙".into(),
                jo: a.jo as i32,
                jo_br: a.jo_br as i32,
                ord: a.ord as i32,
                title: String::new(),
                text,
            });
        }
        for (&(jo, jo_br), lines) in &texts_by_jo {
            if jo > 0 && !seen_keys.contains(&(jo, jo_br, 0)) {
                out.push(ArticleItem {
                    mst: mst.clone(),
                    law_id: node.law_id.clone(),
                    part: "본칙".into(),
                    jo: jo as i32,
                    jo_br: jo_br as i32,
                    ord: 0,
                    title: String::new(),
                    text: lines.join("\n"),
                });
            }
        }
        out.sort_by(|a, b| {
            a.part
                .cmp(&b.part)
                .then_with(|| a.jo.cmp(&b.jo))
                .then_with(|| a.jo_br.cmp(&b.jo_br))
                .then_with(|| a.ord.cmp(&b.ord))
        });
        Some(out)
    }

    fn plane1_impact_closure(&self, raw_id: &str) -> Vec<String> {
        let lid = self.resolve_plane1_law_id(raw_id);
        let Some(start) = self.graph.find_law_idx(&lid) else {
            return vec![raw_id.to_string()];
        };
        let mut visited: BTreeSet<u32> = BTreeSet::new();
        let mut q: VecDeque<u32> = VecDeque::new();
        visited.insert(start);
        q.push_back(start);
        while let Some(v) = q.pop_front() {
            for (src_idx, _) in self.graph.cited_by(v) {
                if (src_idx as usize) < self.graph.laws.len() && visited.insert(src_idx) {
                    q.push_back(src_idx);
                }
            }
        }
        let mut ids: Vec<String> = visited
            .into_iter()
            .map(|i| self.graph.laws[i as usize].law_id.clone())
            .collect();
        ids.sort();
        ids
    }

    fn plane1_shortest_path(
        &self,
        raw_target: &str,
        raw_from: &str,
        max_hops: usize,
    ) -> Vec<ImpactHop> {
        let target = self.resolve_plane1_law_id(raw_target);
        let from = self.resolve_plane1_law_id(raw_from);
        if self.graph.find_law_idx(&target).is_none() || self.graph.find_law_idx(&from).is_none() {
            return Vec::new();
        }
        let mut edges: Vec<(String, String, String)> = Vec::with_capacity(self.graph.edge_count());
        for (u_idx, law) in self.graph.laws.iter().enumerate() {
            for (v_idx, meta) in self.graph.cites(u_idx as u32) {
                if (v_idx as usize) < self.graph.laws.len() {
                    edges.push((
                        law.law_id.clone(),
                        self.graph.laws[v_idx as usize].law_id.clone(),
                        edge_kind_str(meta.kind).to_string(),
                    ));
                }
            }
        }
        bfs_shortest_reverse_path(&target, &from, max_hops, &mut edges)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpResponse {
    pub status: u16,
    pub content_type: &'static str,
    pub body: Vec<u8>,
}

impl HttpResponse {
    fn json<T: Serialize>(status: u16, payload: &T) -> Self {
        let body = serde_json::to_vec(payload).unwrap_or_else(|_| b"{}".to_vec());
        Self {
            status,
            content_type: "application/json; charset=utf-8",
            body,
        }
    }

    fn err(status: u16, code: &str, msg: impl Into<String>) -> Self {
        Self::json(
            status,
            &json!({
                "error": code,
                "message": msg.into()
            }),
        )
    }

    pub fn reason_phrase(&self) -> &'static str {
        match self.status {
            200 => "OK",
            201 => "Created",
            204 => "No Content",
            400 => "Bad Request",
            404 => "Not Found",
            405 => "Method Not Allowed",
            413 => "Payload Too Large",
            414 => "URI Too Long",
            431 => "Request Header Fields Too Large",
            500 => "Internal Server Error",
            503 => "Service Unavailable",
            _ => "OK",
        }
    }
}

/// HTTP 요청 하나를 결정적으로 처리한다 (`GET`/`HEAD` 및 포털 `POST`/`OPTIONS` 허용).
pub fn handle_request(state: &ServeState, method: &str, raw_target: &str) -> HttpResponse {
    handle_request_with_body(state, method, raw_target, &[])
}

pub fn handle_request_with_body(
    state: &ServeState,
    method: &str,
    raw_target: &str,
    body: &[u8],
) -> HttpResponse {
    if method == "OPTIONS" {
        return HttpResponse {
            status: 204,
            content_type: "text/plain; charset=utf-8",
            body: Vec::new(),
        };
    }

    let (raw_path, raw_query) = match raw_target.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (raw_target, None),
    };
    let path = raw_path.trim_end_matches('/');
    let norm_path = if path.is_empty() { "/" } else { path };

    if method == "POST" {
        if norm_path == "/v1/workers/jobs" {
            let payload: serde_json::Value = match serde_json::from_slice(body) {
                Ok(v) => v,
                Err(e) => return HttpResponse::err(400, "invalid_json", format!("잘못된 JSON: {e}")),
            };
            let batch_kind = payload
                .get("batch_kind")
                .or_else(|| payload.get("kind"))
                .and_then(|v| v.as_str())
                .unwrap_or("gpu_earley_batch");
            let shard_id = payload.get("shard_id").and_then(|v| v.as_str()).unwrap_or("law_p01");
            let req_gpu = payload
                .get("req_gpu")
                .and_then(|v| v.as_bool())
                .unwrap_or(batch_kind != "shard_verify");
            let req_vram_mb = if req_gpu {
                payload
                    .get("req_vram_mb")
                    .or_else(|| payload.get("vram_mb"))
                    .and_then(|v| v.as_u64())
                    .unwrap_or(1536)
            } else {
                0
            };
            let mut jobs = state.portal_jobs.lock().unwrap();
            let next_num = jobs
                .iter()
                .filter_map(|j| {
                    j.get("job_id")
                        .and_then(|v| v.as_str())
                        .and_then(|s| s.strip_prefix("job-"))
                        .and_then(|n| n.parse::<usize>().ok())
                })
                .max()
                .unwrap_or(0)
                .max(jobs.len())
                + 1;
            let job_id = format!("job-{:04}", next_num);
            let now = chrono_like_now();
            let job = json!({
                "job_id": job_id,
                "shard_id": shard_id,
                "batch_kind": batch_kind,
                "kind": batch_kind,
                "req_gpu": req_gpu,
                "req_vram_mb": req_vram_mb,
                "state": "queued",
                "status": "queued",
                "worker": null,
                "attempts": 0,
                "audit_sampled": false,
                "updated_at": now,
                "created_at": now
            });
            jobs.insert(0, job.clone());
            return HttpResponse::json(201, &job);
        }
        if let Some(rest) = norm_path.strip_prefix("/v1/workers/jobs/") {
            if let Some(job_id) = rest.strip_suffix("/cancel") {
                let mut jobs = state.portal_jobs.lock().unwrap();
                let now = chrono_like_now();
                for j in jobs.iter_mut() {
                    if j.get("job_id").and_then(|v| v.as_str()) == Some(job_id) {
                        if let Some(obj) = j.as_object_mut() {
                            obj.insert("state".into(), json!("cancelled"));
                            obj.insert("status".into(), json!("cancelled"));
                            obj.insert("updated_at".into(), json!(now));
                        }
                        return HttpResponse::json(200, &json!({ "ok": true, "job_id": job_id }));
                    }
                }
                return HttpResponse::err(404, "not_found", format!("작업을 찾을 수 없음: {job_id}"));
            }
        }
        if norm_path == "/v1/workers/heartbeat" {
            let payload: serde_json::Value = match serde_json::from_slice(body) {
                Ok(v) => v,
                Err(e) => return HttpResponse::err(400, "invalid_json", format!("잘못된 JSON: {e}")),
            };
            let worker_id = payload
                .get("worker_id")
                .or_else(|| payload.get("worker"))
                .or_else(|| payload.get("alias"))
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let Some(worker_id) = worker_id else {
                return HttpResponse::err(400, "invalid_worker_id", "worker_id 또는 alias가 필요합니다");
            };
            let gpu_busy = payload.get("gpu_busy").and_then(|v| v.as_bool()).unwrap_or(false);
            let vram_free_mb = payload.get("vram_free_mb").and_then(|v| v.as_u64()).unwrap_or(0);
            let explicit_gpu_name = payload
                .get("gpu_name")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let explicit_gpu_backend = payload
                .get("gpu_backend")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| s.to_ascii_lowercase());
            let (gpu, gpu_name) = match payload.get("gpu") {
                Some(serde_json::Value::Bool(b)) => (*b, explicit_gpu_name),
                Some(serde_json::Value::String(s)) => {
                    let trimmed = s.trim();
                    let lower = trimmed.to_ascii_lowercase();
                    let has_gpu = !trimmed.is_empty() && lower != "false" && lower != "none" && lower != "0";
                    let gname = explicit_gpu_name.or_else(|| if has_gpu { Some(trimmed.to_string()) } else { None });
                    (has_gpu, gname)
                }
                _ => (gpu_busy || vram_free_mb > 0 || explicit_gpu_name.is_some(), explicit_gpu_name),
            };
            let gpu_backend = explicit_gpu_backend.or_else(|| if !gpu { Some("cpu".to_string()) } else { None });
            let cpu_pct = payload
                .get("cpu_pct")
                .or_else(|| payload.get("cpu"))
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0);
            let free_disk_gb = payload.get("free_disk_gb").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let active_leases = payload
                .get("active_leases")
                .or_else(|| payload.get("leases"))
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            let completed_jobs = payload.get("completed_jobs").and_then(|v| v.as_u64()).unwrap_or(0);
            let audit_pass_rate = payload.get("audit_pass_rate").and_then(|v| v.as_f64()).unwrap_or(100.0);
            let online = payload.get("online").and_then(|v| v.as_bool()).unwrap_or(true);
            let now_secs = now_unix_secs_f64();

            {
                let mut metrics = state.portal_worker_metrics.lock().unwrap();
                if let Some(bps) = payload.get("audit_sample_bps").and_then(|v| v.as_u64()) {
                    metrics.audit_sample_bps = bps;
                }
                if let Some(fails) = payload.get("determinism_failures").and_then(|v| v.as_u64()) {
                    metrics.determinism_failures = fails;
                }
            }

            let node = PortalWorkerNode {
                worker_id: worker_id.clone(),
                worker: worker_id.clone(),
                online,
                last_heartbeat_age_sec: 0,
                cpu_pct,
                free_disk_gb,
                gpu,
                gpu_name,
                gpu_backend,
                gpu_busy,
                vram_free_mb,
                active_leases,
                completed_jobs,
                audit_pass_rate,
                last_seen: now_secs,
                last_seen_secs: now_secs,
            };
            state
                .portal_workers
                .lock()
                .unwrap()
                .insert(worker_id, node.clone());
            let metrics = state.portal_worker_metrics.lock().unwrap().clone();
            return HttpResponse::json(
                200,
                &json!({
                    "ok": true,
                    "node": node,
                    "audit_sample_bps": metrics.audit_sample_bps,
                    "determinism_failures": metrics.determinism_failures,
                    "min_idle_vram_mb": metrics.min_idle_vram_mb,
                    "heartbeat_interval_sec": metrics.heartbeat_interval_sec,
                }),
            );
        }
        if norm_path == "/v1/workers/config" {
            let payload: serde_json::Value = match serde_json::from_slice(body) {
                Ok(v) => v,
                Err(e) => return HttpResponse::err(400, "invalid_json", format!("잘못된 JSON: {e}")),
            };
            let mut metrics = state.portal_worker_metrics.lock().unwrap();
            if let Some(vram) = payload.get("min_idle_vram_mb").and_then(|v| v.as_u64()) {
                metrics.min_idle_vram_mb = vram;
            }
            if let Some(interval) = payload.get("heartbeat_interval_sec").and_then(|v| v.as_u64()) {
                metrics.heartbeat_interval_sec = interval.max(1);
            }
            if let Some(bps) = payload.get("audit_sample_bps").and_then(|v| v.as_u64()) {
                metrics.audit_sample_bps = bps.min(10_000);
            }
            return HttpResponse::json(
                200,
                &json!({
                    "ok": true,
                    "min_idle_vram_mb": metrics.min_idle_vram_mb,
                    "heartbeat_interval_sec": metrics.heartbeat_interval_sec,
                    "audit_sample_bps": metrics.audit_sample_bps,
                }),
            );
        }
        if norm_path == "/v1/reviews" {
            let payload: serde_json::Value = match serde_json::from_slice(body) {
                Ok(v) => v,
                Err(e) => return HttpResponse::err(400, "invalid_json", format!("잘못된 JSON: {e}")),
            };
            let mut reviews = state.portal_reviews.lock().unwrap();
            let next_num = reviews
                .iter()
                .filter_map(|r| {
                    r.get("id")
                        .and_then(|v| v.as_str())
                        .and_then(|s| s.strip_prefix("rev-"))
                        .and_then(|n| n.parse::<usize>().ok())
                })
                .max()
                .unwrap_or(0)
                .max(reviews.len())
                + 1;
            let id = format!("rev-{:04}", next_num);
            let verdict = payload
                .get("verdict")
                .or_else(|| payload.get("status"))
                .and_then(|v| v.as_str())
                .unwrap_or("needs_discussion");
            let finding_id = payload.get("finding_id").and_then(|v| {
                v.as_str()
                    .map(str::to_string)
                    .or_else(|| v.as_i64().map(|n| n.to_string()))
                    .or_else(|| v.as_u64().map(|n| n.to_string()))
            });
            let review = json!({
                "id": id,
                "law_id": payload.get("law_id").and_then(|v| v.as_str()).unwrap_or(""),
                "art": payload.get("art").and_then(|v| v.as_i64()),
                "finding_id": finding_id,
                "verdict": verdict,
                "status": verdict,
                "note": payload.get("note").and_then(|v| v.as_str()).unwrap_or(""),
                "reviewer": payload.get("reviewer").and_then(|v| v.as_str()).unwrap_or("reviewer"),
                "created_at": chrono_like_now()
            });
            if let Some(ref path) = state.reviews_file {
                if let Err(e) = append_review_jsonl(path, &review) {
                    if state.reviews_file_explicit {
                        return HttpResponse::err(
                            500,
                            "review_persist_failed",
                            format!("리뷰 JSONL 저장 실패: {e}"),
                        );
                    }
                    eprintln!("klaw-serve: 기본 reviews_file 쓰기 건너뜀 ({}): {e}", path.display());
                }
            }
            reviews.insert(0, review.clone());
            return HttpResponse::json(201, &review);
        }
        return HttpResponse::err(405, "method_not_allowed", "읽기 전용 엔드포인트는 GET/HEAD만 허용합니다");
    }

    if method != "GET" && method != "HEAD" {
        return HttpResponse::err(405, "method_not_allowed", "읽기 전용 서버는 GET/HEAD만 허용합니다");
    }

    let query = match parse_query_map(raw_query) {
        Ok(m) => m,
        Err(e) => return HttpResponse::err(400, "invalid_query", e),
    };

    let as_of = match query.get("as_of").map(|s| s.trim()).filter(|s| !s.is_empty()) {
        Some(d) => {
            if let Err(e) = parse_iso_date(d) {
                return HttpResponse::err(400, "invalid_as_of", e);
            }
            Some(d.to_string())
        }
        None => None,
    };

    if norm_path == "/v1/health" {
        let snap =
            normalize_date_str(&state.manifest.snap_date).unwrap_or_else(|| state.manifest.snap_date.clone());
        return HttpResponse::json(
            200,
            &HealthStatus {
                ok: true,
                plane1_generation: state.manifest.version,
                snap_date: snap,
                plane2_pg_enabled: state.plane2.is_some(),
            },
        );
    }

    if norm_path == "/openapi.yaml" || norm_path == "/v1/openapi.yaml" {
        return match &state.openapi_yaml {
            Some(y) => HttpResponse {
                status: 200,
                content_type: "application/yaml; charset=utf-8",
                body: y.as_bytes().to_vec(),
            },
            None => HttpResponse::err(404, "not_found", "openapi.yaml 경로가 설정되지 않았습니다"),
        };
    }

    if norm_path == "/v1/findings" {
        let law_filter = query
            .get("law_id")
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let grade_filter = match query.get("grade").map(|s| s.trim()).filter(|s| !s.is_empty()) {
            Some(g @ ("A" | "B" | "C" | "M")) => Some(g.to_string()),
            Some(other) => {
                return HttpResponse::err(
                    400,
                    "invalid_grade",
                    format!("grade는 A|B|C|M 중 하나여야 합니다: {other}"),
                )
            }
            None => None,
        };
        let limit = match query.get("limit").map(|s| s.trim()).filter(|s| !s.is_empty()) {
            Some(raw_l) => match raw_l.parse::<usize>() {
                Ok(v) if (1..=500).contains(&v) => v,
                _ => {
                    return HttpResponse::err(
                        400,
                        "invalid_limit",
                        format!("limit는 1..500 범위의 정수여야 합니다: {raw_l}"),
                    )
                }
            },
            None => 100,
        };

        let resolved_filter = law_filter.as_deref().map(|f| state.resolve_plane1_law_id(f));
        let out: Vec<&VerifyFinding> = state
            .findings
            .iter()
            .filter(|f| {
                if let Some(gf) = &grade_filter {
                    if &f.grade != gf {
                        return false;
                    }
                }
                if let Some(lf) = law_filter.as_deref() {
                    let rf = resolved_filter.as_deref().unwrap_or(lf);
                    let match_a = f.law_id == lf || f.law_id == rf;
                    let match_b = f
                        .peer_law_id
                        .as_deref()
                        .map(|p| p == lf || p == rf)
                        .unwrap_or(false);
                    if !match_a && !match_b {
                        return false;
                    }
                }
                true
            })
            .take(limit)
            .collect();
        return HttpResponse::json(200, &out);
    }

    if let Some(rest) = norm_path.strip_prefix("/v1/laws/") {
        let segs: Vec<&str> = rest.split('/').collect();
        if segs.is_empty() || segs[0].is_empty() {
            return HttpResponse::err(400, "missing_law_id", "law_id 경로 인자가 비어 있습니다");
        }
        let law_id = match percent_decode(segs[0], false) {
            Ok(s) if !s.trim().is_empty() => s,
            Ok(_) => return HttpResponse::err(400, "missing_law_id", "law_id가 비어 있습니다"),
            Err(e) => return HttpResponse::err(400, "invalid_law_id", e),
        };

        match segs.as_slice() {
            [_] => {
                if let Some(d) = &as_of {
                    let Some(p2) = &state.plane2 else {
                        return HttpResponse::err(
                            503,
                            "plane2_pg_disabled",
                            "과거 기준일(as_of) 질의는 Plane 2 백엔드가 활성화되어야 합니다 (temporal skew 차단)",
                        );
                    };
                    return match p2.get_law(&law_id, d) {
                        Ok(Some(v)) => HttpResponse::json(200, &v),
                        Ok(None) => HttpResponse::err(404, "not_found", "해당 기준일에 유효한 법령 없음"),
                        Err(e) => HttpResponse::err(500, "plane2_error", e),
                    };
                }
                return match state.plane1_law_version(&law_id) {
                    Some(v) => HttpResponse::json(200, &v),
                    None => HttpResponse::err(404, "not_found", "Plane 1 저장소에 해당 법령 없음"),
                };
            }
            [_, "articles"] => {
                if let Some(d) = &as_of {
                    let Some(p2) = &state.plane2 else {
                        return HttpResponse::err(
                            503,
                            "plane2_pg_disabled",
                            "과거 기준일(as_of) 조문 질의는 Plane 2 백엔드가 활성화되어야 합니다",
                        );
                    };
                    return match p2.list_articles(&law_id, d) {
                        Ok(Some(items)) => HttpResponse::json(200, &items),
                        Ok(None) => HttpResponse::err(404, "not_found", "해당 기준일에 유효한 법령 없음"),
                        Err(e) => HttpResponse::err(500, "plane2_error", e),
                    };
                }
                return match state.plane1_articles(&law_id) {
                    Some(items) => HttpResponse::json(200, &items),
                    None => HttpResponse::err(404, "not_found", "Plane 1 저장소에 해당 법령 없음"),
                };
            }
            [_, "impact"] => {
                if let Some(d) = &as_of {
                    let Some(p2) = &state.plane2 else {
                        return HttpResponse::err(
                            503,
                            "plane2_pg_disabled",
                            "과거 기준일(as_of) 영향 폐포 질의는 Plane 2 백엔드가 활성화되어야 합니다",
                        );
                    };
                    return match p2.impact_closure(&law_id, d) {
                        Ok(ids) => HttpResponse::json(
                            200,
                            &ImpactClosureResponse {
                                target_law_id: law_id,
                                as_of: Some(d.clone()),
                                plane: "plane2_pg".into(),
                                impacted_law_ids: ids,
                            },
                        ),
                        Err(e) => HttpResponse::err(500, "plane2_error", e),
                    };
                }
                let resolved_target = state.resolve_plane1_law_id(&law_id);
                let ids = state.plane1_impact_closure(&law_id);
                return HttpResponse::json(
                    200,
                    &ImpactClosureResponse {
                        target_law_id: resolved_target,
                        as_of: None,
                        plane: "plane1_csr".into(),
                        impacted_law_ids: ids,
                    },
                );
            }
            [_, "shortest-path"] => {
                let Some(from_law_id) = query
                    .get("from_law_id")
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                else {
                    return HttpResponse::err(
                        400,
                        "missing_from_law_id",
                        "from_law_id 쿼리 파라미터가 필요합니다",
                    );
                };
                let max_hops = match query.get("max_hops").map(|s| s.trim()).filter(|s| !s.is_empty())
                {
                    Some(raw_h) => match raw_h.parse::<usize>() {
                        Ok(v) if (1..=12).contains(&v) => v,
                        _ => {
                            return HttpResponse::err(
                                400,
                                "invalid_max_hops",
                                format!("max_hops는 1..12 범위의 정수여야 합니다: {raw_h}"),
                            )
                        }
                    },
                    None => 6,
                };

                if let Some(d) = &as_of {
                    let Some(p2) = &state.plane2 else {
                        return HttpResponse::err(
                            503,
                            "plane2_pg_disabled",
                            "과거 기준일(as_of) 최단 경로 질의는 Plane 2 백엔드가 활성화되어야 합니다",
                        );
                    };
                    return match p2.shortest_path(&law_id, &from_law_id, d, max_hops) {
                        Ok(hops) => HttpResponse::json(200, &hops),
                        Err(e) => HttpResponse::err(500, "plane2_error", e),
                    };
                }
                let hops = state.plane1_shortest_path(&law_id, &from_law_id, max_hops);
                return HttpResponse::json(200, &hops);
            }
            _ => {}
        }
    }


    if norm_path == "/v1/laws" {
        let q = query.get("q").map(|s| s.trim().to_ascii_lowercase()).unwrap_or_default();
        let kind_f = query.get("kind").map(|s| s.trim().to_string()).unwrap_or_default();
        let limit = query
            .get("limit")
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or(50)
            .clamp(1, 200);
        let mut out = Vec::new();
        for law_id in state.manifest_by_id.keys() {
            let Some(v) = state.plane1_law_version(law_id) else {
                continue;
            };
            if !kind_f.is_empty() && kind_f != "all" && v.kind != kind_f {
                continue;
            }
            if !q.is_empty()
                && !contains_ascii_case_insensitive(&v.name, &q)
                && !contains_ascii_case_insensitive(&v.law_id, &q)
                && !contains_ascii_case_insensitive(&v.level, &q)
            {
                continue;
            }
            out.push(v);
            if out.len() >= limit {
                break;
            }
        }
        return HttpResponse::json(200, &out);
    }

    if norm_path == "/v1/pipeline/status" {
        let snap = normalize_date_str(&state.manifest.snap_date).unwrap_or_else(|| state.manifest.snap_date.clone());
        return HttpResponse::json(
            200,
            &json!({
                "plane1": {
                    "generation": state.manifest.version,
                    "snap_date": snap,
                    "laws_count": state.manifest.laws_count,
                    "articles_count": state.manifest.arts_count,
                    "ir_units_count": state.norms_by_law.values().map(|v| v.len()).sum::<usize>(),
                    "csr_edges_count": state.manifest.edges_count,
                    "packfile_ram_mb": 512
                },
                "plane2": {
                    "pg_enabled": state.plane2.is_some(),
                    "es_nori_enabled": false,
                    "temporal_routing": "Plane 1 CSR (최신) / Plane 2 PG17 daterange (과거 as_of)"
                },
                "gpu_engine": {
                    "wgpu_backend": "wgpu / Vulkan + CUDA/ROCm 네이티브 커널",
                    "dfa_tagger_active": true,
                    "earley_buckets": ["6..16", "17..32", "33..63"],
                    "norm_sat_atom_cap": 64,
                    "lean_cert_theorem": "KLawC.Theories.ResolutionCert.checkRes_sound",
                    "check_buckets_total": 64,
                    "check_buckets_ready": 64
                }
            }),
        );
    }

    if norm_path == "/v1/workers" {
        let mut jobs = state.portal_jobs.lock().unwrap().clone();
        let now_secs = now_unix_secs_f64();
        let mut nodes_map: BTreeMap<String, PortalWorkerNode> = BTreeMap::new();

        if let Some(ref coord_path) = state.coordinator_state_path {
            if coord_path.is_file() {
                load_coordinator_state_into(coord_path, now_secs, &mut nodes_map, &mut jobs);
            }
        }

        {
            let live_workers = state.portal_workers.lock().unwrap();
            for (k, w) in live_workers.iter() {
                let age_sec = if now_secs >= w.last_seen_secs && w.last_seen_secs > 0.0 {
                    (now_secs - w.last_seen_secs) as u64
                } else {
                    0
                };
                let mut updated = w.clone();
                updated.last_heartbeat_age_sec = age_sec;
                updated.online = w.online && age_sec < 120;
                nodes_map.insert(k.clone(), updated);
            }
        }

        let nodes: Vec<PortalWorkerNode> = nodes_map.into_values().collect();
        let metrics = state.portal_worker_metrics.lock().unwrap().clone();
        return HttpResponse::json(
            200,
            &json!({
                "nodes": nodes,
                "jobs": jobs,
                "audit_sample_bps": metrics.audit_sample_bps,
                "determinism_failures": metrics.determinism_failures,
                "min_idle_vram_mb": metrics.min_idle_vram_mb,
                "heartbeat_interval_sec": metrics.heartbeat_interval_sec
            }),
        );
    }

    if norm_path == "/v1/reviews" {
        let law_filter = query.get("law_id").map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        let reviews = state.portal_reviews.lock().unwrap();
        let filtered: Vec<serde_json::Value> = reviews
            .iter()
            .filter(|r| match &law_filter {
                Some(id) => r.get("law_id").and_then(|x| x.as_str()) == Some(id.as_str()),
                None => true,
            })
            .cloned()
            .collect();
        return HttpResponse::json(200, &filtered);
    }

    HttpResponse::err(404, "not_found", format!("알 수 없는 경로: {norm_path}"))
}

/// 지정된 `TcpListener` 위에서 읽기 전용 HTTP/1.1 서버 루프를 실행한다.
pub fn serve_listener(
    listener: TcpListener,
    state: Arc<ServeState>,
    stop: Option<Arc<AtomicBool>>,
) -> Result<(), String> {
    for incoming in listener.incoming() {
        if let Some(flag) = &stop {
            if flag.load(Ordering::Relaxed) {
                break;
            }
        }
        let Ok(mut stream) = incoming else {
            continue;
        };
        let st = Arc::clone(&state);
        std::thread::spawn(move || {
            let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(5)));
            let _ = stream.set_write_timeout(Some(std::time::Duration::from_secs(5)));
            let Ok(cloned) = stream.try_clone() else {
                return;
            };
            const MAX_BODY_BYTES: usize = 1024 * 1024;
            let mut reader = BufReader::new(cloned);
            let mut req_line = String::new();
            if (&mut reader).take(8193).read_line(&mut req_line).unwrap_or(0) == 0 {
                return;
            }
            let mut too_many_headers = false;
            let mut header_line_too_long = false;
            let mut payload_too_large = false;
            let mut hdr_count = 0usize;
            let mut content_length = 0usize;
            loop {
                let mut hdr = String::new();
                match (&mut reader).take(8193).read_line(&mut hdr) {
                    Ok(0) => break,
                    Ok(_) if hdr == "\r\n" || hdr == "\n" => break,
                    Ok(_) => {
                        if !hdr.ends_with('\n') && hdr.len() >= 8193 {
                            header_line_too_long = true;
                            break;
                        }
                        hdr_count += 1;
                        if hdr_count > 64 {
                            too_many_headers = true;
                            break;
                        }
                        if let Some((k, v)) = hdr.split_once(':') {
                            if k.trim().eq_ignore_ascii_case("content-length") {
                                match v.trim().parse::<usize>() {
                                    Ok(n) if n <= MAX_BODY_BYTES => content_length = n,
                                    Ok(_) => payload_too_large = true,
                                    Err(_) => {
                                        payload_too_large = true;
                                    }
                                }
                            }
                        }
                    }
                    Err(_) => break,
                }
            }
            let mut body_buf = Vec::new();
            let mut body_read_ok = true;
            if !too_many_headers && !header_line_too_long && !payload_too_large && content_length > 0 {
                body_buf.resize(content_length, 0u8);
                if std::io::Read::read_exact(&mut reader, &mut body_buf).is_err() {
                    body_read_ok = false;
                }
            }
            let parts: Vec<&str> = req_line.split_whitespace().collect();
            let resp = if req_line.len() > 8192 {
                HttpResponse::err(414, "uri_too_long", "요청 줄 길이 상한(8KiB) 초과")
            } else if too_many_headers || header_line_too_long {
                HttpResponse::err(431, "headers_too_large", "HTTP 헤더 크기 또는 개수 상한 초과")
            } else if payload_too_large {
                HttpResponse::err(413, "payload_too_large", "요청 본문 크기 상한(1MiB) 초과")
            } else if !body_read_ok {
                HttpResponse::err(400, "incomplete_body", "Content-Length만큼 요청 본문을 읽지 못했습니다")
            } else if parts.len() >= 2 {
                handle_request_with_body(&st, parts[0], parts[1], &body_buf)
            } else {
                HttpResponse::err(400, "bad_request", "잘못된 HTTP 요청 줄")
            };
            let header = format!(
                "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nAccess-Control-Allow-Origin: *\r\nAccess-Control-Allow-Methods: GET, POST, OPTIONS\r\nAccess-Control-Allow-Headers: Content-Type\r\nConnection: close\r\n\r\n",
                resp.status,
                resp.reason_phrase(),
                resp.content_type,
                resp.body.len()
            );
            let _ = stream.write_all(header.as_bytes());
            if parts.first().copied() != Some("HEAD") {
                let _ = stream.write_all(&resp.body);
            }
            let _ = stream.flush();
        });
    }
    Ok(())
}

fn contains_ascii_case_insensitive(haystack: &str, needle: &str) -> bool {
    let nb = needle.as_bytes();
    if nb.is_empty() {
        return true;
    }
    let hb = haystack.as_bytes();
    if nb.len() > hb.len() {
        return false;
    }
    hb.windows(nb.len()).any(|w| w.eq_ignore_ascii_case(nb))
}

fn now_unix_secs_f64() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

fn chrono_like_now() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format!("unix:{secs}")
}

fn load_reviews_jsonl(path: &Path) -> Result<Vec<serde_json::Value>, String> {
    let f = fs::File::open(path)
        .map_err(|e| format!("리뷰 JSONL 열기 실패 ({}): {e}", path.display()))?;
    let reader = BufReader::new(f);
    let mut out = Vec::new();
    for (idx, line_res) in reader.lines().enumerate() {
        let line = line_res
            .map_err(|e| format!("리뷰 JSONL 읽기 실패 ({}:{}): {e}", path.display(), idx + 1))?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut val: serde_json::Value = serde_json::from_str(trimmed).map_err(|e| {
            format!("리뷰 JSONL 파싱 실패 ({}:{}): {e}", path.display(), idx + 1)
        })?;
        if let Some(obj) = val.as_object_mut() {
            if !obj.contains_key("verdict") {
                if let Some(st) = obj.get("status").cloned() {
                    obj.insert("verdict".into(), st);
                }
            }
        }
        out.push(val);
    }
    out.reverse();
    Ok(out)
}

fn append_review_jsonl(path: &Path, review: &serde_json::Value) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
    }
    let mut line = serde_json::to_string(review).map_err(|e| e.to_string())?;
    line.push('\n');
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|e| e.to_string())?;
    file.write_all(line.as_bytes()).map_err(|e| e.to_string())?;
    file.flush().map_err(|e| e.to_string())
}

fn load_coordinator_state_into(
    path: &Path,
    now_secs: f64,
    nodes_map: &mut BTreeMap<String, PortalWorkerNode>,
    jobs_out: &mut Vec<serde_json::Value>,
) {
    let Ok(txt) = fs::read_to_string(path) else {
        return;
    };
    let Ok(val) = serde_json::from_str::<serde_json::Value>(&txt) else {
        return;
    };

    let mut leased_by: BTreeMap<String, u64> = BTreeMap::new();
    let mut completed_by: BTreeMap<String, u64> = BTreeMap::new();

    if let Some(jobs_obj) = val.get("jobs").and_then(|v| v.as_object()) {
        for (jid, jval) in jobs_obj {
            let st = jval.get("state").and_then(|v| v.as_str()).unwrap_or("queued");
            let lease_worker = jval
                .get("lease")
                .and_then(|l| l.get("worker"))
                .and_then(|w| w.as_str());
            if st == "leased" {
                if let Some(w) = lease_worker {
                    *leased_by.entry(w.to_string()).or_insert(0) += 1;
                }
            } else if st == "completed" {
                if let Some(w) = lease_worker {
                    *completed_by.entry(w.to_string()).or_insert(0) += 1;
                }
            }
            if !jobs_out
                .iter()
                .any(|existing| existing.get("job_id").and_then(|x| x.as_str()) == Some(jid.as_str()))
            {
                jobs_out.push(json!({
                    "job_id": jid,
                    "shard_id": jval.get("kind").and_then(|v| v.as_str()).unwrap_or("shard"),
                    "batch_kind": jval.get("batch_kind").and_then(|v| v.as_str()).unwrap_or("shard_verify"),
                    "req_gpu": jval.get("req_gpu").and_then(|v| v.as_bool()).unwrap_or(false),
                    "req_vram_mb": jval.get("req_vram_mb").and_then(|v| v.as_u64()).unwrap_or(0),
                    "state": st,
                    "worker": lease_worker,
                    "attempts": jval.get("attempts").and_then(|v| v.as_u64()).unwrap_or(0),
                    "updated_at": jval.get("updated_at").and_then(|v| v.as_f64()).map(|t| format!("unix:{:.0}", t)).unwrap_or_default(),
                }));
            }
        }
    }

    // Format 1: ops/remote CoordState { workers: { "<alias>": WorkerInfo } }
    if let Some(workers_obj) = val.get("workers").and_then(|v| v.as_object()) {
        for (alias, w) in workers_obj {
            let last_seen = w.get("last_seen").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let age_sec = if now_secs >= last_seen && last_seen > 0.0 {
                (now_secs - last_seen) as u64
            } else {
                0
            };
            let online = age_sec < 120;
            nodes_map.insert(
                alias.clone(),
                PortalWorkerNode {
                    worker_id: alias.clone(),
                    worker: alias.clone(),
                    online,
                    last_heartbeat_age_sec: age_sec,
                    cpu_pct: w.get("cpu").and_then(|v| v.as_f64()).unwrap_or(0.0),
                    free_disk_gb: 0.0,
                    gpu: w.get("gpu").and_then(|v| v.as_bool()).unwrap_or(false),
                    gpu_name: None,
                    gpu_backend: None,
                    gpu_busy: w.get("gpu_busy").and_then(|v| v.as_bool()).unwrap_or(false),
                    vram_free_mb: w.get("vram_free_mb").and_then(|v| v.as_u64()).unwrap_or(0),
                    active_leases: leased_by.get(alias).copied().unwrap_or(0),
                    completed_jobs: completed_by.get(alias).copied().unwrap_or(0),
                    audit_pass_rate: 100.0,
                    last_seen,
                    last_seen_secs: last_seen,
                },
            );
        }
    }

    // Format 2: ops/remote workers.json summary { workers: [ WorkerSummaryRow ] }
    if let Some(workers_arr) = val.get("workers").and_then(|v| v.as_array()) {
        for w in workers_arr {
            let Some(alias) = w.get("alias").and_then(|v| v.as_str()) else {
                continue;
            };
            let last_seen = w.get("last_seen").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let age_sec = if now_secs >= last_seen && last_seen > 0.0 {
                (now_secs - last_seen) as u64
            } else {
                0
            };
            let online = w.get("online").and_then(|v| v.as_bool()).unwrap_or(age_sec < 120);
            nodes_map.insert(
                alias.to_string(),
                PortalWorkerNode {
                    worker_id: alias.to_string(),
                    worker: alias.to_string(),
                    online,
                    last_heartbeat_age_sec: age_sec,
                    cpu_pct: 0.0,
                    free_disk_gb: 0.0,
                    gpu: w.get("gpu").and_then(|v| v.as_bool()).unwrap_or(false),
                    gpu_name: None,
                    gpu_backend: None,
                    gpu_busy: w.get("gpu_busy").and_then(|v| v.as_bool()).unwrap_or(false),
                    vram_free_mb: w.get("vram_free_mb").and_then(|v| v.as_u64()).unwrap_or(0),
                    active_leases: w.get("leases").and_then(|v| v.as_u64()).unwrap_or(0),
                    completed_jobs: 0,
                    audit_pass_rate: 100.0,
                    last_seen,
                    last_seen_secs: last_seen,
                },
            );
        }
    }
}

pub fn find_default_openapi_path(store_dir: &Path) -> Option<PathBuf> {
    let mut cands = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        for anc in exe.ancestors().take(6) {
            cands.push(anc.join("db").join("openapi.yaml"));
            cands.push(anc.join("openapi.yaml"));
        }
    }
    for anc in store_dir.ancestors().take(4) {
        cands.push(anc.join("db").join("openapi.yaml"));
    }
    cands.into_iter().find(|p| p.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;
    use klaw_store::ingest::ingest_build_dir;
    use std::io::Read;
    use std::net::TcpStream;

    struct TempCleanup(PathBuf);
    impl Drop for TempCleanup {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn build_fixture_store_and_plane2(root: &Path) -> (PathBuf, Plane2Snapshot) {
        let build_out = root.join("build_out");
        let store_dir = root.join("store");
        fs::create_dir_all(build_out.join("shards")).unwrap();

        let laws_manifest = [
            json!({
                "kind": "법률", "bare_id": "001", "law_id": "law:001", "mst": "law:2001",
                "effective": "20260101", "promulgated": "20251201", "sha256": "s1",
                "ordin_shard": null, "superseded": false
            }),
            json!({
                "kind": "대통령령", "bare_id": "002", "law_id": "law:002", "mst": "law:2002",
                "effective": "20260201", "promulgated": "20260115", "sha256": "s2",
                "ordin_shard": null, "superseded": false
            }),
            json!({
                "kind": "조례", "bare_id": "003", "law_id": "ordin:003", "mst": "ordin:2003",
                "effective": "20260301", "promulgated": "20260215", "sha256": "s3",
                "ordin_shard": "p00", "superseded": false
            }),
        ];
        fs::write(
            build_out.join("laws_manifest.jsonl"),
            laws_manifest
                .iter()
                .map(|v| format!("{v}\n"))
                .collect::<String>(),
        )
        .unwrap();

        let refs = [
            json!({
                "src": "law:002", "src_name": "안전시행령", "src_art": 1000,
                "dst": "law:001", "dst_name": "안전기본법", "dst_art": 2000
            }),
            json!({
                "src": "ordin:003", "src_name": "서울시 안전조례", "src_art": 1000,
                "dst": "law:002", "dst_name": "안전시행령", "dst_art": 1000, "subs": [["장관", "시장"]]
            }),
        ];
        fs::write(
            build_out.join("refs.jsonl"),
            refs.iter().map(|v| format!("{v}\n")).collect::<String>(),
        )
        .unwrap();

        fs::write(
            build_out.join("shards/norm-00.jsonl"),
            format!(
                "{}\n{}\n",
                json!({
                    "law": "law:001", "law_name": "안전기본법", "art": 2000, "para": 1, "item": 0,
                    "sent": 0, "idx": 0, "mod": "OBL", "subj": "관리자", "act": "보존",
                    "text": "관리자는 기록을 5년간 보존하여야 한다."
                }),
                json!({
                    "law": "law:002", "law_name": "안전시행령", "art": 1000, "para": 1, "item": 0,
                    "sent": 0, "idx": 1, "mod": "OBL", "subj": "운영자", "act": "제출",
                    "text": "운영자는 점검표를 제출하여야 한다."
                })
            ),
        )
        .unwrap();

        fs::write(
            build_out.join("conflicts.jsonl"),
            format!(
                "{}\n",
                json!({
                    "grade": "B",
                    "lean": "KLawC.Checks.C0001.clash_0",
                    "msg": "동일 행위 의무·금지 충돌",
                    "a": {"law": "law:001", "art": "제2조"},
                    "b": {"law": "law:002", "art": "제1조"}
                })
            ),
        )
        .unwrap();

        ingest_build_dir(&build_out, &store_dir, Some("2026-12-14")).unwrap();

        // 과거 시점(2025-06-01)에는 구판 law:1001 만 유효하고 ordin:003 간선은 아직 시행 전(2026-03-01)인 Plane 2 이력
        let snap = Plane2Snapshot {
            versions: vec![
                LawVersion {
                    mst: "law:1001".into(),
                    law_id: "law:001".into(),
                    kind: "law".into(),
                    level: "법률".into(),
                    name: "안전기본법(구판)".into(),
                    promulgated: Some("2024-05-01".into()),
                    effective: "2024-06-01".into(),
                    valid: "[2024-06-01,2026-01-01)".into(),
                },
                LawVersion {
                    mst: "law:2001".into(),
                    law_id: "law:001".into(),
                    kind: "law".into(),
                    level: "법률".into(),
                    name: "안전기본법".into(),
                    promulgated: Some("2025-12-01".into()),
                    effective: "2026-01-01".into(),
                    valid: "[2026-01-01,)".into(),
                },
            ],
            articles: vec![
                ArticleItem {
                    mst: "law:1001".into(),
                    law_id: "law:001".into(),
                    part: "본칙".into(),
                    jo: 2,
                    jo_br: 0,
                    ord: 0,
                    title: "보존".into(),
                    text: "관리자는 기록을 3년간 보존하여야 한다.".into(),
                },
                ArticleItem {
                    mst: "law:1001".into(),
                    law_id: "law:001".into(),
                    part: "부칙:20240501".into(),
                    jo: 1,
                    jo_br: 0,
                    ord: 1,
                    title: "시행일".into(),
                    text: "이 법은 2024년 6월 1일부터 시행한다.".into(),
                },
            ],
            edges: vec![
                TemporalEdge {
                    src_law_id: "law:002".into(),
                    dst_law_id: "law:001".into(),
                    edge_kind: "cite".into(),
                    valid: "[2025-01-01,)".into(),
                },
                TemporalEdge {
                    src_law_id: "ordin:003".into(),
                    dst_law_id: "law:002".into(),
                    edge_kind: "junyong".into(),
                    valid: "[2026-03-01,)".into(),
                },
            ],
            findings: vec![],
        };
        (store_dir, snap)
    }

    #[test]
    fn openapi_all_6_endpoints_route_plane1_vs_plane2_and_block_temporal_skew() {
        let root = std::env::temp_dir().join(format!("klaw_serve_test_{}", std::process::id()));
        let _guard = TempCleanup(root.clone());
        let _ = fs::remove_dir_all(&root);

        let (store_dir, p2_snap) = build_fixture_store_and_plane2(&root);

        // 1. Plane 2 미설정 상태에서 as_of 요청 시 503 반환(Plane 1 최신본 오응답 = temporal skew 원천 차단)
        let st_p1_only = ServeState::load(&store_dir, None, None).unwrap();
        let skew_resp = handle_request(&st_p1_only, "GET", "/v1/laws/law%3A001?as_of=2025-06-01");
        assert_eq!(skew_resp.status, 503);

        // 2. Plane 1 + Plane 2 모두 활성화된 상태에서 OpenAPI 6개 엔드포인트 검증
        let st = ServeState::load(
            &store_dir,
            Some(Plane2Backend::Snapshot(p2_snap)),
            None,
        )
        .unwrap();

        // (a) /v1/health
        let r_health = handle_request(&st, "GET", "/v1/health");
        assert_eq!(r_health.status, 200);
        let h: HealthStatus = serde_json::from_slice(&r_health.body).unwrap();
        assert!(h.ok);
        assert_eq!(h.plane1_generation, 1);
        assert_eq!(h.snap_date, "2026-12-14");
        assert!(h.plane2_pg_enabled);

        // (b) /v1/laws/{law_id}: 최신(Plane 1) vs 과거 2025-06-01(Plane 2 구판) vs 시행 전 2020-01-01(404)
        let r_latest = handle_request(&st, "GET", "/v1/laws/law%3A001");
        assert_eq!(r_latest.status, 200);
        let lv_now: LawVersion = serde_json::from_slice(&r_latest.body).unwrap();
        assert_eq!(lv_now.mst, "law:2001");
        assert_eq!(lv_now.effective, "2026-01-01");

        let r_past = handle_request(&st, "GET", "/v1/laws/law%3A001?as_of=2025-06-01");
        assert_eq!(r_past.status, 200);
        let lv_past: LawVersion = serde_json::from_slice(&r_past.body).unwrap();
        assert_eq!(lv_past.mst, "law:1001");
        assert_eq!(lv_past.name, "안전기본법(구판)");

        let r_before = handle_request(&st, "GET", "/v1/laws/law%3A001?as_of=2020-01-01");
        assert_eq!(r_before.status, 404);

        // (c) /v1/laws/{law_id}/articles (중복 조문 ord 포함 정렬)
        let r_arts_now = handle_request(&st, "GET", "/v1/laws/law%3A001/articles");
        assert_eq!(r_arts_now.status, 200);
        let arts_now: Vec<ArticleItem> = serde_json::from_slice(&r_arts_now.body).unwrap();
        assert_eq!(arts_now.len(), 1);
        assert!(arts_now[0].text.contains("5년간"));

        let r_arts_past =
            handle_request(&st, "GET", "/v1/laws/law%3A001/articles?as_of=2025-06-01");
        assert_eq!(r_arts_past.status, 200);
        let arts_past: Vec<ArticleItem> = serde_json::from_slice(&r_arts_past.body).unwrap();
        assert_eq!(arts_past.len(), 2);
        assert!(arts_past[0].text.contains("3년간"));
        assert_eq!(arts_past[1].ord, 1);

        // (d) /v1/laws/{law_id}/impact: Plane 1 최신 폐포(3건) vs Plane 2 2025-06-01 폐포(2건, ordin:003 미시행)
        let r_imp_p1 = handle_request(&st, "GET", "/v1/laws/law%3A001/impact");
        assert_eq!(r_imp_p1.status, 200);
        let imp_p1: ImpactClosureResponse = serde_json::from_slice(&r_imp_p1.body).unwrap();
        assert_eq!(imp_p1.plane, "plane1_csr");
        assert_eq!(
            imp_p1.impacted_law_ids,
            vec!["law:001", "law:002", "ordin:003"]
        );

        let r_imp_p2 = handle_request(&st, "GET", "/v1/laws/law%3A001/impact?as_of=2025-06-01");
        assert_eq!(r_imp_p2.status, 200);
        let imp_p2: ImpactClosureResponse = serde_json::from_slice(&r_imp_p2.body).unwrap();
        assert_eq!(imp_p2.plane, "plane2_pg");
        assert_eq!(imp_p2.impacted_law_ids, vec!["law:001", "law:002"]);

        // (e) /v1/laws/{law_id}/shortest-path: 2-hop 역영향 경로 (law:002 cite -> ordin:003 junyong)
        let r_sp = handle_request(
            &st,
            "GET",
            "/v1/laws/law%3A001/shortest-path?from_law_id=ordin%3A003&max_hops=4",
        );
        assert_eq!(r_sp.status, 200);
        let hops: Vec<ImpactHop> = serde_json::from_slice(&r_sp.body).unwrap();
        assert_eq!(
            hops,
            vec![
                ImpactHop {
                    hop: 1,
                    law_id: "law:002".into(),
                    via_kind: "cite".into()
                },
                ImpactHop {
                    hop: 2,
                    law_id: "ordin:003".into(),
                    via_kind: "junyong".into()
                }
            ]
        );
        // 과거 시점 2025-06-01에는 ordin:003 간선이 없으므로 빈 배열
        let r_sp_past = handle_request(
            &st,
            "GET",
            "/v1/laws/law%3A001/shortest-path?from_law_id=ordin%3A003&as_of=2025-06-01",
        );
        let hops_past: Vec<ImpactHop> = serde_json::from_slice(&r_sp_past.body).unwrap();
        assert!(hops_past.is_empty());

        // (f) /v1/findings + 읽기 전용 메서드 강제(POST -> 405) + 잘못된 파라미터(400)
        let r_find = handle_request(&st, "GET", "/v1/findings?grade=B&law_id=law%3A002&limit=10");
        assert_eq!(r_find.status, 200);
        let fnds: Vec<VerifyFinding> = serde_json::from_slice(&r_find.body).unwrap();
        assert_eq!(fnds.len(), 1);
        assert_eq!(fnds[0].grade, "B");
        assert_eq!(fnds[0].lean_theorem, "KLawC.Checks.C0001.clash_0");

        assert_eq!(handle_request(&st, "POST", "/v1/findings").status, 405);
        assert_eq!(
            handle_request(&st, "GET", "/v1/findings?grade=Z").status,
            400
        );
        assert_eq!(
            handle_request(&st, "GET", "/v1/laws/law%3A001?as_of=2026-02-30").status,
            400
        );
        // 멀티바이트 UTF-8 문자가 10바이트 길이를 맞추더라도 패닉 없이 400 을 반환해야 한다
        assert_eq!(
            handle_request(&st, "GET", "/v1/laws/law%3A001?as_of=01%EA%B0%8001-01").status,
            400
        );
    }

    #[test]
    fn tcp_http11_server_responds_over_loopback_socket() {
        let root = std::env::temp_dir().join(format!("klaw_serve_tcp_{}", std::process::id()));
        let _guard = TempCleanup(root.clone());
        let _ = fs::remove_dir_all(&root);

        let (store_dir, p2_snap) = build_fixture_store_and_plane2(&root);
        let state = Arc::new(
            ServeState::load(&store_dir, Some(Plane2Backend::Snapshot(p2_snap)), None).unwrap(),
        );

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);
        let st_bg = Arc::clone(&state);
        let handle = std::thread::spawn(move || {
            let _ = serve_listener(listener, st_bg, Some(stop_bg));
        });

        let mut sock = TcpStream::connect(addr).unwrap();
        sock.write_all(b"GET /v1/health HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .unwrap();
        let mut resp = String::new();
        sock.read_to_string(&mut resp).unwrap();
        assert!(resp.starts_with("HTTP/1.1 200 OK\r\n"));
        let (_, body) = resp.split_once("\r\n\r\n").unwrap();
        let h: HealthStatus = serde_json::from_str(body).unwrap();
        assert_eq!(h.plane1_generation, 1);

        // 32KiB를 넘는 POST 본문(예: 긴 검토 노트)도 잘리지 않고 201 Created를 반환해야 한다
        let big_note = "가".repeat(15_000); // ~45 KiB UTF-8
        let post_payload = serde_json::to_vec(&json!({
            "law_id": "law:001",
            "finding_id": "1",
            "verdict": "false_positive",
            "note": big_note,
            "reviewer": "tcp-tester"
        }))
        .unwrap();
        assert!(post_payload.len() > 40 * 1024);
        let mut sock_post = TcpStream::connect(addr).unwrap();
        let req_hdr = format!(
            "POST /v1/reviews HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
            post_payload.len()
        );
        sock_post.write_all(req_hdr.as_bytes()).unwrap();
        sock_post.write_all(&post_payload).unwrap();
        let mut post_resp = String::new();
        sock_post.read_to_string(&mut post_resp).unwrap();
        assert!(post_resp.starts_with("HTTP/1.1 201 Created\r\n"), "resp={post_resp}");
        let (_, post_body) = post_resp.split_once("\r\n\r\n").unwrap();
        let saved_rev: serde_json::Value = serde_json::from_str(post_body).unwrap();
        assert_eq!(saved_rev["verdict"], "false_positive");
        assert_eq!(saved_rev["note"].as_str().unwrap().chars().count(), 15_000);

        // Content-Length 보다 본문이 짧게 끊긴 연결은 400 Bad Request를 반환해야 한다
        let mut sock_trunc = TcpStream::connect(addr).unwrap();
        sock_trunc
            .write_all(b"POST /v1/reviews HTTP/1.1\r\nHost: localhost\r\nContent-Length: 200\r\n\r\n{\"law_id\":")
            .unwrap();
        let _ = sock_trunc.shutdown(std::net::Shutdown::Write);
        let mut trunc_resp = String::new();
        sock_trunc.read_to_string(&mut trunc_resp).unwrap();
        assert!(trunc_resp.starts_with("HTTP/1.1 400 Bad Request\r\n"), "resp={trunc_resp}");

        stop.store(true, Ordering::Relaxed);
        let _ = TcpStream::connect(addr);
        let _ = handle.join();
    }

    #[test]
    fn portal_endpoints_support_laws_pipeline_workers_and_reviews() {
        let root = std::env::temp_dir().join(format!("klaw_serve_portal_{}", std::process::id()));
        let _guard = TempCleanup(root.clone());
        let _ = fs::remove_dir_all(&root);

        let (store_dir, p2_snap) = build_fixture_store_and_plane2(&root);
        let st = ServeState::load(&store_dir, Some(Plane2Backend::Snapshot(p2_snap)), None).unwrap();

        let r_opt = handle_request_with_body(&st, "OPTIONS", "/v1/workers/jobs", b"");
        assert_eq!(r_opt.status, 204);

        let r_laws = handle_request(&st, "GET", "/v1/laws?q=001");
        assert_eq!(r_laws.status, 200);
        let laws: Vec<serde_json::Value> = serde_json::from_slice(&r_laws.body).unwrap();
        assert_eq!(laws.len(), 1);

        let r_pipe = handle_request(&st, "GET", "/v1/pipeline/status");
        assert_eq!(r_pipe.status, 200);

        let job_body = br#"{"batch_kind":"gpu_cyk_batch","shard_id":"law_p01","req_gpu":true,"req_vram_mb":1536}"#;
        let r_job = handle_request_with_body(&st, "POST", "/v1/workers/jobs", job_body);
        assert_eq!(r_job.status, 201);
        let job_json: serde_json::Value = serde_json::from_slice(&r_job.body).unwrap();
        assert_eq!(job_json["batch_kind"], "gpu_cyk_batch");
        assert_eq!(job_json["state"], "queued");
        assert_eq!(job_json["req_gpu"], true);
        let job_id = job_json["job_id"].as_str().unwrap();

        let r_cancel = handle_request_with_body(
            &st,
            "POST",
            &format!("/v1/workers/jobs/{job_id}/cancel"),
            b"{}",
        );
        assert_eq!(r_cancel.status, 200);
        let r_workers_after = handle_request(&st, "GET", "/v1/workers");
        let ov_after: serde_json::Value = serde_json::from_slice(&r_workers_after.body).unwrap();
        assert_eq!(ov_after["jobs"][0]["state"], "cancelled");

        let rev_body = r#"{"law_id":"law:001","art":2000,"verdict":"false_positive","note":"원문 확인 완료","reviewer":"tester"}"#.as_bytes();
        let r_rev = handle_request_with_body(&st, "POST", "/v1/reviews", rev_body);
        assert_eq!(r_rev.status, 201);
        let r_revs = handle_request(&st, "GET", "/v1/reviews?law_id=law%3A001");
        assert_eq!(r_revs.status, 200);
        let revs: Vec<serde_json::Value> = serde_json::from_slice(&r_revs.body).unwrap();
        assert_eq!(revs.len(), 1);
        assert_eq!(revs[0]["verdict"], "false_positive");
    }

    #[test]
    fn portal_reviews_persist_to_jsonl_across_reload() {
        let root = std::env::temp_dir().join(format!("klaw_serve_rev_jsonl_{}", std::process::id()));
        let _guard = TempCleanup(root.clone());
        let _ = fs::remove_dir_all(&root);

        let (store_dir, p2_snap) = build_fixture_store_and_plane2(&root);
        let reviews_path = root.join("custom_reviews.jsonl");

        {
            let st = ServeState::load_with_options(
                &store_dir,
                Some(Plane2Backend::Snapshot(p2_snap.clone())),
                None,
                Some(reviews_path.clone()),
                true,
                None,
            )
            .unwrap();

            let r1 = handle_request_with_body(
                &st,
                "POST",
                "/v1/reviews",
                r#"{"law_id":"law:001","art":10,"status":"confirmed","note":"첫번째 검토","reviewer":"alice"}"#.as_bytes(),
            );
            assert_eq!(r1.status, 201);
            let r2 = handle_request_with_body(
                &st,
                "POST",
                "/v1/reviews",
                r#"{"law_id":"law:002","art":20,"status":"needs_discussion","note":"두번째 검토","reviewer":"bob"}"#.as_bytes(),
            );
            assert_eq!(r2.status, 201);
        }

        // Reload ServeState from the same JSONL file
        let st_reloaded = ServeState::load_with_options(
            &store_dir,
            Some(Plane2Backend::Snapshot(p2_snap)),
            None,
            Some(reviews_path.clone()),
            true,
            None,
        )
        .unwrap();

        let r_all = handle_request(&st_reloaded, "GET", "/v1/reviews");
        assert_eq!(r_all.status, 200);
        let revs: Vec<serde_json::Value> = serde_json::from_slice(&r_all.body).unwrap();
        assert_eq!(revs.len(), 2);
        // Newest-first order preserved across reload
        assert_eq!(revs[0]["id"], "rev-0002");
        assert_eq!(revs[0]["law_id"], "law:002");
        assert_eq!(revs[1]["id"], "rev-0001");
        assert_eq!(revs[1]["law_id"], "law:001");

        // Subsequent POST continues ID sequence without collision
        let r3 = handle_request_with_body(
            &st_reloaded,
            "POST",
            "/v1/reviews",
            r#"{"law_id":"law:001","status":"dismissed","note":"세번째","reviewer":"carol"}"#.as_bytes(),
        );
        assert_eq!(r3.status, 201);
        let rev3: serde_json::Value = serde_json::from_slice(&r3.body).unwrap();
        assert_eq!(rev3["id"], "rev-0003");
    }

    #[test]
    fn worker_heartbeat_and_coordinator_state_report_real_nodes() {
        let root = std::env::temp_dir().join(format!("klaw_serve_workers_{}", std::process::id()));
        let _guard = TempCleanup(root.clone());
        let _ = fs::remove_dir_all(&root);

        let (store_dir, p2_snap) = build_fixture_store_and_plane2(&root);
        let coord_path = root.join("coord_state.json");
        let now = now_unix_secs_f64();
        let coord_json = json!({
            "jobs": {
                "coord-job-1": {
                    "id": "coord-job-1",
                    "kind": "law_p00",
                    "batch_kind": "gpu_earley_batch",
                    "req_gpu": true,
                    "req_vram_mb": 2048,
                    "state": "leased",
                    "attempts": 1,
                    "updated_at": now,
                    "lease": {
                        "worker": "coord-cpu-01",
                        "token": "tok",
                        "leased_at": now,
                        "last_heartbeat": now,
                        "expires_at": now + 60.0
                    }
                }
            },
            "workers": {
                "coord-cpu-01": {
                    "alias": "coord-cpu-01",
                    "cpu": 35.5,
                    "mem_mb": 16384,
                    "gpu": false,
                    "gpu_busy": false,
                    "vram_free_mb": 0,
                    "pin": null,
                    "idle_reason": "busy",
                    "buffered": 0,
                    "last_seen": now
                }
            }
        });
        fs::write(&coord_path, serde_json::to_string(&coord_json).unwrap()).unwrap();

        let st = ServeState::load_with_options(
            &store_dir,
            Some(Plane2Backend::Snapshot(p2_snap)),
            None,
            None,
            false,
            Some(coord_path),
        )
        .unwrap();

        // Register a live GPU worker via POST /v1/workers/heartbeat
        let hb_body = br#"{
            "worker_id": "gpu-win-node-01",
            "gpu": true,
            "gpu_name": "AMD Radeon RX 9070 XT",
            "gpu_backend": "rocm",
            "gpu_busy": true,
            "vram_free_mb": 6144,
            "cpu_pct": 22.5,
            "free_disk_gb": 180.0,
            "active_leases": 1,
            "completed_jobs": 14,
            "audit_sample_bps": 250,
            "determinism_failures": 0
        }"#;
        let r_hb = handle_request_with_body(&st, "POST", "/v1/workers/heartbeat", hb_body);
        assert_eq!(r_hb.status, 200);

        // Enqueue a portal job too
        let r_job = handle_request_with_body(
            &st,
            "POST",
            "/v1/workers/jobs",
            br#"{"kind":"gpu_earley_batch","shard_id":"law_p02","vram_mb":1024}"#,
        );
        assert_eq!(r_job.status, 201);

        let r_workers = handle_request(&st, "GET", "/v1/workers");
        assert_eq!(r_workers.status, 200);
        let ov: serde_json::Value = serde_json::from_slice(&r_workers.body).unwrap();
        assert_eq!(ov["audit_sample_bps"], 250);
        assert_eq!(ov["determinism_failures"], 0);

        let nodes = ov["nodes"].as_array().unwrap();
        assert_eq!(nodes.len(), 2);
        let coord_node = nodes.iter().find(|n| n["worker_id"] == "coord-cpu-01").unwrap();
        assert_eq!(coord_node["online"], true);
        assert_eq!(coord_node["active_leases"], 1);
        assert_eq!(coord_node["gpu_busy"], false);

        let gpu_node = nodes.iter().find(|n| n["worker_id"] == "gpu-win-node-01").unwrap();
        assert_eq!(gpu_node["worker"], "gpu-win-node-01");
        assert_eq!(gpu_node["gpu"], true);
        assert_eq!(gpu_node["gpu_name"], "AMD Radeon RX 9070 XT");
        assert_eq!(gpu_node["gpu_backend"], "rocm");
        assert_eq!(gpu_node["gpu_busy"], true);
        assert_eq!(gpu_node["vram_free_mb"], 6144);
        assert_eq!(gpu_node["completed_jobs"], 14);

        let jobs = ov["jobs"].as_array().unwrap();
        assert_eq!(jobs.len(), 2);
    }

    #[test]
    fn test_portal_workers_config_endpoint() {
        let root = std::env::temp_dir().join(format!("klaw_serve_workers_cfg_{}", std::process::id()));
        let _guard = TempCleanup(root.clone());
        let _ = fs::remove_dir_all(&root);
        let (store_dir, p2_snap) = build_fixture_store_and_plane2(&root);

        let st = ServeState::load_with_options(
            &store_dir,
            Some(Plane2Backend::Snapshot(p2_snap)),
            None,
            None,
            false,
            None,
        )
        .unwrap();

        let r_init = handle_request(&st, "GET", "/v1/workers");
        assert_eq!(r_init.status, 200);
        let init_ov: serde_json::Value = serde_json::from_slice(&r_init.body).unwrap();
        assert_eq!(init_ov["min_idle_vram_mb"], 2048);
        assert_eq!(init_ov["heartbeat_interval_sec"], 30);
        assert_eq!(init_ov["audit_sample_bps"], 100);

        let cfg_body = br#"{
            "min_idle_vram_mb": 4096,
            "heartbeat_interval_sec": 15,
            "audit_sample_bps": 200
        }"#;
        let r_cfg = handle_request_with_body(&st, "POST", "/v1/workers/config", cfg_body);
        assert_eq!(r_cfg.status, 200);
        let cfg_res: serde_json::Value = serde_json::from_slice(&r_cfg.body).unwrap();
        assert_eq!(cfg_res["ok"], true);
        assert_eq!(cfg_res["min_idle_vram_mb"], 4096);
        assert_eq!(cfg_res["heartbeat_interval_sec"], 15);
        assert_eq!(cfg_res["audit_sample_bps"], 200);

        let r_after = handle_request(&st, "GET", "/v1/workers");
        assert_eq!(r_after.status, 200);
        let after_ov: serde_json::Value = serde_json::from_slice(&r_after.body).unwrap();
        assert_eq!(after_ov["min_idle_vram_mb"], 4096);
        assert_eq!(after_ov["heartbeat_interval_sec"], 15);
        assert_eq!(after_ov["audit_sample_bps"], 200);
    }
}

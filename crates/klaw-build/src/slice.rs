//! `#388` Part 4 (`klaw-build slice` — `ksem/kbuild.py` `upward_slice` 포팅) 및
//! 6절 계약 1 (`--store <DIR>` opt-in `laws_manifest.jsonl` 결정적 출력).

use klaw_pack::pickle::{self, PV};
use klaw_pack::pyjson::indent1;
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

// ───────────────────────────────────────────────────────── 계약 1: laws_manifest.jsonl

/// `#388` 6절 계약 1: `laws_manifest.jsonl` 1행 스키마 (`klaw-store::manifest::LawManifestRow` 와 100% 호환).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LawManifestRow {
    pub kind: String,
    pub bare_id: String,
    pub law_id: String,
    pub mst: String,
    pub effective: String,
    pub promulgated: String,
    pub sha256: String,
    pub ordin_shard: Option<String>,
    pub superseded: bool,
}

pub fn manifest_row_from_law(
    law: &Value,
    file_path: &str,
    ordin_shard: Option<&str>,
    superseded: bool,
) -> Option<LawManifestRow> {
    if crate::truthy(law.get("context")) || !crate::truthy(law.get("id")) {
        return None;
    }
    let bare_id = crate::id_str(&law["id"]);
    if bare_id.is_empty() {
        return None;
    }
    let kind = law
        .get("kind")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let law_id = if kind.is_empty() {
        bare_id.clone()
    } else {
        format!("{kind}:{bare_id}")
    };
    let serial = Path::new(file_path)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .trim();
    let mst = if kind.is_empty() {
        serial.to_string()
    } else {
        format!("{kind}:{serial}")
    };
    let effective: String = law
        .get("effective")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .chars()
        .filter(|&c| crate::is_dec(c))
        .collect();
    let promulgated = law
        .get("eff_clause")
        .and_then(|ec| ec.get("prom"))
        .and_then(|p| p.as_array())
        .and_then(|a| {
            if a.len() == 3 {
                Some(format!(
                    "{:04}{:02}{:02}",
                    a[0].as_i64()?,
                    a[1].as_i64()?,
                    a[2].as_i64()?
                ))
            } else {
                None
            }
        })
        .unwrap_or_default();
    let sha256 = crate::id_str(&law["sha256"]);
    let ordin_shard = ordin_shard.filter(|s| !s.is_empty()).map(String::from);
    Some(LawManifestRow {
        kind,
        bare_id,
        law_id,
        mst,
        effective,
        promulgated,
        sha256,
        ordin_shard,
        superseded,
    })
}

pub fn write_laws_manifest(store_dir: &Path, mut rows: Vec<LawManifestRow>) -> Result<PathBuf, String> {
    fs::create_dir_all(store_dir).map_err(|e| format!("{}: {e}", store_dir.display()))?;
    rows.sort_by(|a, b| {
        a.law_id
            .cmp(&b.law_id)
            .then_with(|| a.mst.cmp(&b.mst))
            .then_with(|| a.superseded.cmp(&b.superseded))
    });
    rows.dedup_by(|a, b| a.law_id == b.law_id && a.mst == b.mst && a.superseded == b.superseded);

    let dst = store_dir.join("laws_manifest.jsonl");
    let tmp = store_dir.join(format!("laws_manifest.jsonl.{}.tmp", std::process::id()));
    {
        let f = File::create(&tmp).map_err(|e| format!("{}: {e}", tmp.display()))?;
        let mut w = BufWriter::new(f);
        for r in &rows {
            serde_json::to_writer(&mut w, r).map_err(|e| e.to_string())?;
            w.write_all(b"\n").map_err(|e| e.to_string())?;
        }
        w.flush().map_err(|e| e.to_string())?;
    }
    if let Err(_e) = fs::rename(&tmp, &dst) {
        let _ = fs::remove_file(&dst);
        fs::rename(&tmp, &dst).map_err(|e| format!("{}: {e}", dst.display()))?;
    }
    Ok(dst)
}

pub fn merge_store_manifests(store_dir: &Path, sub_dirs: &[PathBuf]) -> Result<PathBuf, String> {
    let mut rows = Vec::new();
    for d in sub_dirs {
        let p = d.join("laws_manifest.jsonl");
        if !p.is_file() {
            continue;
        }
        let f = File::open(&p).map_err(|e| format!("{}: {e}", p.display()))?;
        for ln in BufReader::new(f).lines() {
            let ln = ln.map_err(|e| e.to_string())?;
            let t = ln.trim();
            if t.is_empty() {
                continue;
            }
            let r: LawManifestRow =
                serde_json::from_str(t).map_err(|e| format!("{}: {e}", p.display()))?;
            rows.push(r);
        }
    }
    write_laws_manifest(store_dir, rows)
}

// ───────────────────────────────────────────────────────── Part 4: klaw-build slice (upward_slice)

const LEVEL: &[(&str, i64)] = &[
    ("헌법", 0),
    ("법률", 1),
    ("대통령령", 2),
    ("총리령", 3),
    ("부령", 3),
    ("대법원규칙", 3),
    ("국회규칙", 3),
    ("헌법재판소규칙", 3),
    ("중앙선거관리위원회규칙", 3),
    ("감사원규칙", 3),
    ("훈령", 4),
    ("예규", 4),
    ("고시", 4),
    ("공고", 4),
    ("지침", 4),
    ("조례", 5),
    ("규칙", 6),
];

const LEVEL_LONGEST_FIRST: &[&str] = &[
    "중앙선거관리위원회규칙",
    "헌법재판소규칙",
    "대법원규칙",
    "감사원규칙",
    "대통령령",
    "국회규칙",
    "총리령",
    "헌법",
    "법률",
    "부령",
    "훈령",
    "예규",
    "고시",
    "공고",
    "지침",
    "조례",
    "규칙",
];

pub fn level_of(kind: &str, name: &str) -> i64 {
    let cs: Vec<char> = kind.chars().collect();
    if cs.len() == 5 && cs[0] == 'C' && cs[1..].iter().all(|&c| crate::is_dec(c)) {
        return if kind == "C0001" { 5 } else { 6 };
    }
    if let Some((_, v)) = LEVEL.iter().find(|(k, _)| *k == kind) {
        return *v;
    }
    for &k in LEVEL_LONGEST_FIRST {
        if kind.contains(k) {
            return LEVEL.iter().find(|(x, _)| *x == k).unwrap().1;
        }
    }
    if name.ends_with("시행령") {
        return 2;
    }
    if name.ends_with("시행규칙") {
        return 3;
    }
    if name.ends_with("조례") {
        return 5;
    }
    1
}

pub fn norm_name(s: &str) -> String {
    s.chars().filter(|&c| !klaw_xml::py::is_space(c)).collect()
}

/// `'X 시행규칙' → ['X 시행령', 'X']`, `'X 시행령' → ['X']` 가운데 말뭉치에 있는 문서 ID 목록.
pub fn name_parents(name: &str, by_name: &HashMap<String, Vec<String>>) -> Vec<String> {
    const SUFFIX_PARENTS: &[(&str, &[&str])] = &[
        (" 시행규칙", &[" 시행령", ""]),
        (" 시행령", &[""]),
    ];
    let mut out = Vec::new();
    for &(suf, parents) in SUFFIX_PARENTS {
        if let Some(base) = name.strip_suffix(suf) {
            for &p in parents {
                let key = norm_name(&format!("{base}{p}"));
                if let Some(ids) = by_name.get(&key) {
                    out.extend(ids.iter().cloned());
                }
            }
            break;
        }
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SliceLawMeta {
    pub name: String,
    pub kind: String,
    pub level: i64,
    pub file: String,
}

/// `kbuild.upward_slice(targets, edges, meta, down)` 의 결정적 Rust 포팅.
/// 반환값: `(묶음 ID 집합, 문맥 ID 집합)`.
pub fn upward_slice(
    targets: &[String],
    edges: &[(String, String)],
    meta: &BTreeMap<String, SliceLawMeta>,
    down: bool,
) -> (BTreeSet<String>, BTreeSet<String>) {
    let mut out_e: HashMap<&str, BTreeSet<&str>> = HashMap::new();
    let mut in_e: HashMap<&str, BTreeSet<&str>> = HashMap::new();
    for (s, d) in edges {
        if s != d {
            out_e.entry(s.as_str()).or_default().insert(d.as_str());
            in_e.entry(d.as_str()).or_default().insert(s.as_str());
        }
    }
    let mut by_name: HashMap<String, Vec<String>> = HashMap::new();
    for (id, m) in meta {
        by_name
            .entry(norm_name(&m.name))
            .or_default()
            .push(id.clone());
    }
    let lv = |id: &str| meta.get(id).map_or(99, |m| m.level);

    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut init: Vec<String> = targets
        .iter()
        .cloned()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let mut stack: Vec<String> = Vec::new();
    stack.append(&mut init);

    while let Some(i) = stack.pop() {
        if seen.contains(&i) {
            continue;
        }
        seen.insert(i.clone());
        let my_lv = lv(&i);
        let mut nxt: BTreeSet<String> = BTreeSet::new();
        if let Some(dsts) = out_e.get(i.as_str()) {
            for &d in dsts {
                if meta.contains_key(d) && lv(d) <= my_lv && !seen.contains(d) {
                    nxt.insert(d.to_string());
                }
            }
        }
        if let Some(m) = meta.get(&i) {
            for p in name_parents(&m.name, &by_name) {
                if !seen.contains(&p) {
                    nxt.insert(p);
                }
            }
        }
        stack.extend(nxt);
    }

    // 헌법(level == 0)은 말뭉치에 있으면 늘 포함한다.
    for (id, m) in meta {
        if m.level == 0 {
            seen.insert(id.clone());
        }
    }
    // --down 이면 대상을 인용하는 1-hop 하위/동위 문서도 묶음에 넣는다.
    if down {
        for t in targets {
            if let Some(srcs) = in_e.get(t.as_str()) {
                for &s in srcs {
                    if meta.contains_key(s) {
                        seen.insert(s.to_string());
                    }
                }
            }
        }
    }

    let mut ctx: BTreeSet<String> = BTreeSet::new();
    for i in &seen {
        if let Some(dsts) = out_e.get(i.as_str()) {
            for &d in dsts {
                if meta.contains_key(d) && !seen.contains(d) {
                    ctx.insert(d.to_string());
                }
            }
        }
    }
    (seen, ctx)
}

/// `'이름'` 또는 `'법령ID'`(쉼표로 여럿) → ID 목록. 공백 무시 정확 일치, 없거나 2개 이상이면 오류.
pub fn find_targets(spec: &str, meta: &BTreeMap<String, SliceLawMeta>) -> Result<Vec<String>, String> {
    let mut by_name: HashMap<String, Vec<String>> = HashMap::new();
    for (id, m) in meta {
        by_name
            .entry(norm_name(&m.name))
            .or_default()
            .push(id.clone());
    }
    let mut ids = Vec::new();
    for raw in spec.split(',') {
        let t = raw.trim();
        if t.is_empty() {
            continue;
        }
        if meta.contains_key(t) {
            ids.push(t.to_string());
            continue;
        }
        let mut hit = by_name.get(&norm_name(t)).cloned().unwrap_or_default();
        hit.sort();
        hit.dedup();
        if hit.is_empty() {
            return Err(format!(
                "대상을 찾지 못함: '{t}' (이름은 공백을 빼고 정확히 같아야 합니다. 법령ID 도 됩니다)"
            ));
        }
        if hit.len() > 1 {
            return Err(format!(
                "이름이 같은 문서가 {}개: '{t}' → 법령ID 로 고르세요: {}",
                hit.len(),
                hit.join(", ")
            ));
        }
        ids.extend(hit);
    }
    if ids.is_empty() {
        return Err("--target 에 최소 한 개의 법령 이름이나 ID 를 주세요".into());
    }
    Ok(ids)
}

fn is_shard_dir_name(s: &str) -> bool {
    shard_index(s).is_some()
}

/// 샤드 폴더 이름의 번호. `p00`·`p000`·`p0` 은 같은 0번 샤드의 별칭이다 (#870).
/// `p` + 1~6자리 ASCII 숫자만 샤드로 본다. 생산자는 `p{idx:02}`(p00·p01·…·p100)만 쓰지만,
/// `klaw-tools` `ir_metrics::shard_index`(`crates/klaw-tools/src/ir_metrics.rs`)와 같은 경계를
/// 써야 1자리 `p0` 이 한쪽에서만 별칭으로 보이는 불일치가 없다 (#870 NB-3).
fn shard_index(s: &str) -> Option<u64> {
    let rest = s.strip_prefix('p')?;
    if rest.is_empty() || rest.len() > 6 || !rest.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    rest.parse().ok()
}

/// 자치법규 샤드 빌드(`OUT/ordin` 또는 `OUT/ordin/pNN`)이면 모든 샤드 폴더로 넓힌다 (`#261`).
pub fn shard_bases(base: &Path) -> Result<Vec<PathBuf>, String> {
    let abs = fs::canonicalize(base).unwrap_or_else(|_| base.to_path_buf());
    let base_name = abs.file_name().and_then(|s| s.to_str()).unwrap_or("");
    let parent_is_ordin = abs
        .parent()
        .and_then(|p| p.file_name())
        .and_then(|s| s.to_str())
        == Some("ordin");
    let top = if is_shard_dir_name(base_name) && parent_is_ordin {
        abs.parent().unwrap().to_path_buf()
    } else {
        abs.clone()
    };

    if top.join("state.json").is_file() {
        return Ok(vec![abs]);
    }
    let mut have: Vec<String> = Vec::new();
    if let Ok(rd) = fs::read_dir(&top) {
        for ent in rd.flatten() {
            let nm = ent.file_name().to_string_lossy().into_owned();
            if is_shard_dir_name(&nm) && ent.path().is_dir() {
                have.push(nm);
            }
        }
    }
    have.sort();
    // 같은 번호의 별칭 폴더(p00·p000)를 둘 다 기준으로 쓰면 문서가 이중 집계된다 (#870, INV-02).
    let mut seen_index: BTreeMap<u64, &str> = BTreeMap::new();
    for name in &have {
        if let Some(idx) = shard_index(name) {
            if let Some(prev) = seen_index.insert(idx, name) {
                return Err(format!(
                    "{} 에 같은 샤드 번호의 별칭 폴더가 둘 이상입니다: {}, {} — 하나를 지우거나 이름을 바꾸세요",
                    top.display(),
                    prev,
                    name
                ));
            }
        }
    }
    if have.is_empty() {
        return Ok(vec![abs]);
    }

    let want: Vec<String> = top
        .parent()
        .map(|p| p.join("build_status.json"))
        .and_then(|sp| crate::read_json(&sp).ok())
        .and_then(|v| {
            v.get("ordin_shards")
                .or_else(|| v.get("shards"))
                .and_then(|a| a.as_array())
                .map(|arr| arr.iter().filter_map(|x| x.as_str().map(String::from)).collect())
        })
        .unwrap_or_default();

    let all_shards: BTreeSet<String> = have.iter().cloned().chain(want).collect();
    let lack: Vec<String> = all_shards
        .into_iter()
        .filter(|n| !top.join(n).join("state.json").is_file())
        .collect();
    if !lack.is_empty() {
        return Err(format!(
            "{} 의 조각 {} 이 끝나지 않았습니다. full 을 끝까지 돌리세요",
            top.display(),
            lack.join(", ")
        ));
    }
    if top != abs {
        println!(
            "[klaw-build slice] {} 는 자치법규 조각 하나입니다. 조각 {}개를 모두 기준으로 씁니다",
            base_name,
            have.len()
        );
    }
    Ok(have.into_iter().map(|n| top.join(n)).collect())
}

#[derive(Deserialize)]
struct StateFile {
    #[serde(default)]
    sha256: IndexMap<String, String>,
    #[serde(default)]
    files_sha256: Option<IndexMap<String, String>>,
    #[serde(default)]
    args_sig: Vec<Value>,
    #[serde(default)]
    edges: Vec<(String, String)>,
}

type BaseLoaded = (
    Vec<(String, String)>,
    BTreeMap<String, SliceLawMeta>,
    BTreeSet<String>,
    (String, String, String),
);

fn load_one_base(base: &Path, ctx_ver: &str, jobs: usize) -> Result<BaseLoaded, String> {
    let sp = base.join("state.json");
    if !sp.is_file() {
        return Err(format!(
            "{} 이 없습니다. 먼저 full 또는 all 로 기준 빌드를 돌리세요",
            sp.display()
        ));
    }
    let st_raw = fs::read_to_string(&sp).map_err(|e| format!("{}: {e}", sp.display()))?;
    let st: StateFile =
        serde_json::from_str(&st_raw).map_err(|e| format!("{}: {e}", sp.display()))?;

    let mut sha_to_ids: HashMap<String, Vec<String>> = HashMap::new();
    for (id, sha) in &st.sha256 {
        sha_to_ids.entry(sha.clone()).or_default().push(id.clone());
    }

    let sig_str = |idx: usize| -> String {
        st.args_sig
            .get(idx)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    };

    let fsha: IndexMap<String, String> = match st.files_sha256.filter(|m| !m.is_empty()) {
        Some(m) => m,
        None => {
            let mut files = crate::xml_files(&sig_str(1))?;
            files.extend(crate::xml_files(&sig_str(3))?);
            if files.is_empty() {
                return Err(format!(
                    "{} 에 files_sha256 이 없고 원문 디렉터리도 찾지 못했습니다",
                    sp.display()
                ));
            }
            println!(
                "[klaw-build slice] 기준 빌드에 files_sha256 이 없어 원문 {}개의 해시를 다시 셉니다",
                files.len()
            );
            let hashed = crate::sha256_many(&files, jobs.max(1) as i64)?;
            let mut m = IndexMap::with_capacity(files.len());
            for f in files {
                if let Some(h) = hashed.get(&f) {
                    m.insert(f, h.clone());
                }
            }
            m
        }
    };

    let mut id_file: IndexMap<String, (String, String)> = IndexMap::new();
    for (f, h) in &fsha {
        if let Some(ids) = sha_to_ids.get(h) {
            for id in ids {
                if !id_file.contains_key(id) {
                    id_file.insert(id.clone(), (f.clone(), h.clone()));
                }
            }
        }
    }

    let mut pc = base.join("_parse_cache.pkl");
    if !pc.is_file() {
        if let Some(parent) = base.parent() {
            let shared = parent.join("_parse_cache.pkl");
            if shared.is_file() {
                pc = shared;
            }
        }
    }
    let mut cached_name_kind: HashMap<String, (String, String)> = HashMap::new();
    if pc.is_file() {
        let pc_s = pc.to_string_lossy().into_owned();
        if let Ok(refs) = pickle::scan(&pc_s) {
            let _ = pickle::stream_entries(&pc_s, &refs, &|v| v == ctx_ver, &mut |k, v| {
                if let (PV::Str(sha), PV::Tuple(t)) = (&k, &v) {
                    if t.len() == 3 {
                        let name = match &t[1] {
                            PV::Str(s) => s.clone(),
                            _ => String::new(),
                        };
                        let mut kind = String::new();
                        if let PV::Dict(items) = &t[2] {
                            for (dk, dv) in items {
                                if dk == &PV::Str("kind".into()) {
                                    if let PV::Str(ks) = dv {
                                        kind = ks.clone();
                                    }
                                }
                            }
                        }
                        cached_name_kind.insert(sha.clone(), (name, kind));
                    }
                }
                Ok(())
            });
        }
    }

    let ctx_prefixes: Vec<String> = sig_str(3)
        .split(',')
        .map(str::trim)
        .filter(|d| !d.is_empty())
        .map(|d| {
            let mut s = d.replace('\\', "/");
            if !s.ends_with('/') {
                s.push('/');
            }
            s
        })
        .collect();

    let mut meta = BTreeMap::new();
    let mut own = BTreeSet::new();
    for (id, (file, sha)) in id_file {
        let (name, kind) = if let Some(nk) = cached_name_kind.get(&sha) {
            nk.clone()
        } else {
            match klaw_xml::parse_law_xml(&file, true, None, false) {
                Ok(l) => (l.name, l.kind),
                Err(e) => return Err(format!("XML 메타 파싱 실패 ({file}): {e}")),
            }
        };
        let lv = level_of(&kind, &name);
        let f_norm = file.replace('\\', "/");
        let is_ctx_only = !ctx_prefixes.is_empty()
            && ctx_prefixes.iter().any(|pre| f_norm.starts_with(pre));
        if !is_ctx_only {
            own.insert(id.clone());
        }
        meta.insert(
            id,
            SliceLawMeta {
                name,
                kind,
                level: lv,
                file,
            },
        );
    }

    // 고정 위치 슬롯(0..=9: pipeline_ver, raw, part, context, date, eff_date, detc, no_lean, no_sem, np_layer)을
    // 건너뛰어 raw/context/detc 인자가 `prec:` 로 시작할 때의 접두 도메인 충돌을 차단한다 (#1181).
    let base_prec = st
        .args_sig
        .iter()
        .skip(10)
        .find_map(|v| v.as_str()?.strip_prefix("prec:"))
        .unwrap_or("")
        .to_string();
    let base_args = (sig_str(4), sig_str(6), base_prec);
    Ok((st.edges, meta, own, base_args))
}

/// `ctx_ver` 는 `_parse_cache.pkl` 헤더 검증용 문맥 버전이다 (#1053).
/// `.pkl` 은 문맥 골격 전용이라 raw 버전이 아닌 `parse_ctx_ver` 로 검증하고,
/// 불일치하면 캐시를 버리고 XML 메타를 다시 파싱한다(fail-closed).
pub fn load_bases(base: &Path, ctx_ver: &str, jobs: usize) -> Result<BaseLoaded, String> {
    let mut edges_set: BTreeSet<(String, String)> = BTreeSet::new();
    let mut meta: BTreeMap<String, SliceLawMeta> = BTreeMap::new();
    let mut own: BTreeSet<String> = BTreeSet::new();
    let mut base_args: Option<(String, String, String)> = None;

    for b in shard_bases(base)? {
        let (e, m, o, g) = load_one_base(&b, ctx_ver, jobs)?;
        if let Some(prev) = &base_args {
            if prev != &g {
                return Err(format!(
                    "{} 의 기준일·헌재결정례·대법원판례 인자가 다른 조각과 다릅니다. full 을 다시 돌리세요",
                    b.display()
                ));
            }
        }
        base_args = Some(g);
        edges_set.extend(e);
        for (id, x) in m {
            if o.contains(&id) || !meta.contains_key(&id) {
                meta.insert(id, x);
            }
        }
        own.extend(o);
    }

    Ok((
        edges_set.into_iter().collect(),
        meta,
        own,
        base_args.unwrap_or_default(),
    ))
}

pub fn run_slice(argv: &[String]) -> i32 {
    let mut base: Option<String> = None;
    let mut target: Option<String> = None;
    let mut out: Option<String> = None;
    let mut cache_dir: Option<String> = std::env::var("KLAW_CACHE_DIR")
        .ok()
        .filter(|s| !s.trim().is_empty());
    let mut store_dir: Option<String> = None;
    let mut gpu_mode = match crate::GpuMode::from_env() {
        Ok(m) => m,
        Err(msg) => {
            eprintln!("klaw-build slice: {msg}");
            return 2;
        }
    };
    let mut gpu_remote_url = match crate::gpu_remote_url_from_env() {
        Ok(u) => u,
        Err(msg) => {
            eprintln!("klaw-build slice: {msg}");
            return 2;
        }
    };
    let mut down = false;
    let mut dry_run = false;
    let mut lake = false;
    let mut lake_batch: usize = 0;
    let mut no_lean = false;
    let mut no_sem = false;
    let mut jobs_n: i64 = 0;
    let mut date = String::new();

    let mut i = 0;
    while i < argv.len() {
        match argv[i].as_str() {
            "--base" => {
                i += 1;
                base = argv.get(i).cloned();
            }
            "--target" => {
                i += 1;
                target = argv.get(i).cloned();
            }
            "--out" => {
                i += 1;
                out = argv.get(i).cloned();
            }
            "--cache-dir" => {
                i += 1;
                cache_dir = argv.get(i).cloned().filter(|s| !s.trim().is_empty());
            }
            "--store" => {
                i += 1;
                store_dir = argv.get(i).cloned().filter(|s| !s.trim().is_empty());
            }
            "--gpu" => {
                i += 1;
                let Some(v) = argv.get(i) else {
                    eprintln!("klaw-build slice: --gpu 인자가 필요합니다 (off|local|cuda|rocm|wgpu|remote|auto)");
                    return 2;
                };
                let Some(m) = crate::GpuMode::parse(v) else {
                    eprintln!("klaw-build slice: 잘못된 --gpu 값 '{v}' (off|local|cuda|rocm|wgpu|remote|auto)");
                    return 2;
                };
                gpu_mode = m;
            }
            "--gpu-remote-url" => {
                i += 1;
                let Some(v) = argv.get(i) else {
                    eprintln!("klaw-build slice: --gpu-remote-url 인자가 필요합니다 (http://<host>[:port])");
                    return 2;
                };
                match crate::parse_gpu_remote_url(v) {
                    Ok(Some(u)) => gpu_remote_url = Some(u),
                    Ok(None) => {
                        eprintln!("klaw-build slice: --gpu-remote-url 빈 값은 허용되지 않습니다");
                        return 2;
                    }
                    Err(msg) => {
                        eprintln!("klaw-build slice: {msg}");
                        return 2;
                    }
                }
            }
            "--down" => down = true,
            "--dry-run" => dry_run = true,
            "--lake" => lake = true,
            "--lake-batch" => {
                i += 1;
                if let Some(v) = argv.get(i) {
                    lake_batch = v.trim().parse().unwrap_or(0);
                }
            }
            "--no-lean" => no_lean = true,
            "--no-sem" => no_sem = true,
            "--jobs" => {
                i += 1;
                if let Some(v) = argv.get(i) {
                    jobs_n = v.trim().parse().unwrap_or(0);
                }
            }
            "--date" => {
                i += 1;
                if let Some(v) = argv.get(i) {
                    date = crate::ymd(v);
                }
            }
            other => {
                eprintln!("klaw-build slice: 알 수 없는 인자: {other}");
                return 2;
            }
        }
        i += 1;
    }

    let (Some(base_s), Some(target_s)) = (base, target) else {
        eprintln!(
            "usage: klaw-build slice --base <OUT/law|OUT/ordin> --target <법령명|ID[,...]> [--out <DIR>] [--down] [--dry-run] [--date YYYYMMDD] [--jobs N] [--no-lean] [--no-sem] [--lake] [--lake-batch N]"
        );
        return 2;
    };
    if let Err(msg) = crate::validate_gpu_config(gpu_mode, gpu_remote_url.as_deref()) {
        eprintln!("klaw-build slice: {msg}");
        return 2;
    }
    if !dry_run && out.is_none() {
        eprintln!("klaw-build slice: --dry-run 이 아니면 --out <DIR> 이 필요합니다");
        return 2;
    }

    let jobs_eff = crate::effective_total_jobs(jobs_n).max(1) as usize;
    let base_p = Path::new(&base_s);
    let (edges, meta, own, (base_date, base_detc, base_prec)) =
        match load_bases(base_p, crate::PARSE_CTX_VER_BASE, jobs_eff) {
            Ok(x) => x,
            Err(e) => {
                eprintln!("klaw-build slice: {e}");
                return 1;
            }
        };

    let eff_date = if date.is_empty() {
        base_date.clone()
    } else {
        if !base_date.is_empty() && date != base_date {
            println!(
                "[klaw-build slice] 주의: --date {date} 가 기준 빌드의 기준일 {base_date} 와 다릅니다. 결과를 기준과 그대로 견줄 수 없습니다"
            );
        }
        date
    };

    let targets = match find_targets(&target_s, &meta) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("klaw-build slice: {e}");
            return 1;
        }
    };
    let only_ctx: Vec<String> = targets
        .iter()
        .filter(|t| !own.contains(*t))
        .filter_map(|t| meta.get(t).map(|m| m.name.clone()))
        .collect();
    if !only_ctx.is_empty() {
        eprintln!(
            "klaw-build slice: 기준 빌드에 문맥으로만 있는 대상: {}. 인용 간선이 없어 묶음이 빠집니다. 이 문서를 검사한 빌드(법률·행정규칙은 OUT/law)를 --base 로 주세요",
            only_ctx.join(", ")
        );
        return 1;
    }

    let (sl, ctx) = upward_slice(&targets, &edges, &meta, down);
    let mut rows: Vec<&String> = sl.iter().collect();
    rows.sort_by(|a, b| {
        let ma = &meta[*a];
        let mb = &meta[*b];
        ma.level
            .cmp(&mb.level)
            .then_with(|| ma.name.cmp(&mb.name))
            .then_with(|| a.cmp(b))
    });

    let target_names: Vec<&str> = targets.iter().map(|t| meta[t].name.as_str()).collect();
    println!(
        "[klaw-build slice] 대상 {} → 묶음 {}개, 문맥 {}개",
        target_names.join(", "),
        sl.len(),
        ctx.len()
    );
    let slice_json: Vec<Value> = rows
        .iter()
        .map(|id| {
            let m = &meta[*id];
            println!("         L{} {} ({})", m.level, m.name, id);
            json!({"id": id, "name": m.name, "level": m.level})
        })
        .collect();

    if dry_run {
        return 0;
    }

    let out_s = out.unwrap();
    let out_p = Path::new(&out_s);
    if let Err(e) = fs::create_dir_all(out_p) {
        eprintln!("klaw-build slice: {}: {e}", out_p.display());
        return 1;
    }

    let exe = match std::env::current_exe() {
        Ok(p) => fs::canonicalize(&p).unwrap_or(p),
        Err(e) => {
            eprintln!("klaw-build slice: current_exe: {e}");
            return 1;
        }
    };

    let stage = out_p.join(format!("stage-{}", std::process::id()));
    let _ = fs::remove_dir_all(&stage);
    let raw_d = stage.join("raw");
    let ctx_d = stage.join("ctx");
    if let Err(e) = fs::create_dir_all(&raw_d).and_then(|_| fs::create_dir_all(&ctx_d)) {
        eprintln!("klaw-build slice: stage mkdir: {e}");
        let _ = fs::remove_dir_all(&stage);
        return 1;
    }

    for (dir_p, ids) in [(&raw_d, &sl), (&ctx_d, &ctx)] {
        for (k, id) in ids.iter().enumerate() {
            let src = Path::new(&meta[id].file);
            let src_abs = fs::canonicalize(src).unwrap_or_else(|_| src.to_path_buf());
            let base_nm = src
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("law.xml");
            let dst = dir_p.join(format!("{k:06}_{base_nm}"));
            if let Err(e) = crate::link_or_copy(&src_abs, &dst) {
                eprintln!("klaw-build slice: stage link {e}");
                let _ = fs::remove_dir_all(&stage);
                return 1;
            }
        }
    }

    let build_out = out_p.join("build");
    let mut args: Vec<String> = vec![
        "all".into(),
        "--raw".into(),
        raw_d.to_string_lossy().into_owned(),
        "--out".into(),
        build_out.to_string_lossy().into_owned(),
        "--jobs".into(),
        (jobs_eff as i64).to_string(),
    ];
    if !ctx.is_empty() {
        args.extend(["--context".into(), ctx_d.to_string_lossy().into_owned()]);
    }
    if !eff_date.is_empty() {
        args.extend(["--date".into(), eff_date.clone()]);
    }
    if !base_detc.is_empty() {
        args.extend(["--detc".into(), base_detc.clone()]);
    }
    if !base_prec.is_empty() {
        args.extend(["--prec".into(), base_prec.clone()]);
    }
    if let Some(cd) = &cache_dir {
        args.extend(["--cache-dir".into(), cd.clone()]);
    }
    if let Some(sd) = &store_dir {
        args.extend(["--store".into(), sd.clone()]);
    }
    let eff_gpu_remote =
        crate::effective_gpu_remote_url(gpu_mode, gpu_remote_url.as_deref()).map(str::to_string);
    args.extend(["--gpu".into(), gpu_mode.as_str().into()]);
    if let Some(ref u) = eff_gpu_remote {
        args.extend(["--gpu-remote-url".into(), u.clone()]);
    }
    if no_sem {
        args.push("--no-sem".into());
    }
    if no_lean {
        args.push("--no-lean".into());
    }

    let t0 = Instant::now();
    let mut build_cmd = Command::new(&exe);
    if let Some(ref u) = eff_gpu_remote {
        build_cmd.env("KLAW_GPU_REMOTE_URL", u);
    } else {
        build_cmd.env_remove("KLAW_GPU_REMOTE_URL");
    }
    let rc_build = build_cmd
        .args(&args)
        .status()
        .map(|s| s.code().unwrap_or(1))
        .unwrap_or(1);
    let secs_build = (t0.elapsed().as_secs_f64() * 10.0).round() / 10.0;
    let _ = fs::remove_dir_all(&stage);

    let mut steps = vec![json!({"name": "slice", "rc": rc_build, "seconds": secs_build})];
    let mut final_rc = rc_build;

    if final_rc == 0 && lake && !no_lean {
        let t_lake = Instant::now();
        let rc_lake = crate::run_lake_batched(&build_out.join("lean"), lake_batch, jobs_eff as i64, false);
        let secs_lake = (t_lake.elapsed().as_secs_f64() * 10.0).round() / 10.0;
        steps.push(json!({"name": "lake_slice", "rc": rc_lake, "seconds": secs_lake}));
        final_rc = rc_lake;
    }

    let child_stages: Option<Value> = fs::read_to_string(build_out.join("build_stages.json"))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok());
    let child_gpu_field = |k: &str| -> Value {
        child_stages
            .as_ref()
            .and_then(|v| v.get(k))
            .cloned()
            .unwrap_or(Value::Null)
    };
    let mut status = json!({
        "driver": "rust",
        "mode": "slice",
        "src_hash": crate::BUILD_SRC_HASH,
        "git_head": crate::BUILD_GIT_HEAD,
        "base": fs::canonicalize(base_p).unwrap_or_else(|_| base_p.to_path_buf()).to_string_lossy(),
        "target": target_s,
        "target_ids": targets,
        "down": down,
        "slice": slice_json,
        "context_count": ctx.len(),
        "date": eff_date,
        "detc": base_detc,
        "prec": base_prec,
        "gpu_mode": gpu_mode.as_str(),
        "gpu_remote_url": eff_gpu_remote,
        "gpu_remote_status": child_gpu_field("gpu_remote_status"),
        "gpu_remote_error": child_gpu_field("gpu_remote_error"),
        "gpu_worker_error": child_gpu_field("gpu_worker_error"),
        "steps": steps,
        "result": if final_rc == 0 { "ok" } else { "failed" },
    });
    // run_full 과 같은 경로: epoch 이전 시계면 finished 를 침묵 기록하지 않는다.
    crate::insert_finished(&mut status, std::time::SystemTime::now());
    let _ = crate::write_bytes(&out_p.join("build_status.json"), &indent1(&status));
    final_rc
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shard_bases_rejects_alias_shard_dirs_870() {
        let root = std::env::temp_dir().join(format!("klaw_slice_alias_870_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let ordin = root.join("ordin");
        for shard in ["p00", "p01"] {
            fs::create_dir_all(ordin.join(shard)).unwrap();
            fs::write(ordin.join(shard).join("state.json"), "{}").unwrap();
        }
        assert_eq!(shard_bases(&ordin).unwrap().len(), 2);
        // p000 은 p00 의 별칭이라 함께 기준으로 쓰면 이중 집계다.
        fs::create_dir_all(ordin.join("p000")).unwrap();
        fs::write(ordin.join("p000/state.json"), "{}").unwrap();
        let err = shard_bases(&ordin).unwrap_err();
        assert!(err.contains("p000"), "{err}");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn shard_index_digit_bounds_match_ir_metrics_870() {
        // ir_metrics::shard_index 와 같은 경계: `p` + 1~6자리 숫자 (#870 NB-3).
        assert_eq!(shard_index("p0"), Some(0));
        assert_eq!(shard_index("p00"), Some(0));
        assert_eq!(shard_index("p000000"), Some(0));
        assert_eq!(shard_index("p0000000"), None);
        assert_eq!(shard_index("p"), None);
        assert_eq!(shard_index("P00"), None);
        // 1자리 p0 도 번호 0의 별칭이라 p00 과 함께 있으면 이중 집계 대신 오류다.
        let root =
            std::env::temp_dir().join(format!("klaw_slice_bound_870_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let ordin = root.join("ordin");
        for shard in ["p0", "p00"] {
            fs::create_dir_all(ordin.join(shard)).unwrap();
            fs::write(ordin.join(shard).join("state.json"), "{}").unwrap();
        }
        let err = shard_bases(&ordin).unwrap_err();
        assert!(err.contains("p0") && err.contains("p00"), "{err}");
        // 7자리는 무시하므로 p00 단독과 같이 기준으로 쓴다.
        fs::remove_dir_all(ordin.join("p0")).unwrap();
        fs::create_dir_all(ordin.join("p0000000")).unwrap();
        fs::write(ordin.join("p0000000/state.json"), "{}").unwrap();
        assert_eq!(shard_bases(&ordin).unwrap(), vec![ordin.join("p00")]);
        let _ = fs::remove_dir_all(&root);
    }
}

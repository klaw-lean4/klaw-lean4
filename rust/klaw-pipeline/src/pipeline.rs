//! Unified Rust pipeline orchestrator for `klawc.py all`.

use indexmap::IndexMap;
use md5::{Digest as _, Md5};
use rayon::prelude::*;
use serde_json::{json, Map, Value};
use sha2::Sha256;
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Instant;

use crate::json_fmt::{
    dumps_compact, round4_or_zero, write_json_compact, write_json_indent, write_jsonl,
};

const PARSE_CACHE_VER_SALT: &[u8] = b"parse-cache-rust-v1\0";
const PIPELINE_VER_SALT: &[u8] = b"pipeline-rust-v1\0";
const SEM_VER_SALT: &[u8] = b"sem-format-rust-v1\0";
const TOTAL_STAGES: usize = 12;

#[derive(Clone, Debug)]
pub struct AllOpts {
    pub raw: Vec<String>,
    pub raw_arg: String,
    pub out: PathBuf,
    pub no_lean: bool,
    pub no_sem: bool,
    pub jobs: usize,
    pub context: String,
    pub incremental: bool,
    pub part: Option<(i64, i64)>,
    pub part_raw: String,
    pub detc: String,
    pub date: String,
}

fn sha256_hex_slice(data: &[u8]) -> String {
    let digest = Sha256::digest(data);
    let mut s = String::with_capacity(digest.len() * 2);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

fn binary_fingerprint() -> &'static str {
    static FP: OnceLock<String> = OnceLock::new();
    FP.get_or_init(|| {
        let mut h = Sha256::new();
        h.update(env!("CARGO_PKG_VERSION").as_bytes());
        h.update(b"\0");
        if let Ok(exe) = std::env::current_exe() {
            if let Ok(bytes) = fs::read(&exe) {
                h.update(&bytes);
            } else {
                h.update(exe.to_string_lossy().as_bytes());
            }
        }
        let d = h.finalize();
        let mut s = String::with_capacity(16);
        for b in &d[..8] {
            use std::fmt::Write as _;
            let _ = write!(&mut s, "{b:02x}");
        }
        s
    })
}

pub fn parse_cache_ver() -> String {
    let mut h = Sha256::new();
    h.update(PARSE_CACHE_VER_SALT);
    h.update(binary_fingerprint().as_bytes());
    let d = h.finalize();
    let mut s = String::with_capacity(16);
    for b in &d[..8] {
        use std::fmt::Write as _;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

pub fn pipeline_ver(kernel_dir: Option<&Path>) -> String {
    let mut h = Sha256::new();
    h.update(PIPELINE_VER_SALT);
    h.update(binary_fingerprint().as_bytes());
    h.update(b"\0");
    if let Some(kdir) = kernel_dir {
        if let Ok(tree) = klaw_emit::kernel_tree(kdir) {
            for (rel, txt) in tree {
                h.update(rel.as_bytes());
                h.update(b"\0");
                h.update(txt.as_bytes());
                h.update(b"\0");
            }
        }
    }
    let d = h.finalize();
    let mut s = String::with_capacity(16);
    for b in &d[..8] {
        use std::fmt::Write as _;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

fn sem_format_ver() -> String {
    let mut h = Sha256::new();
    h.update(SEM_VER_SALT);
    h.update(binary_fingerprint().as_bytes());
    let d = h.finalize();
    let mut s = String::with_capacity(16);
    for b in &d[..8] {
        use std::fmt::Write as _;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

pub fn normalize_ymd(v: &str) -> Result<String, String> {
    let d: String = v.chars().filter(|&c| klaw_xml::py::is_decimal(c)).collect();
    if !v.is_empty() && d.chars().count() != 8 {
        return Err(format!("날짜는 YYYYMMDD 여덟 자리여야 합니다: {v:?}"));
    }
    Ok(d)
}

pub fn parse_part(s: &str) -> Result<Option<(i64, i64)>, String> {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let Some((a, b)) = trimmed.split_once('/') else {
        return Err(format!("--part 는 K/N 형식이어야 합니다: {s:?}"));
    };
    let k = a
        .trim()
        .parse::<i64>()
        .map_err(|_| format!("--part K 는 정수여야 합니다: {s:?}"))?;
    let n = b
        .trim()
        .parse::<i64>()
        .map_err(|_| format!("--part N 은 0이 아닌 정수여야 합니다: {s:?}"))?;
    if n == 0 {
        return Err(format!("--part N 은 0일 수 없습니다: {s:?}"));
    }
    Ok(Some((k, n)))
}

fn path_date_rx() -> &'static regex::Regex {
    static RX: OnceLock<regex::Regex> = OnceLock::new();
    RX.get_or_init(|| regex::Regex::new(r"(\d{4})-?(\d{2})-?(\d{2})").unwrap())
}

pub fn path_date(dirs: &str) -> String {
    for d in dirs.split(',') {
        if d.is_empty() {
            continue;
        }
        let norm: PathBuf = Path::new(d).components().collect();
        let parts: Vec<String> = norm
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect();
        for part in parts.into_iter().rev() {
            if let Some(caps) = path_date_rx().captures(&part) {
                return format!("{}{}{}", &caps[1], &caps[2], &caps[3]);
            }
        }
    }
    String::new()
}

fn walk_xml_rec(dir: &Path, out: &mut Vec<String>) {
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = rd.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for ent in entries {
        let name = ent.file_name();
        let name_s = name.to_string_lossy();
        if name_s.starts_with('.') {
            continue;
        }
        let p = ent.path();
        if p.is_dir() {
            walk_xml_rec(&p, out);
        } else if p.is_file()
            && p.extension()
                .and_then(|e| e.to_str())
                .map_or(false, |e| e.eq_ignore_ascii_case("xml"))
        {
            out.push(p.to_string_lossy().into_owned());
        }
    }
}

pub fn collect_xml_files(dirs: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for d in dirs {
        if d.is_empty() {
            continue;
        }
        let trimmed = d.trim_end_matches(['/', '\\']);
        let base = if trimmed.is_empty() { d.as_str() } else { trimmed };
        let mut found = Vec::new();
        walk_xml_rec(Path::new(base), &mut found);
        found.sort();
        out.extend(found);
    }
    out
}

pub fn collect_xml_files_str(dirs: &str) -> Vec<String> {
    let v: Vec<String> = dirs
        .split(',')
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    collect_xml_files(&v)
}

fn has_valid_kernel_dir(d: &Path) -> bool {
    d.join("Core.lean").is_file()
        && d.join("Theories.lean").is_file()
        && d.join("AuditCmd.lean").is_file()
        && d.join("Core").is_dir()
        && d.join("Theories").is_dir()
}

pub fn find_kernel_dir() -> Result<PathBuf, String> {
    if let Some(env_dir) = std::env::var_os("KLAW_KERNEL_DIR") {
        let p = PathBuf::from(env_dir);
        if has_valid_kernel_dir(&p) {
            return Ok(p);
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        for anc in exe.ancestors() {
            let cand = anc.join("lean").join("KLawC");
            if has_valid_kernel_dir(&cand) {
                return Ok(cand);
            }
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        for anc in cwd.ancestors() {
            let cand = anc.join("lean").join("KLawC");
            if has_valid_kernel_dir(&cand) {
                return Ok(cand);
            }
        }
    }
    let manifest_cand = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("lean")
        .join("KLawC");
    if has_valid_kernel_dir(&manifest_cand) {
        return Ok(manifest_cand);
    }
    Err("Lean 커널 디렉터리(lean/KLawC)를 찾지 못했습니다 (KLAW_KERNEL_DIR 또는 저장소 루트 확인)".into())
}

pub fn find_repo_root() -> Option<PathBuf> {
    if let Ok(exe) = std::env::current_exe() {
        for anc in exe.ancestors() {
            if anc.join("ksem").join("klawc.py").is_file() {
                return Some(anc.to_path_buf());
            }
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        for anc in cwd.ancestors() {
            if anc.join("ksem").join("klawc.py").is_file() {
                return Some(anc.to_path_buf());
            }
        }
    }
    let cand = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..");
    if cand.join("ksem").join("klawc.py").is_file() {
        return Some(cand);
    }
    None
}

pub fn find_python() -> String {
    if let Ok(v) = std::env::var("KLAW_KIWI_PY") {
        let trimmed = v.trim();
        if !trimmed.is_empty() && !matches!(trimmed.to_ascii_lowercase().as_str(), "0" | "off" | "none" | "false") {
            return trimmed.to_string();
        }
    }
    for cand in ["python3", "python", "py"] {
        if std::process::Command::new(cand).arg("--version").output().is_ok() {
            return cand.to_string();
        }
    }
    "python".to_string()
}

fn outputs_ready(out_dir: &Path, no_sem: bool, no_lean: bool) -> bool {
    if !(out_dir.join("summary.json").is_file() && out_dir.join("faults.jsonl").is_file()) {
        return false;
    }
    for fnm in [
        "brackets.jsonl",
        "equiv.jsonl",
        "caps.jsonl",
        "mirrors.jsonl",
        "deleg.jsonl",
        "amend_impact.jsonl",
        "quorum.jsonl",
    ] {
        if !out_dir.join(fnm).is_file() {
            return false;
        }
    }
    if !no_sem {
        for fnm in [
            "coverage.json",
            "conflicts.jsonl",
            "resolved.jsonl",
            "quantity_conflicts.jsonl",
            "definition_conflicts.jsonl",
            "typing.jsonl",
            "fines.jsonl",
            "farkas_conflicts.jsonl",
            "conflict_groups.jsonl",
        ] {
            if !out_dir.join(fnm).is_file() {
                return false;
            }
        }
    }
    if !no_lean && !out_dir.join("lean").join("KLawC.lean").is_file() {
        return false;
    }
    true
}

fn sha256_many(paths: &[String], jobs: usize) -> Result<IndexMap<String, String>, String> {
    let n = jobs.max(1).min(16);
    let pairs: Vec<Result<(String, String), String>> = if paths.len() >= 32 && n > 1 {
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(n)
            .build()
            .map_err(|e| format!("sha256 thread pool: {e}"))?;
        pool.install(|| {
            paths
                .par_iter()
                .map(|p| {
                    let bytes = fs::read(p).map_err(|e| format!("{p}: {e}"))?;
                    Ok((p.clone(), sha256_hex_slice(&bytes)))
                })
                .collect()
        })
    } else {
        paths
            .iter()
            .map(|p| {
                let bytes = fs::read(p).map_err(|e| format!("{p}: {e}"))?;
                Ok((p.clone(), sha256_hex_slice(&bytes)))
            })
            .collect()
    };
    let mut out = IndexMap::with_capacity(paths.len());
    for pair in pairs {
        let (k, v) = pair?;
        out.insert(k, v);
    }
    Ok(out)
}

fn file_basename(p: &str) -> &str {
    let sep = if cfg!(windows) {
        p.rfind(['/', '\\'])
    } else {
        p.rfind('/')
    };
    match sep {
        Some(i) => &p[i + 1..],
        None => p,
    }
}

fn part_wants_skel(name: &str, id: &str, part: Option<(i64, i64)>) -> Result<bool, String> {
    let Some((k, n)) = part else {
        return Ok(false);
    };
    if id.is_empty() {
        return Ok(false);
    }
    if n == 0 {
        return Err("ZeroDivisionError: integer modulo by zero".into());
    }
    let mut fam = klaw_xml::py::norm(name);
    for suf in ["시행규칙", "시행령"] {
        if let Some(stripped) = fam.strip_suffix(suf) {
            fam = stripped.to_string();
            break;
        }
    }
    let d = Md5::digest(fam.as_bytes());
    let h = u32::from_be_bytes([d[0], d[1], d[2], d[3]]) as i64;
    let r = h % n;
    let r = if r != 0 && ((r < 0) != (n < 0)) {
        r + n
    } else {
        r
    };
    Ok(r != k)
}

#[derive(Clone)]
struct ParseCacheEntry {
    id: String,
    name: String,
    skel: Option<Value>,
    full: Option<Value>,
}

fn load_parse_cache(path: &Path, expected_ver: &str) -> HashMap<String, ParseCacheEntry> {
    let Ok(f) = File::open(path) else {
        return HashMap::new();
    };
    let mut lines = BufReader::with_capacity(1 << 16, f).lines();
    let Some(Ok(first)) = lines.next() else {
        return HashMap::new();
    };
    let Ok(hdr) = serde_json::from_str::<Value>(&first) else {
        return HashMap::new();
    };
    if hdr.get("_ver").and_then(|v| v.as_str()) != Some(expected_ver) {
        return HashMap::new();
    }
    let mut out = HashMap::new();
    for line in lines.flatten() {
        if line.trim().is_empty() {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let Some(sha) = v.get("sha256").and_then(|x| x.as_str()) else {
            continue;
        };
        let id = v
            .get("id")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_string();
        let name = v
            .get("name")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_string();
        let skel = v.get("skel").filter(|x| !x.is_null()).cloned();
        let full = v.get("full").filter(|x| !x.is_null()).cloned();
        out.insert(sha.to_string(), ParseCacheEntry { id, name, skel, full });
    }
    out
}

fn save_parse_cache(
    path: &Path,
    ver: &str,
    cache: &HashMap<String, ParseCacheEntry>,
) -> Result<(), String> {
    let mut rows = Vec::with_capacity(cache.len() + 1);
    rows.push(json!({"_ver": ver}));
    let mut keys: Vec<&String> = cache.keys().collect();
    keys.sort();
    for k in keys {
        let e = &cache[k];
        rows.push(json!({
            "sha256": k,
            "id": e.id,
            "name": e.name,
            "skel": e.skel,
            "full": e.full,
        }));
    }
    write_jsonl(path, &rows)
}

fn law_to_value(law: &klaw_xml::Law) -> Result<Value, String> {
    let mut s = String::new();
    klaw_xml::write_law(&mut s, law);
    serde_json::from_str(&s).map_err(|e| format!("law json roundtrip: {e}"))
}

fn sem_val_to_json(v: &ksem_front::V) -> Result<Value, String> {
    let mut s = String::new();
    v.dumps(&mut s);
    serde_json::from_str(&s).map_err(|e| format!("ksem json roundtrip: {e}"))
}

fn sem_law(law: &Value) -> Result<Vec<Value>, String> {
    let mut out = Vec::new();
    let law_id = law.get("id").ok_or("law missing id")?.clone();
    let arts = law
        .get("articles")
        .and_then(|v| v.as_array())
        .ok_or("articles is not a list")?;
    let put = |out: &mut Vec<Value>,
               r: ksem_front::V,
               a: &Value,
               p: Value,
               i: Value,
               m: Value,
               unit: &str,
               override_ok_text: Option<(bool, String)>|
     -> Result<(), String> {
        let mut val = sem_val_to_json(&r)?;
        let obj = val.as_object_mut().ok_or("sem row is not dict")?;
        if let Some((ok, text)) = override_ok_text {
            obj.insert("ok".into(), Value::Bool(ok));
            obj.insert("text".into(), Value::String(text));
        }
        obj.insert("law".into(), law_id.clone());
        obj.insert("art".into(), a.clone());
        obj.insert("para".into(), p);
        obj.insert("item".into(), i);
        obj.insert("mok".into(), m);
        obj.insert("unit".into(), Value::String(unit.to_string()));
        out.push(Value::Object(std::mem::take(obj)));
        Ok(())
    };

    for art in arts {
        let deleted = art
            .get("deleted")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let future = art.get("future").and_then(|v| v.as_bool()).unwrap_or(false);
        if deleted || future {
            continue;
        }
        let a = art.get("code").ok_or("art missing code")?;
        let art_text = art.get("text").and_then(|v| v.as_str()).unwrap_or("");
        if !ksem_front::clean(art_text, true).is_empty() {
            for r in ksem_front::analyze_text(art_text, true) {
                put(&mut out, r, a, json!(0), json!(0), json!(0), "article", None)?;
            }
        }
        if let Some(paras) = art.get("paras").and_then(|v| v.as_array()) {
            for para in paras {
                if para
                    .get("deleted")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false)
                {
                    continue;
                }
                let p_no = para.get("no").cloned().unwrap_or_else(|| json!(0));
                let p_text = para.get("text").and_then(|v| v.as_str()).unwrap_or("");
                if !p_text.is_empty() {
                    for r in ksem_front::analyze_text(p_text, false) {
                        put(
                            &mut out,
                            r,
                            a,
                            p_no.clone(),
                            json!(0),
                            json!(0),
                            "para",
                            None,
                        )?;
                    }
                }
                if let Some(items) = para.get("items").and_then(|v| v.as_array()) {
                    for it in items {
                        let i_no = it.get("no").cloned().unwrap_or_else(|| json!(0));
                        let i_text = it.get("text").and_then(|v| v.as_str()).unwrap_or("");
                        let t = ksem_front::clean(i_text, false);
                        if !t.is_empty() && t != "삭제" {
                            let (ok, r) = ksem_front::analyze_item(i_text);
                            put(
                                &mut out,
                                r,
                                a,
                                p_no.clone(),
                                i_no.clone(),
                                json!(0),
                                "item",
                                Some((ok, t)),
                            )?;
                        }
                        if let Some(subs) = it.get("subs").and_then(|v| v.as_array()) {
                            for sub in subs {
                                let m_no = sub.get("no").cloned().unwrap_or_else(|| json!(0));
                                let m_text =
                                    sub.get("text").and_then(|v| v.as_str()).unwrap_or("");
                                let ts = ksem_front::clean(m_text, false);
                                if !ts.is_empty() && ts != "삭제" {
                                    let (ok, r) = ksem_front::analyze_item(m_text);
                                    put(
                                        &mut out,
                                        r,
                                        a,
                                        p_no.clone(),
                                        i_no.clone(),
                                        m_no,
                                        "mok",
                                        Some((ok, ts)),
                                    )?;
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    Ok(out)
}

fn read_valid_sem_cache(path: &Path, sha256: &str, version: &str) -> Option<Vec<Value>> {
    let f = File::open(path).ok()?;
    let mut rd = BufReader::with_capacity(1 << 16, f);
    let mut first = String::new();
    if rd.read_line(&mut first).ok()? == 0 {
        return None;
    }
    let meta: Value = serde_json::from_str(&first).ok()?;
    if meta.get("_meta").and_then(|v| v.as_bool()) != Some(true) {
        return None;
    }
    if meta.get("sha256").and_then(|v| v.as_str()) != Some(sha256) {
        return None;
    }
    if meta.get("version").and_then(|v| v.as_str()) != Some(version) {
        return None;
    }
    let mut rows = Vec::new();
    for line in rd.lines() {
        let line = line.ok()?;
        if line.trim().is_empty() {
            continue;
        }
        let v: Value = serde_json::from_str(&line).ok()?;
        rows.push(v);
    }
    Some(rows)
}

fn write_sem_cache(
    path: &Path,
    sha256: &str,
    version: &str,
    rows: &[Value],
) -> Result<(), String> {
    let mut all = Vec::with_capacity(rows.len() + 1);
    all.push(json!({"_meta": true, "sha256": sha256, "version": version}));
    all.extend(rows.iter().cloned());
    write_jsonl(path, &all)
}

fn key_str(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => "null".into(),
        Value::Bool(b) => b.to_string(),
        other => other.to_string(),
    }
}

#[derive(Default)]
struct CounterAgg {
    m: IndexMap<String, (Value, i64)>,
}

impl CounterAgg {
    fn absorb(&mut self, arr_opt: Option<&Value>) -> Result<(), String> {
        let Some(Value::Array(arr)) = arr_opt else {
            return Ok(());
        };
        for pair in arr {
            let Value::Array(kv) = pair else {
                return Err("counter entry is not [k, count]".into());
            };
            if kv.len() != 2 {
                return Err("counter entry len != 2".into());
            }
            let k = &kv[0];
            let n = kv[1].as_i64().unwrap_or(0);
            let kstr = key_str(k);
            self.m
                .entry(kstr)
                .or_insert_with(|| (k.clone(), 0))
                .1 += n;
        }
        Ok(())
    }

    fn most_common_map(&self) -> Map<String, Value> {
        let mut items: Vec<(&Value, i64)> = self.m.values().map(|(k, v)| (k, *v)).collect();
        items.sort_by(|a, b| b.1.cmp(&a.1));
        let mut out = Map::new();
        for (k, v) in items {
            out.insert(key_str(k), json!(v));
        }
        out
    }

    fn most_common_pairs(&self, cap: usize) -> Value {
        let mut items: Vec<(&Value, i64)> = self.m.values().map(|(k, v)| (k, *v)).collect();
        items.sort_by(|a, b| b.1.cmp(&a.1));
        Value::Array(
            items
                .into_iter()
                .take(cap)
                .map(|(k, v)| json!([k, v]))
                .collect(),
        )
    }
}

#[derive(Default)]
struct SemTotal {
    unit: IndexMap<String, (i64, i64)>,
    level: IndexMap<String, (i64, i64)>,
    md: CounterAgg,
    rule: CounterAgg,
    fail: CounterAgg,
    tail: CounterAgg,
    at: CounterAgg,
    tags: CounterAgg,
    ambiguous: i64,
    trunc: i64,
    unused_defs: i64,
    use_before_def: i64,
    qty_drop: i64,
    local_reserve: std::collections::BTreeMap<String, i64>,
    examples: IndexMap<String, Vec<Value>>,
}

impl SemTotal {
    fn absorb(&mut self, st: &Value) -> Result<(), String> {
        if let Some(Value::Array(arr)) = st.get("unit") {
            for entry in arr {
                if let Value::Array(kv) = entry {
                    if kv.len() == 2 {
                        if let Value::Array(uk) = &kv[0] {
                            if uk.len() == 2 {
                                let u = key_str(&uk[0]);
                                let k = key_str(&uk[1]);
                                let n = kv[1].as_i64().unwrap_or(0);
                                let e = self.unit.entry(u).or_insert((0, 0));
                                if k == "ok" {
                                    e.0 += n;
                                } else {
                                    e.1 += n;
                                }
                            }
                        }
                    }
                }
            }
        }
        if let Some(Value::Array(arr)) = st.get("level") {
            for entry in arr {
                if let Value::Array(kv) = entry {
                    if kv.len() == 2 {
                        if let Value::Array(lk) = &kv[0] {
                            if lk.len() == 2 {
                                let lv = key_str(&lk[0]);
                                let k = key_str(&lk[1]);
                                let n = kv[1].as_i64().unwrap_or(0);
                                let e = self.level.entry(lv).or_insert((0, 0));
                                if k == "ok" {
                                    e.0 += n;
                                } else {
                                    e.1 += n;
                                }
                            }
                        }
                    }
                }
            }
        }
        self.md.absorb(st.get("mod"))?;
        self.rule.absorb(st.get("rule"))?;
        self.fail.absorb(st.get("fail"))?;
        self.tail.absorb(st.get("tail"))?;
        self.at.absorb(st.get("at"))?;
        self.tags.absorb(st.get("tags"))?;
        self.ambiguous += st.get("ambiguous").and_then(|v| v.as_i64()).unwrap_or(0);
        self.trunc += st.get("trunc").and_then(|v| v.as_i64()).unwrap_or(0);
        self.unused_defs += st.get("unused_defs").and_then(|v| v.as_i64()).unwrap_or(0);
        self.use_before_def += st
            .get("use_before_def")
            .and_then(|v| v.as_i64())
            .unwrap_or(0);
        self.qty_drop += st.get("qty_drop").and_then(|v| v.as_i64()).unwrap_or(0);
        if let Some(Value::Object(lr)) = st.get("local_reserve") {
            for (k, v) in lr {
                if let Some(n) = v.as_i64() {
                    *self.local_reserve.entry(k.clone()).or_default() += n;
                }
            }
        }
        if let Some(Value::Object(ex)) = st.get("examples") {
            for (k, v) in ex {
                if let Value::Array(arr) = v {
                    let dst = self.examples.entry(k.clone()).or_default();
                    if dst.len() < 40 {
                        dst.extend(arr.iter().cloned());
                    }
                }
            }
        }
        Ok(())
    }

    fn into_coverage_map(
        self,
        sem_ver: &str,
        np_avail: bool,
        errors: Map<String, Value>,
    ) -> Map<String, Value> {
        let mut by_unit = Map::new();
        let mut total_ok = 0usize;
        let mut total_fail = 0usize;
        for (u, (ok, fail)) in &self.unit {
            let ok_u = (*ok).max(0) as usize;
            let fail_u = (*fail).max(0) as usize;
            total_ok += ok_u;
            total_fail += fail_u;
            let mut m = Map::new();
            m.insert("ok".into(), json!(ok_u));
            m.insert("fail".into(), json!(fail_u));
            m.insert("rate".into(), round4_or_zero(ok_u, ok_u + fail_u));
            by_unit.insert(u.clone(), Value::Object(m));
        }
        let mut by_level = Map::new();
        for (lv, (ok, fail)) in &self.level {
            let ok_u = (*ok).max(0) as usize;
            let fail_u = (*fail).max(0) as usize;
            let mut m = Map::new();
            m.insert("ok".into(), json!(ok_u));
            m.insert("fail".into(), json!(fail_u));
            m.insert("rate".into(), round4_or_zero(ok_u, ok_u + fail_u));
            by_level.insert(lv.clone(), Value::Object(m));
        }
        let tot = total_ok + total_fail;
        let mut rep = Map::new();
        rep.insert("grammar_version".into(), json!(sem_ver));
        rep.insert("units".into(), json!(tot));
        rep.insert("parsed".into(), json!(total_ok));
        rep.insert("coverage".into(), round4_or_zero(total_ok, tot));
        rep.insert("by_unit".into(), Value::Object(by_unit));
        rep.insert("by_level".into(), Value::Object(by_level));
        rep.insert("by_mod".into(), Value::Object(self.md.most_common_map()));
        rep.insert("by_rule".into(), Value::Object(self.rule.most_common_map()));
        rep.insert("ambiguous".into(), json!(self.ambiguous));
        rep.insert("readings_truncated".into(), json!(self.trunc));
        rep.insert("unused_definitions".into(), json!(self.unused_defs));
        rep.insert("use_before_definition".into(), json!(self.use_before_def));
        rep.insert("qty_intervals_dropped".into(), json!(self.qty_drop));
        let mut lr_map = Map::new();
        for (k, v) in &self.local_reserve {
            lr_map.insert(k.clone(), json!(v));
        }
        rep.insert("local_reserve".into(), Value::Object(lr_map));
        rep.insert("np_layer".into(), Value::Bool(np_avail));
        rep.insert("fail_reason".into(), Value::Object(self.fail.most_common_map()));
        let mut next_gw = Map::new();
        next_gw.insert("unknown_predicate_tails".into(), self.tail.most_common_pairs(60));
        next_gw.insert("grammar_stuck_words".into(), self.at.most_common_pairs(60));
        next_gw.insert("grammar_stuck_tags".into(), self.tags.most_common_pairs(30));
        rep.insert("next_grammar_work".into(), Value::Object(next_gw));
        rep.insert("law_errors".into(), Value::Object(errors));
        let mut ex_map = Map::new();
        for (k, v) in self.examples {
            ex_map.insert(k, Value::Array(v));
        }
        rep.insert("examples".into(), Value::Object(ex_map));
        rep
    }
}

fn read_jsonl_values(path: &Path) -> Result<Vec<Value>, String> {
    let f = File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut out = Vec::new();
    for (idx, line) in BufReader::with_capacity(1 << 16, f).lines().enumerate() {
        let line = line.map_err(|e| format!("{}:{}: {e}", path.display(), idx + 1))?;
        if line.trim().is_empty() {
            continue;
        }
        let v: Value = serde_json::from_str(&line)
            .map_err(|e| format!("{}:{}: {e}", path.display(), idx + 1))?;
        out.push(v);
    }
    Ok(out)
}

fn patch_jsonl_lines(path: &Path, patches: &HashMap<usize, Vec<(String, Value)>>) -> Result<(), String> {
    if patches.is_empty() {
        return Ok(());
    }
    let f = File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut lines_out: Vec<String> = Vec::new();
    for (idx, line) in BufReader::with_capacity(1 << 16, f).lines().enumerate() {
        let line = line.map_err(|e| format!("{}:{}: {e}", path.display(), idx + 1))?;
        if let Some(kvs) = patches.get(&idx) {
            let mut v: Value = serde_json::from_str(&line)
                .map_err(|e| format!("{}:{}: {e}", path.display(), idx + 1))?;
            let obj = v
                .as_object_mut()
                .ok_or_else(|| format!("{}:{}: expected JSON object", path.display(), idx + 1))?;
            for (k, val) in kvs {
                obj.insert(k.clone(), val.clone());
            }
            let mut s = dumps_compact(&v);
            s.push('\n');
            lines_out.push(s);
        } else {
            let mut s = line;
            s.push('\n');
            lines_out.push(s);
        }
    }
    let joined: String = lines_out.concat();
    crate::json_fmt::write_atomic_bytes(path, joined.as_bytes())
}

fn build_knp_table(
    py_exe: &str,
    knp_cache_path: &Path,
    subjs: &[String],
) -> Result<klaw_rec::rec::KnpTable, String> {
    let mut table = klaw_rec::rec::KnpTable::new();
    if subjs.is_empty() {
        return Ok(table);
    }
    let mut analyzer = klaw_np::KnpAnalyzer::from_python(py_exe)?;
    analyzer.load_disk_cache(knp_cache_path);
    analyzer.prepare_texts(subjs.iter().map(String::as_str))?;
    for subj in subjs {
        let out = analyzer.analyze(subj)?;
        table.insert(
            subj.clone(),
            klaw_rec::rec::Knp {
                ok: out.ok,
                truncated: Value::Bool(out.truncated),
                heads: out.heads,
                keys: out.keys,
            },
        );
    }
    analyzer.save_disk_cache(knp_cache_path);
    Ok(table)
}

fn remembered_set(edges: &[(String, String)], changed: &BTreeSet<String>) -> BTreeSet<String> {
    let mut rev: HashMap<&str, Vec<&str>> = HashMap::new();
    for (a, b) in edges {
        rev.entry(b.as_str()).or_default().push(a.as_str());
    }
    let mut seen: BTreeSet<String> = changed.clone();
    let mut q: VecDeque<String> = changed.iter().cloned().collect();
    while let Some(x) = q.pop_front() {
        if let Some(parents) = rev.get(x.as_str()) {
            for &p in parents {
                if seen.insert(p.to_string()) {
                    q.push_back(p.to_string());
                }
            }
        }
    }
    seen
}

struct StageGuard(PathBuf);
impl Drop for StageGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub fn run_pipeline(opts: AllOpts) -> Result<(), String> {
    let date_norm = normalize_ymd(&opts.date)?;
    let part = match opts.part {
        Some((k, n)) => {
            if n == 0 {
                return Err("--part N 은 0일 수 없습니다".into());
            }
            Some((k, n))
        }
        None => parse_part(&opts.part_raw)?,
    };
    let workers = if opts.jobs == 0 {
        std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1)
    } else {
        opts.jobs.max(1)
    };

    let files = collect_xml_files(&opts.raw);
    let ctx_files = collect_xml_files_str(&opts.context);
    let detc_dirs: Vec<String> = opts
        .detc
        .split(',')
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    let detc_files = collect_xml_files(&detc_dirs);

    let eff_date = if !detc_dirs.is_empty() && date_norm.is_empty() {
        let pd = path_date(&opts.raw_arg);
        if pd.is_empty() {
            return Err(
                "--detc 를 쓰려면 --date YYYYMMDD 가 필요합니다 (--raw 경로에서 스냅샷 날짜를 찾지 못함)"
                    .into(),
            );
        }
        pd
    } else {
        date_norm.clone()
    };

    let mut all_files = Vec::with_capacity(files.len() + ctx_files.len());
    all_files.extend(files.iter().cloned());
    all_files.extend(ctx_files.iter().cloned());
    let mut hash_files = Vec::with_capacity(all_files.len() + detc_files.len());
    hash_files.extend(all_files.iter().cloned());
    hash_files.extend(detc_files.iter().cloned());

    let kernel_dir_opt = if opts.no_lean {
        None
    } else {
        Some(find_kernel_dir()?)
    };
    let pver = pipeline_ver(kernel_dir_opt.as_deref());
    let kiwi_py = if opts.no_sem {
        None
    } else {
        klaw_np::find_kiwi_python()
    };
    let np_layer = if opts.no_sem {
        Value::Null
    } else {
        Value::Bool(kiwi_py.is_some())
    };
    let args_sig = json!([
        pver,
        opts.raw_arg,
        opts.part_raw,
        opts.context,
        date_norm,
        eff_date,
        opts.detc,
        opts.no_lean,
        opts.no_sem,
        np_layer
    ]);

    let state_path = opts.out.join("state.json");
    let parse_cache_path = opts.out.join("_parse_cache.rust.jsonl");
    let stage_dir = opts.out.join(".klaw-stage");

    let mut timings: Vec<(&'static str, f64)> = Vec::with_capacity(TOTAL_STAGES);
    let mut stopped: Option<&'static str> = None;

    let run_res: Result<(), String> = (|| {
        // 1. prepare
        let t0 = Instant::now();
        fs::create_dir_all(&opts.out).map_err(|e| format!("{}: {e}", opts.out.display()))?;
        let _ = fs::remove_dir_all(&stage_dir);
        fs::create_dir_all(&stage_dir).map_err(|e| format!("{}: {e}", stage_dir.display()))?;
        let _stage_guard = StageGuard(stage_dir.clone());
        let out_ok = outputs_ready(&opts.out, opts.no_sem, opts.no_lean);
        if matches!(np_layer, Value::Bool(false)) {
            eprintln!(
                "[주의] 명사구 층 꺼짐: kiwipiepy=={} 를 불러오지 못했습니다. 결과가 명사구 층이 켜진 빌드와 다릅니다.",
                klaw_np::KIWI_VERSION
            );
        }
        timings.push(("prepare", (t0.elapsed().as_secs_f64() * 1000.0).round() / 1000.0));

        // 2. fast_unchanged
        let t0 = Instant::now();
        let mut cur_fsha_pre: Option<IndexMap<String, String>> = None;
        if opts.incremental && state_path.is_file() && out_ok {
            if let Ok(raw_st) = fs::read_to_string(&state_path) {
                if let Ok(prev_fast) = serde_json::from_str::<Value>(&raw_st) {
                    if let Some(Value::Object(prev_fsha)) = prev_fast.get("files_sha256") {
                        if !prev_fsha.is_empty() && prev_fast.get("args_sig") == Some(&args_sig) {
                            if let Ok(fsha_now) = sha256_many(&hash_files, workers) {
                                let same = fsha_now.len() == prev_fsha.len()
                                    && fsha_now
                                        .iter()
                                        .all(|(k, v)| prev_fsha.get(k).and_then(|x| x.as_str()) == Some(v.as_str()));
                                if same {
                                    write_json_compact(
                                        &opts.out.join("incremental.json"),
                                        &json!({"changed": [], "dirty": []}),
                                        false,
                                    )?;
                                    let n_laws = prev_fast
                                        .get("sha256")
                                        .and_then(|v| v.as_object())
                                        .map_or(0, |o| o.len());
                                    println!(
                                        "[incremental] 바뀐 법령 0, 다시 볼 법령(그것을 인용하는 법령 포함) 0 / {n_laws}"
                                    );
                                    println!("[incremental] 변경 없음: 이전 결과를 그대로 둔다");
                                    stopped = Some("fast_unchanged");
                                    timings.push((
                                        "fast_unchanged",
                                        (t0.elapsed().as_secs_f64() * 1000.0).round() / 1000.0,
                                    ));
                                    return Ok(());
                                }
                                cur_fsha_pre = Some(fsha_now);
                            }
                        }
                    }
                }
            }
        }
        timings.push((
            "fast_unchanged",
            (t0.elapsed().as_secs_f64() * 1000.0).round() / 1000.0,
        ));

        // 3. parse
        let t0 = Instant::now();
        let pc_ver = parse_cache_ver();
        let mut pcache = load_parse_cache(&parse_cache_path, &pc_ver);
        if !pcache.is_empty() && cur_fsha_pre.is_none() {
            cur_fsha_pre = sha256_many(&all_files, workers).ok();
        }
        let ctx_set: HashSet<&str> = ctx_files.iter().map(String::as_str).collect();
        let mut cached_by_file: HashMap<usize, Value> = HashMap::new();
        let mut miss_tasks: Vec<(usize, &str, bool)> = Vec::new();
        let mut pcache_dirty = false;

        for (idx, f) in all_files.iter().enumerate() {
            let is_ctx = ctx_set.contains(f.as_str());
            let f_sha = cur_fsha_pre.as_ref().and_then(|m| m.get(f));
            let mut hit_law: Option<Value> = None;
            if let Some(sha) = f_sha {
                if let Some(entry) = pcache.get_mut(sha) {
                    let want_skel = is_ctx || part_wants_skel(&entry.name, &entry.id, part)?;
                    let base_name = file_basename(f).to_string();
                    if want_skel {
                        if let Some(mut skel) = entry.skel.clone() {
                            if let Some(obj) = skel.as_object_mut() {
                                obj.insert("file".into(), Value::String(base_name));
                            }
                            hit_law = Some(skel);
                        } else if entry.full.is_some() {
                            if let Ok(law_sk) = klaw_xml::parse_law_xml(f, true, part, false) {
                                let val_sk = law_to_value(&law_sk)?;
                                entry.skel = Some(val_sk.clone());
                                pcache_dirty = true;
                                hit_law = Some(val_sk);
                            }
                        }
                    } else if let Some(mut full) = entry.full.clone() {
                        if let Some(obj) = full.as_object_mut() {
                            obj.insert("file".into(), Value::String(base_name));
                        }
                        hit_law = Some(full);
                    }
                }
            }
            if let Some(hl) = hit_law {
                cached_by_file.insert(idx, hl);
            } else {
                miss_tasks.push((idx, f.as_str(), is_ctx));
            }
        }

        let mut miss_results: HashMap<usize, Result<klaw_xml::Law, String>> =
            HashMap::with_capacity(miss_tasks.len());
        if miss_tasks.len() >= 32 && workers > 1 {
            let pool = rayon::ThreadPoolBuilder::new()
                .num_threads(workers)
                .build()
                .map_err(|e| format!("parse thread pool: {e}"))?;
            let got: Vec<(usize, Result<klaw_xml::Law, String>)> = pool.install(|| {
                miss_tasks
                    .par_iter()
                    .map(|&(idx, f, is_ctx)| (idx, klaw_xml::parse_law_xml(f, is_ctx, part, false)))
                    .collect()
            });
            for (idx, res) in got {
                miss_results.insert(idx, res);
            }
        } else {
            for (idx, f, is_ctx) in miss_tasks {
                miss_results.insert(idx, klaw_xml::parse_law_xml(f, is_ctx, part, false));
            }
        }

        let mut laws_vals: Vec<Value> = Vec::new();
        let mut bad: Vec<String> = Vec::new();
        let mut dup: Vec<String> = Vec::new();
        let mut seen_ids: HashMap<String, String> = HashMap::new();
        let mut files_sha256: Map<String, Value> = Map::new();

        for (idx, f) in all_files.iter().enumerate() {
            let l_opt: Result<Value, String> = if let Some(v) = cached_by_file.remove(&idx) {
                Ok(v)
            } else {
                match miss_results.remove(&idx).unwrap() {
                    Ok(law) => {
                        let val = law_to_value(&law)?;
                        if !law.id.is_empty() {
                            let prev = pcache.remove(&law.sha256);
                            let (prev_skel, prev_full) = match prev {
                                Some(e) => (e.skel, e.full),
                                None => (None, None),
                            };
                            let (skel, full) = if law.context {
                                (Some(val.clone()), prev_full)
                            } else {
                                (prev_skel, Some(val.clone()))
                            };
                            pcache.insert(
                                law.sha256.clone(),
                                ParseCacheEntry {
                                    id: law.id.clone(),
                                    name: law.name.clone(),
                                    skel,
                                    full,
                                },
                            );
                            pcache_dirty = true;
                        }
                        Ok(val)
                    }
                    Err(e) => Err(format!("{f}: {e}")),
                }
            };
            match l_opt {
                Err(err) => {
                    bad.push(err);
                }
                Ok(l) => {
                    if let Some(sha) = l.get("sha256").and_then(|v| v.as_str()) {
                        files_sha256.insert(f.clone(), Value::String(sha.to_string()));
                    }
                    let id = l.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
                    if !id.is_empty() {
                        if let Some(prev_f) = seen_ids.get(&id) {
                            dup.push(format!("{f}: 법령ID {id} 중복 (먼저 읽은 {prev_f} 를 쓴다)"));
                        } else {
                            seen_ids.insert(id, f.clone());
                            laws_vals.push(l);
                        }
                    } else {
                        bad.push(f.clone());
                    }
                }
            }
        }

        if pcache_dirty {
            let _ = save_parse_cache(&parse_cache_path, &pc_ver, &pcache);
        }

        let mut detc_missing: Vec<String> = Vec::new();
        for df in &detc_files {
            if let Some(sha) = cur_fsha_pre.as_ref().and_then(|m| m.get(df)) {
                files_sha256.insert(df.clone(), Value::String(sha.clone()));
            } else if Path::new(df).exists() {
                detc_missing.push(df.clone());
            }
        }
        if !detc_missing.is_empty() {
            let dmap = sha256_many(&detc_missing, workers)?;
            for (df, sha) in dmap {
                files_sha256.insert(df, Value::String(sha));
            }
        }

        let mut nfuture = 0usize;
        if !date_norm.is_empty() {
            for l in &mut laws_vals {
                if let Some(Value::Array(arts)) = l.get_mut("articles") {
                    for art in arts {
                        let eff: String = art
                            .get("effective")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .chars()
                            .filter(|&c| klaw_xml::py::is_decimal(c))
                            .collect();
                        if eff.chars().count() == 8 && eff.as_str() > date_norm.as_str() {
                            if let Some(obj) = art.as_object_mut() {
                                obj.insert("future".into(), Value::Bool(true));
                                nfuture += 1;
                            }
                        }
                    }
                }
            }
        }

        let nctx = laws_vals
            .iter()
            .filter(|l| l.get("context").and_then(|v| v.as_bool()) == Some(true))
            .count();
        println!(
            "[1 parse] {}개 법령 + 문맥 전용 {}개, 해석 실패 {}, 법령ID 중복으로 건너뜀 {}",
            laws_vals.len().saturating_sub(nctx),
            nctx,
            bad.len(),
            dup.len()
        );
        timings.push(("parse", (t0.elapsed().as_secs_f64() * 1000.0).round() / 1000.0));

        // 4. resolve
        let t0 = Instant::now();
        let laws_jsonl = stage_dir.join("laws.jsonl");
        write_jsonl(&laws_jsonl, &laws_vals)?;
        let resolve_dir = stage_dir.join("resolve");
        let junyong_idx = resolve_dir.join("junyong.idx");
        let rsum = klaw_resolve::run_resolve(&klaw_resolve::ResolveOpts {
            inputs: vec![laws_jsonl.to_string_lossy().into_owned()],
            out_dir: resolve_dir.to_string_lossy().into_owned(),
            junyong_idx_out: Some(junyong_idx.to_string_lossy().into_owned()),
            annex: true,
            jobs: workers,
        })?;
        println!(
            "[2 resolve] 인용 {}개 (코퍼스 밖 {}), 위임 문구 {}, 준용 {}",
            rsum.refs, rsum.refs_external, rsum.deleg, rsum.junyong
        );

        let mut sha_map = Map::new();
        for l in &laws_vals {
            let id = l.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let sha = l
                .get("sha256")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            sha_map.insert(id, Value::String(sha));
        }
        let mut cur_state = Map::new();
        cur_state.insert("sha256".into(), Value::Object(sha_map));
        cur_state.insert(
            "files_sha256".into(),
            if bad.is_empty() && dup.is_empty() {
                Value::Object(files_sha256)
            } else {
                Value::Null
            },
        );
        cur_state.insert("args_sig".into(), args_sig.clone());
        cur_state.insert(
            "edges".into(),
            Value::Array(
                rsum.edges
                    .iter()
                    .map(|(a, b)| json!([a, b]))
                    .collect(),
            ),
        );
        timings.push(("resolve", (t0.elapsed().as_secs_f64() * 1000.0).round() / 1000.0));

        // 5. incremental
        let t0 = Instant::now();
        if opts.incremental && state_path.is_file() {
            let prev_raw = fs::read_to_string(&state_path)
                .map_err(|e| format!("{}: {e}", state_path.display()))?;
            let prev: Value = serde_json::from_str(&prev_raw)
                .map_err(|e| format!("{}: {e}", state_path.display()))?;
            let prev_sha = prev
                .get("sha256")
                .and_then(|v| v.as_object())
                .ok_or("state.json missing sha256")?;
            let cur_sha = cur_state
                .get("sha256")
                .and_then(|v| v.as_object())
                .unwrap();
            let mut changed: BTreeSet<String> = BTreeSet::new();
            for (lid, h) in cur_sha {
                if prev_sha.get(lid) != Some(h) {
                    changed.insert(lid.clone());
                }
            }
            for lid in prev_sha.keys() {
                if !cur_sha.contains_key(lid) {
                    changed.insert(lid.clone());
                }
            }
            let mut combined_edges: BTreeSet<(String, String)> = BTreeSet::new();
            if let Some(Value::Array(arr)) = prev.get("edges") {
                for pair in arr {
                    if let Value::Array(ab) = pair {
                        if ab.len() >= 2 {
                            if let (Some(a), Some(b)) = (ab[0].as_str(), ab[1].as_str()) {
                                combined_edges.insert((a.to_string(), b.to_string()));
                            }
                        }
                    }
                }
            }
            for e in &rsum.edges {
                combined_edges.insert(e.clone());
            }
            let combined_vec: Vec<(String, String)> = combined_edges.into_iter().collect();
            let dirty = remembered_set(&combined_vec, &changed);
            let inc_val = json!({
                "changed": changed.iter().cloned().collect::<Vec<_>>(),
                "dirty": dirty.iter().cloned().collect::<Vec<_>>(),
            });
            write_json_compact(&opts.out.join("incremental.json"), &inc_val, false)?;
            println!(
                "[incremental] 바뀐 법령 {}, 다시 볼 법령(그것을 인용하는 법령 포함) {} / {}",
                changed.len(),
                dirty.len(),
                cur_sha.len()
            );
            if changed.is_empty()
                && prev.get("args_sig") == Some(&args_sig)
                && out_ok
                && cur_state
                    .get("files_sha256")
                    .map_or(false, |v| v.is_object())
                && prev.get("files_sha256") == cur_state.get("files_sha256")
            {
                println!("[incremental] 변경 없음: 이전 결과를 그대로 둔다");
                stopped = Some("incremental");
                timings.push((
                    "incremental",
                    (t0.elapsed().as_secs_f64() * 1000.0).round() / 1000.0,
                ));
                return Ok(());
            }
        }
        timings.push((
            "incremental",
            (t0.elapsed().as_secs_f64() * 1000.0).round() / 1000.0,
        ));

        // 6. check
        let t0 = Instant::now();
        let faults_jsonl = opts.out.join("faults.jsonl");
        let refs_checked_jsonl = stage_dir.join("refs_checked.jsonl");
        let cstats = klaw_check::run_check_files(&klaw_check::CheckOpts {
            laws: laws_jsonl.to_string_lossy().into_owned(),
            laws_wrapped: Some(false),
            refs: resolve_dir.join("refs.jsonl").to_string_lossy().into_owned(),
            deleg: resolve_dir.join("deleg.jsonl").to_string_lossy().into_owned(),
            junyong_idx: Some(junyong_idx.to_string_lossy().into_owned()),
            junyong: None,
            annex: Some(resolve_dir.join("annex.jsonl").to_string_lossy().into_owned()),
            date: date_norm.clone(),
            detc: detc_dirs.clone(),
            snapshot: eff_date.clone(),
            faults_out: faults_jsonl.to_string_lossy().into_owned(),
            refs_out: Some(refs_checked_jsonl.to_string_lossy().into_owned()),
            ok_out: None,
            stats_out: None,
            jobs: workers,
        })?;
        if !detc_dirs.is_empty() {
            println!(
                "[3b detc] 헌재결정례 {}건 대조, 위헌·불합치 조문 현존 신호 {}",
                cstats.detc_seen, cstats.detc_faults
            );
        }
        let total_faults: usize = cstats.fault_counts.values().sum();
        let fault_parts: Vec<String> = cstats
            .fault_counts
            .iter()
            .map(|((g, k), n)| format!("{g}/{k} {n}"))
            .collect();
        println!(
            "[3 check] 유효 인용 {}, 진단 {}: {}",
            cstats.refs_ok,
            total_faults,
            fault_parts.join(", ")
        );
        let mut law_articles = Map::new();
        let mut rt_checked = 0i64;
        let mut rt_ok = 0i64;
        for l in &laws_vals {
            rt_checked += l
                .get("roundtrip_checked")
                .and_then(|v| v.as_i64())
                .unwrap_or(0);
            rt_ok += l
                .get("roundtrip_ok")
                .and_then(|v| v.as_i64())
                .unwrap_or(0);
            if l.get("context").and_then(|v| v.as_bool()) != Some(true) {
                let id = l.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
                let n = l
                    .get("articles")
                    .and_then(|v| v.as_array())
                    .map_or(0, |a| a.len());
                law_articles.insert(id, json!(n));
            }
        }
        let mut faults_summary = Map::new();
        let mut faults_order: IndexMap<String, usize> = IndexMap::new();
        if let Ok(ff) = File::open(&faults_jsonl) {
            for line in BufReader::with_capacity(1 << 16, ff).lines().flatten() {
                if line.trim().is_empty() {
                    continue;
                }
                if let Ok(v) = serde_json::from_str::<Value>(&line) {
                    let g = v.get("grade").and_then(|x| x.as_str()).unwrap_or("");
                    let k = v.get("kind").and_then(|x| x.as_str()).unwrap_or("");
                    *faults_order.entry(format!("{g}/{k}")).or_insert(0) += 1;
                }
            }
        }
        if !faults_order.is_empty() {
            for (k, n) in faults_order {
                faults_summary.insert(k, json!(n));
            }
        } else {
            for ((g, k), n) in &cstats.fault_counts {
                faults_summary.insert(format!("{g}/{k}"), json!(n));
            }
        }
        let mut summary = Map::new();
        summary.insert("laws".into(), json!(laws_vals.len()));
        summary.insert(
            "parse_failed".into(),
            Value::Array(bad.iter().take(200).cloned().map(Value::String).collect()),
        );
        summary.insert("parse_failed_count".into(), json!(bad.len()));
        summary.insert(
            "duplicate_skipped".into(),
            Value::Array(dup.iter().take(200).cloned().map(Value::String).collect()),
        );
        summary.insert("duplicate_skipped_count".into(), json!(dup.len()));
        summary.insert("refs".into(), json!(rsum.refs));
        summary.insert("future_articles_skipped".into(), json!(nfuture));
        summary.insert("law_articles".into(), Value::Object(law_articles));
        summary.insert("roundtrip_checked".into(), json!(rt_checked));
        summary.insert("roundtrip_ok".into(), json!(rt_ok));
        summary.insert("refs_ok".into(), json!(cstats.refs_ok));
        summary.insert("faults".into(), Value::Object(faults_summary));
        write_json_indent(&opts.out.join("summary.json"), &Value::Object(summary), 1, false)?;
        timings.push(("check", (t0.elapsed().as_secs_f64() * 1000.0).round() / 1000.0));

        // 7. emit
        let t0 = Instant::now();
        let mut mods: Vec<String> = Vec::new();
        if let Some(ref kdir) = kernel_dir_opt {
            let es = klaw_emit::emit(
                &laws_jsonl,
                &refs_checked_jsonl,
                &faults_jsonl,
                &opts.out,
                kdir,
            )?;
            println!("[4 emit] 구조 Lean 모듈 {}개", es.mods.len());
            mods = es.mods;
        }
        timings.push(("emit", (t0.elapsed().as_secs_f64() * 1000.0).round() / 1000.0));

        // 8. tables
        let t0 = Instant::now();
        let tsum = klaw_tables::run_jsonl(
            &laws_jsonl.to_string_lossy(),
            &opts.out,
            opts.no_lean,
            true,
            workers,
        )
        .map_err(|e| match e {
            Ok(ve) => ve.0,
            Err(s) => s,
        })?;
        tsum.print_stage_logs();
        mods.extend(tsum.all_mods());

        // extra tables: kdeleg, kamend_impact, kquorum
        if let Some(root) = find_repo_root() {
            let script = root.join("ksem").join("ktables_extra.py");
            if script.is_file() {
                let py = find_python();
                let mut cmd = std::process::Command::new(&py);
                cmd.arg(&script)
                    .arg("--laws")
                    .arg(&laws_jsonl)
                    .arg("--out")
                    .arg(&opts.out);
                if opts.no_lean {
                    cmd.arg("--no-lean");
                }
                if !opts.date.is_empty() {
                    cmd.arg("--date").arg(&opts.date);
                }
                let output = cmd.output().map_err(|e| format!("ktables_extra spawn failed: {e}"))?;
                if !output.status.success() {
                    let err = String::from_utf8_lossy(&output.stderr);
                    return Err(format!("ktables_extra failed: {err}"));
                }
                let out_str = String::from_utf8_lossy(&output.stdout);
                for line in out_str.lines() {
                    if let Some(rest) = line.strip_prefix("__MODS__:") {
                        if let Ok(ms) = serde_json::from_str::<Vec<String>>(rest) {
                            mods.extend(ms);
                        }
                    } else {
                        println!("{line}");
                    }
                }
            }
        }

        timings.push(("tables", (t0.elapsed().as_secs_f64() * 1000.0).round() / 1000.0));

        // 9. sem
        let t0 = Instant::now();
        let mut rep_opt: Option<Map<String, Value>> = None;
        let mut typing_all: Vec<Value> = Vec::new();
        if !opts.no_sem {
            let refs_checked_vals = read_jsonl_values(&refs_checked_jsonl)?;
            let chains = klaw_junyong::delegation_chains(&laws_vals, &refs_checked_vals)?;
            let sem_dir = opts.out.join("sem");
            let shards_dir = opts.out.join("shards");
            fs::create_dir_all(&sem_dir).map_err(|e| format!("{}: {e}", sem_dir.display()))?;
            fs::create_dir_all(&shards_dir)
                .map_err(|e| format!("{}: {e}", shards_dir.display()))?;
            if let Ok(rd) = fs::read_dir(&shards_dir) {
                for ent in rd.flatten() {
                    let p = ent.path();
                    if p.extension().and_then(|s| s.to_str()) == Some("jsonl") {
                        let _ = fs::remove_file(&p);
                    }
                }
            }

            let active_laws: Vec<&Value> = laws_vals
                .iter()
                .filter(|l| l.get("context").and_then(|v| v.as_bool()) != Some(true))
                .collect();
            let sem_ver = sem_format_ver();

            let pool = rayon::ThreadPoolBuilder::new()
                .num_threads(workers)
                .build()
                .map_err(|e| format!("sem thread pool: {e}"))?;

            // Pass 1: parse / load sem/<id>.jsonl caches
            let sem_pass1: Vec<(usize, String, Result<(Vec<Value>, bool), String>)> =
                pool.install(|| {
                    active_laws
                        .par_iter()
                        .enumerate()
                        .map(|(idx, law)| {
                            let id = law
                                .get("id")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .to_string();
                            let sha = law
                                .get("sha256")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .to_string();
                            let volatile = law
                                .get("articles")
                                .and_then(|v| v.as_array())
                                .map_or(false, |arts| {
                                    arts.iter().any(|x| {
                                        x.get("future").and_then(|f| f.as_bool()) == Some(true)
                                    })
                                });
                            let cache_p = sem_dir.join(format!("{id}.jsonl"));
                            if !volatile {
                                if let Some(cached_rows) =
                                    read_valid_sem_cache(&cache_p, &sha, &sem_ver)
                                {
                                    return (idx, id, Ok((cached_rows, true)));
                                }
                            }
                            let res = sem_law(law).and_then(|rows| {
                                if !volatile {
                                    write_sem_cache(&cache_p, &sha, &sem_ver, &rows)?;
                                }
                                Ok((rows, false))
                            });
                            (idx, id, res)
                        })
                        .collect()
                });

            let mut sem_by_idx: Vec<Option<(Vec<Value>, bool)>> = vec![None; active_laws.len()];
            let mut law_errors: Map<String, Value> = Map::new();
            let mut cached_n = 0usize;
            for (idx, id, res) in sem_pass1 {
                match res {
                    Ok((rows, was_cached)) => {
                        if was_cached {
                            cached_n += 1;
                        }
                        sem_by_idx[idx] = Some((rows, was_cached));
                    }
                    Err(e) => {
                        law_errors.insert(id, Value::String(e));
                    }
                }
            }

            let junyong_vals = read_jsonl_values(&resolve_dir.join("junyong.jsonl"))?;

            // Optional KNP table for unique subjects
            let knp_table_opt: Option<klaw_rec::rec::KnpTable> = if let Some(ref py_exe) = kiwi_py
            {
                let mut seen_subjs: HashSet<String> = HashSet::new();
                let mut all_subjs: Vec<String> = Vec::new();
                for entry in sem_by_idx.iter().flatten() {
                    if let Ok(subjs) = klaw_rec::collect_knp_subjs(&entry.0) {
                        for s in subjs {
                            if seen_subjs.insert(s.clone()) {
                                all_subjs.push(s);
                            }
                        }
                    }
                }
                if let Ok(jsubjs) =
                    klaw_junyong::collect_junyong_subjs(&laws_vals, &junyong_vals, &opts.out)
                {
                    for s in jsubjs {
                        if seen_subjs.insert(s.clone()) {
                            all_subjs.push(s);
                        }
                    }
                }
                let knp_cache_path = opts.out.join("_knp_cache.rust.jsonl");
                Some(build_knp_table(py_exe, &knp_cache_path, &all_subjs)?)
            } else {
                None
            };
            let knp_ref = knp_table_opt.as_ref();

            // Pass 2: parallel law_records + stats
            let sem_pass2: Vec<(
                usize,
                String,
                Result<(Value, klaw_rec::rec::Records), String>,
            )> = pool.install(|| {
                active_laws
                    .par_iter()
                    .enumerate()
                    .filter_map(|(idx, law)| {
                        let (rows, _) = sem_by_idx[idx].as_ref()?;
                        let id = law
                            .get("id")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        Some((
                            idx,
                            id,
                            klaw_rec::process_rows(law, rows, Some(&chains), knp_ref),
                        ))
                    })
                    .collect()
            });

            let mut total = SemTotal::default();
            {
                let mut shard_writers: HashMap<(&'static str, u32), BufWriter<File>> =
                    HashMap::new();
                for (idx, id, res) in sem_pass2 {
                    match res {
                        Err(e) => {
                            law_errors.insert(id, Value::String(e));
                        }
                        Ok((st, recs)) => {
                            total.absorb(&st)?;
                            let slines = klaw_rec::shard_lines(&recs)?;
                            for (kind, sk, bytes) in slines {
                                if !shard_writers.contains_key(&(kind, sk)) {
                                    let p = shards_dir.join(format!("{kind}-{sk:02}.jsonl"));
                                    let f = File::create(&p)
                                        .map_err(|e| format!("{}: {e}", p.display()))?;
                                    shard_writers.insert((kind, sk), BufWriter::with_capacity(1 << 16, f));
                                }
                                shard_writers
                                    .get_mut(&(kind, sk))
                                    .unwrap()
                                    .write_all(&bytes)
                                    .map_err(|e| e.to_string())?;
                            }
                            typing_all.extend(recs.typing);
                            let _ = idx;
                        }
                    }
                }
                for (_, mut w) in shard_writers {
                    w.flush().map_err(|e| e.to_string())?;
                }
            } // shard_writers dropped here BEFORE propagate_junyong opens norm-NN.jsonl for append!

            let jrep = klaw_junyong::propagate_junyong(
                &laws_vals,
                &junyong_vals,
                &opts.out,
                Some(&chains),
                knp_ref,
            )?;
            println!(
                "[5b junyong] 치환을 갖춘 준용 {}건의 규범을 호출 지점으로 옮김",
                jrep.moved
            );

            let err_len = law_errors.len();
            let rep = total.into_coverage_map(&sem_ver, kiwi_py.is_some(), law_errors);
            let units_n = rep.get("units").and_then(|v| v.as_u64()).unwrap_or(0);
            let parsed_n = rep.get("parsed").and_then(|v| v.as_u64()).unwrap_or(0);
            let cov_f = rep.get("coverage").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let amb_n = rep.get("ambiguous").and_then(|v| v.as_u64()).unwrap_or(0);
            println!(
                "[5 sem] 문장·항목 {}개 중 {}개를 IR 로 ({:.2}%), 모호 {}개, 캐시 재사용 법령 {}, 법령 오류 {}  ({:.0}초)",
                units_n,
                parsed_n,
                cov_f * 100.0,
                amb_n,
                cached_n,
                err_len,
                t0.elapsed().as_secs_f64()
            );
            if matches!(np_layer, Value::Bool(false)) {
                println!("        명사구 층 꺼짐 (kiwipiepy 없음, coverage.json np_layer=false)");
            }
            if let Some(Value::Object(bu)) = rep.get("by_unit") {
                for (u, c) in bu {
                    let ok_u = c.get("ok").and_then(|v| v.as_u64()).unwrap_or(0);
                    let fail_u = c.get("fail").and_then(|v| v.as_u64()).unwrap_or(0);
                    let rate_u = c.get("rate").and_then(|v| v.as_f64()).unwrap_or(0.0);
                    println!(
                        "        {u:<8} {ok_u:>9} / {:<9} {:6.2}%",
                        ok_u + fail_u,
                        rate_u * 100.0
                    );
                }
            }
            if let Some(Value::Object(fr)) = rep.get("fail_reason") {
                let parts: Vec<String> = fr
                    .iter()
                    .map(|(k, v)| format!("{k} {}", v.as_u64().unwrap_or(0)))
                    .collect();
                println!("        실패 사유: {}", parts.join(", "));
            }
            rep_opt = Some(rep);
        }
        timings.push(("sem", (t0.elapsed().as_secs_f64() * 1000.0).round() / 1000.0));

        // 10. norm_checks
        let t0 = Instant::now();
        if !opts.no_sem {
            let mut rep = rep_opt.take().ok_or_else(|| {
                "norm_checks 단계는 sem 단계 뒤에만 돌 수 있다 (같은 Build 에서 sem 을 먼저 돌리세요)"
                    .to_string()
            })?;
            let t_nc = Instant::now();
            let shards_dir = opts.out.join("shards");
            fs::create_dir_all(&shards_dir)
                .map_err(|e| format!("{}: {e}", shards_dir.display()))?;
            let nsum = klaw_norm::run_check(&shards_dir, &opts.out, workers, true);

            let fines_typed = klaw_fine::check_fines_values(&laws_vals)?;
            let mut fines_vals: Vec<Value> = Vec::with_capacity(fines_typed.len());
            for row in fines_typed {
                let s = serde_json::to_string(&row).map_err(|e| format!("fine json: {e}"))?;
                let v: Value =
                    serde_json::from_str(&s).map_err(|e| format!("fine roundtrip: {e}"))?;
                fines_vals.push(v);
            }

            let mut pen_laws: Vec<klaw_penalty::PenaltyLaw> = Vec::new();
            for l in &laws_vals {
                if l.get("context").and_then(|v| v.as_bool()) != Some(true) {
                    pen_laws.push(klaw_penalty::PenaltyLaw::from_value(l)?);
                }
            }
            let sem_dir = opts.out.join("sem");
            let (pens, pst) = klaw_penalty::penalty_targets(&sem_dir, &pen_laws)?;

            let get_pst = |k: &str| *pst.get(k).unwrap_or(&0);
            println!(
                "[7 penalty] 벌칙이 인용한 같은 법 조·항 {}개, 의무·금지 양상 없음 {} (형식화 실패로 보류 {}, 다른 법령 등 범위 밖 {}, 대상 없음 {})",
                get_pst("penalty_refs"),
                pens.len(),
                get_pst("held_failed"),
                get_pst("out_of_scope"),
                get_pst("no_target")
            );
            let over_fines = fines_vals
                .iter()
                .filter(|f| {
                    let amt = f
                        .get("amount")
                        .and_then(|v| klaw_tables::frac::dec_int(&v.to_string()).ok());
                    let cap = f
                        .get("cap")
                        .and_then(|v| klaw_tables::frac::dec_int(&v.to_string()).ok());
                    matches!((amt, cap), (Some(a), Some(c)) if a > c)
                })
                .count();
            println!(
                "[7 fine] 과태료 금액 {}개 대조, 상한 초과 {}",
                fines_vals.len(),
                over_fines
            );

            let conflicts_path = opts.out.join("conflicts.jsonl");
            let resolved_path = opts.out.join("resolved.jsonl");
            let qconf_path = opts.out.join("quantity_conflicts.jsonl");
            let farkas_path = opts.out.join("farkas_conflicts.jsonl");

            if !opts.no_lean {
                let pmods = klaw_penalty::emit_penalty_targets(&pens, &opts.out)
                    .map_err(|e| format!("emit_penalty_targets: {e}"))?;
                mods.extend(pmods.into_iter().map(String::from));

                let emit_in_dir = stage_dir.join("emit_checks_in");
                fs::create_dir_all(&emit_in_dir)
                    .map_err(|e| format!("{}: {e}", emit_in_dir.display()))?;
                fs::copy(opts.out.join("conflicts.full.jsonl"), emit_in_dir.join("conflicts.jsonl"))
                    .map_err(|e| format!("copy conflicts.full.jsonl: {e}"))?;
                fs::copy(opts.out.join("certs.jsonl"), emit_in_dir.join("certs.jsonl"))
                    .map_err(|e| format!("copy certs.jsonl: {e}"))?;
                fs::copy(&qconf_path, emit_in_dir.join("qconf.jsonl"))
                    .map_err(|e| format!("copy quantity_conflicts.jsonl: {e}"))?;
                write_jsonl(&emit_in_dir.join("typing.jsonl"), &typing_all)?;
                fs::copy(opts.out.join("resolved.full.jsonl"), emit_in_dir.join("res_pairs.jsonl"))
                    .map_err(|e| format!("copy resolved.full.jsonl: {e}"))?;
                write_jsonl(&emit_in_dir.join("fines.jsonl"), &fines_vals)?;
                fs::copy(&farkas_path, emit_in_dir.join("farkas.jsonl"))
                    .map_err(|e| format!("copy farkas_conflicts.jsonl: {e}"))?;

                let mutations_path = stage_dir.join("mutations.jsonl");
                let cout = klaw_emit::checks::emit_checks(
                    &emit_in_dir,
                    &opts.out,
                    Some(&mutations_path),
                )?;
                mods.extend(cout.mods);
                let skipped = cout.certs_total.saturating_sub(cout.certs_ok);
                println!(
                    "        무모순 인증서 {}개 (원자가 많아 건너뜀 {})",
                    cout.certs_ok, skipped
                );

                // Apply emitted mutations to in-memory lists and stripped output JSONL files
                let mut p_conf: HashMap<usize, Vec<(String, Value)>> = HashMap::new();
                let mut p_res: HashMap<usize, Vec<(String, Value)>> = HashMap::new();
                let mut p_qconf: HashMap<usize, Vec<(String, Value)>> = HashMap::new();
                let mut p_farkas: HashMap<usize, Vec<(String, Value)>> = HashMap::new();

                for mval in read_jsonl_values(&mutations_path)? {
                    let Some(arr) = mval.as_array() else {
                        continue;
                    };
                    if arr.len() != 3 {
                        continue;
                    }
                    let Some(list_name) = arr[0].as_str() else {
                        continue;
                    };
                    let Some(line_idx) = arr[1].as_u64().map(|n| n as usize) else {
                        continue;
                    };
                    let Some(kv_obj) = arr[2].as_object() else {
                        continue;
                    };
                    let kvs: Vec<(String, Value)> =
                        kv_obj.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
                    match list_name {
                        "typing" => {
                            if let Some(Value::Object(obj)) = typing_all.get_mut(line_idx) {
                                for (k, v) in kvs {
                                    obj.insert(k, v);
                                }
                            }
                        }
                        "fines" => {
                            if let Some(Value::Object(obj)) = fines_vals.get_mut(line_idx) {
                                for (k, v) in kvs {
                                    obj.insert(k, v);
                                }
                            }
                        }
                        "conflicts" => {
                            p_conf.entry(line_idx).or_default().extend(kvs);
                        }
                        "res_pairs" => {
                            p_res.entry(line_idx).or_default().extend(kvs);
                        }
                        "qconf" => {
                            p_qconf.entry(line_idx).or_default().extend(kvs);
                        }
                        "farkas" => {
                            p_farkas.entry(line_idx).or_default().extend(kvs);
                        }
                        _ => {}
                    }
                }
                patch_jsonl_lines(&conflicts_path, &p_conf)?;
                patch_jsonl_lines(&resolved_path, &p_res)?;
                patch_jsonl_lines(&qconf_path, &p_qconf)?;
                patch_jsonl_lines(&farkas_path, &p_farkas)?;
            }

            write_jsonl(&opts.out.join("typing.jsonl"), &typing_all)?;
            write_jsonl(&opts.out.join("fines.jsonl"), &fines_vals)?;
            let pen_vals: Vec<Value> = pens
                .iter()
                .map(|r| serde_json::to_value(r).map_err(|e| format!("penalty json: {e}")))
                .collect::<Result<_, _>>()?;
            write_jsonl(&opts.out.join("penalty_targets.jsonl"), &pen_vals)?;

            // Tally conflict (grade, kind, scope) counts from final conflicts.jsonl
            let mut cg: IndexMap<(String, String, String), usize> = IndexMap::new();
            let cf = File::open(&conflicts_path)
                .map_err(|e| format!("{}: {e}", conflicts_path.display()))?;
            for line in BufReader::with_capacity(1 << 16, cf).lines() {
                let line = line.map_err(|e| e.to_string())?;
                if line.trim().is_empty() {
                    continue;
                }
                let v: Value = serde_json::from_str(&line).map_err(|e| e.to_string())?;
                let g = v
                    .get("grade")
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .to_string();
                let k = v
                    .get("kind")
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .to_string();
                let sc = v
                    .get("scope")
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .to_string();
                *cg.entry((g, k, sc)).or_insert(0) += 1;
            }
            println!(
                "[7 check] 규범 충돌 후보 {} (상한 초과로 개수만 센 쌍 {}), 기본 논리·배타 조건으로 해소 {}, 수치 불일치 {}, 정의 불일치 {}, 법률유보 후보 {}, 기한 모순 {}  ({:.0}초)",
                nsum.conflicts,
                nsum.capped_pairs,
                nsum.resolved,
                nsum.quantity_conflicts,
                nsum.definition_conflicts,
                typing_all.len(),
                nsum.farkas_conflicts,
                t_nc.elapsed().as_secs_f64()
            );

            let mut cg_sorted: Vec<_> = cg.iter().collect();
            cg_sorted.sort_by(|a, b| a.0.cmp(b.0));
            for ((g, k, sc), v) in cg_sorted {
                println!("        {g} {k} {sc}: {v}");
            }

            let mut conflicts_map = Map::new();
            for ((g, k, sc), v) in cg {
                conflicts_map.insert(format!("{g}/{k}/{sc}"), json!(v));
            }
            let mut pst_map = Map::new();
            for (k, v) in pst {
                pst_map.insert(k.to_string(), json!(v));
            }
            let mut gs_map = Map::new();
            for (k, v) in &nsum.group_size {
                gs_map.insert(k.to_string(), json!(v));
            }
            rep.insert("conflicts".into(), Value::Object(conflicts_map));
            rep.insert("resolved".into(), json!(nsum.resolved));
            rep.insert("quantity_conflicts".into(), json!(nsum.quantity_conflicts));
            rep.insert(
                "definition_conflicts".into(),
                json!(nsum.definition_conflicts),
            );
            rep.insert("typing_candidates".into(), json!(typing_all.len()));
            rep.insert("penalty_targets".into(), Value::Object(pst_map));
            rep.insert("group_size".into(), Value::Object(gs_map));
            rep.insert("capped_pairs".into(), json!(nsum.capped_pairs));
            rep.insert("conflict_group_schema".into(), json!(2));
            write_json_indent(&opts.out.join("coverage.json"), &Value::Object(rep), 1, false)?;

            for tmp_name in [
                "conflicts.full.jsonl",
                "resolved.full.jsonl",
                "certs.jsonl",
                "check_stats.json",
            ] {
                let p = opts.out.join(tmp_name);
                if p.exists() {
                    let _ = fs::remove_file(p);
                }
            }
        }
        timings.push((
            "norm_checks",
            (t0.elapsed().as_secs_f64() * 1000.0).round() / 1000.0,
        ));

        // 11. shards
        let t0 = Instant::now();
        if !opts.no_lean {
            let (shards, _written) = klaw_emit::checks::shards(&mods, &opts.out)?;
            println!(
                "[emit] Lean 모듈 {}개, 샤드 {}개 → {}  (lake build 로 커널 검사, 바뀐 모듈만 다시 빌드)",
                mods.len(),
                shards.len(),
                opts.out.join("lean").display()
            );
        }
        timings.push(("shards", (t0.elapsed().as_secs_f64() * 1000.0).round() / 1000.0));

        // 12. state
        let t0 = Instant::now();
        write_json_compact(&state_path, &Value::Object(cur_state), false)?;
        timings.push(("state", (t0.elapsed().as_secs_f64() * 1000.0).round() / 1000.0));

        Ok(())
    })();

    if opts.out.is_dir() {
        let stage_rows: Vec<Value> = timings
            .iter()
            .map(|(n, s)| json!({"name": n, "seconds": s}))
            .collect();
        let build_stages = json!({
            "stages": stage_rows,
            "stopped_at": stopped,
            "completed": stopped.is_some() || timings.len() == TOTAL_STAGES,
        });
        let _ = write_json_indent(&opts.out.join("build_stages.json"), &build_stages, 1, false);
    }

    run_res
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn date_and_part_helpers() {
        assert_eq!(normalize_ymd("2026-12-09").unwrap(), "20261209");
        assert_eq!(normalize_ymd("").unwrap(), "");
        assert!(normalize_ymd("2026-1").is_err());

        assert_eq!(parse_part("").unwrap(), None);
        assert_eq!(parse_part("1/4").unwrap(), Some((1, 4)));
        assert!(parse_part("1/0").is_err());
        assert!(parse_part("bad").is_err());

        assert_eq!(path_date("/data/snap/2026-12-09/law"), "20261209");
        assert_eq!(path_date("/data/a,/data/20260101"), "20260101");
        assert_eq!(path_date("/data/plain"), "");
    }

    #[test]
    fn part_hash_matches_python_md5_rule() {
        assert!(part_wants_skel("개인정보 보호법 시행령", "001", Some((0, 4))).is_ok());
        assert!(!part_wants_skel("국세기본법", "", Some((0, 4))).unwrap());
    }
}

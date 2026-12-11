//! 위임 사슬(`delegation_chains`) 및 치환을 갖춘 준용 전파(`propagate_junyong`) 포팅 (#180).
//!
//! - `ksem/analysis.py`: `sccs`, `dominators`, `dominated_by`
//! - `ksem/ksemcheck.py`: `delegation_chains`, `propagate_junyong`
//!
//! 결정적 코드만 쓰며, 실행 중 LLM 을 호출하지 않는다.

use fancy_regex::RegexBuilder;
use indexmap::IndexMap;
use klaw_rec::pyre::PyRe;
use klaw_rec::rec::{collect_knp_subjs, law_ctx, law_records, KnpTable};
use klaw_rec::text::{level_of, py_str};
use klaw_rec::util::truthy;
use klaw_rec::{dumps_line, shard_of};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::Path;
use std::sync::OnceLock;

pub type R<T> = Result<T, String>;

fn hangul_end_rx() -> &'static PyRe {
    static RX: OnceLock<PyRe> = OnceLock::new();
    RX.get_or_init(|| PyRe::new(r"[가-힣]$"))
}

/// JSONL 한 줄에서 법령 꺼내기 (`{"file","law","err"}` 래퍼 지원).
pub fn unwrap_law_value(line: &str) -> R<Option<Value>> {
    let v: Value = serde_json::from_str(line).map_err(|e| format!("law json: {e}"))?;
    if v.get("file").is_some() && v.get("law").is_some() && v.get("articles").is_none() {
        match v.get("law") {
            Some(Value::Null) | None => Ok(None),
            Some(inner) => Ok(Some(inner.clone())),
        }
    } else {
        Ok(Some(v))
    }
}

pub fn read_laws_values(reader: impl BufRead) -> R<Vec<Value>> {
    let mut out = Vec::new();
    for (idx, line) in reader.lines().enumerate() {
        let line = line.map_err(|e| format!("read laws:{}: {e}", idx + 1))?;
        if line.trim().is_empty() {
            continue;
        }
        if let Some(law) = unwrap_law_value(&line)? {
            out.push(law);
        }
    }
    Ok(out)
}

pub fn read_json_array_or_jsonl(path: &Path) -> R<Vec<Value>> {
    let txt = std::fs::read_to_string(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    let trimmed = txt.trim_start();
    if trimmed.starts_with('[') {
        serde_json::from_str(trimmed).map_err(|e| format!("json array {}: {e}", path.display()))
    } else {
        let mut out = Vec::new();
        for (idx, line) in txt.lines().enumerate() {
            if line.trim().is_empty() {
                continue;
            }
            let v: Value = serde_json::from_str(line)
                .map_err(|e| format!("jsonl {}:{}: {e}", path.display(), idx + 1))?;
            out.push(v);
        }
        Ok(out)
    }
}

// ---------------------------------------------------------------- 그래프 (analysis.py 포팅)

type Adj<K> = BTreeMap<K, BTreeSet<K>>;

/// 반복형 Tarjan 강연결 요소 (`analysis.sccs` 포팅). 반환 목록은 역위상 순서.
pub fn sccs<K: Ord + Clone>(g: &Adj<K>) -> Vec<Vec<K>> {
    let mut nodes = Vec::new();
    let mut seen_nodes = BTreeSet::new();
    for k in g.keys() {
        if seen_nodes.insert(k.clone()) {
            nodes.push(k.clone());
        }
    }
    for vs in g.values() {
        for w in vs {
            if seen_nodes.insert(w.clone()) {
                nodes.push(w.clone());
            }
        }
    }

    let mut index: BTreeMap<K, usize> = BTreeMap::new();
    let mut low: BTreeMap<K, usize> = BTreeMap::new();
    let mut on: BTreeSet<K> = BTreeSet::new();
    let mut st: Vec<K> = Vec::new();
    let mut out: Vec<Vec<K>> = Vec::new();
    let mut n = 0usize;

    struct Frame<K> {
        v: K,
        neighbors: Vec<K>,
        pos: usize,
    }

    let neighbors_of = |g: &Adj<K>, v: &K| -> Vec<K> {
        g.get(v).map(|s| s.iter().cloned().collect()).unwrap_or_default()
    };

    for root in nodes {
        if index.contains_key(&root) {
            continue;
        }
        index.insert(root.clone(), n);
        low.insert(root.clone(), n);
        n += 1;
        st.push(root.clone());
        on.insert(root.clone());
        let mut work = vec![Frame {
            v: root.clone(),
            neighbors: neighbors_of(g, &root),
            pos: 0,
        }];

        while let Some(top) = work.last_mut() {
            if top.pos < top.neighbors.len() {
                let w = top.neighbors[top.pos].clone();
                top.pos += 1;
                if !index.contains_key(&w) {
                    index.insert(w.clone(), n);
                    low.insert(w.clone(), n);
                    n += 1;
                    st.push(w.clone());
                    on.insert(w.clone());
                    let nb = neighbors_of(g, &w);
                    work.push(Frame {
                        v: w,
                        neighbors: nb,
                        pos: 0,
                    });
                } else if on.contains(&w) {
                    let iw = index[&w];
                    let lv = low.get_mut(&top.v).unwrap();
                    if iw < *lv {
                        *lv = iw;
                    }
                }
            } else {
                let finished = work.pop().unwrap();
                let v = finished.v;
                let lv = low[&v];
                if let Some(parent) = work.last() {
                    let lp = low.get_mut(&parent.v).unwrap();
                    if lv < *lp {
                        *lp = lv;
                    }
                }
                if lv == index[&v] {
                    let mut comp = Vec::new();
                    while let Some(w) = st.pop() {
                        on.remove(&w);
                        let done = w == v;
                        comp.push(w);
                        if done {
                            break;
                        }
                    }
                    out.push(comp);
                }
            }
        }
    }
    out
}

/// 지배자 트리 (`analysis.dominators`, Cooper-Harvey-Kennedy 포팅).
/// `(rpo, idom)` 를 돌려주며 `idom` 은 `rpo` 순서를 유지한다.
pub fn dominators<K: Ord + Clone>(g: &Adj<K>, entry: &K) -> (Vec<K>, BTreeMap<K, K>) {
    struct Frame<K> {
        u: K,
        neighbors: Vec<K>,
        pos: usize,
    }
    let neighbors_of = |g: &Adj<K>, v: &K| -> Vec<K> {
        g.get(v).map(|s| s.iter().cloned().collect()).unwrap_or_default()
    };

    let mut order: Vec<K> = Vec::new();
    let mut seen: BTreeSet<K> = BTreeSet::new();
    seen.insert(entry.clone());
    let mut stack = vec![Frame {
        u: entry.clone(),
        neighbors: neighbors_of(g, entry),
        pos: 0,
    }];
    while let Some(top) = stack.last_mut() {
        if top.pos < top.neighbors.len() {
            let w = top.neighbors[top.pos].clone();
            top.pos += 1;
            if seen.insert(w.clone()) {
                let nb = neighbors_of(g, &w);
                stack.push(Frame {
                    u: w,
                    neighbors: nb,
                    pos: 0,
                });
            }
        } else {
            order.push(stack.pop().unwrap().u);
        }
    }
    order.reverse();
    let rpo = order;

    let mut num: BTreeMap<K, usize> = BTreeMap::new();
    for (i, v) in rpo.iter().enumerate() {
        num.insert(v.clone(), i);
    }
    let mut preds: BTreeMap<K, Vec<K>> = BTreeMap::new();
    for v in &rpo {
        if let Some(vs) = g.get(v) {
            for w in vs {
                if num.contains_key(w) {
                    preds.entry(w.clone()).or_default().push(v.clone());
                }
            }
        }
    }

    let mut idom: BTreeMap<K, K> = BTreeMap::new();
    idom.insert(entry.clone(), entry.clone());

    let meet = |mut a: K, mut b: K, idom: &BTreeMap<K, K>| -> K {
        while a != b {
            while num[&a] > num[&b] {
                a = idom[&a].clone();
            }
            while num[&b] > num[&a] {
                b = idom[&b].clone();
            }
        }
        a
    };

    let mut changed = true;
    while changed {
        changed = false;
        for v in rpo.iter().skip(1) {
            let ps: Vec<K> = preds
                .get(v)
                .map(|list| list.iter().filter(|p| idom.contains_key(*p)).cloned().collect())
                .unwrap_or_default();
            if ps.is_empty() {
                continue;
            }
            let mut new = ps[0].clone();
            for p in ps.iter().skip(1) {
                new = meet(p.clone(), new, &idom);
            }
            if idom.get(v) != Some(&new) {
                idom.insert(v.clone(), new);
                changed = true;
            }
        }
    }
    (rpo, idom)
}

pub fn dominated_by<K: Ord + Clone>(idom: &BTreeMap<K, K>, v: &K) -> Vec<K> {
    let mut cur = v.clone();
    let mut out = vec![cur.clone()];
    while let Some(p) = idom.get(&cur) {
        if *p == cur {
            break;
        }
        cur = p.clone();
        out.push(cur.clone());
    }
    out
}

/// `ksemcheck.delegation_chains(laws, refs)` 포팅.
pub fn delegation_chains(laws: &[Value], refs: &[Value]) -> R<Map<String, Value>> {
    const ROOT: &str = "ROOT";
    let mut lv: HashMap<String, i64> = HashMap::with_capacity(laws.len());
    let mut names: HashMap<String, String> = HashMap::with_capacity(laws.len());
    for l in laws {
        let lid = l
            .get("id")
            .ok_or("law missing 'id'")
            .map(py_str)?;
        let kind = l.get("kind").and_then(|x| x.as_str());
        let name_opt = l.get("name").and_then(|x| x.as_str());
        let name_str = l
            .get("name")
            .map(|x| x.as_str().map(str::to_string).unwrap_or_else(|| py_str(x)))
            .ok_or("law missing 'name'")?;
        lv.insert(lid.clone(), level_of(kind, name_opt));
        names.insert(lid, name_str);
    }

    let mut g: Adj<String> = BTreeMap::new();
    // 입력 내 법령 ID 가 "ROOT" 와 겹칠 일은 없지만 동일 규칙 적용
    let mut lv_sorted: Vec<(&String, &i64)> = lv.iter().collect();
    lv_sorted.sort_by(|a, b| a.0.cmp(b.0));
    for (lid, &v) in lv_sorted {
        if v <= 1 {
            g.entry(ROOT.to_string()).or_default().insert(lid.clone());
        }
    }
    for r in refs {
        let Some(b_val) = r.get("dst") else { continue };
        if !truthy(Some(b_val)) {
            continue;
        }
        let b = py_str(b_val);
        let a = r.get("src").filter(|x| !x.is_null()).map(py_str);
        let Some(a) = a else { continue };
        if a != b {
            let lvb = lv.get(&b).copied().unwrap_or(9);
            let lva = lv.get(&a).copied().unwrap_or(0);
            if lvb < lva {
                g.entry(b).or_default().insert(a);
            }
        }
    }

    let entry = ROOT.to_string();
    let (rpo, idom) = dominators(&g, &entry);
    let mut out = Map::new();
    for lid in rpo {
        if lid == ROOT || !idom.contains_key(&lid) {
            continue;
        }
        let mut chain = dominated_by(&idom, &lid);
        chain.reverse();
        let chain_names: Vec<Value> = chain
            .into_iter()
            .filter(|x| x != ROOT)
            .map(|x| Value::String(names.get(&x).cloned().unwrap_or(x)))
            .collect();
        out.insert(lid, Value::Array(chain_names));
    }
    Ok(out)
}

// ---------------------------------------------------------------- propagate_junyong 포팅

#[derive(Clone, Debug)]
struct CompiledSubs {
    rx: fancy_regex::Regex,
    mp: HashMap<String, String>,
}

fn compile_subs(subs: &Value) -> R<Option<CompiledSubs>> {
    let Some(arr) = subs.as_array() else {
        return Ok(None);
    };
    let mut dedup: IndexMap<String, String> = IndexMap::new();
    for item in arr {
        let Some(pair) = item.as_array() else {
            return Err("subs item is not a pair".into());
        };
        if pair.len() < 2 {
            return Err("subs pair len < 2".into());
        }
        let a = py_str(&pair[0]);
        if a.is_empty() {
            continue;
        }
        let b = py_str(&pair[1]);
        dedup.insert(a, b);
    }
    if dedup.is_empty() {
        return Ok(None);
    }
    let mut pairs: Vec<(String, String)> = dedup.into_iter().collect();
    pairs.sort_by_key(|(a, _)| std::cmp::Reverse(a.chars().count()));

    let hangul_rx = hangul_end_rx();
    let mut pats = Vec::with_capacity(pairs.len());
    let mut mp = HashMap::with_capacity(pairs.len());
    for (a, b) in pairs {
        let mut pat = regex::escape(&a);
        if hangul_rx.is_match(&a) {
            pat.push_str("(?![서원관소청실표권금비율])");
        }
        pats.push(pat);
        mp.insert(a, b);
    }
    let rx = RegexBuilder::new(&pats.join("|"))
        .backtrack_limit(usize::MAX)
        .build()
        .map_err(|e| format!("bad subs regex: {e}"))?;
    Ok(Some(CompiledSubs { rx, mp }))
}

#[derive(Clone, Debug)]
struct AuditEntry {
    field: &'static str,
    before: String,
    matched: String,
    replaced: String,
    src: String,
    src_art: i64,
    src_para: i64,
    dst: String,
    dst_art: i64,
    dst_para: i64,
}

impl AuditEntry {
    fn to_json(&self) -> Value {
        json!({
            "field": self.field,
            "before": self.before,
            "match": self.matched,
            "replaced": self.replaced,
            "src": self.src,
            "src_art": self.src_art,
            "src_para": self.src_para,
            "dst": self.dst,
            "dst_art": self.dst_art,
            "dst_para": self.dst_para,
        })
    }
}

fn sub_value(
    x: &Value,
    compiled: Option<&CompiledSubs>,
    tag: &'static str,
    edge: (&str, i64, i64, &str, i64, i64),
    audit: &mut Vec<AuditEntry>,
) -> Value {
    let Some(c) = compiled else {
        return x.clone();
    };
    match x {
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|i| sub_value(i, compiled, tag, edge, audit))
                .collect(),
        ),
        Value::String(s) => {
            let mut out = String::new();
            let mut last = 0usize;
            for mat in c.rx.find_iter(s) {
                let mat = mat.expect("subs regex");
                out.push_str(&s[last..mat.start()]);
                let matched = mat.as_str();
                let rep = &c.mp[matched];
                audit.push(AuditEntry {
                    field: tag,
                    before: s.clone(),
                    matched: matched.to_string(),
                    replaced: rep.clone(),
                    src: edge.0.to_string(),
                    src_art: edge.1,
                    src_para: edge.2,
                    dst: edge.3.to_string(),
                    dst_art: edge.4,
                    dst_para: edge.5,
                });
                out.push_str(rep);
                last = mat.end();
            }
            if last == 0 && out.is_empty() {
                return Value::String(s.clone());
            }
            out.push_str(&s[last..]);
            Value::String(out)
        }
        other => other.clone(),
    }
}

#[derive(Clone)]
struct JunyongEdge {
    src: String,
    src_art: i64,
    src_para: i64,
    dst: String,
    dst_art: i64,
    dst_para: i64,
    subs: Value,
}

fn req_i64(v: &Value, k: &str) -> R<i64> {
    v.get(k)
        .and_then(|x| x.as_i64())
        .ok_or_else(|| format!("junyong missing int {k:?}"))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PropagateReport {
    pub moved: usize,
    pub audit_count: usize,
}

fn collect_junyong_edges<'a>(
    laws: &'a [Value],
    junyong: &[Value],
) -> R<(HashMap<String, &'a Value>, BTreeMap<(String, i64, i64, String, i64, i64), JunyongEdge>)> {
    let mut byid: HashMap<String, &'a Value> = HashMap::new();
    for l in laws {
        if truthy(l.get("context")) {
            continue;
        }
        let lid = py_str(l.get("id").ok_or("law missing 'id'")?);
        byid.insert(lid, l);
    }

    // 1. 조 단위 준용 그래프 & 강연결 요소
    let mut g: Adj<(String, i64)> = BTreeMap::new();
    for j in junyong {
        if truthy(j.get("dst")) {
            let src = py_str(j.get("src").ok_or("junyong missing 'src'")?);
            let dst = py_str(j.get("dst").unwrap());
            let sa = req_i64(j, "src_art")?;
            let da = req_i64(j, "dst_art")?;
            g.entry((src, sa)).or_default().insert((dst, da));
        }
    }

    let mut comp: HashMap<(String, i64), Option<usize>> = HashMap::new();
    for (cid, c) in sccs(&g).into_iter().enumerate() {
        for x in c.iter() {
            let self_loop = g.get(x).map_or(false, |s| s.contains(x));
            let val = if c.len() > 1 || self_loop { Some(cid) } else { None };
            comp.insert(x.clone(), val);
        }
    }

    // 2. 치환쌍이 있고 순환 SCC 내부 간선이 아닌 항목을 6-튜플 정렬 순서로 모음 (동일 6-튜플은 마지막 항목 승)
    let mut edges: BTreeMap<(String, i64, i64, String, i64, i64), JunyongEdge> = BTreeMap::new();
    for j in junyong {
        if !truthy(j.get("subs")) || !truthy(j.get("dst")) {
            continue;
        }
        let src = py_str(j.get("src").ok_or("junyong missing 'src'")?);
        let dst = py_str(j.get("dst").unwrap());
        if !byid.contains_key(&src) || !byid.contains_key(&dst) {
            continue;
        }
        let sa = req_i64(j, "src_art")?;
        let sp = req_i64(j, "src_para")?;
        let da = req_i64(j, "dst_art")?;
        let dp = req_i64(j, "dst_para")?;
        let a = (src.clone(), sa);
        let b = (dst.clone(), da);
        let ca = comp.get(&a).copied().flatten();
        let cb = comp.get(&b).copied().flatten();
        if ca.is_some() && ca == cb {
            continue;
        }
        let key = (src.clone(), sa, sp, dst.clone(), da, dp);
        edges.insert(
            key,
            JunyongEdge {
                src,
                src_art: sa,
                src_para: sp,
                dst,
                dst_art: da,
                dst_para: dp,
                subs: j.get("subs").unwrap().clone(),
            },
        );
    }
    Ok((byid, edges))
}

fn load_dst_sem<'a>(
    dst_cache: &'a mut HashMap<String, Option<Vec<Value>>>,
    sem_dir: &Path,
    dst: &str,
) -> R<Option<&'a [Value]>> {
    if !dst_cache.contains_key(dst) {
        let path = sem_dir.join(format!("{dst}.jsonl"));
        if !path.exists() {
            dst_cache.insert(dst.to_string(), None);
        } else {
            let f = File::open(&path).map_err(|e| format!("open {}: {e}", path.display()))?;
            let mut rd = BufReader::new(f);
            let mut first = String::new();
            rd.read_line(&mut first).map_err(|e| e.to_string())?;
            let mut recs = Vec::new();
            for (i, line) in rd.lines().enumerate() {
                let line = line.map_err(|e| format!("read {}:{}: {e}", path.display(), i + 2))?;
                if line.trim().is_empty() {
                    continue;
                }
                let rv: Value = serde_json::from_str(&line)
                    .map_err(|e| format!("json {}:{}: {e}", path.display(), i + 2))?;
                recs.push(rv);
            }
            dst_cache.insert(dst.to_string(), Some(recs));
        }
    }
    Ok(dst_cache.get(dst).and_then(|o| o.as_deref()))
}

fn build_edge_subres(
    j: &JunyongEdge,
    res: &[Value],
    mut audit: Option<&mut Vec<AuditEntry>>,
) -> R<Vec<Value>> {
    let compiled = compile_subs(&j.subs)?;
    let edge_meta = (
        j.src.as_str(),
        j.src_art,
        j.src_para,
        j.dst.as_str(),
        j.dst_art,
        j.dst_para,
    );
    let mut subres = Vec::new();
    for r in res {
        if !truthy(r.get("ok")) {
            continue;
        }
        let r_art = r.get("art").and_then(|x| x.as_i64());
        let r_unit = r.get("unit").and_then(|x| x.as_str());
        let r_para = r.get("para").and_then(|x| x.as_i64());
        if r_art != Some(j.dst_art) || !matches!(r_unit, Some("article" | "para")) {
            continue;
        }
        if j.dst_para != 0 && r_para != Some(j.dst_para) {
            continue;
        }
        let r_obj = r.as_object().ok_or("sem rec not dict")?;
        let mut dummy_audit = Vec::new();
        let audit_ref = match audit.as_deref_mut() {
            Some(a) => a,
            None => &mut dummy_audit,
        };
        let mut new_irs = Vec::new();
        if let Some(Value::Array(ir_arr)) = r_obj.get("ir") {
            for irv in ir_arr {
                let mut ir2 = irv.as_object().ok_or("ir not dict")?.clone();
                for fld in ["subj", "obj", "verb", "conds", "args", "excs"] {
                    if let Some(orig) = ir2.get(fld).cloned() {
                        let rep = sub_value(&orig, compiled.as_ref(), fld, edge_meta, audit_ref);
                        ir2.insert(fld.to_string(), rep);
                    }
                }
                new_irs.push(Value::Object(ir2));
            }
        }
        let orig_text = r_obj
            .get("text")
            .cloned()
            .unwrap_or_else(|| Value::String(String::new()));
        let rep_text = sub_value(&orig_text, compiled.as_ref(), "text", edge_meta, audit_ref);
        let mut r2 = r_obj.clone();
        r2.insert("art".into(), json!(j.src_art));
        r2.insert("para".into(), json!(j.src_para));
        r2.insert("ir".into(), Value::Array(new_irs));
        r2.insert("text".into(), rep_text);
        subres.push(Value::Object(r2));
    }
    Ok(subres)
}

/// `propagate_junyong` 이 `law_records` 에 넘길 치환된 주어(`ir["subj"]`) 목록을 중복 제거해 수집한다.
pub fn collect_junyong_subjs(laws: &[Value], junyong: &[Value], out_dir: &Path) -> R<Vec<String>> {
    let (_byid, edges) = collect_junyong_edges(laws, junyong)?;
    let sem_dir = out_dir.join("sem");
    let mut dst_cache: HashMap<String, Option<Vec<Value>>> = HashMap::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut out = Vec::new();
    for (_k, j) in edges {
        let Some(res) = load_dst_sem(&mut dst_cache, &sem_dir, &j.dst)? else {
            continue;
        };
        let subres = build_edge_subres(&j, res, None)?;
        if subres.is_empty() {
            continue;
        }
        for s in collect_knp_subjs(&subres)? {
            if seen.insert(s.clone()) {
                out.push(s);
            }
        }
    }
    Ok(out)
}

/// `ksemcheck.propagate_junyong(laws, junyong, out, chains)` 포팅.
pub fn propagate_junyong(
    laws: &[Value],
    junyong: &[Value],
    out_dir: &Path,
    chains: Option<&Map<String, Value>>,
    knp: Option<&KnpTable>,
) -> R<PropagateReport> {
    let (byid, edges) = collect_junyong_edges(laws, junyong)?;

    let mut dst_cache: HashMap<String, Option<Vec<Value>>> = HashMap::new();
    let mut files: HashMap<u32, BufWriter<File>> = HashMap::new();
    let mut audit: Vec<AuditEntry> = Vec::new();
    let mut n_moved = 0usize;
    let mut serial: i64 = 10_000_000;
    let shards_dir = out_dir.join("shards");
    let sem_dir = out_dir.join("sem");

    for (_k, j) in edges {
        let Some(res) = load_dst_sem(&mut dst_cache, &sem_dir, &j.dst)? else {
            continue;
        };
        let subres = build_edge_subres(&j, res, Some(&mut audit))?;
        if subres.is_empty() {
            continue;
        }
        let src = byid[&j.src];
        let ctx = law_ctx(src, chains)?;
        let recs = law_records(src, &subres, &ctx, knp)?;
        for mut n in recs.norms {
            serial += 1;
            let obj = n.as_object_mut().ok_or("norm not dict")?;
            obj.insert("idx".into(), json!(serial));
            obj.insert(
                "junyong_from".into(),
                json!({
                    "law": j.dst,
                    "art": j.dst_art,
                    "para": j.dst_para,
                    "subs": j.subs,
                }),
            );
            let fam = py_str(obj.get("fam").ok_or("norm missing fam")?);
            let subj = py_str(obj.get("subj").ok_or("norm missing subj")?);
            let act = py_str(obj.get("act").ok_or("norm missing act")?);
            let sk = shard_of(&format!("{fam}|{subj}|{act}"));
            if !files.contains_key(&sk) {
                if !shards_dir.exists() {
                    std::fs::create_dir_all(&shards_dir).map_err(|e| e.to_string())?;
                }
                let f = OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(shards_dir.join(format!("norm-{sk:02}.jsonl")))
                    .map_err(|e| format!("open shard norm-{sk:02}: {e}"))?;
                files.insert(sk, BufWriter::new(f));
            }
            let line = dumps_line(&n);
            files.get_mut(&sk).unwrap().write_all(&line).map_err(|e| e.to_string())?;
            n_moved += 1;
        }
    }

    for (_, mut f) in files {
        f.flush().map_err(|e| e.to_string())?;
    }
    if !audit.is_empty() {
        let af = File::create(out_dir.join("junyong_audit.jsonl")).map_err(|e| e.to_string())?;
        let mut aw = BufWriter::new(af);
        for e in &audit {
            let line = dumps_line(&e.to_json());
            aw.write_all(&line).map_err(|e| e.to_string())?;
        }
        aw.flush().map_err(|e| e.to_string())?;
    }

    // 불필요한 미사용 해시셋 경고 방지용
    let _ = HashSet::<()>::new;
    Ok(PropagateReport {
        moved: n_moved,
        audit_count: audit.len(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    struct TempDir(std::path::PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Self {
            let ns = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
            let p = std::env::temp_dir().join(format!("klaw_junyong_{tag}_{}_{ns}", std::process::id()));
            std::fs::create_dir_all(&p).unwrap();
            Self(p)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn dominators_and_chains_diamond() {
        // ROOT -> A(1), A -> B(2), A -> C(2), B -> D(3), C -> D(3)
        let laws = vec![
            json!({"id": "1", "name": "갑법", "kind": "법률"}),
            json!({"id": "2", "name": "갑법 시행령", "kind": "대통령령"}),
            json!({"id": "3", "name": "을법 시행령", "kind": "대통령령"}),
            json!({"id": "4", "name": "공통 시행규칙", "kind": "부령"}),
        ];
        let refs = vec![
            json!({"src": "2", "dst": "1"}),
            json!({"src": "3", "dst": "1"}),
            json!({"src": "4", "dst": "2"}),
            json!({"src": "4", "dst": "3"}),
            json!({"src": "4", "dst": Value::Null}),
        ];
        let chains = delegation_chains(&laws, &refs).unwrap();
        assert_eq!(chains["1"], json!(["갑법"]));
        assert_eq!(chains["2"], json!(["갑법", "갑법 시행령"]));
        assert_eq!(chains["4"], json!(["갑법", "공통 시행규칙"]));
    }

    #[test]
    fn sub_chain_and_compound_noun_guard_and_scc_skip() {
        let tmp = TempDir::new("sub");
        std::fs::create_dir_all(tmp.0.join("sem")).unwrap();
        std::fs::create_dir_all(tmp.0.join("shards")).unwrap();

        let dst_law = json!({
            "id": "10", "name": "원법", "kind": "법률",
            "articles": [{"code": 1000, "title": "", "text": "제1조 갑은 보고서를 보고하여야 한다."}]
        });
        let src_law = json!({
            "id": "11", "name": "준용법", "kind": "법률",
            "articles": [{"code": 2000, "title": "", "text": "제2조 제1조를 준용한다."}]
        });
        let cyc_law = json!({
            "id": "12", "name": "순환법", "kind": "법률",
            "articles": [{"code": 3000, "title": "", "text": "제3조"}]
        });
        let sem10 = json!({
            "law": "10", "art": 1000, "para": 0, "item": 0, "sent": 0,
            "unit": "article", "role": "main", "ok": true, "readings": 1,
            "refs": [], "paren_excl": [],
            "text": "제1조 갑은 보고서를 보고하여야 한다.",
            "ir": [{"mod": "OBL", "subj": "갑", "obj": "보고서", "verb": "보고하", "conds": [], "args": [], "excs": []}]
        });
        {
            let mut f = File::create(tmp.0.join("sem/10.jsonl")).unwrap();
            writeln!(f, "{}", json!({"id": "10"})).unwrap();
            writeln!(f, "{}", serde_json::to_string(&sem10).unwrap()).unwrap();
        }
        {
            let mut f = File::create(tmp.0.join("sem/12.jsonl")).unwrap();
            writeln!(f, "{}", json!({"id": "12"})).unwrap();
            writeln!(f, "{}", serde_json::to_string(&sem10).unwrap()).unwrap();
        }

        let jun = vec![
            json!({
                "src": "11", "src_art": 2000, "src_para": 0,
                "dst": "10", "dst_art": 1000, "dst_para": 0,
                "subs": [["갑", "을"], ["을", "병"], ["보고", "신고"], ["a.b", "c"]]
            }),
            // 12 <-> 10 또는 12 self-loop 순환 간선은 건너뛴다
            json!({
                "src": "12", "src_art": 3000, "src_para": 0,
                "dst": "12", "dst_art": 3000, "dst_para": 0,
                "subs": [["갑", "정"]]
            }),
        ];
        let rep = propagate_junyong(
            &[dst_law.clone(), src_law.clone(), cyc_law.clone()],
            &jun,
            &tmp.0,
            None,
            None,
        )
        .unwrap();
        assert_eq!(rep.moved, 1);

        let subjs = collect_junyong_subjs(&[dst_law, src_law, cyc_law], &jun, &tmp.0).unwrap();
        assert_eq!(subjs, vec!["을".to_string()]);

        let mut texts = Vec::new();
        for e in std::fs::read_dir(tmp.0.join("shards")).unwrap() {
            let p = e.unwrap().path();
            for l in std::fs::read_to_string(p).unwrap().lines() {
                let v: Value = serde_json::from_str(l).unwrap();
                assert_eq!(v["idx"], 10_000_001);
                assert_eq!(v["junyong_from"]["law"], "10");
                texts.push(v["text"].as_str().unwrap().to_string());
            }
        }
        assert!(texts.iter().any(|t| t.contains("을은 보고서를 신고하여야 한다")), "{texts:?}");

        let audit_lines: Vec<Value> = std::fs::read_to_string(tmp.0.join("junyong_audit.jsonl"))
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        // subj("갑"->"을"), verb("보고하"->"신고하"), text("갑"->"을", "보고하여야"->"신고하여야")
        assert_eq!(audit_lines.len(), 4, "{audit_lines:?}");
        assert_eq!(audit_lines[0]["field"], "subj");
        assert_eq!(audit_lines[1]["field"], "verb");
        assert_eq!(audit_lines[2]["field"], "text");
    }
}

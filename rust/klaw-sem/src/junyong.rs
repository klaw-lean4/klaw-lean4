//! `ksemcheck.propagate_junyong(laws, junyong, out, chains)`.
//!
//! 하는 일(파이썬과 같음):
//! - 치환쌍(`subs`)이 있는 준용 간선마다 피준용 조(항)의 sem 줄(`OUT/sem/<dst>.jsonl`, 디스크에서 읽음)을 골라
//!   글을 바꾸고, 호출 법령의 `law_records(...)[0]`(규범)을 만들어 `idx`(10,000,001 부터)·`junyong_from` 을 붙여
//!   `OUT/shards/norm-NN.jsonl` 끝에 덧붙인다.
//! - 실제로 일어난 치환을 `OUT/junyong_audit.jsonl` 에 쓴다(하나도 없으면 기존 잔류 파일을 지운다).
//! - 옮긴 규범 수를 돌려준다.
//!
//! 파이썬은 피준용 법령의 sem 줄 전체를 dict 에 들고 있지만, 이 판은 간선이 쓰는 조의 `ok` 인 조·항 줄만 든다.

use crate::pyjson::{self, Style};
use klaw_rec::rec::{law_ctx, law_records, KnpTable};
use klaw_rec::util::{truthy, R};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};

const JUNYONG_SRC_HASH: &str = env!("KLAW_JUNYONG_SRC_HASH");
static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

type Node = (String, i64);

fn gs(j: &Value, k: &str) -> R<String> {
    match j.get(k) {
        Some(Value::String(s)) => Ok(s.clone()),
        Some(v) => Err(format!("TypeError: junyong {k} = {v}")),
        None => Err(format!("KeyError: '{k}'")),
    }
}

fn gi(j: &Value, k: &str) -> R<i64> {
    j.get(k).and_then(|v| v.as_i64()).ok_or_else(|| format!("KeyError: '{k}'"))
}

/// Tarjan(반복형). 노드 → 순환 성분 번호(크기 2 이상이거나 제 고리가 있을 때만)
fn cyclic_comp(g: &HashMap<Node, BTreeSet<Node>>) -> HashMap<Node, usize> {
    let mut nodes: Vec<&Node> = g.keys().collect();
    nodes.extend(g.values().flatten());
    let mut index: HashMap<&Node, usize> = HashMap::new();
    let mut low: HashMap<&Node, usize> = HashMap::new();
    let mut on: HashSet<&Node> = HashSet::new();
    let mut st: Vec<&Node> = vec![];
    let mut n = 0usize;
    let mut out: HashMap<Node, usize> = HashMap::new();
    let mut ncomp = 0usize;
    let empty = BTreeSet::new();
    for root in nodes {
        if index.contains_key(root) {
            continue;
        }
        let mut work: Vec<(&Node, std::collections::btree_set::Iter<Node>)> = vec![(root, g.get(root).unwrap_or(&empty).iter())];
        index.insert(root, n);
        low.insert(root, n);
        n += 1;
        st.push(root);
        on.insert(root);
        while !work.is_empty() {
            let v = work.last().unwrap().0;
            let mut pushed = None;
            while let Some(w) = work.last_mut().unwrap().1.next() {
                if !index.contains_key(w) {
                    pushed = Some(w);
                    break;
                }
                if on.contains(w) {
                    let lv = low[v].min(index[w]);
                    low.insert(v, lv);
                }
            }
            if let Some(w) = pushed {
                index.insert(w, n);
                low.insert(w, n);
                n += 1;
                st.push(w);
                on.insert(w);
                work.push((w, g.get(w).unwrap_or(&empty).iter()));
                continue;
            }
            work.pop();
            if let Some((p, _)) = work.last() {
                let lp = low[p].min(low[v]);
                low.insert(p, lp);
            }
            if low[v] == index[v] {
                let mut comp = vec![];
                loop {
                    let w = st.pop().unwrap();
                    on.remove(w);
                    comp.push(w);
                    if w == v {
                        break;
                    }
                }
                let cyclic = comp.len() > 1 || g.get(comp[0]).map(|s| s.contains(comp[0])).unwrap_or(false);
                if cyclic {
                    for x in comp {
                        out.insert(x.clone(), ncomp);
                    }
                }
                ncomp += 1;
            }
        }
    }
    out
}

/// `re.search(r"[가-힣]$", a)`: `$` 는 끝의 줄바꿈 앞에서도 맞는다
fn ends_hangul(a: &str) -> bool {
    let cs: Vec<char> = a.chars().rev().take(2).collect();
    let h = |c: char| ('가'..='힣').contains(&c);
    match cs.as_slice() {
        [c, ..] if h(*c) => true,
        ['\n', c] => h(*c),
        _ => false,
    }
}

const BLOCK: &[char] = &['서', '원', '관', '소', '청', '실', '표', '권', '금', '비', '율'];

/// 가운뎃점(`ㆍ` U+318D / `·` U+00B7)을 동치 비교하기 위한 정규화 (#633).
fn norm_dot(c: char) -> char {
    if c == 'ㆍ' { '·' } else { c }
}

/// `rest` 앞머리가 `pat`과 중점 변이를 무시하고 일치하면 `rest`에서 소비한 바이트 길이를 돌려준다.
fn starts_with_dot_eq(rest: &str, pat: &str) -> Option<usize> {
    let mut r_it = rest.char_indices();
    for pc in pat.chars() {
        let (_, rc) = r_it.next()?;
        if norm_dot(rc) != norm_dot(pc) {
            return None;
        }
    }
    Some(r_it.next().map_or(rest.len(), |(i, _)| i))
}

struct Subst {
    /// (a, b, 뒤보기 금지 여부) — 길이 내림차순(같으면 처음 나온 순서)
    pairs: Vec<(String, String, bool)>,
}

impl Subst {
    fn new(subs: &Value) -> Subst {
        let mut m: indexmap::IndexMap<String, String> = indexmap::IndexMap::new();
        if let Some(a) = subs.as_array() {
            for p in a {
                let (x, y) = (p.get(0).and_then(|v| v.as_str()).unwrap_or(""), p.get(1).and_then(|v| v.as_str()).unwrap_or(""));
                if !x.is_empty() {
                    m.insert(x.replace('ㆍ', "·"), y.to_string());
                }
            }
        }
        let mut pairs: Vec<(String, String, bool)> = m.into_iter().map(|(a, b)| { let h = ends_hangul(&a); (a, b, h) }).collect();
        pairs.sort_by_key(|p| std::cmp::Reverse(p.0.chars().count()));
        Subst { pairs }
    }

    /// `rx.sub(rep, x)` (대안 순서대로 시도하는 글자 그대로의 식; 중점 `ㆍ`/`·` 변이 동치)
    fn sub_str(&self, x: &str, tag: Option<&str>, audit: &mut Vec<Map<String, Value>>) -> String {
        if self.pairs.is_empty() {
            return x.to_string();
        }
        let mut out = String::with_capacity(x.len());
        let mut pos = 0;
        'outer: while pos < x.len() {
            let rest = &x[pos..];
            for (a, b, la) in &self.pairs {
                if let Some(mlen) = starts_with_dot_eq(rest, a.as_str()) {
                    if *la {
                        if let Some(c) = rest[mlen..].chars().next() {
                            if BLOCK.contains(&c) {
                                continue;
                            }
                        }
                    }
                    if let Some(t) = tag {
                        let mut e = Map::new();
                        e.insert("field".into(), Value::String(t.into()));
                        e.insert("before".into(), Value::String(x.into()));
                        e.insert("match".into(), Value::String(a.clone()));
                        e.insert("replaced".into(), Value::String(b.clone()));
                        audit.push(e);
                    }
                    out.push_str(b);
                    pos += mlen;
                    continue 'outer;
                }
            }
            let c = rest.chars().next().unwrap();
            out.push(c);
            pos += c.len_utf8();
        }
        out
    }

    /// `sub(x, subs, tag)`: 목록은 원소마다, 글은 바꾸고, 그 밖은 그대로
    fn sub(&self, x: &Value, tag: Option<&str>, audit: &mut Vec<Map<String, Value>>) -> Value {
        match x {
            Value::Array(a) => Value::Array(a.iter().map(|i| self.sub(i, tag, audit)).collect()),
            Value::String(s) => Value::String(self.sub_str(s, tag, audit)),
            other => other.clone(),
        }
    }
}

pub struct JunyongEnv<'a> {
    pub out: &'a Path,
    pub style: Style,
    pub chains: Option<&'a Map<String, Value>>,
    pub ord_deleg: Option<&'a std::sync::Arc<klaw_rec::rec::OrdDeleg>>,
    pub knp: Option<&'a KnpTable>,
    /// 간선별 준용 전파 캐시 루트 (`#388` Part 3 비국소 계약 2). `None` 이면 기존 비캐시 동작과 100% 동일.
    pub cache_dir: Option<&'a Path>,
    /// 명사구 층(`knp`) 서명 솔트 (파일 해시 또는 모델 식별자).
    pub knp_sig: &'a str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct JunyongStats {
    pub moved: u64,
    pub edge_hits: usize,
    pub edge_misses: usize,
}

fn canonical_subs_key(subs: Option<&Value>) -> String {
    let mut map: BTreeMap<String, String> = BTreeMap::new();
    if let Some(arr) = subs.and_then(|v| v.as_array()) {
        for p in arr {
            let x = p.get(0).and_then(|v| v.as_str()).unwrap_or("").replace('ㆍ', "·");
            let y = p.get(1).and_then(|v| v.as_str()).unwrap_or("").replace('ㆍ', "·");
            if !x.is_empty() {
                map.insert(x, y);
            }
        }
    }
    serde_json::to_string(&map).unwrap_or_default()
}

/// 간선 목록 (정렬 순서). `byid` 는 문맥 전용이 아닌 법령 id 의 집합.
pub fn edges(junyong: &[Value], byid: &HashSet<String>) -> R<Vec<Value>> {
    let mut g: HashMap<Node, BTreeSet<Node>> = HashMap::new();
    for j in junyong {
        if truthy(j.get("dst")) {
            g.entry((gs(j, "src")?, gi(j, "src_art")?)).or_default().insert((gs(j, "dst")?, gi(j, "dst_art")?));
        }
    }
    let comp = cyclic_comp(&g);
    #[derive(PartialEq, Eq, PartialOrd, Ord)]
    struct EdgeKey {
        src: String,
        src_art: i64,
        src_para: i64,
        src_item: i64,
        dst: String,
        dst_art: i64,
        dst_para: i64,
        dst_item: i64,
        dst_mok: i64,
        subs_key: String,
    }
    let mut edges: BTreeMap<EdgeKey, &Value> = BTreeMap::new();
    for j in junyong {
        if !(truthy(j.get("subs")) && truthy(j.get("dst"))) {
            continue;
        }
        let (src, dst) = (gs(j, "src")?, gs(j, "dst")?);
        if !(byid.contains(&src) && byid.contains(&dst)) {
            continue;
        }
        let a: Node = (src.clone(), gi(j, "src_art")?);
        let b: Node = (dst.clone(), gi(j, "dst_art")?);
        if let (Some(x), Some(y)) = (comp.get(&a), comp.get(&b)) {
            if x == y {
                continue;
            }
        }
        let src_item = j.get("src_item").and_then(|v| v.as_i64()).unwrap_or(0);
        let dst_item = j.get("dst_item").and_then(|v| v.as_i64()).unwrap_or(0);
        let dst_mok = j.get("dst_mok").and_then(|v| v.as_i64()).unwrap_or(0);
        let subs_key = canonical_subs_key(j.get("subs"));
        edges.insert(
            EdgeKey {
                src,
                src_art: a.1,
                src_para: gi(j, "src_para")?,
                src_item,
                dst,
                dst_art: b.1,
                dst_para: gi(j, "dst_para")?,
                dst_item,
                dst_mok,
                subs_key,
            },
            j,
        );
    }
    Ok(edges.into_values().cloned().collect())
}

/// 피준용 법령의 줄 가운데 간선이 고를 수 있는 것만 (ok, 조 번호가 맞음, 조·항 단위)
fn load_dst(path: &Path, arts: &HashSet<i64>) -> R<Option<Vec<Value>>> {
    let f = match File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.to_string()),
    };
    let mut rd = BufReader::new(f);
    let mut line = Vec::new();
    rd.read_until(b'\n', &mut line).map_err(|e| e.to_string())?;
    let mut out = vec![];
    loop {
        line.clear();
        if rd.read_until(b'\n', &mut line).map_err(|e| e.to_string())? == 0 {
            break;
        }
        let r: Value = serde_json::from_slice(&line).map_err(|e| format!("JSONDecodeError: {e}"))?;
        if !truthy(r.get("ok")) {
            continue;
        }
        let art = r.get("art").and_then(|v| v.as_i64());
        let unit = r.get("unit").and_then(|v| v.as_str());
        if art.map(|a| arts.contains(&a)).unwrap_or(false)
            && matches!(unit, Some("article" | "para" | "item" | "mok" | "subitem"))
        {
            out.push(r);
        }
    }
    Ok(Some(out))
}

fn gc_junyong_cache_versions(cache_root: &Path, current_name: &str, keep: usize) {
    let Ok(rd) = fs::read_dir(cache_root) else { return };
    let mut entries: Vec<(std::time::SystemTime, String, PathBuf)> = Vec::new();
    for ent in rd.flatten() {
        let name = ent.file_name().to_string_lossy().into_owned();
        if !name.starts_with("jy_v_") {
            continue;
        }
        if !ent.file_type().map(|t| t.is_dir()).unwrap_or(false) {
            continue;
        }
        let mtime = ent
            .metadata()
            .and_then(|m| m.modified())
            .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
        entries.push((mtime, name, ent.path()));
    }
    entries.sort_by(|a, b| {
        let a_cur = a.1 == current_name;
        let b_cur = b.1 == current_name;
        b_cur.cmp(&a_cur).then_with(|| b.0.cmp(&a.0)).then_with(|| b.1.cmp(&a.1))
    });
    for (_, _, path) in entries.into_iter().skip(keep) {
        let _ = fs::remove_dir_all(path);
    }
}

#[allow(clippy::too_many_arguments)]
fn compute_edge_cache_key(
    j: &Value,
    matching_dst_rows: &[&Value],
    dst_exp_for_art: &[klaw_rec::rec::ExpRow],
    src_ast_sig: &str,
    src_chain: Option<&Value>,
    src_expired: Option<&Value>,
    knp_sig: &str,
    ord_sig: &str,
) -> String {
    let mut h = Sha256::new();
    h.update(b"klaw.junyong.edge.v2\0");
    h.update(JUNYONG_SRC_HASH.as_bytes());
    h.update([0xff]);
    h.update(knp_sig.as_bytes());
    h.update([0xff]);
    h.update(ord_sig.as_bytes());
    h.update([0xff]);
    h.update(pyjson::sorted_std_bytes(j));
    h.update([0xff]);
    h.update((matching_dst_rows.len() as u32).to_le_bytes());
    for r in matching_dst_rows {
        let rb = pyjson::sorted_std_bytes(r);
        h.update((rb.len() as u32).to_le_bytes());
        h.update(&rb);
    }
    h.update([0xff]);
    h.update((dst_exp_for_art.len() as u32).to_le_bytes());
    for &(a, p, it, d, passed) in dst_exp_for_art {
        h.update(a.to_le_bytes());
        h.update(p.to_le_bytes());
        h.update(it.to_le_bytes());
        h.update(d[0].to_le_bytes());
        h.update(d[1].to_le_bytes());
        h.update(d[2].to_le_bytes());
        h.update([passed as u8]);
    }
    h.update([0xff]);
    h.update(src_ast_sig.as_bytes());
    h.update([0xff]);
    let ctx_bytes = pyjson::sorted_std_bytes(&json!([src_chain, src_expired]));
    h.update(&ctx_bytes);
    let dig = h.finalize();
    let mut hex = String::with_capacity(64);
    for b in dig {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex
}

fn read_cached_edge(cpath: &Path) -> Option<(Vec<Value>, Vec<Map<String, Value>>)> {
    let bytes = fs::read(cpath).ok()?;
    let Value::Array(mut top) = serde_json::from_slice::<Value>(&bytes).ok()? else {
        return None;
    };
    if top.len() != 2 {
        return None;
    }
    let Value::Array(aud_vals) = top.pop()? else {
        return None;
    };
    let Value::Array(norms) = top.pop()? else {
        return None;
    };
    let mut aud = Vec::with_capacity(aud_vals.len());
    for v in aud_vals {
        let Value::Object(m) = v else { return None };
        aud.push(m);
    }
    Some((norms, aud))
}

fn write_cached_edge(cpath: &Path, norms: &[Value], aud: &[Map<String, Value>]) {
    if cpath.exists() {
        return;
    }
    let Some(parent) = cpath.parent() else { return };
    if fs::create_dir_all(parent).is_err() {
        return;
    }
    let payload = Value::Array(vec![
        Value::Array(norms.to_vec()),
        Value::Array(aud.iter().cloned().map(Value::Object).collect()),
    ]);
    let Ok(bytes) = serde_json::to_vec(&payload) else { return };
    let seq = TMP_SEQ.fetch_add(1, AtomicOrdering::Relaxed);
    let mut tmp_os = cpath.as_os_str().to_os_string();
    tmp_os.push(format!(".{}.{}.tmp", std::process::id(), seq));
    let tmp = PathBuf::from(tmp_os);
    if fs::write(&tmp, &bytes).is_ok() && fs::rename(&tmp, cpath).is_err() {
        let _ = fs::remove_file(&tmp);
    }
}

/// `propagate_junyong`. `src_laws` 는 간선의 src 법령(문맥 전용 아님, 같은 id 가 여럿이면 마지막).
pub fn propagate(
    edges: &[Value],
    src_laws: &HashMap<String, Value>,
    dst_expired: &HashMap<String, Vec<klaw_rec::rec::ExpRow>>,
    env: &JunyongEnv,
) -> R<u64> {
    Ok(propagate_with_stats(edges, src_laws, dst_expired, env)?.moved)
}

/// `#388` Part 3 비국소 계약 2:
/// - 전역 64K Tarjan SCC(`edges()`), 1-hop `dst` 조·항 sem 줄, `dst_expired`, `src` AST·`chains`·`expired`·`ord_deleg`, `knp` 서명을
///   간선별 내용주소 키로 검증해 미변경 준용 간선의 치환·`law_records` 재계산을 생략하고,
/// - 간선 정렬 순서대로 `serial` (`10,000,001..`) 을 결정적으로 재부여해 클린 실행과 바이트 0-Diff 를 보장한다.
pub fn propagate_with_stats(
    edges: &[Value],
    src_laws: &HashMap<String, Value>,
    dst_expired: &HashMap<String, Vec<klaw_rec::rec::ExpRow>>,
    env: &JunyongEnv,
) -> R<JunyongStats> {
    let caching_allowed = klaw_rec::rec::KNP_COLLECT.get().is_none();
    let bucket_dir = if caching_allowed {
        env.cache_dir.and_then(|root| {
            let vname = format!("jy_v_{JUNYONG_SRC_HASH}");
            let bdir = root.join(&vname);
            fs::create_dir_all(&bdir).ok()?;
            gc_junyong_cache_versions(root, &vname, 2);
            Some(bdir)
        })
    } else {
        None
    };
    let ord_sig: &str = env.ord_deleg.map(|d| d.sig.as_str()).unwrap_or("");

    let mut need: HashMap<String, HashSet<i64>> = HashMap::new();
    for j in edges {
        need.entry(gs(j, "dst")?).or_default().insert(gi(j, "dst_art")?);
    }
    let mut dst_cache: HashMap<String, Option<Vec<Value>>> = HashMap::new();
    let mut src_sig_cache: HashMap<String, String> = HashMap::new();
    let mut files: HashMap<u32, BufWriter<File>> = HashMap::new();
    let mut audit: Vec<Map<String, Value>> = vec![];
    let (mut n_moved, mut serial) = (0u64, 10_000_000i64);
    let (mut edge_hits, mut edge_misses) = (0usize, 0usize);

    for j in edges {
        let dst_id = gs(j, "dst")?;
        if !dst_cache.contains_key(&dst_id) {
            let p = env.out.join("sem").join(format!("{dst_id}.jsonl"));
            dst_cache.insert(dst_id.clone(), load_dst(&p, &need[&dst_id])?);
        }
        let res = match &dst_cache[&dst_id] {
            Some(r) => r,
            None => continue,
        };
        let (dst_art, dst_para) = (gi(j, "dst_art")?, gi(j, "dst_para")?);
        let dst_item = j.get("dst_item").and_then(|v| v.as_i64()).unwrap_or(0);
        let dst_mok = j.get("dst_mok").and_then(|v| v.as_i64()).unwrap_or(0);
        let src_item = j.get("src_item").and_then(|v| v.as_i64()).unwrap_or(0);
        let matching_dst_rows: Vec<&Value> = res
            .iter()
            .filter(|r| {
                r.get("art").and_then(|v| v.as_i64()) == Some(dst_art)
                    && (dst_para == 0 || r.get("para") == Some(&Value::from(dst_para)))
                    && (dst_item == 0 || r.get("item") == Some(&Value::from(dst_item)))
                    && (dst_mok == 0 || r.get("mok") == Some(&Value::from(dst_mok)))
            })
            .collect();
        if matching_dst_rows.is_empty() {
            continue;
        }

        let src_id = gs(j, "src")?;
        let src = src_laws.get(&src_id).ok_or("src law missing")?;
        let dst_exp_all = dst_expired.get(&dst_id).map(|v| v.as_slice()).unwrap_or(&[]);

        let cache_target = bucket_dir.as_ref().map(|bdir| {
            let src_ast_sig = src_sig_cache
                .entry(src_id.clone())
                .or_insert_with(|| crate::sem::law_input_sig(src));
            let dst_exp_art: Vec<klaw_rec::rec::ExpRow> = dst_exp_all
                .iter()
                .copied()
                .filter(|row| row.0 == dst_art)
                .collect();
            let ckey = compute_edge_cache_key(
                j,
                &matching_dst_rows,
                &dst_exp_art,
                src_ast_sig,
                env.chains.and_then(|c| c.get(&src_id)),
                src.get("expired"),
                env.knp_sig,
                ord_sig,
            );
            bdir.join(&ckey[0..2]).join(format!("{ckey}.json"))
        });

        let norms = if let Some((cached_norms, cached_aud)) =
            cache_target.as_deref().and_then(read_cached_edge)
        {
            edge_hits += 1;
            audit.extend(cached_aud);
            cached_norms
        } else {
            edge_misses += 1;
            let sb = Subst::new(j.get("subs").unwrap_or(&Value::Null));
            let mut subres = Vec::with_capacity(matching_dst_rows.len());
            let mut edge_aud: Vec<Map<String, Value>> = Vec::new();
            for r in &matching_dst_rows {
                let mut irs = vec![];
                if let Some(ir_list) = r.get("ir") {
                    for ir in ir_list.as_array().ok_or("ir is not a list")? {
                        let mut o = ir.as_object().ok_or("ir is not a dict")?.clone();
                        for k in ["subj", "obj", "verb", "conds", "args", "excs"] {
                            if let Some(v) = o.get(k) {
                                let nv = sb.sub(v, Some(k), &mut edge_aud);
                                o.insert(k.into(), nv);
                            }
                        }
                        irs.push(Value::Object(o));
                    }
                }
                let mut o = r.as_object().unwrap().clone();
                let ra = r.get("art").and_then(|v| v.as_i64()).unwrap_or(0);
                let rp = r.get("para").and_then(|v| v.as_i64()).unwrap_or(0);
                let ri = r.get("item").and_then(|v| v.as_i64()).unwrap_or(0);
                if let Some(xp) = klaw_rec::rec::expiry_of(dst_exp_all, ra, rp, ri) {
                    o.insert("expired".into(), serde_json::json!(xp));
                }
                o.insert("art".into(), j["src_art"].clone());
                o.insert("para".into(), j["src_para"].clone());
                // 좌표 정규화는 규범을 만든 뒤에 한다. 여기서 item 을 먼저 지우면 `fold_items` 가
                // 접힌 줄의 호 번호를 잃는다(#639). 줄의 피준용 좌표는 `fold_items` 가 쓰고,
                // src 단위로의 정규화는 아래 norm 단계에서 한 번만 한다.
                if src_item != 0 {
                    o.insert("item".into(), Value::from(src_item));
                }
                if (dst_item != 0 || dst_mok != 0)
                    && matches!(r.get("unit").and_then(|v| v.as_str()), Some("item" | "mok" | "subitem"))
                {
                    o.insert("junyong_unit".into(), Value::Bool(true));
                    o.entry("sent".to_string()).or_insert_with(|| Value::from(0));
                    o.entry("role".to_string()).or_insert_with(|| Value::String("main".into()));
                }
                o.insert("ir".into(), Value::Array(irs));
                let t = sb.sub(
                    r.get("text").unwrap_or(&Value::String(String::new())),
                    Some("text"),
                    &mut edge_aud,
                );
                o.insert("text".into(), t);
                subres.push(Value::Object(o));
            }
            for e in &mut edge_aud {
                for k in ["src", "src_art", "src_para", "dst", "dst_art", "dst_para"] {
                    e.insert(k.into(), j[k].clone());
                }
                if src_item != 0 {
                    e.insert("src_item".into(), Value::from(src_item));
                }
                if dst_item != 0 {
                    e.insert("dst_item".into(), Value::from(dst_item));
                }
                if dst_mok != 0 {
                    e.insert("dst_mok".into(), Value::from(dst_mok));
                }
            }
            let a0 = audit.len();
            audit.extend(edge_aud);
            if subres.is_empty() {
                continue;
            }
            let ctx = law_ctx(src, env.chains, env.ord_deleg)?;
            let computed_norms = law_records(src, &subres, &ctx, env.knp)?.norms;
            if let Some(cpath) = cache_target.as_deref() {
                write_cached_edge(cpath, &computed_norms, &audit[a0..]);
            }
            computed_norms
        };

        let mut jf = Map::new();
        jf.insert("law".into(), j["dst"].clone());
        jf.insert("art".into(), j["dst_art"].clone());
        jf.insert("para".into(), j["dst_para"].clone());
        if dst_item != 0 {
            jf.insert("item".into(), Value::from(dst_item));
        }
        if dst_mok != 0 {
            jf.insert("mok".into(), Value::from(dst_mok));
        }
        jf.insert("subs".into(), j["subs"].clone());
        let jf = Value::Object(jf);
        for mut n in norms {
            serial += 1;
            let o = n.as_object_mut().ok_or("norm is not a dict")?;
            // `law_records` 의 `fold_items` 는 접힌 줄마다 피준용 호 번호를 `item` 으로 넣는다.
            // 준용으로 옮긴 규범은 src 단위가 정본이므로 다시 맞추고, 옮긴 줄의 원래 좌표는 `junyong_from` 에 남긴다 (#639).
            let row_item = o.get("item").and_then(|v| v.as_i64()).unwrap_or(0);
            let row_mok = o.get("mok").and_then(|v| v.as_i64()).unwrap_or(0);
            o.insert("item".into(), Value::from(src_item));
            if row_mok != 0 {
                o.insert("mok".into(), Value::from(0));
            }
            let mut jf = jf.clone();
            if row_item != src_item || row_mok != 0 {
                if let Some(m) = jf.as_object_mut() {
                    if row_item != src_item {
                        m.insert("row_item".into(), Value::from(row_item));
                    }
                    if row_mok != 0 {
                        m.insert("row_mok".into(), Value::from(row_mok));
                    }
                }
            }
            o.insert("idx".into(), Value::from(serial));
            o.insert("junyong_from".into(), jf);
            let g = |k: &str| klaw_rec::text::py_str(o.get(k).unwrap_or(&Value::Null));
            let sk = klaw_rec::shard_of(&format!("{}|{}|{}", g("fam"), g("subj"), g("act")));
            if !files.contains_key(&sk) {
                let p = env.out.join("shards").join(format!("norm-{sk:02}.jsonl"));
                let f = OpenOptions::new().create(true).append(true).open(p).map_err(|e| e.to_string())?;
                files.insert(sk, BufWriter::new(f));
            }
            files.get_mut(&sk).unwrap().write_all(&pyjson::line(&n, env.style)).map_err(|e| e.to_string())?;
            n_moved += 1;
        }
    }
    for (_, mut f) in files {
        f.flush().map_err(|e| e.to_string())?;
    }
    let audit_path = env.out.join("junyong_audit.jsonl");
    if !audit.is_empty() {
        let mut f = BufWriter::new(File::create(&audit_path).map_err(|e| e.to_string())?);
        for e in audit {
            f.write_all(&pyjson::line(&Value::Object(e), env.style)).map_err(|e| e.to_string())?;
        }
        f.flush().map_err(|e| e.to_string())?;
    } else if audit_path.exists() {
        std::fs::remove_file(&audit_path).map_err(|e| e.to_string())?;
    }
    Ok(JunyongStats {
        moved: n_moved,
        edge_hits,
        edge_misses,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn subst_like_python() {
        let sb = Subst::new(&json!([["법원", "위원회"], ["법", "규칙"], ["", "x"], ["법", "영"]]));
        let mut au = vec![];
        // "법원" 이 먼저(길이), "법" 은 뒤에 "원" 이 오면 안 됨 → "법원장"의 "법원" 은 바꾸고, "법관"의 "법"은 그대로
        assert_eq!(sb.sub_str("법원장과 법관과 법", Some("t"), &mut au), "위원회장과 법관과 영");
        assert_eq!(au.len(), 2);
        assert!(ends_hangul("가\n"));
        assert!(!ends_hangul("a"));
    }

    #[test]
    fn propagate_removes_stale_junyong_audit_when_empty() {
        let dir = std::env::temp_dir().join(format!("klaw_junyong_stale_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let audit_p = dir.join("junyong_audit.jsonl");
        std::fs::write(&audit_p, "{\"stale\":true}\n").unwrap();
        let env = JunyongEnv {
            out: &dir,
            style: Style::Std,
            chains: None,
            ord_deleg: None,
            knp: None,
            cache_dir: None,
            knp_sig: "",
        };
        let moved = propagate(&[], &HashMap::new(), &HashMap::new(), &env).unwrap();
        assert_eq!(moved, 0);
        assert!(!audit_p.exists(), "치환 0건일 때 잔류 junyong_audit.jsonl 이 제거되어야 함");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_dst_includes_item_mok_subitem_units() {
        let dir = std::env::temp_dir().join(format!("klaw_junyong_units_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("000100.jsonl");
        std::fs::write(
            &p,
            concat!(
                r#"{"version":"v","sha":"s"}"#, "\n",
                r#"{"ok":true,"art":1000,"para":1,"item":1,"unit":"item","text":"1호 조건"}"#, "\n",
                r#"{"ok":true,"art":1000,"para":1,"item":1,"unit":"mok","text":"가목 조건"}"#, "\n",
                r#"{"ok":true,"art":1000,"para":1,"item":1,"unit":"subitem","text":"세목 조건"}"#, "\n",
                r#"{"ok":true,"art":1000,"para":1,"unit":"para","text":"1항 본문"}"#, "\n"
            ),
        )
        .unwrap();
        let arts: HashSet<i64> = [1000].into_iter().collect();
        let rows = load_dst(&p, &arts).unwrap().unwrap();
        assert_eq!(rows.len(), 4, "article/para 외 item/mok/subitem 도 모두 로드되어야 함 (#534)");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn select_edges_preserves_distinct_dst_mok() {
        let base = json!({
            "src": "L1", "src_art": 10000, "src_para": 1, "src_item": 0,
            "dst": "L2", "dst_art": 3000, "dst_para": 1, "dst_item": 1000,
            "subs": [["위원장", "시장"]]
        });
        let mut j1 = base.clone();
        j1["dst_mok"] = json!(1);
        let mut j2 = base;
        j2["dst_mok"] = json!(2);
        let byid: HashSet<String> = ["L1".to_string(), "L2".to_string()].into_iter().collect();
        let selected = edges(&[j1, j2], &byid).unwrap();
        assert_eq!(selected.len(), 2, "dst_mok만 다른 준용 간선이 모두 보존되어야 한다 (#586)");
        assert_eq!(selected[0]["dst_mok"], json!(1));
        assert_eq!(selected[1]["dst_mok"], json!(2));
    }

    #[test]
    fn propagate_mok_edge_only_moves_matching_mok_rows() {
        let dir = std::env::temp_dir().join(format!("klaw_junyong_mok_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sem")).unwrap();
        std::fs::create_dir_all(dir.join("shards")).unwrap();
        let row = |mok: i64, text: &str| {
            json!({
                "ok": true, "law": "L2", "art": 3000, "para": 1, "item": 1000, "mok": mok,
                "unit": "mok", "text": text,
                "ir": [{"mod": "OBL", "subj": "위원장", "obj": "", "verb": "지급하여야 한다", "conds": [], "args": [], "excs": []}]
            })
            .to_string()
        };
        std::fs::write(
            dir.join("sem").join("L2.jsonl"),
            format!(
                "{{\"version\":\"v\",\"sha\":\"s\"}}\n{}\n{}\n{}\n",
                json!({
                    "ok": true, "law": "L2", "art": 3000, "para": 1, "item": 1000, "mok": 0,
                    "unit": "item", "text": "위원장은 지급하여야 한다",
                    "ir": [{"mod": "OBL", "subj": "위원장", "obj": "", "verb": "지급하여야 한다", "conds": [], "args": [], "excs": []}]
                }),
                row(1, "위원장은 가목 금액을 지급하여야 한다"),
                row(2, "위원장은 나목 금액을 지급하여야 한다")
            ),
        )
        .unwrap();
        let src = json!({
            "id": "L1", "name": "시험법", "kind": "법률", "org": "", "level": 1,
            "articles": [{"code": 10000, "title": "", "text": "", "deleted": false,
                "paras": [{"no": 1, "text": "준용한다", "items": [], "deleted": false}]}]
        });
        let src_laws: HashMap<String, Value> = [("L1".to_string(), src)].into_iter().collect();
        let edge = json!({
            "src": "L1", "src_art": 10000, "src_para": 1, "src_item": 0,
            "dst": "L2", "dst_art": 3000, "dst_para": 1, "dst_item": 1000, "dst_mok": 1,
            "subs": [["위원장", "시장"]]
        });
        let env = JunyongEnv { out: &dir, style: Style::Std, chains: None, ord_deleg: None, knp: None, cache_dir: None, knp_sig: "" };
        let moved = propagate(&[edge], &src_laws, &HashMap::new(), &env).unwrap();
        assert_eq!(moved, 1, "목 단위 준용 규범이 실제 샤드로 1건 전파되어야 한다 (#629)");
        let shard_text: String = std::fs::read_dir(dir.join("shards"))
            .unwrap()
            .filter_map(|e| e.ok())
            .filter_map(|e| std::fs::read_to_string(e.path()).ok())
            .collect();
        assert!(shard_text.contains("시장은 가목 금액을 지급하여야 한다"), "치환된 목 규범이 샤드에 기록되어야 한다 (#629): {shard_text}");
        assert!(!shard_text.contains("나목"), "다른 목 규범이 섞이면 안 된다: {shard_text}");
        let audit_text = std::fs::read_to_string(dir.join("junyong_audit.jsonl")).unwrap();
        assert!(audit_text.contains("가목"), "{audit_text}");
        assert!(!audit_text.contains("나목"), "나목 행이 전파되면 안 된다 (#586): {audit_text}");
        assert!(audit_text.contains("\"dst_mok\": 1"), "감사 기록에 목이 남아야 한다 (#586): {audit_text}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// #639: 조·항 단위 준용(src_item=0)이 호를 `fold_items` 로 접은 조·항을 준용할 때,
    /// 접힌 줄의 호 좌표가 그대로 전파되어 유령 호가 생기면 안 된다. 원래 좌표는 `junyong_from` 에 남긴다.
    #[test]
    fn propagate_normalizes_folded_item_coordinates_to_src_units() {
        let dir = std::env::temp_dir().join(format!("klaw_junyong_units_norm_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sem")).unwrap();
        std::fs::create_dir_all(dir.join("shards")).unwrap();
        let base = |unit: &str, item: i64, mok: i64, text: &str, ir: Value| {
            json!({
                "ok": true, "law": "L2", "art": 5000, "para": 1, "item": item, "mok": mok,
                "unit": unit, "role": "main", "sent": 1, "readings": 1, "refs": [],
                "text": text, "ir": [ir]
            })
            .to_string()
        };
        let para = base(
            "para",
            0,
            0,
            "위원장은 다음 각 호의 금원을 지급하여야 한다",
            json!({"mod": "OBL", "subj": "위원장", "obj": "다음 각 호", "verb": "지급하여야 한다", "conds": [], "args": [], "excs": []}),
        );
        let item = |no: i64, np: &str| base("item", no, 0, np, json!({"mod": "ITEM", "np": np}));
        std::fs::write(
            dir.join("sem").join("L2.jsonl"),
            format!("{{\"version\":\"v\",\"sha\":\"s\"}}\n{}\n{}\n{}\n", para, item(1000, "정착지원금"), item(2000, "특별장려금")),
        )
        .unwrap();
        let src = json!({
            "id": "L1", "name": "시험법 시행령", "kind": "대통령령", "org": "", "level": 2,
            "articles": [
                {"code": 14000, "title": "", "text": "", "deleted": false,
                 "paras": [{"no": 1, "text": "「시험법」 제5조제1항을 준용한다", "items": [], "deleted": false}]}
            ]
        });
        let src_laws: HashMap<String, Value> = [("L1".to_string(), src)].into_iter().collect();
        let edge = json!({
            "src": "L1", "src_art": 14000, "src_para": 1, "src_item": 0,
            "dst": "L2", "dst_art": 5000, "dst_para": 1, "dst_item": 0, "dst_mok": 0,
            "subs": [["위원장", "시장"]]
        });
        let env = JunyongEnv { out: &dir, style: Style::Std, chains: None, ord_deleg: None, knp: None, cache_dir: None, knp_sig: "" };
        let moved = propagate(&[edge], &src_laws, &HashMap::new(), &env).unwrap();
        assert_eq!(moved, 3, "본문 1줄 + 접힌 줄 2개가 전파되어야 함");
        let mut norms: Vec<Value> = vec![];
        for e in std::fs::read_dir(dir.join("shards")).unwrap() {
            let p = e.unwrap().path();
            let body = std::fs::read_to_string(&p).unwrap();
            for line in body.lines().filter(|l| !l.trim().is_empty()) {
                norms.push(serde_json::from_str(line).unwrap());
            }
        }
        assert_eq!(norms.len(), 3, "{norms:?}");
        let zi = |n: &Value, k: &str| n.get(k).and_then(|v| v.as_i64()).unwrap_or(0);
        for n in &norms {
            assert_eq!(zi(n, "art"), 14000);
            assert_eq!(zi(n, "para"), 1);
            assert_eq!(zi(n, "item"), 0, "src_item=0 이면 피준용 호 좌표를 물려받으면 안 됨 (#639): {n}");
            assert_eq!(zi(n, "mok"), 0, "src 에 목 단위가 없으면 목 좌표를 물려받으면 안 됨 (#639): {n}");
        }
        let mut row_items: Vec<i64> = norms.iter().map(|n| zi(&n["junyong_from"], "row_item")).collect();
        row_items.sort_unstable();
        assert_eq!(row_items, vec![0, 1000, 2000], "옮긴 줄의 원래 호 좌표는 junyong_from 에 남아야 함 (#639): {norms:?}");
        assert!(norms.iter().any(|n| n["text"].as_str().unwrap_or("").contains("⟨정착지원금⟩")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn select_edges_deduplicates_reordered_subs_and_propagates_item_unit() {
        let j1 = json!({
            "src": "L1", "src_art": 10000, "src_para": 1, "src_item": 0,
            "dst": "L2", "dst_art": 3000, "dst_para": 1, "dst_item": 1000, "dst_mok": 0,
            "subs": [["위원장", "시장"], ["법원", "위원회"]]
        });
        let j2 = json!({
            "src": "L1", "src_art": 10000, "src_para": 1, "src_item": 0,
            "dst": "L2", "dst_art": 3000, "dst_para": 1, "dst_item": 1000, "dst_mok": 0,
            "subs": [["법원", "위원회"], ["위원장", "시장"]]
        });
        let byid: HashSet<String> = ["L1".to_string(), "L2".to_string()].into_iter().collect();
        let selected = edges(&[j1, j2], &byid).unwrap();
        assert_eq!(selected.len(), 1, "치환쌍 순서만 다른 준용 간선은 하나로 중복 제거되어야 한다 (#629)");

        // 호(item) 단위 준용에서 sent/role 없는 analyze_item 행도 규범으로 전파되어야 한다
        let dir = std::env::temp_dir().join(format!("klaw_junyong_item_629_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sem")).unwrap();
        std::fs::create_dir_all(dir.join("shards")).unwrap();
        std::fs::write(
            dir.join("sem").join("L2.jsonl"),
            format!(
                "{{\"version\":\"v\",\"sha\":\"s\"}}\n{}\n",
                json!({
                    "ok": true, "law": "L2", "art": 3000, "para": 1, "item": 1000, "mok": 0,
                    "unit": "item", "text": "위원장은 서류를 제출하여야 한다",
                    "ir": [{"mod": "OBL", "subj": "위원장", "obj": "서류", "verb": "제출하여야 한다", "conds": [], "args": [], "excs": []}]
                })
            ),
        )
        .unwrap();
        let src = json!({
            "id": "L1", "name": "시험법", "kind": "법률", "org": "", "level": 1,
            "articles": [{"code": 10000, "title": "", "text": "", "deleted": false,
                "paras": [{"no": 1, "text": "준용한다", "items": [], "deleted": false}]}]
        });
        let src_laws: HashMap<String, Value> = [("L1".to_string(), src)].into_iter().collect();
        let env = JunyongEnv { out: &dir, style: Style::Std, chains: None, ord_deleg: None, knp: None, cache_dir: None, knp_sig: "" };
        let moved = propagate(&selected, &src_laws, &HashMap::new(), &env).unwrap();
        assert_eq!(moved, 1, "호 단위 준용 규범이 1건 전파되어야 한다 (#629)");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn select_edges_preserves_distinct_items_and_subs_in_same_para() {
        let j1 = json!({
            "src": "L1", "src_art": 10000, "src_para": 1, "src_item": 1000,
            "dst": "L2", "dst_art": 3000, "dst_para": 0, "dst_item": 0,
            "subs": [["위원장", "시장"]]
        });
        let j2 = json!({
            "src": "L1", "src_art": 10000, "src_para": 1, "src_item": 2000,
            "dst": "L2", "dst_art": 3000, "dst_para": 0, "dst_item": 0,
            "subs": [["위원장", "군수"]]
        });
        let mut byid = HashSet::new();
        byid.insert("L1".to_string());
        byid.insert("L2".to_string());
        let selected = edges(&[j1, j2], &byid).unwrap();
        assert_eq!(selected.len(), 2, "같은 조·항의 서로 다른 호(src_item)/치환(subs) 준용 간선이 모두 보존되어야 한다");
    }

    #[test]
    fn subst_matches_middle_dot_variants_equivalently() {
        // #633: 치환표의 'ㆍ'(U+318D)와 IR/본문의 '·'(U+00B7) 변이가 서로 매칭되어야 한다
        let sub_a = Subst::new(&json!([["시ㆍ도지사", "시장ㆍ군수"]]));
        let mut audit = vec![];
        assert_eq!(sub_a.sub_str("시·도지사는 신고하여야 한다.", Some("text"), &mut audit), "시장ㆍ군수는 신고하여야 한다.");
        assert_eq!(audit.len(), 1);

        let sub_b = Subst::new(&json!([["시·도지사", "시장·군수"]]));
        let mut audit2 = vec![];
        assert_eq!(sub_b.sub_str("시ㆍ도지사는 신고하여야 한다.", Some("text"), &mut audit2), "시장·군수는 신고하여야 한다.");
        assert_eq!(audit2.len(), 1);
    }

    fn write_sem_for_law(sem_dir: &Path, law: &Value) {
        fs::create_dir_all(sem_dir).unwrap();
        let lid = law["id"].as_str().unwrap();
        let rows = crate::sem::sem_law(law).unwrap();
        let mut f = BufWriter::new(File::create(sem_dir.join(format!("{lid}.jsonl"))).unwrap());
        writeln!(f, "{{\"_meta\":true}}").unwrap();
        for r in rows {
            f.write_all(&pyjson::line(&r, Style::Orjson)).unwrap();
        }
        f.flush().unwrap();
    }

    fn collect_dir_bytes(dir: &Path) -> BTreeMap<String, Vec<u8>> {
        let mut out = BTreeMap::new();
        if let Ok(rd) = fs::read_dir(dir) {
            for ent in rd.flatten() {
                if ent.path().is_file() {
                    let nm = ent.file_name().to_string_lossy().into_owned();
                    out.insert(nm, fs::read(ent.path()).unwrap());
                }
            }
        }
        out
    }

    #[test]
    fn propagate_cache_tracks_scc_dst_sem_expiry_and_renumbers_serials_zero_diff() {
        let root = std::env::temp_dir().join(format!("klaw_junyong_incr_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let cache_dir = root.join("jy_cache");

        let mk_law = |id: &str, name: &str, text: &str| -> Value {
            json!({
                "id": id,
                "sha256": format!("sha_{id}_{}", text.len()),
                "name": name,
                "kind": "법률",
                "effective": "20260101",
                "org": "행정안전부",
                "articles": [
                    {"code": 1000, "title": "의무", "text": text, "deleted": false, "paras": []}
                ]
            })
        };

        let dst1 = mk_law("000100", "피준용갑법", "제1조(의무) 장관은 기록을 3년간 보존하여야 한다.");
        let dst2 = mk_law("000200", "피준용을법", "제1조(의무) 시장은 실적을 매년 보고하여야 한다.");
        let src1 = mk_law("000300", "호출병법", "제1조(준용) 피준용갑법 제1조를 준용한다.");
        let src2 = mk_law("000400", "호출정법", "제1조(준용) 피준용을법 제1조를 준용한다.");

        let raw_jy = vec![
            json!({"src": "000300", "src_art": 1000, "src_para": 0, "dst": "000100", "dst_art": 1000, "dst_para": 0, "subs": [["장관", "위원장"]]}),
            json!({"src": "000400", "src_art": 1000, "src_para": 0, "dst": "000200", "dst_art": 1000, "dst_para": 0, "subs": [["시장", "구청장"]]}),
        ];
        let byid: HashSet<String> = ["000100", "000200", "000300", "000400"].into_iter().map(String::from).collect();
        let ed1 = edges(&raw_jy, &byid).unwrap();

        let mut src_laws = HashMap::new();
        src_laws.insert("000300".into(), src1.clone());
        src_laws.insert("000400".into(), src2.clone());

        let run_in = |tag: &str, laws: &[&Value], ed: &[Value], srcs: &HashMap<String, Value>, exp: &HashMap<String, Vec<klaw_rec::rec::ExpRow>>, cdir: Option<&Path>| -> (PathBuf, JunyongStats) {
            let d = root.join(tag);
            fs::create_dir_all(d.join("shards")).unwrap();
            for l in laws {
                write_sem_for_law(&d.join("sem"), l);
            }
            let env = JunyongEnv {
                out: &d,
                style: Style::Orjson,
                chains: None,
                ord_deleg: None,
                knp: None,
                cache_dir: cdir,
                knp_sig: "none",
            };
            let st = propagate_with_stats(ed, srcs, exp, &env).unwrap();
            (d, st)
        };

        let empty_exp = HashMap::new();
        let (d_clean1, st_c1) = run_in("clean1", &[&dst1, &dst2], &ed1, &src_laws, &empty_exp, None);
        assert!(st_c1.moved >= 2);
        let (_, st_w1) = run_in("warm1", &[&dst1, &dst2], &ed1, &src_laws, &empty_exp, Some(&cache_dir));
        assert_eq!((st_w1.edge_hits, st_w1.edge_misses), (0, 2));

        // 1) 무변경 재실행: 2개 간선 모두 캐시 히트 + 샤드·감사 파일 바이트 0-Diff
        let (d_hit1, st_h1) = run_in("hit1", &[&dst1, &dst2], &ed1, &src_laws, &empty_exp, Some(&cache_dir));
        assert_eq!((st_h1.edge_hits, st_h1.edge_misses), (2, 0));
        assert_eq!(collect_dir_bytes(&d_clean1.join("shards")), collect_dir_bytes(&d_hit1.join("shards")));
        assert_eq!(fs::read(d_clean1.join("junyong_audit.jsonl")).unwrap(), fs::read(d_hit1.join("junyong_audit.jsonl")).unwrap());

        // 2) 1-hop dst sem 변이(dst1 본문 수정) + 앞번호 새 간선 추가로 serial 이 밀리는 상황에서도
        //    미변경 간선(000400 -> 000200)은 캐시 적중하고 serial 이 클린 실행과 바이트 0-Diff 로 재부여됨
        let dst1_v2 = mk_law("000100", "피준용갑법", "제1조(의무) 장관은 기록을 5년간 보존하여야 한다.");
        let src0_new = mk_law("000050", "선두신설법", "제1조(준용) 피준용을법 제1조를 준용한다.");
        let mut srcs2 = src_laws.clone();
        srcs2.insert("000050".into(), src0_new);
        let mut byid2 = byid.clone();
        byid2.insert("000050".into());
        let mut raw_jy2 = raw_jy.clone();
        raw_jy2.push(json!({"src": "000050", "src_art": 1000, "src_para": 0, "dst": "000200", "dst_art": 1000, "dst_para": 0, "subs": [["시장", "도지사"]]}));
        let ed2 = edges(&raw_jy2, &byid2).unwrap();

        let (d_clean2, _) = run_in("clean2", &[&dst1_v2, &dst2], &ed2, &srcs2, &empty_exp, None);
        let (d_inc2, st_i2) = run_in("inc2", &[&dst1_v2, &dst2], &ed2, &srcs2, &empty_exp, Some(&cache_dir));
        assert_eq!(st_i2.edge_hits, 1, "미변경 간선 000400->000200 1개는 캐시 히트해야 함");
        assert_eq!(st_i2.edge_misses, 2, "신설 선두 간선 + dst1 변경 간선 2개만 재계산");
        assert_eq!(collect_dir_bytes(&d_clean2.join("shards")), collect_dir_bytes(&d_inc2.join("shards")));
        assert_eq!(fs::read(d_clean2.join("junyong_audit.jsonl")).unwrap(), fs::read(d_inc2.join("junyong_audit.jsonl")).unwrap());

        // 3) dst_expired 변이 및 전역 Tarjan 순환 고리 생성 시에도 0-Diff 보장
        let mut exp3 = HashMap::new();
        exp3.insert("000200".into(), vec![(1000, 0, 0, [2024, 12, 31], true)]);
        let mut raw_jy3 = raw_jy2.clone();
        raw_jy3.push(json!({"src": "000100", "src_art": 1000, "src_para": 0, "dst": "000300", "dst_art": 1000, "dst_para": 0, "subs": [["위원장", "장관"]]}));
        let ed3 = edges(&raw_jy3, &byid2).unwrap();
        assert_eq!(ed3.len(), 2);

        let (d_clean3, _) = run_in("clean3", &[&dst1_v2, &dst2], &ed3, &srcs2, &exp3, None);
        let (d_inc3, st_i3) = run_in("inc3", &[&dst1_v2, &dst2], &ed3, &srcs2, &exp3, Some(&cache_dir));
        assert_eq!(st_i3.edge_misses, 2, "dst_expired 변경이 감지되어 두 간선 모두 무효화되어야 함 (0-FN)");
        assert_eq!(collect_dir_bytes(&d_clean3.join("shards")), collect_dir_bytes(&d_inc3.join("shards")));

        let _ = fs::remove_dir_all(&root);
    }
}

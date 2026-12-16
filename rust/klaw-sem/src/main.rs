//! klaw-sem: 문장층 단계 실행기.
//!
//!   klaw-sem run --laws LAWS.jsonl --out OUT (--version V | --ksem-dir DIR) [--refs REFS.jsonl | --chains CHAINS.json]
//!                [--junyong JUNYONG.jsonl] [--knp KNP.jsonl] [--json orjson|std] [--jobs N] [--window N]
//!                [--coverage FILE] [--typing FILE] [--report FILE] [--chains-out FILE] [--knp-collect FILE]
//!                [--kiwi-model DIR] [--kiwi-lib FILE] [--knp-templates FILE] [--knp-keep IDS.json]
//!                [--penalty FILE] [--penalty-stats FILE] [--ord-deleg-only]
//!                [--rec-ver JSON [--rec-todo IDS.json] [--rec-todo-out FILE]]
//!   klaw-sem ord-deleg --laws LAWS.jsonl --out OUT
//!   klaw-sem chains --laws LAWS.jsonl --refs REFS.jsonl [--out FILE]
//!   klaw-sem penalty --laws LAWS.jsonl --sem-dir DIR [--out FILE] [--stats FILE] [--jobs N]
//!   klaw-sem version --ksem-dir DIR

use indexmap::IndexMap;
use klaw_sem::chains::{delegation_chains, LawBrief};
use klaw_sem::pyjson::{self, Style};
use klaw_sem::sem::{self, Env, WorkOut};
use klaw_sem::total::{coverage, Counter, Total};
use klaw_sem::{junyong, penalty};
use rayon::prelude::*;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};

const USAGE: &str = "usage: klaw-sem run|ord-deleg|chains|penalty|version ... (src/main.rs 머리말 참고)";

fn die(msg: &str) -> ! {
    eprintln!("klaw-sem: {msg}");
    std::process::exit(2)
}

fn opts(args: &[String]) -> HashMap<String, String> {
    let mut o = HashMap::new();
    let mut i = 0;
    while i < args.len() {
        let k = args[i].strip_prefix("--").unwrap_or_else(|| die(USAGE)).to_string();
        if k == "ord-deleg-only" {
            o.insert(k, String::new());
            i += 1;
            continue;
        }
        let v = args.get(i + 1).cloned().unwrap_or_else(|| die(USAGE));
        o.insert(k, v);
        i += 2;
    }
    o
}

/// 법령 JSONL 의 줄을 하나씩: `klaw-xml parse` 의 `{"file","law","err"}` 줄이면 law 를 꺼낸다(law 가 없으면 건너뜀).
fn for_each_law(path: &str, mut f: impl FnMut(Value) -> bool) {
    let rd = BufReader::new(File::open(path).unwrap_or_else(|e| die(&format!("laws {path}: {e}"))));
    for l in rd.lines() {
        let l = l.expect("read laws");
        if l.trim().is_empty() {
            continue;
        }
        let v: Value = serde_json::from_str(&l).unwrap_or_else(|e| die(&format!("law json: {e}")));
        let law = if v.get("file").is_some() && v.get("law").is_some() && v.get("articles").is_none() {
            match v.get("law") {
                Some(Value::Null) | None => continue,
                Some(x) => x.clone(),
            }
        } else {
            v
        };
        if !f(law) {
            break;
        }
    }
}

fn is_ctx(l: &Value) -> bool {
    klaw_rec::util::truthy(l.get("context"))
}

fn brief(l: &Value) -> LawBrief {
    let os = |k: &str| l.get(k).and_then(|v| v.as_str()).map(|s| s.to_string());
    LawBrief { id: klaw_rec::text::py_str(l.get("id").unwrap_or(&Value::Null)), name: os("name"), kind: os("kind"), context: is_ctx(l) }
}

fn read_briefs(path: &str) -> Vec<LawBrief> {
    let mut v = vec![];
    for_each_law(path, |l| {
        v.push(brief(&l));
        true
    });
    v
}

fn ref_pairs(path: &str) -> impl Iterator<Item = (Option<String>, Option<String>)> {
    let rd = BufReader::new(File::open(path).unwrap_or_else(|e| die(&format!("refs {path}: {e}"))));
    rd.lines().filter_map(|l| {
        let l = l.expect("read refs");
        if l.trim().is_empty() {
            return None;
        }
        let v: Value = serde_json::from_str(&l).expect("ref json");
        let g = |k: &str| match v.get(k) {
            Some(Value::String(s)) => Some(s.clone()),
            _ => None,
        };
        Some((g("src"), g("dst")))
    })
}

fn read_jsonl(path: &str) -> Vec<Value> {
    let rd = BufReader::new(File::open(path).unwrap_or_else(|e| die(&format!("{path}: {e}"))));
    rd.lines().filter_map(|l| {
        let l = l.expect("read");
        if l.trim().is_empty() { None } else { Some(serde_json::from_str(&l).expect("json")) }
    }).collect()
}

fn write_file(path: &str, b: &[u8]) {
    std::fs::write(path, b).unwrap_or_else(|e| die(&format!("{path}: {e}")));
}

fn threads(o: &HashMap<String, String>) -> usize {
    let jobs: usize = o.get("jobs").map(|x| x.parse().unwrap_or_else(|_| die("--jobs N"))).unwrap_or(0);
    if jobs > 0 { jobs } else { std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4) }
}

/// 법령 순서대로 penalty_targets 를 돌려 (행, 집계) 를 쓴다
fn run_penalty(briefs: &[LawBrief], sem_dir: &Path, window: usize, rows_out: Option<&str>, stats_out: Option<&str>) -> (usize, Value) {
    let mut out: Option<BufWriter<File>> = rows_out.map(|p| BufWriter::new(File::create(p).unwrap_or_else(|e| die(&format!("{p}: {e}")))));
    let mut st = Counter::default();
    let mut n = 0;
    let todo: Vec<&LawBrief> = briefs.iter().filter(|l| !l.context).collect();
    for chunk in todo.chunks(window.max(1)) {
        let res: Vec<_> = chunk
            .par_iter()
            .map(|l| {
                let id = json!(l.id);
                let name = l.name.as_ref().map(|s| json!(s)).unwrap_or(Value::Null);
                penalty::law_targets(&sem_dir.join(format!("{}.jsonl", l.id)), &id, &name)
            })
            .collect();
        for r in res {
            let (rows, c) = r.unwrap_or_else(|e| die(&format!("penalty_targets: {e}")));
            for (k, v) in c.m.values() {
                st.add(k, *v);
            }
            for row in rows {
                n += 1;
                if let Some(f) = out.as_mut() {
                    f.write_all(&pyjson::line(&row, Style::Std)).unwrap();
                }
            }
        }
    }
    if let Some(mut f) = out {
        f.flush().unwrap();
    }
    let stats = Value::Object(st.m.values().map(|(k, v)| (klaw_sem::total::key_str(k), json!(v))).collect());
    if let Some(p) = stats_out {
        write_file(p, pyjson::std_string(&stats).as_bytes());
    }
    (n, stats)
}

fn write_ord_deleg(laws_path: &str, out: &Path) -> PathBuf {
    std::fs::create_dir_all(out).unwrap_or_else(|e| die(&format!("{}: {e}", out.display())));
    let mut ord_rows: Vec<(String, i64, i64, Value)> = Vec::new();
    for_each_law(laws_path, |l| {
        if let Ok(mut rs) = klaw_rec::rec::extract_ord_deleg_law(&l) {
            ord_rows.append(&mut rs);
        }
        true
    });
    ord_rows.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
    let ord_out = out.join("ordinance_delegations.jsonl");
    {
        let mut ow = BufWriter::new(File::create(&ord_out).unwrap_or_else(|e| die(&format!("{}: {e}", ord_out.display()))));
        for (_, _, _, v) in &ord_rows {
            ow.write_all(&pyjson::line(v, Style::Std)).expect("ord_deleg write");
        }
        ow.flush().expect("ord_deleg flush");
    }
    ord_out
}

fn cmd_run(o: HashMap<String, String>) {
    let laws_path = o.get("laws").unwrap_or_else(|| die("--laws")).clone();
    let out = PathBuf::from(o.get("out").unwrap_or_else(|| die("--out")));
    if o.contains_key("ord-deleg-only") {
        let _ = write_ord_deleg(&laws_path, &out);
        return;
    }
    let version = match (o.get("version"), o.get("ksem-dir")) {
        (Some(v), _) => v.clone(),
        (None, Some(d)) => klaw_sem::version_from_dir(Path::new(d)).unwrap_or_else(|e| die(&format!("ksem-dir: {e}"))),
        _ => die("--version 이나 --ksem-dir 이 필요합니다"),
    };
    let style = match o.get("json").map(|s| s.as_str()) {
        None | Some("orjson") => Style::Orjson,
        Some("std") => Style::Std,
        _ => die("--json orjson|std"),
    };
    let nthreads = threads(&o);
    rayon::ThreadPoolBuilder::new().num_threads(nthreads).build_global().ok();
    let window: usize = o.get("window").map(|x| x.parse().unwrap()).unwrap_or(nthreads * 4);
    let t0 = std::time::Instant::now();

    // 1. 법령 요약과 위임 사슬 (문맥 전용 법령 포함)
    let briefs = read_briefs(&laws_path);
    let chains: Map<String, Value> = if let Some(p) = o.get("chains") {
        match serde_json::from_reader(BufReader::new(File::open(p).expect("chains"))).expect("chains json") {
            Value::Object(m) => m,
            _ => die("chains must be a JSON object"),
        }
    } else if let Some(p) = o.get("refs") {
        delegation_chains(&briefs, ref_pairs(p))
    } else {
        Map::new()
    };
    if let Some(p) = o.get("chains-out") {
        write_file(p, pyjson::std_string(&Value::Object(chains.clone())).as_bytes());
    }
    // 법령별 레코드 캐시(#180, 파이썬 run_sem 과 같은 sem/_rec/<법령>.pkl 과 색인 sem/_rec_index.pkl). --rec-ver 를 주면 켠다.
    // 다시 분석할 법령(todo)은 실행 머리에서 정한다(색인이 맞고 레코드 파일과 sem 캐시가 있으면 재사용, volatile 은 늘 todo).
    // --rec-todo 를 주면 그 목록을 쓴다(두 번 도는 경우 첫 실행이 --rec-todo-out 으로 남긴 것). --knp-collect 실행은 쓰지 않는다.
    let sem_dir = out.join("sem");
    let rec_dir = sem_dir.join("_rec");
    let rec_index_path = sem_dir.join("_rec_index.pkl");
    let rec_ver = o.get("rec-ver").map(|s| klaw_rec::recpkl::ver_of(s).unwrap_or_else(|e| die(&e)));
    let rec_opt_sig = {
        use sha2::{Digest, Sha256};
        let mut h = Sha256::new();
        h.update(b"ver=");
        h.update(version.as_bytes());
        h.update(b"\nknp=");
        if let Some(p) = o.get("knp") {
            h.update(p.as_bytes());
            if let Ok(bytes) = std::fs::read(p) {
                h.update(b":");
                h.update(Sha256::digest(&bytes));
            }
        }
        h.update(b"\nkiwi-model=");
        if let Some(p) = o.get("kiwi-model") {
            h.update(p.as_bytes());
        }
        h.update(b"\nkiwi-lib=");
        if let Some(p) = o.get("kiwi-lib") {
            h.update(p.as_bytes());
        }
        h.update(b"\nknp-collect=");
        h.update(if o.contains_key("knp-collect") { b"1" } else { b"0" });
        h.update(b"\nord-deleg=");
        if let Some(extra) = o.get("ord-deleg") {
            h.update(extra.as_bytes());
        }
        let d = h.finalize();
        format!("{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}", d[0], d[1], d[2], d[3], d[4], d[5], d[6], d[7])
    };
    let mut rec_todo: HashSet<String> = HashSet::new();
    let mut rec_meta: HashMap<String, (klaw_rec::recpkl::P, klaw_rec::recpkl::P, klaw_rec::recpkl::P)> = HashMap::new(); // volatile 이 아닌 todo → (sha, csig, sig)
    let mut rec_drop: Vec<String> = Vec::new();
    let ord_out = write_ord_deleg(&laws_path, &out);
    let ord_csv = match o.get("ord-deleg") {
        Some(extra) if !extra.is_empty() => format!("{},{}", ord_out.display(), extra),
        _ => ord_out.display().to_string(),
    };
    let ord_deleg: Option<std::sync::Arc<klaw_rec::rec::OrdDeleg>> =
        klaw_rec::rec::load_ord_deleg(&ord_csv).unwrap_or_else(|e| die(&e)).map(std::sync::Arc::new);

    let mut rec_index = None;
    if let Some(ver) = &rec_ver {
        std::fs::create_dir_all(&rec_dir).expect("rec dir");
        let old = sem_dir.join("_rec_cache.pkl"); // 옛 단일 파일은 옮기지 않고 지운다(#186)
        if old.exists() && !o.contains_key("knp-collect") {
            std::fs::remove_file(&old).unwrap_or_else(|e| die(&format!("{}: {e}", old.display())));
        }
        let idx = klaw_rec::recpkl::Index::load(&rec_index_path, ver);
        let given: Option<HashSet<String>> = o.get("rec-todo").map(|p| {
            serde_json::from_reader(BufReader::new(File::open(p).unwrap_or_else(|e| die(&format!("rec-todo: {e}"))))).expect("rec-todo json")
        });
        let mut order: Vec<String> = vec![];
        for_each_law(&laws_path, |l| {
            if is_ctx(&l) {
                return true;
            }
            let lid = klaw_rec::text::py_str(l.get("id").unwrap_or(&Value::Null));
            let vol = sem::volatile(&l);
            let sha = klaw_rec::recpkl::P::from_json(l.get("sha256").unwrap_or(&Value::Null));
            let cs = klaw_rec::recpkl::ctx_sig(&l, Some(&chains), ord_deleg.as_ref()).unwrap_or_else(|e| die(&format!("law_ctx {lid}: {e}")));
            let sig = klaw_rec::recpkl::P::Str(format!("{}|opt:{rec_opt_sig}", sem::law_input_sig(&l)));
            let is_todo = match &given {
                Some(g) => g.contains(&lid),
                None => {
                    let hit = !vol
                        && idx.map.get(&lid) == Some(&klaw_rec::recpkl::P::Tuple(vec![sha.clone(), cs.clone(), sig.clone()]))
                        && klaw_rec::recpkl::rec_path(&rec_dir, &lid).exists()
                        && sem_dir.join(format!("{lid}.jsonl")).exists();
                    !hit
                }
            };
            if is_todo {
                if !vol {
                    rec_meta.insert(lid.clone(), (sha, cs, sig));
                } else if idx.map.contains_key(&lid) {
                    rec_drop.push(lid.clone());
                }
                order.push(lid.clone());
                rec_todo.insert(lid);
            }
            true
        });
        if let Some(p) = o.get("rec-todo-out") {
            write_file(p, pyjson::std_string(&json!(order)).as_bytes());
        }
        rec_index = Some(idx);
    }
    let knp = o.get("knp").map(|p| klaw_rec::read_knp(Path::new(p)).unwrap_or_else(|e| die(&format!("knp: {e}"))));
    // --kiwi-model (klaw-knp): 표 없이 명사구 층을 그 자리에서 분석. --knp-templates 는 분석한 글의 템플릿(_knp_cache.pkl 용)
    let mut knp = knp.or_else(|| klaw_rec::live_knp(&o).unwrap_or_else(|e| die(&e)));
    // 템플릿은 다시 분석하는 법령에서 부른 글만(파이썬은 레코드 캐시를 쓰는 법령에서 analyze 를 부르지 않는다)
    if rec_ver.is_some() {
        if let Some(lv) = knp.as_mut().and_then(|k| k.live.as_mut()) {
            if lv.keep.is_none() {
                lv.keep = Some(rec_todo.clone());
            }
        }
    }
    // --knp-collect (통합용): 명사구 표를 보지 않고 law_records 가 knp.analyze 를 부를 주어 글(run_sem 과 준용 치환 뒤)을 모은다.
    // 이때 레코드·coverage 의 명사구 칸은 층이 꺼진 것처럼 나오므로, 부르는 쪽은 표를 만든 뒤 --knp 로 다시 돌린다.
    if o.contains_key("knp-collect") {
        klaw_rec::rec::KNP_COLLECT.set(Default::default()).unwrap();
    }

    // 2. run_sem: 법령마다 sem 캐시·분석·레코드, 부모는 법령 순서로 합친다
    let sd = out.join("shards");
    std::fs::create_dir_all(&sem_dir).expect("sem dir");
    std::fs::create_dir_all(&sd).expect("shards dir");
    for e in std::fs::read_dir(&sd).unwrap().flatten() {
        if e.path().extension().map(|x| x == "jsonl").unwrap_or(false) {
            std::fs::remove_file(e.path()).unwrap();
        }
    }
    let rec_out = match &rec_ver {
        Some(ver) if !o.contains_key("knp-collect") => Some(sem::RecOut { dir: &rec_dir, ver, todo: &rec_todo }),
        _ => None,
    };
    let writing_rec = rec_out.is_some();
    let env = Env { sem_dir: &sem_dir, version: &version, style, chains: Some(&chains), knp: knp.as_ref(), ord_deleg: ord_deleg.as_ref(), rec: rec_out };
    let mut files: HashMap<(&'static str, u32), BufWriter<File>> = HashMap::new();
    let mut total = Total::default();
    let mut errors: IndexMap<String, String> = IndexMap::new();
    let (mut cached_n, mut n_laws, mut n_typing) = (0u64, 0u64, 0u64);
    let mut typing_out: Option<BufWriter<File>> = o.get("typing").map(|p| BufWriter::new(File::create(p).expect("typing")));
    let mut batch: Vec<Value> = Vec::with_capacity(window);
    let mut flush = |batch: &mut Vec<Value>| {
        let res: Vec<WorkOut> = batch.par_iter().map(|l| sem::worker(l, &env)).collect();
        for (l, w) in batch.iter().zip(res) {
            n_laws += 1;
            let lid = klaw_rec::text::py_str(l.get("id").unwrap_or(&Value::Null));
            if let Some(e) = w.err {
                errors.insert(lid, e);
                continue;
            }
            cached_n += w.cached as u64;
            total.absorb(w.st.as_ref().unwrap()).unwrap_or_else(|e| die(&e));
            for (nm, nx) in w.expired {
                if nx > 0 {
                    *total.expired.entry(nm.to_string()).or_insert(0) += nx;
                }
            }
            for (kind, n, b) in w.shard_lines {
                let f = files.entry((kind, n)).or_insert_with(|| BufWriter::new(File::create(sd.join(format!("{kind}-{n:02}.jsonl"))).expect("shard")));
                f.write_all(&b).unwrap();
            }
            for t in w.typing {
                n_typing += 1;
                if let Some(f) = typing_out.as_mut() {
                    f.write_all(&pyjson::line(&t, Style::Std)).unwrap();
                }
            }
        }
        batch.clear();
    };
    for_each_law(&laws_path, |l| {
        if !is_ctx(&l) {
            batch.push(l);
            if batch.len() >= window {
                flush(&mut batch);
            }
        }
        true
    });
    flush(&mut batch);
    drop(flush);
    for (_, mut f) in files {
        f.flush().unwrap();
    }
    if let Some(mut f) = typing_out {
        f.flush().unwrap();
    }
    let t_sem = t0.elapsed().as_secs_f64();
    // 레코드 캐시 색인: 다시 분석해 성공한 volatile 아닌 법령만 넣고, 실패한 법령의 구버전 레코드 캐시·색인은 즉시 제거한다 (#490)
    if let (true, Some(mut idx)) = (writing_rec, rec_index.take()) {
        let mut dirty = false;
        for lid in rec_drop.drain(..) {
            let _ = std::fs::remove_file(klaw_rec::recpkl::rec_path(&rec_dir, &lid));
            if idx.map.shift_remove(&lid).is_some() {
                dirty = true;
            }
        }
        for (lid, (sha, cs, sig)) in rec_meta.drain() {
            if !errors.contains_key(&lid) {
                idx.map.insert(lid, klaw_rec::recpkl::P::Tuple(vec![sha, cs, sig]));
                dirty = true;
            } else {
                let _ = std::fs::remove_file(klaw_rec::recpkl::rec_path(&rec_dir, &lid));
                if idx.map.shift_remove(&lid).is_some() {
                    dirty = true;
                }
            }
        }
        for lid in errors.keys() {
            let _ = std::fs::remove_file(klaw_rec::recpkl::rec_path(&rec_dir, lid));
            if idx.map.shift_remove(lid).is_some() {
                dirty = true;
            }
        }
        if dirty {
            idx.save(&rec_index_path).unwrap_or_else(|e| die(&format!("rec index: {e}")));
        }
    }
    // 템플릿은 run_sem 이 끝날 때까지 것만(파이썬은 준용 옮기기 전에 _knp_cache.pkl 을 쓴다)
    if let (Some(p), Some(k)) = (o.get("knp-templates"), knp.as_ref()) {
        k.write_templates(Path::new(p)).unwrap_or_else(|e| die(&format!("knp-templates: {e}")));
    }

    // 3. propagate_junyong (법령 단위 오류가 없을 때만 수행하고, 오류가 있으면 coverage·report 기록 후 실패 종료)
    let mut n_moved = 0u64;
    if errors.is_empty() {
        if let Some(jp) = o.get("junyong") {
            let jy = read_jsonl(jp);
            let byid: HashSet<String> = briefs.iter().filter(|l| !l.context).map(|l| l.id.clone()).collect();
            let edges = junyong::edges(&jy, &byid).unwrap_or_else(|e| die(&format!("junyong: {e}")));
            drop(jy);
            let need_src: HashSet<String> = edges.iter().filter_map(|j| j.get("src").and_then(|v| v.as_str()).map(|s| s.to_string())).collect();
            let need_dst: HashSet<String> = edges.iter().filter_map(|j| j.get("dst").and_then(|v| v.as_str()).map(|s| s.to_string())).collect();
            let mut src_laws: HashMap<String, Value> = HashMap::new();
            let mut dst_expired: HashMap<String, Vec<klaw_rec::rec::ExpRow>> = HashMap::new();
            if !need_src.is_empty() || !need_dst.is_empty() {
                for_each_law(&laws_path, |l| {
                    if !is_ctx(&l) {
                        let id = klaw_rec::text::py_str(l.get("id").unwrap_or(&Value::Null));
                        if need_dst.contains(&id) {
                            let exp = klaw_rec::rec::parse_expired(l.get("expired"));
                            if !exp.is_empty() {
                                dst_expired.insert(id.clone(), exp);
                            }
                        }
                        if need_src.contains(&id) {
                            src_laws.insert(id, l);
                        }
                    }
                    true
                });
            }
            let jenv = junyong::JunyongEnv {
                out: &out,
                style,
                chains: Some(&chains),
                ord_deleg: ord_deleg.as_ref(),
                knp: knp.as_ref(),
            };
            n_moved = junyong::propagate(&edges, &src_laws, &dst_expired, &jenv).unwrap_or_else(|e| die(&format!("propagate_junyong: {e}")));
        } else {
            let stale_audit = out.join("junyong_audit.jsonl");
            if stale_audit.exists() {
                let _ = std::fs::remove_file(&stale_audit);
            }
        }
    }

    // 4. coverage
    let rep = coverage(&total, &errors, &version, knp.is_some()).unwrap_or_else(|e| die(&e));
    if let Some(p) = o.get("coverage") {
        write_file(p, &pyjson::indent1(&rep));
    }

    // 5. penalty_targets (norm_checks 단계가 쓰는 것; 법령 단위 오류가 있으면 건너뛰어 잔존 캐시 참조 크래시를 막고 exit(1)로 진단 종료)
    let mut pen = Value::Null;
    if errors.is_empty() && (o.contains_key("penalty") || o.contains_key("penalty-stats")) {
        let (n, st) = run_penalty(&briefs, &sem_dir, window, o.get("penalty").map(|s| s.as_str()), o.get("penalty-stats").map(|s| s.as_str()));
        pen = json!({"rows": n, "stats": st});
    }
    let report = json!({"laws": n_laws, "cached": cached_n, "errors": errors.len(), "typing": n_typing, "junyong_moved": n_moved,
                        "units": rep["units"], "parsed": rep["parsed"], "penalty": pen, "sem_seconds": (t_sem * 1000.0).round() / 1000.0});
    if let Some(p) = o.get("knp-collect") {
        let mut v: Vec<String> = klaw_rec::rec::KNP_COLLECT.get().unwrap().lock().unwrap().drain().collect();
        v.sort();
        let body: String = v.iter().map(|t| pyjson::std_string(&Value::String(t.clone())) + "\n").collect();
        write_file(p, body.as_bytes());
    }
    if let Some(p) = o.get("report") {
        write_file(p, pyjson::std_string(&report).as_bytes());
    }
    eprintln!("klaw-sem: {}", pyjson::std_string(&report));
    if !errors.is_empty() {
        let sample: Vec<String> = errors
            .iter()
            .take(10)
            .map(|(lid, err)| format!("{lid}: {err}"))
            .collect();
        eprintln!(
            "klaw-sem: {}개 법령 후처리 실패 (표본 {}건): {}",
            errors.len(),
            sample.len(),
            sample.join("; ")
        );
        std::process::exit(1);
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cmd = args.first().cloned().unwrap_or_else(|| die(USAGE));
    let o = opts(&args[1..]);
    match cmd.as_str() {
        "run" => cmd_run(o),
        "ord-deleg" => {
            let laws_path = o.get("laws").unwrap_or_else(|| die("--laws"));
            let out = PathBuf::from(o.get("out").unwrap_or_else(|| die("--out")));
            let _ = write_ord_deleg(laws_path, &out);
        }
        "chains" => {
            let briefs = read_briefs(o.get("laws").unwrap_or_else(|| die("--laws")));
            let ch = delegation_chains(&briefs, ref_pairs(o.get("refs").unwrap_or_else(|| die("--refs"))));
            let s = pyjson::std_string(&Value::Object(ch));
            match o.get("out") {
                Some(p) => write_file(p, s.as_bytes()),
                None => println!("{s}"),
            }
        }
        "penalty" => {
            let nthreads = threads(&o);
            rayon::ThreadPoolBuilder::new().num_threads(nthreads).build_global().ok();
            let briefs = read_briefs(o.get("laws").unwrap_or_else(|| die("--laws")));
            let sem_dir = PathBuf::from(o.get("sem-dir").unwrap_or_else(|| die("--sem-dir")));
            let (n, st) = run_penalty(&briefs, &sem_dir, nthreads * 8, o.get("out").map(|s| s.as_str()), o.get("stats").map(|s| s.as_str()));
            eprintln!("klaw-sem penalty: rows={n} stats={}", pyjson::std_string(&st));
        }
        "version" => {
            println!("{}", klaw_sem::version_from_dir(Path::new(o.get("ksem-dir").unwrap_or_else(|| die("--ksem-dir")))).expect("version"));
        }
        _ => die(USAGE),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_opts_ord_deleg_only_flag() {
        let args: Vec<String> = vec![
            "--laws", "a.jsonl", "--out", "out_dir", "--ord-deleg-only", "--jobs", "4",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        let o = opts(&args);
        assert_eq!(o.get("laws").map(String::as_str), Some("a.jsonl"));
        assert_eq!(o.get("out").map(String::as_str), Some("out_dir"));
        assert!(o.contains_key("ord-deleg-only"));
        assert_eq!(o.get("jobs").map(String::as_str), Some("4"));

        let trailing: Vec<String> = vec!["--laws", "a.jsonl", "--out", "out_dir", "--ord-deleg-only"]
            .into_iter()
            .map(String::from)
            .collect();
        let o2 = opts(&trailing);
        assert!(o2.contains_key("ord-deleg-only"));
    }

    #[test]
    fn test_write_ord_deleg_empty_and_match() {
        let dir = std::env::temp_dir().join(format!("klaw_sem_ord_deleg_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let laws_p = dir.join("laws.jsonl");
        let law = json!({
            "id": "000001",
            "name": "시험법",
            "kind": "법률",
            "articles": [{
                "code": 100,
                "text": "필요한 사항은 조례로 정한다.",
                "paras": []
            }]
        });
        std::fs::write(&laws_p, format!("{}\n", law)).unwrap();
        let out_dir = dir.join("out");
        let out_file = write_ord_deleg(&laws_p.to_string_lossy(), &out_dir);
        assert!(out_file.exists());
        let body = std::fs::read_to_string(&out_file).unwrap();
        assert!(body.contains("시험법"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_worker_does_not_commit_poisoned_cache_and_heals_existing_poison() {
        let dir = std::env::temp_dir().join(format!("klaw_sem_cache_guard_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let sem_dir = dir.join("sem");
        std::fs::create_dir_all(&sem_dir).unwrap();

        // 1) articles 필드가 숫자인 불량 법령: process_rows/sem_law 실패 시 sem/<id>.jsonl 이 생성되면 안 된다.
        let bad_law = json!({
            "id": "BAD001",
            "name": "불량시험법",
            "kind": "법률",
            "sha256": "deadbeef",
            "articles": "not_a_list"
        });
        let env = Env {
            sem_dir: &sem_dir,
            version: "vtest",
            style: Style::Std,
            chains: None,
            knp: None,
            ord_deleg: None,
            rec: None,
        };
        let w_bad = sem::worker(&bad_law, &env);
        assert!(w_bad.err.is_some(), "불량 법령은 오류가 반환되어야 함");
        assert!(
            !sem_dir.join("BAD001.jsonl").exists(),
            "검증 실패 법령의 캐시가 디스크에 남으면 안 됨"
        );

        // 2) 기존에 잘못 기록된 오염 캐시("ir": [[{...}]])가 있을 때 폐기 후 정상 재분석되는지 검증
        let good_law = json!({
            "id": "GOOD001",
            "name": "정상시험법",
            "kind": "법률",
            "sha256": "cafebabe",
            "effective": "20260101",
            "articles": [{
                "code": 1000,
                "title": "목적",
                "text": "제1조(목적) 시장은 계획을 수립하여야 한다.",
                "deleted": false,
                "paras": []
            }]
        });
        let sig = sem::law_input_sig(&good_law);
        let poisoned_path = sem_dir.join("GOOD001.jsonl");
        let poisoned_body = format!(
            "{}\n{}\n",
            json!({"_meta": true, "sha256": "cafebabe", "version": "vtest", "ast": sig}),
            json!({
                "law": "GOOD001",
                "art": 1000,
                "para": 0,
                "item": 0,
                "sub": 0,
                "clause": 0,
                "proviso": false,
                "ok": true,
                "readings": 1,
                "ir": [[{"mod": "ITEM", "np": "오염"}]]
            })
        );
        std::fs::write(&poisoned_path, poisoned_body).unwrap();

        let w_healed = sem::worker(&good_law, &env);
        assert!(w_healed.err.is_none(), "오염 캐시 폐기 후 재분석 성공해야 함: {:?}", w_healed.err);
        assert!(!w_healed.cached, "오염 캐시는 캐시 히트로 치면 안 됨");
        let healed_text = std::fs::read_to_string(&poisoned_path).unwrap();
        assert!(
            !healed_text.contains("[[{"),
            "재기록된 캐시에는 이중 리스트가 없어야 함: {healed_text}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_cli_run_exits_nonzero_on_law_error() {
        let exe = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().and_then(|d| d.parent()).map(|d| d.join("klaw-sem")));
        let dir = std::env::temp_dir().join(format!("klaw_sem_cli_fail_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let laws_p = dir.join("laws.jsonl");
        let out_dir = dir.join("out");
        let pen_p = dir.join("penalty.jsonl");
        let rep_p = dir.join("report.json");
        std::fs::create_dir_all(out_dir.join("sem").join("_rec")).unwrap();
        // 손상된 구버전 sem 캐시 및 구버전 _rec 캐시·색인이 남아 있어도 재분석 실패 시 모두 정리되고 rc=1 로 종료해야 한다.
        std::fs::write(out_dir.join("sem").join("BADCLI.jsonl"), "{corrupt_stale_cache\n").unwrap();
        let rec_ver_str = "[\"vtest\",\"rhash\",false]";
        let rec_ver_p = klaw_rec::recpkl::ver_of(rec_ver_str).unwrap();
        let stale_rec_p = klaw_rec::recpkl::rec_path(&out_dir.join("sem").join("_rec"), "BADCLI");
        std::fs::write(&stale_rec_p, b"stale_rec_payload").unwrap();
        let mut stale_idx = klaw_rec::recpkl::Index::load(&out_dir.join("sem").join("_rec_index.pkl"), &rec_ver_p);
        stale_idx.map.insert(
            "BADCLI".into(),
            klaw_rec::recpkl::P::Tuple(vec![
                klaw_rec::recpkl::P::Str("old_sha".into()),
                klaw_rec::recpkl::P::Str("old_cs".into()),
                klaw_rec::recpkl::P::Str("old_sig".into()),
            ]),
        );
        stale_idx.save(&out_dir.join("sem").join("_rec_index.pkl")).unwrap();
        let bad_law = json!({
            "id": "BADCLI",
            "name": "실패법",
            "kind": "법률",
            "sha256": "1234",
            "articles": "not_a_list"
        });
        std::fs::write(&laws_p, format!("{bad_law}\n")).unwrap();
        if let Some(bin) = exe.filter(|b| b.is_file()) {
            let status = std::process::Command::new(bin)
                .args([
                    "run",
                    "--laws",
                    &laws_p.to_string_lossy(),
                    "--out",
                    &out_dir.to_string_lossy(),
                    "--version",
                    "vtest",
                    "--rec-ver",
                    rec_ver_str,
                    "--penalty",
                    &pen_p.to_string_lossy(),
                    "--report",
                    &rep_p.to_string_lossy(),
                    "--jobs",
                    "1",
                ])
                .status()
                .unwrap();
            assert_eq!(status.code(), Some(1), "법령 오류 발생 시 klaw-sem run 은 종료 코드 1 이어야 함");
            assert!(!out_dir.join("sem").join("BADCLI.jsonl").exists());
            assert!(!stale_rec_p.exists(), "실패 법령의 구버전 _rec 피클이 삭제되어야 함");
            let reloaded_idx = klaw_rec::recpkl::Index::load(&out_dir.join("sem").join("_rec_index.pkl"), &rec_ver_p);
            assert!(!reloaded_idx.map.contains_key("BADCLI"), "실패 법령이 _rec_index.pkl 에 남으면 안 됨");
            let rep_v: Value = serde_json::from_str(&std::fs::read_to_string(&rep_p).unwrap()).unwrap();
            assert_eq!(rep_v["errors"], json!(1));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}

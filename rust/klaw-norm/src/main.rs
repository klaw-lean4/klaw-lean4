//! klaw-norm: ksemcheck.run_checks + group_conflicts 를 Rust 로. 입력은 OUT/shards/{norm,qty,def,dl}-NN.jsonl,
//! 출력은 stage_norm_checks 가 쓰는 *.jsonl 과 통계(check_stats.json).
mod difflib;
mod group;
mod norm;
mod other;
mod py;
mod pytables;
mod qty;
mod rec;
mod shard;

use py::Obj;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};

const USAGE: &str = "사용: klaw-norm check --shards DIR --out DIR [--jobs N] [--full] [--cache-dir DIR]";
const NORM_SRC_HASH: &str = env!("KLAW_NORM_SRC_HASH");
static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn shard_files(dir: &Path, prefix: &str) -> Vec<PathBuf> {
    // glob("prefix-*.jsonl") 을 sorted() 로: 이름의 바이트 순서
    let mut v: Vec<PathBuf> = fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("{}: {e}", dir.display()))
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| {
            let n = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
            n.starts_with(&format!("{prefix}-")) && n.ends_with(".jsonl") && !n.starts_with('.')
        })
        .collect();
    v.sort();
    v
}

fn bw(p: &Path) -> BufWriter<File> {
    BufWriter::with_capacity(1 << 16, File::create(p).unwrap_or_else(|e| panic!("{}: {e}", p.display())))
}

#[derive(Clone, Copy, PartialEq)]
enum T {
    Norm,
    Qty,
    Def,
    Dl,
}

struct TaskOut {
    stats: norm::Stats,
    n: u64,
}

#[derive(Serialize, Deserialize)]
struct CachedTaskMeta {
    group_size: Vec<(u64, u64)>,
    sig_pairs: u64,
    capped_pairs: u64,
    amb: u64,
    conflicts: u64,
    resolved: u64,
    certs: u64,
    max_group: usize,
    n: u64,
}

fn task_exts(t: T, full: bool) -> &'static [&'static str] {
    match (t, full) {
        (T::Norm, true) => &["cs", "cf", "side", "rs", "rf", "ce"],
        (T::Norm, false) => &["cs", "side", "rs"],
        _ => &["o"],
    }
}

fn task_tag(t: T, full: bool) -> &'static str {
    match (t, full) {
        (T::Norm, true) => "norm_full",
        (T::Norm, false) => "norm_strip",
        (T::Qty, _) => "qty",
        (T::Def, _) => "def",
        (T::Dl, _) => "dl",
    }
}

fn sha256_file_hex(path: &Path) -> Option<String> {
    let mut file = File::open(path).ok()?;
    let mut hasher = Sha256::new();
    std::io::copy(&mut file, &mut hasher).ok()?;
    let d = hasher.finalize();
    let mut s = String::with_capacity(64);
    for b in d {
        use std::fmt::Write as _;
        let _ = write!(&mut s, "{b:02x}");
    }
    Some(s)
}

/// 내용주소 캐시 파일 원자적 기록: 같은 경로는 항상 같은 바이트이므로 이미 존재하면 덮어쓰거나 삭제하지 않는다.
fn write_atomic_file(dst: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if dst.exists() {
        return Ok(());
    }
    let seq = TMP_SEQ.fetch_add(1, AtomicOrdering::Relaxed);
    let mut tmp_os = dst.as_os_str().to_os_string();
    tmp_os.push(format!(".{}.{}.tmp", std::process::id(), seq));
    let tmp = PathBuf::from(tmp_os);
    fs::write(&tmp, bytes)?;
    match fs::rename(&tmp, dst) {
        Ok(()) => Ok(()),
        Err(e) => {
            let _ = fs::remove_file(&tmp);
            if dst.exists() { Ok(()) } else { Err(e) }
        }
    }
}

/// 대용량 샤드 산출물을 메모리 전체 적재 없이 내용주소 캐시로 원자적 복사한다.
fn copy_atomic_file(src: &Path, dst: &Path) -> std::io::Result<()> {
    if dst.exists() {
        return Ok(());
    }
    let seq = TMP_SEQ.fetch_add(1, AtomicOrdering::Relaxed);
    let mut tmp_os = dst.as_os_str().to_os_string();
    tmp_os.push(format!(".{}.{}.tmp", std::process::id(), seq));
    let tmp = PathBuf::from(tmp_os);
    fs::copy(src, &tmp)?;
    match fs::rename(&tmp, dst) {
        Ok(()) => Ok(()),
        Err(e) => {
            let _ = fs::remove_file(&tmp);
            if dst.exists() { Ok(()) } else { Err(e) }
        }
    }
}

fn gc_norm_cache_versions(cache_root: &Path, current_name: &str, keep: usize) {
    let Ok(rd) = fs::read_dir(cache_root) else { return };
    let mut entries: Vec<(std::time::SystemTime, String, PathBuf)> = Vec::new();
    for ent in rd.flatten() {
        let name = ent.file_name().to_string_lossy().into_owned();
        if !name.starts_with("norm_v_") {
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

fn run_task(t: T, path: &Path, tmp: &Path, k: usize, full: bool) -> TaskOut {
    let p = path.to_str().unwrap();
    let f = |ext: &str| tmp.join(format!("{k:05}.{ext}"));
    let mut st = norm::Stats::default();
    let n = match t {
        T::Norm => {
            let mut o = norm::NormOut {
                conf_strip: bw(&f("cs")),
                conf_full: full.then(|| bw(&f("cf"))),
                side: bw(&f("side")),
                res_strip: bw(&f("rs")),
                res_full: full.then(|| bw(&f("rf"))),
                certs: full.then(|| bw(&f("ce"))),
            };
            norm::check_norm_shard(p, &mut st, &mut o);
            o.conf_strip.flush().unwrap();
            o.side.flush().unwrap();
            o.res_strip.flush().unwrap();
            if let Some(w) = o.conf_full.as_mut() { w.flush().unwrap(); }
            if let Some(w) = o.res_full.as_mut() { w.flush().unwrap(); }
            if let Some(w) = o.certs.as_mut() { w.flush().unwrap(); }
            0
        }
        T::Qty => {
            let mut w = bw(&f("o"));
            let c = other::check_qty_shard(p, &mut w);
            w.flush().unwrap();
            c
        }
        T::Def => {
            let mut w = bw(&f("o"));
            let c = other::check_def_shard(p, &mut w);
            w.flush().unwrap();
            c
        }
        T::Dl => {
            let mut w = bw(&f("o"));
            let c = other::check_dl_shard(p, &mut w);
            w.flush().unwrap();
            c
        }
    };
    TaskOut { stats: st, n }
}

fn run_task_cached(
    t: T,
    path: &Path,
    tmp: &Path,
    k: usize,
    full: bool,
    bucket_dir: Option<&Path>,
) -> (TaskOut, bool) {
    let Some(bdir) = bucket_dir else {
        return (run_task(t, path, tmp, k, full), false);
    };
    let Some(sha) = sha256_file_hex(path) else {
        return (run_task(t, path, tmp, k, full), false);
    };
    let tag = task_tag(t, full);
    let exts = task_exts(t, full);
    let meta_path = bdir.join(format!("{tag}_{sha}.meta.json"));

    if let Ok(meta_bytes) = fs::read(&meta_path) {
        if let Ok(cm) = serde_json::from_slice::<CachedTaskMeta>(&meta_bytes) {
            let mut ok_all = true;
            for &ext in exts {
                let src = bdir.join(format!("{tag}_{sha}.{ext}"));
                let dst = tmp.join(format!("{k:05}.{ext}"));
                if fs::copy(&src, &dst).is_err() {
                    ok_all = false;
                    break;
                }
            }
            if ok_all {
                return (
                    TaskOut {
                        stats: norm::Stats {
                            group_size: cm.group_size,
                            sig_pairs: cm.sig_pairs,
                            capped_pairs: cm.capped_pairs,
                            amb: cm.amb,
                            conflicts: cm.conflicts,
                            resolved: cm.resolved,
                            certs: cm.certs,
                            max_group: cm.max_group,
                        },
                        n: cm.n,
                    },
                    true,
                );
            }
        }
    }

    let out = run_task(t, path, tmp, k, full);
    let mut stored_all = true;
    for &ext in exts {
        let src = tmp.join(format!("{k:05}.{ext}"));
        let dst = bdir.join(format!("{tag}_{sha}.{ext}"));
        if copy_atomic_file(&src, &dst).is_err() {
            stored_all = false;
            break;
        }
    }
    if stored_all {
        let cm = CachedTaskMeta {
            group_size: out.stats.group_size.clone(),
            sig_pairs: out.stats.sig_pairs,
            capped_pairs: out.stats.capped_pairs,
            amb: out.stats.amb,
            conflicts: out.stats.conflicts,
            resolved: out.stats.resolved,
            certs: out.stats.certs,
            max_group: out.stats.max_group,
            n: out.n,
        };
        if let Ok(mb) = serde_json::to_vec(&cm) {
            let _ = write_atomic_file(&meta_path, &mb);
        }
    }
    (out, false)
}

fn append(dst: &mut impl Write, src: &Path) {
    if let Ok(mut f) = File::open(src) {
        std::io::copy(&mut f, dst).unwrap();
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() == 2 && args[1] == "probe-ratio" {
        probe_ratio();
        return;
    }
    if args.len() == 2 && args[1] == "probe-qty" {
        probe_qty();
        return;
    }
    if args.len() < 2 || args[1] != "check" {
        eprintln!("{USAGE}");
        std::process::exit(2);
    }
    let (mut shards, mut out, mut jobs, mut full, mut cache_dir) = (
        None,
        None,
        1usize,
        false,
        std::env::var("KLAW_NORM_CACHE_DIR")
            .ok()
            .filter(|s| !s.trim().is_empty()),
    );
    let mut it = args[2..].iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--shards" => shards = it.next().cloned(),
            "--out" => out = it.next().cloned(),
            "--jobs" => jobs = it.next().and_then(|x| x.parse().ok()).expect("--jobs N"),
            "--full" => full = true,
            "--cache-dir" => cache_dir = it.next().cloned().filter(|s| !s.trim().is_empty()),
            _ => {
                eprintln!("{USAGE}");
                std::process::exit(2);
            }
        }
    }
    let (Some(shards), Some(out)) = (shards, out) else {
        eprintln!("{USAGE}");
        std::process::exit(2);
    };
    let sd = PathBuf::from(shards);
    let od = PathBuf::from(out);
    let cd = cache_dir.map(PathBuf::from);
    run_checks_dir(&sd, &od, jobs, full, cd.as_deref());
}

/// 4종 샤드(`norm`, `qty`, `def`, `dl`)를 병렬 검사하고 전역 `Grouper` 를 선형 재실행해 결과를 기록한다.
/// `cache_dir` 이 주어지면 내용주소(SHA-256) 버킷 캐시에서 미변경 샤드를 복원한다 (`#388` Part 3).
/// 반환값: `(캐시 적중 샤드 수, 새로 계산한 샤드 수)`.
pub fn run_checks_dir(
    sd: &Path,
    od: &Path,
    jobs: usize,
    full: bool,
    cache_dir: Option<&Path>,
) -> (usize, usize) {
    fs::create_dir_all(od).unwrap();
    let tmp = od.join(".klaw-norm-tmp");
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).unwrap();

    let bucket_dir = cache_dir.and_then(|root| {
        let vname = format!("norm_v_{NORM_SRC_HASH}");
        let bdir = root.join(&vname);
        fs::create_dir_all(&bdir).ok()?;
        gc_norm_cache_versions(root, &vname, 2);
        Some(bdir)
    });

    // 작업 순서: run_checks 와 같이 norm, qty, def, dl 각각 이름순
    let mut tasks: Vec<(T, PathBuf)> = Vec::new();
    for (t, pre) in [(T::Norm, "norm"), (T::Qty, "qty"), (T::Def, "def"), (T::Dl, "dl")] {
        tasks.extend(shard_files(sd, pre).into_iter().map(|p| (t, p)));
    }
    let pool = rayon::ThreadPoolBuilder::new().num_threads(jobs.max(1)).build().unwrap();
    // 샤드마다 임시 파일에 쓰고(메모리에 결과를 모으지 않음), 끝난 뒤 샤드 순서대로 잇는다
    let pairs: Vec<(TaskOut, bool)> = pool.install(|| {
        tasks
            .par_iter()
            .enumerate()
            .map(|(k, (t, p))| run_task_cached(*t, p, &tmp, k, full, bucket_dir.as_deref()))
            .collect()
    });
    let hits = pairs.iter().filter(|(_, h)| *h).count();
    let misses = pairs.len() - hits;
    let results: Vec<TaskOut> = pairs.into_iter().map(|(o, _)| o).collect();

    let mut st = norm::Stats::default();
    let (mut nq, mut nd, mut nf) = (0u64, 0u64, 0u64);
    for ((t, _), r) in tasks.iter().zip(&results) {
        match t {
            T::Norm => {
                for &(b, c) in &r.stats.group_size {
                    st.bump_size(b, c);
                }
                st.sig_pairs += r.stats.sig_pairs;
                st.capped_pairs += r.stats.capped_pairs;
                st.amb += r.stats.amb;
                st.conflicts += r.stats.conflicts;
                st.resolved += r.stats.resolved;
                st.certs += r.stats.certs;
                st.max_group = st.max_group.max(r.stats.max_group);
            }
            T::Qty => nq += r.n,
            T::Def => nd += r.n,
            T::Dl => nf += r.n,
        }
    }
    let tf = |k: usize, ext: &str| tmp.join(format!("{k:05}.{ext}"));
    let norm_ks: Vec<usize> = tasks.iter().enumerate().filter(|(_, (t, _))| *t == T::Norm).map(|(k, _)| k).collect();

    // 충돌 묶기 (group_conflicts): 옆 기록만 읽는다
    let mut g = group::Grouper::default();
    let mut side_files: Vec<Option<File>> = Vec::new();
    for &k in &norm_ks {
        let f = File::open(tf(k, "side")).ok();
        if let Some(f) = &f {
            let fi = side_files.len() as u32;
            let mut rd = BufReader::with_capacity(1 << 20, f.try_clone().unwrap());
            let (mut buf, mut off) = (Vec::new(), 0u64);
            loop {
                buf.clear();
                let n = rd.read_until(b'\n', &mut buf).unwrap();
                if n == 0 {
                    break;
                }
                let line = buf.strip_suffix(b"\n").unwrap_or(&buf);
                g.add(line, (fi, off, line.len() as u32));
                off += n as u64;
            }
        }
        side_files.push(f);
    }
    let side_files: Vec<File> = side_files.into_iter().flatten().collect();
    let read = |(fi, off, len): group::Loc| {
        let mut b = vec![0u8; len as usize];
        shard::read_exact_at_file(&side_files[fi as usize], &mut b, off).unwrap();
        b
    };
    let (n_groups, pg) = {
        let mut w = bw(&od.join("conflict_groups.jsonl"));
        g.finish(&mut w, &read)
    };
    // conflicts.jsonl: 줄 끝에 pair_group 을 붙인다
    let write_conf = |ext: &str, name: &str| {
        let mut w = bw(&od.join(name));
        let mut i = 0usize;
        for &k in &norm_ks {
            if let Ok(f) = File::open(tf(k, ext)) {
                for line in BufReader::new(f).lines() {
                    let line = line.unwrap();
                    let body = line.strip_suffix('}').expect("충돌 줄이 '}' 로 끝나지 않는다");
                    writeln!(w, "{body}, \"pair_group\": {}}}", pg[i]).unwrap();
                    i += 1;
                }
            }
        }
    };
    write_conf("cs", "conflicts.jsonl");
    if full {
        write_conf("cf", "conflicts.full.jsonl");
    }
    let cat = |ext: &str, name: &str, ks: &[usize]| {
        let mut w = bw(&od.join(name));
        for &k in ks {
            append(&mut w, &tf(k, ext));
        }
    };
    cat("rs", "resolved.jsonl", &norm_ks);
    if full {
        cat("rf", "resolved.full.jsonl", &norm_ks);
        cat("ce", "certs.jsonl", &norm_ks);
    }
    for (t, name) in [(T::Qty, "quantity_conflicts.jsonl"), (T::Def, "definition_conflicts.jsonl"), (T::Dl, "farkas_conflicts.jsonl")] {
        let ks: Vec<usize> = tasks.iter().enumerate().filter(|(_, (tt, _))| *tt == t).map(|(k, _)| k).collect();
        cat("o", name, &ks);
    }
    let _ = fs::remove_dir_all(&tmp);

    let gs = format!(
        "{{{}}}",
        st.group_size.iter().map(|(b, c)| format!("{}: {}", py::js(&b.to_string()), c)).collect::<Vec<_>>().join(", ")
    );
    let stats = Obj::new()
        .n("conflicts", st.conflicts)
        .n("resolved", st.resolved)
        .n("certs", st.certs)
        .n("quantity_conflicts", nq)
        .n("definition_conflicts", nd)
        .n("farkas_conflicts", nf)
        .n("conflict_groups", n_groups)
        .raw("conflict_counts", &g.counts_json())
        .raw("group_size", &gs)
        .n("sig_pairs", st.sig_pairs)
        .n("capped_pairs", st.capped_pairs)
        .n("qual_order_ambiguous", st.amb)
        .n("max_group", st.max_group)
        .end();
    fs::write(od.join("check_stats.json"), stats + "\n").unwrap();
    (hits, misses)
}

/// 대조용: 표준 입력의 JSON 문자열 한 줄마다 [qual_template, quantities_ex, qual_window] 를 낸다
fn probe_qty() {
    let stdin = std::io::stdin();
    let mut w = BufWriter::new(std::io::stdout().lock());
    let fr = |x: &num_rational::BigRational| format!("[{}, {}]", x.numer(), x.denom());
    for line in stdin.lock().lines() {
        let t: String = serde_json::from_str(&line.unwrap()).unwrap();
        let q = py::arr(qty::quantities_ex(&t).iter().map(|(k, (lo, hi, lo_o, hi_o))| {
            format!("[{}, {}, {}, {}, {}]", py::js(k), fr(lo), hi.as_ref().map_or("null".into(), fr), lo_o, hi_o)
        }));
        let win = py::arr(qty::qual_window(&t).iter().map(|(k, (lo, hi))| {
            format!("[{}, {}, {}]", py::js(k), lo, hi.as_ref().map_or("null".into(), |h| h.to_string()))
        }));
        writeln!(w, "[{}, {}, {}]", py::js(&qty::qual_template(&t)), q, win).unwrap();
    }
}

/// 대조용: 표준 입력의 [a, b] 한 줄마다 SequenceMatcher(None, a, b) 의 [real_quick_ratio, quick_ratio, ratio]
fn probe_ratio() {
    let stdin = std::io::stdin();
    let mut w = BufWriter::new(std::io::stdout().lock());
    for line in stdin.lock().lines() {
        let (a, b): (String, String) = serde_json::from_str(&line.unwrap()).unwrap();
        let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
        let mut sm = difflib::Sm::new(&a, &b);
        writeln!(w, "[{}, {}, {}]", py::py_float(sm.real_quick_ratio()), py::py_float(sm.quick_ratio()), py::py_float(sm.ratio())).unwrap();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn norm_row(law: &str, law_name: &str, art: i64, subj: &str, act: &str, modal: &str, idx: i64) -> String {
        format!(
            "{{\"law\":\"{law}\",\"law_name\":\"{law_name}\",\"level\":1,\"fam\":\"{law_name}\",\"art\":{art},\"para\":1,\"item\":0,\"sent\":0,\"role\":\"main\",\"subj\":\"{subj}\",\"act\":\"{act}\",\"obj_raw\":\"서류\",\"qual\":[],\"text\":\"{subj}는 서류를 {act}.\",\"reading\":0,\"readings\":1,\"truncated\":false,\"anaph_res\":false,\"folded\":false,\"idx\":{idx},\"mod\":\"{modal}\",\"conds\":[],\"deleg\":[],\"overrides\":[],\"excs\":[],\"refs\":[],\"art_refs\":[],\"para_refs\":[]}}\n"
        )
    }

    #[test]
    fn shard_bucket_cache_reuses_unchanged_shards_and_produces_zero_diff_on_mutation() {
        let root = std::env::temp_dir().join(format!("klaw_norm_incr_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let shards_dir = root.join("shards");
        let cache_dir = root.join("cache");
        let out_clean1 = root.join("out_clean1");
        let out_cached1 = root.join("out_cached1");
        let out_cached2 = root.join("out_cached2");
        let out_clean2 = root.join("out_clean2");
        let out_mut_cached = root.join("out_mut_cached");
        fs::create_dir_all(&shards_dir).unwrap();

        let s0 = format!(
            "{}{}",
            norm_row("000101", "갑법", 1000, "관리자", "보존", "OBL", 0),
            norm_row("000101", "갑법", 2000, "관리자", "보존", "PROH", 1),
        );
        let s1 = format!(
            "{}{}",
            norm_row("000202", "을법", 1000, "신청인", "제출", "OBL", 2),
            norm_row("000202", "을법", 2000, "신청인", "제출", "PROH", 3),
        );
        fs::write(shards_dir.join("norm-00.jsonl"), &s0).unwrap();
        fs::write(shards_dir.join("norm-01.jsonl"), &s1).unwrap();
        fs::write(shards_dir.join("qty-00.jsonl"), b"").unwrap();
        fs::write(shards_dir.join("def-00.jsonl"), b"").unwrap();
        fs::write(shards_dir.join("dl-00.jsonl"), b"").unwrap();

        // 1. 캐시 없는 클린 실행 vs 첫 캐시 적재 실행
        let (h0, m0) = run_checks_dir(&shards_dir, &out_clean1, 2, true, None);
        assert_eq!((h0, m0), (0, 5));
        let (h1, m1) = run_checks_dir(&shards_dir, &out_cached1, 2, true, Some(&cache_dir));
        assert_eq!((h1, m1), (0, 5));

        // 2. 무변경 재실행: 5개 샤드 전부 캐시 히트
        let (h2, m2) = run_checks_dir(&shards_dir, &out_cached2, 2, true, Some(&cache_dir));
        assert_eq!((h2, m2), (5, 0));

        let check_files = [
            "conflicts.jsonl",
            "conflicts.full.jsonl",
            "conflict_groups.jsonl",
            "resolved.jsonl",
            "resolved.full.jsonl",
            "certs.jsonl",
            "quantity_conflicts.jsonl",
            "definition_conflicts.jsonl",
            "farkas_conflicts.jsonl",
            "check_stats.json",
        ];
        for fname in check_files {
            assert_eq!(
                fs::read(out_clean1.join(fname)).unwrap(),
                fs::read(out_cached2.join(fname)).unwrap(),
                "mismatch on unchanged cached run: {fname}"
            );
        }

        // 3. norm-01.jsonl 1개 샤드만 변이 → 4개 샤드 캐시 히트, 1개만 재계산 + 전역 Grouper 재번호 부여 0-Diff
        let s1_mut = format!(
            "{}{}{}{}",
            s1,
            norm_row("000303", "병법", 1000, "운전자", "신고", "OBL", 4),
            norm_row("000303", "병법", 3000, "운전자", "신고", "PROH", 5),
            norm_row("000303", "병법", 4000, "운전자", "신고", "PROH", 6),
        );
        fs::write(shards_dir.join("norm-01.jsonl"), &s1_mut).unwrap();

        let (hm, mm) = run_checks_dir(&shards_dir, &out_mut_cached, 2, true, Some(&cache_dir));
        assert_eq!((hm, mm), (4, 1));
        run_checks_dir(&shards_dir, &out_clean2, 2, true, None);

        for fname in check_files {
            assert_eq!(
                fs::read(out_clean2.join(fname)).unwrap(),
                fs::read(out_mut_cached.join(fname)).unwrap(),
                "0-Diff violated after single-shard mutation on {fname}"
            );
        }

        let _ = fs::remove_dir_all(&root);
    }
}

//! klaw-norm: ksemcheck.run_checks + group_conflicts 를 Rust 로. 입력은 OUT/shards/{norm,qty,def,dl}-NN.jsonl,
//! 출력은 stage_norm_checks 가 쓰는 *.jsonl 과 통계(check_stats.json).

pub mod difflib;
pub mod group;
pub mod norm;
pub mod other;
pub mod py;
pub mod pytables;
pub mod qty;
pub mod rec;
pub mod shard;

use py::Obj;
use rayon::prelude::*;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub struct CheckSummary {
    pub conflicts: u64,
    pub resolved: u64,
    pub certs: u64,
    pub quantity_conflicts: u64,
    pub definition_conflicts: u64,
    pub farkas_conflicts: u64,
    pub conflict_groups: usize,
    pub conflict_counts_json: String,
    pub group_size: Vec<(u64, u64)>,
    pub sig_pairs: u64,
    pub capped_pairs: u64,
    pub qual_order_ambiguous: u64,
    pub max_group: usize,
    pub stats_json: String,
}

fn shard_files(dir: &Path, prefix: &str) -> Vec<PathBuf> {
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
            0
        }
        T::Qty => other::check_qty_shard(p, &mut bw(&f("o"))),
        T::Def => other::check_def_shard(p, &mut bw(&f("o"))),
        T::Dl => other::check_dl_shard(p, &mut bw(&f("o"))),
    };
    TaskOut { stats: st, n }
}

fn append(dst: &mut impl Write, src: &Path) {
    if let Ok(mut f) = File::open(src) {
        std::io::copy(&mut f, dst).unwrap();
    }
}

pub fn run_check(sd: &Path, od: &Path, jobs: usize, full: bool) -> CheckSummary {
    fs::create_dir_all(od).unwrap();
    let tmp = od.join(".klaw-norm-tmp");
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).unwrap();

    // 작업 순서: run_checks 와 같이 norm, qty, def, dl 각각 이름순
    let mut tasks: Vec<(T, PathBuf)> = Vec::new();
    for (t, pre) in [(T::Norm, "norm"), (T::Qty, "qty"), (T::Def, "def"), (T::Dl, "dl")] {
        tasks.extend(shard_files(sd, pre).into_iter().map(|p| (t, p)));
    }
    let pool = rayon::ThreadPoolBuilder::new().num_threads(jobs.max(1)).build().unwrap();
    let results: Vec<TaskOut> = pool.install(|| {
        tasks.par_iter().enumerate().map(|(k, (t, p))| run_task(*t, p, &tmp, k, full)).collect()
    });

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
                let line = line.strip_suffix(b"\r").unwrap_or(line);
                g.add(line, (fi, off, line.len() as u32));
                off += n as u64;
            }
        }
        side_files.push(f);
    }
    let side_files: Vec<File> = side_files.into_iter().flatten().collect();
    let read = |(fi, off, len): group::Loc| {
        let mut b = vec![0u8; len as usize];
        shard::read_exact_at(&side_files[fi as usize], &mut b, off).unwrap();
        b
    };
    let (n_groups, pg) = {
        let mut w = bw(&od.join("conflict_groups.jsonl"));
        g.finish(&mut w, &read)
    };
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
    for (t, name) in [
        (T::Qty, "quantity_conflicts.jsonl"),
        (T::Def, "definition_conflicts.jsonl"),
        (T::Dl, "farkas_conflicts.jsonl"),
    ] {
        let ks: Vec<usize> = tasks.iter().enumerate().filter(|(_, (tt, _))| *tt == t).map(|(k, _)| k).collect();
        cat("o", name, &ks);
    }
    let _ = fs::remove_dir_all(&tmp);

    let gs = format!(
        "{{{}}}",
        st.group_size
            .iter()
            .map(|(b, c)| format!("{}: {}", py::js(&b.to_string()), c))
            .collect::<Vec<_>>()
            .join(", ")
    );
    let counts_json = g.counts_json();
    let stats_json = Obj::new()
        .n("conflicts", st.conflicts)
        .n("resolved", st.resolved)
        .n("certs", st.certs)
        .n("quantity_conflicts", nq)
        .n("definition_conflicts", nd)
        .n("farkas_conflicts", nf)
        .n("conflict_groups", n_groups)
        .raw("conflict_counts", &counts_json)
        .raw("group_size", &gs)
        .n("sig_pairs", st.sig_pairs)
        .n("capped_pairs", st.capped_pairs)
        .n("qual_order_ambiguous", st.amb)
        .n("max_group", st.max_group)
        .end();
    fs::write(od.join("check_stats.json"), stats_json.clone() + "\n").unwrap();

    CheckSummary {
        conflicts: st.conflicts,
        resolved: st.resolved,
        certs: st.certs,
        quantity_conflicts: nq,
        definition_conflicts: nd,
        farkas_conflicts: nf,
        conflict_groups: n_groups,
        conflict_counts_json: counts_json,
        group_size: st.group_size,
        sig_pairs: st.sig_pairs,
        capped_pairs: st.capped_pairs,
        qual_order_ambiguous: st.amb,
        max_group: st.max_group,
        stats_json,
    }
}

/// 대조용: 표준 입력의 JSON 문자열 한 줄마다 [qual_template, quantities_ex, qual_window] 를 낸다
pub fn probe_qty() {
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
pub fn probe_ratio() {
    let stdin = std::io::stdin();
    let mut w = BufWriter::new(std::io::stdout().lock());
    for line in stdin.lock().lines() {
        let (a, b): (String, String) = serde_json::from_str(&line.unwrap()).unwrap();
        let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
        let mut sm = difflib::Sm::new(&a, &b);
        writeln!(
            w,
            "[{}, {}, {}]",
            py::py_float(sm.real_quick_ratio()),
            py::py_float(sm.quick_ratio()),
            py::py_float(sm.ratio())
        )
        .unwrap();
    }
}

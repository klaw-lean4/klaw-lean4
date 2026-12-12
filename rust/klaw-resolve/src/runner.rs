//! Library entry point for running `klaw-resolve` on JSONL inputs.

use crate::{annex_one, resolve_one, write_annex, write_deleg, write_ref, Ctx, Law, LawHead, Wrapped};
use rayon::prelude::*;
use serde::de::DeserializeOwned;
use std::collections::{BTreeSet, HashSet};
use std::io::{BufRead, BufReader, BufWriter, Write};

const WINDOW: usize = 256;

#[derive(Clone, Debug)]
pub struct ResolveOpts {
    pub inputs: Vec<String>,
    pub out_dir: String,
    pub junyong_idx_out: Option<String>,
    pub annex: bool,
    pub jobs: usize,
}

#[derive(Clone, Debug, Default)]
pub struct ResolveSummary {
    pub laws: usize,
    pub active: usize,
    pub refs: usize,
    pub refs_external: usize,
    pub deleg: usize,
    pub junyong: usize,
    pub annex: usize,
    pub edges: Vec<(String, String)>,
    pub t_ctx_s: f64,
    pub t_resolve_s: f64,
}

fn for_windows(inputs: &[String], mut f: impl FnMut(Vec<String>) -> Result<(), String>) -> Result<(), String> {
    let mut win = Vec::with_capacity(WINDOW);
    for p in inputs {
        let fh = std::fs::File::open(p).map_err(|e| format!("{p}: {e}"))?;
        for line in BufReader::with_capacity(1 << 20, fh).lines() {
            let line = line.map_err(|e| format!("{p}: {e}"))?;
            if line.trim().is_empty() {
                continue;
            }
            win.push(line);
            if win.len() == WINDOW {
                f(std::mem::take(&mut win))?;
            }
        }
    }
    if !win.is_empty() {
        f(win)?;
    }
    Ok(())
}

fn decode<L: DeserializeOwned>(line: &str, wrapped: bool) -> Result<Option<L>, String> {
    if wrapped {
        let w: Wrapped<L> = serde_json::from_str(line).map_err(|e| e.to_string())?;
        if w.err.is_some() {
            return Ok(None);
        }
        Ok(w.law)
    } else {
        serde_json::from_str::<L>(line).map(Some).map_err(|e| e.to_string())
    }
}

pub fn run_resolve(opts: &ResolveOpts) -> Result<ResolveSummary, String> {
    if opts.inputs.is_empty() {
        return Err("resolve inputs are empty".into());
    }
    std::fs::create_dir_all(&opts.out_dir).map_err(|e| format!("{}: {e}", opts.out_dir))?;
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(opts.jobs)
        .build()
        .map_err(|e| format!("thread pool: {e}"))?;

    // 첫 비어있지 않은 줄이 {"law": ..., "err": ...} 꼴이면 wrapped JSONL
    let mut wrapped = None;
    for_windows(&opts.inputs, |w| {
        if wrapped.is_none() && !w.is_empty() {
            let v: serde_json::Value = serde_json::from_str(&w[0]).map_err(|e| format!("첫 줄: {e}"))?;
            wrapped = Some(v.get("err").is_some() && v.get("law").is_some() && v.get("articles").is_none());
        }
        Ok(())
    })?;
    let wrapped = wrapped.unwrap_or(false);

    let t_start = std::time::Instant::now();
    // 1차: 문맥 (이름 -> id, 살아 있는 조, 겹치는 이름)
    let mut ctx = Ctx::default();
    let mut keep: Vec<bool> = Vec::new();
    let mut active: Vec<bool> = Vec::new();
    let mut seen_ids: HashSet<String> = HashSet::new();
    let mut base = 0usize;
    for_windows(&opts.inputs, |w| {
        let heads: Vec<Result<Option<LawHead>, String>> =
            pool.install(|| w.par_iter().map(|l| decode::<LawHead>(l, wrapped)).collect());
        for (k, h) in heads.into_iter().enumerate() {
            let h = h.map_err(|e| format!("{}번째 줄: {e}", base + k + 1))?;
            let ok = match &h {
                Some(l) if !l.id.is_empty() => seen_ids.insert(l.id.clone()),
                _ => false,
            };
            keep.push(ok);
            active.push(ok && !h.as_ref().unwrap().context);
            if ok {
                ctx.add(h.as_ref().unwrap());
            }
        }
        base += w.len();
        Ok(())
    })?;
    drop(seen_ids);
    ctx.finalize();

    let t_ctx_s = t_start.elapsed().as_secs_f64();

    // 2차: 법령마다 풀기
    let open = |n: &str| -> Result<BufWriter<std::fs::File>, String> {
        let p = std::path::Path::new(&opts.out_dir).join(n);
        std::fs::File::create(&p)
            .map(|f| BufWriter::with_capacity(1 << 20, f))
            .map_err(|e| format!("{}: {e}", p.display()))
    };
    let (mut fr, mut fd, mut fj) = (open("refs.jsonl")?, open("deleg.jsonl")?, open("junyong.jsonl")?);
    let mut fji = match &opts.junyong_idx_out {
        Some(p) => Some(
            std::fs::File::create(p)
                .map(|f| BufWriter::with_capacity(1 << 20, f))
                .map_err(|e| format!("{p}: {e}"))?,
        ),
        None => None,
    };
    let mut fa = if opts.annex { Some(open("annex.jsonl")?) } else { None };

    let (mut nr, mut nd, mut nj, mut na, mut next_refs) = (0usize, 0usize, 0usize, 0usize, 0usize);
    let mut edges_set: BTreeSet<(String, String)> = BTreeSet::new();
    let mut base = 0usize;
    let ctx_ref = &ctx;
    let annex = opts.annex;
    for_windows(&opts.inputs, |w| {
        let res: Vec<Result<Option<(String, String, String, String, Vec<usize>, [usize; 5], Vec<(String, String)>)>, String>> =
            pool.install(|| {
                w.par_iter()
                    .enumerate()
                    .map(|(k, line)| {
                        if !active[base + k] {
                            return Ok(None);
                        }
                        let l: Law = decode::<Law>(line, wrapped)
                            .map_err(|e| format!("{}번째 줄: {e}", base + k + 1))?
                            .ok_or_else(|| format!("{}번째 줄: 예상치 못한 None", base + k + 1))?;
                        let o = resolve_one(&l, ctx_ref);
                        let (mut r, mut d, mut j, mut a) = (String::new(), String::new(), String::new(), String::new());
                        let mut ext = 0usize;
                        let mut law_edges = Vec::new();
                        for x in &o.refs {
                            write_ref(&mut r, &l.id, &l.name, x);
                            match &x.dst {
                                Some(dst_id) if !dst_id.is_empty() && dst_id != &l.id => {
                                    law_edges.push((l.id.clone(), dst_id.clone()));
                                }
                                None => ext += 1,
                                _ => {}
                            }
                        }
                        for x in &o.deleg {
                            write_deleg(&mut d, &l.id, &l.name, x);
                        }
                        for &x in &o.junyong {
                            write_ref(&mut j, &l.id, &l.name, &o.refs[x]);
                        }
                        let mut nan = 0;
                        if annex {
                            let an = annex_one(&l).map_err(|e| format!("{}번째 줄 annex: {e}", base + k + 1))?;
                            nan = an.len();
                            for x in &an {
                                write_annex(&mut a, &l.id, &l.name, x);
                            }
                        }
                        let ns = [o.refs.len(), o.deleg.len(), o.junyong.len(), nan, ext];
                        Ok(Some((r, d, j, a, o.junyong, ns, law_edges)))
                    })
                    .collect()
            });
        for item in res {
            if let Some((r, d, j, a, ji, n, law_edges)) = item? {
                let ref_off = nr;
                fr.write_all(r.as_bytes()).map_err(|e| e.to_string())?;
                fd.write_all(d.as_bytes()).map_err(|e| e.to_string())?;
                fj.write_all(j.as_bytes()).map_err(|e| e.to_string())?;
                if let Some(fji) = fji.as_mut() {
                    for x in ji {
                        writeln!(fji, "{}", ref_off + x).map_err(|e| e.to_string())?;
                    }
                }
                if let Some(fa) = fa.as_mut() {
                    fa.write_all(a.as_bytes()).map_err(|e| e.to_string())?;
                }
                nr += n[0];
                nd += n[1];
                nj += n[2];
                na += n[3];
                next_refs += n[4];
                edges_set.extend(law_edges);
            }
        }
        base += w.len();
        Ok(())
    })?;

    for f in [&mut fr, &mut fd, &mut fj] {
        f.flush().map_err(|e| e.to_string())?;
    }
    if let Some(fji) = fji.as_mut() {
        fji.flush().map_err(|e| e.to_string())?;
    }
    if let Some(fa) = fa.as_mut() {
        fa.flush().map_err(|e| e.to_string())?;
    }

    let nlaw = keep.iter().filter(|&&x| x).count();
    let nact = active.iter().filter(|&&x| x).count();
    let t_resolve_s = t_start.elapsed().as_secs_f64() - t_ctx_s;

    Ok(ResolveSummary {
        laws: nlaw,
        active: nact,
        refs: nr,
        refs_external: next_refs,
        deleg: nd,
        junyong: nj,
        annex: na,
        edges: edges_set.into_iter().collect(),
        t_ctx_s,
        t_resolve_s,
    })
}

//! Library entry point for running `klaw-check` on JSONL inputs.

use crate::py::{digits_only, dumps, Code};
use crate::serde_json::{self, Map, Value};
use crate::{compact_law, detc_file, glob_xml, jun_nodes, Checker, LawIn, Node, Wrapped};
use rayon::prelude::*;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::File;
use std::io::{BufRead, BufReader, BufWriter, Write};

type Obj = Map<String, Value>;

#[derive(Clone, Debug)]
pub struct CheckOpts {
    pub laws: String,
    pub laws_wrapped: Option<bool>,
    pub refs: String,
    pub deleg: String,
    pub junyong_idx: Option<String>,
    pub junyong: Option<String>,
    pub annex: Option<String>,
    pub date: String,
    pub detc: Vec<String>,
    pub snapshot: String,
    pub faults_out: String,
    pub refs_out: Option<String>,
    pub ok_out: Option<String>,
    pub stats_out: Option<String>,
    pub jobs: usize,
}

#[derive(Clone, Debug, Default)]
pub struct CheckFileStats {
    pub laws: usize,
    pub refs: usize,
    pub refs_external: usize,
    pub refs_ok: usize,
    pub junyong: usize,
    pub check_faults: usize,
    pub detc_seen: usize,
    pub detc_faults: usize,
    pub fault_counts: BTreeMap<(String, String), usize>,
}

fn open(p: &str) -> Result<BufReader<File>, String> {
    File::open(p)
        .map(|f| BufReader::with_capacity(1 << 20, f))
        .map_err(|e| format!("{p}: {e}"))
}

fn create(p: &str) -> Result<BufWriter<File>, String> {
    File::create(p)
        .map(|f| BufWriter::with_capacity(1 << 20, f))
        .map_err(|e| format!("{p}: {e}"))
}

fn windows(p: &str, n: usize, mut f: impl FnMut(Vec<String>) -> Result<(), String>) -> Result<(), String> {
    let mut buf = Vec::with_capacity(n);
    for line in open(p)?.lines() {
        let line = line.map_err(|e| format!("{p}: {e}"))?;
        if line.trim().is_empty() {
            continue;
        }
        buf.push(line);
        if buf.len() == n {
            f(std::mem::take(&mut buf))?;
        }
    }
    if !buf.is_empty() {
        f(buf)?;
    }
    Ok(())
}

fn parse_obj(line: &str, what: &str) -> Result<Obj, String> {
    match serde_json::from_str::<Value>(line) {
        Ok(Value::Object(o)) => Ok(o),
        Ok(_) => Err(format!("{what}: dict 가 아닌 줄")),
        Err(e) => Err(format!("{what}: {e}")),
    }
}

fn line_of(o: &Obj) -> String {
    let mut s = String::new();
    dumps(&mut s, &Value::Object(o.clone()));
    s.push('\n');
    s
}

fn record_fault(counts: &mut BTreeMap<(String, String), usize>, f: &Obj) {
    let grade = f.get("grade").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let kind = f.get("kind").and_then(|v| v.as_str()).unwrap_or("").to_string();
    *counts.entry((grade, kind)).or_default() += 1;
}

#[derive(Default)]
struct Interner(HashMap<String, u32>);
impl Interner {
    fn id(&mut self, s: String) -> u32 {
        let n = self.0.len() as u32;
        *self.0.entry(s).or_insert(n)
    }
    fn get(&self, s: &str) -> Option<u32> {
        self.0.get(s).copied()
    }
}

pub fn run_check_files(a: &CheckOpts) -> Result<CheckFileStats, String> {
    if a.laws.is_empty() || a.refs.is_empty() || a.deleg.is_empty() || a.faults_out.is_empty() {
        return Err("--laws, --refs, --deleg, --faults-out 는 꼭 있어야 한다".into());
    }
    if a.junyong_idx.is_none() == a.junyong.is_none() {
        return Err("--junyong-idx 와 --junyong 가운데 하나만".into());
    }
    if !a.detc.is_empty() && a.snapshot.is_empty() {
        return Err("--detc 에는 --snapshot YYYYMMDD 가 필요하다".into());
    }
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(a.jobs)
        .build()
        .map_err(|e| format!("thread pool: {e}"))?;

    let date = digits_only(&a.date);
    let want_amend = !a.detc.is_empty();

    // 1. 법령: 검사에 쓰는 뼈대만 남긴다 (본문은 버린다)
    let wrapped = match a.laws_wrapped {
        Some(w) => w,
        None => {
            let mut first = String::new();
            for l in open(&a.laws)?.lines() {
                let l = l.unwrap_or_default();
                if !l.trim().is_empty() {
                    first = l;
                    break;
                }
            }
            if first.is_empty() {
                false
            } else {
                matches!(serde_json::from_str::<Value>(&first), Ok(Value::Object(o)) if o.contains_key("err") && o.contains_key("law"))
            }
        }
    };

    let mut laws = Vec::new();
    windows(&a.laws, 256, |buf| {
        let got: Vec<_> = pool.install(|| {
            buf.par_iter()
                .map(|line| {
                    let law: Option<LawIn> = if wrapped {
                        serde_json::from_str::<Wrapped>(line).map_err(|e| e.to_string())?.law
                    } else {
                        Some(serde_json::from_str::<LawIn>(line).map_err(|e| e.to_string())?)
                    };
                    law.map(|l| compact_law(l, &date, want_amend)).transpose()
                })
                .collect()
        });
        for g in got {
            match g {
                Ok(Some(l)) => laws.push(l),
                Ok(None) => {}
                Err(e) => return Err(format!("laws: {e}")),
            }
        }
        Ok(())
    })?;
    let nlaws = laws.len();
    let ck = Checker::new(laws, date);
    let mut fo = create(&a.faults_out)?;
    let mut nfaults = 0usize;
    let mut fault_counts: BTreeMap<(String, String), usize> = BTreeMap::new();

    // 2. 없는 별표·별지
    if let Some(p) = &a.annex {
        windows(p, 4096, |buf| {
            let got: Vec<_> = pool.install(|| {
                buf.par_iter()
                    .map(|l| {
                        let o = parse_obj(l, "annex")?;
                        ck.annex_fault(&o)
                    })
                    .collect()
            });
            for g in got {
                if let Some(f) = g.map_err(|e| format!("annex: {e}"))? {
                    record_fault(&mut fault_counts, &f);
                    fo.write_all(line_of(&f).as_bytes()).map_err(|e| e.to_string())?;
                    nfaults += 1;
                }
            }
            Ok(())
        })?;
    }

    // 3. 중복 조문번호
    for f in ck.duplicate_faults()? {
        record_fault(&mut fault_counts, &f);
        fo.write_all(line_of(&f).as_bytes()).map_err(|e| e.to_string())?;
        nfaults += 1;
    }

    // 3a. 문언 신호
    for f in ck.signal_faults() {
        record_fault(&mut fault_counts, &f);
        fo.write_all(line_of(&f).as_bytes()).map_err(|e| e.to_string())?;
        nfaults += 1;
    }

    // 4. 인용
    let jidx: Option<Vec<usize>> = if let Some(p) = &a.junyong_idx {
        let mut v = vec![];
        windows(p, 1 << 16, |buf| {
            for l in buf {
                let idx = l
                    .trim()
                    .parse::<usize>()
                    .map_err(|_| format!("junyong-idx: {l}"))?;
                v.push(idx);
            }
            Ok(())
        })?;
        Some(v)
    } else {
        None
    };
    let need: HashSet<usize> = jidx.iter().flatten().copied().collect();
    let mut jun_at: HashMap<usize, (Node, Node)> = HashMap::new();
    let mut ids = Interner::default();
    let mut received: HashSet<(u32, u32, Code)> = HashSet::new();
    let mut ro = a.refs_out.as_ref().map(|p| create(p)).transpose()?;
    let mut oo = a.ok_out.as_ref().map(|p| create(p)).transpose()?;
    let (mut nrefs, mut nok, mut next) = (0usize, 0usize, 0usize);

    windows(&a.refs, 8192, |buf| {
        let base = nrefs;
        let got: Vec<_> = pool.install(|| {
            buf.par_iter()
                .enumerate()
                .map(|(i, line)| {
                    let mut r = parse_obj(line, "refs")?;
                    let ext = matches!(r.get("dst"), Some(Value::Null));
                    let out = ck.check_ref(&mut r, need.contains(&(base + i)))?;
                    let fl = out.fault.as_ref().map(|f| (line_of(f), f.get("grade").and_then(|v| v.as_str()).unwrap_or("").to_string(), f.get("kind").and_then(|v| v.as_str()).unwrap_or("").to_string()));
                    Ok::<_, String>((line_of(&r), fl, out, ext))
                })
                .collect()
        });
        for (i, g) in got.into_iter().enumerate() {
            let (rl, fl, out, ext) = g.map_err(|e| format!("refs[{}]: {e}", base + i))?;
            if let Some(w) = ro.as_mut() {
                w.write_all(rl.as_bytes()).map_err(|e| e.to_string())?;
            }
            if out.ok {
                nok += 1;
                if let Some(w) = oo.as_mut() {
                    w.write_all(rl.as_bytes()).map_err(|e| e.to_string())?;
                }
            }
            next += ext as usize;
            if let Some((fl_line, gr, kd)) = fl {
                *fault_counts.entry((gr, kd)).or_default() += 1;
                fo.write_all(fl_line.as_bytes()).map_err(|e| e.to_string())?;
                nfaults += 1;
            }
            if let Some((src, dst, art)) = out.recv {
                let k = (ids.id(src), ids.id(dst), art);
                received.insert(k);
            }
            if let Some(j) = out.jun {
                jun_at.insert(base + i, j);
            }
        }
        nrefs += buf.len();
        Ok(())
    })?;
    if let Some(w) = ro.as_mut() {
        w.flush().map_err(|e| e.to_string())?;
    }
    if let Some(w) = oo.as_mut() {
        w.flush().map_err(|e| e.to_string())?;
    }

    // 5. 위임 미이행 후보
    windows(&a.deleg, 4096, |buf| {
        let is_recv = |s: &str, d: &str, art: &Code| match (ids.get(s), ids.get(d)) {
            (Some(x), Some(y)) => received.contains(&(x, y, art.clone())),
            _ => false,
        };
        for l in buf {
            let obj = parse_obj(&l, "deleg")?;
            if let Some(f) = ck.deleg_fault(&obj, is_recv).map_err(|e| format!("deleg: {e}"))? {
                record_fault(&mut fault_counts, &f);
                fo.write_all(line_of(&f).as_bytes()).map_err(|e| e.to_string())?;
                nfaults += 1;
            }
        }
        Ok(())
    })?;

    // 6. 부칙
    for f in ck.addendum_faults() {
        record_fault(&mut fault_counts, &f);
        fo.write_all(line_of(&f).as_bytes()).map_err(|e| e.to_string())?;
        nfaults += 1;
    }

    // 7. 준용 순환
    let mut edges: Vec<(Node, Node)> = vec![];
    if let Some(ix) = &jidx {
        for i in ix {
            edges.push(
                jun_at
                    .get(i)
                    .cloned()
                    .ok_or_else(|| format!("junyong-idx {i} 가 refs 밖"))?,
            );
        }
    } else if let Some(p) = &a.junyong {
        windows(p, 4096, |buf| {
            for l in buf {
                let obj = parse_obj(&l, "junyong")?;
                edges.push(jun_nodes(&obj).map_err(|e| format!("junyong: {e}"))?);
            }
            Ok(())
        })?;
    }
    drop(jun_at);
    let njun = edges.len();
    for f in ck.junyong_faults(&edges) {
        record_fault(&mut fault_counts, &f);
        fo.write_all(line_of(&f).as_bytes()).map_err(|e| e.to_string())?;
        nfaults += 1;
    }
    let ncheck = nfaults;

    // 8. 헌재결정례
    let mut seen = 0usize;
    let mut ndetc = 0usize;
    for d in &a.detc {
        let files = glob_xml(d);
        for chunk in files.chunks(256) {
            let got: Vec<_> = pool.install(|| chunk.par_iter().map(|f| detc_file(&ck, f, &a.snapshot)).collect());
            for (g, f) in got.into_iter().zip(chunk) {
                let (read, fs) = g.map_err(|e| format!("{f}: {e}"))?;
                seen += read as usize;
                for x in fs {
                    record_fault(&mut fault_counts, &x);
                    fo.write_all(line_of(&x).as_bytes()).map_err(|e| e.to_string())?;
                    ndetc += 1;
                }
            }
        }
    }
    fo.flush().map_err(|e| e.to_string())?;

    if let Some(p) = &a.stats_out {
        let st = format!(
            "{{\"laws\": {nlaws}, \"refs\": {nrefs}, \"refs_external\": {next}, \"refs_ok\": {nok}, \"junyong\": {njun}, \"check_faults\": {ncheck}, \"detc_seen\": {seen}, \"detc_faults\": {ndetc}}}\n"
        );
        std::fs::write(p, st).map_err(|e| format!("{p}: {e}"))?;
    }

    Ok(CheckFileStats {
        laws: nlaws,
        refs: nrefs,
        refs_external: next,
        refs_ok: nok,
        junyong: njun,
        check_faults: ncheck,
        detc_seen: seen,
        detc_faults: ndetc,
        fault_counts,
    })
}

//! klaw-tables: 빌드 tables 단계(ksem/klawc.py stage_tables) — ktax·kequiv·kcap·kmirror 를 Rust 로.

pub mod frac;
pub mod json;
pub mod kcap;
pub mod kequiv;
pub mod kmirror;
pub mod ktax;
pub mod law;
pub mod lean;
pub mod probe;
pub mod py;
#[allow(dead_code)]
pub mod pytables;
pub mod re;
pub mod specs;

use frac::ValueError;
use json::J;
use law::Law;
use rayon::prelude::*;
use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::Path;

const WINDOW: usize = 256;

#[derive(Clone, Debug)]
pub struct TablesSummary {
    pub tax_tables: usize,
    pub tax_read: usize,
    pub tax_rows: usize,
    pub tax_row_failed: usize,
    pub tax_faults: usize,
    pub tax_grades: BTreeMap<String, i64>,
    pub equiv_pairs: usize,
    pub equiv_ok: usize,
    pub equiv_counterexample: usize,
    pub equiv_hold: usize,
    pub cap_pairs: usize,
    pub cap_violated: usize,
    pub cap_why: BTreeMap<String, usize>,
    pub mirror: BTreeMap<String, i64>,
    pub tmods: Vec<String>,
    pub emods: Vec<String>,
    pub cmods: Vec<String>,
    pub mmods: Vec<String>,
}

fn static_mirror_key(k: &str) -> &'static str {
    match k {
        "paired" => "paired",
        "items" => "items",
        "unmatched" => "unmatched",
        "noRolePeer" => "noRolePeer",
        "articlesFlagged" => "articlesFlagged",
        "position" => "position",
        "set" => "set",
        "sunsetPassed" => "sunsetPassed",
        "noCounterpart" => "noCounterpart",
        "numberRoles" => "numberRoles",
        other => Box::leak(other.to_string().into_boxed_str()),
    }
}

impl TablesSummary {
    pub fn to_json(&self) -> J {
        let tax = J::Obj(vec![
            ("tables", J::I(self.tax_tables as i64)),
            ("read", J::I(self.tax_read as i64)),
            ("rows", J::I(self.tax_rows as i64)),
            ("row_failed", J::I(self.tax_row_failed as i64)),
            ("faults", J::I(self.tax_faults as i64)),
        ]);
        let equiv = J::Obj(vec![
            ("pairs", J::I(self.equiv_pairs as i64)),
            ("ok", J::I(self.equiv_ok as i64)),
            ("counterexample", J::I(self.equiv_counterexample as i64)),
            ("hold", J::I(self.equiv_hold as i64)),
        ]);
        let cap = J::Obj(vec![
            ("pairs", J::I(self.cap_pairs as i64)),
            ("violated", J::I(self.cap_violated as i64)),
            (
                "why",
                J::Arr(self.cap_why.iter().map(|(k, v)| J::Arr(vec![J::s(k), J::I(*v as i64)])).collect()),
            ),
        ]);
        let strs = |v: &[String]| J::Arr(v.iter().map(|s| J::s(s)).collect());
        J::Obj(vec![
            ("tax", tax),
            (
                "tax_grades",
                J::Arr(self.tax_grades.iter().map(|(k, v)| J::Arr(vec![J::s(k), J::I(*v)])).collect()),
            ),
            ("equiv", equiv),
            ("cap", cap),
            (
                "mirror",
                J::Obj(self.mirror.iter().map(|(k, v)| (static_mirror_key(k), J::I(*v))).collect()),
            ),
            ("tmods", strs(&self.tmods)),
            ("emods", strs(&self.emods)),
            ("cmods", strs(&self.cmods)),
            ("mmods", strs(&self.mmods)),
        ])
    }

    pub fn print_stage_logs(&self) {
        println!(
            "[4c equiv] 명시 세율표 {}쌍: 동치 {}, 반례 {}, 보류 {}",
            self.equiv_pairs, self.equiv_ok, self.equiv_counterexample, self.equiv_hold
        );
        let why_s = if self.cap_why.is_empty() {
            String::new()
        } else {
            let parts: Vec<String> = self.cap_why.iter().map(|(k, v)| format!("{k} {v}")).collect();
            format!(" (짝짓지 못함: {})", parts.join(", "))
        };
        println!("[4c cap] 한도를 둔 위임 {}쌍 대조, 한도 위반 {}{why_s}", self.cap_pairs, self.cap_violated);
        let g = |k: &str| *self.mirror.get(k).unwrap_or(&0);
        println!(
            "[4d mirror] 국세 대응 조문 {}개 · 값 {}개 대조, 어긋남 {} ({}개 조문, 일몰 지남 {}, 대응 없음 {})",
            g("paired"),
            g("items"),
            g("unmatched"),
            g("articlesFlagged"),
            g("sunsetPassed"),
            g("noCounterpart")
        );
        let tg = if self.tax_grades.is_empty() {
            String::new()
        } else {
            let parts: Vec<String> = self.tax_grades.iter().map(|(k, v)| format!("{k} {v}")).collect();
            format!(": {}", parts.join(", "))
        };
        println!(
            "[4b tax] 누진 구간표 {}개 중 {}개 형식화 ({}행, 못 읽은 행 {}), 결함 {}{tg}",
            self.tax_tables, self.tax_read, self.tax_rows, self.tax_row_failed, self.tax_faults
        );
    }

    pub fn all_mods(&self) -> Vec<String> {
        let mut out = Vec::new();
        out.extend(self.tmods.iter().cloned());
        out.extend(self.emods.iter().cloned());
        out.extend(self.cmods.iter().cloned());
        out.extend(self.mmods.iter().cloned());
        out
    }
}

struct Done {
    law: Option<Law>,
    cap_law: Option<Law>,
    is_context: bool,
    lname: String,
    id: String,
    tables: Vec<ktax::Table>,
    brackets: String,
    roles: String,
}

fn work_law(l: Law, keep_cap: bool) -> Result<Done, ValueError> {
    let is_context = l.is_context();
    let id = l.id_str();
    let lname = l.lname();
    if is_context {
        return Ok(Done {
            law: None,
            cap_law: if keep_cap { Some(l) } else { None },
            is_context: true,
            lname,
            id,
            tables: Vec::new(),
            brackets: String::new(),
            roles: String::new(),
        });
    }
    let tables = ktax::scan_law(&l)?;
    let mut brackets = String::new();
    for t in &tables {
        ktax::table_json(t).write(&mut brackets);
        brackets.push('\n');
    }
    let id_j = match &l.id {
        serde_json::Value::String(s) => J::Str(s.clone()),
        serde_json::Value::Number(n) => J::I(n.as_i64().expect("법령 id")),
        v => panic!("법령 id: {v}"),
    };
    let mut roles = String::new();
    for n in kmirror::law_numbers(&l, false)? {
        kmirror::number_role_line(&id_j, &n, &mut roles);
    }
    let keep_mirror = lname == kmirror::LOCAL || kmirror::NATIONAL.contains(&lname.as_str());
    let (law, cap_law) = if keep_cap {
        (keep_mirror.then(|| l.clone()), Some(l))
    } else {
        (keep_mirror.then_some(l), None)
    };
    Ok(Done {
        law,
        cap_law,
        is_context: false,
        lname,
        id,
        tables,
        brackets,
        roles,
    })
}

fn work_line(line: &str, keep_cap: bool) -> Result<Option<Done>, Result<ValueError, String>> {
    let Some(l) = Law::from_line(line).map_err(Err)? else {
        return Ok(None);
    };
    work_law(l, keep_cap).map(Some).map_err(Ok)
}

fn with_pool<T: Send>(jobs: usize, f: impl FnOnce() -> T + Send) -> T {
    if jobs > 0 {
        rayon::ThreadPoolBuilder::new()
            .num_threads(jobs)
            .build()
            .expect("스레드 풀을 만들지 못함")
            .install(f)
    } else {
        f()
    }
}

fn finish_stage(
    tables: Vec<ktax::Table>,
    by_first: &HashMap<String, (usize, String)>,
    keep: &HashMap<String, Law>,
    cap_laws: Option<&[Law]>,
    n_roles: i64,
    out: &Path,
    no_lean: bool,
) -> Result<TablesSummary, Result<ValueError, String>> {
    // [4b tax]
    let tmods = if no_lean { vec![] } else { ktax::emit(&tables, out) };
    let mut tax_grades: BTreeMap<String, i64> = BTreeMap::new();
    for t in &tables {
        for f in &t.faults {
            *tax_grades.entry(format!("{}/{}", f.grade.unwrap(), f.kind)).or_default() += 1;
        }
    }
    let tax_read = tables.iter().filter(|t| !t.rows.is_empty() && t.failed.is_empty()).count();
    let tax_rows = tables.iter().map(|t| t.rows.len()).sum();
    let tax_row_failed = tables.iter().map(|t| t.failed.len()).sum();
    let tax_faults = tables.iter().map(|t| t.faults.len()).sum();

    // [4c equiv]
    let eqs = kequiv::scan(&tables);
    {
        let mut f = BufWriter::new(File::create(out.join("equiv.jsonl")).unwrap());
        for e in &eqs {
            f.write_all((e.json.dumps() + "\n").as_bytes()).unwrap();
        }
    }
    let emods = if no_lean { vec![] } else { kequiv::emit(&eqs, &tables, out) };
    let cnt = |s: &str| eqs.iter().filter(|e| e.status == s).count();

    // [4c cap]
    let (cps, cwhy, cmods) = match cap_laws {
        Some(ls) => kcap::run(ls, out, !no_lean).map_err(Ok)?,
        None => (Vec::new(), BTreeMap::new(), Vec::new()),
    };
    let cap_violated = cps.iter().filter(|c| !c.ok).count();

    // [4d mirror]
    let names = [kmirror::LOCAL, kmirror::NATIONAL[0], kmirror::NATIONAL[1]];
    let have = names.iter().all(|n| keep.contains_key(*n));
    let numbers: Vec<Vec<kmirror::Num>> = if have {
        names
            .iter()
            .map(|n| kmirror::law_numbers(&keep[*n], true).map_err(Ok))
            .collect::<Result<Vec<_>, _>>()?
    } else {
        vec![]
    };
    if have {
        for n in names {
            let id = &by_first[n].1;
            let winner = by_first.iter().filter(|(_, v)| &v.1 == id).max_by_key(|(_, v)| v.0).unwrap().0;
            if winner != n {
                return Err(Err(format!("지원하지 않는 입력: 「{n}」과 「{winner}」이 같은 법령 id {id} 를 쓴다")));
            }
        }
    }
    let pack = if have {
        let mut it = numbers.into_iter();
        let ls = [&keep[names[0]], &keep[names[1]], &keep[names[2]]];
        let idj = |l: &Law| match &l.id {
            serde_json::Value::String(s) => J::Str(s.clone()),
            serde_json::Value::Number(n) => J::I(n.as_i64().unwrap()),
            v => panic!("법령 id: {v}"),
        };
        Some(kmirror::Pack {
            laws: ls,
            ids: [idj(ls[0]), idj(ls[1]), idj(ls[2])],
            numbers: [it.next().unwrap(), it.next().unwrap(), it.next().unwrap()],
        })
    } else {
        None
    };
    let (mjs, mitems, mut mst) = kmirror::scan(pack.as_ref()).map_err(Ok)?;
    mst.insert("numberRoles".into(), n_roles);
    {
        let mut f = BufWriter::new(File::create(out.join("mirrors.jsonl")).unwrap());
        for j in &mjs {
            f.write_all((j.dumps() + "\n").as_bytes()).unwrap();
        }
    }
    let mmods = if no_lean { vec![] } else { kmirror::emit(&mitems, out) };

    Ok(TablesSummary {
        tax_tables: tables.len(),
        tax_read,
        tax_rows,
        tax_row_failed,
        tax_faults,
        tax_grades,
        equiv_pairs: eqs.len(),
        equiv_ok: cnt("ok"),
        equiv_counterexample: cnt("counterexample"),
        equiv_hold: cnt("hold"),
        cap_pairs: cps.len(),
        cap_violated,
        cap_why: cwhy,
        mirror: mst,
        tmods,
        emods,
        cmods,
        mmods,
    })
}

pub fn run_jsonl(
    laws_path: &str,
    out: &Path,
    no_lean: bool,
    with_kcap: bool,
    jobs: usize,
) -> Result<TablesSummary, Result<ValueError, String>> {
    std::fs::create_dir_all(out).map_err(|e| Err(format!("{}: {e}", out.display())))?;
    let input: Box<dyn BufRead + Send> = if laws_path == "-" {
        Box::new(BufReader::new(std::io::stdin()))
    } else {
        Box::new(BufReader::with_capacity(
            1 << 20,
            File::open(laws_path).map_err(|e| Err(format!("법령 JSONL 을 열지 못함: {e}")))?,
        ))
    };
    let mut fb = BufWriter::new(File::create(out.join("brackets.jsonl")).unwrap());
    let mut fr = BufWriter::new(File::create(out.join("number_roles.jsonl")).unwrap());
    let mut tables: Vec<ktax::Table> = Vec::new();
    let mut by_first: HashMap<String, (usize, String)> = HashMap::new();
    let mut keep: HashMap<String, Law> = HashMap::new();
    let mut cap_laws: Vec<Law> = Vec::new();
    let mut n_roles = 0i64;
    let mut seq = 0usize;
    let mut lines = input.lines();

    with_pool(jobs, || -> Result<(), Result<ValueError, String>> {
        loop {
            let mut win = Vec::with_capacity(WINDOW);
            for l in lines.by_ref() {
                let l = l.map_err(|e| Err(format!("입력을 읽지 못함: {e}")))?;
                if l.trim().is_empty() {
                    continue;
                }
                win.push(l);
                if win.len() == WINDOW {
                    break;
                }
            }
            if win.is_empty() {
                break;
            }
            let res: Vec<_> = win.par_iter().map(|l| work_line(l, with_kcap)).collect();
            drop(win);
            for r in res {
                let Some(d) = r? else { continue };
                if let Some(cl) = d.cap_law {
                    cap_laws.push(cl);
                }
                if d.is_context {
                    continue;
                }
                fb.write_all(d.brackets.as_bytes()).unwrap();
                fr.write_all(d.roles.as_bytes()).unwrap();
                n_roles += d.roles.bytes().filter(|&b| b == b'\n').count() as i64;
                tables.extend(d.tables);
                let e = by_first.entry(d.lname.clone()).or_insert((seq, String::new()));
                e.1 = d.id;
                seq += 1;
                if let Some(l) = d.law {
                    keep.insert(d.lname, l);
                }
            }
        }
        Ok(())
    })?;
    fb.flush().unwrap();
    fr.flush().unwrap();

    finish_stage(
        tables,
        &by_first,
        &keep,
        with_kcap.then_some(cap_laws.as_slice()),
        n_roles,
        out,
        no_lean,
    )
}

pub fn run_laws(
    laws: &[Law],
    out: &Path,
    no_lean: bool,
    with_kcap: bool,
    jobs: usize,
) -> Result<TablesSummary, Result<ValueError, String>> {
    std::fs::create_dir_all(out).map_err(|e| Err(format!("{}: {e}", out.display())))?;
    let mut fb = BufWriter::new(File::create(out.join("brackets.jsonl")).unwrap());
    let mut fr = BufWriter::new(File::create(out.join("number_roles.jsonl")).unwrap());
    let mut tables: Vec<ktax::Table> = Vec::new();
    let mut by_first: HashMap<String, (usize, String)> = HashMap::new();
    let mut keep: HashMap<String, Law> = HashMap::new();
    let mut n_roles = 0i64;
    let mut seq = 0usize;

    let res: Vec<Result<Done, ValueError>> = with_pool(jobs, || laws.par_iter().map(|l| work_law(l.clone(), false)).collect());
    for r in res {
        let d = r.map_err(Ok)?;
        if d.is_context {
            continue;
        }
        fb.write_all(d.brackets.as_bytes()).unwrap();
        fr.write_all(d.roles.as_bytes()).unwrap();
        n_roles += d.roles.bytes().filter(|&b| b == b'\n').count() as i64;
        tables.extend(d.tables);
        let e = by_first.entry(d.lname.clone()).or_insert((seq, String::new()));
        e.1 = d.id;
        seq += 1;
        if let Some(l) = d.law {
            keep.insert(d.lname, l);
        }
    }
    fb.flush().unwrap();
    fr.flush().unwrap();

    finish_stage(
        tables,
        &by_first,
        &keep,
        with_kcap.then_some(laws),
        n_roles,
        out,
        no_lean,
    )
}

//! klaw-tables: 빌드 tables 단계(ksem/klawc.py stage_tables) 가운데 ktax·kequiv·kmirror 를 Rust 로.
//! kcap(위임 한도)은 klaw-num 몫이라 여기서 돌리지 않는다.
//!
//! klaw-tables run --laws LAWS.jsonl --out OUT [--no-lean] [--jobs N]
//!   LAWS.jsonl: 한 줄에 법령 dict 하나(b.laws 순서) 또는 klaw-xml 의 {"file","law","err"}
//!   OUT 에 brackets.jsonl, equiv.jsonl, number_roles.jsonl, mirrors.jsonl 과 (--no-lean 이 아니면)
//!   lean/KLawC/{Brackets/*.lean, Equivs/P*.lean, Mirrors.lean} 을 쓰고, 표준 출력에 통계 JSON 한 줄.
//! klaw-tables amend --laws LAWS.jsonl --out OUT [--no-lean] [--jobs N]
//!   kamend_impact.run (src/kamend.rs): amend_impact.jsonl, lean/KLawC/AmendImpact.lean

mod frac;
mod json;
mod kamend;
mod kdeleg;
mod kequiv;
mod khours;
mod klimit;
mod kmirror;
mod kquorum;
mod ksurch;
mod ktax;
mod ktrty;
mod law;
mod probe;
mod lean;
mod py;
#[allow(dead_code)]
mod pytables;
mod re;
mod specs;

use json::J;
use law::Law;
use rayon::prelude::*;
use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};

const WINDOW: usize = 256;

fn die(e: frac::ValueError) -> ! {
    eprintln!("ValueError: {}", e.0);
    std::process::exit(2);
}

struct Done {
    law: Option<Law>, // 대응 검사에 쓸 법령이면 남긴다
    lname: String,
    id: String,
    tables: Vec<ktax::Table>,
    brackets: String,
    roles: String,
}

fn work(line: &str) -> Result<Option<Done>, frac::ValueError> {
    let Some(l) = Law::from_line(line).unwrap_or_else(|e| {
        eprintln!("{e}");
        std::process::exit(2)
    }) else {
        return Ok(None);
    };
    if l.is_context() {
        // `--part K/N` 의 지방세특례제한법 샤드에서 조문 본문이 보존된 국세 대응법은 mirror 용으로만 유지한다 (#561).
        let lname = l.lname();
        if kmirror::NATIONAL.contains(&lname.as_str())
            && l.articles.iter().any(|a| !a.text.is_empty() || a.paras.iter().any(|p| !p.text.is_empty()))
        {
            return Ok(Some(Done {
                id: l.id_str(),
                lname,
                law: Some(l),
                tables: Vec::new(),
                brackets: String::new(),
                roles: String::new(),
            }));
        }
        return Ok(None);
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
    let lname = l.lname();
    let keep = lname == kmirror::LOCAL || kmirror::NATIONAL.contains(&lname.as_str());
    Ok(Some(Done { id: l.id_str(), lname, law: if keep { Some(l) } else { None }, tables, brackets, roles }))
}

struct AllDone {
    law: Law,
    mirror_track: bool,
    mirror_keep: bool,
    lname: String,
    id: String,
    tables: Vec<ktax::Table>,
    brackets: String,
    roles: String,
}

fn work_all(line: &str) -> Result<Option<AllDone>, frac::ValueError> {
    let Some(l) = Law::from_line_compact(line).unwrap_or_else(|e| {
        eprintln!("{e}");
        std::process::exit(2)
    }) else {
        return Ok(None);
    };
    let lname = l.lname();
    let id = l.id_str();
    if l.is_context() {
        let preserved_nat = kmirror::NATIONAL.contains(&lname.as_str())
            && l.articles.iter().any(|a| !a.text.is_empty() || a.paras.iter().any(|p| !p.text.is_empty()));
        return Ok(Some(AllDone {
            law: l,
            mirror_track: preserved_nat,
            mirror_keep: preserved_nat,
            lname,
            id,
            tables: Vec::new(),
            brackets: String::new(),
            roles: String::new(),
        }));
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
    let mirror_keep = lname == kmirror::LOCAL || kmirror::NATIONAL.contains(&lname.as_str());
    Ok(Some(AllDone {
        law: l,
        mirror_track: true,
        mirror_keep,
        lname,
        id,
        tables,
        brackets,
        roles,
    }))
}

fn finish_run_summary(
    tables: &[ktax::Table],
    by_first: &HashMap<String, (usize, String)>,
    keep: &HashMap<String, Law>,
    n_roles: i64,
    out: &Path,
    no_lean: bool,
) -> J {
    let tmods = if no_lean { vec![] } else { ktax::emit(tables, out) };
    let mut grades: BTreeMap<String, i64> = BTreeMap::new();
    for t in tables {
        for f in &t.faults {
            *grades.entry(format!("{}/{}", f.grade.unwrap(), f.kind)).or_default() += 1;
        }
    }
    let read = tables.iter().filter(|t| !t.rows.is_empty() && t.failed.is_empty()).count();
    let tax = J::Obj(vec![
        ("tables", J::I(tables.len() as i64)),
        ("read", J::I(read as i64)),
        ("rows", J::I(tables.iter().map(|t| t.rows.len() as i64).sum())),
        ("row_failed", J::I(tables.iter().map(|t| t.failed.len() as i64).sum())),
        ("faults", J::I(tables.iter().map(|t| t.faults.len() as i64).sum())),
    ]);

    let eqs = kequiv::scan(tables);
    {
        let mut f = BufWriter::new(File::create(out.join("equiv.jsonl")).unwrap());
        for e in &eqs {
            f.write_all((e.json.dumps() + "\n").as_bytes()).unwrap();
        }
    }
    let emods = if no_lean { vec![] } else { kequiv::emit(&eqs, tables, out) };
    let cnt = |s: &str| J::I(eqs.iter().filter(|e| e.status == s).count() as i64);
    let equiv = J::Obj(vec![
        ("pairs", J::I(eqs.len() as i64)),
        ("ok", cnt("ok")),
        ("counterexample", cnt("counterexample")),
        ("hold", cnt("hold")),
    ]);

    let names = [kmirror::LOCAL, kmirror::NATIONAL[0], kmirror::NATIONAL[1]];
    let have = names.iter().all(|n| keep.contains_key(*n))
        && keep.get(kmirror::LOCAL).is_some_and(|l| !l.is_context());
    let numbers: Vec<Vec<kmirror::Num>> = if have {
        names.iter().map(|n| kmirror::law_numbers(&keep[*n], true).unwrap_or_else(|e| die(e))).collect()
    } else {
        vec![]
    };
    if have {
        for n in names {
            let id = &by_first[n].1;
            let winner = by_first.iter().filter(|(_, v)| &v.1 == id).max_by_key(|(_, v)| v.0).unwrap().0;
            if winner != n {
                eprintln!("지원하지 않는 입력: 「{n}」과 「{winner}」이 같은 법령 id {id} 를 쓴다");
                std::process::exit(2);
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
    let (mjs, mitems, mut mst) = kmirror::scan(pack.as_ref()).unwrap_or_else(|e| die(e));
    mst.insert("numberRoles".into(), n_roles);
    {
        let mut f = BufWriter::new(File::create(out.join("mirrors.jsonl")).unwrap());
        for j in &mjs {
            f.write_all((j.dumps() + "\n").as_bytes()).unwrap();
        }
    }
    let mmods = if no_lean { vec![] } else { kmirror::emit(&mitems, out) };

    let strs = |v: &[String]| J::Arr(v.iter().map(|s| J::s(s)).collect());
    J::Obj(vec![
        ("tax", tax),
        ("tax_grades", J::Arr(grades.iter().map(|(k, v)| J::Arr(vec![J::s(k), J::I(*v)])).collect())),
        ("equiv", equiv),
        ("mirror", J::Obj(mst.iter().map(|(k, v)| (Box::leak(k.clone().into_boxed_str()) as &'static str, J::I(*v))).collect())),
        ("tmods", strs(&tmods)),
        ("emods", strs(&emods)),
        ("mmods", strs(&mmods)),
    ])
}

/// `stage_tables` 의 7개 `klaw-tables` 서브패스(`run`, `deleg`, `surch`, `limit`, `amend`, `quorum`, `hours`)를
/// 단일 JSONL 스트리밍 적재 1회로 통합 실행해 중복 파싱과 동시 프로세스 힙 중첩을 없앤다 (#576).
fn run_all(args: &[String]) {
    let (mut laws_path, mut out, mut date, mut hours_date, mut files_list, mut no_lean, mut jobs) = (
        None::<String>,
        None::<PathBuf>,
        String::new(),
        None::<String>,
        String::new(),
        false,
        0usize,
    );
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--laws" => {
                laws_path = Some(args[i + 1].clone());
                i += 1;
            }
            "--out" => {
                out = Some(PathBuf::from(&args[i + 1]));
                i += 1;
            }
            "--date" => {
                date = args[i + 1].clone();
                i += 1;
            }
            "--hours-date" => {
                hours_date = Some(args[i + 1].clone());
                i += 1;
            }
            "--files-list" => {
                files_list = args[i + 1].clone();
                i += 1;
            }
            "--jobs" => {
                jobs = args[i + 1].parse().unwrap();
                i += 1;
            }
            "--no-lean" => no_lean = true,
            a => {
                eprintln!("모르는 인자 {a}");
                std::process::exit(2);
            }
        }
        i += 1;
    }
    let out = out.expect("--out");
    let laws_path = laws_path.expect("--laws");
    let eff_hours_date = hours_date.unwrap_or_else(|| date.clone());
    if jobs > 0 {
        let _ = rayon::ThreadPoolBuilder::new().num_threads(jobs).build_global();
    }
    std::fs::create_dir_all(&out).unwrap();

    let input: Box<dyn BufRead> = if laws_path == "-" {
        Box::new(BufReader::new(std::io::stdin()))
    } else {
        Box::new(BufReader::with_capacity(1 << 20, File::open(&laws_path).expect("법령 JSONL 을 열지 못함")))
    };
    let mut fb = BufWriter::new(File::create(out.join("brackets.jsonl")).unwrap());
    let mut fr = BufWriter::new(File::create(out.join("number_roles.jsonl")).unwrap());
    let mut tables: Vec<ktax::Table> = Vec::new();
    let mut by_first: HashMap<String, (usize, String)> = HashMap::new();
    let mut keep: HashMap<String, Law> = HashMap::new();
    let mut amend_kept: Vec<Law> = Vec::new();
    let mut laws: Vec<Law> = Vec::new();
    let mut n_roles = 0i64;
    let mut seq = 0usize;
    let mut lines = input.lines();
    loop {
        let mut win = Vec::with_capacity(WINDOW);
        for l in lines.by_ref() {
            let l = l.expect("입력을 읽지 못함");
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
        let res: Vec<_> = win.par_iter().map(|l| work_all(l)).collect();
        drop(win);
        for r in res {
            let Some(d) = r.unwrap_or_else(|e| die(e)) else { continue };
            fb.write_all(d.brackets.as_bytes()).unwrap();
            fr.write_all(d.roles.as_bytes()).unwrap();
            n_roles += d.roles.bytes().filter(|&b| b == b'\n').count() as i64;
            tables.extend(d.tables);
            if d.mirror_track {
                let e = by_first.entry(d.lname.clone()).or_insert((seq, String::new()));
                e.1 = d.id;
                seq += 1;
            }
            if d.mirror_keep {
                keep.insert(d.lname, d.law.clone());
            }
            if kamend::is_kept_law(&d.law) {
                amend_kept.push(d.law.clone());
            }
            laws.push(d.law);
        }
    }
    fb.flush().unwrap();
    fr.flush().unwrap();

    let sres = finish_run_summary(&tables, &by_first, &keep, n_roles, &out, no_lean);
    drop(tables);
    drop(by_first);
    drop(keep);

    let surch = ksurch::run(&laws, &out, no_lean).unwrap_or_else(|e| {
        eprintln!("{e}");
        std::process::exit(2);
    });
    // `ksurch` 이후 단계(`amend`, `deleg`, `limit`, `quorum`, `hours`)는 `annexes`·`plain_text` 를 읽지 않으므로 즉시 해제한다.
    for l in &mut laws {
        l.annexes = Vec::new();
        l.plain_text = None;
    }

    let amend = kamend::run_with_kept(&amend_kept, &out, no_lean).unwrap_or_else(|e| die(e));
    drop(amend_kept);
    for l in &mut laws {
        l.amendment = String::new();
    }

    let deleg = kdeleg::run(&laws, &out, &date, no_lean);
    let limit = klimit::run(&laws, &out, no_lean);
    let quorum = kquorum::run(&laws, &out, no_lean);

    let mut files = Vec::new();
    if !files_list.is_empty() && Path::new(&files_list).exists() {
        if let Ok(s) = std::fs::read_to_string(&files_list) {
            for ln in s.lines() {
                if !ln.is_empty() {
                    files.push(ln.to_string());
                }
            }
        }
    }
    let hours = khours::run(&laws, &out, no_lean, &eff_hours_date, &files).unwrap_or_else(|e| {
        eprintln!("{e}");
        std::process::exit(2);
    });

    let all_summary = J::Obj(vec![
        ("run", sres),
        ("deleg", deleg),
        ("surch", surch),
        ("limit", limit),
        ("amend", amend),
        ("quorum", quorum),
        ("hours", hours),
    ]);
    println!("{}", all_summary.dumps());
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() >= 2 && args[1] == "all" {
        run_all(&args[2..]);
        return;
    }
    if args.len() >= 2 && args[1] == "probe" {
        probe::run();
        return;
    }
    if args.len() >= 2 && args[1] == "amend" {
        kamend::main(&args[2..]);
        return;
    }
    if args.len() >= 2 && args[1] == "deleg" {
        kdeleg::main(&args[2..]);
        return;
    }
    if args.len() >= 2 && args[1] == "quorum" {
        kquorum::main(&args[2..]);
        return;
    }
    if args.len() >= 2 && args[1] == "hours" {
        khours::main(&args[2..]);
        return;
    }
    if args.len() >= 2 && args[1] == "surch" {
        ksurch::main(&args[2..]);
        return;
    }
    if args.len() >= 2 && args[1] == "limit" {
        klimit::main(&args[2..]);
        return;
    }
    if args.len() >= 2 && args[1] == "trty" {
        ktrty::main(&args[2..]);
        return;
    }
    if args.len() < 2 || args[1] != "run" {
        eprintln!("쓰임: klaw-tables all|run|amend|deleg|quorum|hours|surch|limit|trty --laws LAWS.jsonl --out OUT [--no-lean] [--jobs N]");
        std::process::exit(2);
    }
    let (mut laws_path, mut out, mut no_lean, mut jobs) = (None, None, false, 0usize);
    let mut i = 2;
    while i < args.len() {
        match args[i].as_str() {
            "--laws" => {
                laws_path = Some(args[i + 1].clone());
                i += 1
            }
            "--out" => {
                out = Some(PathBuf::from(&args[i + 1]));
                i += 1
            }
            "--jobs" => {
                jobs = args[i + 1].parse().unwrap();
                i += 1
            }
            "--no-lean" => no_lean = true,
            a => {
                eprintln!("모르는 인자 {a}");
                std::process::exit(2)
            }
        }
        i += 1;
    }
    let out = out.expect("--out");
    let laws_path = laws_path.expect("--laws");
    if jobs > 0 {
        rayon::ThreadPoolBuilder::new().num_threads(jobs).build_global().unwrap();
    }
    std::fs::create_dir_all(&out).unwrap();
    let input: Box<dyn BufRead> = if laws_path == "-" {
        Box::new(BufReader::new(std::io::stdin()))
    } else {
        Box::new(BufReader::with_capacity(1 << 20, File::open(&laws_path).expect("법령 JSONL 을 열지 못함")))
    };
    let mut fb = BufWriter::new(File::create(out.join("brackets.jsonl")).unwrap());
    let mut fr = BufWriter::new(File::create(out.join("number_roles.jsonl")).unwrap());
    let mut tables: Vec<ktax::Table> = Vec::new();
    // by = {lname: law}: 마지막 법령이 남고, 순서는 lname 이 처음 나온 자리
    let mut by_first: HashMap<String, (usize, String)> = HashMap::new();
    let mut keep: HashMap<String, Law> = HashMap::new();
    let mut n_roles = 0i64;
    let mut seq = 0usize;
    let mut lines = input.lines();
    loop {
        let mut win = Vec::with_capacity(WINDOW);
        for l in lines.by_ref() {
            let l = l.expect("입력을 읽지 못함");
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
        let res: Vec<_> = win.par_iter().map(|l| work(l)).collect();
        drop(win);
        for r in res {
            let Some(d) = r.unwrap_or_else(|e| die(e)) else { continue };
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
    fb.flush().unwrap();
    fr.flush().unwrap();

    let summary = finish_run_summary(&tables, &by_first, &keep, n_roles, &out, no_lean);
    println!("{}", summary.dumps());
}

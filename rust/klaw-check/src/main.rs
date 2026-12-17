//! klaw-check CLI. 입력·출력은 모두 JSONL(한 줄에 dict 하나, 파이썬 json.dumps(ensure_ascii=False) 형식).
//!
//! klaw-check check --laws F [--laws-wrapped] --refs F --deleg F (--junyong-idx F | --junyong F) [--annex F]
//!     [--date YYYYMMDD] [--detc DIR,DIR --snapshot YYYYMMDD] --faults-out F [--refs-out F] [--ok-out F]
//!     [--stats-out F] [--jobs N]

use klaw_check::py::{dumps, Code};
use klaw_check::serde_json::{self, Map, Value};
use klaw_check::{compact_law, detc_file, glob_xml, jun_nodes, parse_basis_date, Checker, LawIn, Node, Wrapped};
use rayon::prelude::*;
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{BufRead, BufReader, BufWriter, Write};

type Obj = Map<String, Value>;

fn die(msg: String) -> ! {
    eprintln!("klaw-check: {msg}");
    std::process::exit(2)
}

struct Args {
    laws: String,
    laws_wrapped: Option<bool>,
    refs: String,
    deleg: String,
    junyong_idx: Option<String>,
    junyong: Option<String>,
    annex: Option<String>,
    date: String,
    detc: Vec<String>,
    snapshot: String,
    faults_out: String,
    refs_out: Option<String>,
    ok_out: Option<String>,
    stats_out: Option<String>,
    jobs: usize,
}

fn parse_args() -> Args {
    let mut it = std::env::args().skip(1);
    if it.next().as_deref() != Some("check") {
        die("사용법: klaw-check check --laws F --refs F --deleg F (--junyong-idx F | --junyong F) [--annex F] [--date D] [--detc DIRS --snapshot D] --faults-out F [--refs-out F] [--ok-out F] [--stats-out F] [--jobs N]".into());
    }
    let mut a = Args {
        laws: String::new(),
        laws_wrapped: None,
        refs: String::new(),
        deleg: String::new(),
        junyong_idx: None,
        junyong: None,
        annex: None,
        date: String::new(),
        detc: vec![],
        snapshot: String::new(),
        faults_out: String::new(),
        refs_out: None,
        ok_out: None,
        stats_out: None,
        jobs: 0,
    };
    while let Some(k) = it.next() {
        let mut v = || it.next().unwrap_or_else(|| die(format!("{k} 에 값이 없다")));
        match k.as_str() {
            "--laws" => a.laws = v(),
            "--laws-wrapped" => a.laws_wrapped = Some(true),
            "--laws-plain" => a.laws_wrapped = Some(false),
            "--refs" => a.refs = v(),
            "--deleg" => a.deleg = v(),
            "--junyong-idx" => a.junyong_idx = Some(v()),
            "--junyong" => a.junyong = Some(v()),
            "--annex" => a.annex = Some(v()),
            "--date" => a.date = v(),
            "--detc" => a.detc = v().split(',').filter(|x| !x.is_empty()).map(String::from).collect(),
            "--snapshot" => a.snapshot = v(),
            "--faults-out" => a.faults_out = v(),
            "--refs-out" => a.refs_out = Some(v()),
            "--ok-out" => a.ok_out = Some(v()),
            "--stats-out" => a.stats_out = Some(v()),
            "--jobs" => a.jobs = v().parse().unwrap_or_else(|_| die("--jobs 는 정수".into())),
            _ => die(format!("모르는 인자: {k}")),
        }
    }
    if a.laws.is_empty() || a.refs.is_empty() || a.deleg.is_empty() || a.faults_out.is_empty() {
        die("--laws, --refs, --deleg, --faults-out 는 꼭 있어야 한다".into());
    }
    if a.junyong_idx.is_none() == a.junyong.is_none() {
        die("--junyong-idx 와 --junyong 가운데 하나만".into());
    }
    if !a.detc.is_empty() && a.snapshot.is_empty() {
        die("--detc 에는 --snapshot YYYYMMDD 가 필요하다".into());
    }
    a
}

fn open(p: &str) -> BufReader<File> {
    BufReader::with_capacity(1 << 20, File::open(p).unwrap_or_else(|e| die(format!("{p}: {e}"))))
}
fn create(p: &str) -> BufWriter<File> {
    BufWriter::with_capacity(1 << 20, File::create(p).unwrap_or_else(|e| die(format!("{p}: {e}"))))
}

/// 빈 줄을 뺀 줄을 n개씩 묶어 읽는다
fn windows(p: &str, n: usize, mut f: impl FnMut(Vec<String>)) {
    let mut buf = Vec::with_capacity(n);
    for line in open(p).lines() {
        let line = line.unwrap_or_else(|e| die(format!("{p}: {e}")));
        if line.trim().is_empty() {
            continue;
        }
        buf.push(line);
        if buf.len() == n {
            f(std::mem::take(&mut buf));
        }
    }
    if !buf.is_empty() {
        f(buf);
    }
}

fn parse_obj(line: &str, what: &str) -> Obj {
    match serde_json::from_str::<Value>(line) {
        Ok(Value::Object(o)) => o,
        Ok(_) => die(format!("{what}: dict 가 아닌 줄")),
        Err(e) => die(format!("{what}: {e}")),
    }
}

fn line_of(o: &Obj) -> String {
    let mut s = String::new();
    dumps(&mut s, &Value::Object(o.clone()));
    s.push('\n');
    s
}

fn write_obj(w: &mut impl Write, o: &Obj) {
    w.write_all(line_of(o).as_bytes()).unwrap_or_else(|e| die(format!("쓰기: {e}")));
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

fn main() {
    let a = parse_args();
    if a.jobs > 0 {
        rayon::ThreadPoolBuilder::new().num_threads(a.jobs).build_global().ok();
    }
    let date = parse_basis_date(&a.date).unwrap_or_else(|e| die(e));
    let want_amend = !a.detc.is_empty();

    // 1. 법령: 검사에 쓰는 뼈대만 남긴다 (본문은 버린다)
    let wrapped = a.laws_wrapped.unwrap_or_else(|| {
        let mut first = String::new();
        for l in open(&a.laws).lines() {
            let l = l.unwrap_or_default();
            if !l.trim().is_empty() {
                first = l;
                break;
            }
        }
        matches!(serde_json::from_str::<Value>(&first), Ok(Value::Object(o)) if o.contains_key("err") && o.contains_key("law"))
    });
    let mut laws = Vec::new();
    windows(&a.laws, 256, |buf| {
        let got: Vec<_> = buf
            .par_iter()
            .map(|line| {
                let law: Option<LawIn> = if wrapped {
                    let w: Wrapped = serde_json::from_str(line).map_err(|e| e.to_string())?;
                    if let Some(err_msg) = w.err_message() {
                        return Err(format!("wrapped law error: {err_msg}"));
                    }
                    w.law
                } else {
                    Some(serde_json::from_str::<LawIn>(line).map_err(|e| e.to_string())?)
                };
                law.map(|l| compact_law(l, &date, want_amend)).transpose()
            })
            .collect();
        for g in got {
            match g {
                Ok(Some(l)) => laws.push(l),
                Ok(None) => {}
                Err(e) => die(format!("laws: {e}")),
            }
        }
    });
    let ck = Checker::new(laws, date);
    let nlaws = ck.laws.len();
    let mut fo = create(&a.faults_out);
    let mut nfaults = 0usize;

    // 2. 없는 별표·별지
    if let Some(p) = &a.annex {
        windows(p, 4096, |buf| {
            let got: Vec<_> = buf.par_iter().map(|l| ck.annex_fault(&parse_obj(l, "annex"))).collect();
            for g in got {
                if let Some(f) = g.unwrap_or_else(|e| die(format!("annex: {e}"))) {
                    write_obj(&mut fo, &f);
                    nfaults += 1;
                }
            }
        });
    }
    // 3. 중복 조문번호
    for f in ck.duplicate_faults().unwrap_or_else(|e| die(e)) {
        write_obj(&mut fo, &f);
        nfaults += 1;
    }
    // 3b. 문언 신호 (signal_faults, #142)
    for l in &ck.laws {
        for f in &l.signals {
            write_obj(&mut fo, f);
            nfaults += 1;
        }
    }
    // 3c. 시행일·유효기간 (period_faults, #221)
    for l in &ck.laws {
        for f in &l.periods {
            write_obj(&mut fo, f);
            nfaults += 1;
        }
    }
    // 3d. 조항별 효력 기한 (expiry_faults, #214)
    for l in &ck.laws {
        for f in &l.expiries {
            write_obj(&mut fo, f);
            nfaults += 1;
        }
    }
    // 4. 인용
    let jidx: Option<Vec<usize>> = a.junyong_idx.as_ref().map(|p| {
        let mut v = vec![];
        windows(p, 1 << 16, |buf| {
            for l in buf {
                v.push(l.trim().parse::<usize>().unwrap_or_else(|_| die(format!("junyong-idx: {l}"))));
            }
        });
        v
    });
    let need: HashSet<usize> = jidx.iter().flatten().copied().collect();
    let mut jun_at: HashMap<usize, (Node, Node)> = HashMap::new();
    let mut ids = Interner::default();
    let mut received: HashSet<(u32, u32, Code)> = HashSet::new();
    let mut ro = a.refs_out.as_ref().map(|p| create(p));
    let mut oo = a.ok_out.as_ref().map(|p| create(p));
    let (mut nrefs, mut nok, mut next) = (0usize, 0usize, 0usize);
    windows(&a.refs, 8192, |buf| {
        let base = nrefs;
        let got: Vec<_> = buf
            .par_iter()
            .enumerate()
            .map(|(i, line)| {
                let mut r = parse_obj(line, "refs");
                let ext = matches!(r.get("dst"), Some(Value::Null));
                let out = ck.check_ref(&mut r, need.contains(&(base + i)))?;
                let fl = out.fault.as_ref().map(line_of);
                Ok::<_, String>((line_of(&r), fl, out, ext))
            })
            .collect();
        for (i, g) in got.into_iter().enumerate() {
            let (rl, fl, out, ext) = g.unwrap_or_else(|e| die(format!("refs[{}]: {e}", base + i)));
            if let Some(w) = ro.as_mut() {
                w.write_all(rl.as_bytes()).unwrap();
            }
            if out.ok {
                nok += 1;
                if let Some(w) = oo.as_mut() {
                    w.write_all(rl.as_bytes()).unwrap();
                }
            }
            next += ext as usize;
            if let Some(fl) = fl {
                fo.write_all(fl.as_bytes()).unwrap();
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
    });
    drop(ro);
    drop(oo);
    // 5. 위임 미이행 후보
    windows(&a.deleg, 4096, |buf| {
        let is_recv = |s: &str, d: &str, art: &Code| match (ids.get(s), ids.get(d)) {
            (Some(x), Some(y)) => received.contains(&(x, y, art.clone())),
            _ => false,
        };
        for l in buf {
            if let Some(f) = ck.deleg_fault(&parse_obj(&l, "deleg"), is_recv).unwrap_or_else(|e| die(format!("deleg: {e}"))) {
                write_obj(&mut fo, &f);
                nfaults += 1;
            }
        }
    });
    // 6. 부칙
    for f in ck.addendum_faults() {
        write_obj(&mut fo, &f);
        nfaults += 1;
    }
    // 7. 준용 순환
    let mut edges: Vec<(Node, Node)> = vec![];
    if let Some(ix) = &jidx {
        for i in ix {
            edges.push(jun_at.get(i).cloned().unwrap_or_else(|| die(format!("junyong-idx {i} 가 refs 밖"))));
        }
    } else if let Some(p) = &a.junyong {
        windows(p, 4096, |buf| {
            for l in buf {
                edges.push(jun_nodes(&parse_obj(&l, "junyong")).unwrap_or_else(|e| die(format!("junyong: {e}"))));
            }
        });
    }
    drop(jun_at);
    let njun = edges.len();
    for f in ck.junyong_faults(&edges) {
        write_obj(&mut fo, &f);
        nfaults += 1;
    }
    let ncheck = nfaults;
    // 8. 헌재결정례 (stage_check 처럼 결함 목록 뒤에 붙인다)
    let mut seen = 0usize;
    let mut ndetc = 0usize;
    for d in &a.detc {
        let files = glob_xml(d);
        for chunk in files.chunks(256) {
            let got: Vec<_> = chunk.par_iter().map(|f| detc_file(&ck, f, &a.snapshot)).collect();
            for (g, f) in got.into_iter().zip(chunk) {
                let (read, fs) = g.unwrap_or_else(|e| die(format!("{f}: {e}")));
                seen += read as usize;
                for x in fs {
                    write_obj(&mut fo, &x);
                    ndetc += 1;
                }
            }
        }
    }
    fo.flush().unwrap();
    if let Some(p) = &a.stats_out {
        let st = format!(
            "{{\"laws\": {nlaws}, \"refs\": {nrefs}, \"refs_external\": {next}, \"refs_ok\": {nok}, \"junyong\": {njun}, \"check_faults\": {ncheck}, \"detc_seen\": {seen}, \"detc_faults\": {ndetc}}}\n"
        );
        std::fs::write(p, st).unwrap_or_else(|e| die(format!("{p}: {e}")));
    }
}

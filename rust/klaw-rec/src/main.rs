//! klaw-rec records: 법령 JSONL 과 sem 캐시 → 법령별 (st, recs) JSONL 과 샤드 파일.

use klaw_rec::*;
use rayon::prelude::*;
use serde_json::Value;
use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};

const USAGE: &str = "usage: klaw-rec records --laws FILE --sem-dir DIR [--chains FILE] [--knp FILE] \
[--knp-collect FILE] [--kiwi-model DIR] [--kiwi-lib FILE] [--knp-templates FILE] [--knp-keep IDS.json] [--sem-version V] [--rec-dir DIR --rec-ver JSON [--rec-ids IDS.json]] [--shards DIR] [--out FILE|-] [--jobs N] [--window N]";

fn die(msg: &str) -> ! {
    eprintln!("{msg}");
    std::process::exit(2)
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(|s| s.as_str()) != Some("records") {
        die(USAGE);
    }
    let mut opt: HashMap<String, String> = HashMap::new();
    let mut i = 1;
    while i < args.len() {
        let k = args[i].trim_start_matches("--").to_string();
        let v = args.get(i + 1).cloned().unwrap_or_else(|| die(USAGE));
        opt.insert(k, v);
        i += 2;
    }
    let laws_path = opt.get("laws").unwrap_or_else(|| die(USAGE)).clone();
    let sem_dir = PathBuf::from(opt.get("sem-dir").unwrap_or_else(|| die(USAGE)));
    let jobs: usize = opt.get("jobs").map(|x| x.parse().unwrap()).unwrap_or(0);
    // 창 크기: 한 번에 들고 있는 법령 수. 큰 법령 하나의 sem 줄이 수십 MB 라 작게 둔다.
    let threads = if jobs > 0 { jobs } else { std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4) };
    let window: usize = opt.get("window").map(|x| x.parse().unwrap()).unwrap_or(threads * 4);
    let version = opt.get("sem-version").cloned();
    let chains: Option<serde_json::Map<String, Value>> = opt.get("chains").map(|p| {
        let v: Value = serde_json::from_reader(BufReader::new(File::open(p).expect("chains"))).expect("chains json");
        match v {
            Value::Object(m) => m,
            _ => die("chains must be a JSON object"),
        }
    });
    let ord_deleg: Option<std::sync::Arc<klaw_rec::rec::OrdDeleg>> = opt
        .get("ord-deleg")
        .and_then(|p| klaw_rec::rec::load_ord_deleg(p).unwrap_or_else(|e| die(&e)))
        .map(std::sync::Arc::new);
    let collect = opt.get("knp-collect").cloned();
    if collect.is_some() {
        rec::KNP_COLLECT.set(Default::default()).unwrap();
    }
    // 법령별 레코드 캐시(#180): --rec-dir 를 주면 성공한 법령(--rec-ids 가 있으면 그 법령만)의 (ver, sha, csig, st, recs) 를
    // sem/_rec/<법령>.pkl 꼴로 쓴다. 색인은 부르는 쪽이 고친다.
    let rec_dir = opt.get("rec-dir").map(PathBuf::from);
    let rec_ver = rec_dir.as_ref().map(|_| recpkl::ver_of(opt.get("rec-ver").unwrap_or_else(|| die("--rec-ver"))).unwrap_or_else(|e| die(&e)));
    let rec_ids: Option<std::collections::HashSet<String>> = opt.get("rec-ids").map(|p| {
        serde_json::from_reader(BufReader::new(File::open(p).expect("rec-ids"))).expect("rec-ids json")
    });
    if let Some(d) = &rec_dir {
        std::fs::create_dir_all(d).expect("rec dir");
    }
    let knp = opt.get("knp").map(|p| read_knp(Path::new(p)).unwrap_or_else(|e| die(&format!("knp: {e}"))));
    let knp = knp.or_else(|| live_knp(&opt).unwrap_or_else(|e| die(&e)));
    if jobs > 0 {
        rayon::ThreadPoolBuilder::new().num_threads(jobs).build_global().unwrap();
    }
    let mut out: Box<dyn Write> = match opt.get("out").map(|s| s.as_str()) {
        None | Some("-") => Box::new(BufWriter::new(std::io::stdout().lock())),
        Some(p) => Box::new(BufWriter::new(File::create(p).expect("out"))),
    };
    // run_sem 처럼 샤드 폴더의 *.jsonl 을 지우고, 받는 레코드가 있는 샤드만 처음 쓸 때 만든다
    let shard_dir = opt.get("shards").map(PathBuf::from);
    if let Some(d) = &shard_dir {
        std::fs::create_dir_all(d).expect("shards dir");
        for e in std::fs::read_dir(d).unwrap().flatten() {
            if e.path().extension().map(|x| x == "jsonl").unwrap_or(false) {
                std::fs::remove_file(e.path()).unwrap();
            }
        }
    }
    let mut files: HashMap<(&'static str, u32), BufWriter<File>> = HashMap::new();
    let rd = BufReader::new(File::open(&laws_path).expect("laws"));
    let mut lines = rd.lines();
    let (mut n_laws, mut n_err) = (0usize, 0usize);
    loop {
        let mut batch: Vec<Value> = Vec::with_capacity(window);
        for l in lines.by_ref() {
            let l = l.expect("read laws");
            if l.trim().is_empty() {
                continue;
            }
            let v: Value = serde_json::from_str(&l).expect("law json");
            // klaw-xml parse 의 줄({"file","law","err"})이면 law 를 꺼낸다
            let law = if v.get("file").is_some() && v.get("law").is_some() && v.get("articles").is_none() {
                match v.get("law") {
                    Some(Value::Null) | None => continue,
                    Some(x) => x.clone(),
                }
            } else {
                v
            };
            batch.push(law);
            if batch.len() >= window {
                break;
            }
        }
        if batch.is_empty() {
            break;
        }
        let res: Vec<(LawOut, Result<Vec<(&'static str, u32, Vec<u8>)>, String>)> = batch
            .par_iter()
            .map(|law| {
                let mut o = process_law(law, &sem_dir, version.as_deref(), chains.as_ref(), knp.as_ref(), ord_deleg.as_ref());
                if let (Some(d), Some(ver), Some(st), Some(recs)) = (&rec_dir, &rec_ver, &o.st, &o.recs) {
                    let lid = text::py_str(&o.id);
                    if rec_ids.as_ref().map(|s| s.contains(&lid)).unwrap_or(true) {
                        let w = recpkl::ctx_sig(law, chains.as_ref(), ord_deleg.as_ref()).and_then(|cs| recpkl::write_rec(d, ver, law, cs, st, recs));
                        if let Err(e) = w {
                            o.err = Some(e);
                            o.st = None;
                            o.recs = None;
                        }
                    }
                }
                let sl = match &o.recs {
                    Some(r) if shard_dir.is_some() => shard_lines(r),
                    _ => Ok(vec![]),
                };
                if let Err(e) = &sl {
                    o.err = Some(e.clone());
                    o.st = None;
                    o.recs = None;
                }
                (o, sl)
            })
            .collect();
        drop(batch);
        for (o, sl) in res {
            n_laws += 1;
            if o.err.is_some() {
                n_err += 1;
            }
            serde_json::to_writer(&mut out, &o.to_json()).unwrap();
            out.write_all(b"\n").unwrap();
            if let (Some(d), Ok(sl)) = (&shard_dir, sl) {
                if o.err.is_none() {
                    for (kind, n, b) in sl {
                        let f = files.entry((kind, n)).or_insert_with(|| {
                            BufWriter::new(File::create(d.join(format!("{kind}-{n:02}.jsonl"))).expect("shard"))
                        });
                        f.write_all(&b).unwrap();
                    }
                }
            }
        }
    }
    for (_, mut f) in files {
        f.flush().unwrap();
    }
    out.flush().unwrap();
    if let (Some(p), Some(k)) = (opt.get("knp-templates"), knp.as_ref()) {
        k.write_templates(Path::new(p)).unwrap_or_else(|e| die(&format!("knp-templates: {e}")));
    }
    if let Some(p) = collect {
        // 모은 주어 글을 정렬해 한 줄에 하나(JSON 문자열)씩
        let mut v: Vec<String> = rec::KNP_COLLECT.get().unwrap().lock().unwrap().drain().collect();
        v.sort();
        let mut w = BufWriter::new(File::create(&p).expect("knp-collect"));
        for t in v {
            serde_json::to_writer(&mut w, &t).unwrap();
            w.write_all(b"\n").unwrap();
        }
    }
    eprintln!("klaw-rec: laws={n_laws} errors={n_err}");
}


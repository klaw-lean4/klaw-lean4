//! klaw-fine: 법령 JSONL 을 읽어 과태료·벌칙 상한 대조 결과(`fines.jsonl`)를 출력.

use klaw_fine::{check_fines, read_laws_jsonl};
use std::collections::HashMap;
use std::fs::File;
use std::io::{BufReader, BufWriter, Write};

const USAGE: &str = "usage: klaw-fine run --laws FILE [--out FILE|-] [--jobs N]";

fn die(msg: &str) -> ! {
    eprintln!("{msg}");
    std::process::exit(2)
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if matches!(args.first().map(String::as_str), Some("--help" | "-h")) {
        println!("{USAGE}");
        return;
    }
    if args.first().map(String::as_str) != Some("run") {
        die(USAGE);
    }
    let mut opt: HashMap<String, String> = HashMap::new();
    let mut i = 1;
    while i < args.len() {
        if !args[i].starts_with("--") {
            die(USAGE);
        }
        let k = args[i].trim_start_matches("--").to_string();
        let v = args.get(i + 1).cloned().unwrap_or_else(|| die(USAGE));
        opt.insert(k, v);
        i += 2;
    }
    let laws_path = opt.get("laws").unwrap_or_else(|| die(USAGE)).clone();
    let jobs: usize = opt
        .get("jobs")
        .map(|x| x.parse().unwrap_or_else(|_| die(USAGE)))
        .unwrap_or(0);
    if jobs > 0 {
        rayon::ThreadPoolBuilder::new()
            .num_threads(jobs)
            .build_global()
            .unwrap();
    }

    let rd = BufReader::new(File::open(&laws_path).expect("open laws"));
    let laws = read_laws_jsonl(rd).unwrap_or_else(|e| die(&format!("klaw-fine: {e}")));
    let rows = check_fines(&laws);

    let mut out: Box<dyn Write> = match opt.get("out").map(String::as_str) {
        None | Some("-") => Box::new(BufWriter::new(std::io::stdout().lock())),
        Some(p) => Box::new(BufWriter::new(File::create(p).expect("create out"))),
    };
    for row in &rows {
        serde_json::to_writer(&mut out, row).unwrap();
        out.write_all(b"\n").unwrap();
    }
    out.flush().unwrap();
    eprintln!("klaw-fine: laws={} fines={}", laws.len(), rows.len());
}

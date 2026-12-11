//! klaw-penalty: 법령 JSONL + sem 캐시 → `penalty_targets.jsonl`, 통계 JSON, `PenaltyTargets.lean`.

use klaw_penalty::{emit_penalty_targets, penalty_targets, read_laws_jsonl};
use std::collections::HashMap;
use std::fs::File;
use std::io::{BufReader, BufWriter, Write};
use std::path::PathBuf;

const USAGE: &str = "usage: klaw-penalty run --laws FILE --sem-dir DIR [--out FILE|-] [--lean-out DIR] [--stats FILE] [--jobs N]";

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
    let sem_dir = PathBuf::from(opt.get("sem-dir").unwrap_or_else(|| die(USAGE)));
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

    let laws = read_laws_jsonl(BufReader::new(File::open(&laws_path).expect("open laws")))
        .unwrap_or_else(|e| die(&format!("klaw-penalty: {e}")));
    let (rows, stats) =
        penalty_targets(&sem_dir, &laws).unwrap_or_else(|e| die(&format!("klaw-penalty: {e}")));

    let mut out: Box<dyn Write> = match opt.get("out").map(String::as_str) {
        None | Some("-") => Box::new(BufWriter::new(std::io::stdout().lock())),
        Some(p) => {
            if let Some(parent) = PathBuf::from(p).parent() {
                if !parent.as_os_str().is_empty() {
                    std::fs::create_dir_all(parent).expect("out parent dir");
                }
            }
            Box::new(BufWriter::new(File::create(p).expect("create out")))
        }
    };
    for row in &rows {
        serde_json::to_writer(&mut out, row).unwrap();
        out.write_all(b"\n").unwrap();
    }
    out.flush().unwrap();

    if let Some(stats_path) = opt.get("stats") {
        let mut f = BufWriter::new(File::create(stats_path).expect("create stats"));
        serde_json::to_writer(&mut f, &stats).unwrap();
        f.write_all(b"\n").unwrap();
        f.flush().unwrap();
    }
    if let Some(lean_out) = opt.get("lean-out") {
        emit_penalty_targets(&rows, &PathBuf::from(lean_out))
            .unwrap_or_else(|e| die(&format!("emit lean: {e}")));
    }

    let refs = stats.get("penalty_refs").copied().unwrap_or(0);
    eprintln!(
        "klaw-penalty: laws={} penalty_refs={} candidates={}",
        laws.len(),
        refs,
        rows.len()
    );
}

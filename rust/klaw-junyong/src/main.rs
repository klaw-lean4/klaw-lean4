//! klaw-junyong: 위임 사슬(`chains`)과 치환을 갖춘 준용 전파(`propagate`) CLI.

use klaw_junyong::{
    delegation_chains, propagate_junyong, read_json_array_or_jsonl, read_laws_values,
};
use klaw_rec::read_knp;
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::fs::File;
use std::io::{BufReader, BufWriter, Write};
use std::path::PathBuf;

const USAGE: &str = "\
usage:
  klaw-junyong chains    --laws FILE --refs FILE [--out FILE|-]
  klaw-junyong propagate --laws FILE --junyong FILE --out DIR [--chains FILE] [--knp FILE]";

fn die(msg: &str) -> ! {
    eprintln!("{msg}");
    std::process::exit(2)
}

fn parse_opts(args: &[String]) -> HashMap<String, String> {
    let mut opt = HashMap::new();
    let mut i = 0;
    while i < args.len() {
        if !args[i].starts_with("--") {
            die(USAGE);
        }
        let k = args[i].trim_start_matches("--").to_string();
        let v = args.get(i + 1).cloned().unwrap_or_else(|| die(USAGE));
        opt.insert(k, v);
        i += 2;
    }
    opt
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() || matches!(args.first().map(String::as_str), Some("--help" | "-h")) {
        if args.is_empty() {
            die(USAGE);
        }
        println!("{USAGE}");
        return;
    }
    let cmd = args[0].as_str();
    let opt = parse_opts(&args[1..]);

    match cmd {
        "chains" => {
            let laws_path = opt.get("laws").unwrap_or_else(|| die(USAGE));
            let refs_path = opt.get("refs").unwrap_or_else(|| die(USAGE));
            let laws = read_laws_values(BufReader::new(File::open(laws_path).expect("open laws")))
                .unwrap_or_else(|e| die(&format!("klaw-junyong: {e}")));
            let refs = read_json_array_or_jsonl(&PathBuf::from(refs_path))
                .unwrap_or_else(|e| die(&format!("klaw-junyong: {e}")));
            let chains = delegation_chains(&laws, &refs)
                .unwrap_or_else(|e| die(&format!("klaw-junyong: {e}")));

            let mut out: Box<dyn Write> = match opt.get("out").map(String::as_str) {
                None | Some("-") => Box::new(BufWriter::new(std::io::stdout().lock())),
                Some(p) => Box::new(BufWriter::new(File::create(p).expect("create out"))),
            };
            serde_json::to_writer(&mut out, &chains).unwrap();
            out.write_all(b"\n").unwrap();
            out.flush().unwrap();
            eprintln!("klaw-junyong chains: laws={} chained={}", laws.len(), chains.len());
        }
        "propagate" => {
            let laws_path = opt.get("laws").unwrap_or_else(|| die(USAGE));
            let jun_path = opt.get("junyong").unwrap_or_else(|| die(USAGE));
            let out_dir = PathBuf::from(opt.get("out").unwrap_or_else(|| die(USAGE)));
            let laws = read_laws_values(BufReader::new(File::open(laws_path).expect("open laws")))
                .unwrap_or_else(|e| die(&format!("klaw-junyong: {e}")));
            let jun = read_json_array_or_jsonl(&PathBuf::from(jun_path))
                .unwrap_or_else(|e| die(&format!("klaw-junyong: {e}")));
            let chains: Option<Map<String, Value>> = opt.get("chains").map(|p| {
                let v: Value =
                    serde_json::from_reader(BufReader::new(File::open(p).expect("open chains")))
                        .expect("chains json");
                match v {
                    Value::Object(m) => m,
                    _ => die("chains must be a JSON object"),
                }
            });
            let knp = opt
                .get("knp")
                .map(|p| read_knp(&PathBuf::from(p)).unwrap_or_else(|e| die(&format!("knp: {e}"))));

            let rep = propagate_junyong(&laws, &jun, &out_dir, chains.as_ref(), knp.as_ref())
                .unwrap_or_else(|e| die(&format!("klaw-junyong: {e}")));
            eprintln!(
                "klaw-junyong propagate: moved={} audit={}",
                rep.moved, rep.audit_count
            );
        }
        _ => die(USAGE),
    }
}

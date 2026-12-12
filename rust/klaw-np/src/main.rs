use klaw_np::{
    analyze_with_raw, find_kiwi_python, load_token_table, parse_raw_token_array, probe_python,
    to_knp_jsonl_value, KnpAnalyzer, KIWI_VERSION,
};
use serde_json::{json, Value};
use std::fs::File;
use std::io::{self, BufRead, BufReader, BufWriter, Write};
use std::path::PathBuf;

const USAGE: &str = "usage:
  klaw-np available [--python PY]
  klaw-np analyze [--tokens FILE.jsonl | --python PY] [--in FILE] [--out FILE] [--full]
  klaw-np probe-raw [--in FILE]";

fn die(msg: &str) -> ! {
    eprintln!("{msg}");
    std::process::exit(2);
}

fn read_input_lines(path: Option<&str>) -> Vec<String> {
    let r: Box<dyn BufRead> = match path {
        Some(p) if p != "-" => Box::new(BufReader::new(
            File::open(p).unwrap_or_else(|e| die(&format!("{p}: {e}"))),
        )),
        _ => Box::new(BufReader::new(io::stdin())),
    };
    r.lines()
        .collect::<Result<Vec<_>, _>>()
        .unwrap_or_else(|e| die(&e.to_string()))
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 2 {
        die(USAGE);
    }
    match args[1].as_str() {
        "available" => {
            let mut py_opt: Option<String> = None;
            let mut i = 2;
            while i < args.len() {
                if args[i] == "--python" && i + 1 < args.len() {
                    py_opt = Some(args[i + 1].clone());
                    i += 2;
                } else {
                    die(USAGE);
                }
            }
            let found = match py_opt {
                Some(p) => probe_python(&p).then_some(p),
                None => find_kiwi_python(),
            };
            println!(
                "{}",
                json!({
                    "available": found.is_some(),
                    "version": KIWI_VERSION,
                    "python": found,
                })
            );
        }
        "analyze" => {
            let mut tokens_p: Option<PathBuf> = None;
            let mut py_opt: Option<String> = None;
            let mut in_p: Option<String> = None;
            let mut out_p: Option<String> = None;
            let mut full = false;
            let mut i = 2;
            while i < args.len() {
                match args[i].as_str() {
                    "--tokens" if i + 1 < args.len() => {
                        tokens_p = Some(PathBuf::from(&args[i + 1]));
                        i += 2;
                    }
                    "--python" if i + 1 < args.len() => {
                        py_opt = Some(args[i + 1].clone());
                        i += 2;
                    }
                    "--in" if i + 1 < args.len() => {
                        in_p = Some(args[i + 1].clone());
                        i += 2;
                    }
                    "--out" if i + 1 < args.len() => {
                        out_p = Some(args[i + 1].clone());
                        i += 2;
                    }
                    "--full" => {
                        full = true;
                        i += 1;
                    }
                    _ => die(USAGE),
                }
            }
            let mut analyzer = if let Some(tp) = tokens_p {
                let tab = load_token_table(&tp).unwrap_or_else(|e| die(&format!("tokens: {e}")));
                KnpAnalyzer::from_token_table(tab)
            } else if let Some(py) = py_opt {
                KnpAnalyzer::from_python(&py).unwrap_or_else(|e| die(&format!("python: {e}")))
            } else {
                KnpAnalyzer::auto()
            };
            if !analyzer.available() {
                die("klaw-np: kiwipiepy 0.25.1 or --tokens FILE is required");
            }
            let lines = read_input_lines(in_p.as_deref());
            let mut texts: Vec<String> = Vec::new();
            for line in lines {
                let t = line.trim();
                if t.is_empty() {
                    continue;
                }
                if t.starts_with('"') {
                    let s: String = serde_json::from_str(t).unwrap_or_else(|e| die(&e.to_string()));
                    texts.push(s);
                } else {
                    texts.push(line);
                }
            }
            let refs: Vec<&str> = texts.iter().map(String::as_str).collect();
            analyzer
                .prepare_texts(refs)
                .unwrap_or_else(|e| die(&format!("prepare: {e}")));
            let mut w: Box<dyn Write> = match out_p {
                Some(p) if p != "-" => Box::new(BufWriter::new(
                    File::create(&p).unwrap_or_else(|e| die(&format!("{p}: {e}"))),
                )),
                _ => Box::new(BufWriter::new(io::stdout().lock())),
            };
            for text in &texts {
                let res = analyzer
                    .analyze(text)
                    .unwrap_or_else(|e| die(&format!("analyze: {e}")));
                let row = if full {
                    json!({
                        "text": text,
                        "ok": res.ok,
                        "why": res.why,
                        "readings": res.readings,
                        "heads": res.heads,
                        "truncated": res.truncated,
                        "keys": res.keys,
                    })
                } else {
                    to_knp_jsonl_value(text, &res)
                };
                writeln!(w, "{}", serde_json::to_string(&row).unwrap()).unwrap();
            }
            w.flush().unwrap();
        }
        "probe-raw" => {
            let mut in_p: Option<String> = None;
            let mut i = 2;
            while i < args.len() {
                if args[i] == "--in" && i + 1 < args.len() {
                    in_p = Some(args[i + 1].clone());
                    i += 2;
                } else {
                    die(USAGE);
                }
            }
            let mut w = BufWriter::new(io::stdout().lock());
            for line in read_input_lines(in_p.as_deref()) {
                let t = line.trim();
                if t.is_empty() {
                    continue;
                }
                let v: Value = serde_json::from_str(t).unwrap_or_else(|e| die(&e.to_string()));
                let text = v
                    .get("text")
                    .and_then(|x| x.as_str())
                    .unwrap_or_else(|| die("missing text field"));
                let raw = parse_raw_token_array(
                    v.get("tokens").unwrap_or_else(|| die("missing tokens field")),
                )
                .unwrap_or_else(|e| die(&e));
                let res = analyze_with_raw(text, &raw);
                let row = json!({
                    "text": text,
                    "ok": res.ok,
                    "why": res.why,
                    "readings": res.readings,
                    "heads": res.heads,
                    "truncated": res.truncated,
                    "keys": res.keys,
                });
                writeln!(w, "{}", serde_json::to_string(&row).unwrap()).unwrap();
            }
            w.flush().unwrap();
        }
        _ => die(USAGE),
    }
}

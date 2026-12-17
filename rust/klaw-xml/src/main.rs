//! klaw-xml parse [--ctx] [--strict] [--doc KIND] [--part K/N] [--jobs N] [--list FILE] FILE...
//!
//! 파일마다 한 줄 JSON: {"file": 경로, "law": dict 또는 null, "err": 문자열 또는 null}.
//! 출력 순서는 입력 순서와 같다. 파일을 창(256개) 단위로 나눠 병렬로 읽고 바로 내보내므로
//! 말뭉치 전체를 메모리에 들고 있지 않는다.

use klaw_xml::{json_str, kdocs, parse_doc_xml, parse_law_xml, write_law};
use rayon::prelude::*;
use std::io::{BufRead, Write};

const WINDOW: usize = 256;

fn usage() -> ! {
    eprintln!("usage: klaw-xml parse [--ctx] [--strict] [--doc KIND] [--part K/N] [--jobs N] [--list FILE] FILE...");
    std::process::exit(2);
}

fn main() {
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() != Some("parse") {
        usage();
    }
    let mut strict = false;
    let mut doc: Option<String> = None;
    let (mut ctx, mut part, mut jobs, mut files) = (false, None, 0usize, Vec::<String>::new());
    while let Some(a) = args.next() {
        match a.as_str() {
            "--ctx" => ctx = true,
            "--strict" => strict = true,
            "--doc" => {
                let v = args.next().unwrap_or_else(|| usage());
                if !kdocs::is_valid_doc(&v) {
                    eprintln!("unknown --doc kind: {} (expected one of: {})", v, kdocs::KINDS.join(", "));
                    std::process::exit(2);
                }
                doc = Some(v);
            }
            "--part" => {
                let v = args.next().unwrap_or_else(|| usage());
                let (k, n) = v.split_once('/').unwrap_or_else(|| usage());
                let k = k.parse::<i64>().unwrap_or_else(|_| usage());
                let n = n.parse::<i64>().unwrap_or_else(|_| usage());
                if n <= 0 || k < 0 || k >= n {
                    eprintln!("invalid --part {k}/{n}: expected 0 <= K < N and N > 0");
                    std::process::exit(2);
                }
                part = Some((k, n));
            }
            "--jobs" => jobs = args.next().and_then(|v| v.parse().ok()).unwrap_or_else(|| usage()),
            "--list" => {
                let p = args.next().unwrap_or_else(|| usage());
                let rd: Box<dyn BufRead> = if p == "-" {
                    Box::new(std::io::BufReader::new(std::io::stdin()))
                } else {
                    Box::new(std::io::BufReader::new(std::fs::File::open(&p).unwrap_or_else(|e| {
                        eprintln!("{}: {}", p, e);
                        std::process::exit(2)
                    })))
                };
                files.extend(rd.lines().map(|l| l.unwrap()).filter(|l| !l.is_empty()));
            }
            "--" => files.extend(args.by_ref()),
            _ if a.starts_with("--") => usage(),
            _ => files.push(a),
        }
    }
    if doc.is_some() && (ctx || part.is_some() || strict) {
        eprintln!("--doc cannot be combined with --ctx, --part, or --strict");
        std::process::exit(2);
    }
    let pool = rayon::ThreadPoolBuilder::new().num_threads(jobs).build().unwrap();
    let stdout = std::io::stdout();
    let mut out = std::io::BufWriter::new(stdout.lock());
    for win in files.chunks(WINDOW) {
        let lines: Vec<String> = pool.install(|| {
            win.par_iter()
                .map(|f| {
                    let mut s = String::from("{\"file\": ");
                    json_str(&mut s, f);
                    if let Some(d) = doc.as_deref() {
                        match parse_doc_xml(f, d) {
                            Ok(Some(law)) => {
                                s.push_str(", \"law\": ");
                                write_law(&mut s, &law);
                                s.push_str(", \"err\": null}\n");
                            }
                            Ok(None) => {
                                s.push_str(", \"law\": null, \"err\": null}\n");
                            }
                            Err(e) => {
                                s.push_str(", \"law\": null, \"err\": ");
                                json_str(&mut s, &e);
                                s.push_str("}\n");
                            }
                        }
                    } else {
                        match parse_law_xml(f, ctx, part, strict) {
                            Ok(law) => {
                                s.push_str(", \"law\": ");
                                write_law(&mut s, &law);
                                s.push_str(", \"err\": null}\n");
                            }
                            Err(e) => {
                                s.push_str(", \"law\": null, \"err\": ");
                                json_str(&mut s, &e);
                                s.push_str("}\n");
                            }
                        }
                    }
                    s
                })
                .collect()
        });
        for l in lines {
            out.write_all(l.as_bytes()).unwrap();
        }
        out.flush().unwrap();
    }
}

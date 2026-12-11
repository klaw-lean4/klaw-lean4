//! klaw-tables CLI: `klaw-tables run --laws LAWS.jsonl --out OUT [--no-lean] [--jobs N] [--no-kcap]`

use std::path::PathBuf;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() >= 2 && args[1] == "probe" {
        klaw_tables::probe::run();
        return;
    }
    if args.len() < 2 || args[1] != "run" {
        eprintln!("쓰임: klaw-tables run --laws LAWS.jsonl --out OUT [--no-lean] [--jobs N] [--no-kcap]");
        std::process::exit(2);
    }
    let (mut laws_path, mut out, mut no_lean, mut with_kcap, mut jobs) = (None, None, false, true, 0usize);
    let mut i = 2;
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
            "--jobs" => {
                jobs = args[i + 1].parse().unwrap();
                i += 1;
            }
            "--no-lean" => no_lean = true,
            "--no-kcap" => with_kcap = false,
            "--kcap" => with_kcap = true,
            a => {
                eprintln!("모르는 인자 {a}");
                std::process::exit(2);
            }
        }
        i += 1;
    }
    let out = out.expect("--out");
    let laws_path = laws_path.expect("--laws");
    match klaw_tables::run_jsonl(&laws_path, &out, no_lean, with_kcap, jobs) {
        Ok(summary) => println!("{}", summary.to_json().dumps()),
        Err(Ok(e)) => {
            eprintln!("ValueError: {}", e.0);
            std::process::exit(2);
        }
        Err(Err(msg)) => {
            eprintln!("{msg}");
            std::process::exit(2);
        }
    }
}

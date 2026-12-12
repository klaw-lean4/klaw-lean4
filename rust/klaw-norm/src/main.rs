//! klaw-norm CLI

use std::path::PathBuf;

const USAGE: &str = "사용: klaw-norm check --shards DIR --out DIR [--jobs N] [--full]";

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() == 2 && args[1] == "probe-ratio" {
        klaw_norm::probe_ratio();
        return;
    }
    if args.len() == 2 && args[1] == "probe-qty" {
        klaw_norm::probe_qty();
        return;
    }
    if args.len() < 2 || args[1] != "check" {
        eprintln!("{USAGE}");
        std::process::exit(2);
    }
    let (mut shards, mut out, mut jobs, mut full) = (None, None, 1usize, false);
    let mut it = args[2..].iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--shards" => shards = it.next().cloned(),
            "--out" => out = it.next().cloned(),
            "--jobs" => jobs = it.next().and_then(|x| x.parse().ok()).expect("--jobs N"),
            "--full" => full = true,
            _ => {
                eprintln!("{USAGE}");
                std::process::exit(2);
            }
        }
    }
    let (Some(shards), Some(out)) = (shards, out) else {
        eprintln!("{USAGE}");
        std::process::exit(2);
    };
    klaw_norm::run_check(&PathBuf::from(shards), &PathBuf::from(out), jobs, full);
}

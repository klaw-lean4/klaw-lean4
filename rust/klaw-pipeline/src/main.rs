//! `klaw-pipeline`: CLI entry point matching `klawc.py all`, `source_audit.py`, and `kbuild.py {full,slice}`.

use std::path::PathBuf;
use std::process;

use klaw_pipeline::kbuild::{cmd_full, cmd_slice, FullOpts, SliceOpts};
use klaw_pipeline::pipeline::{parse_part, run_pipeline, AllOpts};
use klaw_pipeline::source_audit::{run_source_audit, SourceAuditOpts};

fn usage() -> ! {
    eprintln!(
        "usage:\n  \
         klaw-pipeline all --raw DIR[,DIR...] --out DIR [--no-lean] [--no-sem] [--jobs N] [--context DIR] [--incremental] [--part K/N] [--detc DIR] [--date YYYYMMDD]\n  \
         klaw-pipeline source-audit --snap DIR --out DIR [--jobs N] [--semantic-scope NAME]...\n  \
         klaw-pipeline full --snap DIR --out DIR [--jobs N] [--date YYYYMMDD] [--no-lean] [--no-sem] [--lake] [--dry-run] [--law-only] [--detc | --no-detc]\n  \
         klaw-pipeline slice --base DIR --target SPEC --out DIR [--jobs N] [--date YYYYMMDD] [--no-lean] [--no-sem] [--lake] [--dry-run] [--down]"
    );
    process::exit(2);
}

fn expand_eq_args(args: Vec<String>) -> Vec<String> {
    let mut out = Vec::with_capacity(args.len());
    for a in args {
        if a.starts_with("--") && a.len() > 2 {
            if let Some((flag, val)) = a.split_once('=') {
                out.push(flag.to_string());
                out.push(val.to_string());
                continue;
            }
        }
        out.push(a);
    }
    out
}

fn next_val<'a>(it: &mut impl Iterator<Item = String>, flag: &str) -> String {
    it.next().unwrap_or_else(|| {
        eprintln!("{flag} 에 값이 필요합니다");
        process::exit(2);
    })
}

fn run_all_cli(args: Vec<String>) -> Result<i32, String> {
    let mut raw_arg: Option<String> = None;
    let mut out: Option<PathBuf> = None;
    let mut no_lean = false;
    let mut no_sem = false;
    let mut jobs = 0usize;
    let mut context = String::new();
    let mut incremental = false;
    let mut part_raw = String::new();
    let mut detc = String::new();
    let mut date = String::new();

    let mut it = expand_eq_args(args).into_iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--raw" => raw_arg = Some(next_val(&mut it, "--raw")),
            "--out" => out = Some(PathBuf::from(next_val(&mut it, "--out"))),
            "--no-lean" => no_lean = true,
            "--no-sem" => no_sem = true,
            "--jobs" => {
                let s = next_val(&mut it, "--jobs");
                jobs = s.parse().map_err(|_| format!("--jobs 는 정수여야 합니다: {s:?}"))?;
            }
            "--context" => context = next_val(&mut it, "--context"),
            "--incremental" => incremental = true,
            "--part" => part_raw = next_val(&mut it, "--part"),
            "--detc" => detc = next_val(&mut it, "--detc"),
            "--date" => date = next_val(&mut it, "--date"),
            "-h" | "--help" => usage(),
            _ => return Err(format!("알 수 없는 인자: {a}")),
        }
    }

    let raw_arg = raw_arg.ok_or("--raw 인자가 필요합니다")?;
    let out = out.ok_or("--out 인자가 필요합니다")?;
    let raw: Vec<String> = raw_arg
        .split(',')
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    let part = parse_part(&part_raw)?;

    run_pipeline(AllOpts {
        raw,
        raw_arg,
        out,
        no_lean,
        no_sem,
        jobs,
        context,
        incremental,
        part,
        part_raw,
        detc,
        date,
    })?;
    Ok(0)
}

fn run_source_audit_cli(args: Vec<String>) -> Result<i32, String> {
    let mut snap: Option<PathBuf> = None;
    let mut out: Option<PathBuf> = None;
    let mut jobs = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1);
    let mut semantic_scope: Vec<String> = Vec::new();

    let mut it = expand_eq_args(args).into_iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--snap" => snap = Some(PathBuf::from(next_val(&mut it, "--snap"))),
            "--out" => out = Some(PathBuf::from(next_val(&mut it, "--out"))),
            "--jobs" => {
                let s = next_val(&mut it, "--jobs");
                jobs = s.parse().map_err(|_| format!("--jobs 는 정수여야 합니다: {s:?}"))?;
            }
            "--semantic-scope" => semantic_scope.push(next_val(&mut it, "--semantic-scope")),
            "-h" | "--help" => usage(),
            _ => return Err(format!("알 수 없는 인자: {a}")),
        }
    }

    let snap = snap.ok_or("--snap 인자가 필요합니다")?;
    let out = out.ok_or("--out 인자가 필요합니다")?;
    run_source_audit(&SourceAuditOpts {
        snap,
        out,
        jobs,
        semantic_scope,
    })
}

fn run_full_cli(args: Vec<String>) -> Result<i32, String> {
    let mut snap: Option<PathBuf> = None;
    let mut out: Option<PathBuf> = None;
    let mut jobs = 0usize;
    let mut date = String::new();
    let mut no_lean = false;
    let mut no_sem = false;
    let mut lake = false;
    let mut dry_run = false;
    let mut law_only = false;
    let mut detc = true;

    let mut it = expand_eq_args(args).into_iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--snap" => snap = Some(PathBuf::from(next_val(&mut it, "--snap"))),
            "--out" => out = Some(PathBuf::from(next_val(&mut it, "--out"))),
            "--jobs" => {
                let s = next_val(&mut it, "--jobs");
                jobs = s.parse().map_err(|_| format!("--jobs 는 정수여야 합니다: {s:?}"))?;
            }
            "--date" => date = next_val(&mut it, "--date"),
            "--no-lean" => no_lean = true,
            "--no-sem" => no_sem = true,
            "--lake" => lake = true,
            "--dry-run" => dry_run = true,
            "--law-only" => law_only = true,
            "--detc" => detc = true,
            "--no-detc" => detc = false,
            "-h" | "--help" => usage(),
            _ => return Err(format!("알 수 없는 인자: {a}")),
        }
    }

    let snap = snap.ok_or("--snap 인자가 필요합니다")?;
    let out = out.ok_or("--out 인자가 필요합니다")?;
    cmd_full(FullOpts {
        snap,
        out,
        jobs,
        date,
        no_lean,
        no_sem,
        lake,
        dry_run,
        law_only,
        detc,
    })?;
    Ok(0)
}

fn run_slice_cli(args: Vec<String>) -> Result<i32, String> {
    let mut base: Option<PathBuf> = None;
    let mut target: Option<String> = None;
    let mut out: Option<PathBuf> = None;
    let mut jobs = 0usize;
    let mut date = String::new();
    let mut no_lean = false;
    let mut no_sem = false;
    let mut lake = false;
    let mut dry_run = false;
    let mut down = false;

    let mut it = expand_eq_args(args).into_iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--base" => base = Some(PathBuf::from(next_val(&mut it, "--base"))),
            "--target" => target = Some(next_val(&mut it, "--target")),
            "--out" => out = Some(PathBuf::from(next_val(&mut it, "--out"))),
            "--jobs" => {
                let s = next_val(&mut it, "--jobs");
                jobs = s.parse().map_err(|_| format!("--jobs 는 정수여야 합니다: {s:?}"))?;
            }
            "--date" => date = next_val(&mut it, "--date"),
            "--no-lean" => no_lean = true,
            "--no-sem" => no_sem = true,
            "--lake" => lake = true,
            "--dry-run" => dry_run = true,
            "--down" => down = true,
            "-h" | "--help" => usage(),
            _ => return Err(format!("알 수 없는 인자: {a}")),
        }
    }

    let base = base.ok_or("--base 인자가 필요합니다")?;
    let target = target.ok_or("--target 인자가 필요합니다")?;
    let out = out.ok_or("--out 인자가 필요합니다")?;
    cmd_slice(SliceOpts {
        base,
        target,
        out,
        jobs,
        date,
        no_lean,
        no_sem,
        lake,
        dry_run,
        down,
    })?;
    Ok(0)
}

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        usage();
    }
    let sub = args.remove(0);
    let res = match sub.as_str() {
        "all" => run_all_cli(args),
        "source-audit" => run_source_audit_cli(args),
        "full" => run_full_cli(args),
        "slice" => run_slice_cli(args),
        "-h" | "--help" => usage(),
        other => {
            eprintln!("알 수 없는 부명령: {other}");
            process::exit(2);
        }
    };
    match res {
        Ok(code) => process::exit(code),
        Err(msg) => {
            eprintln!("{msg}");
            process::exit(1);
        }
    }
}

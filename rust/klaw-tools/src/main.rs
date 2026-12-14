//! klaw-tools: CI·거버넌스·보안 훅 인프라 도구 Rust CLI (#366).
//!
//! - `commit-authors --range <base..head> [--cwd <dir>]`
//! - `skill-check [--root <dir>]`
//! - `sensitive-guard [--self-test]`
//! - `readme-sync <corpus|build|check> [options]`

mod commit_authors;
mod readme_sync;
mod sensitive_guard;
mod skill_check;

use std::process::ExitCode;

fn usage() {
    eprintln!(
        "usage: klaw-tools <command> [args...]\n\
         \n\
         commands:\n\
           commit-authors --range <rev-range> [--cwd <dir>]\n\
           skill-check [--root <dir>]\n\
           sensitive-guard [--self-test]\n\
           readme-sync <corpus|build|check> [options]"
    );
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(cmd) = args.first().map(String::as_str) else {
        usage();
        return ExitCode::from(2);
    };
    let rest = &args[1..];
    let code = match cmd {
        "commit-authors" => commit_authors::run(rest),
        "skill-check" => skill_check::run(rest),
        "sensitive-guard" => sensitive_guard::run(rest),
        "readme-sync" => readme_sync::run(rest),
        "-h" | "--help" => {
            usage();
            0
        }
        other => {
            eprintln!("알 수 없는 명령: {other}");
            usage();
            2
        }
    };
    ExitCode::from(code as u8)
}

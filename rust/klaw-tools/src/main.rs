//! klaw-tools: CI·거버넌스·보안 훅·릴리스·가이드 인프라 도구 Rust CLI (#366).
//!
//! - `commit-authors --range <base..head> [--cwd <dir>]`
//! - `skill-check [--root <dir>]`
//! - `sensitive-guard [--self-test]`
//! - `readme-sync <corpus|build|check> [options]`
//! - `snapshot-manifest <build|verify> [options]`
//! - `release-check <check|bump|prepare|notes> [options]`
//! - `site-data [--root <dir>] [--commit <sha>] [--check]`
//! - `guide-check [--root <dir>] [--write] [--check-pdf] [--strict] [--affected [BASE]]`
//! - `guide-build [--root <dir>] [--lang ko|en] [--out <dir>] [--md-only]`
//! - `mention-audit --repo <owner/repo> [--since <iso>] [--format table|json]`
//! - `corpus-summary OUT [--export DIR]`
//! - `compare-build OLD_OUT NEW_OUT`

mod commit_authors;
mod compare_build;
mod corpus_summary;
mod guide_build;
mod guide_check;
mod mention_audit;
mod readme_sync;
mod release_check;
mod sensitive_guard;
mod site_data;
mod skill_check;
mod snapshot_manifest;

use std::process::ExitCode;

fn usage() {
    eprintln!(
        "usage: klaw-tools <command> [args...]\n\
         \n\
         commands:\n\
           commit-authors --range <rev-range> [--cwd <dir>]\n\
           skill-check [--root <dir>]\n\
           sensitive-guard [--self-test]\n\
           readme-sync <corpus|build|check> [options]\n\
           snapshot-manifest <build|verify> [options]\n\
           release-check <check|bump|prepare|notes> [options]\n\
           site-data [--root <dir>] [--commit <sha>] [--check]\n\
           guide-check [--root <dir>] [--write] [--check-pdf] [--strict] [--affected [BASE]]\n\
           guide-build [--root <dir>] [--lang ko|en] [--out <dir>] [--md-only]\n\
           mention-audit --repo <owner/repo> [--since <iso>] [--format table|json]\n\
           corpus-summary OUT [--export DIR]\n\
           compare-build OLD_OUT NEW_OUT"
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
        "snapshot-manifest" => snapshot_manifest::run(rest),
        "release-check" => release_check::run(rest),
        "site-data" => site_data::run(rest),
        "guide-check" => guide_check::run(rest),
        "guide-build" => guide_build::run(rest),
        "mention-audit" => mention_audit::run(rest),
        "corpus-summary" => corpus_summary::run(rest),
        "compare-build" => compare_build::run(rest),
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

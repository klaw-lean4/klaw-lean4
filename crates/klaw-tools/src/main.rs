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
//! - `supply-chain-check [--root <dir>]`

mod audit_candidates;
mod auto_build;
mod child_group;
mod commit_authors;
mod compare_build;
mod corpus_summary;
mod filelock;
mod guide_build;
mod guide_check;
mod ir_findings;
mod ir_metrics;
mod ir_report;
mod make_brand;
mod mention_audit;
mod migrate_cache;
mod mutation_survey;
mod propose_norm_rules;
mod readme_sync;
mod release_check;
mod render_review;
mod sensitive_guard;
mod site_data;
mod skill_check;
mod snapshot_manifest;
mod supply_chain;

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
           compare-build OLD_OUT NEW_OUT\n\
           make-brand <out-dir>\n\
           render-review (--build DIR | --diff OLD NEW) --out FILE [--reviewed JSON]\n\
           ir-findings <check|verify|status> [OUT] [--file PATH] [--snap DIR]\n\
           ir-metrics <pack|fail|check> [options]\n\
           ir-report <github|apply|render|guard|comment> [options]\n\
           audit-candidates --build DIR --snap DIR --out DIR [--limit N]\n\
           propose-norm-rules <propose|gate> --build DIR --work DIR [options]\n\
           mutation-survey --body DIR --evidence DIR [--seed N] [--per-kind N]\n\
           auto-build [--once] [--interval SEC] [--debounce SEC] [--root DIR] [-- CMD...]\n\
           supply-chain-check [--root DIR]\n\
         "
    );
}

fn main() -> ExitCode {
    // `std::env::args()` 는 비UTF-8 인자에서 패닉한다. 명시 오류(종료 코드 2)로 바꾼다 (#904).
    let args: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|a| match a.into_string() {
            Ok(s) => s,
            Err(os) => {
                eprintln!("klaw-tools: 인자가 UTF-8 이 아닙니다: {}", os.to_string_lossy());
                usage();
                std::process::exit(2);
            }
        })
        .collect();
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
        "migrate-cache" => migrate_cache::run(rest),
        "make-brand" => make_brand::run(rest),
        "render-review" => render_review::run(rest),
        "ir-findings" => ir_findings::run(rest),
        "ir-metrics" => ir_metrics::run(rest),
        "ir-report" => ir_report::run(rest),
        "audit-candidates" => audit_candidates::run(rest),
        "propose-norm-rules" => propose_norm_rules::run(rest),
        "mutation-survey" => mutation_survey::run(rest),
        "auto-build" => auto_build::run(rest),
        "supply-chain-check" => supply_chain::run(rest),
        "-h" | "--help" => {
            // 최상위 디스패처도 -h 뒤 여분 인자를 성공으로 삼키지 않는다 (#870).
            usage();
            if rest.is_empty() { 0 } else { 2 }
        }
        other => {
            let escaped: String = other
                .chars()
                .map(|c| if c.is_control() { format!("\\u{{{:x}}}", c as u32) } else { c.to_string() })
                .collect();
            eprintln!("알 수 없는 명령: {escaped}");
            usage();
            2
        }
    };
    ExitCode::from(code as u8)
}

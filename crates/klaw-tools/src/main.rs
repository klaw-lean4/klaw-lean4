//! klaw-tools: CI·거버넌스·보안 훅·릴리스·가이드 인프라 도구 Rust CLI (#366).
//!
//! - `commit-authors --range <base..head> [--cwd <dir>]`
//! - `skill-check [--root <dir>]`
//! - `sensitive-guard [--self-test]`
//! - `readme-sync <corpus|build|check> [options]`
//! - `release-check <check|bump|prepare|notes> [options]`
//! - `guide-check [--root <dir>] [--write] [--check-pdf] [--strict] [--affected [BASE]]`
//! - `guide-build [--root <dir>] [--lang ko|en] [--out <dir>] [--md-only]`
//! - `compare-build OLD_OUT NEW_OUT`
//! - `supply-chain-check [--root <dir>]`
//! - `license-notices [--root <dir>] [--out <file>]`
//! - `pr-check --event <file> | --self-test`

mod child_group;
mod commit_authors;
mod compare_build;
mod datetime;
mod filelock;
mod guide_build;
mod guide_check;
mod ir_findings;
mod ir_metrics;
mod ir_report;
mod license_notices;
mod make_brand;
mod migrate_cache;
mod pr_check;
mod propose_norm_rules;
mod readme_sync;
mod release_check;
mod render_review;
mod sensitive_guard;
mod skill_check;
mod supply_chain;

use std::process::ExitCode;

fn usage_text() -> &'static str {
    "usage: klaw-tools <command> [args...]\n\
     \n\
     commands:\n\
       commit-authors --range <rev-range> [--cwd <dir>]\n\
       skill-check [--root <dir>]\n\
       sensitive-guard [--self-test]\n\
       readme-sync <corpus|build|check> [options]\n\
       release-check <check|bump|prepare|notes> [options]\n\
       guide-check [--root <dir>] [--write] [--check-pdf] [--strict] [--affected [BASE]]\n\
       guide-build [--root <dir>] [--lang ko|en] [--out <dir>] [--md-only]\n\
       compare-build [--strict-bytes] OLD_OUT NEW_OUT\n\
       migrate-cache [--build <OUT_DIR>] [--ctx-pkl <FILE> --ctx-pack <DIR> --ctx-ver <VER>]\n\
       make-brand <out-dir>\n\
       render-review (--build DIR | --diff OLD NEW) --out FILE [--reviewed JSON]\n\
       ir-findings <check|verify|status> [OUT] [--file PATH] [--snap DIR]\n\
       ir-metrics <pack|fail|check> [options]\n\
       ir-report <github|apply|render|guard|comment> [options]\n\
       propose-norm-rules <propose|gate> --build DIR --work DIR [options]\n\
       supply-chain-check [--root DIR]\n\
       license-notices [--root DIR] [--out FILE]\n\
       pr-check (--event FILE | --self-test)\n\
     "
}

fn usage() {
    eprint!("{}", usage_text());
}

fn escape_unknown_cmd(other: &str) -> String {
    other
        .chars()
        .map(|c| {
            if c.is_control() {
                format!("\\u{{{:x}}}", c as u32)
            } else {
                c.to_string()
            }
        })
        .collect()
}

fn dispatch(args: &[String]) -> i32 {
    let Some(cmd) = args.first().map(String::as_str) else {
        usage();
        return 2;
    };
    let rest = &args[1..];
    match cmd {
        "commit-authors" => commit_authors::run(rest),
        "skill-check" => skill_check::run(rest),
        "sensitive-guard" => sensitive_guard::run(rest),
        "readme-sync" => readme_sync::run(rest),
        "release-check" => release_check::run(rest),
        "guide-check" => guide_check::run(rest),
        "guide-build" => guide_build::run(rest),
        "compare-build" => compare_build::run(rest),
        "migrate-cache" => migrate_cache::run(rest),
        "make-brand" => make_brand::run(rest),
        "render-review" => render_review::run(rest),
        "ir-findings" => ir_findings::run(rest),
        "ir-metrics" => ir_metrics::run(rest),
        "ir-report" => ir_report::run(rest),
        "propose-norm-rules" => propose_norm_rules::run(rest),
        "supply-chain-check" => supply_chain::run(rest),
        "license-notices" => license_notices::run(rest),
        "pr-check" => pr_check::run(rest),
        "-h" | "--help" => {
            // 최상위 디스패처도 -h 뒤 여분 인자를 성공으로 삼키지 않는다 (#870).
            usage();
            if rest.is_empty() { 0 } else { 2 }
        }
        other => {
            let escaped = escape_unknown_cmd(other);
            eprintln!("알 수 없는 명령: {escaped}");
            usage();
            2
        }
    }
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
    let code = dispatch(&args);
    ExitCode::from(code as u8)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inv10_removed_mention_audit_rejected_and_absent_from_usage() {
        // Negative controls: removed duplicate `mention-audit` subcommand must fail closed (exit 2)
        // rather than vacuously passing, and trailing args after `--help` must also fail (exit 2).
        assert_eq!(
            dispatch(&[
                "mention-audit".to_string(),
                "--repo".to_string(),
                "klaw-lean4/klaw-lean4".to_string()
            ]),
            2
        );
        assert_eq!(dispatch(&["mention-audit".to_string()]), 2);
        assert_eq!(dispatch(&[]), 2);
        assert_eq!(dispatch(&["--help".to_string(), "extra".to_string()]), 2);
        assert_eq!(escape_unknown_cmd("mention-audit\n"), "mention-audit\\u{a}");

        // Positive controls: `--help` / `-h` succeed (exit 0) and usage advertises active
        // subcommands while omitting `mention-audit` (canonical home: `klaw-gov mention-audit`).
        assert_eq!(dispatch(&["--help".to_string()]), 0);
        assert_eq!(dispatch(&["-h".to_string()]), 0);
        let help = usage_text();
        assert!(
            !help.contains("mention-audit"),
            "removed mention-audit must not appear in klaw-tools usage: {help}"
        );
        for active in ["commit-authors", "guide-check", "supply-chain-check", "license-notices", "pr-check"] {
            assert!(help.contains(active), "active subcommand {active} missing from usage");
        }
    }
}

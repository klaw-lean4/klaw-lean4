//! 재부팅 뒤 지난 부팅의 커널 종료 원인을 찾아 Discord에 알린다 (#150).
//! Python `ops/server/bin/klaw-boot-report`의 Rust 포팅.
//!
//! 조회 실패와 "오류 없음"을 구분하고, 가져온 줄은 키워드가 없어도 커널 오류로 세며,
//! 키워드는 낱말 경계로 보고, 가장 최근 줄을 남긴다 (#733).

use klaw_ops::{home_dir, notify_discord, one_line, read_env_file, run_cmd, GREEN, YELLOW};
use std::fs;
use std::path::Path;
use std::process;

/// `journalctl -n` 에 요청하는 줄 수. 보고에는 이 가운데 최신 줄만 싣는다.
const PREV_BOOT_FETCH: usize = 15;
/// 보고에 싣는 최신 줄 수. 넘치는 앞쪽 줄은 "앞 N줄 생략"으로 밝힌다.
const PREV_BOOT_SHOW: usize = 12;
const PSTORE_DIR: &str = "/sys/fs/pstore";
const PSTORE_MAX_NAMES: usize = 5;
const PSTORE_NAME_CHARS: usize = 80;
const KERNEL_LINE_CHARS: usize = 200;
const REASON_CHARS: usize = 200;

const USAGE: &str = "사용법: klaw-boot-report [--dry-run] [--help]";

/// 지난 부팅 커널 로그를 문 줄 가운데 비정상 종료 흔적으로 표시할 낱말.
/// 낱말 경계로 비교하므로 `Zoom` 안의 `oom` 은 걸리지 않는다 (#733).
const SEVERE_WORDS: &[&str] = &[
    "panic",
    "watchdog",
    "oom",
    "out of memory",
    "killed process",
    "lockup",
    "call trace",
    "kernel bug",
];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Opts {
    dry: bool,
    help: bool,
}

fn parse_args(args: &[String]) -> Result<Opts, String> {
    let mut opts = Opts::default();
    for arg in args {
        match arg.as_str() {
            "--dry-run" => opts.dry = true,
            "-h" | "--help" => opts.help = true,
            _ => return Err(format!("klaw-boot-report: 알 수 없는 인자: {arg}\n{USAGE}")),
        }
    }
    Ok(opts)
}

/// argv 를 UTF-8 로 읽는다. 비UTF-8 인자는 패닉(101)이 아니라 사용법 오류(2)다 (#904).
fn args_utf8() -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    for a in std::env::args_os().skip(1) {
        match a.into_string() {
            Ok(s) => out.push(s),
            Err(os) => return Err(format!("인자가 UTF-8 이 아닙니다: {}", os.to_string_lossy())),
        }
    }
    Ok(out)
}

/// 표준 출력에 쓴다. 닫힌 파이프(EPIPE)로 패닉해 알림·종료 코드를 해치지 않는다(#904).
fn print_safe(title: &str, lines: &[String]) {
    use std::io::Write;
    let stdout = std::io::stdout();
    let mut w = stdout.lock();
    let _ = writeln!(w, "{title}");
    for l in lines {
        let _ = writeln!(w, "{l}");
    }
    let _ = w.flush();
}

fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric()
}

/// 커널 로그(소문자)에서 낱말 경계로 `needle`(소문자)을 찾는다 (#733).
fn has_word(hay_lower: &str, needle_lower: &str) -> bool {
    if needle_lower.is_empty() || hay_lower.len() < needle_lower.len() {
        return false;
    }
    let bytes = hay_lower.as_bytes();
    let mut from = 0usize;
    while let Some(pos) = hay_lower[from..].find(needle_lower) {
        let start = from + pos;
        let end = start + needle_lower.len();
        let before_ok = start == 0 || !is_word_byte(bytes[start - 1]);
        let after_ok = end >= bytes.len() || !is_word_byte(bytes[end]);
        if before_ok && after_ok {
            return true;
        }
        from = end;
        if from >= hay_lower.len() {
            break;
        }
    }
    false
}

/// 지난 부팅 로그를 얻은 결과. "보지 못함"과 "오류 없음"을 구분한다 (#733).
#[derive(Debug, PartialEq, Eq)]
enum PrevBoot {
    /// 커널 오류로 가져온 줄들(오래된 줄이 앞).
    Errors(Vec<String>),
    /// 조회는 됐고 오류가 없었다.
    NoErrors,
    /// 저널에 이전 부팅이 없어 조회할 것이 없었다(첫 부팅·저널 회전).
    NoPreviousBoot,
    /// 조회 자체가 실패했다(권한, journald, 실행 실패).
    Unavailable(String),
}

fn first_reason(stderr: &str) -> String {
    stderr
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .map(|l| one_line(l, REASON_CHARS))
        .unwrap_or_else(|| "이유 없음".to_string())
}

/// journalctl 이 찍는 제어 줄(`-- Logs begin …`, `-- No entries --`)을 빼고 실제 로그 줄만 남긴다.
fn kernel_lines(stdout: &str) -> Vec<String> {
    stdout
        .lines()
        .map(str::trim_end)
        .filter(|l| !l.trim().is_empty() && !l.trim_start().starts_with("-- "))
        .map(|l| one_line(l, KERNEL_LINE_CHARS))
        .filter(|l| !l.is_empty())
        .collect()
}

/// 저널에 이전 부팅이 남아 있는가. 확인하지 못하면 `None`.
fn previous_boot_exists() -> Option<bool> {
    let out = run_cmd("journalctl", &["--list-boots", "--no-pager", "--no-legend"]).ok()?;
    if !out.status.success() {
        return None;
    }
    let boots = String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter(|l| !l.trim().is_empty())
        .count();
    Some(boots >= 2)
}

fn prev_boot_summary() -> PrevBoot {
    let fetch = PREV_BOOT_FETCH.to_string();
    let out = match run_cmd(
        "journalctl",
        &["-b", "-1", "-k", "-p", "err..emerg", "--no-pager", "-n", &fetch],
    ) {
        Ok(o) => o,
        Err(e) => return PrevBoot::Unavailable(format!("journalctl 실행 실패: {e}")),
    };
    if !out.status.success() {
        let reason = first_reason(&String::from_utf8_lossy(&out.stderr));
        return match previous_boot_exists() {
            Some(false) => PrevBoot::NoPreviousBoot,
            Some(true) => PrevBoot::Unavailable(format!(
                "journalctl({}) {reason}",
                out.status.code().unwrap_or(-1)
            )),
            None => PrevBoot::Unavailable(format!(
                "journalctl({}) {reason} · 부팅 목록도 읽지 못함",
                out.status.code().unwrap_or(-1)
            )),
        };
    }
    let lines = kernel_lines(&String::from_utf8_lossy(&out.stdout));
    if lines.is_empty() {
        PrevBoot::NoErrors
    } else {
        PrevBoot::Errors(lines)
    }
}

/// 가져온 줄 가운데 최신 `max` 줄과, 버린 앞줄 수.
fn newest_lines(lines: &[String], max: usize) -> (&[String], usize) {
    if lines.len() <= max {
        return (lines, 0);
    }
    let drop = lines.len() - max;
    (&lines[drop..], drop)
}

fn mark_if_severe(line: &str) -> String {
    let lower = line.to_lowercase();
    if SEVERE_WORDS.iter().any(|w| has_word(&lower, w)) {
        format!("⚠️ {line}")
    } else {
        line.to_string()
    }
}

/// 보고 본문과 "문제 있음" 여부.
fn prev_boot_lines(prev: &PrevBoot) -> (Vec<String>, bool) {
    match prev {
        PrevBoot::NoErrors => (vec!["지난 부팅 커널 오류 없음".to_string()], false),
        PrevBoot::NoPreviousBoot => (
            vec!["지난 부팅 커널 로그 없음 (저널에 남은 부팅 1개)".to_string()],
            false,
        ),
        PrevBoot::Unavailable(reason) => (
            vec![format!("지난 부팅 커널 로그 조회 실패: {reason}")],
            true,
        ),
        PrevBoot::Errors(lines) => {
            let mut out = vec![format!("지난 부팅 커널 오류 {}줄:", lines.len())];
            let (shown, dropped) = newest_lines(lines, PREV_BOOT_SHOW);
            if dropped > 0 {
                out.push(format!("… 앞 {dropped}줄 생략"));
            }
            out.extend(shown.iter().map(|l| mark_if_severe(l)));
            (out, true)
        }
    }
}

fn title_for(prev: &PrevBoot) -> String {
    match prev {
        PrevBoot::Errors(lines) => format!("🔄 재부팅 보고: 지난 부팅 커널 오류 {}줄", lines.len()),
        PrevBoot::Unavailable(_) => "🔄 재부팅 보고: 지난 부팅 로그 조회 실패".to_string(),
        _ => "🔄 재부팅 보고".to_string(),
    }
}

fn format_pstore_summary(names: &[String], unread: usize) -> Vec<String> {
    if names.is_empty() && unread == 0 {
        return Vec::new();
    }
    let total = names.len();
    let mut line = if total > 0 {
        let shown: Vec<&str> = names.iter().take(PSTORE_MAX_NAMES).map(String::as_str).collect();
        let mut s = format!("pstore 덤프 {total}건: {}", shown.join(", "));
        if total > shown.len() {
            s.push_str(&format!(" 외 {}건", total - shown.len()));
        }
        s
    } else {
        "pstore 덤프 0건".to_string()
    };
    if unread > 0 {
        line.push_str(&format!(" (읽지 못한 항목 {unread}건)"));
    }
    vec![line]
}

/// pstore 덤프 파일 이름 목록. 이름 수와 길이에 상한을 둔다 (#733).
fn pstore_summary(dir: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut names: Vec<String> = Vec::new();
    let mut unread = 0usize;
    for entry in entries {
        match entry {
            Ok(e) => {
                let name = one_line(&e.file_name().to_string_lossy(), PSTORE_NAME_CHARS);
                if !name.is_empty() {
                    names.push(name);
                }
            }
            Err(_) => unread += 1,
        }
    }
    names.sort();
    format_pstore_summary(&names, unread)
}

fn boot_id() -> String {
    fs::read_to_string("/proc/sys/kernel/random/boot_id")
        .unwrap_or_default()
        .trim()
        .to_string()
}

fn main() {
    let args = match args_utf8() {
        Ok(a) => a,
        Err(msg) => {
            eprintln!("{msg}");
            eprintln!("{USAGE}");
            process::exit(2);
        }
    };
    let opts = match parse_args(&args) {
        Ok(o) if o.help => {
            print_safe(USAGE, &[]);
            return;
        }
        Ok(o) => o,
        Err(msg) => {
            eprintln!("{msg}");
            process::exit(2);
        }
    };
    let cfg = read_env_file(&home_dir().join(".config/klaw/health.env"));

    let mut lines = Vec::new();
    let boot = boot_id();
    lines.push(format!("부팅 ID: {}", &boot[..boot.len().min(8)]));
    lines.extend(pstore_summary(Path::new(PSTORE_DIR)));
    let prev = prev_boot_summary();
    let (prev_lines, problem) = prev_boot_lines(&prev);
    lines.extend(prev_lines);
    let title = title_for(&prev);

    // 알림을 먼저 보낸다. 예전에는 인쇄가 먼저라 stdout 이 닫혀 있으면 알림이 나가지 않고,
    // 전송 실패를 받지 않아 종료 코드 0 이 되었다(#904).
    // 종료 코드: 0 정상, 1 지난 부팅 오류, 2 인자 오류, 3 알림 전송 실패, 4 오류+전송 실패.
    let notify_failed = if opts.dry {
        false
    } else {
        !notify_discord(&cfg, &title, if problem { YELLOW } else { GREEN }, &lines)
    };
    print_safe(&title, &lines);
    let code = match (problem, notify_failed) {
        (true, true) => 4,
        (false, true) => 3,
        (true, false) => 1,
        (false, false) => 0,
    };
    if code != 0 {
        process::exit(code);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_has_word_uses_boundaries_733() {
        assert!(!has_word("zoom video device disconnected", "oom"));
        assert!(has_word("kernel: oom-kill:constraint=CONSTRAINT_NONE", "oom"));
        assert!(has_word("out of memory: killed process 42 (python3)", "killed process"));
        assert!(has_word("kernel panic - not syncing", "panic"));
        assert!(!has_word("panicky behaviour", "panic"));
        assert!(!has_word("", "oom"));
    }

    #[test]
    fn test_newest_lines_keeps_tail_733() {
        let lines: Vec<String> = (1..=15).map(|i| format!("line-{i:02}")).collect();
        let (shown, dropped) = newest_lines(&lines, 12);
        assert_eq!(dropped, 3);
        assert_eq!(shown.first().map(String::as_str), Some("line-04"));
        assert_eq!(shown.last().map(String::as_str), Some("line-15"));
        let (all, none) = newest_lines(&lines[..5], 12);
        assert_eq!(none, 0);
        assert_eq!(all.len(), 5);
    }

    #[test]
    fn test_kernel_lines_drops_journal_control_lines_733() {
        let out = "-- Logs begin at Wed, end at Thu. --\nDec 17 host kernel: EXT4-fs error\n-- No entries --\n";
        assert_eq!(kernel_lines(out), vec!["Dec 17 host kernel: EXT4-fs error".to_string()]);
    }

    #[test]
    fn test_title_and_problem_per_state_733() {
        let (lines, problem) = prev_boot_lines(&PrevBoot::NoErrors);
        assert!(!problem);
        assert_eq!(lines, vec!["지난 부팅 커널 오류 없음".to_string()]);
        assert_eq!(title_for(&PrevBoot::NoErrors), "🔄 재부팅 보고");

        let (lines, problem) = prev_boot_lines(&PrevBoot::NoPreviousBoot);
        assert!(!problem);
        assert!(lines[0].contains("로그 없음"));

        let (lines, problem) = prev_boot_lines(&PrevBoot::Unavailable("boom".into()));
        assert!(problem);
        assert!(lines[0].contains("조회 실패"));
        assert!(title_for(&PrevBoot::Unavailable("boom".into())).contains("조회 실패"));

        let errs = PrevBoot::Errors(vec!["EXT4-fs error".to_string()]);
        let (lines, problem) = prev_boot_lines(&errs);
        assert!(problem);
        assert_eq!(lines[0], "지난 부팅 커널 오류 1줄:");
        assert_eq!(lines[1], "EXT4-fs error");
        assert!(title_for(&errs).contains("커널 오류 1줄"));
    }

    #[test]
    fn test_parse_args_strict_733() {
        assert_eq!(parse_args(&[]), Ok(Opts::default()));
        assert_eq!(parse_args(&["--dry-run".into()]), Ok(Opts { dry: true, help: false }));
        assert!(parse_args(&["--dryrun".into()]).is_err());
        assert!(parse_args(&["--dry-run".into(), "extra".into()]).is_err());
    }

    #[test]
    fn test_pstore_summary_caps_names_733() {
        let dir = std::env::temp_dir().join(format!("klaw-boot-pstore-{}", process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        for i in 0..8 {
            fs::write(dir.join(format!("dmesg-efi-{:02}", i)), b"x").unwrap();
        }
        let lines = pstore_summary(&dir);
        assert_eq!(lines.len(), 1);
        assert!(lines[0].contains("pstore 덤프 8건"));
        assert!(lines[0].contains("외 3건"), "{}", lines[0]);
        assert!(lines[0].chars().count() < 900, "{}", lines[0]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_pstore_summary_unread_only_omits_colon_733() {
        assert!(format_pstore_summary(&[], 0).is_empty());
        assert_eq!(
            format_pstore_summary(&[], 2),
            vec!["pstore 덤프 0건 (읽지 못한 항목 2건)".to_string()]
        );
    }
}

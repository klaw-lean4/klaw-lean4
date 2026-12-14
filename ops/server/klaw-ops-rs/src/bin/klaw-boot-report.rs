//! 재부팅 뒤 지난 부팅의 커널 종료 원인을 찾아 Discord에 알린다 (#150).
//! Python `ops/server/bin/klaw-boot-report`의 Rust 포팅.

use klaw_ops::{home_dir, notify_discord, read_env_file, run_cmd_stdout, GREEN, YELLOW};
use std::env;
use std::fs;

fn pstore_summary() -> Vec<String> {
    let mut lines = Vec::new();
    let Ok(entries) = fs::read_dir("/sys/fs/pstore") else {
        return lines;
    };
    let mut names: Vec<String> = entries
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().to_string())
        .collect();
    names.sort();
    if !names.is_empty() {
        lines.push(format!("pstore 덤프 {}건: {}", names.len(), names.join(", ")));
    }
    lines
}

fn prev_boot_summary() -> Vec<String> {
    let out = run_cmd_stdout(
        "journalctl",
        &["-b", "-1", "-k", "-p", "err..emerg", "--no-pager", "-n", "15"],
    );
    if out.is_empty() {
        return vec!["지난 부팅 커널 오류 없음".to_string()];
    }
    let mut lines = Vec::new();
    for l in out.lines().take(12) {
        let lower = l.to_lowercase();
        if lower.contains("oom") || lower.contains("killed process") || lower.contains("panic") || lower.contains("watchdog") {
            lines.push(format!("⚠️ {l}"));
        } else {
            lines.push(l.to_string());
        }
    }
    lines
}

fn main() {
    let dry = env::args().any(|a| a == "--dry-run");
    let cfg = read_env_file(&home_dir().join(".config/klaw/health.env"));
    let mut lines = Vec::new();
    let boot_id = fs::read_to_string("/proc/sys/kernel/random/boot_id")
        .unwrap_or_default()
        .trim()
        .to_string();
    lines.push(format!("부팅 ID: {}", &boot_id[..boot_id.len().min(8)]));
    lines.extend(pstore_summary());
    let prev = prev_boot_summary();
    let has_err = prev.iter().any(|l| l.starts_with("⚠️"));
    lines.extend(prev);

    for l in &lines {
        println!("{l}");
    }
    if !dry {
        let title = if has_err {
            "🔄 재부팅 보고: 지난 부팅에 비정상 종료 흔적"
        } else {
            "🔄 재부팅 보고"
        };
        notify_discord(&cfg, title, if has_err { YELLOW } else { GREEN }, &lines);
    }
}

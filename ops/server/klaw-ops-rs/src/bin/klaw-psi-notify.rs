//! klaw-psi-guard가 수준이 바뀔 때 stdin JSON을 받아 Discord에 알린다 (#150).
//! Python `ops/server/bin/klaw-psi-notify`의 Rust 포팅.

use klaw_ops::{home_dir, notify_discord, parse_json, read_env_file, JVal, GREEN, RED, YELLOW};
use std::io::{self, Read};

fn main() {
    let mut input = String::new();
    if io::stdin().read_to_string(&mut input).is_err() || input.trim().is_empty() {
        return;
    }
    let Some(v) = parse_json(&input) else {
        return;
    };
    let mut cfg = read_env_file(&home_dir().join(".config/klaw/health.env"));
    cfg.extend(read_env_file(&home_dir().join(".config/klaw/psi-guard.env")));

    let level = v.get("level").and_then(JVal::as_str).unwrap_or("ok");
    let prev = v.get("prev").and_then(JVal::as_str).unwrap_or("ok");
    let some = v.get("some_avg10").and_then(JVal::as_f64).unwrap_or(0.0);
    let full = v.get("full_avg10").and_then(JVal::as_f64).unwrap_or(0.0);
    let avail = v.get("avail_mb").and_then(JVal::as_i64).unwrap_or(0);
    let actions: Vec<String> = v
        .get("actions")
        .and_then(JVal::as_arr)
        .map(|a| a.iter().filter_map(JVal::as_str).map(String::from).collect())
        .unwrap_or_default();

    let (title, color) = match level {
        "crit" => ("🔴 메모리 압력 위험 (PSI crit)", RED),
        "warn" => ("🟡 메모리 압력 주의 (PSI warn)", YELLOW),
        _ => ("🟢 메모리 압력 정상 복귀 (PSI ok)", GREEN),
    };
    let mut lines = vec![format!(
        "단계: `{prev}` → `{level}` · PSI(10s) some `{some:.1}%` / full `{full:.1}%` · 가용 `{avail} MB`"
    )];
    if !actions.is_empty() {
        lines.push(format!("조치: {}", actions.join(", ")));
    }
    println!("{title}\n{}", lines.join("\n"));
    notify_discord(&cfg, title, color, &lines);
}

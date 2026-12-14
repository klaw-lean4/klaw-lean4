//! 오래된 빌드 출력 폴더를 찾아 보고하거나 지운다 (#150).
//! Python `ops/server/bin/klaw-janitor`의 Rust 포팅.

use klaw_ops::{home_dir, notify_discord, now_unix, read_env_file, GREEN, YELLOW};
use std::collections::BTreeSet;
use std::env;
use std::fs;
use std::path::Path;
use std::time::UNIX_EPOCH;

fn dir_size(p: &Path) -> u64 {
    let mut total = 0u64;
    if let Ok(entries) = fs::read_dir(p) {
        for e in entries.flatten() {
            let path = e.path();
            if let Ok(meta) = fs::symlink_metadata(&path) {
                if meta.file_type().is_symlink() {
                    continue;
                }
                if meta.is_dir() {
                    total += dir_size(&path);
                } else {
                    total += meta.len();
                }
            }
        }
    }
    total
}

fn expand_tilde(raw: &str) -> std::path::PathBuf {
    if raw == "~" {
        home_dir()
    } else if let Some(rest) = raw.strip_prefix("~/") {
        home_dir().join(rest)
    } else {
        std::path::PathBuf::from(raw)
    }
}

fn main() {
    let dry = env::args().any(|a| a == "--dry-run");
    let mut cfg = read_env_file(&home_dir().join(".config/klaw/health.env"));
    cfg.extend(read_env_file(&home_dir().join(".config/klaw/janitor.env")));

    let roots: Vec<String> = cfg
        .get("ROOTS")
        .map(|s| s.split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect())
        .unwrap_or_default();
    if roots.is_empty() {
        return;
    }
    let keep_days: f64 = cfg.get("KEEP_DAYS").and_then(|s| s.parse().ok()).unwrap_or(7.0);
    let keep: BTreeSet<String> = cfg
        .get("KEEP")
        .map(|s| s.split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect())
        .unwrap_or_default();
    let do_delete = !dry && cfg.get("DELETE").map(String::as_str) == Some("1");
    let cutoff = now_unix() - keep_days * 86400.0;

    let mut found: Vec<(String, u64)> = Vec::new();
    for root_str in &roots {
        let root = expand_tilde(root_str);
        let Ok(entries) = fs::read_dir(&root) else { continue };
        for e in entries.flatten() {
            let path = e.path();
            let name = e.file_name().to_string_lossy().to_string();
            if keep.contains(&name) || !path.is_dir() {
                continue;
            }
            let mtime = e
                .metadata()
                .ok()
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_secs_f64())
                .unwrap_or(now_unix());
            if mtime < cutoff {
                let sz = dir_size(&path);
                if do_delete {
                    let _ = fs::remove_dir_all(&path);
                }
                found.push((path.display().to_string(), sz));
            }
        }
    }

    if found.is_empty() {
        println!("klaw-janitor: 정리 대상 없음");
        return;
    }
    let total_gb: f64 = found.iter().map(|(_, s)| *s as f64).sum::<f64>() / (1024.0 * 1024.0 * 1024.0);
    let mut lines: Vec<String> = found
        .iter()
        .take(20)
        .map(|(p, s)| format!("- `{p}` ({:.2} GB)", *s as f64 / (1024.0 * 1024.0 * 1024.0)))
        .collect();
    let title = if do_delete {
        format!("🧹 빌드 출력 정리 완료: {}개 ({total_gb:.2} GB)", found.len())
    } else {
        format!("🧹 정리 후보 {}개 ({total_gb:.2} GB, DELETE=0)", found.len())
    };
    println!("{title}");
    for l in &lines {
        println!("{l}");
    }
    if !dry {
        notify_discord(&cfg, &title, if do_delete { GREEN } else { YELLOW }, &mut lines);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_expand_tilde() {
        let home = home_dir();
        assert_eq!(expand_tilde("~"), home);
        assert_eq!(expand_tilde("~/builds/out"), home.join("builds/out"));
        assert_eq!(expand_tilde("/var/tmp/out"), std::path::PathBuf::from("/var/tmp/out"));
    }
}

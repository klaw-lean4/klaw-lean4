//! 서버 자동 복구 점검: 상주 사용자 서비스(klaw-*)와 Remote Control 호스트를 점검·복구한다.
//! Python `ops/server/bin/klaw-health`의 Rust 포팅.

use klaw_ops::{
    home_dir, notify_discord, parse_json, read_env_file, run_cmd, run_cmd_stdout, write_atomic,
    JVal, GREEN, YELLOW,
};
use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs;
use std::process;
use std::thread;
use std::time::Duration;

fn resident_units(skip: &BTreeSet<String>) -> Vec<String> {
    let wants = home_dir().join(".config/systemd/user/default.target.wants");
    let Ok(entries) = fs::read_dir(&wants) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .flatten()
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|n| n.starts_with("klaw-") && n.ends_with(".service"))
        .collect();
    names.sort();
    let mut out = Vec::new();
    for n in names {
        if skip.contains(&n) || n == "klaw-health.service" || n == "klaw-rc.service" {
            continue;
        }
        let typ = run_cmd_stdout("systemctl", &["--user", "show", &n, "-p", "Type", "--value"]);
        if typ == "oneshot" {
            continue;
        }
        out.push(n);
    }
    out
}

fn state_of(unit: &str) -> String {
    run_cmd_stdout("systemctl", &["--user", "is-active", unit])
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct HealthOpts {
    dry: bool,
    quiet: bool,
    help: bool,
}

const HEALTH_USAGE: &str = "사용법: klaw-health [--dry-run] [--quiet] [--help]";

fn parse_args(args: &[String]) -> Result<HealthOpts, String> {
    let mut opts = HealthOpts::default();
    for arg in args {
        match arg.as_str() {
            "--dry-run" => opts.dry = true,
            "--quiet" => opts.quiet = true,
            "-h" | "--help" => opts.help = true,
            _ => return Err(format!("klaw-health: 알 수 없는 인자: {arg}\n{HEALTH_USAGE}")),
        }
    }
    Ok(opts)
}

fn parse_skip_units(raw: &str) -> BTreeSet<String> {
    raw.split(',')
        .map(str::trim)
        .filter(|x| !x.is_empty())
        .map(|x| {
            if x.ends_with(".service") {
                x.to_string()
            } else {
                format!("{x}.service")
            }
        })
        .collect()
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let opts = match parse_args(&args) {
        Ok(o) if o.help => {
            println!("{HEALTH_USAGE}");
            return;
        }
        Ok(o) => o,
        Err(msg) => {
            eprintln!("{msg}");
            process::exit(2);
        }
    };
    let dry = opts.dry;
    let quiet = opts.quiet;
    let home = home_dir();
    let cfg = read_env_file(&home.join(".config/klaw/health.env"));
    let state_path = home.join(".local/state/klaw/health.json");
    let rc_start = home.join(".local/bin/klaw-rc-start");

    let skip: BTreeSet<String> = cfg
        .get("SKIP")
        .map(|s| parse_skip_units(s))
        .unwrap_or_default();

    let (mut fixed, mut broken, mut fine) = (Vec::new(), Vec::new(), Vec::new());

    for u in resident_units(&skip) {
        let s = state_of(&u);
        if matches!(s.as_str(), "active" | "activating" | "reloading") {
            fine.push(u);
            continue;
        }
        if dry {
            fixed.push(format!("{u}: {s} → (dry-run) 다시 시작"));
            continue;
        }
        let _ = run_cmd("systemctl", &["--user", "reset-failed", &u]);
        let _ = run_cmd("systemctl", &["--user", "start", &u]);
        let s2 = state_of(&u);
        if matches!(s2.as_str(), "active" | "activating") {
            fixed.push(format!("{u}: {s} → {s2}"));
        } else {
            broken.push(format!("{u}: {s} → {s2}"));
        }
    }

    if rc_start.exists() {
        let rc_str = rc_start.to_string_lossy().to_string();
        if let Ok(r) = run_cmd(&rc_str, &["--dry-run"]) {
            let code = r.status.code().unwrap_or(1);
            if code == 0 {
                fine.push("Remote Control".to_string());
            } else if code == 10 && dry {
                fixed.push("Remote Control: 내려가 있음 → (dry-run) klaw-rc.service 다시 시작".to_string());
            } else if code == 10 {
                let _ = run_cmd("systemctl", &["--user", "reset-failed", "klaw-rc.service"]);
                let _ = run_cmd("systemctl", &["--user", "restart", "klaw-rc.service"]);
                thread::sleep(Duration::from_secs(5));
                if run_cmd(&rc_str, &["--dry-run"]).map(|o| o.status.success()).unwrap_or(false) {
                    fixed.push("Remote Control: 내려가 있어 tmux 에 다시 띄움".to_string());
                } else {
                    broken.push("Remote Control: klaw-rc.service 를 다시 시작했지만 아직 안 보임".to_string());
                }
            } else {
                broken.push(format!("Remote Control: 종료 코드 {code}"));
            }
        }
    }

    let mut st: BTreeMap<String, JVal> = fs::read_to_string(&state_path)
        .ok()
        .and_then(|s| parse_json(&s))
        .and_then(|v| v.as_obj().cloned())
        .unwrap_or_default();
    let bid = fs::read_to_string("/proc/sys/kernel/random/boot_id")
        .unwrap_or_default()
        .trim()
        .to_string();
    let first = st.get("boot").and_then(JVal::as_str) != Some(bid.as_str());

    for l in fixed.iter().chain(broken.iter()) {
        println!("klaw-health: {l}");
    }
    if !quiet {
        println!(
            "klaw-health: 정상 {}, 고침 {}, 실패 {}",
            fine.len(),
            fixed.len(),
            broken.len()
        );
    }
    if dry {
        process::exit(0);
    }
    if first || !fixed.is_empty() || !broken.is_empty() {
        let ok = broken.is_empty();
        let title = if first {
            if ok && fixed.is_empty() {
                "🩺 부팅 뒤 점검: 모두 떠 있음"
            } else if ok {
                "🩺 부팅 뒤 점검: 고친 것 있음"
            } else {
                "🩺 부팅 뒤 점검: 다시 못 띄운 것 있음"
            }
        } else if ok {
            "🩺 자동 복구: 다시 띄움"
        } else {
            "🩺 자동 복구: 다시 못 띄운 것 있음"
        };
        let mut lines = vec![format!(
            "정상: {}",
            if fine.is_empty() { "없음".to_string() } else { fine.join(", ") }
        )];
        for l in &fixed {
            lines.push(format!("고침: {l}"));
        }
        for l in &broken {
            lines.push(format!("실패: {l}"));
        }
        if notify_discord(&cfg, title, if ok { GREEN } else { YELLOW }, &lines)
            || !cfg.contains_key("DCARD_DIR")
        {
            st.insert("boot".to_string(), JVal::Str(bid));
            let _ = write_atomic(&state_path, &JVal::Obj(st).to_json());
        }
    }
    process::exit(if broken.is_empty() { 0 } else { 1 });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_args_and_skip_units() {
        assert_eq!(parse_args(&[]), Ok(HealthOpts::default()));
        assert_eq!(
            parse_args(&["--dry-run".into(), "--quiet".into()]),
            Ok(HealthOpts { dry: true, quiet: true, help: false })
        );
        assert_eq!(
            parse_args(&["--help".into()]),
            Ok(HealthOpts { dry: false, quiet: false, help: true })
        );
        assert!(parse_args(&["--dryrun".into()]).is_err());

        let skip = parse_skip_units("klaw-demo, klaw-keep.service , ");
        assert!(skip.contains("klaw-demo.service"));
        assert!(skip.contains("klaw-keep.service"));
        assert_eq!(skip.len(), 2);
    }
}

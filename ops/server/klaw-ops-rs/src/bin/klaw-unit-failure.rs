//! 유닛이 실패했을 때 그 사실을 Discord 로 알린다 (#805).
//!
//! `OnFailure=klaw-unit-failure@%n.service` 가 이 바이너리를 `%i`(실패한 유닛 이름)로 부른다.
//! 지금까지는 타이머 oneshot 이 실패해도 다음 성공이나 매일 09:00 하루 요약의 "실패한 klaw 유닛"
//! 목록까지 아무 알림이 없었다.
//!
//! 저널 조회·상태 조회는 `klaw_ops::run_cmd` 로 하고, 실패하면 그 사실을 결과에 적는다
//! ("오류 없음"으로 흘리지 않는다). 반복 실패(타이머가 2분마다 도는 유닛 등)가 채널을 채우지
//! 않도록 같은 유닛은 일정 시간(`KLAW_UNIT_FAILURE_MIN_GAP_SEC`, 기본 30분) 안에 한 번만 알린다.
//! 그때도 표준 출력에는 매번 남긴다.

use klaw_ops::{
    home_dir, notify_discord, now_unix, one_line, parse_json, read_env_file, run_cmd, write_atomic,
    JVal, RED,
};
use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::PathBuf;

const USAGE: &str = "사용법: klaw-unit-failure <유닛 이름> | --help";
const DEFAULT_GAP_SECS: i64 = 30 * 60;
const JOURNAL_LINES: usize = 6;
const LINE_CHARS: usize = 200;

fn state_path() -> PathBuf {
    home_dir().join(".local/state/klaw/unit-failure.json")
}

fn gap_secs() -> i64 {
    env::var("KLAW_UNIT_FAILURE_MIN_GAP_SEC")
        .ok()
        .and_then(|s| s.trim().parse::<i64>().ok())
        .filter(|&v| v >= 0)
        .unwrap_or(DEFAULT_GAP_SECS)
}

fn load_state() -> BTreeMap<String, JVal> {
    fs::read_to_string(state_path())
        .ok()
        .and_then(|s| parse_json(&s))
        .and_then(|v| v.as_obj().cloned())
        .unwrap_or_default()
}

fn load_config() -> BTreeMap<String, String> {
    let home = home_dir();
    let mut cfg = read_env_file(&home.join(".config/klaw/health.env"));
    cfg.extend(read_env_file(&home.join(".config/klaw/status.env")));
    cfg
}

/// `systemctl show` 의 `키=값` 줄을 읽는다. 실패하면 이유를 돌려준다.
fn unit_state(unit: &str) -> Result<BTreeMap<String, String>, String> {
    let out = run_cmd(
        "systemctl",
        &[
            "--user",
            "show",
            unit,
            "-p",
            "Result",
            "-p",
            "ExecMainStatus",
            "-p",
            "NRestarts",
            "-p",
            "ActiveState",
        ],
    )
    .map_err(|e| format!("systemctl 실행 실패: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "systemctl show 실패(종료 코드 {})",
            out.status.code().unwrap_or(-1)
        ));
    }
    let mut map = BTreeMap::new();
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        if let Some((k, v)) = line.split_once('=') {
            let k = k.trim();
            if !k.is_empty() {
                map.insert(k.to_string(), v.trim().to_string());
            }
        }
    }
    if map.is_empty() {
        return Err("systemctl show 가 아무 상태도 내지 않았습니다".to_string());
    }
    Ok(map)
}

/// 실패한 유닛의 저널 마지막 줄. 읽지 못하면 그 사실을 한 줄로 돌려준다.
fn journal_tail(unit: &str) -> Vec<String> {
    let n = JOURNAL_LINES.to_string();
    match run_cmd(
        "journalctl",
        &["--user", "-u", unit, "-n", &n, "--no-pager", "-o", "cat"],
    ) {
        Ok(o) if o.status.success() => {
            let text = String::from_utf8_lossy(&o.stdout);
            let lines: Vec<String> = text
                .lines()
                .map(|l| one_line(l, LINE_CHARS))
                .filter(|l| !l.is_empty())
                .collect();
            if lines.is_empty() {
                vec!["저널에 남은 줄이 없습니다".to_string()]
            } else {
                lines
            }
        }
        Ok(o) => vec![format!(
            "저널을 읽지 못했습니다(journalctl 종료 코드 {})",
            o.status.code().unwrap_or(-1)
        )],
        Err(e) => vec![format!("저널을 읽지 못했습니다: {e}")],
    }
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let unit = match args.as_slice() {
        [] => {
            eprintln!("klaw-unit-failure: 유닛 이름이 필요합니다\n{USAGE}");
            std::process::exit(2);
        }
        [a] if a == "--help" || a == "-h" => {
            eprintln!("{USAGE}");
            return;
        }
        [a] => {
            if a.starts_with('-') || a.trim().is_empty() {
                eprintln!("klaw-unit-failure: 유닛 이름이 아닙니다: {a}\n{USAGE}");
                std::process::exit(2);
            }
            a.clone()
        }
        _ => {
            eprintln!("klaw-unit-failure: 인자는 하나만 받습니다(실패한 유닛 이름)\n{USAGE}");
            std::process::exit(2);
        }
    };

    let mut lines: Vec<String> = vec![format!("유닛: {unit}")];
    match unit_state(&unit) {
        Ok(st) => {
            let get = |k: &str| st.get(k).cloned().unwrap_or_else(|| "?".to_string());
            lines.push(format!(
                "결과: {} (종료 코드 {}, 재시작 {}회, 상태 {})",
                one_line(&get("Result"), 60),
                one_line(&get("ExecMainStatus"), 20),
                one_line(&get("NRestarts"), 20),
                one_line(&get("ActiveState"), 30),
            ));
        }
        Err(e) => lines.push(format!("상태를 읽지 못했습니다: {}", one_line(&e, LINE_CHARS))),
    }
    lines.push("최근 기록:".to_string());
    for l in journal_tail(&unit) {
        lines.push(format!("  {l}"));
    }

    let title = format!("🔴 klaw 유닛 실패: {unit}");
    println!("{title}\n{}", lines.join("\n"));

    let cfg = load_config();
    let now = now_unix() as i64;
    let mut st = load_state();
    let last = st.get(&unit).and_then(JVal::as_i64).unwrap_or(0);
    let gap = gap_secs();
    let recent = gap > 0 && last > 0 && now.saturating_sub(last) < gap;
    if recent {
        println!(
            "({}분 안에 이미 알렸습니다 — Discord 알림은 건너뜁니다)",
            gap / 60
        );
        return;
    }
    let posted = notify_discord(&cfg, &title, RED, &lines);
    if posted || !cfg.contains_key("DCARD_DIR") {
        // Discord 를 켜지 않은 환경(DCARD_DIR 없음)은 표준 출력이 곧 기록이다.
        st.insert(unit.clone(), JVal::Num(now as f64));
        if let Err(e) = write_atomic(&state_path(), &JVal::Obj(st).to_json()) {
            eprintln!("klaw-unit-failure: 알림 시각을 저장하지 못했습니다: {e}");
        }
    } else {
        eprintln!("klaw-unit-failure: Discord 로 알리지 못했습니다(설정과 토큰을 보세요)");
    }
}

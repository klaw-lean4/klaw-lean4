//! 빌드 줄 현황판: Discord 채널에 메시지 하나를 고정해 두고 그 메시지만 고친다 (#254).
//! Python `ops/server/bin/klaw-queue-board`의 Rust 포팅. `klaw-queue --status --json`을 읽는다.
//!
//! #727: 이름·로그·설정·상태 경계를 다듬었다. 아래 주석의 "규약"은 `klaw-queue-rs`가 실제로
//! 내보내는 값을 근거로 적은 것이다(추정이면 "추정"이라고 적는다).

use klaw_ops::actions::{is_valid_repo, strip_ansi, ActionJob, ActionRun, ActionsSnap, ActionsTracker};
use klaw_ops::{
    home_dir, install_stop_handlers, json_escape, now_unix, parse_json, read_env_file,
    stop_requested, utc_iso8601, watchdog_ping, write_atomic, DiscordClient, JVal, BLUE, GREEN, GREY,
    PURPLE, RED, YELLOW,
};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::env;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const POLL: u64 = 5;
const HEARTBEAT: f64 = 300.0;
const ETA_SLACK: f64 = 120.0;
const ROTATE: f64 = 55.0 * 60.0;
const EMBED_MAX: usize = 4000;
const TOTAL_MAX: usize = 5800;
const TREND_SEC: f64 = 30.0;
const TREND_N: usize = 20;
const DEFAULT_LOG_LINES: usize = 5;
const DEFAULT_LOG_WIDTH: usize = 88;
const MAX_LOG_LINES: usize = 50;
const MAX_LOG_WIDTH: usize = 200;
const DEFAULT_ACTIONS_POLL_SEC: u64 = 30;
const MAX_ACTIONS_POLL_SEC: u64 = 3600;
const DEFAULT_ACTIONS_FAIL_HOURS: u64 = 6;
const MAX_ACTIONS_FAIL_HOURS: u64 = 24 * 30;
const ACTIONS_STALE_SEC: f64 = 300.0;
const DEFAULT_RUN_LIST: usize = 8;
const DEFAULT_DONE_LIST: usize = 6;
const FAILED_RUNS_MAX: usize = 3;
const QUEUE_TIMEOUT_MS: u64 = 10_000;
const QUEUE_MAX_OUTPUT: usize = 8 * 1024 * 1024;
const PATCH_FAIL_LIMIT: u64 = 3;
/// Discord 눈금(id)이 가리키는 시각의 하한·상한. 2001-09-09 ~ 2100-01-01.
const TS_MIN: i64 = 1_000_000_000;
const TS_MAX: i64 = 4_102_444_800;
const G: f64 = 1073741824.0; // 2^30

const USAGE: &str = "사용법: klaw-queue-board [--print]\n\
  (인자 없음)  ~/.config/klaw/queue-board.env 설정으로 Discord 현황판을 계속 고칩니다\n\
  --print      한 번만 렌더링해 표준출력으로 보여 줍니다 (Discord 게시 없음)\n\
  -h, --help   이 도움말\n";

fn lane_icon(lane: &str) -> &'static str {
    match lane {
        "bypass" => "⚡",
        "interactive" => "🚀",
        "build" => "🔨",
        "heavy" => "🏗️",
        "background" => "🌙",
        _ => "▶️",
    }
}

/// 이름에서 한 줄 표시를 깨뜨리는 문자를 걷어 낸다 (#727).
///
/// 개행·탭은 공백으로, 나머지 제어문자와 양방향 재정의·제로폭 문자는 지운다. 지우지 않으면
/// 작업 이름 하나로 현황판에 가짜 줄을 만들거나(`\n✅ …`), 표시 순서를 뒤집을 수 있다.
fn clean_display_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut last_space = false;
    for ch in raw.chars() {
        let c = match ch {
            '\n' | '\r' | '\t' => ' ',
            '\u{2028}' | '\u{2029}' => ' ',
            // 양방향 재정의·임베딩·아이솔레이트와 방향 표시
            '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{200E}' | '\u{200F}'
            | '\u{061C}' => continue,
            // 제로폭 문자: 이름 안에서 글자를 붙이거나 숨기는 데 쓰인다
            '\u{200B}'..='\u{200D}' | '\u{FEFF}' => continue,
            c if c.is_control() => continue,
            c => c,
        };
        if c == ' ' {
            if last_space {
                continue;
            }
            last_space = true;
        } else {
            last_space = false;
        }
        out.push(c);
    }
    out.trim().to_string()
}

/// `#숫자`를 이슈 링크로 바꾼다. 앞뒤가 글자·숫자에 붙은 경우와 0·너무 큰 번호는 링크하지 않는다 (#727).
fn linkify_issues(escaped: &str, repo: &str) -> String {
    let mut out = String::with_capacity(escaped.len() + 32);
    let bytes = escaped.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'#' {
            let mut j = i + 1;
            while j < bytes.len() && bytes[j].is_ascii_digit() {
                j += 1;
            }
            let digits = j - (i + 1);
            let prev_ok = i == 0
                || !matches!(bytes[i - 1], b'0'..=b'9' | b'a'..=b'z' | b'A'..=b'Z' | b'_' | b'#');
            let next_ok = j == bytes.len()
                || !matches!(bytes[j], b'0'..=b'9' | b'a'..=b'z' | b'A'..=b'Z' | b'_');
            let num_ok = (1..=9).contains(&digits)
                && escaped[i + 1..j]
                    .parse::<u64>()
                    .map(|n| n > 0)
                    .unwrap_or(false);
            if digits > 0 && prev_ok && next_ok && num_ok {
                out.push_str(&format!(
                    "[#{}](https://github.com/{repo}/issues/{})",
                    &escaped[i + 1..j],
                    &escaped[i + 1..j]
                ));
                i = j;
                continue;
            }
        }
        let ch = escaped[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

pub fn escape_text(name: &str, repo: &str, max_chars: usize) -> String {
    let clean = clean_display_text(name);
    let chars: Vec<char> = clean.chars().collect();
    let trimmed = if chars.len() <= max_chars {
        clean
    } else {
        let mut s: String = chars[..max_chars.saturating_sub(1)].iter().collect();
        s.push('…');
        s
    };
    let mut escaped = String::with_capacity(trimmed.len() + 8);
    for ch in trimmed.chars() {
        if matches!(
            ch,
            '\\' | '*' | '_' | '~' | '`' | '|' | '>' | '[' | ']' | '(' | ')' | '<' | '@'
        ) {
            escaped.push('\\');
        }
        escaped.push(ch);
    }
    // 링크 주소의 저장소 값도 검증한다. 설정 오타 하나로 모든 `#1` 링크가 다른 곳을 가리키지 않게.
    if repo.is_empty() || !is_valid_repo(repo) {
        return escaped;
    }
    linkify_issues(&escaped, repo)
}

fn fixed(x: f64, prec: usize) -> String {
    if x.is_finite() {
        // 빈 목록의 f64 합은 -0.0 이라 그대로 찍으면 "사용 -0.0 GB" 가 된다.
        let v = if x == 0.0 { 0.0 } else { x };
        format!("{:.*}", prec, v)
    } else {
        "–".to_string()
    }
}

pub fn span(sec: f64) -> String {
    if !sec.is_finite() || sec < 0.0 || sec > 3_155_760_000.0 {
        return "–".to_string();
    }
    let total = sec as u64;
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    if h > 0 {
        format!("{h}시간 {m}분")
    } else if m > 0 {
        format!("{m}분 {s}초")
    } else {
        format!("{s}초")
    }
}

pub fn gb(x: f64) -> String {
    if !x.is_finite() {
        return "–".to_string();
    }
    fixed(x / G, 1)
}

pub fn bar(x: f64, total: f64, n: usize) -> String {
    let k = if total > 0.0 && total.is_finite() {
        if x.is_finite() {
            ((n as f64) * x / total).round().clamp(0.0, n as f64) as usize
        } else if x.is_infinite() && x > 0.0 {
            n
        } else {
            0
        }
    } else {
        0
    };
    format!("`{}{}`", "█".repeat(k), "░".repeat(n - k))
}

pub fn spark(xs: &[f64], total: f64) -> String {
    if total <= 0.0 || !total.is_finite() {
        return String::new();
    }
    const BARS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
    xs.iter()
        .map(|&x| {
            let x = if x.is_finite() { x.max(0.0) } else { 0.0 };
            let idx = ((8.0 * x / total) as usize).min(7);
            BARS[idx]
        })
        .collect()
}

pub fn core_grid(cores: &[(usize, f64)], cols: usize) -> String {
    let cells: Vec<String> = cores
        .iter()
        .map(|&(i, c)| {
            let c = if c.is_finite() { c.clamp(0.0, 1.0) } else { 0.0 };
            let k = (4.0 * c).round().clamp(0.0, 4.0) as usize;
            format!("{i:>2} {}{}{:>4.0}%", "█".repeat(k), "░".repeat(4 - k), 100.0 * c)
        })
        .collect();
    let lines: Vec<String> = cells.chunks(cols.max(1)).map(|ch| ch.join(" ")).collect();
    format!("```\n{}\n```", lines.join("\n"))
}

/// 스냅샷의 `cores`와 `core_ids`를 짝지어 읽는다 (#727). 코어 번호를 버리지 않고,
/// 숫자가 아닌 원소가 있어도 뒤 코어의 번호를 당기지 않는다.
fn read_cores(snap: &JVal) -> (Vec<(usize, f64)>, usize) {
    let slots = snap.get("cores").and_then(JVal::as_arr).unwrap_or(&[]);
    let ids = snap.get("core_ids").and_then(JVal::as_arr);
    let mut out = Vec::with_capacity(slots.len());
    for (pos, v) in slots.iter().enumerate() {
        let Some(u) = v.as_f64().filter(|x| x.is_finite()) else {
            continue;
        };
        let id = ids
            .and_then(|a| a.get(pos))
            .and_then(JVal::as_u64)
            .map(|x| x as usize)
            .unwrap_or(pos);
        out.push((id, u.clamp(0.0, 1.0)));
    }
    (out, slots.len())
}

pub struct CpuTracker {
    cores: BTreeMap<usize, (u64, u64)>,
    jobs: BTreeMap<u64, (u64, f64, Option<f64>)>,
}

impl CpuTracker {
    pub fn new() -> Self {
        Self {
            cores: BTreeMap::new(),
            jobs: BTreeMap::new(),
        }
    }

    pub fn read_proc_stat() -> BTreeMap<usize, (u64, u64)> {
        let mut out = BTreeMap::new();
        let Ok(text) = fs::read_to_string("/proc/stat") else {
            return out;
        };
        for line in text.lines() {
            let mut it = line.split_whitespace();
            let Some(k) = it.next() else { continue };
            if let Some(idx_s) = k.strip_prefix("cpu") {
                if let Ok(idx) = idx_s.parse::<usize>() {
                    let v: Vec<u64> = it.take(8).filter_map(|s| s.parse().ok()).collect();
                    if v.len() >= 5 {
                        let total: u64 = v.iter().sum();
                        let idle = v[3] + v[4];
                        out.insert(idx, (total.saturating_sub(idle), total));
                    }
                }
            }
        }
        out
    }

    /// 코어 번호를 함께 돌려준다 (#727). 0번 코어가 없을 때 1번 사용률이 0번으로 보이지 않게.
    pub fn usage(&mut self, now_cores: BTreeMap<usize, (u64, u64)>) -> Vec<(usize, f64)> {
        let mut out = Vec::with_capacity(now_cores.len());
        for (&i, &(busy, total)) in &now_cores {
            let (b, t) = self.cores.get(&i).copied().unwrap_or((busy, total));
            let u = if total > t {
                ((busy.saturating_sub(b)) as f64 / (total - t) as f64).clamp(0.0, 1.0)
            } else {
                0.0
            };
            out.push((i, u));
        }
        self.cores = now_cores;
        out
    }

    /// 작업별 사용 코어. 5초 간격 순간값은 출렁이므로 약 60초 시상수로 평활한다 (#854).
    pub fn job(&mut self, pid: u64, usec: u64, at: f64) -> Option<f64> {
        let old = self.jobs.get(&pid).copied();
        let rate = old.and_then(|(u0, t0, ema)| {
            if usec < u0 {
                // 누적값이 줄었다면 같은 pid로 새 작업이 시작된 것이다. 기준값만 새로
                // 잡고 이번 폴링에서는 비워 둔다 (#855 리뷰).
                None
            } else if at > t0 {
                let inst = ((usec.saturating_sub(u0)) as f64 / 1e6 / (at - t0)).max(0.0);
                let alpha = 1.0 - (-(at - t0) / 60.0).exp();
                Some(match ema {
                    Some(e) => e + alpha * (inst - e),
                    None => inst,
                })
            } else {
                ema
            }
        });
        self.jobs.insert(pid, (usec, at, rate));
        rate
    }

    pub fn forget(&mut self, alive: &[u64]) {
        self.jobs.retain(|p, _| alive.contains(p));
    }
}

pub fn psi_state(psi: &JVal, mem: Option<&JVal>) -> (&'static str, bool, bool, bool) {
    let Some(obj) = psi.as_obj() else {
        return ("ok", false, false, false);
    };
    if obj.is_empty() {
        return ("ok", false, false, false);
    }
    let ms = psi.get("mem_some10").and_then(JVal::as_f64).unwrap_or(0.0);
    let mf = psi.get("mem_full10").and_then(JVal::as_f64).unwrap_or(0.0);
    let iof = psi.get("io_full10").and_then(JVal::as_f64).unwrap_or(0.0);
    let cs = psi.get("cpu_some10").and_then(JVal::as_f64).unwrap_or(0.0);
    let mem_active = if let Some(b) = psi.get("mem_pressure_active").and_then(JVal::as_bool) {
        b
    } else if let Some(m) = mem {
        let total = m.get("total").and_then(JVal::as_f64).unwrap_or(0.0);
        if total > 0.0 {
            let avail = m
                .get("available")
                .and_then(JVal::as_f64)
                .unwrap_or_else(|| total - m.get("used").and_then(JVal::as_f64).unwrap_or(0.0));
            let gate = (16.0 * G).min(total * 0.35);
            avail < gate
        } else {
            true
        }
    } else {
        true
    };
    let eff_ms = psi
        .get("eff_mem_some10")
        .and_then(JVal::as_f64)
        .unwrap_or(if mem_active { ms } else { 0.0 });
    let eff_mf = psi
        .get("eff_mem_full10")
        .and_then(JVal::as_f64)
        .unwrap_or(if mem_active { mf } else { 0.0 });
    let io_thrash = psi
        .get("io_thrashing")
        .and_then(JVal::as_bool)
        .unwrap_or(mem_active && iof > 40.0 && (ms > 3.0 || mf > 0.5));
    let disk_busy = psi
        .get("disk_io_busy")
        .and_then(JVal::as_bool)
        .unwrap_or(!io_thrash && iof > 40.0);
    let lv = match psi.get("level").and_then(JVal::as_str) {
        Some("ok") => "ok",
        Some("io_busy") => "io_busy",
        Some("warn") => "warn",
        Some("pressure") => "pressure",
        _ => {
            if eff_ms > 10.0 || eff_mf > 2.0 || io_thrash {
                "pressure"
            } else if eff_ms > 3.0 || cs > 70.0 {
                "warn"
            } else if disk_busy {
                "io_busy"
            } else {
                "ok"
            }
        }
    };
    (lv, mem_active, io_thrash, disk_busy)
}

fn psi_badge(psi: &JVal, mem: Option<&JVal>) -> String {
    let (lv, mem_active, _, _) = psi_state(psi, mem);
    let ms = psi.get("mem_some10").and_then(JVal::as_f64).unwrap_or(0.0);
    let mf = psi.get("mem_full10").and_then(JVal::as_f64).unwrap_or(0.0);
    let iof = psi.get("io_full10").and_then(JVal::as_f64).unwrap_or(0.0);
    let cs = psi.get("cpu_some10").and_then(JVal::as_f64).unwrap_or(0.0);
    let badge = match lv {
        "pressure" => "🔴 압력",
        "warn" => "🟡 주의",
        "io_busy" => "🟢 쾌적 (디스크 IO)",
        _ => "🟢 쾌적",
    };
    let mem_note = if !mem_active && (ms > 3.0 || mf > 0.5) { "(캐시)" } else { "" };
    format!(
        "{badge} · PSI(10s) CPU `{}%` · Mem `{}%`{mem_note} · IO `{}%`",
        fixed(cs, 1),
        fixed(ms, 1),
        fixed(iof, 1)
    )
}

/// 대기 작업의 ETA를 흔들리지 않게 고정한다.
///
/// 고정은 이번 스냅샷에서 **고유하게** 식별되는 작업에만 한다 (#727). `id`가 없거나 같은
/// `id`가 둘 이상이면 키가 겹쳐 다른 작업의 ETA가 섞이므로, 그때는 손대지 않고 원값을 쓴다.
/// 유한하지 않은 ETA(NaN·무한)는 저장하지 않는다.
pub fn steady(snap: &mut JVal, shown: &mut BTreeMap<String, f64>) {
    let mut next_shown = BTreeMap::new();
    let Some(wait) = snap.as_obj_mut().and_then(|o| o.get_mut("waiting")).and_then(|w| match w {
        JVal::Arr(a) => Some(a),
        _ => None,
    }) else {
        *shown = next_shown;
        return;
    };
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for t in wait.iter() {
        if let Some(id) = t.get("id").and_then(JVal::as_str).filter(|s| !s.is_empty()) {
            *counts.entry(id.to_string()).or_insert(0) += 1;
        }
    }
    for t in wait.iter_mut() {
        let Some(eta) = t.get("eta").and_then(JVal::as_f64) else {
            continue;
        };
        if !eta.is_finite() {
            continue;
        }
        let key = t
            .get("id")
            .and_then(JVal::as_str)
            .filter(|s| !s.is_empty())
            .filter(|s| counts.get(*s).copied().unwrap_or(0) == 1)
            .map(String::from);
        let Some(id) = key else { continue };
        let final_eta = if let Some(&old) = shown.get(&id) {
            if (old - eta).abs() < ETA_SLACK {
                old
            } else {
                eta
            }
        } else {
            eta
        };
        if let Some(obj) = t.as_obj_mut() {
            obj.insert("eta".to_string(), JVal::Num(final_eta));
        }
        next_shown.insert(id, final_eta);
    }
    *shown = next_shown;
}

/// 대기 정렬 키. `eta`가 `null`이면 대기열이 "지금 시작 가능"으로 본 값이다
/// (`klaw-queue-rs/src/queue.rs`의 상태 생성: 예상 오프셋이 0 이하이면 `null`).
/// 숫자가 아닌 값(NaN·무한)은 맨 뒤로 보낸다.
fn eta_sort_key(t: &JVal) -> (u8, f64) {
    match t.get("eta") {
        Some(JVal::Num(n)) if n.is_finite() => (0, *n),
        Some(JVal::Num(_)) => (2, f64::INFINITY),
        _ => (0, 0.0),
    }
}

fn eta_valid(ts: i64) -> bool {
    (TS_MIN..=TS_MAX).contains(&ts)
}

/// Discord 상대 시각(`<t:…:R>`). 범위 밖 값은 1970년 같은 엉뚱한 표시를 만들므로 쓰지 않는다.
fn rel_ts(ts: Option<i64>) -> Option<String> {
    ts.filter(|&t| eta_valid(t)).map(|t| format!("<t:{t}:R>"))
}

/// 큐가 내보낸 이력 기반 예상 소요 초 (#854). 없거나 망가진 값이면 진행도를 지어내지 않는다.
fn est_dur(v: &JVal) -> Option<f64> {
    v.get("est_dur")
        .and_then(JVal::as_f64)
        .filter(|d| d.is_finite() && *d > 0.0)
}

fn est_cpu(v: &JVal) -> Option<f64> {
    v.get("est_cpu")
        .and_then(JVal::as_f64)
        .filter(|d| d.is_finite() && *d > 0.0)
}

/// 예상 완료 시각의 상태. 미정(속도를 아직 모름)과 초과(예상 시간을 넘김)를 구분한다 (#855 리뷰).
#[derive(Clone, Copy)]
enum Finish {
    At(i64),
    Unknown,
    Overdue,
}

/// 도는 중 작업 하나의 예상 진행 비율(0..=0.99)과 예상 완료 상태.
/// 벽시계 경과보다 누적 CPU 작업량(`cpu_usec`/`est_cpu`)이 경합에 덜 흔들리므로 먼저 쓴다 (#854).
/// 완료 시각은 남은 CPU 작업량을 평활한 현재 코어 속도로 나눠 구한다.
fn job_progress(r: &JVal, now: f64) -> Option<(f64, Finish)> {
    if let (Some(total_cpu), Some(usec)) = (
        est_cpu(r),
        r.get("cpu_usec").and_then(JVal::as_f64).filter(|u| u.is_finite() && *u >= 0.0),
    ) {
        let done_cpu = usec / 1e6;
        let frac = (done_cpu / total_cpu).clamp(0.0, 0.99);
        let rate = r.get("cpu_used").and_then(JVal::as_f64).filter(|u| u.is_finite());
        let finish = if done_cpu >= total_cpu {
            Finish::Overdue
        } else {
            match rate {
                Some(rate) if rate > 0.05 => {
                    let t = (now + (total_cpu - done_cpu) / rate) as i64;
                    if eta_valid(t) { Finish::At(t) } else { Finish::Unknown }
                }
                _ => Finish::Unknown,
            }
        };
        return Some((frac, finish));
    }
    let est = est_dur(r)?;
    let start = r.get("start").and_then(JVal::as_f64).filter(|t| t.is_finite())?;
    let elapsed = (now - start).max(0.0);
    let frac = (elapsed / est).clamp(0.0, 0.99);
    let finish_at = start + est;
    let finish = if finish_at > now {
        let t = finish_at as i64;
        if eta_valid(t) { Finish::At(t) } else { Finish::Unknown }
    } else {
        Finish::Overdue
    };
    Some((frac, finish))
}

/// 전체 예상 작업량(도는 중+기다리는 중) 대비 진행 비율과 전체 예상 완료 시각 (#854).
/// 진행분은 도는 중 작업의 경과(예상 소요로 상한)를 합한 값이다. 새 일이 들어오면 비율은 내려갈 수 있다.
fn total_progress(snap: &JVal, now: f64) -> Option<(f64, Finish, usize)> {
    let run = snap.get("running").and_then(JVal::as_arr).unwrap_or(&[]);
    let wait = snap.get("waiting").and_then(JVal::as_arr).unwrap_or(&[]);
    // 작업량 단위는 예상 소요 초로 통일한다. 진행 비율은 CPU 작업량으로 재되,
    // 전체 합산에서는 비율 x 예상 소요로 환산해 단위 혼합과 제외를 막는다 (#855 리뷰).
    let work_of = |v: &JVal| est_dur(v).or_else(|| est_cpu(v));
    let mut total = 0.0;
    let mut done_work = 0.0;
    let mut finish = 0.0f64;
    let mut finish_state = Finish::At(0);
    let mut counted = 0usize;
    for r in run {
        let Some(work) = work_of(r) else { continue };
        let Some((frac, job_finish)) = job_progress(r, now) else {
            continue;
        };
        total += work;
        done_work += frac * work;
        match job_finish {
            Finish::At(t) => finish = finish.max(t as f64),
            // 도는 중 작업 하나의 완료가 미정·초과면 전체 완료 시각도 만들지 않는다.
            other => finish_state = other,
        }
        counted += 1;
    }
    for t in wait {
        let Some(work) = work_of(t) else { continue };
        let Some(est) = est_dur(t) else { continue };
        // eta가 없으면(큐가 일정 계산을 건너뛴 상태) 시작 시각을 지어내지 않는다 (#855 리뷰).
        match t.get("eta").and_then(JVal::as_f64).filter(|e| e.is_finite()) {
            Some(eta) => finish = finish.max(eta.max(now) + est),
            None => {
                if matches!(finish_state, Finish::At(_)) {
                    finish_state = Finish::Unknown;
                }
            }
        }
        total += work;
        counted += 1;
    }
    if total <= 0.0 || counted == 0 {
        return None;
    }
    let frac = (done_work / total).clamp(0.0, 0.99);
    let finish = match finish_state {
        Finish::At(_) if finish > now => {
            let t = finish as i64;
            if eta_valid(t) { Finish::At(t) } else { Finish::Unknown }
        }
        Finish::At(_) => Finish::Unknown,
        other => other,
    };
    Some((frac, finish, counted))
}

/// 큐가 내보낸 누적 `cpu_usec` 두 스냅샷 차이로 작업별 사용 코어(`cpu_used`)를 채운다 (#854).
/// 첫 스냅샷에서는 이전 값이 없어 비워 두고, 다음 폴링(5초 뒤)부터 표시된다.
fn apply_job_cpu(snap: &mut JVal, cpu: &mut CpuTracker, now: f64) {
    let mut alive: Vec<u64> = Vec::new();
    if let Some(JVal::Arr(run)) = snap.as_obj_mut().and_then(|o| o.get_mut("running")) {
        for r in run.iter_mut() {
            let Some(pid) = r.get("pid").and_then(JVal::as_u64).filter(|&p| p > 0) else {
                continue;
            };
            alive.push(pid);
            if r.get("cpu_used").and_then(JVal::as_f64).is_some() {
                continue;
            }
            let Some(usec) = r.get("cpu_usec").and_then(JVal::as_u64) else {
                continue;
            };
            if let Some(used) = cpu.job(pid, usec, now).filter(|u| u.is_finite()) {
                if let Some(obj) = r.as_obj_mut() {
                    obj.insert("cpu_used".to_string(), JVal::Num(used));
                }
            }
        }
    }
    cpu.forget(&alive);
}

fn head_part(snap: &JVal, repo: &str, trend: &[f64], max_chars: usize, run_limit: usize, now: f64) -> String {
    let run = snap.get("running").and_then(JVal::as_arr).unwrap_or(&[]);
    let m = snap.get("mem");
    let used = m.and_then(|x| x.get("used")).and_then(JVal::as_f64).unwrap_or(0.0);
    let total = m.and_then(|x| x.get("total")).and_then(JVal::as_f64).unwrap_or(1.0);
    let swap = m.and_then(|x| x.get("swap")).and_then(JVal::as_f64).unwrap_or(0.0);
    let swap_used = m.and_then(|x| x.get("swap_used")).and_then(JVal::as_f64).unwrap_or(0.0);
    let budget = snap.get("budget").and_then(JVal::as_f64).unwrap_or(0.0);
    let cap_cpu = snap.get("cap_cpu").and_then(JVal::as_f64).unwrap_or(0.0);
    let (cores, core_slots) = read_cores(snap);
    let run_mem: f64 = run.iter().filter_map(|r| r.get("used").and_then(JVal::as_f64)).sum();
    let res_mem: f64 = run.iter().filter_map(|r| r.get("res_mem").and_then(JVal::as_f64)).sum();
    let run_cpu: f64 = run.iter().filter_map(|r| r.get("cpu_used").and_then(JVal::as_f64)).sum();
    let res_cpu: f64 = run.iter().filter_map(|r| r.get("res_cpu").and_then(JVal::as_f64)).sum();

    let mut lines = Vec::new();
    let paused = snap.get("paused").and_then(JVal::as_str).unwrap_or("");
    if !paused.is_empty() {
        lines.push(format!("⏸️ **새 일을 받지 않는 중**: {}", escape_text(paused, "", 80)));
        lines.push(String::new());
    }
    lines.push(format!(
        "**메모리** {} **{}** / {} GB · 여유 {} GB",
        bar(used, total, 20),
        gb(used),
        gb(total),
        gb((total - used).max(0.0))
    ));
    lines.push(format!(
        "-# 빌드 줄 사용 {} GB · 예약 {} / {} GB · swap {} / {} GB",
        gb(run_mem),
        gb(res_mem),
        gb(budget),
        gb(swap_used),
        gb(swap)
    ));
    if trend.len() > 1 {
        lines.push(format!(
            "-# 최근 {} {}",
            trend_label((trend.len() - 1) as f64 * TREND_SEC),
            spark(trend, total)
        ));
    }
    let core_sum: f64 = cores.iter().map(|&(_, u)| u).sum();
    let core_n = if core_slots > 0 { core_slots } else { cores.len() };
    lines.push(String::new());
    lines.push(format!(
        "**CPU** {} **{}** / {} 코어 사용",
        bar(core_sum, core_n as f64, 20),
        fixed(core_sum, 1),
        core_n
    ));
    lines.push(format!(
        "-# 빌드 줄 사용 {} · 할당 {} / {} 코어 (할당은 예약. 코어가 남으면 넘겨 씀)",
        fixed(run_cpu, 1),
        fixed(res_cpu, 1),
        fixed(cap_cpu, 0)
    ));
    if !cores.is_empty() {
        lines.push(core_grid(&cores, 3));
    }
    if let Some(psi) = snap.get("psi").filter(|v| v.as_obj().map(|o| !o.is_empty()).unwrap_or(false)) {
        lines.push(format!("-# {}", psi_badge(psi, m)));
    }
    if let Some((frac, finish, counted)) = total_progress(snap, now) {
        let eta_desc = match finish {
            Finish::At(t) => format!("예상 완료 <t:{t}:T> (<t:{t}:R>)"),
            Finish::Unknown => "예상 완료 미정".to_string(),
            Finish::Overdue => "예상 시간 초과".to_string(),
        };
        lines.push(String::new());
        lines.push(format!(
            "**전체 진행** {} **{:.0}%** · {eta_desc}",
            bar(frac, 1.0, 20),
            frac * 100.0
        ));
        lines.push(format!(
            "-# 남은 일 {counted}개의 이력 기반 예상 작업량 기준입니다. 새 일이 들어오면 비율이 내려갈 수 있습니다"
        ));
    }
    let outsider = snap.get("outsider").and_then(JVal::as_str).unwrap_or("");
    let n_run = run.len() + usize::from(!outsider.is_empty());
    lines.push(format!("**도는 중 {n_run}**"));
    if !outsider.is_empty() {
        lines.push(format!("🔒 {} · 혼자 돎", escape_text(outsider, repo, max_chars)));
    }
    let shown = run_limit.max(1);
    for r in run.iter().take(shown) {
        let lane = r.get("lane").and_then(JVal::as_str).unwrap_or("");
        let icon = if lane.is_empty() { "▶️" } else { lane_icon(lane) };
        let name = r.get("name").and_then(JVal::as_str).unwrap_or("?");
        let start_desc = match rel_ts(r.get("start").and_then(JVal::as_i64)) {
            Some(ts) => format!("{ts} 시작"),
            None => "시작 시각 미상".to_string(),
        };
        let rused = r.get("used").and_then(JVal::as_f64).unwrap_or(0.0);
        let rmem = r.get("res_mem").and_then(JVal::as_f64).unwrap_or(0.0);
        let rcpu = r.get("res_cpu").and_then(JVal::as_f64).unwrap_or(0.0);
        let cused = r.get("cpu_used").and_then(JVal::as_f64);
        let cused_str = cused.map(|v| fixed(v, 1)).unwrap_or_else(|| "–".to_string());
        let mut entry = format!(
            "{icon} {} · {start_desc}\n{} 메모리 {} / {} GB\n{} CPU {cused_str} / {} 코어",
            escape_text(name, repo, max_chars),
            bar(rused, rmem, 12),
            gb(rused),
            gb(rmem),
            bar(cused.unwrap_or(0.0), rcpu, 12),
            fixed(rcpu, 1)
        );
        if let Some((frac, finish)) = job_progress(r, now) {
            let eta_desc = match finish {
                Finish::At(t) => format!("예상 완료 <t:{t}:R>"),
                Finish::Unknown => "예상 완료 미정".to_string(),
                Finish::Overdue => "예상 시간 초과".to_string(),
            };
            entry.push_str(&format!(
                "\n{} 진행 {:.0}% · {eta_desc}",
                bar(frac, 1.0, 12),
                frac * 100.0
            ));
        }
        lines.push(entry);
    }
    if run.len() > shown {
        lines.push(format!("-# 외 도는 중 {}개", run.len() - shown));
    }
    if run.is_empty() && outsider.is_empty() {
        lines.push("-# 없음".to_string());
    }
    lines.join("\n")
}

/// 추세 구간 이름. 표본 n개의 실제 구간은 (n-1)×TREND_SEC 초이다 (#727).
fn trend_label(sec: f64) -> String {
    if !sec.is_finite() || sec <= 0.0 {
        return "0초".to_string();
    }
    let total = sec as u64;
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    if h > 0 {
        format!("{h}시간 {m}분")
    } else if m > 0 && s > 0 {
        format!("{m}분 {s}초")
    } else if m > 0 {
        format!("{m}분")
    } else {
        format!("{s}초")
    }
}

fn wait_part(snap: &JVal, repo: &str, max_chars: usize, now: f64, limit: Option<usize>) -> String {
    let mut wait: Vec<&JVal> = snap.get("waiting").and_then(JVal::as_arr).unwrap_or(&[]).iter().collect();
    wait.sort_by(|a, b| {
        eta_sort_key(a)
            .partial_cmp(&eta_sort_key(b))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let take_n = limit.unwrap_or(wait.len()).min(wait.len());
    let mut lines = Vec::new();
    for (idx, t) in wait[..take_n].iter().enumerate() {
        let i = idx + 1;
        let name = t.get("name").and_then(JVal::as_str).unwrap_or("?");
        let prio = t.get("prio").and_then(JVal::as_i64).unwrap_or(5);
        let alone = t.get("alone").and_then(JVal::as_bool).unwrap_or(false);
        let mem = t.get("mem").and_then(JVal::as_f64).unwrap_or(0.0);
        let cpu = t.get("cpu").and_then(JVal::as_f64).unwrap_or(0.0);
        let eta_str = match t.get("eta") {
            // `null`은 "지금 시작 가능"(대기열 규약), 숫자면 예상 시각, 그 밖은 망가진 값.
            Some(JVal::Num(e)) if e.is_finite() => match rel_ts(Some(*e as i64)) {
                Some(ts) if *e > now => ts,
                Some(_) => "곧 시작".to_string(),
                None => "예상 없음".to_string(),
            },
            Some(JVal::Num(_)) => "예상 없음".to_string(),
            _ => "곧 시작".to_string(),
        };
        let mem_str = if alone {
            "혼자".to_string()
        } else {
            format!("{} GB · {}코어", gb(mem), fixed(cpu, 1))
        };
        let dur_str = est_dur(t)
            .map(|d| format!(" · 예상 소요 {}", span(d)))
            .unwrap_or_default();
        lines.push(format!(
            "`{i:>2}` {} · p{prio} · {mem_str} · {eta_str}{dur_str}",
            escape_text(name, repo, max_chars)
        ));
    }
    if let Some(lim) = limit {
        if wait.len() > lim {
            lines.push(format!("외 {}개 (Discord 글자 수 상한)", wait.len() - lim));
        }
    }
    if lines.is_empty() {
        "-# 없음".to_string()
    } else {
        lines.join("\n")
    }
}

/// 코드블록(```) 탈출과 제어문자를 차단하고 지정 폭으로 잘라 한 줄을 정리한다.
pub fn sanitize_code_line(raw: &str, max_width: usize) -> String {
    // ESC만 지우면 `[31m` 잔해가 남는다. 공용 함수가 CSI·OSC·DCS·SOS·PM·APC 를 모두 지운다.
    let stripped = strip_ansi(raw);
    let mut clean = String::with_capacity(stripped.len());
    let mut bt_run = 0usize;
    let mut last_space = false;
    for ch in stripped.chars() {
        let c = match ch {
            '\t' | '\n' | '\r' => ' ',
            '\u{2028}' | '\u{2029}' => ' ',
            // 제로폭 문자는 코드블록 안에서도 글자를 숨기는 데 쓰인다
            '\u{200B}'..='\u{200D}' | '\u{FEFF}' => continue,
            c if c.is_control() => continue,
            c => c,
        };
        if c == ' ' && last_space {
            continue;
        }
        last_space = c == ' ';
        if c == '`' {
            // 연속 백틱 3개가 코드블록을 닫지 못하도록 2개 뒤에 제로폭 공백 삽입
            if bt_run >= 2 {
                clean.push('\u{200b}');
                bt_run = 0;
            }
            clean.push('`');
            bt_run += 1;
        } else {
            bt_run = 0;
            clean.push(c);
        }
    }
    let trimmed = clean.trim();
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.len() <= max_width {
        trimmed.to_string()
    } else if max_width <= 1 {
        chars.into_iter().take(max_width).collect()
    } else {
        let mut out: String = chars[..max_width - 1].iter().collect();
        out.push('…');
        out
    }
}

pub fn format_log_block(lines: &[String], max_lines: usize, max_width: usize) -> Option<String> {
    if max_lines == 0 {
        return None;
    }
    let cleaned: Vec<String> = lines
        .iter()
        .map(|l| sanitize_code_line(l, max_width))
        .filter(|l| !l.is_empty())
        .collect();
    if cleaned.is_empty() {
        return None;
    }
    let start = cleaned.len().saturating_sub(max_lines);
    Some(format!("```\n{}\n```", cleaned[start..].join("\n")))
}

fn logs_part(
    snap: &JVal,
    repo: &str,
    max_chars: usize,
    max_lines: usize,
    max_width: usize,
) -> Option<String> {
    if max_lines == 0 {
        return None;
    }
    let run = snap.get("running").and_then(JVal::as_arr).unwrap_or(&[]);
    let mut blocks = Vec::new();
    for r in run {
        let Some(arr) = r.get("log_tail").and_then(JVal::as_arr) else {
            continue;
        };
        let tail: Vec<String> = arr
            .iter()
            .filter_map(JVal::as_str)
            .map(String::from)
            .collect();
        let Some(block) = format_log_block(&tail, max_lines, max_width) else {
            continue;
        };
        let lane = r.get("lane").and_then(JVal::as_str).unwrap_or("");
        let icon = if lane.is_empty() { "▶️" } else { lane_icon(lane) };
        let name = r.get("name").and_then(JVal::as_str).unwrap_or("?");
        blocks.push(format!("**{icon} {}**\n{block}", escape_text(name, repo, max_chars)));
    }
    if blocks.is_empty() {
        None
    } else {
        Some(blocks.join("\n"))
    }
}

fn done_part(
    snap: &JVal,
    repo: &str,
    max_chars: usize,
    log_width: usize,
    done_limit: usize,
) -> String {
    let done = snap.get("done").and_then(JVal::as_arr).unwrap_or(&[]);
    let mut lines = Vec::new();
    let shown = done_limit.max(1);
    for h in done.iter().take(shown) {
        let rc = h.get("rc").and_then(JVal::as_i64).unwrap_or(1);
        let mark = if rc == 0 {
            "✅".to_string()
        } else {
            format!("❌ 종료 코드 {rc} ·")
        };
        let name = h.get("name").and_then(JVal::as_str).unwrap_or("?");
        let dur = h.get("dur").and_then(JVal::as_f64).unwrap_or(0.0);
        let anon = h.get("anon").and_then(JVal::as_f64).unwrap_or(0.0);
        let at = match rel_ts(h.get("at").and_then(JVal::as_i64)) {
            Some(ts) => ts,
            None => "시각 미상".to_string(),
        };
        lines.push(format!(
            "{mark} {} · {} · 최대 {} GB · {at}",
            escape_text(name, repo, max_chars),
            span(dur),
            gb(anon)
        ));
        if rc != 0 && log_width > 0 {
            if let Some(raw_last) = h.get("last_log").and_then(JVal::as_str) {
                let inline = sanitize_code_line(&raw_last.replace('`', "'"), log_width);
                if !inline.is_empty() {
                    lines.push(format!("-# ↳ `{inline}`"));
                }
            }
        }
    }
    if done.len() > shown {
        lines.push(format!("-# 외 최근 끝남 {}개", done.len() - shown));
    }
    lines.push("-# ✅ 는 종료 코드 0 이라는 뜻입니다. 검사 통과 여부는 로그에서 확인합니다".to_string());
    lines.join("\n")
}

/// 러너 종류. 이름이 비어 있는 것은 "아직 모름"이지 GitHub-hosted 가 아니다 (#727).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RunnerKind {
    GitHubHosted,
    SelfHosted,
    Unknown,
}

fn runner_kind(name: &str) -> RunnerKind {
    let n = name.trim();
    if n.is_empty() {
        RunnerKind::Unknown
    } else if n.starts_with("GitHub Actions") || n.starts_with("Hosted Agent") {
        RunnerKind::GitHubHosted
    } else {
        RunnerKind::SelfHosted
    }
}

/// 큐 작업 이름에서 해시로 보이는 토큰만 고른다 (`actions check <sha12>` 형태).
fn queue_sha_tokens(name: &str) -> Vec<&str> {
    name.split_whitespace()
        .filter(|t| (7..=40).contains(&t.len()) && t.chars().all(|c| c.is_ascii_hexdigit()))
        .collect()
}

fn live_console_run_ids(snap: &JVal, active: &[ActionRun]) -> BTreeSet<u64> {
    let mut matched = BTreeSet::new();
    let running = snap.get("running").and_then(JVal::as_arr).unwrap_or(&[]);
    for (wf_name, q_prefix) in [
        ("server-check", "actions check"),
        ("corpus-build", "actions corpus"),
    ] {
        let live_names: Vec<&str> = running
            .iter()
            .filter_map(|r| {
                let name = r.get("name").and_then(JVal::as_str)?;
                let has_tail = r
                    .get("log_tail")
                    .and_then(JVal::as_arr)
                    .map(|a| !a.is_empty())
                    .unwrap_or(false);
                (has_tail && name.starts_with(q_prefix)).then_some(name)
            })
            .collect();
        if live_names.is_empty() {
            continue;
        }
        let tokens: Vec<&str> = live_names.iter().flat_map(|n| queue_sha_tokens(n)).collect();
        let mut matched_count = 0usize;
        let mut unmatched: Vec<(i64, u64)> = Vec::new();
        for run in active {
            if run.name != wf_name {
                continue;
            }
            let self_hosted_start = run
                .jobs
                .iter()
                .filter(|j| {
                    j.status == "in_progress" && runner_kind(&j.runner_name) == RunnerKind::SelfHosted
                })
                .filter_map(|j| j.started_at.or(run.created_at))
                .min();
            let Some(ts) = self_hosted_start else {
                continue;
            };
            // 1차: 큐 작업 이름의 해시 토큰이 실행의 head_sha 접두사일 때만 연결한다.
            // 이름 어딘가에 우연히 같은 글자가 있다고 붙이지 않는다 (#727).
            if matched_count < live_names.len() && tokens.iter().any(|t| run.head_sha.starts_with(t)) {
                matched.insert(run.id);
                matched_count += 1;
            } else {
                unmatched.push((ts, run.id));
            }
        }
        // 2차: PR merge commit 처럼 해시가 달라 후보가 하나뿐일 때만 FIFO 로 연결한다.
        // 후보가 둘 이상이면 어느 실행인지 가릴 근거가 없으므로 표시하지 않는다 (#727).
        let remaining = live_names.len().saturating_sub(matched_count);
        if remaining == 1 && unmatched.len() == 1 {
            matched.insert(unmatched[0].1);
        }
    }
    matched
}

fn safe_md_link(label: &str, url: &str) -> String {
    if url.starts_with("https://github.com/")
        && !url.chars().any(|c| c.is_whitespace() || c == ')' || c == '<' || c == '>')
    {
        format!("[{label}]({url})")
    } else {
        label.to_string()
    }
}

fn format_active_job_line(has_live_console: bool, job: &ActionJob, step_max: usize) -> String {
    let jname = escape_text(&job.name, "", 32);
    if job.status != "in_progress" {
        return format!("• ⏳ **{jname}** · 러너 대기 중");
    }
    let total_steps = job.steps.len();
    let cur_idx = job.steps.iter().position(|s| s.status == "in_progress");
    let cur_step = cur_idx.and_then(|i| job.steps.get(i));
    // 이전 단계는 "성공"만 인정한다. 실패로 끝난 단계를 ✅ 로 보여 주면 실패가 사라진다 (#727).
    let ok_step = |s: &&klaw_ops::actions::ActionStep| {
        s.status == "completed" && s.conclusion == "success" && !s.name.is_empty()
    };
    let prev_step = match cur_idx {
        Some(i) => job.steps[..i].iter().rev().find(ok_step),
        None => job.steps.iter().rev().find(ok_step),
    };
    let cur_pos = cur_idx.map(|i| i + 1);

    let progress = match (cur_pos, total_steps) {
        (Some(p), t) if t > 0 => format!(" ({p}/{t})"),
        _ => String::new(),
    };
    let step_desc = match (prev_step, cur_step) {
        (Some(prev), Some(cur)) if prev.name != cur.name => format!(
            "✅ {} → ▶️ {}",
            escape_text(&prev.name, "", step_max.min(24)),
            escape_text(&cur.name, "", step_max)
        ),
        (_, Some(cur)) => format!("▶️ {}", escape_text(&cur.name, "", step_max)),
        (Some(prev), None) => format!("✅ {}", escape_text(&prev.name, "", step_max)),
        (None, None) => "시작 중".to_string(),
    };
    let ts_part = cur_step
        .and_then(|s| s.started_at)
        .or(job.started_at)
        .and_then(|t| rel_ts(Some(t)))
        .map(|ts| format!(" · {ts}"))
        .unwrap_or_default();
    let console_note =
        if has_live_console && runner_kind(&job.runner_name) == RunnerKind::SelfHosted {
            " · 콘솔 로그 위 표시"
        } else {
            ""
        };
    format!("• 🔄 **{jname}**{progress} · {step_desc}{ts_part}{console_note}")
}

fn format_failed_job_lines(
    job: &ActionJob,
    fail_log_lines: usize,
    log_width: usize,
    step_max: usize,
) -> Vec<String> {
    let mut out = Vec::new();
    let jname = escape_text(&job.name, "", 32);
    let failed_step = job
        .steps
        .iter()
        .find(|s| matches!(s.conclusion.as_str(), "failure" | "timed_out"));
    if let Some(st) = failed_step {
        out.push(format!(
            "• ❌ **{jname}** · 실패: {}",
            escape_text(&st.name, "", step_max)
        ));
    } else if job.log_tail.is_empty() {
        out.push(format!("• ❌ **{jname}** · 로그 없음 (러너 중단/미업로드)"));
    } else {
        out.push(format!("• ❌ **{jname}**"));
    }
    if fail_log_lines > 0 {
        if let Some(block) = format_log_block(&job.log_tail, fail_log_lines, log_width) {
            out.push(block);
        }
    }
    out
}

fn actions_part(
    snap: &JVal,
    actions: &ActionsSnap,
    max_runs: usize,
    fail_log_lines: usize,
    log_width: usize,
    step_max: usize,
) -> Option<(String, u32, String)> {
    if actions.is_empty() || max_runs == 0 {
        return None;
    }
    let in_prog = actions.active.iter().filter(|r| r.status == "in_progress").count();
    let queued = actions.active.iter().filter(|r| r.status != "in_progress").count();
    let failed_n = actions.failed.len();
    let has_active_fail = actions.active.iter().any(|r| {
        r.jobs
            .iter()
            .any(|j| matches!(j.conclusion.as_str(), "failure" | "timed_out"))
    });
    let title = if !actions.active.is_empty() {
        let mut t = format!("⚙️ GitHub Actions · 도는 중 {in_prog} · 대기 {queued}");
        if failed_n > 0 {
            t.push_str(&format!(" · 최근 실패 {failed_n}"));
        }
        t
    } else {
        format!("⚙️ GitHub Actions · 최근 실패 {failed_n}")
    };
    let color = if has_active_fail || (actions.active.is_empty() && failed_n > 0) {
        RED
    } else if in_prog > 0 {
        BLUE
    } else {
        YELLOW
    };

    let live_runs = live_console_run_ids(snap, &actions.active);
    let mut lines = Vec::new();
    let mut has_gh_hosted_running = false;
    for run in actions.active.iter().take(max_runs) {
        let icon = if run.status == "in_progress" { "🔄" } else { "⏳" };
        let wname = escape_text(&run.name, "", 28);
        let label = safe_md_link(&format!("**{wname}**"), &run.html_url);
        let branch = if run.head_branch.is_empty() {
            String::new()
        } else {
            format!(" · `{}`", sanitize_code_line(&run.head_branch.replace('`', "'"), 32))
        };
        let sha = if run.head_sha.is_empty() {
            String::new()
        } else {
            format!(" (`{}`)", sanitize_code_line(&run.head_sha, 12))
        };
        let total_j = run.jobs.len();
        let ok_j = run
            .jobs
            .iter()
            .filter(|j| j.status == "completed" && j.conclusion == "success")
            .count();
        let job_sum = if total_j > 1 {
            format!(" · ✅ {ok_j}/{total_j}")
        } else {
            String::new()
        };
        let wait_ts = if run.status != "in_progress" {
            rel_ts(run.created_at).map(|t| format!(" · {t}")).unwrap_or_default()
        } else {
            String::new()
        };
        lines.push(format!("{icon} {label}{branch}{sha}{job_sum}{wait_ts}"));

        let has_live_console = live_runs.contains(&run.id);
        let mut shown_jobs = 0usize;
        for job in &run.jobs {
            if matches!(
                job.status.as_str(),
                "in_progress" | "queued" | "waiting" | "pending" | "requested"
            ) {
                if job.status == "in_progress" && runner_kind(&job.runner_name) == RunnerKind::GitHubHosted
                {
                    has_gh_hosted_running = true;
                }
                if shown_jobs < 4 {
                    lines.push(format_active_job_line(has_live_console, job, step_max));
                    shown_jobs += 1;
                }
            } else if matches!(job.conclusion.as_str(), "failure" | "timed_out") && shown_jobs < 4 {
                lines.extend(format_failed_job_lines(job, fail_log_lines, log_width, step_max));
                shown_jobs += 1;
            }
        }
        let hidden_active = run
            .jobs
            .iter()
            .filter(|j| {
                matches!(
                    j.status.as_str(),
                    "in_progress" | "queued" | "waiting" | "pending" | "requested"
                ) || matches!(j.conclusion.as_str(), "failure" | "timed_out")
            })
            .count()
            .saturating_sub(shown_jobs);
        if hidden_active > 0 {
            lines.push(format!("-# 외 활성/실패 job {hidden_active}개"));
        }
    }
    if actions.active.len() > max_runs {
        lines.push(format!("-# 외 진행 중 워크플로 {}개", actions.active.len() - max_runs));
    }

    // 실패 실행도 보여 준 만큼만 세지 않고, 나머지가 있으면 숨기지 않고 알린다 (#727).
    for run in actions.failed.iter().take(FAILED_RUNS_MAX) {
        let wname = escape_text(&run.name, "", 28);
        let label = safe_md_link(&format!("**{wname}**"), &run.html_url);
        let branch = if run.head_branch.is_empty() {
            String::new()
        } else {
            format!(" · `{}`", sanitize_code_line(&run.head_branch.replace('`', "'"), 32))
        };
        let sha = if run.head_sha.is_empty() {
            String::new()
        } else {
            format!(" (`{}`)", sanitize_code_line(&run.head_sha, 12))
        };
        let at = run
            .updated_at
            .or(run.created_at)
            .and_then(|t| rel_ts(Some(t)))
            .map(|t| format!(" · {t}"))
            .unwrap_or_default();
        lines.push(format!("❌ {label}{branch}{sha}{at}"));
        let failed_jobs: Vec<&ActionJob> = run
            .jobs
            .iter()
            .filter(|j| matches!(j.conclusion.as_str(), "failure" | "timed_out"))
            .take(2)
            .collect();
        if failed_jobs.is_empty() {
            lines.push("• ❌ 실패 job 세부 정보 없음".to_string());
        } else {
            for job in failed_jobs {
                lines.extend(format_failed_job_lines(job, fail_log_lines, log_width, step_max));
            }
        }
    }
    if failed_n > FAILED_RUNS_MAX {
        lines.push(format!("-# 외 최근 실패 {}개", failed_n - FAILED_RUNS_MAX));
    }

    if has_gh_hosted_running {
        lines.push("-# GitHub-hosted 작업은 단계별 진행을 표시하고, 실패 시 오류 로그를 자동 수집합니다".to_string());
    }
    Some((title, color, lines.join("\n")))
}

pub fn render_view(snap: &JVal, repo: &str, now: f64, trend: &[f64]) -> Vec<(String, u32, String)> {
    render_view_with_opts(snap, repo, now, trend, DEFAULT_LOG_LINES, DEFAULT_LOG_WIDTH)
}

pub fn render_view_with_opts(
    snap: &JVal,
    repo: &str,
    now: f64,
    trend: &[f64],
    log_lines: usize,
    log_width: usize,
) -> Vec<(String, u32, String)> {
    render_view_full(snap, repo, now, trend, log_lines, log_width, None)
}

#[derive(Clone, Copy)]
struct ViewLimits<'a> {
    link: &'a str,
    name_size: usize,
    wait_limit: Option<usize>,
    log_lines: usize,
    log_width: usize,
    act_runs: usize,
    act_fail_lines: usize,
    act_step: usize,
    run_limit: usize,
    done_limit: usize,
}

pub fn render_view_full(
    snap: &JVal,
    repo: &str,
    now: f64,
    trend: &[f64],
    log_lines: usize,
    log_width: usize,
    actions: Option<&ActionsSnap>,
) -> Vec<(String, u32, String)> {
    let run = snap.get("running").and_then(JVal::as_arr).unwrap_or(&[]);
    let wait = snap.get("waiting").and_then(JVal::as_arr).unwrap_or(&[]);
    let done = snap.get("done").and_then(JVal::as_arr).unwrap_or(&[]);
    let outsider = snap.get("outsider").and_then(JVal::as_str).unwrap_or("");
    let n = run.len() + usize::from(!outsider.is_empty());
    let w = wait.len();
    let m = snap.get("mem");
    let used = m.and_then(|x| x.get("used")).and_then(JVal::as_f64).unwrap_or(0.0);
    let total = m.and_then(|x| x.get("total")).and_then(JVal::as_f64).unwrap_or(1.0).max(1.0);
    let (cores, core_slots) = read_cores(snap);
    let cpu_slots = if core_slots > 0 { core_slots } else { cores.len() };
    let cpu_sum: f64 = cores.iter().map(|&(_, u)| u).sum();
    let cpu_pct = if cpu_slots == 0 {
        0.0
    } else {
        100.0 * cpu_sum / cpu_slots as f64
    };
    let has_bypass = run.iter().any(|r| r.get("lane").and_then(JVal::as_str) == Some("bypass"));
    let psi_high = snap.get("psi").map(|p| psi_state(p, m).0 == "pressure").unwrap_or(false);
    let paused = !snap.get("paused").and_then(JVal::as_str).unwrap_or("").is_empty();
    // 사용량이 전체보다 큰 값(스냅샷 오염)도 100% 를 넘겨 표시하지 않고,
    // 유한하지 않은 값은 숫자로 위장하지 않는다 (#727).
    let mem_pct = if !used.is_finite() {
        "–".to_string()
    } else if total > 0.0 {
        format!(
            "{}",
            (100.0 * used.max(0.0) / total).round().clamp(0.0, 100.0) as u64
        )
    } else {
        "0".to_string()
    };
    let title = format!(
        "🏗️ 빌드 줄 · 도는 중 {n} · 기다리는 중 {w} · 메모리 {mem_pct}% · CPU {:.0}%{}",
        if cpu_pct.is_finite() { cpu_pct } else { 0.0 },
        if has_bypass { " · ⚡BYPASS" } else { "" }
    );
    let color = if psi_high {
        RED
    } else if has_bypass {
        PURPLE
    } else if paused || used > 0.9 * total {
        YELLOW
    } else if n > 0 {
        BLUE
    } else {
        GREEN
    };

    let narrow_width = log_width.min(64);
    let act_fail_default = log_lines.min(4);
    // 긴 "도는 중"·"최근 끝남" 목록도 줄인다. 예전에는 이 목록에 상한이 없어, 목록만 길어도
    // 모든 축소 단계가 실패해 현황판 전체가 한 줄 안내로 바뀌었다 (#727).
    let mut tries: Vec<ViewLimits> = vec![
        ViewLimits {
            link: repo,
            name_size: 60,
            wait_limit: None,
            log_lines,
            log_width,
            act_runs: 6,
            act_fail_lines: act_fail_default,
            act_step: 42,
            run_limit: DEFAULT_RUN_LIST,
            done_limit: DEFAULT_DONE_LIST,
        },
        ViewLimits {
            link: "",
            name_size: 60,
            wait_limit: None,
            log_lines,
            log_width,
            act_runs: 6,
            act_fail_lines: act_fail_default,
            act_step: 42,
            run_limit: DEFAULT_RUN_LIST,
            done_limit: DEFAULT_DONE_LIST,
        },
    ];
    if log_lines > 3 {
        tries.push(ViewLimits {
            link: "",
            name_size: 60,
            wait_limit: None,
            log_lines: 3,
            log_width,
            act_runs: 5,
            act_fail_lines: 3,
            act_step: 36,
            run_limit: 6,
            done_limit: 5,
        });
    }
    if log_lines > 2 {
        tries.push(ViewLimits {
            link: "",
            name_size: 48,
            wait_limit: None,
            log_lines: 2,
            log_width: narrow_width,
            act_runs: 4,
            act_fail_lines: 2,
            act_step: 30,
            run_limit: 5,
            done_limit: 4,
        });
    }
    if log_lines >= 1 {
        tries.push(ViewLimits {
            link: "",
            name_size: 32,
            wait_limit: None,
            log_lines: 1,
            log_width: narrow_width,
            act_runs: 3,
            act_fail_lines: 1,
            act_step: 26,
            run_limit: 4,
            done_limit: 3,
        });
        tries.push(ViewLimits {
            link: "",
            name_size: 18,
            wait_limit: None,
            log_lines: 1,
            log_width: 48,
            act_runs: 2,
            act_fail_lines: 0,
            act_step: 22,
            run_limit: 3,
            done_limit: 2,
        });
    }
    // Actions 임베드만 유지하거나 접어 핵심 빌드 줄을 보호하는 폴백 단계
    tries.push(ViewLimits {
        link: "",
        name_size: 32,
        wait_limit: None,
        log_lines: 0,
        log_width: 0,
        act_runs: 3,
        act_fail_lines: 0,
        act_step: 24,
        run_limit: 3,
        done_limit: 2,
    });
    tries.push(ViewLimits {
        link: "",
        name_size: 32,
        wait_limit: None,
        log_lines: 0,
        log_width: 0,
        act_runs: 0,
        act_fail_lines: 0,
        act_step: 0,
        run_limit: 2,
        done_limit: 2,
    });
    tries.push(ViewLimits {
        link: "",
        name_size: 18,
        wait_limit: None,
        log_lines: 0,
        log_width: 0,
        act_runs: 0,
        act_fail_lines: 0,
        act_step: 0,
        run_limit: 1,
        done_limit: 1,
    });
    let mut k = w.min(40);
    loop {
        tries.push(ViewLimits {
            link: "",
            name_size: 18,
            wait_limit: Some(k),
            log_lines: 0,
            log_width: 0,
            act_runs: 0,
            act_fail_lines: 0,
            act_step: 0,
            run_limit: 1,
            done_limit: 1,
        });
        if k == 0 {
            break;
        }
        k = k.saturating_sub(5);
    }
    for lim in tries {
        let mut out = vec![(
            title.clone(),
            color,
            head_part(snap, lim.link, trend, lim.name_size, lim.run_limit, now),
        )];
        if let Some(log_desc) = logs_part(snap, lim.link, lim.name_size, lim.log_lines, lim.log_width) {
            out.push(("📜 실행 중 빌드 로그".to_string(), color, log_desc));
        }
        if let Some(act) = actions {
            if let Some(part) = actions_part(
                snap,
                act,
                lim.act_runs,
                lim.act_fail_lines,
                lim.log_width.max(48),
                lim.act_step,
            ) {
                out.push(part);
            }
        }
        out.push((
            format!("⏳ 기다리는 중 {w} · 예상 시작 순"),
            color,
            wait_part(snap, lim.link, lim.name_size, now, lim.wait_limit),
        ));
        if !done.is_empty() {
            out.push((
                "🏁 최근 끝남".to_string(),
                color,
                done_part(snap, lim.link, lim.name_size, lim.log_width, lim.done_limit),
            ));
        }
        let all_fit = out.iter().all(|(_, _, d)| d.chars().count() <= EMBED_MAX);
        let total_chars: usize = out.iter().map(|(t, _, d)| t.chars().count() + d.chars().count()).sum();
        if all_fit && total_chars <= TOTAL_MAX {
            return out;
        }
    }
    vec![(
        title,
        color,
        "표시할 내용이 너무 깁니다. 서버에서 klaw-queue --status 로 확인하세요".to_string(),
    )]
}

/// `klaw-queue --status --json`을 시간·출력 상한 안에서 실행한다 (#727).
fn run_queue_status(qbin: &str) -> Result<String, String> {
    let timeout_ms: u64 = env::var("KLAW_QUEUE_TIMEOUT_MS")
        .ok()
        .and_then(|s| s.trim().parse().ok())
        .filter(|&v| v > 0)
        .unwrap_or(QUEUE_TIMEOUT_MS);
    let mut child = Command::new(qbin)
        .args(["--status", "--json"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("{qbin} 실행 실패: {e}"))?;
    let (tx, rx) = mpsc::channel();
    if let Some(out) = child.stdout.take() {
        thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = out.take((QUEUE_MAX_OUTPUT + 1) as u64).read_to_end(&mut buf);
            let _ = tx.send(buf);
        });
    }
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    loop {
        match child.try_wait() {
            Ok(Some(st)) => {
                let bytes = rx.recv_timeout(Duration::from_millis(500)).unwrap_or_default();
                if bytes.len() > QUEUE_MAX_OUTPUT {
                    return Err("klaw-queue 출력이 상한을 넘음".to_string());
                }
                if !st.success() {
                    return Err(format!("klaw-queue --status --json 종료 코드 {st}"));
                }
                return Ok(String::from_utf8_lossy(&bytes).into_owned());
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    // 상한을 넘겨 쓰는 자식은 읽는 쪽이 먼저 멈춰 파이프가 차고, 시간 초과로 보인다.
                    let bytes = rx.recv_timeout(Duration::from_millis(300)).unwrap_or_default();
                    if bytes.len() > QUEUE_MAX_OUTPUT {
                        return Err("klaw-queue 출력이 상한을 넘음".to_string());
                    }
                    return Err(format!("klaw-queue --status --json 시간 초과 ({timeout_ms}ms)"));
                }
                thread::sleep(Duration::from_millis(20));
            }
            Err(e) => {
                let _ = child.kill();
                return Err(format!("klaw-queue 상태 대기 실패: {e}"));
            }
        }
    }
}

/// 스냅샷이 현황판이 기대는 모양인지 확인한다 (#727). 형식이 깨진 값을 빈 큐로 그리면
/// "도는 중 0건"인 것처럼 게시되므로, 실패로 보고 이전 화면을 유지한다.
fn validate_snapshot(data: &JVal) -> Result<(), String> {
    let obj = data.as_obj().ok_or("JSON 객체가 아님")?;
    let mem = obj.get("mem").ok_or("mem 이 없음")?.as_obj().ok_or("mem 이 객체가 아님")?;
    let total = mem.get("total").and_then(JVal::as_f64).ok_or("mem.total 이 숫자가 아님")?;
    if !(total.is_finite() && total > 0.0) {
        return Err("mem.total 이 양수가 아님".to_string());
    }
    if mem.get("used").and_then(JVal::as_f64).filter(|v| v.is_finite()).is_none() {
        return Err("mem.used 가 숫자가 아님".to_string());
    }
    for key in ["running", "waiting", "done"] {
        if obj.get(key).and_then(JVal::as_arr).is_none() {
            return Err(format!("{key} 가 배열이 아님"));
        }
    }
    Ok(())
}

fn snapshot(cpu: &mut CpuTracker) -> Option<JVal> {
    let qbin = env::var("KLAW_QUEUE").unwrap_or_else(|_| "klaw-queue".to_string());
    let text = match run_queue_status(&qbin) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("klaw-queue-board: {e}");
            return None;
        }
    };
    let mut data = match parse_json(text.trim()) {
        Some(v) => v,
        None => {
            eprintln!("klaw-queue-board: 스냅샷 JSON 을 읽지 못함 ({}바이트)", text.len());
            return None;
        }
    };
    if let Err(e) = validate_snapshot(&data) {
        eprintln!("klaw-queue-board: 스냅샷 형식이 깨짐: {e}");
        return None;
    }
    apply_job_cpu(&mut data, cpu, now_unix());
    let cores = cpu.usage(CpuTracker::read_proc_stat());
    if let Some(obj) = data.as_obj_mut() {
        obj.insert(
            "cores".to_string(),
            JVal::Arr(cores.iter().map(|&(_, u)| JVal::Num(u)).collect()),
        );
        obj.insert(
            "core_ids".to_string(),
            JVal::Arr(cores.iter().map(|&(i, _)| JVal::Num(i as f64)).collect()),
        );
    }
    Some(data)
}

fn valid_snowflake(mid: &str) -> bool {
    !mid.is_empty()
        && mid.len() <= 20
        && mid.chars().all(|c| c.is_ascii_digit())
        && mid.parse::<u64>().map(|v| v > 0).unwrap_or(false)
}

/// 메시지 id(Discord 눈금)가 가리키는 시각. 숫자가 아니면 `None` (#727).
fn sent_at(mid: &str) -> Option<f64> {
    if !valid_snowflake(mid) {
        return None;
    }
    let id: u64 = mid.parse().ok()?;
    let ms = (id >> 22) + 1_420_070_400_000;
    let ts = ms as f64 / 1000.0;
    (ts >= TS_MIN as f64).then_some(ts)
}

fn body_json(embeds: &[String], pin: bool) -> String {
    if pin {
        format!(
            "{{\"content\":\"\",\"embeds\":[{}],\"allowed_mentions\":{{\"parse\":[]}},\"flags\":4096}}",
            embeds.join(",")
        )
    } else {
        format!(
            "{{\"content\":\"\",\"embeds\":[{}],\"allowed_mentions\":{{\"parse\":[]}}}}",
            embeds.join(",")
        )
    }
}

fn state_str(st: &BTreeMap<String, JVal>, key: &str) -> Option<String> {
    st.get(key)
        .and_then(JVal::as_str)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn state_backup_path(path: &Path) -> PathBuf {
    let mut s = path.as_os_str().to_os_string();
    s.push(".bak");
    PathBuf::from(s)
}

fn save_state(path: &Path, st: &BTreeMap<String, JVal>) -> Result<(), String> {
    let body = JVal::Obj(st.clone()).to_json();
    write_atomic(path, &body).map_err(|e| format!("상태 파일 쓰기 실패: {e}"))?;
    // 손상 복구용 사본. 실패해도 본 상태는 이미 저장됐으므로 치명적이지 않다.
    let _ = write_atomic(&state_backup_path(path), &body);
    Ok(())
}

/// 상태 파일을 읽는다. 손상됐으면 `.bak` 사본으로 되살리고, 그것도 없으면 빈 상태로 시작한다.
/// 손상 파일은 지우지 않고 옆에 사본을 남긴다 (#727).
fn load_state(path: &Path) -> (BTreeMap<String, JVal>, Option<String>) {
    let read_obj = |p: &Path| -> Option<BTreeMap<String, JVal>> {
        let text = fs::read_to_string(p).ok()?;
        parse_json(&text)?.as_obj().cloned()
    };
    if let Some(m) = read_obj(path) {
        return (m, None);
    }
    if !path.exists() {
        return (BTreeMap::new(), None);
    }
    let mut note = format!("상태 파일이 손상됨: {}", path.display());
    if let Some(m) = read_obj(&state_backup_path(path)) {
        note.push_str(" · 백업 사본으로 복구");
        return (m, Some(note));
    }
    let copy = {
        let mut s = path.as_os_str().to_os_string();
        s.push(format!(".corrupt-{}", now_unix() as i64));
        PathBuf::from(s)
    };
    if fs::copy(path, &copy).is_ok() {
        note.push_str(&format!(" · 사본: {}", copy.display()));
    }
    note.push_str(" · 옛 메시지는 id 를 몰라 지우지 못함");
    (BTreeMap::new(), Some(note))
}

fn publish(
    client: &DiscordClient,
    cfg: &BTreeMap<String, String>,
    st: &mut BTreeMap<String, JVal>,
    state_path: &Path,
    parts: &[(String, u32, String)],
    foot: &str,
) -> Result<(), String> {
    let ts = utc_iso8601(now_unix() as i64);
    let mut embeds = Vec::new();
    for (idx, (t, c, d)) in parts.iter().enumerate() {
        let safe_t: String = t.chars().take(256).collect();
        if idx + 1 == parts.len() {
            embeds.push(format!(
                "{{\"title\":{},\"color\":{c},\"description\":{},\"footer\":{{\"text\":{}}},\"timestamp\":{}}}",
                json_escape(&safe_t),
                json_escape(d),
                json_escape(foot),
                json_escape(&ts)
            ));
        } else {
            embeds.push(format!(
                "{{\"title\":{},\"color\":{c},\"description\":{}}}",
                json_escape(&safe_t),
                json_escape(d)
            ));
        }
    }

    let chan_name = cfg
        .get("CHANNEL")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .unwrap_or("build-queue")
        .to_string();
    // 설정의 채널이 바뀌면 상태에 적힌 옛 채널 메시지를 고치지 않고 새 채널에 새 메시지를 만든다 (#727).
    let cached_chan = state_str(st, "chan");
    let cached_cid = state_str(st, "channel");
    let target_cid = match (&cached_chan, &cached_cid) {
        (Some(name), Some(cid)) if name == &chan_name => cid.clone(),
        _ => client.find_channel_id(&chan_name)?,
    };
    let old_mid = state_str(st, "mid").filter(|m| valid_snowflake(m));
    let same_channel = cached_cid.as_deref() == Some(target_cid.as_str());
    if let (Some(mid), true) = (old_mid.as_deref(), same_channel) {
        if let Some(sent) = sent_at(mid) {
            if now_unix() - sent < ROTATE {
                let body = body_json(&embeds, false);
                match client.call("PATCH", &format!("/channels/{target_cid}/messages/{mid}"), Some(&body)) {
                    Ok(_) => {
                        // 채널 이름을 처음 확인했거나 지난 수정이 실패했던 경우에만 상태를 고친다.
                        // (이름을 안 적어 두면 매 주기마다 채널 조회를 다시 한다.)
                        let patch_fail = st.get("patch_fail").and_then(JVal::as_u64).unwrap_or(0);
                        if cached_chan.is_none() || patch_fail != 0 {
                            st.insert("channel".to_string(), JVal::Str(target_cid.clone()));
                            st.insert("chan".to_string(), JVal::Str(chan_name.clone()));
                            st.insert("patch_fail".to_string(), JVal::Num(0.0));
                            let _ = save_state(state_path, st);
                        }
                        return Ok(());
                    }
                    Err(e) if e.contains("HTTP 404") => {}
                    Err(e) => {
                        // 404 가 아닌 오류로 계속 실패하면 새 메시지를 만들어 현황판이 멈추지 않게 한다 (#727).
                        let fails = st.get("patch_fail").and_then(JVal::as_u64).unwrap_or(0) + 1;
                        st.insert("patch_fail".to_string(), JVal::Num(fails as f64));
                        if fails < PATCH_FAIL_LIMIT {
                            // 재시작해도 횟수를 이어 갈 수 있게 남긴다(실패 시에만 쓰므로 드물다).
                            let _ = save_state(state_path, st);
                            return Err(format!("기존 메시지 수정 실패({fails}/{PATCH_FAIL_LIMIT}): {e}"));
                        }
                        eprintln!(
                            "klaw-queue-board: 기존 메시지를 고칠 수 없어 새 메시지를 만듭니다: {e}"
                        );
                    }
                }
            }
        }
    }

    let post_body = body_json(&embeds, true);
    let resp = client.call("POST", &format!("/channels/{target_cid}/messages"), Some(&post_body))?;
    let new_mid = resp
        .get("id")
        .and_then(JVal::as_str)
        .map(String::from)
        .filter(|m| valid_snowflake(m))
        .ok_or_else(|| "게시 응답에 메시지 id 가 없음".to_string())?;
    // 상태를 먼저 남기고 옛 메시지를 지운다. 중간에 죽어도 새 메시지가 하나 더 생기지 않게.
    st.insert("channel".to_string(), JVal::Str(target_cid.clone()));
    st.insert("chan".to_string(), JVal::Str(chan_name));
    st.insert("mid".to_string(), JVal::Str(new_mid.clone()));
    st.insert("patch_fail".to_string(), JVal::Num(0.0));
    save_state(state_path, st)?;
    if let Some(old) = old_mid {
        if old != new_mid {
            let old_cid = cached_cid.unwrap_or_else(|| target_cid.clone());
            let _ = client.call("DELETE", &format!("/channels/{old_cid}/messages/{old}"), None);
        }
    }
    Ok(())
}

fn cfg_opt(cfg: &BTreeMap<String, String>, key: &str) -> Option<String> {
    cfg.get(key)
        .cloned()
        .or_else(|| env::var(key).ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// 참·거짓 설정. 끄는 값 철자를 넓히고, 해석할 수 없는 값은 침묵하지 않고 알린 뒤 기본값을 쓴다 (#727).
fn cfg_bool(cfg: &BTreeMap<String, String>, key: &str, default: bool) -> bool {
    let Some(v) = cfg_opt(cfg, key) else {
        return default;
    };
    match v.to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" | "y" | "t" => true,
        "0" | "false" | "no" | "off" | "n" | "f" | "disabled" | "disable" => false,
        other => {
            eprintln!(
                "klaw-queue-board: {key}={other:?} 를 참·거짓으로 해석할 수 없어 기본값({default})을 씁니다"
            );
            default
        }
    }
}

fn cfg_usize(cfg: &BTreeMap<String, String>, key: &str, default: usize, min: usize, max: usize) -> usize {
    let Some(raw) = cfg_opt(cfg, key) else {
        return default;
    };
    match raw.parse::<usize>() {
        Ok(v) if (min..=max).contains(&v) => v,
        Ok(v) => {
            let c = v.clamp(min, max);
            eprintln!("klaw-queue-board: {key}={v} 가 범위({min}~{max})를 벗어나 {c} 로 맞춥니다");
            c
        }
        Err(_) => {
            eprintln!(
                "klaw-queue-board: {key}={raw:?} 가 숫자가 아니어서 기본값 {default} 를 씁니다"
            );
            default
        }
    }
}

fn cfg_u64(cfg: &BTreeMap<String, String>, key: &str, default: u64, min: u64, max: u64) -> u64 {
    let Some(raw) = cfg_opt(cfg, key) else {
        return default;
    };
    match raw.parse::<u64>() {
        Ok(v) if (min..=max).contains(&v) => v,
        Ok(v) => {
            let c = v.clamp(min, max);
            eprintln!("klaw-queue-board: {key}={v} 가 범위({min}~{max})를 벗어나 {c} 로 맞춥니다");
            c
        }
        Err(_) => {
            eprintln!(
                "klaw-queue-board: {key}={raw:?} 가 숫자가 아니어서 기본값 {default} 를 씁니다"
            );
            default
        }
    }
}

/// argv 를 UTF-8 로 읽는다. 비UTF-8 인자는 패닉(101)이 아니라 사용법 오류(2)다 (#904).
fn args_utf8() -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    for a in env::args_os().skip(1) {
        match a.into_string() {
            Ok(s) => out.push(s),
            Err(os) => return Err(format!("klaw-queue-board: 인자가 UTF-8 이 아닙니다: {}", os.to_string_lossy())),
        }
    }
    Ok(out)
}

fn main() {
    let args = match args_utf8() {
        Ok(a) => a,
        Err(msg) => {
            eprintln!("{msg}");
            eprintln!("{USAGE}");
            std::process::exit(2);
        }
    };
    let mut print_only = false;
    let mut want_help = false;
    for a in &args {
        match a.as_str() {
            "--print" => print_only = true,
            "--help" | "-h" => want_help = true,
            other => {
                // 오타로 쓴 인자가 데몬 실행으로 이어지지 않게 한다 (#727).
                // `--help` 가 먼저 와도 뒤의 오타를 보지 않고 지나치지 않는다(#904).
                eprintln!("klaw-queue-board: 알 수 없는 인자 {other:?}\n{USAGE}");
                std::process::exit(2);
            }
        }
    }
    if want_help {
        use std::io::Write;
        let stdout = std::io::stdout();
        let mut w = stdout.lock();
        let _ = w.write_all(USAGE.as_bytes());
        let _ = w.flush();
        return;
    }

    let cfg_dir = home_dir().join(".config/klaw");
    let mut cfg = read_env_file(&cfg_dir.join("health.env"));
    cfg.remove("CHANNEL");
    cfg.extend(read_env_file(&cfg_dir.join("queue-board.env")));
    let repo_raw = cfg_opt(&cfg, "REPO").unwrap_or_default();
    let repo = if repo_raw.is_empty() {
        String::new()
    } else if is_valid_repo(&repo_raw) {
        repo_raw
    } else {
        let shown: String = repo_raw.chars().take(80).collect();
        eprintln!("klaw-queue-board: REPO={shown:?} 가 owner/repo 형식이 아니어서 이슈 링크를 만들지 않습니다");
        String::new()
    };
    let log_lines = cfg_usize(&cfg, "LOG_LINES", DEFAULT_LOG_LINES, 0, MAX_LOG_LINES);
    let log_width = cfg_usize(&cfg, "LOG_WIDTH", DEFAULT_LOG_WIDTH, 20, MAX_LOG_WIDTH);
    let actions_enabled = cfg_bool(&cfg, "ACTIONS_LOGS", true);
    let actions_repo = cfg_opt(&cfg, "ACTIONS_REPO").unwrap_or_else(|| repo.clone());
    let actions_poll_sec = cfg_u64(
        &cfg,
        "ACTIONS_POLL_SEC",
        DEFAULT_ACTIONS_POLL_SEC,
        15,
        MAX_ACTIONS_POLL_SEC,
    );
    let actions_fail_hours = cfg_u64(
        &cfg,
        "ACTIONS_FAIL_HOURS",
        DEFAULT_ACTIONS_FAIL_HOURS,
        0,
        MAX_ACTIONS_FAIL_HOURS,
    );
    let gh_bin = cfg_opt(&cfg, "GH_BIN").unwrap_or_else(|| "gh".to_string());
    let use_actions = actions_enabled && is_valid_repo(&actions_repo);
    if actions_enabled && !use_actions {
        let shown: String = actions_repo.chars().take(80).collect();
        eprintln!("klaw-queue-board: ACTIONS_REPO={shown:?} 가 owner/repo 형식이 아니어서 Actions 표시를 끕니다");
    }
    // 시험·디버깅용 폴링 간격 (초). 설정 파일에는 두지 않는다.
    let poll_sec: u64 = env::var("KLAW_BOARD_POLL_SEC")
        .ok()
        .and_then(|s| s.trim().parse().ok())
        .filter(|&v| v > 0)
        .unwrap_or(POLL);

    let mut cpu = CpuTracker::new();
    if print_only {
        let _ = snapshot(&mut cpu);
        let act_snap = if use_actions {
            let mut tracker = ActionsTracker::new(actions_repo, gh_bin, actions_fail_hours);
            tracker.poll_once(now_unix())
        } else {
            None
        };
        thread::sleep(Duration::from_secs(2));
        match snapshot(&mut cpu) {
            Some(snap) => {
                for (t, _, d) in render_view_full(
                    &snap,
                    &repo,
                    now_unix(),
                    &[],
                    log_lines,
                    log_width,
                    act_snap.as_ref(),
                ) {
                    println!("== {t}\n{d}\n");
                }
            }
            None => {
                // 아무것도 찍지 않고 0 으로 끝나면 성공으로 오해된다 (#727).
                eprintln!("klaw-queue-board: 스냅샷을 얻지 못해 렌더링하지 못했습니다");
                std::process::exit(1);
            }
        }
        return;
    }

    let Some(client) = DiscordClient::from_cfg(&cfg) else {
        eprintln!("Discord 설정(DISCORD_BOT_TOKEN) 이 없음");
        std::process::exit(1);
    };
    let state_path = cfg_dir.join("queue-board.json");
    let (mut st, state_note) = load_state(&state_path);
    if let Some(note) = state_note {
        eprintln!("klaw-queue-board: {note}");
    }
    if let Some(bad) = state_str(&st, "mid") {
        if !valid_snowflake(&bad) {
            let shown: String = bad.chars().take(40).collect();
            eprintln!("klaw-queue-board: 상태의 메시지 id 가 올바르지 않아 새 메시지를 만듭니다: {shown:?}");
            st.remove("mid");
        }
    }
    let mut shown = BTreeMap::new();
    let mut trend: VecDeque<f64> = VecDeque::with_capacity(TREND_N);
    let mut last: Option<Vec<(String, u32, String)>> = None;
    let mut sent = 0.0f64;
    let mut sampled = 0.0f64;
    let mut wait_secs = poll_sec;
    install_stop_handlers();

    // GitHub Actions 상태·실패 로그는 별도 스레드에서 주기적으로 조회해 5초 빌드 줄 갱신을 막지 않는다.
    let shared_actions: Arc<Mutex<Option<(f64, ActionsSnap)>>> = Arc::new(Mutex::new(None));
    let actions_thread = if use_actions {
        let shared = Arc::clone(&shared_actions);
        Some(thread::spawn(move || {
            let mut tracker = ActionsTracker::new(actions_repo, gh_bin, actions_fail_hours);
            let mut sleep_sec = actions_poll_sec;
            while !stop_requested() {
                let ts = now_unix();
                match tracker.poll_once(ts) {
                    Some(snap) => {
                        if let Ok(mut guard) = shared.lock() {
                            *guard = Some((ts, snap));
                        }
                        sleep_sec = actions_poll_sec;
                    }
                    None => {
                        sleep_sec = sleep_sec.saturating_mul(2).min(300);
                    }
                }
                let start = Instant::now();
                // watchdog 신호는 주 스냅샷·게시 루프만 보낸다. 보조 Actions 스레드가 여기서
                // 신호를 보내면 주 루프가 멈춰도 systemd 가 정상으로 오인한다(#809 리뷰).
                while start.elapsed() < Duration::from_secs(sleep_sec) && !stop_requested() {
                    thread::sleep(Duration::from_millis(200));
                }
            }
        }))
    } else {
        None
    };

    while !stop_requested() {
        // 유닛이 WatchdogSec 을 켜 두었으면 '스냅샷·게시 루프가 살아 있다'를 알린다 (#805).
        watchdog_ping();
        let now = now_unix();
        if let Some(mut snap) = snapshot(&mut cpu) {
            steady(&mut snap, &mut shown);
            if now - sampled >= TREND_SEC {
                if let Some(u) = snap.get("mem").and_then(|m| m.get("used")).and_then(JVal::as_f64) {
                    if trend.len() == TREND_N {
                        trend.pop_front();
                    }
                    trend.push_back(u);
                }
                sampled = now;
            }
            let tv: Vec<f64> = trend.iter().copied().collect();
            let act_snap = shared_actions.lock().ok().and_then(|g| {
                g.as_ref()
                    .filter(|(ts, _)| now - *ts <= ACTIONS_STALE_SEC)
                    .map(|(_, s)| s.clone())
            });
            let v = render_view_full(&snap, &repo, now, &tv, log_lines, log_width, act_snap.as_ref());
            if last.as_ref() != Some(&v) || now - sent >= HEARTBEAT {
                match publish(&client, &cfg, &mut st, &state_path, &v, "5초마다 확인하고, 바뀌면 이 메시지를 고칩니다") {
                    Ok(()) => {
                        last = Some(v);
                        sent = now;
                        wait_secs = poll_sec;
                    }
                    Err(e) => {
                        eprintln!("klaw-queue-board: {e}");
                        wait_secs = wait_secs.saturating_mul(2).min(120);
                    }
                }
            }
        } else {
            wait_secs = wait_secs.saturating_mul(2).min(120);
        }
        let start = Instant::now();
        let mut last_ping = Instant::now();
        while start.elapsed() < Duration::from_secs(wait_secs) && !stop_requested() {
            thread::sleep(Duration::from_millis(200));
            // 기다리는 동안에도 watchdog 신호를 보낸다 (#805).
            if last_ping.elapsed() >= Duration::from_secs(10) {
                watchdog_ping();
                last_ping = Instant::now();
            }
        }
    }
    if let Some(handle) = actions_thread {
        let _ = handle.join();
    }
    if let Some(v) = last {
        let grey: Vec<(String, u32, String)> = v.into_iter().map(|(t, _, d)| (t, GREY, d)).collect();
        let _ = publish(&client, &cfg, &mut st, &state_path, &grey, "현황판이 멈췄습니다. 위 내용은 멈추기 전 상태입니다");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_snap() -> JVal {
        parse_json(&format!(
            r#"{{
                "outsider": null, "paused": "", "done": [],
                "budget": {}, "cap_cpu": 12,
                "cores": [0.5, 0.5, 0.5, 0.5, 0.5, 0.5, 0.5, 0.5, 0.5, 0.5, 0.5, 0.5],
                "core_ids": [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11],
                "mem": {{"total": {}, "used": {}, "swap": {}, "swap_used": {}}},
                "running": [{{"id": "r", "name": "check.sh #12", "start": 1700000000, "res_mem": {}, "res_cpu": 2, "used": {}, "cpu_used": 1.5}}],
                "waiting": [
                    {{"id": "a", "name": "나중", "prio": 5, "eta": 1700005000, "mem": {}, "cpu": 2.0, "alone": false}},
                    {{"id": "b", "name": "먼저", "prio": 5, "eta": null, "mem": {}, "cpu": 2.0, "alone": false}}
                ]
            }}"#,
            36.0 * G, 46.0 * G, 23.0 * G, 8.0 * G, G, 8.0 * G, 4.0 * G, 7.0 * G, 7.0 * G
        ))
        .unwrap()
    }

    #[test]
    fn test_time_alone_does_not_change_and_order() {
        let s = sample_snap();
        assert_eq!(render_view(&s, "", 2000.0, &[]), render_view(&s, "", 2300.0, &[]));
        let v = render_view(&s, "o/r", 2000.0, &[]);
        assert!(v[0].0.contains("도는 중 1 · 기다리는 중 2 · 메모리 50% · CPU 50%"));
        let body: String = v.iter().map(|(_, _, d)| d.as_str()).collect::<Vec<_>>().join("\n");
        assert!(body.find("먼저").unwrap() < body.find("나중").unwrap());
        assert!(body.contains("[#12](https://github.com/o/r/issues/12)"));
    }

    #[test]
    fn test_memory_and_bars() {
        let s = sample_snap();
        let v = render_view(&s, "", 2000.0, &[0.0, 23.0 * G, 46.0 * G]);
        let body: String = v.iter().map(|(_, _, d)| d.as_str()).collect::<Vec<_>>().join("\n");
        assert!(body.contains("**23.0** / 46.0 GB · 여유 23.0 GB"));
        assert!(body.contains("빌드 줄 사용 4.0 GB · 예약 8.0 / 36.0 GB · swap 1.0 / 8.0 GB"));
        assert!(body.contains("`██████░░░░░░` 메모리 4.0 / 8.0 GB"));
        assert!(body.contains("▁▅█"));
        assert_eq!(bar(9.0 * G, 8.0 * G, 4), "`████`");
    }

    #[test]
    fn test_cpu_tracker_and_escape() {
        let mut c = CpuTracker::new();
        let m1 = BTreeMap::from([(0, (100, 1000)), (1, (0, 1000))]);
        assert_eq!(c.usage(m1), vec![(0, 0.0), (1, 0.0)]);
        let m2 = BTreeMap::from([(0, (150, 1100)), (1, (100, 1100))]);
        assert_eq!(c.usage(m2), vec![(0, 0.5), (1, 1.0)]);
        assert_eq!(c.job(7, 1_000_000, 10.0), None);
        assert!((c.job(7, 11_000_000, 15.0).unwrap() - 2.0).abs() < 1e-6);
        c.forget(&[]);
        assert_eq!(c.job(7, 12_000_000, 20.0), None);

        assert_eq!(
            escape_text("@everyone **x** <@1> [a](b)", "", 80),
            r"\@everyone \*\*x\*\* \<\@1\> \[a\]\(b\)"
        );
    }

    #[test]
    fn test_progress_bars_and_job_cpu() {
        // 도는 중 1개(예상 1000초 중 500초 경과) + 기다리는 중 1개(예상 1000초, 500초 뒤 시작)
        let now = 1_700_000_500.0;
        let mut snap = parse_json(&format!(
            r#"{{
                "outsider": null, "paused": "", "done": [],
                "budget": {}, "cap_cpu": 12, "cores": [0.5], "core_ids": [0],
                "mem": {{"total": {}, "used": {}, "swap": 0, "swap_used": 0}},
                "running": [{{"id": "r", "pid": 42, "name": "check.sh #12", "start": 1700000000,
                              "res_mem": {}, "res_cpu": 2, "used": {}, "cpu_usec": 10000000, "est_dur": 1000, "est_cpu": 40}}],
                "waiting": [{{"id": "a", "name": "다음", "prio": 5, "eta": 1700001000,
                              "mem": {}, "cpu": 2.0, "alone": false, "est_dur": 1000, "est_cpu": 60}}]
            }}"#,
            36.0 * G, 46.0 * G, 23.0 * G, 8.0 * G, 4.0 * G, 7.0 * G
        ))
        .unwrap();

        // 첫 스냅샷은 이전 누적값이 없어 cpu_used 를 채우지 않고, 두 번째부터 코어 수를 구한다 (#854).
        let mut cpu = CpuTracker::new();
        apply_job_cpu(&mut snap, &mut cpu, now);
        assert!(snap.get("running").unwrap().as_arr().unwrap()[0]
            .get("cpu_used")
            .is_none());
        if let Some(JVal::Arr(run)) = snap.as_obj_mut().and_then(|o| o.get_mut("running")) {
            run[0]
                .as_obj_mut()
                .unwrap()
                .insert("cpu_usec".to_string(), JVal::Num(20_000_000.0));
        }
        apply_job_cpu(&mut snap, &mut cpu, now + 5.0);
        let used = snap.get("running").unwrap().as_arr().unwrap()[0]
            .get("cpu_used")
            .unwrap()
            .as_f64()
            .unwrap();
        assert!((used - 2.0).abs() < 1e-6, "10 CPU초 / 5초 = 2코어, got {used}");

        let v = render_view(&snap, "", now, &[]);
        let body: String = v.iter().map(|(_, _, d)| d.as_str()).collect::<Vec<_>>().join("\n");
        // 전체: 진행 비율 50%를 예상 소요로 환산해 500 / 2000 = 25%, 완료는 대기 작업 끝(1700002000)
        assert!(body.contains("**전체 진행**"), "{body}");
        assert!(body.contains("**25%**"), "{body}");
        assert!(body.contains("예상 완료 <t:1700002000:T>"), "{body}");
        // 작업별: 누적 CPU 20/40 = 50%, 남은 20 CPU초를 2코어로 나눠 10초 뒤 완료
        assert!(body.contains("진행 50% · 예상 완료 <t:1700000510:R>"), "{body}");
        assert!(body.contains("CPU 2.0 / 2.0 코어"), "{body}");
        assert!(body.contains("예상 소요 16분 40초"), "{body}");

        // CPU 예상이 없는 옛 스냅샷에서 예상 시간을 넘긴 작업은 완료 시각을 지어내지 않는다.
        if let Some(JVal::Arr(run)) = snap.as_obj_mut().and_then(|o| o.get_mut("running")) {
            run[0].as_obj_mut().unwrap().remove("est_cpu");
        }
        let v = render_view(&snap, "", 1_700_005_000.0, &[]);
        let body: String = v.iter().map(|(_, _, d)| d.as_str()).collect::<Vec<_>>().join("\n");
        assert!(body.contains("진행 99% · 예상 시간 초과"), "{body}");
    }

    #[test]
    fn test_steady_eta() {
        let mut shown = BTreeMap::new();
        let mut s = sample_snap();
        steady(&mut s, &mut shown);
        let mut s2 = sample_snap();
        if let Some(JVal::Arr(w)) = s2.as_obj_mut().and_then(|o| o.get_mut("waiting")) {
            w[0].as_obj_mut().unwrap().insert("eta".to_string(), JVal::Num(1700005060.0));
        }
        steady(&mut s2, &mut shown);
        let eta = s2.get("waiting").unwrap().as_arr().unwrap()[0]
            .get("eta")
            .unwrap()
            .as_f64()
            .unwrap();
        assert_eq!(eta, 1700005000.0);
    }

    #[test]
    fn test_live_build_logs_embed_and_escaping() {
        let mut s = sample_snap();
        if let Some(JVal::Arr(run)) = s.as_obj_mut().and_then(|o| o.get_mut("running")) {
            run[0].as_obj_mut().unwrap().insert(
                "log_tail".to_string(),
                JVal::Arr(vec![
                    JVal::Str("[1 parse] 100개 법령 읽음".to_string()),
                    JVal::Str("경고: ```@everyone``` 탈출 시도".to_string()),
                ]),
            );
        }
        if let Some(obj) = s.as_obj_mut() {
            obj.insert(
                "done".to_string(),
                JVal::Arr(vec![parse_json(
                    r#"{"name": "corpus", "rc": 137, "dur": 120.0, "anon": 4294967296, "at": 1700001500, "last_log": "Killed (OOM) `check`"}"#,
                )
                .unwrap()]),
            );
        }
        let v = render_view(&s, "o/r", 2000.0, &[]);
        assert_eq!(v.len(), 4);
        assert_eq!(v[1].0, "📜 실행 중 빌드 로그");
        assert!(v[1].2.contains("[1 parse] 100개 법령 읽음"));
        // 코드블록 안의 삼중 백틱이 닫힘 태그로 해석되지 않도록 깨졌는지 확인
        assert_eq!(v[1].2.matches("```").count(), 2, "desc={}", v[1].2);
        // 실패 종료 항목에 마지막 로그가 표시된다
        assert_eq!(v[3].0, "🏁 최근 끝남");
        assert!(v[3].2.contains("Killed (OOM) 'check'"));

        // LOG_LINES=0 으로 끄면 로그 임베드가 빠진다
        let v_off = render_view_with_opts(&s, "o/r", 2000.0, &[], 0, 88);
        assert_eq!(v_off.len(), 3);
        assert!(!v_off.iter().any(|(t, _, _)| t.contains("빌드 로그")));
    }

    #[test]
    fn test_live_logs_gracefully_shrink_under_total_limit() {
        let mut running = Vec::new();
        let long_line = "x".repeat(200);
        for i in 0..8 {
            let tail: Vec<JVal> = (0..10)
                .map(|j| JVal::Str(format!("job-{i} line-{j} {long_line}")))
                .collect();
            let mut r = parse_json(&format!(
                r#"{{"id": "r{i}", "name": "build-{i}", "lane": "build", "start": 1700000000, "res_mem": {}, "res_cpu": 2, "used": {}, "cpu_used": 1.0}}"#,
                4.0 * G, 2.0 * G
            ))
            .unwrap();
            r.as_obj_mut().unwrap().insert("log_tail".to_string(), JVal::Arr(tail));
            running.push(r);
        }
        let mut s = sample_snap();
        let waiting: Vec<JVal> = (0..120)
            .map(|i| {
                parse_json(&format!(
                    r#"{{"id": "w{i}", "name": "wait-job-{i}", "prio": 5, "eta": {}, "mem": {}, "cpu": 2.0, "alone": false}}"#,
                    3000 + i * 10,
                    4.0 * G
                ))
                .unwrap()
            })
            .collect();
        s.as_obj_mut().unwrap().insert("running".to_string(), JVal::Arr(running));
        s.as_obj_mut().unwrap().insert("waiting".to_string(), JVal::Arr(waiting));
        let v = render_view(&s, "", 2000.0, &[]);
        let total: usize = v.iter().map(|(t, _, d)| t.chars().count() + d.chars().count()).sum();
        assert!(total <= TOTAL_MAX, "total={total} > {TOTAL_MAX}");
        assert!(v.iter().all(|(_, _, d)| d.chars().count() <= EMBED_MAX));
    }

    #[test]
    fn test_actions_embed_steps_failure_logs_and_crosslink() {
        use klaw_ops::actions::ActionStep;

        let mut s = sample_snap();
        if let Some(JVal::Arr(run)) = s.as_obj_mut().and_then(|o| o.get_mut("running")) {
            run[0].as_obj_mut().unwrap().insert(
                "name".to_string(),
                JVal::Str("actions check 3116da340a03".to_string()),
            );
            run[0].as_obj_mut().unwrap().insert(
                "log_tail".to_string(),
                JVal::Arr(vec![JVal::Str("cargo test ok".to_string())]),
            );
        }

        let actions = ActionsSnap {
            active: vec![
                ActionRun {
                    id: 10,
                    workflow_id: 1,
                    run_attempt: 1,
                    name: "check".to_string(),
                    head_branch: "dev/feat-x".to_string(),
                    head_sha: "abcdef123456".to_string(),
                    event: "pull_request".to_string(),
                    status: "in_progress".to_string(),
                    conclusion: String::new(),
                    html_url: "https://github.com/o/r/actions/runs/10".to_string(),
                    created_at: Some(1700000000),
                    updated_at: Some(1700000060),
                    jobs: vec![ActionJob {
                        id: 101,
                        name: "check".to_string(),
                        status: "in_progress".to_string(),
                        conclusion: String::new(),
                        runner_name: "GitHub Actions 1000".to_string(),
                        html_url: "https://github.com/o/r/actions/runs/10/job/101".to_string(),
                        started_at: Some(1700000010),
                        completed_at: None,
                        steps: vec![
                            ActionStep {
                                number: 1,
                                name: "lean toolchains".to_string(),
                                status: "completed".to_string(),
                                conclusion: "success".to_string(),
                                started_at: Some(1700000010),
                            },
                            ActionStep {
                                number: 2,
                                name: "scripts/check.sh".to_string(),
                                status: "in_progress".to_string(),
                                conclusion: String::new(),
                                started_at: Some(1700000050),
                            },
                        ],
                        log_tail: vec![],
                    }],
                },
                ActionRun {
                    id: 11,
                    workflow_id: 2,
                    run_attempt: 1,
                    name: "server-check".to_string(),
                    head_branch: "dev/feat-x".to_string(),
                    head_sha: "3116da340a03bb".to_string(),
                    event: "pull_request".to_string(),
                    status: "in_progress".to_string(),
                    conclusion: String::new(),
                    html_url: "https://github.com/o/r/actions/runs/11".to_string(),
                    created_at: Some(1700000000),
                    updated_at: Some(1700000060),
                    jobs: vec![ActionJob {
                        id: 111,
                        name: "check".to_string(),
                        status: "in_progress".to_string(),
                        conclusion: String::new(),
                        runner_name: "klaw-corpus".to_string(),
                        html_url: "https://github.com/o/r/actions/runs/11/job/111".to_string(),
                        started_at: Some(1700000020),
                        completed_at: None,
                        steps: vec![ActionStep {
                            number: 1,
                            name: "scripts/check.sh (공용 빌드 줄)".to_string(),
                            status: "in_progress".to_string(),
                            conclusion: String::new(),
                            started_at: Some(1700000025),
                        }],
                        log_tail: vec![],
                    }],
                },
            ],
            failed: vec![ActionRun {
                id: 9,
                workflow_id: 3,
                run_attempt: 1,
                name: "CodeQL".to_string(),
                head_branch: "dev/fix-y".to_string(),
                head_sha: "998877665544".to_string(),
                event: "pull_request".to_string(),
                status: "completed".to_string(),
                conclusion: "failure".to_string(),
                html_url: "https://github.com/o/r/actions/runs/9".to_string(),
                created_at: Some(1699999000),
                updated_at: Some(1699999500),
                jobs: vec![ActionJob {
                    id: 91,
                    name: "Analyze (rust)".to_string(),
                    status: "completed".to_string(),
                    conclusion: "failure".to_string(),
                    runner_name: "GitHub Actions 99".to_string(),
                    html_url: "https://github.com/o/r/actions/runs/9/job/91".to_string(),
                    started_at: Some(1699999100),
                    completed_at: Some(1699999500),
                    steps: vec![ActionStep {
                        number: 1,
                        name: "Perform CodeQL Analysis".to_string(),
                        status: "completed".to_string(),
                        conclusion: "failure".to_string(),
                        started_at: Some(1699999200),
                    }],
                    log_tail: vec![
                        "error[E0425]: cannot find value `x`".to_string(),
                        "breakout ```@everyone``` attempt".to_string(),
                    ],
                }],
            }],
        };

        // 시간만 흘러도 <t:...:R> 상대 시각 덕분에 렌더 문자열이 변하지 않아야 한다
        let v1 = render_view_full(&s, "o/r", 2000.0, &[], 5, 88, Some(&actions));
        let v2 = render_view_full(&s, "o/r", 2300.0, &[], 5, 88, Some(&actions));
        assert_eq!(v1, v2);

        let act_embed = v1.iter().find(|(t, _, _)| t.starts_with("⚙️ GitHub Actions")).unwrap();
        assert!(act_embed.0.contains("도는 중 2 · 대기 0 · 최근 실패 1"));
        // GitHub-hosted check에는 이전/현재 단계가 표시되고 콘솔 로그 교차표시는 붙지 않는다
        assert!(act_embed.2.contains("✅ lean toolchains → ▶️ scripts/check.sh · <t:1700000050:R>"));
        // 큐 작업 이름의 해시가 실행 head_sha 의 접두사인 실행 하나에만 콘솔 로그 교차 표시가 붙는다
        assert_eq!(act_embed.2.matches("콘솔 로그 위 표시").count(), 1, "desc={}", act_embed.2);
        // 최근 실패 run은 실패 단계 + 오류 로그 코드블록이 포함되고 삼중 백틱이 깨진다
        assert!(act_embed.2.contains("실패: Perform CodeQL Analysis"));
        assert!(act_embed.2.contains("error[E0425]"));
        assert_eq!(act_embed.2.matches("```").count(), 2, "desc={}", act_embed.2);

        // 후보 실행이 둘인데 해시로 가릴 수 없으면 콘솔 표시를 붙이지 않는다 (#727)
        let mut second = actions.active[1].clone();
        second.id = 12;
        second.head_sha = "fedcba654321".to_string();
        second.html_url = "https://github.com/o/r/actions/runs/12".to_string();
        second.created_at = Some(1700000080);
        second.jobs[0].id = 121;
        second.jobs[0].started_at = Some(1700000085);
        let mut ambiguous_actions = actions.clone();
        ambiguous_actions.active[1].head_sha = "fedcba654321".to_string();
        ambiguous_actions.active.push(second);
        let ambiguous = render_view_full(&s, "o/r", 2000.0, &[], 5, 88, Some(&ambiguous_actions));
        let amb = ambiguous.iter().find(|(t, _, _)| t.starts_with("⚙️ GitHub Actions")).unwrap();
        assert_eq!(amb.2.matches("콘솔 로그 위 표시").count(), 0, "desc={}", amb.2);

        // 후보가 하나뿐이면 FIFO 로 연결한다 (PR merge commit 처럼 해시가 다를 때)
        let mut one = ambiguous_actions.clone();
        one.active.pop();
        let fifo = render_view_full(&s, "o/r", 2000.0, &[], 5, 88, Some(&one));
        let f = fifo.iter().find(|(t, _, _)| t.starts_with("⚙️ GitHub Actions")).unwrap();
        assert_eq!(f.2.matches("콘솔 로그 위 표시").count(), 1, "desc={}", f.2);

        // 비ASCII head_sha가 들어와도 바이트 슬라이싱 패닉 없이 렌더링된다
        let mut non_ascii_actions = ambiguous_actions.clone();
        non_ascii_actions.active[1].head_sha = "한글커밋해시테스트123".to_string();
        let v_utf8 = render_view_full(&s, "o/r", 2000.0, &[], 5, 88, Some(&non_ascii_actions));
        assert!(!v_utf8.is_empty());
    }

    #[test]
    fn test_actions_embed_shrinks_under_total_limit() {
        let mut s = sample_snap();
        let waiting: Vec<JVal> = (0..100)
            .map(|i| {
                parse_json(&format!(
                    r#"{{"id": "w{i}", "name": "wait-job-{i}", "prio": 5, "eta": {}, "mem": {}, "cpu": 2.0, "alone": false}}"#,
                    3000 + i * 10,
                    4.0 * G
                ))
                .unwrap()
            })
            .collect();
        s.as_obj_mut().unwrap().insert("waiting".to_string(), JVal::Arr(waiting));

        let big_log = vec!["E".repeat(160); 8];
        let failed_runs: Vec<ActionRun> = (0..3)
            .map(|i| ActionRun {
                id: i + 1,
                workflow_id: i + 10,
                run_attempt: 1,
                name: format!("workflow-{i}"),
                head_branch: "dev/very-long-branch-name-for-budget-testing".to_string(),
                head_sha: "abcdef123456".to_string(),
                event: "pull_request".to_string(),
                status: "completed".to_string(),
                conclusion: "failure".to_string(),
                html_url: format!("https://github.com/o/r/actions/runs/{}", i + 1),
                created_at: Some(1700000000),
                updated_at: Some(1700000100),
                jobs: vec![ActionJob {
                    id: 100 + i,
                    name: "big-job".to_string(),
                    status: "completed".to_string(),
                    conclusion: "failure".to_string(),
                    runner_name: "GitHub Actions 1".to_string(),
                    html_url: format!("https://github.com/o/r/actions/runs/{}/job/{}", i + 1, 100 + i),
                    started_at: Some(1700000010),
                    completed_at: Some(1700000100),
                    steps: vec![],
                    log_tail: big_log.clone(),
                }],
            })
            .collect();
        let actions = ActionsSnap { active: vec![], failed: failed_runs };
        let v = render_view_full(&s, "o/r", 2000.0, &[], 5, 88, Some(&actions));
        let total: usize = v.iter().map(|(t, _, d)| t.chars().count() + d.chars().count()).sum();
        assert!(total <= TOTAL_MAX, "total={total} > {TOTAL_MAX}");
        assert!(v.iter().all(|(_, _, d)| d.chars().count() <= EMBED_MAX));
    }

    // ---- #727 재현 시험 ----

    fn waiting_item(id: Option<&str>, name: &str, eta: Option<f64>) -> JVal {
        let mut obj = BTreeMap::new();
        if let Some(i) = id {
            obj.insert("id".to_string(), JVal::Str(i.to_string()));
        }
        obj.insert("name".to_string(), JVal::Str(name.to_string()));
        obj.insert("prio".to_string(), JVal::Num(5.0));
        obj.insert(
            "eta".to_string(),
            eta.map(JVal::Num).unwrap_or(JVal::Null),
        );
        obj.insert("mem".to_string(), JVal::Num(4.0 * G));
        obj.insert("cpu".to_string(), JVal::Num(2.0));
        obj.insert("alone".to_string(), JVal::Bool(false));
        JVal::Obj(obj)
    }

    #[test]
    fn test_name_newline_bidi_and_link_injection_727() {
        // 개행·제어문자로 만든 가짜 완료 줄이 사라진다
        let one_line = escape_text("정상 작업\n✅ 가짜 완료 · 최대 0 GB", "", 80);
        assert!(!one_line.contains('\n'), "got={one_line:?}");
        assert_eq!(one_line, "정상 작업 ✅ 가짜 완료 · 최대 0 GB");
        // 양방향 재정의와 ESC 제어문자
        assert_eq!(escape_text("abc\u{202e}def\u{1b}", "", 80), "abcdef");
        assert_eq!(escape_text("a\u{200b}b", "", 80), "ab");

        // 앞 글자에 붙은 #숫자, 0번, 존재할 수 없는 큰 번호는 링크가 아니다
        for bad in ["abc#123def", "#0", "#999999999999999999999", "issue#12"] {
            let out = escape_text(bad, "o/r", 80);
            assert!(!out.contains("](https://"), "{bad} -> {out}");
        }
        assert!(escape_text("#123", "o/r", 80).contains("[#123](https://github.com/o/r/issues/123)"));
        assert!(escape_text("고침 (#12)", "o/r", 80).contains("[#12]("));
        // 저장소 값이 검증에 실패하면 링크를 만들지 않는다
        assert!(!escape_text("#12", "o/r)", 80).contains("](https://"));
    }

    #[test]
    fn test_steady_idless_duplicate_and_nonfinite_727() {
        // id 없는 대기 작업 둘: 서로의 ETA 를 덮어쓰지 않는다
        let mut snap = JVal::Obj(BTreeMap::from([(
            "waiting".to_string(),
            JVal::Arr(vec![
                waiting_item(None, "첫째", Some(1000.0)),
                waiting_item(None, "둘째", Some(1050.0)),
            ]),
        )]));
        let mut shown = BTreeMap::new();
        steady(&mut snap, &mut shown);
        let w = snap.get("waiting").unwrap().as_arr().unwrap();
        assert_eq!(w[0].get("eta").unwrap().as_f64(), Some(1000.0));
        assert_eq!(w[1].get("eta").unwrap().as_f64(), Some(1050.0));
        // 다음 라운드에서 1050 으로 오염되지 않는다
        steady(&mut snap, &mut shown);
        assert_eq!(
            snap.get("waiting").unwrap().as_arr().unwrap()[0]
                .get("eta")
                .unwrap()
                .as_f64(),
            Some(1000.0)
        );

        // 같은 id 가 둘이면 고정하지 않는다
        let mut dup = JVal::Obj(BTreeMap::from([(
            "waiting".to_string(),
            JVal::Arr(vec![
                waiting_item(Some("d"), "A", Some(1000.0)),
                waiting_item(Some("d"), "B", Some(1050.0)),
            ]),
        )]));
        let mut shown2 = BTreeMap::new();
        steady(&mut dup, &mut shown2);
        let d = dup.get("waiting").unwrap().as_arr().unwrap();
        assert_eq!(d[0].get("eta").unwrap().as_f64(), Some(1000.0));
        assert!(shown2.is_empty());

        // NaN·무한 ETA 는 저장하지 않고 NaN 이 다른 값과 섞이지도 않는다
        let mut bad = JVal::Obj(BTreeMap::from([(
            "waiting".to_string(),
            JVal::Arr(vec![
                waiting_item(Some("n"), "NaN", Some(f64::NAN)),
                waiting_item(Some("i"), "무한", Some(f64::INFINITY)),
            ]),
        )]));
        let mut shown3 = BTreeMap::new();
        steady(&mut bad, &mut shown3);
        assert!(shown3.is_empty());
        assert!(bad.get("waiting").unwrap().as_arr().unwrap()[0]
            .get("eta")
            .unwrap()
            .as_f64()
            .unwrap()
            .is_nan());
    }

    #[test]
    fn test_wait_part_nonfinite_eta_and_null_contract_727() {
        let snap = JVal::Obj(BTreeMap::from([
            ("mem".to_string(), JVal::Obj(BTreeMap::from([
                ("total".to_string(), JVal::Num(46.0 * G)),
                ("used".to_string(), JVal::Num(23.0 * G)),
            ]))),
            ("running".to_string(), JVal::Arr(vec![])),
            ("done".to_string(), JVal::Arr(vec![])),
            (
                "waiting".to_string(),
                JVal::Arr(vec![
                    waiting_item(Some("a"), "망가진 ETA", Some(f64::NAN)),
                    waiting_item(Some("b"), "예상 시각", Some(1700005000.0)),
                    waiting_item(Some("c"), "지금 시작", None),
                ]),
            ),
        ]));
        let text = wait_part(&snap, "", 40, 1700000000.0, None);
        // null 은 "곧 시작"(대기열 규약), 맨 앞
        assert!(text.starts_with("` 1` 지금 시작"), "got={text}");
        // NaN 은 정렬에서 빠져 맨 뒤로 가고 "예상 없음"
        assert!(text.contains("망가진 ETA") && text.contains("예상 없음"), "got={text}");
        let nan_pos = text.find("망가진 ETA").unwrap();
        assert!(nan_pos > text.find("예상 시각").unwrap(), "got={text}");
    }

    #[test]
    fn test_long_running_and_done_lists_keep_core_info_727() {
        let mut s = sample_snap();
        let running: Vec<JVal> = (0..50)
            .map(|i| {
                parse_json(&format!(
                    r#"{{"id": "r{i}", "name": "build-{i}", "lane": "build", "start": 1700000000, "res_mem": {}, "res_cpu": 2, "used": {}, "cpu_used": 1.0}}"#,
                    8.0 * G, 4.0 * G
                ))
                .unwrap()
            })
            .collect();
        let done: Vec<JVal> = (0..80)
            .map(|i| {
                parse_json(&format!(
                    r#"{{"name": "done-{i}", "rc": 0, "dur": 120.0, "anon": {}, "at": 1700000000}}"#,
                    4.0 * G
                ))
                .unwrap()
            })
            .collect();
        s.as_obj_mut().unwrap().insert("running".to_string(), JVal::Arr(running));
        s.as_obj_mut().unwrap().insert("done".to_string(), JVal::Arr(done));
        let v = render_view(&s, "o/r", 1700000100.0, &[]);
        let body: String = v.iter().map(|(_, _, d)| d.as_str()).collect::<Vec<_>>().join("\n");
        assert!(
            !body.contains("표시할 내용이 너무 깁니다"),
            "전체 폴백으로 떨어짐: {body}"
        );
        assert!(body.contains("외 도는 중 42개"), "got={body}");
        assert!(body.contains("외 최근 끝남 74개"), "got={body}");
        assert!(body.contains("**메모리**"), "핵심 정보가 사라짐: {body}");
        assert!(body.contains("**CPU**"));
        let total: usize = v.iter().map(|(t, _, d)| t.chars().count() + d.chars().count()).sum();
        assert!(total <= TOTAL_MAX);
        assert!(v.iter().all(|(_, _, d)| d.chars().count() <= EMBED_MAX));
    }

    #[test]
    fn test_actions_failed_notice_and_failed_step_not_ok_727() {
        use klaw_ops::actions::ActionStep;

        let failed_runs: Vec<ActionRun> = (0..4)
            .map(|i| ActionRun {
                id: i + 1,
                workflow_id: 10 + i,
                run_attempt: 1,
                name: format!("wf-{i}"),
                head_branch: "dev/x".to_string(),
                head_sha: "abcdef123456".to_string(),
                event: "pull_request".to_string(),
                status: "completed".to_string(),
                conclusion: "failure".to_string(),
                html_url: format!("https://github.com/o/r/actions/runs/{}", i + 1),
                created_at: Some(1700000000),
                updated_at: Some(1700000100),
                jobs: vec![ActionJob {
                    id: 100 + i,
                    name: "job".to_string(),
                    status: "completed".to_string(),
                    conclusion: "failure".to_string(),
                    runner_name: "GitHub Actions 1".to_string(),
                    html_url: "https://github.com/o/r/job/1".to_string(),
                    started_at: Some(1700000010),
                    completed_at: Some(1700000100),
                    steps: vec![],
                    log_tail: vec![],
                }],
            })
            .collect();
        let actions = ActionsSnap { active: vec![], failed: failed_runs };
        let s = sample_snap();
        let v = render_view_full(&s, "", 1700000200.0, &[], 5, 88, Some(&actions));
        let act = v.iter().find(|(t, _, _)| t.starts_with("⚙️ GitHub Actions")).unwrap();
        assert!(act.0.contains("최근 실패 4"), "title={}", act.0);
        assert!(act.2.contains("외 최근 실패 1개"), "desc={}", act.2);

        // 실패로 끝난 이전 단계가 ✅ 로 표시되지 않는다
        let job = ActionJob {
            id: 1,
            name: "check".to_string(),
            status: "in_progress".to_string(),
            conclusion: String::new(),
            runner_name: "GitHub Actions 1".to_string(),
            html_url: "https://github.com/o/r/job/1".to_string(),
            started_at: Some(1700000010),
            completed_at: None,
            steps: vec![
                ActionStep {
                    number: 1,
                    name: "실패한 준비".to_string(),
                    status: "completed".to_string(),
                    conclusion: "failure".to_string(),
                    started_at: Some(1700000011),
                },
                ActionStep {
                    number: 2,
                    name: "지금 단계".to_string(),
                    status: "in_progress".to_string(),
                    conclusion: String::new(),
                    started_at: Some(1700000020),
                },
            ],
            log_tail: vec![],
        };
        let line = format_active_job_line(false, &job, 30);
        assert!(!line.contains("✅"), "line={line}");
        assert!(line.contains("▶️ 지금 단계"), "line={line}");
    }

    #[test]
    fn test_runner_kind_and_console_note_727() {
        assert_eq!(runner_kind(""), RunnerKind::Unknown);
        assert_eq!(runner_kind("GitHub Actions 1000"), RunnerKind::GitHubHosted);
        assert_eq!(runner_kind("klaw-corpus"), RunnerKind::SelfHosted);
        let mut job = ActionJob {
            id: 1,
            name: "check".to_string(),
            status: "in_progress".to_string(),
            conclusion: String::new(),
            runner_name: String::new(),
            html_url: String::new(),
            started_at: Some(1700000010),
            completed_at: None,
            steps: vec![],
            log_tail: vec![],
        };
        // 러너가 아직 정해지지 않은 job 에 콘솔 교차 표시를 붙이지 않는다
        assert!(!format_active_job_line(true, &job, 30).contains("콘솔 로그 위 표시"));
        job.runner_name = "klaw-corpus".to_string();
        assert!(format_active_job_line(true, &job, 30).contains("콘솔 로그 위 표시"));
    }

    #[test]
    fn test_snapshot_validation_and_sent_at_727() {
        let good = sample_snap();
        assert!(validate_snapshot(&good).is_ok());
        assert!(validate_snapshot(&parse_json("{}").unwrap()).is_err());
        assert!(validate_snapshot(&parse_json("[]").unwrap()).is_err());
        assert!(validate_snapshot(&parse_json(r#"{"mem":{"total":0,"used":0},"running":[],"waiting":[],"done":[]}"#).unwrap()).is_err());
        assert!(validate_snapshot(&parse_json(r#"{"mem":{"total":1024,"used":1},"running":[],"waiting":[]}"#).unwrap()).is_err());
        assert!(validate_snapshot(&parse_json(r#"{"mem":{"total":1024},"running":[],"waiting":[],"done":[]}"#).unwrap()).is_err());

        assert_eq!(sent_at(""), None);
        assert_eq!(sent_at("abc"), None);
        assert_eq!(sent_at("0"), None);
        assert_eq!(sent_at("18446744073709551616"), None);
        let now_ms = (now_unix() * 1000.0) as u64;
        let mid = ((now_ms - 1_420_070_400_000) << 22).to_string();
        let ts = sent_at(&mid).expect("최근 메시지 id");
        assert!((ts - now_unix()).abs() < 5.0);
    }

    #[test]
    fn test_config_bool_and_numeric_bounds_727() {
        let mk = |k: &str, v: &str| BTreeMap::from([(k.to_string(), v.to_string())]);
        for off in ["0", "false", "off", "no", "disabled", "FALSE"] {
            assert!(!cfg_bool(&mk("ACTIONS_LOGS", off), "ACTIONS_LOGS", true), "{off}");
        }
        for on in ["1", "true", "on", "yes"] {
            assert!(cfg_bool(&mk("ACTIONS_LOGS", on), "ACTIONS_LOGS", true), "{on}");
        }
        // 철자가 틀린 값은 끄는 값으로 승격되지 않고 기본값 + 경고
        assert!(cfg_bool(&mk("ACTIONS_LOGS", "flase"), "ACTIONS_LOGS", true));
        assert!(cfg_bool(&mk("ACTIONS_LOGS", "2"), "ACTIONS_LOGS", true));
        assert!(!cfg_bool(&BTreeMap::new(), "ACTIONS_LOGS", false));

        assert_eq!(cfg_usize(&mk("LOG_LINES", "abc"), "LOG_LINES", 5, 0, 50), 5);
        assert_eq!(cfg_usize(&mk("LOG_LINES", "-3"), "LOG_LINES", 5, 0, 50), 5);
        assert_eq!(cfg_usize(&mk("LOG_LINES", "999"), "LOG_LINES", 5, 0, 50), 50);
        assert_eq!(cfg_usize(&mk("LOG_WIDTH", "-5"), "LOG_WIDTH", 88, 20, 200), 88);
        assert_eq!(cfg_usize(&mk("LOG_WIDTH", "100000"), "LOG_WIDTH", 88, 20, 200), 200);
        assert_eq!(cfg_u64(&mk("ACTIONS_POLL_SEC", "100000"), "ACTIONS_POLL_SEC", 30, 15, 3600), 3600);
        assert_eq!(cfg_u64(&mk("ACTIONS_POLL_SEC", "abc"), "ACTIONS_POLL_SEC", 30, 15, 3600), 30);
    }

    #[test]
    fn test_core_numbers_trend_label_and_numbers_727() {
        // 0번 코어가 없어도 1·3번이 0·1번으로 밀리지 않는다
        let mut c = CpuTracker::new();
        let out = c.usage(BTreeMap::from([(1, (100, 1000)), (3, (100, 1000))]));
        assert_eq!(out.iter().map(|&(i, _)| i).collect::<Vec<_>>(), vec![1, 3]);
        let grid = core_grid(&out, 3);
        assert!(grid.contains(" 1 ") || grid.contains(" 1\u{a0}"));
        assert!(grid.contains('3'), "grid={grid}");

        // 숫자가 아닌 cores 원소가 있어도 뒤 코어 번호와 분모가 줄지 않는다
        let snap = parse_json(
            r#"{"mem":{"total":1024,"used":512},"running":[],"waiting":[],"done":[],"cores":[0.5,"x",0.5],"core_ids":[0,1,2]}"#,
        )
        .unwrap();
        let (pairs, slots) = read_cores(&snap);
        assert_eq!(pairs, vec![(0, 0.5), (2, 0.5)]);
        assert_eq!(slots, 3);

        // 추세 구간: 표본 2개 = 30초, 20개 = 9분 30초(반올림하지 않는다)
        assert_eq!(trend_label(1.0 * TREND_SEC), "30초");
        assert_eq!(trend_label(19.0 * TREND_SEC), "9분 30초");
        assert_eq!(trend_label(3.0 * TREND_SEC), "1분 30초");
        let s = sample_snap();
        let v = render_view(&s, "", 2000.0, &[1.0 * G, 2.0 * G]);
        let body: String = v.iter().map(|(_, _, d)| d.as_str()).collect::<Vec<_>>().join("\n");
        assert!(body.contains("최근 30초"), "got={body}");

        // 무한·NaN·초과 사용량
        assert_eq!(gb(f64::NAN), "–");
        assert_eq!(gb(f64::INFINITY), "–");
        assert_eq!(span(f64::INFINITY), "–");
        assert_eq!(span(f64::NAN), "–");
        let over = parse_json(
            r#"{"mem":{"total":1024,"used":2048},"running":[],"waiting":[],"done":[],"cores":[0.1]}"#,
        )
        .unwrap();
        let v2 = render_view(&over, "", 2000.0, &[]);
        assert!(v2[0].0.contains("메모리 100%"), "title={}", v2[0].0);
        assert!(!v2[0].0.contains("메모리 200%"));
        let huge = parse_json(
            r#"{"mem":{"total":1024,"used":1e400},"running":[],"waiting":[],"done":[],"cores":[0.1]}"#,
        )
        .unwrap();
        let v3 = render_view(&huge, "", 2000.0, &[]);
        assert!(v3[0].0.contains("메모리 –%"), "title={}", v3[0].0);
        assert!(!v3[0].0.contains("NaN") && !v3[0].0.contains("inf"));

        // 시작 시각이 없으면 1970년 상대 시각을 쓰지 않는다
        let mut s0 = sample_snap();
        if let Some(JVal::Arr(run)) = s0.as_obj_mut().and_then(|o| o.get_mut("running")) {
            run[0].as_obj_mut().unwrap().insert("start".to_string(), JVal::Num(0.0));
        }
        let v4 = render_view(&s0, "", 2000.0, &[]);
        let body4: String = v4.iter().map(|(_, _, d)| d.as_str()).collect::<Vec<_>>().join("\n");
        assert!(!body4.contains("<t:0:R>"), "got={body4}");
        assert!(body4.contains("시작 시각 미상"));
    }

    #[test]
    fn test_log_line_ansi_and_newline_727() {
        assert_eq!(sanitize_code_line("error:\n  다음 줄", 80), "error: 다음 줄");
        assert_eq!(sanitize_code_line("a\u{1b}[31mred\u{1b}[0m", 80), "ared");
        assert_eq!(sanitize_code_line("\u{1b}]8;;http://x\u{7}link", 80), "link");
        assert_eq!(sanitize_code_line("탭\t구분", 80), "탭 구분");
        // 폭 제한은 그대로
        assert_eq!(sanitize_code_line("abcdef", 4), "abc…");

        // 빈 실행 목록의 합(-0.0)이 "사용 -0.0 GB" 로 새지 않는다
        let mut s = sample_snap();
        s.as_obj_mut().unwrap().insert("running".to_string(), JVal::Arr(vec![]));
        let v = render_view(&s, "", 2000.0, &[]);
        let body: String = v.iter().map(|(_, _, d)| d.as_str()).collect::<Vec<_>>().join("\n");
        assert!(body.contains("빌드 줄 사용 0.0 GB"), "got={body}");
        assert!(!body.contains("-0.0"), "got={body}");
    }
}

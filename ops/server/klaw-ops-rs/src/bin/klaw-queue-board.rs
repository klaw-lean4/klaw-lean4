//! 빌드 줄 현황판: Discord 채널에 메시지 하나를 고정해 두고 그 메시지만 고친다 (#254).
//! Python `ops/server/bin/klaw-queue-board`의 Rust 포팅. `klaw-queue --status --json`을 읽는다.

use klaw_ops::{
    home_dir, install_stop_handlers, json_escape, now_unix, parse_json, read_env_file,
    stop_requested, utc_iso8601, write_atomic, DiscordClient, JVal, BLUE, GREEN, GREY, PURPLE, RED,
    YELLOW,
};
use std::collections::{BTreeMap, VecDeque};
use std::env;
use std::fs;
use std::process::Command;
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
const G: f64 = 1073741824.0; // 2^30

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

pub fn escape_text(name: &str, repo: &str, max_chars: usize) -> String {
    let chars: Vec<char> = name.chars().collect();
    let trimmed = if chars.len() <= max_chars {
        name.to_string()
    } else {
        let mut s: String = chars[..max_chars.saturating_sub(1)].iter().collect();
        s.push('…');
        s
    };
    let mut escaped = String::with_capacity(trimmed.len() + 8);
    for ch in trimmed.chars() {
        if matches!(ch, '\\' | '*' | '_' | '~' | '`' | '|' | '>' | '[' | ']' | '(' | ')' | '<' | '@') {
            escaped.push('\\');
        }
        escaped.push(ch);
    }
    if repo.is_empty() {
        return escaped;
    }
    // #숫자 -> [#숫자](https://github.com/{repo}/issues/숫자)
    let mut out = String::with_capacity(escaped.len() + 32);
    let bytes = escaped.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'#' {
            let mut j = i + 1;
            while j < bytes.len() && bytes[j].is_ascii_digit() {
                j += 1;
            }
            if j > i + 1 {
                let num = &escaped[i + 1..j];
                out.push_str(&format!("[#{num}](https://github.com/{repo}/issues/{num})"));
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

pub fn span(sec: f64) -> String {
    let total = sec.max(0.0) as u64;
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
    format!("{:.1}", x / G)
}

pub fn bar(x: f64, total: f64, n: usize) -> String {
    let k = if total > 0.0 {
        ((n as f64) * x / total).round().clamp(0.0, n as f64) as usize
    } else {
        0
    };
    format!("`{}{}`", "█".repeat(k), "░".repeat(n - k))
}

pub fn spark(xs: &[f64], total: f64) -> String {
    if total <= 0.0 {
        return String::new();
    }
    const BARS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
    xs.iter()
        .map(|&x| {
            let idx = ((8.0 * x / total) as usize).min(7);
            BARS[idx]
        })
        .collect()
}

pub fn core_grid(cores: &[f64], cols: usize) -> String {
    let cells: Vec<String> = cores
        .iter()
        .enumerate()
        .map(|(i, &c)| {
            let k = (4.0 * c).round().clamp(0.0, 4.0) as usize;
            format!("{i:>2} {}{}{:>4.0}%", "█".repeat(k), "░".repeat(4 - k), 100.0 * c)
        })
        .collect();
    let lines: Vec<String> = cells.chunks(cols.max(1)).map(|ch| ch.join(" ")).collect();
    format!("```\n{}\n```", lines.join("\n"))
}

pub struct CpuTracker {
    cores: BTreeMap<usize, (u64, u64)>,
    jobs: BTreeMap<u64, (u64, f64)>,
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
        let Ok(text) = fs::read_to_string("/proc/stat") else { return out };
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

    pub fn usage(&mut self, now_cores: BTreeMap<usize, (u64, u64)>) -> Vec<f64> {
        let mut out = Vec::with_capacity(now_cores.len());
        for (&i, &(busy, total)) in &now_cores {
            let (b, t) = self.cores.get(&i).copied().unwrap_or((busy, total));
            let u = if total > t {
                ((busy.saturating_sub(b)) as f64 / (total - t) as f64).clamp(0.0, 1.0)
            } else {
                0.0
            };
            out.push(u);
        }
        self.cores = now_cores;
        out
    }

    pub fn job(&mut self, pid: u64, usec: u64, at: f64) -> Option<f64> {
        let old = self.jobs.insert(pid, (usec, at));
        old.and_then(|(u0, t0)| {
            if at > t0 {
                Some(((usec.saturating_sub(u0)) as f64 / 1e6 / (at - t0)).max(0.0))
            } else {
                None
            }
        })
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
    format!("{badge} · PSI(10s) CPU `{cs:.1}%` · Mem `{ms:.1}%`{mem_note} · IO `{iof:.1}%`")
}

pub fn steady(snap: &mut JVal, shown: &mut BTreeMap<String, f64>) {
    let mut next_shown = BTreeMap::new();
    if let Some(JVal::Arr(wait)) = snap.as_obj_mut().and_then(|o| o.get_mut("waiting")) {
        for t in wait.iter_mut() {
            let id = t.get("id").and_then(JVal::as_str).unwrap_or("").to_string();
            if let Some(eta) = t.get("eta").and_then(JVal::as_f64) {
                let final_eta = if let Some(&old) = shown.get(&id) {
                    if (old - eta).abs() < ETA_SLACK { old } else { eta }
                } else {
                    eta
                };
                if let Some(obj) = t.as_obj_mut() {
                    obj.insert("eta".to_string(), JVal::Num(final_eta));
                }
                next_shown.insert(id, final_eta);
            }
        }
    }
    *shown = next_shown;
}

fn head_part(snap: &JVal, repo: &str, trend: &[f64], max_chars: usize) -> String {
    let run = snap.get("running").and_then(JVal::as_arr).unwrap_or(&[]);
    let m = snap.get("mem");
    let used = m.and_then(|x| x.get("used")).and_then(JVal::as_f64).unwrap_or(0.0);
    let total = m.and_then(|x| x.get("total")).and_then(JVal::as_f64).unwrap_or(1.0);
    let swap = m.and_then(|x| x.get("swap")).and_then(JVal::as_f64).unwrap_or(0.0);
    let swap_used = m.and_then(|x| x.get("swap_used")).and_then(JVal::as_f64).unwrap_or(0.0);
    let budget = snap.get("budget").and_then(JVal::as_f64).unwrap_or(0.0);
    let cap_cpu = snap.get("cap_cpu").and_then(JVal::as_f64).unwrap_or(0.0);
    let cores: Vec<f64> = snap
        .get("cores")
        .and_then(JVal::as_arr)
        .map(|a| a.iter().filter_map(JVal::as_f64).collect())
        .unwrap_or_default();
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
            "-# 최근 {}분 {}",
            trend.len() * (TREND_SEC as usize) / 60,
            spark(trend, total)
        ));
    }
    let core_sum: f64 = cores.iter().sum();
    lines.push(String::new());
    lines.push(format!(
        "**CPU** {} **{core_sum:.1}** / {} 코어 사용",
        bar(core_sum, cores.len() as f64, 20),
        cores.len()
    ));
    lines.push(format!(
        "-# 빌드 줄 사용 {run_cpu:.1} · 할당 {res_cpu:.1} / {cap_cpu:.0} 코어 (할당은 예약. 코어가 남으면 넘겨 씀)"
    ));
    lines.push(core_grid(&cores, 3));
    if let Some(psi) = snap.get("psi").filter(|v| v.as_obj().map(|o| !o.is_empty()).unwrap_or(false)) {
        lines.push(format!("-# {}", psi_badge(psi, m)));
    }
    let outsider = snap.get("outsider").and_then(JVal::as_str).unwrap_or("");
    let n_run = run.len() + usize::from(!outsider.is_empty());
    lines.push(format!("**도는 중 {n_run}**"));
    if !outsider.is_empty() {
        lines.push(format!("🔒 {} · 혼자 돎", escape_text(outsider, repo, max_chars)));
    }
    for r in run {
        let lane = r.get("lane").and_then(JVal::as_str).unwrap_or("");
        let icon = if lane.is_empty() { "▶️" } else { lane_icon(lane) };
        let name = r.get("name").and_then(JVal::as_str).unwrap_or("?");
        let start = r.get("start").and_then(JVal::as_i64).unwrap_or(0);
        let rused = r.get("used").and_then(JVal::as_f64).unwrap_or(0.0);
        let rmem = r.get("res_mem").and_then(JVal::as_f64).unwrap_or(0.0);
        let rcpu = r.get("res_cpu").and_then(JVal::as_f64).unwrap_or(0.0);
        let cused = r.get("cpu_used").and_then(JVal::as_f64);
        let cused_str = cused.map(|v| format!("{v:.1}")).unwrap_or_else(|| "–".to_string());
        lines.push(format!(
            "{icon} {} · <t:{start}:R> 시작\n{} 메모리 {} / {} GB\n{} CPU {cused_str} / {rcpu:.1} 코어",
            escape_text(name, repo, max_chars),
            bar(rused, rmem, 12),
            gb(rused),
            gb(rmem),
            bar(cused.unwrap_or(0.0), rcpu, 12)
        ));
    }
    if run.is_empty() && outsider.is_empty() {
        lines.push("-# 없음".to_string());
    }
    lines.join("\n")
}

fn wait_part(snap: &JVal, repo: &str, max_chars: usize, now: f64, limit: Option<usize>) -> String {
    let mut wait: Vec<&JVal> = snap.get("waiting").and_then(JVal::as_arr).unwrap_or(&[]).iter().collect();
    wait.sort_by(|a, b| {
        let ea = a.get("eta").and_then(JVal::as_f64).unwrap_or(0.0);
        let eb = b.get("eta").and_then(JVal::as_f64).unwrap_or(0.0);
        ea.partial_cmp(&eb).unwrap_or(std::cmp::Ordering::Equal)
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
        let eta = t.get("eta").and_then(JVal::as_f64);
        let eta_str = match eta {
            Some(e) if e > now => format!("<t:{}:R>", e as i64),
            _ => "곧 시작".to_string(),
        };
        let mem_str = if alone {
            "혼자".to_string()
        } else {
            format!("{:.0} GB · {cpu:.1}코어", mem / G)
        };
        lines.push(format!(
            "`{i:>2}` {} · p{prio} · {mem_str} · {eta_str}",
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
    let mut clean = String::with_capacity(raw.len());
    let mut bt_run = 0usize;
    for ch in raw.chars() {
        let c = if ch == '\t' { ' ' } else { ch };
        if c.is_control() {
            continue;
        }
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

fn done_part(snap: &JVal, repo: &str, max_chars: usize, log_width: usize) -> String {
    let done = snap.get("done").and_then(JVal::as_arr).unwrap_or(&[]);
    let mut lines = Vec::new();
    for h in done {
        let rc = h.get("rc").and_then(JVal::as_i64).unwrap_or(1);
        let mark = if rc == 0 {
            "✅".to_string()
        } else {
            format!("❌ 종료 코드 {rc} ·")
        };
        let name = h.get("name").and_then(JVal::as_str).unwrap_or("?");
        let dur = h.get("dur").and_then(JVal::as_f64).unwrap_or(0.0);
        let anon = h.get("anon").and_then(JVal::as_f64).unwrap_or(0.0);
        let at = h.get("at").and_then(JVal::as_i64).unwrap_or(0);
        lines.push(format!(
            "{mark} {} · {} · 최대 {} GB · <t:{at}:R>",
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
    lines.push("-# ✅ 는 종료 코드 0 이라는 뜻입니다. 검사 통과 여부는 로그에서 확인합니다".to_string());
    lines.join("\n")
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
    let run = snap.get("running").and_then(JVal::as_arr).unwrap_or(&[]);
    let wait = snap.get("waiting").and_then(JVal::as_arr).unwrap_or(&[]);
    let done = snap.get("done").and_then(JVal::as_arr).unwrap_or(&[]);
    let outsider = snap.get("outsider").and_then(JVal::as_str).unwrap_or("");
    let n = run.len() + usize::from(!outsider.is_empty());
    let w = wait.len();
    let m = snap.get("mem");
    let used = m.and_then(|x| x.get("used")).and_then(JVal::as_f64).unwrap_or(0.0);
    let total = m.and_then(|x| x.get("total")).and_then(JVal::as_f64).unwrap_or(1.0).max(1.0);
    let cores: Vec<f64> = snap
        .get("cores")
        .and_then(JVal::as_arr)
        .map(|a| a.iter().filter_map(JVal::as_f64).collect())
        .unwrap_or_default();
    let cpu_pct = if cores.is_empty() {
        0.0
    } else {
        100.0 * cores.iter().sum::<f64>() / cores.len() as f64
    };
    let has_bypass = run.iter().any(|r| r.get("lane").and_then(JVal::as_str) == Some("bypass"));
    let psi_high = snap.get("psi").map(|p| psi_state(p, m).0 == "pressure").unwrap_or(false);
    let paused = !snap.get("paused").and_then(JVal::as_str).unwrap_or("").is_empty();
    let mem_pct = (100.0 * used / total) as u64;
    let title = format!(
        "🏗️ 빌드 줄 · 도는 중 {n} · 기다리는 중 {w} · 메모리 {mem_pct}% · CPU {cpu_pct:.0}%{}",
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
    let mut tries: Vec<(&str, usize, Option<usize>, usize, usize)> = vec![
        (repo, 60, None, log_lines, log_width),
        ("", 60, None, log_lines, log_width),
    ];
    if log_lines > 3 {
        tries.push(("", 60, None, 3, log_width));
    }
    if log_lines > 2 {
        tries.push(("", 48, None, 2, narrow_width));
    }
    if log_lines >= 1 {
        tries.push(("", 32, None, 1, narrow_width));
        tries.push(("", 18, None, 1, 48));
    }
    tries.push(("", 32, None, 0, 0));
    tries.push(("", 18, None, 0, 0));
    let mut k = w.min(40);
    loop {
        tries.push(("", 18, Some(k), 0, 0));
        if k == 0 {
            break;
        }
        k = k.saturating_sub(5);
    }
    for (link, size, limit, eff_lines, eff_width) in tries {
        let mut out = vec![(title.clone(), color, head_part(snap, link, trend, size))];
        if let Some(log_desc) = logs_part(snap, link, size, eff_lines, eff_width) {
            out.push(("📜 실행 중 빌드 로그".to_string(), color, log_desc));
        }
        out.push((
            format!("⏳ 기다리는 중 {w} · 예상 시작 순"),
            color,
            wait_part(snap, link, size, now, limit),
        ));
        if !done.is_empty() {
            out.push(("🏁 최근 끝남".to_string(), color, done_part(snap, link, size, eff_width)));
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

fn snapshot(cpu: &mut CpuTracker) -> Option<JVal> {
    let qbin = env::var("KLAW_QUEUE").unwrap_or_else(|_| "klaw-queue".to_string());
    let out = Command::new(&qbin).args(["--status", "--json"]).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let mut data = parse_json(text.trim())?;
    let cores = cpu.usage(CpuTracker::read_proc_stat());
    if let Some(obj) = data.as_obj_mut() {
        obj.insert("cores".to_string(), JVal::Arr(cores.into_iter().map(JVal::Num).collect()));
    }
    Some(data)
}

fn sent_at(mid: &str) -> f64 {
    let id: u64 = mid.parse().unwrap_or(0);
    (((id >> 22) + 1420070400000) as f64) / 1000.0
}

fn publish(
    client: &DiscordClient,
    cfg: &BTreeMap<String, String>,
    st: &mut BTreeMap<String, JVal>,
    state_path: &std::path::Path,
    parts: &[(String, u32, String)],
    foot: &str,
) -> Result<(), String> {
    let ts = utc_iso8601(now_unix() as i64);
    let mut embeds = Vec::new();
    for (idx, (t, c, d)) in parts.iter().enumerate() {
        if idx + 1 == parts.len() {
            embeds.push(format!(
                "{{\"title\":{},\"color\":{c},\"description\":{},\"footer\":{{\"text\":{}}},\"timestamp\":{}}}",
                json_escape(t),
                json_escape(d),
                json_escape(foot),
                json_escape(&ts)
            ));
        } else {
            embeds.push(format!(
                "{{\"title\":{},\"color\":{c},\"description\":{}}}",
                json_escape(t),
                json_escape(d)
            ));
        }
    }
    let body = format!(
        "{{\"content\":\"\",\"embeds\":[{}],\"allowed_mentions\":{{\"parse\":[]}}}}",
        embeds.join(",")
    );
    let old = st.get("mid").and_then(JVal::as_str).map(String::from);
    if let Some(ref mid) = old {
        if now_unix() - sent_at(mid) < ROTATE {
            let cid = st.get("channel").and_then(JVal::as_str).unwrap_or("");
            match client.call("PATCH", &format!("/channels/{cid}/messages/{mid}"), Some(&body)) {
                Ok(_) => return Ok(()),
                Err(e) if !e.contains("HTTP 404") => return Err(e),
                Err(_) => {}
            }
        }
    }
    let chan_name = cfg.get("CHANNEL").map(String::as_str).unwrap_or("build-queue");
    let cid = client.find_channel_id(chan_name)?;
    let post_body = format!(
        "{{\"content\":\"\",\"embeds\":[{}],\"allowed_mentions\":{{\"parse\":[]}},\"flags\":4096}}",
        embeds.join(",")
    );
    let resp = client.call("POST", &format!("/channels/{cid}/messages"), Some(&post_body))?;
    let new_mid = resp.get("id").and_then(JVal::as_str).unwrap_or("").to_string();
    let prev_cid = st.get("channel").and_then(JVal::as_str).map(String::from);
    st.insert("channel".to_string(), JVal::Str(cid));
    st.insert("mid".to_string(), JVal::Str(new_mid));
    let _ = write_atomic(state_path, &JVal::Obj(st.clone()).to_json());
    if let (Some(mid), Some(pcid)) = (old, prev_cid) {
        let _ = client.call("DELETE", &format!("/channels/{pcid}/messages/{mid}"), None);
    }
    Ok(())
}

fn main() {
    let cfg_dir = home_dir().join(".config/klaw");
    let mut cfg = read_env_file(&cfg_dir.join("health.env"));
    cfg.remove("CHANNEL");
    cfg.extend(read_env_file(&cfg_dir.join("queue-board.env")));
    let repo = cfg.get("REPO").cloned().unwrap_or_default();
    let log_lines: usize = cfg
        .get("LOG_LINES")
        .cloned()
        .or_else(|| env::var("LOG_LINES").ok())
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(DEFAULT_LOG_LINES);
    let log_width: usize = cfg
        .get("LOG_WIDTH")
        .cloned()
        .or_else(|| env::var("LOG_WIDTH").ok())
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(DEFAULT_LOG_WIDTH)
        .max(20);

    let mut cpu = CpuTracker::new();
    if env::args().any(|a| a == "--print") {
        let _ = snapshot(&mut cpu);
        thread::sleep(Duration::from_secs(2));
        if let Some(snap) = snapshot(&mut cpu) {
            for (t, _, d) in render_view_with_opts(&snap, &repo, now_unix(), &[], log_lines, log_width) {
                println!("== {t}\n{d}\n");
            }
        }
        return;
    }

    let Some(client) = DiscordClient::from_cfg(&cfg) else {
        eprintln!("Discord 설정(DISCORD_BOT_TOKEN) 이 없음");
        std::process::exit(1);
    };
    let state_path = cfg_dir.join("queue-board.json");
    let mut st: BTreeMap<String, JVal> = fs::read_to_string(&state_path)
        .ok()
        .and_then(|s| parse_json(&s))
        .and_then(|v| v.as_obj().cloned())
        .unwrap_or_default();
    let mut shown = BTreeMap::new();
    let mut trend: VecDeque<f64> = VecDeque::with_capacity(TREND_N);
    let mut last: Option<Vec<(String, u32, String)>> = None;
    let mut sent = 0.0f64;
    let mut sampled = 0.0f64;
    let mut wait_secs = POLL;
    install_stop_handlers();

    while !stop_requested() {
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
            let v = render_view_with_opts(&snap, &repo, now, &tv, log_lines, log_width);
            if last.as_ref() != Some(&v) || now - sent >= HEARTBEAT {
                match publish(&client, &cfg, &mut st, &state_path, &v, "5초마다 확인하고, 바뀌면 이 메시지를 고칩니다") {
                    Ok(()) => {
                        last = Some(v);
                        sent = now;
                        wait_secs = POLL;
                    }
                    Err(e) => {
                        eprintln!("klaw-queue-board: {e}");
                        wait_secs = (wait_secs * 2).min(120);
                    }
                }
            }
        } else {
            wait_secs = (wait_secs * 2).min(120);
        }
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(wait_secs) && !stop_requested() {
            thread::sleep(Duration::from_millis(200));
        }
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
                "mem": {{"total": {}, "used": {}, "swap": {}, "swap_used": {}}},
                "running": [{{"id": "r", "name": "check.sh #12", "start": 1000, "res_mem": {}, "res_cpu": 2, "used": {}, "cpu_used": 1.5}}],
                "waiting": [
                    {{"id": "a", "name": "나중", "prio": 5, "eta": 5000, "mem": {}, "cpu": 2.0, "alone": false}},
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
        assert_eq!(c.usage(m1), vec![0.0, 0.0]);
        let m2 = BTreeMap::from([(0, (150, 1100)), (1, (100, 1100))]);
        assert_eq!(c.usage(m2), vec![0.5, 1.0]);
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
    fn test_steady_eta() {
        let mut shown = BTreeMap::new();
        let mut s = sample_snap();
        steady(&mut s, &mut shown);
        let mut s2 = sample_snap();
        if let Some(JVal::Arr(w)) = s2.as_obj_mut().and_then(|o| o.get_mut("waiting")) {
            w[0].as_obj_mut().unwrap().insert("eta".to_string(), JVal::Num(5060.0));
        }
        steady(&mut s2, &mut shown);
        let eta = s2.get("waiting").unwrap().as_arr().unwrap()[0]
            .get("eta")
            .unwrap()
            .as_f64()
            .unwrap();
        assert_eq!(eta, 5000.0);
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
                    r#"{"name": "corpus", "rc": 137, "dur": 120.0, "anon": 4294967296, "at": 1500, "last_log": "Killed (OOM) `check`"}"#,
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
                r#"{{"id": "r{i}", "name": "build-{i}", "lane": "build", "start": 1000, "res_mem": {}, "res_cpu": 2, "used": {}, "cpu_used": 1.0}}"#,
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
}

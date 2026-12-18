//! OS 전반 동적 리소스 스케줄러 엔진.
//!
//! - 다중 레인(bypass / interactive / build / heavy / background)
//! - EDF-SRPT + DRF + Simulated Annealing / Iterated Local Search 백필링 배치
//! - 무유휴(Work-Conserving) 동적 예약 회수 + EWMA 트렌드 헤드룸
//! - 다차원 은행원 안전성 검사 + PSI 기반 Safe Soft-Overcommit
//! - Gradient-AIMD 적응형 동시성(슬롯) 제어
//! - 탄력 작업 몫(share) + 히스테리시스(GrantState)

use std::collections::{BTreeMap, HashMap};
use std::time::{Duration, Instant};

use crate::sysfs::{MemTelemetry, PsiTelemetry};

pub const G: u64 = 1 << 30;
pub const M: u64 = 1 << 20;
pub const DEFAULT_DUR: f64 = 600.0;
pub const DEFAULT_HEAVY_DUR: f64 = 4.0 * 3600.0;
pub const DEFAULT_CPU: f64 = 3.0;
pub const MIN_SAMPLES: usize = 3;
pub const KEEP_FREE: u64 = 2 * G;
pub const GRANT_SEC: f64 = 3.0;
pub const RAISE_SEC: f64 = 15.0;
pub const MIN_CPU: f64 = 1.0;
pub const START_MEM: u64 = 4 * G;
pub const WARM_SEC: f64 = 60.0;
pub const HIGH_SLACK: u64 = G;
pub const MAX_SIZE_BYTES: u64 = 1u64 << 50; // 1 PiB (< i64::MAX, f64 53비트 정확도 이내)
pub const PRIO_MIN: i64 = -1000;
pub const PRIO_MAX: i64 = 1000;
pub const AGE_SEC_MIN: i64 = 1;
pub const AGE_SEC_MAX: i64 = 86_400 * 365;
pub const SLOT_START: usize = 4;
pub const SLOT_SEC: f64 = 10.0;
pub const BLOCK_SEC: f64 = 600.0;
pub const PSI_GATE_AVAIL_BYTES: u64 = 16 * G;
pub const PSI_GATE_AVAIL_RATIO: f64 = 0.35;
pub const SWAP_THRASH_MB_S: f64 = 2.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Lane {
    Bypass = 0,
    Interactive = 1,
    Build = 2,
    Heavy = 3,
    Background = 4,
}

impl Lane {
    pub fn as_str(&self) -> &'static str {
        match self {
            Lane::Bypass => "bypass",
            Lane::Interactive => "interactive",
            Lane::Build => "build",
            Lane::Heavy => "heavy",
            Lane::Background => "background",
        }
    }

    pub fn from_str(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "bypass" | "urgent" | "emergency" => Some(Lane::Bypass),
            "interactive" | "fast" | "rt" => Some(Lane::Interactive),
            "build" | "default" | "normal" => Some(Lane::Build),
            "heavy" | "corpus" | "batch" => Some(Lane::Heavy),
            "background" | "bg" | "idle" => Some(Lane::Background),
            _ => None,
        }
    }

    pub fn infer(bypass: bool, heavy: bool, prio: i64) -> Self {
        if bypass {
            Lane::Bypass
        } else if heavy {
            Lane::Heavy
        } else if prio <= 2 {
            Lane::Interactive
        } else if prio >= 8 {
            Lane::Background
        } else {
            Lane::Build
        }
    }

    pub fn base_cpu_weight(&self) -> u32 {
        match self {
            Lane::Bypass => 1000,
            Lane::Interactive => 400,
            Lane::Build => 100,
            Lane::Heavy => 80,
            Lane::Background => 20,
        }
    }

    pub fn base_io_weight(&self) -> u32 {
        match self {
            Lane::Bypass => 1000,
            Lane::Interactive => 400,
            Lane::Build => 100,
            Lane::Heavy => 60,
            Lane::Background => 15,
        }
    }

    /// 바이패스/긴급 작업이 메모리를 확보할 때 선점(cgroup.freeze) 후보로 삼을 수 있는가.
    pub fn preemptible(&self) -> bool {
        matches!(self, Lane::Background | Lane::Build)
    }
}

#[derive(Debug, Clone)]
pub struct Job {
    pub id: String,
    pub dur: f64,
    pub mem: u64,
    pub cpu: f64,
    pub heavy: bool,
    pub cls: i64,
    pub seq: u128,
    pub serial_on_heavy: bool,
    pub deadline: Option<f64>,
}

#[derive(Debug, Clone)]
pub struct HistEntry {
    pub dur: f64,
    pub cpu: f64,
    pub anon: u64,
    pub rc: i32,
    /// cgroup 표본이 실제로 잡힌 실행인지 (#658). 표본 없는 0-CPU 성공 기록은 예측에서 뺀다.
    pub measured: bool,
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct RunInfo {
    pub id: String,
    pub pid: u32,
    pub start: f64,
    pub mem: u64,
    pub res_mem: u64,
    pub res_cpu: f64,
    pub used: u64,
    pub claim: Option<u64>,
    pub min_mem: Option<u64>,
    pub start_mem: u64,
    pub start_cpu: f64,
    pub known: bool,
    pub ask: u64,
    pub cpu_limit: Option<f64>,
    pub rate: Option<f64>,
    pub growth_rate: f64,
    pub high_throttled: bool,
    pub lane: Lane,
    pub prio: i64,
    pub heavy: bool,
    pub serial_on_heavy: bool,
    pub exclusive: bool,
}

impl RunInfo {
    pub fn held(&self) -> u64 {
        if self.min_mem.is_some() || self.claim.is_some() {
            self.res_mem.max(self.used)
        } else {
            self.res_mem
        }
    }
}

// ---------- 배치(EDF-SRPT + DRF + Simulated Annealing / ILS) ----------

type ClassScore = (f64, f64, f64); // (마감 초과 패널티, 완료 시각 합, 묶음 끝 시각)

fn score_less(a: &[ClassScore], b: &[ClassScore]) -> bool {
    for (x, y) in a.iter().zip(b.iter()) {
        if (x.0 - y.0).abs() > 1e-6 {
            return x.0 < y.0;
        }
        if (x.1 - y.1).abs() > 1e-6 {
            return x.1 < y.1;
        }
        if (x.2 - y.2).abs() > 1e-6 {
            return x.2 < y.2;
        }
    }
    a.len() < b.len()
}

pub fn place(
    order: &[Job],
    running: &[Job],
    cap_mem: u64,
    cap_cpu: f64,
) -> (HashMap<String, f64>, Vec<ClassScore>) {
    // (start, end, mem, cpu, heavy, serial_on_heavy)
    let mut placed: Vec<(f64, f64, u64, f64, bool, bool)> = running
        .iter()
        .map(|j| {
            (
                0.0,
                j.dur,
                j.mem.min(cap_mem),
                j.cpu.min(cap_cpu),
                j.heavy,
                j.serial_on_heavy,
            )
        })
        .collect();
    let has_heavy = running.iter().any(|j| j.heavy) || order.iter().any(|j| j.heavy);
    let mut starts = HashMap::with_capacity(order.len());
    let mut ends: BTreeMap<i64, f64> = BTreeMap::new();
    let mut sums: BTreeMap<i64, f64> = BTreeMap::new();
    let mut late: BTreeMap<i64, f64> = BTreeMap::new();
    let mut cand_times: Vec<f64> = Vec::with_capacity(placed.len() + order.len() + 2);

    for j in order {
        let mem = j.mem.min(cap_mem);
        let cpu = j.cpu.min(cap_cpu);
        cand_times.clear();
        cand_times.push(0.0);
        for p in &placed {
            cand_times.push(p.1);
        }
        cand_times.sort_by(|a, b| a.total_cmp(b));
        cand_times.dedup_by(|a, b| (*a - *b).abs() < 1e-9);

        let mut chosen_t = 0.0;
        for &t in &cand_times {
            let t_end = t + j.dur;
            let mut ok = true;
            // 창 안의 시작 시각들과 t에서 자원 제약을 검사한다
            let mut check_points: Vec<f64> = Vec::with_capacity(16);
            check_points.push(t);
            for p in &placed {
                if p.0 < t_end && p.1 > t && p.0 > t {
                    check_points.push(p.0);
                }
            }
            for x in check_points {
                let mut sum_m: u64 = 0;
                let mut sum_c: f64 = 0.0;
                let mut any_heavy = false;
                let mut any_serial = false;
                for p in &placed {
                    if p.0 <= x && x < p.1 {
                        sum_m = sum_m.saturating_add(p.2);
                        sum_c += p.3;
                        if p.4 {
                            any_heavy = true;
                        }
                        if p.5 {
                            any_serial = true;
                        }
                    }
                }
                if sum_m.saturating_add(mem) > cap_mem
                    || sum_c + cpu > cap_cpu + 1e-9
                    || (j.heavy && any_heavy)
                    || (has_heavy && j.serial_on_heavy && any_serial)
                {
                    ok = false;
                    break;
                }
            }
            if ok {
                chosen_t = t;
                break;
            }
        }
        let end_t = chosen_t + j.dur;
        starts.insert(j.id.clone(), chosen_t);
        placed.push((chosen_t, end_t, mem, cpu, j.heavy, j.serial_on_heavy));
        let e = ends.entry(j.cls).or_insert(0.0);
        if end_t > *e {
            *e = end_t;
        }
        *sums.entry(j.cls).or_insert(0.0) += end_t;
        let lateness = j
            .deadline
            .map(|dl| (end_t - dl).max(0.0))
            .unwrap_or(0.0);
        *late.entry(j.cls).or_insert(0.0) += lateness;
    }

    let scores = ends
        .keys()
        .map(|c| (late[c], sums[c], ends[c]))
        .collect();
    (starts, scores)
}

struct XorShift64(u64);

impl XorShift64 {
    fn new(seed: u64) -> Self {
        Self(if seed == 0 { 0x9e3779b97f4a7c15 } else { seed })
    }
    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    fn next_usize(&mut self, n: usize) -> usize {
        (self.next_u64() as usize) % n
    }
    fn next_f64(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / ((1u64 << 53) as f64)
    }
}

pub fn plan(
    waiting: &[Job],
    running: &[Job],
    cap_mem: u64,
    cap_cpu: f64,
    fixed: bool,
    budget_s: f64,
    seed: u64,
) -> HashMap<String, f64> {
    if waiting.is_empty() {
        return HashMap::new();
    }
    if fixed {
        return place(waiting, running, cap_mem, cap_cpu).0;
    }

    let dom_share = |j: &Job| -> f64 {
        let ms = (j.mem as f64 / cap_mem.max(1) as f64).min(1.0);
        let cs = (j.cpu / cap_cpu.max(0.1)).min(1.0);
        ms.max(cs).max(if j.heavy { 1.0 } else { 0.0 })
    };
    let area = |j: &Job| -> f64 { j.dur * dom_share(j) };

    // 7가지 휴리스틱 초기해: SRPT/SJF, DRF, Area, EDF, LPT, Reverse-Area, FIFO
    let mut best_order: Vec<Job> = Vec::new();
    let mut best_res: Option<(HashMap<String, f64>, Vec<ClassScore>)> = None;

    for mode in 0..7 {
        let mut order = waiting.to_vec();
        order.sort_by(|a, b| {
            a.cls
                .cmp(&b.cls)
                .then_with(|| {
                    let ka = match mode {
                        0 => a.dur,
                        1 => dom_share(a),
                        2 => area(a),
                        3 => a.deadline.unwrap_or(a.dur + 1e9),
                        4 => -a.dur,
                        5 => -area(a),
                        _ => 0.0,
                    };
                    let kb = match mode {
                        0 => b.dur,
                        1 => dom_share(b),
                        2 => area(b),
                        3 => b.deadline.unwrap_or(b.dur + 1e9),
                        4 => -b.dur,
                        5 => -area(b),
                        _ => 0.0,
                    };
                    ka.total_cmp(&kb)
                })
                .then_with(|| a.seq.cmp(&b.seq))
        });
        let r = place(&order, running, cap_mem, cap_cpu);
        if best_res
            .as_ref()
            .map(|b| score_less(&r.1, &b.1))
            .unwrap_or(true)
        {
            best_order = order;
            best_res = Some(r);
        }
    }

    // 같은 우선순위 묶음 목록
    let mut cls_groups: BTreeMap<i64, Vec<usize>> = BTreeMap::new();
    for (i, j) in best_order.iter().enumerate() {
        cls_groups.entry(j.cls).or_default().push(i);
    }
    let groups: Vec<Vec<usize>> = cls_groups
        .into_values()
        .filter(|g| g.len() > 1)
        .collect();

    if groups.is_empty() {
        return best_res.unwrap().0;
    }

    let mut rng = XorShift64::new(seed);
    let stop = Instant::now() + Duration::from_secs_f64(budget_s.max(0.005));
    let mut cur_order = best_order.clone();
    let mut cur_res = best_res.as_ref().unwrap().clone();
    let mut stuck = 0usize;
    let max_iters = 4000usize;

    let apply_move = |order: &mut Vec<Job>, rng: &mut XorShift64| {
        let g = &groups[rng.next_usize(groups.len())];
        let mut ia = rng.next_usize(g.len());
        let mut ib = rng.next_usize(g.len());
        if ia == ib {
            ib = (ia + 1) % g.len();
        }
        let a = g[ia];
        let b = g[ib];
        let op = rng.next_usize(3);
        if op == 0 {
            order.swap(a, b);
        } else if op == 1 {
            let item = order.remove(a);
            order.insert(b, item);
        } else {
            if ia > ib {
                std::mem::swap(&mut ia, &mut ib);
            }
            let lo = g[ia];
            let hi = g[ib];
            order[lo..=hi].reverse();
        }
    };

    for iter in 0..max_iters {
        if iter % 32 == 0 && Instant::now() >= stop {
            break;
        }
        let mut cand = cur_order.clone();
        apply_move(&mut cand, &mut rng);
        let r = place(&cand, running, cap_mem, cap_cpu);
        let improved = score_less(&r.1, &cur_res.1);
        // Simulated Annealing 수락 확률 (초반 지역 최적 탈출)
        let temp = (1.0 - (iter as f64 / max_iters as f64)) * 0.05;
        let accept = if improved {
            true
        } else if temp > 1e-4 && r.1.len() == cur_res.1.len() {
            let cur_sum: f64 = cur_res.1.iter().map(|s| s.1).sum();
            let new_sum: f64 = r.1.iter().map(|s| s.1).sum();
            let same_late = r
                .1
                .iter()
                .zip(cur_res.1.iter())
                .all(|(x, y)| x.0 <= y.0 + 1e-6);
            if same_late && cur_sum > 1.0 && new_sum > cur_sum {
                let rel_delta = (new_sum - cur_sum) / cur_sum;
                rng.next_f64() < (-rel_delta / temp).exp()
            } else {
                false
            }
        } else {
            false
        };

        if accept {
            cur_order = cand;
            cur_res = r;
            if improved {
                stuck = 0;
                if score_less(&cur_res.1, &best_res.as_ref().unwrap().1) {
                    best_order = cur_order.clone();
                    best_res = Some(cur_res.clone());
                }
            } else {
                stuck += 1;
            }
        } else {
            stuck += 1;
        }

        if stuck > 80 {
            // Iterated Local Search perturbation
            cur_order = best_order.clone();
            for _ in 0..3 {
                apply_move(&mut cur_order, &mut rng);
            }
            cur_res = place(&cur_order, running, cap_mem, cap_cpu);
            stuck = 0;
        }
    }

    best_res.unwrap().0
}

// ---------- 예상치·동적 헤드룸·은행원 알고리즘·Gradient-AIMD ----------

pub fn is_heavy_name(name: &str) -> bool {
    let low = name.to_ascii_lowercase();
    name.contains("코퍼스")
        || low.contains("corpus")
        || name.contains("릴리스 빌드")
        || name.contains("릴리즈 빌드")
        || name.contains("전체 빌드")
        || name.contains("측정")
}

pub fn is_build_name(name: &str) -> bool {
    let low = name.to_ascii_lowercase();
    name.contains("코퍼스")
        || low.contains("corpus")
        || name.contains("릴리스 빌드")
        || name.contains("릴리즈 빌드")
        || name.contains("전체 빌드")
}

pub fn is_exclusive_name(name: &str) -> bool {
    let low = name.to_ascii_lowercase();
    name.contains("벤치") || low.contains("bench")
}

fn is_kbuild_token(tok: &str) -> bool {
    let t = tok.trim_matches(|c| matches!(c, '"' | '\'' | ';' | '&' | '|'));
    t == "kbuild"
        || t == "kbuild.py"
        || t.ends_with("/kbuild")
        || t.ends_with("/kbuild.py")
}

fn is_python_exe(tok: &str) -> bool {
    let base = tok.rsplit('/').next().unwrap_or(tok);
    base == "python"
        || base == "python3"
        || base.starts_with("python3.")
}

fn is_shell_exe(tok: &str) -> bool {
    let base = tok.rsplit('/').next().unwrap_or(tok);
    matches!(base, "sh" | "bash" | "zsh" | "dash")
}

fn shell_snippet_runs_kbuild(script: &str) -> bool {
    // 셸 구문 안의 각 명령 위치(문장 시작, &&/||/;/| 직후, env/python 다음)에 kbuild 가 오는 경우만 판정한다.
    for seg in script.split([';', '|', '&', '\n']) {
        let mut after_py = false;
        for raw in seg.split_whitespace() {
            let tok = raw.trim_matches(|c| matches!(c, '"' | '\''));
            if tok.is_empty() {
                continue;
            }
            if !after_py {
                if tok.contains('=') && !tok.starts_with('-') && !tok.contains('/') {
                    continue;
                }
                let base = tok.rsplit('/').next().unwrap_or(tok);
                if matches!(base, "env" | "nice" | "ionice" | "time" | "timeout") {
                    continue;
                }
                if is_kbuild_token(tok) {
                    return true;
                }
                if is_python_exe(tok) {
                    after_py = true;
                    continue;
                }
                break;
            } else {
                if tok.starts_with('-') {
                    continue;
                }
                if is_kbuild_token(tok) {
                    return true;
                }
                break;
            }
        }
    }
    false
}

pub fn is_heavy_cmd(cmd: &[String]) -> bool {
    let mut i = 0;
    // env / nice / ionice 같은 선행 래퍼와 VAR=VAL 을 건너뛴다.
    while i < cmd.len() {
        let tok = cmd[i].as_str();
        if tok.contains('=') && !tok.starts_with('-') && !tok.contains('/') {
            i += 1;
            continue;
        }
        let base = tok.rsplit('/').next().unwrap_or(tok);
        if base == "env" {
            i += 1;
            while i < cmd.len() && (cmd[i].starts_with('-') || cmd[i].contains('=')) {
                i += 1;
            }
            continue;
        }
        if matches!(base, "nice" | "ionice") {
            i += 1;
            while i < cmd.len() && cmd[i].starts_with('-') {
                let flag = cmd[i].as_str();
                i += 1;
                if matches!(flag, "-n" | "-c") && i < cmd.len() {
                    i += 1;
                }
            }
            continue;
        }
        break;
    }
    let Some(exe) = cmd.get(i).map(String::as_str) else {
        return false;
    };
    if is_kbuild_token(exe) {
        return true;
    }
    if is_python_exe(exe) {
        let mut j = i + 1;
        while j < cmd.len() {
            let a = cmd[j].as_str();
            if a == "-c" || a == "-m" {
                return cmd.get(j + 1).map(|s| is_kbuild_token(s)).unwrap_or(false);
            }
            if a.starts_with('-') {
                j += 1;
                continue;
            }
            return is_kbuild_token(a);
        }
        return false;
    }
    if is_shell_exe(exe) {
        let mut j = i + 1;
        while j < cmd.len() {
            let a = cmd[j].as_str();
            if a == "-c" || a == "-lc" || a == "-ec" {
                return cmd
                    .get(j + 1)
                    .map(|s| shell_snippet_runs_kbuild(s))
                    .unwrap_or(false);
            }
            if a.starts_with('-') {
                j += 1;
                continue;
            }
            return is_kbuild_token(a);
        }
        return false;
    }
    false
}

pub fn job_key(name: &str) -> String {
    let first_tok = name.split_whitespace().next().unwrap_or("");
    if first_tok == "check.sh"
        || first_tok.ends_with("/check.sh")
        || name.starts_with("actions check")
    {
        return "check.sh".to_string();
    }
    let mut out = Vec::new();
    for tok in name.split_whitespace() {
        let stripped = tok.trim_start_matches('#');
        if tok.starts_with('#') && !stripped.is_empty() && stripped.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        if (7..=40).contains(&tok.len())
            && tok.chars().all(|c| c.is_ascii_hexdigit())
            && tok.chars().any(|c| c.is_ascii_digit())
        {
            continue;
        }
        // 순수 숫자 토큰이나 날짜/구분 숫자(예: 2026-12-17, 123)는 정규화하되,
        // 영문/한글과 결합된 식별자 숫자(klaw2, klaw3, lean4)는 보존한다.
        let is_pure_numeric_or_date = tok
            .chars()
            .any(|c| c.is_ascii_digit())
            && tok
                .chars()
                .all(|c| c.is_ascii_digit() || matches!(c, '-' | '_' | '.' | ':' | '/'));
        if is_pure_numeric_or_date {
            continue;
        }
        out.push(tok.to_string());
    }
    let joined = out.join(" ");
    if joined.is_empty() {
        name.to_string()
    } else {
        joined
    }
}

pub fn estimate(
    name: &str,
    req_mem: u64,
    req_cpu: Option<f64>,
    heavy: bool,
    build: bool,
    min_mem: Option<u64>,
    hist: &[HistEntry],
) -> (f64, u64, f64) {
    let ok: Vec<&HistEntry> = hist
        .iter()
        .filter(|h| h.rc == 0 && h.measured)
        .rev()
        .take(10)
        .collect();
    let mut durs: Vec<f64> = ok.iter().map(|h| h.dur).collect();
    durs.sort_by(|a, b| a.total_cmp(b));
    let long_build = heavy && (is_build_name(name) || build);
    let d = if !durs.is_empty() {
        durs[(durs.len() * 3 / 4).min(durs.len() - 1)]
    } else if long_build {
        DEFAULT_HEAVY_DUR
    } else {
        DEFAULT_DUR
    };

    let mut cpus: Vec<f64> = ok
        .iter()
        .map(|h| h.cpu / h.dur.max(1.0))
        .collect();
    cpus.sort_by(|a, b| a.total_cmp(b));
    let cpu = req_cpu.unwrap_or_else(|| {
        if !cpus.is_empty() {
            cpus[cpus.len() / 2].max(0.5)
        } else {
            DEFAULT_CPU
        }
    });

    if let Some(el) = min_mem {
        return (d.max(5.0), el.min(req_mem), MIN_CPU);
    }

    let mut mem = req_mem;
    if ok.len() >= MIN_SAMPLES && !heavy {
        let max_anon = hist
            .iter()
            .rev()
            .filter(|h| h.measured)
            .take(10)
            .map(|h| h.anon)
            .max()
            .unwrap_or(0);
        let est = ((max_anon as f64) * 1.5) as u64 + G;
        mem = mem.min(est);
    }
    (d.max(5.0), mem, cpu)
}

/// 현황판 표시용 예상 소요·총 CPU 시간 (#854). 스케줄러의 보수적 p75(`estimate`)와 달리
/// 최근 표본에 가중치를 둔 강건 EWMA를 쓴다. 실측 이력 백테스트에서 p75(최근 10개)보다
/// 중앙 절대오차가 작았다. 이미 예상치를 넘겨 도는 작업은 `floor`(경과·누적 CPU)보다
/// 오래 걸린 과거 표본들의 평균으로 조건부 예상치를 다시 잡아, 진행률이 99%에
/// 오래 붙어 있지 않게 한다. 표본이 없으면 `None`.
pub fn display_estimate(hist: &[HistEntry], dur_floor: f64, cpu_floor: f64) -> Option<(f64, f64, usize)> {
    let ok: Vec<&HistEntry> = hist
        .iter()
        .filter(|h| h.rc == 0 && h.measured && h.dur > 0.0 && h.cpu > 0.0)
        .collect();
    if ok.is_empty() {
        return None;
    }
    let recent = &ok[ok.len().saturating_sub(15)..];
    let durs: Vec<f64> = recent.iter().map(|h| h.dur).collect();
    let cpus: Vec<f64> = recent.iter().map(|h| h.cpu).collect();
    Some((
        conditional_estimate(&durs, dur_floor),
        conditional_estimate(&cpus, cpu_floor),
        ok.len(),
    ))
}

fn median(vals: &[f64]) -> f64 {
    let mut v: Vec<f64> = vals.to_vec();
    v.sort_by(|a, b| a.total_cmp(b));
    let n = v.len();
    if n % 2 == 1 {
        v[n / 2]
    } else {
        (v[n / 2 - 1] + v[n / 2]) / 2.0
    }
}

/// 이상치를 중앙값 3배로 눌러 둔 EWMA(최근 표본 가중 α=0.5, 최대 10개).
fn robust_ewma(vals: &[f64]) -> f64 {
    let cap = median(vals) * 3.0;
    let tail = &vals[vals.len().saturating_sub(10)..];
    let mut e = tail[0].min(cap);
    for &v in &tail[1..] {
        e = 0.5 * v.min(cap) + 0.5 * e;
    }
    e
}

fn conditional_estimate(vals: &[f64], floor: f64) -> f64 {
    let base = robust_ewma(vals);
    if floor <= base {
        return base;
    }
    let cap = (median(vals) * 3.0).max(floor * 1.25);
    let excess: Vec<f64> = vals
        .iter()
        .map(|&v| v.min(cap))
        .filter(|&v| v > floor)
        .collect();
    if excess.is_empty() {
        // 과거 최장보다 오래 도는 중: 전형적 소요의 1/4만큼 더 걸린다고 본다.
        floor + 0.25 * base
    } else {
        (excess.iter().sum::<f64>() / excess.len() as f64).max(floor * 1.05)
    }
}

pub fn start_mem(
    min_mem: Option<u64>,
    exclusive: bool,
    hist: &[HistEntry],
    claim: u64,
) -> u64 {
    if min_mem.is_some() || exclusive {
        return claim;
    }
    let ok: Vec<u64> = hist
        .iter()
        .filter(|h| h.rc == 0 && h.measured)
        .rev()
        .take(10)
        .map(|h| h.anon)
        .collect();
    if ok.len() >= MIN_SAMPLES {
        let max_ok = ok.into_iter().max().unwrap_or(0);
        claim.min(((max_ok as f64) * 1.1) as u64 + G / 2)
    } else {
        claim.min(START_MEM)
    }
}

pub fn floor_mem(start_mem: u64, known: bool, elapsed: f64) -> u64 {
    if known || elapsed < WARM_SEC {
        start_mem
    } else {
        0
    }
}

/// 동적 헤드룸: 메모리가 안정적이면 유휴 예약을 더 공격적으로 회수하고,
/// 증가 중이거나 memory.high 쓰로틀링이 감지되면 즉시 헤드룸을 확장한다.
pub fn dynamic_headroom(used: u64, growth_rate: f64, high_throttled: bool, contended: bool) -> u64 {
    let base = if contended && !high_throttled && growth_rate <= (16 * M) as f64 {
        // 경합 중이고 안정적이면 타이트하게 회수해 유휴 자원을 최소화
        (512 * M).max(used / 8)
    } else {
        (2 * G).max(used / 4)
    };
    let trend_pad = if growth_rate > 0.0 {
        (growth_rate * 5.0) as u64
    } else {
        0
    };
    let throttle_pad = if high_throttled { G } else { 0 };
    base.saturating_add(trend_pad).saturating_add(throttle_pad)
}

/// 은행원 안전성 검사.
/// 탄력 작업도 실제 점유량(`held()`)을 할당량으로 계상한다: anon 메모리는 `memory.high`만으로 즉시 회수되지 않으므로
/// 최소값(`min_mem`)까지 즉시 축소된다고 가정할 수 없다 (#690).
pub fn safe_banker(run: &[RunInfo], cap_mem: u64) -> bool {
    let mut jobs: Vec<(u64, u64)> = run
        .iter()
        .map(|r| {
            let a = r.held();
            if let Some(m) = r.min_mem {
                (a, m.max(a))
            } else {
                let c = r.claim.unwrap_or(0).max(a);
                (a, c)
            }
        })
        .collect();
    let total_alloc: u64 = jobs.iter().fold(0u64, |acc, (a, _)| acc.saturating_add(*a));
    if total_alloc > cap_mem {
        return false;
    }
    let mut free = cap_mem - total_alloc;
    jobs.sort_by_key(|(a, c)| c.saturating_sub(*a));
    for (alloc, claim) in jobs {
        let need = claim.saturating_sub(alloc);
        if need > free {
            return false;
        }
        free = free.saturating_add(alloc);
    }
    true
}

/// 가용 메모리가 이 문턱 이상이면 페이지 캐시 회수·순수 디스크 IO로 튄 PSI를 메모리 압박으로 보지 않는다.
pub fn mem_psi_gate_bytes(total: u64) -> u64 {
    if total == 0 {
        0
    } else {
        PSI_GATE_AVAIL_BYTES.min(((total as f64) * PSI_GATE_AVAIL_RATIO) as u64)
    }
}

#[derive(Debug, Clone, Default)]
#[allow(dead_code)]
pub struct EffectivePsi {
    pub raw: PsiTelemetry,
    pub mem_pressure_active: bool,
    pub mem_some10: f64,
    pub mem_full10: f64,
    pub io_thrashing: bool,
    pub disk_io_busy: bool,
    pub cpu_some10: f64,
    pub swap_in_mb_s: f64,
}

impl EffectivePsi {
    pub fn level(&self) -> &'static str {
        if self.mem_some10 > 10.0 || self.mem_full10 > 2.0 || self.io_thrashing {
            "pressure"
        } else if self.mem_some10 > 3.0 || self.cpu_some10 > 70.0 {
            "warn"
        } else if self.disk_io_busy {
            "io_busy"
        } else {
            "ok"
        }
    }
}

/// 순수 디스크 IO 대기와 실제 메모리 부족/스왑 스래싱을 구분한다.
pub fn evaluate_psi(psi: &PsiTelemetry, mem: &MemTelemetry, swap_in_mb_s: f64) -> EffectivePsi {
    let swap_thrash = swap_in_mb_s >= SWAP_THRASH_MB_S;
    let mem_pressure_active = if mem.total == 0 {
        true
    } else {
        mem.available < mem_psi_gate_bytes(mem.total) || swap_thrash
    };
    let mem_some10 = if mem_pressure_active { psi.mem_some10 } else { 0.0 };
    let mem_full10 = if mem_pressure_active { psi.mem_full10 } else { 0.0 };
    let io_thrashing = mem_pressure_active
        && psi.io_full10 > 40.0
        && (psi.mem_some10 > 3.0 || psi.mem_full10 > 0.5 || swap_thrash);
    let disk_io_busy = !io_thrashing && psi.io_full10 > 40.0;
    EffectivePsi {
        raw: psi.clone(),
        mem_pressure_active,
        mem_some10,
        mem_full10,
        io_thrashing,
        disk_io_busy,
        cpu_some10: psi.cpu_some10,
        swap_in_mb_s,
    }
}

/// Safe Soft-Overcommit:
/// 정적 claim 합이 크더라도, 실질 메모리/스왑 압력이 매우 낮고 실제 메모리 사용량이 예산의 65% 미만이면
/// 유휴 예약분을 활용해 작업이 놀지 않고 즉시 돌 수 있도록 허용한다.
pub fn safe_or_soft_overcommit(run: &[RunInfo], cap_mem: u64, eff: &EffectivePsi) -> bool {
    if safe_banker(run, cap_mem) {
        return true;
    }
    if eff.mem_some10 >= 2.0 || eff.mem_full10 >= 0.5 || eff.io_thrashing {
        return false;
    }
    let sum_held: u64 = run.iter().fold(0u64, |acc, r| acc.saturating_add(r.held()));
    let sum_used: u64 = run.iter().fold(0u64, |acc, r| acc.saturating_add(r.used));
    sum_held <= cap_mem && sum_used <= (cap_mem as f64 * 0.65) as u64
}

/// Gradient-AIMD 적응형 슬롯 제어기.
/// 순수 디스크 IO(disk_io_busy)만으로는 슬롯을 반토막 내지 않고, 실질 메모리/스왑 압박일 때만 축소한다.
/// 상한 `top` 이 0이면 항상 0을 반환하며, 모든 분기에서 반환값은 `top` 을 넘지 않는다 (#690).
pub fn next_slots_gradient(
    n: usize,
    running: usize,
    waiting: usize,
    eff: &EffectivePsi,
    prev_mem_psi: f64,
    top: usize,
) -> usize {
    if top == 0 {
        return 0;
    }
    let mem_grad = if prev_mem_psi.is_finite() {
        eff.mem_some10 - prev_mem_psi
    } else {
        0.0
    };
    if eff.mem_some10 > 10.0
        || eff.mem_full10 > 2.0
        || eff.io_thrashing
        || (mem_grad > 5.0 && eff.mem_some10 > 4.0)
    {
        return (n.min(running) / 2).max(1).min(top);
    }
    if waiting > 0 && running >= n && eff.cpu_some10 < 80.0 {
        // 자원이 매우 여유롭고 대기열이 길면 +2 빠르게 확장
        let step = if waiting >= 2
            && eff.mem_some10 < 2.0
            && !eff.io_thrashing
            && !eff.disk_io_busy
            && eff.cpu_some10 < 50.0
        {
            2
        } else {
            1
        };
        return n.saturating_add(step).min(top).max(1);
    }
    n.min(top).max(1)
}

/// 슬롯 상태 파일에서 읽은 값을 검증하고, 미래 시각·NaN·무한대·음수 등 비정상 상태면 초기화한다 (#690).
/// 반환: `(n, at, prev_psi, prev_pswpin, reset)`.
pub fn sanitize_slots_state(
    n: Option<usize>,
    at: Option<f64>,
    prev_psi: Option<f64>,
    prev_pswpin: Option<u64>,
    now: f64,
    top: usize,
) -> (usize, f64, f64, u64, bool) {
    let default_n = if top == 0 {
        0
    } else {
        SLOT_START.min(top).max(1)
    };
    let at_val = at.unwrap_or(0.0);
    let psi_val = prev_psi.unwrap_or(0.0);
    let bad_state = !at_val.is_finite()
        || at_val < 0.0
        || at_val > now
        || !psi_val.is_finite()
        || psi_val < 0.0;
    if bad_state {
        return (default_n, 0.0, 0.0, 0, true);
    }
    let clamped_n = if top == 0 {
        0
    } else {
        n.unwrap_or(default_n).min(top).max(1)
    };
    (
        clamped_n,
        at_val,
        psi_val,
        prev_pswpin.unwrap_or(0),
        false,
    )
}

/// 대기표 순위(cls, rank0) 계산. 극단 prio·age 에서도 오버플로 랩·0 나눗셈·역방향 에이징이 일어나지 않는다 (#690).
pub fn ticket_rank(prio: i64, age: i64, now_sec: f64, ns: u128) -> (i64, i64) {
    let safe_age = age.clamp(AGE_SEC_MIN, AGE_SEC_MAX);
    let safe_prio = prio.clamp(PRIO_MIN, PRIO_MAX);
    let ticket_sec = (ns as f64) / 1e9;
    let waited = if now_sec.is_finite() && ticket_sec.is_finite() {
        (now_sec - ticket_sec).max(0.0)
    } else {
        0.0
    };
    let age_steps = (waited / (3.0 * safe_age as f64)).min(i64::MAX as f64) as i64;
    let cls = safe_prio.saturating_sub(age_steps);
    let waited_sec = waited.min(i64::MAX as f64) as i64;
    let rank_primary = safe_prio
        .saturating_mul(safe_age)
        .saturating_sub(waited_sec);
    (cls, rank_primary)
}

pub fn cpu_lease(first: f64, rate: Option<f64>, contended: bool) -> f64 {
    match (rate, contended) {
        (Some(r), true) => first.min((r * 1.2).max(0.5)),
        _ => first,
    }
}

/// cgroup v2 memory.high 계산: 메모리가 넉넉할 때는 unmapped 페이지 캐시(file_cache)를 포함해
/// 디스크 읽기 중 인공적인 cgroup 회수 및 메모리 PSI 급등을 막는다.
#[allow(clippy::too_many_arguments)]
pub fn compute_memory_high(
    alone: bool,
    lane: Lane,
    res_mem: u64,
    mem_max: u64,
    cap_mem: u64,
    mapped: u64,
    _file_cache: u64,
    mem_pressure_active: bool,
) -> Option<u64> {
    let top = mem_max.min(cap_mem);
    // 호스트 여유 메모리가 충분할 때(!mem_pressure_active)는 MemoryHigh 를 걸지 않는다.
    // file_cache≈0 으로 시작하는 상태에서 res_mem+slack 에 묶이면 페이지 캐시 증가 자체가 막혀
    // cgroup 내부 회수(Pgscan) 루프와 systemd-oomd 50% 오폭을 유발한다 (#472).
    if alone || lane == Lane::Bypass || !mem_pressure_active || res_mem >= top {
        return None;
    }
    let unit = G / 4;
    let high = ((res_mem.saturating_add(HIGH_SLACK).saturating_add(mapped)) / unit + 1) * unit;
    if high >= top {
        None
    } else {
        Some(high)
    }
}

/// 동적 메모리 몫(lease) 계산.
/// 반환: (새 res_mem, 새 claim, 바라는 need).
pub fn lease(
    me: &RunInfo,
    others: &[RunInfo],
    contended: bool,
    cap_mem: u64,
    eff: &EffectivePsi,
    elapsed: f64,
) -> (u64, u64, u64) {
    let used = me.used;
    let mut now = me.res_mem;
    let mut claim = me.claim.unwrap_or(me.mem);
    let top = me.mem.min(cap_mem);
    if used.saturating_add(G / 2) > claim {
        claim = top;
    }
    let fl = floor_mem(me.start_mem, me.known, elapsed.max(0.0)).min(me.start_mem);
    let head = dynamic_headroom(used, me.growth_rate, me.high_throttled, contended);
    let need = claim.min(fl.max(used.saturating_add(head)));
    let others_held: u64 = others
        .iter()
        .fold(0u64, |acc, r| acc.saturating_add(r.held()));
    let room = cap_mem.saturating_sub(others_held);

    let goals: Vec<u64> = if contended {
        vec![need]
    } else {
        vec![claim, need]
    };
    for goal in goals {
        let new_mem = goal.min(room).max(goal.min(now));
        if new_mem <= now {
            return (new_mem, claim, need);
        }
        let mut sim = others.to_vec();
        let mut me2 = me.clone();
        me2.res_mem = new_mem;
        me2.claim = Some(claim);
        sim.push(me2);
        if safe_or_soft_overcommit(&sim, cap_mem, eff) {
            return (new_mem, claim, need);
        }
    }

    let mut sim_all = others.to_vec();
    let mut me2 = me.clone();
    me2.claim = Some(claim);
    sim_all.push(me2);
    if !safe_banker(&sim_all, cap_mem)
        && others
            .iter()
            .filter(|r| r.min_mem.is_none())
            .all(|r| me.start <= r.start)
    {
        now = now.max(need.min(room));
    }
    (now, claim, need)
}

pub fn fits_budget(run: &[RunInfo], mem: u64, cpu: f64, cap_mem: u64, cap_cpu: f64) -> bool {
    let sum_m: u64 = run.iter().fold(0u64, |acc, r| acc.saturating_add(r.held()));
    let sum_c: f64 = run.iter().map(|r| r.res_cpu).sum();
    sum_m.saturating_add(mem) <= cap_mem && sum_c + cpu <= cap_cpu + 1e-9
}

/// 탄력 작업 몫 계산. 바이패스 작업이 돌고 있으면 즉시 최소 몫으로 양보한다.
pub fn share(
    me: &RunInfo,
    others: &[RunInfo],
    wants: &[(u64, f64)],
    cap_mem: u64,
    cap_cpu: f64,
    free: u64,
) -> (u64, f64) {
    let min_m = me.min_mem.unwrap_or(me.mem);
    if others.iter().any(|r| r.lane == Lane::Bypass) {
        return (min_m, MIN_CPU);
    }
    let el: Vec<&RunInfo> = others.iter().filter(|r| r.min_mem.is_some()).collect();
    let want_m: u64 = wants.iter().map(|w| w.0).sum();
    let want_c: f64 = wants.iter().map(|w| w.1).sum();
    let fixed_m: u64 = others
        .iter()
        .filter(|r| r.min_mem.is_none())
        .map(|r| r.res_mem.max(r.ask))
        .sum();
    let fixed_c: f64 = others
        .iter()
        .filter(|r| r.min_mem.is_none())
        .map(|r| r.res_cpu)
        .sum();
    let el_min_sum: u64 = el.iter().filter_map(|r| r.min_mem).sum();

    let denom = (1 + el.len()) as f64;
    let spare_m = (cap_mem as f64
        - fixed_m as f64
        - want_m as f64
        - min_m as f64
        - el_min_sum as f64)
        / denom;
    let spare_c = (cap_cpu - fixed_c - want_c - MIN_CPU * denom) / denom;

    let others_held: u64 = others.iter().map(|r| r.held()).sum();
    let mut mem = (min_m as f64 + spare_m)
        .min((cap_mem as f64) - (others_held as f64) - (want_m as f64));
    let owed: u64 = others
        .iter()
        .map(|r| r.res_mem.saturating_sub(r.used))
        .sum();
    let free_cap = (me.used as f64) + (free as f64)
        - (owed as f64)
        - (want_m as f64)
        - (KEEP_FREE as f64);
    mem = mem.min(free_cap).min(me.mem as f64).min(cap_mem as f64);

    let others_cpu: f64 = others.iter().map(|r| r.res_cpu).sum();
    let cpu = (MIN_CPU + spare_c)
        .min(cap_cpu - others_cpu - want_c)
        .min(me.cpu_limit.unwrap_or(cap_cpu));

    (mem.max(min_m as f64) as u64, cpu.max(MIN_CPU))
}

#[derive(Debug, Clone)]
pub struct GrantState {
    pub res_mem: u64,
    pub res_cpu: f64,
    pub since: Option<f64>,
    pub level: Option<(u64, f64)>,
    pub raise_sec: f64,
}

impl GrantState {
    pub fn new(res_mem: u64, res_cpu: f64, raise_sec: f64) -> Self {
        Self {
            res_mem,
            res_cpu,
            since: None,
            level: None,
            raise_sec,
        }
    }

    pub fn step(&mut self, now: f64, want: (u64, f64)) -> Option<(u64, f64)> {
        let have = (self.res_mem, self.res_cpu);
        if want.0 <= have.0 && want.1 <= have.1 {
            self.since = None;
            return if want != have { Some(want) } else { None };
        }
        let lvl = match self.level {
            Some(l) if self.since.is_some() => (l.0.min(want.0), l.1.min(want.1)),
            _ => want,
        };
        self.level = Some(lvl);
        let start = *self.since.get_or_insert(now);
        let ripe = now - start >= self.raise_sec;
        let new_m = if ripe && want.0 > have.0 {
            have.0.max(lvl.0)
        } else {
            have.0.min(want.0)
        };
        let new_c = if ripe && want.1 > have.1 {
            have.1.max(lvl.1)
        } else {
            have.1.min(want.1)
        };
        if ripe {
            self.since = None;
        }
        let next = (new_m, new_c);
        if next != have {
            Some(next)
        } else {
            None
        }
    }
}

pub fn parse_size(s: &str) -> Result<u64, String> {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return Err(format!("크기를 읽을 수 없음: {}", s));
    }
    let body = trimmed
        .strip_suffix('B')
        .or_else(|| trimmed.strip_suffix('b'))
        .unwrap_or(trimmed);
    let (body_no_i, has_iec_i) = match body.strip_suffix('i').or_else(|| body.strip_suffix('I')) {
        Some(rest) => (rest, true),
        None => (body, false),
    };
    let (num_str, mult): (&str, f64) = match body_no_i.chars().last() {
        Some('K') | Some('k') => (&body_no_i[..body_no_i.len() - 1], 1024.0),
        Some('M') | Some('m') => (&body_no_i[..body_no_i.len() - 1], 1024.0_f64.powi(2)),
        Some('G') | Some('g') => (&body_no_i[..body_no_i.len() - 1], 1024.0_f64.powi(3)),
        Some('T') | Some('t') => (&body_no_i[..body_no_i.len() - 1], 1024.0_f64.powi(4)),
        _ => {
            if has_iec_i {
                return Err(format!("크기를 읽을 수 없음: {}", s));
            }
            (body_no_i, 1.0)
        }
    };
    // 십진 숫자(선택적 소수점 1개, 앞뒤 각 1자리 이상)만 허용한다. 지수 표기(1e3)와 부호(+/-)를 거부한다 (#690).
    let valid_decimal = !num_str.is_empty() && {
        let mut parts = num_str.split('.');
        match (parts.next(), parts.next(), parts.next()) {
            (Some(int_p), None, None) => {
                !int_p.is_empty() && int_p.bytes().all(|b| b.is_ascii_digit())
            }
            (Some(int_p), Some(frac_p), None) => {
                !int_p.is_empty()
                    && !frac_p.is_empty()
                    && int_p.bytes().all(|b| b.is_ascii_digit())
                    && frac_p.bytes().all(|b| b.is_ascii_digit())
            }
            _ => false,
        }
    };
    if !valid_decimal {
        return Err(format!("크기를 읽을 수 없음: {}", s));
    }
    let val: f64 = num_str
        .parse()
        .map_err(|_| format!("크기를 읽을 수 없음: {}", s))?;
    let prod = val * mult;
    if !prod.is_finite() || prod < 0.0 || prod > (MAX_SIZE_BYTES as f64) {
        return Err(format!("크기가 상한(1PiB)을 넘거나 잘못됨: {}", s));
    }
    let bytes = prod as u64;
    if bytes > MAX_SIZE_BYTES {
        return Err(format!("크기가 상한(1PiB)을 넘거나 잘못됨: {}", s));
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_size() {
        assert_eq!(parse_size("36G").unwrap(), 36 * G);
        assert_eq!(parse_size("1.5G").unwrap(), 3 * G / 2);
        assert_eq!(parse_size("512M").unwrap(), G / 2);
        assert_eq!(parse_size("44GiB").unwrap(), 44 * G);
        assert!(parse_size("많이").is_err());
    }

    #[test]
    fn test_display_estimate_conditional_and_outlier() {
        let hist: Vec<HistEntry> = [100.0, 110.0, 90.0, 100.0, 10000.0]
            .iter()
            .map(|&d| HistEntry { dur: d, cpu: d * 2.0, anon: 0, rc: 0, measured: true })
            .collect();
        // 이상치(10000)는 중앙값 3배로 눌려 예상치가 폭주하지 않는다.
        let (d, c, n) = display_estimate(&hist, 0.0, 0.0).unwrap();
        assert_eq!(n, 5);
        assert!(d > 90.0 && d < 200.0, "dur {d}");
        assert!(c > 180.0 && c < 400.0, "cpu {c}");
        // 이미 예상치를 넘겨 도는 중이면 조건부 예상치가 경과보다 커진다.
        let (d2, _, _) = display_estimate(&hist, 250.0, 0.0).unwrap();
        assert!(d2 > 250.0, "conditional dur {d2}");
        // 과거 최장보다 오래 도는 중이어도 예상치는 경과보다 앞에 있다.
        let (d3, _, _) = display_estimate(&hist, 20000.0, 0.0).unwrap();
        assert!(d3 > 20000.0, "overrun dur {d3}");
        assert!(display_estimate(&[], 0.0, 0.0).is_none());
    }

    #[test]
    fn test_estimate_and_start_mem_ignore_unmeasured_samples() {
        // cgroup 표본이 없던 0-CPU 성공 기록은 예측 표본으로 세지 않는다 (#658).
        let unmeasured: Vec<HistEntry> = (0..5)
            .map(|_| HistEntry {
                dur: 0.5,
                cpu: 0.0,
                anon: 0,
                rc: 0,
                measured: false,
            })
            .collect();
        let (d, mem, cpu) = estimate("cargo build", 12 * G, None, false, false, None, &unmeasured);
        assert_eq!(d, DEFAULT_DUR);
        assert_eq!(mem, 12 * G, "미측정 표본이 예상 메모리를 줄이면 안 됨");
        assert_eq!(cpu, DEFAULT_CPU);
        assert_eq!(start_mem(None, false, &unmeasured, 12 * G), START_MEM);

        let measured: Vec<HistEntry> = (0..3)
            .map(|_| HistEntry {
                dur: 100.0,
                cpu: 200.0,
                anon: 4 * G,
                rc: 0,
                measured: true,
            })
            .collect();
        let (d2, mem2, cpu2) = estimate("cargo build", 12 * G, None, false, false, None, &measured);
        assert_eq!(d2, 100.0);
        assert_eq!(cpu2, 2.0);
        assert_eq!(mem2, 7 * G);
        let expected_sm = ((4 * G) as f64 * 1.1) as u64 + G / 2;
        assert_eq!(start_mem(None, false, &measured, 12 * G), expected_sm);
    }

    #[test]
    fn test_plan_serial_on_heavy_and_edf() {
        let a = Job {
            id: "a".into(),
            dur: 120.0,
            mem: 8 * G,
            cpu: 2.0,
            heavy: false,
            cls: 5,
            seq: 1,
            serial_on_heavy: true,
            deadline: None,
        };
        let b = Job {
            id: "b".into(),
            dur: 120.0,
            mem: 8 * G,
            cpu: 2.0,
            heavy: false,
            cls: 5,
            seq: 2,
            serial_on_heavy: true,
            deadline: None,
        };
        let st = plan(&[a.clone(), b.clone()], &[], 36 * G, 12.0, false, 0.02, 0);
        assert_eq!(st["a"], 0.0);
        assert_eq!(st["b"], 0.0);

        let heavy_run = Job {
            id: "c".into(),
            dur: 1000.0,
            mem: 16 * G,
            cpu: 2.0,
            heavy: true,
            cls: 5,
            seq: 0,
            serial_on_heavy: false,
            deadline: None,
        };
        let st2 = plan(&[a, b], &[heavy_run], 36 * G, 12.0, false, 0.02, 0);
        let mut vals: Vec<f64> = st2.values().copied().collect();
        vals.sort_by(|x, y| x.total_cmp(y));
        assert_eq!(vals, vec![0.0, 120.0]);
    }

    #[test]
    fn test_dynamic_headroom_reclaims_idle_slack() {
        let tight = dynamic_headroom(2 * G, 0.0, false, true);
        let growing = dynamic_headroom(2 * G, (100 * M) as f64, true, true);
        assert!(tight < G);
        assert!(growing > 2 * G);
    }

    #[test]
    fn test_gradient_aimd_slots() {
        let calm_mem = MemTelemetry {
            total: 46 * G,
            available: 41 * G,
            ..Default::default()
        };
        let calm = evaluate_psi(&PsiTelemetry::default(), &calm_mem, 0.0);
        assert_eq!(next_slots_gradient(4, 4, 3, &calm, 0.0, 12), 6);

        // 순수 HDD 디스크 IO(94%) + 페이지 캐시 refault(17%)라도 가용 메모리가 넉넉하면(41G/46G) 슬롯을 줄이지 않는다
        let hdd_io_raw = PsiTelemetry {
            io_some10: 96.4,
            io_full10: 94.1,
            mem_some10: 17.0,
            mem_full10: 17.0,
            ..Default::default()
        };
        let hdd_io = evaluate_psi(&hdd_io_raw, &calm_mem, 0.0);
        assert!(!hdd_io.mem_pressure_active);
        assert!(!hdd_io.io_thrashing);
        assert!(hdd_io.disk_io_busy);
        assert_eq!(hdd_io.level(), "io_busy");
        assert_eq!(next_slots_gradient(4, 4, 3, &hdd_io, 0.0, 12), 5);

        // 실제 메모리 부족(가용 10G/46G)에서의 메모리 PSI 급등은 절반으로 축소한다
        let low_mem = MemTelemetry {
            total: 46 * G,
            available: 10 * G,
            ..Default::default()
        };
        let real_spike = evaluate_psi(
            &PsiTelemetry {
                mem_some10: 15.0,
                ..Default::default()
            },
            &low_mem,
            0.0,
        );
        assert_eq!(real_spike.level(), "pressure");
        assert_eq!(next_slots_gradient(6, 6, 2, &real_spike, 0.0, 12), 3);

        // 스왑 스래싱(swap-in >= 2MB/s + io_full10 > 40%)은 가용 메모리가 남아도 압박으로 본다
        let swap_thrash = evaluate_psi(
            &PsiTelemetry {
                io_full10: 65.0,
                mem_some10: 1.0,
                ..Default::default()
            },
            &calm_mem,
            5.0,
        );
        assert!(swap_thrash.mem_pressure_active);
        assert!(swap_thrash.io_thrashing);
        assert_eq!(swap_thrash.level(), "pressure");
        assert_eq!(next_slots_gradient(6, 6, 2, &swap_thrash, 0.0, 12), 3);
    }

    #[test]
    fn test_soft_overcommit_and_memory_high_with_disk_io() {
        let calm_mem = MemTelemetry {
            total: 46 * G,
            available: 41 * G,
            ..Default::default()
        };
        let hdd_io = evaluate_psi(
            &PsiTelemetry {
                io_full10: 94.1,
                mem_some10: 17.0,
                mem_full10: 17.0,
                ..Default::default()
            },
            &calm_mem,
            0.0,
        );
        let r1 = RunInfo {
            id: "r1".into(),
            pid: 1,
            start: 0.0,
            mem: 30 * G,
            res_mem: 10 * G,
            res_cpu: 2.0,
            used: 8 * G,
            claim: Some(30 * G),
            min_mem: None,
            start_mem: 10 * G,
            start_cpu: 2.0,
            known: true,
            ask: 0,
            cpu_limit: None,
            rate: None,
            growth_rate: 0.0,
            high_throttled: false,
            lane: Lane::Build,
            prio: 5,
            heavy: false,
            serial_on_heavy: false,
            exclusive: false,
        };
        let mut r2 = r1.clone();
        r2.id = "r2".into();
        // 합계 used=16G <= 36G*0.65, held=20G <= 36G -> 순수 디스크 IO 중에는 soft-overcommit 허용
        assert!(safe_or_soft_overcommit(&[r1, r2], 36 * G, &hdd_io));

        // 메모리가 넉넉할 때(!mem_pressure_active)는 memory.high 클램프를 걸지 않는다 (#472)
        let hi_idle = compute_memory_high(false, Lane::Build, 8 * G, 36 * G, 36 * G, 0, 12 * G, false);
        assert!(hi_idle.is_none());
        // 실질 메모리 압박 시에는 file_mapped만 더해 적극 회수한다
        let hi_press = compute_memory_high(false, Lane::Build, 8 * G, 36 * G, 36 * G, 0, 12 * G, true);
        assert!(hi_press.unwrap() < 10 * G);
    }

    #[test]
    fn test_no_memory_high_self_clamp_when_file_cache_starts_at_zero() {
        let hi = compute_memory_high(false, Lane::Heavy, 16 * G, 36 * G, 44 * G, 0, 0, false);
        assert!(hi.is_none());
    }

    #[test]
    fn test_bypass_yields_elastic_share() {
        let me = RunInfo {
            id: "e".into(),
            pid: 1,
            start: 0.0,
            mem: 44 * G,
            res_mem: 36 * G,
            res_cpu: 12.0,
            used: 16 * G,
            claim: None,
            min_mem: Some(16 * G),
            start_mem: 16 * G,
            start_cpu: 1.0,
            known: false,
            ask: 0,
            cpu_limit: Some(12.0),
            rate: None,
            growth_rate: 0.0,
            high_throttled: false,
            lane: Lane::Heavy,
            prio: 5,
            heavy: true,
            serial_on_heavy: false,
            exclusive: false,
        };
        let mut bp = me.clone();
        bp.id = "bp".into();
        bp.lane = Lane::Bypass;
        bp.min_mem = None;
        let (m, c) = share(&me, &[bp], &[], 36 * G, 12.0, 20 * G);
        assert_eq!((m, c), (16 * G, MIN_CPU));
    }

    fn dummy_run(id: &str, mem: u64, res_mem: u64, used: u64) -> RunInfo {
        RunInfo {
            id: id.into(),
            pid: 1,
            start: 0.0,
            mem,
            res_mem,
            res_cpu: 1.0,
            used,
            claim: Some(mem),
            min_mem: None,
            start_mem: res_mem,
            start_cpu: 1.0,
            known: true,
            ask: 0,
            cpu_limit: None,
            rate: None,
            growth_rate: 0.0,
            high_throttled: false,
            lane: Lane::Build,
            prio: 5,
            heavy: false,
            serial_on_heavy: false,
            exclusive: false,
        }
    }

    #[test]
    fn test_safe_banker_counts_elastic_held_and_blocks_overcommit() {
        let mut elastic = dummy_run("el", 44 * G, 32 * G, 40 * G);
        elastic.min_mem = Some(16 * G);
        elastic.claim = None;
        let newcomer = dummy_run("new", 16 * G, 16 * G, 0);
        let calm_mem = MemTelemetry {
            total: 46 * G,
            available: 40 * G,
            ..Default::default()
        };
        let calm = evaluate_psi(&PsiTelemetry::default(), &calm_mem, 0.0);

        // 탄력 작업이 실제로 40G 점유 중이면 cap_mem=36G 에서 은행원·soft-overcommit 모두 거부해야 한다 (#690).
        assert!(!safe_banker(&[elastic.clone(), newcomer.clone()], 36 * G));
        assert!(!safe_or_soft_overcommit(&[elastic, newcomer.clone()], 36 * G, &calm));

        // 탄력 작업이 실제로 최소 몫(16G) 수준으로 줄어든 경우에만 추가 16G 진입이 안전하다.
        let mut shrunk = dummy_run("el2", 44 * G, 16 * G, 12 * G);
        shrunk.min_mem = Some(16 * G);
        shrunk.claim = None;
        assert!(safe_banker(&[shrunk, newcomer], 36 * G));
    }

    #[test]
    fn test_lease_uses_elapsed_time_for_unknown_floor() {
        let mut me = dummy_run("u", 16 * G, 8 * G, 512 * M);
        me.known = false;
        me.start_mem = 8 * G;
        me.claim = Some(16 * G);
        let calm = evaluate_psi(&PsiTelemetry::default(), &MemTelemetry::default(), 0.0);

        // 경과 0초에는 start_mem(8G) 바닥이 유지된다.
        let (res0, _, need0) = lease(&me, &[], true, 36 * G, &calm, 0.0);
        assert_eq!(res0, 8 * G);
        assert_eq!(need0, 8 * G);

        // WARM_SEC(60초) 이후에는 floor=0 이 반영되어 미사용 예약이 실제 사용량+헤드룸으로 회수된다 (#690).
        let (res120, _, need120) = lease(&me, &[], true, 36 * G, &calm, 120.0);
        assert!(need120 < 4 * G, "경과 후 need={} 가 start_mem 아래로 줄어야 함", need120);
        assert!(res120 < 4 * G, "경과 후 res_mem={} 가 회수되어야 함", res120);
    }

    #[test]
    fn test_parse_size_rejects_overflow_scientific_and_unitless_i() {
        assert_eq!(parse_size("0").unwrap(), 0);
        assert_eq!(parse_size("1024T").unwrap(), MAX_SIZE_BYTES);
        for bad in [
            "1e3",
            "1E6",
            "1e30",
            "1e30G",
            "999999999999999999999G",
            "2000T",
            "5i",
            "5iB",
            "-4G",
            "+4G",
            ".5G",
            "5.G",
            "NaN",
            "inf",
        ] {
            assert!(
                parse_size(bad).is_err(),
                "parse_size({:?}) 는 거부되어야 함 (#690)",
                bad
            );
        }
    }

    #[test]
    fn test_ticket_rank_handles_extreme_prio_and_age_without_wrap() {
        let now = 1_700_000_000.0;
        let ns = 1_700_000_000u128 * 1_000_000_000;
        let (cls_hi, rank_hi) = ticket_rank(PRIO_MIN, 3600, now, ns);
        let (cls_lo, rank_lo) = ticket_rank(PRIO_MAX, 3600, now, ns);
        assert!(cls_hi < cls_lo);
        assert!(rank_hi < rank_lo);

        // 극단 입력도 패닉·오버플로 랩 없이 단조성을 유지한다 (#690).
        let (_, r_min) = ticket_rank(i64::MIN, AGE_SEC_MAX, now, ns);
        let (_, r_max) = ticket_rank(i64::MAX, AGE_SEC_MAX, now, ns);
        assert!(r_min < r_max);
        let (_, r_zero_age) = ticket_rank(5, 0, now + 100.0, ns);
        let (_, r_neg_age) = ticket_rank(5, -3600, now + 100.0, ns);
        assert_eq!(r_zero_age, r_neg_age);
    }

    #[test]
    fn test_next_slots_gradient_and_sanitize_state_bounds() {
        let low_mem = MemTelemetry {
            total: 46 * G,
            available: 8 * G,
            ..Default::default()
        };
        let pressure = evaluate_psi(
            &PsiTelemetry {
                mem_some10: 25.0,
                ..Default::default()
            },
            &low_mem,
            0.0,
        );
        let calm = evaluate_psi(&PsiTelemetry::default(), &MemTelemetry::default(), 0.0);

        // top == 0 이면 모든 분기에서 0 을 반환한다 (#690).
        assert_eq!(next_slots_gradient(4, 2, 3, &pressure, 0.0, 0), 0);
        assert_eq!(next_slots_gradient(0, 0, 3, &calm, 0.0, 0), 0);
        assert_eq!(next_slots_gradient(2, 0, 0, &calm, 0.0, 0), 0);

        // 미래 시각·NaN·음수 at 상태는 초기화되어야 한다 (#690).
        let now = 1_700_000_000.0;
        let (n1, at1, _, _, reset1) =
            sanitize_slots_state(Some(4), Some(now + 3600.0), Some(0.0), Some(0), now, 8);
        assert!(reset1);
        assert_eq!(at1, 0.0);
        assert_eq!(n1, SLOT_START);

        let (_, at2, _, _, reset2) =
            sanitize_slots_state(Some(4), Some(f64::NAN), Some(0.0), Some(0), now, 8);
        assert!(reset2);
        assert_eq!(at2, 0.0);

        let (n3, _, _, _, _) =
            sanitize_slots_state(Some(4), Some(now - 5.0), Some(0.0), Some(0), now, 0);
        assert_eq!(n3, 0);
    }

    #[test]
    fn test_fits_budget_checks_non_elastic_without_claim() {
        let mut plain = dummy_run("plain", 30 * G, 30 * G, 28 * G);
        plain.claim = None;
        plain.min_mem = None;
        assert!(!fits_budget(&[plain.clone()], 10 * G, 1.0, 36 * G, 12.0));
        assert!(fits_budget(&[plain], 6 * G, 1.0, 36 * G, 12.0));
    }

    #[test]
    fn test_is_heavy_cmd_and_job_key_avoid_false_collisions() {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert!(is_heavy_cmd(&s(&["python3", "ksem/kbuild.py", "full"])));
        assert!(is_heavy_cmd(&s(&["sh", "-c", "python3 ksem/kbuild.py full"])));
        assert!(is_heavy_cmd(&s(&["env", "FOO=1", "/usr/local/bin/kbuild"])));
        assert!(!is_heavy_cmd(&s(&["git", "diff", "ksem/kbuild.py"])));
        assert!(!is_heavy_cmd(&s(&["echo", "kbuild.py"])));
        assert!(!is_heavy_cmd(&s(&["sh", "-c", "echo kbuild.py"])));

        assert_eq!(job_key("check.sh #123"), "check.sh");
        assert_eq!(job_key("scripts/check.sh #45"), "check.sh");
        assert_eq!(job_key("actions check pr-42"), "check.sh");
        assert_ne!(job_key("review check.sh"), "check.sh");
        assert_ne!(job_key("klaw2 검사"), job_key("klaw3 검사"));
        assert_eq!(job_key("build 2026-12-17 #12"), "build");
    }
}

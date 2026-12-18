//! `ksem/kmem.py` 의 snapshot·Sampler·cgroup_limit (#178, #180): build_stages.json 의 단계별 메모리.
//! 결과에는 영향이 없다(읽기만 한다). 읽을 수 없는 값은 None(null).

use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[cfg(unix)]
#[repr(C)]
struct RUsage {
    times: [i64; 4],
    rest: [i64; 14],
}

#[cfg(unix)]
extern "C" {
    fn getrusage(who: i32, usage: *mut RUsage) -> i32;
    fn sysconf(name: i32) -> i64;
}

#[cfg(unix)]
fn maxrss(who: i32) -> Option<u64> {
    let mut u = RUsage { times: [0; 4], rest: [0; 14] };
    // SAFETY: getrusage 는 넘긴 구조체만 채운다
    let r = unsafe { getrusage(who, &mut u) };
    (r == 0).then(|| u.rest[0] as u64 * 1024) // 리눅스 ru_maxrss 는 KB
}

#[cfg(not(unix))]
fn maxrss(_who: i32) -> Option<u64> {
    None
}

fn read_int(p: &Path) -> Option<u64> {
    let s = std::fs::read_to_string(p).ok()?;
    let s = s.trim();
    if !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit()) {
        s.parse().ok()
    } else {
        None
    }
}

pub fn cgroup_dir() -> Option<PathBuf> {
    let s = std::fs::read_to_string("/proc/self/cgroup").ok()?;
    for line in s.lines() {
        if let Some(rest) = line.strip_prefix("0::") {
            let d = PathBuf::from(format!("/sys/fs/cgroup{}", rest.trim()));
            return d.is_dir().then_some(d);
        }
    }
    None
}

/// 이 프로세스에 걸린 가장 작은 memory.max(바이트). 위쪽 cgroup 까지 본다(루트 cgroup 포함, #865).
fn cgroup_limit_from(start: &Path, root: &Path) -> Option<u64> {
    if !start.starts_with(root) {
        return None;
    }
    let mut d = start.to_path_buf();
    let mut best: Option<u64> = None;
    loop {
        if let Some(v) = read_int(&d.join("memory.max")) {
            best = Some(best.map_or(v, |b| b.min(v)));
        }
        if d == root {
            break;
        }
        match d.parent() {
            Some(p) if p.starts_with(root) => d = p.to_path_buf(),
            _ => break,
        }
    }
    best
}

pub fn cgroup_limit() -> Option<u64> {
    let d = cgroup_dir()?;
    cgroup_limit_from(&d, Path::new("/sys/fs/cgroup"))
}

#[cfg(unix)]
fn page_size() -> u64 {
    // SAFETY: sysconf(_SC_PAGESIZE)
    let v = unsafe { sysconf(30) };
    if v > 0 {
        v as u64
    } else {
        4096
    }
}

#[cfg(not(unix))]
fn page_size() -> u64 {
    4096
}

fn rss_now() -> Option<u64> {
    let s = std::fs::read_to_string("/proc/self/statm").ok()?;
    let n: u64 = s.split_whitespace().nth(1)?.parse().ok()?;
    Some(n * page_size())
}

/// `kmem.snapshot()`: rss, maxrss, children_maxrss, cgroup_current, cgroup_peak
pub fn snapshot() -> serde_json::Map<String, Value> {
    let d = cgroup_dir();
    let cg = |n: &str| d.as_ref().and_then(|d| read_int(&d.join(n)));
    let mut m = serde_json::Map::new();
    m.insert("rss".into(), json!(rss_now()));
    m.insert("maxrss".into(), json!(maxrss(0)));
    m.insert("children_maxrss".into(), json!(maxrss(-1)));
    m.insert("cgroup_current".into(), json!(cg("memory.current")));
    m.insert("cgroup_peak".into(), json!(cg("memory.peak")));
    m
}

fn children(pid: u32) -> Vec<u32> {
    let mut out = vec![];
    if let Ok(rd) = std::fs::read_dir(format!("/proc/{pid}/task")) {
        for t in rd.flatten() {
            if let Ok(s) = std::fs::read_to_string(t.path().join("children")) {
                out.extend(s.split_whitespace().filter_map(|x| x.parse::<u32>().ok()));
            }
        }
    }
    out
}

/// (PSS, Private_Clean+Private_Dirty) 바이트
fn rollup(pid: u32) -> Option<(u64, u64)> {
    let s = std::fs::read_to_string(format!("/proc/{pid}/smaps_rollup")).ok()?;
    let (mut pss, mut prv) = (0u64, 0u64);
    for line in s.lines() {
        let Some((k, v)) = line.split_once(':') else { continue };
        let kb: u64 = match v.split_whitespace().next().and_then(|x| x.parse().ok()) {
            Some(x) => x,
            None => continue,
        };
        match k {
            "Pss" => pss = kb * 1024,
            "Private_Clean" | "Private_Dirty" => prv += kb * 1024,
            _ => {}
        }
    }
    Some((pss, prv))
}

#[derive(Default, Clone, Copy)]
struct Peak {
    pss_total: Option<u64>,
    worker_private: Option<u64>,
    workers: Option<u64>,
}

fn sample(pk: &Mutex<Peak>) {
    let me = std::process::id();
    let (mut seen, mut stack) = (vec![], children(me));
    while let Some(p) = stack.pop() {
        seen.push(p);
        stack.extend(children(p));
    }
    let Some(r0) = rollup(me) else { return };
    let (mut tot, mut wmax, mut n) = (r0.0, 0u64, 0u64);
    for p in seen {
        if let Some(r) = rollup(p) {
            n += 1;
            tot += r.0;
            wmax = wmax.max(r.1);
        }
    }
    let mut k = pk.lock().unwrap();
    k.pss_total = Some(k.pss_total.unwrap_or(0).max(tot));
    k.worker_private = Some(k.worker_private.unwrap_or(0).max(wmax));
    k.workers = Some(k.workers.unwrap_or(0).max(n));
}

/// `kmem.Sampler(interval=2.0)`: 단계가 도는 동안 주 프로세스와 자손(단계 실행 파일·파이썬 조각)의 PSS 합과
/// 자손 하나의 고유 메모리 최고치를 쥔다
pub struct Sampler {
    stop: Arc<AtomicBool>,
    peak: Arc<Mutex<Peak>>,
    t: Option<std::thread::JoinHandle<()>>,
}

impl Sampler {
    pub fn start() -> Sampler {
        let stop = Arc::new(AtomicBool::new(false));
        let peak = Arc::new(Mutex::new(Peak::default()));
        let t = Path::new("/proc/self").is_dir().then(|| {
            let (s, p) = (stop.clone(), peak.clone());
            std::thread::spawn(move || loop {
                sample(&p);
                for _ in 0..20 {
                    if s.load(Ordering::Relaxed) {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
            })
        });
        Sampler { stop, peak, t }
    }

    pub fn finish(mut self) -> serde_json::Map<String, Value> {
        if let Some(t) = self.t.take() {
            self.stop.store(true, Ordering::Relaxed);
            let _ = t.join();
            sample(&self.peak);
        }
        let k = *self.peak.lock().unwrap();
        let mut m = serde_json::Map::new();
        m.insert("pss_total_peak".into(), json!(k.pss_total));
        m.insert("worker_private_peak".into(), json!(k.worker_private));
        m.insert("workers_peak".into(), json!(k.workers));
        m
    }
}

/// 작업자 하나의 고유 메모리 예상치 (`ksem/kpool.py:WORKER_MEM` 과 같은 2 GiB, #259, #362).
pub const WORKER_MEM: u64 = 2 * (1 << 30);

/// GPU 배치 실행(`--gpu local|cuda|rocm|wgpu|remote|auto`) 중 호스트 스테이징 버퍼 메모리 예산 상한 (`512 MiB`, `#456` Track `GPU-F`).
pub const GPU_STAGING_MEM: u64 = 512 * (1 << 20);

static GPU_STAGING_DEPTH: AtomicUsize = AtomicUsize::new(0);

#[cfg(test)]
pub(crate) static TEST_GPU_STAGING_LOCK: Mutex<()> = Mutex::new(());

/// GPU 배치 구간(`[5 sem]`, `[7 check]`, `full` DAG GPU 태스크) 진입 시 참조 계수를 1 올린다.
pub fn enter_gpu_staging() -> usize {
    GPU_STAGING_DEPTH.fetch_add(1, Ordering::SeqCst) + 1
}

/// GPU 배치 구간 종료 시 참조 계수를 1 내리고, 마지막 활성 구간이 닫혀 0 이 되었으면 `true` 를 돌려준다.
pub fn leave_gpu_staging() -> bool {
    let mut cur = GPU_STAGING_DEPTH.load(Ordering::SeqCst);
    while cur > 0 {
        match GPU_STAGING_DEPTH.compare_exchange(cur, cur - 1, Ordering::SeqCst, Ordering::SeqCst) {
            Ok(_) => return cur == 1,
            Err(actual) => cur = actual,
        }
    }
    false
}

/// `lake_*` 진입 전 단일 스레드 테스트 초기화용 강제 리셋 보조자.
#[cfg(test)]
pub fn reset_gpu_staging() -> bool {
    GPU_STAGING_DEPTH.swap(0, Ordering::SeqCst) > 0
}

pub fn is_gpu_staging_active() -> bool {
    GPU_STAGING_DEPTH.load(Ordering::SeqCst) > 0
}

pub fn gpu_staging_reserve_bytes() -> u64 {
    if is_gpu_staging_active() {
        GPU_STAGING_MEM
    } else {
        0
    }
}

/// 빌드 줄(`klaw-queue --elastic`)이 `KLAW_GRANT` 파일에 적어 주는 현재 몫 (#259, #362).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Grant {
    pub mem: u64,
    pub cpu: f64,
}

/// `KLAW_GRANT` 상태. 파일이 있는데 읽지 못하거나 값이 깨진 경우를 "부여 없음"과 구분한다 (#865).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum GrantState {
    Absent,
    Valid(Grant),
    Invalid,
}

/// `KLAW_GRANT` JSON(`{"mem": bytes, "cpu": cores}`)을 엄격하게 읽는다.
pub fn parse_grant_json(s: &str) -> Result<Grant, String> {
    let v: Value = serde_json::from_str(s).map_err(|e| format!("JSON 아님: {e}"))?;
    let Some(obj) = v.as_object() else {
        return Err("JSON 객체가 아님".into());
    };
    let mem = match obj.get("mem") {
        Some(Value::Number(n)) => n.as_u64().ok_or_else(|| "mem 은 0 이상 정수여야 함".to_string())?,
        _ => return Err("mem 이 없거나 숫자가 아님".into()),
    };
    let cpu = match obj.get("cpu") {
        Some(Value::Number(n)) => n.as_f64().ok_or_else(|| "cpu 를 읽지 못함".to_string())?,
        _ => return Err("cpu 가 없거나 숫자가 아님".into()),
    };
    if !cpu.is_finite() || cpu < 0.0 {
        return Err("cpu 가 유효한 범위 밖".into());
    }
    Ok(Grant { mem, cpu })
}

fn grant_state_from_path(p: Option<&std::ffi::OsStr>) -> GrantState {
    let Some(p) = p else {
        return GrantState::Absent;
    };
    if p.is_empty() || p.to_str().is_some_and(|s| s.trim().is_empty()) {
        return GrantState::Absent;
    }
    match std::fs::read_to_string(Path::new(p)) {
        Ok(s) => match parse_grant_json(&s) {
            Ok(g) => GrantState::Valid(g),
            Err(why) => {
                warn_invalid_grant(&why);
                GrantState::Invalid
            }
        },
        Err(e) => {
            warn_invalid_grant(&format!("읽기 실패: {e}"));
            GrantState::Invalid
        }
    }
}

fn warn_invalid_grant(why: &str) {
    static WARNED: AtomicBool = AtomicBool::new(false);
    if !WARNED.swap(true, Ordering::Relaxed) {
        eprintln!("[주의] KLAW_GRANT 부여 파일을 읽지 못해 ({why}) 안전하게 작업자를 최소(1개)로 제한합니다");
    }
}

/// `ksem/kpool.py:grant()` 와 같은 규칙으로 `KLAW_GRANT` JSON(`{"mem": bytes, "cpu": cores}`)을 읽는다.
pub fn grant() -> GrantState {
    grant_state_from_path(std::env::var_os("KLAW_GRANT").as_deref())
}

/// 부여 파일이 있는가(깨졌어도 있는 것으로 본다: 병렬 분할 설정에서 없음으로 접지 않는다).
pub fn grant_present() -> bool {
    !matches!(grant(), GrantState::Absent)
}

/// 부여 메모리 예산. 부여 파일이 깨졌으면 0 으로 두어 동시 실행을 늘리지 않게 한다 (#865).
pub fn grant_mem_budget() -> Option<u64> {
    match grant() {
        GrantState::Absent => None,
        GrantState::Valid(g) => Some(g.mem),
        GrantState::Invalid => Some(0),
    }
}

pub fn cgroup_stat_used(dir: &Path) -> Option<u64> {
    if let Ok(s) = std::fs::read_to_string(dir.join("memory.stat")) {
        let mut sum = 0u64;
        let mut saw = false;
        for line in s.lines() {
            let mut it = line.split_whitespace();
            let (Some(k), Some(v)) = (it.next(), it.next()) else { continue };
            if matches!(k, "anon" | "shmem" | "kernel") {
                if let Ok(n) = v.parse::<u64>() {
                    sum = sum.saturating_add(n);
                    saw = true;
                }
            }
        }
        if saw {
            return Some(sum);
        }
    }
    read_int(&dir.join("memory.current"))
}

/// 이 일(cgroup) 전체가 쓰는 익명·공유·커널 메모리 (`ksem/kpool.py:_used()` 와 같은 식).
pub fn cgroup_used() -> u64 {
    if let Some(d) = cgroup_dir() {
        if let Some(sum) = cgroup_stat_used(&d) {
            return sum;
        }
    }
    rss_now().unwrap_or(0)
}

/// 현재 cgroup 부터 상위 cgroup(`klawqueue.slice` 등)까지 모든 `memory.max` 계층에서
/// 가장 빠듯한 잔여 메모리(`memory.max - used`, 바이트)를 구한다 (#576).
/// 루트 cgroup 의 `memory.max` 도 검사한다 (#865).
fn cgroup_headroom_from(start: &Path, root: &Path, fallback_used: u64) -> Option<u64> {
    if !start.starts_with(root) {
        return None;
    }
    let mut d = start.to_path_buf();
    let mut tightest: Option<u64> = None;
    loop {
        if let Some(limit) = read_int(&d.join("memory.max")) {
            let used = cgroup_stat_used(&d).unwrap_or(fallback_used);
            let rem = limit.saturating_sub(used);
            tightest = Some(tightest.map_or(rem, |prev| prev.min(rem)));
        }
        if d == root {
            break;
        }
        match d.parent() {
            Some(p) if p.starts_with(root) => d = p.to_path_buf(),
            _ => break,
        }
    }
    tightest
}

pub fn cgroup_headroom_bytes() -> Option<u64> {
    let d = cgroup_dir()?;
    cgroup_headroom_from(&d, Path::new("/sys/fs/cgroup"), cgroup_used())
}

/// 호스트 `/proc/meminfo` 의 `MemAvailable` (바이트).
pub fn host_mem_available_bytes() -> Option<u64> {
    let txt = std::fs::read_to_string("/proc/meminfo").ok()?;
    for ln in txt.lines() {
        if let Some(rest) = ln.strip_prefix("MemAvailable:") {
            let kb: u64 = rest.split_whitespace().next()?.parse().ok()?;
            return Some(kb.saturating_mul(1024));
        }
    }
    None
}

/// 부여된 `KLAW_GRANT` 잔여분, 상위 포함 모든 cgroup 계층의 잔여분, 호스트 `MemAvailable` 중
/// 가장 작은 실제 가용 메모리(바이트)를 돌려준다 (#576).
pub fn min_headroom_bytes(
    grant_rem: Option<u64>,
    cgroup_rem: Option<u64>,
    host_avail: Option<u64>,
) -> Option<u64> {
    [grant_rem, cgroup_rem, host_avail]
        .into_iter()
        .flatten()
        .min()
}

pub fn available_mem_bytes() -> Option<u64> {
    match grant() {
        GrantState::Absent => min_headroom_bytes(None, cgroup_headroom_bytes(), host_mem_available_bytes()),
        GrantState::Valid(g) => {
            min_headroom_bytes(Some(g.mem.saturating_sub(cgroup_used())), cgroup_headroom_bytes(), host_mem_available_bytes())
        }
        // 부여를 읽지 못했으면 무제한으로 접지 않는다: 병렬 진입 여유 없음으로 보수적으로 둔다.
        GrantState::Invalid => Some(0),
    }
}

/// `ksem/kpool.py:worker_target()` 와 같은 작업자 수 계산(1 ~ limit).
pub fn worker_target(mem: u64, cpu: f64, base: u64, per: u64, limit: i64) -> i64 {
    let limit = limit.max(1);
    let by_cpu = if cpu.is_finite() && cpu > 0.0 {
        ((cpu + 0.5).floor() as i64).max(1)
    } else {
        1
    };
    let avail = mem.saturating_sub(base);
    let by_mem = if per == 0 { limit } else { (avail / per) as i64 };
    limit.min(by_cpu).min(by_mem).max(1)
}

/// `KLAW_GRANT` 가 있으면 현재 몫(및 활성 GPU 스테이징 버퍼 예약분 `<= 512 MiB`) 안에서 쓸 수 있는 작업자 수(1 ~ limit), 없으면 `limit.max(1)`.
/// 부여 파일을 읽지 못한 비정상 상태는 보수적으로 1 로 제한한다 (#865).
pub fn grant_jobs(limit: i64) -> i64 {
    grant_jobs_with_reserve(limit, gpu_staging_reserve_bytes())
}

pub fn grant_jobs_with_reserve(limit: i64, extra_reserve: u64) -> i64 {
    let limit = limit.max(1);
    match grant() {
        GrantState::Valid(g) => {
            let capped_reserve = extra_reserve.min(GPU_STAGING_MEM);
            let base = cgroup_used().saturating_add(capped_reserve);
            worker_target(g.mem, g.cpu, base, WORKER_MEM, limit)
        }
        GrantState::Absent => limit,
        GrantState::Invalid => 1,
    }
}

/// `KLAW_GRANT` 의 총 부여 몫(현재 사용량 `cgroup_used()` 미차감) 기준 작업자 상한(1 ~ limit).
/// `run_dag` 가 동시 실행 태스크들에 `--jobs` 상한을 분배할 때, 이미 실행 중인 자식의 메모리를
/// `cgroup_used()` 와 `planned` 로 이중 차감해 `--jobs 1` 로 붕괴하는 것을 막는다 (#545).
pub fn grant_budget_jobs(limit: i64) -> i64 {
    let limit = limit.max(1);
    match grant() {
        GrantState::Valid(g) => worker_target(g.mem, g.cpu, 0, WORKER_MEM, limit),
        GrantState::Absent => limit,
        GrantState::Invalid => 1,
    }
}

/// 병렬 서브프로세스 묶음의 (동시 실행 수, 프로세스당 `--jobs`) 예산 분배.
/// `has_grant` 가 false 이면 기존 동작(`max_conc`, `eff_jobs`)을 그대로 유지한다.
pub fn sub_parallel_budget(eff_jobs: i64, max_conc: usize, has_grant: bool) -> (usize, i64) {
    let eff = eff_jobs.max(1);
    let mc = max_conc.max(1);
    if !has_grant {
        return (mc, eff);
    }
    let conc = (eff as usize).min(mc).max(1);
    let per = (eff / conc as i64).max(1);
    (conc, per)
}

#[cfg(test)]
mod tests {
    use super::*;

    const G: u64 = 1 << 30;

    #[test]
    fn worker_target_matches_kpool() {
        assert_eq!(worker_target(36 * G, 12.0, 12 * G, 2 * G, 12), 12);
        assert_eq!(worker_target(36 * G, 12.0, 20 * G, 2 * G, 12), 8);
        assert_eq!(worker_target(16 * G, 12.0, 12 * G, 2 * G, 12), 2);
        assert_eq!(worker_target(16 * G, 12.0, 30 * G, 2 * G, 12), 1);
        assert_eq!(worker_target(36 * G, 3.0, 0, 2 * G, 12), 3);
        assert_eq!(worker_target(36 * G, 12.0, 0, 2 * G, 4), 4);
    }

    #[test]
    fn sub_parallel_budget_respects_grant() {
        assert_eq!(sub_parallel_budget(12, 8, false), (8, 12));
        assert_eq!(sub_parallel_budget(1, 8, true), (1, 1));
        assert_eq!(sub_parallel_budget(2, 8, true), (2, 1));
        assert_eq!(sub_parallel_budget(4, 8, true), (4, 1));
        assert_eq!(sub_parallel_budget(12, 8, true), (8, 1));
        assert_eq!(sub_parallel_budget(12, 2, true), (2, 6));
    }

    #[test]
    fn gpu_staging_reserve_is_capped_at_512_mib_and_reclaims_before_lake() {
        let _guard = TEST_GPU_STAGING_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(GPU_STAGING_MEM, 512 * 1024 * 1024);
        reset_gpu_staging();
        assert_eq!(gpu_staging_reserve_bytes(), 0);

        // 16 GiB 예산에서 기본 사용량 11.75 GiB 일 때:
        // - GPU 비활성(예약 0): 가용 4.25 GiB -> 2 GiB 워커 2개 허용
        // - GPU 활성(스테이징 512 MiB 차감, 중첩 깊이 2여도 상한 512 MiB 유지): 가용 3.75 GiB -> 워커 1개로 감축
        let mem_budget = 16 * G;
        let used = 11 * G + 768 * (1 << 20);
        assert_eq!(worker_target(mem_budget, 8.0, used, WORKER_MEM, 8), 2);

        assert_eq!(enter_gpu_staging(), 1);
        assert_eq!(enter_gpu_staging(), 2);
        assert_eq!(gpu_staging_reserve_bytes(), GPU_STAGING_MEM);
        assert_eq!(
            worker_target(
                mem_budget,
                8.0,
                used.saturating_add(gpu_staging_reserve_bytes()),
                WORKER_MEM,
                8
            ),
            1
        );

        // 첫 태스크 종료 시 아직 깊이 1 이 남으므로 활성 상태 유지, 두 번째 종료 시 0 으로 회수
        assert!(!leave_gpu_staging());
        assert!(is_gpu_staging_active());
        assert!(leave_gpu_staging());
        assert_eq!(gpu_staging_reserve_bytes(), 0);
    }

    #[test]
    fn grant_budget_jobs_avoids_double_deduction() {
        // 16 GiB grant, 12 cpu 에서 이미 자식이 12 GiB 사용 중이어도
        // 총 예산 기준 상한은 8 (per_jobs = 8 / 2 = 4)로 유지되고,
        // 실시간 압박 시점의 worker_target 은 2 로 동적 감속된다 (#545).
        assert_eq!(worker_target(16 * G, 12.0, 0, WORKER_MEM, 12), 8);
        assert_eq!(worker_target(16 * G, 12.0, 12 * G, WORKER_MEM, 12), 2);
    }

    #[test]
    fn min_headroom_bytes_picks_tightest_across_grant_ancestor_cgroup_and_host() {
        // leaf grant 는 18 GiB 남았지만 상위 klawqueue.slice(44 GiB)에 형제 작업이 있어 5 GiB 만 남은 경우
        assert_eq!(min_headroom_bytes(Some(18 * G), Some(5 * G), Some(22 * G)), Some(5 * G));
        assert_eq!(min_headroom_bytes(None, Some(14 * G), Some(9 * G)), Some(9 * G));
        assert_eq!(min_headroom_bytes(None, None, None), None);
    }

    #[test]
    fn cgroup_limit_and_headroom_include_root_cgroup() {
        let dir = std::env::temp_dir().join(format!("klaw_kmem_cg_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let root = dir.join("root");
        let child = root.join("child");
        std::fs::create_dir_all(&child).unwrap();
        std::fs::write(root.join("memory.max"), "1000\n").unwrap();
        std::fs::write(child.join("memory.max"), "800\n").unwrap();

        // 루트만 걸려 있어도 제한을 찾는다
        assert_eq!(cgroup_limit_from(&root, &root), Some(1000));
        // 자식과 루트 중 가장 작은 값
        assert_eq!(cgroup_limit_from(&child, &root), Some(800));
        std::fs::write(child.join("memory.max"), "2000\n").unwrap();
        assert_eq!(cgroup_limit_from(&child, &root), Some(1000), "자식이 커도 루트 memory.max 가 상한");
        // 경로가 root 밖이면 None
        assert_eq!(cgroup_limit_from(&dir, &root), None);

        // headroom: 루트 사용 300 → 700 남음, 자식 사용 600/1000 → 400 남음 → 400
        std::fs::write(child.join("memory.max"), "1000\n").unwrap();
        std::fs::write(root.join("memory.stat"), "anon 300\n").unwrap();
        std::fs::write(child.join("memory.stat"), "anon 600\n").unwrap();
        assert_eq!(cgroup_headroom_from(&child, &root, 0), Some(400));
        // 자식에 제한이 없으면 루트의 잔여 700
        std::fs::remove_file(child.join("memory.max")).unwrap();
        assert_eq!(cgroup_headroom_from(&child, &root, 0), Some(700));
        // 루트 자체에서 시작해도 루트 제한을 본다
        assert_eq!(cgroup_headroom_from(&root, &root, 0), Some(700));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn grant_state_distinguishes_absent_valid_and_corrupt() {
        assert_eq!(grant_state_from_path(None), GrantState::Absent);
        assert_eq!(grant_state_from_path(Some(std::ffi::OsStr::new(""))), GrantState::Absent);
        assert_eq!(grant_state_from_path(Some(std::ffi::OsStr::new("   "))), GrantState::Absent);
        assert_eq!(parse_grant_json("{\"mem\": 1024, \"cpu\": 2.5}").unwrap(), Grant { mem: 1024, cpu: 2.5 });
        assert!(parse_grant_json("{\"mem\": 1.5, \"cpu\": 2}").is_err());
        assert!(parse_grant_json("{\"mem\": -1, \"cpu\": 2}").is_err());
        assert!(parse_grant_json("{\"mem\": \"1024\", \"cpu\": 2}").is_err());
        assert!(parse_grant_json("{\"mem\": 1024}").is_err());
        assert!(parse_grant_json("{\"mem\": 1024, \"cpu\": -1}").is_err());
        assert!(parse_grant_json("not json").is_err());

        let dir = std::env::temp_dir().join(format!("klaw_kmem_grant_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let missing = dir.join("missing.json");
        assert_eq!(grant_state_from_path(Some(missing.as_os_str())), GrantState::Invalid, "지정된 파일이 없으면 부여 없음이 아니라 비정상");
        let corrupt = dir.join("corrupt.json");
        std::fs::write(&corrupt, "{\"mem\": \"oops\"").unwrap();
        assert_eq!(grant_state_from_path(Some(corrupt.as_os_str())), GrantState::Invalid);
        let good = dir.join("good.json");
        std::fs::write(&good, "{\"mem\": 4096, \"cpu\": 2}").unwrap();
        assert_eq!(grant_state_from_path(Some(good.as_os_str())), GrantState::Valid(Grant { mem: 4096, cpu: 2.0 }));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

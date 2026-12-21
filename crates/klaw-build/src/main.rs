//! klaw-build: Rust 단일 파이프라인 구동기 (#180, #366).
//!
//!   klaw-build all --raw D[,D…] --out OUT [--context D,…] [--jobs N] [--incremental] [--no-lean] [--no-sem]
//!                  [--part N/K] [--detc D,…] [--date YYYYMMDD]
//!   klaw-build full --snap DIR --out OUT [--jobs N] [--lake] [--lake-batch N] [--detc] [--law-only] [--no-sem]
//!   klaw-build --build-info
//!
//! 단계마다 Rust 실행 파일(klaw-xml, klaw-resolve, klaw-check, klaw-emit, klaw-tables, klaw-num,
//! klaw-sem, klaw-rec, klaw-norm)을 부르고, 단계 사이는 파일(JSONL)로만 잇는다. Python 을 실행하지 않는다.

mod kmem;
mod knpcache;
mod lean_replay;
mod slice;
mod stage_ckpt;

use klaw_pack::conv::{law_to_pv, pv_to_json};
use indexmap::IndexMap;
use klaw_pack::pickle::PV;
use klaw_pack::pyjson::{indent1, py_float, py_str, std_line, std_string};
use rayon::prelude::*;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Instant;

type R<T> = Result<T, String>;

/// 참·거짓 환경변수(#903): 없거나 비면 기본값, `0`·`false`·`off` 등은 끔, 해석할 수 없는
/// 값은 경고하고 기본값. 값의 존재만 보지 않는다.
pub(crate) fn env_flag(key: &str, default: bool) -> bool {
    match std::env::var(key) {
        Ok(raw) => {
            let t = raw.trim();
            if t.is_empty() {
                return default;
            }
            match t.to_ascii_lowercase().as_str() {
                "1" | "true" | "yes" | "on" | "y" | "t" => true,
                "0" | "false" | "no" | "off" | "n" | "f" | "disabled" | "disable" => false,
                _ => {
                    eprintln!("klaw-build: {key}={t:?} 를 참·거짓으로 해석할 수 없어 기본값({default})을 씁니다");
                    default
                }
            }
        }
        Err(std::env::VarError::NotPresent) => default,
        Err(std::env::VarError::NotUnicode(_)) => {
            eprintln!("klaw-build: {key} 값이 UTF-8 이 아니어서 기본값({default})을 씁니다");
            default
        }
    }
}

fn e<E: std::fmt::Display>(ctx: &str) -> impl FnOnce(E) -> String + '_ {
    move |x| format!("{ctx}: {x}")
}

// ───────────────────────────────────────────────────────── 인자 (klawc.make_parser 와 같은 것)

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum GpuMode {
    #[default]
    Off,
    Local,
    Cuda,
    Rocm,
    Wgpu,
    Remote,
    Auto,
}

impl GpuMode {
    pub(crate) fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "" | "off" | "0" | "false" => Some(Self::Off),
            "local" => Some(Self::Local),
            "cuda" => Some(Self::Cuda),
            "rocm" | "hip" => Some(Self::Rocm),
            "wgpu" | "vulkan" => Some(Self::Wgpu),
            "remote" => Some(Self::Remote),
            "auto" => Some(Self::Auto),
            _ => None,
        }
    }

    pub(crate) fn from_env() -> Result<Self, String> {
        match std::env::var("KLAW_GPU") {
            Ok(v) if !v.trim().is_empty() => Self::parse(&v).ok_or_else(|| {
                format!(
                    "argument KLAW_GPU: invalid choice: '{v}' (choose from off, local, cuda, rocm, wgpu, remote, auto)"
                )
            }),
            _ => Ok(Self::Off),
        }
    }

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Local => "local",
            Self::Cuda => "cuda",
            Self::Rocm => "rocm",
            Self::Wgpu => "wgpu",
            Self::Remote => "remote",
            Self::Auto => "auto",
        }
    }

    pub(crate) fn backend_env(self) -> Option<&'static str> {
        match self {
            Self::Off => None,
            Self::Cuda => Some("cuda"),
            Self::Rocm => Some("rocm"),
            Self::Wgpu => Some("wgpu"),
            Self::Local | Self::Remote | Self::Auto => Some("auto"),
        }
    }

    pub(crate) fn is_active(self) -> bool {
        !matches!(self, Self::Off)
    }
}

/// `[5 sem]` / `[7 check]` 종료 직후 및 `lake_*` 진입 전에 호스트 GPU 스테이징 임시 버퍼를 정리하고 회수 상태를 확인한다.
pub(crate) fn reclaim_gpu_before_lake(tmp_root: Option<&Path>) -> bool {
    if let Some(root) = tmp_root {
        let gpu_stage_dir = root.join("gpu_staging");
        if gpu_stage_dir.exists() {
            let _ = fs::remove_dir_all(&gpu_stage_dir);
        }
    }
    !kmem::is_gpu_staging_active()
}

struct GpuStageGuard {
    active: bool,
    tmp_root: Option<PathBuf>,
}

impl GpuStageGuard {
    fn enter(mode: GpuMode, tmp_root: Option<&Path>) -> Self {
        if mode.is_active() {
            kmem::enter_gpu_staging();
            Self {
                active: true,
                tmp_root: tmp_root.map(Path::to_path_buf),
            }
        } else {
            Self {
                active: false,
                tmp_root: None,
            }
        }
    }
}

impl Drop for GpuStageGuard {
    fn drop(&mut self) {
        if self.active {
            kmem::leave_gpu_staging();
            if let Some(root) = self.tmp_root.as_deref() {
                let gpu_stage_dir = root.join("gpu_staging");
                if gpu_stage_dir.exists() {
                    let _ = fs::remove_dir_all(&gpu_stage_dir);
                }
            }
        }
    }
}

#[derive(Default, Clone)]
struct Args {
    raw: String,
    out: String,
    no_lean: bool,
    no_sem: bool,
    jobs: i64,
    context: String,
    incremental: bool,
    part: String,
    detc: String,
    trty: String,
    ordinance_delegations: String,
    date: String,
    python: String,
    ksem: Option<String>,
    parse_cache: Option<String>,
    parse_cache_readonly: bool,
    files_sha: Option<String>,
    verify_input_sha: bool,
    latest_mst: bool,
    cache_dir: Option<String>,
    store: Option<String>,
    ordin_shard: Option<String>,
    doc: String,
    gpu: GpuMode,
}

fn removed_flag_error(flag: &str) -> Option<&'static str> {
    match flag {
        "--cases" => Some(
            "argument --cases: 제거된 옵션입니다. 판례·해석례·심판례 검사는 --doc prec|expc|decc 빌드를 사용하세요",
        ),
        "--trty-norms" => Some(
            "argument --trty-norms: 제거된 옵션입니다. 조약 규범 검사는 --doc trty 빌드를 사용하세요",
        ),
        _ => None,
    }
}

fn usage_exit(msg: &str) -> ! {
    eprintln!("usage: klaw-build all --raw RAW --out OUT [--doc KIND] [--no-lean] [--no-sem] [--jobs JOBS] [--context CONTEXT] [--incremental] [--part PART] [--detc DETC] [--trty TRTY] [--date DATE] [--python PY] [--ksem DIR] [--parse-cache FILE] [--parse-cache-readonly] [--files-sha FILE] [--verify-input-sha] [--cache-dir DIR]");
    eprintln!("klaw-build: error: {msg}");
    std::process::exit(2)
}

fn is_dec(c: char) -> bool {
    klaw_xml::py::is_decimal(c)
}

fn ascii_digits(s: &str) -> String {
    s.chars()
        .filter_map(|c| klaw_xml::py::decimal_value(c).map(|d| char::from(b'0' + d as u8)))
        .collect()
}

fn valid_ymd(d: &str) -> bool {
    if d.len() != 8 || !d.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    let y: i64 = d[0..4].parse().unwrap_or(0);
    let m: u32 = d[4..6].parse().unwrap_or(0);
    let day: u32 = d[6..8].parse().unwrap_or(0);
    if y < 1 || !(1..=12).contains(&m) || day < 1 {
        return false;
    }
    let leap = (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
    let dim = [31, if leap { 29 } else { 28 }, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31][(m - 1) as usize];
    day <= dim
}

fn parse_ymd(v: &str) -> R<String> {
    if v.is_empty() {
        return Ok(String::new());
    }
    let cs: Vec<char> = v.chars().collect();
    let digits_at = |a: usize, b: usize| -> Option<String> {
        cs.get(a..b)?.iter().map(|c| klaw_xml::py::decimal_value(*c).map(|d| char::from(b'0' + d as u8))).collect()
    };
    let d = if cs.len() == 8 {
        digits_at(0, 8)
    } else if cs.len() == 10 && cs[4] == '-' && cs[7] == '-' {
        match (digits_at(0, 4), digits_at(5, 7), digits_at(8, 10)) {
            (Some(a), Some(b), Some(c)) => Some(format!("{a}{b}{c}")),
            _ => None,
        }
    } else {
        None
    };
    match d {
        Some(d) if valid_ymd(&d) => Ok(d),
        _ => Err(format!("argument --date: 실제 날짜(YYYYMMDD 또는 YYYY-MM-DD)여야 합니다: '{v}'")),
    }
}

/// klawc._ymd: YYYYMMDD 또는 YYYY-MM-DD 꼴의 실제 달력 날짜만 받는다 (#768).
fn ymd(v: &str) -> String {
    parse_ymd(v).unwrap_or_else(|m| usage_exit(&m))
}

/// klaw-xml 과 동일한 0-기반 조각 규약: `0 <= K < N`, `N >= 1` (`--part K/N`, 예: `0/8..7/8`).
fn check_part(v: &str) -> Option<(i64, i64)> {
    let mut it = v.split('/');
    let k: i64 = it.next()?.trim().parse().ok()?;
    let n: i64 = it.next()?.trim().parse().ok()?;
    if it.next().is_some() || n < 1 || k < 0 || k >= n {
        return None;
    }
    Some((k, n))
}

fn parse_args(argv: &[String]) -> Args {
    let env_gpu = GpuMode::from_env().unwrap_or_else(|msg| usage_exit(&msg));
    let mut a = Args { python: "python3".into(), gpu: env_gpu, ..Default::default() };
    let mut cmd = None;
    let mut raw = None;
    let mut out = None;
    let mut seen: HashSet<String> = HashSet::new();
    let mut i = 0;
    while i < argv.len() {
        let x = &argv[i];
        let (k, inline) = match x.split_once('=') {
            Some((k, v)) if k.starts_with("--") => (k.to_string(), Some(v.to_string())),
            _ => (x.clone(), None),
        };
        if k.starts_with("--") && !seen.insert(k.clone()) {
            usage_exit(&format!("argument {k}: 중복 지정할 수 없습니다"));
        }
        let val = |i: &mut usize| -> String {
            if let Some(v) = inline.clone() {
                return v;
            }
            *i += 1;
            match argv.get(*i) {
                Some(v) if !v.starts_with("--") => v.clone(),
                _ => usage_exit(&format!("argument {k}: expected one argument")),
            }
        };
        let flag = |inline: &Option<String>| {
            if inline.is_some() {
                usage_exit(&format!("argument {k}: 값을 받지 않는 플래그입니다"));
            }
        };
        match k.as_str() {
            "--raw" => raw = Some(val(&mut i)),
            "--out" => out = Some(val(&mut i)),
            "--no-lean" => { flag(&inline); a.no_lean = true }
            "--no-sem" => { flag(&inline); a.no_sem = true }
            "--incremental" => { flag(&inline); a.incremental = true }
            "--jobs" => {
                let v = val(&mut i);
                let n: i64 = v.trim().parse().unwrap_or_else(|_| usage_exit(&format!("argument --jobs: invalid int value: '{v}'")));
                if n < 0 {
                    usage_exit(&format!("argument --jobs: 0 이상 정수여야 합니다: '{v}'"));
                }
                a.jobs = n;
            }
            "--context" => a.context = val(&mut i),
            "--part" => {
                let v = val(&mut i);
                let Some((p_k, p_n)) = check_part(&v) else {
                    usage_exit(&format!("argument --part: 0 <= K < N (N >= 1) 인 K/N 꼴이어야 합니다: '{v}'"));
                };
                a.part = format!("{p_k}/{p_n}");
            }
            "--detc" => a.detc = val(&mut i),
            "--trty" => a.trty = val(&mut i),
            "--cases" | "--trty-norms" => {
                usage_exit(removed_flag_error(k.as_str()).expect("removed flag message"))
            }
            "--ordinance-delegations" => a.ordinance_delegations = val(&mut i),
            "--date" => {
                let v = val(&mut i);
                a.date = ymd(&v)
            }
            "--python" => {
                let v = val(&mut i);
                if v.trim().is_empty() {
                    usage_exit("argument --python: 빈 값은 허용되지 않습니다");
                }
                a.python = v;
            }
            "--ksem" => {
                let v = val(&mut i);
                if v.trim().is_empty() {
                    usage_exit("argument --ksem: 빈 값은 허용되지 않습니다");
                }
                a.ksem = Some(v);
            }
            "--parse-cache" => {
                let v = val(&mut i);
                if v.trim().is_empty() {
                    usage_exit("argument --parse-cache: 빈 값은 허용되지 않습니다");
                }
                a.parse_cache = Some(v);
            }
            "--parse-cache-readonly" => { flag(&inline); a.parse_cache_readonly = true }
            "--verify-input-sha" => { flag(&inline); a.verify_input_sha = true }
            "--files-sha" => {
                let v = val(&mut i);
                if v.trim().is_empty() {
                    usage_exit("argument --files-sha: 빈 값은 허용되지 않습니다");
                }
                a.files_sha = Some(v);
            }
            "--latest-mst" => { flag(&inline); a.latest_mst = true }
            "--cache-dir" => {
                let v = val(&mut i);
                if v.trim().is_empty() {
                    usage_exit("argument --cache-dir: 빈 값은 허용되지 않습니다");
                }
                a.cache_dir = Some(v);
            }
            "--store" => {
                let v = val(&mut i);
                if v.trim().is_empty() {
                    usage_exit("argument --store: 빈 값은 허용되지 않습니다");
                }
                a.store = Some(v);
            }
            "--ordin-shard" => {
                let v = val(&mut i);
                if v.trim().is_empty() {
                    usage_exit("argument --ordin-shard: 빈 값은 허용되지 않습니다");
                }
                a.ordin_shard = Some(v);
            }
            "--gpu" => {
                let v = val(&mut i);
                a.gpu = GpuMode::parse(&v).unwrap_or_else(|| {
                    usage_exit(&format!(
                        "argument --gpu: invalid choice: '{v}' (choose from off, local, cuda, rocm, wgpu, remote, auto)"
                    ))
                });
            }
            "--doc" => {
                let v = val(&mut i);
                if !klaw_xml::kdocs::is_valid_doc(&v) {
                    usage_exit(&format!("argument --doc: invalid choice: '{v}' (choose from {})", klaw_xml::kdocs::KINDS.join(", ")));
                }
                a.doc = v;
            }
            s if !s.starts_with('-') && cmd.is_none() => cmd = Some(s.to_string()),
            s => usage_exit(&format!("unrecognized arguments: {s}")),
        }
        i += 1;
    }
    if cmd.as_deref() != Some("all") {
        usage_exit("argument cmd: invalid choice (choose from 'all')");
    }
    if !a.doc.is_empty() && !a.part.is_empty() {
        usage_exit("argument --part: --doc 과 함께 쓸 수 없습니다");
    }
    a.raw = raw.filter(|v| !v.is_empty()).unwrap_or_else(|| usage_exit("the following arguments are required: --raw"));
    a.out = out.filter(|v| !v.is_empty()).unwrap_or_else(|| usage_exit("the following arguments are required: --out"));
    if a.out.contains(',') {
        usage_exit("argument --out: 쉼표(,)가 들어간 경로는 쓸 수 없습니다");
    }
    if a.cache_dir.as_ref().is_some_and(|s| s.contains(',')) {
        usage_exit("argument --cache-dir: 쉼표(,)가 들어간 경로는 쓸 수 없습니다");
    }
    if !a.parse_cache_readonly && a.parse_cache.as_ref().is_some_and(|s| s.contains(',')) {
        usage_exit("argument --parse-cache: 쓰기 모드에서는 쉼표(,)가 들어간 경로를 쓸 수 없습니다");
    }
    if a.store.as_ref().is_some_and(|s| s.contains(',')) {
        usage_exit("argument --store: 쉼표(,)가 들어간 경로는 쓸 수 없습니다");
    }
    a
}

// ───────────────────────────────────────────────────────── 경로·실행 파일

struct Env {
    rust_root: PathBuf,
    bins: HashMap<&'static str, String>,
    probe: Value,
}

const BINS: [(&str, &str); 9] = [
    ("klaw-xml", "klaw-xml"),
    ("klaw-resolve", "klaw-resolve"),
    ("klaw-check", "klaw-check"),
    ("klaw-emit", "klaw-emit"),
    ("klaw-tables", "klaw-tables"),
    ("klaw-num", "klaw-num"),
    ("klaw-sem", "klaw-sem"),
    ("klaw-rec", "klaw-rec"),
    ("klaw-norm", "klaw-norm"),
];

/// `KLAW_KIWI_LIB`·`KLAW_KIWI_MODEL` 해석(#903). 값이 있으면 그 값을 그대로 쓴다.
/// klaw-knp(`kiwi::lib_path`·`model_path`)와 같은 규칙이라, 지정한 경로가 없거나 비UTF-8 일 때
/// 시스템 후보로 슬그머니 폴백하지 않고 이유를 돌려준다(단독 klaw-knp 도 같은 경로를 쓰다 실패함).
enum KiwiEnvPath {
    Unset,
    Value(String),
    Invalid(String),
}

fn env_kiwi_path_os(key: &str, v: Option<std::ffi::OsString>) -> KiwiEnvPath {
    match v {
        None => KiwiEnvPath::Unset,
        Some(v) if v.is_empty() => KiwiEnvPath::Unset,
        Some(v) => match v.into_string() {
            Ok(s) => KiwiEnvPath::Value(s),
            Err(_) => KiwiEnvPath::Invalid(format!("{key} 값이 UTF-8 이 아닙니다")),
        },
    }
}

fn env_kiwi_path(key: &str) -> KiwiEnvPath {
    env_kiwi_path_os(key, std::env::var_os(key))
}

fn check_kiwi_lib_path(p: &str) -> Result<String, String> {
    if Path::new(p).is_file() {
        Ok(p.to_string())
    } else {
        Err(format!("KLAW_KIWI_LIB 경로가 파일이 아닙니다: {p}"))
    }
}

fn check_kiwi_model_path(p: &str) -> Result<String, String> {
    if Path::new(p).is_dir() {
        Ok(p.to_string())
    } else {
        Err(format!("KLAW_KIWI_MODEL 경로가 폴더가 아닙니다: {p}"))
    }
}

fn detect_kiwi_lib_from(path: KiwiEnvPath) -> Result<Option<String>, String> {
    match path {
        KiwiEnvPath::Value(p) => check_kiwi_lib_path(&p).map(Some),
        KiwiEnvPath::Invalid(why) => Err(why),
        KiwiEnvPath::Unset => {
            for cand in [
                "/usr/local/lib/libkiwi.so",
                "/usr/lib/libkiwi.so",
                "/usr/lib/x86_64-linux-gnu/libkiwi.so",
                "/usr/lib/aarch64-linux-gnu/libkiwi.so",
            ] {
                if Path::new(cand).is_file() {
                    return Ok(Some(cand.to_string()));
                }
            }
            Ok(None)
        }
    }
}

fn detect_kiwi_model_from(path: KiwiEnvPath) -> Result<Option<String>, String> {
    match path {
        KiwiEnvPath::Value(p) => check_kiwi_model_path(&p).map(Some),
        KiwiEnvPath::Invalid(why) => Err(why),
        KiwiEnvPath::Unset => {
            for cand in ["/usr/local/share/kiwi/models/cong/base", "/usr/share/kiwi/models/cong/base"] {
                if Path::new(cand).is_dir() {
                    return Ok(Some(cand.to_string()));
                }
            }
            Ok(None)
        }
    }
}

fn detect_kiwi_lib() -> Result<Option<String>, String> {
    detect_kiwi_lib_from(env_kiwi_path("KLAW_KIWI_LIB"))
}

fn detect_kiwi_model() -> Result<Option<String>, String> {
    detect_kiwi_model_from(env_kiwi_path("KLAW_KIWI_MODEL"))
}

/// 지정한 환경값(비어 있으면 미지정)이 있으면 시스템 기본 후보로 몰래
/// 넘어가지 않고 오류로 낸다 (#865). 시험에서 환경변수를 건드리지 않고
/// 같은 규칙을 검증하기 위한 입구다.
#[cfg(test)]
fn kiwi_lib_from(env_val: Option<&std::ffi::OsStr>) -> R<Option<String>> {
    detect_kiwi_lib_from(env_kiwi_path_os(
        "KLAW_KIWI_LIB",
        env_val.map(std::ffi::OsStr::to_os_string),
    ))
}

#[cfg(test)]
fn kiwi_model_from(env_val: Option<&std::ffi::OsStr>) -> R<Option<String>> {
    detect_kiwi_model_from(env_kiwi_path_os(
        "KLAW_KIWI_MODEL",
        env_val.map(std::ffi::OsStr::to_os_string),
    ))
}

const PARSE_CACHE_VER_BASE: &str = env!("KLAW_PARSE_CACHE_VER");
const PARSE_CTX_VER_BASE: &str = env!("KLAW_PARSE_CTX_VER");

/// 레거시 `.pkl` 문맥 캐시의 헤더 버전 (#1053).
///
/// `.pkl` 항목은 전체 AST 가 아니라 `skeleton()`/`context_view()` 로 만든
/// 문맥 골격 전용이므로, 검증·기록 모두 raw 버전(`parse_cache_ver`)이 아닌
/// `parse_ctx_ver` 기준이어야 한다. `parse_ctx_ver` 는 raw 버전을 포함하므로
/// (buildsig `compute_stage_base_sigs`, 런타임 `native_probe_with_bins`)
/// raw 변경도 함께 무효화되고, 골격 로직만 바뀐 경우에도 구 `.pkl` 이
/// 히트하거나 새 ctx Pack 으로 이주되지 않는다(과소 무효화 금지, INV-05).
/// probe 값이 비면 ctx Pack 과 같은 규칙으로 베이스 버전을 쓴다.
fn pkl_ctx_ver(probe_ctx_ver: &str) -> String {
    if probe_ctx_ver.is_empty() {
        PARSE_CTX_VER_BASE.to_string()
    } else {
        probe_ctx_ver.to_string()
    }
}

/// `--doc <kind>` 주 입력 `raw_pack` 격리 디렉터리명과 GC 접두어 (#1054).
/// - `doc == ""` (일반 법령·자치법규 전체 AST): `("parse_raw_v_<pver>", "parse_raw_v_")`
/// - `doc != ""` (90종 비법령 `--doc` 모드): `doc` 종류의 길이 구분 SHA-256 앞 16자 태그로
///   이름공간을 분리한 `("parse_raw_doc_<doc16>_v_<pver>", "parse_raw_doc_<doc16>_v_")` 를 돌려주어,
///   같은 `--cache-dir` 안에서도 일반 `raw_pack`·타 `--doc` 모드·`ctx_pack` 과 절대 섞이지 않고
///   `gc_cache_versions`(16자리 16진 버전 접미 규격)와도 1:1 호환된다 (INV-04/INV-05).
fn raw_pack_dir_and_gc_prefix(pver: &str, doc: &str) -> (String, String) {
    use sha2::Digest as _;
    let base = if pver.is_empty() { PARSE_CACHE_VER_BASE } else { pver };
    if doc.is_empty() {
        (format!("parse_raw_v_{base}"), "parse_raw_v_".to_string())
    } else {
        let mut h = sha2::Sha256::new();
        h.update(b"parse_raw_doc_kind_v1\0");
        h.update((doc.len() as u64).to_be_bytes());
        h.update(doc.as_bytes());
        let digest = h.finalize();
        let mut doc_tag = String::with_capacity(16);
        for b in &digest[..8] {
            use std::fmt::Write as _;
            let _ = write!(&mut doc_tag, "{b:02x}");
        }
        let prefix = format!("parse_raw_doc_{doc_tag}_v_");
        (format!("{prefix}{base}"), prefix)
    }
}

/// 쉼표로 구분된 `--parse-cache` 인자에서 각 캐시 파일의 부모 디렉터리를 순서 보존·중복 제거로 추출한다 (#1054).
/// 구분자 없는 단일 파일명(`a.pkl`)은 현재 폴더(`.`)로 해소한다.
fn parse_cache_parent_dirs(pc_arg: &str) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let mut seen = HashSet::new();
    for item in pc_arg.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        let parent = match Path::new(item).parent() {
            Some(p) if p.as_os_str().is_empty() => Path::new("."),
            Some(p) => p,
            None => continue,
        };
        let key = resolve_alias_path(parent);
        if seen.insert(key) {
            dirs.push(parent.to_path_buf());
        }
    }
    dirs
}

fn same_resolved_dir(a: &Path, b: &Path) -> bool {
    resolve_alias_path(a) == resolve_alias_path(b)
}

/// 런타임 `klaw-xml` 바이너리 서명이 반영된 `parse_cache_ver` (비어 있으면 베이스 폴백).
/// `run_full` 의 `law`·`ordin`(단일/샤드) `.pkl` 경로가 자식 `Build::new` (`prepare_persistent_cache`)와
/// 정확히 같은 파일명을 가리키도록 공용화한다(cue BLK-5).
fn runtime_parse_cache_ver(probe_pver: &str) -> String {
    if probe_pver.is_empty() {
        PARSE_CACHE_VER_BASE.to_string()
    } else {
        probe_pver.to_string()
    }
}

fn persistent_parse_pkl_name(probe_pver: &str) -> String {
    let pver = runtime_parse_cache_ver(probe_pver);
    format!("parse_v_{pver}.pkl")
}
const SEM_VER_BASE: &str = env!("KLAW_SEM_BASE_VER");
const REC_SRC_HASH: &str = env!("KLAW_REC_SRC_HASH");
const KNP_SRC_HASH: &str = env!("KLAW_KNP_SRC_HASH");
const PIPELINE_VER_BASE: &str = env!("KLAW_PIPELINE_BASE_VER");

fn fnv1a64_mix(mut h: u64, data: &[u8]) -> u64 {
    for &b in data {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

fn hash_tag(parts: &[&[u8]]) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for p in parts {
        h = fnv1a64_mix(h, p);
        h = fnv1a64_mix(h, &[0xff]);
    }
    format!("{h:016x}")
}

/// `KLAW_KB_TERMS` 소금: 미지정(빈 배열)·끄기·빈 파일·읽기 실패·비UTF-8 을 서로 구분한다 (#865).
/// 파일 내용과 오류 문자열, 끄기 표기가 같은 바이트가 될 수 없도록 앞에 표시를 붙인다.
fn kb_terms_salt(kb_terms_env: Option<&std::ffi::OsStr>) -> Vec<u8> {
    let Some(os) = kb_terms_env else { return Vec::new() };
    let Some(p) = os.to_str() else {
        eprintln!("[주의] KLAW_KB_TERMS 값이 UTF-8 이 아닙니다 — 하위 런타임은 미지정으로 봅니다");
        let mut s = b"err:notutf8:".to_vec();
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            s.extend_from_slice(os.as_bytes());
        }
        #[cfg(not(unix))]
        s.extend_from_slice(os.to_string_lossy().as_bytes());
        return s;
    };
    let p = p.trim();
    if p.is_empty() {
        return Vec::new();
    }
    // 끄기 표기는 하위 런타임(kterm `is_terms_off_token`)과 같은 목록을
    // 대소문자를 가리지 않고 받는다 (#903).
    if matches!(
        p.to_ascii_lowercase().as_str(),
        "0" | "off" | "false" | "no" | "n" | "f" | "disabled" | "disable"
    ) {
        return b"__kb_terms_off__".to_vec();
    }
    match fs::read(p) {
        Ok(bytes) => {
            let mut s = b"file:".to_vec();
            s.extend_from_slice(&bytes);
            s
        }
        Err(err) => {
            eprintln!("[주의] KLAW_KB_TERMS 파일을 읽지 못했습니다 ({p}: {err}) — 하위 런타임도 같은 이유로 실패합니다");
            let mut s = format!("err:{:?}:", err.kind()).into_bytes();
            s.extend_from_slice(p.as_bytes());
            s
        }
    }
}

/// 수정 시각을 부호 있는 epoch 초·나노초로 적는다. epoch 이전 시각을 빈 문자열로
/// 접으면 크기가 같은 파일을 바꿔도 지문이 충돌해 옛 캐시가 재사용된다(#929).
fn fmt_mtime(t: std::time::SystemTime) -> String {
    match t.duration_since(std::time::UNIX_EPOCH) {
        Ok(d) => format!("{}.{}", d.as_secs(), d.subsec_nanos()),
        Err(e) => {
            let d = e.duration();
            format!("-{}.{}", d.as_secs(), d.subsec_nanos())
        }
    }
}

/// 모델·라이브러리 파일 트리의 크기·수정 시각 지문(#768).
fn path_fingerprint(p: &Path) -> String {
    fn one(p: &Path, out: &mut Vec<String>, depth: usize) {
        if let Ok(m) = fs::metadata(p) {
            let mt = m.modified().ok().map(fmt_mtime).unwrap_or_default();
            out.push(format!("{}:{}:{mt}", p.display(), m.len()));
            if m.is_dir() && depth < 8 {
                if let Ok(rd) = fs::read_dir(p) {
                    let mut ents: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
                    ents.sort();
                    for e in ents {
                        one(&e, out, depth + 1);
                    }
                }
            }
        }
    }
    let mut v = Vec::new();
    one(p, &mut v, 0);
    v.join(";")
}

/// `build_status.json` 의 `finished` 에 적을 UTC RFC3339 시각(예: 2026-12-19T08:30:15Z).
/// 오프셋을 반드시 포함해 `ir-metrics` 가 오프셋 없는 시각을 침묵 대체하지 않게 한다(#929).
/// 시스템 시계가 epoch 이전이면 1970-01-01 로 접어 침묵 기록하지 않고 `None` 을
/// 돌려준다(INV-03·INV-06, #992 리뷰 차단).
fn fmt_rfc3339_utc(t: std::time::SystemTime) -> Option<String> {
    let secs = t.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs();
    let days = (secs / 86_400) as i64;
    let rem = (secs % 86_400) as u32;
    // Howard Hinnant civil-from-days (UTC)
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = y + if m <= 2 { 1 } else { 0 };
    let (hh, mm, ss) = (rem / 3600, (rem % 3600) / 60, rem % 60);
    Some(format!("{y:04}-{m:02}-{d:02}T{hh:02}:{mm:02}:{ss:02}Z"))
}

/// 상태 객체에 `finished` 를 넣는다. epoch 이전 시계면 넣지 않고 경고만 남겨
/// 하위 `ir-metrics` 가 침묵 대체 없이 오류로 드러내게 한다(#992 리뷰 차단).
/// `run_full` 과 `slice` 가 같은 경로를 쓰도록 공유한다.
fn insert_finished(st: &mut Value, t: std::time::SystemTime) {
    match fmt_rfc3339_utc(t) {
        Some(fin) => {
            if let Some(obj) = st.as_object_mut() {
                obj.insert("finished".into(), json!(fin));
            }
        }
        None => eprintln!("[주의] 시스템 시계가 epoch 이전이라 build_status.finished 를 기록하지 않습니다"),
    }
}

/// 런타임 `KLAW_KB_TERMS` 규칙 표 바이트와 `np_avail`·Kiwi 모델 경로를 반영해 계층별 동적 캐시 버전을 계산한다 (#382).
fn compute_cache_versions(np_avail: bool, kiwi_model: Option<&str>, kb_terms_env: Option<&std::ffi::OsStr>) -> (String, String, String, String, String) {
    let kb_salt: Vec<u8> = kb_terms_salt(kb_terms_env);
    let sem_version = if kb_salt.is_empty() {
        SEM_VER_BASE.to_string()
    } else {
        hash_tag(&[SEM_VER_BASE.as_bytes(), &kb_salt])
    };
    let knp_hash = match kiwi_model {
        Some(m) if !m.is_empty() => format!("m{}", hash_tag(&[KNP_SRC_HASH.as_bytes(), m.as_bytes()])),
        _ => format!("m{KNP_SRC_HASH}"),
    };
    let rec_code = if np_avail {
        hash_tag(&[REC_SRC_HASH.as_bytes(), knp_hash.as_bytes()])
    } else {
        REC_SRC_HASH.to_string()
    };
    let rec_ver = serde_json::to_string(&json!([sem_version, rec_code, np_avail]))
        .unwrap_or_else(|_| format!("[\"{sem_version}\",\"{rec_code}\",{np_avail}]"));
    let parse_cache_ver = PARSE_CACHE_VER_BASE.to_string();
    let pipeline_ver = if kb_salt.is_empty() {
        PIPELINE_VER_BASE.to_string()
    } else {
        hash_tag(&[PIPELINE_VER_BASE.as_bytes(), &kb_salt])
    };
    (parse_cache_ver, sem_version, rec_ver, knp_hash, pipeline_ver)
}

/// Python 없이 Rust 네이티브로 파이프라인 상수·경로·libkiwi 가용성을 판정한다.
fn native_probe_with_bins(rust_root: &Path, bins: &HashMap<&'static str, String>) -> R<Value> {
    let repo_root = rust_root.parent().unwrap_or(rust_root);
    let lean_src = repo_root.join("lean").join("KLawC");
    let lean_src = fs::canonicalize(&lean_src).unwrap_or(lean_src);
    // 생성 프로젝트의 lean-toolchain 과 같은 값이어야 한다 (klaw-emit 상수와 중복, #942).
    // 영속 .lake 캐시 버전을 가르는 데만 쓴다.
    let lean_toolchain = match fs::read_to_string(repo_root.join("lean").join("lean-toolchain")) {
        Ok(s) => s.trim().to_string(),
        Err(x) => {
            // 읽기 실패를 빈 툴체인과 같은 해시로 접으면 서로 다른 툴체인이
            // 같은 .lake 를 공유할 수 있다. 빈 값으로 두고 호출 쪽이
            // .lake 캐시 연결을 건너뛰게 한다 (#949 리뷰).
            eprintln!("[주의] lean/lean-toolchain 읽기 실패, 영속 .lake 캐시를 연결하지 않습니다: {x}");
            String::new()
        }
    };
    let kiwi_lib = detect_kiwi_lib();
    let kiwi_model = detect_kiwi_model();
    let model_ref = kiwi_model.clone().ok().flatten();
    let (np_avail, kiwi_args, kiwi_why) = match (kiwi_lib, kiwi_model) {
        (Ok(Some(lib)), Ok(Some(model))) => (
            true,
            json!(["--kiwi-lib", lib, "--kiwi-model", model]),
            Value::Null,
        ),
        (Err(e), _) | (_, Err(e)) => (false, Value::Null, json!(e)),
        (Ok(None), _) => (
            false,
            Value::Null,
            json!("libkiwi 를 찾지 못함 (KLAW_KIWI_LIB 로 경로를 줄 수 있음)"),
        ),
        (_, Ok(None)) => (
            false,
            Value::Null,
            json!("Kiwi 모델 폴더를 찾지 못함 (KLAW_KIWI_MODEL 로 경로를 줄 수 있음)"),
        ),
    };
    let kb_env = std::env::var_os("KLAW_KB_TERMS");
    // 모델 경로만이 아니라 라이브러리·모델 파일 지문(크기·수정 시각)까지 캐시 버전에 넣는다 (#768).
    let fp = path_fingerprint;
    let kiwi_fp = match (&kiwi_args, &model_ref) {
        (Value::Array(a), Some(model)) if a.len() == 4 => {
            format!("{}|{}", fp(Path::new(a[1].as_str().unwrap_or(""))), fp(Path::new(model)))
        }
        _ => model_ref.clone().unwrap_or_default(),
    };
    let (mut parse_cache_ver, mut sem_version, mut rec_ver, mut knp_hash, pipeline_ver) =
        compute_cache_versions(np_avail, Some(&kiwi_fp), kb_env.as_deref());
    let mut parse_ctx_ver = PARSE_CTX_VER_BASE.to_string();
    let t_bin_probe = Instant::now();
    let bin_sigs = stage_ckpt::collect_bin_cache_sigs(bins, rust_root);
    let bin_sigs_probe_ms = ((t_bin_probe.elapsed().as_secs_f64() * 1000.0) * 100.0).round() / 100.0;
    if bin_sigs.is_present("klaw-xml") {
        let xml_d = bin_sigs.full_digest("klaw-xml");
        parse_cache_ver = hash_tag(&[b"parse_raw_rt_v2", PARSE_CACHE_VER_BASE.as_bytes(), xml_d.as_bytes()]);
        parse_ctx_ver = hash_tag(&[b"parse_ctx_rt_v2", PARSE_CTX_VER_BASE.as_bytes(), parse_cache_ver.as_bytes()]);
    }
    if bin_sigs.is_present("klaw-knp") {
        let knp_d = bin_sigs.full_digest("klaw-knp");
        knp_hash = format!("m{}", hash_tag(&[knp_hash.as_bytes(), knp_d.as_bytes()]));
    }
    if bin_sigs.is_present("klaw-sem") {
        let sem_d = bin_sigs.full_digest("klaw-sem");
        sem_version = hash_tag(&[sem_version.as_bytes(), sem_d.as_bytes()]);
    }
    if bin_sigs.is_present("klaw-rec") || bin_sigs.is_present("klaw-sem") {
        let rec_d = bin_sigs.full_digest("klaw-rec");
        let sem_rec_d = bin_sigs.sub_or_full("klaw-sem", "rec");
        let rec_code_rt = hash_tag(&[rec_ver.as_bytes(), rec_d.as_bytes(), sem_rec_d.as_bytes(), knp_hash.as_bytes()]);
        rec_ver = serde_json::to_string(&json!([sem_version, rec_code_rt, np_avail]))
            .unwrap_or_else(|_| format!("[\"{sem_version}\",\"{rec_code_rt}\",{np_avail}]"));
    }
    let bin_sigs_val = serde_json::to_value(&bin_sigs).unwrap_or(Value::Null);
    Ok(json!({
        "rec_ver": rec_ver,
        "kiwi_args": kiwi_args,
        "kiwi_why": kiwi_why,
        "kiwi_lib_version": "0.25.0",
        "pipeline_ver": pipeline_ver,
        "parse_cache_ver": parse_cache_ver,
        "parse_ctx_ver": parse_ctx_ver,
        "np_avail": np_avail,
        "kiwi_version": "0.25.1",
        "knp_hash": knp_hash,
        "sem_version": sem_version,
        "orjson": true,
        "group_schema": 2,
        "lean_src": lean_src.to_string_lossy(),
        "lean_toolchain": lean_toolchain,
        "bin_sigs": bin_sigs_val,
        "bin_sigs_probe_ms": bin_sigs_probe_ms,
    }))
}

/// 영속 캐시 항목을 쓰는 동안 잡아 두는 잠금(#865). 잠긴 버전은 GC 가 지우지 않는다.
/// 표준 라이브러리 파일 잠금(Rust 1.89+)을 써서 플랫폼마다 다른 센티넬·공유 모드
/// 의미 차이와 비유닉스 stale 잠금 파일 문제를 없앤다 (#876).
#[derive(Default)]
struct CacheLease {
    files: Vec<File>,
}

fn cache_lock_path(cache_dir: &Path, item_name: &std::ffi::OsStr) -> R<PathBuf> {
    let d = cache_dir.join(".locks");
    fs::create_dir_all(&d).map_err(|x| format!("캐시 잠금 폴더 {}: {x}", d.display()))?;
    // 비UTF-8 항목 이름도 치환 없이 잠금 파일 이름에 붙인다 (#876).
    let mut name = item_name.to_os_string();
    name.push(".lock");
    Ok(d.join(name))
}

/// 사용 잠금 대기 상한. 배타 잠금 보유자는 GC 삭제뿐이고 GC 는 기다리지 않으므로
/// 교착은 없고, 큰 sem 캐시 삭제(수 분) 동안 기다리는 쪽이 맞다 (#876).
const CACHE_USE_LOCK_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(600);

/// 이 빌드가 쓰는 캐시 버전에 공유 사용 잠금을 잡는다. GC 는 이 잠금이 잡힌 항목을 건너뛴다.
fn acquire_cache_use_lock(cache_dir: &Path, item_name: &std::ffi::OsStr) -> R<CacheLease> {
    acquire_cache_use_lock_timeout(cache_dir, item_name, CACHE_USE_LOCK_TIMEOUT)
}

/// 읽기 전용 캐시용: 폴더·잠금 파일을 만들지 않고 이미 있는 잠금만 잡는다 (#876).
/// 잠금 파일이 없으면 None (쓰는 쪽이 만든 뒤에야 GC 보호가 생긴다).
fn acquire_cache_use_lock_existing(cache_dir: &Path, item_name: &std::ffi::OsStr) -> R<Option<CacheLease>> {
    let mut name = item_name.to_os_string();
    name.push(".lock");
    let lock_p = cache_dir.join(".locks").join(name);
    let f = match fs::OpenOptions::new().read(true).write(true).open(&lock_p) {
        Ok(f) => f,
        Err(x) if x.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(x) => return Err(format!("캐시 사용 잠금 {}: {x}", lock_p.display())),
    };
    let started = std::time::Instant::now();
    let deadline = started + CACHE_USE_LOCK_TIMEOUT;
    let mut warned = false;
    loop {
        match f.try_lock_shared() {
            Ok(()) => return Ok(Some(CacheLease { files: vec![f] })),
            Err(std::fs::TryLockError::WouldBlock) => {
                if std::time::Instant::now() >= deadline {
                    return Err(format!(
                        "캐시 사용 잠금을 얻지 못했습니다 ({}초 대기): {}",
                        CACHE_USE_LOCK_TIMEOUT.as_secs(),
                        lock_p.display()
                    ));
                }
                if !warned && started.elapsed() > std::time::Duration::from_secs(5) {
                    warned = true;
                    eprintln!("[주의] 다른 빌드의 캐시 정리가 끝나기를 기다립니다: {}", lock_p.display());
                }
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            Err(std::fs::TryLockError::Error(x)) => {
                return Err(format!("캐시 사용 잠금 {}: {x}", lock_p.display()));
            }
        }
    }
}

fn acquire_cache_use_lock_timeout(
    cache_dir: &Path,
    item_name: &std::ffi::OsStr,
    timeout: std::time::Duration,
) -> R<CacheLease> {
    let lock_p = cache_lock_path(cache_dir, item_name)?;
    let f = fs::OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .open(&lock_p)
        .map_err(|x| format!("캐시 사용 잠금 {}: {x}", lock_p.display()))?;
    let started = std::time::Instant::now();
    let deadline = started + timeout;
    let mut warned = false;
    loop {
        match f.try_lock_shared() {
            Ok(()) => return Ok(CacheLease { files: vec![f] }),
            Err(std::fs::TryLockError::WouldBlock) => {
                if std::time::Instant::now() >= deadline {
                    return Err(format!(
                        "캐시 사용 잠금을 얻지 못했습니다 ({}초 대기): {}",
                        timeout.as_secs(),
                        lock_p.display()
                    ));
                }
                // 경고는 실제로 5초 넘게 기다린 뒤에만 낸다. 짧은 GC 잠금에도
                // 즉시 경고가 뜨면 정상 빌드마다 거짓 경보가 된다 (#876).
                if !warned && started.elapsed() > std::time::Duration::from_secs(5) {
                    warned = true;
                    eprintln!("[주의] 다른 빌드의 캐시 정리가 끝나기를 기다립니다: {}", lock_p.display());
                }
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            Err(std::fs::TryLockError::Error(x)) => {
                return Err(format!("캐시 사용 잠금 {}: {x}", lock_p.display()));
            }
        }
    }
}

impl CacheLease {
    fn merge(&mut self, mut other: CacheLease) {
        self.files.append(&mut other.files);
    }
}

/// GC 가 후보 항목을 지우기 전에 배타 잠금을 잡아 본다. 다른 빌드가 쓰는 중이면 None.
/// 사용 중이 아닌 오류(권한 등)는 None 으로 접지 않고 오류로 올려 GC 가 조용히
/// 영원히 건너뛰지 않게 한다 (#876).
fn try_lock_cache_for_delete(cache_dir: &Path, item_name: &std::ffi::OsStr) -> R<Option<CacheLease>> {
    let lock_p = cache_lock_path(cache_dir, item_name)?;
    let f = fs::OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .open(&lock_p)
        .map_err(|x| format!("캐시 잠금 {}: {x}", lock_p.display()))?;
    match f.try_lock() {
        Ok(()) => Ok(Some(CacheLease { files: vec![f] })),
        Err(std::fs::TryLockError::WouldBlock) => Ok(None),
        Err(std::fs::TryLockError::Error(x)) => Err(format!("캐시 잠금 {}: {x}", lock_p.display())),
    }
}

/// 경로의 존재하는 가장 긴 앞부분을 실경로로 해소하고 나머지를 붙인다 (#876).
/// 깨진 링크 대상처럼 아직 없는 꼬리가 있어도 부모 별칭이 실경로로 맞춰진다.
fn resolve_existing_prefix(path: &Path) -> PathBuf {
    if path.as_os_str().is_empty() {
        return path.to_path_buf();
    }
    // 구성 요소를 왼쪽부터 처리한다. 존재하는 구성 요소는 그 자리에서
    // 실경로로 바꾸므로 심볼릭 링크 뒤 `..` 는 링크 대상의 부모를 따르고,
    // 미존재 구성 요소 뒤 `..` 만 어휘적으로 접힌다. 단일 파일명도
    // 현재 폴더 실경로 아래로 맞춰 표기만 다른 같은 항목의 잠금이
    // 갈라지거나 없는 폴더가 만들어지는 일을 막는다 (#876).
    let mut cur = if path.is_relative() {
        fs::canonicalize(".").unwrap_or_else(|_| PathBuf::from("."))
    } else {
        PathBuf::new()
    };
    for c in path.components() {
        match c {
            std::path::Component::Prefix(p) => cur.push(p.as_os_str()),
            std::path::Component::RootDir => cur.push(c.as_os_str()),
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                cur.pop();
            }
            std::path::Component::Normal(name) => {
                cur.push(name);
                if let Ok(x) = fs::canonicalize(&cur) {
                    cur = x;
                }
            }
        }
    }
    cur
}/// 심볼릭 링크 별칭(깨진 링크 포함)을 실제 항목 경로로 해소한다 (#876).
/// 상대 대상은 링크가 있는 폴더의 실경로를 기준으로 붙인다. GC 는 실제
/// 폴더·이름으로 잠그므로 별칭 이름으로 잠그면 보호가 어긋난다.
fn resolve_alias_path(path: &Path) -> PathBuf {
    let mut cur = path.to_path_buf();
    for _ in 0..40 {
        if let Ok(c) = fs::canonicalize(&cur) {
            return c;
        }
        let is_link = fs::symlink_metadata(&cur).is_ok_and(|m| m.file_type().is_symlink());
        if !is_link {
            return resolve_existing_prefix(&cur);
        }
        let Ok(target) = fs::read_link(&cur) else {
            return resolve_existing_prefix(&cur);
        };
        cur = if target.is_absolute() {
            target
        } else {
            let parent = cur.parent().filter(|x| !x.as_os_str().is_empty()).unwrap_or(Path::new("."));
            resolve_existing_prefix(parent).join(target)
        };
    }
    resolve_existing_prefix(&cur)
}

/// 명시 `--parse-cache` 항목을 영속 캐시 준비(GC 포함)보다 먼저 잠근다 (#876).
/// 준비가 끝날 때까지 잠그지 않으면 그 사이 다른 빌드의 GC 가 옛 버전을 지울 수 있다.
/// 잠금 실패는 읽기 전용 캐시 보호를 잃을 뿐 오답이 아니므로 경고하고 계속한다
/// (읽기 전용 파일시스템의 캐시처럼 `.locks` 를 만들 수 없는 정상 사용을 막지 않는다).
fn lock_explicit_parse_caches(parse_cache: Option<&str>, has_cache_dir: bool, readonly: bool) -> CacheLease {
    let mut lease = CacheLease::default();
    let mut seen: HashSet<PathBuf> = HashSet::new();
    for item in parse_cache.into_iter().flat_map(|pc| pc.split(',')).map(str::trim).filter(|x| !x.is_empty()) {
        // 별칭·깨진 링크는 실제 항목으로 해소한 뒤 이름으로 판정한다 (#876).
        // 구분자 없는 단일 파일명은 현재 폴더 항목이다.
        let resolved = resolve_alias_path(Path::new(item));
        let (Some(parent), Some(name)) = (resolved.parent(), resolved.file_name()) else {
            continue;
        };
        let is_versioned = name.to_str().is_some_and(|x| x.starts_with("parse_v_"));
        if !(has_cache_dir || is_versioned) {
            continue;
        }
        // 아직 없는 `--cache-dir` 최초 진입처럼 부모가 없으면 만들어서라도
        // 잠근다. 만들지 않으면 준비 단계가 명시 항목이라 건너뛰어 빌드
        // 내내 잠금이 없고, 그 사이 다른 빌드의 GC 가 지울 수 있다 (#876).
        if readonly && !parent.is_dir() {
            // 읽기 전용 캐시는 없는 부모 폴더를 만들지 않는다 (#876).
            continue;
        }
        if !parent.is_dir() {
            if let Err(x) = fs::create_dir_all(parent) {
                eprintln!("[주의] 파싱 캐시 사용 잠금 실패, GC 보호 없이 계속합니다 ({item}): {x}");
                continue;
            }
        }
        let parent = fs::canonicalize(parent).unwrap_or_else(|_| parent.to_path_buf());
        let key = parent.join(name);
        if !seen.insert(key) {
            continue;
        }
        let acquired = if readonly {
            acquire_cache_use_lock_existing(&parent, name)
        } else {
            acquire_cache_use_lock(&parent, name).map(Some)
        };
        match acquired {
            Ok(Some(l)) => lease.merge(l),
            Ok(None) => {}
            Err(x) => {
                eprintln!("[주의] 파싱 캐시 사용 잠금 실패, GC 보호 없이 계속합니다 ({item}): {x}");
            }
        }
    }
    lease
}

/// 영속 캐시 디렉터리에서 `prefix` 로 시작하는 버전별 항목 중 최신 `keep` 개만 남기고 정리한다 (#387).
/// 다른 빌드가 사용 중인 잠금 항목은 지우지 않고, 삭제 오류는 알린다 (#865).
fn gc_cache_versions(dir: &Path, prefix: &str, current_name: &str, keep: usize) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    let now = std::time::SystemTime::now();
    let mut entries: Vec<(std::time::SystemTime, String, PathBuf, bool)> = Vec::new();
    for ent in rd.flatten() {
        let name = ent.file_name().to_string_lossy().into_owned();
        // 자기가 만든 버전 이름 꼴(parse_v_<16hex>.pkl, sem_v_<16hex>)만 정리한다 (#768).
        let own = name.strip_prefix(prefix).is_some_and(|rest| {
            let core = rest.strip_suffix(".pkl").unwrap_or(rest);
            core.len() == 16 && core.bytes().all(|b| b.is_ascii_hexdigit())
        });
        if !own && name != current_name {
            continue;
        }
        let raw_mtime = ent
            .metadata()
            .and_then(|m| m.modified())
            .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
        // 먼 미래 mtime 을 그대로 쓰면 항상 가장 최신으로 정렬돼 진짜 최신 버전을
        // 지운다. 시계를 믿을 수 없는 항목은 가장 오래된 것으로 본다(#929).
        // 다만 파일시스템 해상도 반올림·미세 클록 드리프트로 생긴 수 초 미래까지
        // epoch 로 접으면 방금 만든 캐시가 먼저 GC 된다. 60초 허용 오차를 둔다
        // (#992 리뷰 차단).
        let mtime = match raw_mtime.duration_since(now) {
            Ok(d) if d > std::time::Duration::from_secs(60) => std::time::SystemTime::UNIX_EPOCH,
            _ => raw_mtime,
        };
        let is_dir = ent.file_type().map(|t| t.is_dir()).unwrap_or(false);
        entries.push((mtime, name, ent.path(), is_dir));
    }
    entries.sort_by(|a, b| {
        let a_cur = a.1 == current_name;
        let b_cur = b.1 == current_name;
        b_cur.cmp(&a_cur).then_with(|| b.0.cmp(&a.0)).then_with(|| b.1.cmp(&a.1))
    });
    for (idx, (_, name, path, is_dir)) in entries.into_iter().enumerate() {
        if idx < keep {
            continue;
        }
        let _guard = match try_lock_cache_for_delete(dir, std::ffi::OsStr::new(&name)) {
            Ok(Some(g)) => g,
            Ok(None) => continue, // 다른 빌드가 사용 중: 지우지 않는다
            Err(x) => {
                eprintln!("[주의] 영속 캐시 잠금 확인 실패 ({}): {x}", path.display());
                continue;
            }
        };
        let res = if is_dir { fs::remove_dir_all(&path) } else { fs::remove_file(&path) };
        if let Err(x) = res {
            if x.kind() != std::io::ErrorKind::NotFound {
                eprintln!("[주의] 영속 캐시 정리 실패 ({}): {x}", path.display());
            }
        }
    }
}

/// 영속 캐시 디렉터리 `target` 을 출력 안 `link` 자리에 심볼릭 링크로 연결한다.
/// 이미 실제 경로가 있으면 덮어쓰지 않고 알린 뒤 false 를 돌려준다 (#768).
fn link_cache_dir(target: &Path, link: &Path, label: &str) -> R<bool> {
    if let Ok(meta) = fs::symlink_metadata(link) {
        if meta.file_type().is_symlink() {
            let _ = fs::remove_file(link);
        } else {
            eprintln!("[주의] {} 가 실제 경로라 영속 {label} 캐시를 연결하지 않습니다", link.display());
            return Ok(false);
        }
    }
    fs::create_dir_all(target).map_err(e("cache target"))?;
    #[cfg(unix)]
    {
        let abs_target = fs::canonicalize(target).unwrap_or_else(|_| target.to_path_buf());
        std::os::unix::fs::symlink(&abs_target, link).map_err(e("symlink cache dir"))?;
    }
    #[cfg(windows)]
    {
        let abs_target = fs::canonicalize(target).unwrap_or_else(|_| target.to_path_buf());
        if let Err(x) = std::os::windows::fs::symlink_dir(&abs_target, link) {
            // 폴백 실제 디렉터리는 영속 캐시와 이어지지 않으므로 성공처럼
            // 보이지 않게 알린다 (#949 리뷰).
            eprintln!(
                "[주의] {} 심볼릭 링크 실패({x}), 실제 디렉터리로 폴백해 영속 {label} 캐시가 연결되지 않습니다",
                link.display()
            );
            if !link.exists() {
                fs::create_dir_all(link).map_err(e("create cache link fallback"))?;
            }
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        eprintln!("[주의] 이 플랫폼은 심볼릭 링크를 지원하지 않아 영속 {label} 캐시가 연결되지 않습니다");
        fs::create_dir_all(link).map_err(e("create cache link fallback"))?;
    }
    Ok(true)
}

/// 파일을 임시 이름으로 복사한 뒤 원자적으로 교체한다. 캐시 보존·복원 전용이라
/// 실패해도 빌드를 멈추지 않고 경고만 남긴다 (캐시는 최적화이지 산출물이 아니다).
fn copy_file_atomic_warn(src: &Path, dst: &Path, label: &str) {
    let tmp = dst.with_extension(format!("tmp-{}", std::process::id()));
    let done = fs::copy(src, &tmp).and_then(|_| fs::rename(&tmp, dst));
    if let Err(x) = done {
        let _ = fs::remove_file(&tmp);
        eprintln!("[주의] {label} 캐시 복사 실패 ({} -> {}): {x}", src.display(), dst.display());
    }
}

/// `--cache-dir` / `KLAW_CACHE_DIR` 가 지정된 경우 같은 영속 캐시를 두 빌드가
/// 동시에 쓰지 않도록 잠금을 잡는다 (#387, #911).
fn acquire_cache_dir_lock(cache_dir: Option<&str>) -> R<Option<DirLock>> {
    let Some(cd) = cache_dir.filter(|s| !s.trim().is_empty()) else {
        return Ok(None);
    };
    let dir = PathBuf::from(cd);
    fs::create_dir_all(&dir).map_err(e("cache_dir"))?;
    let lock = DirLock::try_acquire(&dir).map_err(|m| {
        format!("다른 빌드가 같은 영속 캐시를 쓰고 있습니다 ({}): {m}", dir.display())
    })?;
    Ok(Some(lock))
}

/// `--cache-dir` / `KLAW_CACHE_DIR` 가 지정된 경우 `$out` 밖의 영속 캐시로
/// `parse_cache`·`sem/`·`lean/.lake` 를 분리하고 `state.json` 을 보존·복원한다 (#387, #942).
/// 출력 디렉터리가 매 실행 새로 만들어져도 lake 증분과 증분 상태가 실행 간에 남는다.
/// 산출물 자체는 복원하지 않으므로 `fast_unchanged` 의 거짓 적중은 생기지 않는다
/// (`outputs_ok`·`args_sig`·파일 해시 검사가 그대로 적용된다).
/// 쓰는 동안의 사용 잠금을 돌려주며, 빌드가 끝날 때까지 들고 있어야 다른 빌드의 GC 가 지우지 않는다 (#865).
fn prepare_persistent_cache(
    cache_dir: &Path,
    out: &Path,
    parse_cache_arg: &mut Option<String>,
    parse_cache_ver: &str,
    sem_version: &str,
    lake_version: &str,
    link_lake: bool,
    keep_versions: usize,
) -> R<CacheLease> {
    let mut lease = CacheLease::default();
    fs::create_dir_all(cache_dir).map_err(e("cache_dir"))?;
    fs::create_dir_all(out).map_err(e("out"))?;
    let keep_versions = keep_versions.max(1);

    if parse_cache_arg.is_none() {
        let p_name = format!("parse_v_{parse_cache_ver}.pkl");
        let p_path = cache_dir.join(&p_name);
        lease.merge(acquire_cache_use_lock(cache_dir, std::ffi::OsStr::new(&p_name))?);
        gc_cache_versions(cache_dir, "parse_v_", &p_name, keep_versions);
        *parse_cache_arg = Some(p_path.to_string_lossy().into_owned());
    }

    let s_name = format!("sem_v_{sem_version}");
    let s_target = cache_dir.join(&s_name);
    // 공유 사용 잠금을 먼저 잡은 뒤 디렉터리를 만들어 경쟁 GC 가 그사이 지우지 못하게 한다 (#865).
    lease.merge(acquire_cache_use_lock(cache_dir, std::ffi::OsStr::new(&s_name))?);
    if link_cache_dir(&s_target, &out.join("sem"), "sem")? {
        gc_cache_versions(cache_dir, "sem_v_", &s_name, keep_versions);
    }

    if link_lake {
        // 툴체인이 바뀌면 다른 디렉터리를 써서 옛 olean 을 새 lean 이 읽지 않게 한다.
        // 소스 내용이 바뀐 모듈은 lake 가 trace 해시로 가려 다시 빌드한다.
        let l_name = format!("lake_v_{lake_version}");
        let l_target = cache_dir.join(&l_name);
        let lean_dir = out.join("lean");
        fs::create_dir_all(&lean_dir).map_err(e("out/lean"))?;
        lease.merge(acquire_cache_use_lock(cache_dir, std::ffi::OsStr::new(&l_name))?);
        if link_cache_dir(&l_target, &lean_dir.join(".lake"), "lake")? {
            gc_cache_versions(cache_dir, "lake_v_", &l_name, keep_versions);
        }
    }

    // state.json: 출력에 없고 캐시에 있으면 복원하고, 반대면 캐시에 보존한다.
    // 양쪽 다 있으면 출력 쪽이 최신이므로 건드리지 않는다 (stage_state 가 끝에서 다시 보존한다).
    lease.merge(acquire_cache_use_lock(cache_dir, std::ffi::OsStr::new("state.json"))?);
    let out_state = out.join("state.json");
    let cache_state = cache_dir.join("state.json");
    let out_has = fs::symlink_metadata(&out_state).is_ok();
    let cache_has = cache_state.is_file();
    if !out_has && cache_has {
        copy_file_atomic_warn(&cache_state, &out_state, "state.json 복원");
        if out_state.is_file() {
            println!("[incremental] 영속 캐시에서 state.json 복원");
        }
    } else if out_has && !cache_has && out_state.is_file() {
        copy_file_atomic_warn(&out_state, &cache_state, "state.json 보존");
    }
    Ok(lease)
}

fn env_setup(_a: &Args) -> R<Env> {
    discover_env()
}

fn discover_env() -> R<Env> {
    let exe = std::env::current_exe().map_err(e("current_exe"))?;
    let exe = fs::canonicalize(&exe).unwrap_or(exe);
    // 워크스페이스(rust/target/release/klaw-build) 또는 개별 크레이트(rust/klaw-build/target/release/klaw-build)
    let up3 = exe.parent().and_then(|p| p.parent()).and_then(|p| p.parent()).ok_or("실행 파일 위치")?.to_path_buf();
    // 빈 값·공백뿐인 값은 미설정으로 보고 실행 파일 기준 기본 경로를 쓴다(#903).
    let rust_root = std::env::var("KLAW_RUST_ROOT")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            if up3.join("Cargo.toml").is_file() && up3.join("klaw-build").is_dir() {
                up3
            } else {
                up3.parent().map(PathBuf::from).unwrap_or(up3)
            }
        });
    let mut bins = HashMap::new();
    for (crate_, exe) in BINS {
        let exe_name = format!("{exe}{}", std::env::consts::EXE_SUFFIX);
        let ws = rust_root.join("target").join("release").join(&exe_name);
        let cr = rust_root.join(crate_).join("target").join("release").join(&exe_name);
        let Some(p) = pick_newer_exec(&ws, &cr) else {
            return Err(format!("klaw-build: 실행 파일이 없습니다 ({} 또는 {}). rust/ 에서 cargo build --release 를 먼저 하세요", ws.display(), cr.display()));
        };
        bins.insert(exe, p.to_string_lossy().into_owned());
    }
    let probe = native_probe_with_bins(&rust_root, &bins)?;
    Ok(Env { rust_root, bins, probe })
}

/// 워크스페이스·크레이트 실행 파일 중 더 최근에 만들어진 쪽을 고른다 (#865).
/// 오래된 워크스페이스 바이너리가 새 크레이트 바이너리를 가리지 않게 한다.
fn pick_newer_exec(ws: &Path, cr: &Path) -> Option<PathBuf> {
    match (is_exec(ws), is_exec(cr)) {
        (true, false) => Some(ws.to_path_buf()),
        (false, true) => Some(cr.to_path_buf()),
        (false, false) => None,
        (true, true) => {
            let mt = |p: &Path| fs::metadata(p).and_then(|m| m.modified()).unwrap_or(std::time::SystemTime::UNIX_EPOCH);
            if mt(cr) > mt(ws) {
                Some(cr.to_path_buf())
            } else {
                Some(ws.to_path_buf())
            }
        }
    }
}

/// `prepare_ordinance_delegations` 등 보조 경로에서도 `KLAW_RUST_ROOT` 와 워크스페이스·크레이트 중
/// 더 새로운 실행 파일을 일관되게 고르고, 평면 설치 디렉터리에서는 인접 바이너리로 폴백한다 (#865).
fn resolve_tool_bin(exe: &Path, _crate_name: &str, bin_name: &str) -> PathBuf {
    let exe_name = format!("{bin_name}{}", std::env::consts::EXE_SUFFIX);
    let exe_canon = fs::canonicalize(exe).unwrap_or_else(|_| exe.to_path_buf());
    let sibling = exe_canon
        .parent()
        .or_else(|| exe.parent())
        .unwrap_or_else(|| Path::new("."))
        .join(&exe_name);
    if is_exec(&sibling) {
        return sibling;
    }
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let cand = dir.join(&exe_name);
            if is_exec(&cand) {
                return cand;
            }
        }
    }
    sibling
}

#[cfg(unix)]
fn is_exec(p: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(p).map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0).unwrap_or(false)
}

#[cfg(not(unix))]
fn is_exec(p: &Path) -> bool {
    fs::metadata(p).map(|m| m.is_file()).unwrap_or(false)
}

fn link_or_copy(src: &Path, dst: &Path) -> R<()> {
    #[cfg(unix)]
    if std::os::unix::fs::symlink(src, dst).is_ok() {
        return Ok(());
    }
    if fs::hard_link(src, dst).is_ok() {
        return Ok(());
    }
    fs::copy(src, dst).map(|_| ()).map_err(e("copy"))
}

impl Env {
    fn bin(&self, n: &str) -> &str {
        &self.bins[n]
    }
    fn pv(&self, k: &str) -> &Value {
        &self.probe[k]
    }
}

fn run_cmd(mut cmd: Command, stdout_to: Option<&Path>) -> R<String> {
    let name = format!("{:?}", cmd.get_program());
    let args: Vec<String> = cmd.get_args().map(|x| x.to_string_lossy().into_owned()).collect();
    if let Some(p) = stdout_to {
        cmd.stdout(File::create(p).map_err(e("stdout file"))?);
    } else {
        cmd.stdout(Stdio::piped());
    }
    cmd.stderr(Stdio::piped());
    let o = cmd.output().map_err(|x| format!("{name} 실행 실패: {x}"))?;
    if !o.status.success() {
        let err = String::from_utf8_lossy(&o.stderr);
        let tail: String = err.chars().rev().take(4000).collect::<Vec<_>>().into_iter().rev().collect();
        return Err(format!("{name} 실패 ({}): {}\n{}", o.status, args.join(" "), tail));
    }
    Ok(String::from_utf8_lossy(&o.stdout).into_owned())
}

fn run(args: &[&str]) -> R<String> {
    let mut c = Command::new(args[0]);
    c.args(&args[1..]);
    run_cmd(c, None)
}

fn find_existing_klaw_gpu_bin(rust_root: &Path) -> Option<PathBuf> {
    if let Ok(ov) = std::env::var("KLAW_GPU_BIN") {
        let p = PathBuf::from(ov.trim());
        if is_exec(&p) {
            return Some(p);
        }
    }
    let exe_name = format!("klaw-gpu{}", std::env::consts::EXE_SUFFIX);
    for cand in [
        rust_root.join("klaw-gpu").join("target").join("release").join(&exe_name),
        rust_root.join("target").join("release").join(&exe_name),
        rust_root.join("klaw-gpu").join("target").join("debug").join(&exe_name),
        rust_root.join("target").join("debug").join(&exe_name),
    ] {
        if is_exec(&cand) {
            return Some(cand);
        }
    }
    None
}

fn ensure_klaw_gpu_bin(rust_root: &Path, gpu: GpuMode) -> Option<PathBuf> {
    if !gpu.is_active() {
        return None;
    }
    if let Ok(env_bin) = std::env::var("KLAW_GPU_BIN") {
        let p = PathBuf::from(env_bin.trim());
        if !p.as_os_str().is_empty() && is_exec(&p) {
            return Some(p);
        }
    }
    if let Some(p) = find_existing_klaw_gpu_bin(rust_root) {
        return Some(p);
    }
    let exe_name = format!("klaw-gpu{}", std::env::consts::EXE_SUFFIX);
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let cand = dir.join(&exe_name);
            if is_exec(&cand) {
                return Some(cand);
            }
        }
    }
    static WARN_ONCE: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    WARN_ONCE.get_or_init(|| {
        eprintln!("GPU 비활성(바이너리 없음)");
    });
    None
}

fn run_with_gpu(args: &[&str], gpu: GpuMode, rust_root: Option<&Path>) -> R<String> {
    let mut c = Command::new(args[0]);
    c.args(&args[1..]);
    c.env("KLAW_GPU", gpu.as_str());
    if let Some(be) = gpu.backend_env() {
        c.env("KLAW_GPU_BACKEND", be);
    } else {
        c.env("KLAW_GPU_BACKEND", "off");
    }
    if let Some(rr) = rust_root {
        if let Some(gbin) = ensure_klaw_gpu_bin(rr, gpu) {
            c.env("KLAW_GPU_BIN", gbin);
        }
    }
    c.env("KLAW_GPU_STAGING_CAP_BYTES", kmem::GPU_STAGING_MEM.to_string());
    run_cmd(c, None)
}

fn cpu_count() -> i64 {
    std::thread::available_parallelism().map(|n| n.get() as i64).unwrap_or(1)
}

// ───────────────────────────────────────────────────────── 작은 도구

/// 입력 디렉터리에서 XML 파일을 모은다. 없는 경로·읽기 실패·링크 순환·비UTF-8 이름을
/// 빈 코퍼스로 접지 않고 오류로 알린다 (#768). 숨은 이름(.)은 glob 처럼 건너뛴다.
fn xml_files(dirs: &str) -> R<Vec<String>> {
    if dirs.is_empty() {
        return Ok(Vec::new());
    }
    fn walk(dir: &Path, prefix: &str, visited: &mut HashSet<PathBuf>, out: &mut Vec<String>) -> R<()> {
        let canon = fs::canonicalize(dir).map_err(|x| format!("입력 디렉터리 {}: {x}", dir.display()))?;
        if !visited.insert(canon) {
            return Ok(()); // 링크 순환·중복 디렉터리: 이미 걸은 곳
        }
        let rd = fs::read_dir(dir).map_err(|x| format!("입력 디렉터리 {}: {x}", dir.display()))?;
        let mut ents = Vec::new();
        for ent in rd {
            let ent = ent.map_err(|x| format!("입력 디렉터리 {}: {x}", dir.display()))?;
            let p = ent.path();
            let ft = ent.file_type().map_err(|x| format!("{}: {x}", p.display()))?;
            let lossy = ent.file_name().to_string_lossy().into_owned();
            ents.push((ft.is_symlink(), lossy, ft, p, ent.file_name()));
        }
        // 실제 디렉터리를 심볼릭 링크 별칭보다 먼저, 같은 종류 안에서는 이름순으로 결정적으로 순회한다.
        ents.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        for (is_sym, lossy, ft, p, name_os) in ents {
            if lossy.starts_with('.') {
                continue;
            }
            let is_dir = if is_sym {
                fs::metadata(&p)
                    .map_err(|x| format!("{}: {x}", p.display()))?
                    .is_dir()
            } else {
                ft.is_dir()
            };
            let name = match name_os.into_string() {
                Ok(n) => n,
                Err(_) => {
                    if is_dir || lossy.to_ascii_lowercase().ends_with(".xml") {
                        return Err(format!("비UTF-8 파일 이름은 수집할 수 없습니다: {}", p.display()));
                    }
                    continue;
                }
            };
            let rel = format!("{prefix}{name}");
            if is_dir {
                walk(&p, &format!("{rel}/"), visited, out)?;
            } else if name.to_ascii_lowercase().ends_with(".xml") {
                // FIFO 등 일반 파일이 아닌 .xml 은 읽으면 멈추므로 명시 오류
                let m = fs::metadata(&p).map_err(|x| format!("{}: {x}", p.display()))?;
                if !m.is_file() {
                    return Err(format!("일반 파일이 아닌 XML 입력: {}", p.display()));
                }
                out.push(rel);
            }
        }
        Ok(())
    }
    let mut files = Vec::new();
    let mut seen_files: HashSet<PathBuf> = HashSet::new();
    for d in dirs.split(',') {
        if d.trim().is_empty() {
            return Err("입력 디렉터리에 빈 경로가 있습니다".into());
        }
        let meta = fs::metadata(d).map_err(|x| format!("입력 디렉터리 {d}: {x}"))?;
        if !meta.is_dir() {
            return Err(format!("입력 디렉터리가 아닙니다: {d}"));
        }
        let mut v = Vec::new();
        let prefix = if d.ends_with('/') { d.to_string() } else { format!("{d}/") };
        walk(Path::new(d), &prefix, &mut HashSet::new(), &mut v)?;
        v.sort();
        for f in v {
            let key = fs::canonicalize(&f).unwrap_or_else(|_| PathBuf::from(&f));
            if seen_files.insert(key) {
                files.push(f);
            }
        }
    }
    Ok(files)
}

/// `--detc` 기준일. 여러 `--raw` 디렉터리의 날짜가 서로 다르면 충돌로 오류를 낸다 (#865).
fn detc_basis_date(raw: &str) -> R<String> {
    let mut dates: BTreeSet<String> = BTreeSet::new();
    for d in raw.split(',') {
        let x = path_date(d);
        if !x.is_empty() {
            dates.insert(x);
        }
    }
    match dates.len() {
        0 => Err("--detc 를 쓰려면 --date YYYYMMDD 가 필요합니다 (--raw 경로에서 스냅샷 날짜를 찾지 못함)".into()),
        1 => Ok(dates.into_iter().next().unwrap()),
        _ => Err(format!(
            "--detc 기준일이 --raw 경로마다 다릅니다 ({}) — --date YYYYMMDD 로 하나를 지정하세요",
            dates.into_iter().collect::<Vec<_>>().join(", ")
        )),
    }
}

/// 기준일 확정 지점 가드 (#876). `--date`·경로 날짜는 이미 검증되지만,
/// 무효 기준일이 새어 들어오면 전부 시행 중으로 해석되지 않게 확정 지점에서 막는다.
/// 빈 기준일의 기존 의미(기준 없음)는 유지한다.
fn check_basis_date(s: &str) -> R<()> {
    if s.is_empty() || valid_ymd(s) {
        Ok(())
    } else {
        Err(format!("기준일이 실제 날짜(YYYYMMDD)가 아닙니다: '{s}'"))
    }
}

fn normpath(p: &str) -> Vec<String> {
    let abs = p.starts_with('/');
    let mut parts: Vec<String> = Vec::new();
    for c in p.split('/') {
        match c {
            "" | "." => {}
            ".." => {
                if parts.last().map_or(false, |x| x != "..") {
                    parts.pop();
                } else if !abs {
                    parts.push("..".into());
                }
            }
            x => parts.push(x.into()),
        }
    }
    let mut out = Vec::new();
    if abs {
        out.push(String::new());
    }
    out.extend(parts);
    if out.is_empty() {
        out.push(".".into());
    }
    out
}

/// klawc.path_date: 경로 성분 안에서 경계가 분명한 실제 날짜(YYYYMMDD·YYYY-MM-DD 등)만 찾는다 (#768).
fn path_date(dirs: &str) -> String {
    fn find(s: &str) -> Option<String> {
        let cs: Vec<char> = s.chars().collect();
        let dig = |c: char| klaw_xml::py::decimal_value(c).map(|d| char::from(b'0' + d as u8));
        for st in 0..cs.len() {
            if st > 0 && is_dec(cs[st - 1]) {
                continue;
            }
            let mut i = st;
            let mut got = String::new();
            let mut ok = true;
            let mut sep: Option<bool> = None;
            for (gi, n) in [4usize, 2, 2].iter().enumerate() {
                if gi > 0 {
                    let has_dash = i < cs.len() && cs[i] == '-';
                    match sep {
                        None => sep = Some(has_dash),
                        Some(prev) if prev != has_dash => {
                            ok = false;
                            break;
                        }
                        Some(_) => {}
                    }
                    if has_dash {
                        i += 1;
                    }
                }
                for _ in 0..*n {
                    match cs.get(i).and_then(|c| dig(*c)) {
                        Some(d) => {
                            got.push(d);
                            i += 1;
                        }
                        None => {
                            ok = false;
                            break;
                        }
                    }
                }
                if !ok {
                    break;
                }
            }
            if ok && (i >= cs.len() || !is_dec(cs[i])) && valid_ymd(&got) {
                let y: i64 = got[0..4].parse().unwrap_or(0);
                if (1900..=2099).contains(&y) {
                    return Some(got);
                }
            }
        }
        None
    }
    for d in dirs.split(',') {
        if d.is_empty() {
            continue;
        }
        for part in normpath(d).iter().rev() {
            if let Some(x) = find(part) {
                return x;
            }
        }
    }
    String::new()
}

fn sha256_file(p: &str) -> std::io::Result<String> {
    let mut f = File::open(p)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 16];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(hex(&h.finalize()))
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn sha256_many(paths: &[String], jobs: i64) -> R<HashMap<String, String>> {
    let n = if paths.len() >= 32 { (if jobs > 0 { jobs } else { cpu_count() }).min(16) as usize } else { 1 };
    let pool = rayon::ThreadPoolBuilder::new().num_threads(n.max(1)).build().map_err(e("pool"))?;
    let v: Vec<std::io::Result<(String, String)>> =
        pool.install(|| paths.par_iter().map(|p| sha256_file(p).map(|h| (p.clone(), h))).collect());
    v.into_iter().map(|x| x.map_err(|x| x.to_string())).collect()
}

fn basename(p: &str) -> String {
    p.rsplit('/').next().unwrap_or(p).to_string()
}

fn truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
        Some(Value::Number(n)) => n.as_f64().map_or(true, |f| f != 0.0),
    }
}

fn id_str(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        x => std_string(x),
    }
}

fn read_json(p: &Path) -> R<Value> {
    let s = fs::read_to_string(p).map_err(|x| format!("{}: {x}", p.display()))?;
    serde_json::from_str(&s).map_err(|x| format!("{}: {x}", p.display()))
}

fn write_bytes(p: &Path, b: &[u8]) -> R<()> {
    fs::write(p, b).map_err(|x| format!("{}: {x}", p.display()))
}

/// 산출물을 임시 파일에 쓰고 이름을 바꿔 원자적으로 갱신한다.
/// 실패해도 기존 산출물은 보존한다 (#876).
fn write_atomic(path: &Path, data: &[u8]) -> R<()> {
    write_bytes_atomic(path, data)
}

/// 상태 파일용: 실패하면 이전 성공 상태가 남지 않도록 기존 상태 파일을 무효화한다 (#865).
/// 지우면 소비자가 파일 없음(NotFound)을 정상·초기 상태로 읽어 거짓 성공으로
/// 뒤집히므로, 존재는 유지하되 파싱이 실패하는 0바이트로 절단한다 (#876).
/// 동시 실행에서 다른 쪽이 방금 쓴 상태까지 무효화할 수 있으나 상태 파일은 마지막
/// 기록이 이기는 값이라 산출물과 달리 무효화가 보존보다 안전하다.
fn write_status_atomic(path: &Path, data: &[u8]) -> R<()> {
    write_atomic(path, data).inspect_err(|_| invalidate_status_file(path))
}

/// 상태 파일을 0바이트로 만들어 존재는 남기되 읽으면 실패하게 한다 (#876).
/// 링크면 대상을 절단하지 않고 링크를 빈 일반 파일로 바꾼다.
fn invalidate_status_file(path: &Path) {
    let is_link = fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink());
    if !is_link {
        if fs::OpenOptions::new().write(true).truncate(true).open(path).is_ok() {
            return;
        }
    }
    let _ = fs::remove_file(path);
    let _ = fs::OpenOptions::new().create_new(true).write(true).open(path);
}

/// 같은 디렉터리 고유 임시 파일에 쓰고 fsync 한 뒤 rename 한다 (#911).
fn write_bytes_atomic(p: &Path, b: &[u8]) -> R<()> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static STATUS_SEQ: AtomicU64 = AtomicU64::new(0);
    let mut last_err = None;
    for _ in 0..16 {
        let seq = STATUS_SEQ.fetch_add(1, Ordering::Relaxed);
        let mut tmp_os = p.as_os_str().to_owned();
        tmp_os.push(format!(".{}.{seq}.tmp", std::process::id()));
        let tmp = PathBuf::from(tmp_os);
        let mut f = match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
        {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                last_err = Some(format!("{}: {e}", tmp.display()));
                continue;
            }
            Err(e) => return Err(format!("{}: {e}", tmp.display())),
        };
        let res = (|| -> R<()> {
            f.write_all(b).map_err(|x| format!("{}: {x}", tmp.display()))?;
            f.sync_all().map_err(|x| format!("{}: {x}", tmp.display()))?;
            drop(f);
            fs::rename(&tmp, p).map_err(|x| format!("{}: {x}", p.display()))?;
            if let Some(parent) = p.parent() {
                if let Ok(df) = fs::File::open(parent) {
                    let _ = df.sync_all();
                }
            }
            Ok(())
        })();
        if res.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        return res;
    }
    Err(last_err.unwrap_or_else(|| format!("{}: 임시 파일 경로 확보 실패", p.display())))
}

fn lines(p: &Path) -> R<BufReader<File>> {
    Ok(BufReader::with_capacity(1 << 20, File::open(p).map_err(|x| format!("{}: {x}", p.display()))?))
}

/// `BufRead::lines()`처럼 줄 단위로 읽되, 한 줄이 `max` 바이트를 넘으면 오류로 끊는다 (#917).
/// 무한정 읽으면 손상된 자식 출력 한 줄이 메모리를 끝없이 잡아먹는다.
fn read_capped_line<Rd: BufRead>(rd: &mut Rd, max: usize) -> R<Option<String>> {
    let mut buf = Vec::new();
    let n = rd.read_until(b'\n', &mut buf).map_err(e("read_line"))?;
    if n == 0 {
        return Ok(None);
    }
    if n > max {
        return Err(format!("줄 길이가 상한 {max} 바이트를 넘습니다"));
    }
    if buf.last() == Some(&b'\n') {
        buf.pop();
        if buf.last() == Some(&b'\r') {
            buf.pop();
        }
    }
    String::from_utf8(buf).map(Some).map_err(|x| format!("유효하지 않은 UTF-8 줄: {x}"))
}

fn count_lines(p: &Path) -> R<usize> {
    let mut f = File::open(p).map_err(|x| format!("{}: {x}", p.display()))?;
    let mut buf = [0u8; 65536];
    let (mut n, mut last) = (0usize, None::<u8>);
    loop {
        let k = f.read(&mut buf).map_err(e("read"))?;
        if k == 0 {
            break;
        }
        n += buf[..k].iter().filter(|b| **b == b'\n').count();
        last = Some(buf[k - 1]);
    }
    Ok(n + usize::from(matches!(last, Some(b) if b != b'\n')))
}

fn i64_of(v: Option<&Value>) -> i64 {
    match v {
        Some(Value::Number(n)) => n.as_i64().unwrap_or(0),
        Some(Value::Bool(b)) => *b as i64,
        _ => 0,
    }
}

fn get_i(v: &Value, k: &str) -> i64 {
    i64_of(v.get(k))
}

fn s(v: &Value, k: &str) -> String {
    v.get(k).map(py_str).unwrap_or_else(|| "0".into())
}

/// skeleton(law): 문맥 전용 법령의 번호 구조만 (klawc.skeleton). paras 짝은 튜플(피클로 갈 때 law_to_pv 가 바꾼다).
fn skeleton(mut law: Value) -> Value {
    let o = law.as_object_mut().unwrap();
    o.insert("context".into(), Value::Bool(true));
    o.insert("addendum".into(), Value::String(String::new()));
    o.insert("roundtrip_checked".into(), json!(0));
    o.insert("roundtrip_ok".into(), json!(0));
    let annexes: Vec<Value> = o.get("annexes").and_then(|x| x.as_array()).cloned().unwrap_or_default().into_iter().map(|mut x| {
        if let Some(m) = x.as_object_mut() {
            m.insert("text".into(), Value::String(String::new()));
        }
        x
    }).collect();
    o.insert("annexes".into(), Value::Array(annexes));
    let txt = |v: &Value| v.get("text").and_then(|x| x.as_str()).unwrap_or("").to_string();
    if let Some(arts) = o.get_mut("articles").and_then(|x| x.as_array_mut()) {
        for a in arts.iter_mut() {
            let mut paras = Vec::new();
            for p in a["paras"].as_array().cloned().unwrap_or_default() {
                let mut parts = vec![txt(&p)];
                let items = p["items"].as_array().cloned().unwrap_or_default();
                for it in &items {
                    parts.push(txt(it));
                }
                for it in &items {
                    for sb in it.get("subs").and_then(|x| x.as_array()).cloned().unwrap_or_default() {
                        parts.push(txt(&sb));
                    }
                }
                paras.push(json!([p["no"].clone(), parts.join(" ")]));
            }
            let mut whole = vec![txt(a)];
            whole.extend(paras.iter().map(|x| x[1].as_str().unwrap().to_string()));
            let whole = whole.join(" ");
            let am = a.as_object_mut().unwrap();
            if whole.contains("과태료") {
                am.insert("fine_text".into(), json!({"all": whole, "paras": paras}));
            }
            am.insert("text".into(), Value::String(String::new()));
            if let Some(ps) = am.get_mut("paras").and_then(|x| x.as_array_mut()) {
                for p in ps.iter_mut() {
                    p["text"] = Value::String(String::new());
                    if let Some(its) = p.get_mut("items").and_then(|x| x.as_array_mut()) {
                        for it in its.iter_mut() {
                            it["text"] = Value::String(String::new());
                            let subs: Vec<Value> = it
                                .as_object_mut()
                                .and_then(|m| m.remove("subs"))
                                .and_then(|x| match x {
                                    Value::Array(a) => Some(a),
                                    _ => None,
                                })
                                .unwrap_or_default()
                                .into_iter()
                                .map(|sb| {
                                    if let Value::Object(mut m) = sb {
                                        let mut out = serde_json::Map::with_capacity(m.len().max(2));
                                        out.insert("no".into(), m.remove("no").unwrap_or(Value::Null));
                                        let _ = m.remove("text");
                                        out.insert("text".into(), Value::String(String::new()));
                                        for (k, v) in m {
                                            out.insert(k, v);
                                        }
                                        Value::Object(out)
                                    } else {
                                        json!({"no": Value::Null, "text": ""})
                                    }
                                })
                                .collect();
                            it.as_object_mut().unwrap().insert("subs".into(), Value::Array(subs));
                        }
                    }
                }
            }
        }
    }
    law
}

/// context_view(law): 전체 AST → 문맥 전용 AST (klawc.context_view). 전체 파싱의 결과를 골격으로 저장할 때
/// 다시 읽지 않고 parse_law_xml(is_ctx=True) 가 만드는 모양으로 바꾼다.
fn context_view(law: Value) -> Value {
    let mut law = skeleton(law);
    let o = law.as_object_mut().unwrap();
    // 문맥 전용 파싱은 이 셋을 만들지 않는다 (skeleton() 만으로는 전체 AST 의 값이 남는다)
    o.insert("eff_clause".into(), Value::Null);
    o.insert("addendum_date".into(), Value::String(String::new()));
    o.remove("add_signals");
    o.insert("expiry".into(), json!({"targets": [], "skipped": []}));
    if let Some(ann) = o.get_mut("annexes").and_then(|x| x.as_array_mut()) {
        for x in ann.iter_mut() {
            if let Some(m) = x.as_object_mut() {
                m.insert("title".into(), Value::String(String::new()));
            }
        }
    }
    law
}

/// 입력 파일들의 4축 메타 스냅샷(size, mtime_ns, ctime_ns, ino/file_index).
/// 해시·파싱 전에 찍어 두고 state.json 기록 시점에는 절대 재측정하지 않는다 (#865, #1016).
fn sample_files_meta<'a>(paths: impl Iterator<Item = &'a String>) -> IndexMap<String, FileMetaGuard> {
    let mut out = IndexMap::new();
    for path in paths {
        if let Some(meta) = file_meta_guard(path) {
            out.entry(path.clone()).or_insert(meta);
        }
    }
    out
}

/// state.json 에 쓸 files_meta 행: 해시표에 있는 파일 중 해시 전 스냅샷에 찍힌 것만.
fn files_meta_rows<'a>(
    files_sha256: &'a IndexMap<String, String>,
    snapshot: &IndexMap<String, FileMetaGuard>,
) -> Vec<(&'a String, FileMetaGuard)> {
    files_sha256
        .keys()
        .filter_map(|k| snapshot.get(k).copied().map(|g| (k, g)))
        .collect()
}

/// --files-sha 대조표에서 이번 빌드의 원문 파일 해시만 고른다 (klawc._load_files_sha).
/// state.json(files_sha256)과 {경로: sha256} 을 모두 받으며, 쉼표(,)로 구분된 복수 경로를 순서대로 병합한다 (#545).
fn load_files_sha(path: &str, wanted: &[String]) -> Option<HashMap<String, String>> {
    if wanted.is_empty() {
        return None;
    }
    let norm_key = |p: &str| normpath(p).join("/");
    let want: HashMap<String, String> = wanted.iter().map(|x| (norm_key(x), x.clone())).collect();
    let mut out: HashMap<String, String> = HashMap::new();
    for part in path.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        let raw = match fs::read_to_string(part) {
            Ok(r) => r,
            Err(x) => {
                eprintln!("[주의] --files-sha 파일을 읽지 못해 대조표를 쓰지 않습니다 ({part}: {x})");
                return None;
            }
        };
        let v: Value = match serde_json::from_str(&raw) {
            Ok(v) => v,
            Err(x) => {
                eprintln!("[주의] --files-sha 파일이 손상돼 대조표를 쓰지 않습니다 ({part}: {x})");
                return None;
            }
        };
        let data = match v.get("files_sha256") {
            Some(Value::Object(m)) => Some(m),
            Some(_) => None,
            None => v.as_object(),
        };
        // state.json 의 files_meta(#865): 표에 적힌 크기·수정 시각이 실제 파일과 같을 때만 해시를 재사용한다.
        let meta_map = v.get("files_sha256").and_then(|_| v.get("files_meta")).and_then(|m| m.as_object());
        let Some(data) = data else {
            eprintln!("[주의] --files-sha 파일 꼴이 달라 대조표를 쓰지 않습니다 ({part})");
            return None;
        };
        for (k, val) in data {
            let Some(orig) = want.get(&norm_key(k)) else { continue };
            let Some(h) = val.as_str().filter(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit())) else {
                eprintln!("[주의] --files-sha 해시 꼴이 달라 대조표를 쓰지 않습니다 ({part}: {k})");
                return None;
            };
            match meta_map.and_then(|m| m.get(k)) {
                Some(mv) => {
                    let (Some(sz), Some(mt)) = (
                        mv.get("size").and_then(|x| x.as_u64()),
                        mv.get("mtime_ns").and_then(|x| x.as_u64()),
                    ) else {
                        eprintln!("[주의] --files-sha files_meta 꼴이 달라 대조표를 쓰지 않습니다 ({part}: {k})");
                        return None;
                    };
                    let Ok(fm) = fs::metadata(orig) else { continue };
                    let fm_time = fm
                        .modified()
                        .ok()
                        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                        .map(|d| d.as_nanos());
                    if fm.len() != sz || fm_time != Some(mt as u128) {
                        continue;
                    }
                    let saved_ct = mv.get("ctime_ns").and_then(|x| x.as_u64()).unwrap_or(0);
                    let saved_ino = mv.get("ino").and_then(|x| x.as_u64()).unwrap_or(0);
                    let saved_dev = mv.get("dev").and_then(|x| x.as_u64()).unwrap_or(0);
                    // Unix/Windows 에서는 5축(size·mtime·ctime/ChangeTime·ino/file_index·dev/volume)이 모두 0 이 아니고
                    // 현재 값과 일치할 때만 저장 해시를 재사용한다. 구 형식 행의 0·누락 축을
                    // 와일드카드로 두면 같은 크기·mtime 보존 교체가 낡은 해시를 재사용하게 된다(#1016 2차, B5).
                    if cfg!(any(unix, windows)) {
                        if saved_ct == 0 || saved_ino == 0 || saved_dev == 0 {
                            continue;
                        }
                        let Some(cur_g) = file_meta_guard(orig) else { continue };
                        if cur_g.ctime_ns != saved_ct
                            || cur_g.ino != saved_ino
                            || cur_g.dev != saved_dev
                        {
                            continue;
                        }
                    } else if saved_ct > 0 || saved_ino > 0 || saved_dev > 0 {
                        let Some(cur_g) = file_meta_guard(orig) else { continue };
                        if (saved_ct > 0 && cur_g.ctime_ns != saved_ct)
                            || (saved_ino > 0 && cur_g.ino != saved_ino)
                            || (saved_dev > 0 && cur_g.dev != saved_dev)
                        {
                            continue;
                        }
                    }
                }
                None => {
                    // files_meta 행이 없는 원문은 크기·변경 시각을 대조할 근거가 없으므로 옛 해시를 쓰지 않고
                    // 다시 해시한다(fail-closed, #1016 1차 B5: 크기가 달라진 파일에도 옛 해시가 통과하던 결함).
                    continue;
                }
            }
            let h = h.to_ascii_lowercase();
            match out.get(orig) {
                Some(prev) if *prev != h => {
                    eprintln!("[주의] --files-sha 중복 항목의 해시가 달라 먼저 값을 유지합니다 ({orig})");
                }
                Some(_) => {}
                None => {
                    out.insert(orig.clone(), h);
                }
            }
        }
    }
    if out.is_empty() { None } else { Some(out) }
}

// ───────────────────────────────────────────────────────── 빌드

struct LawMeta {
    id: String,
    sha: String,
    ctx: bool,
    n_articles: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
struct FileMetaGuard {
    size: u64,
    mtime_ns: u64,
    #[serde(default)]
    ctime_ns: u64,
    #[serde(default)]
    ino: u64,
    #[serde(default)]
    dev: u64,
}

fn file_meta_guard(path: &str) -> Option<FileMetaGuard> {
    let md = fs::metadata(path).ok()?;
    let mtime_ns = md
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_nanos();
    let mtime_ns = u64::try_from(mtime_ns).ok()?;
    if mtime_ns == 0 {
        return None;
    }
    #[cfg(unix)]
    let (ctime_ns, ino, dev) = {
        use std::os::unix::fs::MetadataExt;
        let c_ns = (md.ctime() as u128)
            .saturating_mul(1_000_000_000)
            .saturating_add(md.ctime_nsec().max(0) as u128);
        (u64::try_from(c_ns).unwrap_or(0), md.ino(), md.dev())
    };
    #[cfg(windows)]
    let (ctime_ns, ino, dev) = {
        use std::os::windows::io::AsRawHandle;
        #[repr(C)]
        struct ByHandleFileInfo {
            dw_file_attributes: u32,
            ft_creation_time: [u32; 2],
            ft_last_access_time: [u32; 2],
            ft_last_write_time: [u32; 2],
            dw_volume_serial_number: u32,
            n_file_size_high: u32,
            n_file_size_low: u32,
            n_number_of_links: u32,
            n_file_index_high: u32,
            n_file_index_low: u32,
        }
        #[repr(C)]
        struct FileBasicInfo {
            creation_time: i64,
            last_access_time: i64,
            last_write_time: i64,
            change_time: i64,
            file_attributes: u32,
            _pad: u32,
        }
        extern "system" {
            fn GetFileInformationByHandle(
                h_file: *mut std::ffi::c_void,
                info: *mut ByHandleFileInfo,
            ) -> i32;
            fn GetFileInformationByHandleEx(
                h_file: *mut std::ffi::c_void,
                info_class: i32,
                info: *mut std::ffi::c_void,
                size: u32,
            ) -> i32;
        }
        // FILE_INFO_BY_HANDLE_CLASS::FileBasicInfo == 0.
        const FILE_BASIC_INFO_CLASS: i32 = 0;
        let mut c_ns = 0u64;
        let mut f_idx = 0u64;
        let mut volume = 0u64;
        if let Ok(f) = File::open(path) {
            let h = f.as_raw_handle() as *mut std::ffi::c_void;
            let mut info = std::mem::MaybeUninit::<ByHandleFileInfo>::zeroed();
            let ok = unsafe { GetFileInformationByHandle(h, info.as_mut_ptr()) };
            if ok != 0 {
                let info = unsafe { info.assume_init() };
                volume = info.dw_volume_serial_number as u64;
                f_idx = ((info.n_file_index_high as u64) << 32) | info.n_file_index_low as u64;
            }
            // B5: creation_time 은 제자리 수정에 불변이라 Unix ctime 상당 축이 못 된다.
            // NTFS ChangeTime(FileBasicInfo)을 쓴다 — 내용·메타 변경 시 갱신된다.
            let mut basic = std::mem::MaybeUninit::<FileBasicInfo>::zeroed();
            let ok2 = unsafe {
                GetFileInformationByHandleEx(
                    h,
                    FILE_BASIC_INFO_CLASS,
                    basic.as_mut_ptr() as *mut std::ffi::c_void,
                    std::mem::size_of::<FileBasicInfo>() as u32,
                )
            };
            if ok2 != 0 {
                let basic = unsafe { basic.assume_init() };
                if basic.change_time > 0 {
                    // FILETIME/ChangeTime: 100ns 단위 since 1601.
                    c_ns = (basic.change_time as u64).saturating_mul(100);
                }
            }
        }
        (c_ns, f_idx, volume)
    };
    #[cfg(not(any(unix, windows)))]
    let (ctime_ns, ino, dev) = (0u64, 0u64, 0u64);
    Some(FileMetaGuard {
        size: md.len(),
        mtime_ns,
        ctime_ns,
        ino,
        dev,
    })
}

fn meta_guard_matches(pm: &FileMetaGuard, cm: &FileMetaGuard) -> bool {
    if pm.mtime_ns == 0 || cm.mtime_ns == 0 || pm.size != cm.size || pm.mtime_ns != cm.mtime_ns {
        return false;
    }
    #[cfg(any(unix, windows))]
    {
        if pm.ctime_ns == 0 || cm.ctime_ns == 0 || pm.ctime_ns != cm.ctime_ns {
            return false;
        }
        if pm.ino == 0 || cm.ino == 0 || pm.ino != cm.ino {
            return false;
        }
        if pm.dev == 0 || cm.dev == 0 || pm.dev != cm.dev {
            return false;
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        if (pm.ctime_ns > 0 && pm.ctime_ns != cm.ctime_ns)
            || (pm.ino > 0 && pm.ino != cm.ino)
            || (pm.dev > 0 && pm.dev != cm.dev)
        {
            return false;
        }
    }
    true
}

/// files_meta 가드로 무변경 파일은 sha256_many 를 건너뛰고 이전 해시를 재사용한다 (#1016 PR-1).
/// 반환값: (cur_hashes, n_reused, n_hashed)
fn hash_files_with_meta_guard(
    files: &[String],
    prev_sha: &HashMap<String, String>,
    prev_meta: Option<&HashMap<String, FileMetaGuard>>,
    verify_input_sha: bool,
    jobs: i64,
) -> R<(HashMap<String, String>, usize, usize)> {
    if verify_input_sha || prev_meta.is_none() {
        let cur = sha256_many(files, jobs)?;
        let n = cur.len();
        return Ok((cur, 0, n));
    }
    let meta_map = prev_meta.unwrap();
    let mut out = HashMap::with_capacity(files.len());
    let mut to_hash = Vec::new();
    let mut n_reused = 0usize;
    for f in files {
        let reusable = match (prev_sha.get(f), meta_map.get(f), file_meta_guard(f)) {
            (Some(h), Some(pm), Some(cm))
                if h.len() == 64
                    && h.bytes().all(|b| b.is_ascii_hexdigit())
                    && meta_guard_matches(pm, &cm) =>
            {
                Some(h.clone())
            }
            _ => None,
        };
        if let Some(h) = reusable {
            out.insert(f.clone(), h);
            n_reused += 1;
        } else {
            to_hash.push(f.clone());
        }
    }
    let n_hashed = to_hash.len();
    if !to_hash.is_empty() {
        let fresh = sha256_many(&to_hash, jobs)?;
        out.extend(fresh);
    }
    Ok((out, n_reused, n_hashed))
}

#[derive(Deserialize)]
struct PrevState {
    #[serde(default)]
    sha256: IndexMap<String, String>,
    #[serde(default)]
    files_sha256: Option<HashMap<String, String>>,
    #[serde(default)]
    files_meta: Option<HashMap<String, FileMetaGuard>>,
    #[serde(default)]
    args_sig: Option<Value>,
    #[serde(default)]
    edges: Vec<(String, String)>,
}

struct Build {
    a: Args,
    env: Env,
    out: PathBuf,
    files: Vec<String>,
    ctx_files: Vec<String>,
    part: Option<(i64, i64)>,
    detc_dirs: Vec<String>,
    detc_files: Vec<String>,
    trty_dirs: Vec<String>,
    trty_files: Vec<String>,
    eff_date: String,
    np_layer: Option<bool>,
    args_sig: Value,
    stage_sigs: stage_ckpt::StageSigs,
    ckpt: stage_ckpt::StageCkptRuntime,
    prev_incomplete: bool,
    outputs_ok: bool,
    cur_fsha_pre: Option<HashMap<String, String>>,
    laws: Vec<LawMeta>,
    roundtrip_checked: i64,
    roundtrip_ok: i64,
    bad: Vec<String>,
    dup: Vec<String>,
    superseded: Vec<String>,
    manifest_rows: Vec<slice::LawManifestRow>,
    files_sha256: IndexMap<String, String>,
    files_meta: IndexMap<String, FileMetaGuard>,
    nfuture: i64,
    expiry_targets: i64,
    expiry_unmarked: i64,
    expiry_skipped: std::collections::BTreeMap<String, i64>,
    expiry_rows: Vec<Value>,
    doc_stats: std::collections::BTreeMap<String, i64>,
    laws_path: Option<PathBuf>,
    resolve_dir: Option<PathBuf>,
    junyong_idx: Vec<usize>,
    nrefs: usize,
    edges: Vec<(String, String)>,
    refs_checked: Option<PathBuf>,
    faults_n: usize,
    rep: Option<Value>,
    gpu_sem_report: Option<Value>,
    typing_path: Option<PathBuf>,
    penalty: Option<(PathBuf, PathBuf)>,
    mods: Vec<Value>,
    emit_ran: bool,
    timings: Vec<(String, f64)>,
    tmp: Option<PathBuf>,
    cache_dir: Option<PathBuf>,
    _cache_lease: CacheLease,
}

fn p(b: &Build, name: &str) -> PathBuf {
    b.out.join(name)
}

fn sub_cache_dir(base_cache: Option<&str>, stage: &str) -> Option<String> {
    let cd = base_cache?.trim();
    if cd.is_empty() {
        return None;
    }
    Some(Path::new(cd).join(stage).to_string_lossy().into_owned())
}

fn infer_snap_date(snap_p: &Path) -> String {
    if let Some(name) = snap_p.file_name().and_then(|s| s.to_str()) {
        let d = path_date(name);
        if !d.is_empty() {
            return d;
        }
    }
    if let Ok(real) = fs::canonicalize(snap_p) {
        if let Some(name) = real.file_name().and_then(|s| s.to_str()) {
            return path_date(name);
        }
    }
    String::new()
}

fn find_klaw_store_bin(rust_root: &Path) -> Option<PathBuf> {
    let exe_name = format!("klaw-store{}", std::env::consts::EXE_SUFFIX);
    for cand in [
        rust_root.join("klaw-store").join("target").join("release").join(&exe_name),
        rust_root.join("target").join("release").join(&exe_name),
        rust_root.join("klaw-store").join("target").join("debug").join(&exe_name),
        rust_root.join("target").join("debug").join(&exe_name),
    ] {
        if is_exec(&cand) {
            return Some(cand);
        }
    }
    None
}

impl Build {
    fn new(mut a: Args, env: Env) -> R<Build> {
        let cache_dir_str = a
            .cache_dir
            .clone()
            .or_else(|| std::env::var("KLAW_CACHE_DIR").ok().filter(|s| !s.trim().is_empty()));
        a.cache_dir = cache_dir_str.clone();
        // 인자 검증이 잠금보다 먼저다. 무효한 --cache-dir 인데 .locks 생성과
        // 최대 600초 대기가 먼저 일어나면 안 된다 (#876).
        if let Some(cd) = &cache_dir_str {
            if cd.contains(',') {
                return Err("--cache-dir / KLAW_CACHE_DIR 경로에는 쉼표(,)를 쓸 수 없습니다".into());
            }
        }
        // 입력·인자 검증을 영속 캐시 GC·OUT/sem 교체보다 먼저 끝낸다 (#876).
        // 단순 인자 오류로 기존 캐시가 정리되거나 정상 build_stages 가
        // 미완료로 덮이면 안 된다.
        let files = xml_files(&a.raw)?;
        let ctx_files = xml_files(&a.context)?;
        let part = if a.part.is_empty() {
            None
        } else {
            Some(check_part(&a.part).ok_or_else(|| format!("--part {}: 0 <= K < N (N >= 1) 인 K/N 꼴이어야 합니다", a.part))?)
        };
        let detc_dirs: Vec<String> = a.detc.split(',').filter(|x| !x.is_empty()).map(String::from).collect();
        let detc_files = xml_files(&a.detc)?;
        let trty_dirs: Vec<String> = a.trty.split(',').filter(|x| !x.is_empty()).map(String::from).collect();
        let trty_files = xml_files(&a.trty)?;
        // files_meta 는 해시·파싱 전에 찍는다 (#865 리뷰). state 기록 시점에 다시 재면
        // 빌드 중 바뀐 파일의 새 메타에 옛 해시가 붙어 다음 실행이 낡은 해시를 재사용한다.
        // 먼저 찍으면 변경은 메타 불일치로 드러나 다시 해시하는 안전한 방향으로 떨어진다.
        let files_meta = sample_files_meta(
            files
                .iter()
                .chain(ctx_files.iter())
                .chain(detc_files.iter())
                .chain(trty_files.iter()),
        );
        let mut eff_date = a.date.clone();
        if !detc_dirs.is_empty() && eff_date.is_empty() {
            eff_date = detc_basis_date(&a.raw)?;
        }
        check_basis_date(&eff_date)?;
        let ord_deleg_sig = if a.ordinance_delegations.is_empty() {
            None
        } else {
            let mut hs = Vec::new();
            for p_raw in a.ordinance_delegations.split(',') {
                if p_raw.is_empty() {
                    return Err("--ordinance-delegations: 빈 경로가 있습니다".into());
                }
                if !Path::new(p_raw).is_file() {
                    return Err(format!("--ordinance-delegations 파일이 없습니다: {p_raw}"));
                }
                hs.push(format!("{p_raw}={}", sha256_file(p_raw).map_err(e("ord_deleg"))?));
            }
            Some(format!("ord_deleg:{}", hs.join(",")))
        };
        // 명시 파싱 캐시는 영속 캐시 준비(GC)보다 먼저 잠근다 (#876, #1054 A-NB2/B-NB3).
        let explicit_pc_raw = a.parse_cache.clone();
        let explicit_pc_dirs = explicit_pc_raw
            .as_deref()
            .map(parse_cache_parent_dirs)
            .unwrap_or_default();
        let pver_init = py_str(&env.probe["parse_cache_ver"]);
        let pver_eff = if pver_init.is_empty() {
            PARSE_CACHE_VER_BASE.to_string()
        } else {
            pver_init.clone()
        };
        let cver_init = py_str(&env.probe["parse_ctx_ver"]);
        let cver_eff = if cver_init.is_empty() {
            PARSE_CTX_VER_BASE.to_string()
        } else {
            cver_init
        };
        let (raw_p_name, raw_gc_prefix) = raw_pack_dir_and_gc_prefix(&pver_eff, &a.doc);
        let ctx_p_name = format!("parse_ctx_v_{cver_eff}");
        let raw_pack_allowed_init = part.is_none();
        let mut cache_lease = lock_explicit_parse_caches(
            explicit_pc_raw.as_deref(),
            cache_dir_str.is_some(),
            a.parse_cache_readonly,
        );
        if a.parse_cache_readonly {
            let ro_reads_parent_raw = raw_pack_allowed_init
                && !cache_dir_str.as_deref().is_some_and(|cd| {
                    !explicit_pc_dirs
                        .iter()
                        .any(|d| same_resolved_dir(Path::new(cd), d))
                });
            for ro_d in &explicit_pc_dirs {
                if !ro_d.is_dir() {
                    continue;
                }
                match acquire_cache_use_lock_existing(ro_d, std::ffi::OsStr::new(&ctx_p_name)) {
                    Ok(Some(l_ro)) => cache_lease.merge(l_ro),
                    Ok(None) => {}
                    Err(e) => eprintln!(
                        "[주의] 읽기 전용 parse_ctx 캐시 사용 잠금 실패, GC 보호 없이 계속합니다 ({}/{ctx_p_name}): {e}",
                        ro_d.display()
                    ),
                }
                if ro_reads_parent_raw {
                    match acquire_cache_use_lock_existing(ro_d, std::ffi::OsStr::new(&raw_p_name)) {
                        Ok(Some(l_ro)) => cache_lease.merge(l_ro),
                        Ok(None) => {}
                        Err(e) => eprintln!(
                            "[주의] 읽기 전용 parse_raw 캐시 사용 잠금 실패, GC 보호 없이 계속합니다 ({}/{raw_p_name}): {e}",
                            ro_d.display()
                        ),
                    }
                }
            }
        }
        if !a.parse_cache_readonly {
            // 명시 --parse-cache 부모의 ctx/raw Pack 기록 경로는 버전 파일명
            // 여부와 무관하게 영속 캐시 준비(GC) 전에 잠근다 (#1054 B-NB3).
            for (idx, parent) in explicit_pc_dirs.iter().enumerate() {
                if cache_dir_str
                    .as_deref()
                    .is_some_and(|cd| same_resolved_dir(Path::new(cd), parent))
                {
                    continue;
                }
                if !parent.is_dir() {
                    if let Err(e) = fs::create_dir_all(parent) {
                        eprintln!(
                            "[주의] 명시 parse Pack 캐시 폴더 생성 실패, GC 보호 없이 계속합니다 ({}): {e}",
                            parent.display()
                        );
                        continue;
                    }
                }
                match acquire_cache_use_lock(parent, std::ffi::OsStr::new(&ctx_p_name)) {
                    Ok(l_ctx) => cache_lease.merge(l_ctx),
                    Err(e) => eprintln!(
                        "[주의] 명시 parse_ctx 캐시 사용 잠금 실패, GC 보호 없이 계속합니다 ({}/{ctx_p_name}): {e}",
                        parent.display()
                    ),
                }
                if idx == 0 && cache_dir_str.is_none() && raw_pack_allowed_init {
                    match acquire_cache_use_lock(parent, std::ffi::OsStr::new(&raw_p_name)) {
                        Ok(l_raw) => cache_lease.merge(l_raw),
                        Err(e) => eprintln!(
                            "[주의] 명시 parse_raw 캐시 사용 잠금 실패, GC 보호 없이 계속합니다 ({}/{raw_p_name}): {e}",
                            parent.display()
                        ),
                    }
                }
            }
        }
        let mut cache_dir: Option<PathBuf> = None;
        if let Some(cd) = &cache_dir_str {
            let sver = py_str(&env.probe["sem_version"]);
            let toolchain = py_str(&env.probe["lean_toolchain"]);
            let lake_version = hash_tag(&[toolchain.as_bytes()]);
            // 툴체인을 못 읽었으면(빈 값) 서로 다른 툴체인이 같은 .lake 를
            // 공유하지 않도록 연결을 건너뛴다 (#949 리뷰).
            let link_lake = !a.no_lean && !toolchain.is_empty();
            // 준비가 시작된 뒤 실패하면 OUT/sem 교체·GC 가 이미 일어났을 수
            // 있어 이전 성공 build_stages 를 그대로 두지 않는다 (#876).
            let prepared = prepare_persistent_cache(
                Path::new(cd),
                Path::new(&a.out),
                &mut a.parse_cache,
                &pver_eff,
                &sver,
                &lake_version,
                link_lake,
                2,
            );
            match prepared {
                Ok(lease) => {
                    cache_lease.merge(lease);
                    let cd_p = Path::new(cd);
                    let own_cache_writable = !a.parse_cache_readonly
                        || !explicit_pc_dirs.iter().any(|d| same_resolved_dir(cd_p, d));
                    if own_cache_writable {
                        match acquire_cache_use_lock(cd_p, std::ffi::OsStr::new(&raw_p_name)) {
                            Ok(l1) => {
                                cache_lease.merge(l1);
                                gc_cache_versions(cd_p, &raw_gc_prefix, &raw_p_name, 2);
                            }
                            Err(e) => eprintln!("[주의] parse_raw 영속 캐시 잠금 획득 실패 ({raw_p_name}): {e}"),
                        }
                        match acquire_cache_use_lock(cd_p, std::ffi::OsStr::new(&ctx_p_name)) {
                            Ok(l2) => {
                                cache_lease.merge(l2);
                                gc_cache_versions(cd_p, "parse_ctx_v_", &ctx_p_name, 2);
                            }
                            Err(e) => eprintln!("[주의] parse_ctx 영속 캐시 잠금 획득 실패 ({ctx_p_name}): {e}"),
                        }
                    }
                    cache_dir = Some(PathBuf::from(cd));
                }
                Err(x) => {
                    mark_build_stages_failed(Path::new(&a.out), "init");
                    return Err(x);
                }
            }
        }
        let np_layer = if a.no_sem { None } else { Some(env.pv("np_avail").as_bool().unwrap_or(false)) };
        let opt_s = |s: &str| Value::String(s.to_string());
        let mut sig_v = vec![
            env.pv("pipeline_ver").clone(), opt_s(&a.raw), opt_s(&a.part), opt_s(&a.context), opt_s(&a.date),
            opt_s(&eff_date), opt_s(&a.detc), Value::Bool(a.no_lean), Value::Bool(a.no_sem),
            match np_layer { None => Value::Null, Some(x) => Value::Bool(x) },
        ];
        if !trty_dirs.is_empty() {
            sig_v.push(Value::String(format!("trty:{}", a.trty)));
        }
        // 실행 도구·캐시 정체성도 서명에 넣어 바뀌면 증분 빠른 경로를 타지 않는다 (#768).
        sig_v.push(Value::String(format!("python:{}", a.python)));
        sig_v.push(Value::String(format!("ksem:{}", a.ksem.as_deref().unwrap_or(""))));
        sig_v.push(Value::String(format!("parse_cache:{}", a.parse_cache.as_deref().unwrap_or(""))));
        sig_v.push(Value::Bool(a.parse_cache_readonly));
        sig_v.push(Value::String(format!("files_sha:{}", a.files_sha.as_deref().unwrap_or(""))));
        // 환경변수로만 준 캐시 경로도 서명에 넣는다. 빠지면 캐시만 바꿔 재실행할 때
        // 빈 OUT/sem 으로 증분 빠른 경로가 거짓 성공한다 (#876).
        sig_v.push(Value::String(format!("cache_dir:{}", cache_dir_str.as_deref().unwrap_or(""))));
        sig_v.push(env.pv("knp_hash").clone());
        sig_v.push(env.pv("kiwi_args").clone());
        let bin_sigs: stage_ckpt::BinSigMap = env
            .probe
            .get("bin_sigs")
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_else(|| stage_ckpt::collect_bin_cache_sigs(&env.bins, &env.rust_root));
        let pver_base_s = {
            let v = py_str(&env.probe["parse_cache_ver"]);
            if v.is_empty() { PARSE_CACHE_VER_BASE.to_string() } else { v }
        };
        let cver_base_s = {
            let v = py_str(&env.probe["parse_ctx_ver"]);
            if v.is_empty() { PARSE_CTX_VER_BASE.to_string() } else { v }
        };
        let kb_salt_hex = stage_ckpt::hex_encode_bytes(&kb_terms_salt(std::env::var_os("KLAW_KB_TERMS").as_deref()));
        let kiwi_args_s = std_string(env.pv("kiwi_args"));
        let knp_hash_s = py_str(env.pv("knp_hash"));
        let lean_src_s = py_str(env.pv("lean_src"));
        let lean_tc_s = py_str(env.pv("lean_toolchain"));
        let group_schema_s = py_str(env.pv("group_schema"));
        let ord_sig_s = ord_deleg_sig.clone().unwrap_or_default();
        let stage_sigs = stage_ckpt::StageSigs::compute(&stage_ckpt::StageSigInputs {
            parse_cache_ver_base: &pver_base_s,
            parse_ctx_ver_base: &cver_base_s,
            build_src_hash: BUILD_SRC_HASH,
            raw: &a.raw,
            part: &a.part,
            context: &a.context,
            date: &a.date,
            eff_date: &eff_date,
            detc: &a.detc,
            trty: &a.trty,
            has_trty: !trty_dirs.is_empty(),
            no_lean: a.no_lean,
            no_sem: a.no_sem,
            np_layer,
            latest_mst: a.latest_mst,
            doc: &a.doc,
            ordin_shard: a.ordin_shard.as_deref(),
            gpu_mode: a.gpu.as_str(),
            python: &a.python,
            ksem: a.ksem.as_deref().unwrap_or(""),
            parse_cache: a.parse_cache.as_deref().unwrap_or(""),
            parse_cache_readonly: a.parse_cache_readonly,
            files_sha: a.files_sha.as_deref().unwrap_or(""),
            cache_dir: cache_dir_str.as_deref().unwrap_or(""),
            ord_deleg_sig: &ord_sig_s,
            knp_hash: &knp_hash_s,
            kiwi_args_json: &kiwi_args_s,
            kb_salt_hex: &kb_salt_hex,
            lean_src: &lean_src_s,
            lean_toolchain: &lean_tc_s,
            group_schema: &group_schema_s,
            store_dir: a.store.as_deref(),
            bin_sigs: &bin_sigs,
        });
        // 하위 실행 파일 의미론적 `--cache-sig` 기반 12개 stage_sigs 와 도구 루트를 서명에 넣는다 (#865, #1017).
        sig_v.push(Value::String(format!("rust_root:{}", env.rust_root.display())));
        stage_sigs.append_to_args_sig(&mut sig_v);
        if let Some(sig) = ord_deleg_sig {
            sig_v.push(Value::String(sig));
        }
        if a.latest_mst {
            sig_v.push(opt_s("latest_mst"));
        }
        if !a.doc.is_empty() {
            sig_v.push(Value::String(format!("doc:{}", a.doc)));
        }
        if let Some(os) = a.ordin_shard.as_deref() {
            sig_v.push(Value::String(format!("ordin_shard:{os}")));
        }
        sig_v.push(Value::String(format!("gpu:{}", a.gpu.as_str())));
        let args_sig = Value::Array(sig_v);
        Ok(Build {
            out: PathBuf::from(&a.out),
            files, ctx_files, part, detc_dirs, detc_files, trty_dirs, trty_files, eff_date, np_layer, args_sig,
            stage_sigs, ckpt: stage_ckpt::StageCkptRuntime::default(),
            prev_incomplete: false, outputs_ok: false, cur_fsha_pre: None, laws: Vec::new(), roundtrip_checked: 0, roundtrip_ok: 0,
            bad: Vec::new(), dup: Vec::new(), superseded: Vec::new(), manifest_rows: Vec::new(), files_sha256: IndexMap::new(), files_meta, nfuture: 0,
            expiry_targets: 0, expiry_unmarked: 0, expiry_skipped: std::collections::BTreeMap::new(), expiry_rows: Vec::new(),
            doc_stats: std::collections::BTreeMap::new(),
            laws_path: None,
            resolve_dir: None, junyong_idx: Vec::new(), nrefs: 0, edges: Vec::new(),
            refs_checked: None, faults_n: 0, rep: None, gpu_sem_report: None, typing_path: None, penalty: None, mods: Vec::new(), emit_ran: false,
            timings: Vec::new(), tmp: None, cache_dir, _cache_lease: cache_lease, a, env,
        })
    }

    fn all_files(&self) -> Vec<String> {
        let mut v = self.files.clone();
        v.extend(self.ctx_files.iter().cloned());
        v
    }

    fn tmp(&mut self) -> R<PathBuf> {
        if self.tmp.is_none() {
            fs::create_dir_all(&self.out).map_err(e("mkdir out"))?;
            let d = make_unique_dir(&self.out, ".rust-")?;
            self.tmp = Some(fs::canonicalize(&d).unwrap_or(d));
        }
        Ok(self.tmp.clone().unwrap())
    }

    fn base_jobs(&self) -> i64 {
        if self.a.jobs > 0 { self.a.jobs } else { cpu_count() }
    }

    fn effective_jobs(&self) -> i64 {
        kmem::grant_jobs(self.base_jobs())
    }

    fn jobs_s(&self) -> String {
        self.effective_jobs().to_string()
    }

    fn laws_p(&self) -> String {
        self.laws_path.as_ref().unwrap().to_string_lossy().into_owned()
    }

    fn state_path(&self) -> PathBuf {
        p(self, "state.json")
    }
}

/// 예측 가능한 이름·심볼릭 링크를 따라가지 않는 고유 임시 디렉터리 (#768).
fn make_unique_dir(parent: &Path, prefix: &str) -> R<PathBuf> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    for _ in 0..100 {
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        let d = parent.join(format!("{prefix}{}-{n}-{t}", std::process::id()));
        match fs::create_dir(&d) {
            Ok(()) => return Ok(d),
            Err(x) if x.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(x) => return Err(format!("mkdir {}: {x}", d.display())),
        }
    }
    Err(format!("임시 디렉터리를 만들지 못했습니다: {}", parent.display()))
}

/// 심볼릭 링크면 링크만 지우고 대상 내용은 건드리지 않는다 (#768).
fn remove_dir_all_safe(path: &Path) -> std::io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_symlink() => fs::remove_file(path),
        Ok(m) if m.is_dir() => fs::remove_dir_all(path),
        Ok(_) => fs::remove_file(path),
        Err(x) if x.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(x) => Err(x),
    }
}

fn unique_tmp_path(base: &Path) -> PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    PathBuf::from(format!("{}.{}.{n}.{t}.tmp", base.display(), std::process::id()))
}

/// 임시 파일을 오류 경로에서도 남기지 않도록 정리하는 가드 (#917).
struct TempFileGuard {
    path: Option<PathBuf>,
}

impl TempFileGuard {
    fn new(path: PathBuf) -> Self {
        Self { path: Some(path) }
    }

    fn disarm(&mut self) {
        self.path = None;
    }
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if let Some(path) = self.path.take() {
            // 정리 실패를 침묵으로 덮지 않는다 (#917). 이미 없는 파일은 정상이다.
            match fs::remove_file(&path) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => eprintln!(
                    "[주의] 임시 파일 삭제 실패: {}: {e}",
                    path.display()
                ),
            }
        }
    }
}

#[cfg(unix)]
fn process_alive(pid: u32) -> bool {
    extern "C" {
        fn kill(pid: i32, sig: i32) -> i32;
    }
    if pid == 0 || pid > i32::MAX as u32 {
        return false;
    }
    // sig 0 은 존재 확인만 한다. EPERM(1) 이면 살아 있으나 신호 권한만 없는 것이다.
    let rc = unsafe { kill(pid as i32, 0) };
    rc == 0 || std::io::Error::last_os_error().raw_os_error() == Some(1)
}

#[cfg(not(unix))]
fn process_alive(_pid: u32) -> bool {
    true
}

/// `unique_tmp_path` 가 남긴 `<대상>.<pid>.<seq>.<nanos>.tmp` 잔재 중 소유 프로세스가
/// 이미 죽은 것을 치운다 (#917). 살아 있는 다른 실행의 임시 파일은 건드리지 않는다.
/// stale tmp 를 찾을 디렉터리. 상대 파일명만 있으면 parent 가 빈 경로라
/// `read_dir("")` 가 실패해 청소가 무동작이 되므로 현재 디렉터리로 본다 (#917).
fn stale_tmp_parent(base: &Path) -> &Path {
    match base.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    }
}

fn cleanup_stale_unique_tmp_files(base: &Path) {
    let Some(name) = base.file_name().and_then(|x| x.to_str()) else {
        return;
    };
    let parent = stale_tmp_parent(base);
    let prefix = format!("{name}.");
    let rd = match fs::read_dir(parent) {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
        Err(e) => {
            eprintln!(
                "[주의] stale 임시 파일 청소용 디렉터리 읽기 실패: {}: {e}",
                parent.display()
            );
            return;
        }
    };
    for ent in rd.flatten() {
        let fname = ent.file_name();
        let Some(fname) = fname.to_str() else { continue };
        let Some(rest) = fname.strip_prefix(&prefix).and_then(|s| s.strip_suffix(".tmp")) else { continue };
        let parts: Vec<&str> = rest.split('.').collect();
        if parts.len() != 3
            || parts
                .iter()
                .any(|p| p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()))
        {
            continue;
        }
        let Ok(pid) = parts[0].parse::<u32>() else { continue };
        if !process_alive(pid) {
            // 정리 실패를 침묵으로 덮지 않는다 (#917).
            match fs::remove_file(ent.path()) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => eprintln!(
                    "[주의] stale 임시 파일 삭제 실패: {}: {e}",
                    ent.path().display()
                ),
            }
        }
    }
}

fn create_new_file(path: &Path) -> R<File> {
    fs::OpenOptions::new().create_new(true).write(true).open(path)
        .map_err(|x| format!("{}: {x}", path.display()))
}

fn parse_valid_summary_json(path: &Path) -> Option<Map<String, Value>> {
    if !fs::metadata(path).map(|m| m.is_file()).unwrap_or(false) {
        return None;
    }
    let bytes = fs::read(path).ok()?;
    let Value::Object(obj) = serde_json::from_slice::<Value>(&bytes).ok()? else {
        return None;
    };
    let laws = obj.get("laws").and_then(Value::as_i64).filter(|&n| n >= 0)?;
    if let Some(ctx_v) = obj.get("context_laws") {
        let ctx = ctx_v.as_i64().filter(|&n| n >= 0 && n <= laws)?;
        let _ = ctx;
    }
    for k in [
        "refs",
        "parse_failed_count",
        "duplicate_skipped_count",
        "superseded_skipped_count",
        "future_articles_skipped",
        "roundtrip_checked",
        "roundtrip_ok",
    ] {
        if let Some(v) = obj.get(k) {
            v.as_i64().filter(|&n| n >= 0)?;
        }
    }
    if let (Some(rc), Some(ro)) = (
        obj.get("roundtrip_checked").and_then(Value::as_i64),
        obj.get("roundtrip_ok").and_then(Value::as_i64),
    ) {
        if ro > rc {
            return None;
        }
    }
    if let Some(v) = obj.get("refs_ok") {
        if !v.is_null() {
            let ro = v.as_i64().filter(|&n| n >= 0)?;
            if let Some(rf) = obj.get("refs").and_then(Value::as_i64) {
                if ro > rf {
                    return None;
                }
            }
        }
    }
    for k in [
        "refs_external",
        "refs_fault",
        "refs_unverifiable",
        "refs_ambig",
        "junyong",
        "check_faults",
        "treaty_faults",
        "faults_total",
        "detc_seen",
        "detc_faults",
        "detc_unreadable",
        "detc_skipped",
    ] {
        if let Some(v) = obj.get(k) {
            if !v.is_null() {
                v.as_i64().filter(|&n| n >= 0)?;
            }
        }
    }
    if laws > 0 {
        // 실제 빌드된 summary.json 은 laws > 0 일 때 아래 핵심 집계 필드를 반드시 갖는다.
        // refs_ok 가 null·누락이면 인용 검사 통계가 없는 부분 산출물이므로 통과시키지 않는다 (#846).
        if !obj.get("law_articles").is_some_and(Value::is_object)
            || !obj.get("refs").and_then(Value::as_i64).is_some_and(|n| n >= 0)
            || !obj.get("refs_ok").and_then(Value::as_i64).is_some_and(|n| n >= 0)
            || !obj.get("faults").is_some_and(Value::is_object)
            || !obj.get("expiry").is_some_and(Value::is_object)
        {
            return None;
        }
        if let (Some(ok), Some(rf)) = (
            obj.get("refs_ok").and_then(Value::as_i64),
            obj.get("refs").and_then(Value::as_i64),
        ) {
            if ok > rf {
                return None;
            }
        }
    }
    Some(obj)
}

fn parse_valid_coverage_json(path: &Path) -> Option<Map<String, Value>> {
    if !fs::metadata(path).map(|m| m.is_file()).unwrap_or(false) {
        return None;
    }
    let bytes = fs::read(path).ok()?;
    let Value::Object(obj) = serde_json::from_slice::<Value>(&bytes).ok()? else {
        return None;
    };
    let parsed = obj.get("parsed").and_then(Value::as_i64).filter(|&n| n >= 0)?;
    let units_opt = obj.get("units").and_then(Value::as_i64);
    let total_opt = obj.get("total").and_then(Value::as_i64);
    if !units_opt.is_some_and(|n| n >= 0) && !total_opt.is_some_and(|n| n >= 0) {
        return None;
    }
    if let Some(u) = units_opt {
        if parsed > u {
            return None;
        }
    }
    for k in [
        "ambiguous",
        "resolved",
        "abstained",
        "quantity_conflicts",
        "definition_conflicts",
        "farkas_conflicts",
        "typing_candidates",
        "capped_pairs",
    ] {
        if let Some(v) = obj.get(k) {
            if !v.is_null() {
                v.as_i64().filter(|&n| n >= 0)?;
            }
        }
    }
    Some(obj)
}

/// JSONL 일반 파일을 한 줄씩 검사하며 유효한 JSON 객체 행의 개수를 돌려준다 (#768).
fn jsonl_object_count(path: &Path) -> Option<usize> {
    if !fs::metadata(path).map(|m| m.is_file()).unwrap_or(false) {
        return None;
    }
    let f = File::open(path).ok()?;
    let rd = BufReader::with_capacity(64 * 1024, f);
    let mut n = 0usize;
    for ln in rd.lines() {
        let line = ln.ok()?;
        if line.trim().is_empty() {
            continue;
        }
        if !matches!(serde_json::from_str::<Value>(&line), Ok(Value::Object(_))) {
            return None;
        }
        n += 1;
    }
    Some(n)
}

fn cov_nonneg(cov: &Map<String, Value>, k: &str) -> Option<i64> {
    cov.get(k).and_then(Value::as_i64).filter(|&n| n >= 0)
}

/// `coverage.json` 에 기록된 검사·샤드 건수와 Lean 산출물 본체(`check_symbols.json`,
/// `Checks/*.lean`, `PenaltyTargets.lean`, `KLawC.lean`, `Shards/*.lean`)를 대조한다 (#850, #856).
/// KLawC.lean 이 핵심 모듈 import 만 남기고 잘렸거나, 검사 모듈·벌칙 모듈·샤드 파일이
/// 지워지거나 0바이트가 된 경우를 통과시키지 않는다.
fn lean_artifacts_ready(out: &Path, cov: &Map<String, Value>) -> bool {
    let Some(checks_mods) = cov_nonneg(cov, "checks_mods") else { return false };
    for k in [
        "certs_ok",
        "certs_skipped",
        "certs_over_cap",
        "certs_convert_failed",
        "certs_sat",
        "res_skipped",
        "certs",
        "sig_pairs",
        "max_group",
        "shards_mods",
        "penalty_targets_rows",
    ] {
        if cov_nonneg(cov, k).is_none() {
            return false;
        }
    }
    let g = |k: &str| cov_nonneg(cov, k).unwrap_or(-1);
    // 건수 합산은 checked_add 로: 손상된 i64::MAX 급 값에서 패닉·랩 없이 거부한다 (#856).
    let (Some(certs_total), Some(skipped_total)) = (
        g("certs_ok").checked_add(g("certs_skipped")),
        g("certs_over_cap").checked_add(g("certs_convert_failed")),
    ) else {
        return false;
    };
    if g("certs") != certs_total || g("certs_skipped") != skipped_total || g("certs_sat") != 0 {
        return false;
    }
    let lean = out.join("lean");
    // check_symbols.json: 원자·행위 번호표. 키는 0..n-1 연속 번호이고 값은 null 이 아니다.
    // 인증서·충돌을 렌더했다면 행위 표가 비어 있을 수 없다 (#856). W(과태료) 모듈만 있는
    // 빌드는 두 표가 빈 객체인 것이 정상이므로 checks_mods>0 만으로는 막지 않는다.
    let Ok(sym_text) = fs::read_to_string(out.join("check_symbols.json")) else { return false };
    let Ok(sym_v) = serde_json::from_str::<Value>(&sym_text) else { return false };
    let Some(sym_o) = sym_v.as_object() else { return false };
    let sym_table = |m: Option<&Value>| -> Option<usize> {
        let o = m?.as_object()?;
        // JSON 객체 키 순서는 의미가 없으므로 열거 순서가 아니라 키 집합이
        // 정확히 0..n-1(표준 십진 표기)인지 대조한다 (#856).
        let mut keys: Vec<u64> = Vec::with_capacity(o.len());
        for (k, v) in o {
            let i: u64 = k.parse().ok()?;
            if *k != i.to_string() || v.is_null() {
                return None;
            }
            keys.push(i);
        }
        keys.sort_unstable();
        if keys.iter().enumerate().any(|(i, &k)| k != i as u64) {
            return None;
        }
        Some(o.len())
    };
    let (Some(n_atoms), Some(n_acts)) = (sym_table(sym_o.get("atoms")), sym_table(sym_o.get("acts"))) else {
        return false;
    };
    let cov_conflicts: i64 = match cov.get("conflicts") {
        Some(Value::Object(cm)) => {
            let mut s = 0i64;
            for v in cm.values() {
                let Some(c) = v.as_i64().filter(|&n| n >= 0) else { return false };
                let Some(t) = s.checked_add(c) else { return false };
                s = t;
            }
            s
        }
        _ => return false,
    };
    if (g("certs_ok") > 0 || cov_conflicts > 0) && n_acts == 0 {
        return false;
    }
    if g("certs_ok") > 0 && n_atoms == 0 {
        return false;
    }
    // Checks/*.lean: 기록된 검사 모듈 수만큼 있고 모두 비어 있지 않다.
    let cdir = lean.join("KLawC").join("Checks");
    let mut n_checks = 0i64;
    match fs::read_dir(&cdir) {
        Ok(rd) => {
            for ent in rd {
                let Ok(ent) = ent else { return false };
                let p = ent.path();
                if p.extension().and_then(|e| e.to_str()) == Some("lean") {
                    if !fs::metadata(&p).map(|md| md.is_file() && md.len() > 0).unwrap_or(false) {
                        return false;
                    }
                    n_checks += 1;
                }
            }
        }
        Err(x) if x.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return false,
    }
    if n_checks != checks_mods {
        return false;
    }
    // PenaltyTargets.lean: 벌칙 대상 행이 있을 때만 있다.
    let pen_rows = g("penalty_targets_rows");
    let pen_p = lean.join("KLawC").join("PenaltyTargets.lean");
    let pen_ok = fs::metadata(&pen_p).map(|md| md.is_file() && md.len() > 0).unwrap_or(false);
    if (pen_rows > 0) != pen_ok {
        return false;
    }
    // penalty_targets 집계 지도: 0 이상 정수 값. 벌칙 대상 행이 있으면 비어 있을 수 없다.
    let Some(pt) = cov.get("penalty_targets").and_then(Value::as_object) else { return false };
    if pt.values().any(|v| v.as_i64().filter(|&n| n >= 0).is_none()) || (pen_rows > 0 && pt.is_empty()) {
        return false;
    }
    // group_size 지도: 숫자 버킷 키 → 0 이상 정수. max_group>0 ⇔ 비어 있지 않음,
    // 가장 큰 버킷 키 ≤ max_group, 충돌이 있으면 비어 있을 수 없다 (#856).
    let Some(gs) = cov.get("group_size").and_then(Value::as_object) else { return false };
    let mut gs_max: Option<u64> = None;
    let mut gs_any_pos = false;
    for (k, v) in gs {
        let Ok(b) = k.parse::<u64>() else { return false };
        // "02"·"+2" 같은 비표준 키는 같은 버킷을 두 번 가리켜 한쪽을 가릴 수 있다 (#856).
        if *k != b.to_string() {
            return false;
        }
        let Some(n) = v.as_i64().filter(|&n| n >= 0) else { return false };
        gs_any_pos |= n > 0;
        gs_max = Some(gs_max.map_or(b, |m| m.max(b)));
    }
    if (g("max_group") > 0) != !gs.is_empty() {
        return false;
    }
    if gs_max.is_some_and(|b| b > g("max_group") as u64) {
        return false;
    }
    if cov_conflicts > 0 && !gs_any_pos {
        return false;
    }
    // KLawC.lean: 핵심 모듈과 샤드 모듈 S000..S{n-1} 을 정확히 한 번씩 import 하고, 샤드 파일이 있다.
    let Ok(text) = fs::read_to_string(lean.join("KLawC.lean")) else { return false };
    if text.trim().is_empty() {
        return false;
    }
    let imports: Vec<&str> = text
        .lines()
        .filter_map(|l| l.strip_prefix("import ").map(str::trim))
        .collect();
    for req in ["KLawC.Core", "KLawC.Theories"] {
        if !imports.contains(&req) {
            return false;
        }
    }
    let n_shards = g("shards_mods");
    let shard_imps: Vec<&str> = imports.iter().filter(|m| m.starts_with("KLawC.Shards.")).copied().collect();
    if shard_imps.len() as i64 != n_shards {
        return false;
    }
    let mut shard_names: Vec<String> = Vec::with_capacity(shard_imps.len());
    for m in shard_imps {
        let Some(name) = m.strip_prefix("KLawC.Shards.") else { return false };
        if name.is_empty() || name.contains('.') || name.contains('/') || name.contains('\\') {
            return false;
        }
        // parse_shards_out 과 같은 기준: S000..S{n-1} 만 허용하고 중복·임의 이름을 거부한다 (#856).
        let Some(digits) = name.strip_prefix('S') else { return false };
        if digits.len() < 3 || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
        let Ok(i) = digits.parse::<u64>() else { return false };
        if format!("S{i:03}") != name || i >= n_shards as u64 {
            return false;
        }
        let f = lean.join("KLawC").join("Shards").join(format!("{name}.lean"));
        if !fs::metadata(&f).map(|md| md.is_file() && md.len() > 0).unwrap_or(false) {
            return false;
        }
        shard_names.push(name.to_string());
    }
    shard_names.sort();
    shard_names.dedup();
    if shard_names.len() as i64 != n_shards {
        return false;
    }
    // Shards/*.lean 디렉터리에도 낡은 샤드 파일이 남아 있으면 안 된다. 생산자는
    // 확정 시 낡은 샤드를 지우므로, import 집합과 파일 개수가 어긋나면 절단·잔재다 (#856).
    let sdir = lean.join("KLawC").join("Shards");
    let mut n_shard_files = 0i64;
    match fs::read_dir(&sdir) {
        Ok(rd) => {
            for ent in rd {
                let Ok(ent) = ent else { return false };
                let p = ent.path();
                // 디렉터리처럼 정규 파일이 아닌 *.lean 항목은 샤드 파일이 아니므로 세지
                // 않는다. 세면 생산자가 지울 수 없는 항목 때문에 준비 검사가 영원히
                // 실패해 매 실행 재빌드한다 (#856).
                if p.extension().and_then(|e| e.to_str()) == Some("lean")
                    && fs::metadata(&p).map(|md| md.is_file()).unwrap_or(false)
                {
                    n_shard_files += 1;
                }
            }
        }
        Err(x) if x.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return false,
    }
    if n_shard_files != n_shards {
        return false;
    }
    // 샤드 본체가 import 하는 KLawC.Checks.* 모듈이 Checks/*.lean 디렉터리와 같은 집합인지
    // 확인한다. 개수만 대조하면 낡은 파일 하나와 누락 하나가 상쇄돼 통과한다 (#856).
    let mut check_imps: Vec<String> = Vec::new();
    for name in &shard_names {
        let Ok(stext) = fs::read_to_string(lean.join("KLawC").join("Shards").join(format!("{name}.lean"))) else {
            return false;
        };
        for m in stext.lines().filter_map(|l| l.strip_prefix("import ").map(str::trim)) {
            if let Some(cname) = m.strip_prefix("KLawC.Checks.") {
                if cname.is_empty() || cname.contains('.') || cname.contains('/') || cname.contains('\\') {
                    return false;
                }
                check_imps.push(cname.to_string());
            }
        }
    }
    check_imps.sort();
    check_imps.dedup();
    if check_imps.len() as i64 != checks_mods {
        return false;
    }
    for c in &check_imps {
        let p = lean.join("KLawC").join("Checks").join(format!("{c}.lean"));
        if !fs::metadata(&p).map(|md| md.is_file() && md.len() > 0).unwrap_or(false) {
            return false;
        }
    }
    true
}

fn outputs_ready(out: &Path, no_sem: bool, no_lean: bool, has_trty: bool) -> bool {
    let Some(sum) = parse_valid_summary_json(&out.join("summary.json")) else {
        return false;
    };
    let laws = sum.get("laws").and_then(Value::as_i64).unwrap_or(0);
    let ctx_laws = sum.get("context_laws").and_then(Value::as_i64).unwrap_or(0);
    let non_ctx_laws = laws.saturating_sub(ctx_laws);

    let Some(faults_n) = jsonl_object_count(&out.join("faults.jsonl")) else {
        return false;
    };
    if let Some(fm) = sum.get("faults") {
        let Some(exp_faults) = (match fm {
            Value::Object(m) => m.values().try_fold(0i64, |acc, v| {
                let c = v.as_i64().filter(|&n| n >= 0)?;
                acc.checked_add(c)
            }),
            Value::Number(n) => n.as_i64().filter(|&c| c >= 0),
            _ => None,
        }) else {
            return false;
        };
        if faults_n as i64 != exp_faults {
            return false;
        }
    }

    let mut expiry_n = 0usize;
    for f in [
        "brackets.jsonl",
        "equiv.jsonl",
        "caps.jsonl",
        "surcharges.jsonl",
        "amend_impact.jsonl",
        "quorum.jsonl",
        "deleg.jsonl",
        "mirrors.jsonl",
        "limitation.jsonl",
        "hours.jsonl",
        "expiry.jsonl",
    ] {
        let Some(cnt) = jsonl_object_count(&out.join(f)) else {
            return false;
        };
        if f == "expiry.jsonl" {
            expiry_n = cnt;
        }
    }
    if let Some(exp_obj) = sum.get("expiry").and_then(Value::as_object) {
        let Some(targets) = exp_obj.get("targets").and_then(Value::as_i64).filter(|&n| n >= 0) else {
            return false;
        };
        if exp_obj.get("unmarked").is_some_and(|v| v.as_i64().is_none_or(|n| n < 0)) {
            return false;
        }
        let mut skipped_sum = 0i64;
        if let Some(sk) = exp_obj.get("skipped") {
            let Some(sm) = sk.as_object() else {
                return false;
            };
            for v in sm.values() {
                let Some(c) = v.as_i64().filter(|&n| n >= 0) else {
                    return false;
                };
                skipped_sum = match skipped_sum.checked_add(c) {
                    Some(v) => v,
                    None => return false,
                };
            }
        }
        let Some(exp_expiry) = targets.checked_add(skipped_sum) else {
            return false;
        };
        if expiry_n as i64 != exp_expiry {
            return false;
        }
    }

    if has_trty {
        let Some(tc_n) = jsonl_object_count(&out.join("treaty_cites.jsonl")) else {
            return false;
        };
        if let Some(cites) = sum.get("treaties").and_then(|t| t.get("cites")).and_then(Value::as_i64) {
            if cites < 0 || tc_n as i64 != cites {
                return false;
            }
        }
    }
    if !no_sem {
        let Some(cov) = parse_valid_coverage_json(&out.join("coverage.json")) else {
            return false;
        };
        let Some(conflicts_n) = jsonl_object_count(&out.join("conflicts.jsonl")) else { return false };
        let Some(resolved_n) = jsonl_object_count(&out.join("resolved.jsonl")) else { return false };
        let Some(abstained_n) = jsonl_object_count(&out.join("abstained.jsonl")) else { return false };
        let Some(qconf_n) = jsonl_object_count(&out.join("quantity_conflicts.jsonl")) else { return false };
        let Some(dconf_n) = jsonl_object_count(&out.join("definition_conflicts.jsonl")) else { return false };
        let Some(typing_n) = jsonl_object_count(&out.join("typing.jsonl")) else { return false };
        let Some(fines_n) = jsonl_object_count(&out.join("fines.jsonl")) else { return false };
        let Some(farkas_n) = jsonl_object_count(&out.join("farkas_conflicts.jsonl")) else { return false };
        let Some(cgroups_n) = jsonl_object_count(&out.join("conflict_groups.jsonl")) else { return false };
        let Some(pen_n) = jsonl_object_count(&out.join("penalty_targets.jsonl")) else { return false };

        // 기록 건수 칸은 모두 필수이고 0 이상의 정수여야 한다 (#856). 없거나 문자열이면
        // 줄 수와 무관하게 통과하던 경로를 막는다.
        let req = |k: &str| -> Option<i64> { cov_nonneg(&cov, k) };
        let Some(exp_typ) = req("typing_candidates") else { return false };
        let Some(exp_qc) = req("quantity_conflicts") else { return false };
        let Some(exp_dc) = req("definition_conflicts") else { return false };
        let Some(exp_fk) = req("farkas_conflicts") else { return false };
        let Some(exp_cg) = req("conflict_groups") else { return false };
        let Some(exp_res) = req("resolved") else { return false };
        let Some(exp_ab) = req("abstained") else { return false };
        let Some(exp_fines) = req("fines") else { return false };
        let Some(exp_fines_over) = req("fines_over") else { return false };
        let Some(exp_pen_rows) = req("penalty_targets_rows") else { return false };
        if req("capped_pairs").is_none() {
            return false;
        }
        if typing_n as i64 != exp_typ
            || qconf_n as i64 != exp_qc
            || dconf_n as i64 != exp_dc
            || farkas_n as i64 != exp_fk
            || cgroups_n as i64 != exp_cg
            || resolved_n as i64 != exp_res
            || abstained_n as i64 != exp_ab
            || fines_n as i64 != exp_fines
            || pen_n as i64 != exp_pen_rows
            || exp_fines_over > exp_fines
        {
            return false;
        }
        // conflicts 지도는 필수이고, 합·그룹 수와 대조해 부분 절단을 거부한다 (#826, #856).
        let Some(cm) = cov.get("conflicts").and_then(Value::as_object) else { return false };
        let mut csum = 0i64;
        for v in cm.values() {
            let Some(c) = v.as_i64().filter(|&n| n >= 0) else {
                return false;
            };
            csum = match csum.checked_add(c) {
                Some(v) => v,
                None => return false,
            };
        }
        if conflicts_n as i64 != csum || (csum > 0 && cgroups_n == 0) || (csum == 0 && cgroups_n > 0) {
            return false;
        }
        // penalty_targets: 0 이상 정수 집계 지도. 벌칙 대상 행이 있으면 비어 있을 수 없다 (#856).
        let Some(pt) = cov.get("penalty_targets").and_then(Value::as_object) else { return false };
        if pt.values().any(|v| v.as_i64().filter(|&n| n >= 0).is_none()) || (exp_pen_rows > 0 && pt.is_empty()) {
            return false;
        }
        // group_size: 표준 십진 버킷 키 → 0 이상 정수 지도. 충돌이 있으면
        // 비어 있거나 전부 0일 수 없고, "02" 같은 비표준 키로 버킷을 가릴 수 없다 (#856).
        let Some(gs) = cov.get("group_size").and_then(Value::as_object) else { return false };
        let mut gs_any_pos = false;
        for (k, v) in gs {
            let Ok(b) = k.parse::<u64>() else { return false };
            if *k != b.to_string() {
                return false;
            }
            let Some(n) = v.as_i64().filter(|&n| n >= 0) else { return false };
            gs_any_pos |= n > 0;
        }
        if csum > 0 && !gs_any_pos {
            return false;
        }
        if !no_lean && !lean_artifacts_ready(out, &cov) {
            return false;
        }
        if non_ctx_laws > 0 {
            let sh = out.join("shards");
            if !out.join("sem").is_dir() || !sh.is_dir() {
                return false;
            }
            // klaw-sem 이 끝까지 성공했을 때만 남기는 완료 표식을 확인한다 (#915).
            // 디렉터리 존재만 보면 중간 종료된 부분 샤드를 완성으로 오인한다.
            let marker_ok = fs::read_to_string(sh.join(".complete"))
                .ok()
                .and_then(|t| serde_json::from_str::<Value>(&t).ok())
                .map(|v| {
                    v.get("laws").and_then(Value::as_i64).is_some_and(|n| n >= 0)
                        && v.get("files").and_then(Value::as_i64).is_some_and(|n| n >= 0)
                })
                .unwrap_or(false);
            if !marker_ok {
                return false;
            }
        }
    }
    if !no_lean {
        let root_lean = out.join("lean").join("KLawC.lean");
        if !fs::metadata(&root_lean).map(|m| m.is_file() && m.len() > 0).unwrap_or(false) {
            return false;
        }
        if non_ctx_laws > 0 && !out.join("lean").join("KLawC").is_dir() {
            return false;
        }
    }
    true
}

/// 직전 빌드의 `build_stages.json` 이 미완료(`completed != true`)이거나 깨져 있으면 true (#865).
/// 파일이 아예 없을 때(NotFound)만 false 로 둔다.
fn is_prev_build_incomplete(out: &Path) -> bool {
    let p = out.join("build_stages.json");
    match fs::read_to_string(&p) {
        Err(x) if x.kind() == std::io::ErrorKind::NotFound => false,
        Err(_) => true,
        Ok(raw) => match serde_json::from_str::<Value>(&raw) {
            Ok(v) => v.get("completed").and_then(Value::as_bool) != Some(true),
            Err(_) => true,
        },
    }
}

/// 산출물을 바꾸기 시작한 뒤 `run_build` 에 들어가기 전에 멈출 때 이전 성공
/// `build_stages.json` 이 그대로 남지 않도록 미완료 상태로 덮어쓴다 (#865, #876).
fn mark_build_stages_failed(out: &Path, stage: &str) {
    if !out.is_dir() {
        return;
    }
    let v = json!({
        "stages": [],
        "stopped_at": Value::Null,
        "completed": false,
        "running": stage,
        "cgroup_limit": kmem::cgroup_limit(),
    });
    if let Err(x) = write_status_atomic(&out.join("build_stages.json"), &indent1(&v)) {
        eprintln!("klaw-build: build_stages.json 실패 상태 기록 실패: {x}");
    }
}

/// 산출물을 덮어쓰기 시작하기 전에 이전 `state.json` 을 지워 반쪽 산출물이 증분 통과로 굳지 않게 한다 (#865).
fn invalidate_state_file(state_p: &Path) -> R<()> {
    match fs::remove_file(state_p) {
        Ok(()) => Ok(()),
        Err(x) if x.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(x) => Err(format!("이전 state.json 제거 실패 ({}): {x}", state_p.display())),
    }
}

/// full 빌드 작업 이름에서 그 단계가 state.json 을 쓰는 출력 폴더를 찾는다 (#865 잔여).
fn sibling_state_dir(out: &Path, task_name: &str) -> Option<PathBuf> {
    if task_name.starts_with("lake_") || task_name.ends_with("_merge") || task_name == "ord_deleg" {
        return None;
    }
    if task_name == "ordin" {
        return Some(out.join("ordin"));
    }
    if let Some((kind, p)) = task_name.rsplit_once("_p") {
        if !kind.is_empty() && p.len() >= 2 && p.bytes().all(|b| b.is_ascii_digit()) {
            return Some(out.join(kind).join(format!("p{p}")));
        }
    }
    Some(out.join(task_name))
}

/// full 빌드 작업 이름에서 그 단계가 영속 캐시에 보존한 state.json 폴더를 찾는다 (#865).
fn sibling_cache_state_dir(cache_dir: &Path, task_name: &str) -> Option<PathBuf> {
    if task_name.starts_with("lake_") || task_name.ends_with("_merge") || task_name == "ord_deleg" {
        return None;
    }
    if task_name == "law" {
        return Some(cache_dir.join("law"));
    }
    if task_name == "ordin" {
        return Some(cache_dir.join("ordin"));
    }
    if let Some((kind, p)) = task_name.rsplit_once("_p") {
        if !kind.is_empty() && p.len() >= 2 && p.bytes().all(|b| b.is_ascii_digit()) {
            let shard = format!("p{p}");
            return if kind == "ordin" {
                Some(cache_dir.join("ordin").join(shard))
            } else {
                Some(cache_dir.join("docs").join(kind).join(shard))
            };
        }
    }
    Some(cache_dir.join("docs").join(task_name))
}

/// full 빌드가 실패하면 성공한 형제 단계의 state.json(출력·영속 캐시 사본 모두)을 지워
/// 부분 산출물이 증분 완료 상태로 굳거나 캐시에서 복원되지 않게 한다 (#865).
fn invalidate_sibling_states(out: &Path, cache_dir: Option<&Path>, steps: &[Value]) -> Vec<String> {
    let mut errs = Vec::new();
    for st in steps {
        if st.get("rc").and_then(Value::as_i64).unwrap_or(1) != 0 {
            continue;
        }
        let Some(name) = st.get("name").and_then(Value::as_str) else { continue };
        let Some(dir) = sibling_state_dir(out, name) else { continue };
        if let Err(x) = invalidate_state_file(&dir.join("state.json")) {
            errs.push(format!("{name}: {x}"));
        }
        if let Some(cd) = cache_dir {
            if let Some(cdir) = sibling_cache_state_dir(cd, name) {
                if let Err(x) = invalidate_state_file(&cdir.join("state.json")) {
                    errs.push(format!("{name}(cache): {x}"));
                }
            }
        }
    }
    errs
}

fn join_parallel_results<A, B>(r1: R<A>, label1: &str, r2: R<B>, label2: &str) -> R<(A, B)> {
    match (r1, r2) {
        (Ok(a), Ok(b)) => Ok((a, b)),
        (Err(e1), Err(e2)) => Err(format!("[{label1}] {e1}; [{label2}] {e2}")),
        (Err(e1), Ok(_)) => Err(e1),
        (Ok(_), Err(e2)) => Err(e2),
    }
}

fn stage_prepare(b: &mut Build) -> R<bool> {
    fs::create_dir_all(&b.out).map_err(e("mkdir out"))?;
    b.outputs_ok = !b.prev_incomplete
        && outputs_ready(&b.out, b.a.no_sem, b.a.no_lean, !b.trty_dirs.is_empty());
    if b.np_layer == Some(false) {
        eprintln!("[주의] 명사구 층 꺼짐: libkiwi 또는 모델 경로가 없습니다 (KLAW_KIWI_LIB, KLAW_KIWI_MODEL). 명사구 층 없이 실행합니다.");
    }
    Ok(false)
}

fn load_prev_state(p: &Path) -> R<PrevState> {
    let f = File::open(p).map_err(e("state.json"))?;
    serde_json::from_reader(BufReader::with_capacity(1 << 20, f)).map_err(e("state.json"))
}

fn stage_fast_unchanged(b: &mut Build) -> R<bool> {
    if !(b.a.incremental && b.state_path().exists() && b.outputs_ok) {
        return Ok(false);
    }
    let r: R<bool> = (|| {
        let prev = load_prev_state(&b.state_path())?;
        let Some(pf) = prev.files_sha256.as_ref().filter(|m| !m.is_empty()) else { return Ok(false) };
        if prev.args_sig.as_ref() != Some(&b.args_sig) {
            return Ok(false);
        }
        let mut hf = b.all_files();
        hf.extend(b.detc_files.iter().cloned());
        hf.extend(b.trty_files.iter().cloned());
        let (cur, n_reused, n_hashed) = hash_files_with_meta_guard(
            &hf,
            pf,
            prev.files_meta.as_ref(),
            b.a.verify_input_sha,
            b.effective_jobs(),
        )?;
        if n_reused > 0 || n_hashed > 0 {
            println!("[incremental] 원문 메타 가드: 재사용 {n_reused}건, 바이트 해싱 {n_hashed}건");
        }
        let same = &cur == pf;
        b.cur_fsha_pre = Some(cur);
        if same && stage_ckpt::verify_fast_unchanged_guard(b) {
            write_bytes(&p(b, "incremental.json"), b"{\"changed\": [], \"dirty\": []}")?;
            println!("[incremental] 바뀐 법령 0, 다시 볼 법령(그것을 인용하는 법령 포함) 0 / {}", prev.sha256.len());
            println!("[incremental] 변경 없음: 이전 결과를 그대로 둔다");
            return Ok(true);
        }
        Ok(false)
    })();
    match r {
        Ok(x) => Ok(x),
        Err(err) => {
            eprintln!("[주의] 증분 state.json/원문 메타 확인 실패로 전체 경로로 전환합니다: {err}");
            b.cur_fsha_pre = None;
            Ok(false)
        }
    }
}

/// 파일 하나의 parse 결과가 놓인 곳
#[derive(Clone)]
enum Got {
    None,
    /// hits/misses 파일 안의 (파일 번호, 자리, 길이). 0 = 캐시(hits), 1 = 새로 읽음(misses)
    Law(u8, u64, usize),
    Err(String),
    NoLaw,
}

struct Spool {
    w: BufWriter<File>,
    pos: u64,
    path: PathBuf,
}

impl Spool {
    fn new(path: PathBuf) -> R<Spool> {
        Ok(Spool { w: BufWriter::with_capacity(1 << 20, File::create(&path).map_err(e("spool"))?), pos: 0, path })
    }
    fn put(&mut self, b: &[u8]) -> R<(u64, usize)> {
        self.w.write_all(b).map_err(e("spool write"))?;
        let at = self.pos;
        self.pos += b.len() as u64;
        Ok((at, b.len()))
    }
}

fn read_at(f: &mut File, at: u64, n: usize) -> R<Vec<u8>> {
    f.seek(SeekFrom::Start(at)).map_err(e("seek"))?;
    let mut v = vec![0u8; n];
    f.read_exact(&mut v).map_err(e("read_at"))?;
    Ok(v)
}

#[derive(serde::Deserialize)]
struct EffClauseMeta {
    #[serde(default)]
    prom: Option<Vec<i64>>,
}

#[derive(serde::Deserialize)]
struct LawDedupMeta {
    #[serde(default)]
    id: Value,
    #[serde(default)]
    doc: Option<String>,
    #[serde(default)]
    org: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    effective: Option<String>,
    #[serde(default)]
    prom_date: Option<String>,
    #[serde(default)]
    eff_clause: Option<EffClauseMeta>,
}

/// 1차 스캔용 경량 메타. 역직렬화 실패를 건너뛰지 않고 오류로 낸다 (#865).
fn parse_law_dedup_meta(bytes: &[u8], file: &str) -> R<LawDedupMeta> {
    serde_json::from_slice::<LawDedupMeta>(bytes)
        .map_err(|e| format!("법령 메타 역직렬화 실패 ({file}): {e}"))
}

/// HashMap 을 키 오름차순으로 꺼낸다. 순회 순서를 파일·오류 출력에 남기지 않기 위한 것이다(#929).
fn drain_sorted<K: Ord, V>(map: &mut HashMap<K, V>) -> Vec<(K, V)> {
    let mut v: Vec<(K, V)> = map.drain().collect();
    v.sort_by(|a, b| a.0.cmp(&b.0));
    v
}

/// 시행 전 조에 `future` 표시를 달고, 요약 합산 대상 수(문맥 법령은 0)를 돌려준다 (#865 #845 7절).
fn count_future_articles(law: &mut Value, date: &str, is_ctx: bool) -> i64 {
    let mut n = 0i64;
    if !date.is_empty() {
        if let Some(arts) = law.get_mut("articles").and_then(|x| x.as_array_mut()) {
            for art in arts.iter_mut() {
                let eff = ascii_digits(art.get("effective").and_then(|x| x.as_str()).unwrap_or(""));
                if eff.len() == 8 && eff.as_str() > date {
                    if let Some(art_obj) = art.as_object_mut() {
                        art_obj.insert("future".into(), Value::Bool(true));
                        n += 1;
                    }
                }
            }
        }
    }
    if is_ctx { 0 } else { n }
}

/// Pack 기록 대기열이 코퍼스 전체 AST 를 메모리에 들고 있지 않도록 건수·바이트 상한을 둔다(#1016 2차).
const PACK_PENDING_MAX_ENTRIES: usize = 2048;
const PACK_PENDING_MAX_BYTES: usize = 64 * 1024 * 1024;

fn flush_pack_pending(
    stores: &[klaw_pack::parse_pack::ParsePackStore],
    pending: &mut Vec<(String, Vec<u8>)>,
    pending_bytes: &mut usize,
    label: &str,
) -> R<()> {
    if pending.is_empty() {
        return Ok(());
    }
    let n = pending.len();
    // BLK-6: Pack 기록 실패를 경고만 남기고 삼키지 않는다. 호출부가 빌드 오류로 올려 재개·재시도를 드러낸다.
    let mut res = Ok(());
    for st in stores {
        if let Err(err) = st.put_batch(pending) {
            res = Err(format!("{label} Pack 배치 기록 실패 ({n}건): {err}"));
            break;
        }
    }
    pending.clear();
    *pending_bytes = 0;
    res
}

fn pack_pending_should_flush(pending: &[(String, Vec<u8>)], pending_bytes: usize) -> bool {
    pending.len() >= PACK_PENDING_MAX_ENTRIES || pending_bytes >= PACK_PENDING_MAX_BYTES
}

/// 상한을 넘긴 뒤가 아니라 넘기기 전에 비운다. raw+ctx 합산 바이트가 상한을
/// 넘지 않게 하고, 단일 항목이 상한보다 크면 대기열에 쌓지 않고 즉시 기록한다.
/// 레코드 상한(원문 256MiB·압축 288MiB) 초과는 캐시 생략이 아니라 명시 오류다:
/// 조용히 버리면 재개 지점이 사라지므로 빌드 실패로 드러낸다.
fn pack_pending_push(
    stores: &[klaw_pack::parse_pack::ParsePackStore],
    pending: &mut Vec<(String, Vec<u8>)>,
    pending_bytes: &mut usize,
    other_pending_bytes: usize,
    label: &str,
    key: String,
    bytes: Vec<u8>,
) -> R<()> {
    if bytes.len() > PACK_PENDING_MAX_BYTES {
        if !stores.is_empty() {
            let single = [(key, bytes)];
            for st in stores {
                st.put_batch(&single)
                    .map_err(|err| format!("{label} Pack 단일 기록 실패: {err}"))?;
            }
        }
        return Ok(());
    }
    if !pending.is_empty()
        && (pending.len() >= PACK_PENDING_MAX_ENTRIES
            || pending_bytes
                .saturating_add(other_pending_bytes)
                .saturating_add(bytes.len())
                > PACK_PENDING_MAX_BYTES)
    {
        flush_pack_pending(stores, pending, pending_bytes, label)?;
    }
    *pending_bytes = pending_bytes.saturating_add(bytes.len());
    pending.push((key, bytes));
    if pack_pending_should_flush(pending, pending_bytes.saturating_add(other_pending_bytes)) {
        flush_pack_pending(stores, pending, pending_bytes, label)?;
    }
    Ok(())
}

/// legacy `.pkl` 문맥 캐시 적중을 ctx_pack 으로 수집했을 때 stdout 에 남길 명시적 이주 마커 (#248 A14).
fn legacy_pkl_migration_marker(migrated: usize) -> Option<String> {
    (migrated > 0).then(|| format!("[1 parse] legacy .pkl → ctx_pack 이주: {migrated}건"))
}

/// 문맥 골격 봉투 검증(#1064 BLK-2, #1101 BLK-2; INV-03/04/05).
/// `klaw-tools::migrate_cache::validate_ctx_skeleton_envelope` 와 1:1 기준이다.
/// - law 가 JSON 객체이고
/// - `sha256` 문자열이 키(정규화 64자리 소문자 sha256)와 정확히 같고
/// - `context` 표지가 정확히 `true` 이며
/// - `doc` 이 없거나 `null` 이거나 빈 문자열이어야 한다(`--doc` 부속 문서 혼입 차단).
fn ctx_skeleton_envelope_valid(sha: &str, val: &Value) -> bool {
    let Some(obj) = val.as_object() else { return false };
    match obj.get("sha256") {
        Some(Value::String(s)) if s == sha => {}
        _ => return false,
    }
    if !matches!(obj.get("context"), Some(Value::Bool(true))) {
        return false;
    }
    match obj.get("doc") {
        None | Some(Value::Null) => true,
        Some(Value::String(s)) => s.is_empty(),
        _ => false,
    }
}

/// ctx_pack 엔트리가 조회 경로와 같은 기준(페이로드 무결성 + sha256/context/doc 표지)으로
/// 실제 적중 가능한지 확인한다(#1054 cue NB). 무결하지만 표지가 잘못된 엔트리는 조회에서
/// 미스로 떨어지므로, 자가치유 판정도 같은 기준으로 봐야 보충이 건너뛰어지지 않는다(INV-07).
fn ctx_pack_entry_valid(store: &klaw_pack::parse_pack::ParsePackStore, sha: &str) -> bool {
    let Some(bytes) = store.get(sha) else { return false };
    let Ok(val) = serde_json::from_slice::<Value>(&bytes) else { return false };
    ctx_skeleton_envelope_valid(sha, &val)
}

/// Pack 히트 경로의 엔트리 봉투 검증(#1104; INV-03/04/05).
/// - 문맥(ctx) 엔트리는 `ctx_skeleton_envelope_valid` 와 같은 엄격 기준(`sha256 == key`,
///   `context` 가 JSON `true`, `doc` 은 없음/`null`/`""`)을 쓴다.
/// - 비문맥(raw) 엔트리는 JSON 객체이며 `sha256` 문자열이 키와 같고, `context` 는 없음/`null`/`false`,
///   `doc` 은 없음/`null`(요청 doc 이 빈 경우) 또는 요청 doc 과 같은 문자열이어야 한다.
fn pack_entry_envelope_valid(sha: &str, val: &Value, is_ctx: bool, expected_doc: &str) -> bool {
    if is_ctx {
        return expected_doc.is_empty() && ctx_skeleton_envelope_valid(sha, val);
    }
    let Some(obj) = val.as_object() else { return false };
    match obj.get("sha256") {
        Some(Value::String(s)) if s == sha => {}
        _ => return false,
    }
    match obj.get("context") {
        None | Some(Value::Null) | Some(Value::Bool(false)) => {}
        _ => return false,
    }
    match obj.get("doc") {
        None | Some(Value::Null) => expected_doc.is_empty(),
        Some(Value::String(s)) => s == expected_doc,
        _ => false,
    }
}

fn stage_parse(b: &mut Build) -> R<bool> {
    let all_files = b.all_files();
    let tmp = b.tmp()?;
    let raw_len = b.files.len();
    let pc_path = match &b.a.parse_cache {
        Some(x) => PathBuf::from(x),
        None => p(b, "_parse_cache.pkl"),
    };
    if !b.a.parse_cache_readonly {
        if let Some(dir) = pc_path.parent() {
            if !dir.as_os_str().is_empty() {
                fs::create_dir_all(dir).map_err(e("parse cache dir"))?;
            }
        }
    }
    let pc_s = pc_path.to_string_lossy().into_owned();
    // .pkl 은 문맥 골격 전용 캐시다. raw 버전으로 검증하면 skeleton()/
    // context_view() 변경으로 parse_ctx_ver 만 갱신됐을 때 구 골격이
    // 히트하고 pkl_migrated_ctx 로 새 ctx Pack 까지 오염된다 (#1053).
    // 버전 불일치 시 stream_entries 가 항목을 하나도 넘기지 않으므로
    // 재사용·이주 모두 fail-closed 로 막힌다.
    let ver = pkl_ctx_ver(&py_str(b.env.pv("parse_ctx_ver")));
    let new_pc = unique_tmp_path(Path::new(&pc_s)).to_string_lossy().into_owned();
    // 이전 실행이 강제 종료되며 남긴 같은 캐시의 `.tmp` 잔재를 먼저 치우고,
    // 이번 실행의 임시 파일은 어느 오류 경로로 빠져나가도 지워지게 가드한다 (#917).
    let mut new_pc_guard = if b.a.parse_cache_readonly {
        None
    } else {
        cleanup_stale_unique_tmp_files(Path::new(&pc_s));
        Some(TempFileGuard::new(PathBuf::from(&new_pc)))
    };
    let mut got: Vec<Got> = vec![Got::None; all_files.len()];
    let mut dirty = false;
    let mut pending: HashMap<String, PV> = HashMap::new();
    let mut written_shas: HashSet<String> = HashSet::new();
    let mut n_hit = 0usize;
    let mut used_fshas: HashSet<String> = HashSet::new();
    let mut pkl_migrated_ctx: Vec<(String, Vec<u8>)> = Vec::new();
    let mut pkl_migrated_shas: HashSet<String> = HashSet::new();
    let mut hits = Spool::new(tmp.join("hits.jsonl"))?;

    // 1. 이전 캐시를 한 항목씩 읽어, 지금 파일과 해시가 같은 것만 꺼낸다
    let dbg = env_flag("KLAW_BUILD_DEBUG", false);
    let mut writer = if b.a.parse_cache_readonly {
        None
    } else {
        Some(klaw_pack::pickle::Writer::create(&new_pc, &ver).map_err(e("parse cache"))?)
    };
    if b.a.parse_cache_readonly {
        // 읽기 전용 모드 (#545): 쉼표(,)로 구분된 복수 캐시 파일을 순서대로 조회한다.
        // 문맥 요청(i >= raw_len)만 골격을 재사용하므로 주 입력(i < raw_len)은 사전 SHA256 을 생략하고,
        // --files-sha 가 부분 매칭이면 누락된 문맥 파일만 sha256_many 로 보충 계산한다.
        let ro_pcs: Vec<(String, _)> = pc_s
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .filter_map(|p_item| {
                if !Path::new(p_item).exists() {
                    return None;
                }
                match klaw_pack::pickle::scan(p_item) {
                    Ok(r) => Some((p_item.to_string(), r)),
                    Err(x) => {
                        if dbg {
                            eprintln!("[debug] parse cache scan ({p_item}): {x}");
                        }
                        None
                    }
                }
            })
            .collect();
        let ctx_files = &all_files[raw_len..];
        if !ro_pcs.is_empty() && !ctx_files.is_empty() {
            if b.cur_fsha_pre.is_none() {
                if let Some(fp) = &b.a.files_sha {
                    if let Some(m) = load_files_sha(fp, ctx_files) {
                        println!("[1 parse] 원문 해시 재사용 {}/{} (--files-sha)", m.len(), ctx_files.len());
                        b.cur_fsha_pre = Some(m);
                    }
                }
            }
            let missing_ctx: Vec<String> = match b.cur_fsha_pre.as_ref() {
                Some(m) => ctx_files.iter().filter(|f| !m.contains_key(*f)).cloned().collect(),
                None => ctx_files.to_vec(),
            };
            if !missing_ctx.is_empty() {
                if let Ok(extra) = sha256_many(&missing_ctx, b.effective_jobs()) {
                    b.cur_fsha_pre.get_or_insert_with(HashMap::new).extend(extra);
                }
            }
            if let Some(fsha) = b.cur_fsha_pre.as_ref() {
                let mut by_sha: HashMap<&str, Vec<usize>> = HashMap::new();
                for (offset, f) in ctx_files.iter().enumerate() {
                    if let Some(h) = fsha.get(f) {
                        by_sha.entry(h.as_str()).or_default().push(raw_len + offset);
                    }
                }
                for (ro_pc, ro_refs) in &ro_pcs {
                    if n_hit >= ctx_files.len() {
                        break;
                    }
                    let mut ro_applied: Vec<usize> = Vec::new();
                    let mut ro_shas: Vec<String> = Vec::new();
                    let r = klaw_pack::pickle::stream_entries(ro_pc, ro_refs, &|v| v == ver, &mut |k, v| {
                        let PV::Str(sha) = &k else { return Err(std::io::Error::other("key")) };
                        let PV::Tuple(t) = &v else { return Err(std::io::Error::other("entry")) };
                        if t.len() != 3 {
                            return Err(std::io::Error::other("entry len"));
                        }
                        if t[2] == PV::None {
                            return Ok(());
                        }
                        if let Some(ids) = by_sha.get(sha.as_str()) {
                            if !ids.iter().any(|&i| matches!(got[i], Got::None)) {
                                return Ok(());
                            }
                            let law = pv_to_json(&t[2])?;
                            if !ctx_skeleton_envelope_valid(sha, &law) {
                                eprintln!(
                                    "[주의] legacy .pkl 문맥 골격 봉투 불일치로 미스 처리합니다 ({ro_pc}, key={sha})"
                                );
                                return Ok(());
                            }
                            for &i in ids {
                                if !matches!(got[i], Got::None) {
                                    continue;
                                }
                                let (patched, _) = klaw_pack::parse_pack::inject_file_and_future_flags(
                                    law.clone(),
                                    &basename(&all_files[i]),
                                    "",
                                    true,
                                );
                                let (at, n) = hits.put(&std_line(&patched)).map_err(std::io::Error::other)?;
                                got[i] = Got::Law(0, at, n);
                                n_hit += 1;
                                ro_applied.push(i);
                                ro_shas.push(sha.clone());
                            }
                        }
                        Ok(())
                    });
                    if dbg {
                        eprintln!("[debug] parse cache stream ({ro_pc}): {:?}", r.as_ref().map(|x| x.is_some()));
                    }
                    match r {
                        Ok(Some(_)) => {
                            used_fshas.extend(ro_shas);
                        }
                        _ => {
                            // 손상된 읽기 전용 캐시에서 중간까지 쌓인 부분 적중은 되돌린다 (#768).
                            for i in ro_applied {
                                got[i] = Got::None;
                                n_hit -= 1;
                            }
                        }
                    }
                }
            }
        }
    } else {
        let refs = if pc_path.exists() {
            match klaw_pack::pickle::scan(&pc_s) {
                Ok(r) => Some(r),
                Err(x) => {
                    if dbg {
                        eprintln!("[debug] parse cache scan: {x}");
                    }
                    None
                }
            }
        } else {
            None
        };
        if refs.is_some() {
            if b.cur_fsha_pre.is_none() {
                // 앞 조각이 계산해 둔 원문 해시를 그대로 쓴다 (#328): 다시 재지 않아도 캐시 열쇠를 맞출 수 있다
                if let Some(fp) = &b.a.files_sha {
                    if let Some(m) = load_files_sha(fp, &all_files) {
                        println!("[1 parse] 원문 해시 재사용 {}/{} (--files-sha)", m.len(), all_files.len());
                        b.cur_fsha_pre = Some(m);
                    }
                }
            }
            // 부분 대조표일 때 빠진 파일이 캐시 미스·퇴거·중복 키 기록으로 이어지지 않도록 보충 계산한다 (#768).
            let missing_all: Vec<String> = match b.cur_fsha_pre.as_ref() {
                Some(m) => all_files.iter().filter(|f| !m.contains_key(*f)).cloned().collect(),
                None => all_files.clone(),
            };
            if !missing_all.is_empty() {
                if let Ok(extra) = sha256_many(&missing_all, b.effective_jobs()) {
                    b.cur_fsha_pre.get_or_insert_with(HashMap::new).extend(extra);
                }
            }
        }
        if let (Some(refs), Some(fsha)) = (refs.as_ref(), b.cur_fsha_pre.as_ref()) {
            let mut pkl_migrated_bytes: usize = 0;
            let mut by_sha: HashMap<&str, Vec<usize>> = HashMap::new();
            for (i, f) in all_files.iter().enumerate() {
                if let Some(h) = fsha.get(f) {
                    by_sha.entry(h.as_str()).or_default().push(i);
                }
            }
            let r = klaw_pack::pickle::stream_entries(&pc_s, refs, &|v| v == ver, &mut |k, mut v| {
                let PV::Str(sha) = &k else { return Err(std::io::Error::other("key")) };
                let PV::Tuple(t) = &mut v else { return Err(std::io::Error::other("entry")) };
                let t = std::mem::take(t);
                if t.len() != 3 {
                    return Err(std::io::Error::other("entry len"));
                }
                let mut any_miss = false;
                let mut invalid_entry = false;
                if let Some(ids) = by_sha.get(sha.as_str()) {
                    let mut cached_law: Option<Value> = None;
                    for &i in ids {
                        let f = &all_files[i];
                        // 골격 전용 캐시 (#328): 문맥 요청만 골격을 재사용하고, 전체 요청은 항상 새로 읽는다.
                        if i < raw_len || t[2] == PV::None {
                            any_miss = true;
                            continue;
                        }
                        if invalid_entry {
                            continue;
                        }
                        let law = match &cached_law {
                            Some(v) => v.clone(),
                            None => {
                                let v = pv_to_json(&t[2])?;
                                if !ctx_skeleton_envelope_valid(sha, &v) {
                                    eprintln!(
                                        "[주의] legacy .pkl 문맥 골격 봉투 불일치로 미스 처리합니다 ({pc_s}, key={sha})"
                                    );
                                    invalid_entry = true;
                                    continue;
                                }
                                cached_law = Some(v.clone());
                                v
                            }
                        };
                        if !b.a.parse_cache_readonly && !pkl_migrated_shas.contains(sha) {
                            let stripped_skel = klaw_pack::parse_pack::strip_dynamic_fields(&law);
                            let bytes = std_line(&stripped_skel);
                            // 이주 수집도 대기열 상한을 지킨다. 넘친 건은 조립 단계
                            // pack_pending_push 가 상한 안에서 다시 수집한다.
                            if pkl_migrated_bytes.saturating_add(bytes.len()) <= PACK_PENDING_MAX_BYTES {
                                pkl_migrated_bytes += bytes.len();
                                pkl_migrated_ctx.push((sha.clone(), bytes));
                                pkl_migrated_shas.insert(sha.clone());
                            }
                        }
                        let (patched, _) = klaw_pack::parse_pack::inject_file_and_future_flags(
                            law,
                            &basename(f),
                            "",
                            true,
                        );
                        let (at, n) = hits.put(&std_line(&patched)).map_err(std::io::Error::other)?;
                        got[i] = Got::Law(0, at, n);
                        n_hit += 1;
                        used_fshas.insert(sha.clone());
                    }
                    if invalid_entry {
                        // 오염 엔트리는 산출·pkl 재기록·ctx_pack 이주 어디에도 남기지 않는다.
                        dirty = true;
                    } else {
                        let ent = PV::Tuple(t);
                        if any_miss {
                            pending.insert(sha.clone(), ent);
                        } else if let Some(w) = writer.as_mut() {
                            if written_shas.insert(sha.clone()) {
                                w.entry(&k, &ent)?;
                            }
                        }
                    }
                } else {
                    // 이번 빌드에 쓰이지 않는 옛 캐시 항목 제거 (#300 stale 정리와 동치)
                    dirty = true;
                }
                Ok(())
            });
            if dbg {
                eprintln!("[debug] parse cache stream: {:?}", r.as_ref().map(|x| x.is_some()));
            }
            if !matches!(r, Ok(Some(_))) {
                // 파이썬이 캐시를 읽지 못한 경우와 같게 빈 캐시로
                got = vec![Got::None; all_files.len()];
                pending.clear();
                written_shas.clear();
                dirty = false;
                n_hit = 0;
                used_fshas.clear();
                pkl_migrated_ctx.clear();
                pkl_migrated_shas.clear();
                hits = Spool::new(tmp.join("hits.jsonl"))?;
                let _ = fs::remove_file(&new_pc);
                writer = Some(klaw_pack::pickle::Writer::create(&new_pc, &ver).map_err(e("parse cache"))?);
            }
        }
    }

    // 1.5. 256-버킷 2계층(parse_raw_v2 / parse_ctx_v2) AST Pack 캐시 조회 (#1016 PR-1, #1054).
    // - `--part` 조각 필터 모드는 전체 원문 AST 캐시(`raw_pack`)에서 격리한다.
    // - `--doc <kind>` 비법령 모드는 `raw_pack_dir_and_gc_prefix` 로 문서군별 전용 디렉터리에
    //   격리 저장·조회하며, `ctx_pack` 에는 전체 법령/자치법규(`full_law_raw`) 또는 `--ctx` 만 넣는다(INV-04/INV-05).
    // - `--parse-cache a.pkl,b.pkl --parse-cache-readonly` 다중 경로는 각 부모 디렉터리의 `ctx_pack` 을
    //   순서대로 읽기 전용 조회하고, 별도 샤드 전용 `--cache-dir` 이 함께 주어진 경우(`ordin_p01..`, `kdocs`)
    //   샤드 자신의 `--cache-dir` 에는 `raw_pack`/`ctx_pack` 을 정상 기록·재사용한다(#1054).
    let raw_pack_allowed = b.part.is_none();
    let full_law_raw = b.a.doc.is_empty() && b.part.is_none();
    let sweep_pack_stale_tmps = |dir: &Path| {
        let rd = match fs::read_dir(dir) {
            Ok(rd) => rd,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
            Err(e) => {
                eprintln!("[주의] parse Pack 임시 파일 청소용 디렉터리 읽기 실패 ({}): {e}", dir.display());
                return;
            }
        };
        for ent_res in rd {
            let ent = match ent_res {
                Ok(ent) => ent,
                Err(e) => {
                    eprintln!("[주의] parse Pack 디렉터리 항목 읽기 실패 ({}): {e}", dir.display());
                    continue;
                }
            };
            let p = ent.path();
            let Some(name) = p.file_name().and_then(|x| x.to_str()) else { continue };
            if name.ends_with(".pack") || name.ends_with(".idx") {
                cleanup_stale_unique_tmp_files(&p);
            }
        }
    };
    let pver_pack = {
        let v = py_str(b.env.pv("parse_cache_ver"));
        if v.is_empty() { PARSE_CACHE_VER_BASE.to_string() } else { v }
    };
    let cver_pack = {
        let v = py_str(b.env.pv("parse_ctx_ver"));
        if v.is_empty() { PARSE_CTX_VER_BASE.to_string() } else { v }
    };
    let (raw_pack_subdir, _) = raw_pack_dir_and_gc_prefix(&pver_pack, &b.a.doc);
    let ctx_pack_subdir = format!("parse_ctx_v_{cver_pack}");
    let explicit_pc_dirs: Vec<PathBuf> = b
        .a
        .parse_cache
        .as_deref()
        .map(parse_cache_parent_dirs)
        .unwrap_or_default();

    let mut raw_pack_read_stores: Vec<klaw_pack::parse_pack::ParsePackStore> = Vec::new();
    let mut raw_pack_write_store: Option<klaw_pack::parse_pack::ParsePackStore> = None;
    let mut ctx_pack_read_stores: Vec<klaw_pack::parse_pack::ParsePackStore> = Vec::new();
    let mut ctx_pack_write_stores: Vec<klaw_pack::parse_pack::ParsePackStore> = Vec::new();

    if b.a.parse_cache_readonly {
        let ro_existing_dirs: Vec<PathBuf> = explicit_pc_dirs
            .iter()
            .filter(|d| d.is_dir())
            .cloned()
            .collect();
        let own_write_dir: Option<PathBuf> = b
            .cache_dir
            .as_ref()
            .filter(|cd| !explicit_pc_dirs.iter().any(|d| same_resolved_dir(cd, d)))
            .cloned();

        for d in &ro_existing_dirs {
            ctx_pack_read_stores.push(klaw_pack::parse_pack::ParsePackStore::new_with_mode(
                d.join(&ctx_pack_subdir),
                true,
            ));
        }
        if let Some(ref cd) = own_write_dir {
            if raw_pack_allowed {
                let rdir = cd.join(&raw_pack_subdir);
                sweep_pack_stale_tmps(&rdir);
                raw_pack_read_stores.push(klaw_pack::parse_pack::ParsePackStore::new_with_mode(rdir.clone(), false));
                raw_pack_write_store = Some(klaw_pack::parse_pack::ParsePackStore::new_with_mode(rdir, false));
            }
            let cdir = cd.join(&ctx_pack_subdir);
            sweep_pack_stale_tmps(&cdir);
            ctx_pack_read_stores.push(klaw_pack::parse_pack::ParsePackStore::new_with_mode(cdir.clone(), false));
            ctx_pack_write_stores.push(klaw_pack::parse_pack::ParsePackStore::new_with_mode(cdir, false));
        } else if raw_pack_allowed {
            for d in &ro_existing_dirs {
                raw_pack_read_stores.push(klaw_pack::parse_pack::ParsePackStore::new_with_mode(
                    d.join(&raw_pack_subdir),
                    true,
                ));
            }
        }
    } else {
        let primary_dir: Option<PathBuf> = b.cache_dir.clone().or_else(|| {
            pc_path.parent().map(|p| {
                if p.as_os_str().is_empty() {
                    PathBuf::from(".")
                } else {
                    p.to_path_buf()
                }
            })
        });
        if let Some(ref d) = primary_dir {
            if raw_pack_allowed {
                let rdir = d.join(&raw_pack_subdir);
                sweep_pack_stale_tmps(&rdir);
                raw_pack_read_stores.push(klaw_pack::parse_pack::ParsePackStore::new_with_mode(rdir.clone(), false));
                raw_pack_write_store = Some(klaw_pack::parse_pack::ParsePackStore::new_with_mode(rdir, false));
            }
            let cdir = d.join(&ctx_pack_subdir);
            sweep_pack_stale_tmps(&cdir);
            ctx_pack_read_stores.push(klaw_pack::parse_pack::ParsePackStore::new_with_mode(cdir.clone(), false));
            ctx_pack_write_stores.push(klaw_pack::parse_pack::ParsePackStore::new_with_mode(cdir, false));
            for pc_dir in &explicit_pc_dirs {
                if !same_resolved_dir(pc_dir, d) {
                    let shared_cdir = pc_dir.join(&ctx_pack_subdir);
                    sweep_pack_stale_tmps(&shared_cdir);
                    ctx_pack_read_stores.push(klaw_pack::parse_pack::ParsePackStore::new_with_mode(
                        shared_cdir.clone(),
                        false,
                    ));
                    ctx_pack_write_stores.push(klaw_pack::parse_pack::ParsePackStore::new_with_mode(
                        shared_cdir,
                        false,
                    ));
                }
            }
        }
    }

    let mut raw_pack_hit_shas: Vec<Option<String>> = vec![None; raw_len];
    let mut raw_hit_remain: HashMap<String, usize> = HashMap::new();
    let has_raw_read = !raw_pack_read_stores.is_empty();
    let has_ctx_read = !ctx_pack_read_stores.is_empty();
    if has_raw_read || has_ctx_read {
        if b.cur_fsha_pre.is_none() {
            if let Some(fp) = &b.a.files_sha {
                let target_slice: &[String] = if has_raw_read {
                    &all_files
                } else {
                    &all_files[raw_len..]
                };
                if !target_slice.is_empty() {
                    if let Some(m) = load_files_sha(fp, target_slice) {
                        println!(
                            "[1 parse] 원문 해시 재사용 {}/{} (--files-sha)",
                            m.len(),
                            target_slice.len()
                        );
                        b.cur_fsha_pre = Some(m);
                    }
                }
            }
        }
        let need_sha: Vec<String> = all_files
            .iter()
            .enumerate()
            .filter(|(i, f)| {
                let is_ctx = *i >= raw_len;
                let has_store = if is_ctx { has_ctx_read } else { has_raw_read };
                has_store
                    && matches!(got[*i], Got::None)
                    && !b.cur_fsha_pre.as_ref().is_some_and(|m| m.contains_key(*f))
            })
            .map(|(_, f)| f.clone())
            .collect();
        if !need_sha.is_empty() {
            let extra = sha256_many(&need_sha, b.effective_jobs())?;
            b.cur_fsha_pre.get_or_insert_with(HashMap::new).extend(extra);
        }
        if let Some(fsha) = b.cur_fsha_pre.as_ref() {
            let mut n_pack_raw = 0usize;
            let mut n_pack_ctx = 0usize;
            for (i, f) in all_files.iter().enumerate() {
                if !matches!(got[i], Got::None) {
                    continue;
                }
                let Some(sha) = fsha.get(f) else { continue };
                let is_ctx = i >= raw_len;
                let stores = if is_ctx {
                    &ctx_pack_read_stores
                } else {
                    &raw_pack_read_stores
                };
                for store in stores {
                    let Some(raw_bytes) = store.get(sha) else { continue };
                    match serde_json::from_slice::<Value>(&raw_bytes) {
                        Ok(val) => {
                            let expected_doc = if is_ctx { "" } else { b.a.doc.as_str() };
                            // 페이로드의 sha256·context·doc 봉투가 조회 요청과 엄격히 일치할 때만 히트로 인정한다(INV-04/05, #1104).
                            if !pack_entry_envelope_valid(sha, &val, is_ctx, expected_doc) {
                                eprintln!(
                                    "[주의] parse Pack 엔트리 메타·봉투 불일치로 미스 처리합니다 ({f}, key={sha}, is_ctx={is_ctx})"
                                );
                                continue;
                            }
                            let (patched, _) = klaw_pack::parse_pack::inject_file_and_future_flags(
                                val,
                                &basename(f),
                                "",
                                is_ctx,
                            );
                            let (at, n) = hits.put(&std_line(&patched))?;
                            got[i] = Got::Law(0, at, n);
                            n_hit += 1;
                            used_fshas.insert(sha.clone());
                            if is_ctx {
                                n_pack_ctx += 1;
                            } else {
                                n_pack_raw += 1;
                                if truthy(patched.get("id")) {
                                    *raw_hit_remain.entry(sha.clone()).or_default() += 1;
                                    raw_pack_hit_shas[i] = Some(sha.clone());
                                }
                            }
                            break;
                        }
                        Err(err) => {
                            eprintln!(
                                "[주의] parse Pack JSON 역직렬화 실패로 미스 처리합니다 ({f}, key={sha}): {err}"
                            );
                        }
                    }
                }
            }
            if n_pack_raw > 0 || n_pack_ctx > 0 {
                println!("[1 parse] 256-버킷 Pack 적중 raw={n_pack_raw}, ctx={n_pack_ctx}");
            }
        }
    }
    hits.w.flush().map_err(e("hits"))?;

    // 2. 캐시에 없는 파일: klaw-xml
    let mut groups: IndexMap<bool, Vec<usize>> = IndexMap::new();
    for (i, _f) in all_files.iter().enumerate() {
        if matches!(got[i], Got::None) {
            groups.entry(i >= raw_len).or_default().push(i);
        }
    }
    let n_miss: usize = groups.values().map(|v| v.len()).sum();
    let mut misses = Spool::new(tmp.join("misses.jsonl"))?;
    for (is_ctx, idx) in &groups {
        let lst = tmp.join("parse.lst");
        let body: String = idx.iter().map(|&i| format!("{}\n", all_files[i])).collect();
        write_bytes(&lst, body.as_bytes())?;
        let mut cmd = Command::new(b.env.bin("klaw-xml"));
        // klaw-xml 은 한 건이라도 읽지 못하면 0 이 아닌 코드로 끝난다(#763). 이 단계는 레코드마다 `err` 를
        // 직접 읽어 Got::Err 로 넘기고 개수도 대조하므로, 오류 줄 때문에 빌드를 멈추지 않도록 --allow-errors 를 준다.
        cmd.args(["parse", "--jobs", &b.jobs_s(), "--allow-errors", "--list"]).arg(&lst);
        if *is_ctx {
            cmd.arg("--ctx");
        } else {
            if !b.a.doc.is_empty() {
                cmd.args(["--doc", &b.a.doc]);
            }
            if let Some((p_k, p_n)) = b.part {
                cmd.args(["--part", &format!("{p_k}/{p_n}")]);
            }
        }
        let mut child = cmd.stdout(Stdio::piped()).spawn().map_err(e("klaw-xml"))?;
        let mut n = 0;
        // 출력 줄 처리 중 오류로 빠져나갈 때 자식을 kill/wait 하지 않으면 klaw-xml 이 살아 남는다 (#917).
        let read_res: R<()> = (|| {
            let mut rd = BufReader::with_capacity(1 << 20, child.stdout.take().unwrap());
            while let Some(ln) = read_capped_line(&mut rd, 1 << 20).map_err(e("klaw-xml out"))? {
                let ln = ln;
                let mut row: Value = serde_json::from_str(&ln).map_err(e("klaw-xml json"))?;
                let i = *idx.get(n).ok_or("klaw-xml 출력이 입력보다 많습니다")?;
                if row["file"].as_str() != Some(all_files[i].as_str()) {
                    return Err(format!("klaw-xml 출력 순서가 입력과 다릅니다: {} != {}", row["file"], all_files[i]));
                }
                n += 1;
                if let Some(er) = row["err"].as_str() {
                    got[i] = Got::Err(er.to_string());
                    continue;
                }
                if row["law"].is_null() {
                    got[i] = Got::NoLaw;
                    continue;
                }
                let law = row["law"].take();
                let (at, l) = misses.put(&std_line(&law))?;
                got[i] = Got::Law(1, at, l);
            }
            Ok(())
        })();
        if let Err(msg) = read_res {
            let _ = child.kill();
            let _ = child.wait();
            return Err(msg);
        }
        let st = child.wait().map_err(e("klaw-xml wait"))?;
        if !st.success() || n != idx.len() {
            return Err(format!("klaw-xml 이 실패했습니다 ({st}, {n}/{}개)", idx.len()));
        }
    }
    misses.w.flush().map_err(e("misses"))?;
    if n_miss > 0 {
        println!("[1 parse] Rust 파서(klaw-xml)로 {n_miss}개 읽음");
    }

    // 3. 파일 차례로 법령을 모은다(중복 ID 는 먼저 읽은 것). 새로 읽은 것은 캐시에 넣는다(파이썬 두 번째 고리와 같은 차례)
    let mut fh = [File::open(&hits.path).map_err(e("hits"))?, File::open(&misses.path).map_err(e("misses"))?];
    // 같은 sha 를 여러 파일이 새로 읽었으면 마지막 것까지 캐시 항목을 들고 있는다
    let mut remain: HashMap<String, usize> = HashMap::new();
    // raw/ctx 양쪽에 같은 SHA 가 나올 때 기록 여부가 순회 순서에 달리지 않도록 종류별로 따로 센다.
    let mut remain_pack_raw: HashMap<String, usize> = HashMap::new();
    let mut remain_pack_ctx: HashMap<String, usize> = HashMap::new();
    let mut miss_laws: Vec<Option<(String, bool)>> = vec![None; all_files.len()];
    for (i, g) in got.iter().enumerate() {
        if let Got::Law(1, at, n) = g {
            let law: Value = serde_json::from_slice(&read_at(&mut fh[1], *at, *n)?).map_err(e("law"))?;
            if truthy(law.get("id")) {
                let sha = id_str(&law["sha256"]);
                *remain.entry(sha.clone()).or_default() += 1;
                let is_ctx = truthy(law.get("context"));
                if is_ctx {
                    *remain_pack_ctx.entry(sha.clone()).or_default() += 1;
                } else {
                    *remain_pack_raw.entry(sha.clone()).or_default() += 1;
                }
                miss_laws[i] = Some((sha, is_ctx));
            }
        }
    }
    let laws_path = tmp.join("laws.jsonl");
    let mut lw = Spool::new(laws_path.clone())?;
    let mut seen: HashMap<String, String> = HashMap::new();
    let date = b.a.date.clone();
    // 1차 스캔 (#386, #410, #411): 경량 메타 구조체로 역직렬화해
    // (1) 동일 raw_id 에서 2종 이상 kind 가 충돌하는 경우를 파악하고,
    // (2) --latest-mst 모드에서는 동일 kind:id 중 raw 우선, 기준일 이하 시행 판본 우선,
    //     최신 판본(effective DESC, prom DESC, mst DESC)을 결정적으로 선택한다.
    let mut best_by_key: HashMap<String, (usize, EditionRank)> = HashMap::new();
    let mut surviving_kinds: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    {
        for (i, f) in all_files.iter().enumerate() {
            let Got::Law(k, at, n) = &got[i] else { continue };
            let bytes = read_at(&mut fh[*k as usize], *at, *n)?;
            let meta = parse_law_dedup_meta(&bytes, f)?;
            if !truthy(Some(&meta.id)) {
                continue;
            }
            let raw_id = id_str(&meta.id);
            let kind = meta.kind.as_deref().unwrap_or("").trim().to_string();
            let doc_k = meta.doc.as_deref().filter(|s| !s.is_empty()).unwrap_or(&b.a.doc);
            let ekey = edition_dedup_key_parts(
                &raw_id,
                &kind,
                doc_k,
                meta.org.as_deref().unwrap_or(""),
                meta.name.as_deref().unwrap_or(""),
                i < raw_len,
            );
            surviving_kinds.entry(raw_id).or_default().insert(kind);
            if b.a.latest_mst {
                let prom = prom8_from_parts(
                    meta.prom_date.as_deref(),
                    meta.eff_clause.as_ref().and_then(|ec| ec.prom.as_deref()),
                );
                let rank = edition_rank_parts_prom(
                    i < raw_len,
                    meta.effective.as_deref().unwrap_or(""),
                    &prom,
                    f,
                    &date,
                );
                match best_by_key.get(&ekey) {
                    Some((_, prev_rank)) if prev_rank >= &rank => {}
                    _ => {
                        best_by_key.insert(ekey, (i, rank));
                    }
                }
            }
        }
    }
    let id_remap = canonical_id_map(&surviving_kinds);
    let mut raw_pack_pending: Vec<(String, Vec<u8>)> = Vec::new();
    let mut raw_pack_pending_bytes: usize = 0;
    let mut ctx_pack_pending: Vec<(String, Vec<u8>)> = pkl_migrated_ctx;
    let mut ctx_pack_pending_bytes: usize = ctx_pack_pending.iter().map(|(_, v)| v.len()).sum();
    if !ctx_pack_write_stores.is_empty()
        && pack_pending_should_flush(&ctx_pack_pending, ctx_pack_pending_bytes)
    {
        flush_pack_pending(
            &ctx_pack_write_stores,
            &mut ctx_pack_pending,
            &mut ctx_pack_pending_bytes,
            "parse_ctx",
        )?;
    }
    let mut n_disambiguated: usize = 0;
    for (i, f) in all_files.iter().enumerate() {
        let (mut law, from_miss) = match &got[i] {
            Got::Law(k, at, n) => (serde_json::from_slice::<Value>(&read_at(&mut fh[*k as usize], *at, *n)?).map_err(e("law"))?, *k == 1),
            Got::Err(er) => {
                b.bad.push(er.clone());
                continue;
            }
            Got::NoLaw => {
                if b.a.doc.is_empty() {
                    b.bad.push(f.clone());
                }
                continue;
            }
            Got::None => return Err(format!("parse 결과 없음: {f}")),
        };
        if from_miss {
            if let Some((sha, is_ctx)) = &miss_laws[i] {
                let r = remain.get_mut(sha).unwrap();
                *r -= 1;
                let r_pack_zero = {
                    let map = if *is_ctx { &mut remain_pack_ctx } else { &mut remain_pack_raw };
                    match map.get_mut(sha) {
                        Some(c) => {
                            *c -= 1;
                            *c == 0
                        }
                        None => false,
                    }
                };
                // 256-버킷 Pack 배치 수집 (#1016 PR-1, #1054): 건별 디스크 재작성 대신 루프 중 상한 단위로 기록한다.
                if r_pack_zero {
                    if !*is_ctx && raw_pack_allowed && raw_pack_write_store.is_some() {
                        let stripped = klaw_pack::parse_pack::strip_dynamic_fields(&law);
                        let bytes = std_line(&stripped);
                        pack_pending_push(
                            raw_pack_write_store.as_slice(),
                            &mut raw_pack_pending,
                            &mut raw_pack_pending_bytes,
                            ctx_pack_pending_bytes,
                            "parse_raw",
                            sha.clone(),
                            bytes,
                        )?;
                    }
                    if (*is_ctx || full_law_raw)
                        && !ctx_pack_write_stores.is_empty()
                        && !pkl_migrated_shas.contains(sha)
                    {
                        let skel = if *is_ctx { law.clone() } else { context_view(law.clone()) };
                        let stripped_skel = klaw_pack::parse_pack::strip_dynamic_fields(&skel);
                        let bytes = std_line(&stripped_skel);
                        pack_pending_push(
                            &ctx_pack_write_stores,
                            &mut ctx_pack_pending,
                            &mut ctx_pack_pending_bytes,
                            raw_pack_pending_bytes,
                            "parse_ctx",
                            sha.clone(),
                            bytes,
                        )?;
                    }
                }
                // 골격 전용 저장 (#328): 문맥 파싱은 이미 골격이고, 전체 파싱은 context_view 로 골격을
                // 만들어 낸다. 전체 AST 는 저장하지 않는다. 앞 조각이 같은 원문의 골격을 이미 넣었으면
                // 값이 같으니 옛 항목을 그대로 둔다 (파이썬: sha_l not in pcache).
                if *r == 0 && !pending.contains_key(sha) && (*is_ctx || b.a.doc.is_empty()) {
                    if let Some(w) = writer.as_mut() {
                        if written_shas.insert(sha.clone()) {
                            let skel = if *is_ctx { law.clone() } else { context_view(law.clone()) };
                            let lp = law_to_pv(&skel).map_err(e("pv"))?;
                            let idv = json_to_pv_s(&law["id"])?;
                            let nmv = json_to_pv_s(&law["name"])?;
                            dirty = true;
                            w.entry(&PV::Str(sha.clone()), &PV::Tuple(vec![idv, nmv, lp])).map_err(e("parse cache"))?;
                        }
                    }
                }
            }
        } else if let Some(Some(sha)) = raw_pack_hit_shas.get(i) {
            // `skeleton()`/`context_view()` 변경 등으로 `parse_ctx_ver` 만 바뀌거나(#1053),
            // `parse_ctx_v_<cver>` 디렉터리가 부분 기록 상태이거나, readonly 샤드가 자신의
            // 별도 `--cache-dir` `ctx_pack` 을 채워야 할 때(#1054 A-NB1/B-NB2), 주 입력(`raw_pack`)
            // 적중(`from_miss == false`)분에서 항목 단위로 페이로드·표지까지 검증하는 `ctx_pack_entry_valid` 를 확인해
            // 누락 엔트리를 `context_view` 로 즉시 자가치유한다.
            if let Some(r) = raw_hit_remain.get_mut(sha) {
                *r -= 1;
                if *r == 0 && !remain.contains_key(sha) {
                    let need_pkl =
                        !b.a.parse_cache_readonly && b.a.doc.is_empty() && !pending.contains_key(sha);
                    let need_ctx = full_law_raw
                        && !pkl_migrated_shas.contains(sha)
                        && ctx_pack_write_stores
                            .iter()
                            .any(|cp| !ctx_pack_entry_valid(cp, sha));
                    if need_pkl || need_ctx {
                        let skel = context_view(law.clone());
                        if need_ctx {
                            let stripped_skel = klaw_pack::parse_pack::strip_dynamic_fields(&skel);
                            pack_pending_push(
                                &ctx_pack_write_stores,
                                &mut ctx_pack_pending,
                                &mut ctx_pack_pending_bytes,
                                raw_pack_pending_bytes,
                                "parse_ctx",
                                sha.clone(),
                                std_line(&stripped_skel),
                            )?;
                        }
                        if need_pkl {
                            if let Some(w) = writer.as_mut() {
                                if written_shas.insert(sha.clone()) {
                                    let lp = law_to_pv(&skel).map_err(e("pv"))?;
                                    let idv = json_to_pv_s(&law["id"])?;
                                    let nmv = json_to_pv_s(&law["name"])?;
                                    dirty = true;
                                    w.entry(&PV::Str(sha.clone()), &PV::Tuple(vec![idv, nmv, lp]))
                                        .map_err(e("parse cache"))?;
                                }
                            }
                        }
                    }
                }
            }
        }
        b.files_sha256.insert(f.clone(), id_str(&law["sha256"]));
        let idv = law.get("id").cloned().unwrap_or(Value::Null);
        if truthy(Some(&idv)) {
            let raw_id = id_str(&idv);
            let dkey = dedup_key(&law);
            let ekey = edition_dedup_key(&law, &b.a.doc, i < raw_len);
            if let Some((best_i, best_rank)) = best_by_key.get(&ekey) {
                if *best_i != i {
                    let chosen = &all_files[*best_i];
                    let my_rank = edition_rank(&law, f, i < raw_len, &date);
                    if b.a.latest_mst && (&my_rank.2, &my_rank.3, my_rank.4) != (&best_rank.2, &best_rank.3, best_rank.4) {
                        b.superseded.push(format!("{f}: {ekey} 구판 제외 (최신 판본 {chosen} 채택)"));
                        if b.a.store.is_some() {
                            if let Some(mr) = slice::manifest_row_from_law(&law, f, b.a.ordin_shard.as_deref(), true) {
                                b.manifest_rows.push(mr);
                            }
                        }
                    } else {
                        b.dup.push(format!("{f}: 법령ID {ekey} 중복 ({chosen} 를 쓴다)"));
                    }
                    continue;
                }
            }
            if let Some(first) = seen.get(&dkey) {
                b.dup.push(format!("{f}: 법령ID {dkey} 중복 (먼저 읽은 {first} 를 쓴다)"));
                continue;
            }
            seen.insert(dkey.clone(), f.clone());
            let id = id_remap.get(&dkey).cloned().unwrap_or_else(|| raw_id.clone());
            if id != raw_id {
                if let Some(obj) = law.as_object_mut() {
                    obj.insert("id".into(), Value::String(id.clone()));
                    obj.insert("raw_id".into(), Value::String(raw_id));
                }
                n_disambiguated += 1;
            }
            let ctx = truthy(law.get("context"));
            // 문맥 법령은 샤드마다 반복 전달되므로 future_articles_skipped 를 비문맥 법령만 세어
            // 병합 합산이 샤드 수만큼 부풀지 않게 한다 (#865 #845 7절).
            b.nfuture += count_future_articles(&mut law, &date, ctx);
            // mark_expired(#214): 부칙이 정한 효력 기한이 기준일 전에 지난 조항 표시.
            // 모양이 어긋난 expiry 는 기준일 유무와 관계없이 조용히 건너뛰지 않고 명시 오류로 드러낸다 (#843).
            mark_expired(&mut law, &date).map_err(e("expiry"))?;
            if !ctx {
                if let Some(ds) = law.get("doc_stats").and_then(|v| v.as_object()) {
                    for (k, v) in ds {
                        if let Some(n) = v.as_i64() {
                            *b.doc_stats.entry(k.clone()).or_insert(0) += n;
                        }
                    }
                }
                if let Some(exp) = law.get("expiry") {
                    let lname = law.get("name").cloned().unwrap_or(json!(""));
                    if let Some(targets) = exp.get("targets").and_then(|x| x.as_array()) {
                        b.expiry_targets += targets.len() as i64;
                        for t in targets {
                            if t.get("mark").is_none_or(|v| v.is_null()) {
                                b.expiry_unmarked += 1;
                            }
                            let mut row = Map::new();
                            row.insert("law".into(), Value::String(id.clone()));
                            row.insert("law_name".into(), lname.clone());
                            row.insert("linked".into(), Value::Bool(true));
                            if let Some(to) = t.as_object() {
                                for (k, v) in to {
                                    row.insert(k.clone(), v.clone());
                                }
                            }
                            b.expiry_rows.push(Value::Object(row));
                        }
                    }
                    if let Some(skipped) = exp.get("skipped").and_then(|x| x.as_array()) {
                        for sk in skipped {
                            if let Some(why) = sk.get("why").and_then(|v| v.as_str()) {
                                *b.expiry_skipped.entry(why.to_string()).or_insert(0) += 1;
                            }
                            let mut row = Map::new();
                            row.insert("law".into(), Value::String(id.clone()));
                            row.insert("law_name".into(), lname.clone());
                            row.insert("linked".into(), Value::Bool(false));
                            if let Some(so) = sk.as_object() {
                                for (k, v) in so {
                                    row.insert(k.clone(), v.clone());
                                }
                            }
                            b.expiry_rows.push(Value::Object(row));
                        }
                    }
                }
                b.roundtrip_checked += i64_of(law.get("roundtrip_checked"));
                b.roundtrip_ok += i64_of(law.get("roundtrip_ok"));
            }
            let n_articles = law.get("articles").and_then(|x| x.as_array()).map_or(0, |x| x.len());
            if b.a.store.is_some() && !ctx {
                if let Some(mr) = slice::manifest_row_from_law(&law, f, b.a.ordin_shard.as_deref(), false) {
                    b.manifest_rows.push(mr);
                }
            }
            lw.put(&std_line(&law))?;
            b.laws.push(LawMeta { id, sha: id_str(&law["sha256"]), ctx, n_articles });
        } else {
            b.bad.push(f.clone());
        }
    }
    lw.w.flush().map_err(e("laws.jsonl"))?;
    if raw_pack_write_store.is_some() {
        flush_pack_pending(
            raw_pack_write_store.as_slice(),
            &mut raw_pack_pending,
            &mut raw_pack_pending_bytes,
            "parse_raw",
        )?;
    }
    if !ctx_pack_write_stores.is_empty() {
        flush_pack_pending(
            &ctx_pack_write_stores,
            &mut ctx_pack_pending,
            &mut ctx_pack_pending_bytes,
            "parse_ctx",
        )?;
        // 이주 마커는 ctx_pack flush 성공 뒤에만 찍는다(실패 시 마커만 남지 않게).
        if !b.a.parse_cache_readonly {
            if let Some(msg) = legacy_pkl_migration_marker(pkl_migrated_shas.len()) {
                println!("{msg}");
            }
        }
    }
    if n_disambiguated > 0 {
        println!("[1 parse] kind 충돌로 ID 분리 {n_disambiguated}건");
    }
    // 새로 읽다가 실패한 파일의 이전 항목은 그대로 남기되, 이번 원문에 없는 판은 지운다 (#328,#300 stale 정리)
    let live: HashSet<&str> = b.files_sha256.values().map(|x| x.as_str())
        .chain(used_fshas.iter().map(|x| x.as_str())).collect();
    // HashMap 순회 순서를 캐시 파일 순서에 쓰면 실행마다 캐시 바이트가 달라진다(#929).
    for (sha, ent) in drain_sorted(&mut pending) {
        if live.contains(sha.as_str()) {
            if let Some(w) = writer.as_mut() {
                if written_shas.insert(sha.clone()) {
                    w.entry(&PV::Str(sha), &ent).map_err(e("parse cache"))?;
                }
            }
        } else if !b.a.parse_cache_readonly {
            dirty = true;
        }
    }
    drop(fh);
    let _ = fs::remove_file(&hits.path);
    let _ = fs::remove_file(&misses.path);
    b.laws_path = Some(laws_path);
    if dirty && !b.a.parse_cache_readonly {
        if let Some(w) = writer {
            w.finish().map_err(e("parse cache"))?;
            fs::rename(&new_pc, &pc_path).map_err(e("parse cache rename"))?;
            if let Some(g) = new_pc_guard.as_mut() {
                g.disarm();
            }
        }
    } else {
        drop(writer);
        if !b.a.parse_cache_readonly {
            let _ = fs::remove_file(&new_pc);
            if let Some(g) = new_pc_guard.as_mut() {
                g.disarm();
            }
        }
    }
    if b.a.parse_cache.is_some() {
        println!("[1 parse] 파싱 캐시 적중 {n_hit}/{} (새로 파싱 {n_miss})", all_files.len());
    }
    let extra_hash_files: Vec<String> = b.detc_files.iter().chain(b.trty_files.iter()).cloned().collect();
    for df in extra_hash_files {
        if let Some(h) = b.cur_fsha_pre.as_ref().and_then(|m| m.get(&df)) {
            b.files_sha256.insert(df.clone(), h.clone());
        } else if Path::new(&df).exists() {
            b.files_sha256.insert(df.clone(), sha256_file(&df).map_err(e("sha"))?);
        }
    }
    let nctx = b.laws.iter().filter(|l| l.ctx).count();
    if let Some(sd) = &b.a.store {
        slice::write_laws_manifest(Path::new(sd), b.manifest_rows.clone())?;
    }
    println!("[1 parse] {}개 법령 + 문맥 전용 {nctx}개, 해석 실패 {}, 법령ID 중복으로 건너뜀 {}", b.laws.len() - nctx, b.bad.len(), b.dup.len());
    Ok(false)
}

fn json_to_pv_s(v: &Value) -> R<PV> {
    klaw_pack::conv::json_to_pv(v).map_err(e("pv"))
}

#[derive(Deserialize)]
struct RefSD {
    src: Value,
    dst: Value,
}

fn stage_resolve(b: &mut Build) -> R<bool> {
    let d = b.tmp()?.join("resolve");
    let ds = d.to_string_lossy().into_owned();
    let jobs_s = b.jobs_s();
    let laws_s = b.laws_p();
    let res_cache = sub_cache_dir(b.a.cache_dir.as_deref(), "resolve");
    let mut rcmd: Vec<&str> = vec![b.env.bin("klaw-resolve"), "--jobs", &jobs_s, "--annex", "--out", &ds];
    if let Some(rc) = res_cache.as_deref() {
        rcmd.extend(["--cache-dir", rc]);
    }
    rcmd.push(&laws_s);
    run(&rcmd)?;
    let jlines: Vec<String> = lines(&d.join("junyong.jsonl"))?.lines().collect::<Result<_, _>>().map_err(e("junyong"))?;
    let want: HashSet<&str> = jlines.iter().map(|s| s.as_str()).collect();
    let mut by_line: HashMap<String, usize> = HashMap::new();
    let mut nrefs = 0;
    let mut n_out = 0;
    let mut edges: BTreeSet<(String, String)> = BTreeSet::new();
    for (i, ln) in lines(&d.join("refs.jsonl"))?.lines().enumerate() {
        let ln = ln.map_err(e("refs"))?;
        let r: RefSD = serde_json::from_str(&ln).map_err(e("refs json"))?;
        nrefs += 1;
        if r.dst.is_null() {
            n_out += 1;
        }
        if want.contains(ln.as_str()) && !by_line.contains_key(&ln) {
            by_line.insert(ln.clone(), i);
        }
        if truthy(Some(&r.dst)) && r.src != r.dst {
            edges.insert((id_str(&r.src), id_str(&r.dst)));
        }
    }
    let mut jidx = Vec::with_capacity(jlines.len());
    for ln in &jlines {
        match by_line.get(ln) {
            Some(&i) => jidx.push(i),
            None => {
                let head: String = ln.chars().take(200).collect();
                return Err(format!("klaw-resolve: refs 에 없는 준용: {head}"));
            }
        }
    }
    let ndeleg = count_lines(&d.join("deleg.jsonl"))?;
    println!("[2 resolve] Rust 링커(klaw-resolve)로 법령 {}개 풀음", b.laws.len());
    println!("[2 resolve] 인용 {nrefs}개 (코퍼스 밖 {n_out}), 위임 문구 {ndeleg}, 준용 {}", jidx.len());
    b.junyong_idx = jidx;
    b.nrefs = nrefs;
    b.edges = edges.into_iter().collect();
    b.resolve_dir = Some(d);
    Ok(false)
}

fn cur_sha_map(b: &Build) -> IndexMap<String, String> {
    let mut m = IndexMap::new();
    for l in &b.laws {
        m.insert(l.id.clone(), l.sha.clone());
    }
    m
}

fn files_sha_opt(b: &Build) -> Option<&IndexMap<String, String>> {
    if b.bad.is_empty() && b.dup.is_empty() { Some(&b.files_sha256) } else { None }
}

fn stage_incremental(b: &mut Build) -> R<bool> {
    if !(b.a.incremental && b.state_path().exists()) {
        return Ok(false);
    }
    let prev = match load_prev_state(&b.state_path()) {
        Ok(p) => p,
        Err(e) => {
            println!("[incremental] state.json 을 읽지 못해 전체를 다시 본다: {e}");
            return Ok(false);
        }
    };
    let cur = cur_sha_map(b);
    let mut changed: BTreeSet<String> = cur.iter().filter(|(k, h)| prev.sha256.get(*k) != Some(*h)).map(|(k, _)| k.clone()).collect();
    for k in prev.sha256.keys() {
        if !cur.contains_key(k) {
            changed.insert(k.clone());
        }
    }
    let mut rev: HashMap<&str, Vec<&str>> = HashMap::new();
    for (a, c) in prev.edges.iter().chain(b.edges.iter()) {
        rev.entry(c.as_str()).or_default().push(a.as_str());
    }
    let mut seen: BTreeSet<String> = changed.clone();
    let mut todo: Vec<String> = changed.iter().cloned().collect();
    while let Some(x) = todo.pop() {
        if let Some(ys) = rev.get(x.as_str()) {
            for y in ys {
                if !seen.contains(*y) {
                    seen.insert(y.to_string());
                    todo.push(y.to_string());
                }
            }
        }
    }
    let v = json!({"changed": changed.iter().collect::<Vec<_>>(), "dirty": seen.iter().collect::<Vec<_>>()});
    write_bytes(&p(b, "incremental.json"), std_string(&v).as_bytes())?;
    println!("[incremental] 바뀐 법령 {}, 다시 볼 법령(그것을 인용하는 법령 포함) {} / {}", changed.len(), seen.len(), cur.len());
    let cur_f = files_sha_opt(b);
    let prev_f = prev.files_sha256.as_ref();
    let same_f = match (prev_f, cur_f) {
        (Some(p_), Some(c)) => p_.len() == c.len() && c.iter().all(|(k, v)| p_.get(k) == Some(v)),
        _ => false,
    };
    if changed.is_empty() && prev.args_sig.as_ref() == Some(&b.args_sig) && b.outputs_ok && cur_f.is_some() && same_f {
        println!("[incremental] 변경 없음: 이전 결과를 그대로 둔다");
        return Ok(true);
    }
    Ok(false)
}

#[derive(Deserialize)]
struct FaultGK {
    grade: Value,
    kind: Value,
}

fn stage_check(b: &mut Build) -> R<bool> {
    invalidate_state_file(&b.state_path())?;
    let d = b.tmp()?;
    let rd = b.resolve_dir.clone().unwrap();
    let jidx_p = d.join("junyong_idx.txt");
    let body: String = b.junyong_idx.iter().map(|i| format!("{i}\n")).collect();
    write_bytes(&jidx_p, body.as_bytes())?;
    let refs2 = d.join("refs.checked.jsonl");
    let stats_p = d.join("check_stats.json");
    let faults_p = p(b, "faults.jsonl");
    let ps = |x: &Path| x.to_string_lossy().into_owned();
    let mut cmd: Vec<String> = vec![b.env.bin("klaw-check").into(), "check".into(), "--laws".into(), b.laws_p(), "--laws-plain".into(),
        "--refs".into(), ps(&rd.join("refs.jsonl")), "--deleg".into(), ps(&rd.join("deleg.jsonl")), "--junyong-idx".into(), ps(&jidx_p),
        "--annex".into(), ps(&rd.join("annex.jsonl")), "--faults-out".into(), ps(&faults_p), "--refs-out".into(), ps(&refs2),
        "--stats-out".into(), ps(&stats_p), "--jobs".into(), b.jobs_s()];
    if !b.a.date.is_empty() {
        cmd.extend(["--date".into(), b.a.date.clone()]);
    }
    if !b.detc_dirs.is_empty() {
        cmd.extend(["--detc".into(), b.detc_dirs.join(","), "--snapshot".into(), b.eff_date.clone()]);
    }
    if let Some(cc) = sub_cache_dir(b.a.cache_dir.as_deref(), "check") {
        cmd.extend(["--cache-dir".into(), cc]);
    }
    run(&cmd.iter().map(|s| s.as_str()).collect::<Vec<_>>())?;
    let st = read_json(&stats_p)?;
    b.nrefs = count_lines(&refs2)?;
    b.refs_checked = Some(refs2);
    println!("[3 check] Rust(klaw-check)로 인용 {}개 검사", s(&st, "refs"));
    if !b.detc_dirs.is_empty() {
        println!("[3b detc] 헌재결정례 {}건 대조, 위헌·불합치 조문 현존 신호 {}", s(&st, "detc_seen"), s(&st, "detc_faults"));
    }
    let mut trty_stats: Option<Value> = None;
    let mut trty_faults = 0usize;
    if !b.trty_dirs.is_empty() {
        let trty_joined = b.trty_dirs.join(",");
        let laws_s = b.laws_p();
        let refs_s = ps(&rd.join("refs.jsonl"));
        let out_s = ps(&b.out);
        let tables_cache = sub_cache_dir(b.a.cache_dir.as_deref(), "tables");
        let mut tcmd: Vec<&str> = vec![b.env.bin("klaw-tables"), "trty", "--trty", &trty_joined, "--laws", &laws_s, "--refs", &refs_s, "--out", &out_s];
        if let Some(tc) = tables_cache.as_deref() {
            tcmd.extend(["--cache-dir", tc]);
        }
        let xraw = run(&tcmd)?;
        let xout: Value = serde_json::from_str(&xraw).map_err(e("klaw-tables trty json"))?;
        if let Some(logs) = xout.get("logs").and_then(|x| x.as_array()) {
            for ln in logs {
                if let Some(s) = ln.as_str() {
                    println!("{s}");
                }
            }
        }
        if let Some(efs) = xout.get("faults").and_then(|x| x.as_array()) {
            trty_faults = efs.len();
            if !efs.is_empty() {
                let mut fh = fs::OpenOptions::new().create(true).append(true).open(&faults_p).map_err(e("append faults"))?;
                for ef in efs {
                    fh.write_all(&std_line(ef)).map_err(e("append faults"))?;
                }
            }
        }
        if let Some(v) = xout.get("treaties") {
            if !v.is_null() {
                trty_stats = Some(v.clone());
            }
        }
    } else {
        // 조약 입력이 빠진 빌드: 이전 빌드의 조약 인용 산출물이 새 summary 와 함께 남지 않게 지운다 (#915).
        let tc = p(b, "treaty_cites.jsonl");
        match fs::remove_file(&tc) {
            Ok(()) => println!("[3 check] 조약 입력 없음: 이전 treaty_cites.jsonl 제거"),
            Err(x) if x.kind() == std::io::ErrorKind::NotFound => {}
            Err(x) => eprintln!("[주의] 이전 treaty_cites.jsonl 을 지우지 못함 ({}): {x}", tc.display()),
        }
    }
    let mut cnt: IndexMap<(String, String), i64> = IndexMap::new();
    let mut nf = 0;
    for ln in lines(&faults_p)?.lines() {
        let ln = ln.map_err(e("faults"))?;
        let f: FaultGK = serde_json::from_str(&ln).map_err(e("faults json"))?;
        *cnt.entry((py_str(&f.grade), py_str(&f.kind))).or_default() += 1;
        nf += 1;
    }
    b.faults_n = nf;
    let mut sorted: Vec<_> = cnt.iter().collect();
    sorted.sort();
    println!("[3 check] 유효 인용 {}, 진단 {nf}: {}", s(&st, "refs_ok"),
             sorted.iter().map(|((g, k), n)| format!("{g}/{k} {n}")).collect::<Vec<_>>().join(", "));
    let mut la = Map::new();
    for l in &b.laws {
        if !l.ctx {
            la.insert(l.id.clone(), json!(l.n_articles));
        }
    }
    let mut fm = Map::new();
    for ((g, k), n) in &cnt {
        fm.insert(format!("{g}/{k}"), json!(n));
    }
    let mut exp_buf = Vec::new();
    for row in &b.expiry_rows {
        exp_buf.extend_from_slice(&std_line(row));
    }
    write_bytes(&p(b, "expiry.jsonl"), &exp_buf)?;
    let ctx_laws = b.laws.iter().filter(|l| l.ctx).count();
    let mut summary = Map::new();
    summary.insert("laws".into(), json!(b.laws.len()));
    summary.insert("context_laws".into(), json!(ctx_laws));
    summary.insert("parse_failed".into(), json!(b.bad.iter().take(200).collect::<Vec<_>>()));
    summary.insert("parse_failed_count".into(), json!(b.bad.len()));
    summary.insert("duplicate_skipped".into(), json!(b.dup.iter().take(200).collect::<Vec<_>>()));
    summary.insert("duplicate_skipped_count".into(), json!(b.dup.len()));
    if !b.superseded.is_empty() {
        summary.insert("superseded_skipped".into(), json!(b.superseded.iter().take(200).collect::<Vec<_>>()));
        summary.insert("superseded_skipped_count".into(), json!(b.superseded.len()));
    }
    summary.insert("refs".into(), json!(b.nrefs));
    summary.insert("future_articles_skipped".into(), json!(b.nfuture));
    let mut skip_m = Map::new();
    for (k, v) in &b.expiry_skipped {
        skip_m.insert(k.clone(), json!(v));
    }
    summary.insert("expiry".into(), json!({
        "targets": b.expiry_targets,
        "unmarked": b.expiry_unmarked,
        "skipped": skip_m,
    }));
    summary.insert("law_articles".into(), Value::Object(la));
    summary.insert("roundtrip_checked".into(), json!(b.roundtrip_checked));
    summary.insert("roundtrip_ok".into(), json!(b.roundtrip_ok));
    summary.insert("refs_ok".into(), st.get("refs_ok").cloned().unwrap_or(Value::Null));
    summary.insert("faults".into(), Value::Object(fm));
    // 인용 검사 통계와 위임·준용·헌재결정례 건수를 요약만으로도 읽을 수 있게 옮긴다 (#846).
    for k in [
        "refs_external",
        "refs_fault",
        "refs_unverifiable",
        "refs_ambig",
        "junyong",
        "check_faults",
        "detc_seen",
        "detc_faults",
        "detc_unreadable",
        "detc_skipped",
    ] {
        if let Some(v) = st.get(k) {
            summary.insert(k.into(), v.clone());
        }
    }
    if let Some(d) = st.get("deleg") {
        summary.insert("deleg".into(), d.clone());
    }
    summary.insert("treaty_faults".into(), json!(trty_faults));
    summary.insert("faults_total".into(), json!(nf));
    if let Some(ts) = trty_stats {
        summary.insert("treaties".into(), ts);
    }
    if !b.a.doc.is_empty() {
        summary.insert("doc".into(), Value::String(b.a.doc.clone()));
        let mut dsm = Map::new();
        for (k, v) in &b.doc_stats {
            dsm.insert(k.clone(), json!(v));
        }
        summary.insert("doc_stats".into(), Value::Object(dsm));
    }
    write_bytes(&p(b, "summary.json"), &indent1(&Value::Object(summary)))?;
    Ok(false)
}

fn is_valid_emit_ymd(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() != 8 || !b.iter().all(u8::is_ascii_digit) {
        return false;
    }
    let y: u32 = s[0..4].parse().unwrap_or(0);
    let m: u32 = s[4..6].parse().unwrap_or(0);
    let d: u32 = s[6..8].parse().unwrap_or(0);
    if y == 0 || !(1..=12).contains(&m) || d == 0 {
        return false;
    }
    let max_d = match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if (y % 4 == 0 && y % 100 != 0) || (y % 400 == 0) {
                29
            } else {
                28
            }
        }
        _ => 0,
    };
    d <= max_d
}

fn json_u64(v: Option<&Value>) -> Option<u64> {
    match v? {
        Value::Number(n) => n.as_u64(),
        Value::String(s) => s.trim().parse::<u64>().ok(),
        _ => None,
    }
}

fn prepare_emit_inputs(
    emit_dir: &Path,
    laws_in: &Path,
    refs_in: &Path,
    faults_in: &Path,
) -> R<Option<(PathBuf, PathBuf, PathBuf, usize)>> {
    fs::create_dir_all(emit_dir).map_err(e("mkdir emit_in"))?;
    let laws_out = emit_dir.join("laws.emit.jsonl");
    let refs_out = emit_dir.join("refs.emit.jsonl");
    let faults_out = emit_dir.join("faults.emit.jsonl");

    let mut kept_ids: HashSet<String> = HashSet::new();
    let mut has_non_ctx = false;
    let mut skipped_laws = 0usize;

    {
        let mut w = BufWriter::new(File::create(&laws_out).map_err(e("laws.emit.jsonl"))?);
        for ln in lines(laws_in)?.lines() {
            let ln = ln.map_err(e("laws.jsonl"))?;
            if ln.trim().is_empty() {
                continue;
            }
            let Ok(mut law) = serde_json::from_str::<Value>(&ln) else {
                skipped_laws += 1;
                continue;
            };
            let Some(obj) = law.as_object_mut() else {
                skipped_laws += 1;
                continue;
            };
            let id_s = obj.get("id").map(id_str).unwrap_or_default();
            let name_ok = obj.get("name").and_then(|v| v.as_str()).is_some_and(|s| !s.trim().is_empty());
            let kind_ok = obj.get("kind").and_then(|v| v.as_str()).is_some_and(|s| !s.trim().is_empty());
            let sha_ok = obj.get("sha256").and_then(|v| v.as_str()).is_some_and(|s| !s.trim().is_empty());
            let eff_ok = obj.get("effective").and_then(|v| v.as_str()).is_some_and(|s| is_valid_emit_ymd(s.trim()));
            if id_s.is_empty() || !name_ok || !kind_ok || !sha_ok || !eff_ok {
                skipped_laws += 1;
                continue;
            }
            if let Some(Value::Array(arts)) = obj.get_mut("articles") {
                let mut clean_arts = Vec::with_capacity(arts.len());
                for mut art in arts.drain(..) {
                    if json_u64(art.get("code")).is_none_or(|c| c < 1000) {
                        continue;
                    }
                    if let Some(Value::Array(paras)) = art.get_mut("paras") {
                        let mut seen_live_para: HashSet<u64> = HashSet::new();
                        let mut clean_paras = Vec::with_capacity(paras.len());
                        for mut para in paras.drain(..) {
                            let Some(pno) = json_u64(para.get("no")) else {
                                continue;
                            };
                            let pdel = para.get("deleted").and_then(|v| v.as_bool()).unwrap_or(false);
                            if !pdel && !seen_live_para.insert(pno) {
                                continue;
                            }
                            if let Some(Value::Array(items)) = para.get_mut("items") {
                                let mut seen_live_item: HashSet<u64> = HashSet::new();
                                let mut clean_items = Vec::with_capacity(items.len());
                                for item in items.drain(..) {
                                    let idel = item.get("deleted").and_then(|v| v.as_bool()).unwrap_or(false);
                                    if let Some(ino) = json_u64(item.get("no")) {
                                        if !idel && !seen_live_item.insert(ino) {
                                            continue;
                                        }
                                        clean_items.push(item);
                                    } else if idel {
                                        clean_items.push(item);
                                    }
                                }
                                *items = clean_items;
                            }
                            clean_paras.push(para);
                        }
                        *paras = clean_paras;
                    }
                    clean_arts.push(art);
                }
                *arts = clean_arts;
            }
            if let Some(Value::Array(annexes)) = obj.get_mut("annexes") {
                annexes.retain(|x| {
                    json_u64(x.get("kind")).is_some_and(|k| (1..=2).contains(&k))
                        && json_u64(x.get("code")).is_some_and(|c| c >= 1000)
                });
            }
            let art_n = obj.get("articles").and_then(|v| v.as_array()).map_or(0, |a| a.len());
            if art_n == 0 {
                skipped_laws += 1;
                continue;
            }
            if !truthy(obj.get("context")) {
                has_non_ctx = true;
            }
            kept_ids.insert(id_s);
            w.write_all(&std_line(&law)).map_err(e("write laws.emit"))?;
        }
        w.flush().map_err(e("flush laws.emit"))?;
    }

    if !has_non_ctx {
        return Ok(None);
    }

    {
        let mut w = BufWriter::new(File::create(&refs_out).map_err(e("refs.emit.jsonl"))?);
        for ln in lines(refs_in)?.lines() {
            let ln = ln.map_err(e("refs"))?;
            if ln.trim().is_empty() {
                continue;
            }
            let Ok(r) = serde_json::from_str::<Value>(&ln) else {
                continue;
            };
            if r.get("status").and_then(|v| v.as_str()) != Some("ok") {
                continue;
            }
            let src = r.get("src").map(id_str).unwrap_or_default();
            let dst = r.get("dst").map(id_str).unwrap_or_default();
            if !kept_ids.contains(&src) || !kept_ids.contains(&dst) {
                continue;
            }
            if json_u64(r.get("src_art")).is_none_or(|c| c < 1000)
                || json_u64(r.get("dst_art")).is_none_or(|c| c < 1000)
            {
                continue;
            }
            w.write_all(ln.as_bytes()).map_err(e("write refs.emit"))?;
            w.write_all(b"\n").map_err(e("write refs.emit"))?;
        }
        w.flush().map_err(e("flush refs.emit"))?;
    }

    {
        let mut w = BufWriter::new(File::create(&faults_out).map_err(e("faults.emit.jsonl"))?);
        for ln in lines(faults_in)?.lines() {
            let ln = ln.map_err(e("faults"))?;
            if ln.trim().is_empty() {
                continue;
            }
            let Ok(f) = serde_json::from_str::<Value>(&ln) else {
                continue;
            };
            let kind = f.get("kind").and_then(|v| v.as_str()).unwrap_or("");
            let grade_a = f.get("grade").and_then(|v| v.as_str()) == Some("A");
            let kernel = truthy(f.get("kernel"));
            let generated = grade_a || kernel;
            if generated {
                let law_id = f.get("law").map(id_str).unwrap_or_default();
                if !kept_ids.contains(&law_id) {
                    continue;
                }
                if let Some(d) = f.get("dst") {
                    let ds = id_str(d);
                    if ds.is_empty() || !kept_ids.contains(&ds) {
                        continue;
                    }
                }
                if matches!(
                    kind,
                    "danglingArticle"
                        | "deletedArticle"
                        | "duplicateArticle"
                        | "danglingPara"
                        | "deletedPara"
                        | "danglingItem"
                        | "deletedItem"
                        | "danglingMok"
                        | "deletedMok"
                ) {
                    if json_u64(f.get("dst_art")).is_none_or(|c| c < 1000)
                        || json_u64(f.get("art")).is_none_or(|c| c < 1000)
                    {
                        continue;
                    }
                } else if kind == "addendumDangling" {
                    if json_u64(f.get("dst_art")).is_none_or(|c| c < 1000) {
                        continue;
                    }
                } else if kind == "danglingAnnex" {
                    if json_u64(f.get("annex_kind")).is_none_or(|k| !(1..=2).contains(&k))
                        || json_u64(f.get("annex_code")).is_none_or(|c| c < 1000)
                    {
                        continue;
                    }
                }
            }
            w.write_all(ln.as_bytes()).map_err(e("write faults.emit"))?;
            w.write_all(b"\n").map_err(e("write faults.emit"))?;
        }
        w.flush().map_err(e("flush faults.emit"))?;
    }

    Ok(Some((laws_out, refs_out, faults_out, skipped_laws)))
}

fn stage_emit_inner(b: &Build) -> R<(Vec<Value>, Vec<String>, bool)> {
    if b.a.no_lean {
        return Ok((Vec::new(), Vec::new(), false));
    }
    let refs = b.refs_checked.clone().unwrap();
    let faults = p(b, "faults.jsonl");
    let emit_dir = unique_tmp_path(&b.out.join(".emit_in"));
    let prepared = prepare_emit_inputs(&emit_dir, Path::new(&b.laws_p()), &refs, &faults);
    let Some((laws_e, refs_e, faults_e, skipped)) = (match prepared {
        Ok(v) => v,
        Err(err) => {
            let _ = remove_dir_all_safe(&emit_dir);
            return Err(err);
        }
    }) else {
        let _ = remove_dir_all_safe(&emit_dir);
        return Ok((
            Vec::new(),
            vec!["[4 emit] 구조 Lean 생성 대상 조문 법령 0개 (건너뜀)".to_string()],
            false,
        ));
    };
    let lean_src = py_str(b.env.pv("lean_src"));
    let res = run(&[
        b.env.bin("klaw-emit"),
        "--laws",
        &laws_e.to_string_lossy(),
        "--refs",
        &refs_e.to_string_lossy(),
        "--faults",
        &faults_e.to_string_lossy(),
        "--out",
        &b.a.out,
        "--kernel",
        &lean_src,
        "--jobs",
        &b.jobs_s(),
    ]);
    let _ = remove_dir_all_safe(&emit_dir);
    let out = res?;
    let mods: Vec<Value> = serde_json::from_str(out.trim()).map_err(e("klaw-emit"))?;
    let mut logs = vec!["[4 emit] Rust(klaw-emit)로 구조 Lean 을 씀".to_string()];
    if skipped > 0 {
        logs.push(format!(
            "[4 emit] 무조문 단문·비표준 법령 {skipped}건 제외 후 구조 Lean 모듈 {}개",
            mods.len()
        ));
    } else {
        logs.push(format!("[4 emit] 구조 Lean 모듈 {}개", mods.len()));
    }
    Ok((mods, logs, true))
}

fn stage_emit(b: &mut Build) -> R<bool> {
    let (mods, logs, emit_ran) = stage_emit_inner(b)?;
    b.mods = mods;
    b.emit_ran = emit_ran;
    for ln in logs {
        println!("{ln}");
    }
    Ok(false)
}

/// 오류 메시지에 값을 짧게 요약한다(긴 JSON 원문을 로그에 쏟지 않는다).
fn vdesc(v: &Value) -> String {
    let s = v.to_string();
    if s.chars().count() > 80 {
        format!("{}…", s.chars().take(80).collect::<String>())
    } else {
        s
    }
}

/// 생산자의 `mods` 목록을 읽는다. 배열이 아니거나(키 누락 포함) 원소가 문자열이 아니면
/// 빈 목록으로 접지 않고 오류로 드러낸다 (#856). 모듈 목록이 조용히 비면 파일은 있는데
/// 커널 검사를 받지 않는 샤드가 성공으로 남는다.
fn mods_array(v: &Value, what: &str) -> R<Vec<String>> {
    let a = v
        .as_array()
        .ok_or_else(|| format!("{what}: mods 가 JSON 배열이 아니다 ({})", vdesc(v)))?;
    a.iter()
        .map(|x| {
            x.as_str()
                .map(String::from)
                .ok_or_else(|| format!("{what}: mods 원소가 문자열이 아니다 ({})", vdesc(x)))
        })
        .collect()
}

fn push_mods(dst: &mut Vec<Value>, v: &Value, what: &str) -> R<()> {
    let ms = mods_array(v, what)?;
    dst.extend(ms.into_iter().map(Value::String));
    Ok(())
}

/// `laws.jsonl` 입력 크기와 실시간 가용 메모리(`kmem::available_mem_bytes`)에 따른
/// 서브프로세스 동시 실행 상한 (`1..=max_conc`, #576).
/// `klaw-tables all` 과 `klaw-num` 이 문맥 골격 AST 를 경량화하더라도 수백 MiB ~ 수 GiB 입력에서는
/// 여유 메모리가 빠듯할 때 두 프로세스의 힙 중첩을 막기 위해 순차(`1`)로 감속한다.
fn tables_mem_concurrency_cap(
    laws_bytes: u64,
    avail_mem: Option<u64>,
    max_conc: usize,
) -> usize {
    let mc = max_conc.max(1);
    let Some(avail) = avail_mem else {
        return mc;
    };
    if laws_bytes == 0 {
        return mc;
    }
    const MIN_PROC_MEM: u64 = 256 * (1 << 20);
    // 통합 패스에서도 비문맥 본문·별표·중간 산출물을 감안해 입력 크기의 4배(최소 256 MiB) 여유를 프로세스당 요구한다.
    let est_per_proc = laws_bytes.saturating_mul(4).max(MIN_PROC_MEM);
    ((avail / est_per_proc).min(mc as u64) as usize).max(1)
}

fn stage_tables_inner(b: &Build) -> R<(Vec<Value>, Vec<String>)> {
    if !b.a.no_lean {
        fs::create_dir_all(Path::new(&b.a.out).join("lean").join("KLawC")).map_err(e("mkdir KLawC"))?;
    }
    let laws_p = b.laws_p();
    let out_s = b.a.out.clone();
    let date_s = b.a.date.clone();
    let eff_date = if date_s.is_empty() { path_date(&b.a.raw) } else { date_s.clone() };
    let no_lean = b.a.no_lean;
    let eff_jobs = b.effective_jobs();
    let has_grant = kmem::grant_present();
    let (base_conc, _) = kmem::sub_parallel_budget(eff_jobs, 2, has_grant);
    let laws_bytes = fs::metadata(&laws_p).map(|m| m.len()).unwrap_or(0);
    let conc = base_conc
        .min(tables_mem_concurrency_cap(laws_bytes, kmem::available_mem_bytes(), base_conc))
        .max(1);
    let per_jobs = if has_grant { (eff_jobs / conc as i64).max(1) } else { eff_jobs.max(1) };
    let jobs_s = per_jobs.to_string();
    let tables_bin = b.env.bin("klaw-tables").to_string();
    let num_bin = b.env.bin("klaw-num").to_string();
    let hours_files_p = unique_tmp_path(&b.out.join(".hours_files"));
    let hours_files_s = hours_files_p.to_string_lossy().into_owned();
    let files_body: String = b.all_files().into_iter().map(|f| format!("{f}\n")).collect();
    create_new_file(&hours_files_p)?.write_all(files_body.as_bytes()).map_err(e("write hours files"))?;

    // 7개 klaw-tables 분석은 단일 스트리밍 패스(`klaw-tables all`)로 1회 파싱 실행하고,
    // 여유 메모리가 충분할 때만 `klaw-num caps` 와 최대 2-way 로 병렬 실행한다 (#362, #576).
    let run_all_tables = || -> R<Value> {
        let mut cmd = vec![
            tables_bin.as_str(),
            "all",
            "--laws",
            &laws_p,
            "--out",
            &out_s,
            "--date",
            &date_s,
            "--hours-date",
            &eff_date,
            "--files-list",
            &hours_files_s,
            "--jobs",
            &jobs_s,
        ];
        if no_lean {
            cmd.push("--no-lean");
        }
        let tables_cache = sub_cache_dir(b.a.cache_dir.as_deref(), "tables");
        if let Some(tc) = tables_cache.as_deref() {
            cmd.extend(["--cache-dir", tc]);
        }
        serde_json::from_str::<Value>(run(&cmd)?.trim()).map_err(e("klaw-tables all"))
    };
    let run_caps = || -> R<Value> {
        let mut cmd = vec![num_bin.as_str(), "caps", "--laws", &laws_p, "--out", &out_s, "--jobs", &jobs_s];
        if no_lean {
            cmd.push("--no-lean");
        }
        serde_json::from_str::<Value>(run(&cmd)?.trim()).map_err(e("klaw-num caps"))
    };

    let (r_all, r_caps): (R<Value>, R<Value>) = if conc <= 1 {
        let ra = run_all_tables();
        let rc = run_caps();
        (ra, rc)
    } else {
        std::thread::scope(|sc| {
            let h_all = sc.spawn(run_all_tables);
            let h_caps = sc.spawn(run_caps);
            (
                h_all.join().unwrap_or_else(|_| Err("klaw-tables all panicked".into())),
                h_caps.join().unwrap_or_else(|_| Err("klaw-num caps panicked".into())),
            )
        })
    };
    let _ = fs::remove_file(&hours_files_p);

    let (all_res, c) = join_parallel_results(r_all, "klaw-tables all", r_caps, "klaw-num caps")?;
    let sres = &all_res["run"];
    let deleg = &all_res["deleg"];
    let surch = &all_res["surch"];
    let limit = &all_res["limit"];
    let am_raw = &all_res["amend"];
    let am = json!({
        "n": am_raw["ais"].clone(),
        "classifications": am_raw["ast"]["classifications"].clone(),
        "mods": am_raw["amods"].clone(),
    });
    let quorum = &all_res["quorum"];
    let hours = &all_res["hours"];

    let mut mods = Vec::new();
    let mut logs = Vec::new();
    logs.push("[4b tax] Rust(klaw-tables)로 누진 구간표·세율표 동치·국세 대응을 봄".to_string());
    push_mods(&mut mods, &sres["tmods"], "klaw-tables all tmods")?;
    push_mods(&mut mods, &sres["emods"], "klaw-tables all emods")?;
    let eq = &sres["equiv"];
    logs.push(format!("[4c equiv] 명시 세율표 {}쌍: 동치 {}, 반례 {}, 보류 {}", s(eq, "pairs"), s(eq, "ok"), s(eq, "counterexample"), s(eq, "hold")));

    let (mut ncap, mut nbad) = (0, 0);
    for ln in lines(&p(b, "caps.jsonl"))?.lines() {
        let ln = ln.map_err(e("caps"))?;
        let r: Value = serde_json::from_str(&ln).map_err(e("caps json"))?;
        ncap += 1;
        if !truthy(r.get("ok")) {
            nbad += 1;
        }
    }
    push_mods(&mut mods, &c["mods"], "klaw-num caps mods")?;
    let mut why: Vec<(String, String)> = c["why"].as_object().map(|m| m.iter().map(|(k, v)| (k.clone(), py_str(v))).collect()).unwrap_or_default();
    why.sort();
    logs.push(format!("[4c cap] 한도를 둔 위임 {ncap}쌍 대조, 한도 위반 {nbad}{}",
             if why.is_empty() { String::new() } else { format!(" (짝짓지 못함: {})", why.iter().map(|(k, v)| format!("{k} {v}")).collect::<Vec<_>>().join(", ")) }));

    push_mods(&mut mods, &deleg["mods"], "klaw-tables deleg mods")?;
    logs.push(s(&deleg, "line"));

    push_mods(&mut mods, &surch["mods"], "klaw-tables surch mods")?;
    logs.push(s(&surch, "line"));

    push_mods(&mut mods, &limit["mods"], "klaw-tables limit mods")?;
    logs.push(s(&limit, "line"));

    push_mods(&mut mods, &sres["mmods"], "klaw-tables all mmods")?;
    let m = &sres["mirror"];
    logs.push(format!("[4d mirror] 국세 대응 조문 {}개 · 값 {}개 대조, 어긋남 {} ({}개 조문, 일몰 지남 {}, 대응 없음 {})",
             s(m, "paired"), s(m, "items"), s(m, "unmatched"), s(m, "articlesFlagged"), s(m, "sunsetPassed"), s(m, "noCounterpart")));

    push_mods(&mut mods, &am["mods"], "klaw-tables amend mods")?;
    let mut ac: Vec<(String, String)> = am["classifications"].as_object().map(|m| m.iter().map(|(k, v)| (k.clone(), py_str(v))).collect()).unwrap_or_default();
    ac.sort();
    logs.push(format!("[4f amend] 숫자 개정 {}건: {}", s(&am, "n"), ac.iter().map(|(k, v)| format!("{k} {v}")).collect::<Vec<_>>().join(", ")));

    push_mods(&mut mods, &quorum["mods"], "klaw-tables quorum mods")?;
    logs.push(s(&quorum, "line"));

    push_mods(&mut mods, &hours["mods"], "klaw-tables hours mods")?;
    logs.push(s(&hours, "line"));

    let tst = &sres["tax"];
    let tg: Vec<String> = sres["tax_grades"].as_array().cloned().unwrap_or_default().iter().map(|x| format!("{} {}", py_str(&x[0]), py_str(&x[1]))).collect();
    logs.push(format!("[4b tax] 누진 구간표 {}개 중 {}개 형식화 ({}행, 못 읽은 행 {}), 결함 {}{}", s(tst, "tables"), s(tst, "read"), s(tst, "rows"),
             s(tst, "row_failed"), s(tst, "faults"), if tg.is_empty() { String::new() } else { format!(": {}", tg.join(", ")) }));
    Ok((mods, logs))
}

fn stage_tables(b: &mut Build) -> R<bool> {
    let (mods, logs) = stage_tables_inner(b)?;
    b.mods.extend(mods);
    for ln in logs {
        println!("{ln}");
    }
    Ok(false)
}

struct SemOut {
    penalty: (PathBuf, PathBuf),
    typing_path: PathBuf,
    rep: Value,
    gpu_report: Option<Value>,
}

/// `--no-sem` 빌드는 sem 산출물을 만들지 않는다. 이전 빌드의 sem 산출물을 그대로 두면
/// 새 summary·state 와 옛 입력 기준 coverage·shards 가 섞여 최신 결과처럼 남는다 (#915).
fn cleanup_sem_outputs(out: &Path) {
    for f in [
        "coverage.json",
        "typing.jsonl",
        "conflicts.jsonl",
        "resolved.jsonl",
        "abstained.jsonl",
        "quantity_conflicts.jsonl",
        "definition_conflicts.jsonl",
        "farkas_conflicts.jsonl",
        "conflict_groups.jsonl",
        "fines.jsonl",
        "penalty_targets.jsonl",
    ] {
        let p = out.join(f);
        match fs::remove_file(&p) {
            Ok(()) => {}
            Err(x) if x.kind() == std::io::ErrorKind::NotFound => {}
            Err(x) => eprintln!("[주의] 오래된 sem 산출물을 지우지 못함 ({}): {x}", p.display()),
        }
    }
    let sh = out.join("shards");
    if sh.exists() {
        if let Err(x) = remove_dir_all_safe(&sh) {
            eprintln!("[주의] 오래된 샤드 디렉터리를 지우지 못함 ({}): {x}", sh.display());
        }
    }
}

fn stage_sem_inner(b: &Build, tmp_root: &Path) -> R<(Option<SemOut>, Vec<String>)> {
    if b.a.no_sem {
        cleanup_sem_outputs(Path::new(&b.a.out));
        return Ok((None, Vec::new()));
    }
    let _gpu_guard = GpuStageGuard::enter(b.a.gpu, Some(tmp_root));
    let t0 = Instant::now();
    let mut logs = Vec::new();
    let d = tmp_root.join("klaw-sem");
    fs::create_dir_all(&d).map_err(e("mkdir"))?;
    let refs_p = b.refs_checked.clone().unwrap();
    // junyong = refs(검사 뒤)의 junyong_idx 자리 줄
    let jun_p = d.join("junyong.jsonl");
    {
        let want: HashSet<usize> = b.junyong_idx.iter().cloned().collect();
        let mut got: HashMap<usize, String> = HashMap::new();
        for (i, ln) in lines(&refs_p)?.lines().enumerate() {
            let ln = ln.map_err(e("refs"))?;
            if want.contains(&i) {
                got.insert(i, ln);
            }
        }
        let mut w = BufWriter::new(File::create(&jun_p).map_err(e("junyong"))?);
        for i in &b.junyong_idx {
            let v: Value = serde_json::from_str(&got[i]).map_err(e("junyong json"))?;
            w.write_all(&std_line(&v)).map_err(e("junyong"))?;
        }
        w.flush().map_err(e("junyong"))?;
    }
    let ps = |x: &Path| x.to_string_lossy().into_owned();
    let json_style = if b.env.pv("orjson").as_bool() == Some(true) { "orjson" } else { "std" };
    let mut common: Vec<String> = vec!["--version".into(), py_str(b.env.pv("sem_version")), "--json".into(), json_style.into(), "--jobs".into(), b.jobs_s()];
    if !b.a.ordinance_delegations.is_empty() {
        common.push("--ord-deleg".into());
        common.push(b.a.ordinance_delegations.clone());
    }
    let base: Vec<String> = [b.env.bin("klaw-sem").to_string(), "run".into(), "--laws".into(), b.laws_p(), "--out".into(), b.a.out.clone(),
                             "--refs".into(), ps(&refs_p), "--junyong".into(), ps(&jun_p)].into_iter().chain(common.iter().cloned()).collect();
    let [cov, typ, r1, chp] = ["coverage.json", "typing.jsonl", "report1.json", "chains.json"].map(|n| d.join(n));
    let (pen, pen_st) = (d.join("penalty_targets.jsonl"), d.join("penalty_stats.json"));
    let rec_ver: Vec<String> = vec!["--rec-ver".into(), py_str(b.env.pv("rec_ver"))];
    // 명사구 층: libkiwi + 모델이 있으면 klaw-knp 로 1-pass 분석, 없으면 명사구 층 없이 Rust 단일 1-pass 로 실행.
    let np = b.env.pv("np_avail").as_bool() == Some(true);
    let kiwi: Option<Vec<String>> = b.env.pv("kiwi_args").as_array().map(|a| a.iter().map(py_str).collect());
    match (np, &kiwi) {
        (true, Some(_)) => logs.push(format!("[5 sem] Rust 명사구 층(klaw-knp, libkiwi {})으로 분석", py_str(b.env.pv("kiwi_lib_version")))),
        _ => logs.push(format!("[5 sem] 명사구 층 없이 Rust 문장층(klaw-sem)으로 분석 ({})", py_str(b.env.pv("kiwi_why")))),
    }
    let mut c = base;
    if let (true, Some(ka)) = (np, &kiwi) {
        c.extend(ka.iter().cloned());
    }
    c.extend(rec_ver);
    if let Some(jc) = sub_cache_dir(b.a.cache_dir.as_deref(), "junyong") {
        c.extend(["--junyong-cache".into(), jc]);
    }
    c.extend(["--chains-out".into(), ps(&chp), "--coverage".into(), ps(&cov), "--typing".into(), ps(&typ),
              "--report".into(), ps(&r1), "--penalty".into(), ps(&pen), "--penalty-stats".into(), ps(&pen_st)]);
    run_with_gpu(&c.iter().map(|x| x.as_str()).collect::<Vec<_>>(), b.a.gpu, Some(&b.env.rust_root))?;
    let old_knp = Path::new(&b.a.out).join("sem").join("_knp_cache.pkl");
    if old_knp.exists() {
        let _ = fs::remove_file(&old_knp);
    }
    let rep1 = read_json(&r1)?;
    let gpu_report = rep1.get("gpu").cloned();
    logs.push(format!("[5 sem] Rust 문장층(klaw-sem)으로 법령 {}개", s(&rep1, "laws")));
    let rep2 = rep1.clone();
    let rep = read_json(&cov)?;
    logs.push(format!("[5b junyong] 치환을 갖춘 준용 {}건의 규범을 호출 지점으로 옮김", s(&rep2, "junyong_moved")));
    // _print_sem
    let cov_f = rep["coverage"].as_f64().unwrap_or(0.0);
    logs.push(format!("[5 sem] 문장·항목 {}개 중 {}개를 IR 로 ({:.2}%), 모호 {}개, 캐시 재사용 법령 {}, 법령 오류 {}  ({:.0}초)",
             s(&rep, "units"), s(&rep, "parsed"), cov_f * 100.0, s(&rep, "ambiguous"), s(&rep1, "cached"), s(&rep2, "errors"), t0.elapsed().as_secs_f64()));
    if b.np_layer == Some(false) {
        logs.push("        명사구 층 꺼짐 (libkiwi 없음, coverage.json np_layer=false)".to_string());
    }
    if let Some(bu) = rep["by_unit"].as_object() {
        for (u, c) in bu {
            let ok = get_i(c, "ok");
            let fail = get_i(c, "fail");
            let rate = c["rate"].as_f64().unwrap_or(0.0);
            logs.push(format!("        {:<8} {:>9} / {:<9} {:>6.2}%", u, ok, ok + fail, rate * 100.0));
        }
    }
    let fr: Vec<String> = rep["fail_reason"].as_object().map(|m| m.iter().map(|(k, v)| format!("{k} {}", py_str(v))).collect()).unwrap_or_default();
    logs.push(format!("        실패 사유: {}", fr.join(", ")));
    Ok((Some(SemOut { penalty: (pen, pen_st), typing_path: typ, rep, gpu_report }), logs))
}

fn stage_sem(b: &mut Build) -> R<bool> {
    let tmp_root = b.tmp()?;
    let (out, logs) = stage_sem_inner(b, &tmp_root)?;
    if let Some(s) = out {
        b.penalty = Some(s.penalty);
        b.typing_path = Some(s.typing_path);
        b.rep = Some(s.rep);
        b.gpu_sem_report = s.gpu_report;
    }
    for ln in logs {
        println!("{ln}");
    }
    Ok(false)
}

fn pair_label(g: &Value) -> String {
    let (x, y) = (&g["x"], &g["y"]);
    let ps = py_str;
    let mut s_ = if x["law_id"] != y["law_id"] {
        let (nx, ny) = if x["law"] != y["law"] {
            (ps(&x["law"]), ps(&y["law"]))
        } else {
            (format!("{}(ID {})", ps(&x["law"]), ps(&x["law_id"])), format!("{}(ID {})", ps(&y["law"]), ps(&y["law_id"])))
        };
        format!("{nx} {}·{ny} {}", ps(&x["art"]), ps(&y["art"]))
    } else {
        format!("{} {}", ps(&x["law"]), ps(&x["art"])) + &if x["art"] == y["art"] { String::new() } else { format!("·{}", ps(&y["art"])) }
    };
    let pp: Vec<&Value> = g.get("para_pairs").and_then(|v| v.as_array()).map(|a| a.iter().filter(|p| p.as_array().map_or(false, |q| q.iter().any(|z| truthy(Some(z))))).collect()).unwrap_or_default();
    let side = |n: &Value| if truthy(Some(n)) { format!("제{}항", ps(n)) } else { "조".into() };
    if pp.is_empty() {
        s_ += &format!(" {}건", ps(&g["members"]));
        return s_;
    }
    let tail = pp.iter().take(3).map(|p| format!("{}-{}", side(&p[0]), side(&p[1]))).collect::<Vec<_>>().join(", ") + if pp.len() > 3 { " …" } else { "" };
    s_ + &format!(" {}건 [{tail}]", ps(&g["members"]))
}

fn num_gt(a: &Value, c: &Value) -> bool {
    match (a.as_i64(), c.as_i64()) {
        (Some(x), Some(y)) => x > y,
        _ => a.as_f64().unwrap_or(0.0) > c.as_f64().unwrap_or(0.0),
    }
}

/// 변이 목록: `[목록 이름, 행 번호, {키: 값}]` JSONL (#850).
/// 행 번호는 klaw-emit 과 같이 **빈 줄을 뺀 0부터의 행 번호**다.
type Mutations = HashMap<String, BTreeMap<usize, Map<String, Value>>>;

/// 변이가 가리킬 수 있는 목록 이름과 그 원본 파일 이름. `klaw-emit checks` 가 내는 이름과
/// `definition_conflicts`·`conflict_groups`·`abstained` 를 모두 포함한다 (#856).
const MUTATION_LISTS: [&str; 9] = [
    "conflicts",
    "res_pairs",
    "qconf",
    "farkas",
    "typing",
    "fines",
    "definition_conflicts",
    "conflict_groups",
    "abstained",
];

/// JSONL 의 빈 줄 아닌 행 수.
fn nonblank_rows(path: &Path) -> R<usize> {
    let mut n = 0usize;
    for ln in lines(path)?.lines() {
        let ln = ln.map_err(|x| format!("{}: {x}", path.display()))?;
        if !ln.trim().is_empty() {
            n += 1;
        }
    }
    Ok(n)
}

/// `mutations.jsonl` 을 읽어 검증한다. 모르는 목록 이름·모양 오류·중복 (목록, 행) 을
/// 조용히 버리거나 뒤엣것으로 덮지 않고 오류로 끝낸다 (#856).
fn parse_mutations(path: &Path) -> R<Mutations> {
    let mut out: Mutations = HashMap::new();
    for (phys, ln) in lines(path)?.lines().enumerate() {
        let ln = ln.map_err(|x| format!("{}: {x}", path.display()))?;
        if ln.trim().is_empty() {
            continue;
        }
        let at = |m: String| format!("{}:{}: {m}", path.display(), phys + 1);
        let v: Value = serde_json::from_str(&ln).map_err(|x| at(format!("mutations json: {x}")))?;
        let a = v
            .as_array()
            .ok_or_else(|| at(format!("변이 줄이 JSON 배열이 아니다 ({})", vdesc(&v))))?;
        if a.len() != 3 {
            return Err(at(format!("변이 줄은 [목록, 행, {{키: 값}}] 세 원소여야 한다 ({}개)", a.len())));
        }
        let name = a[0]
            .as_str()
            .ok_or_else(|| at(format!("변이 목록 이름이 문자열이 아니다 ({})", vdesc(&a[0]))))?;
        if !MUTATION_LISTS.contains(&name) {
            return Err(at(format!("알 수 없는 변이 목록 이름이다: {name:?}")));
        }
        let idx = a[1]
            .as_u64()
            .ok_or_else(|| at(format!("변이 행 번호가 0 이상의 정수가 아니다 ({})", vdesc(&a[1]))))?
            as usize;
        let kv = a[2]
            .as_object()
            .ok_or_else(|| at(format!("변이 값이 JSON 객체가 아니다 ({})", vdesc(&a[2]))))?;
        let ent = out.entry(name.to_string()).or_default();
        if ent.contains_key(&idx) {
            return Err(at(format!("같은 목록·행의 변이가 중복이다: {name} 행 {idx}")));
        }
        ent.insert(idx, kv.clone());
    }
    Ok(out)
}

/// 변이 행 번호가 대상 파일의 행 수 안인지 확인한다 (#856). 밖의 변이는 적용되지 않고
/// 사라지므로 오류로 드러낸다.
fn validate_mutation_indices(muts: &Mutations, srcs: &[(&str, PathBuf)]) -> R<()> {
    for (name, m) in muts {
        let (_, src) = srcs
            .iter()
            .find(|(n, _)| *n == name)
            .ok_or_else(|| format!("변이 목록 {name} 의 원본 파일이 없다"))?;
        let rows = nonblank_rows(src)?;
        for &idx in m.keys() {
            if idx >= rows {
                return Err(format!(
                    "mutations: {name} 행 {idx} 가 대상 파일의 행 수 {rows} 를 넘는다 ({})",
                    src.display()
                ));
            }
        }
    }
    Ok(())
}

/// 줄마다 고침(kv)을 넣어 파이썬 json.dumps 꼴로 다시 쓴다(고침이 없어도 다시 씀: 파이썬 dump_jsonl 과 같게).
/// 행 번호는 빈 줄을 건너뛰고 센다 — `klaw-emit checks` 가 변이를 매길 때 쓰는 기준과 같다 (#856).
fn rewrite_jsonl(src: &Path, dst: &Path, muts: Option<&BTreeMap<usize, Map<String, Value>>>) -> R<usize> {
    let mut w = BufWriter::with_capacity(1 << 20, File::create(dst).map_err(|x| format!("{}: {x}", dst.display()))?);
    let mut n = 0;
    for ln in lines(src)?.lines() {
        let ln = ln.map_err(e("read"))?;
        if ln.trim().is_empty() {
            continue;
        }
        let mut r: Value = serde_json::from_str(&ln).map_err(e("json"))?;
        if let Some(kv) = muts.and_then(|m| m.get(&n)) {
            let o = r.as_object_mut().ok_or_else(|| {
                format!("{}: 변이 행 {n} 이 JSON 객체가 아니다", src.display())
            })?;
            for (k, v) in kv {
                o.insert(k.clone(), v.clone());
            }
        }
        w.write_all(&std_line(&r)).map_err(e("write"))?;
        n += 1;
    }
    w.flush().map_err(e("write"))?;
    Ok(n)
}

/// 고침이 있는 파일은 그 행만 다시 쓰고 나머지 행은 원문 그대로 옮긴다.
/// 빈 줄은 건너뛰고 행 번호는 빈 줄을 뺀 0부터다 (klaw-emit 의 변이 행 번호와 같다) (#856).
fn apply_rows_mutated(src: &Path, dst: &Path, muts: &BTreeMap<usize, Map<String, Value>>) -> R<usize> {
    let mut r = BufReader::with_capacity(1 << 20, File::open(src).map_err(|x| format!("{}: {x}", src.display()))?);
    let mut w = BufWriter::with_capacity(1 << 20, File::create(dst).map_err(|x| format!("{}: {x}", dst.display()))?);
    let (mut row, mut buf) = (0usize, String::new());
    loop {
        buf.clear();
        if r.read_line(&mut buf).map_err(e("read"))? == 0 {
            break;
        }
        let line = buf.trim_end_matches('\n').trim_end_matches('\r');
        if line.trim().is_empty() {
            continue;
        }
        if let Some(kv) = muts.get(&row) {
            let mut v: Value = serde_json::from_str(line).map_err(e("json"))?;
            let o = v.as_object_mut().ok_or_else(|| {
                format!("{}: 변이 행 {row} 이 JSON 객체가 아니다", src.display())
            })?;
            for (k, x) in kv {
                o.insert(k.clone(), x.clone());
            }
            w.write_all(&std_line(&v)).map_err(e("write"))?;
        } else {
            w.write_all(line.as_bytes()).map_err(e("write"))?;
            w.write_all(b"\n").map_err(e("write"))?;
        }
        row += 1;
    }
    w.flush().map_err(e("write"))?;
    Ok(row)
}

/// `klaw-emit checks` 표준 출력의 인증서·해소 쌍 건수 (#850).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct EmitChecksCounts {
    // 필드 이름에 `cert`·`pass` 를 넣으면 println 의 cleartext-logging 으로 오탐되므로
    // 안쪽 이름만 중립적으로 둔다(stdout·coverage 키는 그대로다).
    verified: i64,
    skipped: i64,
    over_cap: i64,
    convert_failed: i64,
    sat: i64,
    res_skipped: i64,
}

/// `klaw-emit checks` 표준 출력을 검증한다. 칸이 없거나 타입이 틀리면 0 으로 접지 않고
/// 오류로 끝낸다 (#856). 인증서 총수가 `certs.jsonl` 행 수와 같은지도 대조한다.
fn parse_emit_checks_out(v: &Value, cert_rows: usize) -> R<(Vec<String>, EmitChecksCounts)> {
    let o = v
        .as_object()
        .ok_or_else(|| format!("klaw-emit checks: 표준 출력이 JSON 객체가 아니다 ({})", vdesc(v)))?;
    let mods = mods_array(
        o.get("mods")
            .ok_or_else(|| "klaw-emit checks: mods 칸이 없다".to_string())?,
        "klaw-emit checks",
    )?;
    let get = |k: &str| -> R<i64> {
        o.get(k)
            .and_then(Value::as_i64)
            .filter(|&n| n >= 0)
            .ok_or_else(|| {
                format!(
                    "klaw-emit checks: {k} 가 0 이상의 정수가 아니다 ({})",
                    o.get(k).map(vdesc).unwrap_or_else(|| "없음".into())
                )
            })
    };
    let c = EmitChecksCounts {
        verified: get("certs_ok")?,
        skipped: get("certs_skipped")?,
        over_cap: get("certs_over_cap")?,
        convert_failed: get("certs_convert_failed")?,
        sat: get("certs_sat")?,
        res_skipped: get("res_skipped")?,
    };
    let skipped_sum = c.over_cap.checked_add(c.convert_failed).ok_or_else(|| {
        format!(
            "klaw-emit checks: 건너뜀 사유 합산이 i64 범위를 넘는다 (상한 초과 {} + 변환 실패 {})",
            c.over_cap, c.convert_failed
        )
    })?;
    if c.skipped != skipped_sum {
        return Err(format!(
            "klaw-emit checks: certs_skipped({}) 가 상한 초과({}) + 변환 실패({}) 와 다르다",
            c.skipped, c.over_cap, c.convert_failed
        ));
    }
    if c.sat != 0 {
        return Err(format!("klaw-emit checks: 성공 출력인데 certs_sat({}) 가 0 이 아니다", c.sat));
    }
    let cert_rows_i = i64::try_from(cert_rows)
        .map_err(|_| format!("klaw-emit checks: certs.jsonl 행 수 {cert_rows} 가 i64 범위를 넘는다"))?;
    let cert_total = c.verified.checked_add(c.skipped).ok_or_else(|| {
        format!(
            "klaw-emit checks: 인증서 건수 합산이 i64 범위를 넘는다 (무모순 {} + 건너뜀 {})",
            c.verified, c.skipped
        )
    })?;
    if cert_total != cert_rows_i {
        return Err(format!(
            "klaw-emit checks: certs.jsonl {cert_rows}행과 인증서 건수(무모순 {} + 건너뜀 {})가 다르다",
            c.verified, c.skipped
        ));
    }
    Ok((mods, c))
}

/// `klaw-emit penalty` 표준 출력(모듈 목록)이 벌칙 대상 행 수와 맞는지 대조한다 (#856).
fn parse_emit_penalty_mods(v: &Value, npens: usize) -> R<Vec<String>> {
    let mods = mods_array(v, "klaw-emit penalty")?;
    let has = mods.iter().any(|m| m == "KLawC.PenaltyTargets");
    if npens > 0 && !has {
        return Err(format!(
            "klaw-emit penalty: 벌칙 대상 {npens}행인데 KLawC.PenaltyTargets 모듈이 반환 목록에 없다: {mods:?}"
        ));
    }
    if npens == 0 && has {
        return Err("klaw-emit penalty: 벌칙 대상 0행인데 KLawC.PenaltyTargets 모듈이 반환됐다".into());
    }
    Ok(mods)
}

/// `klaw-emit checks` 가 낸 검사 모듈 파일이 출력 트리에 있고 비어 있지 않은지 확인한다 (#856).
fn verify_check_module_files(out: &Path, mods: &[String]) -> R<()> {
    for m in mods {
        let name = m
            .strip_prefix("KLawC.Checks.")
            .ok_or_else(|| format!("klaw-emit checks: 모듈 이름이 KLawC.Checks.<name> 꼴이 아니다: {m}"))?;
        if name.is_empty() || name.contains('.') || name.contains('/') || name.contains('\\') {
            return Err(format!("klaw-emit checks: 모듈 이름이 안전하지 않다: {m}"));
        }
        let p = out.join("lean").join("KLawC").join("Checks").join(format!("{name}.lean"));
        if !fs::metadata(&p).map(|md| md.is_file() && md.len() > 0).unwrap_or(false) {
            return Err(format!(
                "klaw-emit checks: 모듈 {m} 의 파일이 없거나 비어 있다: {}",
                p.display()
            ));
        }
    }
    Ok(())
}

/// `klaw-emit shards` 표준 출력(샤드 모듈 이름 배열)을 검증한다 (#856).
const SHARD_MODS: usize = 400;

fn parse_shards_out(v: &Value, mods: &[Value]) -> R<Vec<String>> {
    let a = v
        .as_array()
        .ok_or_else(|| format!("klaw-emit shards: 표준 출력이 JSON 배열이 아니다 ({})", vdesc(v)))?;
    let mut out = Vec::with_capacity(a.len());
    for x in a {
        match x.as_str() {
            Some(s) => out.push(s.to_string()),
            None => return Err(format!("klaw-emit shards: 샤드 이름이 문자열이 아니다 ({})", vdesc(x))),
        }
    }
    let rest = mods
        .iter()
        .filter(|m| !matches!(m.as_str(), Some("KLawC.Core" | "KLawC.Theories")))
        .count();
    let expect = if rest == 0 { 0 } else { rest.div_ceil(SHARD_MODS) };
    if out.len() != expect {
        return Err(format!(
            "klaw-emit shards: 핵심 밖 모듈 {rest}개에 대한 샤드 {expect}개가 아니라 {}개를 반환했다",
            out.len()
        ));
    }
    for (i, s) in out.iter().enumerate() {
        let want = format!("KLawC.Shards.S{i:03}");
        if *s != want {
            return Err(format!("klaw-emit shards: {i}번째 샤드 이름이 {want} 가 아니다: {s}"));
        }
    }
    Ok(out)
}

/// `klaw-norm check_stats.json` 을 검증해 꺼낸다. 칸 누락·타입 오류를 0 으로 접지 않고
/// 오류로 끝낸다 (#856). `group_size` 의 숫자가 아닌 키도 오류다.
struct CheckStats {
    conflicts: i64,
    resolved: i64,
    abstained: i64,
    certs: i64,
    quantity_conflicts: i64,
    definition_conflicts: i64,
    farkas_conflicts: i64,
    conflict_groups: i64,
    capped_pairs: i64,
    sig_pairs: i64,
    max_group: i64,
    qual_order_ambiguous: i64,
    conflict_counts: Map<String, Value>,
    group_size: Vec<(u64, i64)>,
}

fn validate_check_stats(v: &Value) -> R<CheckStats> {
    let o = v
        .as_object()
        .ok_or_else(|| format!("check_stats.json 이 JSON 객체가 아니다 ({})", vdesc(v)))?;
    let req = |k: &str| -> R<i64> {
        o.get(k)
            .and_then(Value::as_i64)
            .filter(|&n| n >= 0)
            .ok_or_else(|| {
                format!(
                    "check_stats.json: {k} 가 0 이상의 정수가 아니다 ({})",
                    o.get(k).map(vdesc).unwrap_or_else(|| "없음".into())
                )
            })
    };
    let qual_order_ambiguous = match o.get("qual_order_ambiguous") {
        Some(Value::Bool(b)) => *b as i64,
        Some(x) => x.as_i64().filter(|&n| n >= 0).ok_or_else(|| {
            format!("check_stats.json: qual_order_ambiguous 가 정수·불리언이 아니다 ({})", vdesc(x))
        })?,
        None => return Err("check_stats.json: qual_order_ambiguous 가 없다".into()),
    };
    let cc = o
        .get("conflict_counts")
        .and_then(Value::as_object)
        .ok_or_else(|| "check_stats.json: conflict_counts 가 JSON 객체가 아니다".to_string())?;
    for (k, x) in cc {
        if x.as_i64().filter(|&n| n >= 0).is_none() {
            return Err(format!("check_stats.json: conflict_counts.{k} 이 0 이상의 정수가 아니다 ({})", vdesc(x)));
        }
    }
    let gs = o
        .get("group_size")
        .and_then(Value::as_object)
        .ok_or_else(|| "check_stats.json: group_size 가 JSON 객체가 아니다".to_string())?;
    let mut group_size = Vec::with_capacity(gs.len());
    for (k, x) in gs {
        let key: u64 = k
            .parse()
            .map_err(|_| format!("check_stats.json: group_size 키가 숫자가 아니다: {k:?}"))?;
        let n = x.as_i64().filter(|&n| n >= 0).ok_or_else(|| {
            format!("check_stats.json: group_size.{k} 이 0 이상의 정수가 아니다 ({})", vdesc(x))
        })?;
        group_size.push((key, n));
    }
    // 로그·coverage 출력 순서를 숫자 키 오름차순으로 복원한다 (#856). "2" 와 "02" 처럼
    // 같은 숫자값을 가리키는 키가 둘 다 있으면 coverage 기록에서 한쪽이 조용히 덮이므로 오류다.
    group_size.sort_by_key(|&(k, _)| k);
    for w in group_size.windows(2) {
        if w[0].0 == w[1].0 {
            return Err(format!(
                "check_stats.json: group_size 키가 같은 숫자값 {} 을(를) 두 번 가리킨다",
                w[0].0
            ));
        }
    }
    Ok(CheckStats {
        conflicts: req("conflicts")?,
        resolved: req("resolved")?,
        abstained: req("abstained")?,
        certs: req("certs")?,
        quantity_conflicts: req("quantity_conflicts")?,
        definition_conflicts: req("definition_conflicts")?,
        farkas_conflicts: req("farkas_conflicts")?,
        conflict_groups: req("conflict_groups")?,
        capped_pairs: req("capped_pairs")?,
        sig_pairs: req("sig_pairs")?,
        max_group: req("max_group")?,
        qual_order_ambiguous,
        conflict_counts: cc.clone(),
        group_size,
    })
}

fn stage_norm_checks(b: &mut Build) -> R<bool> {
    if b.a.no_sem {
        return Ok(false);
    }
    if b.rep.is_none() {
        return Err("norm_checks 단계는 sem 단계 뒤에만 돌 수 있다 (같은 Build 에서 sem 을 먼저 돌리세요)".into());
    }
    let t0 = Instant::now();
    let d = b.tmp()?;
    let _gpu_guard = GpuStageGuard::enter(b.a.gpu, Some(&d));
    let nd = d.join("norm");
    let ps = |x: &Path| x.to_string_lossy().into_owned();
    let shards_s = ps(&p(b, "shards"));
    let nd_s = ps(&nd);
    let eff_jobs = b.effective_jobs();
    let has_grant = kmem::grant_present();
    let laws_p = b.laws_p();
    let laws_bytes = fs::metadata(&laws_p).map(|m| m.len()).unwrap_or(0);
    let (base_conc, _) = kmem::sub_parallel_budget(eff_jobs, 2, has_grant);
    let conc = base_conc
        .min(tables_mem_concurrency_cap(laws_bytes, kmem::available_mem_bytes(), base_conc))
        .max(1);
    let per_jobs = if has_grant { (eff_jobs / conc as i64).max(1) } else { eff_jobs.max(1) };
    let jobs_s = per_jobs.to_string();
    let norm_bin = b.env.bin("klaw-norm").to_string();
    let num_bin = b.env.bin("klaw-num").to_string();
    let no_lean = b.a.no_lean;
    let fines_raw = d.join("fines.raw.jsonl");

    let norm_cache = sub_cache_dir(b.a.cache_dir.as_deref(), "norm");
    let gpu_mode = b.a.gpu;
    let rust_root_ref = &b.env.rust_root;

    // klaw-norm check 와 klaw-num fines 는 입력·출력이 독립이므로 예산(conc)이 2 이상이면 동시에 실행한다 (#362).
    let (r_norm, r_fines): (R<String>, R<String>) = if conc <= 1 {
        let mut cmd = vec![norm_bin.as_str(), "check", "--shards", &shards_s, "--out", &nd_s, "--jobs", &jobs_s];
        if !no_lean { cmd.push("--full"); }
        if let Some(nc) = norm_cache.as_deref() {
            cmd.extend(["--cache-dir", nc]);
        }
        let rn = run_with_gpu(&cmd, gpu_mode, Some(rust_root_ref));
        let mut fc = Command::new(&num_bin);
        fc.args(["fines", "--laws", &laws_p, "--jobs", &jobs_s]);
        let rf = run_cmd(fc, Some(&fines_raw));
        (rn, rf)
    } else {
        let nc_ref = norm_cache.as_deref();
        std::thread::scope(|sc| {
            let h_norm = sc.spawn(|| {
                let mut cmd = vec![norm_bin.as_str(), "check", "--shards", &shards_s, "--out", &nd_s, "--jobs", &jobs_s];
                if !no_lean { cmd.push("--full"); }
                if let Some(nc) = nc_ref {
                    cmd.extend(["--cache-dir", nc]);
                }
                run_with_gpu(&cmd, gpu_mode, Some(rust_root_ref))
            });
            let h_fines = sc.spawn(|| {
                let mut fc = Command::new(&num_bin);
                fc.args(["fines", "--laws", &laws_p, "--jobs", &jobs_s]);
                run_cmd(fc, Some(&fines_raw))
            });
            (
                h_norm.join().unwrap_or_else(|_| Err("klaw-norm thread panicked".into())),
                h_fines.join().unwrap_or_else(|_| Err("klaw-num fines thread panicked".into())),
            )
        })
    };
    join_parallel_results(r_norm, "klaw-norm", r_fines, "klaw-num fines")?;
    // check_stats.json 의 칸 누락·타입 오류를 0 으로 접지 않는다 (#856).
    let st = validate_check_stats(&read_json(&nd.join("check_stats.json"))?)?;
    let typ = b.typing_path.clone().unwrap();
    let ntyping = count_lines(&typ)?;
    println!("[7 fine] Rust(klaw-num)로 과태료 금액을 읽음");
    let (mut nfines, mut nover) = (0i64, 0i64);
    for ln in lines(&fines_raw)?.lines() {
        let ln = ln.map_err(e("fines"))?;
        if ln.trim().is_empty() {
            continue;
        }
        let f: Value = serde_json::from_str(&ln).map_err(e("fines json"))?;
        nfines += 1;
        if num_gt(&f["amount"], &f["cap"]) {
            nover += 1;
        }
    }
    let (pen, pen_st) = b.penalty.clone().unwrap();
    let pst = read_json(&pen_st)?;
    let npens = rewrite_jsonl(&pen, &p(b, "penalty_targets.jsonl"), None)?;
    let g0 = |k: &str| pst.get(k).map(py_str).unwrap_or_else(|| "0".into());
    println!("[7 penalty] 벌칙이 인용한 같은 법 조·항 {}개, 의무·금지 양상 없음 {npens} (형식화 실패로 보류 {}, 다른 법령 등 범위 밖 {}, 대상 없음 {})",
             g0("penalty_refs"), g0("held_failed"), g0("out_of_scope"), g0("no_target"));
    println!("[7 fine] 과태료 금액 {nfines}개 대조, 상한 초과 {nover}");
    println!("[7 check] 규범 충돌 후보 {} (상한 초과로 개수만 센 쌍 {}), 기본 논리·배타 조건으로 해소 {}, 판단 보류 {}, 수치 불일치 {}, 정의 불일치 {}, 법률유보 후보 {ntyping}, 기한 모순 {}  ({:.0}초)",
             st.conflicts, st.capped_pairs, st.resolved, st.abstained, st.quantity_conflicts, st.definition_conflicts,
             st.farkas_conflicts, t0.elapsed().as_secs_f64());
    let mut cg: Vec<(Vec<String>, String)> = st.conflict_counts.iter().map(|(k, v)| (k.split('/').map(String::from).collect(), py_str(v))).collect();
    cg.sort();
    for (k, v) in &cg {
        println!("        {}: {v}", k.join(" "));
    }
    let mut top: Vec<(i64, usize, Value)> = Vec::new();
    for (i, ln) in lines(&nd.join("conflict_groups.jsonl"))?.lines().enumerate() {
        let ln = ln.map_err(e("groups"))?;
        let g: Value = serde_json::from_str(&ln).map_err(e("groups json"))?;
        top.push((-get_i(&g, "members"), i, g));
        top.sort_by(|a, c| (a.0, a.1).cmp(&(c.0, c.1)));
        top.truncate(3);
    }
    let ngroups = st.conflict_groups;
    println!("        조문 쌍 그룹 {ngroups}개{}", if ngroups != 0 {
        format!(" (큰 순: {})", top.iter().map(|t| pair_label(&t.2)).collect::<Vec<_>>().join(", "))
    } else { String::new() });
    println!("        그룹 크기 분포: {}", st.group_size.iter().map(|(k, v)| format!("≥{k}: {v}")).collect::<Vec<_>>().join(", "));
    let emit_lean = should_emit_lean(b.a.no_lean, &b.mods);
    // 변이 대상 원본 (이름 -> 파일). `typing`·`fines` 는 klaw-sem·klaw-num 이 낸 임시 파일이다.
    let mut_srcs: Vec<(&str, PathBuf)> = vec![
        ("conflicts", nd.join("conflicts.jsonl")),
        ("res_pairs", nd.join("resolved.jsonl")),
        ("qconf", nd.join("quantity_conflicts.jsonl")),
        ("farkas", nd.join("farkas_conflicts.jsonl")),
        ("definition_conflicts", nd.join("definition_conflicts.jsonl")),
        ("conflict_groups", nd.join("conflict_groups.jsonl")),
        ("abstained", nd.join("abstained.jsonl")),
        ("typing", typ.clone()),
        ("fines", fines_raw.clone()),
    ];
    let mut checks_info: Option<(EmitChecksCounts, usize)> = None;
    let mut muts: Mutations = HashMap::new();
    if emit_lean {
        let ed = d.join("emit_checks_in");
        fs::create_dir_all(&ed).map_err(e("mkdir"))?;
        for (name, src) in [("conflicts", "conflicts.full.jsonl"), ("certs", "certs.jsonl"), ("qconf", "quantity_conflicts.jsonl"),
                            ("res_pairs", "resolved.full.jsonl"), ("farkas", "farkas_conflicts.jsonl")] {
            link_or_copy(&nd.join(src), &ed.join(format!("{name}.jsonl")))?;
        }
        link_or_copy(&typ, &ed.join("typing.jsonl"))?;
        link_or_copy(&fines_raw, &ed.join("fines.jsonl"))?;
        let mut_p = d.join("mutations.jsonl");
        let emit_bin = b.env.bin("klaw-emit").to_string();
        let pen_rows_s = ps(&p(b, "penalty_targets.jsonl"));
        let ed_s = ps(&ed);
        let mut_s = ps(&mut_p);
        let out_s = b.a.out.clone();
        let emit_jobs_s = b.jobs_s();
        // klaw-emit penalty 와 klaw-emit checks 는 출력 파일이 분리되어 있으므로 동시에 실행한다.
        let (r_pen, r_chk): (R<Value>, R<Value>) = std::thread::scope(|sc| {
            let h_pen = sc.spawn(|| {
                let o = run(&[emit_bin.as_str(), "penalty", "--rows", &pen_rows_s, "--out", &out_s])?;
                serde_json::from_str::<Value>(o.trim()).map_err(e("klaw-emit penalty"))
            });
            let h_chk = sc.spawn(|| {
                let o = run_with_gpu(&[emit_bin.as_str(), "checks", "--in", &ed_s, "--out", &out_s, "--mutations", &mut_s, "--jobs", &emit_jobs_s], gpu_mode, Some(rust_root_ref))?;
                serde_json::from_str::<Value>(o.trim()).map_err(e("klaw-emit checks"))
            });
            (
                h_pen.join().unwrap_or_else(|_| Err("klaw-emit penalty thread panicked".into())),
                h_chk.join().unwrap_or_else(|_| Err("klaw-emit checks thread panicked".into())),
            )
        });
        let (m, res) = join_parallel_results(r_pen, "klaw-emit penalty", r_chk, "klaw-emit checks")?;
        // 표준 출력 모양이 깨진 채 모듈 목록·건수를 버리지 않는다 (#850, #856).
        let out_root = PathBuf::from(&b.a.out);
        let pen_mods = parse_emit_penalty_mods(&m, npens)?;
        let pen_file = out_root.join("lean").join("KLawC").join("PenaltyTargets.lean");
        let pen_file_ok = fs::metadata(&pen_file).map(|md| md.is_file() && md.len() > 0).unwrap_or(false);
        if npens > 0 && !pen_file_ok {
            return Err(format!(
                "klaw-emit penalty: 벌칙 대상 {npens}행인데 PenaltyTargets.lean 이 없거나 비어 있다: {}",
                pen_file.display()
            ));
        }
        if npens == 0 && pen_file_ok {
            return Err(format!(
                "klaw-emit penalty: 벌칙 대상 0행인데 PenaltyTargets.lean 이 남아 있다: {}",
                pen_file.display()
            ));
        }
        let cert_rows = nonblank_rows(&nd.join("certs.jsonl"))?;
        let (chk_mods, cc) = parse_emit_checks_out(&res, cert_rows)?;
        if st.certs != cert_rows as i64 {
            return Err(format!(
                "check_stats.json certs({}) 와 certs.jsonl {cert_rows}행이 다르다",
                st.certs
            ));
        }
        verify_check_module_files(&out_root, &chk_mods)?;
        b.mods.extend(pen_mods.iter().cloned().map(Value::String));
        let n_chk = chk_mods.len();
        b.mods.extend(chk_mods.into_iter().map(Value::String));
        println!(
            "        무모순 인증서 {}개 (건너뜀 {}: 원자 상한 초과 {}, 변환 실패 {}, SAT {}), 해소 쌍 건너뜀 {}, 검사 모듈 {n_chk}개",
            cc.verified, cc.skipped, cc.over_cap, cc.convert_failed, cc.sat, cc.res_skipped
        );
        println!("        [7 check] Rust(klaw-norm, klaw-emit checks)로 검사하고 검사 Lean 을 씀");
        muts = parse_mutations(&mut_p)?;
        validate_mutation_indices(&muts, &mut_srcs)?;
        checks_info = Some((cc, n_chk));
    } else {
        println!("        [7 check] Rust(klaw-norm)로 검사");
    }
    for (name, fname) in [
        ("conflicts", "conflicts.jsonl"),
        ("res_pairs", "resolved.jsonl"),
        ("qconf", "quantity_conflicts.jsonl"),
        ("farkas", "farkas_conflicts.jsonl"),
        ("definition_conflicts", "definition_conflicts.jsonl"),
        ("conflict_groups", "conflict_groups.jsonl"),
        ("abstained", "abstained.jsonl"),
    ] {
        let src = nd.join(fname);
        let dst = p(b, fname);
        match muts.get(name).filter(|m| !m.is_empty()) {
            None => {
                fs::rename(&src, &dst).map_err(e("rename"))?;
            }
            Some(m) => {
                // 고친 줄만 다시 쓰고 나머지는 받은 줄 그대로 (파이썬과 같음)
                apply_rows_mutated(&src, &dst, m)?;
            }
        }
    }
    rewrite_jsonl(&typ, &p(b, "typing.jsonl"), muts.get("typing").filter(|m| !m.is_empty()))?;
    rewrite_jsonl(&fines_raw, &p(b, "fines.jsonl"), muts.get("fines").filter(|m| !m.is_empty()))?;
    let mut rep = b.rep.take().unwrap();
    {
        let o = rep.as_object_mut().ok_or("coverage")?;
        o.insert("conflicts".into(), Value::Object(st.conflict_counts.clone()));
        o.insert("resolved".into(), json!(st.resolved));
        o.insert("abstained".into(), json!(st.abstained));
        o.insert("quantity_conflicts".into(), json!(st.quantity_conflicts));
        o.insert("definition_conflicts".into(), json!(st.definition_conflicts));
        o.insert("farkas_conflicts".into(), json!(st.farkas_conflicts));
        o.insert("typing_candidates".into(), json!(ntyping));
        o.insert("penalty_targets".into(), pst.clone());
        o.insert("penalty_targets_rows".into(), json!(npens as i64));
        o.insert("fines".into(), json!(nfines));
        o.insert("fines_over".into(), json!(nover));
        o.insert("conflict_groups".into(), json!(st.conflict_groups));
        let gs_obj: Map<String, Value> = st.group_size.iter().map(|(k, v)| (k.to_string(), json!(v))).collect();
        o.insert("group_size".into(), Value::Object(gs_obj));
        o.insert("capped_pairs".into(), json!(st.capped_pairs));
        o.insert("certs".into(), json!(st.certs));
        o.insert("sig_pairs".into(), json!(st.sig_pairs));
        o.insert("max_group".into(), json!(st.max_group));
        if let Some((cc, n_chk)) = &checks_info {
            o.insert("checks_mods".into(), json!(*n_chk as i64));
            o.insert("certs_ok".into(), json!(cc.verified));
            o.insert("certs_skipped".into(), json!(cc.skipped));
            o.insert("certs_over_cap".into(), json!(cc.over_cap));
            o.insert("certs_convert_failed".into(), json!(cc.convert_failed));
            o.insert("certs_sat".into(), json!(cc.sat));
            o.insert("res_skipped".into(), json!(cc.res_skipped));
        }
        o.insert("conflict_group_schema".into(), b.env.pv("group_schema").clone());
    }
    write_bytes(&p(b, "coverage.json"), &indent1(&rep))?;
    // 준용 전파에서 버린 간선 수를 요약에도 남긴다 (#846). 샤드 요약은 merge_summary_object 가 합산한다.
    if let Some(je) = rep.get("junyong_edges") {
        let sp = p(b, "summary.json");
        // 요약이 아예 없으면(부분 단계 실행) coverage.json 만으로 충분하지만,
        // 있는데 읽지 못하거나 객체가 아니면 침묵 소실 대신 오류로 드러낸다 (#846 리뷰).
        if sp.exists() {
            let mut s = read_json(&sp)?;
            let so = s.as_object_mut().ok_or("summary.json 이 JSON 객체가 아님")?;
            so.insert("junyong_edges".into(), je.clone());
            write_bytes(&sp, &indent1(&s))?;
        }
    }
    b.rep = Some(rep);
    if st.qual_order_ambiguous != 0 {
        println!("        [주의] 한정어 순서가 갈리는 해소 쌍 {}개 (Rust klaw-norm 은 처음 나온 순서, 파이썬은 집합 순서: #202)", st.qual_order_ambiguous);
    }
    Ok(false)
}

pub(crate) fn has_core_lean_mods(mods: &[Value]) -> bool {
    let mut has_core = false;
    let mut has_theories = false;
    for m in mods {
        match m.as_str() {
            Some("KLawC.Core") => has_core = true,
            Some("KLawC.Theories") => has_theories = true,
            _ => {}
        }
    }
    has_core && has_theories
}

fn should_emit_lean(no_lean: bool, mods: &[Value]) -> bool {
    !no_lean && has_core_lean_mods(mods)
}

fn stage_shards(b: &mut Build) -> R<bool> {
    // [5 sem]/[7 check] 완료 직후 Lean 샤드·lake 진입 전에 GPU 스테이징 예산을 명시적으로 회수한다.
    if !reclaim_gpu_before_lake(b.tmp.as_deref()) {
        eprintln!("[klaw-build] WARN: GPU staging active count non-zero before lake");
    }
    if b.a.no_lean {
        return Ok(false);
    }
    if !has_core_lean_mods(&b.mods) {
        println!(
            "[emit] 핵심 Lean 모듈(KLawC.Core/KLawC.Theories) 없음 — 샤드 생성 건너뜀 (모듈 {}개)",
            b.mods.len()
        );
        return Ok(false);
    }
    let mp = b.tmp()?.join("mods.json");
    write_bytes(&mp, &std_line(&Value::Array(b.mods.clone())))?;
    let o = run(&[b.env.bin("klaw-emit"), "shards", "--mods", &mp.to_string_lossy(), "--out", &b.a.out])?;
    let shards_v: Value = serde_json::from_str(o.trim()).map_err(e("klaw-emit shards"))?;
    // 샤드 목록이 배열이 아니면 0개로 찍고 성공하지 않는다 (#856).
    let shards = parse_shards_out(&shards_v, &b.mods)?;
    verify_shard_outputs(Path::new(&b.a.out), &shards)?;
    // 준비 검사가 샤드 파일 본체를 대조할 수 있게 샤드 수를 coverage 에 남긴다 (#856).
    record_shards_mods(Path::new(&b.a.out), b.a.no_sem, shards.len())?;
    println!("[emit] Rust(klaw-emit shards)로 샤드를 씀");
    println!("[emit] Lean 모듈 {}개, 샤드 {}개 → {}  (lake build 로 커널 검사, 바뀐 모듈만 다시 빌드)", b.mods.len(),
             shards.len(), Path::new(&b.a.out).join("lean").display());
    Ok(false)
}

/// `stage_shards` 가 기록한 샤드 수를 coverage.json 에 남긴다 (#856).
/// `--no-sem` 빌드는 coverage.json 이 없는 것이 정상이지만, 그 밖에 파일이 없거나 깨졌으면
/// 조용히 건너뛰지 않고 오류로 끝낸다(다음 실행에서 칸 누락으로 재빌드 루프가 되는 원인).
fn record_shards_mods(out: &Path, no_sem: bool, shards: usize) -> R<()> {
    if no_sem {
        return Ok(());
    }
    let cp = out.join("coverage.json");
    let mut cov = read_json(&cp)?;
    let co = cov.as_object_mut().ok_or("coverage.json 이 JSON 객체가 아님")?;
    let n = i64::try_from(shards).map_err(|_| format!("샤드 수 {shards} 가 i64 범위를 넘는다"))?;
    co.insert("shards_mods".into(), json!(n));
    write_bytes(&cp, &indent1(&cov))?;
    Ok(())
}

/// `klaw-emit shards` 가 쓴 `KLawC.lean` 과 샤드 파일을 확인한다 (#856).
fn verify_shard_outputs(out: &Path, shards: &[String]) -> R<()> {
    let lean = out.join("lean");
    let root = lean.join("KLawC.lean");
    let text = fs::read_to_string(&root).map_err(|x| format!("{}: {x}", root.display()))?;
    let imports: Vec<&str> = text
        .lines()
        .filter_map(|l| l.strip_prefix("import ").map(str::trim))
        .collect();
    for req in ["KLawC.Core", "KLawC.Theories"] {
        if !imports.contains(&req) {
            return Err(format!("{}: 핵심 모듈 {req} import 가 없다", root.display()));
        }
    }
    for m in shards {
        if !imports.contains(&m.as_str()) {
            return Err(format!("{}: 샤드 {m} import 가 없다", root.display()));
        }
        let name = m
            .strip_prefix("KLawC.Shards.")
            .ok_or_else(|| format!("샤드 모듈 이름이 KLawC.Shards.<name> 꼴이 아니다: {m}"))?;
        if name.is_empty() || name.contains('.') || name.contains('/') || name.contains('\\') {
            return Err(format!("샤드 모듈 이름이 안전하지 않다: {m}"));
        }
        let f = lean.join("KLawC").join("Shards").join(format!("{name}.lean"));
        if !fs::metadata(&f).map(|md| md.is_file() && md.len() > 0).unwrap_or(false) {
            return Err(format!("샤드 파일이 없거나 비어 있다: {}", f.display()));
        }
    }
    Ok(())
}

fn stage_state(b: &mut Build) -> R<bool> {
    if b.rep.as_ref().and_then(|r| r.get("errors")).and_then(|e| e.as_object()).is_some_and(|m| !m.is_empty()) {
        eprintln!("[주의] 법령 오류가 있어 state.json 을 쓰지 않습니다. 다음 증분 빌드가 다시 검사합니다.");
        return Ok(false);
    }
    // json.dump(cur_state, ensure_ascii=False). 임시 파일에 쓴 뒤 원자적으로 교체(#300)
    let dst = b.state_path();
    let tmp = unique_tmp_path(&dst);
    {
        let f = create_new_file(&tmp)?;
        let mut w = BufWriter::with_capacity(1 << 20, f);
        let q = |s: &str| std_string(&Value::String(s.to_string()));
        let mut buf = String::from("{\"sha256\": {");
        for (i, l) in b.laws.iter().enumerate() {
            if i > 0 {
                buf.push_str(", ");
            }
            buf.push_str(&q(&l.id));
            buf.push_str(": ");
            buf.push_str(&q(&l.sha));
        }
        buf.push_str("}, \"files_sha256\": ");
        match files_sha_opt(b) {
            None => buf.push_str("null"),
            Some(m) => {
                buf.push('{');
                for (i, (k, v)) in m.iter().enumerate() {
                    if i > 0 {
                        buf.push_str(", ");
                    }
                    buf.push_str(&q(k));
                    buf.push_str(": ");
                    buf.push_str(&q(v));
                }
                buf.push('}');
            }
        }
        // 표에 크기·수정 시각을 함께 적어 두어 --files-sha 재사용자가 실제 파일과
        // 최소 대조(크기·mtime)를 할 수 있게 한다 (#865).
        buf.push_str(", \"files_meta\": ");
        match files_sha_opt(b) {
            None => buf.push_str("null"),
            Some(m) => {
                // 해시 전에 찍은 스냅샷만 쓴다. 여기서 다시 재면 빌드 중 바뀐
                // 파일의 새 메타에 옛 해시가 붙는다 (#865 리뷰).
                let meta_rows = files_meta_rows(m, &b.files_meta);
                buf.push('{');
                for (i, (k, g)) in meta_rows.iter().enumerate() {
                    if i > 0 {
                        buf.push_str(", ");
                    }
                    buf.push_str(&q(k));
                    buf.push_str(&format!(
                        ": {{\"size\": {}, \"mtime_ns\": {}, \"ctime_ns\": {}, \"ino\": {}, \"dev\": {}}}",
                        g.size, g.mtime_ns, g.ctime_ns, g.ino, g.dev
                    ));
                }
                buf.push('}');
            }
        }
        buf.push_str(", \"args_sig\": ");
        buf.push_str(&std_string(&b.args_sig));
        buf.push_str(", \"edges\": [");
        for (i, (a, c)) in b.edges.iter().enumerate() {
            if i > 0 {
                buf.push_str(", ");
            }
            buf.push('[');
            buf.push_str(&q(a));
            buf.push_str(", ");
            buf.push_str(&q(c));
            buf.push(']');
        }
        buf.push_str("]}");
        w.write_all(buf.as_bytes()).map_err(e("state.json.tmp"))?;
        w.flush().map_err(e("state.json.tmp"))?;
    }
    fs::rename(&tmp, &dst).map_err(e("state.json"))?;
    // 출력 디렉터리가 다음 실행에서 지워져도 증분 상태가 남게 영속 캐시에 보존한다 (#942).
    if let Some(cd) = &b.cache_dir {
        copy_file_atomic_warn(&dst, &cd.join("state.json"), "state.json 보존");
    }
    if let Some(sd) = &b.a.store {
        let sdir = Path::new(sd);
        fs::create_dir_all(sdir).map_err(e("mkdir store"))?;
        if let Some(rp) = &b.refs_checked {
            if rp.is_file() {
                fs::copy(rp, sdir.join("_refs_checked.jsonl"))
                    .map_err(e("copy _refs_checked.jsonl"))?;
            }
        }
        if let Some(rd) = &b.resolve_dir {
            let jp = rd.join("junyong.jsonl");
            if jp.is_file() {
                fs::copy(&jp, sdir.join("_junyong.jsonl"))
                    .map_err(e("copy _junyong.jsonl"))?;
            }
        }
        if let Some(sbin) = find_klaw_store_bin(&b.env.rust_root) {
            let sbin_s = sbin.to_string_lossy().into_owned();
            let mut scmd: Vec<String> = vec![
                sbin_s,
                "ingest".into(),
                "--build-out".into(),
                b.a.out.clone(),
                "--store".into(),
                sd.clone(),
            ];
            if b.eff_date.len() == 8 && b.eff_date.is_ascii() {
                let iso = format!("{}-{}-{}", &b.eff_date[0..4], &b.eff_date[4..6], &b.eff_date[6..8]);
                scmd.extend(["--snap-date".into(), iso]);
            }
            let out_msg = run(&scmd.iter().map(|s| s.as_str()).collect::<Vec<_>>())?;
            if !out_msg.trim().is_empty() {
                println!("[store] {}", out_msg.trim());
            }
        } else {
            eprintln!(
                "[store] WARN: klaw-store binary not found under {}; skipping ingest",
                b.env.rust_root.display()
            );
        }
    }
    Ok(false)
}

type Stage = fn(&mut Build) -> R<bool>;

const STAGES: [(&str, Stage); 12] = [
    ("prepare", stage_prepare),
    ("fast_unchanged", stage_fast_unchanged),
    ("parse", stage_parse),
    ("resolve", stage_resolve),
    ("incremental", stage_incremental),
    ("check", stage_check),
    ("emit", stage_emit),
    ("tables", stage_tables),
    ("sem", stage_sem),
    ("norm_checks", stage_norm_checks),
    ("shards", stage_shards),
    ("state", stage_state),
];

fn can_dag_parallel_with(
    eff_jobs: i64,
    grant_mem: Option<u64>,
    avail_mem: Option<u64>,
    laws_count: usize,
    laws_bytes: u64,
) -> bool {
    if eff_jobs < 2 {
        return false;
    }
    const G: u64 = 1 << 30;
    const M: u64 = 1 << 20;
    let scaled_req = laws_bytes.saturating_mul(8);
    if let Some(gm) = grant_mem {
        // 3-way DAG 병렬(emit+tables+sem)은 총 몫뿐 아니라 형제 태스크를 뺀 실시간 여유 메모리가 충분할 때만 켠다 (#362, #576).
        if eff_jobs < 3 || gm < 24 * G {
            return false;
        }
        if let Some(avail) = avail_mem {
            if avail < (12 * G).max(scaled_req) {
                return false;
            }
        }
    }
    if laws_count > 500 || laws_bytes >= 64 * M {
        if let Some(avail) = avail_mem {
            if avail < (1536 * M).max(scaled_req) {
                return false;
            }
        }
    }
    true
}

fn can_dag_parallel(b: &Build) -> bool {
    if !env_flag("KLAW_DAG", true) {
        return false;
    }
    let laws_bytes = fs::metadata(b.laws_p()).map(|m| m.len()).unwrap_or(0);
    can_dag_parallel_with(
        b.effective_jobs(),
        kmem::grant_mem_budget(),
        kmem::available_mem_bytes(),
        b.laws.len(),
        laws_bytes,
    )
}

/// 단계 완료 직후 체크포인트 매니페스트를 원자적으로 flush 한다(BLK-8).
/// 실패를 경고로 삼키면 재개 보장이 침묵 실패하므로 오류로 올린다.
fn flush_manifest_after_stage(b: &mut Build) -> R<()> {
    // prepare/fast_unchanged 처럼 기록 대상이 아닌 단계 뒤에는 아직 완료 레코드가 없어 기존 매니페스트를
    // 빈 단계 맵으로 덮어쓰게 된다. 기록된 새 단계가 있을 때만 flush 한다(BLK-8).
    if !b.ckpt.has_recorded_stages() {
        return Ok(());
    }
    stage_ckpt::flush_manifest(b).map_err(|x| format!("[ckpt:manifest] {x}"))
}

/// 3-way 병렬(`emit` + `tables` + `sem`) 중 일부만 실패했을 때, 이미 성공한 형제 단계들의
/// 산출물과 체크포인트를 원자적으로 기록·flush 하여 재개 시 완료 형제를 재실행하지 않게 한다(cue BLK-9).
#[allow(clippy::too_many_arguments)]
fn record_dag_3way_partial_completions(
    b: &mut Build,
    mem: &mut HashMap<String, Value>,
    m_val: &Value,
    re: R<(Vec<Value>, Vec<String>, bool)>,
    e_sec: f64,
    rt: R<(Vec<Value>, Vec<String>)>,
    t_sec: f64,
    rs: R<(Option<SemOut>, Vec<String>)>,
    s_sec: f64,
) -> String {
    let mut errs = Vec::new();
    match re {
        Ok((emods, elogs, emit_ran)) => {
            b.emit_ran = emit_ran;
            for ln in elogs {
                println!("{ln}");
            }
            b.timings.push(("emit".to_string(), e_sec));
            mem.insert("emit".to_string(), m_val.clone());
            if let Err(ce) = stage_ckpt::record_stage_after_exec(b, "emit", &emods) {
                errs.push(format!("[ckpt:emit] {ce}"));
            }
            b.mods.extend(emods);
        }
        Err(x) => errs.push(format!("[emit] {x}")),
    }
    match rt {
        Ok((tmods, tlogs)) => {
            for ln in tlogs {
                println!("{ln}");
            }
            b.timings.push(("tables".to_string(), t_sec));
            mem.insert("tables".to_string(), m_val.clone());
            if let Err(ce) = stage_ckpt::record_stage_after_exec(b, "tables", &tmods) {
                errs.push(format!("[ckpt:tables] {ce}"));
            }
            b.mods.extend(tmods);
        }
        Err(x) => errs.push(format!("[tables] {x}")),
    }
    match rs {
        Ok((sout, slogs)) => {
            if let Some(so) = sout {
                b.penalty = Some(so.penalty);
                b.typing_path = Some(so.typing_path);
                b.rep = Some(so.rep);
                b.gpu_sem_report = so.gpu_report;
            }
            for ln in slogs {
                println!("{ln}");
            }
            b.timings.push(("sem".to_string(), s_sec));
            mem.insert("sem".to_string(), m_val.clone());
            if let Err(ce) = stage_ckpt::record_stage_after_exec(b, "sem", &[]) {
                errs.push(format!("[ckpt:sem] {ce}"));
            }
        }
        Err(x) => errs.push(format!("[sem] {x}")),
    }
    if let Err(fe) = flush_manifest_after_stage(b) {
        errs.push(fe);
    }
    errs.join("; ")
}

/// `klawc.run_build`: 단계마다 걸린 시간과 메모리(kmem.snapshot + Sampler)를 적고, 단계가 시작하고 끝날 때마다
/// OUT/build_stages.json 을 다시 쓴다. "running" 은 그때 돌던 단계(죽으면 그 단계가 남는다, #178·#180).
fn run_build(b: &mut Build) -> R<Option<String>> {
    b.prev_incomplete = is_prev_build_incomplete(&b.out);
    stage_ckpt::init_runtime(b);
    let mut stopped: Option<String> = None;
    let mut res: R<()> = Ok(());
    let mut mem: HashMap<String, Value> = HashMap::new();
    let cg_limit = kmem::cgroup_limit();
    let save = |b: &Build, stopped: &Option<String>, mem: &HashMap<String, Value>, running: Option<&str>, completed: bool| -> R<()> {
        if !b.out.is_dir() {
            return Ok(());
        }
        let st: Vec<Value> = b.timings.iter()
            .map(|(n, s_)| json!({"name": n, "seconds": py_float(*s_), "mem": mem.get(n).cloned().unwrap_or(Value::Null)}))
            .collect();
        let v = json!({
            "stages": st,
            "stopped_at": stopped,
            "completed": completed,
            "running": running,
            "cgroup_limit": cg_limit,
            "gpu_mode": b.a.gpu.as_str(),
            "gpu_staging_cap_bytes": if b.a.gpu.is_active() { kmem::GPU_STAGING_MEM } else { 0 },
            "gpu_reclaimed_before_lake": !kmem::is_gpu_staging_active(),
            "gpu_sem": b.gpu_sem_report,
            "skipped_stages": b.ckpt.skipped_stages,
            "bin_sigs_probe_ms": b.env.probe.get("bin_sigs_probe_ms").cloned().unwrap_or(Value::Null),
        });
        let path = p(b, "build_stages.json");
        write_status_atomic(&path, &indent1(&v))
    };
    let mut current: Option<&str> = None;
    let mut idx = 0usize;
    while idx < STAGES.len() {
        let (name, f) = STAGES[idx];
        // emit(6), tables(7), sem(8) 은 입력·출력이 분리되어 있으므로 조건이 맞으면 3-way DAG 병렬 실행한다.
        if name == "emit" && can_dag_parallel(b) && !stage_ckpt::any_emit_tables_sem_may_skip(b) {
            if let Err(x) = stage_ckpt::prepare_before_stage_exec(b, "emit") {
                res = Err(format!("[emit] {x}"));
                break;
            }
            current = Some("emit+tables+sem");
            if let Err(x) = save(b, &stopped, &mem, current, false) {
                res = Err(format!("[status] {x}"));
                break;
            }
            let tmp_root = match b.tmp() {
                Ok(t) => t,
                Err(x) => { res = Err(format!("[sem] {x}")); break; }
            };
            if !b.a.no_lean {
                if let Err(x) = fs::create_dir_all(Path::new(&b.a.out).join("lean").join("KLawC")) {
                    res = Err(format!("[emit] mkdir KLawC: {x}"));
                    break;
                }
            }
            let smp = kmem::Sampler::start();
            let b_ref: &Build = b;
            let (r_emit, r_tables, r_sem) = std::thread::scope(|sc| {
                let h_emit = sc.spawn(|| {
                    let t0 = Instant::now();
                    let r = stage_emit_inner(b_ref);
                    (r, (t0.elapsed().as_secs_f64() * 1000.0).round() / 1000.0)
                });
                let h_tables = sc.spawn(|| {
                    let t0 = Instant::now();
                    let r = stage_tables_inner(b_ref);
                    (r, (t0.elapsed().as_secs_f64() * 1000.0).round() / 1000.0)
                });
                let t0_sem = Instant::now();
                let rs = stage_sem_inner(b_ref, &tmp_root);
                let s_sem = (t0_sem.elapsed().as_secs_f64() * 1000.0).round() / 1000.0;
                (
                    h_emit.join().unwrap_or_else(|_| (Err("emit thread panicked".into()), 0.0)),
                    h_tables.join().unwrap_or_else(|_| (Err("tables thread panicked".into()), 0.0)),
                    (rs, s_sem),
                )
            });
            let peak = smp.finish();
            let snap = kmem::snapshot();
            let mut m = snap;
            m.extend(peak);
            let m_val = Value::Object(m);

            let ((e_res, e_sec), (t_res, t_sec), (s_res, s_sec)) = (r_emit, r_tables, r_sem);
            match (e_res, t_res, s_res) {
                (Ok((emods, elogs, emit_ran)), Ok((tmods, tlogs)), Ok((sout, slogs))) => {
                    let emods_ckpt = emods.clone();
                    let tmods_ckpt = tmods.clone();
                    b.emit_ran = emit_ran;
                    b.mods = emods;
                    b.mods.extend(tmods);
                    if let Some(so) = sout {
                        b.penalty = Some(so.penalty);
                        b.typing_path = Some(so.typing_path);
                        b.rep = Some(so.rep);
                        b.gpu_sem_report = so.gpu_report;
                    }
                    // BLK-8: 단계 완료 즉시 매니페스트를 원자적으로 flush 해 중단 후 재개 시 완료 단계를 재사용한다.
                    if let Err(x) = stage_ckpt::record_stage_after_exec(b, "emit", &emods_ckpt)
                        .and_then(|_| stage_ckpt::record_stage_after_exec(b, "tables", &tmods_ckpt))
                        .and_then(|_| stage_ckpt::record_stage_after_exec(b, "sem", &[]))
                        .and_then(|_| flush_manifest_after_stage(b))
                    {
                        res = Err(format!("[ckpt] {x}"));
                        break;
                    }
                    for ln in elogs.into_iter().chain(tlogs).chain(slogs) {
                        println!("{ln}");
                    }
                    for (sn, ss) in [("emit", e_sec), ("tables", t_sec), ("sem", s_sec)] {
                        b.timings.push((sn.to_string(), ss));
                        mem.insert(sn.to_string(), m_val.clone());
                    }
                    current = None;
                    idx += 3;
                    continue;
                }
                (re, rt, rs) => {
                    res = Err(record_dag_3way_partial_completions(
                        b, &mut mem, &m_val, re, e_sec, rt, t_sec, rs, s_sec,
                    ));
                    break;
                }
            }
        }
        match stage_ckpt::try_skip_stage(b, name) {
            Ok(true) => {
                b.timings.push((name.to_string(), 0.0));
                mem.insert(name.to_string(), Value::Null);
                idx += 1;
                continue;
            }
            Ok(false) => {}
            Err(x) => {
                res = Err(format!("[{name}] {x}"));
                break;
            }
        }
        if let Err(x) = stage_ckpt::prepare_before_stage_exec(b, name) {
            res = Err(format!("[{name}] {x}"));
            break;
        }
        current = Some(name);
        if let Err(x) = save(b, &stopped, &mem, Some(name), false) {
            res = Err(format!("[status] {x}"));
            break;
        }
        let mods_before = b.mods.len();
        let t0 = Instant::now();
        let smp = kmem::Sampler::start();
        let r = f(b);
        let peak = smp.finish();
        match r {
            Ok(stop) => {
                let secs = (t0.elapsed().as_secs_f64() * 1000.0).round() / 1000.0;
                b.timings.push((name.to_string(), secs));
                let mut m = kmem::snapshot();
                m.extend(peak);
                mem.insert(name.to_string(), Value::Object(m));
                current = None;
                if stop {
                    stopped = Some(name.to_string());
                    break;
                }
                let added_mods = if b.mods.len() >= mods_before {
                    b.mods[mods_before..].to_vec()
                } else {
                    b.mods.clone()
                };
                if let Err(x) = stage_ckpt::record_stage_after_exec(b, name, &added_mods)
                    .and_then(|_| flush_manifest_after_stage(b))
                {
                    res = Err(format!("[{name}:ckpt] {x}"));
                    break;
                }
            }
            Err(x) => {
                res = Err(format!("[{name}] {x}"));
                break;
            }
        }
        idx += 1;
    }
    if res.is_ok() && stopped.is_none() {
        if let Err(x) = stage_ckpt::flush_manifest(b) {
            if env_flag("KLAW_STRICT_STAGE_CKPT", false) {
                res = Err(format!("[ckpt:manifest] {x}"));
            } else {
                eprintln!("[주의] stage_ckpt/manifest.json 기록 실패: {x}");
            }
        }
    }
    if let Some(t) = b.tmp.take() {
        let _ = remove_dir_all_safe(&t);
    }
    let completed = res.is_ok() && (stopped.is_some() || b.timings.len() == STAGES.len());
    if let Err(x) = save(b, &stopped, &mem, current, completed) {
        res = match res {
            Ok(()) => Err(format!("[status] {x}")),
            Err(old) => Err(format!("{old}; [status] {x}")),
        };
    }
    res.map(|_| stopped)
}

const BUILD_SRC_HASH: &str = env!("KLAW_BUILD_SRC_HASH");
const BUILD_GIT_HEAD: &str = env!("KLAW_BUILD_GIT_HEAD");

/// Lean 검증(lake) 작업은 `--lake` 와 Lean 켜짐(`--no-lean` 아님, 문서 종류 기본값 포함)이 모두 참일 때만 만든다 (#865).
fn lake_task_enabled(lake: bool, no_lean_kind: bool) -> bool {
    lake && !no_lean_kind
}

const DEFAULT_ORDIN_SHARD_MAX: usize = 45_000;
/// 일반 kdocs 문서군 샤드 상한 하한. 경고 문구와 조건이 이 값을 공유한다 (#876).
const DOC_SHARD_FLOOR: usize = 25_000;

/// 비법령(`kdocs`) 문서군별 `klaw-build full` 자동 샤딩 상한 (#549).
/// - `ordin_shard_max == 0` 이면 샤딩 비활성(`0`).
/// - 역대 연혁 전문을 중복 제거 없이 담는 `eflaw_history` 는 상한 `10,000`,
///   장문 본문·별표 코퍼스(`ttSpecialDecc`, `ordinbyl`, `nlrc`, `prec`)는 상한 `15,000` 으로 세분화하되,
///   사용자가 더 작은 `--ordin-shard-max` 를 지정한 경우 그 값을 존중한다.
/// - 그 외 일반 `kdocs` 문서군은 소규모 `--ordin-shard-max` 에 과분할되지 않도록 하한 `25,000` 을 유지한다.
fn doc_shard_max_for(kind: &str, ordin_shard_max: usize) -> usize {
    if ordin_shard_max == 0 {
        return 0;
    }
    match kind {
        "eflaw_history" => ordin_shard_max.min(10_000),
        "ttSpecialDecc" | "ordinbyl" | "nlrc" | "prec" => ordin_shard_max.min(15_000),
        _ => ordin_shard_max.max(DOC_SHARD_FLOOR),
    }
}

fn find_sub(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    if haystack.len() < needle.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// XML 텍스트의 엔티티(`&amp;`, `&#...;`, `&#x...;` 등)를 푼다 (#865).
fn decode_xml_entities(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut i = 0usize;
    while i < s.len() {
        if s.as_bytes()[i] == b'&' {
            if let Some(rel) = s[i..].find(';') {
                if rel <= 12 {
                    let ent = &s[i + 1..i + rel];
                    let rep: Option<String> = match ent {
                        "amp" => Some("&".into()),
                        "lt" => Some("<".into()),
                        "gt" => Some(">".into()),
                        "quot" => Some("\"".into()),
                        "apos" => Some("'".into()),
                        _ if ent.starts_with("#x") || ent.starts_with("#X") => {
                            u32::from_str_radix(&ent[2..], 16).ok().and_then(char::from_u32).map(|c| c.to_string())
                        }
                        _ if ent.starts_with('#') => {
                            ent[1..].parse::<u32>().ok().and_then(char::from_u32).map(|c| c.to_string())
                        }
                        _ => None,
                    };
                    if let Some(r) = rep {
                        out.push_str(&r);
                        i += rel + 1;
                        continue;
                    }
                }
            }
        }
        let ch = s[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// XML 요소 본문에서 CDATA 구간·주석·일반 엔티티가 섞인 텍스트를 순서대로 푼다 (#865).
fn decode_xml_content(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut i = 0usize;
    while i < raw.len() {
        let rest = &raw[i..];
        if let Some(after_cdata) = rest.strip_prefix("<![CDATA[") {
            if let Some(end) = after_cdata.find("]]>") {
                out.push_str(&after_cdata[..end]);
                i += 9 + end + 3;
            } else {
                out.push_str(after_cdata);
                break;
            }
        } else if let Some(after_comment) = rest.strip_prefix("<!--") {
            if let Some(end) = after_comment.find("-->") {
                i += 4 + end + 3;
            } else {
                break;
            }
        } else {
            let next_cdata = rest.find("<![CDATA[").unwrap_or(rest.len());
            let next_comment = rest.find("<!--").unwrap_or(rest.len());
            let cut = next_cdata.min(next_comment);
            out.push_str(&decode_xml_entities(&rest[..cut]));
            i += cut;
        }
    }
    out
}

/// 자치법규 XML 에서 `<지자체기관명>` 값을 읽는다 (#865).
/// 앞 4096바이트만 보지 않고 파일을 훑어 주석·바깥 CDATA·자체닫힘 태그·속성·엔티티·CDATA 를 처리한다.
fn extract_region(path: &str) -> String {
    const OPEN: &str = "<지자체기관명";
    const CLOSE: &str = "</지자체기관명";
    let Ok(f) = File::open(path) else { return "_other".into() };
    let mut rd = BufReader::with_capacity(64 * 1024, f);
    let (open, close) = (OPEN.as_bytes(), CLOSE.as_bytes());
    let mut window: Vec<u8> = Vec::new();
    let mut content: Vec<u8> = Vec::new();
    // 0: 여는 태그 찾기, 1: 여는 태그 끝 '>' 찾기, 2: 닫는 태그까지 내용 모으기,
    // 3: 바깥 XML 주석('-->') 건너뛰기, 4: 바깥 CDATA(']]>') 건너뛰기, 5: 안쪽 CDATA(']]>') 모으기,
    // 6: 안쪽 XML 주석('-->') 모으기 (주석이 닫는 태그를 품어도 본문이 잘리지 않게, #876)
    let mut state: u8 = 0;
    let mut quote: Option<u8> = None;
    let mut last_non_ws: Option<u8> = None;
    let mut attr_bytes: usize = 0;
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = match rd.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(_) => return "_other".into(),
        };
        window.extend_from_slice(&buf[..n]);
        loop {
            match state {
                0 => {
                    let p_comment = find_sub(&window, b"<!--");
                    let p_cdata = find_sub(&window, b"<![CDATA[");
                    let p_open = find_sub(&window, open);
                    let earliest = [
                        p_comment.map(|idx| (idx, 3u8)),
                        p_cdata.map(|idx| (idx, 4u8)),
                        p_open.map(|idx| (idx, 1u8)),
                    ]
                    .into_iter()
                    .flatten()
                    .min_by_key(|(idx, _)| *idx);
                    match earliest {
                        Some((abs, 3)) => {
                            window.drain(..abs + 4);
                            state = 3;
                            continue;
                        }
                        Some((abs, 4)) => {
                            window.drain(..abs + 9);
                            state = 4;
                            continue;
                        }
                        Some((abs, _)) => {
                            let after = abs + open.len();
                            if after >= window.len() {
                                if abs > 0 {
                                    window.drain(..abs);
                                }
                                break;
                            }
                            let c = window[after];
                            if c == b'>' || c == b'/' || c.is_ascii_whitespace() {
                                window.drain(..after);
                                state = 1;
                                quote = None;
                                last_non_ws = None;
                                attr_bytes = 0;
                                continue;
                            }
                            window.drain(..abs + 1);
                            continue;
                        }
                        None => {
                            let keep = open.len().max(9).saturating_sub(1);
                            if window.len() > keep {
                                let cut = window.len() - keep;
                                window.drain(..cut);
                            }
                            break;
                        }
                    }
                }
                1 => {
                    let mut i = 0usize;
                    let mut action: u8 = 0; // 0: 더 읽기, 1: 닫힘 '>', 2: 깨진 '<'
                    let mut pos = 0usize;
                    while i < window.len() {
                        let c = window[i];
                        match quote {
                            Some(q) => {
                                if c == q {
                                    quote = None;
                                    last_non_ws = Some(c);
                                }
                            }
                            None => {
                                if c == b'"' || c == b'\'' {
                                    quote = Some(c);
                                    last_non_ws = Some(c);
                                } else if c == b'>' {
                                    action = 1;
                                    pos = i;
                                    break;
                                } else if c == b'<' {
                                    action = 2;
                                    pos = i;
                                    break;
                                } else if !c.is_ascii_whitespace() {
                                    last_non_ws = Some(c);
                                }
                            }
                        }
                        i += 1;
                    }
                    if action == 1 {
                        let self_closing = last_non_ws == Some(b'/');
                        window.drain(..pos + 1);
                        if self_closing {
                            // `<지자체기관명/>` 등 자체닫힘 태그는 빈 값이므로 다음 태그를 계속 찾는다 (#865).
                            state = 0;
                        } else {
                            content.clear();
                            state = 2;
                        }
                        continue;
                    }
                    if action == 2 {
                        window.drain(..pos);
                        state = 0;
                        continue;
                    }
                    attr_bytes = attr_bytes.saturating_add(window.len());
                    if attr_bytes > (1 << 20) {
                        return "_other".into();
                    }
                    window.clear();
                    break;
                }
                3 => {
                    if let Some(rel) = find_sub(&window, b"-->") {
                        window.drain(..rel + 3);
                        state = 0;
                        continue;
                    }
                    if window.len() > 2 {
                        let cut = window.len() - 2;
                        window.drain(..cut);
                    }
                    break;
                }
                4 => {
                    if let Some(rel) = find_sub(&window, b"]]>") {
                        window.drain(..rel + 3);
                        state = 0;
                        continue;
                    }
                    if window.len() > 2 {
                        let cut = window.len() - 2;
                        window.drain(..cut);
                    }
                    break;
                }
                5 => {
                    if let Some(rel) = find_sub(&window, b"]]>") {
                        content.extend_from_slice(&window[..rel + 3]);
                        if content.len() > (1 << 20) {
                            return "_other".into();
                        }
                        window.drain(..rel + 3);
                        state = 2;
                        continue;
                    }
                    if window.len() > 2 {
                        let cut = window.len() - 2;
                        content.extend_from_slice(&window[..cut]);
                        if content.len() > (1 << 20) {
                            return "_other".into();
                        }
                        window.drain(..cut);
                    }
                    break;
                }
                6 => {
                    if let Some(rel) = find_sub(&window, b"-->") {
                        content.extend_from_slice(&window[..rel + 3]);
                        if content.len() > (1 << 20) {
                            return "_other".into();
                        }
                        window.drain(..rel + 3);
                        state = 2;
                        continue;
                    }
                    if window.len() > 2 {
                        let cut = window.len() - 2;
                        content.extend_from_slice(&window[..cut]);
                        if content.len() > (1 << 20) {
                            return "_other".into();
                        }
                        window.drain(..cut);
                    }
                    break;
                }
                _ => {
                    let p_cdata = find_sub(&window, b"<![CDATA[");
                    let p_comment = find_sub(&window, b"<!--");
                    let p_close = find_sub(&window, close);
                    if let Some(c_pos) = p_comment.filter(|&cp| {
                        p_close.map_or(true, |cl| cp < cl) && p_cdata.map_or(true, |cd| cp < cd)
                    }) {
                        content.extend_from_slice(&window[..c_pos + 4]);
                        if content.len() > (1 << 20) {
                            return "_other".into();
                        }
                        window.drain(..c_pos + 4);
                        state = 6;
                        continue;
                    }
                    if let Some(c_pos) = p_cdata.filter(|&cp| p_close.map_or(true, |cl| cp < cl)) {
                        content.extend_from_slice(&window[..c_pos + 9]);
                        if content.len() > (1 << 20) {
                            return "_other".into();
                        }
                        window.drain(..c_pos + 9);
                        state = 5;
                        continue;
                    }
                    if let Some(abs) = p_close {
                        let after = abs + close.len();
                        let mut j = after;
                        while j < window.len() && window[j].is_ascii_whitespace() {
                            j += 1;
                        }
                        if j >= window.len() {
                            if abs > 0 {
                                content.extend_from_slice(&window[..abs]);
                                if content.len() > (1 << 20) {
                                    return "_other".into();
                                }
                                window.drain(..abs);
                            }
                            break;
                        }
                        if window[j] == b'>' {
                            content.extend_from_slice(&window[..abs]);
                            let raw = String::from_utf8_lossy(&content);
                            let inner = decode_xml_content(raw.trim()).trim().to_string();
                            if !inner.is_empty() {
                                return inner;
                            }
                            window.drain(..j + 1);
                            content.clear();
                            state = 0;
                            continue;
                        }
                        content.extend_from_slice(&window[..abs + 1]);
                        if content.len() > (1 << 20) {
                            return "_other".into();
                        }
                        window.drain(..abs + 1);
                        continue;
                    }
                    let keep = close.len().max(9).saturating_sub(1);
                    if window.len() > keep {
                        let cut = window.len() - keep;
                        content.extend_from_slice(&window[..cut]);
                        if content.len() > (1 << 20) {
                            return "_other".into();
                        }
                        window.drain(..cut);
                    }
                    break;
                }
            }
        }
    }
    "_other".into()
}

/// 자치법규 XML 목록을 지자체(<지자체기관명>) 단위로 묶어 크기가 고른 샤드 묶음들로 나눈다.
/// 단일 지자체(또는 `_other`)가 `max_files` 를 초과하면 `max_files` 크기의 청크로 분할해 균형 배치한다.
/// 상한 `max_files` 를 넘지 않으면서 남는 공간이 가장 작은 빈(best-fit)에 넣고,
/// 없으면 새 빈을 만든다 (#865, #876).
fn pack_region_shards(files_with_region: Vec<(String, String)>, max_files: usize) -> Vec<Vec<String>> {
    if files_with_region.is_empty() {
        return Vec::new();
    }
    if max_files == 0 || files_with_region.len() <= max_files {
        let mut only: Vec<String> = files_with_region.into_iter().map(|(f, _)| f).collect();
        only.sort();
        return vec![only];
    }
    let mut by_reg: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (f, reg) in files_with_region {
        by_reg.entry(reg).or_default().push(f);
    }
    let mut groups: Vec<(String, Vec<String>)> = Vec::new();
    for (reg, mut files) in by_reg {
        files.sort();
        if files.len() > max_files {
            for (ci, chunk) in files.chunks(max_files).enumerate() {
                groups.push((format!("{reg}#{ci:02}"), chunk.to_vec()));
            }
        } else {
            groups.push((reg, files));
        }
    }
    groups.sort_by(|a, b| b.1.len().cmp(&a.1.len()).then_with(|| a.0.cmp(&b.0)));

    let mut bins: Vec<Vec<String>> = Vec::new();
    for (_reg, files) in groups {
        let mut best: Option<usize> = None;
        for (idx, b) in bins.iter().enumerate() {
            if b.len() + files.len() <= max_files {
                if best.map_or(true, |bi| b.len() > bins[bi].len()) {
                    best = Some(idx);
                }
            }
        }
        match best {
            Some(idx) => bins[idx].extend(files),
            None => bins.push(files),
        }
    }
    for b in &mut bins {
        b.sort();
    }
    bins
}

fn link_shard_xml(src: &Path, dst: &Path) -> R<()> {
    let abs_src = fs::canonicalize(src)
        .or_else(|_| {
            std::env::current_dir().map(|cwd| {
                if src.is_absolute() {
                    src.to_path_buf()
                } else {
                    cwd.join(src)
                }
            })
        })
        .map_err(e("resolve shard xml"))?;
    if !abs_src.is_file() {
        return Err(format!("shard source xml missing: {}", abs_src.display()));
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&abs_src, dst).map_err(e("symlink shard xml"))
    }
    #[cfg(not(unix))]
    {
        fs::hard_link(&abs_src, dst)
            .or_else(|_| fs::copy(&abs_src, dst).map(|_| ()))
            .map_err(e("link shard xml"))
    }
}

fn materialize_shard_dirs(bins: &[Vec<String>], shards_root: &Path) -> R<Vec<PathBuf>> {
    if shards_root.exists() {
        remove_dir_all_safe(shards_root).map_err(e("clean shards root"))?;
    }
    fs::create_dir_all(shards_root).map_err(e("mkdir shards root"))?;
    let mut dirs = Vec::with_capacity(bins.len());
    for (idx, files) in bins.iter().enumerate() {
        let d = shards_root.join(format!("p{idx:02}"));
        fs::create_dir_all(&d).map_err(e("mkdir shard"))?;
        let mut used: HashSet<String> = HashSet::new();
        for (_fi, f) in files.iter().enumerate() {
            let src = Path::new(f);
            let base = src.file_name().and_then(|s| s.to_str()).unwrap_or("doc.xml");
            // 대체 이름이 이미 쓰인 이름과 다시 충돌하지 않을 때까지 만들고,
            // 앞자리 MST(`file_stem().split('_').next()`)와 확장자를 보존하며 대소문자 비구분 충돌도 피한다 (#865).
            let (stem, ext_dot) = match base.rsplit_once('.') {
                Some((s, ext)) if !s.is_empty() => (s, format!(".{ext}")),
                _ => (base, String::new()),
            };
            let mut dst_name = base.to_string();
            let mut n = 1usize;
            while used.contains(&dst_name.to_ascii_lowercase()) {
                dst_name = format!("{stem}__dup{n}{ext_dot}");
                n += 1;
            }
            used.insert(dst_name.to_ascii_lowercase());
            link_shard_xml(src, &d.join(dst_name))?;
        }
        dirs.push(d);
    }
    Ok(dirs)
}

type EditionRank = (bool, bool, String, String, u64, String);

fn dedup_key_parts(id: &str, kind: &str) -> String {
    let kind = kind.trim();
    if kind.is_empty() {
        id.to_string()
    } else {
        format!("{kind}:{id}")
    }
}

fn dedup_key(law: &Value) -> String {
    let id = id_str(&law["id"]);
    let kind = law.get("kind").and_then(|x| x.as_str()).unwrap_or("");
    dedup_key_parts(&id, kind)
}

/// `school`·`public`·`pi` 는 개정판마다 다른 `<행정규칙ID>`가 부여되므로 `(doc, norm(org), norm(name))` 기준으로 최신 발령본을 고른다 (#495).
fn edition_dedup_key_parts(
    raw_id: &str,
    kind: &str,
    doc: &str,
    org: &str,
    name: &str,
    is_raw: bool,
) -> String {
    let trimmed_doc = doc.trim();
    if is_raw && matches!(trimmed_doc, "school" | "public" | "pi") {
        let o = klaw_xml::py::norm(org);
        let n = klaw_xml::py::norm(name);
        if !o.is_empty() && !n.is_empty() {
            return format!("org_name:{trimmed_doc}:{o}:{n}");
        }
    }
    dedup_key_parts(raw_id, kind)
}

fn edition_dedup_key(law: &Value, fallback_doc: &str, is_raw: bool) -> String {
    let id = id_str(&law["id"]);
    let kind = law.get("kind").and_then(|x| x.as_str()).unwrap_or("");
    let doc = law
        .get("doc")
        .and_then(|x| x.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback_doc);
    let org = law.get("org").and_then(|x| x.as_str()).unwrap_or("");
    let name = law.get("name").and_then(|x| x.as_str()).unwrap_or("");
    edition_dedup_key_parts(&id, kind, doc, org, name, is_raw)
}

/// 동일 `raw_id` 에 서로 다른 `kind` 가 충돌할 때 기본 `id` 유지 우선순위 (#410).
/// 0: 헌법·법률, 1: 대통령령·총리령·부령·헌법기관 규칙, 2: 행정규칙·자치법규·기타.
fn kind_priority(kind: &str) -> u8 {
    let k = kind.trim();
    if matches!(k, "헌법" | "법률") {
        0
    } else if k == "대통령령"
        || k.ends_with("총리령")
        || k.ends_with("부령")
        || matches!(
            k,
            "국회규칙" | "대법원규칙" | "헌법재판소규칙" | "중앙선거관리위원회규칙" | "감사원규칙"
        )
    {
        1
    } else {
        2
    }
}

fn disambiguated_id_with_len(raw_id: &str, kind: &str, hex_len: usize) -> String {
    let k = kind.trim();
    if k.is_empty() {
        return format!("{raw_id}_kempty");
    }
    let digest = Sha256::digest(k.as_bytes());
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    let take = hex_len.min(hex.len());
    format!("{raw_id}_k{}", &hex[..take])
}

/// `raw_id` 별 공존 `kind` 집합으로부터 충돌 해결 맵(`dedup_key -> canonical_id`)을 결정적으로 생성한다 (#410).
/// 단일 `kind` 만 존재하면 비워 두어 기존 ID·캐시 호환성을 100% 유지한다.
fn canonical_id_map(kinds_by_raw_id: &BTreeMap<String, BTreeSet<String>>) -> HashMap<String, String> {
    let mut used_ids: HashSet<String> = kinds_by_raw_id.keys().cloned().collect();
    let mut remap: HashMap<String, String> = HashMap::new();
    for (raw_id, kinds) in kinds_by_raw_id {
        if kinds.len() <= 1 {
            continue;
        }
        let min_prio = kinds.iter().map(|k| kind_priority(k)).min().unwrap_or(2);
        let min_count = kinds.iter().filter(|k| kind_priority(k) == min_prio).count();
        let winner = if min_prio < 2 && min_count == 1 {
            kinds.iter().find(|k| kind_priority(k) == min_prio).map(|k| k.as_str())
        } else {
            None
        };
        for kind in kinds {
            if winner == Some(kind.as_str()) {
                continue;
            }
            let dkey = dedup_key_parts(raw_id, kind);
            let mut assigned = None;
            for hlen in [8usize, 12, 16, 64] {
                let cand = disambiguated_id_with_len(raw_id, kind, hlen);
                if used_ids.insert(cand.clone()) {
                    assigned = Some(cand);
                    break;
                }
                if kind.trim().is_empty() {
                    break;
                }
            }
            let final_id = assigned.unwrap_or_else(|| {
                let base = disambiguated_id_with_len(raw_id, kind, 8);
                let mut n = 2usize;
                loop {
                    let cand = format!("{base}_{n}");
                    if used_ids.insert(cand.clone()) {
                        return cand;
                    }
                    n += 1;
                }
            });
            remap.insert(dkey, final_id);
        }
    }
    remap
}

#[cfg(test)]
fn edition_rank_parts(
    is_raw: bool,
    eff_raw: &str,
    prom: Option<&[i64]>,
    file: &str,
    basis_date: &str,
) -> EditionRank {
    let prom8 = prom.map(prom8_from_array).unwrap_or_default();
    edition_rank_parts_prom(is_raw, eff_raw, &prom8, file, basis_date)
}

/// 판본 공포일 [연, 월, 일]을 달력 검증해 `YYYYMMDD` 로. 무효면 빈 문자열 (#865/#843).
fn prom8_from_array(a: &[i64]) -> String {
    if a.len() == 3 && (0..=9999).contains(&a[0]) && (1..=12).contains(&a[1]) && (1..=31).contains(&a[2]) {
        let s = format!("{:04}{:02}{:02}", a[0], a[1], a[2]);
        if valid_ymd(&s) {
            return s;
        }
    }
    String::new()
}

fn edition_rank_parts_prom(
    is_raw: bool,
    eff_raw: &str,
    prom: &str,
    file: &str,
    basis_date: &str,
) -> EditionRank {
    let eff_digits = ascii_digits(eff_raw);
    let eff_valid = eff_digits.len() == 8 && valid_ymd(&eff_digits);
    // 부분·무효 시행일은 시행 중으로 단정하지 않고 순위 키도 비워, 정상 판본보다 앞서지 못하게 한다 (#865).
    let eff = if eff_valid { eff_digits } else { String::new() };
    let basis_ok = basis_date.len() == 8 && valid_ymd(basis_date);
    // 무효 기준일은 전부 시행 중으로 단정하지 않는다. 빈 기준일만 기준 없음으로 본다 (#876).
    let in_effect = eff_valid && (basis_date.is_empty() || (basis_ok && eff.as_str() <= basis_date));
    // 공포일은 기본정보에서 따로 온 `prom_date`(YYYYMMDD)를 먼저 쓴다. 옛 데이터는 `eff_clause.prom` 으로 되돌아간다 (#843).
    let pd = ascii_digits(prom);
    let prom_s = if pd.len() == 8 && valid_ymd(&pd) { pd } else { String::new() };
    let mst = Path::new(file)
        .file_stem()
        .and_then(|s| s.to_str())
        .and_then(|s| s.split('_').next())
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0);
    (is_raw, in_effect, eff, prom_s, mst, file.to_string())
}

/// 판본 공포일 문자열(YYYYMMDD). `prom_date` 가 없으면 옛 데이터의 `eff_clause.prom` [연, 월, 일]을 쓴다 (#843).
fn prom8_from_parts(prom_date: Option<&str>, prom: Option<&[i64]>) -> String {
    if let Some(s) = prom_date {
        let d = ascii_digits(s);
        if d.len() == 8 && valid_ymd(&d) {
            return d;
        }
    }
    prom.map(prom8_from_array).unwrap_or_default()
}

fn edition_rank(law: &Value, file: &str, is_raw: bool, basis_date: &str) -> EditionRank {
    let eff_raw = law.get("effective").and_then(|x| x.as_str()).unwrap_or("");
    let prom_date = law.get("prom_date").and_then(|x| x.as_str());
    let prom: Option<Vec<i64>> = law
        .get("eff_clause")
        .and_then(|ec| ec.get("prom"))
        .and_then(|p| p.as_array())
        .and_then(|a| a.iter().map(|v| v.as_i64()).collect());
    let prom8 = prom8_from_parts(prom_date, prom.as_deref());
    edition_rank_parts_prom(is_raw, eff_raw, &prom8, file, basis_date)
}

/// `expiry.targets` 모양을 검사하고, 기준일(`YYYYMMDD`)이 있으면 기한이 지난 대상을 `expired` 로 표시한다 (#214, #843).
/// 리스트 모양은 기준일 유무와 상관없이 검증한다: 배열 아님·원소 비객체·`expires` 없음/비배열을 조용히 빈 결과로 접지 않는다.
fn mark_expired(law: &mut Value, date: &str) -> R<()> {
    let Some(exp) = law.get("expiry") else { return Ok(()) };
    if exp.is_null() {
        return Ok(());
    }
    let eobj = exp.as_object().ok_or_else(|| format!("expiry 가 객체가 아니다: {exp}"))?;
    let targets = match eobj.get("targets") {
        Some(Value::Array(a)) => a,
        None => return Err("expiry.targets 가 없다".into()),
        Some(Value::Null) => return Err("expiry.targets 가 null 이다(목록이어야 한다)".into()),
        Some(other) => return Err(format!("expiry.targets 가 목록이 아니다: {other}")),
    };
    let basis = if date.len() == 8 {
        match (date[0..4].parse::<i64>(), date[4..6].parse::<i64>(), date[6..8].parse::<i64>()) {
            (Ok(y), Ok(m), Ok(d)) => Some((y, m, d)),
            _ => None,
        }
    } else {
        None
    };
    let mut rows: Vec<Value> = Vec::new();
    let mut any_passed = false;
    for t in targets {
        let tobj = t.as_object().ok_or_else(|| format!("expiry.targets 항목이 객체가 아니다: {t}"))?;
        let ea = tobj.get("expires").and_then(|x| x.as_array()).ok_or("expiry.expires 가 없다")?;
        if ea.len() != 3 {
            return Err("expiry.expires 길이는 3 이어야 한다".into());
        }
        let (Some(ey), Some(em), Some(ed)) = (ea[0].as_i64(), ea[1].as_i64(), ea[2].as_i64()) else {
            return Err("expiry.expires 가 정수 날짜가 아니다".into());
        };
        // 정수 모양만이 아니라 실제 달력 날짜인지도 본다([2024, 2, 30] 등 거부).
        if !(1..=9999).contains(&ey)
            || !(1..=12).contains(&em)
            || !(1..=31).contains(&ed)
            || !valid_ymd(&format!("{ey:04}{em:02}{ed:02}"))
        {
            return Err(format!("expiry.expires 가 실제 날짜가 아니다: [{ey}, {em}, {ed}]"));
        }
        if let Some(basis) = basis {
            let passed = (ey, em, ed) < basis;
            if passed {
                any_passed = true;
            }
            rows.push(json!([
                t.get("art").cloned().unwrap_or(json!(0)),
                t.get("para").cloned().unwrap_or(json!(0)),
                t.get("item").cloned().unwrap_or(json!(0)),
                [ey, em, ed],
                passed
            ]));
        }
    }
    if any_passed {
        law.as_object_mut().unwrap().insert("expired".into(), Value::Array(rows));
    }
    Ok(())
}

fn round4_val(x: f64) -> Value {
    let s = format!("{x:.4}");
    let y: f64 = s.parse().unwrap_or(0.0);
    serde_json::Number::from_f64(y).map(Value::Number).unwrap_or_else(|| json!(0))
}

fn checked_add_i64(a: i64, b: i64, what: &str) -> R<i64> {
    a.checked_add(b)
        .ok_or_else(|| format!("샤드 병합 정수 덧셈 오버플로 ({what}): {a} + {b}"))
}

fn nonneg_from_num(n: &serde_json::Number, what: &str) -> R<i64> {
    let v = n
        .as_i64()
        .ok_or_else(|| format!("샤드 병합 값이 정수가 아닙니다 ({what}): {n}"))?;
    if v < 0 {
        return Err(format!("샤드 병합 값이 음수입니다 ({what}): {v}"));
    }
    Ok(v)
}

fn as_nonneg_i64(v: &Value, what: &str) -> R<i64> {
    match v {
        Value::Number(n) => nonneg_from_num(n, what),
        other => Err(format!("샤드 병합 값이 정수가 아닙니다 ({what}): {other}")),
    }
}


/// 병합 대상 값 안의 모든 숫자가 개수·비율로 읽을 수 있는 범위인지 검사한다 (#865 리뷰).
/// 음수·i64 초과 u64(f64 합산 정밀도 손실)·비유한 실수는 어느 샤드에 있든 오류다.
/// 첫 샤드 전용 필드나 단일 샤드 병합도 이 검사를 거쳐야 침묵 통과가 없다.
fn validate_generic_numbers(v: &Value, path: &str) -> R<()> {
    match v {
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                if i < 0 {
                    return Err(format!("샤드 병합 수치가 음수입니다 ({path}): {n}"));
                }
            } else if n.as_u64().is_some() {
                return Err(format!("샤드 병합 수치가 i64 범위를 넘습니다 ({path}): {n}"));
            } else if let Some(f) = n.as_f64() {
                if !f.is_finite() || f < 0.0 {
                    return Err(format!("샤드 병합 실수가 유효하지 않습니다 ({path}): {n}"));
                }
            } else {
                return Err(format!("샤드 병합 수치를 읽을 수 없습니다 ({path}): {n}"));
            }
            Ok(())
        }
        Value::Object(m) => {
            for (k, x) in m {
                validate_generic_numbers(x, &format!("{path}.{k}"))?;
            }
            Ok(())
        }
        Value::Array(a) => {
            for (i, x) in a.iter().enumerate() {
                validate_generic_numbers(x, &format!("{path}[{i}]"))?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

fn validate_count_map(v: &Value, path: &str) -> R<()> {
    let m = v
        .as_object()
        .ok_or_else(|| format!("{path} 가 객체가 아닙니다: {v}"))?;
    for (k, x) in m {
        as_nonneg_i64(x, &format!("{path}.{k}"))?;
    }
    Ok(())
}

/// 샤드 summary 한 벌의 꼴 검사. 병합 전에 전 샤드에 적용해 첫 샤드·단일 샤드
/// 전용 필드도 검증 없이 병합본으로 넘어가지 않게 한다 (#865 리뷰).
fn validate_summary_shard(obj: &Map<String, Value>, shard: &str) -> R<()> {
    let at = |k: &str| format!("샤드 {shard} summary.{k}");
    validate_generic_numbers(&Value::Object(obj.clone()), &format!("샤드 {shard} summary"))?;
    as_nonneg_i64(
        obj.get("laws").ok_or_else(|| format!("{} 가 없습니다", at("laws")))?,
        &at("laws"),
    )?;
    for k in [
        "context_laws",
        "refs",
        "future_articles_skipped",
        "roundtrip_checked",
        "roundtrip_ok",
        "treaty_faults",
        "faults_total",
        "refs_external",
        "refs_fault",
        "refs_unverifiable",
        "refs_ambig",
        "junyong",
        "check_faults",
        "detc_seen",
        "detc_faults",
        "detc_unreadable",
        "detc_skipped",
        "junyong_edges",
        "parse_failed_count",
        "duplicate_skipped_count",
        "superseded_skipped_count",
    ] {
        if let Some(v) = obj.get(k) {
            as_nonneg_i64(v, &at(k))?;
        }
    }
    if let Some(v) = obj.get("refs_ok") {
        if !v.is_null() {
            as_nonneg_i64(v, &at("refs_ok"))?;
        }
    }
    for k in ["parse_failed", "duplicate_skipped", "superseded_skipped"] {
        if let Some(v) = obj.get(k) {
            let a = v
                .as_array()
                .ok_or_else(|| format!("{} 가 목록이 아닙니다: {v}", at(k)))?;
            for x in a {
                if !x.is_string() {
                    return Err(format!("{} 원소가 문자열이 아닙니다: {x}", at(k)));
                }
            }
        }
        let exact_key = format!("{k}_count_exact");
        if let Some(v) = obj.get(&exact_key) {
            if !v.is_boolean() {
                return Err(format!("{} 가 불리언이 아닙니다: {v}", at(&exact_key)));
            }
        }
    }
    for k in ["law_articles", "treaties", "doc_stats"] {
        if let Some(v) = obj.get(k) {
            validate_count_map(v, &at(k))?;
        }
    }
    if let Some(v) = obj.get("faults") {
        if v.is_object() {
            validate_count_map(v, &at("faults"))?;
        } else {
            as_nonneg_i64(v, &at("faults"))?;
        }
    }
    if let Some(v) = obj.get("expiry") {
        let m = v
            .as_object()
            .ok_or_else(|| format!("{} 가 객체가 아닙니다: {v}", at("expiry")))?;
        for k in ["targets", "unmarked"] {
            if let Some(x) = m.get(k) {
                as_nonneg_i64(x, &format!("{}.{k}", at("expiry")))?;
            }
        }
        if let Some(x) = m.get("skipped") {
            validate_count_map(x, &format!("{}.skipped", at("expiry")))?;
        }
    }
    if let Some(v) = obj.get("doc") {
        if !v.is_string() {
            return Err(format!("{} 가 문자열이 아닙니다: {v}", at("doc")));
        }
    }
    Ok(())
}

/// 샤드 coverage 한 벌의 꼴 검사. 버전·층·스키마 칸은 생산자가 항상 쓰므로
/// 전 샤드에 없으면 검사 통과가 아니라 오류다 (#865 리뷰).
fn validate_coverage_shard(obj: &Map<String, Value>, shard: &str) -> R<()> {
    let at = |k: &str| format!("샤드 {shard} coverage.{k}");
    validate_generic_numbers(&Value::Object(obj.clone()), &format!("샤드 {shard} coverage"))?;
    match obj.get("grammar_version") {
        Some(Value::String(g)) if !g.is_empty() => {}
        other => return Err(format!("{} 가 비어 있지 않은 문자열이 아닙니다: {other:?}", at("grammar_version"))),
    }
    match obj.get("np_layer") {
        Some(Value::Bool(_)) => {}
        other => return Err(format!("{} 가 불리언이 아닙니다: {other:?}", at("np_layer"))),
    }
    as_nonneg_i64(
        obj.get("conflict_group_schema")
            .ok_or_else(|| format!("{} 가 없습니다", at("conflict_group_schema")))?,
        &at("conflict_group_schema"),
    )?;
    let units = as_nonneg_i64(
        obj.get("units").ok_or_else(|| format!("{} 가 없습니다", at("units")))?,
        &at("units"),
    )?;
    let parsed = as_nonneg_i64(
        obj.get("parsed").ok_or_else(|| format!("{} 가 없습니다", at("parsed")))?,
        &at("parsed"),
    )?;
    if parsed > units {
        return Err(format!("{}({parsed})가 {}({units})보다 큽니다", at("parsed"), at("units")));
    }
    if let Some(v) = obj.get("coverage") {
        match v {
            Value::Null => {}
            Value::Number(n) => {
                let f = n.as_f64().unwrap_or(f64::NAN);
                if !(0.0..=1.0).contains(&f) {
                    return Err(format!("{} 가 0..=1 비율이 아닙니다: {n}", at("coverage")));
                }
            }
            other => return Err(format!("{} 가 null/수치가 아닙니다: {other}", at("coverage"))),
        }
    }
    if let Some(v) = obj.get("coverage_defined") {
        if !v.is_boolean() {
            return Err(format!("{} 가 불리언이 아닙니다: {v}", at("coverage_defined")));
        }
    }
    for k in ["by_unit", "by_level"] {
        if let Some(v) = obj.get(k) {
            let gm = v
                .as_object()
                .ok_or_else(|| format!("{} 가 객체가 아닙니다: {v}", at(k)))?;
            for (gk, entry) in gm {
                let em = entry.as_object().ok_or_else(|| {
                    format!("{}.{gk} 가 객체가 아닙니다: {entry}", at(k))
                })?;
                for fk in ["ok", "fail"] {
                    as_nonneg_i64(
                        em.get(fk)
                            .ok_or_else(|| format!("{}.{gk}.{fk} 가 없습니다", at(k)))?,
                        &format!("{}.{gk}.{fk}", at(k)),
                    )?;
                }
            }
        }
    }
    if let Some(v) = obj.get("next_grammar_work") {
        let m = v
            .as_object()
            .ok_or_else(|| format!("{} 가 객체가 아닙니다: {v}", at("next_grammar_work")))?;
        for (gk, sv) in m {
            let sa = sv.as_array().ok_or_else(|| {
                format!("{}.{gk} 가 목록이 아닙니다: {sv}", at("next_grammar_work"))
            })?;
            for pair in sa {
                let a = pair.as_array().filter(|a| a.len() == 2).ok_or_else(|| {
                    format!("{}.{gk} 원소가 쌍이 아닙니다: {pair}", at("next_grammar_work"))
                })?;
                as_nonneg_i64(&a[1], &format!("{}.{gk} 수", at("next_grammar_work")))?;
            }
        }
    }
    if let Some(v) = obj.get("examples") {
        let m = v
            .as_object()
            .ok_or_else(|| format!("{} 가 객체가 아닙니다: {v}", at("examples")))?;
        for (ek, sv) in m {
            if !sv.is_array() {
                return Err(format!("{}.{ek} 가 목록이 아닙니다: {sv}", at("examples")));
            }
        }
    }
    if let Some(v) = obj.get("law_errors") {
        let m = v
            .as_object()
            .ok_or_else(|| format!("{} 가 객체가 아닙니다: {v}", at("law_errors")))?;
        for (ek, sv) in m {
            if !sv.is_string() {
                return Err(format!("{}.{ek} 가 문자열이 아닙니다: {sv}", at("law_errors")));
            }
        }
    }
    Ok(())
}

/// 샤드 병합의 공통 규칙(#845 6절): 숫자는 합산(오버플로 검사), 객체는 재귀,
/// 문자열·불리언·목록은 서로 같아야 하고 다르면 오류로 낸다. 타입이 어긋나도 오류다.
fn merge_generic_value(dst: &mut Value, src: &Value, path: &str) -> R<()> {
    let d_desc = dst.to_string();
    let s_desc = src.to_string();
    match (dst, src) {
        (Value::Number(dn), Value::Number(sn)) => {
            if let (Some(a), Some(b)) = (dn.as_i64(), sn.as_i64()) {
                if a < 0 || b < 0 {
                    return Err(format!("샤드 병합 수치가 음수입니다 ({path}): {dn} vs {sn}"));
                }
                *dn = serde_json::Number::from(checked_add_i64(a, b, path)?);
            } else if dn.as_u64().is_some() || sn.as_u64().is_some() {
                // i64 범위를 넘는 u64 를 f64 로 합치면 정밀도가 조용히 사라진다.
                return Err(format!("샤드 병합 수치가 i64 범위를 넘습니다 ({path}): {dn} vs {sn}"));
            } else if let (Some(a), Some(b)) = (dn.as_f64(), sn.as_f64()) {
                if a < 0.0 || b < 0.0 {
                    return Err(format!("샤드 병합 수치가 음수입니다 ({path}): {dn} vs {sn}"));
                }
                if dn.as_i64().is_some() || sn.as_i64().is_some() {
                    return Err(format!("샤드 병합 수치 타입이 어긋납니다 ({path}): {dn} vs {sn}"));
                }
                let n = serde_json::Number::from_f64(a + b)
                    .ok_or_else(|| format!("샤드 병합 실수 값이 유한하지 않습니다 ({path})"))?;
                *dn = n;
            } else {
                return Err(format!("샤드 병합 수치 타입이 어긋납니다 ({path}): {dn} vs {sn}"));
            }
        }
        (Value::Object(dm), Value::Object(sm)) => {
            for (k, v) in sm {
                match dm.get_mut(k) {
                    Some(d) => merge_generic_value(d, v, &format!("{path}.{k}"))?,
                    None => {
                        validate_generic_numbers(v, &format!("{path}.{k}"))?;
                        dm.insert(k.clone(), v.clone());
                    }
                }
            }
        }
        (Value::String(ds), Value::String(ss)) => {
            if ds != ss {
                return Err(format!("샤드 병합 문자열이 다릅니다 ({path}): '{ds}' vs '{ss}'"));
            }
        }
        (Value::Bool(d), Value::Bool(s)) => {
            if d != s {
                return Err(format!("샤드 병합 불리언이 다릅니다 ({path}): {d} vs {s}"));
            }
        }
        (Value::Null, Value::Null) => {}
        (Value::Array(da), Value::Array(sa)) => {
            if da != sa {
                return Err(format!("샤드 병합 배열이 다릅니다 ({path})"));
            }
        }
        _ => return Err(format!("샤드 병합 타입 불일치 ({path}): {d_desc} vs {s_desc}")),
    }
    Ok(())
}

fn merge_string_map(dst: &mut Map<String, Value>, src: &Map<String, Value>, path: &str) -> R<()> {
    for (k, v) in src {
        let Some(s) = v.as_str() else {
            return Err(format!("{path}.{k} 이 문자열이 아닙니다: {v}"));
        };
        match dst.get(k) {
            Some(Value::String(d)) if d != s => {
                return Err(format!("{path}.{k} 문자열이 샤드마다 다릅니다: '{d}' vs '{s}'"));
            }
            Some(Value::String(_)) => {}
            Some(other) => return Err(format!("{path}.{k} 타입 불일치: {other}")),
            None => {
                dst.insert(k.clone(), v.clone());
            }
        }
    }
    Ok(())
}

fn summary_articles_total(s: &Value) -> i64 {
    if let Some(n) = s.get("articles").and_then(|v| v.as_i64()) {
        return n;
    }
    s.get("law_articles")
        .and_then(|v| v.as_object())
        .map(|m| m.values().filter_map(|v| v.as_i64()).sum())
        .unwrap_or(0)
}

fn merge_summary_object(dst: &mut Map<String, Value>, src: &Map<String, Value>) -> R<()> {
    for (k, v) in src {
        match k.as_str() {
            // 샤드마다 문맥 법령을 함께 세므로 laws·context_laws 는 최대값을 유지해 N배 중복 집계를 막는다.
            "laws" | "context_laws" => {
                let b = as_nonneg_i64(v, k)?;
                match dst.get_mut(k) {
                    Some(dv) => {
                        let a = as_nonneg_i64(dv, k)?;
                        *dv = json!(a.max(b));
                    }
                    None => {
                        dst.insert(k.clone(), v.clone());
                    }
                }
            }
            // law_articles 는 샤드 고유 비문맥 법령 맵이므로 합집합으로 병합한다.
            // 같은 id 의 조문 수가 다르면 어느 쪽이 맞는지 숨기지 않고 오류로 낸다 (#845 6절).
            "law_articles" => {
                let sm = v
                    .as_object()
                    .ok_or_else(|| format!("law_articles 가 객체가 아닙니다: {v}"))?;
                for (lk, lv) in sm {
                    as_nonneg_i64(lv, &format!("law_articles.{lk}"))?;
                }
                match dst.get_mut(k) {
                    Some(Value::Object(dm)) => {
                        for (lk, lv) in sm {
                            match dm.get(lk) {
                                Some(prev) if prev != lv => {
                                    return Err(format!(
                                        "law_articles.{lk} 조문 수가 샤드마다 다릅니다: {prev} vs {lv}"
                                    ));
                                }
                                Some(_) => {}
                                None => {
                                    dm.insert(lk.clone(), lv.clone());
                                }
                            }
                        }
                    }
                    Some(other) => return Err(format!("law_articles 타입 불일치: {other}")),
                    None => {
                        dst.insert(k.clone(), v.clone());
                    }
                }
            }
            "parse_failed" | "duplicate_skipped" | "superseded_skipped" => {
                let sa = v
                    .as_array()
                    .ok_or_else(|| format!("{k} 가 목록이 아닙니다: {v}"))?;
                for x in sa {
                    if !x.is_string() {
                        return Err(format!("{k} 원소가 문자열이 아닙니다: {x}"));
                    }
                }
                match dst.get_mut(k) {
                    Some(Value::Array(da)) => {
                        let mut seen: HashSet<String> =
                            da.iter().filter_map(|x| x.as_str().map(String::from)).collect();
                        for item in sa {
                            if da.len() >= 200 {
                                break;
                            }
                            if let Some(s) = item.as_str() {
                                if seen.insert(s.to_string()) {
                                    da.push(item.clone());
                                }
                            }
                        }
                    }
                    Some(other) => return Err(format!("{k} 타입 불일치: {other}")),
                    None => {
                        dst.insert(k.clone(), v.clone());
                    }
                }
            }
            "parse_failed_count" | "duplicate_skipped_count" | "superseded_skipped_count" => {
                // 최종 개수는 merge_shard_summaries 가 절단 여부까지 보고 정한다.
                as_nonneg_i64(v, k)?;
            }
            "parse_failed_count_exact" | "duplicate_skipped_count_exact"
            | "superseded_skipped_count_exact" => {
                // 샤드별 절단 표시는 서로 다를 수 있다. 최종 표시는 merge_skip_kind 가 정한다.
                if !v.is_boolean() {
                    return Err(format!("{k} 가 불리언이 아닙니다: {v}"));
                }
            }
            // treaties·treaties_with_articles·treaties_contiguous 는 샤드마다 같은 조약 집합을
            // 받으므로 최대값을 취한다 (#845 7절). cites·live 같은 합계 칸만 합산한다.
            "treaties" => {
                let sm = v
                    .as_object()
                    .ok_or_else(|| format!("treaties 가 객체가 아닙니다: {v}"))?;
                match dst.get_mut(k) {
                    Some(Value::Object(dm)) => {
                        for (tk, tv) in sm {
                            match dm.get_mut(tk) {
                                Some(Value::Number(dn)) => {
                                    let what = format!("treaties.{tk}");
                                    let b = as_nonneg_i64(tv, &what)?;
                                    let a = nonneg_from_num(dn, &what)?;
                                    let merged = if matches!(
                                        tk.as_str(),
                                        "treaties" | "treaties_with_articles" | "treaties_contiguous"
                                    ) {
                                        a.max(b)
                                    } else {
                                        checked_add_i64(a, b, &what)?
                                    };
                                    *dn = serde_json::Number::from(merged);
                                }
                                Some(other) => return Err(format!("treaties.{tk} 타입 불일치: {other}")),
                                None => {
                                    dm.insert(tk.clone(), tv.clone());
                                }
                            }
                        }
                    }
                    Some(other) => return Err(format!("treaties 타입 불일치: {other}")),
                    None => {
                        dst.insert(k.clone(), v.clone());
                    }
                }
            }
            "doc" => {
                let s = v
                    .as_str()
                    .ok_or_else(|| format!("doc 이 문자열이 아닙니다: {v}"))?;
                match dst.get(k) {
                    Some(Value::String(ds)) if ds != s => {
                        return Err(format!("doc 이 샤드마다 다릅니다: '{ds}' vs '{s}'"));
                    }
                    Some(Value::String(_)) => {}
                    Some(other) => return Err(format!("doc 타입 불일치: {other}")),
                    None => {
                        dst.insert(k.clone(), v.clone());
                    }
                }
            }
            _ => match dst.get_mut(k) {
                Some(d) => merge_generic_value(d, v, k)?,
                None => {
                    validate_generic_numbers(v, k)?;
                    dst.insert(k.clone(), v.clone());
                }
            },
        }
    }
    Ok(())
}

fn is_shard_dir_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    bytes.len() >= 3 && bytes[0] == b'p' && bytes[1..].iter().all(|b| b.is_ascii_digit())
}

/// 이번 실행에 포함되지 않은 구 `pNN` 샤드 디렉터리 및 비샤딩 전환 시 `_shards` 잔재를 정리한다 (#537, #599).
fn prune_stale_shard_dirs(parent_out: &Path, keep_shards: &[String]) {
    if keep_shards.is_empty() {
        let _ = remove_dir_all_safe(&parent_out.join("_shards"));
    }
    let keep: HashSet<&str> = keep_shards.iter().map(|s| s.as_str()).collect();
    let Ok(rd) = fs::read_dir(parent_out) else {
        return;
    };
    for ent in rd.flatten() {
        let p = ent.path();
        if !p.is_dir() {
            continue;
        }
        let Some(name) = ent.file_name().to_str().map(|s| s.to_string()) else {
            continue;
        };
        if is_shard_dir_name(&name) && !keep.contains(name.as_str()) {
            let _ = remove_dir_all_safe(&p);
        }
    }
}

fn pair_key_str(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn grammar_work_cap(key: &str) -> Option<usize> {
    match key {
        "unknown_predicate_tails" | "grammar_stuck_words" => Some(60),
        "grammar_stuck_tags" => Some(30),
        _ => None,
    }
}

/// `next_grammar_work` 의 `[[열쇠, 수], …]` 목록을 열쇠별로 합산해 다시 순위를 매긴다 (#845 3절).
fn merge_grammar_work(dst: &mut Map<String, Value>, src: &Map<String, Value>) -> R<()> {
    for (gk, sv) in src {
        let sa = sv
            .as_array()
            .ok_or_else(|| format!("next_grammar_work.{gk} 가 목록이 아닙니다: {sv}"))?;
        let mut src_pairs: Vec<(String, Value, i64)> = Vec::new();
        for p in sa {
            let a = p
                .as_array()
                .ok_or_else(|| format!("next_grammar_work.{gk} 원소가 쌍이 아닙니다: {p}"))?;
            if a.len() != 2 {
                return Err(format!("next_grammar_work.{gk} 쌍은 원소 2개여야 합니다: {p}"));
            }
            let n = a[1]
                .as_i64()
                .ok_or_else(|| format!("next_grammar_work.{gk} 수가 정수가 아닙니다: {p}"))?;
            if n < 0 {
                return Err(format!("next_grammar_work.{gk} 수가 음수입니다: {p}"));
            }
            src_pairs.push((pair_key_str(&a[0]), a[0].clone(), n));
        }
        match dst.get_mut(gk) {
            None => {
                let mut arr = sa.clone();
                if let Some(c) = grammar_work_cap(gk) {
                    if arr.len() > c {
                        arr.truncate(c);
                    }
                }
                dst.insert(gk.clone(), Value::Array(arr));
            }
            Some(Value::Array(da)) => {
                let mut order: Vec<(String, Value, i64)> = Vec::new();
                let mut idx: HashMap<String, usize> = HashMap::new();
                for p in da.iter() {
                    let a = p.as_array().ok_or_else(|| {
                        format!("병합 중 next_grammar_work.{gk} 원소가 쌍이 아닙니다: {p}")
                    })?;
                    if a.len() != 2 {
                        return Err(format!("병합 중 next_grammar_work.{gk} 쌍은 원소 2개여야 합니다: {p}"));
                    }
                    let k = pair_key_str(&a[0]);
                    let n = a[1]
                        .as_i64()
                        .filter(|n| *n >= 0)
                        .ok_or_else(|| format!("병합 중 next_grammar_work.{gk} 수가 0 이상 정수가 아닙니다: {p}"))?;
                    if let Some(&i) = idx.get(&k) {
                        order[i].2 = checked_add_i64(order[i].2, n, &format!("next_grammar_work.{gk}.{k}"))?;
                    } else {
                        idx.insert(k.clone(), order.len());
                        order.push((k, a[0].clone(), n));
                    }
                }
                for (k, kv, n) in src_pairs {
                    if let Some(&i) = idx.get(&k) {
                        order[i].2 = checked_add_i64(order[i].2, n, &format!("next_grammar_work.{gk}.{k}"))?;
                    } else {
                        idx.insert(k.clone(), order.len());
                        order.push((k, kv, n));
                    }
                }
                order.sort_by(|a, b| b.2.cmp(&a.2));
                if let Some(c) = grammar_work_cap(gk) {
                    if order.len() > c {
                        order.truncate(c);
                    }
                }
                *da = order.into_iter().map(|(_, kv, n)| json!([kv, n])).collect();
            }
            Some(other) => return Err(format!("next_grammar_work.{gk} 타입 불일치: {other}")),
        }
    }
    Ok(())
}

/// `examples` 는 열쇠별로 목록을 이어 붙이고 열쇠마다 상한 40건을 적용한다 (#845 3절, klaw-sem Total::absorb 와 같은 상한).
fn merge_examples(dst: &mut Map<String, Value>, src: &Map<String, Value>) -> R<()> {
    for (ek, sv) in src {
        let sa = sv
            .as_array()
            .ok_or_else(|| format!("examples.{ek} 가 목록이 아닙니다: {sv}"))?;
        match dst.get_mut(ek) {
            Some(Value::Array(da)) => {
                da.extend(sa.iter().cloned());
                if da.len() > 40 {
                    da.truncate(40);
                }
            }
            Some(other) => return Err(format!("examples.{ek} 타입 불일치: {other}")),
            None => {
                let mut a = sa.clone();
                if a.len() > 40 {
                    a.truncate(40);
                }
                dst.insert(ek.clone(), Value::Array(a));
            }
        }
    }
    Ok(())
}

fn merge_coverage_object(dst: &mut Map<String, Value>, src: &Map<String, Value>) -> R<()> {
    for (k, v) in src {
        match k.as_str() {
            // coverage·coverage_defined 는 합산 뒤 recompute_coverage_rates 가 다시 쓴다 (#845 2절).
            "coverage" | "coverage_defined" => {}
            // 버전·층·스키마는 merge_shard_summaries 에서 샤드 전체의 일치를 먼저 검사한다.
            "grammar_version" | "np_layer" | "conflict_group_schema" => match dst.get(k) {
                Some(d) => {
                    if d != v {
                        return Err(format!("coverage.{k} 이 샤드마다 다릅니다: {d} vs {v}"));
                    }
                }
                None => {
                    dst.insert(k.clone(), v.clone());
                }
            },
            "units" | "parsed" => {
                let b = as_nonneg_i64(v, &format!("coverage.{k}"))?;
                match dst.get_mut(k) {
                    Some(dv) => {
                        let a = as_nonneg_i64(dv, &format!("coverage.{k}"))?;
                        *dv = json!(checked_add_i64(a, b, &format!("coverage.{k}"))?);
                    }
                    None => {
                        dst.insert(k.clone(), v.clone());
                    }
                }
            }
            "by_unit" | "by_level" => {
                let sm = v
                    .as_object()
                    .ok_or_else(|| format!("coverage.{k} 가 객체가 아닙니다: {v}"))?;
                match dst.get_mut(k) {
                    Some(Value::Object(dm)) => {
                        for (ek, ev) in sm {
                            let em = ev.as_object().ok_or_else(|| {
                                format!("coverage.{k}.{ek} 가 객체가 아닙니다: {ev}")
                            })?;
                            match dm.get_mut(ek) {
                                Some(Value::Object(dem)) => {
                                    for (fk, fv) in em {
                                        if fk == "rate" {
                                            continue;
                                        }
                                        let what = format!("coverage.{k}.{ek}.{fk}");
                                        match dem.get_mut(fk) {
                                            Some(dfv) => {
                                                let b = as_nonneg_i64(fv, &what)?;
                                                let a = as_nonneg_i64(dfv, &what)?;
                                                *dfv = json!(checked_add_i64(a, b, &what)?);
                                            }
                                            None => {
                                                dem.insert(fk.clone(), fv.clone());
                                            }
                                        }
                                    }
                                }
                                Some(other) => return Err(format!("coverage.{k}.{ek} 타입 불일치: {other}")),
                                None => {
                                    dm.insert(ek.clone(), ev.clone());
                                }
                            }
                        }
                    }
                    Some(other) => return Err(format!("coverage.{k} 타입 불일치: {other}")),
                    None => {
                        dst.insert(k.clone(), v.clone());
                    }
                }
            }
            "next_grammar_work" => {
                let sm = v
                    .as_object()
                    .ok_or_else(|| format!("coverage.next_grammar_work 가 객체가 아닙니다: {v}"))?;
                match dst.get_mut(k) {
                    Some(Value::Object(dm)) => merge_grammar_work(dm, sm)?,
                    Some(other) => return Err(format!("coverage.next_grammar_work 타입 불일치: {other}")),
                    None => {
                        dst.insert(k.clone(), v.clone());
                    }
                }
            }
            "examples" => {
                let sm = v
                    .as_object()
                    .ok_or_else(|| format!("coverage.examples 가 객체가 아닙니다: {v}"))?;
                match dst.get_mut(k) {
                    Some(Value::Object(dm)) => merge_examples(dm, sm)?,
                    Some(other) => return Err(format!("coverage.examples 타입 불일치: {other}")),
                    None => {
                        dst.insert(k.clone(), v.clone());
                    }
                }
            }
            "law_errors" => {
                let sm = v
                    .as_object()
                    .ok_or_else(|| format!("coverage.law_errors 가 객체가 아닙니다: {v}"))?;
                match dst.get_mut(k) {
                    Some(Value::Object(dm)) => merge_string_map(dm, sm, "coverage.law_errors")?,
                    Some(other) => return Err(format!("coverage.law_errors 타입 불일치: {other}")),
                    None => {
                        dst.insert(k.clone(), v.clone());
                    }
                }
            }
            _ => match dst.get_mut(k) {
                Some(d) => merge_generic_value(d, v, &format!("coverage.{k}"))?,
                None => {
                    validate_generic_numbers(v, &format!("coverage.{k}"))?;
                    dst.insert(k.clone(), v.clone());
                }
            },
        }
    }
    Ok(())
}

/// 단위 0이면 `coverage: null`, `coverage_defined: false` 계약을 지키고 (#845 2절),
/// parsed > units·음수·비정수는 비율을 쓰지 않고 오류로 낸다 (#845 함께 확인).
fn recompute_coverage_rates(cov: &mut Map<String, Value>) -> R<()> {
    let units = as_nonneg_i64(
        cov.get("units").ok_or("coverage.units 가 없습니다")?,
        "coverage.units",
    )?;
    let parsed = as_nonneg_i64(
        cov.get("parsed").ok_or("coverage.parsed 가 없습니다")?,
        "coverage.parsed",
    )?;
    if parsed > units {
        return Err(format!("coverage.parsed({parsed})가 coverage.units({units})보다 큽니다"));
    }
    let defined = units > 0;
    cov.insert(
        "coverage".into(),
        if defined { round4_val(parsed as f64 / units as f64) } else { Value::Null },
    );
    cov.insert("coverage_defined".into(), json!(defined));
    for group_key in ["by_unit", "by_level"] {
        if let Some(Value::Object(gm)) = cov.get_mut(group_key) {
            for (gk, entry) in gm.iter_mut() {
                let Value::Object(em) = entry else {
                    return Err(format!("coverage.{group_key}.{gk} 가 객체가 아닙니다"));
                };
                let ok = as_nonneg_i64(
                    em.get("ok").ok_or_else(|| format!("coverage.{group_key}.{gk}.ok 가 없습니다"))?,
                    &format!("coverage.{group_key}.{gk}.ok"),
                )?;
                let fail = as_nonneg_i64(
                    em.get("fail").ok_or_else(|| format!("coverage.{group_key}.{gk}.fail 이 없습니다"))?,
                    &format!("coverage.{group_key}.{gk}.fail"),
                )?;
                let tot = checked_add_i64(ok, fail, &format!("coverage.{group_key}.{gk}"))?;
                em.insert(
                    "rate".into(),
                    if tot > 0 { round4_val(ok as f64 / tot as f64) } else { json!(0) },
                );
            }
        }
    }
    Ok(())
}

fn remove_merged_outputs(ordin_out: &Path) -> Vec<String> {
    let mut errs = Vec::new();
    for f in ["summary.json", "coverage.json"] {
        let p = ordin_out.join(f);
        match fs::remove_file(&p) {
            Ok(()) => {}
            Err(x) if x.kind() == std::io::ErrorKind::NotFound => {}
            Err(x) => errs.push(format!("{}: {x}", p.display())),
        }
    }
    errs
}

/// 건너뜀 목록은 샤드마다 200건까지만 실리고 개수는 전체 건수다 (#845 5절).
/// 목록 합집합이 정확하면 그 크기를, 절단된 샤드가 있으면 정확히 셀 수 없으므로
/// 개수는 샤드별 개수 합(상한)으로 두고 `<kind>_count_exact: false` 를 함께 적는다.
fn merge_skip_kind(summaries: &[Map<String, Value>], acc: &mut Map<String, Value>, kind: &str) -> R<()> {
    let cnt_key = format!("{kind}_count");
    let exact_key = format!("{cnt_key}_exact");
    let empty: Vec<Value> = Vec::new();
    let mut has_any = false;
    let mut exact = true;
    let mut sum_counts: i64 = 0;
    let mut union: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for (si, obj) in summaries.iter().enumerate() {
        let list_v = obj.get(kind);
        let cnt_v = obj.get(&cnt_key);
        if list_v.is_none() && cnt_v.is_none() {
            continue;
        }
        has_any = true;
        let arr: &[Value] = match list_v {
            None => &empty,
            Some(Value::Array(a)) => a,
            Some(other) => return Err(format!("샤드 {si} {kind} 가 목록이 아닙니다: {other}")),
        };
        let mut listed: i64 = 0;
        let mut shard_seen: HashSet<&str> = HashSet::new();
        for x in arr {
            let item = x
                .as_str()
                .ok_or_else(|| format!("샤드 {si} {kind} 원소가 문자열이 아닙니다: {x}"))?;
            if !shard_seen.insert(item) {
                return Err(format!("샤드 {si} {kind} 목록에 중복 항목이 있습니다: {item}"));
            }
            listed += 1;
            if seen.insert(item.to_string()) {
                union.push(item.to_string());
            }
        }
        let cnt = match cnt_v {
            None => {
                // 개수 없이 상한(200)까지 실린 목록은 절단 여부를 알 수 없어 정확하다고 하지 않는다.
                if listed >= 200 {
                    exact = false;
                }
                listed
            }
            Some(v) => as_nonneg_i64(v, &format!("샤드 {si} {cnt_key}"))?,
        };
        if cnt < listed {
            // 개수가 목록보다 작은 입력은 모순이다. 조용히 보정하지 않고 오류로 낸다 (#865 리뷰).
            return Err(format!(
                "샤드 {si} {cnt_key}({cnt})가 목록 길이({listed})보다 작습니다"
            ));
        }
        if cnt > listed {
            exact = false;
        }
        sum_counts = checked_add_i64(sum_counts, cnt, &cnt_key)?;
    }
    if !has_any {
        if summaries.iter().any(|o| o.contains_key(&exact_key)) {
            return Err(format!(
                "{exact_key} 만 있고 {kind} 목록·{cnt_key} 가 어느 샤드에도 없습니다"
            ));
        }
        acc.remove(&exact_key);
        return Ok(());
    }
    // exact 면 합집합 크기가 정확한 개수다. 절단됐으면 샤드별 개수 합이 상한이다
    // (샤드마다 cnt >= listed 이므로 합은 합집합 크기보다 작아지지 않는다).
    let count = if exact { union.len() as i64 } else { sum_counts };
    let out_arr: Vec<Value> = union.into_iter().take(200).map(Value::String).collect();
    acc.insert(kind.to_string(), Value::Array(out_arr));
    acc.insert(cnt_key.clone(), json!(count));
    if exact {
        // 첫 샤드에서 복사돼 온 낡은 절단 표시를 남기지 않는다.
        acc.remove(&exact_key);
    } else {
        acc.insert(exact_key, json!(false));
    }
    Ok(())
}

fn merge_ordin_summaries(ordin_out: &Path, shard_names: &[String]) -> R<()> {
    merge_shard_summaries(ordin_out, shard_names, true)
}

fn merge_shard_summaries(ordin_out: &Path, shard_names: &[String], peer_shards_in_context: bool) -> R<()> {
    match merge_shard_summaries_inner(ordin_out, shard_names, peer_shards_in_context) {
        Ok(()) => Ok(()),
        Err(msg) => {
            // 실패한 병합이 이전 실행의 낡은 병합본을 현재 결과처럼 남기지 않는다 (#845 1절).
            let errs = remove_merged_outputs(ordin_out);
            if errs.is_empty() {
                Err(msg)
            } else {
                Err(format!("{msg}; 낡은 병합본 제거 실패: {}", errs.join(", ")))
            }
        }
    }
}

fn merge_shard_summaries_inner(
    ordin_out: &Path,
    shard_names: &[String],
    peer_shards_in_context: bool,
) -> R<()> {
    prune_stale_shard_dirs(ordin_out, shard_names);
    if shard_names.is_empty() {
        let errs = remove_merged_outputs(ordin_out);
        if !errs.is_empty() {
            return Err(format!("낡은 병합본 제거 실패: {}", errs.join(", ")));
        }
        return Ok(());
    }
    // 누락·손상 샤드를 건너뛰지 않는다 (#845 1절).
    let mut summaries: Vec<Map<String, Value>> = Vec::with_capacity(shard_names.len());
    let mut coverages: Vec<Option<Map<String, Value>>> = Vec::with_capacity(shard_names.len());
    let mut cov_missing = 0usize;
    for sh in shard_names {
        let sp = ordin_out.join(sh).join("summary.json");
        let sv = read_json(&sp).map_err(|e| format!("샤드 {sh} summary.json 읽기 실패: {e}"))?;
        let sobj = match sv {
            Value::Object(o) => o,
            other => return Err(format!("샤드 {sh} summary.json 이 객체가 아닙니다: {other}")),
        };
        summaries.push(sobj);
        let cp = ordin_out.join(sh).join("coverage.json");
        if !cp.exists() {
            // sem 단계를 건너뛴 빌드는 coverage.json 이 아예 없다. 일부만 없는 경우는 오류다.
            cov_missing += 1;
            coverages.push(None);
            continue;
        }
        let cv = read_json(&cp).map_err(|e| format!("샤드 {sh} coverage.json 읽기 실패: {e}"))?;
        let cobj = match cv {
            Value::Object(o) => o,
            other => return Err(format!("샤드 {sh} coverage.json 이 객체가 아닙니다: {other}")),
        };
        coverages.push(Some(cobj));
    }
    if cov_missing > 0 && cov_missing < coverages.len() {
        return Err(format!(
            "coverage.json 이 일부 샤드에만 없습니다 ({}/{} 개 누락)",
            cov_missing,
            coverages.len()
        ));
    }
    for (sh, obj) in shard_names.iter().zip(summaries.iter()) {
        validate_summary_shard(obj, sh)?;
    }
    for (sh, cov) in shard_names.iter().zip(coverages.iter()) {
        if let Some(obj) = cov {
            validate_coverage_shard(obj, sh)?;
        }
    }
    let has_cov = cov_missing == 0;
    let covs: Vec<&Map<String, Value>> = coverages.iter().filter_map(|c| c.as_ref()).collect();
    if has_cov {
        // 버전·층·스키마 칸은 샤드끼리 같아야 한다 (#845 4절).
        for key in ["grammar_version", "np_layer", "conflict_group_schema"] {
            let mut first: Option<&Value> = None;
            let mut present = 0usize;
            for (i, c) in covs.iter().enumerate() {
                if let Some(v) = c.get(key) {
                    present += 1;
                    match first {
                        None => first = Some(v),
                        Some(f) if f != v => {
                            return Err(format!(
                                "coverage.{key} 이 샤드마다 다릅니다 ({}, {}): {f} vs {v}",
                                shard_names[0], shard_names[i]
                            ));
                        }
                        _ => {}
                    }
                }
            }
            if present > 0 && present < covs.len() {
                return Err(format!(
                    "coverage.{key} 이 일부 샤드에만 있습니다 ({present}/{})",
                    covs.len()
                ));
            }
        }
    }
    let mut sum_merged: Option<Map<String, Value>> = Some(summaries[0].clone());
    for obj in summaries.iter().skip(1) {
        merge_summary_object(sum_merged.as_mut().unwrap(), obj)?;
    }
    let mut acc = sum_merged.unwrap();
    for kind in ["parse_failed", "duplicate_skipped", "superseded_skipped"] {
        merge_skip_kind(&summaries, &mut acc, kind)?;
    }
    let mut max_ctx_laws: i64 = 0;
    let mut saw_explicit_ctx_laws = false;
    let mut saw_law_articles = false;
    for obj in &summaries {
        if let Some(cl) = obj.get("context_laws") {
            saw_explicit_ctx_laws = true;
            let n = as_nonneg_i64(cl, "context_laws")?;
            max_ctx_laws = max_ctx_laws.max(n);
        }
        if let Some(la_v) = obj.get("law_articles") {
            let la = la_v.as_object().ok_or_else(|| format!("law_articles 가 객체가 아닙니다: {la_v}"))?;
            saw_law_articles = true;
            if !saw_explicit_ctx_laws {
                if let Some(laws_v) = obj.get("laws") {
                    let sh_laws = as_nonneg_i64(laws_v, "laws")?;
                    max_ctx_laws = max_ctx_laws.max((sh_laws - la.len() as i64).max(0));
                }
            }
        }
    }
    let peer_in_ctx = peer_shards_in_context && !acc.contains_key("doc");
    if saw_law_articles {
        if let Some(la_total) = acc.get("law_articles").and_then(|v| v.as_object()).map(|m| m.len() as i64) {
            if peer_in_ctx {
                // ordin 샤드는 타 샤드 자치법규를 --context로 받으므로 각 샤드의 laws가 이미
                // (전체 자치법규 + 외부 법령 문맥)이다. context_laws에서 타 샤드 몫을 빼 비샤드와 일치시킨다 (#670).
                let laws_now = acc.get("laws").and_then(Value::as_i64).unwrap_or(0).max(la_total);
                acc.insert("laws".into(), json!(laws_now));
                if saw_explicit_ctx_laws {
                    acc.insert("context_laws".into(), json!((laws_now - la_total).max(0)));
                }
            } else if saw_explicit_ctx_laws || acc.contains_key("doc") {
                acc.insert("laws".into(), json!(checked_add_i64(la_total, max_ctx_laws, "laws")?));
                if saw_explicit_ctx_laws {
                    acc.insert("context_laws".into(), json!(max_ctx_laws));
                }
            }
        }
    }
    acc.insert("shards".into(), json!(shard_names));

    let cov_acc = if has_cov {
        let mut cov_acc = covs[0].clone();
        for obj in covs.iter().skip(1) {
            merge_coverage_object(&mut cov_acc, obj)?;
        }
        recompute_coverage_rates(&mut cov_acc)?;
        Some(cov_acc)
    } else {
        None
    };

    write_atomic(&ordin_out.join("summary.json"), &indent1(&Value::Object(acc)))?;
    match cov_acc {
        Some(m) => write_atomic(&ordin_out.join("coverage.json"), &indent1(&Value::Object(m)))?,
        None => {
            // sem 을 건너뛴 빌드: 이전 실행의 낡은 병합 coverage.json 을 남기지 않는다.
            let cp = ordin_out.join("coverage.json");
            match fs::remove_file(&cp) {
                Ok(()) => {}
                Err(x) if x.kind() == std::io::ErrorKind::NotFound => {}
                Err(x) => return Err(format!("낡은 coverage.json 제거 실패 ({}): {x}", cp.display())),
            }
        }
    }
    Ok(())
}

/// Lean 생성 프로젝트의 커널 모듈과 생성 모듈을 분리해 반환한다.
fn collect_lake_modules(lean_dir: &Path) -> (Vec<String>, Vec<String>) {
    let mut kernel_mods = Vec::new();
    for (rel, mod_name) in [
        ("KLawC/Core.lean", "KLawC.Core"),
        ("KLawC/Theories.lean", "KLawC.Theories"),
        ("KLawC/AuditCmd.lean", "KLawC.AuditCmd"),
    ] {
        if lean_dir.join(rel).is_file() {
            kernel_mods.push(mod_name.to_string());
        }
    }
    let mut gen_mods = Vec::new();
    let klawc_dir = lean_dir.join("KLawC");
    if klawc_dir.is_dir() {
        let mut stack = vec![klawc_dir.clone()];
        while let Some(dir) = stack.pop() {
            let Ok(rd) = fs::read_dir(&dir) else { continue };
            for ent in rd.flatten() {
                let p = ent.path();
                if p.is_dir() {
                    stack.push(p);
                } else if p.extension().and_then(|s| s.to_str()) == Some("lean") {
                    if let Ok(rel) = p.strip_prefix(lean_dir) {
                        let s = rel.to_string_lossy().replace('\\', "/");
                        if let Some(stem) = s.strip_suffix(".lean") {
                            let mod_name = stem.replace('/', ".");
                            let is_kernel = mod_name == "KLawC.Core"
                                || mod_name.starts_with("KLawC.Core.")
                                || mod_name == "KLawC.Theories"
                                || mod_name.starts_with("KLawC.Theories.")
                                || mod_name == "KLawC.AuditCmd"
                                || mod_name == "KLawC.Audit";
                            if !is_kernel {
                                gen_mods.push(mod_name);
                            }
                        }
                    }
                }
            }
        }
    }
    gen_mods.sort();
    (kernel_mods, gen_mods)
}

fn verify_lake_log_and_shards(lean_dir: &Path, log_bytes: &[u8]) -> Result<(), String> {
    let log = String::from_utf8_lossy(log_bytes);
    if !log.contains("Build completed successfully") {
        return Err("빌드 완료 줄(Build completed successfully) 없음".into());
    }
    for line in log.lines() {
        if line.starts_with("error") || line.contains(": error:") {
            return Err(format!("오류 줄 검출: {line}"));
        }
        if line.contains("declaration uses 'sorry'") || line.contains("declaration uses `sorry`") {
            return Err(format!("sorry 사용 검출: {line}"));
        }
    }
    if log.contains("axiom audit FAILED") {
        return Err("공리 감사 FAILED 검출".into());
    }
    if !log.contains("axiom audit ok") {
        return Err("공리 감사 ok 없음".into());
    }
    let shards_dir = lean_dir.join("KLawC").join("Shards");
    if shards_dir.is_dir() {
        let mut shard_files: Vec<String> = fs::read_dir(&shards_dir)
            .map_err(|e| format!("샤드 디렉터리 읽기 실패: {e}"))?
            .flatten()
            .filter_map(|ent| {
                let p = ent.path();
                if p.extension().and_then(|s| s.to_str()) == Some("lean") {
                    p.file_name().map(|n| n.to_string_lossy().into_owned())
                } else {
                    None
                }
            })
            .collect();
        shard_files.sort();
        if shard_files.is_empty() {
            return Err("샤드 파일이 없음 (KLawC/Shards)".into());
        }
        for s in shard_files {
            let needle_prefix = format!("Shards/{s}:");
            let ok = log.lines().any(|raw_line| {
                let norm = if raw_line.contains('\\') {
                    std::borrow::Cow::Owned(raw_line.replace('\\', "/"))
                } else {
                    std::borrow::Cow::Borrowed(raw_line)
                };
                if let Some((before, rest)) = norm.split_once(&needle_prefix) {
                    let boundary_ok = before.is_empty()
                        || before.ends_with('/')
                        || before.ends_with(' ')
                        || before.ends_with(':');
                    if boundary_ok {
                        if let Some((coords, tail)) = rest.split_once(": axiom audit ok") {
                            let mut parts = coords.split(':');
                            let l_ok = parts
                                .next()
                                .is_some_and(|x| !x.is_empty() && x.chars().all(|c| c.is_ascii_digit()));
                            let c_ok = parts
                                .next()
                                .is_some_and(|x| !x.is_empty() && x.chars().all(|c| c.is_ascii_digit()));
                            return l_ok && c_ok && parts.next().is_none() && (tail.is_empty() || tail.starts_with(':'));
                        }
                    }
                }
                false
            });
            if !ok {
                return Err(format!("샤드 {s} 의 공리 감사 ok 없음"));
            }
        }
    }
    Ok(())
}

fn collect_files_with_ext(root: &Path, base: &Path, ext: &str, out: &mut Vec<(String, PathBuf)>) {
    let Ok(rd) = fs::read_dir(root) else { return };
    for ent in rd.flatten() {
        let Ok(ft) = ent.file_type() else { continue };
        let p = ent.path();
        if ft.is_dir() {
            if p.file_name().and_then(|s| s.to_str()) == Some(".lake") {
                continue;
            }
            collect_files_with_ext(&p, base, ext, out);
        } else if ft.is_file() && p.extension().and_then(|s| s.to_str()) == Some(ext) {
            if let Ok(rel) = p.strip_prefix(base) {
                out.push((rel.to_string_lossy().replace('\\', "/"), p));
            }
        }
    }
}

/// Lean 프로젝트의 설정·소스(`.lean`)와 빌드된 `.olean` 전체의 결정적 SHA-256 매니페스트를 계산한다.
/// `.olean` 이 하나도 없으면 `None` 을 반환해 캐시 히트를 방지한다.
fn compute_lean_manifest_hash(lean_dir: &Path) -> Option<String> {
    let mut olean_files = Vec::new();
    let olean_root = lean_dir.join(".lake/build/lib");
    if olean_root.is_dir() {
        collect_files_with_ext(&olean_root, lean_dir, "olean", &mut olean_files);
    }
    if olean_files.is_empty() {
        return None;
    }
    olean_files.sort_by(|a, b| a.0.cmp(&b.0));

    let mut lean_files = Vec::new();
    collect_files_with_ext(lean_dir, lean_dir, "lean", &mut lean_files);
    lean_files.sort_by(|a, b| a.0.cmp(&b.0));

    let mut hasher = Sha256::new();
    for cfg in ["lean-toolchain", "lakefile.toml", "lakefile.lean", "lake-manifest.json"] {
        let p = lean_dir.join(cfg);
        if let Ok(bytes) = fs::read(&p) {
            hasher.update(b"CFG:");
            hasher.update(cfg.as_bytes());
            hasher.update(&(bytes.len() as u64).to_le_bytes());
            hasher.update(&bytes);
        }
    }
    for (rel, p) in &lean_files {
        let bytes = fs::read(p).ok()?;
        hasher.update(b"LEAN:");
        hasher.update(rel.as_bytes());
        hasher.update(&(bytes.len() as u64).to_le_bytes());
        hasher.update(&bytes);
    }
    for (rel, p) in &olean_files {
        let bytes = fs::read(p).ok()?;
        hasher.update(b"OLEAN:");
        hasher.update(rel.as_bytes());
        hasher.update(&(bytes.len() as u64).to_le_bytes());
        hasher.update(&bytes);
    }
    Some(hasher.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// `Checks/T00..T63` 등 생성 모듈을 `batch_size` 단위로 분할한다.
fn partition_lake_batches(mods: &[String], batch_size: usize) -> Vec<Vec<String>> {
    if mods.is_empty() {
        return Vec::new();
    }
    let step = batch_size.max(1);
    mods.chunks(step).map(|c| c.to_vec()).collect()
}

fn mod_olean_path(lean_dir: &Path, mod_name: &str) -> PathBuf {
    let rel = format!("{}.olean", mod_name.replace('.', "/"));
    lean_dir.join(".lake/build/lib/lean").join(rel)
}

fn max_kernel_olean_mtime(lean_dir: &Path, kernel_mods: &[String]) -> Option<std::time::SystemTime> {
    let mut max_t: Option<std::time::SystemTime> = None;
    for m in kernel_mods {
        let p = mod_olean_path(lean_dir, m);
        if let Ok(md) = fs::metadata(&p) {
            if let Ok(mt) = md.modified() {
                max_t = Some(match max_t {
                    Some(cur) if cur >= mt => cur,
                    _ => mt,
                });
            }
        }
    }
    max_t
}

/// `.lean` 파일에서 `import` 대상 모듈 이름 목록을 추출한다 (`--` 및 `/- ... -/` 주석 제외).
fn parse_lean_imports(src_path: &Path) -> Vec<String> {
    let Ok(text) = fs::read_to_string(src_path) else {
        return Vec::new();
    };
    let mut imports = Vec::new();
    let mut block_depth: usize = 0;

    for raw_line in text.lines() {
        let mut clean = String::with_capacity(raw_line.len());
        let mut chars = raw_line.chars().peekable();
        while let Some(c) = chars.next() {
            if block_depth == 0 && c == '-' && chars.peek() == Some(&'-') {
                break;
            }
            if c == '/' && chars.peek() == Some(&'-') {
                block_depth += 1;
                chars.next();
                continue;
            }
            if block_depth > 0 && c == '-' && chars.peek() == Some(&'/') {
                block_depth -= 1;
                chars.next();
                continue;
            }
            if block_depth == 0 {
                clean.push(c);
            }
        }
        let trimmed = clean.trim();
        if trimmed.is_empty() {
            continue;
        }
        let rest = if let Some(r) = trimmed.strip_prefix("import ") {
            r
        } else if let Some(r) = trimmed.strip_prefix("public import ") {
            r
        } else if let Some(r) = trimmed.strip_prefix("private import ") {
            r
        } else if let Some(r) = trimmed.strip_prefix("meta import ") {
            r
        } else {
            continue;
        };
        let rest = rest.trim_start().strip_prefix("all ").unwrap_or(rest).trim_start();
        for tok in rest.split_whitespace() {
            if tok
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.' || c == '-')
            {
                imports.push(tok.to_string());
            } else {
                break;
            }
        }
    }
    imports
}

/// `.olean` 이 없거나 `.lean` 소스 / 커널 `.olean` / import 대상보다 오래된 모듈과
/// 그 전이적 의존(reverse-dependency DAG BFS) 모듈을 반환한다.
fn filter_stale_lake_modules(
    lean_dir: &Path,
    mods: &[String],
    kernel_mtime: Option<std::time::SystemTime>,
) -> Vec<String> {
    let mod_set: HashSet<&str> = mods.iter().map(|s| s.as_str()).collect();
    let mut rev_deps: HashMap<String, Vec<String>> = HashMap::new();
    let mut stale_set: HashSet<String> = HashSet::new();
    let mut queue: std::collections::VecDeque<String> = std::collections::VecDeque::new();

    for m in mods {
        let src = lean_dir.join(format!("{}.lean", m.replace('.', "/")));
        let olean = mod_olean_path(lean_dir, m);
        let imports = parse_lean_imports(&src);
        for imp in &imports {
            if mod_set.contains(imp.as_str()) {
                rev_deps.entry(imp.clone()).or_default().push(m.clone());
            }
        }

        let mut is_stale = false;
        let ol_t = match (fs::metadata(&src), fs::metadata(&olean)) {
            (Ok(src_md), Ok(ol_md)) => match (src_md.modified(), ol_md.modified()) {
                (Ok(src_t), Ok(ol_t)) => {
                    if src_t > ol_t {
                        is_stale = true;
                    }
                    if let Some(km) = kernel_mtime {
                        if km > ol_t {
                            is_stale = true;
                        }
                    }
                    Some(ol_t)
                }
                _ => {
                    is_stale = true;
                    None
                }
            },
            _ => {
                is_stale = true;
                None
            }
        };

        if !is_stale {
            if let Some(ol_t) = ol_t {
                for imp in &imports {
                    let imp_src = lean_dir.join(format!("{}.lean", imp.replace('.', "/")));
                    if let Ok(md) = fs::metadata(&imp_src) {
                        if let Ok(t) = md.modified() {
                            if t > ol_t {
                                is_stale = true;
                                break;
                            }
                        }
                    }
                    let imp_ol = mod_olean_path(lean_dir, imp);
                    if let Ok(md) = fs::metadata(&imp_ol) {
                        if let Ok(t) = md.modified() {
                            if t > ol_t {
                                is_stale = true;
                                break;
                            }
                        }
                    }
                }
            }
        }

        if is_stale && stale_set.insert(m.clone()) {
            queue.push_back(m.clone());
        }
    }

    while let Some(cur) = queue.pop_front() {
        if let Some(dependents) = rev_deps.get(&cur) {
            for dep in dependents {
                if stale_set.insert(dep.clone()) {
                    queue.push_back(dep.clone());
                }
            }
        }
    }

    mods.iter()
        .filter(|m| stale_set.contains(m.as_str()))
        .cloned()
        .collect()
}

fn run_lake_batched(lean_dir: &Path, lake_batch: usize, per_jobs: i64, replay: bool) -> i32 {
    let _ = reclaim_gpu_before_lake(None);
    if !lean_dir.is_dir() {
        return 0;
    }
    // 빈 값·공백뿐인 값은 미설정으로 보고 기본 `lake` 를 쓴다(#903: 빈 명령으로 실패하던 문제).
    let lake_exe = std::env::var("LAKE")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "lake".into());
    let log_path = lean_dir.parent().map(|p| p.join("lake.log"));
    let cache_dir = lean_dir.join(".lake");
    let manifest_file = cache_dir.join("klaw_lake_manifest.sha256");
    let cached_log_file = cache_dir.join("klaw_lake_ok.log");
    let cache_enabled = std::env::var("KLAW_LAKE_CACHE").ok().as_deref() != Some("0");
    let mut all_logs: Vec<u8> = Vec::new();
    let mut cache_hit = false;

    if cache_enabled {
        if let (Some(cur_hash), Ok(saved_hash)) = (
            compute_lean_manifest_hash(lean_dir),
            fs::read_to_string(&manifest_file),
        ) {
            if cur_hash == saved_hash.trim() && cached_log_file.is_file() {
                if let Ok(bytes) = fs::read(&cached_log_file) {
                    all_logs = bytes;
                    cache_hit = true;
                }
            }
        }
    }

    let lean_threads = per_jobs.max(1).to_string();
    let run_lake_logged = |args: &[String], log_path: Option<&Path>| -> (i32, Vec<u8>) {
        match Command::new(&lake_exe)
            .args(args)
            .env("KLAW_GPU", "off")
            .env("LEAN_NUM_THREADS", &lean_threads)
            .current_dir(lean_dir)
            .output()
        {
            Ok(out) => {
                let _ = std::io::stdout().write_all(&out.stdout);
                let _ = std::io::stderr().write_all(&out.stderr);
                let mut combined = Vec::with_capacity(out.stdout.len() + out.stderr.len());
                combined.extend_from_slice(&out.stdout);
                combined.extend_from_slice(&out.stderr);
                if let Some(lp) = log_path {
                    let _ = write_bytes(lp, &combined);
                }
                (out.status.code().unwrap_or(1), combined)
            }
            Err(e) => {
                // 실행 실패 이유를 삼키지 않고 표준오류와 lake.log 에 남긴다(#903).
                let msg = format!("klaw-build: lake 실행 실패 ({lake_exe}): {e}\n");
                let _ = std::io::stderr().write_all(msg.as_bytes());
                (1, msg.into_bytes())
            }
        }
    };

    if cache_hit {
        // 캐시에 남은 ok 로그는 검증을 통과한 뒤에만 기록되므로 그대로 되살린다.
        if let Some(lp) = log_path.as_deref() {
            let _ = write_bytes(lp, &all_logs);
        }
    } else {
        let mut run_mods = |mods: &[String]| -> i32 {
            if mods.is_empty() {
                return 0;
            }
            if lake_batch == 0 {
                let mut args = vec!["build".to_string()];
                args.extend(mods.iter().cloned());
                let (rc, chunk) = run_lake_logged(&args, None);
                all_logs.extend_from_slice(&chunk);
                if rc != 0 {
                    if let Some(lp) = log_path.as_deref() {
                        let _ = write_bytes(lp, &all_logs);
                    }
                }
                return rc;
            }
            let limit = (lake_batch as i64).min(per_jobs.max(1)).max(1);
            let take = kmem::grant_jobs(limit).max(1) as usize;
            for chunk in partition_lake_batches(mods, take) {
                let mut args = vec!["build".to_string()];
                args.extend(chunk);
                let (rc, part) = run_lake_logged(&args, None);
                all_logs.extend_from_slice(&part);
                if rc != 0 {
                    if let Some(lp) = log_path.as_deref() {
                        let _ = write_bytes(lp, &all_logs);
                    }
                    return rc;
                }
            }
            0
        };
        let (kernel_mods, gen_mods) = collect_lake_modules(lean_dir);
        let rc = run_mods(&kernel_mods);
        if rc != 0 {
            return rc;
        }
        if lake_batch > 0 {
            let km = max_kernel_olean_mtime(lean_dir, &kernel_mods);
            let stale_gen = filter_stale_lake_modules(lean_dir, &gen_mods, km);
            let rc = run_mods(&stale_gen);
            if rc != 0 {
                return rc;
            }
        }
        let (final_rc, final_chunk) = run_lake_logged(&["build".to_string()], None);
        all_logs.extend_from_slice(&final_chunk);
        if let Some(lp) = log_path.as_deref() {
            let _ = write_bytes(lp, &all_logs);
        }
        if final_rc != 0 {
            return final_rc;
        }
        if let Err(reason) = verify_lake_log_and_shards(lean_dir, &all_logs) {
            eprintln!("FAIL({}): {reason}", lean_dir.display());
            return 1;
        }
    }

    if replay {
        let replay_log = lean_dir.parent().map(|p| p.join("lake.log.replay"));
        let rrc = lean_replay::run_replay_cached(
            lean_dir,
            &lake_exe,
            cache_enabled,
            replay_log.as_deref(),
            &run_lake_logged,
        );
        if rrc != 0 {
            return rrc;
        }
    }
    if !cache_hit && cache_enabled {
        if let Some(post_hash) = compute_lean_manifest_hash(lean_dir) {
            let _ = fs::create_dir_all(&cache_dir);
            let _ = fs::write(&manifest_file, format!("{post_hash}\n"));
            let _ = write_bytes(&cached_log_file, &all_logs);
        }
    }
    0
}

struct DagTask {
    name: String,
    deps: Vec<String>,
    heavy: bool,
    lake: bool,
    uses_gpu: bool,
    run: Box<dyn FnOnce(i64) -> i32 + Send>,
}

struct DagState {
    done: HashMap<String, (usize, Value)>,
    running: HashSet<String>,
    running_heavy: usize,
    running_lake: usize,
    running_gpu: usize,
    failed: bool,
    first_err: i32,
}

fn lake_concurrency_cap(conc_cap: usize) -> usize {
    let raw = std::env::var("KLAW_LAKE_CONCURRENCY")
        .ok()
        .and_then(|s| s.trim().parse::<usize>().ok())
        .filter(|&n| n > 0)
        .unwrap_or(1);
    raw.min(conc_cap).max(1)
}

fn effective_total_jobs(base_jobs: i64) -> i64 {
    let limit = if base_jobs > 0 { base_jobs } else { cpu_count() }.max(1);
    // run_dag 는 총 부여 몫을 동시 실행 태스크 수(planned)로 분배하고,
    // 실시간 메모리 압박 감속은 각 자식 프로세스의 Build::effective_jobs() 가 맡는다 (#545).
    kmem::grant_budget_jobs(limit).max(1)
}

const DEFAULT_HEAVY_CONCURRENCY: usize = 4;
const HEAVY_TASK_MEM_BYTES: u64 = 8 * (1 << 30);
const LAKE_CO_MEM_BYTES: u64 = 12 * (1 << 30);

fn dag_mem_req(task_is_lake: bool, running_lake: usize, mem_cap: Option<u64>) -> u64 {
    let base_req = if task_is_lake || running_lake > 0 {
        LAKE_CO_MEM_BYTES
    } else {
        HEAVY_TASK_MEM_BYTES
    };
    match mem_cap {
        Some(cap) if cap > 0 => base_req.min(cap / 2),
        _ => base_req,
    }
}

/// `run_dag` 의 실시간 메모리 백프레셔 판정 (#576, #630).
/// - `running_heavy == 0 && running_lake == 0` 이면 교착 방지를 위해 항상 1개 태스크 진입을 허용한다.
/// - 이미 heavy 또는 lake 태스크가 돌고 있을 때는 실시간 가용 메모리(`avail_mem`, 상위 cgroup·호스트 포함)가
///   요구 여유분(`lake` 동반 시 12 GiB, 일반 heavy 8 GiB; 소형 cgroup 한도에서는 한도의 절반 상한) 이상일 때만 추가 진입시킨다.
#[cfg(test)]
fn dag_mem_allows_more_heavy(
    running_heavy: usize,
    running_lake: usize,
    task_is_lake: bool,
    avail_mem: Option<u64>,
    mem_cap: Option<u64>,
) -> bool {
    if running_heavy == 0 && running_lake == 0 {
        return true;
    }
    let Some(avail) = avail_mem else {
        return true;
    };
    let req = dag_mem_req(task_is_lake, running_lake, mem_cap);
    avail >= req
}

fn heavy_concurrency_cap_with(
    total_jobs: usize,
    max_parallel: usize,
    env_cap: Option<usize>,
    mem_budget: Option<u64>,
) -> usize {
    let tj = total_jobs.max(1);
    if max_parallel > 0 {
        return max_parallel.min(tj).max(1);
    }
    if let Some(c) = env_cap.filter(|&n| n > 0) {
        return c.min(tj).max(1);
    }
    let by_mem = mem_budget
        .map(|m| ((m / HEAVY_TASK_MEM_BYTES) as usize).clamp(1, DEFAULT_HEAVY_CONCURRENCY))
        .unwrap_or(DEFAULT_HEAVY_CONCURRENCY);
    by_mem.min(tj).max(1)
}

fn heavy_concurrency_cap(total_jobs: usize, max_parallel: usize) -> usize {
    let env_cap = std::env::var("KLAW_DAG_CONCURRENCY")
        .ok()
        .and_then(|s| s.trim().parse::<usize>().ok())
        .filter(|&n| n > 0);
    let mem_budget = kmem::grant_mem_budget().or_else(kmem::cgroup_limit);
    heavy_concurrency_cap_with(total_jobs, max_parallel, env_cap, mem_budget)
}

fn run_dag<F>(tasks: Vec<DagTask>, base_jobs: i64, max_parallel: usize, on_step_done: F) -> (Vec<Value>, i32)
where
    F: Fn(&[Value]) + Send + Sync + 'static,
{
    run_dag_with(
        tasks,
        base_jobs,
        max_parallel,
        kmem::available_mem_bytes,
        || kmem::grant_mem_budget().or_else(kmem::cgroup_limit),
        std::time::Duration::from_secs(2),
        on_step_done,
    )
}

fn run_dag_with<F, MA, MC>(
    tasks: Vec<DagTask>,
    base_jobs: i64,
    max_parallel: usize,
    mem_avail_fn: MA,
    mem_cap_fn: MC,
    defer_wait: std::time::Duration,
    on_step_done: F,
) -> (Vec<Value>, i32)
where
    F: Fn(&[Value]) + Send + Sync + 'static,
    MA: Fn() -> Option<u64>,
    MC: Fn() -> Option<u64>,
{
    if tasks.is_empty() {
        return (Vec::new(), 0);
    }
    {
        let mut names: HashSet<&str> = HashSet::new();
        for t in &tasks {
            if !names.insert(t.name.as_str()) {
                eprintln!("DAG 작업 이름 중복: {}", t.name);
                return (Vec::new(), 1);
            }
        }
        for t in &tasks {
            for d in &t.deps {
                if !names.contains(d.as_str()) {
                    eprintln!("DAG 작업 {} 의 없는 의존성: {d}", t.name);
                    return (Vec::new(), 1);
                }
            }
        }
        // 순환 검사(DFS)
        fn visit<'a>(n: &'a str, deps: &HashMap<&'a str, &'a [String]>, state: &mut HashMap<&'a str, u8>) -> bool {
            match state.get(n) {
                Some(1) => return false,
                Some(2) => return true,
                _ => {}
            }
            state.insert(n, 1);
            for d in deps[n] {
                if !visit(d, deps, state) {
                    return false;
                }
            }
            state.insert(n, 2);
            true
        }
        let deps: HashMap<&str, &[String]> = tasks.iter().map(|t| (t.name.as_str(), t.deps.as_slice())).collect();
        let mut state: HashMap<&str, u8> = HashMap::new();
        for t in &tasks {
            if !visit(&t.name, &deps, &mut state) {
                eprintln!("DAG 의존성 순환: {}", t.name);
                return (Vec::new(), 1);
            }
        }
    }
    let total_init = effective_total_jobs(base_jobs);
    let dag_off = !env_flag("KLAW_DAG", true);
    let seq_mode = base_jobs == 1 || max_parallel == 1 || dag_off;
    let conc_cap = if seq_mode {
        1usize
    } else {
        heavy_concurrency_cap(total_init as usize, max_parallel)
    };
    let light_cap = if seq_mode { 1usize } else { conc_cap + 2 };
    let lake_cap = lake_concurrency_cap(conc_cap);

    let mut pending: Vec<(usize, DagTask)> = tasks.into_iter().enumerate().collect();
    let shared = Arc::new((
        Mutex::new(DagState {
            done: HashMap::new(),
            running: HashSet::new(),
            running_heavy: 0,
            running_lake: 0,
            running_gpu: 0,
            failed: false,
            first_err: 0,
        }),
        Condvar::new(),
    ));
    let on_done = Arc::new(on_step_done);
    let mut handles = Vec::new();

    loop {
        let mut to_spawn: Vec<(usize, DagTask, i64)> = Vec::new();
        {
            let (lock, cvar) = &*shared;
            let mut st = lock.lock().unwrap_or_else(|x| x.into_inner());
            loop {
                if st.failed {
                    if st.running.is_empty() {
                        break;
                    }
                    st = cvar.wait(st).unwrap_or_else(|x| x.into_inner());
                    continue;
                }
                if pending.is_empty() && st.running.is_empty() {
                    break;
                }
                let mut ready_heavy = 0usize;
                for (_, t) in &pending {
                    if t.heavy && t.deps.iter().all(|d| st.done.get(d).is_some_and(|(_, v)| v["rc"] == 0)) {
                        ready_heavy += 1;
                    }
                }
                let cur_total = effective_total_jobs(base_jobs);
                let planned = (st.running_heavy + ready_heavy).min(conc_cap).max(1);
                let per_jobs = (cur_total / planned as i64).max(1);
                let dag_mem_cap = mem_cap_fn();
                let mut avail_left = mem_avail_fn();
                let pre_running_lake = st.running_lake;
                let mut deferred_by_mem = false;

                let mut next_pending = Vec::with_capacity(pending.len());
                for (idx, t) in pending.drain(..) {
                    let deps_ok = t.deps.iter().all(|d| st.done.get(d).is_some_and(|(_, v)| v["rc"] == 0));
                    let gpu_lake_disjoint =
                        (!t.lake || st.running_gpu == 0) && (!t.uses_gpu || st.running_lake == 0);
                    let slot_ok = (!t.heavy || st.running_heavy < conc_cap) && (!t.lake || st.running_lake < lake_cap)
                        && gpu_lake_disjoint
                        && (t.heavy || st.running.len() < light_cap);
                    let mem_gated = t.heavy || t.lake;
                    let mem_ok = if !mem_gated {
                        true
                    } else if st.running_heavy == 0 && st.running_lake == 0 {
                        true
                    } else {
                        // 이번 틱에 이미 투입된 lake 는 avail_left 에서 몫을 뺐으므로, 이전부터 실행 중이던 pre_running_lake 만 동반 가중에 반영한다 (#630).
                        match avail_left {
                            Some(avail) => avail >= dag_mem_req(t.lake, pre_running_lake, dag_mem_cap),
                            None => true,
                        }
                    };
                    if deps_ok && gpu_lake_disjoint && slot_ok && mem_ok {
                        st.running.insert(t.name.clone());
                        if t.heavy {
                            st.running_heavy += 1;
                        }
                        if t.lake {
                            let _ = reclaim_gpu_before_lake(None);
                            st.running_lake += 1;
                        }
                        if t.uses_gpu {
                            st.running_gpu += 1;
                            kmem::enter_gpu_staging();
                        }
                        if mem_gated {
                            let reserve = dag_mem_req(t.lake, 0, dag_mem_cap);
                            avail_left = avail_left.map(|a| a.saturating_sub(reserve));
                        }
                        to_spawn.push((idx, t, per_jobs));
                    } else {
                        if deps_ok && slot_ok && !mem_ok {
                            deferred_by_mem = true;
                        }
                        next_pending.push((idx, t));
                    }
                }
                pending = next_pending;
                if !to_spawn.is_empty() {
                    break;
                }
                if st.running.is_empty() {
                    if !pending.is_empty() && !st.failed {
                        st.failed = true;
                        st.first_err = 1;
                    }
                    break;
                }
                if deferred_by_mem {
                    let (st_next, _) = cvar.wait_timeout(st, defer_wait).unwrap_or_else(|x| x.into_inner());
                    st = st_next;
                } else {
                    st = cvar.wait(st).unwrap_or_else(|x| x.into_inner());
                }
            }
            if to_spawn.is_empty() {
                break;
            }
        }

        for (idx, task, per_jobs) in to_spawn {
            let shared_c = Arc::clone(&shared);
            let on_done_c = Arc::clone(&on_done);
            let h = std::thread::spawn(move || {
                let t0 = Instant::now();
                let rc = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| (task.run)(per_jobs))) {
                    Ok(rc) => rc,
                    Err(_) => {
                        eprintln!("DAG 작업 {} 패닉: 실패로 전파합니다", task.name);
                        1
                    }
                };
                let secs = (t0.elapsed().as_secs_f64() * 10.0).round() / 10.0;
                if rc != 0 {
                    eprintln!("DAG 작업 {} 실패 (rc={rc})", task.name);
                }
                let step_val = json!({"name": task.name, "rc": rc, "seconds": secs});

                let (lock, cvar) = &*shared_c;
                let snapshot: Vec<Value> = {
                    let mut st = lock.lock().unwrap_or_else(|x| x.into_inner());
                    st.running.remove(&task.name);
                    if task.heavy && st.running_heavy > 0 {
                        st.running_heavy -= 1;
                    }
                    if task.lake && st.running_lake > 0 {
                        st.running_lake -= 1;
                    }
                    if task.uses_gpu && st.running_gpu > 0 {
                        st.running_gpu -= 1;
                        kmem::leave_gpu_staging();
                        if st.running_gpu == 0 {
                            let _ = reclaim_gpu_before_lake(None);
                        }
                    }
                    if rc != 0 && !st.failed {
                        st.failed = true;
                        st.first_err = rc;
                    }
                    st.done.insert(task.name, (idx, step_val));
                    let mut ordered: Vec<(usize, Value)> = st.done.values().cloned().collect();
                    ordered.sort_by_key(|(i, _)| *i);
                    ordered.into_iter().map(|(_, v)| v).collect()
                };
                on_done_c(&snapshot);
                cvar.notify_all();
            });
            handles.push(h);
        }
    }

    for h in handles {
        let _ = h.join();
    }
    let (lock, _) = &*shared;
    let st = lock.lock().unwrap_or_else(|x| x.into_inner());
    let mut ordered: Vec<(usize, Value)> = st.done.values().cloned().collect();
    ordered.sort_by_key(|(i, _)| *i);
    (ordered.into_iter().map(|(_, v)| v).collect(), st.first_err)
}

struct DirLock {
    _file: fs::File,
    #[cfg(not(unix))]
    lock_p: PathBuf,
}

impl DirLock {
    fn try_acquire(dir: &Path) -> R<Self> {
        let lock_p = dir.join(".kbuild.lock");
        #[cfg(not(unix))]
        let f = {
            // flock 이 없는 플랫폼: create_new 잠금 파일로 대신한다. 비정상 종료 뒤에는
            // 남은 .kbuild.lock 을 지워야 다시 돌릴 수 있음을 오류에 적는다 (#768).
            let mut f = fs::OpenOptions::new().create_new(true).write(true).open(&lock_p)
                .map_err(|x| format!("다른 빌드가 이미 실행 중이거나 잠금 파일이 남았습니다 ({}: {x})", lock_p.display()))?;
            let _ = writeln!(f, "{}", std::process::id());
            f
        };
        #[cfg(unix)]
        let f = fs::OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .open(&lock_p)
            .map_err(e("kbuild.lock open"))?;
        #[cfg(unix)]
        {
            use std::os::unix::io::AsRawFd;
            extern "C" {
                fn flock(fd: i32, operation: i32) -> i32;
            }
            const LOCK_EX: i32 = 2;
            const LOCK_NB: i32 = 4;
            let rc = unsafe { flock(f.as_raw_fd(), LOCK_EX | LOCK_NB) };
            if rc != 0 {
                return Err(format!(
                    "다른 빌드가 이미 실행 중입니다 ({}): .kbuild.lock 획득 실패",
                    dir.display()
                ));
            }
        }
        Ok(Self {
            _file: f,
            #[cfg(not(unix))]
            lock_p,
        })
    }
}

#[cfg(not(unix))]
impl Drop for DirLock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.lock_p);
    }
}

#[cfg(unix)]
impl Drop for DirLock {
    fn drop(&mut self) {
        use std::os::unix::io::AsRawFd;
        extern "C" {
            fn flock(fd: i32, operation: i32) -> i32;
        }
        const LOCK_UN: i32 = 8;
        unsafe {
            let _ = flock(self._file.as_raw_fd(), LOCK_UN);
        }
    }
}

fn run_full(argv: &[String]) -> i32 {
    let mut snap: Option<String> = None;
    let mut out: Option<String> = None;
    // 환경변수만으로 실행해도 하위 작업 캐시 분리와 run_cache_leases 잠금이
    // 적용되도록 cache_dir 를 KLAW_CACHE_DIR 로 초기화한다. --cache-dir 가
    // 있으면 아래에서 덮어쓴다. 쉼표 검증은 인자 파싱 뒤 cache_dir 전체에
    // 한 번만 한다 (#876).
    let mut cache_dir: Option<String> = std::env::var("KLAW_CACHE_DIR")
        .ok()
        .filter(|s| !s.trim().is_empty());
    let mut store_dir: Option<String> = None;
    let mut gpu_mode = match GpuMode::from_env() {
        Ok(m) => m,
        Err(msg) => {
            eprintln!("klaw-build full: {msg}");
            return 2;
        }
    };
    let mut jobs_n: i64 = 0;
    let mut lake = false;
    let mut replay = false;
    let mut lake_batch: usize = 0;
    let mut ordin_shard_max: usize = DEFAULT_ORDIN_SHARD_MAX;
    let mut max_parallel: usize = 0;
    let mut detc = false;
    let mut no_trty = false;
    let mut law_only = false;
    let mut no_docs = false;
    let mut no_bulk = false;
    let mut docs_filter: Option<Vec<String>> = None;
    let mut nts_prec: Option<String> = None;
    let mut no_sem = false;
    let mut no_lean = false;
    let mut date = String::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut i = 0;
    while i < argv.len() {
        let (k, inline) = match argv[i].split_once('=') {
            Some((k, v)) if k.starts_with("--") => (k.to_string(), Some(v.to_string())),
            _ => (argv[i].clone(), None),
        };
        if !seen.insert(k.clone()) {
            eprintln!("klaw-build full: 중복 인자: {k}");
            return 2;
        }
        macro_rules! val {
            () => {
                match &inline {
                    Some(v) => v.clone(),
                    None => {
                        i += 1;
                        match argv.get(i) {
                            Some(v) if !v.starts_with("--") => v.clone(),
                            _ => {
                                eprintln!("klaw-build full: {k} 값이 필요합니다");
                                return 2;
                            }
                        }
                    }
                }
            };
        }
        macro_rules! flag {
            () => {
                if inline.is_some() {
                    eprintln!("klaw-build full: {k} 는 값을 받지 않습니다");
                    return 2;
                }
            };
        }
        macro_rules! num {
            ($ty:ty) => {{
                let v = val!();
                match v.trim().parse::<$ty>() {
                    Ok(n) => n,
                    Err(_) => {
                        eprintln!("klaw-build full: {k} 숫자 값이 아닙니다: '{v}'");
                        return 2;
                    }
                }
            }};
        }
        match k.as_str() {
            "--snap" => snap = Some(val!()),
            "--out" => out = Some(val!()),
            "--jobs" => {
                let n = num!(i64);
                if n < 0 {
                    eprintln!("klaw-build full: --jobs 는 0 이상 정수여야 합니다: '{n}'");
                    return 2;
                }
                jobs_n = n;
            }
            "--lake" => { flag!(); lake = true }
            "--replay" => { flag!(); replay = true }
            "--no-trty" => { flag!(); no_trty = true }
            "--lake-batch" => lake_batch = num!(usize),
            "--ordin-shard-max" => ordin_shard_max = num!(usize),
            "--max-parallel" => max_parallel = num!(usize),
            "--detc" => { flag!(); detc = true }
            "--law-only" => { flag!(); law_only = true }
            "--no-docs" => { flag!(); no_docs = true }
            "--no-bulk" => { flag!(); no_bulk = true }
            "--docs" => {
                let v = val!();
                let mut list = Vec::new();
                for item in v.split(',').map(str::trim) {
                    if item.is_empty() || !klaw_xml::kdocs::is_valid_doc(item) || list.iter().any(|x| x == item) {
                        eprintln!("klaw-build full: 알 수 없는 --docs 유형: '{item}'");
                        return 2;
                    }
                    list.push(item.to_string());
                }
                docs_filter = Some(list);
            }
            "--no-sem" => { flag!(); no_sem = true }
            "--no-lean" => { flag!(); no_lean = true }
            "--date" => match parse_ymd(&val!()) {
                Ok(d) => date = d,
                Err(msg) => {
                    eprintln!("klaw-build full: {msg}");
                    return 2;
                }
            },
            "--cache-dir" => {
                let v = val!();
                if v.trim().is_empty() {
                    eprintln!("klaw-build full: --cache-dir 빈 값은 허용되지 않습니다");
                    return 2;
                }
                cache_dir = Some(v);
            }
            "--ext-docs" => { flag!(); }
            "--nts-prec" => {
                let v = val!();
                if v.trim().is_empty() {
                    eprintln!("klaw-build full: --nts-prec 빈 값은 허용되지 않습니다");
                    return 2;
                }
                nts_prec = Some(v);
            }
            "--store" => {
                let v = val!();
                if v.trim().is_empty() {
                    eprintln!("klaw-build full: --store 빈 값은 허용되지 않습니다");
                    return 2;
                }
                store_dir = Some(v);
            }
            "--gpu" => {
                let v = val!();
                let Some(m) = GpuMode::parse(&v) else {
                    eprintln!("klaw-build full: 잘못된 --gpu 값 '{v}' (off|local|cuda|rocm|wgpu|remote|auto)");
                    return 2;
                };
                gpu_mode = m;
            }
            other => {
                eprintln!("klaw-build full: 알 수 없는 인자: {other}");
                return 2;
            }
        }
        i += 1;
    }
    let (Some(snap), Some(out)) = (snap.filter(|v| !v.is_empty()), out.filter(|v| !v.is_empty())) else {
        eprintln!("usage: klaw-build full --snap DIR --out DIR [--jobs N] [--lake] [--replay] [--lake-batch N] [--ordin-shard-max N] [--max-parallel N] [--detc] [--no-trty] [--law-only] [--no-docs] [--no-bulk] [--docs K1,K2] [--no-sem] [--no-lean] [--date YYYYMMDD]");
        return 2;
    };
    if snap.contains(',') {
        eprintln!("klaw-build full: --snap 경로에는 쉼표(,)를 쓸 수 없습니다");
        return 2;
    }
    if out.contains(',') {
        eprintln!("klaw-build full: --out 경로에는 쉼표(,)를 쓸 수 없습니다");
        return 2;
    }
    if cache_dir.as_ref().is_some_and(|s| s.contains(',')) {
        eprintln!("klaw-build full: --cache-dir / KLAW_CACHE_DIR 경로에는 쉼표(,)를 쓸 수 없습니다");
        return 2;
    }
    // 아래에서 쉼표 구분 목록(자식 인자·klaw-store --sub-stores)에 들어가는 경로다 (#865).
    if store_dir.as_ref().is_some_and(|s| s.contains(',')) {
        eprintln!("klaw-build full: --store 경로에는 쉼표(,)를 쓸 수 없습니다");
        return 2;
    }
    if nts_prec.as_ref().is_some_and(|s| s.contains(',')) {
        eprintln!("klaw-build full: --nts-prec 경로에는 쉼표(,)를 쓸 수 없습니다");
        return 2;
    }
    if lake && no_lean {
        eprintln!("[주의] --no-lean 이 지정되어 --lake 검증 태스크는 생성하지 않습니다");
    }
    let snap_p = PathBuf::from(&snap);
    let out_p = PathBuf::from(&out);
    if let Err(e) = fs::create_dir_all(&out_p) {
        eprintln!("klaw-build full: mkdir {out}: {e}");
        return 1;
    }
    let _out_lock = match DirLock::try_acquire(&out_p) {
        Ok(l) => l,
        Err(msg) => {
            eprintln!("klaw-build full: {msg}");
            return 1;
        }
    };
    // 같은 영속 캐시를 공유하는 다른 out 빌드와의 GC·레코드 삭제 경합을 막는다 (#911).
    let _cache_lock = match acquire_cache_dir_lock(cache_dir.as_deref()) {
        Ok(l) => l,
        Err(msg) => {
            eprintln!("klaw-build full: {msg}");
            return 1;
        }
    };
    if date.is_empty() {
        date = infer_snap_date(&snap_p);
    }
    if let Err(msg) = check_basis_date(&date) {
        eprintln!("klaw-build full: {msg}");
        return 2;
    }
    let exe = match std::env::current_exe() {
        Ok(p) => p,
        Err(e) => { eprintln!("klaw-build full: current_exe: {e}"); return 1; }
    };
    let status_lock = Arc::new(Mutex::new(()));
    let out_status = out_p.clone();
    let snap_status = snap.clone();
    let status_shard_names: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let status_shard_names_c = Arc::clone(&status_shard_names);
    let gpu_str_status = gpu_mode.as_str();
    let save_status: Arc<dyn Fn(&[Value], &str) -> R<()> + Send + Sync> = Arc::new(move |steps: &[Value], result: &str| {
        let _g = status_lock.lock().unwrap();
        let shard_names_now = status_shard_names_c.lock().unwrap().clone();
        let mut st = json!({
            "driver": "rust",
            "src_hash": BUILD_SRC_HASH,
            "git_head": BUILD_GIT_HEAD,
            "snap": snap_status,
            "gpu_mode": gpu_str_status,
            "steps": steps,
            "result": result,
        });
        // 끝난 빌드에는 완료 시각을 오프셋과 함께 남긴다(#929).
        if result != "running" {
            insert_finished(&mut st, std::time::SystemTime::now());
        }
        if !shard_names_now.is_empty() {
            st.as_object_mut().unwrap().insert("ordin_shards".into(), json!(shard_names_now));
        }
        let p = out_status.join("build_status.json");
        write_status_atomic(&p, &indent1(&st))
    });
    if let Err(msg) = save_status(&[], "running") {
        eprintln!("klaw-build full: build_status.json 기록 실패: {msg}");
        return 1;
    }
    macro_rules! fail_full {
        ($($arg:tt)*) => {{
            eprintln!("klaw-build full: {}", format!($($arg)*));
            if let Err(e) = save_status(&[], "failed") {
                eprintln!("klaw-build full: build_status.json 실패 상태 기록 실패: {e}");
            }
            return 1;
        }};
    }

    let mut raw_dirs = Vec::new();
    let law_body = snap_p.join("law").join("body");
    match check_optional_dir(&law_body) {
        Ok(true) => raw_dirs.push(law_body.to_string_lossy().into_owned()),
        Ok(false) => {
            let law_root = snap_p.join("law");
            match check_optional_dir(&law_root) {
                Ok(true) => raw_dirs.push(law_root.to_string_lossy().into_owned()),
                Ok(false) => fail_full!("스냅샷에 law 디렉터리가 없습니다: {}", snap_p.display()),
                Err(msg) => fail_full!("{msg}"),
            }
        }
        Err(msg) => fail_full!("{msg}"),
    }
    let adm_body = snap_p.join("admrul").join("body");
    match check_optional_dir(&adm_body) {
        Ok(true) => raw_dirs.push(adm_body.to_string_lossy().into_owned()),
        Ok(false) => {}
        Err(msg) => fail_full!("{msg}"),
    }

    let mut shard_names: Vec<String> = Vec::new();
    let mut shard_dirs: Vec<PathBuf> = Vec::new();
    // run_full 이 들고 있는 영속 캐시 사용 잠금 (하위 태스크가 끝날 때까지 유지, #865).
    let mut run_cache_leases: Vec<CacheLease> = Vec::new();
    let ord_body = snap_p.join("ordin").join("body");
    let ord_exists = if law_only {
        false
    } else {
        match check_optional_dir(&ord_body) {
            Ok(v) => v,
            Err(msg) => fail_full!("{msg}"),
        }
    };
    let has_ordin = !law_only && ord_exists;
    if has_ordin && ordin_shard_max > 0 {
        let ord_files = match xml_files(&ord_body.to_string_lossy()) {
            Ok(v) => v,
            Err(msg) => fail_full!("{msg}"),
        };
        if ord_files.len() > ordin_shard_max {
            let with_reg: Vec<(String, String)> = ord_files
                .into_par_iter()
                .map(|f| {
                    let reg = extract_region(&f);
                    (f, reg)
                })
                .collect();
            let bins = pack_region_shards(with_reg, ordin_shard_max);
            if bins.len() > 1 {
                let shards_root = out_p.join("ordin").join("_shards");
                match materialize_shard_dirs(&bins, &shards_root) {
                    Ok(dirs) => {
                        shard_names = (0..dirs.len()).map(|idx| format!("p{idx:02}")).collect();
                        shard_dirs = dirs;
                        *status_shard_names.lock().unwrap() = shard_names.clone();
                    }
                    Err(msg) => fail_full!("자치법규 샤드 생성 실패: {msg}"),
                }
            }
        }
    }

    // law·비샤드 ordin 영속 파싱 캐시는 자식이 끝나도 문서 작업이 다시 읽으므로
    // 부모가 전 구간 사용 잠금을 들고 있는다. 자식 잠금만으로는 그 사이 다른
    // 빌드의 GC 가 지워 문서 작업이 캐시를 조용히 건너뛸 수 있다 (#876).
    // `--cache-dir` 유무와 무관하게 런타임 `parse_cache_ver`/`parse_ctx_ver` 를 먼저 확정해
    // `.pkl` 부재 시 `<out>/law/parse_ctx_v_<cver_rt>` 전달 필터도 자식 `Build::new` 와 정확히 일치시킨다 (#1054 B-NB1).
    let discovered_opt = match discover_env() {
        Ok(ev) => Some(ev),
        Err(x) => {
            if cache_dir.is_some() {
                fail_full!("런타임 캐시 버전 확인을 위한 환경 탐색 실패: {x}");
            }
            eprintln!("[주의] 런타임 캐시 버전 탐색 실패, 컴파일 시점 기본 버전을 사용합니다: {x}");
            None
        }
    };
    let pver_raw = discovered_opt
        .as_ref()
        .map(|ev| py_str(&ev.probe["parse_cache_ver"]))
        .unwrap_or_default();
    let cver_raw = discovered_opt
        .as_ref()
        .map(|ev| py_str(&ev.probe["parse_ctx_ver"]))
        .unwrap_or_default();
    let pver_rt = runtime_parse_cache_ver(&pver_raw);
    let full_parse_pkl_name = persistent_parse_pkl_name(&pver_raw);
    let cver_rt = if cver_raw.is_empty() {
        PARSE_CTX_VER_BASE.to_string()
    } else {
        cver_raw
    };
    if let Some(cd) = &cache_dir {
        let mut lease_targets = vec!["law"];
        if has_ordin && shard_dirs.is_empty() {
            lease_targets.push("ordin");
        }
        // 자식 빌드가 실제로 쓰는 런타임 버전 캐시를 부모가 전 구간 잠근다. 환경 탐색 실패를
        // 조용히 기본 버전 잠금으로 접으면 런타임 버전 캐시가 GC 보호 밖에 남으므로 실패를 드러낸다.
        let discovered = discovered_opt.as_ref().expect("checked above");
        let (_, base_sem_ver, ..) =
            compute_cache_versions(false, None, std::env::var_os("KLAW_KB_TERMS").as_deref());
        let sver_raw = py_str(&discovered.probe["sem_version"]);
        let sver_rt = if sver_raw.is_empty() {
            base_sem_ver.clone()
        } else {
            sver_raw
        };
        let mut lock_names = BTreeSet::new();
        lock_names.insert(format!("parse_v_{pver_rt}.pkl"));
        lock_names.insert(format!("parse_raw_v_{pver_rt}"));
        lock_names.insert(format!("parse_ctx_v_{cver_rt}"));
        lock_names.insert(format!("sem_v_{sver_rt}"));
        lock_names.insert(format!("parse_v_{PARSE_CACHE_VER_BASE}.pkl"));
        lock_names.insert(format!("sem_v_{base_sem_ver}"));
        // 자식 `Build::new` 은 `!no_lean` 이고 툴체인이 있으면 `lake_v_<hash>` 를 연결해 쓰고,
        // lake 작업은 자식 종료 뒤 부모에서 돌므로 부모가 이 잠금을 들고 있어야 GC 가 지우지 않는다.
        let toolchain_rt = py_str(&discovered.probe["lean_toolchain"]);
        if !no_lean && !toolchain_rt.is_empty() {
            let lake_version = hash_tag(&[toolchain_rt.as_bytes()]);
            lock_names.insert(format!("lake_v_{lake_version}"));
        }
        for sub in lease_targets {
            let sub_dir = PathBuf::from(cd).join(sub);
            if let Err(x) = fs::create_dir_all(&sub_dir) {
                fail_full!("{sub} 캐시 폴더 생성 실패: {x}");
            }
            for name in &lock_names {
                match acquire_cache_use_lock(&sub_dir, std::ffi::OsStr::new(name)) {
                    Ok(l) => run_cache_leases.push(l),
                    Err(msg) => fail_full!("{msg}"),
                }
            }
        }
    }

    let mut tasks: Vec<DagTask> = Vec::new();

    // 1. law + admrul (독립 루트 작업)
    let law_out = out_p.join("law");
    let exe_c = exe.clone();
    let raw_joined = raw_dirs.join(",");
    let law_out_s = law_out.to_string_lossy().into_owned();
    let date_c = date.clone();
    let law_cache_dir = cache_dir
        .as_ref()
        .map(|d| PathBuf::from(d).join("law").to_string_lossy().into_owned());
    let law_store_dir = store_dir
        .as_ref()
        .map(|d| PathBuf::from(d).join("law").to_string_lossy().into_owned());
    let law_default_pc = if cache_dir.is_none() && !law_only && !no_docs {
        Some(law_out.join("_parse_cache.pkl").to_string_lossy().into_owned())
    } else {
        None
    };
    let detc_dir_opt = if detc {
        let p = snap_p.join("detc").join("body");
        match check_optional_dir(&p) {
            Ok(true) => Some(p.to_string_lossy().into_owned()),
            Ok(false) => None,
            Err(msg) => fail_full!("{msg}"),
        }
    } else {
        None
    };
    let task_uses_gpu = gpu_mode.is_active() && !no_sem;
    let gpu_arg_s = gpu_mode.as_str().to_string();
    let gpu_law = gpu_arg_s.clone();
    let trty_dir_opt = if !no_trty {
        let p = snap_p.join("trty").join("body");
        match has_xml_files(&p) {
            Ok(true) => Some(p.to_string_lossy().into_owned()),
            Ok(false) => None,
            Err(msg) => fail_full!("{msg}"),
        }
    } else {
        None
    };
    let trty_for_law = trty_dir_opt.clone();
    tasks.push(DagTask {
        name: "law".into(),
        deps: vec![],
        heavy: true,
        lake: false,
        uses_gpu: task_uses_gpu,
        run: Box::new(move |per_jobs| {
            let mut args: Vec<String> = vec![
                "all".into(),
                "--raw".into(), raw_joined,
                "--out".into(), law_out_s,
                "--jobs".into(), per_jobs.to_string(),
                "--gpu".into(), gpu_law,
                "--incremental".into(),
                "--latest-mst".into(),
            ];
            if !date_c.is_empty() {
                args.extend(["--date".into(), date_c]);
            }
            if let Some(cd) = law_cache_dir {
                args.extend(["--cache-dir".into(), cd]);
            } else if let Some(pc) = law_default_pc {
                args.extend(["--parse-cache".into(), pc]);
            }
            if let Some(sd) = law_store_dir {
                args.extend(["--store".into(), sd]);
            }
            if no_sem { args.push("--no-sem".into()); }
            if no_lean { args.push("--no-lean".into()); }
            if let Some(d) = detc_dir_opt {
                args.extend(["--detc".into(), d]);
            }
            if let Some(t) = trty_for_law {
                args.extend(["--trty".into(), t]);
            }
            Command::new(&exe_c).args(&args).status().map(|s| s.code().unwrap_or(1)).unwrap_or(1)
        }),
    });
    if lake_task_enabled(lake, no_lean) {
        let lean_dir = law_out.join("lean");
        tasks.push(DagTask {
            name: "lake_law".into(),
            deps: vec!["law".into()],
            heavy: true,
            lake: true,
            uses_gpu: false,
            run: Box::new(move |per_jobs| run_lake_batched(&lean_dir, lake_batch, per_jobs, replay)),
        });
    }

    // 2. ordin (자치법규: 단일 또는 지역 샤드 병렬)
    let mut ordin_pc_for_docs: Option<PathBuf> = None;
    let mut ordin_state_for_docs: Option<PathBuf> = None;
    let mut ordin_dep_for_docs: Option<String> = None;
    if has_ordin {
        let ord_out = out_p.join("ordin");
        let ord_deleg_path = if !no_sem {
            let p = ord_out.join("_law_ordinance_delegations.jsonl");
            let law_dir_d = raw_dirs[0].clone();
            let p_c = p.clone();
            let exe_d = exe.clone();
            let date_d = date.clone();
            tasks.push(DagTask {
                name: "ord_deleg".into(),
                deps: vec![],
                heavy: false,
                lake: false,
                uses_gpu: false,
                run: Box::new(move |per_jobs| {
                    prepare_ordinance_delegations(&exe_d, &law_dir_d, &p_c, &date_d, per_jobs.max(1) as usize)
                }),
            });
            Some(p.to_string_lossy().into_owned())
        } else {
            None
        };
        if shard_dirs.is_empty() {
            ordin_dep_for_docs = Some("ordin".into());
            ordin_state_for_docs = Some(ord_out.join("state.json"));
            ordin_pc_for_docs = Some(if let Some(cd) = &cache_dir {
                PathBuf::from(cd)
                    .join("ordin")
                    .join(&full_parse_pkl_name)
            } else {
                ord_out.join("_parse_cache.pkl")
            });
            let exe_o = exe.clone();
            let ord_raw = ord_body.to_string_lossy().into_owned();
            let ctx0 = raw_dirs[0].clone();
            prune_stale_shard_dirs(&ord_out, &[]);
            let ord_out_s = ord_out.to_string_lossy().into_owned();
            let date_o = date.clone();
            let ord_deleg_o = ord_deleg_path.clone();
            let trty_for_ord = trty_dir_opt.clone();
            let ord_cache_dir = cache_dir
                .as_ref()
                .map(|d| PathBuf::from(d).join("ordin").to_string_lossy().into_owned());
            let ord_store_dir = store_dir
                .as_ref()
                .map(|d| PathBuf::from(d).join("ordin").to_string_lossy().into_owned());
            let gpu_ord = gpu_arg_s.clone();
            tasks.push(DagTask {
                name: "ordin".into(),
                deps: if ord_deleg_o.is_some() { vec!["ord_deleg".into()] } else { vec![] },
                heavy: true,
                lake: false,
                uses_gpu: task_uses_gpu,
                run: Box::new(move |per_jobs| {
                    let mut args: Vec<String> = vec![
                        "all".into(),
                        "--raw".into(), ord_raw,
                        "--context".into(), ctx0,
                        "--out".into(), ord_out_s,
                        "--jobs".into(), per_jobs.to_string(),
                        "--gpu".into(), gpu_ord,
                        "--incremental".into(),
                        "--latest-mst".into(),
                    ];
                    if let Some(od) = ord_deleg_o {
                        args.extend(["--ordinance-delegations".into(), od]);
                    }
                    if let Some(t) = trty_for_ord {
                        args.extend(["--trty".into(), t]);
                    }
                    if !date_o.is_empty() {
                        args.extend(["--date".into(), date_o]);
                    }
                    if let Some(cd) = ord_cache_dir {
                        args.extend(["--cache-dir".into(), cd]);
                    }
                    if let Some(sd) = ord_store_dir {
                        args.extend(["--store".into(), sd]);
                    }
                    if no_sem { args.push("--no-sem".into()); }
                    if no_lean { args.push("--no-lean".into()); }
                    Command::new(&exe_o).args(&args).status().map(|s| s.code().unwrap_or(1)).unwrap_or(1)
                }),
            });
            if lake_task_enabled(lake, no_lean) {
                let lean_dir = ord_out.join("lean");
                tasks.push(DagTask {
                    name: "lake_ordin".into(),
                    deps: vec!["ordin".into()],
                    heavy: true,
                    lake: true,
                    uses_gpu: false,
                    run: Box::new(move |per_jobs| run_lake_batched(&lean_dir, lake_batch, per_jobs, replay)),
                });
            }
        } else {
            let pc_path = if let Some(cd) = &cache_dir {
                let ord_cache = PathBuf::from(cd).join("ordin");
                if let Err(x) = fs::create_dir_all(&ord_cache) {
                    fail_full!("ordin 캐시 폴더 생성 실패: {x}");
                }
                let p_name = full_parse_pkl_name.clone();
                let ctx_p_name = format!("parse_ctx_v_{cver_rt}");
                for lock_item in [&p_name, &ctx_p_name] {
                    match acquire_cache_use_lock(&ord_cache, std::ffi::OsStr::new(lock_item)) {
                        Ok(l) => run_cache_leases.push(l),
                        Err(msg) => fail_full!("{msg}"),
                    }
                }
                gc_cache_versions(&ord_cache, "parse_v_", &p_name, 2);
                gc_cache_versions(&ord_cache, "parse_ctx_v_", &ctx_p_name, 2);
                ord_cache.join(&p_name).to_string_lossy().into_owned()
            } else {
                ord_out.join("_parse_cache.pkl").to_string_lossy().into_owned()
            };
            let p00_state = ord_out.join("p00").join("state.json").to_string_lossy().into_owned();
            ordin_pc_for_docs = Some(PathBuf::from(&pc_path));
            ordin_state_for_docs = Some(PathBuf::from(&p00_state));
            ordin_dep_for_docs = Some("ordin_p00".into());
            let mut shard_task_names = Vec::with_capacity(shard_dirs.len());
            for (idx, sdir) in shard_dirs.iter().enumerate() {
                let sname = format!("p{idx:02}");
                let tname = format!("ordin_{sname}");
                shard_task_names.push(tname.clone());
                let mut ctx_list = vec![raw_dirs[0].clone()];
                for (oi, odir) in shard_dirs.iter().enumerate() {
                    if oi != idx {
                        ctx_list.push(odir.to_string_lossy().into_owned());
                    }
                }
                let exe_s = exe.clone();
                let sraw = sdir.to_string_lossy().into_owned();
                let sctx = ctx_list.join(",");
                let sout = ord_out.join(&sname).to_string_lossy().into_owned();
                let pc_c = pc_path.clone();
                let p00_c = p00_state.clone();
                let date_s = date.clone();
                let ord_deleg_s = ord_deleg_path.clone();
                let trty_for_shard = trty_dir_opt.clone();
                let shard_cache_dir = cache_dir.as_ref().map(|d| {
                    PathBuf::from(d)
                        .join("ordin")
                        .join(&sname)
                        .to_string_lossy()
                        .into_owned()
                });
                let shard_store_dir = store_dir.as_ref().map(|d| {
                    PathBuf::from(d)
                        .join("ordin")
                        .join(&sname)
                        .to_string_lossy()
                        .into_owned()
                });
                let sname_tag = sname.clone();
                let is_p00 = idx == 0;
                let mut deps = Vec::new();
                if !is_p00 { deps.push("ordin_p00".into()); }
                if ord_deleg_s.is_some() { deps.push("ord_deleg".into()); }
                let gpu_shard = gpu_arg_s.clone();
                tasks.push(DagTask {
                    name: tname.clone(),
                    deps,
                    heavy: true,
                    lake: false,
                    uses_gpu: task_uses_gpu,
                    run: Box::new(move |per_jobs| {
                        let mut args: Vec<String> = vec![
                            "all".into(),
                            "--raw".into(), sraw,
                            "--context".into(), sctx,
                            "--out".into(), sout,
                            "--jobs".into(), per_jobs.to_string(),
                            "--gpu".into(), gpu_shard,
                            "--incremental".into(),
                            "--latest-mst".into(),
                            "--parse-cache".into(), pc_c,
                        ];
                        if let Some(od) = ord_deleg_s {
                            args.extend(["--ordinance-delegations".into(), od]);
                        }
                        if let Some(t) = trty_for_shard {
                            args.extend(["--trty".into(), t]);
                        }
                        if let Some(cd) = shard_cache_dir {
                            args.extend(["--cache-dir".into(), cd]);
                        }
                        if let Some(sd) = shard_store_dir {
                            args.extend(["--store".into(), sd, "--ordin-shard".into(), sname_tag]);
                        }
                        if !is_p00 {
                            args.push("--parse-cache-readonly".into());
                            args.extend(["--files-sha".into(), p00_c]);
                        }
                        if !date_s.is_empty() {
                            args.extend(["--date".into(), date_s]);
                        }
                        if no_sem { args.push("--no-sem".into()); }
                        if no_lean { args.push("--no-lean".into()); }
                        Command::new(&exe_s).args(&args).status().map(|s| s.code().unwrap_or(1)).unwrap_or(1)
                    }),
                });
                if lake_task_enabled(lake, no_lean) {
                    let lean_dir = ord_out.join(&sname).join("lean");
                    tasks.push(DagTask {
                        name: format!("lake_ordin_{sname}"),
                        deps: vec![tname],
                        heavy: true,
                        lake: true,
                        uses_gpu: false,
                        run: Box::new(move |per_jobs| run_lake_batched(&lean_dir, lake_batch, per_jobs, replay)),
                    });
                }
            }
            let ord_out_m = ord_out.clone();
            let snames_m = shard_names.clone();
            tasks.push(DagTask {
                name: "ordin_merge".into(),
                deps: shard_task_names,
                heavy: false,
                lake: false,
                uses_gpu: false,
                run: Box::new(move |_| match merge_ordin_summaries(&ord_out_m, &snames_m) {
                    Ok(()) => 0,
                    Err(msg) => {
                        eprintln!("klaw-build full: ordin_merge 실패: {msg}");
                        1
                    }
                }),
            });
        }
    }

    // 3. 비법령·확장 문서 (90종 kdocs 전체, #258/#419/#459/#486/#388)
    let mut doc_store_subdirs: Vec<PathBuf> = Vec::new();
    if !law_only && !no_docs {
        let ctx_joined = raw_dirs.join(",");
        let ctx_with_ordin = if !shard_dirs.is_empty() {
            // ordin 이 샤딩된 경우 shard_dirs 경로를 그대로 넘겨 ordin/p00/state.json 키와 일치시킨다 (#545).
            let mut parts = vec![ctx_joined.clone()];
            parts.extend(shard_dirs.iter().map(|d| d.to_string_lossy().into_owned()));
            parts.join(",")
        } else if ord_body.is_dir() {
            format!("{ctx_joined},{}", ord_body.to_string_lossy())
        } else {
            ctx_joined.clone()
        };
        let law_pc = if let Some(cd) = &cache_dir {
            PathBuf::from(cd)
                .join("law")
                .join(&full_parse_pkl_name)
        } else {
            law_out.join("_parse_cache.pkl")
        };
        let law_state = law_out.join("state.json");
        for &kind in klaw_xml::kdocs::KINDS {
            if no_bulk && klaw_xml::kdocs::is_bulk_kind(kind) {
                continue;
            }
            if let Some(df) = &docs_filter {
                if !df.iter().any(|x| x == kind) {
                    continue;
                }
            }
            let (mut doc_raw, is_list_fallback) = match resolve_doc_source(&snap_p, &raw_dirs, kind) {
                Ok(Some(v)) => v,
                Ok(None) => continue,
                Err(msg) => fail_full!("{msg}"),
            };
            if kind == "prec" && !is_list_fallback {
                if let Some(np) = &nts_prec {
                    if Path::new(np).is_dir() {
                        doc_raw = format!("{doc_raw},{np}");
                    }
                }
            }
            let doc_out = out_p.join(kind);
            let gpu_doc = gpu_arg_s.clone();
            let task_no_sem = no_sem || is_list_fallback || klaw_xml::kdocs::default_no_sem(kind);
            // 신규 스냅샷·보조 코퍼스·목록 폴백 코퍼스도 모두 Lean 검증·공리 감사에 참여시킨다 (#486).
            let task_no_lean = no_lean || is_list_fallback || klaw_xml::kdocs::default_no_lean(kind);
            let doc_uses_gpu = gpu_mode.is_active() && !task_no_sem;
            let needs_ctx = klaw_xml::kdocs::needs_law_context(kind);
            let is_ordinbyl = kind == "ordinbyl" && ord_body.is_dir();
            let ctx_for_kind = if is_ordinbyl { ctx_with_ordin.clone() } else { ctx_joined.clone() };
            let use_latest_mst = kind != "eflaw_history";
            let pass_date = !date.is_empty() && kind != "eflaw_upcoming";
            let mut deps = if needs_ctx { vec!["law".into()] } else { vec![] };
            if is_ordinbyl {
                if let Some(od) = &ordin_dep_for_docs {
                    deps.push(od.clone());
                }
            }
            let (pc_for_kind, state_for_kind): (Vec<PathBuf>, Vec<PathBuf>) = if is_ordinbyl {
                // ordinbyl 은 law/body + admrul/body + ordin 모두를 문맥으로 쓰므로 law 와 ordin 캐시·해시를 함께 전달한다 (#545).
                let mut pcs = vec![law_pc.clone()];
                let mut sts = vec![law_state.clone()];
                if let Some(opc) = &ordin_pc_for_docs {
                    pcs.push(opc.clone());
                }
                if let Some(ost) = &ordin_state_for_docs {
                    sts.push(ost.clone());
                }
                (pcs, sts)
            } else {
                (vec![law_pc.clone()], vec![law_state.clone()])
            };

            // 초대형 비법령 코퍼스(eflaw_history, ttSpecialDecc, ordinbyl, nlrc, prec, lstrmRltJo 등)는
            // 문서군별 상한(doc_shard_max_for)으로 자동 샤딩해 단일 태스크·Lean 빌드 메모리 폭주를 막고 summary.json 을 합친다 (#486, #549).
            let doc_shard_max = doc_shard_max_for(kind, ordin_shard_max);
            let mut doc_shard_dirs: Vec<PathBuf> = Vec::new();
            let mut doc_shard_names: Vec<String> = Vec::new();
            if doc_shard_max > 0 {
                let dfiles = match xml_files(&doc_raw) {
                    Ok(v) => v,
                    Err(msg) => fail_full!("{msg}"),
                };
                if ordin_shard_max > 0
                    && doc_shard_max > ordin_shard_max
                    && dfiles.len() > ordin_shard_max
                {
                    eprintln!(
                        "[주의] {kind} 샤드 상한은 {} (지정한 --ordin-shard-max {} 는 하한 {} 보다 작아 그대로 쓰지 않습니다)",
                        doc_shard_max, ordin_shard_max, DOC_SHARD_FLOOR
                    );
                }
                if dfiles.len() > doc_shard_max {
                    let bins: Vec<Vec<String>> = dfiles.chunks(doc_shard_max).map(|c| c.to_vec()).collect();
                    if bins.len() > 1 {
                        let shards_root = doc_out.join("_shards");
                        match materialize_shard_dirs(&bins, &shards_root) {
                            Ok(dirs) => {
                                doc_shard_names = (0..dirs.len()).map(|i| format!("p{i:02}")).collect();
                                doc_shard_dirs = dirs;
                            }
                            Err(msg) => fail_full!("{kind} 샤드 생성 실패: {msg}"),
                        }
                    }
                }
            }

            if doc_shard_dirs.is_empty() {
                prune_stale_shard_dirs(&doc_out, &[]);
                let doc_out_s = doc_out.to_string_lossy().into_owned();
                let exe_d = exe.clone();
                let ctx_d = ctx_for_kind;
                let date_d = date.clone();
                let kind_s = kind.to_string();
                let doc_cache_dir = cache_dir
                    .as_ref()
                    .map(|d| PathBuf::from(d).join("docs").join(kind).to_string_lossy().into_owned());
                let doc_store_dir = store_dir.as_ref().map(|d| {
                    let p = PathBuf::from(d).join("docs").join(kind);
                    doc_store_subdirs.push(p.clone());
                    p.to_string_lossy().into_owned()
                });
                let pc_c = pc_for_kind;
                let state_c = state_for_kind;
                let cver_doc = cver_rt.clone();
                tasks.push(DagTask {
                    name: kind_s.clone(),
                    deps,
                    heavy: true,
                    lake: false,
                    uses_gpu: doc_uses_gpu,
                    run: Box::new(move |per_jobs| {
                        let mut args: Vec<String> = vec![
                            "all".into(),
                            "--raw".into(), doc_raw,
                            "--doc".into(), kind_s,
                            "--out".into(), doc_out_s,
                            "--jobs".into(), per_jobs.to_string(),
                            "--gpu".into(), gpu_doc,
                            "--incremental".into(),
                        ];
                        if needs_ctx {
                            args.extend(["--context".into(), ctx_d]);
                            let pcs: Vec<String> = pc_c
                                .iter()
                                .filter(|p| {
                                    p.is_file()
                                        || p.parent().is_some_and(|d| {
                                            d.join(format!("parse_ctx_v_{cver_doc}")).is_dir()
                                        })
                                })
                                .map(|p| p.to_string_lossy().into_owned())
                                .collect();
                            if !pcs.is_empty() {
                                args.extend([
                                    "--parse-cache".into(),
                                    pcs.join(","),
                                    "--parse-cache-readonly".into(),
                                ]);
                            }
                            let sts: Vec<String> = state_c
                                .iter()
                                .filter(|p| p.is_file())
                                .map(|p| p.to_string_lossy().into_owned())
                                .collect();
                            if !sts.is_empty() {
                                args.extend(["--files-sha".into(), sts.join(",")]);
                            }
                        }
                        if use_latest_mst {
                            args.push("--latest-mst".into());
                        }
                        if pass_date {
                            args.extend(["--date".into(), date_d]);
                        }
                        if let Some(cd) = doc_cache_dir {
                            args.extend(["--cache-dir".into(), cd]);
                        }
                        if let Some(sd) = doc_store_dir {
                            args.extend(["--store".into(), sd]);
                        }
                        if task_no_sem { args.push("--no-sem".into()); }
                        if task_no_lean { args.push("--no-lean".into()); }
                        Command::new(&exe_d).args(&args).status().map(|s| s.code().unwrap_or(1)).unwrap_or(1)
                    }),
                });
                if lake_task_enabled(lake, task_no_lean) {
                    let lean_dir = doc_out.join("lean");
                    tasks.push(DagTask {
                        name: format!("lake_{kind}"),
                        deps: vec![kind.to_string()],
                        heavy: true,
                        lake: true,
                        uses_gpu: false,
                        run: Box::new(move |per_jobs| run_lake_batched(&lean_dir, lake_batch, per_jobs, replay)),
                    });
                }
            } else {
                let mut shard_task_names = Vec::with_capacity(doc_shard_dirs.len());
                for (idx, sdir) in doc_shard_dirs.iter().enumerate() {
                    let sname = format!("p{idx:02}");
                    let tname = format!("{kind}_{sname}");
                    shard_task_names.push(tname.clone());
                    let exe_d = exe.clone();
                    let sraw = sdir.to_string_lossy().into_owned();
                    let sout = doc_out.join(&sname).to_string_lossy().into_owned();
                    let ctx_d = ctx_for_kind.clone();
                    let date_d = date.clone();
                    let kind_s = kind.to_string();
                    let gpu_shard = gpu_doc.clone();
                    let shard_cache_dir = cache_dir.as_ref().map(|d| {
                        PathBuf::from(d)
                            .join("docs")
                            .join(kind)
                            .join(&sname)
                            .to_string_lossy()
                            .into_owned()
                    });
                    let shard_store_dir = store_dir.as_ref().map(|d| {
                        let p = PathBuf::from(d).join("docs").join(kind).join(&sname);
                        doc_store_subdirs.push(p.clone());
                        p.to_string_lossy().into_owned()
                    });
                    let pc_c = pc_for_kind.clone();
                    let state_c = state_for_kind.clone();
                    let cver_doc_shard = cver_rt.clone();
                    tasks.push(DagTask {
                        name: tname.clone(),
                        deps: deps.clone(),
                        heavy: true,
                        lake: false,
                        uses_gpu: doc_uses_gpu,
                        run: Box::new(move |per_jobs| {
                            let mut args: Vec<String> = vec![
                                "all".into(),
                                "--raw".into(), sraw,
                                "--doc".into(), kind_s,
                                "--out".into(), sout,
                                "--jobs".into(), per_jobs.to_string(),
                                "--gpu".into(), gpu_shard,
                                "--incremental".into(),
                            ];
                            if needs_ctx {
                                args.extend(["--context".into(), ctx_d]);
                                let pcs: Vec<String> = pc_c
                                    .iter()
                                    .filter(|p| {
                                        p.is_file()
                                            || p.parent().is_some_and(|d| {
                                                d.join(format!("parse_ctx_v_{cver_doc_shard}"))
                                                    .is_dir()
                                            })
                                    })
                                    .map(|p| p.to_string_lossy().into_owned())
                                    .collect();
                                if !pcs.is_empty() {
                                    args.extend([
                                        "--parse-cache".into(),
                                        pcs.join(","),
                                        "--parse-cache-readonly".into(),
                                    ]);
                                }
                                let sts: Vec<String> = state_c
                                    .iter()
                                    .filter(|p| p.is_file())
                                    .map(|p| p.to_string_lossy().into_owned())
                                    .collect();
                                if !sts.is_empty() {
                                    args.extend(["--files-sha".into(), sts.join(",")]);
                                }
                            }
                            if use_latest_mst {
                                args.push("--latest-mst".into());
                            }
                            if pass_date {
                                args.extend(["--date".into(), date_d]);
                            }
                            if let Some(cd) = shard_cache_dir {
                                args.extend(["--cache-dir".into(), cd]);
                            }
                            if let Some(sd) = shard_store_dir {
                                args.extend(["--store".into(), sd]);
                            }
                            if task_no_sem { args.push("--no-sem".into()); }
                            if task_no_lean { args.push("--no-lean".into()); }
                            Command::new(&exe_d).args(&args).status().map(|s| s.code().unwrap_or(1)).unwrap_or(1)
                        }),
                    });
                    if lake_task_enabled(lake, task_no_lean) {
                        let lean_dir = doc_out.join(&sname).join("lean");
                        tasks.push(DagTask {
                            name: format!("lake_{kind}_{sname}"),
                            deps: vec![tname],
                            heavy: true,
                            lake: true,
                            uses_gpu: false,
                            run: Box::new(move |per_jobs| run_lake_batched(&lean_dir, lake_batch, per_jobs, replay)),
                        });
                    }
                }
                let doc_out_m = doc_out.clone();
                let snames_m = doc_shard_names;
                let kind_m = kind.to_string();
                tasks.push(DagTask {
                    name: format!("{kind}_merge"),
                    deps: shard_task_names,
                    heavy: false,
                    lake: false,
                    uses_gpu: false,
                    run: Box::new(move |_| match merge_shard_summaries(&doc_out_m, &snames_m, false) {
                        Ok(()) => 0,
                        Err(msg) => {
                            eprintln!("klaw-build full: {kind_m}_merge 실패: {msg}");
                            1
                        }
                    }),
                });
            }
        }
    }

    let save_cb = Arc::clone(&save_status);
    let (steps, mut rc) = run_dag(tasks, jobs_n, max_parallel, move |snap_steps| {
        if let Err(e) = save_cb(snap_steps, "running") {
            eprintln!("klaw-build full: build_status.json 진행 상태 기록 실패: {e}");
        }
    });
    if rc != 0 {
        let errs = invalidate_sibling_states(&out_p, cache_dir.as_deref().map(Path::new), &steps);
        if !errs.is_empty() {
            eprintln!("klaw-build full: 성공한 형제 단계 state.json 무효화 오류: {}", errs.join("; "));
        }
    }
    if rc == 0 {
        if let Some(sd) = &store_dir {
            let sroot = PathBuf::from(sd);
            let mut sub_dirs = vec![sroot.join("law")];
            if has_ordin {
                if shard_names.is_empty() {
                    sub_dirs.push(sroot.join("ordin"));
                } else {
                    for sh in &shard_names {
                        sub_dirs.push(sroot.join("ordin").join(sh));
                    }
                }
            }
            sub_dirs.extend(doc_store_subdirs);
            let abrv_src = snap_p.join("lsAbrv").join("catalog.jsonl");
            if abrv_src.is_file() {
                let _ = fs::create_dir_all(&sroot);
                let _ = fs::copy(&abrv_src, sroot.join("_ls_abrv.jsonl"));
            }
            if let Err(msg) = slice::merge_store_manifests(&sroot, &sub_dirs) {
                eprintln!("klaw-build full: store laws_manifest 병합 실패: {msg}");
                let errs = invalidate_sibling_states(&out_p, cache_dir.as_deref().map(Path::new), &steps);
                if !errs.is_empty() {
                    eprintln!("klaw-build full: 성공한 형제 단계 state.json 무효화 오류: {}", errs.join("; "));
                }
                if let Err(e) = save_status(&steps, "failed") { eprintln!("klaw-build full: build_status.json 실패 상태 기록 실패: {e}"); }
                return 1;
            }
            let active_subs: Vec<String> = sub_dirs
                .iter()
                .filter(|d| d.join("CURRENT").is_file())
                .map(|d| d.to_string_lossy().into_owned())
                .collect();
            if !active_subs.is_empty() {
                let exe_bin = Path::new(&exe)
                    .parent()
                    .map(|p| p.join(format!("klaw-store{}", std::env::consts::EXE_SUFFIX)))
                    .filter(|p| is_exec(p));
                let rust_root = std::env::var("KLAW_RUST_ROOT")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
                    .map(PathBuf::from)
                    .unwrap_or_else(|| {
                        Path::new(&exe)
                            .parent()
                            .and_then(|p| p.parent())
                            .and_then(|p| p.parent())
                            .map(PathBuf::from)
                            .unwrap_or_else(|| PathBuf::from("rust"))
                    });
                if let Some(sbin) = exe_bin.or_else(|| find_klaw_store_bin(&rust_root)) {
                    let mut mcmd: Vec<String> = vec![
                        "merge".into(),
                        "--sub-stores".into(),
                        active_subs.join(","),
                        "--store".into(),
                        sd.clone(),
                    ];
                    if date.len() == 8 && date.is_ascii() {
                        mcmd.extend([
                            "--snap-date".into(),
                            format!("{}-{}-{}", &date[0..4], &date[4..6], &date[6..8]),
                        ]);
                    }
                    let rc_m = Command::new(&sbin)
                        .args(&mcmd)
                        .status()
                        .map(|s| s.code().unwrap_or(1))
                        .unwrap_or(1);
                    if rc_m != 0 {
                        eprintln!("klaw-build full: klaw-store merge 실패 (exit {rc_m})");
                        let errs = invalidate_sibling_states(&out_p, cache_dir.as_deref().map(Path::new), &steps);
                        if !errs.is_empty() {
                            eprintln!("klaw-build full: 성공한 형제 단계 state.json 무효화 오류: {}", errs.join("; "));
                        }
                        if let Err(e) = save_status(&steps, "failed") { eprintln!("klaw-build full: build_status.json 실패 상태 기록 실패: {e}"); }
                        return 1;
                    }
                }
            }
        }
    }
    if let Err(e) = save_status(&steps, if rc == 0 { "ok" } else { "failed" }) {
        eprintln!("klaw-build full: build_status.json 기록 실패: {e}");
        if rc == 0 {
            rc = 1;
        }
    }
    if rc != 0 {
        let failed: Vec<String> = steps
            .iter()
            .filter(|st| st.get("rc").and_then(Value::as_i64).unwrap_or(0) != 0)
            .map(|st| format!("{} (rc={})", py_str(&st["name"]), py_str(&st["rc"])))
            .collect();
        if failed.len() > 1 {
            eprintln!("klaw-build full: 실패한 작업 {}개: {}", failed.len(), failed.join(", "));
        }
    }
    rc
}

/// 선택적 스냅샷 하위 디렉터리 존재 여부를 확인한다 (#865).
/// 경로가 아예 없을 때(NotFound)만 Ok(false)로 두고,
/// 일반 파일·깨진 심볼릭 링크·권한 오류 등은 빈 코퍼스로 접지 않고 Err 로 알린다.
fn check_optional_dir(p: &Path) -> R<bool> {
    match fs::symlink_metadata(p) {
        Err(x) if x.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(x) => return Err(format!("입력 디렉터리 {}: {x}", p.display())),
        Ok(_) => {}
    }
    match fs::metadata(p) {
        Err(x) => Err(format!("입력 디렉터리 {}: {x}", p.display())),
        Ok(m) if m.is_dir() => Ok(true),
        Ok(_) => Err(format!("입력 디렉터리가 아닙니다: {}", p.display())),
    }
}

/// 디렉터리 안에 XML 파일이 있는지 본다. 없는 디렉터리(NotFound)는 Ok(false),
/// 읽기·메타데이터·링크 오류는 Err 로 알린다 (#865). 실제 수집기 `xml_files` 와 같은 기준을 쓴다.
fn has_xml_files(dir: &Path) -> R<bool> {
    fn walk(dir: &Path, visited: &mut HashSet<PathBuf>) -> R<bool> {
        let canon = fs::canonicalize(dir).map_err(|x| format!("입력 디렉터리 {}: {x}", dir.display()))?;
        if !visited.insert(canon) {
            return Ok(false);
        }
        let rd = fs::read_dir(dir).map_err(|x| format!("입력 디렉터리 {}: {x}", dir.display()))?;
        let mut ents = Vec::new();
        for ent in rd {
            let ent = ent.map_err(|x| format!("입력 디렉터리 {}: {x}", dir.display()))?;
            let p = ent.path();
            let ft = ent.file_type().map_err(|x| format!("{}: {x}", p.display()))?;
            let lossy = ent.file_name().to_string_lossy().into_owned();
            ents.push((ft.is_symlink(), lossy, ft, p, ent.file_name()));
        }
        ents.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        for (is_sym, lossy, ft, p, name_os) in ents {
            if lossy.starts_with('.') {
                continue;
            }
            let is_dir = if is_sym {
                fs::metadata(&p)
                    .map_err(|x| format!("{}: {x}", p.display()))?
                    .is_dir()
            } else {
                ft.is_dir()
            };
            let name = match name_os.into_string() {
                Ok(n) => n,
                Err(_) => {
                    if is_dir || lossy.to_ascii_lowercase().ends_with(".xml") {
                        return Err(format!("비UTF-8 파일 이름은 수집할 수 없습니다: {}", p.display()));
                    }
                    continue;
                }
            };
            if is_dir {
                if walk(&p, visited)? {
                    return Ok(true);
                }
            } else if name.to_ascii_lowercase().ends_with(".xml") {
                let m = fs::metadata(&p).map_err(|x| format!("{}: {x}", p.display()))?;
                if !m.is_file() {
                    return Err(format!("일반 파일이 아닌 XML 입력: {}", p.display()));
                }
                return Ok(true);
            }
        }
        Ok(false)
    }
    if !check_optional_dir(dir)? {
        return Ok(false);
    }
    walk(dir, &mut HashSet::new())
}

/// 스냅샷 안에서 `kind` 문서의 원문 경로와 목록 폴백 여부를 결정한다.
/// 디렉터리 읽기 오류는 빈 디렉터리로 접지 않고 Err 로 전파한다 (#865).
fn resolve_doc_source(snap_p: &Path, raw_dirs: &[String], kind: &str) -> R<Option<(String, bool)>> {
    if kind == "licbyl" {
        if !check_optional_dir(&snap_p.join("licbyl"))? {
            return Ok(None);
        }
        if has_xml_files(Path::new(&raw_dirs[0]))? {
            return Ok(Some((raw_dirs[0].clone(), false)));
        }
        let list_d = snap_p.join("licbyl").join("list");
        return Ok(has_xml_files(&list_d)?.then(|| (list_d.to_string_lossy().into_owned(), true)));
    }
    if kind == "admbyl" {
        if !check_optional_dir(&snap_p.join("admbyl"))? {
            return Ok(None);
        }
        let adm_body = snap_p.join("admrul").join("body");
        if has_xml_files(&adm_body)? {
            return Ok(Some((adm_body.to_string_lossy().into_owned(), false)));
        }
        let list_d = snap_p.join("admbyl").join("list");
        return Ok(has_xml_files(&list_d)?.then(|| (list_d.to_string_lossy().into_owned(), true)));
    }
    if kind == "ordinbyl" {
        if !check_optional_dir(&snap_p.join("ordinbyl"))? {
            return Ok(None);
        }
        let ord_body = snap_p.join("ordin").join("body");
        if has_xml_files(&ord_body)? {
            return Ok(Some((ord_body.to_string_lossy().into_owned(), false)));
        }
        let list_d = snap_p.join("ordinbyl").join("list");
        return Ok(has_xml_files(&list_d)?.then(|| (list_d.to_string_lossy().into_owned(), true)));
    }
    if klaw_xml::kdocs::category_of(kind) == Some(klaw_xml::kdocs::DocCategory::Catalog) {
        let list_d = snap_p.join(kind).join("list");
        return Ok(has_xml_files(&list_d)?.then(|| (list_d.to_string_lossy().into_owned(), true)));
    }
    let body_d = snap_p.join(kind).join("body");
    if has_xml_files(&body_d)? {
        return Ok(Some((body_d.to_string_lossy().into_owned(), false)));
    }
    let list_d = snap_p.join(kind).join("list");
    Ok(has_xml_files(&list_d)?.then(|| (list_d.to_string_lossy().into_owned(), true)))
}

struct TempDirGuard(PathBuf);
impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = remove_dir_all_safe(&self.0);
    }
}

/// 자식을 기다리기 전에 오류로 빠져나가도 kill/wait 해서 고아·좀비를 남기지 않는다 (#917).
struct ChildGuard(Option<std::process::Child>);

impl ChildGuard {
    fn new(child: std::process::Child) -> Self {
        Self(Some(child))
    }

    fn child_mut(&mut self) -> &mut std::process::Child {
        self.0.as_mut().expect("child guard")
    }

    fn wait(mut self) -> std::io::Result<std::process::ExitStatus> {
        let mut c = self.0.take().expect("child guard");
        c.wait()
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Some(mut c) = self.0.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

fn prepare_ordinance_delegations(exe: &Path, law_dir: &str, out_jsonl: &Path, basis_date: &str, jobs: usize) -> i32 {
    match prepare_ordinance_delegations_impl(exe, law_dir, out_jsonl, basis_date, jobs) {
        Ok(()) => 0,
        Err(msg) => {
            // 실패해도 기존 산출물은 보존한다. 후속 ordin 작업은 이 작업에 의존하므로
            // 실패 시 막히고, 오래된 파일이 조용히 쓰이지 않는다 (#876).
            eprintln!("ord_deleg: {msg}");
            1
        }
    }
}

/// 자치법규 위임 준비 (#865): 출력 부모 디렉터리를 먼저 만들고, 쓰기·flush·자식 출력 파싱 오류를
/// 조용히 넘기지 않고 실패로 낸다. 결과 파일은 임시 파일에 써서 원자적으로 바꾼다.
fn prepare_ordinance_delegations_impl(exe: &Path, law_dir: &str, out_jsonl: &Path, basis_date: &str, jobs: usize) -> R<()> {
    check_basis_date(basis_date)?;
    let parent = match out_jsonl.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    fs::create_dir_all(parent).map_err(|x| format!("create_dir_all {}: {x}", parent.display()))?;
    let files = xml_files(law_dir)?;
    if files.is_empty() {
        write_atomic(out_jsonl, b"")?;
        return Ok(());
    }
    let tmp = make_unique_dir(parent, "_ord_deleg_tmp-")?;
    let _guard = TempDirGuard(tmp.clone());
    let list_p = tmp.join("list.txt");
    let list_body: String = files.iter().map(|f| format!("{f}\n")).collect();
    write_bytes(&list_p, list_body.as_bytes())?;
    let raw_laws_p = tmp.join("raw_laws.jsonl");
    let laws_p = tmp.join("laws.jsonl");
    let xml_bin = resolve_tool_bin(exe, "klaw-xml", "klaw-xml");
    let sem_bin = resolve_tool_bin(exe, "klaw-sem", "klaw-sem");
    let child = Command::new(&xml_bin)
        .args(["parse", "--list", &list_p.to_string_lossy(), "--jobs", &jobs.max(1).to_string()])
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|x| format!("klaw-xml spawn: {x}"))?;
    let mut child = ChildGuard::new(child);
    let Some(stdout) = child.child_mut().stdout.take() else {
        return Err("klaw-xml stdout 이 없습니다".into());
    };
    let mut rlw = BufWriter::new(File::create(&raw_laws_p).map_err(|x| format!("raw_laws.jsonl create: {x}"))?);
    // 동일 kind:id 중 최신 판본만 남기기 위해 raw_laws.jsonl 에 흘려 기록하고 오프셋만 보관한다 (#411).
    let mut offset: u64 = 0;
    let mut best_by_key: IndexMap<String, (EditionRank, u64, usize)> = IndexMap::new();
    let mut surviving_kinds: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut no_id_spans: Vec<(u64, usize)> = Vec::new();
    let mut seen_rows: usize = 0;
    let mut parse_err: Option<String> = None;
    {
        let mut lines = BufReader::new(stdout).lines();
        loop {
            let line = match lines.next() {
                None => break,
                Some(Err(x)) => {
                    parse_err = Some(format!("klaw-xml 출력 읽기 실패: {x}"));
                    break;
                }
                Some(Ok(l)) => l,
            };
            if line.trim().is_empty() {
                continue;
            }
            let row: Value = match serde_json::from_str(&line) {
                Ok(v) => v,
                Err(x) => {
                    parse_err = Some(format!("klaw-xml 출력 JSON 행이 손상됐습니다: {x}"));
                    break;
                }
            };
            let file = row.get("file").and_then(|x| x.as_str()).unwrap_or("").to_string();
            if let Some(er) = row.get("err").and_then(|x| x.as_str()) {
                parse_err = Some(format!("klaw-xml 법령 파싱 오류 ({file}): {er}"));
                break;
            }
            let Some(law) = row.get("law") else {
                parse_err = Some(format!("klaw-xml 출력에 law 키가 없습니다 ({file})"));
                break;
            };
            if law.is_null() {
                parse_err = Some(format!("klaw-xml 출력의 law 가 null 입니다 ({file})"));
                break;
            }
            let law_str = law.to_string();
            let bytes = law_str.as_bytes();
            let meta = match parse_law_dedup_meta(bytes, &file) {
                Ok(m) => m,
                Err(msg) => {
                    parse_err = Some(msg);
                    break;
                }
            };
            seen_rows += 1;
            if let Err(x) = rlw.write_all(bytes).and_then(|_| rlw.write_all(b"\n")) {
                parse_err = Some(format!("raw_laws.jsonl 쓰기 실패: {x}"));
                break;
            }
            let span = (offset, bytes.len());
            offset += bytes.len() as u64 + 1;
            if truthy(Some(&meta.id)) {
                let raw_id = id_str(&meta.id);
                let kind = meta.kind.as_deref().unwrap_or("").trim().to_string();
                let dkey = dedup_key_parts(&raw_id, &kind);
                surviving_kinds.entry(raw_id).or_default().insert(kind);
                let eff_raw = meta.effective.as_deref().unwrap_or("");
                let prom = prom8_from_parts(
                    meta.prom_date.as_deref(),
                    meta.eff_clause.as_ref().and_then(|ec| ec.prom.as_deref()),
                );
                let rank = edition_rank_parts_prom(true, eff_raw, &prom, &file, basis_date);
                match best_by_key.get(&dkey) {
                    Some((prev_rank, _, _)) if prev_rank >= &rank => {}
                    _ => {
                        best_by_key.insert(dkey, (rank, span.0, span.1));
                    }
                }
            } else {
                no_id_spans.push(span);
            }
        }
    }
    let flush_raw = rlw.flush().map_err(|x| format!("raw_laws.jsonl flush: {x}"));
    drop(rlw);
    if let Some(msg) = parse_err {
        // 출력이 손상됐으면 자식이 더 실행 중일 수 있다. 기다리지 않고 끊어 오류로 낸다 (#917).
        drop(child);
        return Err(msg);
    }
    let st_xml = child.wait().map_err(|x| format!("klaw-xml wait: {x}")).map(|s| s.code().unwrap_or(1));
    flush_raw?;
    let st_xml = st_xml?;
    if st_xml != 0 {
        return Err(format!("klaw-xml exit {st_xml}"));
    }
    if seen_rows != files.len() {
        return Err(format!("klaw-xml 출력 행 수 불일치: 예상 {}, 실제 {seen_rows}", files.len()));
    }
    let id_remap = canonical_id_map(&surviving_kinds);
    let mut rf = File::open(&raw_laws_p).map_err(|x| format!("raw_laws.jsonl open: {x}"))?;
    let mut lw = BufWriter::new(File::create(&laws_p).map_err(|x| format!("laws.jsonl create: {x}"))?);
    let mut spans: Vec<(u64, usize, Option<String>)> = best_by_key
        .into_iter()
        .map(|(dkey, (_, off, len))| (off, len, id_remap.get(&dkey).cloned()))
        .collect();
    spans.extend(no_id_spans.into_iter().map(|(off, len)| (off, len, None)));
    spans.sort_unstable_by_key(|(off, _, _)| *off);
    for (off, len, remap_id) in spans {
        let buf = read_at(&mut rf, off, len)?;
        if let Some(canon_id) = remap_id {
            let mut law: Value = serde_json::from_slice(&buf).map_err(|x| format!("laws.jsonl 행 손상: {x}"))?;
            let raw_id = id_str(&law["id"]);
            if let Some(obj) = law.as_object_mut() {
                obj.insert("id".into(), Value::String(canon_id));
                obj.insert("raw_id".into(), Value::String(raw_id));
            }
            let out_line = std_line(&law);
            lw.write_all(&out_line).map_err(|x| format!("laws.jsonl 쓰기: {x}"))?;
        } else {
            lw.write_all(&buf).and_then(|_| lw.write_all(b"\n")).map_err(|x| format!("laws.jsonl 쓰기: {x}"))?;
        }
    }
    lw.flush().map_err(|x| format!("laws.jsonl flush: {x}"))?;
    drop(lw);
    let st_sem = Command::new(&sem_bin)
        .args([
            "ord-deleg",
            "--laws", &laws_p.to_string_lossy(),
            "--out", &tmp.to_string_lossy(),
        ])
        .status()
        .map(|s| s.code().unwrap_or(1))
        .unwrap_or(1);
    if st_sem != 0 {
        return Err(format!("klaw-sem exit {st_sem}"));
    }
    let produced = tmp.join("ordinance_delegations.jsonl");
    // 종료 코드 0 인데 산출이 없으면 "위임 없음"(빈 파일)과 구분해 실패로 낸다 (#876).
    if !produced.is_file() {
        return Err(format!("klaw-sem exit 0 인데 산출 파일이 없습니다: {}", produced.display()));
    }
    if let Err(rename_err) = fs::rename(&produced, out_jsonl) {
        // 다른 파일 시스템 등으로 rename 이 안 되면 내용을 읽어 원자적으로 다시 쓴다.
        let bytes = fs::read(&produced).map_err(|x| format!("ordinance_delegations 읽기: {x}"))?;
        write_atomic(out_jsonl, &bytes).map_err(|x| format!("{rename_err}: {x}"))?;
    }
    Ok(())
}

fn run_summary(argv: &[String]) -> i32 {
    if argv.len() != 1 {
        eprintln!("usage: klaw-build summary <OUT>");
        return 2;
    }
    let out = Path::new(&argv[0]);
    if !out.is_dir() {
        eprintln!("klaw-build summary: 디렉터리가 없습니다: {}", out.display());
        return 1;
    }
    let mut shown = 0usize;
    let mut summary_shown = 0usize;
    let mut bad = false;
    let status_p = out.join("build_status.json");
    if status_p.exists() {
        match read_json(&status_p) {
            Ok(st) => {
                let result = py_str(&st["result"]);
                println!("- 구동기: `{}` (head `{}`, src `{}`), 결과: `{}`",
                         py_str(&st["driver"]), py_str(&st["git_head"]), py_str(&st["src_hash"]), result);
                if let Some(steps) = st["steps"].as_array() {
                    for step in steps {
                        let rc_ok = step.get("rc").and_then(Value::as_i64) == Some(0);
                        println!("  - {}: rc={}, {}s", py_str(&step["name"]), py_str(&step["rc"]), py_str(&step["seconds"]));
                        if !rc_ok {
                            bad = true;
                        }
                    }
                }
                if result != "ok" {
                    eprintln!("klaw-build summary: 빌드 결과가 ok 가 아닙니다: `{result}`");
                    bad = true;
                }
                shown += 1;
            }
            Err(x) => {
                eprintln!("klaw-build summary: {x}");
                return 1;
            }
        }
    }
    for sub in ["law", "ordin"] {
        let sp = out.join(sub).join("summary.json");
        if !sp.exists() {
            continue;
        }
        match read_json(&sp) {
            Ok(s) => {
                // 필수 칸(laws·refs·faults)이 없으면 성공으로 보고하지 않는다 (#865).
                let ok = s.get("laws").and_then(Value::as_i64).is_some_and(|n| n >= 0)
                    && s.get("refs").and_then(Value::as_i64).is_some_and(|n| n >= 0)
                    && s.get("faults").is_some_and(Value::is_object);
                if !ok {
                    eprintln!("klaw-build summary: {} 에 필수 칸(laws·refs·faults)이 없습니다", sp.display());
                    bad = true;
                    shown += 1;
                    summary_shown += 1;
                    continue;
                }
                let articles = summary_articles_total(&s);
                println!("- `{sub}`: 법령 {}, 조 {articles}, 참조 {}, 오류 {}",
                         py_str(&s["laws"]), py_str(&s["refs"]), py_str(&s["faults"]));
                shown += 1;
                summary_shown += 1;
            }
            Err(x) => {
                eprintln!("klaw-build summary: {x}");
                return 1;
            }
        }
    }
    if shown == 0 || summary_shown == 0 {
        eprintln!("klaw-build summary: 요약 파일이 없습니다: {}", out.display());
        return 1;
    }
    if bad {
        return 1;
    }
    0
}

fn main() {
    let argv: Vec<String> = match std::env::args_os().skip(1).map(|a| a.into_string()).collect::<Result<_, _>>() {
        Ok(v) => v,
        Err(_) => {
            eprintln!("klaw-build: 비UTF-8 인자는 받을 수 없습니다");
            std::process::exit(2);
        }
    };
    if argv.first().map(|x| x.as_str()) == Some("--build-info") {
        if argv.len() != 1 {
            eprintln!("usage: klaw-build --build-info");
            std::process::exit(2);
        }
        let info = json!({
            "driver": "rust",
            "src_hash": BUILD_SRC_HASH,
            "git_head": BUILD_GIT_HEAD,
        });
        println!("{info}");
        return;
    }
    if argv.first().map(|x| x.as_str()) == Some("full") {
        std::process::exit(run_full(&argv[1..]));
    }
    if argv.first().map(|x| x.as_str()) == Some("slice") {
        std::process::exit(slice::run_slice(&argv[1..]));
    }
    if argv.first().map(|x| x.as_str()) == Some("summary") {
        std::process::exit(run_summary(&argv[1..]));
    }
    if argv.first().map(|x| x.as_str()) == Some("knp-add") {
        // klaw-build knp-add CACHE TEMPLATES KIWI_VERSION KNP_HASH: _knp_cache.pkl 에 템플릿 줄을 흘려 덧붙임(시험·측정용)
        if argv.len() != 5 {
            eprintln!("usage: klaw-build knp-add CACHE TEMPLATES KIWI_VERSION KNP_HASH");
            std::process::exit(2);
        }
        match knpcache::add(Path::new(&argv[1]), Path::new(&argv[2]), &argv[3..5]) {
            Ok((n, kept)) => println!("{{\"added\": {n}, \"kept_old\": {kept}}}"),
            Err(x) => {
                eprintln!("knp-add: {x}");
                std::process::exit(1);
            }
        }
        return;
    }
    let a = parse_args(&argv);
    // Build::new 및 env_setup 보다 먼저 출력 디렉터리 잠금을 잡아 경쟁을 막는다 (#768).
    // 단순 인자·초기 검사 실패는 산출물을 건드리지 않으므로 이전 성공
    // build_stages.json 을 미완료로 덮지 않는다. 캐시 준비처럼 산출물을
    // 바꾸기 시작한 뒤의 실패만 Build::new 가 미완료로 표시한다 (#876).
    let out_dir = PathBuf::from(&a.out);
    if let Err(x) = fs::create_dir_all(&out_dir) {
        eprintln!("klaw-build: mkdir {}: {x}", out_dir.display());
        std::process::exit(1);
    }
    let _out_lock = match DirLock::try_acquire(&out_dir) {
        Ok(l) => l,
        Err(m) => {
            eprintln!("klaw-build: {m}");
            std::process::exit(1);
        }
    };
    let env = match env_setup(&a) {
        Ok(x) => x,
        Err(m) => {
            eprintln!("{m}");
            std::process::exit(1)
        }
    };
    let cache_dir_opt = a
        .cache_dir
        .clone()
        .or_else(|| std::env::var("KLAW_CACHE_DIR").ok().filter(|s| !s.trim().is_empty()));
    let _cache_lock = match acquire_cache_dir_lock(cache_dir_opt.as_deref()) {
        Ok(l) => l,
        Err(m) => {
            eprintln!("klaw-build: {m}");
            std::process::exit(1);
        }
    };
    let mut b = match Build::new(a, env) {
        Ok(x) => x,
        Err(m) => {
            eprintln!("klaw-build: {m}");
            std::process::exit(1)
        }
    };
    let _ = &b.env.rust_root;
    if let Err(m) = run_build(&mut b) {
        eprintln!("klaw-build: {m}");
        std::process::exit(1)
    }
}

#[cfg(test)]
#[path = "../buildsig.rs"]
mod buildsig;

#[cfg(test)]
mod tests {
    use super::*;

    const TEST_CARGO_LOCK: &str = "version = 3\n\n[[package]]\nname = \"klaw-xml\"\nversion = \"0.1.0\"\n\n[[package]]\nname = \"ksem-front\"\nversion = \"0.1.0\"\n\n[[package]]\nname = \"klaw-norm\"\nversion = \"0.1.0\"\n\n[[package]]\nname = \"serde_json\"\nversion = \"1.0.0\"\n";
    use std::sync::Barrier;

    fn mk_temp_dir(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("klaw_build_test_{}_{}", tag, std::process::id()));
        let _ = remove_dir_all_safe(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    fn pack_src_with(body: &str) -> String {
        format!(
            "pub const PACK_SEMANTIC_VER: &str = \"pack-ast-v1\";\nfn inject_file_and_future_flags(x: u32) -> u32 {{ x }}\nfn remove_key_preserve_order(x: u32) -> u32 {{ x }}\nfn ascii_decimal_digits(x: u32) -> u32 {{ x }}\n{body}"
        )
    }

    fn test_pack_sources(parse_pack_rs: &str) -> super::buildsig::KlawPackSources<'_> {
        super::buildsig::KlawPackSources {
            parse_pack_rs,
            conv_rs: "pub fn pv_to_json(x: u32) -> u32 { x + 1 }\npub fn law_to_pv(x: u32) -> u32 { x }",
            pickle_rs: "pub fn stream_entries(x: u32) -> u32 { x + 1 }",
            pyjson_rs: "pub fn std_line(x: u32) -> u32 { x + 1 }",
            pack_cargo_toml: "",
        }
    }

    #[test]
    fn dag_runs_independent_tasks_concurrently() {
        let bar = Arc::new(Barrier::new(2));
        let b1 = Arc::clone(&bar);
        let b2 = Arc::clone(&bar);
        let tasks = vec![
            DagTask {
                name: "first".into(),
                deps: vec![],
                heavy: true,
                lake: false,
                uses_gpu: false,
                run: Box::new(move |_| {
                    b1.wait();
                    0
                }),
            },
            DagTask {
                name: "second".into(),
                deps: vec![],
                heavy: true,
                lake: false,
                uses_gpu: false,
                run: Box::new(move |_| {
                    b2.wait();
                    0
                }),
            },
        ];
        // 호스트 가용 메모리가 적은 환경에서도 메모리 백프레셔가 두 작업을 직렬화해 교착하지 않도록
        // 충분한 가용 메모리를 준다.
        const G: u64 = 1 << 30;
        let (steps, rc) = run_dag_with(
            tasks,
            4,
            2,
            || Some(64 * G),
            || Some(64 * G),
            std::time::Duration::from_millis(10),
            |_| {},
        );
        assert_eq!(rc, 0);
        assert_eq!(steps.len(), 2);
        assert_eq!(steps[0]["name"], "first");
        assert_eq!(steps[1]["name"], "second");
    }

    #[test]
    fn dag_respects_deps_and_fail_fast() {
        let ran_c = Arc::new(Mutex::new(false));
        let ran_c2 = Arc::clone(&ran_c);
        let tasks = vec![
            DagTask {
                name: "a".into(),
                deps: vec![],
                heavy: true,
                lake: false,
                uses_gpu: false,
                run: Box::new(|_| 7),
            },
            DagTask {
                name: "b".into(),
                deps: vec!["a".into()],
                heavy: true,
                lake: false,
                uses_gpu: false,
                run: Box::new(move |_| {
                    *ran_c2.lock().unwrap() = true;
                    0
                }),
            },
        ];
        let (steps, rc) = run_dag(tasks, 4, 2, |_| {});
        assert_eq!(rc, 7);
        assert_eq!(steps.len(), 1);
        assert_eq!(steps[0]["name"], "a");
        assert!(!*ran_c.lock().unwrap());
    }

    #[test]
    fn dag_sequential_when_max_parallel_one() {
        let active = Arc::new(Mutex::new(0usize));
        let max_seen = Arc::new(Mutex::new(0usize));
        let make = |name: &str| {
            let a = Arc::clone(&active);
            let m = Arc::clone(&max_seen);
            DagTask {
                name: name.into(),
                deps: vec![],
                heavy: true,
                lake: false,
                uses_gpu: false,
                run: Box::new(move |_| {
                    {
                        let mut g = a.lock().unwrap();
                        *g += 1;
                        let mut mg = m.lock().unwrap();
                        *mg = (*mg).max(*g);
                    }
                    std::thread::sleep(std::time::Duration::from_millis(20));
                    *a.lock().unwrap() -= 1;
                    0
                }),
            }
        };
        let (steps, rc) = run_dag(vec![make("t1"), make("t2")], 4, 1, |_| {});
        assert_eq!(rc, 0);
        assert_eq!(steps.len(), 2);
        assert_eq!(*max_seen.lock().unwrap(), 1);
    }

    #[test]
    fn dag_serializes_lake_tasks_under_default_cap() {
        let active_lake = Arc::new(Mutex::new(0usize));
        let max_lake = Arc::new(Mutex::new(0usize));
        let make_lake = |name: &str| {
            let a = Arc::clone(&active_lake);
            let m = Arc::clone(&max_lake);
            DagTask {
                name: name.into(),
                deps: vec![],
                heavy: true,
                lake: true,
                uses_gpu: false,
                run: Box::new(move |_| {
                    {
                        let mut g = a.lock().unwrap();
                        *g += 1;
                        let mut mg = m.lock().unwrap();
                        *mg = (*mg).max(*g);
                    }
                    std::thread::sleep(std::time::Duration::from_millis(25));
                    *a.lock().unwrap() -= 1;
                    0
                }),
            }
        };
        let (steps, rc) = run_dag(
            vec![make_lake("lake_law"), make_lake("lake_ordin_p00"), make_lake("lake_detc")],
            8,
            4,
            |_| {},
        );
        assert_eq!(rc, 0);
        assert_eq!(steps.len(), 3);
        assert_eq!(*max_lake.lock().unwrap(), 1);
    }

    #[test]
    fn pack_region_shards_keeps_regions_together_and_balances() {
        let items = vec![
            ("s1.xml".into(), "서울".into()),
            ("s2.xml".into(), "서울".into()),
            ("s3.xml".into(), "서울".into()),
            ("b1.xml".into(), "부산".into()),
            ("b2.xml".into(), "부산".into()),
            ("d1.xml".into(), "대구".into()),
        ];
        let bins = pack_region_shards(items, 3);
        assert_eq!(bins.len(), 2);
        let in_b0 = bins[0].iter().filter(|x| x.starts_with('s')).count();
        let in_b1 = bins[1].iter().filter(|x| x.starts_with('s')).count();
        assert!(in_b0 == 3 || in_b1 == 3);
    }

    #[test]
    fn collect_lake_modules_splits_kernel_and_generated() {
        let dir = mk_temp_dir("lake_mods");
        fs::create_dir_all(dir.join("KLawC/Core")).unwrap();
        fs::create_dir_all(dir.join("KLawC/Theories")).unwrap();
        fs::create_dir_all(dir.join("KLawC/Shards")).unwrap();
        for f in [
            "KLawC/Core.lean",
            "KLawC/Core/Level.lean",
            "KLawC/Theories.lean",
            "KLawC/AuditCmd.lean",
            "KLawC/Audit.lean",
            "KLawC/Shards/S01.lean",
            "KLawC/Shards/S00.lean",
        ] {
            fs::write(dir.join(f), "-- stub\n").unwrap();
        }
        let (kern, gen) = collect_lake_modules(&dir);
        assert_eq!(kern, vec!["KLawC.Core", "KLawC.Theories", "KLawC.AuditCmd"]);
        assert_eq!(gen, vec!["KLawC.Shards.S00", "KLawC.Shards.S01"]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn parse_args_accepts_parse_cache_readonly_without_changing_sig() {
        let a1 = parse_args(&[
            "all".into(),
            "--raw".into(), "tests/samples/sample".into(),
            "--out".into(), "/tmp/o1".into(),
        ]);
        let a2 = parse_args(&[
            "all".into(),
            "--raw".into(), "tests/samples/sample".into(),
            "--out".into(), "/tmp/o1".into(),
            "--parse-cache-readonly".into(),
        ]);
        assert!(!a1.parse_cache_readonly);
        assert!(a2.parse_cache_readonly);
        assert_eq!(a1.raw, a2.raw);
        assert_eq!(a1.out, a2.out);
    }

    #[test]
    fn pack_region_shards_splits_oversized_single_region() {
        let items = vec![
            ("a.xml".into(), "_other".into()),
            ("b.xml".into(), "_other".into()),
            ("c.xml".into(), "_other".into()),
            ("d.xml".into(), "_other".into()),
            ("e.xml".into(), "_other".into()),
        ];
        let bins = pack_region_shards(items, 2);
        assert_eq!(bins.len(), 3);
        assert!(bins.iter().all(|b| !b.is_empty() && b.len() <= 2));
        let total: usize = bins.iter().map(|b| b.len()).sum();
        assert_eq!(total, 5);
    }

    #[test]
    fn dedup_key_and_edition_rank_separate_kind_and_pick_latest() {
        let old_law = json!({
            "id": "001234",
            "kind": "법률",
            "effective": "20240101",
            "eff_clause": {"prom": [2023, 12, 1]}
        });
        let new_law = json!({
            "id": "001234",
            "kind": "법률",
            "effective": "20250101",
            "eff_clause": {"prom": [2024, 12, 1]}
        });
        let admrul = json!({
            "id": "001234",
            "kind": "훈령",
            "effective": "20240101"
        });
        assert_eq!(dedup_key(&old_law), "법률:001234");
        assert_eq!(dedup_key(&admrul), "훈령:001234");
        assert_ne!(dedup_key(&old_law), dedup_key(&admrul));
        assert!(
            edition_rank(&new_law, "/a/200001.xml", true, "")
                > edition_rank(&old_law, "/a/200002.xml", true, "")
        );
        // 동일 시행일·공포일이면 MST 번호가 큰 쪽이 최신
        assert!(
            edition_rank(&old_law, "/a/200002.xml", true, "")
                > edition_rank(&old_law, "/a/200001.xml", true, "")
        );

        // school/public/pi: 서로 다른 행정규칙ID 여도 같은 (org, name)이면 한 키로 묶이고, 다른 기관이면 분리된다 (#495)
        let s_old = json!({"id": "SCHOOL_101", "doc": "school", "org": "서울과학기술대학교", "name": "사무분장 규정", "kind": "학교규정", "effective": "20220301"});
        let s_new = json!({"id": "SCHOOL_205", "doc": "school", "org": "서울과학기술대학교", "name": "사무분장규정", "kind": "학교규정", "effective": "20250301"});
        let s_other_org = json!({"id": "SCHOOL_309", "doc": "school", "org": "전남대학교", "name": "사무분장 규정", "kind": "학교규정", "effective": "20240301"});
        assert_eq!(edition_dedup_key(&s_old, "school", true), edition_dedup_key(&s_new, "school", true));
        assert_ne!(edition_dedup_key(&s_old, "school", true), edition_dedup_key(&s_other_org, "school", true));
        // 문맥(is_raw == false) 법령은 기존 (kind, id) 키를 유지한다
        assert_eq!(edition_dedup_key(&old_law, "school", false), "법률:001234");
    }

    #[test]
    fn merge_ordin_summaries_recomputes_rates_and_dedups_skipped() {
        let dir = mk_temp_dir("merge_ordin_rates");
        fs::create_dir_all(dir.join("p00")).unwrap();
        fs::create_dir_all(dir.join("p01")).unwrap();
        let s0 = json!({
            "laws": 10,
            "law_articles": {"A": 5, "B": 3},
            "refs": 4,
            "faults": 1,
            "duplicate_skipped": ["dup1", "dup2"],
            "duplicate_skipped_count": 2
        });
        let s1 = json!({
            "laws": 10,
            "law_articles": {"C": 7},
            "refs": 6,
            "faults": 2,
            "duplicate_skipped": ["dup1", "dup3"],
            "duplicate_skipped_count": 2
        });
        write_bytes(&dir.join("p00/summary.json"), &indent1(&s0)).unwrap();
        write_bytes(&dir.join("p01/summary.json"), &indent1(&s1)).unwrap();

        let c0 = json!({
            "grammar_version": "v1", "np_layer": false, "conflict_group_schema": 1,
            "units": 100,
            "parsed": 90,
            "coverage": 0.9, "coverage_defined": true,
            "by_unit": {"clause": {"ok": 90, "fail": 10, "rate": 0.9}}
        });
        let c1 = json!({
            "grammar_version": "v1", "np_layer": false, "conflict_group_schema": 1,
            "units": 100,
            "parsed": 80,
            "coverage": 0.8, "coverage_defined": true,
            "by_unit": {"clause": {"ok": 80, "fail": 20, "rate": 0.8}}
        });
        write_bytes(&dir.join("p00/coverage.json"), &indent1(&c0)).unwrap();
        write_bytes(&dir.join("p01/coverage.json"), &indent1(&c1)).unwrap();

        merge_ordin_summaries(&dir, &["p00".into(), "p01".into()]).unwrap();

        let ms = read_json(&dir.join("summary.json")).unwrap();
        assert_eq!(ms["duplicate_skipped_count"].as_i64(), Some(3));
        assert_eq!(ms["duplicate_skipped"].as_array().unwrap().len(), 3);
        assert_eq!(summary_articles_total(&ms), 15);

        let mc = read_json(&dir.join("coverage.json")).unwrap();
        assert_eq!(mc["units"].as_i64(), Some(200));
        assert_eq!(mc["parsed"].as_i64(), Some(170));
        let cov = mc["coverage"].as_f64().unwrap();
        assert!((cov - 0.85).abs() < 1e-6 && cov <= 1.0);
        let rate = mc["by_unit"]["clause"]["rate"].as_f64().unwrap();
        assert!((rate - 0.85).abs() < 1e-6 && rate <= 1.0);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn merge_ordin_summaries_sums_counts() {
        let dir = mk_temp_dir("merge_sum");
        for (sh, lid, arts, refs, ok, rt) in [("p00", "L1", 10, 5, 4, 4), ("p01", "L2", 20, 7, 6, 3)] {
            let sd = dir.join(sh);
            fs::create_dir_all(&sd).unwrap();
            fs::write(
                sd.join("summary.json"),
                format!(
                    "{{\"laws\": 10, \"law_articles\": {{\"{lid}\": {arts}}}, \"roundtrip_checked\": {rt}, \"roundtrip_ok\": {rt}, \"refs\": {refs}, \"refs_ok\": {ok}, \"faults\": {{\"A/x\": 1}}}}"
                ),
            )
            .unwrap();
            fs::write(sd.join("coverage.json"), format!("{{\"units\": {arts}, \"parsed\": 1, \"coverage\": 0.1, \"coverage_defined\": true, \"grammar_version\": \"v\", \"np_layer\": false, \"conflict_group_schema\": 1}}")).unwrap();
        }
        merge_ordin_summaries(&dir, &["p00".into(), "p01".into()]).unwrap();
        let s = read_json(&dir.join("summary.json")).unwrap();
        assert_eq!(s["laws"], 10);
        assert_eq!(s["law_articles"]["L1"], 10);
        assert_eq!(s["law_articles"]["L2"], 20);
        assert_eq!(s["roundtrip_checked"], 7);
        assert_eq!(s["roundtrip_ok"], 7);
        assert_eq!(s["refs"], 12);
        assert_eq!(s["refs_ok"], 10);
        assert_eq!(s["faults"]["A/x"], 2);
        assert_eq!(s["shards"], json!(["p00", "p01"]));
        let c = read_json(&dir.join("coverage.json")).unwrap();
        assert_eq!(c["units"], 30);
        assert_eq!(c["parsed"], 2);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn compute_cache_versions_tracks_np_avail_and_kb_terms() {
        let (p1, s1, r1, k1, pipe1) = compute_cache_versions(false, None, None);
        let (p2, s2, r2, k2, pipe2) = compute_cache_versions(true, Some("/tmp/model_a"), None);
        // parse_cache_ver 와 sem_version 은 np_avail 에 무관하게 유지
        assert_eq!(p1, p2);
        assert_eq!(s1, s2);
        // rec_ver 는 np_avail 동적 반영 (#382)
        assert_ne!(r1, r2);
        assert!(r1.ends_with(",false]"));
        assert!(r2.ends_with(",true]"));
        // knp_hash 는 모델 경로 반영
        assert_ne!(k1, k2);
        assert_eq!(pipe1, pipe2);

        // KLAW_KB_TERMS 변경 시 sem_version/rec_ver/pipeline_ver 는 바뀌고 parse_cache_ver 는 유지 (#300/#382)
        let dir = mk_temp_dir("kb_salt");
        let rules_a = dir.join("rules_a.json");
        let rules_b = dir.join("rules_b.json");
        fs::write(&rules_a, br#"{"aliases":{"a":"b"}}"#).unwrap();
        fs::write(&rules_b, br#"{"aliases":{"a":"c"}}"#).unwrap();
        let (pa, sa, ra, _, pipea) = compute_cache_versions(false, None, rules_a.to_str().map(std::ffi::OsStr::new));
        let (pb, sb, rb, _, pipeb) = compute_cache_versions(false, None, rules_b.to_str().map(std::ffi::OsStr::new));
        assert_eq!(pa, pb);
        assert_ne!(sa, sb);
        assert_ne!(ra, rb);
        assert_ne!(pipea, pipeb);
        // 옛 하드코딩 상수가 아닌지 확인
        assert_ne!(s1, "06e70337dd8be46f");
        assert_ne!(p1, "2da0c2e6ae02b01d");
        assert_ne!(pipe1, "84de0d78d62e161a");
        // 끄는 값 철자는 대소문자를 가리지 않는다(#903).
        let (_, s_upper, _, _, pipe_upper) = compute_cache_versions(false, None, Some(std::ffi::OsStr::new("FALSE")));
        let (_, s_off, _, _, pipe_off) = compute_cache_versions(false, None, Some(std::ffi::OsStr::new("off")));
        assert_eq!(s_upper, s_off);
        assert_eq!(pipe_upper, pipe_off);
        assert_ne!(s_upper, s1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn issue_903_env_flag_tokens_and_kiwi_env_paths() {
        let key = "KLAW_BUILD_TEST_FLAG_903";
        for off in ["0", "false", "FALSE", "off", "no", "disabled", ""] {
            std::env::set_var(key, off);
            assert!(!env_flag(key, true) || off.is_empty(), "{off}");
            if off.is_empty() {
                assert!(env_flag(key, true), "빈 값은 기본값");
            }
        }
        std::env::set_var(key, "1");
        assert!(env_flag(key, false));
        std::env::set_var(key, "flase");
        assert!(!env_flag(key, false));
        std::env::remove_var(key);

        assert!(matches!(env_kiwi_path_os("X", None), KiwiEnvPath::Unset));
        assert!(matches!(
            env_kiwi_path_os("X", Some(std::ffi::OsString::from(""))),
            KiwiEnvPath::Unset
        ));
        assert!(matches!(
            env_kiwi_path_os("X", Some(std::ffi::OsString::from("/nope"))),
            KiwiEnvPath::Value(_)
        ));
        // 지정한 경로가 없으면 시스템 후보로 폴백하지 않고 오류를 돌려준다(#903).
        let dir = mk_temp_dir("kiwi903");
        let missing = dir.join("missing").to_string_lossy().into_owned();
        assert!(check_kiwi_lib_path(&missing).is_err());
        assert!(check_kiwi_model_path(&missing).is_err());
        let lib = dir.join("libkiwi.so");
        fs::write(&lib, b"x").unwrap();
        assert!(check_kiwi_lib_path(lib.to_str().unwrap()).is_ok());
        assert!(check_kiwi_model_path(dir.to_str().unwrap()).is_ok());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn persistent_cache_splits_paths_and_gcs_old_versions() {
        let dir = mk_temp_dir("persist_cache");
        let cache = dir.join("cache");
        let out = dir.join("out");
        fs::create_dir_all(cache.join("sem_v_0000000000000001")).unwrap();
        fs::create_dir_all(cache.join("sem_v_0000000000000002")).unwrap();
        fs::create_dir_all(cache.join("sem_v_0000000000000003")).unwrap();
        fs::write(cache.join("parse_v_0000000000000001.pkl"), b"1").unwrap();
        fs::write(cache.join("parse_v_0000000000000002.pkl"), b"2").unwrap();
        fs::write(cache.join("parse_v_0000000000000003.pkl"), b"3").unwrap();

        fs::create_dir_all(cache.join("sem_v_userdata")).unwrap();
        fs::write(cache.join("parse_v_mine.pkl"), b"x").unwrap();
        let mut pc = None;
        let _lease = prepare_persistent_cache(&cache, &out, &mut pc, "curp", "curs", "curl", true, 2).unwrap();
        assert!(cache.join("sem_v_userdata").is_dir(), "사용자 디렉터리는 gc 대상이 아님");
        assert!(cache.join("parse_v_mine.pkl").is_file(), "사용자 파일은 gc 대상이 아님");
        assert_eq!(pc.as_deref(), Some(cache.join("parse_v_curp.pkl").to_str().unwrap()));
        assert!(cache.join("sem_v_curs").is_dir());
        #[cfg(unix)]
        {
            assert!(fs::symlink_metadata(out.join("sem")).unwrap().file_type().is_symlink());
        }
        let sem_dirs: Vec<_> = fs::read_dir(&cache)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("sem_v_"))
            .collect();
        assert_eq!(sem_dirs.len(), 3, "최신 2개 버전 + 사용자 디렉터리 유지");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn persistent_cache_links_lake_and_restores_state_across_fresh_out() {
        let dir = mk_temp_dir("persist_lake_state");
        let cache = dir.join("cache");
        let out1 = dir.join("out1");
        let mut pc = None;
        prepare_persistent_cache(&cache, &out1, &mut pc, "curp", "curs", "0123456789abcdef", true, 2).unwrap();
        // 첫 실행이 .lake 산출물과 state.json 을 남긴 상황을 흉내 낸다.
        fs::create_dir_all(out1.join("lean/.lake/build")).unwrap();
        fs::write(out1.join("lean/.lake/build/KLawC.olean"), b"olean").unwrap();
        fs::write(out1.join("state.json"), br#"{"sha256": {}, "files_sha256": {}, "args_sig": [], "edges": []}"#).unwrap();
        copy_file_atomic_warn(&out1.join("state.json"), &cache.join("state.json"), "test");

        // 출력 디렉터리가 지워진 다음 실행: 새 out 에서 .lake 와 state 가 이어져야 한다.
        let out2 = dir.join("out2");
        let mut pc2 = None;
        prepare_persistent_cache(&cache, &out2, &mut pc2, "curp", "curs", "0123456789abcdef", true, 2).unwrap();
        #[cfg(unix)]
        assert_eq!(fs::read(out2.join("lean/.lake/build/KLawC.olean")).unwrap(), b"olean");
        assert_eq!(fs::read(out2.join("state.json")).unwrap(), fs::read(cache.join("state.json")).unwrap());
        #[cfg(unix)]
        assert!(fs::symlink_metadata(out2.join("lean/.lake")).unwrap().file_type().is_symlink());

        // 툴체인 버전이 다르면 다른 .lake 디렉터리를 쓴다.
        let out3 = dir.join("out3");
        let mut pc3 = None;
        prepare_persistent_cache(&cache, &out3, &mut pc3, "curp", "curs", "fedcba9876543210", true, 2).unwrap();
        assert!(!out3.join("lean/.lake/build/KLawC.olean").exists());

        // --no-lean 이면 lean 디렉터리를 만들지 않는다.
        let out4 = dir.join("out4");
        let mut pc4 = None;
        prepare_persistent_cache(&cache, &out4, &mut pc4, "curp", "curs", "0123456789abcdef", false, 2).unwrap();
        assert!(!out4.join("lean").exists());

        // 실제 경로인 .lake 는 덮어쓰지 않는다.
        let out5 = dir.join("out5");
        fs::create_dir_all(out5.join("lean/.lake")).unwrap();
        fs::write(out5.join("lean/.lake/mine"), b"mine").unwrap();
        let mut pc5 = None;
        prepare_persistent_cache(&cache, &out5, &mut pc5, "curp", "curs", "0123456789abcdef", true, 2).unwrap();
        assert_eq!(fs::read(out5.join("lean/.lake/mine")).unwrap(), b"mine");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn persistent_cache_preserves_existing_out_state_into_cache() {
        let dir = mk_temp_dir("persist_state_save");
        let cache = dir.join("cache");
        let out = dir.join("out");
        fs::create_dir_all(&out).unwrap();
        fs::write(out.join("state.json"), b"{}").unwrap();
        let mut pc = None;
        prepare_persistent_cache(&cache, &out, &mut pc, "curp", "curs", "0123456789abcdef", true, 2).unwrap();
        assert_eq!(fs::read(cache.join("state.json")).unwrap(), b"{}");
        // 양쪽 다 있으면 출력 쪽을 캐시로 덮지 않는다.
        fs::write(out.join("state.json"), b"{\"new\": 1}").unwrap();
        let mut pc2 = None;
        prepare_persistent_cache(&cache, &out, &mut pc2, "curp", "curs", "0123456789abcdef", true, 2).unwrap();
        assert_eq!(fs::read(cache.join("state.json")).unwrap(), b"{}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn upward_slice_includes_hierarchy_name_parents_constitution_and_down() {
        let mut meta = BTreeMap::new();
        let ins = |m: &mut BTreeMap<String, slice::SliceLawMeta>, id: &str, name: &str, kind: &str| {
            m.insert(
                id.to_string(),
                slice::SliceLawMeta {
                    name: name.to_string(),
                    kind: kind.to_string(),
                    level: slice::level_of(kind, name),
                    file: format!("/snap/{id}.xml"),
                },
            );
        };
        ins(&mut meta, "000001", "대한민국헌법", "헌법");
        ins(&mut meta, "001000", "개인정보 보호법", "법률");
        ins(&mut meta, "001001", "개인정보 보호법 시행령", "대통령령");
        ins(&mut meta, "001002", "개인정보 보호법 시행규칙", "부령");
        ins(&mut meta, "002000", "행정절차법", "법률");
        ins(&mut meta, "003000", "하위고시", "고시");
        ins(&mut meta, "004000", "피인용조례", "조례");

        let edges = vec![
            // 시행령이 다른 상위 법률(행정절차법)을 인용 -> upward_slice 포함 대상
            ("001001".to_string(), "002000".to_string()),
            // 시행령이 더 낮은 위계(조례)를 인용 -> 묶음에는 빠지고 ctx 로만 분류
            ("001001".to_string(), "004000".to_string()),
            // 하위고시가 시행규칙을 인용 -> --down 일 때만 포함
            ("003000".to_string(), "001002".to_string()),
        ];

        let targets = slice::find_targets("개인정보보호법시행규칙", &meta).unwrap();
        assert_eq!(targets, vec!["001002".to_string()]);

        let (sl_up, ctx_up) = slice::upward_slice(&targets, &edges, &meta, false);
        let want_up: BTreeSet<String> = ["000001", "001000", "001001", "001002", "002000"]
            .into_iter()
            .map(String::from)
            .collect();
        let want_ctx: BTreeSet<String> = ["004000"].into_iter().map(String::from).collect();
        assert_eq!(sl_up, want_up);
        assert_eq!(ctx_up, want_ctx);

        let (sl_down, _) = slice::upward_slice(&targets, &edges, &meta, true);
        assert!(sl_down.contains("003000"));
    }

    #[test]
    fn manifest_row_from_law_and_write_laws_manifest_is_deterministic() {
        let dir = mk_temp_dir("laws_manifest");
        let active = json!({
            "id": "001234",
            "kind": "법률",
            "effective": "2026-01-01",
            "eff_clause": {"prom": [2025, 12, 1]},
            "sha256": "sha_new"
        });
        let old = json!({
            "id": "001234",
            "kind": "법률",
            "effective": "20240101",
            "eff_clause": {"prom": [2023, 12, 1]},
            "sha256": "sha_old"
        });
        let ord = json!({
            "id": "900001",
            "kind": "조례",
            "effective": "20260201",
            "sha256": "sha_ord"
        });
        let r_new = slice::manifest_row_from_law(&active, "/snap/law/200002.xml", None, false).unwrap();
        let r_old = slice::manifest_row_from_law(&old, "/snap/law/100001.xml", None, true).unwrap();
        let r_ord = slice::manifest_row_from_law(&ord, "/snap/ordin/300003.xml", Some("p01"), false).unwrap();

        let p = slice::write_laws_manifest(&dir, vec![r_ord, r_new, r_old]).unwrap();
        let lines: Vec<slice::LawManifestRow> = fs::read_to_string(&p)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0].law_id, "법률:001234");
        assert_eq!(lines[0].mst, "법률:100001");
        assert!(lines[0].superseded);
        assert_eq!(lines[1].mst, "법률:200002");
        assert!(!lines[1].superseded);
        assert_eq!(lines[1].promulgated, "20251201");
        assert_eq!(lines[2].law_id, "조례:900001");
        assert_eq!(lines[2].ordin_shard.as_deref(), Some("p01"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn edition_rank_prefers_raw_and_in_effect_edition() {
        // raw 가 context 보다 우선해야 함
        let r_raw = edition_rank_parts(true, "20250101", None, "100.xml", "20261214");
        let r_ctx = edition_rank_parts(false, "20260101", None, "200.xml", "20261214");
        assert!(r_raw > r_ctx);

        // 기준일(20261214) 이하 현행 판본이 기준일 이후 미래 시행 예정본보다 우선해야 함
        let r_cur = edition_rank_parts(true, "20260101", None, "100.xml", "20261214");
        let r_fut = edition_rank_parts(true, "20270601", None, "999.xml", "20261214");
        assert!(r_cur > r_fut);

        // 모두 기준일 이하이면 시행일·공포일·mst 최신본 우선
        let r_old = edition_rank_parts(true, "20240101", None, "100.xml", "20261214");
        assert!(r_cur > r_old);
    }

    #[test]
    fn edition_rank_uses_prom_date_even_when_eff_clause_is_null_843() {
        // 시행일은 같고 공포일만 다르다. 공포일이 새 판본은 eff_clause 가 없어도(예: 시행일 9999,
        // 부칙 공포번호 어긋남, 문맥 전용) 더 최신으로 골라야 한다.
        let old = json!({
            "id": "001234", "kind": "법률", "effective": "20250101",
            "prom_date": "20230101",
            "eff_clause": {"prom": [2023, 1, 1], "eff": [2025, 1, 1], "form": "date"}
        });
        let new = json!({
            "id": "001234", "kind": "법률", "effective": "20250101",
            "prom_date": "20240601",
            "eff_clause": null
        });
        assert!(edition_rank(&new, "/a/200001.xml", true, "") > edition_rank(&old, "/a/300001.xml", true, ""));

        // prom_date 가 없는 옛 데이터는 eff_clause.prom 으로 되돌아간다.
        let legacy = json!({
            "id": "001234", "kind": "법률", "effective": "20250101",
            "eff_clause": {"prom": [2025, 2, 3]}
        });
        assert_eq!(edition_rank(&legacy, "/a/1.xml", true, "").3, "20250203");
        assert_eq!(prom8_from_parts(Some("20240601"), Some(&[2023, 1, 1])), "20240601");
        assert_eq!(prom8_from_parts(Some(""), Some(&[2023, 1, 1])), "20230101");
    }

    #[test]
    fn mark_expired_is_strict_on_expiry_shape_and_marks_passed_targets_843() {
        let mut ok = json!({
            "expiry": {"targets": [
                {"art": 1000, "para": 3, "item": 0, "expires": [2024, 12, 31], "prom": [2020, 1, 1], "mark": null},
                {"art": 2000, "para": 0, "item": 0, "expires": [2030, 12, 31], "prom": [2020, 1, 1], "mark": null}
            ], "skipped": []}
        });
        mark_expired(&mut ok, "20250101").unwrap();
        let rows = ok["expired"].as_array().unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0][4], json!(true));
        assert_eq!(rows[1][4], json!(false));

        // 기준일이 없어도 모양은 검증한다.
        for bad in [
            json!({"expiry": {}}),
            json!({"expiry": {"targets": null}}),
            json!({"expiry": {"targets": {}}}),
            json!({"expiry": {"targets": [1]}}),
            json!({"expiry": {"targets": [{"art": 1}]}}),
            json!({"expiry": {"targets": [{"expires": [2024, 1]}]}}),
            // 정수 모양이어도 실제 달력 날짜가 아니면 거부한다.
            json!({"expiry": {"targets": [{"expires": [2024, 2, 30]}]}}),
            json!({"expiry": {"targets": [{"expires": [2023, 2, 29]}]}}),
            json!({"expiry": {"targets": [{"expires": [2024, 13, 1]}]}}),
            json!({"expiry": {"targets": [{"expires": [0, 1, 1]}]}}),
            json!({"expiry": "false"}),
        ] {
            let mut v = bad.clone();
            assert!(mark_expired(&mut v, "20250101").is_err(), "{}", bad);
            let mut v = bad.clone();
            assert!(mark_expired(&mut v, "").is_err(), "기준일 없음: {bad}");
        }
    }

    #[test]
    fn merge_ordin_preserves_schema_version_and_dedups_parse_failed_count() {
        let dir = mk_temp_dir("merge_ordin_schema");
        fs::create_dir_all(dir.join("p00")).unwrap();
        fs::create_dir_all(dir.join("p01")).unwrap();
        let s0 = json!({
            "laws": 10,
            "law_articles": {"L1": 5},
            "parse_failed": ["ctx_bad.xml"],
            "parse_failed_count": 1,
            "duplicate_skipped": [],
            "duplicate_skipped_count": 0
        });
        let s1 = json!({
            "laws": 10,
            "law_articles": {"L2": 7},
            "parse_failed": ["ctx_bad.xml", "ord_bad.xml"],
            "parse_failed_count": 2,
            "duplicate_skipped": [],
            "duplicate_skipped_count": 0
        });
        fs::write(dir.join("p00/summary.json"), s0.to_string()).unwrap();
        fs::write(dir.join("p01/summary.json"), s1.to_string()).unwrap();
        let c0 = json!({"grammar_version": "v1", "np_layer": false, "units": 10, "parsed": 8, "coverage": 0.8, "coverage_defined": true, "conflict_group_schema": 2});
        let c1 = json!({"grammar_version": "v1", "np_layer": false, "units": 10, "parsed": 6, "coverage": 0.6, "coverage_defined": true, "conflict_group_schema": 2});
        fs::write(dir.join("p00/coverage.json"), c0.to_string()).unwrap();
        fs::write(dir.join("p01/coverage.json"), c1.to_string()).unwrap();

        merge_ordin_summaries(&dir, &["p00".into(), "p01".into()]).unwrap();
        let s = read_json(&dir.join("summary.json")).unwrap();
        assert_eq!(s["parse_failed_count"], 2);
        let c = read_json(&dir.join("coverage.json")).unwrap();
        assert_eq!(c["conflict_group_schema"], 2);
        assert_eq!(c["units"], 20);
        assert_eq!(c["parsed"], 14);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn sub_cache_dir_partitions_stage_paths_only_when_configured() {
        assert_eq!(sub_cache_dir(None, "resolve"), None);
        assert_eq!(sub_cache_dir(Some("   "), "check"), None);
        let p = sub_cache_dir(Some("/var/cache/klaw"), "norm").unwrap();
        assert!(p.ends_with("norm"));
        let p_jy = sub_cache_dir(Some("/var/cache/klaw"), "junyong").unwrap();
        assert!(p_jy.ends_with("junyong"));
        assert_ne!(p, p_jy);
    }

    #[test]
    fn dir_lock_blocks_concurrent_acquire() {
        let dir = mk_temp_dir("dir_lock");
        let l1 = DirLock::try_acquire(&dir).unwrap();
        #[cfg(unix)]
        assert!(DirLock::try_acquire(&dir).is_err());
        drop(l1);
        let _l2 = DirLock::try_acquire(&dir).unwrap();
        let _ = fs::remove_dir_all(&dir);
    }

    /// #911: out 이 달라도 같은 영속 캐시를 공유하는 두 빌드는 동시에 돌면 GC·레코드 삭제가 겹친다.
    #[test]
    fn issue_911_shared_cache_dir_lock_excludes_second_build() {
        let dir = mk_temp_dir("cache_lock");
        let cache = dir.join("cache");
        let cache_s = cache.to_string_lossy().into_owned();
        let l1 = acquire_cache_dir_lock(Some(&cache_s)).unwrap();
        #[cfg(unix)]
        assert!(acquire_cache_dir_lock(Some(&cache_s)).is_err());
        drop(l1);
        let _l2 = acquire_cache_dir_lock(Some(&cache_s)).unwrap();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn ymd_normalizes_fullwidth_digits_to_ascii() {
        assert_eq!(ymd("２０２６-１２-１４"), "20261214");
        assert_eq!(ymd("20261214").len(), 8);
    }

    #[test]
    fn canonical_id_map_no_collision_is_empty() {
        let mut m = BTreeMap::new();
        m.insert("001234".to_string(), BTreeSet::from(["법률".to_string()]));
        m.insert("2100000118372".to_string(), BTreeSet::from(["고시".to_string()]));
        assert!(canonical_id_map(&m).is_empty());
    }

    #[test]
    fn canonical_id_map_statute_keeps_bare_id_admrul_gets_suffix() {
        let mut m = BTreeMap::new();
        m.insert(
            "001234".to_string(),
            BTreeSet::from(["법률".to_string(), "훈령".to_string(), "고시".to_string()]),
        );
        let remap = canonical_id_map(&m);
        assert!(!remap.contains_key("법률:001234"));
        let h_id = remap.get("훈령:001234").expect("훈령 disambiguated");
        let g_id = remap.get("고시:001234").expect("고시 disambiguated");
        assert_ne!(h_id, g_id);
        assert!(h_id.starts_with("001234_k"));
        assert!(g_id.starts_with("001234_k"));
        assert!(h_id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'));
    }

    #[test]
    fn canonical_id_map_equal_priority_both_get_suffix_order_independent() {
        let mut m1 = BTreeMap::new();
        m1.insert(
            "001234".to_string(),
            BTreeSet::from(["훈령".to_string(), "고시".to_string()]),
        );
        let mut m2 = BTreeMap::new();
        m2.insert(
            "001234".to_string(),
            BTreeSet::from(["고시".to_string(), "훈령".to_string()]),
        );
        let r1 = canonical_id_map(&m1);
        let r2 = canonical_id_map(&m2);
        assert_eq!(r1, r2);
        assert_eq!(r1.len(), 2);
        assert_ne!(r1["훈령:001234"], r1["고시:001234"]);
    }

    #[test]
    fn canonical_id_map_handles_empty_kind_and_candidate_collision() {
        let mut m = BTreeMap::new();
        m.insert(
            "001234".to_string(),
            BTreeSet::from(["".to_string(), "훈령".to_string()]),
        );
        let clash = disambiguated_id_with_len("001234", "훈령", 8);
        m.insert(clash.clone(), BTreeSet::from(["고시".to_string()]));

        let remap = canonical_id_map(&m);
        assert_eq!(remap.get("001234").map(String::as_str), Some("001234_kempty"));
        let h_id = &remap["훈령:001234"];
        assert_ne!(h_id, &clash);
        assert!(h_id.starts_with("001234_k"));
    }

    #[test]
    fn parse_args_accepts_gpu_modes_without_changing_state_sig() {
        for (flag, expected, be) in [
            ("off", GpuMode::Off, None),
            ("local", GpuMode::Local, Some("auto")),
            ("cuda", GpuMode::Cuda, Some("cuda")),
            ("rocm", GpuMode::Rocm, Some("rocm")),
            ("hip", GpuMode::Rocm, Some("rocm")),
            ("wgpu", GpuMode::Wgpu, Some("wgpu")),
            ("vulkan", GpuMode::Wgpu, Some("wgpu")),
            ("remote", GpuMode::Remote, Some("auto")),
            ("auto", GpuMode::Auto, Some("auto")),
        ] {
            let argv: Vec<String> = vec![
                "all".into(),
                "--raw".into(),
                "raw_d".into(),
                "--out".into(),
                "out_d".into(),
                "--gpu".into(),
                flag.into(),
            ];
            let parsed = parse_args(&argv);
            assert_eq!(parsed.gpu, expected);
            assert_eq!(parsed.gpu.backend_env(), be);
        }
        assert!(GpuMode::parse("invalid_backend").is_none());
    }

    #[test]
    fn dag_prevents_gpu_and_lake_overlap_and_reclaims_staging_before_lake() {
        let _guard = kmem::TEST_GPU_STAGING_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        kmem::reset_gpu_staging();
        let active_gpu = Arc::new(Mutex::new(0usize));
        let active_lake = Arc::new(Mutex::new(0usize));
        let overlap_detected = Arc::new(Mutex::new(false));
        let lake_saw_reclaimed = Arc::new(Mutex::new(false));

        let ag1 = Arc::clone(&active_gpu);
        let al1 = Arc::clone(&active_lake);
        let ov1 = Arc::clone(&overlap_detected);

        let ag2 = Arc::clone(&active_gpu);
        let al2 = Arc::clone(&active_lake);
        let ov2 = Arc::clone(&overlap_detected);
        let rec2 = Arc::clone(&lake_saw_reclaimed);

        let tasks = vec![
            DagTask {
                name: "ordin_p00".into(),
                deps: vec![],
                heavy: true,
                lake: false,
                uses_gpu: true,
                run: Box::new(move |_| {
                    {
                        let mut g = ag1.lock().unwrap();
                        *g += 1;
                        if *al1.lock().unwrap() > 0 {
                            *ov1.lock().unwrap() = true;
                        }
                    }
                    assert!(kmem::is_gpu_staging_active());
                    std::thread::sleep(std::time::Duration::from_millis(35));
                    *ag1.lock().unwrap() -= 1;
                    0
                }),
            },
            DagTask {
                name: "lake_law".into(),
                deps: vec![],
                heavy: true,
                lake: true,
                uses_gpu: false,
                run: Box::new(move |_| {
                    {
                        let mut l = al2.lock().unwrap();
                        *l += 1;
                        if *ag2.lock().unwrap() > 0 {
                            *ov2.lock().unwrap() = true;
                        }
                    }
                    if !kmem::is_gpu_staging_active() {
                        *rec2.lock().unwrap() = true;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(25));
                    *al2.lock().unwrap() -= 1;
                    0
                }),
            },
        ];

        let (steps, rc) = run_dag(tasks, 8, 4, |_| {});
        assert_eq!(rc, 0);
        assert_eq!(steps.len(), 2);
        assert!(!*overlap_detected.lock().unwrap(), "GPU task and lake_* task overlapped");
        assert!(*lake_saw_reclaimed.lock().unwrap(), "lake_* saw un-reclaimed GPU staging budget");
        assert!(!kmem::is_gpu_staging_active());
    }

    #[test]
    fn resolve_doc_source_handles_body_list_fallback_and_annexes() {
        let dir = mk_temp_dir("resolve_doc_src");
        fs::create_dir_all(dir.join("law/body")).unwrap();
        fs::write(dir.join("law/body/1.xml"), "<법령/>").unwrap();
        fs::create_dir_all(dir.join("admrul/body")).unwrap();
        fs::write(dir.join("admrul/body/2.xml"), "<AdmRulService/>").unwrap();
        fs::create_dir_all(dir.join("admbyl/list")).unwrap();
        fs::write(dir.join("admbyl/list/1.xml"), "<admRulBylSearch/>").unwrap();
        fs::create_dir_all(dir.join("ordinbyl/list")).unwrap();
        fs::write(dir.join("ordinbyl/list/1.xml"), "<licBylSearch/>").unwrap();
        fs::create_dir_all(dir.join("ntsCgmExpc/list")).unwrap();
        fs::write(dir.join("ntsCgmExpc/list/1.xml"), "<CgmExpc/>").unwrap();
        fs::create_dir_all(dir.join("mojCgmExpc/body")).unwrap();
        fs::write(dir.join("mojCgmExpc/body/1.xml"), "<CgmExpcService/>").unwrap();
        fs::create_dir_all(dir.join("delHst/list")).unwrap();
        fs::write(dir.join("delHst/list/1.xml"), "<LawSearch/>").unwrap();

        let raw_dirs = vec![dir.join("law/body").to_string_lossy().into_owned()];
        assert_eq!(
            resolve_doc_source(&dir, &raw_dirs, "mojCgmExpc").unwrap(),
            Some((dir.join("mojCgmExpc/body").to_string_lossy().into_owned(), false))
        );
        assert_eq!(
            resolve_doc_source(&dir, &raw_dirs, "ntsCgmExpc").unwrap(),
            Some((dir.join("ntsCgmExpc/list").to_string_lossy().into_owned(), true))
        );
        assert_eq!(
            resolve_doc_source(&dir, &raw_dirs, "admbyl").unwrap(),
            Some((dir.join("admrul/body").to_string_lossy().into_owned(), false))
        );
        assert_eq!(
            resolve_doc_source(&dir, &raw_dirs, "ordinbyl").unwrap(),
            Some((dir.join("ordinbyl/list").to_string_lossy().into_owned(), true))
        );
        assert_eq!(
            resolve_doc_source(&dir, &raw_dirs, "delHst").unwrap(),
            Some((dir.join("delHst/list").to_string_lossy().into_owned(), true))
        );
        assert_eq!(resolve_doc_source(&dir, &raw_dirs, "licbyl").unwrap(), None);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn removed_flags_report_doc_guidance() {
        let cases_msg = removed_flag_error("--cases").expect("--cases rejected");
        assert!(cases_msg.contains("--doc prec|expc|decc"));
        let trty_msg = removed_flag_error("--trty-norms").expect("--trty-norms rejected");
        assert!(trty_msg.contains("--doc trty"));
        assert!(removed_flag_error("--trty").is_none());
    }

    #[test]
    fn heavy_concurrency_cap_respects_memory_budget_and_overrides() {
        const G: u64 = 1 << 30;
        assert_eq!(heavy_concurrency_cap_with(12, 0, None, Some(44 * G)), 4);
        assert_eq!(heavy_concurrency_cap_with(12, 0, None, Some(16 * G)), 2);
        assert_eq!(heavy_concurrency_cap_with(12, 0, None, Some(8 * G)), 1);
        assert_eq!(heavy_concurrency_cap_with(12, 0, None, None), 4);
        assert_eq!(heavy_concurrency_cap_with(12, 8, None, Some(16 * G)), 8);
        assert_eq!(heavy_concurrency_cap_with(12, 0, Some(6), Some(16 * G)), 6);
        assert_eq!(heavy_concurrency_cap_with(2, 0, None, Some(44 * G)), 2);
    }

    #[test]
    fn lake_manifest_hash_tracks_lean_and_olean_changes() {
        let dir = mk_temp_dir("lake_manifest_hash");
        fs::create_dir_all(dir.join("KLawC/Checks")).unwrap();
        fs::write(dir.join("lean-toolchain"), "leanprover/lean4:v4.35.0\n").unwrap();
        fs::write(dir.join("KLawC/Checks/T00.lean"), "theorem t0 : True := trivial\n").unwrap();

        assert!(compute_lean_manifest_hash(&dir).is_none(), "no oleans -> None");

        let olean_p = dir.join(".lake/build/lib/lean/KLawC/Checks/T00.olean");
        fs::create_dir_all(olean_p.parent().unwrap()).unwrap();
        fs::write(&olean_p, b"olean-v1").unwrap();

        let h1 = compute_lean_manifest_hash(&dir).expect("hash with olean");
        let h2 = compute_lean_manifest_hash(&dir).expect("deterministic hash");
        assert_eq!(h1, h2);

        fs::write(dir.join("KLawC/Checks/T00.lean"), "theorem t0 : 1 = 1 := rfl\n").unwrap();
        let h3 = compute_lean_manifest_hash(&dir).expect("hash after lean edit");
        assert_ne!(h1, h3);

        fs::write(&olean_p, b"olean-v2").unwrap();
        let h4 = compute_lean_manifest_hash(&dir).expect("hash after olean edit");
        assert_ne!(h3, h4);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn verify_lake_log_and_shards_catches_missing_audit_and_backtick_sorry() {
        let dir = std::env::temp_dir().join(format!("klaw_lake_gate_rs_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let shards = dir.join("KLawC").join("Shards");
        fs::create_dir_all(&shards).unwrap();
        fs::write(shards.join("S000.lean"), "import KLawC.Core\n#audit_axioms\n").unwrap();
        fs::write(shards.join("S001.lean"), "import KLawC.Core\n#audit_axioms\n").unwrap();

        let clean_log = b"info: KLawC/Shards/S000.lean:10:0: axiom audit ok: 120 declarations\n\
                          info: KLawC/Shards/S001.lean:8:0: axiom audit ok: 95 declarations\n\
                          Build completed successfully (42 jobs).\n";
        assert!(verify_lake_log_and_shards(&dir, clean_log).is_ok());

        // 샤드 하나라도 감사 ok 가 빠지면 실패해야 한다
        let missing_shard_log = b"info: KLawC/Shards/S000.lean:10:0: axiom audit ok: 120 declarations\n\
                                  Build completed successfully (42 jobs).\n";
        assert!(
            verify_lake_log_and_shards(&dir, missing_shard_log)
                .unwrap_err()
                .contains("S001.lean")
        );

        // Lean 4.35 백틱 `sorry` 경고가 있으면 실패해야 한다
        let sorry_log = b"warning: KLawC/Checks/C0000.lean:4:2: declaration uses `sorry`\n\
                          info: KLawC/Shards/S000.lean:10:0: axiom audit ok: 120 declarations\n\
                          info: KLawC/Shards/S001.lean:8:0: axiom audit ok: 95 declarations\n\
                          Build completed successfully (42 jobs).\n";
        assert!(
            verify_lake_log_and_shards(&dir, sorry_log)
                .unwrap_err()
                .contains("sorry")
        );

        // 다른 디렉터리의 동명 파일(예: Checks/S001.lean)이 Shards/S001.lean 감사를 위장하면 안 된다
        let spoof_dir_log = b"info: KLawC/Shards/S000.lean:10:0: axiom audit ok: 120 declarations\n\
                              info: KLawC/Checks/S001.lean:8:0: axiom audit ok: 95 declarations\n\
                              Build completed successfully (42 jobs).\n";
        assert!(
            verify_lake_log_and_shards(&dir, spoof_dir_log)
                .unwrap_err()
                .contains("S001.lean")
        );

        // Windows 역슬래시 경로 및 배치 분할 빌드(앞 배치 감사 로그 + 마지막 0 jobs 빌드 완료)도 정상 통과해야 한다
        let batched_win_log = b"info: KLawC\\Shards\\S000.lean:10:0: axiom audit ok: 120 declarations\n\
                                Build completed successfully (20 jobs).\n\
                                info: KLawC\\Shards\\S001.lean:8:0: axiom audit ok: 95 declarations\n\
                                Build completed successfully (22 jobs).\n\
                                Build completed successfully (0 jobs).\n";
        assert!(verify_lake_log_and_shards(&dir, batched_win_log).is_ok());

        // error: 줄이 있으면 실패해야 한다
        let err_log = b"KLawC/Periods.lean:3:8: error: expected ':'\n\
                        info: KLawC/Shards/S000.lean:10:0: axiom audit ok: 120 declarations\n\
                        info: KLawC/Shards/S001.lean:8:0: axiom audit ok: 95 declarations\n\
                        Build completed successfully (42 jobs).\n";
        assert!(verify_lake_log_and_shards(&dir, err_log).is_err());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn partition_lake_batches_splits_and_preserves_order() {
        let mods: Vec<String> = (0..10).map(|i| format!("KLawC.Checks.T{i:02}")).collect();
        let batches = partition_lake_batches(&mods, 4);
        assert_eq!(batches.len(), 3);
        assert_eq!(batches[0].len(), 4);
        assert_eq!(batches[1].len(), 4);
        assert_eq!(batches[2], vec!["KLawC.Checks.T08", "KLawC.Checks.T09"]);
        assert!(partition_lake_batches(&[], 4).is_empty());
    }

    #[test]
    #[cfg(unix)]
    fn run_lake_batched_skips_when_manifest_cache_hits() {
        use std::os::unix::fs::PermissionsExt;
        static LAKE_ENV_LOCK: Mutex<()> = Mutex::new(());
        let _g = LAKE_ENV_LOCK.lock().unwrap();
        let root = mk_temp_dir("lake_cache_hit");
        let lean_dir = root.join("lean");
        fs::create_dir_all(lean_dir.join("KLawC/Checks")).unwrap();
        fs::write(lean_dir.join("KLawC/Checks/T00.lean"), "theorem t0 : True := trivial\n").unwrap();
        let olean_p = lean_dir.join(".lake/build/lib/lean/KLawC/Checks/T00.olean");
        fs::create_dir_all(olean_p.parent().unwrap()).unwrap();
        fs::write(&olean_p, b"olean-ok").unwrap();

        let hash = compute_lean_manifest_hash(&lean_dir).unwrap();
        fs::write(lean_dir.join(".lake/klaw_lake_manifest.sha256"), format!("{hash}\n")).unwrap();
        fs::write(lean_dir.join(".lake/klaw_lake_ok.log"), b"Build completed successfully (cached)\n").unwrap();

        let marker = root.join("lake_invoked");
        let fake_lake = root.join("fake_lake.sh");
        fs::write(
            &fake_lake,
            format!("#!/usr/bin/env bash\ntouch \"{}\"\nexit 42\n", marker.display()),
        )
        .unwrap();
        let mut perms = fs::metadata(&fake_lake).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&fake_lake, perms).unwrap();

        let prev_lake = std::env::var_os("LAKE");
        std::env::set_var("LAKE", &fake_lake);
        let rc = run_lake_batched(&lean_dir, 4, 2, false);
        assert_eq!(rc, 0, "cache hit must skip fake_lake");
        assert!(!marker.exists(), "fake_lake should not be called on cache hit");
        assert_eq!(
            fs::read_to_string(root.join("lake.log")).unwrap(),
            "Build completed successfully (cached)\n"
        );

        // Mutating .lean invalidates cache and triggers fake_lake (rc=42)
        fs::write(lean_dir.join("KLawC/Checks/T00.lean"), "theorem t0 : 2 = 2 := rfl\n").unwrap();
        let rc_miss = run_lake_batched(&lean_dir, 4, 2, false);
        assert_eq!(rc_miss, 42);
        assert!(marker.exists(), "fake_lake must be called on cache miss");

        if let Some(v) = prev_lake {
            std::env::set_var("LAKE", v);
        } else {
            std::env::remove_var("LAKE");
        }
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn filter_stale_lake_modules_transitive_diamond() {
        let lean_dir = mk_temp_dir("lake_dag_diamond");
        fs::create_dir_all(lean_dir.join("KLawC/Gen")).unwrap();
        let mods = vec![
            "KLawC.Gen.A".to_string(),
            "KLawC.Gen.B".to_string(),
            "KLawC.Gen.C".to_string(),
            "KLawC.Gen.D".to_string(),
            "KLawC.Gen.E".to_string(),
        ];

        // Write .lean files: B->A, C->A, D->B & C, E independent
        fs::write(lean_dir.join("KLawC/Gen/A.lean"), "def a := 1\n").unwrap();
        fs::write(lean_dir.join("KLawC/Gen/B.lean"), "import KLawC.Gen.A\ndef b := a\n").unwrap();
        fs::write(lean_dir.join("KLawC/Gen/C.lean"), "import KLawC.Gen.A\ndef c := a\n").unwrap();
        fs::write(
            lean_dir.join("KLawC/Gen/D.lean"),
            "import KLawC.Gen.B\nimport KLawC.Gen.C\ndef d := b + c\n",
        )
        .unwrap();
        fs::write(lean_dir.join("KLawC/Gen/E.lean"), "def e := 2\n").unwrap();

        std::thread::sleep(std::time::Duration::from_millis(20));
        for m in &mods {
            let ol = mod_olean_path(&lean_dir, m);
            fs::create_dir_all(ol.parent().unwrap()).unwrap();
            fs::write(&ol, b"olean").unwrap();
        }
        // All fresh initially
        assert!(filter_stale_lake_modules(&lean_dir, &mods, None).is_empty());

        // Touch A.lean -> A, B, C, D become stale; E stays fresh
        std::thread::sleep(std::time::Duration::from_millis(20));
        fs::write(lean_dir.join("KLawC/Gen/A.lean"), "def a := 99\n").unwrap();

        let stale = filter_stale_lake_modules(&lean_dir, &mods, None);
        assert_eq!(
            stale,
            vec!["KLawC.Gen.A", "KLawC.Gen.B", "KLawC.Gen.C", "KLawC.Gen.D"]
        );
        let _ = fs::remove_dir_all(&lean_dir);
    }

    #[test]
    fn filter_stale_lake_modules_cyclic_imports_terminates() {
        let lean_dir = mk_temp_dir("lake_dag_cycle");
        fs::create_dir_all(lean_dir.join("KLawC/Gen")).unwrap();
        let mods = vec![
            "KLawC.Gen.A".to_string(),
            "KLawC.Gen.B".to_string(),
            "KLawC.Gen.C".to_string(),
        ];

        fs::write(lean_dir.join("KLawC/Gen/A.lean"), "import KLawC.Gen.B\n").unwrap();
        fs::write(lean_dir.join("KLawC/Gen/B.lean"), "import KLawC.Gen.A\n").unwrap();
        fs::write(lean_dir.join("KLawC/Gen/C.lean"), "import KLawC.Gen.B\n").unwrap();

        std::thread::sleep(std::time::Duration::from_millis(20));
        for m in &mods {
            let ol = mod_olean_path(&lean_dir, m);
            fs::create_dir_all(ol.parent().unwrap()).unwrap();
            fs::write(&ol, b"olean").unwrap();
        }

        std::thread::sleep(std::time::Duration::from_millis(20));
        fs::write(lean_dir.join("KLawC/Gen/A.lean"), "import KLawC.Gen.B\ndef a := 2\n").unwrap();

        let stale = filter_stale_lake_modules(&lean_dir, &mods, None);
        assert_eq!(stale, vec!["KLawC.Gen.A", "KLawC.Gen.B", "KLawC.Gen.C"]);
        let _ = fs::remove_dir_all(&lean_dir);
    }

    #[test]
    fn filter_stale_lake_modules_newer_imported_olean_invalidates_downstream() {
        let lean_dir = mk_temp_dir("lake_dag_olean");
        fs::create_dir_all(lean_dir.join("KLawC/Gen")).unwrap();
        let mods = vec![
            "KLawC.Gen.A".to_string(),
            "KLawC.Gen.B".to_string(),
            "KLawC.Gen.C".to_string(),
        ];

        fs::write(lean_dir.join("KLawC/Gen/A.lean"), "def a := 1\n").unwrap();
        fs::write(lean_dir.join("KLawC/Gen/B.lean"), "import KLawC.Gen.A\n").unwrap();
        fs::write(lean_dir.join("KLawC/Gen/C.lean"), "import KLawC.Gen.B\n").unwrap();

        std::thread::sleep(std::time::Duration::from_millis(20));
        for m in &mods {
            let ol = mod_olean_path(&lean_dir, m);
            fs::create_dir_all(ol.parent().unwrap()).unwrap();
            fs::write(&ol, b"olean").unwrap();
        }

        // A.olean rebuilt newer than B.olean, while A.olean > A.lean (so A itself is fresh)
        std::thread::sleep(std::time::Duration::from_millis(20));
        fs::write(mod_olean_path(&lean_dir, "KLawC.Gen.A"), b"olean-new").unwrap();

        let stale = filter_stale_lake_modules(&lean_dir, &mods, None);
        assert_eq!(stale, vec!["KLawC.Gen.B", "KLawC.Gen.C"]);
        let _ = fs::remove_dir_all(&lean_dir);
    }

    #[test]
    fn merge_summary_object_keeps_treaty_catalog_max_and_sums_cites() {
        let mut dst = serde_json::from_value::<Map<String, Value>>(json!({
            "treaties": {"treaties": 3500, "treaties_with_articles": 2100, "cites": 4, "live": 3}
        }))
        .unwrap();
        let src = serde_json::from_value::<Map<String, Value>>(json!({
            "treaties": {"treaties": 3500, "treaties_with_articles": 2100, "cites": 6, "live": 5}
        }))
        .unwrap();
        merge_summary_object(&mut dst, &src).unwrap();
        assert_eq!(dst["treaties"]["treaties"], json!(3500));
        assert_eq!(dst["treaties"]["treaties_with_articles"], json!(2100));
        assert_eq!(dst["treaties"]["cites"], json!(10));
        assert_eq!(dst["treaties"]["live"], json!(8));
    }

    #[test]
    fn outputs_ready_detects_missing_table_expiry_and_treaty_outputs() {
        let dir = std::env::temp_dir().join(format!("klaw_outputs_ready_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let required = [
            "summary.json",
            "faults.jsonl",
            "brackets.jsonl",
            "equiv.jsonl",
            "caps.jsonl",
            "surcharges.jsonl",
            "amend_impact.jsonl",
            "quorum.jsonl",
            "deleg.jsonl",
            "mirrors.jsonl",
            "limitation.jsonl",
            "hours.jsonl",
            "expiry.jsonl",
        ];
        for f in required {
            let init = if f == "summary.json" { r#"{"laws":0}"# } else { "" };
            fs::write(dir.join(f), init).unwrap();
        }
        assert!(outputs_ready(&dir, true, true, false));
        assert!(!outputs_ready(&dir, true, true, true), "trty 활성 시 treaty_cites.jsonl 누락을 감지해야 함");
        fs::write(dir.join("treaty_cites.jsonl"), "").unwrap();
        assert!(outputs_ready(&dir, true, true, true));

        // summary.json 손상·필수 키 누락({}) 및 JSONL 원시값(123) 감지 (#590)
        fs::write(dir.join("summary.json"), "{corrupted").unwrap();
        assert!(!outputs_ready(&dir, true, true, false), "손상된 summary.json 은 outputs_ready false 여야 함");
        fs::write(dir.join("summary.json"), "{}").unwrap();
        assert!(!outputs_ready(&dir, true, true, false), "필수 키(laws)가 없는 빈 객체 summary.json 은 거부되어야 함");
        fs::write(dir.join("summary.json"), r#"{"laws":0}"#).unwrap();

        fs::write(dir.join("faults.jsonl"), "123\n").unwrap();
        assert!(!outputs_ready(&dir, true, true, false), "JSON 객체가 아닌 JSONL 줄은 거부되어야 함");
        fs::write(dir.join("faults.jsonl"), "").unwrap();

        // sem 활성 시 penalty_targets.jsonl 누락 및 coverage.json 손상·필수 키 누락 감지 (#590)
        fs::write(dir.join("coverage.json"), "{}").unwrap();
        for f in [
            "conflicts.jsonl",
            "resolved.jsonl",
            "abstained.jsonl",
            "quantity_conflicts.jsonl",
            "definition_conflicts.jsonl",
            "typing.jsonl",
            "fines.jsonl",
            "farkas_conflicts.jsonl",
            "conflict_groups.jsonl",
            "penalty_targets.jsonl",
        ] {
            fs::write(dir.join(f), "").unwrap();
        }
        assert!(!outputs_ready(&dir, false, true, false), "필수 키(parsed/units)가 없는 빈 coverage.json 은 거부되어야 함");
        let valid_cov = serde_json::to_string(&json!({
            "units": 0, "parsed": 0,
            "typing_candidates": 0, "quantity_conflicts": 0, "definition_conflicts": 0,
            "farkas_conflicts": 0, "conflict_groups": 0, "resolved": 0, "abstained": 0,
            "fines": 0, "fines_over": 0, "penalty_targets_rows": 0, "capped_pairs": 0,
            "conflicts": {}, "penalty_targets": {}, "group_size": {}
        }))
        .unwrap();
        fs::write(dir.join("coverage.json"), &valid_cov).unwrap();
        assert!(outputs_ready(&dir, false, true, false));
        // 건수 칸이 없거나 문자열이면 줄 수와 무관하게 거부한다 (#856).
        for k in ["typing_candidates", "quantity_conflicts", "definition_conflicts", "farkas_conflicts", "resolved", "abstained", "fines", "fines_over", "penalty_targets_rows", "capped_pairs"] {
            let mut c: Value = serde_json::from_str(&valid_cov).unwrap();
            c.as_object_mut().unwrap().remove(k);
            fs::write(dir.join("coverage.json"), c.to_string()).unwrap();
            assert!(!outputs_ready(&dir, false, true, false), "coverage.{k} 누락은 거부해야 함");
            let mut c: Value = serde_json::from_str(&valid_cov).unwrap();
            c[k] = json!("0");
            fs::write(dir.join("coverage.json"), c.to_string()).unwrap();
            assert!(!outputs_ready(&dir, false, true, false), "coverage.{k} 문자열은 거부해야 함");
        }
        {
            let mut c: Value = serde_json::from_str(&valid_cov).unwrap();
            c.as_object_mut().unwrap().remove("conflicts");
            fs::write(dir.join("coverage.json"), c.to_string()).unwrap();
            assert!(!outputs_ready(&dir, false, true, false), "conflicts 지도 누락은 거부해야 함");
        }
        fs::write(dir.join("coverage.json"), &valid_cov).unwrap();
        fs::remove_file(dir.join("penalty_targets.jsonl")).unwrap();
        assert!(!outputs_ready(&dir, false, true, false), "penalty_targets.jsonl 삭제 시 false 여야 함");
        fs::write(dir.join("penalty_targets.jsonl"), "").unwrap();
        fs::remove_file(dir.join("abstained.jsonl")).unwrap();
        assert!(!outputs_ready(&dir, false, true, false), "abstained.jsonl 삭제 시 false 여야 함");

        for missing in ["deleg.jsonl", "mirrors.jsonl", "limitation.jsonl", "hours.jsonl", "expiry.jsonl"] {
            let p = dir.join(missing);
            fs::remove_file(&p).unwrap();
            assert!(!outputs_ready(&dir, true, true, false), "{missing} 삭제 시 outputs_ready 는 false 여야 함");
            fs::write(&p, "").unwrap();
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn relative_shard_materialization_and_doc_shard_laws_total_match_unsharded() {
        let dir = mk_temp_dir("rel_shard_and_doc_laws");
        let src_dir = dir.join("rel_src");
        fs::create_dir_all(&src_dir).unwrap();
        let xml_a = src_dir.join("a.xml");
        let xml_b = src_dir.join("b.xml");
        fs::write(&xml_a, "<doc/>").unwrap();
        fs::write(&xml_b, "<doc/>").unwrap();

        let prev_cwd = std::env::current_dir().unwrap();
        std::env::set_current_dir(&dir).unwrap();
        let shards_res = materialize_shard_dirs(
            &[vec!["rel_src/a.xml".to_string()], vec!["rel_src/b.xml".to_string()]],
            Path::new("out/ordin/_shards"),
        );
        std::env::set_current_dir(&prev_cwd).unwrap();
        let sdirs = shards_res.unwrap();
        assert_eq!(sdirs.len(), 2);
        assert_eq!(xml_files(&dir.join("out/ordin/_shards/p00").to_string_lossy()).unwrap().len(), 1);
        assert_eq!(xml_files(&dir.join("out/ordin/_shards/p01").to_string_lossy()).unwrap().len(), 1);

        // 문서(kdocs) 비샤드 3건(또는 문맥 1 + 문서 3 = 4건)과 샤드 병합 laws 수가 정확히 일치해야 함 (#590)
        let mdir = dir.join("doc_merge");
        for (sh, docs) in [("p00", json!({"D1": 2, "D2": 1})), ("p01", json!({"D3": 3}))] {
            fs::create_dir_all(mdir.join(sh)).unwrap();
            let n_docs = docs.as_object().unwrap().len();
            fs::write(
                mdir.join(sh).join("summary.json"),
                json!({"doc": "prec", "laws": n_docs + 5, "law_articles": docs}).to_string(),
            )
            .unwrap();
            fs::write(
                mdir.join(sh).join("coverage.json"),
                json!({"grammar_version": "v", "units": 1, "parsed": 1, "coverage": 1.0, "coverage_defined": true, "np_layer": false, "conflict_group_schema": 1}).to_string(),
            )
            .unwrap();
        }
        merge_ordin_summaries(&mdir, &["p00".into(), "p01".into()]).unwrap();
        let merged = read_json(&mdir.join("summary.json")).unwrap();
        assert_eq!(merged["laws"], 8);

        // 자치법규(ordin) 샤드는 타 샤드 자치법규를 --context로 받으므로(p00: O3+법령6=ctx 7, p01: O1·O2+법령6=ctx 8)
        // 병합 시 이중 계상 없이 비샤드와 동일한 laws(9)·context_laws(6)를 복원해야 함 (#670)
        let odir = dir.join("ordin_merge");
        for (sh, ords, peer_cnt) in [
            ("p00", json!({"O1": 4, "O2": 2}), 1usize),
            ("p01", json!({"O3": 5}), 2usize),
        ] {
            fs::create_dir_all(odir.join(sh)).unwrap();
            let n_ords = ords.as_object().unwrap().len();
            let ctx = 6 + peer_cnt;
            fs::write(
                odir.join(sh).join("summary.json"),
                json!({"laws": n_ords + ctx, "context_laws": ctx, "law_articles": ords}).to_string(),
            )
            .unwrap();
            fs::write(
                odir.join(sh).join("coverage.json"),
                json!({"grammar_version": "v", "units": 1, "parsed": 1, "coverage": 1.0, "coverage_defined": true, "np_layer": false, "conflict_group_schema": 1}).to_string(),
            )
            .unwrap();
        }
        merge_ordin_summaries(&odir, &["p00".into(), "p01".into()]).unwrap();
        let omerged = read_json(&odir.join("summary.json")).unwrap();
        assert_eq!(omerged["laws"], 9);
        assert_eq!(omerged["context_laws"], 6);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn skeleton_and_context_view_zero_roundtrip_counts() {
        let full = json!({
            "id": "001234",
            "name": "시험법",
            "addendum": "부칙 본문",
            "addendum_date": "20250101",
            "roundtrip_checked": 24,
            "roundtrip_ok": 24,
            "eff_clause": {"prom": [2025, 1, 1], "eff": [2025, 1, 1]},
            "expiry": {"targets": [{"art": 1}], "skipped": []},
            "annexes": [{"kind": 1, "code": 100, "title": "별표 1", "text": "내용"}],
            "articles": [{"code": 1000, "title": "목적", "text": "제1조(목적) 과태료 100만원.", "paras": []}]
        });
        let sk = skeleton(full.clone());
        assert_eq!(sk["context"], json!(true));
        assert_eq!(sk["roundtrip_checked"], json!(0));
        assert_eq!(sk["roundtrip_ok"], json!(0));

        let cv = context_view(full);
        assert_eq!(cv["context"], json!(true));
        assert_eq!(cv["roundtrip_checked"], json!(0));
        assert_eq!(cv["roundtrip_ok"], json!(0));
        assert_eq!(cv["eff_clause"], Value::Null);
    }

    #[test]
    fn skeleton_preserves_deleted_sub_and_matches_klaw_xml_ctx() {
        // 1) Positive + Negative 대조 (INV-10): 삭제된 목은 deleted: true 보존, 살아 있는 목은 deleted 미부여
        let law = json!({
            "id": "009970",
            "name": "목삭제골격시험법",
            "addendum": "",
            "roundtrip_checked": 1,
            "roundtrip_ok": 1,
            "annexes": [],
            "articles": [{
                "code": 1000,
                "title": "정의",
                "text": "제1조(정의)",
                "deleted": false,
                "paras": [{
                    "no": 1,
                    "text": "① 다음 각 호와 같다.",
                    "deleted": false,
                    "items": [
                        {
                            "no": 1000,
                            "text": "1. 첫째 호",
                            "subs": [
                                {"no": 1, "text": "가. 삭제 <2024. 1. 1.>", "deleted": true},
                                {"no": 2, "text": "나. 살아 있는 목"}
                            ]
                        },
                        {
                            "no": 2000,
                            "text": "2. 삭제 <2024. 1. 1.>",
                            "subs": [],
                            "deleted": true
                        }
                    ]
                }]
            }]
        });
        let sk = skeleton(law);
        let items = sk["articles"][0]["paras"][0]["items"].as_array().unwrap();
        assert_eq!(items[1]["deleted"], json!(true));
        let subs = items[0]["subs"].as_array().unwrap();
        // Positive: 삭제된 목의 deleted: true 보존 및 키 순서(no -> text -> deleted) 유지
        assert_eq!(subs[0], json!({"no": 1, "text": "", "deleted": true}));
        let sub0_keys: Vec<&str> = subs[0].as_object().unwrap().keys().map(String::as_str).collect();
        assert_eq!(sub0_keys, vec!["no", "text", "deleted"]);
        // Negative: 살아 있는 목은 빈 본문 골격만 남기고 deleted 키가 생기지 않음
        assert_eq!(subs[1], json!({"no": 2, "text": ""}));
        assert!(subs[1].get("deleted").is_none());

        // 2) klaw_xml parse_law_bytes(is_ctx=false) -> context_view vs parse_law_bytes(is_ctx=true) 0-Diff 및 피클 왕복
        let xml = r#"<법령>
  <기본정보>
    <법령ID>009970</법령ID>
    <법령명_한글>목삭제골격시험법</법령명_한글>
    <법종구분>법률</법종구분>
    <시행일자>20260101</시행일자>
    <공포일자>20251201</공포일자>
  </기본정보>
  <조문>
    <조문단위>
      <조문번호>1</조문번호>
      <조문여부>조문</조문여부>
      <조문제목>정의</조문제목>
      <조문내용>제1조(정의)</조문내용>
      <항>
        <항번호>①</항번호>
        <항내용>① 다음 각 호와 같다.</항내용>
        <호>
          <호번호>1.</호번호>
          <호내용>1. 첫째 호</호내용>
          <목>
            <목번호>가.</목번호>
            <목내용>가. 삭제 &lt;2024. 1. 1.&gt;</목내용>
          </목>
          <목>
            <목번호>나.</목번호>
            <목내용>나. 살아 있는 목</목내용>
          </목>
        </호>
      </항>
    </조문단위>
  </조문>
</법령>"#;
        let full_parsed = klaw_xml::parse_law_bytes("997.xml", xml.as_bytes(), false, None, false).unwrap();
        let ctx_parsed = klaw_xml::parse_law_bytes("997.xml", xml.as_bytes(), true, None, false).unwrap();
        let mut full_json = String::new();
        let mut ctx_json = String::new();
        klaw_xml::write_law(&mut full_json, &full_parsed);
        klaw_xml::write_law(&mut ctx_json, &ctx_parsed);
        let full_val: Value = serde_json::from_str(&full_json).unwrap();
        let ctx_val: Value = serde_json::from_str(&ctx_json).unwrap();

        let cv_from_full = context_view(full_val);
        assert_eq!(cv_from_full, ctx_val);
        let pv = klaw_pack::conv::law_to_pv(&cv_from_full).unwrap();
        let roundtripped = klaw_pack::conv::pv_to_json(&pv).unwrap();
        assert_eq!(roundtripped, ctx_val);
    }

    fn meta_row_for_load_test(p: &std::path::Path) -> Value {
        let m = file_meta_guard(&p.to_string_lossy()).unwrap();
        json!({"size": m.size, "mtime_ns": m.mtime_ns, "ctime_ns": m.ctime_ns, "ino": m.ino, "dev": m.dev})
    }

    #[test]
    fn load_files_sha_merges_multiple_comma_separated_files() {
        let dir = std::env::temp_dir().join(format!("klaw_files_sha_merge_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let h1 = "1".repeat(64);
        let h2 = "2".repeat(64);
        let h3 = "3".repeat(64);
        let h_dup = "9".repeat(64);
        let p_law = dir.join("law.xml");
        let p_adm = dir.join("admrul.xml");
        let p_ord = dir.join("ordin.xml");
        fs::write(&p_law, b"<law id=\"1\"/>").unwrap();
        fs::write(&p_adm, b"<law id=\"2\"/>").unwrap();
        fs::write(&p_ord, b"<law id=\"3\"/>").unwrap();
        let k_law = p_law.to_string_lossy().into_owned();
        let k_adm = p_adm.to_string_lossy().into_owned();
        let k_ord = p_ord.to_string_lossy().into_owned();
        let r_law = meta_row_for_load_test(&p_law);
        let r_adm = meta_row_for_load_test(&p_adm);
        let r_ord = meta_row_for_load_test(&p_ord);
        let s1 = dir.join("law_state.json");
        let s2 = dir.join("ordin_state.json");
        fs::write(
            &s1,
            serde_json::to_vec(&json!({
                "files_sha256": { k_law.clone(): h1, k_adm.clone(): h2 },
                "files_meta": { k_law.clone(): r_law, k_adm.clone(): r_adm }
            }))
            .unwrap(),
        )
        .unwrap();
        fs::write(
            &s2,
            serde_json::to_vec(&json!({
                "files_sha256": { k_law.clone(): h_dup, k_ord.clone(): h3 },
                "files_meta": { k_law.clone(): meta_row_for_load_test(&p_law), k_ord.clone(): r_ord }
            }))
            .unwrap(),
        )
        .unwrap();
        let wanted = vec![
            k_law.clone(),
            k_adm.clone(),
            k_ord.clone(),
            dir.join("missing.xml").to_string_lossy().into_owned(),
        ];
        let joined = format!("{},{}", s1.display(), s2.display());
        let got = load_files_sha(&joined, &wanted).unwrap();
        assert_eq!(got.len(), 3);
        assert_eq!(got.get(&k_law).map(String::as_str), Some(h1.as_str()));
        assert_eq!(got.get(&k_adm).map(String::as_str), Some(h2.as_str()));
        assert_eq!(got.get(&k_ord).map(String::as_str), Some(h3.as_str()));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn doc_shard_max_for_caps_heavy_corpora_and_respects_smaller_user_limit() {
        assert_eq!(doc_shard_max_for("eflaw_history", 0), 0);
        assert_eq!(doc_shard_max_for("ttSpecialDecc", 0), 0);
        assert_eq!(doc_shard_max_for("lstrmRltJo", 0), 0);

        assert_eq!(doc_shard_max_for("eflaw_history", DEFAULT_ORDIN_SHARD_MAX), 10_000);
        for kind in ["ttSpecialDecc", "ordinbyl", "nlrc", "prec"] {
            assert_eq!(doc_shard_max_for(kind, DEFAULT_ORDIN_SHARD_MAX), 15_000);
        }
        assert_eq!(doc_shard_max_for("lstrmRltJo", DEFAULT_ORDIN_SHARD_MAX), DEFAULT_ORDIN_SHARD_MAX);
        assert_eq!(doc_shard_max_for("lstrmAI", 20_000), 25_000);
        // 30,000 지정 시 상한이 그대로라 하한 경고 조건(doc > ordin)이 성립하지 않는다 (#876)
        assert_eq!(doc_shard_max_for("lstrmAI", 30_000), 30_000);

        // 사용자가 더 작은 --ordin-shard-max 를 지정하면 중량 코퍼스도 그 상한을 존중한다
        assert_eq!(doc_shard_max_for("eflaw_history", 4_000), 4_000);
        assert_eq!(doc_shard_max_for("ttSpecialDecc", 12_000), 12_000);
        assert_eq!(doc_shard_max_for("ordinbyl", 8_000), 8_000);
        assert_eq!(doc_shard_max_for("nlrc", 8_000), 8_000);
        assert_eq!(doc_shard_max_for("prec", 8_000), 8_000);
    }

    #[test]
    fn tables_mem_concurrency_cap_and_can_dag_parallel_respect_live_headroom() {
        const G: u64 = 1 << 30;
        const M: u64 = 1 << 20;

        // 대형 입력(1 GiB laws.jsonl → 4 GiB 요구)에서 잔여 여유가 5 GiB 뿐이면 동시 1개로 제한
        assert_eq!(tables_mem_concurrency_cap(1024 * M, Some(5 * G), 2), 1);
        // 잔여 여유가 12 GiB 이면 2-way(klaw-tables all + klaw-num caps) 허용
        assert_eq!(tables_mem_concurrency_cap(1024 * M, Some(12 * G), 2), 2);
        // 소형 입력(16 MiB → 최소 256 MiB 요구)은 1 GiB 여유에서도 2-way 유지
        assert_eq!(tables_mem_concurrency_cap(16 * M, Some(1 * G), 2), 2);
        assert_eq!(tables_mem_concurrency_cap(1024 * M, None, 2), 2);

        // 총 grant 가 36 GiB 여도 이미 형제 태스크가 메모리를 써서 실시간 여유가 6 GiB 뿐이면 3-way(emit+tables+sem) 비활성화
        assert!(!can_dag_parallel_with(4, Some(36 * G), Some(6 * G), 155_000, 700 * M));
        // 실시간 여유가 20 GiB 이상이면 3-way 허용
        assert!(can_dag_parallel_with(4, Some(36 * G), Some(20 * G), 155_000, 700 * M));
    }

    #[test]
    fn dag_mem_allows_more_heavy_protects_lake_and_prevents_deadlock() {
        const G: u64 = 1 << 30;

        // 실행 중인 heavy 가 0개이면 교착 방지를 위해 잔여 메모리가 작아도 반드시 1개 진입 허용
        assert!(dag_mem_allows_more_heavy(0, 0, false, Some(1 * G), Some(44 * G)));
        assert!(dag_mem_allows_more_heavy(0, 0, true, Some(1 * G), Some(44 * G)));

        // 일반 heavy 가 돌고 있을 때 잔여 < 8 GiB 이면 보류, >= 8 GiB 이면 허용
        assert!(!dag_mem_allows_more_heavy(1, 0, false, Some(7 * G), Some(44 * G)));
        assert!(dag_mem_allows_more_heavy(1, 0, false, Some(8 * G), Some(44 * G)));

        // lake build 가 실행 중이거나 진입하려는 태스크가 lake 이면 12 GiB 이상 여유가 있을 때만 추가 진입 허용
        assert!(!dag_mem_allows_more_heavy(1, 1, false, Some(10 * G), Some(44 * G)));
        assert!(!dag_mem_allows_more_heavy(1, 0, true, Some(10 * G), Some(44 * G)));
        assert!(dag_mem_allows_more_heavy(1, 1, false, Some(12 * G), Some(44 * G)));
        assert!(dag_mem_allows_more_heavy(2, 0, false, None, None));

        // 소형 예산(mem_cap < 16 GiB / < 24 GiB) 구간에서는 요구 여유분이 mem_cap / 2 로 낮아져 과도한 영구 보류를 막는다
        assert!(!dag_mem_allows_more_heavy(1, 0, false, Some(4 * G), Some(10 * G)));
        assert!(dag_mem_allows_more_heavy(1, 0, false, Some(5 * G), Some(10 * G)));
        assert!(!dag_mem_allows_more_heavy(1, 1, false, Some(7 * G), Some(16 * G)));
        assert!(dag_mem_allows_more_heavy(1, 1, false, Some(8 * G), Some(16 * G)));
    }

    #[test]
    fn run_dag_defers_heavy_tasks_under_tight_memory_and_recovers_on_relief() {
        const G: u64 = 1 << 30;

        // 1) 여유 메모리가 4 GiB(첫 heavy 차감 뒤 0 GiB)로 묶여 있으면 max_parallel=3 이어도 heavy 3개가 직렬(동시 최대 1)로 실행되고 교착 없이 완주한다.
        let active = Arc::new(Mutex::new(0usize));
        let max_seen = Arc::new(Mutex::new(0usize));
        let make = |name: &str| {
            let a = Arc::clone(&active);
            let m = Arc::clone(&max_seen);
            DagTask {
                name: name.into(),
                deps: vec![],
                heavy: true,
                lake: false,
                uses_gpu: false,
                run: Box::new(move |_| {
                    {
                        let mut g = a.lock().unwrap();
                        *g += 1;
                        let mut mg = m.lock().unwrap();
                        *mg = (*mg).max(*g);
                    }
                    std::thread::sleep(std::time::Duration::from_millis(25));
                    *a.lock().unwrap() -= 1;
                    0
                }),
            }
        };
        let (steps, rc) = run_dag_with(
            vec![make("h1"), make("h2"), make("h3")],
            6,
            3,
            || Some(4 * G),
            || Some(44 * G),
            std::time::Duration::from_millis(10),
            |_| {},
        );
        assert_eq!(rc, 0);
        assert_eq!(steps.len(), 3);
        assert_eq!(*max_seen.lock().unwrap(), 1);

        // 2) 처음에는 여유 부족(4 GiB)으로 두 번째 heavy 가 보류되다가, 실행 도중 여유가 회복(20 GiB)되면 wait_timeout 재평가를 통해 동시 투입된다.
        let avail = Arc::new(Mutex::new(4 * G));
        let avail_probe = Arc::clone(&avail);
        let avail_relief = Arc::clone(&avail);
        let overlap = Arc::new(Mutex::new(0usize));
        let active2 = Arc::new(Mutex::new(0usize));
        let a_t1 = Arc::clone(&active2);
        let o_t1 = Arc::clone(&overlap);
        let a_t2 = Arc::clone(&active2);
        let o_t2 = Arc::clone(&overlap);
        let (tx_started, rx_started) = std::sync::mpsc::channel();
        let (tx_joined, rx_joined) = std::sync::mpsc::channel();

        let t1 = DagTask {
            name: "first_heavy".into(),
            deps: vec![],
            heavy: true,
            lake: false,
            uses_gpu: false,
            run: Box::new(move |_| {
                {
                    let mut g = a_t1.lock().unwrap();
                    *g += 1;
                    let mut og = o_t1.lock().unwrap();
                    *og = (*og).max(*g);
                }
                let _ = tx_started.send(());
                std::thread::sleep(std::time::Duration::from_millis(20));
                *avail_relief.lock().unwrap() = 20 * G;
                let _ = rx_joined.recv_timeout(std::time::Duration::from_secs(2));
                *a_t1.lock().unwrap() -= 1;
                0
            }),
        };
        let t2 = DagTask {
            name: "second_heavy".into(),
            deps: vec![],
            heavy: true,
            lake: false,
            uses_gpu: false,
            run: Box::new(move |_| {
                let _ = rx_started.recv_timeout(std::time::Duration::from_secs(2));
                {
                    let mut g = a_t2.lock().unwrap();
                    *g += 1;
                    let mut og = o_t2.lock().unwrap();
                    *og = (*og).max(*g);
                }
                let _ = tx_joined.send(());
                *a_t2.lock().unwrap() -= 1;
                0
            }),
        };
        let (steps2, rc2) = run_dag_with(
            vec![t1, t2],
            4,
            2,
            move || Some(*avail_probe.lock().unwrap()),
            || Some(44 * G),
            std::time::Duration::from_millis(15),
            |_| {},
        );
        assert_eq!(rc2, 0);
        assert_eq!(steps2.len(), 2);
        assert_eq!(*overlap.lock().unwrap(), 2);

        // 3) #630: heavy=false, lake=true 태스크도 메모리 백프레셔를 우회하지 못한다.
        assert!(!dag_mem_allows_more_heavy(0, 1, false, Some(10 * G), Some(44 * G)));
        let active3 = Arc::new(Mutex::new(0usize));
        let max3 = Arc::new(Mutex::new(0usize));
        let mk_task = |name: &str, heavy: bool, lake: bool| {
            let a = Arc::clone(&active3);
            let m = Arc::clone(&max3);
            DagTask {
                name: name.into(),
                deps: vec![],
                heavy,
                lake,
                uses_gpu: false,
                run: Box::new(move |_| {
                    {
                        let mut g = a.lock().unwrap();
                        *g += 1;
                        let mut mg = m.lock().unwrap();
                        *mg = (*mg).max(*g);
                    }
                    std::thread::sleep(std::time::Duration::from_millis(25));
                    *a.lock().unwrap() -= 1;
                    0
                }),
            }
        };
        let (steps3, rc3) = run_dag_with(
            vec![mk_task("lake_only", false, true), mk_task("h_only", true, false)],
            6,
            2,
            || Some(4 * G),
            || Some(44 * G),
            std::time::Duration::from_millis(10),
            |_| {},
        );
        assert_eq!(rc3, 0);
        assert_eq!(steps3.len(), 2);
        assert_eq!(*max3.lock().unwrap(), 1, "lake(heavy=false) 와 heavy 는 4 GiB 에서 동시 실행되면 안 됨");

        // 4) #630: 소형 cgroup(10 GiB, 가용 10 GiB)에서는 cap/2=5 GiB 기준으로 heavy 2개가 동시 진입할 수 있고,
        //    20 GiB 가용에서 [lake, heavy] 순서도 [heavy, lake] 와 동일하게 동시 진입한다.
        let run_pair_overlap = |tasks: Vec<(bool, bool)>, avail_v: u64, cap_v: Option<u64>| -> usize {
            let act = Arc::new(Mutex::new(0usize));
            let max = Arc::new(Mutex::new(0usize));
            let mut dag_tasks = Vec::new();
            for (i, (heavy, lake)) in tasks.into_iter().enumerate() {
                let a = Arc::clone(&act);
                let m = Arc::clone(&max);
                dag_tasks.push(DagTask {
                    name: format!("p{i}"),
                    deps: vec![],
                    heavy,
                    lake,
                    uses_gpu: false,
                    run: Box::new(move |_| {
                        {
                            let mut g = a.lock().unwrap();
                            *g += 1;
                            let mut mg = m.lock().unwrap();
                            *mg = (*mg).max(*g);
                        }
                        std::thread::sleep(std::time::Duration::from_millis(30));
                        *a.lock().unwrap() -= 1;
                        0
                    }),
                });
            }
            let (_s, rc) = run_dag_with(
                dag_tasks,
                4,
                2,
                move || Some(avail_v),
                move || cap_v,
                std::time::Duration::from_millis(10),
                |_| {},
            );
            assert_eq!(rc, 0);
            let out = *max.lock().unwrap();
            out
        };
        assert_eq!(run_pair_overlap(vec![(true, false), (true, false)], 10 * G, Some(10 * G)), 2);
        assert_eq!(run_pair_overlap(vec![(true, true), (true, false)], 20 * G, None), 2);
        assert_eq!(run_pair_overlap(vec![(true, false), (true, true)], 20 * G, None), 2);
    }

    #[test]
    fn prune_stale_shard_dirs_cleans_pnn_and_shards_root_when_unsharded() {
        let dir = std::env::temp_dir().join(format!("klaw_prune_599_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("p00")).unwrap();
        fs::create_dir_all(dir.join("p01")).unwrap();
        fs::create_dir_all(dir.join("_shards").join("p00")).unwrap();
        fs::write(dir.join("summary.json"), b"{\"laws\":1}\n").unwrap();

        prune_stale_shard_dirs(&dir, &[]);
        assert!(!dir.join("p00").exists());
        assert!(!dir.join("p01").exists());
        assert!(!dir.join("_shards").exists());
        assert!(dir.join("summary.json").is_file());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn issue_768_arg_date_part_and_path_date() {
        assert!(valid_ymd("20240229"));
        assert!(!valid_ymd("20260229"));
        assert!(!valid_ymd("20261301"));
        assert_eq!(ymd("2026-12-18"), "20261218");
        assert!(parse_ymd("2026-02-30").is_err());
        assert_eq!(check_part("0/3"), Some((0, 3)));
        assert_eq!(check_part("1/3"), Some((1, 3)));
        assert_eq!(check_part("2/3"), Some((2, 3)));
        assert_eq!(check_part("3/3"), None, "0-기반 klaw-xml 계약에서 K == N 은 범위 밖");
        assert_eq!(check_part("0/0"), None);
        assert_eq!(check_part("5/2"), None);
        assert_eq!(check_part("-1/3"), None);
        let pa = parse_args(&[
            "all".into(),
            "--raw".into(), "tests/samples/sample".into(),
            "--out".into(), "/tmp/o".into(),
            "--part".into(), " 0 / 8 ".into(),
        ]);
        assert_eq!(pa.part, "0/8");
        assert_eq!(path_date("snap1202612189"), "");
        assert_eq!(path_date("snap-2026-02-30"), "");
        assert_eq!(path_date("snap_2026-1218"), "");
        assert_eq!(path_date("snap/20261218/law"), "20261218");
        assert_eq!(path_date("snap/2026-12-18/law"), "20261218");
        assert_eq!(run_summary(&[]), 2);
        assert_eq!(run_summary(&["/nonexistent-klaw-768".into(), "extra".into()]), 2);
        assert_eq!(run_summary(&["/nonexistent-klaw-768".into()]), 1);
        assert_eq!(run_full(&["--snap".into(), "/tmp/s".into(), "--out".into(), "/tmp/o".into(), "--date".into(), "2026-02-30".into()]), 2);
        assert_eq!(run_full(&["--snap".into(), "/tmp/s".into(), "--out".into(), "/tmp/o".into(), "--jobs".into(), "-1".into()]), 2);

        // np_avail=true 일 때 Kiwi 모델 지문이 바뀌면 rec_ver 도 함께 바뀌어 sem/_rec 구캐시 재사용을 막는다
        let (_, _, ra, ka, _) = compute_cache_versions(true, Some("libA|modelA"), None);
        let (_, _, rb, kb, _) = compute_cache_versions(true, Some("libA|modelB"), None);
        assert_ne!(ka, kb);
        assert_ne!(ra, rb);
    }

    /// #915: --no-sem 빌드는 옛 sem 산출물(coverage·shards·JSONL)을 지워 새 summary 와 섞이지 않게 한다.
    #[test]
    fn issue_915_no_sem_cleanup_removes_stale_sem_outputs() {
        let dir = mk_temp_dir("915_no_sem_cleanup");
        for f in ["coverage.json", "typing.jsonl", "conflicts.jsonl", "resolved.jsonl", "abstained.jsonl", "penalty_targets.jsonl"] {
            fs::write(dir.join(f), "stale").unwrap();
        }
        fs::create_dir_all(dir.join("shards")).unwrap();
        fs::write(dir.join("shards/law-00.jsonl"), "stale").unwrap();
        fs::write(dir.join("summary.json"), "{}").unwrap();
        cleanup_sem_outputs(&dir);
        for f in ["coverage.json", "typing.jsonl", "conflicts.jsonl", "resolved.jsonl", "abstained.jsonl", "penalty_targets.jsonl"] {
            assert!(!dir.join(f).exists(), "{f} 가 남았다");
        }
        assert!(!dir.join("shards").exists(), "shards 디렉터리가 남았다");
        assert!(dir.join("summary.json").exists(), "sem 밖 산출물은 건드리면 안 된다");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn issue_768_xml_files_errors_and_count_lines() {
        let dir = mk_temp_dir("768_xml");
        assert!(xml_files(&dir.join("missing").to_string_lossy()).is_err());
        assert!(xml_files(",").is_err(), "빈 쉼표 경로 조각은 빈 코퍼스로 통과하면 안 됨");
        assert!(xml_files(&format!("{},", dir.display())).is_err());
        let f = dir.join("a.xml");
        fs::write(&f, b"<x/>").unwrap();
        assert!(xml_files(&f.to_string_lossy()).is_err(), "파일 경로는 디렉터리가 아님");
        fs::create_dir_all(dir.join("sub.xml")).unwrap();
        fs::write(dir.join("sub.xml").join("b.XML"), b"<x/>").unwrap();
        #[cfg(unix)]
        {
            // 이름상 a_alias 가 sub.xml 보다 앞이어도 실제 디렉터리 sub.xml 이 결정적으로 우선 수집된다
            std::os::unix::fs::symlink(dir.join("sub.xml"), dir.join("a_alias")).unwrap();
        }
        let got = xml_files(&format!("{0},{0}", dir.display())).unwrap();
        assert_eq!(got.len(), 2, "중복 디렉터리 접기 + .XML 포함 + .xml 디렉터리 제외: {got:?}");
        assert!(got.iter().any(|p| p.ends_with("sub.xml/b.XML")));
        let lines_p = dir.join("lines.txt");
        fs::write(&lines_p, b"").unwrap();
        assert_eq!(count_lines(&lines_p).unwrap(), 0);
        fs::write(&lines_p, b"a\n").unwrap();
        assert_eq!(count_lines(&lines_p).unwrap(), 1);
        fs::write(&lines_p, b"a\nb").unwrap();
        assert_eq!(count_lines(&lines_p).unwrap(), 2);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn issue_768_outputs_ready_clean_vs_truncated() {
        let dir = mk_temp_dir("768_outputs_ready");
        let base_jsonls = [
            "faults.jsonl", "brackets.jsonl", "equiv.jsonl", "caps.jsonl", "surcharges.jsonl",
            "amend_impact.jsonl", "quorum.jsonl", "deleg.jsonl", "mirrors.jsonl",
            "limitation.jsonl", "hours.jsonl", "expiry.jsonl",
        ];
        let sem_jsonls = [
            "conflicts.jsonl", "resolved.jsonl", "abstained.jsonl", "quantity_conflicts.jsonl",
            "definition_conflicts.jsonl", "typing.jsonl", "fines.jsonl",
            "farkas_conflicts.jsonl", "conflict_groups.jsonl", "penalty_targets.jsonl",
        ];
        for f in base_jsonls.iter().chain(sem_jsonls.iter()) {
            fs::write(dir.join(f), b"").unwrap();
        }
        fs::create_dir_all(dir.join("sem")).unwrap();
        fs::create_dir_all(dir.join("shards")).unwrap();
        fs::create_dir_all(dir.join("lean/KLawC")).unwrap();
        fs::create_dir_all(dir.join("lean/KLawC/Shards")).unwrap();
        fs::write(dir.join("lean/KLawC.lean"), b"import KLawC.Core\nimport KLawC.Theories\nimport KLawC.Shards.S000\n").unwrap();
        fs::write(dir.join("lean/KLawC/Shards/S000.lean"), b"import KLawC.AuditCmd\nimport KLawC.Core\nimport KLawC.Theories\n").unwrap();
        fs::write(dir.join("check_symbols.json"), b"{\"atoms\": {\"0\": \"p\"}, \"acts\": {\"0\": \"a\"}}\n").unwrap();
        // 지면이 기록하는 검사·샤드 건수와 Lean 산출물 본체를 모두 갖춘 정상 coverage (#856).
        let cov_with = |over: Value| -> Value {
            let mut m: Map<String, Value> = serde_json::from_value(json!({
                "units": 3, "parsed": 3,
                "typing_candidates": 0, "quantity_conflicts": 0, "definition_conflicts": 0,
                "farkas_conflicts": 0, "resolved": 0, "abstained": 0, "conflict_groups": 0,
                "fines": 0, "fines_over": 0, "penalty_targets_rows": 0, "capped_pairs": 0,
                "conflicts": {}, "penalty_targets": {"penalty_refs": 1}, "group_size": {"1": 1},
                "checks_mods": 0, "certs_ok": 0, "certs_skipped": 0, "certs_over_cap": 0,
                "certs_convert_failed": 0, "certs_sat": 0, "res_skipped": 0, "certs": 0,
                "sig_pairs": 0, "max_group": 1, "shards_mods": 1
            }))
            .unwrap();
            for (k, v) in over.as_object().unwrap() {
                m.insert(k.clone(), v.clone());
            }
            Value::Object(m)
        };

        // 1) 결함 0건·법률유보 후보 0건인 정상 코퍼스(laws=3, parsed=3, typing_candidates=0)는 outputs_ready=true 여야 함
        fs::write(
            dir.join("summary.json"),
            serde_json::to_vec(&json!({
                "laws": 3,
                "context_laws": 0,
                "refs": 2,
                "refs_ok": 2,
                "law_articles": {"001": 1, "002": 1, "003": 1},
                "faults": {},
                "expiry": {"targets": 0, "unmarked": 0, "skipped": {}}
            })).unwrap(),
        ).unwrap();
        fs::write(dir.join("coverage.json"), serde_json::to_vec(&cov_with(json!({}))).unwrap()).unwrap();
        // klaw-sem 완료 표식(.complete)이 없는 샤드는 부분 샤드로 보고 거부해야 한다 (#915).
        assert!(!outputs_ready(&dir, false, false, false), "완료 표식 없는 샤드 디렉터리는 부분 샤드다");
        fs::write(dir.join("shards/.complete"), b"{\"laws\":3,\"files\":1}\n").unwrap();
        assert!(outputs_ready(&dir, false, false, false), "무결함·법률유보 0건 정상 빌드는 증분 준비 상태여야 함");

        // 1b) refs_ok 가 null 이거나 빠진 요약은 인용 검사 통계가 없는 부분 산출물이다 (#846).
        for bad in [
            // refs_ok 가 refs 보다 크거나 새 통계 키가 음수면 손상된 요약이다 (#846 리뷰).
            json!({"laws": 3, "context_laws": 0, "refs": 2, "refs_ok": 3,
                   "law_articles": {"001": 1, "002": 1, "003": 1}, "faults": {},
                   "expiry": {"targets": 0, "unmarked": 0, "skipped": {}}}),
            json!({"laws": 3, "context_laws": 0, "refs": 2, "refs_ok": 2, "refs_fault": -1,
                   "law_articles": {"001": 1, "002": 1, "003": 1}, "faults": {},
                   "expiry": {"targets": 0, "unmarked": 0, "skipped": {}}}),
            json!({"laws": 3, "context_laws": 0, "refs": 2, "refs_ok": null,
                   "law_articles": {"001": 1, "002": 1, "003": 1}, "faults": {},
                   "expiry": {"targets": 0, "unmarked": 0, "skipped": {}}}),
            json!({"laws": 3, "context_laws": 0, "refs": 2,
                   "law_articles": {"001": 1, "002": 1, "003": 1}, "faults": {},
                   "expiry": {"targets": 0, "unmarked": 0, "skipped": {}}}),
        ] {
            fs::write(dir.join("summary.json"), serde_json::to_vec(&bad).unwrap()).unwrap();
            assert!(!outputs_ready(&dir, false, false, false), "refs_ok 가 null/누락이면 거부해야 함: {bad}");
        }
        fs::write(
            dir.join("summary.json"),
            serde_json::to_vec(&json!({
                "laws": 3,
                "context_laws": 0,
                "refs": 2,
                "refs_ok": 2,
                "law_articles": {"001": 1, "002": 1, "003": 1},
                "faults": {},
                "expiry": {"targets": 0, "unmarked": 0, "skipped": {}}
            })).unwrap(),
        ).unwrap();

        // 2) summary.json 에 결함 1건이 기록되어 있는데 faults.jsonl 이 빈 파일로 절단된 경우(다른 JSONL 이 비어 있지 않아도) false
        fs::write(dir.join("deleg.jsonl"), b"{\"ok\":true}\n").unwrap();
        fs::write(
            dir.join("summary.json"),
            serde_json::to_vec(&json!({
                "laws": 3,
                "context_laws": 0,
                "refs": 2,
                "refs_ok": 2,
                "law_articles": {"001": 1, "002": 1, "003": 1},
                "faults": {"A/danglingArticle": 1},
                "expiry": {"targets": 0, "unmarked": 0, "skipped": {}}
            })).unwrap(),
        ).unwrap();
        assert!(!outputs_ready(&dir, false, false, false), "faults.jsonl 절단 시 다른 JSONL 이 있어도 거부해야 함");

        // 3) coverage.json 에 typing_candidates=1 인데 typing.jsonl 이 0바이트로 절단된 경우 false
        fs::write(dir.join("faults.jsonl"), b"{\"grade\":\"A\",\"kind\":\"danglingArticle\"}\n").unwrap();
        assert!(outputs_ready(&dir, false, false, false));
        fs::write(
            dir.join("coverage.json"),
            serde_json::to_vec(&cov_with(json!({"typing_candidates": 1}))).unwrap(),
        ).unwrap();
        assert!(!outputs_ready(&dir, false, false, false), "typing.jsonl 절단 감지");

        // 4) resolved·conflicts 부분 절단(0건이 아닌 절단)과 건수 합산 오버플로도 거부 (#826 재리뷰)
        fs::write(dir.join("typing.jsonl"), b"{\"ok\":true}\n").unwrap();
        fs::write(dir.join("resolved.jsonl"), b"{\"ok\":true}\n").unwrap();
        fs::write(dir.join("conflicts.jsonl"), b"{\"ok\":true}\n").unwrap();
        fs::write(dir.join("conflict_groups.jsonl"), b"{\"ok\":true}\n").unwrap();
        let cov = |resolved: i64, conflicts: Value, groups: Value| {
            fs::write(
                dir.join("coverage.json"),
                serde_json::to_vec(&cov_with(json!({
                    "typing_candidates": 1, "resolved": resolved, "abstained": 0,
                    "conflicts": conflicts, "conflict_groups": groups
                })))
                .unwrap(),
            )
            .unwrap();
        };
        cov(2, json!({"A/x": 2}), json!(1));
        assert!(!outputs_ready(&dir, false, false, false), "resolved·conflicts 2건 기록에 1줄만 있으면 부분 절단 거부");
        cov(1, json!({"A/x": 1}), json!(2));
        assert!(!outputs_ready(&dir, false, false, false), "conflict_groups 2건 기록에 1줄만 있으면 부분 절단 거부");
        cov(1, json!({"A/x": 1}), json!(-1));
        assert!(!outputs_ready(&dir, false, false, false), "conflict_groups 음수 기록은 거부");
        cov(1, json!({"A/x": 1}), json!("1"));
        assert!(!outputs_ready(&dir, false, false, false), "conflict_groups 타입 오류 기록은 거부");
        cov(1, json!({"A/x": 1}), json!(1));
        assert!(outputs_ready(&dir, false, false, false), "기록 건수와 줄 수가 맞으면 통과");

        // 5) abstained 부분 절단·음수·타입 오류 기록도 거부 (#952)
        fs::write(dir.join("abstained.jsonl"), b"{\"ok\":true}\n").unwrap();
        let cov_ab = |abstained: Value| {
            fs::write(
                dir.join("coverage.json"),
                serde_json::to_vec(&cov_with(json!({
                    "typing_candidates": 1, "resolved": 1, "abstained": abstained,
                    "conflicts": {"A/x": 1}, "conflict_groups": 1
                })))
                .unwrap(),
            )
            .unwrap();
        };
        cov_ab(json!(2));
        assert!(!outputs_ready(&dir, false, false, false), "abstained 2건 기록에 1줄만 있으면 부분 절단 거부");
        cov_ab(json!(-1));
        assert!(!outputs_ready(&dir, false, false, false), "abstained 음수 기록은 거부");
        cov_ab(json!("1"));
        assert!(!outputs_ready(&dir, false, false, false), "abstained 타입 오류 기록은 거부");
        {
            let mut c = cov_with(json!({
                "typing_candidates": 1, "resolved": 1,
                "conflicts": {"A/x": 1}, "conflict_groups": 1
            }));
            c.as_object_mut().unwrap().remove("abstained");
            fs::write(dir.join("coverage.json"), serde_json::to_vec(&c).unwrap()).unwrap();
        }
        assert!(!outputs_ready(&dir, false, false, false), "abstained.jsonl 비어 있지 않은데 coverage.json 키가 빠지면 거부");
        cov_ab(json!(1));
        assert!(outputs_ready(&dir, false, false, false), "abstained 기록 건수와 줄 수가 맞으면 통과");
        cov(1, json!({"A/x": i64::MAX, "B/y": 1}), json!(1));
        assert!(!outputs_ready(&dir, false, false, false), "conflicts 합산 오버플로는 패닉·랩 없이 거부");
        fs::write(
            dir.join("summary.json"),
            serde_json::to_vec(&json!({
                "laws": 3, "context_laws": 0, "refs": 2, "refs_ok": 2,
                "law_articles": {"001": 1, "002": 1, "003": 1},
                "faults": {"A/x": i64::MAX, "B/y": 1},
                "expiry": {"targets": i64::MAX, "unmarked": 0, "skipped": {"s": 1}}
            })).unwrap(),
        ).unwrap();
        cov(1, json!({"A/x": 1}), json!(1));
        assert!(!outputs_ready(&dir, false, false, false), "faults·expiry 합산 오버플로는 패닉·랩 없이 거부");

        // 6) Lean 산출물 본체가 지워지거나 잘리면 샤드·검사·벌칙 모듈이 빠져도 거부한다 (#856).
        fs::write(
            dir.join("summary.json"),
            serde_json::to_vec(&json!({
                "laws": 3, "context_laws": 0, "refs": 2, "refs_ok": 2,
                "law_articles": {"001": 1, "002": 1, "003": 1},
                "faults": {"A/danglingArticle": 1}, "expiry": {"targets": 0, "unmarked": 0, "skipped": {}}
            })).unwrap(),
        ).unwrap();
        cov_ab(json!(1));
        assert!(outputs_ready(&dir, false, false, false), "정상 기준선");
        // 샤드 파일 삭제·0바이트·KLawC.lean 에서 샤드 import 소실
        fs::remove_file(dir.join("lean/KLawC/Shards/S000.lean")).unwrap();
        assert!(!outputs_ready(&dir, false, false, false), "샤드 파일 삭제 감지");
        fs::write(dir.join("lean/KLawC/Shards/S000.lean"), b"").unwrap();
        assert!(!outputs_ready(&dir, false, false, false), "샤드 파일 0바이트 감지");
        fs::write(dir.join("lean/KLawC/Shards/S000.lean"), b"import KLawC.Core\n").unwrap();
        fs::write(dir.join("lean/KLawC.lean"), b"import KLawC.Core\nimport KLawC.Theories\n").unwrap();
        assert!(!outputs_ready(&dir, false, false, false), "KLawC.lean 이 핵심 모듈만 import 해도 거부");
        fs::write(dir.join("lean/KLawC.lean"), b"import KLawC.Core\nimport KLawC.Theories\nimport KLawC.Shards.S000\n").unwrap();
        assert!(outputs_ready(&dir, false, false, false));
        // check_symbols.json 삭제·모양 손상
        let sym = fs::read(dir.join("check_symbols.json")).unwrap();
        fs::remove_file(dir.join("check_symbols.json")).unwrap();
        assert!(!outputs_ready(&dir, false, false, false), "check_symbols.json 삭제 감지");
        fs::write(dir.join("check_symbols.json"), b"{\"atoms\": 1}").unwrap();
        assert!(!outputs_ready(&dir, false, false, false), "check_symbols.json 모양 손상 감지");
        fs::write(dir.join("check_symbols.json"), &sym).unwrap();
        // 검사 모듈 수와 Checks/*.lean
        fs::create_dir_all(dir.join("lean/KLawC/Checks")).unwrap();
        fs::write(
            dir.join("coverage.json"),
            serde_json::to_vec(&cov_with(json!({
                "typing_candidates": 1, "resolved": 1, "abstained": 1,
                "conflicts": {"A/x": 1}, "conflict_groups": 1, "checks_mods": 1,
                "certs_ok": 1, "certs_skipped": 0, "certs": 1
            }))).unwrap(),
        ).unwrap();
        assert!(!outputs_ready(&dir, false, false, false), "기록한 검사 모듈 파일이 없으면 거부");
        fs::write(dir.join("lean/KLawC/Checks/T0000.lean"), b"theorem t : True := trivial\n").unwrap();
        assert!(!outputs_ready(&dir, false, false, false), "검사 파일은 있지만 샤드가 import 하지 않으면 거부");
        fs::write(dir.join("lean/KLawC/Shards/S000.lean"), b"import KLawC.AuditCmd\nimport KLawC.Core\nimport KLawC.Theories\nimport KLawC.Checks.T0000\n").unwrap();
        assert!(outputs_ready(&dir, false, false, false));
        fs::write(dir.join("lean/KLawC/Checks/T0000.lean"), b"").unwrap();
        assert!(!outputs_ready(&dir, false, false, false), "검사 모듈 0바이트 감지");
        fs::write(dir.join("lean/KLawC/Checks/T0000.lean"), b"theorem t : True := trivial\n").unwrap();
        // 벌칙 대상 행과 PenaltyTargets.lean
        fs::write(
            dir.join("coverage.json"),
            serde_json::to_vec(&cov_with(json!({
                "typing_candidates": 1, "resolved": 1, "abstained": 1,
                "conflicts": {"A/x": 1}, "conflict_groups": 1, "checks_mods": 1,
                "certs_ok": 1, "certs_skipped": 0, "certs": 1, "penalty_targets_rows": 1
            }))).unwrap(),
        ).unwrap();
        assert!(!outputs_ready(&dir, false, false, false), "벌칙 행이 있는데 PenaltyTargets.lean 이 없으면 거부");
        fs::write(dir.join("penalty_targets.jsonl"), b"{\"ok\":true}\n").unwrap();
        assert!(!outputs_ready(&dir, false, false, false), "벌칙 행 수만 맞고 모듈 파일이 없으면 거부");
        fs::write(dir.join("lean/KLawC/PenaltyTargets.lean"), b"theorem target_0 : True := trivial\n").unwrap();
        assert!(outputs_ready(&dir, false, false, false));
        // 인증서 건수 기록 불일치
        fs::write(
            dir.join("coverage.json"),
            serde_json::to_vec(&cov_with(json!({
                "typing_candidates": 1, "resolved": 1, "abstained": 1,
                "conflicts": {"A/x": 1}, "conflict_groups": 1, "checks_mods": 1,
                "certs_ok": 1, "certs_skipped": 0, "certs": 2, "penalty_targets_rows": 1
            }))).unwrap(),
        ).unwrap();
        assert!(!outputs_ready(&dir, false, false, false), "certs 기록 불일치 감지");

        // 7) 합산 오버플로·샤드/검사 집합·심볼 표·집계 지도 연동 (#856 재리뷰).
        let write_cov = |c: &Value| fs::write(dir.join("coverage.json"), serde_json::to_vec(c).unwrap()).unwrap();
        let cov_base_over = json!({
            "typing_candidates": 1, "resolved": 1, "abstained": 1,
            "conflicts": {"A/x": 1}, "conflict_groups": 1, "checks_mods": 1,
            "certs_ok": 1, "certs_skipped": 0, "certs": 1, "penalty_targets_rows": 1
        });
        let good_cov = cov_with(cov_base_over.clone());
        write_cov(&good_cov);
        assert!(outputs_ready(&dir, false, false, false), "정상 기준선 2");
        let cov_bad = |over: Value| {
            let mut o = cov_base_over.clone();
            for (k, v) in over.as_object().unwrap() {
                o[k] = v.clone();
            }
            write_cov(&cov_with(o));
        };
        // lean_artifacts_ready 단독으로도 penalty_targets_rows 누락을 거부한다.
        let mut lc = good_cov.as_object().unwrap().clone();
        lc.remove("penalty_targets_rows");
        assert!(!lean_artifacts_ready(&dir, &lc), "penalty_targets_rows 누락은 함수 단독으로도 거부");
        // 인증서 합산·건너뜀 사유 합산 오버플로는 패닉 없이 거부한다.
        cov_bad(json!({"certs_ok": i64::MAX, "certs_skipped": 1, "certs_over_cap": 1, "certs_convert_failed": 0, "certs": 0}));
        assert!(!outputs_ready(&dir, false, false, false), "certs_ok+certs_skipped 오버플로 거부");
        cov_bad(json!({"certs_ok": 0, "certs_skipped": 0, "certs_over_cap": i64::MAX, "certs_convert_failed": 1, "certs": 0}));
        assert!(!outputs_ready(&dir, false, false, false), "certs_over_cap+certs_convert_failed 오버플로 거부");
        write_cov(&good_cov);

        // check_symbols.json: 키는 0..n-1 연속 정수, 값은 null 금지. 충돌·인증서가 있는데 표가 비면 절단이다.
        let sym_good = fs::read(dir.join("check_symbols.json")).unwrap();
        fs::write(dir.join("check_symbols.json"), b"{\"atoms\": {}, \"acts\": {}}").unwrap();
        assert!(!outputs_ready(&dir, false, false, false), "충돌·인증서가 있는데 심볼 표가 비면 거부");
        fs::write(dir.join("check_symbols.json"), b"{\"atoms\": {\"1\": \"p\"}, \"acts\": {\"0\": \"a\"}}").unwrap();
        assert!(!outputs_ready(&dir, false, false, false), "심볼 키가 0..n-1 이 아니면 거부");
        fs::write(dir.join("check_symbols.json"), b"{\"atoms\": {\"0\": \"p\"}, \"acts\": {\"0\": null}}").unwrap();
        assert!(!outputs_ready(&dir, false, false, false), "심볼 값 null 은 거부");
        fs::write(dir.join("check_symbols.json"), &sym_good).unwrap();
        assert!(outputs_ready(&dir, false, false, false), "심볼 표 원복");

        // 샤드 import 집합은 정확히 S000..S{n-1} 이어야 한다 (중복·임의 이름 금지, INV-03).
        let klawc = |imps: &str| format!("import KLawC.Core\nimport KLawC.Theories\n{imps}");
        let cov_sh = |n: i64| {
            let mut o = cov_base_over.clone();
            o["shards_mods"] = json!(n);
            cov_with(o)
        };
        fs::write(dir.join("lean/KLawC.lean"), klawc("import KLawC.Shards.S000\nimport KLawC.Shards.S000\n")).unwrap();
        write_cov(&cov_sh(2));
        assert!(!outputs_ready(&dir, false, false, false), "중복 샤드 import 는 누락된 샤드를 가리지 못한다");
        fs::write(dir.join("lean/KLawC.lean"), klawc("import KLawC.Shards.S000\nimport KLawC.Shards.S001\n")).unwrap();
        assert!(!outputs_ready(&dir, false, false, false), "S001 파일 누락 거부");
        fs::write(dir.join("lean/KLawC/Shards/S999.lean"), b"import KLawC.AuditCmd\nimport KLawC.Core\n").unwrap();
        fs::write(dir.join("lean/KLawC.lean"), klawc("import KLawC.Shards.S000\nimport KLawC.Shards.S999\n")).unwrap();
        assert!(!outputs_ready(&dir, false, false, false), "S000..S{{n-1}} 밖의 샤드 이름 거부");
        fs::remove_file(dir.join("lean/KLawC/Shards/S999.lean")).unwrap();
        fs::write(dir.join("lean/KLawC/Shards/S001.lean"), b"import KLawC.AuditCmd\nimport KLawC.Core\nimport KLawC.Theories\n").unwrap();
        fs::write(dir.join("lean/KLawC.lean"), klawc("import KLawC.Shards.S000\nimport KLawC.Shards.S001\n")).unwrap();
        write_cov(&cov_sh(2));
        assert!(outputs_ready(&dir, false, false, false), "정확히 S000·S001 이면 통과");

        // 낡은 검사 파일 1개 + 누락 1개가 개수 대조를 통과해도 샤드 import 와 대조해 거부한다.
        fs::write(dir.join("lean/KLawC.lean"), klawc("import KLawC.Shards.S000\n")).unwrap();
        write_cov(&cov_sh(1));
        assert!(!outputs_ready(&dir, false, false, false), "import 되지 않은 낡은 S001 샤드 파일 거부");
        fs::remove_file(dir.join("lean/KLawC/Shards/S001.lean")).unwrap();
        fs::rename(dir.join("lean/KLawC/Checks/T0000.lean"), dir.join("lean/KLawC/Checks/T9999.lean")).unwrap();
        assert!(!outputs_ready(&dir, false, false, false), "낡은 검사 파일이 누락 모듈을 상쇄하지 못한다");
        fs::remove_file(dir.join("lean/KLawC/Checks/T9999.lean")).unwrap();
        fs::write(dir.join("lean/KLawC/Checks/T0000.lean"), b"theorem t : True := trivial\n").unwrap();
        assert!(outputs_ready(&dir, false, false, false), "검사 모듈 원복");

        // penalty_targets·group_size 지도는 건수와 연동해 절단을 잡는다.
        cov_bad(json!({"penalty_targets": {}}));
        assert!(!outputs_ready(&dir, false, false, false), "벌칙 대상 행이 있는데 penalty_targets 가 비면 거부");
        cov_bad(json!({"penalty_targets": {"penalty_refs": "1"}}));
        assert!(!outputs_ready(&dir, false, false, false), "penalty_targets 문자열 값 거부");
        cov_bad(json!({"group_size": {}}));
        assert!(!outputs_ready(&dir, false, false, false), "충돌이 있는데 group_size 가 비면 거부");
        cov_bad(json!({"group_size": {"x": 1}}));
        assert!(!outputs_ready(&dir, false, false, false), "group_size 숫자 아닌 키 거부");
        cov_bad(json!({"group_size": {"1": "1"}}));
        assert!(!outputs_ready(&dir, false, false, false), "group_size 문자열 값 거부");
        cov_bad(json!({"group_size": {"100": 1}}));
        assert!(!outputs_ready(&dir, false, false, false), "가장 큰 버킷 키가 max_group 을 넘으면 거부");
        cov_bad(json!({"group_size": {"1": 1}, "max_group": 0}));
        assert!(!outputs_ready(&dir, false, false, false), "max_group 0 인데 group_size 가 차 있으면 거부");
        // 비표준 키("01")는 같은 버킷을 가리키는 중복 키와 함께 거부한다 (#856).
        cov_bad(json!({"group_size": {"01": 1}}));
        assert!(!outputs_ready(&dir, false, false, false), "group_size 비표준 키 거부");
        cov_bad(json!({"group_size": {"1": 1, "01": 1}}));
        assert!(!outputs_ready(&dir, false, false, false), "group_size 중복 버킷 키 거부");
        // "+1"도 비표준 키다. u64 파싱은 선행 +를 허용하므로 표준 십진 표기 대조가 필요하다.
        cov_bad(json!({"group_size": {"+1": 1}}));
        assert!(!outputs_ready(&dir, false, false, false), "group_size + 접두 키 거부");
        // 충돌이 있는데 분포가 전부 0이면 절단이다.
        cov_bad(json!({"group_size": {"1": 0}}));
        assert!(!outputs_ready(&dir, false, false, false), "충돌이 있는데 group_size 가 전부 0이면 거부");
        write_cov(&good_cov);
        assert!(outputs_ready(&dir, false, false, false), "집계 지도 원복");

        // 심볼 표 키 순서는 JSON 의미가 없으므로 뒤섞인 순서도 정상이다 (#856).
        fs::write(dir.join("check_symbols.json"), b"{\"atoms\": {\"1\": \"q\", \"0\": \"p\"}, \"acts\": {\"0\": \"a\"}}").unwrap();
        assert!(outputs_ready(&dir, false, false, false), "심볼 키 순서가 뒤섞여도 통과");
        fs::write(dir.join("check_symbols.json"), b"{\"atoms\": {\"00\": \"p\"}, \"acts\": {\"0\": \"a\"}}").unwrap();
        assert!(!outputs_ready(&dir, false, false, false), "심볼 비표준 키 거부");
        fs::write(dir.join("check_symbols.json"), b"{\"atoms\": {\"+0\": \"p\"}, \"acts\": {\"0\": \"a\"}}").unwrap();
        assert!(!outputs_ready(&dir, false, false, false), "심볼 + 접두 키 거부");
        fs::write(dir.join("check_symbols.json"), &sym_good).unwrap();

        // import 되지 않은 낡은 샤드 파일이 남아 있으면 거부한다 (#856).
        fs::write(dir.join("lean/KLawC/Shards/S999.lean"), b"import KLawC.Core\n").unwrap();
        assert!(!outputs_ready(&dir, false, false, false), "낡은 샤드 파일 잔재 거부");
        fs::remove_file(dir.join("lean/KLawC/Shards/S999.lean")).unwrap();
        assert!(outputs_ready(&dir, false, false, false), "낡은 샤드 제거 후 통과");
        // 정규 파일이 아닌 *.lean 디렉터리는 샤드 파일이 아니므로 거부 사유가 아니다.
        fs::create_dir(dir.join("lean/KLawC/Shards/Extra.lean")).unwrap();
        assert!(outputs_ready(&dir, false, false, false), "*.lean 디렉터리는 샤드 파일로 세지 않는다");
        fs::remove_dir(dir.join("lean/KLawC/Shards/Extra.lean")).unwrap();

        // W(과태료) 모듈만 있는 빌드는 checks_mods>0 이어도 두 심볼 표가 빈 객체일 수 있다.
        let conflicts_bak = fs::read(dir.join("conflicts.jsonl")).unwrap();
        let cgroups_bak = fs::read(dir.join("conflict_groups.jsonl")).unwrap();
        fs::write(dir.join("conflicts.jsonl"), b"").unwrap();
        fs::write(dir.join("conflict_groups.jsonl"), b"").unwrap();
        fs::write(dir.join("check_symbols.json"), b"{\"atoms\": {}, \"acts\": {}}").unwrap();
        write_cov(&cov_with(json!({
            "typing_candidates": 1, "resolved": 1, "abstained": 1,
            "conflicts": {}, "conflict_groups": 0, "checks_mods": 1,
            "certs_ok": 0, "certs_skipped": 0, "certs": 0, "penalty_targets_rows": 1, "shards_mods": 1
        })));
        assert!(outputs_ready(&dir, false, false, false), "과태료 W 모듈만 있으면 빈 심볼 표도 정상");
        fs::write(dir.join("conflicts.jsonl"), &conflicts_bak).unwrap();
        fs::write(dir.join("conflict_groups.jsonl"), &cgroups_bak).unwrap();
        fs::write(dir.join("check_symbols.json"), &sym_good).unwrap();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn issue_768_dag_panic_dup_cycle() {
        let mk = |name: &str, deps: Vec<String>, run: Box<dyn Fn(i64) -> i32 + Send + Sync>| DagTask {
            name: name.into(), deps, heavy: false, lake: false, uses_gpu: false,
            run: Box::new(move |j| run(j)),
        };
        let (_s, rc) = run_dag(vec![mk("boom", vec![], Box::new(|_| panic!("x")))], 2, 2, |_| {});
        assert_eq!(rc, 1, "패닉이 정지가 아니라 실패로 전파");
        let (_s, rc) = run_dag(vec![
            mk("a", vec![], Box::new(|_| 0)),
            mk("a", vec![], Box::new(|_| 0)),
        ], 2, 2, |_| {});
        assert_eq!(rc, 1, "이름 중복 거부");
        let (_s, rc) = run_dag(vec![
            mk("a", vec!["b".into()], Box::new(|_| 0)),
            mk("b", vec!["a".into()], Box::new(|_| 0)),
        ], 2, 2, |_| {});
        assert_eq!(rc, 1, "순환 거부");
        let (_s, rc) = run_dag(vec![mk("a", vec!["ghost".into()], Box::new(|_| 0))], 2, 2, |_| {});
        assert_eq!(rc, 1, "없는 의존성 거부");

        // max_parallel=1 순차 모드에서는 heavy=false 경량 작업도 heavy 작업과 겹치지 않아야 함
        let active = Arc::new(Mutex::new(0usize));
        let max_seen = Arc::new(Mutex::new(0usize));
        let mk_seq = |name: &str, heavy: bool| {
            let a = Arc::clone(&active);
            let m = Arc::clone(&max_seen);
            DagTask {
                name: name.into(),
                deps: vec![],
                heavy,
                lake: false,
                uses_gpu: false,
                run: Box::new(move |_| {
                    {
                        let mut g = a.lock().unwrap();
                        *g += 1;
                        let mut mg = m.lock().unwrap();
                        *mg = (*mg).max(*g);
                    }
                    std::thread::sleep(std::time::Duration::from_millis(20));
                    *a.lock().unwrap() -= 1;
                    0
                }),
            }
        };
        let (_s, rc) = run_dag(vec![mk_seq("h", true), mk_seq("l", false)], 4, 1, |_| {});
        assert_eq!(rc, 0);
        assert_eq!(*max_seen.lock().unwrap(), 1);
    }

    #[test]
    fn issue_865_pick_newer_exec_selects_most_recent_binary() {
        let dir = mk_temp_dir("865_exec");
        let wsd = dir.join("ws");
        let crd = dir.join("cr");
        fs::create_dir_all(&wsd).unwrap();
        fs::create_dir_all(&crd).unwrap();
        let ws = wsd.join("klaw-xml");
        let cr = crd.join("klaw-xml");
        fs::write(&ws, b"old").unwrap();
        fs::write(&cr, b"new").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&ws, fs::Permissions::from_mode(0o755)).unwrap();
            fs::set_permissions(&cr, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let t0 = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
        File::options().write(true).open(&ws).unwrap().set_modified(t0).unwrap();
        File::options().write(true).open(&cr).unwrap().set_modified(t0 + std::time::Duration::from_secs(60)).unwrap();
        assert_eq!(pick_newer_exec(&ws, &cr), Some(cr.clone()), "새 크레이트 바이너리가 오래된 워크스페이스 바이너리를 이겨야 함");
        File::options().write(true).open(&ws).unwrap().set_modified(t0 + std::time::Duration::from_secs(120)).unwrap();
        assert_eq!(pick_newer_exec(&ws, &cr), Some(ws.clone()));
        fs::remove_file(&ws).unwrap();
        assert_eq!(pick_newer_exec(&ws, &cr), Some(cr.clone()));
        fs::remove_file(&cr).unwrap();
        assert_eq!(pick_newer_exec(&ws, &cr), None);
        let _ = fs::remove_dir_all(&dir);
    }

    static ENV_CACHE_DIR_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn issue_865_args_sig_includes_rust_root_and_sub_binary_identity() {
        let _env_guard = ENV_CACHE_DIR_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = mk_temp_dir("865_sig");
        let raw = dir.join("raw");
        fs::create_dir_all(&raw).unwrap();
        fs::write(raw.join("a.xml"), "<법령/>").unwrap();
        let out = dir.join("out");
        let probe = json!({
            "pipeline_ver": "p1", "parse_cache_ver": "pc1", "sem_version": "s1", "rec_ver": "r1",
            "knp_hash": "k1", "kiwi_args": Value::Null, "orjson": true, "lean_src": "/x",
            "group_schema": 2, "np_avail": false
        });
        let mk_bins = |root: &Path| -> HashMap<&'static str, String> {
            let mut m = HashMap::new();
            for (_crate, exe) in BINS {
                let p = root.join(format!("{exe}.bin"));
                fs::create_dir_all(root).unwrap();
                fs::write(&p, b"bin").unwrap();
                m.insert(exe, p.to_string_lossy().into_owned());
            }
            m
        };
        let args = parse_args(&[
            "all".into(),
            "--raw".into(),
            raw.to_string_lossy().into(),
            "--out".into(),
            out.to_string_lossy().into(),
        ]);
        let root_a = dir.join("rootA");
        let env_a = Env { rust_root: root_a.clone(), bins: mk_bins(&dir.join("A")), probe: probe.clone() };
        let b_a = Build::new(args.clone(), env_a).unwrap();
        let root_b = dir.join("rootB");
        let bins_b = mk_bins(&dir.join("B"));
        let env_b = Env { rust_root: root_b.clone(), bins: bins_b.clone(), probe: probe.clone() };
        let b_b = Build::new(args.clone(), env_b).unwrap();
        assert_ne!(b_a.args_sig, b_b.args_sig, "KLAW_RUST_ROOT/실행 파일 경로 변경은 서명을 바꿔야 함");
        // 같은 루트·경로에서 하위 바이너리만 교체해도 서명이 바뀐다
        let env_b2 = Env { rust_root: root_b.clone(), bins: bins_b.clone(), probe: probe.clone() };
        let b_b2 = Build::new(args.clone(), env_b2).unwrap();
        assert_eq!(b_b.args_sig, b_b2.args_sig);
        fs::write(dir.join("B").join("klaw-xml.bin"), b"bin-rebuilt-longer").unwrap();
        File::options().write(true).open(dir.join("B").join("klaw-xml.bin")).unwrap()
            .set_modified(std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_800_000_000)).unwrap();
        let env_b3 = Env { rust_root: root_b.clone(), bins: bins_b.clone(), probe: probe.clone() };
        let b_b3 = Build::new(args, env_b3).unwrap();
        assert_ne!(b_b.args_sig, b_b3.args_sig, "하위 바이너리 정체성이 바뀌면 증분 서명도 바꿔야 함");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn issue_865_edition_rank_rejects_partial_and_invalid_dates() {
        let valid = edition_rank_parts(true, "20250101", None, "100.xml", "20260101");
        let partial = edition_rank_parts(true, "2027", None, "999.xml", "20260101");
        assert!(valid > partial, "연도만 있는 시행일이 시행 중 판본보다 앞서면 안 됨");
        let future = edition_rank_parts(true, "20270101", None, "100.xml", "20260101");
        let empty = edition_rank_parts(true, "", None, "999.xml", "20260101");
        assert!(future > empty, "빈 시행일이 미래 판본보다 앞서면 안 됨");
        let bad = edition_rank_parts(true, "20261301", None, "999.xml", "20261231");
        let good = edition_rank_parts(true, "20261201", None, "100.xml", "20261231");
        assert!(good > bad, "달력에 없는 시행일이 정상 시행일보다 앞서면 안 됨");
        let bad_prom = edition_rank_parts(true, "20250101", Some(&[2026, 13, 40]), "999.xml", "");
        let good_prom = edition_rank_parts(true, "20250101", Some(&[2025, 1, 1]), "100.xml", "");
        assert!(good_prom > bad_prom, "달력에 없는 공포일이 순위를 올리면 안 됨");
        let law_num = json!({"effective": 20250101, "eff_clause": {"prom": [2025, 1, 1, "x"]}});
        let r = edition_rank(&law_num, "1.xml", true, "");
        assert!(!r.1, "숫자 시행일·비정수 공포일은 시행 중으로 보지 않는다");
        assert_eq!(r.2, "");
        assert_eq!(r.3, "");
        // 무효 기준일은 전부 시행 중으로 해석하지 않는다. 빈 기준일은 기존 의미 유지 (#876)
        let bad_basis = edition_rank_parts(true, "20990101", None, "999.xml", "20261301");
        assert!(!bad_basis.1, "무효 기준일에서 미래 판본이 시행 중이면 안 됨");
        let no_basis = edition_rank_parts(true, "20990101", None, "999.xml", "");
        assert!(no_basis.1, "빈 기준일은 기준 없음으로 본다");
        assert!(check_basis_date("20261301").is_err());
        assert!(check_basis_date("").is_ok());
        assert!(check_basis_date("20261218").is_ok());
        assert!(parse_ymd("20261301").is_err());
        assert!(detc_basis_date("/snap/20261301/law").is_err());
    }

    #[test]
    fn issue_865_law_dedup_meta_deserialization_error_is_loud() {
        let ok = parse_law_dedup_meta(
            r#"{"id":"1","kind":"법률","effective":"20250101","eff_clause":{"prom":[2025,1,1]}}"#.as_bytes(),
            "a.xml",
        )
        .unwrap();
        assert_eq!(ok.kind.as_deref(), Some("법률"));
        match parse_law_dedup_meta(br#"{"id":"1","effective":20250101}"#, "a.xml") {
            Err(msg) => assert!(msg.contains("a.xml"), "{msg}"),
            Ok(_) => panic!("숫자 effective 는 역직렬화 오류여야 함"),
        }
        assert!(parse_law_dedup_meta(br#"{"id":"1","kind":123}"#, "a.xml").is_err());
        assert!(parse_law_dedup_meta(br#"{"id":"1","eff_clause":{"prom":"bad"}}"#, "a.xml").is_err());
    }

    #[test]
    fn issue_865_kiwi_env_errors_and_kb_terms_salt_are_distinguished() {
        #[cfg_attr(not(unix), allow(unused_imports))]
        use std::ffi::{OsStr, OsString};
        let dir = mk_temp_dir("865_kiwi");
        assert!(kiwi_lib_from(Some(dir.join("no_such_lib").as_os_str())).is_err(), "없는 경로를 지정하면 시스템 설치본으로 넘어가지 않고 오류");
        assert!(kiwi_model_from(Some(dir.join("no_such_model").as_os_str())).is_err());
        assert!(kiwi_lib_from(Some(OsStr::new(""))).is_ok(), "빈 값은 미지정으로 본다");
        let file = dir.join("libkiwi.so");
        fs::write(&file, b"x").unwrap();
        assert_eq!(kiwi_lib_from(Some(file.as_os_str())).unwrap(), Some(file.to_string_lossy().into_owned()));
        let model = dir.join("model");
        fs::create_dir_all(&model).unwrap();
        assert_eq!(kiwi_model_from(Some(model.as_os_str())).unwrap(), Some(model.to_string_lossy().into_owned()));
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStringExt;
            let bad = OsString::from_vec(vec![0xff, 0xfe]);
            assert!(kiwi_lib_from(Some(&bad)).is_err(), "비UTF-8 환경값은 오류");
            assert!(kiwi_model_from(Some(&bad)).is_err());
        }

        let (_, s_unset, _, _, _) = compute_cache_versions(false, None, None);
        let empty = dir.join("empty_rules.json");
        fs::write(&empty, b"").unwrap();
        let (_, s_empty, _, _, _) = compute_cache_versions(false, None, Some(empty.as_os_str()));
        assert_ne!(s_empty, s_unset, "빈 규칙 파일은 미지정과 다른 캐시 버전이어야 함");
        let missing_terms = dir.join("missing_rules.json");
        let (_, s_missing, _, _, _) = compute_cache_versions(false, None, Some(missing_terms.as_os_str()));
        let same_text = dir.join("same_text.json");
        fs::write(&same_text, missing_terms.to_string_lossy().as_bytes()).unwrap();
        let (_, s_content, _, _, _) = compute_cache_versions(false, None, Some(same_text.as_os_str()));
        assert_ne!(s_missing, s_content, "읽기 실패 소금과 같은 내용의 파일 소금이 충돌하면 안 됨");
        let (_, s_off, _, _, _) = compute_cache_versions(false, None, Some(OsStr::new("off")));
        for v in ["0", "false"] {
            let (_, sx, _, _, _) = compute_cache_versions(false, None, Some(OsStr::new(v)));
            assert_eq!(sx, s_off, "소문자 끄기 표기: {v}");
        }
        // 하위 런타임(kterm)과 같은 끄기 목록을 대소문자를 가리지 않고 받는다 (#903).
        for v in ["OFF", "Off", "FALSE", "False", "no", "disabled"] {
            let (_, sx, _, _, _) = compute_cache_versions(false, None, Some(OsStr::new(v)));
            assert_eq!(sx, s_off, "끄기 표기: {v}");
        }
        assert_ne!(s_off, s_unset);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn issue_865_has_xml_files_propagates_errors_and_resolve_does_not_fall_back() {
        let dir = mk_temp_dir("865_haxml");
        assert_eq!(has_xml_files(&dir.join("missing")).unwrap(), false);
        let file = dir.join("not_a_dir");
        fs::write(&file, b"x").unwrap();
        assert!(has_xml_files(&file).is_err(), "디렉터리가 아닌 경로는 빈 디렉터리가 아니라 오류");
        let body = dir.join("body");
        fs::create_dir_all(&body).unwrap();
        fs::write(body.join("1.xml"), "<x/>").unwrap();
        assert_eq!(has_xml_files(&body).unwrap(), true);
        #[cfg(unix)]
        {
            let a = dir.join("loop_a");
            let b = dir.join("loop_b");
            std::os::unix::fs::symlink(&b, &a).unwrap();
            std::os::unix::fs::symlink(&a, &b).unwrap();
            assert!(has_xml_files(&a).is_err(), "링크 순환은 조용히 넘기지 않는다");
        }
        let snap = dir.join("snap");
        fs::create_dir_all(snap.join("mojCgmExpc")).unwrap();
        fs::write(snap.join("mojCgmExpc/body"), b"not dir").unwrap();
        fs::create_dir_all(snap.join("mojCgmExpc/list")).unwrap();
        fs::write(snap.join("mojCgmExpc/list/1.xml"), b"<x/>").unwrap();
        let raw_dirs = vec![body.to_string_lossy().into_owned()];
        assert!(resolve_doc_source(&snap, &raw_dirs, "mojCgmExpc").is_err(), "본문 읽기 오류를 목록 폴백으로 접으면 안 됨");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn issue_865_extract_region_handles_late_tag_attributes_entities_and_chunk_boundary() {
        let dir = mk_temp_dir("865_region");
        let wr = |name: &str, s: &str| {
            let p = dir.join(name);
            fs::write(&p, s).unwrap();
            p.to_string_lossy().into_owned()
        };
        assert_eq!(extract_region(&wr("plain.xml", "<x><지자체기관명>서울특별시</지자체기관명></x>")), "서울특별시");
        let mut big = String::from("<root>");
        big.push_str(&"<item>1</item>".repeat(1000));
        big.push_str("<지자체기관명>부산광역시</지자체기관명></root>");
        assert_eq!(extract_region(&wr("late.xml", &big)), "부산광역시");
        assert_eq!(
            extract_region(&wr("attr.xml", "<x><지자체기관명 코드=\"11\">대구광역시</지자체기관명></x>")),
            "대구광역시"
        );
        assert_eq!(
            extract_region(&wr("ent.xml", "<x><지자체기관명>A&amp;B시 &#xC11C;&#xC6B8;</지자체기관명></x>")),
            "A&B시 서울"
        );
        assert_eq!(
            extract_region(&wr("cdata.xml", "<x><지자체기관명><![CDATA[인천 &amp; 시]]></지자체기관명></x>")),
            "인천 &amp; 시"
        );
        assert_eq!(extract_region(&wr("noclose.xml", "<x><지자체기관명>서울")), "_other");
        let mut edge = String::from("<x>");
        edge.push_str(&" ".repeat(65536 - 12));
        edge.push_str("<지자체기관명>제주특별자치도</지자체기관명></x>");
        assert_eq!(extract_region(&wr("edge.xml", &edge)), "제주특별자치도");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn issue_865_pack_region_shards_never_exceeds_cap() {
        let mut items = Vec::new();
        for (gi, sz) in [9usize, 9, 9, 3].iter().enumerate() {
            for i in 0..*sz {
                items.push((format!("g{gi}_{i:02}.xml"), format!("reg{gi}")));
            }
        }
        let bins = pack_region_shards(items, 10);
        assert!(bins.iter().all(|b| b.len() <= 10), "상한 초과: {:?}", bins.iter().map(|b| b.len()).collect::<Vec<_>>());
        assert_eq!(bins.iter().map(|b| b.len()).sum::<usize>(), 30);
        let mut items2 = Vec::new();
        for (gi, sz) in [7usize, 6, 5, 4, 4, 3, 3, 2, 1, 1, 1, 1].iter().enumerate() {
            for i in 0..*sz {
                items2.push((format!("h{gi}_{i}.xml"), format!("r{gi}")));
            }
        }
        let total2 = items2.len();
        let bins2 = pack_region_shards(items2, 10);
        assert!(bins2.iter().all(|b| !b.is_empty() && b.len() <= 10));
        assert_eq!(bins2.iter().map(|b| b.len()).sum::<usize>(), total2);
        // best-fit: 5·4·3·2·2 상한 8 은 빈 2개(8·8)여야 한다. worst-fit 은 3개였다 (#876)
        let mut items3 = Vec::new();
        for (gi, sz) in [5usize, 4, 3, 2, 2].iter().enumerate() {
            for i in 0..*sz {
                items3.push((format!("k{gi}_{i}.xml"), format!("q{gi}")));
            }
        }
        let bins3 = pack_region_shards(items3, 8);
        assert_eq!(bins3.len(), 2, "best-fit 이면 빈 2개: {:?}", bins3.iter().map(|b| b.len()).collect::<Vec<_>>());
        assert!(bins3.iter().all(|b| b.len() == 8));
    }

    #[test]
    fn issue_865_materialize_shard_dirs_avoids_repeated_name_collisions() {
        let dir = mk_temp_dir("865_materialize");
        let d1 = dir.join("d1");
        let d2 = dir.join("d2");
        fs::create_dir_all(&d1).unwrap();
        fs::create_dir_all(&d2).unwrap();
        fs::write(d1.join("doc.xml"), b"A").unwrap();
        fs::write(d1.join("2_doc.xml"), b"B").unwrap();
        fs::write(d2.join("doc.xml"), b"C").unwrap();
        let bins = vec![vec![
            d1.join("doc.xml").to_string_lossy().into_owned(),
            d1.join("2_doc.xml").to_string_lossy().into_owned(),
            d2.join("doc.xml").to_string_lossy().into_owned(),
        ]];
        let dirs = materialize_shard_dirs(&bins, &dir.join("shards")).unwrap();
        let mut names: Vec<String> = fs::read_dir(&dirs[0])
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(names.len(), 3, "충돌 이름 때문에 문서가 덮어써지거나 빠지면 안 됨: {names:?}");
        let mut contents: Vec<Vec<u8>> = names.iter().map(|n| fs::read(dirs[0].join(n)).unwrap()).collect();
        contents.sort();
        assert_eq!(contents, vec![b"A".to_vec(), b"B".to_vec(), b"C".to_vec()]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn issue_865_cache_gc_keeps_in_use_versions() {
        let dir = mk_temp_dir("865_cache_gc");
        let cache = dir.join("cache");
        let out = dir.join("out");
        fs::create_dir_all(&cache).unwrap();
        for v in ["0000000000000001", "0000000000000002", "0000000000000003"] {
            fs::create_dir_all(cache.join(format!("sem_v_{v}"))).unwrap();
            fs::write(cache.join(format!("parse_v_{v}.pkl")), v).unwrap();
        }
        let _held_sem = acquire_cache_use_lock(&cache, std::ffi::OsStr::new("sem_v_0000000000000003")).unwrap();
        let _held_parse = acquire_cache_use_lock(&cache, std::ffi::OsStr::new("parse_v_0000000000000003.pkl")).unwrap();
        // 현재 parse 캐시 파일이 이미 있으면 current 가 최신 우선으로 유지되고 나머지 옛 버전이 GC 후보가 된다
        fs::write(cache.join("parse_v_curp.pkl"), b"cur").unwrap();
        let mut pc = None;
        let _lease = prepare_persistent_cache(&cache, &out, &mut pc, "curp", "curs", "curl", false, 1).unwrap();
        assert!(cache.join("sem_v_0000000000000003").is_dir(), "다른 빌드가 쓰는 sem 버전은 지우면 안 됨");
        assert!(cache.join("parse_v_0000000000000003.pkl").is_file(), "다른 빌드가 쓰는 parse 버전은 지우면 안 됨");
        let sem_names: Vec<String> = fs::read_dir(&cache)
            .unwrap()
            .flatten()
            .filter_map(|e| {
                let n = e.file_name().to_string_lossy().into_owned();
                e.file_type().ok().filter(|t| t.is_dir()).filter(|_| n.starts_with("sem_v_")).map(|_| n)
            })
            .collect();
        assert_eq!(sem_names.len(), 2, "현재 + 사용 중인 옛 버전만 남아야 함: {sem_names:?}");
        assert!(sem_names.contains(&"sem_v_curs".to_string()));
        assert!(sem_names.contains(&"sem_v_0000000000000003".to_string()));
        let parse_names: Vec<String> = fs::read_dir(&cache)
            .unwrap()
            .flatten()
            .filter_map(|e| {
                let n = e.file_name().to_string_lossy().into_owned();
                (e.file_type().ok().is_some_and(|t| t.is_file()) && n.starts_with("parse_v_")).then_some(n)
            })
            .collect();
        assert_eq!(parse_names.len(), 2, "{parse_names:?}");
        assert!(parse_names.contains(&"parse_v_curp.pkl".to_string()));
        assert!(parse_names.contains(&"parse_v_0000000000000003.pkl".to_string()));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn issue_876_cache_use_lock_waits_for_gc_and_times_out() {
        let dir = mk_temp_dir("876_cache_lock");
        let cache = dir.join("cache");
        fs::create_dir_all(&cache).unwrap();
        // GC 배타 잠금이 1초 넘게 잡혀 있어도 사용 잠금은 기다렸다 얻는다 (#876)
        let guard = try_lock_cache_for_delete(&cache, std::ffi::OsStr::new("sem_v_0000000000000009")).unwrap().unwrap();
        let cache2 = cache.clone();
        let h = std::thread::spawn(move || {
            acquire_cache_use_lock_timeout(&cache2, std::ffi::OsStr::new("sem_v_0000000000000009"), std::time::Duration::from_secs(10))
        });
        std::thread::sleep(std::time::Duration::from_millis(1200));
        drop(guard);
        assert!(h.join().unwrap().is_ok(), "GC 삭제가 끝난 뒤 사용 잠금을 얻어야 함");
        // 상한을 넘기면 경로를 담은 오류
        let _guard2 = try_lock_cache_for_delete(&cache, std::ffi::OsStr::new("sem_v_0000000000000008")).unwrap().unwrap();
        let err = match acquire_cache_use_lock_timeout(
            &cache,
            std::ffi::OsStr::new("sem_v_0000000000000008"),
            std::time::Duration::from_millis(100),
        ) {
            Ok(_) => panic!("배타 잠금이 잡힌 동안 사용 잠금이 성공하면 안 됨"),
            Err(x) => x,
        };
        assert!(err.contains("sem_v_0000000000000008"), "{err}");
        // 명시 파싱 캐시 잠금: 같은 항목 중복은 한 번만, 잠긴 옛 버전은 GC 에서 남는다
        for v in ["0000000000000001", "0000000000000003"] {
            fs::write(cache.join(format!("parse_v_{v}.pkl")), v).unwrap();
        }
        let pc = format!(
            "{0},{0},{1}/./parse_v_0000000000000003.pkl",
            cache.join("parse_v_0000000000000003.pkl").to_string_lossy(),
            cache.to_string_lossy()
        );
        let lease = lock_explicit_parse_caches(Some(&pc), false, false);
        assert_eq!(lease.files.len(), 1, "표기만 다른 같은 항목도 한 번만 잠근다");
        fs::write(cache.join("parse_v_curp.pkl"), b"cur").unwrap();
        gc_cache_versions(&cache, "parse_v_", "parse_v_curp.pkl", 1);
        assert!(cache.join("parse_v_0000000000000003.pkl").is_file(), "잠긴 옛 버전은 남아야 함");
        assert!(!cache.join("parse_v_0000000000000001.pkl").exists(), "잠기지 않은 옛 버전은 지워져야 함");
        drop(lease);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn issue_876_explicit_parse_cache_lock_covers_new_dir_and_alias() {
        let dir = mk_temp_dir("876_explicit_lock");
        // 아직 없는 캐시 폴더 최초 진입: 부모를 만들어서라도 잠근다
        let cache = dir.join("newcache");
        let pc = cache.join("parse_v_0000000000000007.pkl");
        let lease = lock_explicit_parse_caches(Some(&pc.to_string_lossy()), true, false);
        assert_eq!(lease.files.len(), 1, "없는 부모에서도 명시 캐시를 잠가야 함");
        assert!(cache.is_dir());
        fs::write(&pc, b"x").unwrap();
        fs::write(cache.join("parse_v_curp.pkl"), b"cur").unwrap();
        gc_cache_versions(&cache, "parse_v_", "parse_v_curp.pkl", 1);
        assert!(pc.is_file(), "잠긴 명시 캐시는 GC 가 지우면 안 됨");
        drop(lease);
        // 구분자 없는 단일 파일명도 현재 폴더 항목으로 잠근다
        let single = "parse_v_single876.pkl";
        let lease = lock_explicit_parse_caches(Some(single), false, false);
        assert_eq!(lease.files.len(), 1, "단일 파일명 명시 캐시도 잠가야 함");
        drop(lease);
        let _ = fs::remove_file(Path::new(".locks").join(format!("{single}.lock")));
        #[cfg(unix)]
        {
            // 심볼릭 링크 별칭은 실제 항목 이름으로 잠가 GC 잠금과 맞춘다
            let real = dir.join("realcache");
            fs::create_dir_all(&real).unwrap();
            let target = real.join("parse_v_0000000000000009.pkl");
            fs::write(&target, b"x").unwrap();
            let alias = dir.join("alias.pkl");
            std::os::unix::fs::symlink(&target, &alias).unwrap();
            let lease = lock_explicit_parse_caches(Some(&alias.to_string_lossy()), false, false);
            assert_eq!(lease.files.len(), 1);
            fs::write(real.join("parse_v_curp.pkl"), b"cur").unwrap();
            gc_cache_versions(&real, "parse_v_", "parse_v_curp.pkl", 1);
            assert!(target.is_file(), "별칭으로 잠근 항목도 GC 가 지우면 안 됨");
            drop(lease);
            // 깨진 링크 별칭도 대상 이름으로 잠근다
            let broken_target = real.join("parse_v_0000000000000008.pkl");
            let broken = dir.join("broken.pkl");
            std::os::unix::fs::symlink(&broken_target, &broken).unwrap();
            let lease = lock_explicit_parse_caches(Some(&broken.to_string_lossy()), false, false);
            assert_eq!(lease.files.len(), 1, "깨진 링크 별칭도 대상을 잠가야 함");
            fs::write(&broken_target, b"x").unwrap();
            gc_cache_versions(&real, "parse_v_", "parse_v_curp.pkl", 1);
            assert!(broken_target.is_file());
            drop(lease);
        }
        let _ = fs::remove_dir_all(&dir);
    }


    #[test]
    fn issue_876_resolve_prefix_dotdot_single_and_readonly_no_create() {
        let dir = mk_temp_dir("876_resolve_prefix");
        let real = fs::canonicalize(&dir).unwrap();
        // 미존재 경로 뒤 `..` 와 단일 파일명도 실경로 기준으로 접힌다
        assert_eq!(
            resolve_existing_prefix(&dir.join("missing").join("..").join("parse_v_x.pkl")),
            real.join("parse_v_x.pkl")
        );
        assert_eq!(
            resolve_existing_prefix(Path::new("parse_v_single876.pkl")),
            fs::canonicalize(".").unwrap().join("parse_v_single876.pkl")
        );
        // 읽기 전용 명시 캐시는 부모·`.locks` 를 만들지 않는다
        let cache = dir.join("ro-cache");
        let pc = cache.join("parse_v_0000000000000007.pkl");
        let lease = lock_explicit_parse_caches(Some(&pc.to_string_lossy()), true, true);
        assert_eq!(lease.files.len(), 0);
        assert!(!cache.exists(), "읽기 전용 잠금이 폴더를 만들면 안 됨");
        // `.locks` 만 있고 잠금 파일이 없으면 만들지 않고 건너뛴다
        fs::create_dir_all(cache.join(".locks")).unwrap();
        let lease = lock_explicit_parse_caches(Some(&pc.to_string_lossy()), true, true);
        assert_eq!(lease.files.len(), 0);
        assert_eq!(fs::read_dir(cache.join(".locks")).unwrap().count(), 0);
        // 잠금 파일이 이미 있으면 읽기 전용도 잠근다
        fs::write(cache.join(".locks").join("parse_v_0000000000000007.pkl.lock"), b"").unwrap();
        let lease = lock_explicit_parse_caches(Some(&pc.to_string_lossy()), true, true);
        assert_eq!(lease.files.len(), 1);
        drop(lease);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn issue_876_args_sig_includes_env_cache_dir() {
        let _env_guard = ENV_CACHE_DIR_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = mk_temp_dir("876_sig_env_cache");
        let raw = dir.join("raw");
        fs::create_dir_all(&raw).unwrap();
        fs::write(raw.join("a.xml"), "<법령/>").unwrap();
        let probe = json!({
            "pipeline_ver": "p1", "parse_cache_ver": "pc1", "sem_version": "s1", "rec_ver": "r1",
            "knp_hash": "k1", "kiwi_args": Value::Null, "orjson": true, "lean_src": "/x",
            "group_schema": 2, "np_avail": false
        });
        let mk = |cache: &Path, out: &Path| {
            std::env::set_var("KLAW_CACHE_DIR", cache);
            let args = parse_args(&[
                "all".into(),
                "--raw".into(),
                raw.to_string_lossy().into(),
                "--out".into(),
                out.to_string_lossy().into(),
                "--parse-cache".into(),
                dir.join("explicit.pkl").to_string_lossy().into(),
            ]);
            let env = Env { rust_root: dir.clone(), bins: HashMap::new(), probe: probe.clone() };
            Build::new(args, env).unwrap().args_sig
        };
        let sig_a = mk(&dir.join("cache_a"), &dir.join("out_a"));
        let sig_b = mk(&dir.join("cache_b"), &dir.join("out_b"));
        std::env::remove_var("KLAW_CACHE_DIR");
        assert_ne!(sig_a, sig_b, "환경변수 캐시 경로만 바뀌어도 서명이 바뀌어야 함");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn issue_876_status_write_failure_invalidates_instead_of_deleting() {
        let dir = mk_temp_dir("876_status_invalidate");
        let out = dir.join("out");
        fs::create_dir_all(out.join("law")).unwrap();
        fs::write(out.join("law/summary.json"), "{\"laws\":1,\"refs\":0,\"faults\":{}}").unwrap();
        let status = out.join("build_status.json");
        write_status_atomic(&status, b"{\"result\":\"ok\",\"steps\":[]}").unwrap();
        assert_eq!(run_summary(&[out.to_string_lossy().into()]), 0);
        // 쓰기 실패 시 무효화: 존재는 유지하되 파싱이 실패해야 한다.
        // (루트 실행에서는 읽기 전용 폴더로도 실패를 만들 수 없어 무효화를 직접 본다)
        invalidate_status_file(&status);
        assert!(status.is_file(), "실패 시 상태 파일을 지우면 거짓 성공으로 뒤집힌다");
        assert_eq!(fs::metadata(&status).unwrap().len(), 0, "존재는 유지하되 파싱이 실패해야 함");
        assert_eq!(run_summary(&[out.to_string_lossy().into()]), 1);
        // 상태 경로가 디렉터리라 rename 이 실패해도 경로는 사라지지 않는다
        let dir_status = out.join("dir_status.json");
        fs::create_dir_all(&dir_status).unwrap();
        assert!(write_status_atomic(&dir_status, b"x").is_err());
        assert!(dir_status.exists());
        // build_stages 도 같은 무효화로 미완료로 읽힌다
        let stages = out.join("build_stages.json");
        fs::write(&stages, b"{\"completed\":true}").unwrap();
        invalidate_status_file(&stages);
        assert!(stages.is_file() && is_prev_build_incomplete(&out));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn issue_865_status_writes_are_checked_and_early_failures_mark_failed() {
        let dir = mk_temp_dir("865_status");
        let p = dir.join("status.json");
        write_status_atomic(&p, b"{\"result\":\"ok\"}").unwrap();
        assert_eq!(fs::read_to_string(&p).unwrap(), "{\"result\":\"ok\"}");
        let blocker = dir.join("blocker");
        fs::write(&blocker, b"x").unwrap();
        assert!(write_status_atomic(&blocker.join("status.json"), b"x").is_err());

        // 스냅샷에 law 디렉터리가 없어 조기 종료해도 이전 ok 상태가 남지 않고 failed 로 갱신된다
        let out = dir.join("out");
        fs::create_dir_all(&out).unwrap();
        fs::write(out.join("build_status.json"), b"{\"result\":\"ok\"}").unwrap();
        let snap = dir.join("snap");
        fs::create_dir_all(&snap).unwrap();
        let rc = run_full(&["--snap".into(), snap.to_string_lossy().into(), "--out".into(), out.to_string_lossy().into()]);
        assert_eq!(rc, 1);
        let st = read_json(&out.join("build_status.json")).unwrap();
        assert_eq!(st["result"], "failed");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn issue_865_run_full_marks_failed_when_doc_source_read_fails() {
        let dir = mk_temp_dir("865_status_doc");
        let out = dir.join("out");
        let snap = dir.join("snap");
        fs::create_dir_all(snap.join("law/body")).unwrap();
        fs::write(snap.join("law/body/1.xml"), "<법령/>").unwrap();
        fs::create_dir_all(snap.join("mojCgmExpc")).unwrap();
        fs::write(snap.join("mojCgmExpc/body"), b"not dir").unwrap();
        fs::create_dir_all(snap.join("mojCgmExpc/list")).unwrap();
        fs::write(snap.join("mojCgmExpc/list/1.xml"), b"<x/>").unwrap();
        let rc = run_full(&["--snap".into(), snap.to_string_lossy().into(), "--out".into(), out.to_string_lossy().into()]);
        assert_eq!(rc, 1);
        let st = read_json(&out.join("build_status.json")).unwrap();
        assert_eq!(st["result"], "failed", "문서 샤드 준비 실패 뒤 running 에 머물면 안 됨");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn issue_865_lake_tasks_respect_no_lean() {
        assert!(lake_task_enabled(true, false));
        assert!(!lake_task_enabled(true, true), "--lake --no-lean 이면 lake 작업을 만들지 않는다");
        assert!(!lake_task_enabled(false, false));
    }

    #[test]
    fn issue_865_summary_returns_nonzero_for_failed_build_and_missing_fields() {
        let dir = mk_temp_dir("865_summary");
        let out = dir.join("out");
        fs::create_dir_all(out.join("law")).unwrap();
        fs::write(
            out.join("build_status.json"),
            "{\"driver\":\"rust\",\"git_head\":\"x\",\"src_hash\":\"y\",\"result\":\"failed\",\"steps\":[]}",
        )
        .unwrap();
        fs::write(out.join("law/summary.json"), "{\"laws\":1,\"refs\":0,\"faults\":{}}").unwrap();
        assert_eq!(run_summary(&[out.to_string_lossy().into()]), 1);
        fs::write(
            out.join("build_status.json"),
            "{\"driver\":\"rust\",\"git_head\":\"x\",\"src_hash\":\"y\",\"result\":\"ok\",\"steps\":[]}",
        )
        .unwrap();
        fs::write(out.join("law/summary.json"), "{\"laws\":1}").unwrap();
        assert_eq!(run_summary(&[out.to_string_lossy().into()]), 1, "필수 칸이 없는 요약은 실패");
        fs::write(out.join("law/summary.json"), "{\"laws\":1,\"refs\":0,\"faults\":{}}").unwrap();
        assert_eq!(run_summary(&[out.to_string_lossy().into()]), 0);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn issue_865_detc_basis_date_rejects_conflicting_raw_dates() {
        assert_eq!(detc_basis_date("/snap/20260101/law").unwrap(), "20260101");
        assert!(detc_basis_date("/snap/20260101/a,/snap/20260202/b").is_err());
        assert_eq!(detc_basis_date("/snap/20260101/a,/snap/20260101/b").unwrap(), "20260101");
        assert!(detc_basis_date("/snap/no_date").is_err());
    }

    #[cfg(unix)]
    fn write_exec_script(path: &Path, body: &str) {
        use std::os::unix::fs::PermissionsExt;
        fs::write(path, body).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[test]
    #[cfg(unix)]
    fn issue_865_ordinance_delegations_fail_loud_on_child_output_and_write_errors() {
        let dir = mk_temp_dir("865_orddeleg");
        let bin = dir.join("bin");
        fs::create_dir_all(&bin).unwrap();
        let exe = bin.join("klaw-build");
        let law = dir.join("law");
        fs::create_dir_all(&law).unwrap();
        fs::write(law.join("1.xml"), "<법령/>").unwrap();
        let out = dir.join("out").join("nested").join("deleg.jsonl");
        let mock_xml = |mode: &str| {
            let body = match mode {
                "good" => "#!/bin/sh\necho '{\"file\":\"/x/1.xml\",\"law\":{\"id\":\"001\",\"kind\":\"법률\",\"name\":\"가법\",\"effective\":\"20250101\"}}'\n",
                "badjson" => "#!/bin/sh\necho '{broken'\n",
                "nolaw" => "#!/bin/sh\necho '{\"file\":\"/x/1.xml\"}'\n",
                _ => "#!/bin/sh\necho '{\"file\":\"/x/1.xml\",\"law\":null}'\n",
            };
            write_exec_script(&bin.join("klaw-xml"), body);
        };
        let mock_sem_good = "#!/bin/sh\nout=\"\"\nwhile [ $# -gt 0 ]; do if [ \"$1\" = \"--out\" ]; then out=\"$2\"; shift; fi; shift; done\necho '{\"ok\":true}' > \"$out/ordinance_delegations.jsonl\"\nexit 0\n";
        mock_xml("good");
        write_exec_script(&bin.join("klaw-sem"), mock_sem_good);
        assert_eq!(prepare_ordinance_delegations(&exe, &law.to_string_lossy(), &out, "", 1), 0);
        assert!(out.is_file());
        assert_eq!(fs::read_to_string(&out).unwrap().trim(), "{\"ok\":true}");

        mock_xml("badjson");
        assert_ne!(prepare_ordinance_delegations(&exe, &law.to_string_lossy(), &out, "", 1), 0);
        mock_xml("nolaw");
        assert_ne!(prepare_ordinance_delegations(&exe, &law.to_string_lossy(), &out, "", 1), 0);
        mock_xml("nulllaw");
        assert_ne!(prepare_ordinance_delegations(&exe, &law.to_string_lossy(), &out, "", 1), 0);

        // 법령 XML 이 없으면 빈 결과 파일을 쓰되, 쓸 수 없으면 오류
        let empty_law = dir.join("empty_law");
        fs::create_dir_all(&empty_law).unwrap();
        let empty_out = dir.join("empty_out").join("deleg.jsonl");
        assert_eq!(prepare_ordinance_delegations(&exe, &empty_law.to_string_lossy(), &empty_out, "", 1), 0);
        assert!(empty_out.is_file());
        let blocker = dir.join("blocker");
        fs::write(&blocker, b"x").unwrap();
        let bad_out = blocker.join("deleg.jsonl");
        assert_ne!(prepare_ordinance_delegations(&exe, &empty_law.to_string_lossy(), &bad_out, "", 1), 0);

        write_exec_script(&bin.join("klaw-xml"), "#!/bin/sh\nexit 3\n");
        assert_ne!(prepare_ordinance_delegations(&exe, &law.to_string_lossy(), &out, "", 1), 0);
        assert_eq!(
            fs::read_to_string(&out).unwrap().trim(),
            "{\"ok\":true}",
            "실패한 ord_deleg 뒤에도 이전 산출물은 보존되어야 함 (#876)"
        );
        mock_xml("good");
        write_exec_script(&bin.join("klaw-sem"), "#!/bin/sh\nexit 4\n");
        assert_ne!(prepare_ordinance_delegations(&exe, &law.to_string_lossy(), &out, "", 1), 0);
        assert_eq!(fs::read_to_string(&out).unwrap().trim(), "{\"ok\":true}");
        // klaw-sem 종료 0 인데 산출 파일이 없으면 빈 성공이 아니라 실패 (#876)
        write_exec_script(&bin.join("klaw-sem"), "#!/bin/sh\nexit 0\n");
        assert_ne!(prepare_ordinance_delegations(&exe, &law.to_string_lossy(), &out, "", 1), 0);
        assert_eq!(fs::read_to_string(&out).unwrap().trim(), "{\"ok\":true}");
        // 빈 산출 파일을 만들면 위임 없음으로 성공하고 기존 파일이 교체된다
        write_exec_script(
            &bin.join("klaw-sem"),
            "#!/bin/sh\nout=\"\"\nwhile [ $# -gt 0 ]; do if [ \"$1\" = \"--out\" ]; then out=\"$2\"; shift; fi; shift; done\n: > \"$out/ordinance_delegations.jsonl\"\nexit 0\n",
        );
        assert_eq!(prepare_ordinance_delegations(&exe, &law.to_string_lossy(), &out, "", 1), 0);
        assert_eq!(fs::read_to_string(&out).unwrap(), "");
        // 행 수가 입력 XML 수와 다르면(조용히 잘린 출력) 종료 코드 0 이어도 실패해야 한다
        write_exec_script(&bin.join("klaw-xml"), "#!/bin/sh\nexit 0\n");
        write_exec_script(&bin.join("klaw-sem"), mock_sem_good);
        assert_ne!(prepare_ordinance_delegations(&exe, &law.to_string_lossy(), &out, "", 1), 0);
        // 역직렬화 불가 메타(숫자 effective 등)도 거부해야 한다
        write_exec_script(
            &bin.join("klaw-xml"),
            "#!/bin/sh\necho '{\"file\":\"/x/1.xml\",\"law\":{\"id\":\"001\",\"effective\":20250101}}'\n",
        );
        assert_ne!(prepare_ordinance_delegations(&exe, &law.to_string_lossy(), &out, "", 1), 0);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn issue_865_review_edge_cases_mst_suffix_self_closing_region_symlinks_and_state() {
        let dir = mk_temp_dir("865_rev_edges");

        // 1) materialize_shard_dirs: 충돌 대체 이름도 앞자리 MST 와 .xml 확장자를 보존한다
        let s1 = dir.join("s1");
        let s2 = dir.join("s2");
        fs::create_dir_all(&s1).unwrap();
        fs::create_dir_all(&s2).unwrap();
        let f1 = s1.join("250001.xml");
        let f2 = s2.join("250001.xml");
        fs::write(&f1, b"<a/>").unwrap();
        fs::write(&f2, b"<b/>").unwrap();
        let mdirs = materialize_shard_dirs(
            &[vec![f1.to_string_lossy().into_owned(), f2.to_string_lossy().into_owned()]],
            &dir.join("shards"),
        )
        .unwrap();
        let collected = xml_files(&mdirs[0].to_string_lossy()).unwrap();
        assert_eq!(collected.len(), 2);
        for c in &collected {
            let rank = edition_rank_parts(true, "20260101", None, c, "");
            assert_eq!(rank.4, 250001, "충돌 대체 이름에서도 MST 가 유지되어야 함: {c}");
        }

        // 2) extract_region: 주석·바깥 CDATA·자체닫힘 `<지자체기관명/>`·혼합 CDATA+엔티티 처리
        let reg_self = dir.join("self_close.xml");
        fs::write(&reg_self, "<x><!-- <지자체기관명>가짜</지자체기관명> --><지자체기관명 코드=\"00\"/><메모>본문</메모></x>").unwrap();
        assert_eq!(extract_region(&reg_self.to_string_lossy()), "_other");

        // 본문 안 주석이 닫는 태그를 품어도 본문이 잘리지 않는다 (#876)
        let reg_inner_comment = dir.join("inner_comment.xml");
        fs::write(
            &reg_inner_comment,
            "<x><지자체기관명><!-- </지자체기관명> -->서울특별시</지자체기관명></x>",
        )
        .unwrap();
        assert_eq!(extract_region(&reg_inner_comment.to_string_lossy()), "서울특별시");
        let reg_inner_comment2 = dir.join("inner_comment2.xml");
        fs::write(
            &reg_inner_comment2,
            "<x><지자체기관명>서울<!-- </지자체기관명> -->특별시</지자체기관명></x>",
        )
        .unwrap();
        assert_eq!(extract_region(&reg_inner_comment2.to_string_lossy()), "서울특별시");

        let reg_after_self = dir.join("after_self_close.xml");
        fs::write(
            &reg_after_self,
            "<x><![CDATA[<지자체기관명>가짜</지자체기관명>]]><지자체기관명/><지자체기관명><![CDATA[광주]]>&amp;<![CDATA[전남]]></지자체기관명></x>",
        )
        .unwrap();
        assert_eq!(extract_region(&reg_after_self.to_string_lossy()), "광주&전남");

        // 3) 깨진 디렉터리 심볼릭 링크 전파 (Unix)
        #[cfg(unix)]
        {
            let cdir = dir.join("corpus");
            fs::create_dir_all(&cdir).unwrap();
            std::os::unix::fs::symlink(dir.join("unmounted_sub"), cdir.join("part_a")).unwrap();
            assert!(xml_files(&cdir.to_string_lossy()).is_err(), "깨진 하위 디렉터리 링크를 조용히 건너뛰면 안 됨");
            assert!(has_xml_files(&cdir).is_err());

            let broken_top = dir.join("broken_top");
            std::os::unix::fs::symlink(dir.join("missing_target"), &broken_top).unwrap();
            assert!(check_optional_dir(&broken_top).is_err(), "깨진 최상위 링크는 없는 폴더가 아니라 오류");
        }

        // 4) load_files_sha: 대조표보다 나중에 수정된 원문 XML 은 건너뛴다
        let xml_p = dir.join("live.xml");
        let tbl_p = dir.join("table.json");
        let fake_hash = "a".repeat(64);
        fs::write(&tbl_p, serde_json::to_vec(&json!({ "files_sha256": { xml_p.to_string_lossy().into_owned(): fake_hash } })).unwrap()).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        fs::write(&xml_p, b"<updated/>").unwrap();
        let wanted = vec![xml_p.to_string_lossy().into_owned()];
        assert!(load_files_sha(&tbl_p.to_string_lossy(), &wanted).is_none(), "수정된 파일의 옛 해시는 버려야 함");
        // 대조표와 수정 시각이 같은 파일의 옛 해시도 버린다 (#876)
        let tbl_mtime = fs::metadata(&tbl_p).unwrap().modified().unwrap();
        File::options().write(true).open(&xml_p).unwrap().set_modified(tbl_mtime).unwrap();
        assert!(
            load_files_sha(&tbl_p.to_string_lossy(), &wanted).is_none(),
            "대조표와 수정 시각이 같은 파일의 옛 해시도 버려야 함"
        );

        // 5) 상태 무효화·미완료 build_stages 감지·병렬 형제 오류 합산·summary 검증
        let st_out = dir.join("st_out");
        fs::create_dir_all(&st_out).unwrap();
        assert!(!is_prev_build_incomplete(&st_out));
        mark_build_stages_failed(&st_out, "init");
        assert!(is_prev_build_incomplete(&st_out));
        let st_file = st_out.join("state.json");
        fs::write(&st_file, b"{}").unwrap();
        invalidate_state_file(&st_file).unwrap();
        assert!(!st_file.exists());

        let joined_err = join_parallel_results::<(), ()>(Err("첫 실패".into()), "a", Err("둘째 실패".into()), "b").unwrap_err();
        assert!(joined_err.contains("[a] 첫 실패") && joined_err.contains("[b] 둘째 실패"));

        let status_only = dir.join("status_only");
        fs::create_dir_all(&status_only).unwrap();
        fs::write(
            status_only.join("build_status.json"),
            "{\"driver\":\"rust\",\"git_head\":\"x\",\"src_hash\":\"y\",\"result\":\"ok\",\"steps\":[]}",
        )
        .unwrap();
        assert_eq!(run_summary(&[status_only.to_string_lossy().into()]), 1, "summary.json 이 하나도 없으면 실패해야 함");

        // 6) full 인자에서 쉼표(,) 경로 거부
        assert_eq!(
            run_full(&["--snap".into(), "a,b".into(), "--out".into(), dir.join("o").to_string_lossy().into()]),
            2
        );

        // 7) 심볼릭 링크(--snap current -> 2026-12-18)에서 스냅샷 날짜 추론
        let dated = dir.join("2026-12-18");
        fs::create_dir_all(&dated).unwrap();
        let cur = dir.join("current");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&dated, &cur).unwrap();
        #[cfg(windows)]
        let _ = std::os::windows::fs::symlink_dir(&dated, &cur);
        if cur.exists() {
            assert_eq!(infer_snap_date(&cur), "20261218");
        }
        assert_eq!(infer_snap_date(&dated), "20261218");

        // 8) 핵심 Lean 모듈(KLawC.Core/KLawC.Theories)이 모두 없으면 emit checks/penalty/shards 를 건너뛴다
        let only_table = vec![json!("KLawC.AmendImpact")];
        let only_core = vec![json!("KLawC.Core")];
        let core_and_theories = vec![json!("KLawC.Core"), json!("KLawC.Theories")];
        assert!(!should_emit_lean(false, &[]));
        assert!(!should_emit_lean(false, &only_table));
        assert!(!should_emit_lean(false, &only_core));
        assert!(!should_emit_lean(true, &core_and_theories));
        assert!(should_emit_lean(false, &core_and_theories));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn issue_917_temp_file_guard_and_stale_tmp_sweep() {
        // 상대 파일명만 있으면 빈 parent 가 아니라 현재 디렉터리를 청소해야 한다.
        assert_eq!(
            stale_tmp_parent(Path::new("parse_v_0123456789abcdef.pkl")),
            Path::new(".")
        );
        assert_eq!(
            stale_tmp_parent(Path::new("cache/parse_v_0123456789abcdef.pkl")),
            Path::new("cache")
        );
        let dir = mk_temp_dir("917_tmp_sweep");
        let base = dir.join("parse_v_0123456789abcdef.pkl");
        let dead = {
            let mut c = Command::new("sh").arg("-c").arg("exit 0").spawn().unwrap();
            let pid = c.id();
            c.wait().unwrap();
            pid
        };
        let dead_tmp = dir.join(format!("parse_v_0123456789abcdef.pkl.{dead}.0.123.tmp"));
        let live_tmp = dir.join(format!(
            "parse_v_0123456789abcdef.pkl.{}.0.456.tmp",
            std::process::id()
        ));
        let other_tmp = dir.join(format!("parse_v_ffffffffffffffff.pkl.{dead}.1.789.tmp"));
        let odd = dir.join("parse_v_0123456789abcdef.pkl.notapid.x.tmp");
        for p in [&dead_tmp, &live_tmp, &other_tmp, &odd] {
            fs::write(p, b"x").unwrap();
        }
        cleanup_stale_unique_tmp_files(&base);
        assert!(!dead_tmp.exists(), "죽은 pid 의 임시 파일은 치워야 함");
        assert!(live_tmp.exists(), "살아 있는 pid 의 임시 파일은 남겨야 함");
        assert!(other_tmp.exists(), "다른 캐시 대상의 임시 파일은 건드리지 않음");
        assert!(odd.exists(), "이름 꼴이 맞지 않으면 건드리지 않음");

        let g1_path = dir.join("guard_drop.tmp");
        fs::write(&g1_path, b"x").unwrap();
        {
            let _g = TempFileGuard::new(g1_path.clone());
        }
        assert!(!g1_path.exists(), "가드 드롭 시 임시 파일 삭제");
        let g2_path = dir.join("guard_disarm.tmp");
        fs::write(&g2_path, b"x").unwrap();
        {
            let mut g = TempFileGuard::new(g2_path.clone());
            g.disarm();
        }
        assert!(g2_path.exists(), "확정(disarm) 뒤에는 남아야 함");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn issue_929_drain_sorted_is_independent_of_insertion_and_hash_order() {
        let mut a: HashMap<String, i32> = HashMap::new();
        let mut b: HashMap<String, i32> = HashMap::new();
        for (k, v) in [("10", 1), ("2", 2), ("b", 3), ("a", 4)] {
            a.insert(k.to_string(), v);
        }
        for (k, v) in [("a", 4), ("b", 3), ("2", 2), ("10", 1)] {
            b.insert(k.to_string(), v);
        }
        let ka: Vec<String> = drain_sorted(&mut a).into_iter().map(|(k, _)| k).collect();
        let kb: Vec<String> = drain_sorted(&mut b).into_iter().map(|(k, _)| k).collect();
        assert_eq!(ka, vec!["10", "2", "a", "b"]);
        assert_eq!(ka, kb);
        assert!(a.is_empty() && b.is_empty());
    }

    #[test]
    fn issue_929_fmt_mtime_keeps_pre_epoch_times_distinct() {
        let plus = std::time::UNIX_EPOCH + std::time::Duration::from_secs(10);
        let m1 = std::time::UNIX_EPOCH - std::time::Duration::from_secs(100);
        let m2 = std::time::UNIX_EPOCH - std::time::Duration::from_secs(200);
        assert!(!fmt_mtime(m1).is_empty(), "epoch 이전 mtime 지문이 빈 문자열이다");
        assert_ne!(fmt_mtime(m1), fmt_mtime(m2));
        assert_ne!(fmt_mtime(m1), fmt_mtime(plus));
        // 크기가 같은 파일을 epoch 이전의 서로 다른 mtime 으로 바꿔도 지문이 갈린다.
        let dir = mk_temp_dir("929_pre_epoch_fp");
        let p = dir.join("model.bin");
        fs::write(&p, b"abcd").unwrap();
        let f = File::options().write(true).open(&p).unwrap();
        f.set_modified(m1).unwrap();
        let fp1 = path_fingerprint(&p);
        f.set_modified(m2).unwrap();
        let fp2 = path_fingerprint(&p);
        assert_ne!(fp1, fp2, "mtime 만 바뀐 모델 파일 지문이 같다");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn issue_917_child_guard_kills_and_reaps_on_drop() {
        #[cfg(unix)]
        {
            let c = Command::new("sh").arg("-c").arg("exec sleep 30").spawn().unwrap();
            let pid = c.id();
            assert!(process_alive(pid), "양성 대조: 자식이 살아 있어야 함");
            drop(ChildGuard::new(c));
            for _ in 0..80 {
                if !process_alive(pid) {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            assert!(!process_alive(pid), "가드 드롭은 자식을 kill/wait 해야 함");
        }
    }

    #[test]
    #[cfg(unix)]
    fn issue_917_stage_parse_kills_child_and_cleans_cache_tmp_on_early_error() {
        let dir = mk_temp_dir("917_stage_parse");
        let raw = dir.join("raw");
        fs::create_dir_all(&raw).unwrap();
        fs::write(raw.join("a.xml"), "<법령/>").unwrap();
        let out = dir.join("out");
        let cache_dir = dir.join("cache");
        fs::create_dir_all(&cache_dir).unwrap();
        let pc = cache_dir.join("parse_v_0123456789abcdef.pkl");
        let bin = dir.join("bin");
        fs::create_dir_all(&bin).unwrap();
        let xml = bin.join("klaw-xml");
        let pidfile = dir.join("child.pid");
        write_exec_script(
            &xml,
            &format!(
                "#!/bin/sh\necho $$ > '{}'\nprintf '{{broken\\n'\nsleep 30\n",
                pidfile.display()
            ),
        );
        let probe = json!({
            "pipeline_ver": "p1", "parse_cache_ver": "pc1", "sem_version": "s1", "rec_ver": "r1",
            "knp_hash": "k1", "kiwi_args": Value::Null, "orjson": true, "lean_src": "/x",
            "group_schema": 2, "np_avail": false
        });
        let mut bins = HashMap::new();
        bins.insert("klaw-xml", xml.to_string_lossy().into_owned());
        let env = Env { rust_root: dir.clone(), bins, probe: probe.clone() };
        let mk_args = |out: &Path, pc: &Path| {
            parse_args(&[
                "all".into(),
                "--raw".into(),
                raw.to_string_lossy().into(),
                "--out".into(),
                out.to_string_lossy().into(),
                "--no-lean".into(),
                "--no-sem".into(),
                "--parse-cache".into(),
                pc.to_string_lossy().into(),
            ])
        };
        let mut b = Build::new(mk_args(&out, &pc), Env { rust_root: dir.clone(), bins: env.bins.clone(), probe: probe.clone() }).unwrap();
        let err = stage_parse(&mut b).expect_err("손상된 klaw-xml 출력은 오류여야 함");
        assert!(err.contains("klaw-xml"), "{err}");
        let pid: u32 = fs::read_to_string(&pidfile).unwrap().trim().parse().unwrap();
        for _ in 0..80 {
            if !process_alive(pid) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        assert!(!process_alive(pid), "조기 반환 시 klaw-xml 자식을 kill/wait 해야 함 (pid {pid})");
        let left: Vec<String> = fs::read_dir(&cache_dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| n != ".locks")
            .collect();
        assert!(left.is_empty(), "실패한 stage_parse 가 임시 파일을 남김: {left:?}");

        // 양성 대조: 정상 출력(법령 없음)은 성공하고 임시 파일을 남기지 않는다.
        write_exec_script(
            &xml,
            &format!(
                "#!/bin/sh\necho '{{\"file\":\"{}\",\"law\":null}}'\n",
                raw.join("a.xml").display()
            ),
        );
        let out2 = dir.join("out2");
        let pc2 = cache_dir.join("parse_v_aaaaaaaaaaaaaaaa.pkl");
        let mut b2 = Build::new(mk_args(&out2, &pc2), env).unwrap();
        stage_parse(&mut b2).expect("정상 klaw-xml 출력은 성공해야 함");
        assert!(!pc2.exists(), "변경 없는 파싱은 캐시를 새로 확정하지 않음");
        let left2: Vec<String> = fs::read_dir(&cache_dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| n != ".locks")
            .collect();
        assert!(left2.is_empty(), "성공한 stage_parse 가 임시 파일을 남김: {left2:?}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn issue_929_gc_does_not_keep_future_mtime_over_real_latest() {
        let dir = mk_temp_dir("929_gc_future");
        let cache = dir.join("cache");
        fs::create_dir_all(&cache).unwrap();
        let now = std::time::SystemTime::now();
        let mk = |name: &str, t: std::time::SystemTime| {
            let p = cache.join(name);
            fs::write(&p, b"x").unwrap();
            File::options().write(true).open(&p).unwrap().set_modified(t).unwrap();
        };
        mk("parse_v_curp.pkl", now - std::time::Duration::from_secs(7200));
        mk("parse_v_0000000000000001.pkl", now - std::time::Duration::from_secs(7200));
        mk("parse_v_0000000000000002.pkl", now - std::time::Duration::from_secs(3600));
        mk("parse_v_0000000000000003.pkl", now + std::time::Duration::from_secs(10 * 365 * 86_400));
        gc_cache_versions(&cache, "parse_v_", "parse_v_curp.pkl", 2);
        assert!(cache.join("parse_v_curp.pkl").is_file(), "현재 버전은 남아야 함");
        assert!(cache.join("parse_v_0000000000000002.pkl").is_file(), "진짜 최신 버전이 지워졌다");
        assert!(!cache.join("parse_v_0000000000000003.pkl").exists(), "미래 mtime 항목이 보존됐다");
        assert!(!cache.join("parse_v_0000000000000001.pkl").exists(), "가장 오래된 버전은 지워져야 함");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    #[cfg(unix)]
    fn issue_917_ordinance_delegations_kills_child_after_bad_output() {
        let dir = mk_temp_dir("917_orddeleg");
        let bin = dir.join("bin");
        fs::create_dir_all(&bin).unwrap();
        let exe = bin.join("klaw-build");
        let law = dir.join("law");
        fs::create_dir_all(&law).unwrap();
        fs::write(law.join("1.xml"), "<법령/>").unwrap();
        let pidfile = dir.join("xml.pid");
        write_exec_script(
            &bin.join("klaw-xml"),
            &format!(
                "#!/bin/sh\necho $$ > '{}'\nprintf '{{broken\\n'\nsleep 30\n",
                pidfile.display()
            ),
        );
        write_exec_script(&bin.join("klaw-sem"), "#!/bin/sh\nexit 0\n");
        let out = dir.join("deleg.jsonl");
        let started = Instant::now();
        assert_ne!(prepare_ordinance_delegations(&exe, &law.to_string_lossy(), &out, "", 1), 0);
        assert!(
            started.elapsed() < std::time::Duration::from_secs(10),
            "손상된 자식 출력 뒤에는 대기 없이 끊어야 함 ({:?})",
            started.elapsed()
        );
        let pid: u32 = fs::read_to_string(&pidfile).unwrap().trim().parse().unwrap();
        for _ in 0..80 {
            if !process_alive(pid) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        assert!(!process_alive(pid), "klaw-xml 자식을 kill/wait 해야 함 (pid {pid})");
        assert!(!out.exists(), "실패 시 산출물을 확정하지 않음");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn issue_992_gc_keeps_slightly_future_mtime_within_tolerance() {
        // 수 초 미래 mtime(해상도 반올림·클록 드리프트)은 epoch 로 접지 않는다.
        let dir = mk_temp_dir("992_gc_slight_future");
        let cache = dir.join("cache");
        fs::create_dir_all(&cache).unwrap();
        let now = std::time::SystemTime::now();
        let mk = |name: &str, t: std::time::SystemTime| {
            let p = cache.join(name);
            fs::write(&p, b"x").unwrap();
            File::options().write(true).open(&p).unwrap().set_modified(t).unwrap();
        };
        mk("parse_v_curp.pkl", now - std::time::Duration::from_secs(7200));
        mk("parse_v_0000000000000001.pkl", now - std::time::Duration::from_secs(3600));
        mk("parse_v_0000000000000002.pkl", now + std::time::Duration::from_secs(5));
        gc_cache_versions(&cache, "parse_v_", "parse_v_curp.pkl", 2);
        assert!(cache.join("parse_v_curp.pkl").is_file(), "현재 버전은 남아야 함");
        assert!(
            cache.join("parse_v_0000000000000002.pkl").is_file(),
            "수 초 미래 mtime 항목이 먼저 GC 됐다"
        );
        assert!(!cache.join("parse_v_0000000000000001.pkl").exists(), "더 오래된 버전은 지워져야 함");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn issue_929_fmt_rfc3339_utc_formats_with_offset() {
        let t = |secs: u64| std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs);
        assert_eq!(fmt_rfc3339_utc(t(0)).as_deref(), Some("1970-01-01T00:00:00Z"));
        assert_eq!(fmt_rfc3339_utc(t(1_700_000_000)).as_deref(), Some("2023-11-14T22:13:20Z"));
        assert_eq!(fmt_rfc3339_utc(t(951_825_600)).as_deref(), Some("2000-02-29T12:00:00Z"));
        assert_eq!(fmt_rfc3339_utc(t(1_797_669_015)).as_deref(), Some("2026-12-19T08:30:15Z"));
        // epoch 이전 시계는 1970-01-01 로 침묵 기록하지 않는다(#992 리뷰 차단).
        let pre = std::time::UNIX_EPOCH - std::time::Duration::from_secs(1);
        assert_eq!(fmt_rfc3339_utc(pre), None);
        let mut st = json!({"result": "ok"});
        insert_finished(&mut st, pre);
        assert!(st.get("finished").is_none(), "epoch 이전 finished 가 기록됐다: {st}");
        insert_finished(&mut st, t(1_797_669_015));
        assert_eq!(st["finished"], "2026-12-19T08:30:15Z");
    }

    #[test]
    fn issue_929_full_build_status_records_finished_with_offset() {
        let dir = mk_temp_dir("929_finished");
        let out = dir.join("out");
        let snap = dir.join("snap");
        fs::create_dir_all(&out).unwrap();
        fs::create_dir_all(&snap).unwrap();
        let rc = run_full(&["--snap".into(), snap.to_string_lossy().into(), "--out".into(), out.to_string_lossy().into()]);
        assert_eq!(rc, 1);
        let st = read_json(&out.join("build_status.json")).unwrap();
        assert_eq!(st["result"], "failed");
        let fin = st["finished"].as_str().expect("build_status.json finished 누락");
        assert!(fin.ends_with('Z') && fin.len() == 20, "finished 형식: {fin}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn merge_shards_without_any_coverage_keeps_summary_and_removes_stale_coverage() {
        let dir = mk_temp_dir("merge_nocov");
        for (sh, law) in [("p00", "A"), ("p01", "B")] {
            fs::create_dir_all(dir.join(sh)).unwrap();
            fs::write(
                dir.join(sh).join("summary.json"),
                json!({"laws": 1, "law_articles": {law: 3}}).to_string(),
            )
            .unwrap();
        }
        fs::write(dir.join("coverage.json"), json!({"units": 9, "parsed": 9}).to_string()).unwrap();
        merge_ordin_summaries(&dir, &["p00".into(), "p01".into()]).unwrap();
        let ms = read_json(&dir.join("summary.json")).unwrap();
        assert_eq!(ms["shards"], json!(["p00", "p01"]));
        assert_eq!(ms["law_articles"]["A"], 3);
        assert!(!dir.join("coverage.json").exists(), "낡은 coverage.json 이 남으면 안 됨");
        let _ = fs::remove_dir_all(&dir);
    }

    fn write_shard_files(root: &Path, sh: &str, summary: Value, coverage: Value) {
        let d = root.join(sh);
        fs::create_dir_all(&d).unwrap();
        fs::write(d.join("summary.json"), summary.to_string()).unwrap();
        fs::write(d.join("coverage.json"), coverage.to_string()).unwrap();
    }

    fn base_cov(units: i64, parsed: i64) -> Value {
        json!({
            "grammar_version": "v1",
            "units": units,
            "parsed": parsed,
            "coverage": if units > 0 { json!(parsed as f64 / units as f64) } else { Value::Null },
            "coverage_defined": units > 0,
            "np_layer": false,
            "conflict_group_schema": 1,
            "by_unit": {},
            "by_level": {}
        })
    }

    #[test]
    fn merge_shards_rejects_missing_corrupt_shard_and_removes_stale_outputs() {
        let dir = mk_temp_dir("merge_missing");
        write_shard_files(&dir, "p00", json!({"laws": 1, "law_articles": {"A": 1}}), base_cov(1, 1));
        write_shard_files(&dir, "p01", json!({"laws": 1, "law_articles": {"B": 1}}), base_cov(1, 1));
        fs::write(dir.join("summary.json"), json!({"laws": 999}).to_string()).unwrap();
        fs::write(dir.join("coverage.json"), json!({"units": 999}).to_string()).unwrap();

        // 누락 샤드가 있으면 실패하고, 이전 실행의 낡은 병합본을 남기지 않는다.
        fs::remove_file(dir.join("p01").join("summary.json")).unwrap();
        assert!(merge_ordin_summaries(&dir, &["p00".into(), "p01".into()]).is_err());
        assert!(!dir.join("summary.json").exists(), "낡은 summary.json 이 남으면 안 됨");
        assert!(!dir.join("coverage.json").exists(), "낡은 coverage.json 이 남으면 안 됨");

        // 손상·비객체 샤드도 침묵 건너뛰지 않는다.
        fs::write(dir.join("p01").join("summary.json"), "{bad").unwrap();
        assert!(merge_ordin_summaries(&dir, &["p00".into(), "p01".into()]).is_err());
        fs::write(dir.join("p01").join("summary.json"), "[]").unwrap();
        assert!(merge_ordin_summaries(&dir, &["p00".into(), "p01".into()]).is_err());
        write_shard_files(&dir, "p01", json!({"laws": 1, "law_articles": {"B": 1}}), base_cov(1, 1));
        fs::remove_file(dir.join("p01").join("coverage.json")).unwrap();
        assert!(merge_shard_summaries(&dir, &["p00".into(), "p01".into()], false).is_err());

        // 양성: 모두 읽히면 shards 목록과 함께 병합본을 쓴다.
        write_shard_files(&dir, "p01", json!({"laws": 1, "law_articles": {"B": 1}}), base_cov(1, 1));
        merge_ordin_summaries(&dir, &["p00".into(), "p01".into()]).unwrap();
        let ms = read_json(&dir.join("summary.json")).unwrap();
        assert_eq!(ms["shards"], json!(["p00", "p01"]));
        assert_eq!(ms["law_articles"]["A"], 1);
        assert_eq!(ms["law_articles"]["B"], 1);

        // 샤드 이름이 비면 낡은 병합본을 지운다.
        merge_ordin_summaries(&dir, &[]).unwrap();
        assert!(!dir.join("summary.json").exists());
        assert!(!dir.join("coverage.json").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn merge_shards_coverage_defined_null_contract_and_validation() {
        let dir = mk_temp_dir("merge_cov_defined");
        let mut c0 = base_cov(0, 0);
        c0["conflict_group_schema"] = json!(1);
        let mut c1 = base_cov(10, 8);
        c1["conflict_group_schema"] = json!(1);
        write_shard_files(&dir, "p00", json!({"laws": 1}), c0);
        write_shard_files(&dir, "p01", json!({"laws": 1}), c1);
        merge_ordin_summaries(&dir, &["p00".into(), "p01".into()]).unwrap();
        let mc = read_json(&dir.join("coverage.json")).unwrap();
        assert_eq!(mc["units"], 10);
        assert_eq!(mc["parsed"], 8);
        assert_eq!(mc["coverage_defined"], json!(true));
        assert!((mc["coverage"].as_f64().unwrap() - 0.8).abs() < 1e-6);

        // 전 샤드 단위 0 이면 coverage 는 null, coverage_defined 는 false (생산자 계약 유지).
        let dir2 = mk_temp_dir("merge_cov_zero");
        let mut z0 = base_cov(0, 0);
        z0["conflict_group_schema"] = json!(1);
        let mut z1 = base_cov(0, 0);
        z1["conflict_group_schema"] = json!(1);
        write_shard_files(&dir2, "p00", json!({"laws": 1}), z0);
        write_shard_files(&dir2, "p01", json!({"laws": 1}), z1);
        merge_ordin_summaries(&dir2, &["p00".into(), "p01".into()]).unwrap();
        let mz = read_json(&dir2.join("coverage.json")).unwrap();
        assert_eq!(mz["coverage"], Value::Null);
        assert_eq!(mz["coverage_defined"], json!(false));

        // 음성: parsed > units, 음수, 실수 units 는 비율을 쓰지 않고 오류.
        let dir3 = mk_temp_dir("merge_cov_bad");
        let mut b1 = base_cov(10, 8);
        b1["parsed"] = json!(20);
        write_shard_files(&dir3, "p00", json!({"laws": 1}), base_cov(10, 8));
        write_shard_files(&dir3, "p01", json!({"laws": 1}), b1);
        assert!(merge_ordin_summaries(&dir3, &["p00".into(), "p01".into()]).is_err());

        let mut neg = base_cov(10, 8);
        neg["units"] = json!(-1);
        write_shard_files(&dir3, "p01", json!({"laws": 1}), neg);
        assert!(merge_ordin_summaries(&dir3, &["p00".into(), "p01".into()]).is_err());

        let mut flt = base_cov(10, 8);
        flt["units"] = json!(10.0);
        write_shard_files(&dir3, "p01", json!({"laws": 1}), flt);
        assert!(merge_ordin_summaries(&dir3, &["p00".into(), "p01".into()]).is_err());
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&dir2);
        let _ = fs::remove_dir_all(&dir3);
    }

    #[test]
    fn merge_shards_combines_grammar_work_rankings_and_examples_with_caps() {
        let dir = mk_temp_dir("merge_grammar_work");
        let s0 = json!({"laws": 1});
        let s1 = json!({"laws": 1});
        write_shard_files(&dir, "p00", s0, base_cov(1, 1));
        write_shard_files(&dir, "p01", s1, base_cov(1, 1));
        merge_ordin_summaries(&dir, &["p00".into(), "p01".into()]).unwrap();
        let ms = read_json(&dir.join("summary.json")).unwrap();
        assert_eq!(ms["laws"], 1, "laws 는 문맥 중복을 피해 최대값을 취한다");
        let dir2 = mk_temp_dir("merge_grammar_cov");
        let mut c0 = base_cov(1, 1);
        c0["next_grammar_work"] = json!({
            "unknown_predicate_tails": [["a", 3], ["b", 5]],
            "grammar_stuck_tags": [["x", 1], ["y", 2]]
        });
        c0["examples"] = json!({"k": ["e1", "e2"], "k2": ["u"]});
        let mut c1 = base_cov(1, 1);
        c1["next_grammar_work"] = json!({
            "unknown_predicate_tails": [["b", 4], ["c", 1]],
            "grammar_stuck_tags": [["y", 5], ["z", 1]]
        });
        c1["examples"] = json!({"k": ["e3"], "k3": ["v"]});
        write_shard_files(&dir2, "p00", json!({"laws": 1}), c0);
        write_shard_files(&dir2, "p01", json!({"laws": 1}), c1);
        merge_ordin_summaries(&dir2, &["p00".into(), "p01".into()]).unwrap();
        let mc = read_json(&dir2.join("coverage.json")).unwrap();
        assert_eq!(
            mc["next_grammar_work"]["unknown_predicate_tails"],
            json!([["b", 9], ["a", 3], ["c", 1]])
        );
        assert_eq!(
            mc["next_grammar_work"]["grammar_stuck_tags"],
            json!([["y", 7], ["x", 1], ["z", 1]])
        );
        assert_eq!(mc["examples"]["k"], json!(["e1", "e2", "e3"]));
        assert_eq!(mc["examples"]["k2"], json!(["u"]));
        assert_eq!(mc["examples"]["k3"], json!(["v"]));

        // 상한: tails 60, tags 30, examples 열쇠당 40.
        let dir3 = mk_temp_dir("merge_grammar_caps");
        let mut a = base_cov(1, 1);
        let big_a: Vec<Value> = (0..60).map(|i| json!([format!("k{i}"), 2])).collect();
        let big_b: Vec<Value> = (0..60).map(|i| json!([format!("k{i}"), 1])).collect();
        let ex_a: Vec<Value> = (0..30).map(|i| json!(["a", i])).collect();
        let ex_b: Vec<Value> = (0..30).map(|i| json!(["b", i])).collect();
        a["next_grammar_work"] = json!({"unknown_predicate_tails": big_a, "grammar_stuck_tags": [["t", 1]]});
        a["examples"] = json!({"e": ex_a.iter().map(|v| v[1].clone()).collect::<Vec<_>>()});
        let mut b = base_cov(1, 1);
        b["next_grammar_work"] = json!({"unknown_predicate_tails": big_b, "grammar_stuck_tags": [["t", 2]]});
        b["examples"] = json!({"e": ex_b.iter().map(|v| v[1].clone()).collect::<Vec<_>>()});
        write_shard_files(&dir3, "p00", json!({"laws": 1}), a);
        write_shard_files(&dir3, "p01", json!({"laws": 1}), b);
        merge_ordin_summaries(&dir3, &["p00".into(), "p01".into()]).unwrap();
        let mc3 = read_json(&dir3.join("coverage.json")).unwrap();
        assert_eq!(mc3["next_grammar_work"]["unknown_predicate_tails"].as_array().unwrap().len(), 60);
        assert_eq!(mc3["examples"]["e"].as_array().unwrap().len(), 40);
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&dir2);
        let _ = fs::remove_dir_all(&dir3);
    }

    #[test]
    fn merge_shards_rejects_version_layer_schema_and_doc_mismatch() {
        for (field, v0, v1) in [
            ("grammar_version", json!("v1"), json!("v2")),
            ("np_layer", json!(false), json!(true)),
            ("conflict_group_schema", json!(1), json!(2)),
        ] {
            let dir = mk_temp_dir(&format!("merge_mismatch_{field}"));
            let mut c0 = base_cov(1, 1);
            c0[field] = v0.clone();
            c0["conflict_group_schema"] = c0.get("conflict_group_schema").cloned().unwrap_or(json!(1));
            let mut c1 = base_cov(1, 1);
            c1[field] = v1.clone();
            c1["conflict_group_schema"] = c1.get("conflict_group_schema").cloned().unwrap_or(json!(1));
            if field != "conflict_group_schema" {
                c0["conflict_group_schema"] = json!(1);
                c1["conflict_group_schema"] = json!(1);
            }
            write_shard_files(&dir, "p00", json!({"laws": 1}), c0);
            write_shard_files(&dir, "p01", json!({"laws": 1}), c1);
            assert!(
                merge_ordin_summaries(&dir, &["p00".into(), "p01".into()]).is_err(),
                "{field} 불일치가 침묵 통과하면 안 됨"
            );
            let _ = fs::remove_dir_all(&dir);
        }
        let dir = mk_temp_dir("merge_doc_mismatch");
        write_shard_files(&dir, "p00", json!({"doc": "prec", "laws": 1}), base_cov(1, 1));
        write_shard_files(&dir, "p01", json!({"doc": "expc", "laws": 1}), base_cov(1, 1));
        assert!(merge_ordin_summaries(&dir, &["p00".into(), "p01".into()]).is_err());
        write_shard_files(&dir, "p00", json!({"doc": "prec", "laws": 1}), base_cov(1, 1));
        write_shard_files(&dir, "p01", json!({"doc": "prec", "laws": 1}), base_cov(1, 1));
        merge_ordin_summaries(&dir, &["p00".into(), "p01".into()]).unwrap();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn merge_shards_truncated_skips_are_marked_inexact_and_counts_are_symmetric() {
        let dir = mk_temp_dir("merge_trunc");
        let big_pf: Vec<Value> = (0..200).map(|i| json!(format!("f{i}.xml"))).collect();
        let big_dup: Vec<Value> = (0..200).map(|i| json!(format!("g{i}.xml"))).collect();
        write_shard_files(
            &dir,
            "p00",
            json!({"laws": 1, "parse_failed": big_pf, "parse_failed_count": 500}),
            base_cov(1, 1),
        );
        write_shard_files(
            &dir,
            "p01",
            json!({"laws": 1, "parse_failed": big_dup, "parse_failed_count": 400}),
            base_cov(1, 1),
        );
        merge_ordin_summaries(&dir, &["p00".into(), "p01".into()]).unwrap();
        let ms = read_json(&dir.join("summary.json")).unwrap();
        assert_eq!(ms["parse_failed_count"], 900, "절단된 샤드가 있으면 샤드별 개수 합(상한)으로 과소계수하지 않는다");
        assert_eq!(ms["parse_failed_count_exact"], json!(false));
        assert_eq!(ms["parse_failed"].as_array().unwrap().len(), 200);
        // 어느 샤드에도 duplicate_skipped 칸이 없으면 0으로 새로 만들지 않는다.
        assert!(ms.get("duplicate_skipped_count").is_none());
        assert!(ms.get("superseded_skipped_count").is_none());

        // 양성: 절단이 없으면 합집합 크기가 정확한 개수가 된다.
        let dir2 = mk_temp_dir("merge_exact");
        write_shard_files(
            &dir2,
            "p00",
            json!({"laws": 1, "parse_failed": ["a.xml", "b.xml"], "parse_failed_count": 2, "duplicate_skipped": [], "duplicate_skipped_count": 0}),
            base_cov(1, 1),
        );
        write_shard_files(
            &dir2,
            "p01",
            json!({"laws": 1, "parse_failed": ["b.xml", "c.xml"], "parse_failed_count": 2}),
            base_cov(1, 1),
        );
        merge_ordin_summaries(&dir2, &["p00".into(), "p01".into()]).unwrap();
        let ms2 = read_json(&dir2.join("summary.json")).unwrap();
        assert_eq!(ms2["parse_failed_count"], 3);
        assert!(ms2.get("parse_failed_count_exact").is_none());
        assert_eq!(ms2["duplicate_skipped_count"], 0);
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&dir2);
    }

    #[test]
    fn merge_shards_rejects_type_mismatch_overflow_and_article_conflict_keeps_treaty_contiguous_max() {
        // refs_ok null vs 수치
        let dir = mk_temp_dir("merge_types");
        write_shard_files(&dir, "p00", json!({"laws": 1, "refs_ok": null}), base_cov(1, 1));
        write_shard_files(&dir, "p01", json!({"laws": 1, "refs_ok": 3}), base_cov(1, 1));
        assert!(merge_ordin_summaries(&dir, &["p00".into(), "p01".into()]).is_err());

        // faults 객체 vs 수치
        write_shard_files(&dir, "p00", json!({"laws": 1, "faults": {"A/x": 1}}), base_cov(1, 1));
        write_shard_files(&dir, "p01", json!({"laws": 1, "faults": 2}), base_cov(1, 1));
        assert!(merge_ordin_summaries(&dir, &["p00".into(), "p01".into()]).is_err());

        // law_articles 같은 id 다른 조문 수
        write_shard_files(&dir, "p00", json!({"laws": 1, "law_articles": {"L1": 5}}), base_cov(1, 1));
        write_shard_files(&dir, "p01", json!({"laws": 1, "law_articles": {"L1": 7}}), base_cov(1, 1));
        assert!(merge_ordin_summaries(&dir, &["p00".into(), "p01".into()]).is_err());
        // 같은 값이면 통과
        write_shard_files(&dir, "p01", json!({"laws": 1, "law_articles": {"L1": 5}}), base_cov(1, 1));
        merge_ordin_summaries(&dir, &["p00".into(), "p01".into()]).unwrap();

        // i64 덧셈 오버플로는 패닉·랩 없이 오류
        write_shard_files(&dir, "p00", json!({"laws": 1, "roundtrip_checked": i64::MAX}), base_cov(1, 1));
        write_shard_files(&dir, "p01", json!({"laws": 1, "roundtrip_checked": 1}), base_cov(1, 1));
        assert!(merge_ordin_summaries(&dir, &["p00".into(), "p01".into()]).is_err());

        // treaties_contiguous 는 최대값, cites 는 합산
        write_shard_files(
            &dir,
            "p00",
            json!({"laws": 1, "treaties": {"treaties": 10, "treaties_with_articles": 5, "treaties_contiguous": 4, "cites": 3}}),
            base_cov(1, 1),
        );
        write_shard_files(
            &dir,
            "p01",
            json!({"laws": 1, "treaties": {"treaties": 10, "treaties_with_articles": 5, "treaties_contiguous": 3, "cites": 2}}),
            base_cov(1, 1),
        );
        merge_ordin_summaries(&dir, &["p00".into(), "p01".into()]).unwrap();
        let ms = read_json(&dir.join("summary.json")).unwrap();
        assert_eq!(ms["treaties"]["treaties"], 10);
        assert_eq!(ms["treaties"]["treaties_with_articles"], 5);
        assert_eq!(ms["treaties"]["treaties_contiguous"], 4);
        assert_eq!(ms["treaties"]["cites"], 5);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn future_articles_counted_only_for_non_context_laws() {
        let make = || {
            json!({
                "context": true,
                "articles": [
                    {"effective": "20270101"},
                    {"effective": "20260101"},
                    {"effective": "20270201"}
                ]
            })
        };
        let mut ctx_law = make();
        assert_eq!(count_future_articles(&mut ctx_law, "20260601", true), 0);
        assert_eq!(ctx_law["articles"][0]["future"], json!(true), "표시 자체는 문맥에도 남는다");
        let mut own = make();
        own["context"] = json!(false);
        assert_eq!(count_future_articles(&mut own, "20260601", false), 2);
        assert_eq!(count_future_articles(&mut own, "", false), 0);
    }

    #[test]
    fn load_files_sha_verifies_size_and_mtime_metadata() {
        let dir = mk_temp_dir("files_sha_meta");
        let xml = dir.join("law.xml");
        fs::write(&xml, b"<law/>").unwrap();
        let md = fs::metadata(&xml).unwrap();
        let mt = md.modified().unwrap().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos() as u64;
        let good_hash = "a".repeat(64);
        let xml_key = xml.to_string_lossy().into_owned();
        let meta = file_meta_guard(&xml_key).unwrap();
        assert!(meta.ctime_ns > 0 && meta.ino > 0);
        #[cfg(any(unix, windows))]
        assert!(meta.dev > 0);
        let st = dir.join("state.json");
        fs::write(
            &st,
            json!({
                "files_sha256": { xml_key.clone(): good_hash.clone() },
                "files_meta": { xml_key.clone(): {"size": md.len(), "mtime_ns": mt, "ctime_ns": meta.ctime_ns, "ino": meta.ino, "dev": meta.dev} }
            })
            .to_string(),
        )
        .unwrap();
        let wanted = vec![xml_key.clone()];
        let got = load_files_sha(&st.to_string_lossy(), &wanted).unwrap();
        assert_eq!(got.get(&wanted[0]), Some(&good_hash));

        // 크기가 달라지면 표의 해시를 쓰지 않는다(같은 mtime 이어도).
        fs::write(&xml, b"<law>changed</law>").unwrap();
        File::options().write(true).open(&xml).unwrap().set_modified(md.modified().unwrap()).unwrap();
        assert!(load_files_sha(&st.to_string_lossy(), &wanted).is_none(), "크기 불일치 해시는 버려야 함");

        // mtime 이 달라지면(같은 크기여도) 표의 해시를 쓰지 않는다.
        fs::write(&xml, b"<law/>").unwrap();
        let md2 = fs::metadata(&xml).unwrap();
        assert_eq!(md2.len(), md.len());
        let st2 = dir.join("state2.json");
        let other_mt = mt.saturating_add(1_000_000_000);
        fs::write(
            &st2,
            json!({
                "files_sha256": { xml.to_string_lossy().into_owned(): good_hash.clone() },
                "files_meta": { xml.to_string_lossy().into_owned(): {"size": md2.len(), "mtime_ns": other_mt} }
            })
            .to_string(),
        )
        .unwrap();
        assert!(load_files_sha(&st2.to_string_lossy(), &wanted).is_none(), "mtime 불일치 해시는 버려야 함");

        // 손상된 files_meta 꼴은 침묵 무시하지 않고 대조표를 쓰지 않는다.
        let st3 = dir.join("state3.json");
        fs::write(
            &st3,
            json!({
                "files_sha256": { xml.to_string_lossy().into_owned(): good_hash.clone() },
                "files_meta": { xml.to_string_lossy().into_owned(): "bad" }
            })
            .to_string(),
        )
        .unwrap();
        assert!(load_files_sha(&st3.to_string_lossy(), &wanted).is_none());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn full_rejects_comma_in_store_and_nts_prec_paths() {
        let dir = mk_temp_dir("full_comma");
        let snap = dir.join("snap");
        let out = dir.join("out");
        assert_eq!(
            run_full(&[
                "--snap".into(),
                snap.to_string_lossy().into(),
                "--out".into(),
                out.to_string_lossy().into(),
                "--store".into(),
                "a,b".into()
            ]),
            2
        );
        assert_eq!(
            run_full(&[
                "--snap".into(),
                snap.to_string_lossy().into(),
                "--out".into(),
                out.to_string_lossy().into(),
                "--nts-prec".into(),
                "p,q".into()
            ]),
            2
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn failed_full_invalidates_successful_sibling_state_files() {
        let out = mk_temp_dir("sibling_states");
        for rel in ["law", "ordin", "ordin/p00", "prec", "prec/p00", "ordin/_shards"] {
            let d = out.join(rel);
            fs::create_dir_all(&d).unwrap();
            fs::write(d.join("state.json"), b"{}").unwrap();
        }
        assert_eq!(sibling_state_dir(&out, "lake_law"), None);
        assert_eq!(sibling_state_dir(&out, "ordin_merge"), None);
        assert_eq!(sibling_state_dir(&out, "ord_deleg"), None);
        assert_eq!(sibling_state_dir(&out, "ordin_p00"), Some(out.join("ordin").join("p00")));
        assert_eq!(sibling_state_dir(&out, "prec_p01"), Some(out.join("prec").join("p01")));
        assert_eq!(sibling_state_dir(&out, "prec"), Some(out.join("prec")));
        let steps = vec![
            json!({"name": "law", "rc": 0}),
            json!({"name": "ordin", "rc": 1}),
            json!({"name": "ordin_p00", "rc": 0}),
            json!({"name": "prec", "rc": 0}),
            json!({"name": "prec_p00", "rc": 0}),
            json!({"name": "lake_law", "rc": 0}),
            json!({"name": "ordin_merge", "rc": 1}),
        ];
        let cache = out.join("_cache");
        for sub in ["law", "ordin", "ordin/p00", "docs/prec", "docs/prec/p00"] {
            let d = cache.join(sub);
            fs::create_dir_all(&d).unwrap();
            fs::write(d.join("state.json"), b"{}").unwrap();
        }
        assert_eq!(sibling_cache_state_dir(&cache, "lake_law"), None);
        assert_eq!(sibling_cache_state_dir(&cache, "ordin_merge"), None);
        assert_eq!(sibling_cache_state_dir(&cache, "law"), Some(cache.join("law")));
        assert_eq!(sibling_cache_state_dir(&cache, "ordin_p00"), Some(cache.join("ordin").join("p00")));
        assert_eq!(sibling_cache_state_dir(&cache, "prec"), Some(cache.join("docs").join("prec")));
        assert_eq!(sibling_cache_state_dir(&cache, "prec_p01"), Some(cache.join("docs").join("prec").join("p01")));
        let errs = invalidate_sibling_states(&out, Some(&cache), &steps);
        assert!(errs.is_empty(), "{errs:?}");
        assert!(!out.join("law/state.json").exists());
        assert!(!out.join("ordin/p00/state.json").exists());
        assert!(!out.join("prec/state.json").exists());
        assert!(!out.join("prec/p00/state.json").exists());
        assert!(out.join("ordin/state.json").exists(), "실패한 단계의 state 는 건드리지 않는다");
        assert!(!cache.join("law/state.json").exists(), "캐시 사본도 무효화해야 한다");
        assert!(!cache.join("ordin/p00/state.json").exists(), "샤드 캐시 사본도 무효화해야 한다");
        assert!(!cache.join("docs/prec/state.json").exists(), "문서 캐시 사본도 무효화해야 한다");
        assert!(!cache.join("docs/prec/p00/state.json").exists(), "문서 샤드 캐시 사본도 무효화해야 한다");
        assert!(cache.join("ordin/state.json").exists(), "실패한 단계의 캐시 state 는 건드리지 않는다");
        let _ = fs::remove_dir_all(&out);
    }

    #[test]
    fn buildsig_hash_stream_boundary_and_case_and_links() {
        use super::buildsig;
        let base = mk_temp_dir("buildsig_hash");
        let d1 = base.join("d1");
        let d2 = base.join("d2");
        fs::create_dir_all(&d1).unwrap();
        fs::create_dir_all(&d2).unwrap();
        // 옛 스트림에서는 a.rs="x\nb.rs\0y" 가 a.rs/b.rs 두 파일과 같은 해시가 됐다.
        fs::write(d1.join("a.rs"), b"x").unwrap();
        fs::write(d1.join("b.rs"), b"y").unwrap();
        fs::write(d2.join("a.rs"), b"x\nb.rs\0y").unwrap();
        let h1 = buildsig::hash_files(&d1, &[d1.join("a.rs"), d1.join("b.rs")]).unwrap();
        let h2 = buildsig::hash_files(&d2, &[d2.join("a.rs")]).unwrap();
        assert_ne!(h1, h2, "파일 집합 경계가 겹치면 안 됨");
        // 같은 파일 집합은 순서가 달라도 같은 해시
        let h1b = buildsig::hash_files(&d1, &[d1.join("b.rs"), d1.join("a.rs")]).unwrap();
        assert_eq!(h1, h1b);

        // 확장자 대소문자·링크 순환·별칭 중복
        let src = base.join("src");
        fs::create_dir_all(src.join("sub")).unwrap();
        fs::write(src.join("A.RS"), b"1").unwrap();
        fs::write(src.join("B.Lean"), b"2").unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&src, src.join("sub").join("loop")).unwrap();
            std::os::unix::fs::symlink(src.join("A.RS"), src.join("alias.rs")).unwrap();
        }
        let got = buildsig::collect_files(&src, Some("rs"), &[]).unwrap();
        assert_eq!(got.files.len(), 1, "대소문자 확장자 포함·별칭 중복 제거: {:?}", got.files);
        assert_eq!(got.files[0].file_name().unwrap(), "A.RS");
        assert!(got.dirs.len() >= 2, "디렉터리 감시 목록이 있어야 함");
        #[cfg(unix)]
        {
            // 깨진 링크는 침묵 제외하지 않고 오류
            std::os::unix::fs::symlink(base.join("missing.rs"), src.join("broken.rs")).unwrap();
            assert!(buildsig::collect_files(&src, Some("rs"), &[]).is_err());
        }
        let _ = fs::remove_dir_all(&base);

        // 개행 파일명은 cargo 지시문으로 내보내지 않는다.
        #[cfg(unix)]
        {
            let b2 = mk_temp_dir("buildsig_newline");
            fs::create_dir_all(&b2).unwrap();
            fs::write(b2.join("bad\ncargo:rustc-env=X=1.rs"), b"x").unwrap();
            assert!(buildsig::collect_files(&b2, None, &[]).is_err());
            assert!(buildsig::rerun_line(Path::new("a\nb")).is_err());
            let _ = fs::remove_dir_all(&b2);
        }
    }

    #[test]
    fn buildsig_lean_pipeline_scope_excludes_examples_and_includes_root() {
        use super::buildsig;
        let repo = mk_temp_dir("buildsig_lean");
        fs::create_dir_all(repo.join("lean/KLawC/Examples")).unwrap();
        for rel in ["KLawC.lean", "lakefile.toml", "lean-toolchain", "KLawC/Core.lean", "KLawC/Examples/Ex.lean"] {
            fs::write(repo.join("lean").join(rel), b"x").unwrap();
        }
        let got = buildsig::collect_lean_pipeline(&repo).unwrap();
        let names: Vec<String> = got
            .files
            .iter()
            .map(|p| p.strip_prefix(&repo).unwrap().to_string_lossy().replace('\\', "/"))
            .collect();
        assert!(names.contains(&"lean/KLawC.lean".to_string()));
        assert!(names.contains(&"lean/lakefile.toml".to_string()));
        assert!(names.contains(&"lean/lean-toolchain".to_string()));
        assert!(names.contains(&"lean/KLawC/Core.lean".to_string()));
        assert!(!names.iter().any(|n| n.contains("Examples")), "예제 변경은 파이프라인 캐시를 무효화하지 않는다: {names:?}");
        let h1 = buildsig::hash_files(&repo, &got.files).unwrap();
        fs::write(repo.join("lean/KLawC.lean"), b"import KLawC.Core\n").unwrap();
        let got2 = buildsig::collect_lean_pipeline(&repo).unwrap();
        let h2 = buildsig::hash_files(&repo, &got2.files).unwrap();
        assert_ne!(h1, h2, "루트 KLawC.lean 변경이 파이프라인 서명에 반영돼야 함");
        let _ = fs::remove_dir_all(&repo);
    }

    #[test]
    fn merge_shards_rejects_contradictory_skip_counts_and_stale_exact_flag() {
        let dir = mk_temp_dir("merge_skip_contra");
        // 음성: 개수가 목록보다 작으면 조용히 보정하지 않고 오류다.
        write_shard_files(
            &dir,
            "p00",
            json!({"laws": 1, "parse_failed": ["a.xml", "b.xml"], "parse_failed_count": 1}),
            base_cov(1, 1),
        );
        write_shard_files(&dir, "p01", json!({"laws": 1}), base_cov(1, 1));
        assert!(merge_ordin_summaries(&dir, &["p00".into(), "p01".into()]).is_err());

        // 음성: 한 샤드 목록 안의 중복 항목도 오류다.
        write_shard_files(
            &dir,
            "p00",
            json!({"laws": 1, "parse_failed": ["a.xml", "a.xml"], "parse_failed_count": 2}),
            base_cov(1, 1),
        );
        assert!(merge_ordin_summaries(&dir, &["p00".into(), "p01".into()]).is_err());

        // 음성: count_exact 만 있고 목록·개수가 없으면 오류다.
        write_shard_files(
            &dir,
            "p00",
            json!({"laws": 1, "parse_failed_count_exact": false}),
            base_cov(1, 1),
        );
        assert!(merge_ordin_summaries(&dir, &["p00".into(), "p01".into()]).is_err());

        // 양성: 첫 샤드의 낡은 count_exact=false 는 exact 병합에서 제거된다.
        // 샤드별 표시가 서로 달라도(false vs true) generic 불리언 충돌로 죽지 않는다.
        write_shard_files(
            &dir,
            "p00",
            json!({"laws": 1, "parse_failed": ["a.xml"], "parse_failed_count": 1, "parse_failed_count_exact": false}),
            base_cov(1, 1),
        );
        write_shard_files(
            &dir,
            "p01",
            json!({"laws": 1, "parse_failed": ["b.xml"], "parse_failed_count": 1, "parse_failed_count_exact": true}),
            base_cov(1, 1),
        );
        merge_ordin_summaries(&dir, &["p00".into(), "p01".into()]).unwrap();
        let ms = read_json(&dir.join("summary.json")).unwrap();
        assert_eq!(ms["parse_failed_count"], 2);
        assert!(ms.get("parse_failed_count_exact").is_none(), "낡은 절단 표시가 남으면 안 됨: {ms}");

        // 개수 없이 상한까지 실린 목록은 정확하다고 표시하지 않는다.
        let big: Vec<Value> = (0..200).map(|i| json!(format!("f{i}.xml"))).collect();
        write_shard_files(&dir, "p00", json!({"laws": 1, "parse_failed": big}), base_cov(1, 1));
        write_shard_files(&dir, "p01", json!({"laws": 1}), base_cov(1, 1));
        merge_ordin_summaries(&dir, &["p00".into(), "p01".into()]).unwrap();
        let ms = read_json(&dir.join("summary.json")).unwrap();
        assert_eq!(ms["parse_failed_count_exact"], json!(false));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn merge_shards_rejects_negative_huge_and_unvalidated_first_shard_fields() {
        let dir = mk_temp_dir("merge_numeric_bounds");
        // 음성: generic 필드 음수 합산
        write_shard_files(&dir, "p00", json!({"laws": 1, "custom_count": -1}), base_cov(1, 1));
        write_shard_files(&dir, "p01", json!({"laws": 1, "custom_count": 5}), base_cov(1, 1));
        assert!(merge_ordin_summaries(&dir, &["p00".into(), "p01".into()]).is_err());

        // 음성: i64 초과 u64 쌍의 f64 합산 정밀도 손실
        let huge = (i64::MAX as u64) + 1;
        write_shard_files(&dir, "p00", json!({"laws": 1, "custom_count": huge}), base_cov(1, 1));
        write_shard_files(&dir, "p01", json!({"laws": 1, "custom_count": huge}), base_cov(1, 1));
        assert!(merge_ordin_summaries(&dir, &["p00".into(), "p01".into()]).is_err());

        // 음성: 첫 샤드에만 있는 음수 필드도 검증 없이 넘어가지 않는다.
        write_shard_files(&dir, "p00", json!({"laws": 1, "only_first": -3}), base_cov(1, 1));
        write_shard_files(&dir, "p01", json!({"laws": 1}), base_cov(1, 1));
        assert!(merge_ordin_summaries(&dir, &["p00".into(), "p01".into()]).is_err());

        // 음성: 단일 샤드 병합도 같은 검사를 받는다.
        write_shard_files(&dir, "p00", json!({"laws": -1}), base_cov(1, 1));
        assert!(merge_ordin_summaries(&dir, &["p00".into()]).is_err());
        write_shard_files(&dir, "p00", json!({"laws": 1, "faults": {"A/x": -1}}), base_cov(1, 1));
        assert!(merge_ordin_summaries(&dir, &["p00".into()]).is_err());

        // 양성: 단일 샤드 정상 입력은 그대로 병합된다.
        write_shard_files(&dir, "p00", json!({"laws": 2, "refs": 3}), base_cov(2, 1));
        merge_ordin_summaries(&dir, &["p00".into()]).unwrap();
        let ms = read_json(&dir.join("summary.json")).unwrap();
        assert_eq!(ms["refs"], 3);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn merge_shards_requires_version_fields_in_every_coverage() {
        let dir = mk_temp_dir("merge_version_required");
        for field in ["grammar_version", "np_layer", "conflict_group_schema"] {
            let mut c0 = base_cov(1, 1);
            let mut c1 = base_cov(1, 1);
            c0.as_object_mut().unwrap().remove(field);
            c1.as_object_mut().unwrap().remove(field);
            write_shard_files(&dir, "p00", json!({"laws": 1}), c0);
            write_shard_files(&dir, "p01", json!({"laws": 1}), c1);
            assert!(
                merge_ordin_summaries(&dir, &["p00".into(), "p01".into()]).is_err(),
                "전 샤드에 {field} 가 없으면 통과하면 안 됨"
            );
        }
        // 양성: 전 샤드에 있으면 병합된다.
        write_shard_files(&dir, "p00", json!({"laws": 1}), base_cov(1, 1));
        write_shard_files(&dir, "p01", json!({"laws": 1}), base_cov(1, 1));
        merge_ordin_summaries(&dir, &["p00".into(), "p01".into()]).unwrap();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn merge_shards_handles_p100_and_realistic_producer_shapes() {
        // 샤드 101개(p00..p100): 이름 생성·정리·형제 state 매핑이 세 자리에서도 동작한다.
        let dir = mk_temp_dir("merge_p100");
        let mut names: Vec<String> = Vec::new();
        for i in 0..=100usize {
            let name = format!("p{i:02}");
            write_shard_files(
                &dir,
                &name,
                json!({"laws": 101, "law_articles": {format!("L{i}"): 1}, "refs": 1}),
                base_cov(1, 1),
            );
            names.push(name);
        }
        merge_ordin_summaries(&dir, &names).unwrap();
        let ms = read_json(&dir.join("summary.json")).unwrap();
        assert_eq!(ms["shards"].as_array().unwrap().len(), 101);
        assert_eq!(ms["shards"][100], json!("p100"));
        assert_eq!(ms["refs"], 101);
        assert_eq!(ms["law_articles"].as_object().unwrap().len(), 101);
        let mc = read_json(&dir.join("coverage.json")).unwrap();
        assert_eq!(mc["units"], 101);
        assert_eq!(
            sibling_state_dir(&dir, "ordin_p100"),
            Some(dir.join("ordin").join("p100"))
        );
        assert_eq!(
            sibling_cache_state_dir(&dir, "prec_p100"),
            Some(dir.join("docs").join("prec").join("p100"))
        );
        assert!(is_shard_dir_name("p100"));
        let _ = fs::remove_dir_all(&dir);

        // 실형상: 생산자(summary 단계·coverage 삽입 칸)가 쓰는 필드를 전부 실은 샤드 쌍.
        let dir = mk_temp_dir("merge_realistic");
        let summary = |law: &str, refs: i64| {
            json!({
                "laws": 12, "context_laws": 10,
                "parse_failed": [], "parse_failed_count": 0,
                "duplicate_skipped": [], "duplicate_skipped_count": 0,
                "superseded_skipped": [], "superseded_skipped_count": 0,
                "refs": refs, "future_articles_skipped": 1,
                "expiry": {"targets": 2, "unmarked": 1, "skipped": {"no_date": 1}},
                "law_articles": {law: 4},
                "roundtrip_checked": 2, "roundtrip_ok": 2,
                "refs_ok": refs - 1,
                "faults": {"A/x": 1},
                "refs_external": 1, "refs_fault": 0, "refs_unverifiable": 0,
                "refs_ambig": 0, "junyong": 1, "check_faults": 0,
                "detc_seen": 0, "detc_faults": 0, "detc_unreadable": 0, "detc_skipped": 0,
                "deleg": {"edges": 1},
                "treaty_faults": 0, "faults_total": 1,
                "treaties": {"treaties": 3, "treaties_with_articles": 2, "treaties_contiguous": 2, "cites": 1},
                "junyong_edges": 1
            })
        };
        let coverage = |units: i64, parsed: i64| {
            json!({
                "grammar_version": "v1", "np_layer": true, "conflict_group_schema": 2,
                "units": units, "parsed": parsed,
                "coverage": parsed as f64 / units as f64, "coverage_defined": true,
                "by_unit": {"clause": {"ok": parsed, "fail": units - parsed, "rate": parsed as f64 / units as f64}},
                "by_level": {"law": {"ok": parsed, "fail": units - parsed, "rate": parsed as f64 / units as f64}},
                "next_grammar_work": {"unknown_predicate_tails": [["tail", 2]]},
                "examples": {"k": ["e1"]},
                "law_errors": {},
                "conflicts": 1, "resolved": 1, "abstained": 0,
                "quantity_conflicts": 0, "definition_conflicts": 0, "farkas_conflicts": 0,
                "typing_candidates": 1, "penalty_targets": 1,
                "conflict_groups": 1, "group_size": {"max": 2}, "capped_pairs": 0
            })
        };
        write_shard_files(&dir, "p00", summary("L1", 5), coverage(10, 8));
        write_shard_files(&dir, "p01", summary("L2", 7), coverage(10, 6));
        merge_ordin_summaries(&dir, &["p00".into(), "p01".into()]).unwrap();
        let ms = read_json(&dir.join("summary.json")).unwrap();
        assert_eq!(ms["refs"], 12);
        assert_eq!(ms["refs_ok"], 10);
        assert_eq!(ms["expiry"]["targets"], 4);
        assert_eq!(ms["expiry"]["skipped"]["no_date"], 2);
        assert_eq!(ms["faults"]["A/x"], 2);
        assert_eq!(ms["treaties"]["treaties"], 3, "같은 조약 집합은 최대값");
        assert_eq!(ms["treaties"]["cites"], 2, "cites 는 합산");
        assert_eq!(ms["deleg"]["edges"], 2);
        let mc = read_json(&dir.join("coverage.json")).unwrap();
        assert_eq!(mc["units"], 20);
        assert_eq!(mc["parsed"], 14);
        assert_eq!(mc["conflicts"], 2);
        assert_eq!(mc["group_size"]["max"], 4);
        assert!((mc["coverage"].as_f64().unwrap() - 0.7).abs() < 1e-6);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn files_meta_snapshot_is_taken_before_hashing_not_at_state_write() {
        let dir = mk_temp_dir("files_meta_snapshot");
        let xml = dir.join("law.xml");
        fs::write(&xml, b"<law/>").unwrap();
        let key = xml.to_string_lossy().into_owned();
        let snapshot = sample_files_meta([key.clone()].iter());
        let guard_before = snapshot[&key];

        // 빌드 중 파일이 바뀌어도 state 에 쓸 메타(size·mtime·ctime·ino 전 축)는 스냅샷 값이어야 한다.
        // 새 메타에 옛 해시가 붙으면 다음 실행이 낡은 해시를 재사용한다.
        fs::write(&xml, b"<law>changed during build</law>").unwrap();
        let mut sha_map = IndexMap::new();
        sha_map.insert(key.clone(), "a".repeat(64));
        sha_map.insert("missing.xml".to_string(), "b".repeat(64));
        let rows = files_meta_rows(&sha_map, &snapshot);
        assert_eq!(rows.len(), 1, "스냅샷에 없는 파일은 메타를 지어내지 않는다");
        assert_eq!(rows[0].1, guard_before);
        assert_ne!(rows[0].1.size, fs::metadata(&xml).unwrap().len());
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn buildsig_git_info_tracks_ref_dirty_and_rejects_parent_repo() {
        use super::buildsig;
        let repo = mk_temp_dir("buildsig_git");
        let run = |args: &[&str]| {
            std::process::Command::new("git")
                .args(args)
                .current_dir(&repo)
                .output()
                .unwrap()
        };
        assert!(run(&["init", "-q"]).status.success());
        let _ = run(&["config", "user.email", "t@example.invalid"]);
        let _ = run(&["config", "user.name", "t"]);
        fs::write(repo.join("f.txt"), b"1").unwrap();
        let _ = run(&["add", "f.txt"]);
        assert!(run(&["commit", "-q", "-m", "one"]).status.success());
        let g1 = buildsig::git_info(&repo);
        assert!(!g1.head.starts_with("unknown"), "{}", g1.head);
        // dirty 서명은 트리 전체를 해시하므로 추적 파일이 감시 목록에 있어야
        // 감시 경로 밖 파일만 바뀌어도 build.rs 가 다시 돈다.
        assert!(g1.watch.contains(&repo.join("f.txt")), "{:?}", g1.watch);
        assert!(!g1.head.contains("-dirty"), "{}", g1.head);
        assert!(g1.watch.iter().any(|p| p.ends_with("HEAD")), "{:?}", g1.watch);
        // 브랜치 ref(또는 packed-refs) 감시
        assert!(
            g1.watch.iter().any(|p| p.to_string_lossy().contains("refs/heads") || p.ends_with("packed-refs")),
            "브랜치 ref 감시가 있어야 함: {:?}",
            g1.watch
        );
        // 하위 폴더 추적 파일도 감시하고, 미추적 파일은 감시하지 않는다.
        fs::create_dir_all(repo.join("sub")).unwrap();
        fs::write(repo.join("sub/g.txt"), b"g").unwrap();
        fs::write(repo.join("untracked.txt"), b"u").unwrap();
        let _ = run(&["add", "sub/g.txt"]);
        assert!(run(&["commit", "-q", "-m", "add sub"]).status.success());
        let g1b = buildsig::git_info(&repo);
        assert!(g1b.watch.contains(&repo.join("sub/g.txt")), "{:?}", g1b.watch);
        assert!(!g1b.watch.contains(&repo.join("untracked.txt")), "{:?}", g1b.watch);
        // 미커밋 변경은 -dirty 로 드러난다.
        fs::write(repo.join("f.txt"), b"2").unwrap();
        let g2 = buildsig::git_info(&repo);
        assert!(g2.head.starts_with(&g1b.head) && g2.head.contains("-dirty"), "{}", g2.head);
        // 커밋만 쌓여도 서명이 바뀐다.
        let _ = run(&["add", "f.txt"]);
        assert!(run(&["commit", "-q", "-m", "two"]).status.success());
        let g3 = buildsig::git_info(&repo);
        assert_ne!(g3.head, g1.head);
        // 하위 폴더를 저장소 루트로 주면 상위 저장소 HEAD 를 집지 않는다.
        let sub = repo.join("sub");
        fs::create_dir_all(&sub).unwrap();
        let gs = buildsig::git_info(&sub);
        assert_eq!(gs.head, "unknown");
        assert!(!gs.warnings.is_empty());
        let _ = fs::remove_dir_all(&repo);
    }

    #[test]
    fn issue_856_mods_and_emit_output_contracts_are_strict() {
        // mods_array/push_mods: 배열이 아닌 mods 를 빈 목록으로 접지 않는다 (#856).
        assert_eq!(
            mods_array(&json!(["A", "B"]), "t").unwrap(),
            vec!["A".to_string(), "B".to_string()]
        );
        assert!(mods_array(&json!({}), "t").is_err());
        assert!(mods_array(&Value::Null, "t").is_err());
        assert!(mods_array(&json!(["A", 1]), "t").is_err());
        let mut dst = Vec::new();
        assert!(push_mods(&mut dst, &json!({"mods": []}), "t").is_err(), "비배열 mods 를 빈 목록으로 접으면 안 된다");
        assert!(dst.is_empty());
        push_mods(&mut dst, &json!(["KLawC.X"]), "t").unwrap();
        assert_eq!(dst, vec![json!("KLawC.X")]);

        // klaw-emit penalty 모듈 유무와 벌칙 행 수 대조
        assert_eq!(parse_emit_penalty_mods(&json!(["KLawC.PenaltyTargets"]), 2).unwrap().len(), 1);
        assert!(parse_emit_penalty_mods(&json!(["KLawC.PenaltyTargets"]), 0).is_err(), "0행인데 모듈이 있으면 오류");
        assert!(parse_emit_penalty_mods(&json!([]), 2).is_err(), "행이 있는데 모듈이 없으면 오류");
        assert!(parse_emit_penalty_mods(&json!([]), 0).unwrap().is_empty());
        assert!(parse_emit_penalty_mods(&json!({"mods": []}), 0).is_err());

        // klaw-emit checks 표준 출력: 칸 누락·타입 오류·사유 합 불일치·certs 줄 수 불일치를 거부한다.
        let good = json!({
            "mods": ["KLawC.Checks.T0000"], "certs_ok": 2, "certs_skipped": 1,
            "certs_over_cap": 1, "certs_convert_failed": 0, "certs_sat": 0, "res_skipped": 3
        });
        let (mods, c) = parse_emit_checks_out(&good, 3).unwrap();
        assert_eq!(mods, vec!["KLawC.Checks.T0000".to_string()]);
        assert_eq!((c.verified, c.skipped, c.res_skipped), (2, 1, 3));
        assert!(parse_emit_checks_out(&good, 2).is_err(), "certs.jsonl 행 수와 인증서 합이 다르면 오류");
        for k in [
            "mods",
            "certs_ok",
            "certs_skipped",
            "certs_over_cap",
            "certs_convert_failed",
            "certs_sat",
            "res_skipped",
        ] {
            let mut b = good.clone();
            b.as_object_mut().unwrap().remove(k);
            assert!(parse_emit_checks_out(&b, 3).is_err(), "{k} 누락을 0 으로 접으면 안 된다");
        }
        for k in [
            "certs_ok",
            "certs_skipped",
            "certs_over_cap",
            "certs_convert_failed",
            "certs_sat",
            "res_skipped",
        ] {
            let mut b = good.clone();
            b[k] = json!("1");
            assert!(parse_emit_checks_out(&b, 3).is_err(), "{k} 문자열은 오류여야 한다");
        }
        let mut b = good.clone();
        b["certs_skipped"] = json!(2);
        assert!(parse_emit_checks_out(&b, 4).is_err(), "건너뜀 != 상한 초과 + 변환 실패 는 오류");
        let mut b = good.clone();
        b["certs_sat"] = json!(1);
        assert!(parse_emit_checks_out(&b, 3).is_err(), "성공 반환인데 SAT 는 0 이어야 한다");
        // 건수 합산 오버플로는 패닉 없이 오류로 끝낸다 (#856).
        let mut b = good.clone();
        b["certs_ok"] = json!(i64::MAX);
        b["certs_skipped"] = json!(1);
        b["certs_over_cap"] = json!(1);
        b["certs_convert_failed"] = json!(0);
        assert!(parse_emit_checks_out(&b, 0).is_err(), "certs_ok+certs_skipped 오버플로는 오류");
        let mut b = good.clone();
        b["certs_over_cap"] = json!(i64::MAX);
        b["certs_convert_failed"] = json!(1);
        assert!(parse_emit_checks_out(&b, 0).is_err(), "certs_over_cap+certs_convert_failed 오버플로는 오류");
        assert!(parse_emit_checks_out(&json!([]), 3).is_err());

        // klaw-emit shards: 배열 아님·개수·이름 불일치를 거부한다.
        let mods = vec![json!("KLawC.Core"), json!("KLawC.Theories"), json!("KLawC.Laws.B000")];
        assert_eq!(
            parse_shards_out(&json!(["KLawC.Shards.S000"]), &mods).unwrap(),
            vec!["KLawC.Shards.S000".to_string()]
        );
        assert!(parse_shards_out(&json!(0), &mods).is_err(), "비배열을 0개로 접으면 안 된다");
        assert!(parse_shards_out(&json!({}), &mods).is_err());
        assert!(parse_shards_out(&json!([]), &mods).is_err(), "샤드 1개가 빠지면 오류");
        assert!(parse_shards_out(&json!(["KLawC.Shards.S001"]), &mods).is_err(), "샤드 이름이 다르면 오류");
        assert!(parse_shards_out(&json!([1]), &mods).is_err());
        let core_only = vec![json!("KLawC.Core"), json!("KLawC.Theories")];
        assert!(parse_shards_out(&json!([]), &core_only).unwrap().is_empty());
        // 400개를 넘기면 샤드가 둘이다.
        let mut many = vec![json!("KLawC.Core"), json!("KLawC.Theories")];
        many.extend((0..401).map(|i| json!(format!("KLawC.Laws.B{i:03}"))));
        assert_eq!(
            parse_shards_out(&json!(["KLawC.Shards.S000", "KLawC.Shards.S001"]), &many).unwrap().len(),
            2
        );
        assert!(parse_shards_out(&json!(["KLawC.Shards.S000"]), &many).is_err());
    }

    #[test]
    fn issue_856_check_stats_missing_or_mistyped_fields_are_errors() {
        let good = json!({
            "conflicts": 2, "resolved": 1, "abstained": 0, "certs": 1,
            "quantity_conflicts": 0, "definition_conflicts": 1, "farkas_conflicts": 0,
            "conflict_groups": 1, "conflict_counts": {"A/x": 2},
            "group_size": {"2": 1}, "sig_pairs": 4, "capped_pairs": 0,
            "qual_order_ambiguous": 0, "max_group": 2
        });
        let st = validate_check_stats(&good).unwrap();
        assert_eq!((st.conflicts, st.capped_pairs, st.max_group, st.sig_pairs), (2, 0, 2, 4));
        assert_eq!(st.group_size, vec![(2, 1)]);
        assert_eq!(st.qual_order_ambiguous, 0);
        for k in [
            "conflicts",
            "resolved",
            "abstained",
            "certs",
            "quantity_conflicts",
            "definition_conflicts",
            "farkas_conflicts",
            "conflict_groups",
            "capped_pairs",
            "sig_pairs",
            "max_group",
            "conflict_counts",
            "group_size",
            "qual_order_ambiguous",
        ] {
            let mut b = good.clone();
            b.as_object_mut().unwrap().remove(k);
            assert!(validate_check_stats(&b).is_err(), "check_stats.json {k} 누락은 오류여야 한다");
        }
        for k in ["conflicts", "resolved", "certs", "sig_pairs", "max_group"] {
            let mut b = good.clone();
            b[k] = json!("1");
            assert!(validate_check_stats(&b).is_err(), "{k} 문자열은 오류여야 한다");
            let mut b = good.clone();
            b[k] = json!(-1);
            assert!(validate_check_stats(&b).is_err(), "{k} 음수는 오류여야 한다");
        }
        // 문자열 "false" 를 참으로 읽지 않는다 (#856).
        let mut b = good.clone();
        b["qual_order_ambiguous"] = json!("false");
        assert!(validate_check_stats(&b).is_err(), "qual_order_ambiguous 문자열은 오류여야 한다");
        let mut b = good.clone();
        b["qual_order_ambiguous"] = json!(true);
        assert_eq!(validate_check_stats(&b).unwrap().qual_order_ambiguous, 1);
        let mut b = good.clone();
        b["group_size"] = json!({"x": 1});
        assert!(validate_check_stats(&b).is_err(), "group_size 숫자 아닌 키는 0 에 합치지 않고 오류");
        let mut b = good.clone();
        b["group_size"] = json!({"2": "1"});
        assert!(validate_check_stats(&b).is_err());
        // 숫자 키 오름차순 정렬 복원과 같은 숫자값 중복 키 거부 (#856).
        let mut b = good.clone();
        b["group_size"] = json!({"10": 1, "2": 3});
        assert_eq!(validate_check_stats(&b).unwrap().group_size, vec![(2, 3), (10, 1)]);
        let mut b = good.clone();
        b["group_size"] = json!({"2": 1, "02": 1});
        assert!(validate_check_stats(&b).is_err(), "같은 숫자값을 가리키는 중복 키는 오류여야 한다");
        let mut b = good.clone();
        b["conflict_counts"] = json!({"A/x": "2"});
        assert!(validate_check_stats(&b).is_err());
        let mut b = good.clone();
        b["conflict_counts"] = json!([]);
        assert!(validate_check_stats(&b).is_err());
    }

    #[test]
    fn issue_856_stage_shards_coverage_missing_is_error_except_no_sem() {
        let dir = mk_temp_dir("856_shards_cov");
        // --no-sem 빌드는 coverage.json 이 없는 것이 정상이다.
        record_shards_mods(&dir, true, 2).unwrap();
        assert!(!dir.join("coverage.json").exists());
        // sem 빌드에서 coverage.json 이 없으면 조용히 건너뛰지 않고 오류다 (#856).
        assert!(record_shards_mods(&dir, false, 2).is_err(), "coverage.json 부재는 명시 오류");
        fs::write(dir.join("coverage.json"), b"{\"shards_mods\": 0}").unwrap();
        record_shards_mods(&dir, false, 3).unwrap();
        let v = read_json(&dir.join("coverage.json")).unwrap();
        assert_eq!(v["shards_mods"], json!(3));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn issue_856_mutations_are_validated_and_aligned_with_emit_rows() {
        let dir = mk_temp_dir("856_mutations");
        // 원본: 빈 줄을 사이에 둔 2행 (klaw-emit checks 의 행 번호는 빈 줄을 뺀 0부터).
        let src = dir.join("conflicts.jsonl");
        fs::write(&src, "{\"a\": 1}\n\n{\"a\": 2}\n").unwrap();
        let mut_p = dir.join("mutations.jsonl");
        fs::write(
            &mut_p,
            "[\"conflicts\", 1, {\"lean\": \"KLawC.Checks.C0000.c0\"}]\n[\"typing\", 0, {\"lean\": \"L\"}]\n",
        )
        .unwrap();
        let muts = parse_mutations(&mut_p).unwrap();
        assert_eq!(muts["conflicts"].len(), 1);
        assert!(muts["conflicts"][&1].contains_key("lean"));
        let srcs: Vec<(&str, PathBuf)> = vec![("conflicts", src.clone()), ("typing", dir.join("typing.jsonl"))];
        // typing.jsonl 이 없으면 원본 파일 없음도 드러낸다.
        assert!(validate_mutation_indices(&muts, &srcs).is_err());
        fs::write(dir.join("typing.jsonl"), "{\"t\": 1}\n").unwrap();
        validate_mutation_indices(&muts, &srcs).unwrap();

        // 적용: 빈 줄을 건너뛰고 두 번째 비어 있지 않은 행(인덱스 1)에 lean 이 붙는다.
        let dst = dir.join("out_conflicts.jsonl");
        assert_eq!(apply_rows_mutated(&src, &dst, &muts["conflicts"]).unwrap(), 2);
        let lines: Vec<String> = fs::read_to_string(&dst).unwrap().lines().filter(|l| !l.trim().is_empty()).map(String::from).collect();
        assert_eq!(lines.len(), 2);
        let r0: Value = serde_json::from_str(&lines[0]).unwrap();
        let r1: Value = serde_json::from_str(&lines[1]).unwrap();
        assert!(r0.get("lean").is_none(), "첫 행은 원문 그대로");
        assert_eq!(r1["a"], json!(2));
        assert_eq!(r1["lean"], json!("KLawC.Checks.C0000.c0"));

        // rewrite_jsonl 도 같은 행 번호 기준을 쓴다.
        let tdst = dir.join("out_typing.jsonl");
        let tm: BTreeMap<usize, Map<String, Value>> = muts["typing"].clone();
        assert_eq!(rewrite_jsonl(&dir.join("typing.jsonl"), &tdst, Some(&tm)).unwrap(), 1);
        let tr: Value = serde_json::from_str(fs::read_to_string(&tdst).unwrap().lines().next().unwrap()).unwrap();
        assert_eq!(tr["lean"], json!("L"));

        // 행 번호가 파일 행 수를 넘으면 조용히 버리지 않고 오류다.
        let mut bad: Mutations = HashMap::new();
        bad.insert("conflicts".into(), BTreeMap::from([(2usize, Map::from_iter([("lean".to_string(), json!("L"))]))]));
        assert!(validate_mutation_indices(&bad, &srcs).is_err());
        let mut bad2: Mutations = HashMap::new();
        bad2.insert("abstained".into(), BTreeMap::new());
        assert!(validate_mutation_indices(&bad2, &srcs).is_err());

        // 모양 오류·모르는 목록·빈 목록 이름·비객체 값·중복을 거부한다.
        for (tag, body) in [
            ("unknown", "[\"cert\", 0, {\"lean\": \"L\"}]\n"),
            ("empty-name", "[\"\", 0, {\"lean\": \"L\"}]\n"),
            ("non-obj", "[\"conflicts\", 0, [1]]\n"),
            ("not-array", "{\"list\": \"conflicts\"}\n"),
            ("short", "[\"conflicts\", 0]\n"),
            ("neg-idx", "[\"conflicts\", -1, {}]\n"),
            ("str-idx", "[\"conflicts\", \"0\", {}]\n"),
            ("dup", "[\"conflicts\", 0, {\"lean\": \"A\"}]\n[\"conflicts\", 0, {\"lean\": \"B\"}]\n"),
        ] {
            let p = dir.join(format!("bad_{tag}.jsonl"));
            fs::write(&p, body).unwrap();
            assert!(parse_mutations(&p).is_err(), "{tag}: 잘못된 변이는 오류여야 한다");
        }
        // 고침이 JSON 객체가 아닌 행에 붙으면 조용히 넘기지 않는다.
        let s2 = dir.join("scalar.jsonl");
        fs::write(&s2, "123\n").unwrap();
        let m2: BTreeMap<usize, Map<String, Value>> =
            BTreeMap::from([(0usize, Map::from_iter([("lean".to_string(), json!("L"))]))]);
        assert!(rewrite_jsonl(&s2, &dir.join("scalar.out"), Some(&m2)).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn pr1_stage_base_sigs_isolate_unrelated_repos_and_track_ctx_fns() {
        use super::buildsig;
        let lock_a = r#"{"schema":1,"repos":{"klaw-ingest":{"rev":"aaa111"},"klaw-parser":{"rev":"bbb222"},"klaw-verify":{"rev":"ccc333"},"klaw-web":{"rev":"ddd444"},"klaw-store":{"rev":"eee555"}}}"#;
        // 음성: 무관 저장소(klaw-web, klaw-store) rev 변경은 parse/sem/knp 서명을 바꾸지 않는다.
        let lock_b = r#"{"schema":1,"repos":{"klaw-ingest":{"rev":"aaa111"},"klaw-parser":{"rev":"bbb222"},"klaw-verify":{"rev":"ccc333"},"klaw-web":{"rev":"999999"},"klaw-store":{"rev":"888888"}}}"#;
        // 양성: klaw-ingest rev 변경은 parse_raw 서명을 즉시 바꾼다.
        let lock_c = r#"{"schema":1,"repos":{"klaw-ingest":{"rev":"777777"},"klaw-parser":{"rev":"bbb222"},"klaw-verify":{"rev":"ccc333"},"klaw-web":{"rev":"ddd444"},"klaw-store":{"rev":"eee555"}}}"#;

        let ra = buildsig::parse_repos_lock_revs(lock_a).unwrap();
        let rb = buildsig::parse_repos_lock_revs(lock_b).unwrap();
        let rc = buildsig::parse_repos_lock_revs(lock_c).unwrap();

        assert_eq!(ra["klaw-ingest"], rb["klaw-ingest"]);
        assert_eq!(ra["klaw-parser"], rb["klaw-parser"]);
        assert_ne!(ra["klaw-ingest"], rc["klaw-ingest"]);

        // 양성·음성: 주석/공백만 다른 skeleton 함수는 동일 정규화 결과, 로직 변경 시 다른 결과.
        let src_v1 = "fn skeleton(x: u32) -> u32 { // 주석1\n  x + 1\n}\nfn context_view(x: u32) -> u32 { x }";
        let src_v2 = "fn skeleton(x: u32) -> u32 { /* 다른 주석 */ x+1 }\nfn context_view(x: u32) -> u32 { x }";
        let src_v3 = "fn skeleton(x: u32) -> u32 { x + 2 }\nfn context_view(x: u32) -> u32 { x }";
        let n1 = buildsig::extract_fn_normalized(src_v1, &["skeleton", "context_view"]).unwrap();
        let n2 = buildsig::extract_fn_normalized(src_v2, &["skeleton", "context_view"]).unwrap();
        let n3 = buildsig::extract_fn_normalized(src_v3, &["skeleton", "context_view"]).unwrap();
        assert_eq!(n1, n2, "주석·공백만 달라도 정규화 결과가 같아야 한다");
        assert_ne!(n1, n3, "실제 로직 변경 시 parse_ctx 서명이 바뀌어야 한다");
    }

    #[test]
    fn pr1_files_meta_guard_skips_unchanged_and_rehashes_on_change_or_verify_flag() {
        let dir = mk_temp_dir("pr1_meta_guard");
        let f1 = dir.join("a.xml");
        fs::write(&f1, b"<law id=\"1\"/>").unwrap();
        let p1 = f1.to_string_lossy().into_owned();
        let sha1 = sha256_file(&p1).unwrap();
        let meta1 = file_meta_guard(&p1).unwrap();
        let prev_sha = HashMap::from([(p1.clone(), sha1.clone())]);
        let prev_meta = HashMap::from([(p1.clone(), meta1)]);

        // 음성: 무변경 재실행 시 바이트 해싱 0건, 메타 가드 재사용 1건.
        let (cur_same, reused, hashed) = hash_files_with_meta_guard(&[p1.clone()], &prev_sha, Some(&prev_meta), false, 1).unwrap();
        assert_eq!(reused, 1);
        assert_eq!(hashed, 0);
        assert_eq!(cur_same[&p1], sha1);

        // 양성: --verify-input-sha 지정 시 메타가 같아도 강제 전수 바이트 해싱 수행.
        let (_, reused_v, hashed_v) = hash_files_with_meta_guard(&[p1.clone()], &prev_sha, Some(&prev_meta), true, 1).unwrap();
        assert_eq!(reused_v, 0);
        assert_eq!(hashed_v, 1);

        // 양성: 메타가 다른 파일(동일 크기 1바이트 수정 모사)은 재해싱되어 새 해시를 반환한다.
        let mut stale_meta = prev_meta.clone();
        stale_meta.get_mut(&p1).unwrap().mtime_ns = meta1.mtime_ns.saturating_sub(1);
        fs::write(&f1, b"<law id=\"2\"/>").unwrap();
        let (cur_chg, reused_c, hashed_c) = hash_files_with_meta_guard(&[p1.clone()], &prev_sha, Some(&stale_meta), false, 1).unwrap();
        assert_eq!(reused_c, 0);
        assert_eq!(hashed_c, 1);
        assert_ne!(cur_chg[&p1], sha1);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn stage0_repro_pr1_buildsig_collisions_comment_shadow_and_char_brace() {
        use super::buildsig;

        // 반례 1: 구두점 토큰 경계 접힘 (`a && b` vs `a & &b`)
        assert_ne!(
            buildsig::strip_rust_for_hash("fn f(a: bool, b: bool) -> bool { a && b }"),
            buildsig::strip_rust_for_hash("fn f(a: bool, b: bool) -> bool { a & &b }"),
            "`&&` vs `& &` must not collapse to identical normalized hash input"
        );

        // 반례 2: 주석 속 `fn skeleton(` 그림자 및 본문 내 문자 리터럴 `'}'` 조기 절단 금지
        let fn_v1 = "// 예시: fn skeleton(fake: u32) { 0 }\nfn skeleton(c: char) -> u32 {\n    if c == '}' { return 1; }\n    10\n}";
        let fn_v2 = "// 예시: fn skeleton(fake: u32) { 0 }\nfn skeleton(c: char) -> u32 {\n    if c == '}' { return 1; }\n    20\n}";
        let ex1 = buildsig::extract_fn_normalized(fn_v1, &["skeleton"]).unwrap();
        let ex2 = buildsig::extract_fn_normalized(fn_v2, &["skeleton"]).unwrap();
        assert_ne!(
            ex1, ex2,
            "comment-shadowed `fn skeleton(` or `'}}'` char literal must not hide tail logic changes"
        );

        // 반례 3: 중첩 객체의 `rev` 가 최상위 저장소 `rev` 보다 먼저 있을 때 오인 금지
        let nested_lock = r#"{"schema":1,"repos":{"klaw-ingest":{"meta":{"rev":"WRONG_NESTED"},"rev":"REAL_TOP_REV"}}}"#;
        let revs = buildsig::parse_repos_lock_revs(nested_lock).unwrap();
        assert_eq!(
            revs.get("klaw-ingest").map(String::as_str),
            Some("REAL_TOP_REV"),
            "nested rev field must not shadow top-level repo rev"
        );
    }

    #[test]
    fn inv10_compute_stage_base_sigs_wiring_and_missing_rev_rejection() {
        use super::buildsig;

        let lock_base = r#"{"schema":1,"repos":{"klaw-ingest":{"rev":"1111111111111111111111111111111111111111"},"klaw-parser":{"rev":"2222222222222222222222222222222222222222"},"klaw-verify":{"rev":"3333333333333333333333333333333333333333"},"klaw-web":{"rev":"4444444444444444444444444444444444444444"},"klaw-store":{"rev":"5555555555555555555555555555555555555555"}}}"#;
        let lock_unrelated = r#"{"schema":1,"repos":{"klaw-ingest":{"rev":"1111111111111111111111111111111111111111"},"klaw-parser":{"rev":"2222222222222222222222222222222222222222"},"klaw-verify":{"rev":"3333333333333333333333333333333333333333"},"klaw-web":{"rev":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"},"klaw-store":{"rev":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"}}}"#;
        let lock_ingest_bump = r#"{"schema":1,"repos":{"klaw-ingest":{"rev":"cccccccccccccccccccccccccccccccccccccccc"},"klaw-parser":{"rev":"2222222222222222222222222222222222222222"},"klaw-verify":{"rev":"3333333333333333333333333333333333333333"}}}"#;
        let lock_missing_ingest = r#"{"schema":1,"repos":{"klaw-parser":{"rev":"2222222222222222222222222222222222222222"},"klaw-verify":{"rev":"3333333333333333333333333333333333333333"}}}"#;

        let toml_v1 = "[workspace.dependencies]\nklaw-xml = { git = \"https://example/klaw-ingest\", tag = \"v0.1.0\" }\nksem-front = { git = \"https://example/klaw-parser\", tag = \"v0.1.0\" }\nklaw-norm = { git = \"https://example/klaw-verify\", tag = \"v0.1.0\" }\nflate2 = \"1\"\nserde_json = { version = \"1\", features = [\"preserve_order\"] }\n";
        let toml_xml_bump = "[workspace.dependencies]\nklaw-xml = { git = \"https://example/klaw-ingest\", tag = \"v0.2.0\" }\nksem-front = { git = \"https://example/klaw-parser\", tag = \"v0.1.0\" }\nklaw-norm = { git = \"https://example/klaw-verify\", tag = \"v0.1.0\" }\nflate2 = \"1\"\nserde_json = { version = \"1\", features = [\"preserve_order\"] }\n";

        let pack_v1 = pack_src_with("pub fn strip_dynamic_fields(x: u32) -> u32 { x + 1 }\n#[cfg(test)]\nmod tests { #[test] fn t() { assert_eq!(1, 1); } }");
        let pack_comment_and_test_only = pack_src_with("// 주석 추가\npub fn strip_dynamic_fields( x : u32 ) -> u32 { x + 1 }\n#[cfg(test)]\nmod tests { #[test] fn t() { assert_eq!(999, 999); } }");
        let pack_logic_chg = pack_src_with("pub fn strip_dynamic_fields(x: u32) -> u32 { x + 2 }");

        let main_v1 = "fn skeleton(c: char) -> u32 { if c == '\"' || c == '}' { 1 } else { 2 } }\nfn context_view(x: u32) -> u32 { x }";
        let main_ctx_chg = "fn skeleton(c: char) -> u32 { if c == '\"' || c == '}' { 1 } else { 3 } }\nfn context_view(x: u32) -> u32 { x }";

        let s_base = buildsig::compute_stage_base_sigs(lock_base, toml_v1, "", TEST_CARGO_LOCK, &test_pack_sources(&pack_v1), main_v1, "pipehash1").unwrap();
        let s_unrel = buildsig::compute_stage_base_sigs(lock_unrelated, toml_v1, "", TEST_CARGO_LOCK, &test_pack_sources(&pack_comment_and_test_only), main_v1, "pipehash1").unwrap();
        // 음성: 무관 저장소(klaw-web, klaw-store) rev 변경 및 parse_pack 주석/테스트 수정은 전 서명을 유지한다.
        assert_eq!(s_base, s_unrel);

        // 양성 1: klaw-ingest rev 변경 시 parse_raw, parse_ctx, pipeline 서명이 바뀌고 sem/rec/knp 는 불변.
        let s_ing = buildsig::compute_stage_base_sigs(lock_ingest_bump, toml_v1, "", TEST_CARGO_LOCK, &test_pack_sources(&pack_v1), main_v1, "pipehash1").unwrap();
        assert_ne!(s_base.parse_raw_ver, s_ing.parse_raw_ver);
        assert_ne!(s_base.parse_ctx_ver, s_ing.parse_ctx_ver);
        assert_ne!(s_base.pipeline_base_ver, s_ing.pipeline_base_ver);
        assert_eq!(s_base.sem_base_ver, s_ing.sem_base_ver);
        assert_eq!(s_base.knp_src_hash, s_ing.knp_src_hash);

        // 양성 2: parse_pack.rs 생산 코드 변경 또는 루트 Cargo.toml 의 klaw-xml 태그 변경 시 parse_raw_ver 변경.
        let s_pack = buildsig::compute_stage_base_sigs(lock_base, toml_v1, "", TEST_CARGO_LOCK, &test_pack_sources(&pack_logic_chg), main_v1, "pipehash1").unwrap();
        assert_ne!(s_base.parse_raw_ver, s_pack.parse_raw_ver);
        let s_toml = buildsig::compute_stage_base_sigs(lock_base, toml_xml_bump, "", TEST_CARGO_LOCK, &test_pack_sources(&pack_v1), main_v1, "pipehash1").unwrap();
        assert_ne!(s_base.parse_raw_ver, s_toml.parse_raw_ver);
        assert_eq!(s_base.sem_base_ver, s_toml.sem_base_ver);

        // 양성 3: skeleton() 로직만 변경 시 parse_raw_ver 는 그대로, parse_ctx_ver 만 변경.
        let s_ctx = buildsig::compute_stage_base_sigs(lock_base, toml_v1, "", TEST_CARGO_LOCK, &test_pack_sources(&pack_v1), main_ctx_chg, "pipehash1").unwrap();
        assert_eq!(s_base.parse_raw_ver, s_ctx.parse_raw_ver);
        assert_ne!(s_base.parse_ctx_ver, s_ctx.parse_ctx_ver);

        // 양성 4: 필수 저장소 rev 누락 또는 비16진 값은 침묵 폴백 없이 즉시 Err 반환.
        assert!(buildsig::compute_stage_base_sigs(lock_missing_ingest, toml_v1, "", TEST_CARGO_LOCK, &test_pack_sources(&pack_v1), main_v1, "pipehash1").is_err());
        let bad_hex_lock = r#"{"schema":1,"repos":{"klaw-ingest":{"rev":"NOT_HEX_VALUE"},"klaw-parser":{"rev":"22222222"},"klaw-verify":{"rev":"33333333"}}}"#;
        assert!(buildsig::compute_stage_base_sigs(bad_hex_lock, toml_v1, "", TEST_CARGO_LOCK, &test_pack_sources(&pack_v1), main_v1, "pipehash1").is_err());

        // UTF-8 멀티바이트 이스케이프가 포함된 JSON 문자열도 패닉 없이 파싱되어야 한다.
        let utf8_esc_lock = r#"{"note":"\가나다","repos":{"klaw-ingest":{"rev":"11111111"},"klaw-parser":{"rev":"22222222"},"klaw-verify":{"rev":"33333333"}}}"#;
        assert!(buildsig::parse_repos_lock_revs(utf8_esc_lock).is_ok());
    }

    #[test]
    fn inv10_files_meta_prehash_snapshot_and_atomic_replace_inode_detection() {
        let dir = mk_temp_dir("inv10_atomic_inode");
        let f1 = dir.join("law.xml");
        fs::write(&f1, b"<law id=\"A1\"/>").unwrap();
        let orig_mtime = fs::metadata(&f1).unwrap().modified().unwrap();
        let p1 = f1.to_string_lossy().into_owned();
        let sha1 = sha256_file(&p1).unwrap();
        let snap_before = sample_files_meta([p1.clone()].iter());
        let meta1 = snap_before[&p1];
        assert!(meta1.mtime_ns > 0);
        #[cfg(any(unix, windows))]
        {
            assert!(meta1.ctime_ns > 0, "ctime_ns must be populated on Unix/Windows");
            assert!(meta1.ino > 0, "ino / Windows file_index must be non-zero");
        }

        // 동일 크기·동일 mtime 으로 새 파일을 만들어 원자적 rename 교체했을 때 ino/file_index(또는 ctime_ns) 변화로 반드시 재해싱되어야 한다.
        let replacement = dir.join("law_new.xml");
        fs::write(&replacement, b"<law id=\"B2\"/>").unwrap();
        File::options().write(true).open(&replacement).unwrap().set_modified(orig_mtime).unwrap();
        #[cfg(windows)]
        let _ = fs::remove_file(&f1);
        fs::rename(&replacement, &f1).unwrap();

        let prev_sha = HashMap::from([(p1.clone(), sha1.clone())]);
        let prev_meta = HashMap::from([(p1.clone(), meta1)]);
        let (cur_after, reused, hashed) =
            hash_files_with_meta_guard(&[p1.clone()], &prev_sha, Some(&prev_meta), false, 1).unwrap();
        assert_eq!(reused, 0, "atomic replacement preserving size+mtime must NOT false-hit meta guard");
        assert_eq!(hashed, 1);
        assert_ne!(cur_after[&p1], sha1);

        // 해시 전 스냅샷(snap_before)은 교체 후 files_meta_rows 를 호출해도 교체 전 ino/ctime 을 그대로 유지해야 한다.
        let mut sha_idx = IndexMap::new();
        sha_idx.insert(p1.clone(), sha1);
        let rows = files_meta_rows(&sha_idx, &snap_before);
        assert_eq!(rows[0].1, meta1);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn inv10_pack_cold_vs_warm_date_change_zero_diff_and_tmp_cleanup() {
        let dir = mk_temp_dir("inv10_pack_zero_diff");
        let pack_dir = dir.join("raw_pack");
        let ctx_dir = dir.join("ctx_pack");
        let raw_store = klaw_pack::parse_pack::ParsePackStore::new(pack_dir.clone());
        let ctx_store = klaw_pack::parse_pack::ParsePackStore::new(ctx_dir.clone());

        let sha = "c0ffee00".repeat(8);
        let cold_raw = json!({
            "file": "orig_file.xml",
            "sha256": sha,
            "id": "010203",
            "name": "캐시동등성시험법",
            "kind": "법률",
            "effective": "20260101",
            "prom_date": "20251201",
            "org": "법무부",
            "articles": [
                {"no": "1", "title": "목적", "effective": "20260101", "text": "제1조(목적) 현행 조문.", "paras": []},
                {"no": "2", "title": "시행예정", "effective": "20270601", "text": "제2조(시행예정) 과태료 100만원.", "paras": []}
            ],
            "amendment": "",
            "roundtrip_checked": 2,
            "roundtrip_ok": 2,
            "structure": "law",
            "eff_clause": null,
            "addendum": "",
            "addendum_date": "",
            "base_date": "20251201",
            "annex_known": true,
            "annexes": [],
            "expiry": {"targets": [], "skipped": []}
        });

        // Pack 저장 (동적 필드 제거)
        let stripped_raw = klaw_pack::parse_pack::strip_dynamic_fields(&cold_raw);
        let stripped_ctx = klaw_pack::parse_pack::strip_dynamic_fields(&context_view(cold_raw.clone()));
        assert_eq!(raw_store.put_batch(&[(sha.clone(), std_line(&stripped_raw))]).unwrap(), 1);
        assert_eq!(ctx_store.put_batch(&[(sha.clone(), std_line(&stripped_ctx))]).unwrap(), 1);

        // 기준일 3종("20261219", "20280101", "") 및 새 파일명에서 콜드 경로 vs Pack 복원 경로의 최종 JSONL 바이트가 100% 일치(0-Diff)해야 한다.
        for eff_date in ["20261219", "20280101", ""] {
            let mut cold_expected = cold_raw.clone();
            cold_expected["file"] = Value::String("renamed_input.xml".to_string());
            let n_cold = count_future_articles(&mut cold_expected, eff_date, false);
            mark_expired(&mut cold_expected, eff_date).unwrap();

            let hit_bytes = raw_store.get(&sha).expect("raw pack hit");
            let hit_val: Value = serde_json::from_slice(&hit_bytes).unwrap();
            assert_eq!(id_str(&hit_val["sha256"]), sha);
            assert!(!truthy(hit_val.get("context")));
            let (mut warm_restored, _) =
                klaw_pack::parse_pack::inject_file_and_future_flags(hit_val, "renamed_input.xml", "", false);
            let n_warm = count_future_articles(&mut warm_restored, eff_date, false);
            mark_expired(&mut warm_restored, eff_date).unwrap();

            assert_eq!(n_cold, n_warm);
            assert_eq!(
                std_line(&cold_expected),
                std_line(&warm_restored),
                "cold vs warm raw pack output must be byte-for-byte identical (0-Diff) for date={eff_date:?}"
            );

            // 문맥(context_view) 골격도 콜드 vs Pack 복원 바이트가 100% 일치해야 한다.
            let mut cold_ctx = context_view(cold_raw.clone());
            cold_ctx["file"] = Value::String("renamed_ctx.xml".to_string());
            let _ = count_future_articles(&mut cold_ctx, eff_date, true);
            mark_expired(&mut cold_ctx, eff_date).unwrap();

            let ctx_bytes = ctx_store.get(&sha).expect("ctx pack hit");
            let ctx_val: Value = serde_json::from_slice(&ctx_bytes).unwrap();
            assert!(truthy(ctx_val.get("context")));
            let (mut warm_ctx, _) =
                klaw_pack::parse_pack::inject_file_and_future_flags(ctx_val, "renamed_ctx.xml", "", true);
            let _ = count_future_articles(&mut warm_ctx, eff_date, true);
            mark_expired(&mut warm_ctx, eff_date).unwrap();
            assert_eq!(
                std_line(&cold_ctx),
                std_line(&warm_ctx),
                "cold vs warm ctx pack output must be byte-for-byte identical (0-Diff) for date={eff_date:?}"
            );
        }

        // unique_tmp 포맷이 cleanup_stale_unique_tmp_files 의 <name>.<pid>.<seq>.<nanos>.tmp 규격과 정확히 일치하는지 검증.
        let bpath = pack_dir.join("bc0.pack");
        let tmp_sample = klaw_pack::parse_pack::unique_tmp(&bpath);
        let tname = tmp_sample.file_name().unwrap().to_str().unwrap();
        let rest = tname.strip_prefix("bc0.pack.").and_then(|s| s.strip_suffix(".tmp")).expect("must match cleanup_stale_unique_tmp_files pattern");
        let parts: Vec<&str> = rest.split('.').collect();
        assert_eq!(parts.len(), 3);
        assert!(parts.iter().all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit())));

        // 배치 성능 대조(300건): 단일 put_batch 호출이 버킷당 1회 기록으로 동작해 빠르게 완료되는지 확인.
        let bench_store = klaw_pack::parse_pack::ParsePackStore::new(dir.join("bench_pack"));
        let batch_entries: Vec<(String, Vec<u8>)> = (0..300u32)
            .map(|k| {
                let key = format!("{:02x}{k:062x}", k & 0xff);
                let val = format!("{{\"file\":null,\"sha256\":\"{key}\",\"id\":\"{k}\"}}\n").into_bytes();
                (key, val)
            })
            .collect();
        assert_eq!(bench_store.put_batch(&batch_entries).unwrap(), 300);
        for (k, expected) in &batch_entries {
            assert_eq!(bench_store.get(k).as_deref(), Some(expected.as_slice()));
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn inv10_stage_parse_e2e_doc_part_readonly_isolation_and_date_zero_diff() {
        let dir = mk_temp_dir("inv10_stage_parse_e2e");
        let raw_dir = dir.join("raw");
        fs::create_dir_all(&raw_dir).unwrap();
        let xml_path = raw_dir.join("010203.xml");
        fs::write(&xml_path, b"<law id=\"010203\"/>").unwrap();
        let real_sha = sha256_file(&xml_path.to_string_lossy()).unwrap();

        let cache_dir = dir.join("cache");
        fs::create_dir_all(&cache_dir).unwrap();
        let raw_pack_dir = cache_dir.join(format!("parse_raw_v_{PARSE_CACHE_VER_BASE}"));
        let store = klaw_pack::parse_pack::ParsePackStore::new(raw_pack_dir.clone());

        let base_law = json!({
            "file": "old.xml",
            "sha256": real_sha,
            "id": "010203",
            "name": "종단간격리시험법",
            "kind": "법률",
            "effective": "20260101",
            "prom_date": "20251201",
            "org": "법제처",
            "articles": [
                {"no": "1", "title": "현행", "effective": "20260101", "text": "제1조 현행.", "paras": []},
                {"no": "2", "title": "예정", "effective": "20270601", "text": "제2조 예정.", "paras": []}
            ],
            "amendment": "",
            "roundtrip_checked": 2,
            "roundtrip_ok": 2,
            "structure": "law",
            "eff_clause": Value::Null,
            "addendum": "",
            "addendum_date": "",
            "base_date": "20251201",
            "annex_known": true,
            "annexes": [],
            "expiry": {"targets": [], "skipped": []}
        });
        let stripped = klaw_pack::parse_pack::strip_dynamic_fields(&base_law);
        store.put_batch(&[(real_sha.clone(), std_line(&stripped))]).unwrap();

        // klaw-xml 경로를 존재하지 않는 파수꾼으로 두면: Pack 히트 시에는 klaw-xml 미호출로 성공하고,
        // Pack 격리(Miss) 시에는 반드시 klaw-xml 실행을 시도하며 Err 가 발생함을 결정적으로 증명할 수 있다.
        let mut bins = HashMap::new();
        bins.insert("klaw-xml", dir.join("sentinel_no_klaw_xml").to_string_lossy().into_owned());
        let probe = json!({
            "pipeline_ver": "p1",
            "parse_cache_ver": PARSE_CACHE_VER_BASE,
            "parse_ctx_ver": PARSE_CTX_VER_BASE,
            "sem_version": "s1",
            "rec_ver": "r1",
            "knp_hash": "k1",
            "kiwi_args": Value::Null,
            "orjson": true,
            "lean_src": "/x",
            "lean_toolchain": "",
            "group_schema": 2,
            "np_avail": false
        });

        let pc_in_cache = cache_dir.join(format!("parse_v_{PARSE_CACHE_VER_BASE}.pkl"));

        // 1. 양성(0-Diff): 일반 모드(--date 20261219)에서 raw_pack 100% 히트로 klaw-xml 호출 없이 성공하고,
        //    산출된 laws.jsonl 바이트가 콜드 기대치와 100% 일치해야 한다.
        let out_2026 = dir.join("out_2026");
        let a_2026 = parse_args(&[
            "all".into(),
            "--raw".into(), raw_dir.to_string_lossy().into(),
            "--out".into(), out_2026.to_string_lossy().into(),
            "--date".into(), "20261219".into(),
            "--no-lean".into(), "--no-sem".into(),
            "--parse-cache".into(), pc_in_cache.to_string_lossy().into(),
        ]);
        let mut b_2026 = Build::new(a_2026, Env { rust_root: dir.clone(), bins: bins.clone(), probe: probe.clone() }).unwrap();
        stage_parse(&mut b_2026).expect("unfiltered build must hit raw_pack without spawning klaw-xml");
        assert_eq!(b_2026.nfuture, 1);
        let laws_2026 = fs::read(b_2026.laws_path.as_ref().unwrap()).unwrap();
        let mut exp_2026 = base_law.clone();
        exp_2026["file"] = Value::String("010203.xml".into());
        count_future_articles(&mut exp_2026, "20261219", false);
        assert_eq!(laws_2026, std_line(&exp_2026));

        // 2. 양성(기준일 변경 0-Diff): --date 20280101 로 재실행해도 동일 raw_pack 엔트리를 재사용하여 future 가 사라진 바이트 0-Diff 산출.
        let out_2028 = dir.join("out_2028");
        let a_2028 = parse_args(&[
            "all".into(),
            "--raw".into(), raw_dir.to_string_lossy().into(),
            "--out".into(), out_2028.to_string_lossy().into(),
            "--date".into(), "20280101".into(),
            "--no-lean".into(), "--no-sem".into(),
            "--parse-cache".into(), pc_in_cache.to_string_lossy().into(),
        ]);
        let mut b_2028 = Build::new(a_2028, Env { rust_root: dir.clone(), bins: bins.clone(), probe: probe.clone() }).unwrap();
        stage_parse(&mut b_2028).expect("date-changed build must still hit raw_pack");
        assert_eq!(b_2028.nfuture, 0);
        let laws_2028 = fs::read(b_2028.laws_path.as_ref().unwrap()).unwrap();
        let mut exp_2028 = base_law.clone();
        exp_2028["file"] = Value::String("010203.xml".into());
        count_future_articles(&mut exp_2028, "20280101", false);
        assert_eq!(laws_2028, std_line(&exp_2028));

        // 3. 음성(--doc 격리): --doc prec 빌드는 전체 AST raw_pack 을 절대 재사용하지 않고 klaw-xml(미스 경로)로 떨어져야 한다.
        let out_doc = dir.join("out_doc");
        let a_doc = parse_args(&[
            "all".into(),
            "--raw".into(), raw_dir.to_string_lossy().into(),
            "--out".into(), out_doc.to_string_lossy().into(),
            "--doc".into(), "prec".into(),
            "--no-lean".into(), "--no-sem".into(),
            "--parse-cache".into(), pc_in_cache.to_string_lossy().into(),
        ]);
        let mut b_doc = Build::new(a_doc, Env { rust_root: dir.clone(), bins: bins.clone(), probe: probe.clone() }).unwrap();
        let doc_err = stage_parse(&mut b_doc).expect_err("--doc mode must NOT false-hit unfiltered raw_pack");
        assert!(doc_err.contains("klaw-xml"), "expected klaw-xml spawn attempt on raw_pack isolation miss, got: {doc_err}");

        // 4. 음성(--part 격리): --part 0/2 빌드도 raw_pack 을 우회해 klaw-xml 미스 경로로 떨어져야 한다.
        let out_part = dir.join("out_part");
        let a_part = parse_args(&[
            "all".into(),
            "--raw".into(), raw_dir.to_string_lossy().into(),
            "--out".into(), out_part.to_string_lossy().into(),
            "--part".into(), "0/2".into(),
            "--no-lean".into(), "--no-sem".into(),
            "--parse-cache".into(), pc_in_cache.to_string_lossy().into(),
        ]);
        let mut b_part = Build::new(a_part, Env { rust_root: dir.clone(), bins: bins.clone(), probe: probe.clone() }).unwrap();
        let part_err = stage_parse(&mut b_part).expect_err("--part mode must NOT false-hit unfiltered raw_pack");
        assert!(part_err.contains("klaw-xml"), "expected klaw-xml spawn attempt on --part isolation miss, got: {part_err}");

        // 5a. 음성(--parse-cache-readonly 경계 격리):
        //     (i) --cache-dir 없이 빈 읽기 전용 --parse-cache 만 주거나,
        //     (ii) 별도 빈 샤드 --cache-dir 과 상위 --parse-cache(raw_pack 만 보유)를 주었을 때,
        //     주 입력(--raw)이 상위 --parse-cache 의 raw_pack 으로 탈출 조회되면 안 된다(INV-04/INV-05).
        let ro_empty_dir = dir.join("ro_empty");
        fs::create_dir_all(&ro_empty_dir).unwrap();
        let ro_pc = ro_empty_dir.join("ro.pkl");
        let out_ro_no_cd = dir.join("out_ro_no_cd");
        let a_ro_no_cd = parse_args(&[
            "all".into(),
            "--raw".into(), raw_dir.to_string_lossy().into(),
            "--out".into(), out_ro_no_cd.to_string_lossy().into(),
            "--no-lean".into(), "--no-sem".into(),
            "--parse-cache".into(), ro_pc.to_string_lossy().into(),
            "--parse-cache-readonly".into(),
        ]);
        let mut b_ro_no_cd = Build::new(a_ro_no_cd, Env { rust_root: dir.clone(), bins: bins.clone(), probe: probe.clone() }).unwrap();
        let ro_err = stage_parse(&mut b_ro_no_cd).expect_err("--parse-cache-readonly without --cache-dir must not escape");
        assert!(ro_err.contains("klaw-xml"), "expected miss when readonly parse-cache dir has no pack, got: {ro_err}");

        let empty_shard_cd = dir.join("empty_shard_cd");
        fs::create_dir_all(&empty_shard_cd).unwrap();
        let out_ro_escape = dir.join("out_ro_escape");
        let a_ro_escape = parse_args(&[
            "all".into(),
            "--raw".into(), raw_dir.to_string_lossy().into(),
            "--out".into(), out_ro_escape.to_string_lossy().into(),
            "--no-lean".into(), "--no-sem".into(),
            "--cache-dir".into(), empty_shard_cd.to_string_lossy().into(),
            "--parse-cache".into(), pc_in_cache.to_string_lossy().into(),
            "--parse-cache-readonly".into(),
        ]);
        let mut b_ro_escape = Build::new(a_ro_escape, Env { rust_root: dir.clone(), bins: bins.clone(), probe: probe.clone() }).unwrap();
        let esc_err = stage_parse(&mut b_ro_escape).expect_err("primary --raw must not read upstream --parse-cache raw_pack when shard --cache-dir is distinct");
        assert!(esc_err.contains("klaw-xml"), "expected miss when shard --cache-dir is empty, got: {esc_err}");

        // 5b. 양성(#1054 샤드 전용 --cache-dir 재사용): 읽기 전용 상위 --parse-cache 와 별개의
        //     자기 샤드 --cache-dir(cache_dir) 에 저장된 raw_pack 은 재사용하고 ro_empty 는 무수정 유지.
        let out_ro_own = dir.join("out_ro_own");
        let a_ro_own = parse_args(&[
            "all".into(),
            "--raw".into(), raw_dir.to_string_lossy().into(),
            "--out".into(), out_ro_own.to_string_lossy().into(),
            "--no-lean".into(), "--no-sem".into(),
            "--cache-dir".into(), cache_dir.to_string_lossy().into(),
            "--parse-cache".into(), ro_pc.to_string_lossy().into(),
            "--parse-cache-readonly".into(),
        ]);
        let mut b_ro_own = Build::new(a_ro_own, Env { rust_root: dir.clone(), bins, probe }).unwrap();
        stage_parse(&mut b_ro_own).expect("shard own --cache-dir raw_pack must hit even under --parse-cache-readonly (#1054)");
        assert_eq!(fs::read_dir(&ro_empty_dir).unwrap().count(), 0, "readonly --parse-cache parent must remain untouched");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn issue_1054_multi_comma_ctx_pack_hit_and_doc_kind_raw_pack_strict_isolation() {
        let dir = mk_temp_dir("inv10_1054_unit");
        let raw_dir = dir.join("raw");
        let ctx_dir = dir.join("ctx");
        fs::create_dir_all(&raw_dir).unwrap();
        fs::create_dir_all(&ctx_dir).unwrap();

        let p_raw = raw_dir.join("prec_01.xml");
        let p_ctx_a = ctx_dir.join("law_a.xml");
        let p_ctx_b = ctx_dir.join("ord_b.xml");
        fs::write(&p_raw, b"<prec id=\"P1\"/>").unwrap();
        fs::write(&p_ctx_a, b"<law id=\"LA\"/>").unwrap();
        fs::write(&p_ctx_b, b"<ord id=\"OB\"/>").unwrap();
        let sha_raw = sha256_file(&p_raw.to_string_lossy()).unwrap();
        let sha_a = sha256_file(&p_ctx_a.to_string_lossy()).unwrap();
        let sha_b = sha256_file(&p_ctx_b.to_string_lossy()).unwrap();

        let pver_rt = "9988776655443322";
        let cver_rt = "1122334455667788";
        let ro_a = dir.join("ro_law");
        let ro_b = dir.join("ro_ordin");
        let doc_cd = dir.join("doc_prec_cache");
        fs::create_dir_all(&ro_a).unwrap();
        fs::create_dir_all(&ro_b).unwrap();
        fs::create_dir_all(&doc_cd).unwrap();

        let mk_law_json = |sha: &str, id: &str, is_ctx: bool, doc: &str| -> Value {
            let mut v = json!({
                "file": "x.xml",
                "sha256": sha,
                "id": id,
                "name": id,
                "kind": if doc.is_empty() { "법률" } else { doc },
                "effective": "20260101",
                "prom_date": "20251201",
                "org": "법제처",
                "articles": [{"no": "1", "title": "목적", "effective": "20260101", "text": "제1조.", "paras": []}],
                "amendment": "",
                "roundtrip_checked": 1,
                "roundtrip_ok": 1,
                "structure": "law",
                "eff_clause": Value::Null,
                "addendum": "",
                "addendum_date": "",
                "base_date": "20251201",
                "annex_known": true,
                "annexes": [],
                "expiry": {"targets": [], "skipped": []}
            });
            if is_ctx {
                v["context"] = Value::Bool(true);
            }
            if !doc.is_empty() {
                v["doc"] = Value::String(doc.to_string());
            }
            v
        };

        // Populate two separate ctx_pack directories (NO .pkl files on disk!) + prec's doc-isolated raw_pack.
        let store_ctx_a = klaw_pack::parse_pack::ParsePackStore::new(ro_a.join(format!("parse_ctx_v_{cver_rt}")));
        let store_ctx_b = klaw_pack::parse_pack::ParsePackStore::new(ro_b.join(format!("parse_ctx_v_{cver_rt}")));
        store_ctx_a
            .put_batch(&[(
                sha_a.clone(),
                std_line(&klaw_pack::parse_pack::strip_dynamic_fields(&mk_law_json(&sha_a, "LA", true, ""))),
            )])
            .unwrap();
        store_ctx_b
            .put_batch(&[(
                sha_b.clone(),
                std_line(&klaw_pack::parse_pack::strip_dynamic_fields(&mk_law_json(&sha_b, "OB", true, ""))),
            )])
            .unwrap();

        let (prec_raw_subdir, prec_gc_prefix) = raw_pack_dir_and_gc_prefix(pver_rt, "prec");
        let (detc_raw_subdir, _) = raw_pack_dir_and_gc_prefix(pver_rt, "detc");
        let (law_raw_subdir, _) = raw_pack_dir_and_gc_prefix(pver_rt, "");
        assert_ne!(prec_raw_subdir, detc_raw_subdir);
        assert_ne!(prec_raw_subdir, law_raw_subdir);
        assert!(prec_raw_subdir.starts_with(&prec_gc_prefix));
        assert_eq!(prec_raw_subdir.strip_prefix(&prec_gc_prefix), Some(pver_rt));

        let store_prec_raw = klaw_pack::parse_pack::ParsePackStore::new(doc_cd.join(&prec_raw_subdir));
        store_prec_raw
            .put_batch(&[(
                sha_raw.clone(),
                std_line(&klaw_pack::parse_pack::strip_dynamic_fields(&mk_law_json(&sha_raw, "P1", false, "prec"))),
            )])
            .unwrap();

        let mut bins = HashMap::new();
        bins.insert("klaw-xml", dir.join("sentinel_no_klaw_xml").to_string_lossy().into_owned());
        let mk_probe = |pv: &str, cv: &str| {
            json!({
                "pipeline_ver": "p1",
                "parse_cache_ver": pv,
                "parse_ctx_ver": cv,
                "sem_version": "s1",
                "rec_ver": "r1",
                "knp_hash": "k1",
                "kiwi_args": Value::Null,
                "orjson": true,
                "lean_src": "/x",
                "lean_toolchain": "",
                "group_schema": 2,
                "np_avail": false
            })
        };

        let comma_pcs = format!(
            "{}, {}",
            ro_a.join(format!("parse_v_{pver_rt}.pkl")).display(),
            ro_b.join(format!("parse_v_{pver_rt}.pkl")).display()
        );

        // 1. Positive: `--doc prec` + comma-separated `--parse-cache` hits prec raw_pack AND both ro_a/ro_b ctx_pack with 0 klaw-xml spawns!
        let out_pos = dir.join("out_pos");
        let a_pos = parse_args(&[
            "all".into(),
            "--raw".into(), raw_dir.to_string_lossy().into(),
            "--context".into(), ctx_dir.to_string_lossy().into(),
            "--doc".into(), "prec".into(),
            "--out".into(), out_pos.to_string_lossy().into(),
            "--no-lean".into(), "--no-sem".into(),
            "--cache-dir".into(), doc_cd.to_string_lossy().into(),
            "--parse-cache".into(), comma_pcs.clone(),
            "--parse-cache-readonly".into(),
        ]);
        let mut b_pos = Build::new(a_pos, Env { rust_root: dir.clone(), bins: bins.clone(), probe: mk_probe(pver_rt, cver_rt) }).unwrap();
        stage_parse(&mut b_pos).expect("comma ctx_pack + doc-scoped raw_pack must hit 100%");
        assert_eq!(b_pos.laws.len(), 3);

        // 2. Negative (Cross-kind isolation, INV-04/INV-05): `--doc detc` on the SAME `--cache-dir` MUST miss `--doc prec` raw_pack!
        let out_detc = dir.join("out_detc");
        let a_detc = parse_args(&[
            "all".into(),
            "--raw".into(), raw_dir.to_string_lossy().into(),
            "--context".into(), ctx_dir.to_string_lossy().into(),
            "--doc".into(), "detc".into(),
            "--out".into(), out_detc.to_string_lossy().into(),
            "--no-lean".into(), "--no-sem".into(),
            "--cache-dir".into(), doc_cd.to_string_lossy().into(),
            "--parse-cache".into(), comma_pcs.clone(),
            "--parse-cache-readonly".into(),
        ]);
        let mut b_detc = Build::new(a_detc, Env { rust_root: dir.clone(), bins: bins.clone(), probe: mk_probe(pver_rt, cver_rt) }).unwrap();
        let detc_err = stage_parse(&mut b_detc).expect_err("--doc detc must NOT false-hit --doc prec raw_pack");
        assert!(detc_err.contains("klaw-xml"));

        // 3. Negative (Context version bump isolation, INV-04/INV-05): bumped `cver_rt` MUST miss comma ctx_pack!
        let cver_v2 = "ffff0000ffff0000";
        let out_cver_bump = dir.join("out_cver_bump");
        let a_bump = parse_args(&[
            "all".into(),
            "--raw".into(), raw_dir.to_string_lossy().into(),
            "--context".into(), ctx_dir.to_string_lossy().into(),
            "--doc".into(), "prec".into(),
            "--out".into(), out_cver_bump.to_string_lossy().into(),
            "--no-lean".into(), "--no-sem".into(),
            "--cache-dir".into(), doc_cd.to_string_lossy().into(),
            "--parse-cache".into(), comma_pcs.clone(),
            "--parse-cache-readonly".into(),
        ]);
        let mut b_bump = Build::new(a_bump, Env { rust_root: dir.clone(), bins: bins.clone(), probe: mk_probe(pver_rt, cver_v2) }).unwrap();
        let bump_err = stage_parse(&mut b_bump).expect_err("bumped parse_ctx_ver must miss stale comma ctx_pack");
        assert!(bump_err.contains("klaw-xml"));

        // 4. Positive (`cver_rt`-only bump backfill from `raw_pack`, #1053 + #1054):
        //    When `law` (`ro_a`) has warm `parse_raw_v_<pver_rt>` and `cver_rt` rotates to `cver_v2`,
        //    `law` hits `raw_pack` with 0 `klaw-xml` spawns AND backfills `parse_ctx_v_<cver_v2>` + `parse_v_<pver_rt>.pkl`!
        let law_raw_dir = dir.join("law_only_raw");
        fs::create_dir_all(&law_raw_dir).unwrap();
        let p_law_only = law_raw_dir.join("law_a.xml");
        fs::write(&p_law_only, b"<law id=\"LA\"/>").unwrap();
        let store_law_raw = klaw_pack::parse_pack::ParsePackStore::new(ro_a.join(&law_raw_subdir));
        store_law_raw
            .put_batch(&[(
                sha_a.clone(),
                std_line(&klaw_pack::parse_pack::strip_dynamic_fields(&mk_law_json(&sha_a, "LA", false, ""))),
            )])
            .unwrap();
        let out_law_heal = dir.join("out_law_heal");
        let a_law_heal = parse_args(&[
            "all".into(),
            "--raw".into(), law_raw_dir.to_string_lossy().into(),
            "--out".into(), out_law_heal.to_string_lossy().into(),
            "--no-lean".into(), "--no-sem".into(),
            "--cache-dir".into(), ro_a.to_string_lossy().into(),
        ]);
        let mut b_law_heal = Build::new(a_law_heal, Env { rust_root: dir.clone(), bins, probe: mk_probe(pver_rt, cver_v2) }).unwrap();
        stage_parse(&mut b_law_heal).expect("law raw_pack hit must succeed with 0 klaw-xml spawns and backfill ctx_pack_v2");
        let healed_ctx_store = klaw_pack::parse_pack::ParsePackStore::new_with_mode(ro_a.join(format!("parse_ctx_v_{cver_v2}")), true);
        assert!(
            healed_ctx_store.get(&sha_a).is_some(),
            "cver-only rotation must backfill parse_ctx_v_{cver_v2} directly from raw_pack hit"
        );
        assert!(
            ro_a.join(format!("parse_v_{pver_rt}.pkl")).is_file(),
            "cver-only rotation must refresh parse_v_{pver_rt}.pkl with new cver header"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn inv10_issue1053_pkl_ctx_ver_miss_on_bump_and_hit_on_same_version() {
        // 비공허 전제(INV-03): raw/ctx 베이스 버전이 실제로 달라야 아래 대조가 의미를 가진다.
        assert_ne!(PARSE_CACHE_VER_BASE, PARSE_CTX_VER_BASE);
        assert_eq!(pkl_ctx_ver(""), PARSE_CTX_VER_BASE);
        assert_eq!(pkl_ctx_ver("ctx_probe_v"), "ctx_probe_v");

        let dir = mk_temp_dir("inv10_1053_pkl_ctx");
        let raw_dir = dir.join("raw");
        let ctx_dir = dir.join("ctx");
        fs::create_dir_all(&raw_dir).unwrap();
        fs::create_dir_all(&ctx_dir).unwrap();
        let xml_path = ctx_dir.join("010203.xml");
        fs::write(&xml_path, b"<law id=\"010203\"/>").unwrap();
        let real_sha = sha256_file(&xml_path.to_string_lossy()).unwrap();

        // 구 골격 표지: 이 바이트가 산출물이나 새 ctx Pack 에 나타나면 오염이다.
        let skel = json!({
            "file": "old.xml",
            "sha256": real_sha,
            "id": "010203",
            "name": "구골격표지법",
            "kind": "법률",
            "context": true,
            "effective": "20260101",
            "prom_date": "20251201",
            "org": "법제처",
            "articles": [
                {"no": "1", "title": "현행", "effective": "20260101", "text": "STALE_SKELETON_MARKER", "paras": []}
            ],
            "amendment": "",
            "roundtrip_checked": 1,
            "roundtrip_ok": 1,
            "structure": "law",
            "eff_clause": Value::Null,
            "addendum": "",
            "addendum_date": "",
            "base_date": "20251201",
            "annex_known": true,
            "annexes": [],
            "expiry": {"targets": [], "skipped": []}
        });

        // klaw-xml 파수꾼(부재): 캐시 히트면 호출 없이 성공, 미스면 반드시 실행 시도 후 Err.
        let mut bins = HashMap::new();
        bins.insert("klaw-xml", dir.join("sentinel_no_klaw_xml").to_string_lossy().into_owned());
        // raw 버전은 그대로 두고 ctx 버전만 현재값인 probe (#1053 B1 상황).
        let probe = json!({
            "pipeline_ver": "p1",
            "parse_cache_ver": PARSE_CACHE_VER_BASE,
            "parse_ctx_ver": PARSE_CTX_VER_BASE,
            "sem_version": "s1",
            "rec_ver": "r1",
            "knp_hash": "k1",
            "kiwi_args": Value::Null,
            "orjson": true,
            "lean_src": "/x",
            "lean_toolchain": "",
            "group_schema": 2,
            "np_avail": false
        });

        // header 로 쓴 레거시 .pkl 을 둔 새 캐시에서 stage_parse 를 한 번 돌린다.
        // 돌려주는 값: (성공 시 laws.jsonl 바이트 / 실패 시 오류, 새 ctx Pack 항목)
        let run_case = |tag: &str, header: &str, readonly: bool| -> (Result<Vec<u8>, String>, Option<Vec<u8>>) {
            let case_dir = dir.join(tag);
            let cache_dir = case_dir.join("cache");
            fs::create_dir_all(&cache_dir).unwrap();
            let pc = cache_dir.join(format!("parse_v_{PARSE_CACHE_VER_BASE}.pkl"));
            {
                let mut w = klaw_pack::pickle::Writer::create(&pc.to_string_lossy(), header).unwrap();
                let ent = PV::Tuple(vec![
                    json_to_pv_s(&skel["id"]).unwrap(),
                    json_to_pv_s(&skel["name"]).unwrap(),
                    law_to_pv(&skel).unwrap(),
                ]);
                w.entry(&PV::Str(real_sha.clone()), &ent).unwrap();
                w.finish().unwrap();
            }
            let mut argv: Vec<String> = vec![
                "all".into(),
                "--raw".into(), raw_dir.to_string_lossy().into(),
                "--context".into(), ctx_dir.to_string_lossy().into(),
                "--out".into(), case_dir.join("out").to_string_lossy().into(),
                "--no-lean".into(), "--no-sem".into(),
                "--parse-cache".into(), pc.to_string_lossy().into(),
            ];
            if readonly {
                argv.push("--parse-cache-readonly".into());
            }
            let mut b = Build::new(
                parse_args(&argv),
                Env { rust_root: dir.clone(), bins: bins.clone(), probe: probe.clone() },
            )
            .unwrap();
            let res = stage_parse(&mut b)
                .map(|_| fs::read(b.laws_path.as_ref().unwrap()).unwrap());
            let pack = klaw_pack::parse_pack::ParsePackStore::new(
                cache_dir.join(format!("parse_ctx_v_{PARSE_CTX_VER_BASE}")),
            )
            .get(&real_sha);
            (res, pack)
        };

        // 양성 1 (레거시 raw 헤더): raw 버전이 같아도 ctx 버전과 다르면 미스여야 하고,
        // 구 골격이 새 ctx Pack 으로 이주돼서는 안 된다.
        let (res, pack) = run_case("legacy_raw_header", PARSE_CACHE_VER_BASE, false);
        let err = res.expect_err("legacy raw-header .pkl must miss after ctx ver check (#1053)");
        assert!(err.contains("klaw-xml"), "expected klaw-xml spawn attempt on miss, got: {err}");
        assert!(pack.is_none(), "stale skeleton must not migrate into new ctx pack: {pack:?}");

        // 양성 2 (구 ctx 헤더, skeleton 변경으로 bump 된 상황): 역시 미스 + Pack 무오염.
        let (res, pack) = run_case("old_ctx_header", "parse_ctx_old_bumped", false);
        let err = res.expect_err("old ctx-header .pkl must miss on ctx ver bump (#1053)");
        assert!(err.contains("klaw-xml"), "expected klaw-xml spawn attempt on miss, got: {err}");
        assert!(pack.is_none(), "stale skeleton must not migrate into new ctx pack: {pack:?}");

        // 양성 3 (읽기 전용 레거시 raw 헤더): readonly 경로도 같은 검증으로 미스여야 한다.
        let (res, pack) = run_case("readonly_legacy_raw", PARSE_CACHE_VER_BASE, true);
        let err = res.expect_err("readonly legacy raw-header .pkl must miss (#1053)");
        assert!(err.contains("klaw-xml"), "expected klaw-xml spawn attempt on miss, got: {err}");
        assert!(pack.is_none(), "readonly miss must not create ctx pack entry: {pack:?}");

        // 음성 대조 (동일 ctx 버전): 히트와 ctx Pack 이주가 그대로 동작해야 한다.
        // 항상 미스시키는 과잉 수정이면 여기서 깨진다.
        let (res, pack) = run_case("same_ctx_header", PARSE_CTX_VER_BASE, false);
        let laws = res.expect("same ctx version .pkl must still hit without spawning klaw-xml");
        assert!(
            String::from_utf8_lossy(&laws).contains("STALE_SKELETON_MARKER"),
            "hit must serve the cached skeleton"
        );
        let pack = pack.expect("same-version hit must migrate skeleton into ctx pack");
        assert!(
            String::from_utf8_lossy(&pack).contains("STALE_SKELETON_MARKER"),
            "migrated ctx pack entry must carry the skeleton"
        );

        // 음성 대조 (읽기 전용 동일 ctx 버전): readonly 히트도 유지돼야 한다.
        let (res, _pack) = run_case("readonly_same_ctx", PARSE_CTX_VER_BASE, true);
        let laws = res.expect("readonly same ctx version .pkl must still hit");
        assert!(String::from_utf8_lossy(&laws).contains("STALE_SKELETON_MARKER"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn inv10_issue1017_cache_sig_dag_ckpt_skip_positive_a_b_c_and_negative_zero_diff() {
        let dir = mk_temp_dir("inv10_1017_dag_ckpt");
        let mock_src = dir.join("mock_subbin.rs");
        let mock_code = r###"
use std::env;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

fn arg_val(args: &[String], flag: &str) -> Option<String> {
    args.windows(2).find(|w| w[0] == flag).map(|w| w[1].clone())
}

fn read_sidecar(exe: &Path) -> (String, String, String, String) {
    // sidecar format: line1=bin_name, line2=code_sem_hash, line3=sub_hashes_json, line4=tag, line5=log_file
    let sp = PathBuf::from(format!("{}.sig", exe.display()));
    let txt = fs::read_to_string(&sp).unwrap_or_default();
    let mut lines = txt.lines();
    let bin = lines.next().unwrap_or("unknown").to_string();
    let code = lines.next().unwrap_or("0000").to_string();
    let subs = lines.next().unwrap_or("{}").to_string();
    let tag = lines.next().unwrap_or("v1").to_string();
    let log = lines.next().unwrap_or("").to_string();
    if !log.is_empty() {
        // returned via tuple? pack tag|log
        return (bin, code, subs, format!("{tag}\n{log}"));
    }
    (bin, code, subs, format!("{tag}\n"))
}

fn log_exec(log_dir: &str, entry: &str) {
    if log_dir.is_empty() {
        return;
    }
    let d = Path::new(log_dir);
    fs::create_dir_all(d).expect("mkdir mock log_dir");
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|x| x.as_nanos())
        .unwrap_or(0);
    let pid = std::process::id();
    let mut written = false;
    for seq in 0..4096u32 {
        let p = d.join(format!("{nanos:020}_{pid}_{seq}.entry"));
        if let Ok(mut f) = OpenOptions::new().write(true).create_new(true).open(&p) {
            f.write_all(entry.as_bytes()).expect("write mock log_exec entry");
            written = true;
            break;
        }
    }
    assert!(written, "failed to allocate unique mock log_exec entry");
}

fn main() {
    let exe = env::current_exe().unwrap();
    let stem = exe
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("unknown")
        .to_string();
    let args: Vec<String> = env::args().skip(1).collect();
    let (bin_cfg, code_hash, subs_json, tag_and_log) = read_sidecar(&exe);
    let mut tl = tag_and_log.splitn(2, '\n');
    let tag = tl.next().unwrap_or("v1");
    let log_file = tl.next().unwrap_or("");
    let bin_name = if bin_cfg == "unknown" { stem.as_str() } else { bin_cfg.as_str() };

    if args.first().map(String::as_str) == Some("--cache-sig") {
        if code_hash == "NO_CACHE_SIG" {
            std::process::exit(2);
        }
        log_exec(log_file, &format!("probe:{bin_name}"));
        println!(
            "{{\"bin\":\"{bin_name}\",\"schema\":1,\"code_sem_hash\":\"{code_hash}\",\"sub_hashes\":{subs_json},\"data_hashes\":{{}}}}"
        );
        return;
    }

    let sub = args.first().map(String::as_str).unwrap_or("");
    log_exec(log_file, &format!("exec:{bin_name}:{sub}"));

    match bin_name {
        "klaw-xml" => {
            let lst = PathBuf::from(arg_val(&args, "--list").unwrap());
            let txt = fs::read_to_string(&lst).unwrap();
            for fpath in txt.lines().filter(|l| !l.is_empty()) {
                let f_json = format!("{fpath:?}");
                let sha_s = "a".repeat(64);
                println!(
                    r#"{{"file":{f_json},"err":null,"law":{{"file":"010203.xml","sha256":"{sha_s}","id":"010203","name":"체크포인트검증법","kind":"법률","effective":"20260101","prom_date":"20251201","org":"법제처","articles":[{{"no":1000,"code":1000,"title":"목적","effective":"20260101","text":"제1조 현행.","paras":[]}}],"amendment":"","roundtrip_checked":1,"roundtrip_ok":1,"structure":"law","eff_clause":null,"addendum":"","addendum_date":"","base_date":"20251201","annex_known":true,"annexes":[],"expiry":{{"targets":[],"skipped":[]}}}}}}"#
                );
            }
        }
        "klaw-resolve" => {
            let out_d = PathBuf::from(arg_val(&args, "--out").unwrap());
            fs::create_dir_all(&out_d).unwrap();
            for f in ["refs.jsonl", "deleg.jsonl", "junyong.jsonl", "annex.jsonl"] {
                fs::write(out_d.join(f), b"").unwrap();
            }
        }
        "klaw-check" => {
            let faults = PathBuf::from(arg_val(&args, "--faults-out").unwrap());
            let refs_out = PathBuf::from(arg_val(&args, "--refs-out").unwrap());
            let stats_out = PathBuf::from(arg_val(&args, "--stats-out").unwrap());
            fs::write(&faults, b"").unwrap();
            fs::write(&refs_out, b"").unwrap();
            fs::write(
                &stats_out,
                br#"{"refs":0,"refs_ok":0,"refs_external":0,"refs_fault":0,"refs_unverifiable":0,"refs_ambig":0,"junyong":0,"check_faults":0,"deleg":0}"#,
            )
            .unwrap();
        }
        "klaw-emit" => match sub {
            "checks" => {
                let out_d = PathBuf::from(arg_val(&args, "--out").unwrap());
                if let Some(mp) = arg_val(&args, "--mutations") {
                    fs::write(mp, b"").unwrap();
                }
                fs::create_dir_all(out_d.join("lean/KLawC/Checks")).unwrap();
                fs::write(out_d.join("check_symbols.json"), br#"{"atoms":{},"acts":{}}"#).unwrap();
                println!(
                    r#"{{"mods":[],"certs_ok":0,"certs_skipped":0,"certs_over_cap":0,"certs_convert_failed":0,"certs_sat":0,"res_skipped":0}}"#
                );
            }
            "penalty" => {
                println!("[]");
            }
            "shards" => {
                let out_d = PathBuf::from(arg_val(&args, "--out").unwrap());
                let sh_dir = out_d.join("lean/KLawC/Shards");
                fs::create_dir_all(&sh_dir).unwrap();
                fs::write(sh_dir.join("S000.lean"), format!("-- shard {tag}\nimport KLawC.Core\nimport KLawC.Theories\nimport KLawC.Laws.B000\n")).unwrap();
                fs::write(
                    out_d.join("lean/KLawC.lean"),
                    "import KLawC.Core\nimport KLawC.Theories\nimport KLawC.Shards.S000\n",
                )
                .unwrap();
                println!(r#"["KLawC.Shards.S000"]"#);
            }
            _ => {
                let out_d = PathBuf::from(arg_val(&args, "--out").unwrap());
                let lean = out_d.join("lean");
                fs::create_dir_all(lean.join("KLawC/Core")).unwrap();
                fs::create_dir_all(lean.join("KLawC/Theories")).unwrap();
                fs::create_dir_all(lean.join("KLawC/Laws")).unwrap();
                for sub_d in [lean.join("KLawC/Core"), lean.join("KLawC/Theories")] {
                    if let Ok(rd) = fs::read_dir(&sub_d) {
                        for ent in rd.flatten() {
                            if ent.path().extension().and_then(|s| s.to_str()) == Some("lean") {
                                let _ = fs::remove_file(ent.path());
                            }
                        }
                    }
                }
                // 실제 klaw-emit 생산자 계약: lakefile.toml·lean-toolchain·lake-manifest.json·
                // 커널 루트 Core/Theories/AuditCmd 를 쓴다(lakefile.lean 은 쓰지 않는다).
                fs::write(lean.join("lakefile.toml"), "-- lakefile\n").unwrap();
                fs::write(lean.join("lean-toolchain"), "leanprover/lean4:v4.35.0\n").unwrap();
                fs::write(
                    lean.join("lake-manifest.json"),
                    "{\"version\": \"1.3.0\", \"packagesDir\": \".lake/packages\", \"packages\": [], \"name\": \"klawc\", \"lakeDir\": \".lake\", \"fixedToolchain\": false}\n",
                )
                .unwrap();
                fs::write(lean.join("KLawC/AuditCmd.lean"), "-- audit cmd\n").unwrap();
                if tag == "empty_mods_no_core" {
                    let _ = fs::remove_file(lean.join("KLawC/Core.lean"));
                    fs::write(lean.join("KLawC/Theories.lean"), "-- theories\n").unwrap();
                    println!("[]");
                } else {
                    fs::write(lean.join("KLawC/Core.lean"), "-- core\n").unwrap();
                    fs::write(lean.join("KLawC/Theories.lean"), "-- theories\n").unwrap();
                    fs::write(lean.join("KLawC/Laws/B000.lean"), format!("-- laws {tag}\n")).unwrap();
                    // 실제 생산자 계약: 인용이 있으면 Refs/R*.lean, 날짜·기간 결함이
                    // 있으면 Dates.lean·Periods.lean 을 쓰고 모듈 목록에 넣는다.
                    fs::create_dir_all(lean.join("KLawC/Refs")).unwrap();
                    fs::write(lean.join("KLawC/Refs/R000.lean"), format!("-- refs {tag}\n")).unwrap();
                    fs::write(lean.join("KLawC/Dates.lean"), "-- dates\n").unwrap();
                    fs::write(lean.join("KLawC/Periods.lean"), "-- periods\n").unwrap();
                    println!(r#"["KLawC.Core","KLawC.Theories","KLawC.Laws.B000","KLawC.Refs.R000","KLawC.Dates","KLawC.Periods"]"#);
                }
            }
        },
        "klaw-tables" => {
            let out_d = PathBuf::from(arg_val(&args, "--out").unwrap());
            fs::create_dir_all(&out_d).unwrap();
            for f in [
                "brackets.jsonl",
                "equiv.jsonl",
                "surcharges.jsonl",
                "amend_impact.jsonl",
                "quorum.jsonl",
                "deleg.jsonl",
                "mirrors.jsonl",
                "limitation.jsonl",
                "hours.jsonl",
            ] {
                if f == "brackets.jsonl" {
                    fs::write(
                        out_d.join(f),
                        format!("{{\"_meta\":true,\"tables_tag\":\"{tag}\"}}\n"),
                    )
                    .unwrap();
                } else {
                    fs::write(out_d.join(f), b"").unwrap();
                }
            }
            println!(
                r#"{{"run":{{"tmods":[],"emods":[],"mmods":[],"equiv":{{"pairs":0,"ok":0,"counterexample":0,"hold":0}},"mirror":{{"paired":0,"items":0,"unmatched":0,"articlesFlagged":0,"sunsetPassed":0,"noCounterpart":0}},"tax":{{"tables":0,"read":0,"rows":0,"row_failed":0,"faults":0}},"tax_grades":[]}},"deleg":{{"mods":[],"line":"[4d deleg] ok"}},"surch":{{"mods":[],"line":"[4e surch] ok"}},"limit":{{"mods":[],"line":"[4g limit] ok"}},"amend":{{"ais":0,"ast":{{"classifications":{{}}}},"amods":[]}},"quorum":{{"mods":[],"line":"[4h quorum] ok"}},"hours":{{"mods":[],"line":"[4i hours] ok"}}}}"#
            );
        }
        "klaw-num" => match sub {
            "caps" => {
                let out_d = PathBuf::from(arg_val(&args, "--out").unwrap());
                fs::write(out_d.join("caps.jsonl"), b"").unwrap();
                println!(r#"{{"mods":[],"why":{{}}}}"#);
            }
            "fines" => {
                // writes to stdout
            }
            _ => {}
        },
        "klaw-sem" => {
            let out_d = PathBuf::from(arg_val(&args, "--out").unwrap());
            fs::create_dir_all(out_d.join("sem")).unwrap();
            fs::create_dir_all(out_d.join("shards")).unwrap();
            fs::write(out_d.join("sem/010203.jsonl"), "{\"_meta\":true}\n").unwrap();
            fs::write(out_d.join("shards/shard_000.jsonl"), "").unwrap();
            fs::write(out_d.join("shards/.complete"), "{\"laws\":1,\"files\":1}\n").unwrap();
            let cov = PathBuf::from(arg_val(&args, "--coverage").unwrap());
            let typ = PathBuf::from(arg_val(&args, "--typing").unwrap());
            let rep = PathBuf::from(arg_val(&args, "--report").unwrap());
            let ch = PathBuf::from(arg_val(&args, "--chains-out").unwrap());
            let pen = PathBuf::from(arg_val(&args, "--penalty").unwrap());
            let pen_st = PathBuf::from(arg_val(&args, "--penalty-stats").unwrap());
            fs::write(
                &cov,
                r#"{"laws":1,"articles":1,"units":1,"parsed":1,"coverage":1.0,"ambiguous":0,"by_unit":{},"fail_reason":{},"junyong_edges":0}"#,
            )
            .unwrap();
            fs::write(&typ, b"").unwrap();
            fs::write(&rep, r#"{"laws":1,"cached":0,"errors":0,"junyong_moved":0}"#).unwrap();
            fs::write(&ch, b"{}").unwrap();
            fs::write(&pen, b"").unwrap();
            fs::write(
                &pen_st,
                r#"{"penalty_refs":0,"held_failed":0,"out_of_scope":0,"no_target":0}"#,
            )
            .unwrap();
        }
        "klaw-norm" => {
            let out_d = PathBuf::from(arg_val(&args, "--out").unwrap());
            fs::create_dir_all(&out_d).unwrap();
            for f in [
                "conflicts.jsonl",
                "conflicts.full.jsonl",
                "resolved.jsonl",
                "resolved.full.jsonl",
                "quantity_conflicts.jsonl",
                "farkas_conflicts.jsonl",
                "definition_conflicts.jsonl",
                "conflict_groups.jsonl",
                "certs.jsonl",
            ] {
                fs::write(out_d.join(f), b"").unwrap();
            }
            // tag differentiates v1 vs v2 vs v3 deterministically in abstained.jsonl!
            if tag == "v1" {
                fs::write(out_d.join("abstained.jsonl"), b"").unwrap();
                fs::write(
                    out_d.join("check_stats.json"),
                    r#"{"conflicts":0,"resolved":0,"abstained":0,"certs":0,"quantity_conflicts":0,"definition_conflicts":0,"farkas_conflicts":0,"conflict_groups":0,"capped_pairs":0,"sig_pairs":0,"max_group":0,"qual_order_ambiguous":0,"conflict_counts":{},"group_size":{}}"#,
                )
                .unwrap();
            } else {
                fs::write(
                    out_d.join("abstained.jsonl"),
                    format!("{{\"law\":\"010203\",\"norm_tag\":\"{tag}\"}}\n"),
                )
                .unwrap();
                fs::write(
                    out_d.join("check_stats.json"),
                    r#"{"conflicts":0,"resolved":0,"abstained":1,"certs":0,"quantity_conflicts":0,"definition_conflicts":0,"farkas_conflicts":0,"conflict_groups":0,"capped_pairs":0,"sig_pairs":0,"max_group":0,"qual_order_ambiguous":0,"conflict_counts":{},"group_size":{}}"#,
                )
                .unwrap();
            }
        }
        "klaw-store" => {
            let sd = PathBuf::from(arg_val(&args, "--store").unwrap());
            fs::create_dir_all(&sd).unwrap();
            fs::write(sd.join("CURRENT"), format!("snap-{tag}\n")).unwrap();
        }
        _ => {}
    }
}
"###;
        fs::write(&mock_src, mock_code).unwrap();
        let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".into());
        let base_bin = dir.join(format!("mock_base{}", std::env::consts::EXE_SUFFIX));
        let st = Command::new(&rustc)
            .arg("--edition=2021")
            .arg(&mock_src)
            .arg("-o")
            .arg(&base_bin)
            .status()
            .expect("compile mock_subbin");
        assert!(st.success(), "mock_subbin compile must succeed");

        let rust_root = dir.join("rust_root");
        let rel_dir = rust_root.join("target").join("release");
        fs::create_dir_all(&rel_dir).unwrap();
        let log_file = dir.join("invocations_dir");
        fs::create_dir_all(&log_file).unwrap();

        let all_mock_bins = [
            "klaw-xml",
            "klaw-resolve",
            "klaw-check",
            "klaw-emit",
            "klaw-tables",
            "klaw-num",
            "klaw-sem",
            "klaw-rec",
            "klaw-norm",
            "klaw-store",
            "klaw-g1-gate",
        ];
        let mut bins_map: HashMap<&'static str, String> = HashMap::new();
        for &bname in &all_mock_bins {
            let dst = rel_dir.join(format!("{bname}{}", std::env::consts::EXE_SUFFIX));
            fs::copy(&base_bin, &dst).unwrap();
        }
        for &(_c, exe) in &BINS {
            let dst = rel_dir.join(format!("{exe}{}", std::env::consts::EXE_SUFFIX));
            bins_map.insert(exe, dst.to_string_lossy().into_owned());
        }

        let write_sig = |bname: &str, code_hash: &str, subs: &str, tag: &str| {
            let dst = rel_dir.join(format!("{bname}{}", std::env::consts::EXE_SUFFIX));
            let sp = PathBuf::from(format!("{}.sig", dst.display()));
            fs::write(
                &sp,
                format!(
                    "{bname}\n{code_hash}\n{subs}\n{tag}\n{}\n",
                    log_file.display()
                ),
            )
            .unwrap();
        };

        let reset_v1_sigs = || {
            for &bname in &all_mock_bins {
                let subs = match bname {
                    "klaw-emit" => r#"{"laws_refs":"emit_lr_v1","checks_shards":"emit_cs_v1"}"#,
                    "klaw-tables" => r#"{"ktax":"t1","kequiv":"e1","kmirror":"m1","kdeleg":"d1","ksurch":"s1","klimit":"l1","kamend":"a1","kquorum":"q1","khours":"h1","ktrty":"ktrty_v1"}"#,
                    "klaw-num" => r#"{"fines":"fines_v1"}"#,
                    "klaw-sem" => r#"{"chains":"sc1","junyong":"sj1","penalty":"sp1","rec":"sr1","worker":"sw1"}"#,
                    _ => "{}",
                };
                write_sig(bname, &format!("{bname}_hash_v1"), subs, "v1");
            }
        };
        reset_v1_sigs();

        // Prepare real parseable Korean law XML fixture so stage_parse runs natively via klaw_xml crate!
        let raw_dir = dir.join("raw");
        fs::create_dir_all(&raw_dir).unwrap();
        let xml_body = r#"<?xml version="1.0" encoding="UTF-8"?>
<법령 법령키="0102032026010100001">
  <기본정보>
    <법령ID>010203</법령ID>
    <법령명_한글>체크포인트검증법</법령명_한글>
    <법종구분 법종구분코드="A0002">법률</법종구분>
    <소관부처>법제처</소관부처>
    <공포일자>20251201</공포일자>
    <시행일자>20260101</시행일자>
  </기본정보>
  <조문>
    <조문단위 조문키="0001001">
      <조문번호>1</조문번호>
      <조문여부>조문</조문여부>
      <조문제목>목적</조문제목>
      <조문시행일자>20260101</조문시행일자>
      <조문내용>제1조(목적) 이 법은 단계별 서명 게이트를 검증함을 목적으로 한다.</조문내용>
    </조문단위>
  </조문>
</법령>"#;
        fs::write(raw_dir.join("010203.xml"), xml_body.as_bytes()).unwrap();

        let lean_kernel_dir = dir.join("kernel_src");
        fs::create_dir_all(&lean_kernel_dir).unwrap();
        fs::write(lean_kernel_dir.join("Core.lean"), "-- kernel\n").unwrap();

        let mk_env = || -> Env {
            let mut probe = json!({
                "pipeline_ver": PIPELINE_VER_BASE,
                "parse_cache_ver": PARSE_CACHE_VER_BASE,
                "parse_ctx_ver": PARSE_CTX_VER_BASE,
                "sem_version": SEM_VER_BASE,
                "rec_ver": "rec_v1",
                "knp_hash": "knp_v1",
                "kiwi_args": Value::Null,
                "kiwi_why": "test",
                "kiwi_lib_version": "0.25.0",
                "orjson": true,
                "lean_src": lean_kernel_dir.to_string_lossy(),
                "lean_toolchain": "leanprover/lean4:v4.35.0",
                "group_schema": 2,
                "np_avail": false
            });
            let bs = stage_ckpt::collect_bin_cache_sigs(&bins_map, &rust_root);
            probe["bin_sigs"] = serde_json::to_value(&bs).unwrap();
            Env {
                rust_root: rust_root.clone(),
                bins: bins_map.clone(),
                probe,
            }
        };

        let take_execs = || -> Vec<String> {
            let mut entries = Vec::new();
            if let Ok(rd) = fs::read_dir(&log_file) {
                let mut paths: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
                paths.sort();
                for ep in paths {
                    if let Ok(s) = fs::read_to_string(&ep) {
                        let t = s.trim();
                        if t.starts_with("exec:") {
                            entries.push(t.to_string());
                        }
                    }
                    let _ = fs::remove_file(&ep);
                }
            }
            entries
        };

        let compare_dirs_zero_diff = |inc_out: &Path, cold_out: &Path| {
            let walk_rel = |root: &Path| -> BTreeMap<String, Vec<u8>> {
                let mut map = BTreeMap::new();
                let mut stack = vec![root.to_path_buf()];
                while let Some(d) = stack.pop() {
                    for ent in fs::read_dir(&d).unwrap().flatten() {
                        let p = ent.path();
                        let rel = p
                            .strip_prefix(root)
                            .unwrap()
                            .to_string_lossy()
                            .replace('\\', "/");
                        if rel == "build_stages.json" || rel == "incremental.json" || rel == ".lake" || rel.starts_with(".lake/") {
                            continue;
                        }
                        let md = fs::symlink_metadata(&p).unwrap();
                        if md.file_type().is_symlink() {
                            if p.is_dir() {
                                stack.push(p);
                            }
                        } else if md.is_dir() {
                            stack.push(p);
                        } else if md.is_file() {
                            map.insert(rel, fs::read(&p).unwrap());
                        }
                    }
                }
                map
            };
            assert_eq!(fs::read_to_string(inc_out.join("incremental.json")).unwrap(), "{\"changed\": [], \"dirty\": []}");
            let m_inc = walk_rel(inc_out);
            let m_cold = walk_rel(cold_out);
            let keys_inc: Vec<&String> = m_inc.keys().collect();
            let keys_cold: Vec<&String> = m_cold.keys().collect();
            assert_eq!(keys_inc, keys_cold, "output file sets must match identically");
            for (k, v_inc) in &m_inc {
                let v_cold = &m_cold[k];
                if k == "state.json" {
                    let mut j_inc: Value = serde_json::from_slice(v_inc).unwrap();
                    let mut j_cold: Value = serde_json::from_slice(v_cold).unwrap();
                    // cache_dir argument string differs between inc cache and cold cache; everything else must match
                    j_inc["args_sig"] = Value::Null;
                    j_cold["args_sig"] = Value::Null;
                    assert_eq!(j_inc, j_cold, "state.json semantic content mismatch");
                } else {
                    assert_eq!(v_inc, v_cold, "0-Diff byte mismatch on {k}");
                }
            }
        };

        let cache_dir = dir.join("cache_inc");
        let out_inc = dir.join("out_inc");
        let store_inc = dir.join("store_inc");

        let mk_args = |out_p: &Path, cache_p: &Path, store_p: Option<&Path>| -> Args {
            let mut v = vec![
                "all".into(),
                "--raw".into(),
                raw_dir.to_string_lossy().into(),
                "--out".into(),
                out_p.to_string_lossy().into(),
                "--cache-dir".into(),
                cache_p.to_string_lossy().into(),
                "--date".into(),
                "20261219".into(),
                "--incremental".into(),
                "--jobs".into(),
                "1".into(),
            ];
            if let Some(sp) = store_p {
                v.push("--store".into());
                v.push(sp.to_string_lossy().into());
            }
            parse_args(&v)
        };

        // 0. Initial Cold Build (v1)
        let _ = take_execs();
        let t_cold0 = Instant::now();
        let mut b0 = Build::new(mk_args(&out_inc, &cache_dir, Some(&store_inc)), mk_env()).unwrap();
        let stopped0 = run_build(&mut b0).expect("initial build v1");
        let cold_ms = t_cold0.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(stopped0, None);
        let execs0 = take_execs();
        assert!(execs0.iter().any(|x| x.starts_with("exec:klaw-resolve:")));
        assert!(execs0.iter().any(|x| x.starts_with("exec:klaw-norm:")));
        assert!(execs0.iter().any(|x| x.starts_with("exec:klaw-store:")));
        assert!(
            cache_dir.join("stage_ckpt/manifest.json").is_file(),
            "<cache>/stage_ckpt/manifest.json must be persisted"
        );

        // 1. Negative Control A: Comment-only recompile (mtime changed on binaries, --cache-sig unchanged)
        for bname in ["klaw-xml", "klaw-sem", "klaw-norm", "klaw-emit", "klaw-store"] {
            let p = rel_dir.join(format!("{bname}{}", std::env::consts::EXE_SUFFIX));
            File::options()
                .write(true)
                .open(&p)
                .unwrap()
                .set_modified(
                    std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_950_000_000),
                )
                .unwrap();
        }
        let t_fast0 = Instant::now();
        let mut b_neg1 = Build::new(mk_args(&out_inc, &cache_dir, Some(&store_inc)), mk_env()).unwrap();
        let stopped_neg1 = run_build(&mut b_neg1).expect("negative control mtime-only");
        let fast_unchanged_ms = t_fast0.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(stopped_neg1.as_deref(), Some("fast_unchanged"));
        let execs_neg1 = take_execs();
        assert!(
            execs_neg1.is_empty(),
            "comment-only mtime change must spawn 0 stage executions, got: {execs_neg1:?}"
        );

        // 2. Negative Control B: Unrelated binary (klaw-g1-gate) & unused ktrty sub-hash change
        write_sig("klaw-g1-gate", "klaw-g1-gate_hash_v99", "{}", "v99");
        write_sig(
            "klaw-tables",
            "klaw-tables_hash_v99_ktrty_only",
            r#"{"ktax":"t1","kequiv":"e1","kmirror":"m1","kdeleg":"d1","ksurch":"s1","klimit":"l1","kamend":"a1","kquorum":"q1","khours":"h1","ktrty":"ktrty_CHANGED"}"#,
            "v1",
        );
        let mut b_neg2 = Build::new(mk_args(&out_inc, &cache_dir, Some(&store_inc)), mk_env()).unwrap();
        let stopped_neg2 = run_build(&mut b_neg2).expect("negative control unrelated subhash");
        assert_eq!(stopped_neg2.as_deref(), Some("fast_unchanged"));
        let execs_neg2 = take_execs();
        assert!(
            execs_neg2.is_empty(),
            "unused trty subhash / unrelated binary change must spawn 0 stage executions, got: {execs_neg2:?}"
        );

        // 3. Positive Scenario (a): klaw-norm alone changed to v2 -> skip parse..sem (0s), rerun norm+shards+store, byte 0-Diff vs cold
        write_sig("klaw-norm", "klaw-norm_hash_v2", "{}", "v2");
        let mut b_pos_a = Build::new(mk_args(&out_inc, &cache_dir, Some(&store_inc)), mk_env()).unwrap();
        let stopped_a = run_build(&mut b_pos_a).expect("positive (a) klaw-norm v2");
        assert_eq!(stopped_a, None);
        let execs_a = take_execs();
        for skipped_bin in ["exec:klaw-resolve:", "exec:klaw-check:", "exec:klaw-tables:", "exec:klaw-sem:"] {
            assert!(
                !execs_a.iter().any(|x| x.starts_with(skipped_bin)),
                "upstream stage {skipped_bin} must be skipped on klaw-norm-only change, got: {execs_a:?}"
            );
        }
        assert!(
            !execs_a.iter().any(|x| x == "exec:klaw-emit:--laws"),
            "emit laws must be skipped on klaw-norm-only change, got: {execs_a:?}"
        );
        assert!(execs_a.iter().any(|x| x.starts_with("exec:klaw-norm:")));
        for st_skip in ["parse", "resolve", "incremental", "check", "emit", "tables", "sem"] {
            assert!(
                b_pos_a.ckpt.skipped_stages.contains(&st_skip.to_string()),
                "expected {st_skip} in skipped_stages: {:?}",
                b_pos_a.ckpt.skipped_stages
            );
        }

        let out_cold_a = dir.join("out_cold_a");
        let cache_cold_a = dir.join("cache_cold_a");
        let store_cold_a = dir.join("store_cold_a");
        let mut b_cold_a =
            Build::new(mk_args(&out_cold_a, &cache_cold_a, Some(&store_cold_a)), mk_env()).unwrap();
        run_build(&mut b_cold_a).expect("cold build a");
        let _ = take_execs();
        compare_dirs_zero_diff(&out_inc, &out_cold_a);
        assert_eq!(
            fs::read(store_inc.join("CURRENT")).unwrap(),
            fs::read(store_cold_a.join("CURRENT")).unwrap()
        );

        // 4. Positive Scenario (b): klaw-store alone changed to v2 -> skip stages 1..11 (parse..shards), rerun ONLY state/store
        write_sig("klaw-store", "klaw-store_hash_v2", "{}", "v2");
        let t_skip_b0 = Instant::now();
        let mut b_pos_b = Build::new(mk_args(&out_inc, &cache_dir, Some(&store_inc)), mk_env()).unwrap();
        let stopped_b = run_build(&mut b_pos_b).expect("positive (b) klaw-store v2");
        let store_only_skip_ms = t_skip_b0.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(stopped_b, None);
        let execs_b = take_execs();
        assert_eq!(
            execs_b,
            vec!["exec:klaw-store:ingest".to_string()],
            "klaw-store-only change must skip all upstream binaries and execute ONLY klaw-store ingest"
        );
        for st_skip in [
            "parse",
            "resolve",
            "incremental",
            "check",
            "emit",
            "tables",
            "sem",
            "norm_checks",
            "shards",
        ] {
            assert!(b_pos_b.ckpt.skipped_stages.contains(&st_skip.to_string()));
        }
        assert_eq!(fs::read_to_string(store_inc.join("CURRENT")).unwrap(), "snap-v2\n");

        // 5. Positive Scenario (c-1): Same-length 1-byte corruption in OUT/brackets.jsonl with NO binary change -> auto-detected & healed to 0-Diff
        let corrupted_brackets = "{\"_meta\":true,\"tables_tag\":\"XX\"}\n";
        fs::write(out_inc.join("brackets.jsonl"), corrupted_brackets.as_bytes()).unwrap();
        let mut b_pos_c1 = Build::new(mk_args(&out_inc, &cache_dir, Some(&store_inc)), mk_env()).unwrap();
        let stopped_c1 = run_build(&mut b_pos_c1).expect("positive (c-1) corrupt brackets.jsonl");
        assert_eq!(
            stopped_c1, None,
            "1-byte output corruption must NOT vacuously hit fast_unchanged (INV-03)"
        );
        let execs_c1 = take_execs();
        assert!(
            execs_c1.iter().any(|x| x.starts_with("exec:klaw-tables:")),
            "corrupted brackets.jsonl must trigger klaw-tables re-execution: {execs_c1:?}"
        );
        assert!(
            !execs_c1.iter().any(|x| x.starts_with("exec:klaw-resolve:")),
            "intact upstream resolve must still be skipped: {execs_c1:?}"
        );
        compare_dirs_zero_diff(&out_inc, &out_cold_a);

        // 6. Positive Scenario (c-2): Checkpoint blob deleted (resolve/refs.jsonl) + klaw-norm v3 -> parse skips, resolve+downstream rerun & 0-Diff
        let sk = stage_ckpt::compute_slice_key(&b_pos_c1);
        let refs_blob = cache_dir
            .join("stage_ckpt")
            .join("blobs")
            .join(&sk)
            .join("resolve")
            .join("refs.jsonl");
        assert!(refs_blob.is_file());
        fs::remove_file(&refs_blob).unwrap();
        write_sig("klaw-norm", "klaw-norm_hash_v3", "{}", "v3");

        let mut b_pos_c2 = Build::new(mk_args(&out_inc, &cache_dir, Some(&store_inc)), mk_env()).unwrap();
        run_build(&mut b_pos_c2).expect("positive (c-2) missing resolve blob");
        let execs_c2 = take_execs();
        assert!(
            b_pos_c2.ckpt.skipped_stages.contains(&"parse".to_string()),
            "intact parse checkpoint must still skip"
        );
        assert!(
            execs_c2.iter().any(|x| x.starts_with("exec:klaw-resolve:")),
            "missing resolve blob must trigger klaw-resolve re-execution: {execs_c2:?}"
        );

        let out_cold_c2 = dir.join("out_cold_c2");
        let cache_cold_c2 = dir.join("cache_cold_c2");
        let store_cold_c2 = dir.join("store_cold_c2");
        let mut b_cold_c2 = Build::new(
            mk_args(&out_cold_c2, &cache_cold_c2, Some(&store_cold_c2)),
            mk_env(),
        )
        .unwrap();
        run_build(&mut b_cold_c2).expect("cold build c2");
        let _ = take_execs();
        compare_dirs_zero_diff(&out_inc, &out_cold_c2);

        // 7. B2 Non-Vacuous Manifest Guard + Simultaneous Output Corruption:
        //    Deleting stage_ckpt/manifest.json while corrupting brackets.jsonl MUST defeat fast_unchanged and heal back to cold 0-Diff!
        fs::remove_file(cache_dir.join("stage_ckpt/manifest.json")).unwrap();
        fs::write(
            out_inc.join("brackets.jsonl"),
            b"{\"_meta\":true,\"tables_tag\":\"YY\"}\n",
        )
        .unwrap();
        let mut b_no_mf = Build::new(mk_args(&out_inc, &cache_dir, Some(&store_inc)), mk_env()).unwrap();
        assert!(
            !stage_ckpt::verify_fast_unchanged_guard(&b_no_mf),
            "missing stage_ckpt/manifest.json must NEVER vacuously pass verify_fast_unchanged_guard (INV-03)"
        );
        let stopped_no_mf = run_build(&mut b_no_mf).expect("rebuild when manifest missing + output corrupted");
        assert_eq!(stopped_no_mf, None);
        let execs_no_mf = take_execs();
        assert!(
            execs_no_mf.iter().any(|x| x.starts_with("exec:klaw-tables:")),
            "missing manifest + corrupted brackets.jsonl must re-execute klaw-tables: {execs_no_mf:?}"
        );
        assert!(cache_dir.join("stage_ckpt/manifest.json").is_file());
        compare_dirs_zero_diff(&out_inc, &out_cold_c2);

        // 7b. B3 Extra Stale File in lean/KLawC/Core:
        //     Injecting an unexpected .lean file into lean/KLawC/Core MUST defeat fast_unchanged, re-run emit, prune the stale file, and restore 0-Diff!
        let stale_core_file = out_inc.join("lean/KLawC/Core/StaleExtra.lean");
        fs::write(&stale_core_file, b"-- injected stale core file\n").unwrap();
        let mut b_stale_core = Build::new(mk_args(&out_inc, &cache_dir, Some(&store_inc)), mk_env()).unwrap();
        let stopped_stale_core = run_build(&mut b_stale_core).expect("rebuild on stale Core file");
        assert_eq!(
            stopped_stale_core, None,
            "extra stale file in lean/KLawC/Core must defeat fast_unchanged"
        );
        let execs_stale_core = take_execs();
        assert!(
            execs_stale_core.iter().any(|x| x == "exec:klaw-emit:--laws"),
            "extra stale file in lean/KLawC/Core must force emit stage re-execution: {execs_stale_core:?}"
        );
        assert!(
            !stale_core_file.exists(),
            "re-executed emit stage must prune StaleExtra.lean from lean/KLawC/Core"
        );
        compare_dirs_zero_diff(&out_inc, &out_cold_c2);

        // 7c. B2/B3 Empty-Mods Emit + Missing Core.lean Refuses Checkpoint & Rejects Skip/fast_unchanged:
        //     Even if klaw-emit returns `[]` (empty mods), `b.emit_ran == true` requires Core.lean/Theories.lean/AuditCmd.lean/lakefile.toml/lean-toolchain,
        //     so checkpoint recording rejects `emit` and the next identical build MUST NOT hit fast_unchanged or skip `emit`!
        write_sig(
            "klaw-emit",
            "klaw-emit_hash_empty_no_core",
            r#"{"laws_refs":"emit_lr_bad","checks_shards":"emit_cs_v1"}"#,
            "empty_mods_no_core",
        );
        let mut b_bad_emit = Build::new(mk_args(&out_inc, &cache_dir, Some(&store_inc)), mk_env()).unwrap();
        assert_eq!(run_build(&mut b_bad_emit).expect("run bad emit 1"), None);
        let _ = take_execs();
        let mut b_bad_emit2 = Build::new(mk_args(&out_inc, &cache_dir, Some(&store_inc)), mk_env()).unwrap();
        assert!(
            !stage_ckpt::verify_fast_unchanged_guard(&b_bad_emit2),
            "missing Core.lean on empty-mods emit must refuse emit checkpoint and defeat fast_unchanged"
        );
        assert_eq!(run_build(&mut b_bad_emit2).expect("run bad emit 2"), None);
        let execs_bad_emit2 = take_execs();
        assert!(
            execs_bad_emit2.iter().any(|x| x == "exec:klaw-emit:--laws"),
            "unchkpted empty-mods emit missing Core.lean must re-execute klaw-emit on next run: {execs_bad_emit2:?}"
        );
        write_sig(
            "klaw-emit",
            "klaw-emit_hash_v1",
            r#"{"laws_refs":"emit_lr_v1","checks_shards":"emit_cs_v1"}"#,
            "v1",
        );
        let mut b_rec_emit = Build::new(mk_args(&out_inc, &cache_dir, Some(&store_inc)), mk_env()).unwrap();
        assert_eq!(run_build(&mut b_rec_emit).expect("recover after failed emit"), None);
        let _ = take_execs();
        compare_dirs_zero_diff(&out_inc, &out_cold_c2);

        // 7d. BLK-8: 이전 빌드가 중간 중단(completed=false, running=parse)으로 남아 prev_incomplete 여도
        //     단계 서명·산출물 해시 검증을 통과한 단계는 try_skip 으로 재개 스킵되고 바이트 0-Diff 다.
        {
            let bs_path = out_inc.join("build_stages.json");
            let mut st: Value = serde_json::from_slice(&fs::read(&bs_path).unwrap()).unwrap();
            st["completed"] = Value::Bool(false);
            st["running"] = Value::String("parse".into());
            fs::write(&bs_path, serde_json::to_vec(&st).unwrap()).unwrap();
            assert!(is_prev_build_incomplete(&out_inc));
            let _ = take_execs();
            let mut b_resume = Build::new(mk_args(&out_inc, &cache_dir, Some(&store_inc)), mk_env()).unwrap();
            let stopped_r = run_build(&mut b_resume).expect("resume after incomplete");
            assert_eq!(stopped_r, None);
            let execs_r = take_execs();
            assert!(
                execs_r.is_empty(),
                "prev_incomplete resume must reuse hash-verified stages without re-execution, got: {execs_r:?}"
            );
            for st_skip in ["parse", "resolve", "incremental", "check", "emit", "tables", "sem", "norm_checks", "shards"] {
                assert!(
                    b_resume.ckpt.skipped_stages.contains(&st_skip.to_string()),
                    "expected {st_skip} skipped in prev_incomplete resume: {:?}",
                    b_resume.ckpt.skipped_stages
                );
            }
            compare_dirs_zero_diff(&out_inc, &out_cold_c2);
        }

        // 8. B4/N4 No-`--cache-sig` Fallback Binary Rotation:
        //    When a binary exits non-zero on `--cache-sig` (`NO_CACHE_SIG`), native_probe_with_bins MUST fold its
        //    streaming Fallback SHA-256 into `parse_cache_ver` / `sem_version` AND `StageSigs`!
        let probe_all_sem = native_probe_with_bins(&rust_root, &bins_map).unwrap();
        let probe_ms = probe_all_sem
            .get("bin_sigs_probe_ms")
            .and_then(Value::as_f64)
            .expect("bin_sigs_probe_ms must be recorded");
        eprintln!(
            "[1017-perf] bin_sigs_probe_ms={probe_ms:.3} cold_ms={cold_ms:.3} fast_unchanged_ms={fast_unchanged_ms:.3} store_only_skip_ms={store_only_skip_ms:.3}"
        );
        write_sig("klaw-sem", "NO_CACHE_SIG", "{}", "v3");
        let probe_fb1 = native_probe_with_bins(&rust_root, &bins_map).unwrap();
        assert!(probe_fb1.get("bin_sigs_probe_ms").and_then(Value::as_f64).is_some());
        let sem_exe_p = rel_dir.join(format!("klaw-sem{}", std::env::consts::EXE_SUFFIX));
        let fixed_mt = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_900_000_000);
        File::options().write(true).open(&sem_exe_p).unwrap().set_modified(fixed_mt).unwrap();
        let probe_fb1_mt = native_probe_with_bins(&rust_root, &bins_map).unwrap();
        // Append trailing byte to klaw-sem binary while keeping mtime identical -> content_sha256 MUST rotate sem_version!
        {
            let mut f = fs::OpenOptions::new().append(true).open(&sem_exe_p).unwrap();
            f.write_all(b"\0").unwrap();
            f.set_modified(fixed_mt).unwrap();
        }
        let probe_fb2_mt = native_probe_with_bins(&rust_root, &bins_map).unwrap();
        assert_ne!(
            probe_fb1_mt["sem_version"],
            probe_fb2_mt["sem_version"],
            "Fallback (no --cache-sig) binary byte change MUST rotate sem_version even with identical mtime (#1017 B4)"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn stage0_repro_2nd_cfg_test_non_item_positions_must_not_swallow_production() {
        use super::buildsig;
        // 반례 1: 구조체 필드 `#[cfg(test)]` 뒤 생산 필드 타입 변경이 정규화에서 사라지면 안 된다.
        let s1 = "struct S { #[cfg(test)] a: u32, b: u32 }\nfn keep() -> u32 { 1 }";
        let s2 = "struct S { #[cfg(test)] a: u32, b: u64 }\nfn keep() -> u32 { 1 }";
        assert_ne!(
            buildsig::strip_rust_for_hash(s1),
            buildsig::strip_rust_for_hash(s2),
            "struct field #[cfg(test)] must not swallow the following production field type"
        );

        // 반례 2: 열거형 변형 `#[cfg(test)]` 뒤 생산 변형 변경이 사라지면 안 된다.
        let e1 = "enum E { #[cfg(test)] A, B(u32) }";
        let e2 = "enum E { #[cfg(test)] A, B(u64) }";
        assert_ne!(
            buildsig::strip_rust_for_hash(e1),
            buildsig::strip_rust_for_hash(e2),
            "enum variant #[cfg(test)] must not swallow the following production variant"
        );

        // 반례 3: match 팔 `#[cfg(test)]` 뒤 생산 팔 값 변경이 사라지면 안 된다.
        let m1 = "fn f(x: u32) -> u32 { match x { #[cfg(test)] 1 => 10, 2 => 20 } }";
        let m2 = "fn f(x: u32) -> u32 { match x { #[cfg(test)] 1 => 10, 2 => 99 } }";
        assert_ne!(
            buildsig::strip_rust_for_hash(m1),
            buildsig::strip_rust_for_hash(m2),
            "match arm #[cfg(test)] must not swallow the following production arm"
        );

        // 양성 대조: 모듈·함수 아이템 위치의 `#[cfg(test)]` 는 종전대로 테스트 전용 변경을 무시해야 한다.
        let p1 = "fn live() -> u32 { 1 }\n#[cfg(test)]\nmod tests { fn t() { assert_eq!(1, 1); } }";
        let p2 = "fn live() -> u32 { 1 }\n#[cfg(test)]\nmod tests { fn t() { assert_eq!(9, 9); } }";
        let p3 = "fn live() -> u32 { 2 }\n#[cfg(test)]\nmod tests { fn t() { assert_eq!(1, 1); } }";
        assert_eq!(buildsig::strip_rust_for_hash(p1), buildsig::strip_rust_for_hash(p2));
        assert_ne!(buildsig::strip_rust_for_hash(p1), buildsig::strip_rust_for_hash(p3));
        // `#[cfg(not(test))]` 는 생산 코드이므로 어느 위치에서도 제거하면 안 된다.
        let n1 = "#[cfg(not(test))]\nfn prod_a() -> u32 { 1 }";
        let n2 = "#[cfg(not(test))]\nfn prod_a() -> u32 { 2 }";
        assert_ne!(buildsig::strip_rust_for_hash(n1), buildsig::strip_rust_for_hash(n2));
        assert!(buildsig::strip_rust_for_hash(n1).contains("not"));
    }

    #[test]
    fn stage0_repro_2nd_toml_dep_specs_must_not_fail_open() {
        use super::buildsig;
        let lock = r#"{"schema":1,"repos":{"klaw-ingest":{"rev":"1111111111111111111111111111111111111111"},"klaw-parser":{"rev":"2222222222222222222222222222222222222222"},"klaw-verify":{"rev":"3333333333333333333333333333333333333333"}}}"#;
        let pack_owned = pack_src_with("pub fn strip_dynamic_fields(x: u32) -> u32 { x + 1 }");
        let pack = test_pack_sources(pack_owned.as_str());
        let mainv = "fn skeleton(c: char) -> u32 { if c == '\"' { 1 } else { 2 } }\nfn context_view(x: u32) -> u32 { x }";

        // (a) 다중행 인라인 테이블의 tag 변경을 놓치면 안 된다.
        let multi_a = "[workspace.dependencies]\nklaw-xml = {\n  git = \"https://example/klaw-ingest\",\n  tag = \"v0.1.1\",\n}\nksem-front = { git = \"https://example/klaw-parser\", tag = \"v0.1.1\" }\nklaw-norm = { git = \"https://example/klaw-verify\", tag = \"v0.1.0\" }\nflate2 = \"1\"\nserde_json = { version = \"1\", features = [\"preserve_order\"] }\n";
        let multi_b = multi_a.replace("tag = \"v0.1.1\",\n}", "tag = \"v0.9.9\",\n}");
        assert_ne!(multi_a, multi_b);
        let sa = buildsig::compute_stage_base_sigs(lock, multi_a, "", TEST_CARGO_LOCK, &pack, mainv, "pipe").unwrap();
        let sb = buildsig::compute_stage_base_sigs(lock, &multi_b, "", TEST_CARGO_LOCK, &pack, mainv, "pipe").unwrap();
        assert_ne!(sa.parse_raw_ver, sb.parse_raw_ver, "multi-line inline table tag change must rotate parse_raw_ver");

        // (b) `[workspace.dependencies.<dep>]` 섹션 형태의 tag 변경을 놓치면 안 된다.
        let sec_a = "[workspace.dependencies.klaw-xml]\ngit = \"https://example/klaw-ingest\"\ntag = \"v0.1.1\"\n[workspace.dependencies]\nksem-front = { git = \"https://example/klaw-parser\", tag = \"v0.1.1\" }\nklaw-norm = { git = \"https://example/klaw-verify\", tag = \"v0.1.0\" }\nflate2 = \"1\"\nserde_json = { version = \"1\", features = [\"preserve_order\"] }\n";
        let sec_b = sec_a.replace("tag = \"v0.1.1\"", "tag = \"v0.9.9\"");
        assert_ne!(sec_a, sec_b);
        let sa = buildsig::compute_stage_base_sigs(lock, sec_a, "", TEST_CARGO_LOCK, &pack, mainv, "pipe").unwrap();
        let sb = buildsig::compute_stage_base_sigs(lock, &sec_b, "", TEST_CARGO_LOCK, &pack, mainv, "pipe").unwrap();
        assert_ne!(sa.parse_raw_ver, sb.parse_raw_ver, "dependency section-form tag change must rotate parse_raw_ver");

        // (c) `[features]` 활성화로 serde_json 기능이 켜지는 변경을 놓치면 안 된다.
        let feat_a = "[workspace.dependencies]\nklaw-xml = { git = \"https://example/klaw-ingest\", tag = \"v0.1.1\" }\nksem-front = { git = \"https://example/klaw-parser\", tag = \"v0.1.1\" }\nklaw-norm = { git = \"https://example/klaw-verify\", tag = \"v0.1.0\" }\nflate2 = \"1\"\nserde_json = { version = \"1\", features = [\"preserve_order\"] }\n[features]\ndefault = []\n";
        let feat_b = feat_a.replace("default = []", "default = [\"serde_json/preserve_order\"]");
        assert_ne!(feat_a, feat_b);
        let sa = buildsig::compute_stage_base_sigs(lock, feat_a, "", TEST_CARGO_LOCK, &pack, mainv, "pipe").unwrap();
        let sb = buildsig::compute_stage_base_sigs(lock, &feat_b, "", TEST_CARGO_LOCK, &pack, mainv, "pipe").unwrap();
        assert_ne!(sa.parse_raw_ver, sb.parse_raw_ver, "features activation must rotate parse_raw_ver");
        assert_ne!(sa.sem_base_ver, sb.sem_base_ver, "features activation must rotate sem_base_ver");

        // (d) 같은 의존성이 다른 섹션에 다시 나올 때 앞선 스펙 변경도 지문에 남아야 한다.
        let dup_a = "[dependencies]\nserde_json = { version = \"1\", features = [\"preserve_order\"] }\n[workspace.dependencies]\nklaw-xml = { git = \"https://example/klaw-ingest\", tag = \"v0.1.1\" }\nksem-front = { git = \"https://example/klaw-parser\", tag = \"v0.1.1\" }\nklaw-norm = { git = \"https://example/klaw-verify\", tag = \"v0.1.0\" }\nflate2 = \"1\"\nserde_json = { version = \"1\" }\n";
        let dup_b = dup_a.replace("features = [\"preserve_order\"]", "features = []");
        assert_ne!(dup_a, dup_b);
        let sa = buildsig::compute_stage_base_sigs(lock, dup_a, "", TEST_CARGO_LOCK, &pack, mainv, "pipe").unwrap();
        let sb = buildsig::compute_stage_base_sigs(lock, &dup_b, "", TEST_CARGO_LOCK, &pack, mainv, "pipe").unwrap();
        assert_ne!(sa.parse_raw_ver, sb.parse_raw_ver, "earlier duplicate dependency spec must not be shadowed");
    }

    #[test]
    fn stage0_repro_2nd_load_files_sha_legacy_zero_wildcard_must_not_reuse_stale_hash() {
        let dir = mk_temp_dir("second_verify_legacy_files_sha");
        let xml = dir.join("law.xml");
        fs::write(&xml, b"<law id=\"A1\"/>").unwrap();
        let md = fs::metadata(&xml).unwrap();
        let mt = md.modified().unwrap().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos() as u64;
        let sha_old = sha256_file(&xml.to_string_lossy()).unwrap();
        let st = dir.join("state.json");
        // 구 형식 files_meta 행: ctime_ns/ino 축이 누락(또는 0)이다.
        fs::write(
            &st,
            json!({
                "files_sha256": { xml.to_string_lossy().into_owned(): sha_old.clone() },
                "files_meta": { xml.to_string_lossy().into_owned(): {"size": md.len(), "mtime_ns": mt} }
            })
            .to_string(),
        )
        .unwrap();
        let wanted = vec![xml.to_string_lossy().into_owned()];
        // 같은 크기·같은 mtime 으로 내용을 바꿔 원자적 교체한다.
        let replacement = dir.join("law_new.xml");
        fs::write(&replacement, b"<law id=\"B2\"/>").unwrap();
        assert_eq!(fs::metadata(&replacement).unwrap().len(), md.len());
        File::options().write(true).open(&replacement).unwrap().set_modified(md.modified().unwrap()).unwrap();
        #[cfg(windows)]
        let _ = fs::remove_file(&xml);
        fs::rename(&replacement, &xml).unwrap();
        #[cfg(any(unix, windows))]
        assert!(
            load_files_sha(&st.to_string_lossy(), &wanted).is_none(),
            "legacy files_meta row without ctime_ns/ino must NOT reuse a stale hash after same-size/mtime replacement"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn inv10_2nd_crate_manifest_cargo_lock_and_malformed_toml_fail_closed() {
        use super::buildsig;
        let lock = r#"{"schema":1,"repos":{"klaw-ingest":{"rev":"1111111111111111111111111111111111111111"},"klaw-parser":{"rev":"2222222222222222222222222222222222222222"},"klaw-verify":{"rev":"3333333333333333333333333333333333333333"}}}"#;
        let root = "[workspace.dependencies]\nklaw-xml = { git = \"https://example/klaw-ingest\", tag = \"v0.1.1\" }\nksem-front = { git = \"https://example/klaw-parser\", tag = \"v0.1.1\" }\nklaw-norm = { git = \"https://example/klaw-verify\", tag = \"v0.1.0\" }\nflate2 = \"1\"\nserde_json = { version = \"1\", features = [\"preserve_order\"] }\n";
        let pack_owned = pack_src_with("pub fn strip_dynamic_fields(x: u32) -> u32 { x + 1 }");
        let pack = test_pack_sources(pack_owned.as_str());
        let mainv = "fn skeleton(c: char) -> u32 { if c == '\"' { 1 } else { 2 } }\nfn context_view(x: u32) -> u32 { x }";

        // 크레이트 매니페스트의 workspace 의존성 피처 추가: serde_json 은 parse_raw·sem 를,
        // klaw-xml 은 parse_raw 만 회전시킨다.
        let crate_base = "[dependencies]\nklaw-xml.workspace = true\nserde_json.workspace = true\n";
        let crate_sj = "[dependencies]\nklaw-xml.workspace = true\nserde_json = { workspace = true, features = [\"preserve_order\"] }\n";
        let crate_xml = "[dependencies]\nklaw-xml = { workspace = true, features = [\"strict\"] }\nserde_json.workspace = true\n";
        let s0 = buildsig::compute_stage_base_sigs(lock, root, crate_base, TEST_CARGO_LOCK, &pack, mainv, "pipe").unwrap();
        let s_sj = buildsig::compute_stage_base_sigs(lock, root, crate_sj, TEST_CARGO_LOCK, &pack, mainv, "pipe").unwrap();
        let s_xml = buildsig::compute_stage_base_sigs(lock, root, crate_xml, TEST_CARGO_LOCK, &pack, mainv, "pipe").unwrap();
        assert_ne!(s0.parse_raw_ver, s_sj.parse_raw_ver, "crate manifest serde_json feature must rotate parse_raw");
        assert_ne!(s0.sem_base_ver, s_sj.sem_base_ver, "crate manifest serde_json feature must rotate sem");
        assert_ne!(s0.parse_raw_ver, s_xml.parse_raw_ver, "crate manifest klaw-xml feature must rotate parse_raw");
        assert_eq!(s0.sem_base_ver, s_xml.sem_base_ver, "klaw-xml feature change must not rotate sem");
        assert_eq!(s0.knp_src_hash, s_xml.knp_src_hash, "klaw-xml feature change must not rotate knp");

        // Cargo.lock 의 klaw-xml 확정 rev/source 변경은 parse_raw 만, ksem-front 변경은 sem/knp 만,
        // 무관 패키지(regex) 변경은 전 서명을 유지한다.
        let lk = |xml_rev: &str, ksem_rev: &str, regex_ver: &str| -> String {
            format!(
                "version = 3\n\n[[package]]\nname = \"klaw-xml\"\nversion = \"0.1.0\"\nsource = \"git+https://example/klaw-ingest?tag=v0.1.1#{xml_rev}\"\n\n[[package]]\nname = \"ksem-front\"\nversion = \"0.1.0\"\nsource = \"git+https://example/klaw-parser?tag=v0.1.1#{ksem_rev}\"\n\n[[package]]\nname = \"klaw-norm\"\nversion = \"0.1.0\"\n\n[[package]]\nname = \"serde_json\"\nversion = \"1.0.0\"\n\n[[package]]\nname = \"regex\"\nversion = \"{regex_ver}\"\nsource = \"registry+https://github.com/rust-lang/crates.io-index\"\n"
            )
        };
        let l0 = lk("aaaa", "1111", "1.0.0");
        let lx = lk("bbbb", "1111", "1.0.0");
        let lk2 = lk("aaaa", "2222", "1.0.0");
        let lr = lk("aaaa", "1111", "9.9.9");
        let b0 = buildsig::compute_stage_base_sigs(lock, root, crate_base, &l0, &pack, mainv, "pipe").unwrap();
        let bx = buildsig::compute_stage_base_sigs(lock, root, crate_base, &lx, &pack, mainv, "pipe").unwrap();
        let bk = buildsig::compute_stage_base_sigs(lock, root, crate_base, &lk2, &pack, mainv, "pipe").unwrap();
        let br = buildsig::compute_stage_base_sigs(lock, root, crate_base, &lr, &pack, mainv, "pipe").unwrap();
        assert_ne!(b0.parse_raw_ver, bx.parse_raw_ver);
        assert_eq!(b0.sem_base_ver, bx.sem_base_ver);
        assert_ne!(b0.sem_base_ver, bk.sem_base_ver);
        assert_ne!(b0.knp_src_hash, bk.knp_src_hash);
        assert_eq!(b0.parse_raw_ver, bk.parse_raw_ver);
        assert_eq!(b0, br, "unrelated Cargo.lock package change must not rotate any stage sig");

        // 잘못된 TOML(닫히지 않은 인라인 테이블/문자열)은 빈 지문으로 폴백하지 않고 Err 다.
        assert!(buildsig::extract_toml_dep_specs("[workspace.dependencies]\nklaw-xml = { tag = \"v1\"\n", &["klaw-xml"]).is_err());
        assert!(buildsig::extract_toml_dep_specs("[workspace.dependencies]\nklaw-xml = \"unterminated\n", &["klaw-xml"]).is_err());
        assert!(buildsig::compute_stage_base_sigs(lock, "klaw-xml = {", crate_base, TEST_CARGO_LOCK, &pack, mainv, "pipe").is_err());

        // 이름을 바꾼 의존성(package = "<dep>")과 [patch] 덮어쓰기도 지문에 잡힌다.
        let ren_a = "[dependencies]\nmy_xml = { package = \"klaw-xml\", version = \"0.1\" }\n";
        let ren_b = "[dependencies]\nmy_xml = { package = \"klaw-xml\", version = \"0.2\" }\n";
        assert_ne!(
            buildsig::extract_toml_dep_specs(ren_a, &["klaw-xml"]).unwrap(),
            buildsig::extract_toml_dep_specs(ren_b, &["klaw-xml"]).unwrap(),
            "renamed dependency via package = must be fingerprinted"
        );
        let patch_a = "[patch.crates-io]\nklaw-xml = { path = \"../a\" }\n";
        let patch_b = "[patch.crates-io]\nklaw-xml = { path = \"../b\" }\n";
        assert_ne!(
            buildsig::extract_toml_dep_specs(patch_a, &["serde_json"]).unwrap(),
            buildsig::extract_toml_dep_specs(patch_b, &["serde_json"]).unwrap(),
            "[patch] override must invalidate stage fingerprints"
        );
    }

    #[test]
    fn second_verify_pack_pending_flush_writes_chunks_and_clears_buffer() {
        let dir = mk_temp_dir("second_verify_pending_flush");
        let store = klaw_pack::parse_pack::ParsePackStore::new(dir.join("pack"));
        let mk = |start: u32, n: u32| -> Vec<(String, Vec<u8>)> {
            (start..start + n)
                .map(|k| {
                    let key = format!("{:02x}{k:062x}", k & 0xff);
                    (key, format!("{{\"k\":{k}}}\n").into_bytes())
                })
                .collect()
        };
        let chunk1 = mk(0, 40);
        let chunk2 = mk(40, 40);
        let mut pending = chunk1.clone();
        let mut pending_bytes: usize = pending.iter().map(|(_, v)| v.len()).sum();
        assert!(pending_bytes > 0);
        flush_pack_pending(std::slice::from_ref(&store), &mut pending, &mut pending_bytes, "test").unwrap();
        assert!(pending.is_empty() && pending_bytes == 0, "flush must clear buffer and byte counter");
        pending = chunk2.clone();
        pending_bytes = pending.iter().map(|(_, v)| v.len()).sum();
        flush_pack_pending(std::slice::from_ref(&store), &mut pending, &mut pending_bytes, "test").unwrap();
        assert!(pending.is_empty());
        for (k, v) in chunk1.iter().chain(chunk2.iter()) {
            assert_eq!(store.get(k).as_deref(), Some(v.as_slice()), "chunked flush must preserve all entries (key {k})");
        }
        assert!(pack_pending_should_flush(&vec![(String::new(), Vec::new()); PACK_PENDING_MAX_ENTRIES], 0));
        assert!(pack_pending_should_flush(&[], PACK_PENDING_MAX_BYTES));
        assert!(!pack_pending_should_flush(&[], 0));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_pkl_ctx_hit_migrates_to_ctx_pack_with_marker_and_zstd_record() {
        let dir = mk_temp_dir("legacy_pkl_ctx_migrate");
        let raw_dir = dir.join("raw");
        fs::create_dir_all(&raw_dir).unwrap();
        let ctx_dir = dir.join("ctx");
        fs::create_dir_all(&ctx_dir).unwrap();
        let ctx_xml = ctx_dir.join("ctx_law.xml");
        fs::write(&ctx_xml, b"<law id=\"090001\"/>\n").unwrap();
        let ctx_sha = sha256_file(&ctx_xml.to_string_lossy()).unwrap();

        // legacy `.pkl` 문맥 캐시 항목(1건)을 구형식 그대로 만든다.
        let skel = json!({
            "file": "ctx_law.xml",
            "sha256": ctx_sha,
            "id": "090001",
            "name": "문맥법",
            "kind": "법률",
            "effective": "20260101",
            "prom_date": "",
            "org": "",
            "articles": [],
            "amendment": "",
            "roundtrip_checked": 0,
            "roundtrip_ok": 0,
            "structure": "law",
            "eff_clause": Value::Null,
            "addendum": "",
            "addendum_date": "",
            "base_date": "",
            "annex_known": true,
            "annexes": [],
            "expiry": {"targets": [], "skipped": []},
            "context": true
        });
        let pc_path = dir.join(format!("parse_v_{PARSE_CACHE_VER_BASE}.pkl"));
        let pkl_ver = PARSE_CTX_VER_BASE.to_string();
        let mut w = klaw_pack::pickle::Writer::create(&pc_path.to_string_lossy(), &pkl_ver).unwrap();
        let lp = law_to_pv(&skel).unwrap();
        let idv = json_to_pv_s(&skel["id"]).unwrap();
        let nmv = json_to_pv_s(&skel["name"]).unwrap();
        w.entry(&PV::Str(ctx_sha.clone()), &PV::Tuple(vec![idv, nmv, lp])).unwrap();
        w.finish().unwrap();

        let cache_dir = dir.join("cache");
        fs::create_dir_all(&cache_dir).unwrap();
        let out = dir.join("out");
        let mut bins = HashMap::new();
        bins.insert("klaw-xml", dir.join("sentinel_no_klaw_xml").to_string_lossy().into_owned());
        let probe = json!({
            "pipeline_ver": "p1",
            "parse_cache_ver": PARSE_CACHE_VER_BASE,
            "parse_ctx_ver": PARSE_CTX_VER_BASE,
            "sem_version": "s1",
            "rec_ver": "r1",
            "knp_hash": "k1",
            "kiwi_args": Value::Null,
            "orjson": true,
            "lean_src": "/x",
            "lean_toolchain": "",
            "group_schema": 2,
            "np_avail": false
        });
        let a = parse_args(&[
            "all".into(),
            "--raw".into(), raw_dir.to_string_lossy().into(),
            "--context".into(), ctx_dir.to_string_lossy().into(),
            "--out".into(), out.to_string_lossy().into(),
            "--cache-dir".into(), cache_dir.to_string_lossy().into(),
            "--parse-cache".into(), pc_path.to_string_lossy().into(),
            "--no-lean".into(), "--no-sem".into(),
        ]);
        let mut b = Build::new(a, Env { rust_root: dir.clone(), bins, probe }).unwrap();
        stage_parse(&mut b).expect("legacy pkl ctx hit must be served from pkl without spawning klaw-xml");

        // 양성: legacy pkl 적중이 ctx_pack 으로 이주되어 zstd(2) 레코드로 기록되고, 산출 laws.jsonl 은 file-first 0-Diff 이다.
        let ctx_pack_dir = cache_dir.join(format!("parse_ctx_v_{PARSE_CTX_VER_BASE}"));
        assert!(ctx_pack_dir.is_dir(), "ctx_pack migration directory must exist");
        let store = klaw_pack::parse_pack::ParsePackStore::new(ctx_pack_dir.clone());
        let migrated = store.get(&ctx_sha).expect("ctx_pack must contain migrated legacy entry");
        assert_eq!(migrated, std_line(&klaw_pack::parse_pack::strip_dynamic_fields(&skel)));
        let bucket = klaw_pack::parse_pack::bucket_of_sha(&ctx_sha).unwrap();
        let ent = store.load_index(bucket).live[&ctx_sha].clone();
        let blob = fs::read(ctx_pack_dir.join(klaw_pack::parse_pack::bucket_filename(bucket))).unwrap();
        assert_eq!(blob[ent.offset as usize], klaw_pack::parse_pack::CODEC_ZSTD, "migrated ctx record must use CODEC_ZSTD");

        let laws = fs::read(b.laws_path.as_ref().unwrap()).unwrap();
        let law: Value = serde_json::from_slice(&laws).unwrap();
        assert_eq!(law["file"], "ctx_law.xml");
        assert_eq!(law.as_object().unwrap().keys().next().map(String::as_str), Some("file"));
        assert_eq!(law["sha256"], ctx_sha);

        // 양성: 명시적 이주 마커 형식, 0건이면 마커 없음.
        assert_eq!(legacy_pkl_migration_marker(0), None);
        assert_eq!(legacy_pkl_migration_marker(1).as_deref(), Some("[1 parse] legacy .pkl → ctx_pack 이주: 1건"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn b4_toml_literal_multibyte_and_header_trailing_content_fail_closed() {
        use super::buildsig;
        // 양성: 리터럴('...')·다중행 리터럴('''...''') 안의 멀티바이트 문자가 있어도 패닉 없이 구조 추출한다.
        let lit = "[dependencies]\nserde_json = { version = '1', note = '가나다라 마바사' }\n";
        let a = buildsig::extract_toml_dep_specs(lit, &["serde_json"]).expect("multibyte literal must not panic");
        let lit_b = "[dependencies]\nserde_json = { version = '1', note = '가나다라 마바사 변경' }\n";
        let b = buildsig::extract_toml_dep_specs(lit_b, &["serde_json"]).unwrap();
        assert_ne!(a, b, "multibyte literal change must still be fingerprinted");
        let ml = "[dependencies]\nserde_json = { version = '1', note = '''한글\n리터럴''' }\n";
        assert!(buildsig::extract_toml_dep_specs(ml, &["serde_json"]).is_ok());
        // 음성: 섹션 헤더 뒤 같은 줄의 비주석 내용은 조용히 버리지 않고 Err 로 거부한다.
        assert!(buildsig::extract_toml_dep_specs("[dependencies] serde_json = '1'\n", &["serde_json"]).is_err());
        assert!(buildsig::extract_toml_dep_specs("[dependencies] # 주석\nserde_json = '1'\n", &["serde_json"]).is_ok());
    }

    #[test]
    fn b4_cargo_lock_transitive_dependency_version_rotates_parse_sig() {
        use super::buildsig;
        let lock = r#"{"schema":1,"repos":{"klaw-ingest":{"rev":"1111111111111111111111111111111111111111"},"klaw-parser":{"rev":"2222222222222222222222222222222222222222"},"klaw-verify":{"rev":"3333333333333333333333333333333333333333"}}}"#;
        let root = "[workspace.dependencies]\nklaw-xml = { git = \"https://example/klaw-ingest\", tag = \"v1\" }\nksem-front = { git = \"https://example/klaw-parser\", tag = \"v1\" }\nklaw-norm = { git = \"https://example/klaw-verify\", tag = \"v1\" }\nserde_json = \"1\"\n";
        let crate_toml = "[dependencies]\nserde_json.workspace = true\n";
        let pack_owned = pack_src_with("pub fn strip_dynamic_fields(x: u32) -> u32 { x + 1 }");
        let pack = test_pack_sources(pack_owned.as_str());
        let mainv = "fn skeleton(x: u32) -> u32 { x }\nfn context_view(x: u32) -> u32 { x }";
        // parse_raw_ver 의 직접 의존성 지문은 klaw-xml·serde_json 만 본다(BLK-2).
        // serde_json → serde 전이 의존성 버전 변경이 parse_raw_ver 를 회전시키는지 검증한다.
        let lk = |serde_json_ver: &str, serde_ver: &str, regex_ver: &str| -> String {
            format!(
                "version = 4\n\n[[package]]\nname = \"klaw-xml\"\nversion = \"0.1.0\"\n\n[[package]]\nname = \"ksem-front\"\nversion = \"0.1.0\"\n\n[[package]]\nname = \"klaw-norm\"\nversion = \"0.1.0\"\n\n[[package]]\nname = \"serde_json\"\nversion = \"{serde_json_ver}\"\nsource = \"registry+https://github.com/rust-lang/crates.io-index\"\ndependencies = [\n \"serde\",\n]\n\n[[package]]\nname = \"serde\"\nversion = \"{serde_ver}\"\nsource = \"registry+https://github.com/rust-lang/crates.io-index\"\n\n[[package]]\nname = \"regex\"\nversion = \"{regex_ver}\"\nsource = \"registry+https://github.com/rust-lang/crates.io-index\"\n"
            )
        };
        let s0 = buildsig::compute_stage_base_sigs(lock, root, crate_toml, &lk("1.2.0", "1.0.200", "1.0.0"), &pack, mainv, "pipe").unwrap();
        let s_trans = buildsig::compute_stage_base_sigs(lock, root, crate_toml, &lk("1.2.0", "1.0.210", "1.0.0"), &pack, mainv, "pipe").unwrap();
        let s_dir = buildsig::compute_stage_base_sigs(lock, root, crate_toml, &lk("1.3.0", "1.0.200", "1.0.0"), &pack, mainv, "pipe").unwrap();
        let s_unrel = buildsig::compute_stage_base_sigs(lock, root, crate_toml, &lk("1.2.0", "1.0.200", "9.9.9"), &pack, mainv, "pipe").unwrap();
        assert_ne!(s0.parse_raw_ver, s_trans.parse_raw_ver, "transitive dependency version change must rotate parse_raw_ver");
        assert_ne!(s0.parse_raw_ver, s_dir.parse_raw_ver, "direct dependency version change must rotate parse_raw_ver");
        assert_eq!(s0.parse_raw_ver, s_unrel.parse_raw_ver, "unrelated package outside closure must not rotate");
        // BLK-2: zstd 의존성 버전 변경은 parse_raw_ver 를 회전시키지 않는다(압축 파라미터·크레이트 버전 비포함).
        let with_zstd = |zver: &str| -> String {
            format!("{}\n[[package]]\nname = \"klaw-pack\"\nversion = \"0.1.0\"\ndependencies = [\n \"serde_json\",\n \"zstd-sys\",\n]\n\n[[package]]\nname = \"zstd-sys\"\nversion = \"{zver}\"\nsource = \"registry+https://github.com/rust-lang/crates.io-index\"\ndependencies = [\n \"cc\",\n]\n\n[[package]]\nname = \"cc\"\nversion = \"1.0.0\"\nsource = \"registry+https://github.com/rust-lang/crates.io-index\"\n", lk("1.2.0", "1.0.200", "1.0.0"))
        };
        let z_root = format!("{root}zstd = {{ version = \"0.14\", default-features = false, features = [\"vendored\"] }}\n");
        let z_crate = format!("{crate_toml}klaw-pack.workspace = true\nzstd.workspace = true\n");
        let z_pack = buildsig::KlawPackSources {
            pack_cargo_toml: "[dependencies]\nserde_json.workspace = true\nzstd.workspace = true\n",
            ..pack
        };
        let sz0 = buildsig::compute_stage_base_sigs(lock, &z_root, &z_crate, &with_zstd("2.2.0"), &z_pack, mainv, "pipe").unwrap();
        let sz1 = buildsig::compute_stage_base_sigs(lock, &z_root, &z_crate, &with_zstd("2.3.0"), &z_pack, mainv, "pipe").unwrap();
        assert_eq!(sz0.parse_raw_ver, sz1.parse_raw_ver, "zstd crate version change must not rotate parse_raw_ver (BLK-2)");
        assert_eq!(sz0.pipeline_base_ver, sz1.pipeline_base_ver, "codec-only zstd Cargo.lock change must not rotate pipeline_base_ver (NB-2)");
        assert_ne!(s0.pipeline_base_ver, s_trans.pipeline_base_ver, "semantic transitive dep change must rotate pipeline_base_ver (INV-05)");
        assert_eq!(s0.pipeline_base_ver, s_unrel.pipeline_base_ver, "unrelated Cargo.lock package must not rotate pipeline_base_ver (NB-2)");
    }

    #[test]
    fn b4_classify_rust_block_sibling_blocks_not_misclassified() {
        use super::buildsig;
        // 형제 mod/impl 블록 뒤의 구조체·열거형 필드/변형 위치 cfg(test) 는 아이템으로 오분류되면 안 된다.
        let a = "mod a {} struct S { #[cfg(test)] a: u32, b: u32 }";
        let b = "mod a {} struct S { #[cfg(test)] a: u32, b: u64 }";
        assert_ne!(
            buildsig::strip_rust_for_hash(a),
            buildsig::strip_rust_for_hash(b),
            "struct after sibling mod: production field change must stay in hash"
        );
        let c = "impl X {} enum E { #[cfg(test)] A, B(u32) }";
        let d = "impl X {} enum E { #[cfg(test)] A, B(u64) }";
        assert_ne!(buildsig::strip_rust_for_hash(c), buildsig::strip_rust_for_hash(d));
        // 양성: 구조체 필드의 cfg(test) 아이템은 여전히 제거되고, 모듈 아이템 cfg(test) 도 제거된다.
        let item_only = "mod m { #[cfg(test)] fn t() { } fn prod() { 1 } }";
        assert!(buildsig::strip_rust_for_hash(item_only).contains("prod"));
    }

    #[test]
    fn b3_buildsig_cfg_test_item_bounds_must_not_swallow_production() {
        use super::buildsig;
        // 양성(B3-1): `#[cfg(test)]` 아이템 헤더의 `=`(generic 기본값·연관 타입 바인딩·
        // const-generic 기본값)를 초기화 `=` 로 오인해 뒤따르는 생산 함수를 삼키면 안 된다.
        let prod_pairs: [(&str, &str); 6] = [
            (
                "#[cfg(test)] struct S<T = u8> { a: T } fn prod() -> u32 { 1 }",
                "#[cfg(test)] struct S<T = u8> { a: T } fn prod() -> u32 { 2 }",
            ),
            (
                "#[cfg(test)] struct S<const N: usize = 3> { a: [u8; N] } fn prod() -> u32 { 1 }",
                "#[cfg(test)] struct S<const N: usize = 3> { a: [u8; N] } fn prod() -> u32 { 2 }",
            ),
            (
                "#[cfg(test)] fn t<T>() -> u32 where T: Trait<Item = u8> { 0 } fn prod() -> u32 { 1 }",
                "#[cfg(test)] fn t<T>() -> u32 where T: Trait<Item = u8> { 0 } fn prod() -> u32 { 2 }",
            ),
            (
                "#[cfg(test)] impl Trait<Item = u8> for S { fn m(&self) -> u32 { 0 } } fn prod() -> u32 { 1 }",
                "#[cfg(test)] impl Trait<Item = u8> for S { fn m(&self) -> u32 { 0 } } fn prod() -> u32 { 2 }",
            ),
            (
                "#[cfg(test)] fn t<const N: bool = { 1 < 2 }>() -> u32 { 0 } fn prod() -> u32 { 1 }",
                "#[cfg(test)] fn t<const N: bool = { 1 < 2 }>() -> u32 { 0 } fn prod() -> u32 { 2 }",
            ),
            (
                // 문장 위치 `#[cfg(test)] if let` 은 아이템이 아니므로 제거하지 않고(과잉 무효화),
                // 뒤따르는 생산 코드 변경은 반드시 해시에 남아야 한다. extern fn 본문도 마찬가지다.
                r#"unsafe extern "C" fn prod(x: Option<u32>) -> u32 { #[cfg(test)] if let Some(v) = x { let _ = v; } 1 }"#,
                r#"unsafe extern "C" fn prod(x: Option<u32>) -> u32 { #[cfg(test)] if let Some(v) = x { let _ = v; } 2 }"#,
            ),
        ];
        for (a, b) in prod_pairs {
            assert_ne!(
                buildsig::strip_rust_for_hash(a),
                buildsig::strip_rust_for_hash(b),
                "production change after cfg(test) item must stay in hash: {a}"
            );
        }
        // 음성 대조: 테스트 전용 아이템 내부만 바뀌면 서명은 회전하지 않는다.
        let test_only_pairs: [(&str, &str); 3] = [
            (
                "#[cfg(test)] struct S<T = u8> { a: T } fn prod() -> u32 { 1 }",
                "#[cfg(test)] struct S<T = u8> { a: u64 } fn prod() -> u32 { 1 }",
            ),
            (
                "#[cfg(test)] fn t<T>() -> u32 where T: Trait<Item = u8> { 0 } fn prod() -> u32 { 1 }",
                "#[cfg(test)] fn t<T>() -> u32 where T: Trait<Item = u8> { 9 } fn prod() -> u32 { 1 }",
            ),
            (
                "#[cfg(test)] const K: bool = 1 < 2; fn prod() -> u32 { 1 }",
                "#[cfg(test)] const K: bool = 2 < 1; fn prod() -> u32 { 1 }",
            ),
        ];
        for (a, b) in test_only_pairs {
            assert_eq!(
                buildsig::strip_rust_for_hash(a),
                buildsig::strip_rust_for_hash(b),
                "test-only change must not rotate hash: {a}"
            );
        }
    }

    #[test]
    fn b3_extract_fn_const_generic_signature_must_not_truncate_body() {
        use super::buildsig;
        // 양성(B3-2): const-generic 기본값 안의 비교 `<` 때문에 본문 꼬리가 절단되면 안 된다.
        let a = "fn f<const N: bool = { 1 < 2 }>(x: u32, y: u32) -> u32 { if x > y { 1 } else { 2 } }";
        let b = "fn f<const N: bool = { 1 < 2 }>(x: u32, y: u32) -> u32 { if x > y { 1 } else { 3 } }";
        assert_ne!(
            buildsig::extract_fn_normalized(a, &["f"]).unwrap(),
            buildsig::extract_fn_normalized(b, &["f"]).unwrap(),
            "body tail after const-generic comparison default must be included"
        );
        // 시그니처 자체의 const-generic 기본값 변경도 회전해야 한다.
        let c = "fn f<const N: bool = { 2 < 1 }>(x: u32, y: u32) -> u32 { if x > y { 1 } else { 2 } }";
        assert_ne!(
            buildsig::extract_fn_normalized(a, &["f"]).unwrap(),
            buildsig::extract_fn_normalized(c, &["f"]).unwrap()
        );
        // 시프트·반환 타입 const-generic 인자도 본문을 가리면 안 된다.
        let d = "fn f<const N: usize = { 1 >> 2 }>() -> Foo<{ 3 }> { make(1) }";
        let e = "fn f<const N: usize = { 1 >> 2 }>() -> Foo<{ 3 }> { make(2) }";
        assert_ne!(
            buildsig::extract_fn_normalized(d, &["f"]).unwrap(),
            buildsig::extract_fn_normalized(e, &["f"]).unwrap()
        );
        // 음성 대조: 주석·공백만 다르면 동일하다.
        let f = "fn f<const N: bool = { 1 < 2 }>(x: u32, y: u32) -> u32 { /* 주석 */ if x > y { 1 } else { 2 } }";
        assert_eq!(
            buildsig::extract_fn_normalized(a, &["f"]).unwrap(),
            buildsig::extract_fn_normalized(f, &["f"]).unwrap()
        );
    }

    #[test]
    fn b3_extract_fn_tracks_callee_helpers_transitively() {
        use super::buildsig;
        // 양성(B3-3): 피호출 헬퍼(자유 함수·전이 호출·메서드·매크로·상수·타입) 변경이 회전해야 한다.
        let helper_pairs: [(&str, &str); 6] = [
            (
                "fn main_fn() -> u32 { helper() } fn helper() -> u32 { 1 }",
                "fn main_fn() -> u32 { helper() } fn helper() -> u32 { 2 }",
            ),
            (
                "fn main_fn() -> u32 { a() } fn a() -> u32 { b() } fn b() -> u32 { 1 }",
                "fn main_fn() -> u32 { a() } fn a() -> u32 { b() } fn b() -> u32 { 2 }",
            ),
            (
                "struct S; impl S { fn helper(&self) -> u32 { 1 } fn main_fn(&self) -> u32 { self.helper() } }",
                "struct S; impl S { fn helper(&self) -> u32 { 2 } fn main_fn(&self) -> u32 { self.helper() } }",
            ),
            (
                "macro_rules! helper { () => { 1 } } fn main_fn() -> u32 { helper!() }",
                "macro_rules! helper { () => { 2 } } fn main_fn() -> u32 { helper!() }",
            ),
            (
                "const K: u32 = 1; fn main_fn() -> u32 { K }",
                "const K: u32 = 2; fn main_fn() -> u32 { K }",
            ),
            (
                "type Alias = u8; fn main_fn(x: Alias) -> Alias { x }",
                "type Alias = u16; fn main_fn(x: Alias) -> Alias { x }",
            ),
        ];
        for (a, b) in helper_pairs {
            assert_ne!(
                buildsig::extract_fn_normalized(a, &["main_fn"]).unwrap(),
                buildsig::extract_fn_normalized(b, &["main_fn"]).unwrap(),
                "callee helper change must rotate extract: {a}"
            );
        }
        // 같은 이름의 cfg 변형은 전부 포함한다(한쪽만 고르면 다른 플랫폼 변경을 놓친다).
        let v1 = "#[cfg(unix)] fn main_fn() -> u32 { 1 } #[cfg(windows)] fn main_fn() -> u32 { 2 }";
        let v2 = "#[cfg(unix)] fn main_fn() -> u32 { 1 } #[cfg(windows)] fn main_fn() -> u32 { 3 }";
        assert_ne!(
            buildsig::extract_fn_normalized(v1, &["main_fn"]).unwrap(),
            buildsig::extract_fn_normalized(v2, &["main_fn"]).unwrap()
        );
        // 음성 대조: 무관한 함수·테스트 전용 헬퍼·주석만 바뀌면 회전하지 않는다.
        let n1 = "fn main_fn() -> u32 { helper() } fn helper() -> u32 { 1 } fn unrelated() -> u32 { 9 }";
        let n2 = "fn main_fn() -> u32 { helper() } fn helper() -> u32 { 1 } fn unrelated() -> u32 { 10 }";
        assert_eq!(
            buildsig::extract_fn_normalized(n1, &["main_fn"]).unwrap(),
            buildsig::extract_fn_normalized(n2, &["main_fn"]).unwrap(),
            "unrelated fn change must not rotate extract"
        );
        let t1 = "fn main_fn() -> u32 { helper() } fn helper() -> u32 { 1 } #[cfg(test)] mod tests { fn helper() -> u32 { 9 } }";
        let t2 = "fn main_fn() -> u32 { helper() } fn helper() -> u32 { 1 } #[cfg(test)] mod tests { fn helper() -> u32 { 10 } }";
        assert_eq!(
            buildsig::extract_fn_normalized(t1, &["main_fn"]).unwrap(),
            buildsig::extract_fn_normalized(t2, &["main_fn"]).unwrap(),
            "test-only helper change must not rotate extract"
        );
        // 순환 호출·상수 체인·where 절 시그니처에서도 폐쇄가 끝나고 변경이 회전한다.
        let c1 = "const K: u32 = J; const J: u32 = 1; fn main_fn() -> u32 { helper() + K } fn helper() -> u32 { main_fn2() } fn main_fn2() -> u32 { 1 }";
        let c2 = "const K: u32 = J; const J: u32 = 2; fn main_fn() -> u32 { helper() + K } fn helper() -> u32 { main_fn2() } fn main_fn2() -> u32 { 1 }";
        assert_ne!(
            buildsig::extract_fn_normalized(c1, &["main_fn"]).unwrap(),
            buildsig::extract_fn_normalized(c2, &["main_fn"]).unwrap(),
            "const chain change must rotate extract"
        );
        let w1 = "pub async fn main_fn<T>(x: T) -> u32 where T: Trait<Item = u8> { helper() } fn helper() -> u32 { 1 }";
        let w2 = "pub async fn main_fn<T>(x: T) -> u32 where T: Trait<Item = u8> { helper() } fn helper() -> u32 { 2 }";
        assert_ne!(
            buildsig::extract_fn_normalized(w1, &["main_fn"]).unwrap(),
            buildsig::extract_fn_normalized(w2, &["main_fn"]).unwrap(),
            "where-clause signature must not truncate helper tracking"
        );
        // 자격 호출도 자격자가 같은 파일 모듈·Self 이면 헬퍼를 추적한다.
        let q1 = "mod inner { pub fn helper() -> u32 { 1 } } fn main_fn() -> u32 { inner::helper() }";
        let q2 = "mod inner { pub fn helper() -> u32 { 2 } } fn main_fn() -> u32 { inner::helper() }";
        assert_ne!(
            buildsig::extract_fn_normalized(q1, &["main_fn"]).unwrap(),
            buildsig::extract_fn_normalized(q2, &["main_fn"]).unwrap(),
            "module-qualified helper change must rotate extract"
        );
        let s1 = "struct S; impl S { fn helper() -> u32 { 1 } fn main_fn() -> u32 { Self::helper() } }";
        let s2 = "struct S; impl S { fn helper() -> u32 { 2 } fn main_fn() -> u32 { Self::helper() } }";
        assert_ne!(
            buildsig::extract_fn_normalized(s1, &["main_fn"]).unwrap(),
            buildsig::extract_fn_normalized(s2, &["main_fn"]).unwrap(),
            "Self-qualified helper change must rotate extract"
        );
        // 같은 파일에서 찾지 못한 피호출자는 침묵 폴백이 아니라 명시 표식으로 남긴다.
        let u = buildsig::extract_fn_normalized("fn main_fn() -> u32 { external_helper() }", &["main_fn"]).unwrap();
        assert!(u.contains("unresolved:external_helper"), "unresolved callee must be explicit: {u}");
        // 외부 타입 자격 호출·타 수신자 메서드는 같은 이름 정의를 끌어오지 않고 표식으로 남긴다
        // (이름 충돌 캐스케이드 방지 경계. 추적 책임은 호출자의 의존성 rev·파일 해시다).
        let x1 = "fn main_fn(x: External) -> u32 { x.helper() + External::helper() } fn helper() -> u32 { 1 }";
        let x2 = "fn main_fn(x: External) -> u32 { x.helper() + External::helper() } fn helper() -> u32 { 2 }";
        let ex1 = buildsig::extract_fn_normalized(x1, &["main_fn"]).unwrap();
        assert_eq!(ex1, buildsig::extract_fn_normalized(x2, &["main_fn"]).unwrap());
        assert!(ex1.contains("unresolved:helper"), "external-qualified callee must be explicit: {ex1}");
    }

    #[test]
    fn issue_1078_block_scrutinee_iter_binding_scope_inv10() {
        use super::buildsig;
        let dir = mk_temp_dir("issue_1078_scrutinee_inv10_valid_rust");
        let rustc_bin = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
        let mut snippet_idx = 0usize;
        let mut assert_valid_rust = |edition: &str, code: &str| {
            let idx = snippet_idx;
            snippet_idx += 1;
            let rs = dir.join(format!("case_{idx}.rs"));
            let rmeta = dir.join(format!("libcase_{idx}.rmeta"));
            fs::write(&rs, code).unwrap();
            let out = Command::new(&rustc_bin)
                .env_remove("RUSTFLAGS")
                .args([
                    "--edition",
                    edition,
                    "--crate-type=lib",
                    "--emit=metadata",
                    "-A",
                    "unused_variables",
                    "-A",
                    "dead_code",
                    "-o",
                ])
                .arg(&rmeta)
                .arg(&rs)
                .output()
                .expect("rustc must run for INV-03 valid-Rust test check");
            assert!(
                out.status.success(),
                "test snippet #{idx} (edition {edition}) must be valid Rust (rc=0): {code}\n{}",
                String::from_utf8_lossy(&out.stderr)
            );
        };

        // 양성(#1078 / #1082 리뷰 A BLK-1·BLK-2·BLK-3):
        // (a) 기본 `for` / `if let` / `while let` 모두 패턴 바인딩명을 `helper` 로 두고 본문에서는 바인딩을
        //     plain 참조하지 않은 채 블록 스크루티니/iter 안 plain `helper` 참조가 회전하는지 검증(비공허 INV-03),
        // (b) 블록 스크루티니/iter 뒤 후위 구문(`.rev()`, `.map(|v| v)`, `&& let`, `&& true`) 5형태 회전 검증,
        // (c) 스크루티니 블록 내부 지역 `let helper` 가 바깥 then/루프 본문의 plain `helper` 참조로 누수되지 않는지 검증.
        let pos: [(&str, &str, &str); 10] = [
            (
                "2021",
                "fn helper() -> u32 { 1 } pub fn main_fn() -> u32 { for helper in { let f = helper; 0..f() } {} 0 }",
                "fn helper() -> u32 { 2 } pub fn main_fn() -> u32 { for helper in { let f = helper; 0..f() } {} 0 }",
            ),
            (
                "2021",
                "fn helper() -> u32 { 1 } pub fn main_fn(x: Option<u32>) -> u32 { if let Some(helper) = { let f = helper; let _ = f(); x } { 1 } else { 0 } }",
                "fn helper() -> u32 { 2 } pub fn main_fn(x: Option<u32>) -> u32 { if let Some(helper) = { let f = helper; let _ = f(); x } { 1 } else { 0 } }",
            ),
            (
                "2021",
                "fn helper() -> u32 { 1 } pub fn main_fn(x: Option<u32>) -> u32 { while let Some(helper) = { let f = helper; let _ = f(); x } { break; } 0 }",
                "fn helper() -> u32 { 2 } pub fn main_fn(x: Option<u32>) -> u32 { while let Some(helper) = { let f = helper; let _ = f(); x } { break; } 0 }",
            ),
            (
                "2021",
                "fn helper() -> u32 { 1 } pub fn main_fn() -> u32 { for helper in { let f = helper; 0..f() }.rev() {} 0 }",
                "fn helper() -> u32 { 2 } pub fn main_fn() -> u32 { for helper in { let f = helper; 0..f() }.rev() {} 0 }",
            ),
            (
                "2021",
                "fn helper() -> u32 { 1 } pub fn main_fn() -> u32 { if let Some(helper) = { let f = helper; Some(f()) }.map(|v| v) { 1 } else { 0 } }",
                "fn helper() -> u32 { 2 } pub fn main_fn() -> u32 { if let Some(helper) = { let f = helper; Some(f()) }.map(|v| v) { 1 } else { 0 } }",
            ),
            (
                "2021",
                "fn helper() -> u32 { 1 } pub fn main_fn(mut it: std::vec::IntoIter<u32>) -> u32 { while let Some(helper) = { let f = helper; let _ = f(); it.next() }.map(|v| v) {} 0 }",
                "fn helper() -> u32 { 2 } pub fn main_fn(mut it: std::vec::IntoIter<u32>) -> u32 { while let Some(helper) = { let f = helper; let _ = f(); it.next() }.map(|v| v) {} 0 }",
            ),
            (
                "2024",
                "fn helper() -> u32 { 1 } pub fn main_fn() -> u32 { if let Some(helper) = { let f = helper; Some(f()) } && let Some(x) = Some(1u32) { let _ = x; 1 } else { 0 } }",
                "fn helper() -> u32 { 2 } pub fn main_fn() -> u32 { if let Some(helper) = { let f = helper; Some(f()) } && let Some(x) = Some(1u32) { let _ = x; 1 } else { 0 } }",
            ),
            (
                "2024",
                "fn helper() -> u32 { 1 } pub fn main_fn(mut it: std::vec::IntoIter<u32>) -> u32 { while let Some(helper) = { let f = helper; let _ = f(); it.next() } && true {} 0 }",
                "fn helper() -> u32 { 2 } pub fn main_fn(mut it: std::vec::IntoIter<u32>) -> u32 { while let Some(helper) = { let f = helper; let _ = f(); it.next() } && true {} 0 }",
            ),
            (
                "2021",
                "fn helper() -> u32 { 1 } pub fn main_fn() -> u32 { if let Some(v) = { let helper = 1u32; Some(helper) } { let _ = v; let f = helper; f() } else { 0 } }",
                "fn helper() -> u32 { 2 } pub fn main_fn() -> u32 { if let Some(v) = { let helper = 1u32; Some(helper) } { let _ = v; let f = helper; f() } else { 0 } }",
            ),
            (
                "2021",
                "fn helper() -> u32 { 1 } pub fn main_fn() -> u32 { while let Some(v) = { let helper = 1u32; Some(helper) } { let _ = v; let f = helper; let _ = f(); break; } 0 }",
                "fn helper() -> u32 { 2 } pub fn main_fn() -> u32 { while let Some(v) = { let helper = 1u32; Some(helper) } { let _ = v; let f = helper; let _ = f(); break; } 0 }",
            ),
        ];
        for (ed, a, b) in pos {
            assert_valid_rust(ed, a);
            assert_valid_rust(ed, b);
            assert_ne!(
                buildsig::extract_fn_normalized(a, &["main_fn"]).unwrap(),
                buildsig::extract_fn_normalized(b, &["main_fn"]).unwrap(),
                "1078/1082 positive control must rotate: {a}"
            );
        }

        // 음성 1(본문·스크루티니 내부 섀도): `for` / `if let` / `while let` 기본 3형태와 후위 5형태에서
        // 본문 내부 바인딩 섀도만 존재하거나 스크루티니 블록 내부 지역 `let helper` 만 참조할 때는 무회전이어야 한다.
        let neg_shadow: [(&str, &str, &str); 9] = [
            (
                "2021",
                "fn helper() -> u32 { 1 } pub fn main_fn() -> u32 { for helper in { 0..3u32 } { let _ = helper; } 0 }",
                "fn helper() -> u32 { 2 } pub fn main_fn() -> u32 { for helper in { 0..3u32 } { let _ = helper; } 0 }",
            ),
            (
                "2021",
                "fn helper() -> u32 { 1 } pub fn main_fn(x: Option<u32>) -> u32 { if let Some(helper) = { x } { helper + 1 } else { 0 } }",
                "fn helper() -> u32 { 2 } pub fn main_fn(x: Option<u32>) -> u32 { if let Some(helper) = { x } { helper + 1 } else { 0 } }",
            ),
            (
                "2021",
                "fn helper() -> u32 { 1 } pub fn main_fn(x: Option<u32>) -> u32 { while let Some(helper) = { x } { let _ = helper; break; } 0 }",
                "fn helper() -> u32 { 2 } pub fn main_fn(x: Option<u32>) -> u32 { while let Some(helper) = { x } { let _ = helper; break; } 0 }",
            ),
            (
                "2021",
                "fn helper() -> u32 { 1 } pub fn main_fn() -> u32 { for helper in { 0..3u32 }.rev() { let _ = helper; } 0 }",
                "fn helper() -> u32 { 2 } pub fn main_fn() -> u32 { for helper in { 0..3u32 }.rev() { let _ = helper; } 0 }",
            ),
            (
                "2021",
                "fn helper() -> u32 { 1 } pub fn main_fn() -> u32 { if let Some(helper) = { Some(1u32) }.map(|v| v) { helper + 1 } else { 0 } }",
                "fn helper() -> u32 { 2 } pub fn main_fn() -> u32 { if let Some(helper) = { Some(1u32) }.map(|v| v) { helper + 1 } else { 0 } }",
            ),
            (
                "2021",
                "fn helper() -> u32 { 1 } pub fn main_fn(mut it: std::vec::IntoIter<u32>) -> u32 { while let Some(helper) = { it.next() }.map(|v| v) { let _ = helper; } 0 }",
                "fn helper() -> u32 { 2 } pub fn main_fn(mut it: std::vec::IntoIter<u32>) -> u32 { while let Some(helper) = { it.next() }.map(|v| v) { let _ = helper; } 0 }",
            ),
            (
                "2024",
                "fn helper() -> u32 { 1 } pub fn main_fn() -> u32 { if let Some(helper) = { Some(1u32) } && let Some(x) = Some(2u32) { helper + x } else { 0 } }",
                "fn helper() -> u32 { 2 } pub fn main_fn() -> u32 { if let Some(helper) = { Some(1u32) } && let Some(x) = Some(2u32) { helper + x } else { 0 } }",
            ),
            (
                "2024",
                "fn helper() -> u32 { 1 } pub fn main_fn(mut it: std::vec::IntoIter<u32>) -> u32 { while let Some(helper) = { it.next() } && true { let _ = helper; } 0 }",
                "fn helper() -> u32 { 2 } pub fn main_fn(mut it: std::vec::IntoIter<u32>) -> u32 { while let Some(helper) = { it.next() } && true { let _ = helper; } 0 }",
            ),
            (
                "2021",
                "fn helper() -> u32 { 1 } pub fn main_fn() -> u32 { if let Some(v) = { let helper = 1u32; Some(helper) } { v } else { 0 } }",
                "fn helper() -> u32 { 2 } pub fn main_fn() -> u32 { if let Some(v) = { let helper = 1u32; Some(helper) } { v } else { 0 } }",
            ),
        ];
        for (ed, a, b) in neg_shadow {
            assert_valid_rust(ed, a);
            assert_valid_rust(ed, b);
            assert_eq!(
                buildsig::extract_fn_normalized(a, &["main_fn"]).unwrap(),
                buildsig::extract_fn_normalized(b, &["main_fn"]).unwrap(),
                "1078/1082 shadow negative control must not rotate: {a}"
            );
        }

        // 음성 2(무관한 같은 파일 fn 변경 불변): 양성 입력에서 `fn unrelated` 본문만 바뀔 때 무회전이어야 한다.
        let neg_unrelated: [(&str, &str, &str); 5] = [
            (
                "2021",
                "fn helper() -> u32 { 1 } fn unrelated() -> u32 { 9 } pub fn main_fn() -> u32 { for helper in { let f = helper; 0..f() }.rev() {} 0 }",
                "fn helper() -> u32 { 1 } fn unrelated() -> u32 { 10 } pub fn main_fn() -> u32 { for helper in { let f = helper; 0..f() }.rev() {} 0 }",
            ),
            (
                "2021",
                "fn helper() -> u32 { 1 } fn unrelated() -> u32 { 9 } pub fn main_fn(x: Option<u32>) -> u32 { if let Some(helper) = { let f = helper; let _ = f(); x }.map(|v| v) { 1 } else { 0 } }",
                "fn helper() -> u32 { 1 } fn unrelated() -> u32 { 10 } pub fn main_fn(x: Option<u32>) -> u32 { if let Some(helper) = { let f = helper; let _ = f(); x }.map(|v| v) { 1 } else { 0 } }",
            ),
            (
                "2021",
                "fn helper() -> u32 { 1 } fn unrelated() -> u32 { 9 } pub fn main_fn(x: Option<u32>) -> u32 { while let Some(helper) = { let f = helper; let _ = f(); x }.map(|v| v) { break; } 0 }",
                "fn helper() -> u32 { 1 } fn unrelated() -> u32 { 10 } pub fn main_fn(x: Option<u32>) -> u32 { while let Some(helper) = { let f = helper; let _ = f(); x }.map(|v| v) { break; } 0 }",
            ),
            (
                "2024",
                "fn helper() -> u32 { 1 } fn unrelated() -> u32 { 9 } pub fn main_fn() -> u32 { if let Some(helper) = { let f = helper; Some(f()) } && let Some(x) = Some(1u32) { let _ = x; 1 } else { 0 } }",
                "fn helper() -> u32 { 1 } fn unrelated() -> u32 { 10 } pub fn main_fn() -> u32 { if let Some(helper) = { let f = helper; Some(f()) } && let Some(x) = Some(1u32) { let _ = x; 1 } else { 0 } }",
            ),
            (
                "2021",
                "fn helper() -> u32 { 1 } fn unrelated() -> u32 { 9 } pub fn main_fn() -> u32 { if let Some(v) = { let helper = 1u32; Some(helper) } { let _ = v; let f = helper; f() } else { 0 } }",
                "fn helper() -> u32 { 1 } fn unrelated() -> u32 { 10 } pub fn main_fn() -> u32 { if let Some(v) = { let helper = 1u32; Some(helper) } { let _ = v; let f = helper; f() } else { 0 } }",
            ),
        ];
        for (ed, a, b) in neg_unrelated {
            assert_valid_rust(ed, a);
            assert_valid_rust(ed, b);
            assert_eq!(
                buildsig::extract_fn_normalized(a, &["main_fn"]).unwrap(),
                buildsig::extract_fn_normalized(b, &["main_fn"]).unwrap(),
                "1078/1082 unrelated-fn negative control must not rotate: {a}"
            );
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn b3_r2_punct_ufcs_and_const_brace_rpit_bounds_inv10() {
        use super::buildsig;
        // BLK-1(a): 공백 없는 `>=`·`>>=` 닫힘+대입에서 초기화 `=` 소실로 뒤 생산 함수를 삼키면 안 된다.
        let pos_strip: [(&str, &str); 11] = [
            (
                "#[cfg(test)] const C: Option<u32>=if 1 < 2 { None } else { Some(0) }; pub fn prod() -> u32 { 1 }",
                "#[cfg(test)] const C: Option<u32>=if 1 < 2 { None } else { Some(0) }; pub fn prod() -> u32 { 2 }",
            ),
            (
                "#[cfg(test)] const C: Option<Option<u32>>=if 1 < 2 { None } else { Some(Some(0)) }; pub fn prod() -> u32 { 1 }",
                "#[cfg(test)] const C: Option<Option<u32>>=if 1 < 2 { None } else { Some(Some(0)) }; pub fn prod() -> u32 { 2 }",
            ),
            (
                "#[cfg(test)] const C: Option<Option<Option<u32>>>=if 1 < 2 { None } else { Some(None) }; pub fn prod() -> u32 { 1 }",
                "#[cfg(test)] const C: Option<Option<Option<u32>>>=if 1 < 2 { None } else { Some(None) }; pub fn prod() -> u32 { 2 }",
            ),
            (
                "#[cfg(test)] const C: Option<Option<Option<Option<u32>>>>=if 1 < 2 { None } else { Some(None) }; pub fn prod() -> u32 { 1 }",
                "#[cfg(test)] const C: Option<Option<Option<Option<u32>>>>=if 1 < 2 { None } else { Some(None) }; pub fn prod() -> u32 { 2 }",
            ),
            // BLK-1(b): 중첩 UFCS 선두 `<<` 각괄호 깊이(+2) 대칭 처리.
            (
                "#[cfg(test)] fn t<T: B + Tr<A = <<T as B>::C as D>::E, F = u8>>() {} pub fn prod() -> u32 { 1 }",
                "#[cfg(test)] fn t<T: B + Tr<A = <<T as B>::C as D>::E, F = u8>>() {} pub fn prod() -> u32 { 2 }",
            ),
            // BLK-1(c): 시그니처 각괄호 속 `,`·const 식 `{ ... }` + `-> impl Trait` 함수 본문을 Items 로 오분류해 삼키면 안 된다.
            (
                "fn prod<T, U>(x: T, _y: U) -> impl Copy where T: Copy { #[cfg(test)] if let Some(v) = Some(1u32) { let _ = v; } x }",
                "fn prod<T, U>(_x: T, y: U) -> impl Copy where U: Copy { #[cfg(test)] if let Some(v) = Some(1u32) { let _ = v; } y }",
            ),
            (
                "fn prod<T = Foo<{ 1 }>>(x: Option<u32>, _t: T) -> impl Copy { #[cfg(test)] if let Some(v) = x { let _ = v; } 1u32 }",
                "fn prod<T = Foo<{ 1 }>>(x: Option<u32>, _t: T) -> impl Copy { #[cfg(test)] if let Some(v) = x { let _ = v; } 2u32 }",
            ),
            (
                "pub fn prod<T: Cap<{ 1 + 1 }>>(x: Option<u32>) -> impl Copy { #[cfg(test)] if let Some(v) = x { let _ = v; } 1u32 } pub fn after() -> u32 { 10 }",
                "pub fn prod<T: Cap<{ 1 + 1 }>>(x: Option<u32>) -> impl Copy { #[cfg(test)] if let Some(v) = x { let _ = v; } 2u32 } pub fn after() -> u32 { 99 }",
            ),
            (
                "pub fn prod<const N: usize>(x: Option<u32>) -> impl Copy where Foo<{ if N > 1 { 2 } else { 1 } }>: Sized { #[cfg(test)] if let Some(v) = x { let _ = v; } 1u32 }",
                "pub fn prod<const N: usize>(x: Option<u32>) -> impl Copy where Foo<{ if N > 1 { 2 } else { 1 } }>: Sized { #[cfg(test)] if let Some(v) = x { let _ = v; } 2u32 }",
            ),
            (
                "pub fn prod(a: u32) -> bool { trait Tr {} struct L; impl Tr for L {} a > { #[cfg(test)] if a == 1 { let _ = 0; } 1 } } pub fn tail() -> u32 { 1 }",
                "pub fn prod(a: u32) -> bool { trait Tr {} struct L; impl Tr for L {} a > { #[cfg(test)] if a == 1 { let _ = 0; } 2 } } pub fn tail() -> u32 { 9 }",
            ),
            (
                "pub fn prod(x: &u32) -> u32 { let r: &impl Copy = { #[cfg(test)] if *x == 0 { let _ = 1; } x }; *r + 1 }",
                "pub fn prod(x: &u32) -> u32 { let r: &impl Copy = { #[cfg(test)] if *x == 0 { let _ = 1; } x }; *r + 2 }",
            ),
        ];
        for (a, b) in pos_strip {
            assert_ne!(
                buildsig::strip_rust_for_hash(a),
                buildsig::strip_rust_for_hash(b),
                "BLK-1 positive control must rotate: {a}"
            );
        }
        // BLK-1(b) 생산 함수 시그니처에서도 본문 추출이 실패하지 않고 본문 변경 시 회전해야 한다.
        let ufcs_fn_1 = "pub fn main_fn<T: B + Tr<A = <<T as B>::C as D>::E, F = u8>>() -> u32 { 1 } const TAIL: u32 = 0;";
        let ufcs_fn_2 = "pub fn main_fn<T: B + Tr<A = <<T as B>::C as D>::E, F = u8>>() -> u32 { 2 } const TAIL: u32 = 0;";
        assert_ne!(
            buildsig::extract_fn_normalized(ufcs_fn_1, &["main_fn"]).unwrap(),
            buildsig::extract_fn_normalized(ufcs_fn_2, &["main_fn"]).unwrap(),
            "production fn with nested UFCS `<<` must extract body and rotate"
        );
        // 음성 대조: 테스트 전용 `>=`/`>>=`/`<<` 아이템이나 `impl Foo<{ N + 1 }>` 내부 `#[cfg(test)]` 메서드만 바뀌면 무회전.
        let neg_strip: [(&str, &str); 3] = [
            (
                "#[cfg(test)] const C: Option<u32>=if 1 < 2 { None } else { Some(0) }; pub fn prod() -> u32 { 1 }",
                "#[cfg(test)] const C: Option<u32>=if 1 < 2 { None } else { Some(9) }; pub fn prod() -> u32 { 1 }",
            ),
            (
                "#[cfg(test)] fn t<T: B + Tr<A = <<T as B>::C as D>::E, F = u8>>() -> u32 { 1 } pub fn prod() -> u32 { 7 }",
                "#[cfg(test)] fn t<T: B + Tr<A = <<T as B>::C as D>::E, F = u8>>() -> u32 { 9 } pub fn prod() -> u32 { 7 }",
            ),
            (
                "impl<const N: usize> Foo<{ N + 1 }> { #[cfg(test)] fn t() -> u32 { 1 } pub fn prod() -> u32 { 7 } }",
                "impl<const N: usize> Foo<{ N + 1 }> { #[cfg(test)] fn t() -> u32 { 2 } pub fn prod() -> u32 { 7 } }",
            ),
        ];
        for (a, b) in neg_strip {
            assert_eq!(
                buildsig::strip_rust_for_hash(a),
                buildsig::strip_rust_for_hash(b),
                "BLK-1 negative control must not rotate: {a}"
            );
        }
    }

    #[test]
    fn b3_r2_extract_fn_closure_edges_and_const_generic_param_inv10() {
        use super::buildsig;
        // BLK-2(a)~(e) 양성 대조: 모든 같은 파일 헬퍼·참조 변형에서 변경 시 서명이 회전해야 한다.
        let pos_extract: [(&str, &str); 19] = [
            // (a) self turbofish & 중첩 제네릭(`>>`) 자격 호출
            (
                "struct S; impl S { fn helper<T>(&self) -> u32 { 1 } pub fn main_fn(&self) -> u32 { self.helper::<u32>() } }",
                "struct S; impl S { fn helper<T>(&self) -> u32 { 2 } pub fn main_fn(&self) -> u32 { self.helper::<u32>() } }",
            ),
            (
                "struct S<T>(T); impl<T> S<T> { fn helper() -> u32 { 1 } } pub fn main_fn() -> u32 { S::<Option<u32>>::helper() }",
                "struct S<T>(T); impl<T> S<T> { fn helper() -> u32 { 2 } } pub fn main_fn() -> u32 { S::<Option<u32>>::helper() }",
            ),
            // (b) 자격 fn 포인터·구조체 필드·분기/match/캐스트 fn 포인터
            (
                "mod inner { pub fn helper(x: u32) -> u32 { x + 1 } } pub fn main_fn(x: Option<u32>) -> Option<u32> { x.map(inner::helper) }",
                "mod inner { pub fn helper(x: u32) -> u32 { x + 2 } } pub fn main_fn(x: Option<u32>) -> Option<u32> { x.map(inner::helper) }",
            ),
            (
                "struct S; impl S { fn helper(x: u32) -> u32 { x + 1 } pub fn main_fn(x: Option<u32>) -> Option<u32> { x.map(Self::helper) } }",
                "struct S; impl S { fn helper(x: u32) -> u32 { x + 2 } pub fn main_fn(x: Option<u32>) -> Option<u32> { x.map(Self::helper) } }",
            ),
            (
                "struct Cb { f: fn() -> u32 } fn helper() -> u32 { 1 } pub fn main_fn() -> u32 { let c = Cb { f: helper }; (c.f)() }",
                "struct Cb { f: fn() -> u32 } fn helper() -> u32 { 2 } pub fn main_fn() -> u32 { let c = Cb { f: helper }; (c.f)() }",
            ),
            (
                "fn helper() -> u32 { 1 } fn other() -> u32 { 9 } pub fn main_fn(b: bool) -> u32 { let f = if b { helper } else { other }; f() }",
                "fn helper() -> u32 { 2 } fn other() -> u32 { 9 } pub fn main_fn(b: bool) -> u32 { let f = if b { helper } else { other }; f() }",
            ),
            (
                "fn helper() -> u32 { 1 } pub fn main_fn(k: u32) -> u32 { let f = match k { _ => helper as fn() -> u32 }; f() }",
                "fn helper() -> u32 { 2 } pub fn main_fn(k: u32) -> u32 { let f = match k { _ => helper as fn() -> u32 }; f() }",
            ),
            // (c) 튜플 구조체/튜플 변형 2번째 타입·상수 패턴·&raw mut STATIC·where 2번째 타입
            (
                "type A = u8; type B = u8; type C = u8; pub struct Tup(A, B, C); pub fn main_fn(t: Tup) -> usize { std::mem::size_of_val(&t) }",
                "type A = u8; type B = u64; type C = u8; pub struct Tup(A, B, C); pub fn main_fn(t: Tup) -> usize { std::mem::size_of_val(&t) }",
            ),
            (
                "const MAGIC: u32 = 42; pub fn main_fn(x: u32) -> bool { if let MAGIC = x { true } else { false } }",
                "const MAGIC: u32 = 99; pub fn main_fn(x: u32) -> bool { if let MAGIC = x { true } else { false } }",
            ),
            (
                "static mut BUF: [u8; 2] = [1, 2]; pub fn main_fn() -> u8 { unsafe { (*(&raw mut BUF))[0] } }",
                "static mut BUF: [u8; 2] = [9, 2]; pub fn main_fn() -> u8 { unsafe { (*(&raw mut BUF))[0] } }",
            ),
            (
                "type Alias = u8; pub fn main_fn<T>() -> usize where T: Copy, Alias: Clone { 0 }",
                "type Alias = u64; pub fn main_fn<T>() -> usize where T: Copy, Alias: Clone { 0 }",
            ),
            // (d) use 별칭·모듈 별칭·글롭 열거형 변형
            (
                "mod inner { pub fn helper() -> u32 { 1 } } use inner::helper as h; pub fn main_fn() -> u32 { h() }",
                "mod inner { pub fn helper() -> u32 { 2 } } use inner::helper as h; pub fn main_fn() -> u32 { h() }",
            ),
            (
                "mod inner { pub fn helper() -> u32 { 1 } } use inner as m; pub fn main_fn() -> u32 { m::helper() }",
                "mod inner { pub fn helper() -> u32 { 2 } } use inner as m; pub fn main_fn() -> u32 { m::helper() }",
            ),
            (
                "#[repr(u8)] enum Mode { Fast = 1, Full = 2 } pub fn main_fn() -> u8 { use Mode::*; Fast as u8 }",
                "#[repr(u8)] enum Mode { Fast = 9, Full = 2 } pub fn main_fn() -> u8 { use Mode::*; Fast as u8 }",
            ),
            // (e) included 로컬 타입의 비-self `.method(`·인자 `s.helper()`·필드 체인 `self.inner.helper()`·팩토리 반환 체인 `.method(`
            (
                "struct Helper(u32); impl Helper { fn compute(&self) -> u32 { self.0 + 1 } } pub fn main_fn(x: u32) -> u32 { let h = Helper(x); h.compute() }",
                "struct Helper(u32); impl Helper { fn compute(&self) -> u32 { self.0 + 2 } } pub fn main_fn(x: u32) -> u32 { let h = Helper(x); h.compute() }",
            ),
            (
                "struct S(u32); impl S { fn helper(&self) -> u32 { self.0 + 1 } } pub fn main_fn(s: S) -> u32 { s.helper() }",
                "struct S(u32); impl S { fn helper(&self) -> u32 { self.0 + 2 } } pub fn main_fn(s: S) -> u32 { s.helper() }",
            ),
            (
                "struct Inner(u32); impl Inner { fn helper(&self) -> u32 { self.0 + 1 } } struct Outer { inner: Inner } impl Outer { pub fn main_fn(&self) -> u32 { self.inner.helper() } }",
                "struct Inner(u32); impl Inner { fn helper(&self) -> u32 { self.0 + 2 } } struct Outer { inner: Inner } impl Outer { pub fn main_fn(&self) -> u32 { self.inner.helper() } }",
            ),
            (
                "fn helper() -> u32 { 1 } pub fn main_fn() -> u32 { let f = { helper }; let g = helper as fn() -> u32; f() + g() }",
                "fn helper() -> u32 { 2 } pub fn main_fn() -> u32 { let f = { helper }; let g = helper as fn() -> u32; f() + g() }",
            ),
            (
                "struct Helper(u32); impl Helper { fn compute(&self) -> u32 { self.0 + 1 } } fn make(x: u32) -> Helper { Helper(x) } pub fn main_fn(x: u32) -> u32 { make(x).compute() }",
                "struct Helper(u32); impl Helper { fn compute(&self) -> u32 { self.0 + 2 } } fn make(x: u32) -> Helper { Helper(x) } pub fn main_fn(x: u32) -> u32 { make(x).compute() }",
            ),
        ];
        for (a, b) in pos_extract {
            assert_ne!(
                buildsig::extract_fn_normalized(a, &["main_fn"]).unwrap(),
                buildsig::extract_fn_normalized(b, &["main_fn"]).unwrap(),
                "BLK-2 positive control must rotate: {a}"
            );
        }

        // compute_stage_base_sigs E2E: parse_pack.rs 와 main.rs 양쪽에서 로컬 구조체 비-self 메서드 변경 시
        // 각각 parse_raw_ver / parse_ctx_ver 가 실제 회전해야 한다(build.rs 가 parse_pack.rs 를 파일 해시에서 제외하므로 필수).
        let lock = r#"{"schema":1,"repos":{"klaw-ingest":{"rev":"1111111111111111111111111111111111111111"},"klaw-parser":{"rev":"2222222222222222222222222222222222222222"},"klaw-verify":{"rev":"3333333333333333333333333333333333333333"}}}"#;
        let toml = "[workspace.dependencies]\nklaw-xml = \"0.1.0\"\nksem-front = \"0.1.0\"\nklaw-norm = \"0.1.0\"\nserde_json = \"1.0.0\"\n";
        let pack = pack_src_with("struct PackHelper(u32); impl PackHelper { fn norm(&self) -> u32 { self.0 + 1 } } pub fn strip_dynamic_fields(x: u32) -> u32 { let p = PackHelper(x); p.norm() }");
        let pack_v2 = pack_src_with("struct PackHelper(u32); impl PackHelper { fn norm(&self) -> u32 { self.0 + 2 } } pub fn strip_dynamic_fields(x: u32) -> u32 { let p = PackHelper(x); p.norm() }");
        let main_h1 = "struct Helper(u32); impl Helper { fn compute(&self) -> u32 { self.0 + 1 } } fn skeleton(x: u32) -> u32 { Helper(x).compute() } fn context_view(x: u32) -> u32 { skeleton(x) }";
        let main_h2 = "struct Helper(u32); impl Helper { fn compute(&self) -> u32 { self.0 + 2 } } fn skeleton(x: u32) -> u32 { Helper(x).compute() } fn context_view(x: u32) -> u32 { skeleton(x) }";
        let sig1 = buildsig::compute_stage_base_sigs(lock, toml, "", TEST_CARGO_LOCK, &test_pack_sources(&pack), main_h1, "pipe").unwrap();
        let sig2 = buildsig::compute_stage_base_sigs(lock, toml, "", TEST_CARGO_LOCK, &test_pack_sources(&pack), main_h2, "pipe").unwrap();
        let sig_pack2 = buildsig::compute_stage_base_sigs(lock, toml, "", TEST_CARGO_LOCK, &test_pack_sources(&pack_v2), main_h1, "pipe").unwrap();
        assert_ne!(sig1.parse_ctx_ver, sig2.parse_ctx_ver, "local type method change in main.rs must rotate parse_ctx_ver");
        assert_ne!(sig1.parse_raw_ver, sig_pack2.parse_raw_ver, "local type method change in parse_pack.rs must rotate parse_raw_ver");

        // 외부 자격 함수 포인터는 침묵 누락 없이 unresolved 표식을 남겨야 한다.
        let ext_fp = buildsig::extract_fn_normalized(
            "pub fn main_fn(x: Option<u32>) -> Option<u32> { x.map(External::ext_fn) }",
            &["main_fn"],
        )
        .unwrap();
        assert!(ext_fp.contains("unresolved:ext_fn"), "external qualified fn pointer must be marked unresolved: {ext_fp}");

        // NB-1 음성 대조: 시그니처 `<const N: usize>` 및 기본값 `<const N: bool = { 1 < 2 }>` 제네릭 파라미터가
        // 상수 정의로 오인되어 뒤따르는 무관 함수 변경 시 회전하면 안 된다.
        let nb1_a = "pub fn main_fn<const N: usize>() -> usize { N } pub fn unrelated<const N: usize>() -> usize { 1 }";
        let nb1_b = "pub fn main_fn<const N: usize>() -> usize { N } pub fn unrelated<const N: usize>() -> usize { 2 }";
        assert_eq!(
            buildsig::extract_fn_normalized(nb1_a, &["main_fn"]).unwrap(),
            buildsig::extract_fn_normalized(nb1_b, &["main_fn"]).unwrap(),
            "NB-1: unrelated fn with same const-generic param name must not rotate main_fn"
        );
        let nb1_def_a = "fn f<const N: bool = { 1 < 2 }>() -> u32 { 1 } fn other() -> u32 { 1 }";
        let nb1_def_b = "fn f<const N: bool = { 1 < 2 }>() -> u32 { 1 } fn other() -> u32 { 2 }";
        assert_eq!(
            buildsig::extract_fn_normalized(nb1_def_a, &["f"]).unwrap(),
            buildsig::extract_fn_normalized(nb1_def_b, &["f"]).unwrap(),
            "NB-1: const-generic comparison default must not swallow following unrelated fn into const def"
        );
        // 음성 대조: 지역 변수 `let helper = ...` 가 같은 이름의 무관한 자유 함수를 끌어오면 안 되고,
        // `included` 에 없는 무관한 로컬 구조체의 동명 메서드(`insert`)도 캐스케이드되면 안 된다.
        let sh_a = "pub fn main_fn() -> u32 { let helper = 5u32; helper + 1 } fn helper() -> u32 { 1 }";
        let sh_b = "pub fn main_fn() -> u32 { let helper = 5u32; helper + 1 } fn helper() -> u32 { 2 }";
        assert_eq!(
            buildsig::extract_fn_normalized(sh_a, &["main_fn"]).unwrap(),
            buildsig::extract_fn_normalized(sh_b, &["main_fn"]).unwrap(),
            "local variable shadowing fn name must not pull in unrelated fn"
        );
        let un_a = "struct Unrel; impl Unrel { fn insert(&self) -> u32 { 1 } } pub fn main_fn(m: &mut ExternalMap) { m.insert(); }";
        let un_b = "struct Unrel; impl Unrel { fn insert(&self) -> u32 { 2 } } pub fn main_fn(m: &mut ExternalMap) { m.insert(); }";
        assert_eq!(
            buildsig::extract_fn_normalized(un_a, &["main_fn"]).unwrap(),
            buildsig::extract_fn_normalized(un_b, &["main_fn"]).unwrap(),
            "unreferenced local struct method must not cascade on common method name"
        );
    }

    #[test]
    fn b3_r3_use_alias_scope_does_not_hide_local_fn_inv10() {
        use super::buildsig;
        let dir = mk_temp_dir("b3_r3_use_alias_valid_rust");
        let rustc_bin = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
        let assert_valid_rust = |idx: usize, code: &str| {
            let rs = dir.join(format!("case_{idx}.rs"));
            let rmeta = dir.join(format!("libcase_{idx}.rmeta"));
            fs::write(&rs, code).unwrap();
            let out = Command::new(&rustc_bin)
                .args([
                    "--edition",
                    "2021",
                    "--crate-type=lib",
                    "--emit=metadata",
                    "-o",
                ])
                .arg(&rmeta)
                .arg(&rs)
                .output()
                .expect("rustc must run for INV-03 valid-Rust test check");
            assert!(
                out.status.success(),
                "test snippet #{idx} must be valid Rust (rc=0): {code}\n{}",
                String::from_utf8_lossy(&out.stderr)
            );
        };

        // B-1 / B-1a / B-1b 양성 대조(전건 rustc rc=0 유효 Rust):
        let pos_pairs: [(&str, &str); 42] = [
            // 1. 형제 모듈 스코프 별칭 + 파일 최상위 fn helper
            (
                "mod a { use std::mem::size_of as helper; pub fn other() -> usize { helper::<u8>() } } fn helper() -> u32 { 1 } pub fn main_fn() -> u32 { helper() }",
                "mod a { use std::mem::size_of as helper; pub fn other() -> usize { helper::<u8>() } } fn helper() -> u32 { 2 } pub fn main_fn() -> u32 { helper() }",
            ),
            // 2. 형제 모듈 스코프 별칭 + 또 다른 모듈의 fn helper/main_fn
            (
                "mod a { use std::mem::size_of as helper; pub fn other() -> usize { helper::<u8>() } } mod b { pub fn helper() -> u32 { 1 } pub fn main_fn() -> u32 { helper() } }",
                "mod a { use std::mem::size_of as helper; pub fn other() -> usize { helper::<u8>() } } mod b { pub fn helper() -> u32 { 2 } pub fn main_fn() -> u32 { helper() } }",
            ),
            // 3. 다른 함수 본문 안의 별칭
            (
                "fn helper() -> u32 { 1 } pub fn use_ext() -> usize { use std::mem::size_of as helper; helper::<u8>() } pub fn main_fn() -> u32 { helper() }",
                "fn helper() -> u32 { 2 } pub fn use_ext() -> usize { use std::mem::size_of as helper; helper::<u8>() } pub fn main_fn() -> u32 { helper() }",
            ),
            // 4. 안쪽 클로저 안의 별칭
            (
                "fn helper() -> u32 { 1 } pub fn main_fn() -> u32 { let c = || { use std::mem::size_of as helper; helper::<u8>() as u32 }; c() + helper() }",
                "fn helper() -> u32 { 2 } pub fn main_fn() -> u32 { let c = || { use std::mem::size_of as helper; helper::<u8>() as u32 }; c() + helper() }",
            ),
            // 5. impl 메서드 안의 별칭
            (
                "fn helper() -> u32 { 1 } struct S; impl S { pub fn m(&self) -> usize { use std::mem::size_of as helper; helper::<u8>() } } pub fn main_fn() -> u32 { helper() }",
                "fn helper() -> u32 { 2 } struct S; impl S { pub fn m(&self) -> usize { use std::mem::size_of as helper; helper::<u8>() } } pub fn main_fn() -> u32 { helper() }",
            ),
            // 6. 뒤따르는 안쪽 서브블록 `{ use ... }` 외부 별칭은 바깥 블록 앞선 호출로 새어 나오지 않는다.
            (
                "fn helper() -> u32 { 1 } pub fn main_fn() -> u32 { let x = helper(); let y = { use std::mem::size_of as helper; helper::<u8>() as u32 }; x + y }",
                "fn helper() -> u32 { 2 } pub fn main_fn() -> u32 { let x = helper(); let y = { use std::mem::size_of as helper; helper::<u8>() as u32 }; x + y }",
            ),
            // 7. B-1a: 파일 루트 외부 별칭은 하위 인라인 `mod a` 의 로컬 `fn helper` 추적을 막지 않는다.
            (
                "use std::mem::size_of as helper; pub fn use_root() -> usize { helper::<u8>() } pub mod a { fn helper() -> u32 { 1 } pub fn main_fn() -> u32 { helper() } }",
                "use std::mem::size_of as helper; pub fn use_root() -> usize { helper::<u8>() } pub mod a { fn helper() -> u32 { 2 } pub fn main_fn() -> u32 { helper() } }",
            ),
            // 8. B-1a: 상위 인라인 `mod outer` 외부 별칭은 중첩 인라인 `mod inner` 로컬 `fn helper` 추적을 막지 않는다.
            (
                "pub mod outer { use std::mem::size_of as helper; pub fn u() -> usize { helper::<u8>() } pub mod inner { fn helper() -> u32 { 1 } pub fn main_fn() -> u32 { helper() } } }",
                "pub mod outer { use std::mem::size_of as helper; pub fn u() -> usize { helper::<u8>() } pub mod inner { fn helper() -> u32 { 2 } pub fn main_fn() -> u32 { helper() } } }",
            ),
            // 9. B-1a: 하위 `mod a` 가 `use super::*;` 를 쓰더라도 자체 명시 `fn helper` 가 우선한다.
            (
                "use std::mem::size_of as helper; pub fn use_root() -> usize { helper::<u8>() } pub mod a { #[allow(unused_imports)] use super::*; fn helper() -> u32 { 1 } pub fn main_fn() -> u32 { helper() } }",
                "use std::mem::size_of as helper; pub fn use_root() -> usize { helper::<u8>() } pub mod a { #[allow(unused_imports)] use super::*; fn helper() -> u32 { 2 } pub fn main_fn() -> u32 { helper() } }",
            ),
            // 10. B-1a: 하위 `mod a` 의 `use super::*;` 를 통한 상위 로컬 별칭 재수입은 원본 피호출을 추적한다.
            (
                "mod real_mod { pub fn real_h() -> u32 { 1 } } use real_mod::real_h as helper; pub mod a { use super::*; pub fn main_fn() -> u32 { helper() } }",
                "mod real_mod { pub fn real_h() -> u32 { 2 } } use real_mod::real_h as helper; pub mod a { use super::*; pub fn main_fn() -> u32 { helper() } }",
            ),
            // 11. B-1a: 하위 `mod a` 의 명시 `use super::helper;` 재수입도 상위 로컬 별칭 대상을 추적한다.
            (
                "mod real_mod { pub fn real_h() -> u32 { 1 } } use real_mod::real_h as helper; pub mod a { use super::helper; pub fn main_fn() -> u32 { helper() } }",
                "mod real_mod { pub fn real_h() -> u32 { 2 } } use real_mod::real_h as helper; pub mod a { use super::helper; pub fn main_fn() -> u32 { helper() } }",
            ),
            // 12. 이중 이름공간(타입 trait 별칭 vs 값 fn 정의 동일 스코프 공존): 로컬 `fn helper` 추적을 유지한다.
            (
                "#[allow(unused_imports)] use std::fmt::Debug as helper; fn helper() -> u32 { 1 } pub fn main_fn() -> u32 { helper() }",
                "#[allow(unused_imports)] use std::fmt::Debug as helper; fn helper() -> u32 { 2 } pub fn main_fn() -> u32 { helper() }",
            ),
            // 13. B-1b: 함수 블록 내부 로컬 `use` 선언보다 앞선 호출도 블록 전체 호이스팅으로 추적한다.
            (
                "fn real_h() -> u32 { 1 } pub fn main_fn() -> u32 { let x = h(); use crate::real_h as h; x }",
                "fn real_h() -> u32 { 2 } pub fn main_fn() -> u32 { let x = h(); use crate::real_h as h; x }",
            ),
            // 14. B-1b: 인라인 모듈 블록 내부 `use` 선언보다 앞선 `const` 초기화 식 호출도 호이스팅으로 추적한다.
            (
                "const fn real_h() -> u32 { 1 } mod sub { pub const C: u32 = h(); use crate::real_h as h; } pub fn main_fn() -> u32 { sub::C }",
                "const fn real_h() -> u32 { 2 } mod sub { pub const C: u32 = h(); use crate::real_h as h; } pub fn main_fn() -> u32 { sub::C }",
            ),
            // 15. B-1b: 바깥 죽은 동명 `fn helper` 가 있어도 같은 블록 뒤쪽 호이스팅 로컬 `use` 대상을 추적한다.
            (
                "mod inner { pub fn real_h() -> u32 { 1 } } #[allow(dead_code)] fn helper() -> u32 { 99 } pub fn main_fn() -> u32 { let x = helper(); use inner::real_h as helper; x }",
                "mod inner { pub fn real_h() -> u32 { 2 } } #[allow(dead_code)] fn helper() -> u32 { 99 } pub fn main_fn() -> u32 { let x = helper(); use inner::real_h as helper; x }",
            ),
            // 16. #1076 BLK-1a: 안쪽 블록 글로브(`use crate::a::*;`)가 바깥 명시 외부 별칭(`use std::mem::size_of as helper;`)보다 우선한다.
            (
                "pub mod a { pub fn helper() -> u32 { 1 } } #[allow(unused_imports)] use std::mem::size_of as helper; pub fn main_fn() -> u32 { { use crate::a::*; helper() } }",
                "pub mod a { pub fn helper() -> u32 { 2 } } #[allow(unused_imports)] use std::mem::size_of as helper; pub fn main_fn() -> u32 { { use crate::a::*; helper() } }",
            ),
            // 17. #1076 BLK-1b: 안쪽 블록 글로브(`use crate::a::*;` -> `pub use crate::real_h as helper;`)가 바깥 자유 `fn helper` 보다 우선한다.
            (
                "pub fn real_h() -> u32 { 1 } pub mod a { pub use crate::real_h as helper; } #[allow(dead_code)] fn helper() -> u32 { 99 } pub fn main_fn() -> u32 { { use crate::a::*; helper() } }",
                "pub fn real_h() -> u32 { 2 } pub mod a { pub use crate::real_h as helper; } #[allow(dead_code)] fn helper() -> u32 { 99 } pub fn main_fn() -> u32 { { use crate::a::*; helper() } }",
            ),
            // 18. #1076 BLK-1 fallthrough: 안쪽 블록 글로브 모듈이 해당 이름을 내보내지 않으면 바깥 로컬 별칭으로 정상 폴백한다.
            (
                "pub mod empty { #[allow(dead_code)] pub fn other() -> u32 { 0 } } mod real { pub fn real_h() -> u32 { 1 } } use real::real_h as helper; pub fn main_fn() -> u32 { { #[allow(unused_imports)] use crate::empty::*; helper() } }",
                "pub mod empty { #[allow(dead_code)] pub fn other() -> u32 { 0 } } mod real { pub fn real_h() -> u32 { 2 } } use real::real_h as helper; pub fn main_fn() -> u32 { { #[allow(unused_imports)] use crate::empty::*; helper() } }",
            ),
            // 19. #1076 BLK-1 same-scope: 같은 스코프에서는 명시 로컬 별칭이 글로브 외부 별칭을 이긴다.
            (
                "mod real { pub fn real_h() -> u32 { 1 } } pub mod ext { pub use std::mem::size_of as helper; } pub fn main_fn() -> u32 { #[allow(unused_imports)] use crate::ext::*; use real::real_h as helper; helper() }",
                "mod real { pub fn real_h() -> u32 { 2 } } pub mod ext { pub use std::mem::size_of as helper; } pub fn main_fn() -> u32 { #[allow(unused_imports)] use crate::ext::*; use real::real_h as helper; helper() }",
            ),
            // 20. #1076 BLK-2a: `pub use super::*;` 글로브 재수출을 거친 이름 변경 별칭(`real_h -> helper -> a::helper`)을 끝까지 추적한다.
            (
                "mod real { pub fn real_h() -> u32 { 1 } } use real::real_h as helper; pub mod a { pub use super::*; } pub mod b { use crate::a::helper; pub fn main_fn() -> u32 { helper() } }",
                "mod real { pub fn real_h() -> u32 { 2 } } use real::real_h as helper; pub mod a { pub use super::*; } pub mod b { use crate::a::helper; pub fn main_fn() -> u32 { helper() } }",
            ),
            // 21. #1076 BLK-2b: 다단 글로브 재수출(`m1::mid_h -> m2::* -> m3::* -> b::helper`) 경유 이름 변경 별칭도 추적한다.
            (
                "mod m0 { pub fn real_h() -> u32 { 1 } } pub mod m1 { pub use crate::m0::real_h as mid_h; } pub mod m2 { pub use crate::m1::*; } pub mod m3 { pub use crate::m2::*; } pub mod b { use crate::m3::mid_h as helper; pub fn main_fn() -> u32 { helper() } }",
                "mod m0 { pub fn real_h() -> u32 { 2 } } pub mod m1 { pub use crate::m0::real_h as mid_h; } pub mod m2 { pub use crate::m1::*; } pub mod m3 { pub use crate::m2::*; } pub mod b { use crate::m3::mid_h as helper; pub fn main_fn() -> u32 { helper() } }",
            ),
            // 22. #1076 BLK-3: 깊이 8을 넘는 10단 이름 변경 재수출 체인(`real_h -> h1 -> ... -> h9 -> helper`)을 침묵 절단 없이 끝까지 추적한다.
            (
                "mod m0 { pub fn real_h() -> u32 { 1 } } mod m1 { pub use super::m0::real_h as h1; } mod m2 { pub use super::m1::h1 as h2; } mod m3 { pub use super::m2::h2 as h3; } mod m4 { pub use super::m3::h3 as h4; } mod m5 { pub use super::m4::h4 as h5; } mod m6 { pub use super::m5::h5 as h6; } mod m7 { pub use super::m6::h6 as h7; } mod m8 { pub use super::m7::h7 as h8; } mod m9 { pub use super::m8::h8 as h9; } pub fn main_fn() -> u32 { use m9::h9 as helper; helper() }",
                "mod m0 { pub fn real_h() -> u32 { 2 } } mod m1 { pub use super::m0::real_h as h1; } mod m2 { pub use super::m1::h1 as h2; } mod m3 { pub use super::m2::h2 as h3; } mod m4 { pub use super::m3::h3 as h4; } mod m5 { pub use super::m4::h4 as h5; } mod m6 { pub use super::m5::h5 as h6; } mod m7 { pub use super::m6::h6 as h7; } mod m8 { pub use super::m7::h7 as h8; } mod m9 { pub use super::m8::h8 as h9; } pub fn main_fn() -> u32 { use m9::h9 as helper; helper() }",
            ),
            // 23. #1087 BLK-1a: 중간 모듈의 로컬 `type` 별칭(`pub use types::Thing as helper;`)이 같은 모듈의 값 글로브(`pub use crate::real::*;`)를 가리지 않는다.
            (
                "pub mod types { pub type Thing = u32; } pub fn real_h() -> u32 { 1 } pub mod real { pub use crate::real_h as helper; } pub mod a { #[allow(unused_imports)] pub use crate::types::Thing as helper; pub use crate::real::*; } pub fn main_fn() -> u32 { use crate::a::*; helper() }",
                "pub mod types { pub type Thing = u32; } pub fn real_h() -> u32 { 2 } pub mod real { pub use crate::real_h as helper; } pub mod a { #[allow(unused_imports)] pub use crate::types::Thing as helper; pub use crate::real::*; } pub fn main_fn() -> u32 { use crate::a::*; helper() }",
            ),
            // 24. #1087 BLK-1b: 중간 모듈의 중괄호 `struct` 별칭(값 생성자 없음)이 같은 모듈의 값 글로브 재수출을 가리지 않는다.
            (
                "pub mod types { pub struct Thing { pub x: u32 } } pub fn real_h() -> u32 { 1 } pub mod real { pub use crate::real_h as helper; } pub mod a { #[allow(unused_imports)] pub use crate::types::Thing as helper; pub use crate::real::*; } pub fn main_fn() -> u32 { use crate::a::*; helper() }",
                "pub mod types { pub struct Thing { pub x: u32 } } pub fn real_h() -> u32 { 2 } pub mod real { pub use crate::real_h as helper; } pub mod a { #[allow(unused_imports)] pub use crate::types::Thing as helper; pub use crate::real::*; } pub fn main_fn() -> u32 { use crate::a::*; helper() }",
            ),
            // 25. #1087 BLK-1c: 직접 스코프의 중괄호 `struct` 별칭(`use types::Thing as helper;`)이 같은 스코프의 값 글로브(`use real::*;`) 이름 변경 피호출을 가리지 않는다.
            (
                "pub mod types { pub struct Thing { pub x: u32 } } pub fn real_h() -> u32 { 1 } pub mod real { pub use crate::real_h as helper; } pub fn main_fn() -> u32 { #[allow(unused_imports)] use crate::types::Thing as helper; use crate::real::*; helper() }",
                "pub mod types { pub struct Thing { pub x: u32 } } pub fn real_h() -> u32 { 2 } pub mod real { pub use crate::real_h as helper; } pub fn main_fn() -> u32 { #[allow(unused_imports)] use crate::types::Thing as helper; use crate::real::*; helper() }",
            ),
            // 26. #1087 BLK-1d: 중간 모듈의 외부 trait 별칭(`pub use std::fmt::Debug as helper;`) + 값 글로브(`pub use crate::ext::*;`)를 글로브로 재수입할 때 값 피호출을 추적한다.
            (
                "mod ext { pub fn helper() -> u32 { 1 } } pub mod a { #[allow(unused_imports)] pub use std::fmt::Debug as helper; pub use crate::ext::*; } pub fn main_fn() -> u32 { { use crate::a::*; helper() } }",
                "mod ext { pub fn helper() -> u32 { 2 } } pub mod a { #[allow(unused_imports)] pub use std::fmt::Debug as helper; pub use crate::ext::*; } pub fn main_fn() -> u32 { { use crate::a::*; helper() } }",
            ),
            // 27. #1087 BLK-1e: 같은 모듈을 명시 `use crate::a::helper;` 로 수입할 때도 외부 trait 별칭이 값 글로브 피호출을 가리지 않는다.
            (
                "mod ext { pub fn helper() -> u32 { 1 } } pub mod a { #[allow(unused_imports)] pub use std::fmt::Debug as helper; pub use crate::ext::*; } pub fn main_fn() -> u32 { use crate::a::helper; helper() }",
                "mod ext { pub fn helper() -> u32 { 2 } } pub mod a { #[allow(unused_imports)] pub use std::fmt::Debug as helper; pub use crate::ext::*; } pub fn main_fn() -> u32 { use crate::a::helper; helper() }",
            ),
            // 28. #1087 BLK-1f: 파일 루트의 외부 trait 별칭(`use std::fmt::Debug as helper;`)이 루트 값 글로브(`use crate::ext::*;`)를 가리지 않는다.
            (
                "mod ext { pub fn helper() -> u32 { 1 } } #[allow(unused_imports)] use std::fmt::Debug as helper; use crate::ext::*; pub fn main_fn() -> u32 { helper() }",
                "mod ext { pub fn helper() -> u32 { 2 } } #[allow(unused_imports)] use std::fmt::Debug as helper; use crate::ext::*; pub fn main_fn() -> u32 { helper() }",
            ),
            // 29. #1087 BLK-1g: 루트 외부 trait 별칭 + 루트 값 글로브를 `pub mod a { pub use super::*; }` 경유 명시 `use crate::a::helper;` 로 수입해도 원본 이름 변경 피호출을 추적한다.
            (
                "pub fn real_h() -> u32 { 1 } pub mod x { pub use crate::real_h as helper; } #[allow(unused_imports)] use std::fmt::Debug as helper; use crate::x::*; pub mod a { pub use super::*; } pub fn main_fn() -> u32 { use crate::a::helper; helper() }",
                "pub fn real_h() -> u32 { 2 } pub mod x { pub use crate::real_h as helper; } #[allow(unused_imports)] use std::fmt::Debug as helper; use crate::x::*; pub mod a { pub use super::*; } pub fn main_fn() -> u32 { use crate::a::helper; helper() }",
            ),
            // 30. #1087 BLK-1h: 안쪽 블록 글로브가 순수 타입 자유 정의(`pub trait helper {}`)만 매칭하면 바깥 스코프의 이름 변경 값 별칭(`use real::real_h as helper;`) 탐색을 계속한다.
            (
                "mod real { pub fn real_h() -> u32 { 1 } } pub mod a { #[allow(dead_code)] pub trait helper {} } pub fn main_fn() -> u32 { use real::real_h as helper; { #[allow(unused_imports)] use crate::a::*; helper() } }",
                "mod real { pub fn real_h() -> u32 { 2 } } pub mod a { #[allow(dead_code)] pub trait helper {} } pub fn main_fn() -> u32 { use real::real_h as helper; { #[allow(unused_imports)] use crate::a::*; helper() } }",
            ),
            // 31. #1087 BLK-1i: 루트 이름 변경 값 별칭 + 함수 본문 글로브 순수 타입(`pub trait helper {}`) 변형에서도 바깥 값 별칭을 추적한다.
            (
                "mod real { pub fn real_h() -> u32 { 1 } } pub mod a { #[allow(dead_code)] pub trait helper {} } use real::real_h as helper; pub fn main_fn() -> u32 { #[allow(unused_imports)] use crate::a::*; helper() }",
                "mod real { pub fn real_h() -> u32 { 2 } } pub mod a { #[allow(dead_code)] pub trait helper {} } use real::real_h as helper; pub fn main_fn() -> u32 { #[allow(unused_imports)] use crate::a::*; helper() }",
            ),
            // 32. #1087 BLK-1j: 안쪽 블록의 외부 trait 별칭(`use std::fmt::Debug as helper;`)이 바깥 블록의 이름 변경 값 별칭을 가리지 않는다.
            (
                "mod real { pub fn real_h() -> u32 { 1 } } pub fn main_fn() -> u32 { use real::real_h as helper; { #[allow(unused_imports)] use std::fmt::Debug as helper; helper() } }",
                "mod real { pub fn real_h() -> u32 { 2 } } pub fn main_fn() -> u32 { use real::real_h as helper; { #[allow(unused_imports)] use std::fmt::Debug as helper; helper() } }",
            ),
            // 33. #1087 BLK-1k: 표준 라이브러리 모듈 별칭(`use std::fmt as helper;`) 및 원시 타입 별칭(`use std::primitive::u32 as h2;`)도 타입 이름공간 전용이므로 바깥 값 피호출을 가리지 않는다.
            (
                "fn helper() -> u32 { 1 } fn h2() -> u32 { 10 } pub fn main_fn() -> u32 { #[allow(unused_imports)] use std::fmt as helper; #[allow(unused_imports)] use std::primitive::u32 as h2; helper() + h2() }",
                "fn helper() -> u32 { 2 } fn h2() -> u32 { 10 } pub fn main_fn() -> u32 { #[allow(unused_imports)] use std::fmt as helper; #[allow(unused_imports)] use std::primitive::u32 as h2; helper() + h2() }",
            ),
            // 34. #1087 BLK-2a: 중간 모듈 별칭(`pub mod a { pub use crate::real as b; }`)을 거친 글로브(`use crate::a::b::*;`)의 이름 변경 대상을 추적한다.
            (
                "pub fn deep_h() -> u32 { 1 } pub mod real { pub use crate::deep_h as real_h; } pub mod a { pub use crate::real as b; } pub fn main_fn() -> u32 { use crate::a::b::*; real_h() }",
                "pub fn deep_h() -> u32 { 2 } pub mod real { pub use crate::deep_h as real_h; } pub mod a { pub use crate::real as b; } pub fn main_fn() -> u32 { use crate::a::b::*; real_h() }",
            ),
            // 35. #1087 BLK-2b: 루트 모듈 별칭(`use crate::real as a;`)을 거친 글로브(`use crate::a::*;`)의 이름 변경 대상을 추적한다.
            (
                "pub fn deep_h() -> u32 { 1 } pub mod real { pub use crate::deep_h as helper; } use crate::real as a; pub fn main_fn() -> u32 { use crate::a::*; helper() }",
                "pub fn deep_h() -> u32 { 2 } pub mod real { pub use crate::deep_h as helper; } use crate::real as a; pub fn main_fn() -> u32 { use crate::a::*; helper() }",
            ),
            // 36. #1087 BLK-2c: 함수 블록 로컬 `{self as a}` 모듈 별칭(`use crate::real::{self as a}; use a::*;`) 경유 이름 변경 대상도 추적한다.
            (
                "pub fn deep_h() -> u32 { 1 } pub mod real { pub use crate::deep_h as helper; } pub fn main_fn() -> u32 { use crate::real::{self as a}; { use a::*; helper() } }",
                "pub fn deep_h() -> u32 { 2 } pub mod real { pub use crate::deep_h as helper; } pub fn main_fn() -> u32 { use crate::real::{self as a}; { use a::*; helper() } }",
            ),
            // 37. #1087 BLK-2d: 글로브로 재수출된 모듈 별칭(`m1::b -> a::* -> use crate::a::b::*;`) 다단 체인 경유 이름 변경 대상도 추적한다.
            (
                "pub fn deep_h() -> u32 { 1 } pub mod real { pub use crate::deep_h as real_h; } pub mod m1 { pub use crate::real as b; } pub mod a { pub use crate::m1::*; } pub fn main_fn() -> u32 { use crate::a::b::*; real_h() }",
                "pub fn deep_h() -> u32 { 2 } pub mod real { pub use crate::deep_h as real_h; } pub mod m1 { pub use crate::real as b; } pub mod a { pub use crate::m1::*; } pub fn main_fn() -> u32 { use crate::a::b::*; real_h() }",
            ),
            // 38. #1090 리뷰 A BLK-1a: 직접 스코프 소문자 외부 타입 별칭(`std::ffi::c_int as helper`)이 같은 스코프 값 글로브를 가리지 않는다.
            (
                "pub fn real_h() -> u32 { 1 } pub mod real { pub use crate::real_h as helper; } pub fn main_fn() -> u32 { #[allow(unused_imports)] use std::ffi::c_int as helper; use crate::real::*; helper() }",
                "pub fn real_h() -> u32 { 2 } pub mod real { pub use crate::real_h as helper; } pub fn main_fn() -> u32 { #[allow(unused_imports)] use std::ffi::c_int as helper; use crate::real::*; helper() }",
            ),
            // 39. #1090 리뷰 A BLK-1b: 중간 모듈 소문자 외부 타입 별칭 + 값 글로브를 글로브 재수입해도 값 피호출을 추적한다.
            (
                "pub fn real_h() -> u32 { 1 } pub mod real { pub use crate::real_h as helper; } pub mod a { #[allow(unused_imports)] pub use std::ffi::c_int as helper; pub use crate::real::*; } pub fn main_fn() -> u32 { use crate::a::*; helper() }",
                "pub fn real_h() -> u32 { 2 } pub mod real { pub use crate::real_h as helper; } pub mod a { #[allow(unused_imports)] pub use std::ffi::c_int as helper; pub use crate::real::*; } pub fn main_fn() -> u32 { use crate::a::*; helper() }",
            ),
            // 40. #1090 리뷰 A BLK-1c: 소문자 외부 타입 별칭 + 값 글로브를 명시 재수출 체인(`pub use crate::m::helper;`)으로 경유해도 값 피호출을 추적한다.
            (
                "pub fn real_h() -> u32 { 1 } pub mod real { pub use crate::real_h as helper; } pub mod m { #[allow(unused_imports)] pub use std::ffi::c_int as helper; pub use crate::real::*; } pub mod a { pub use crate::m::helper; } pub fn main_fn() -> u32 { use crate::a::*; helper() }",
                "pub fn real_h() -> u32 { 2 } pub mod real { pub use crate::real_h as helper; } pub mod m { #[allow(unused_imports)] pub use std::ffi::c_int as helper; pub use crate::real::*; } pub mod a { pub use crate::m::helper; } pub fn main_fn() -> u32 { use crate::a::*; helper() }",
            ),
            // 41. #1090 리뷰 A BLK-1d: 안쪽 블록 소문자 외부 타입 별칭(`core::ffi::c_void as helper`)이 바깥 값 별칭을 가리지 않는다.
            (
                "mod real { pub fn real_h() -> u32 { 1 } } pub fn main_fn() -> u32 { use real::real_h as helper; { #[allow(unused_imports)] use core::ffi::c_void as helper; helper() } }",
                "mod real { pub fn real_h() -> u32 { 2 } } pub fn main_fn() -> u32 { use real::real_h as helper; { #[allow(unused_imports)] use core::ffi::c_void as helper; helper() } }",
            ),
            // 42. #1090 리뷰 A BLK-1e: 소문자 외부 모듈 별칭(`std::os::fd as helper`)이 같은 스코프 값 글로브를 가리지 않는다.
            (
                "pub fn real_h() -> u32 { 1 } pub mod real { pub use crate::real_h as helper; } pub fn main_fn() -> u32 { #[allow(unused_imports)] use std::os::fd as helper; use crate::real::*; helper() }",
                "pub fn real_h() -> u32 { 2 } pub mod real { pub use crate::real_h as helper; } pub fn main_fn() -> u32 { #[allow(unused_imports)] use std::os::fd as helper; use crate::real::*; helper() }",
            ),
        ];
        let mut snippet_idx = 0usize;
        for (a, b) in pos_pairs {
            assert_valid_rust(snippet_idx, a);
            assert_valid_rust(snippet_idx + 1, b);
            snippet_idx += 2;
            assert_ne!(
                buildsig::extract_fn_normalized(a, &["main_fn"]).unwrap(),
                buildsig::extract_fn_normalized(b, &["main_fn"]).unwrap(),
                "visible local target or out-of-scope external alias must rotate on real callee change: {a}"
            );
        }

        // B-1 / B-1a / B-1b 음성 대조(전건 rustc rc=0 유효 Rust):
        let neg_root_a =
            "use std::mem::size_of as helper; pub fn main_fn() -> usize { helper::<u8>() }";
        assert_valid_rust(snippet_idx, neg_root_a);
        snippet_idx += 1;
        let neg_root_out = buildsig::extract_fn_normalized(neg_root_a, &["main_fn"]).unwrap();
        assert!(
            neg_root_out.contains("unresolved:helper")
                && !neg_root_out.contains("helper:fn:helper"),
            "same-scope external alias must stay unresolved: {neg_root_out}"
        );

        let neg_pairs: [(&str, &str); 11] = [
            // 1. 함수 블록 앞쪽 외부 `use` 가 바깥 `fn helper` 를 가린다.
            (
                "#[allow(dead_code)] fn helper() -> u32 { 1 } pub fn main_fn() -> usize { use std::mem::size_of as helper; helper::<u8>() }",
                "#[allow(dead_code)] fn helper() -> u32 { 2 } pub fn main_fn() -> usize { use std::mem::size_of as helper; helper::<u8>() }",
            ),
            // 2. B-1b 음성 대조: 같은 함수 블록 뒤쪽에 선언된 외부 `use` 도 블록 전체 호이스팅으로 앞선 참조에서 바깥 `fn helper` 를 가린다.
            (
                "#[allow(dead_code)] fn helper() -> u32 { 1 } pub fn main_fn() -> usize { let x = helper::<u8>(); use std::mem::size_of as helper; x }",
                "#[allow(dead_code)] fn helper() -> u32 { 2 } pub fn main_fn() -> usize { let x = helper::<u8>(); use std::mem::size_of as helper; x }",
            ),
            // 3. B-1a 음성 대조: 하위 `mod a` 가 `use super::*;` 로 파일 루트 외부 별칭을 재수입하면 형제 `other::helper` 를 끌어오지 않는다.
            (
                "use std::mem::size_of as helper; pub mod other { pub fn helper() -> u32 { 1 } } pub mod a { use super::*; pub fn main_fn() -> usize { helper::<u8>() } }",
                "use std::mem::size_of as helper; pub mod other { pub fn helper() -> u32 { 2 } } pub mod a { use super::*; pub fn main_fn() -> usize { helper::<u8>() } }",
            ),
            // 4. B-1a 음성 대조: 하위 `mod a` 가 명시 `use super::helper;` 로 파일 루트 외부 별칭을 재수입해도 형제 `other::helper` 를 끌어오지 않는다.
            (
                "use std::mem::size_of as helper; pub mod other { pub fn helper() -> u32 { 1 } } pub mod a { use super::helper; pub fn main_fn() -> usize { helper::<u8>() } }",
                "use std::mem::size_of as helper; pub mod other { pub fn helper() -> u32 { 2 } } pub mod a { use super::helper; pub fn main_fn() -> usize { helper::<u8>() } }",
            ),
            // 5. #1076 BLK-1 음성 대조 1: 안쪽 블록 글로브(`use crate::a::*;`)가 외부 별칭을 들여오면 바깥 자유 `fn helper` 를 가린다.
            (
                "#[allow(dead_code)] fn helper() -> u32 { 1 } pub mod a { pub use std::mem::size_of as helper; } pub fn main_fn() -> usize { { use crate::a::*; helper::<u8>() } }",
                "#[allow(dead_code)] fn helper() -> u32 { 2 } pub mod a { pub use std::mem::size_of as helper; } pub fn main_fn() -> usize { { use crate::a::*; helper::<u8>() } }",
            ),
            // 6. #1076 BLK-1 음성 대조 2: 안쪽 블록 글로브 외부 별칭은 바깥 명시 로컬 별칭(`use real::real_h as helper;`)도 가린다.
            (
                "#[allow(dead_code)] mod real { pub fn real_h() -> u32 { 1 } } #[allow(unused_imports)] use real::real_h as helper; pub mod a { pub use std::mem::size_of as helper; } pub fn main_fn() -> usize { { use crate::a::*; helper::<u8>() } }",
                "#[allow(dead_code)] mod real { pub fn real_h() -> u32 { 2 } } #[allow(unused_imports)] use real::real_h as helper; pub mod a { pub use std::mem::size_of as helper; } pub fn main_fn() -> usize { { use crate::a::*; helper::<u8>() } }",
            ),
            // 7. #1076 BLK-1 음성 대조 3: 같은 스코프에서는 명시 외부 별칭이 글로브 로컬 `fn` 을 가린다.
            (
                "pub mod loc { #[allow(dead_code)] pub fn helper() -> u32 { 1 } } pub fn main_fn() -> usize { #[allow(unused_imports)] use crate::loc::*; use std::mem::size_of as helper; helper::<u8>() }",
                "pub mod loc { #[allow(dead_code)] pub fn helper() -> u32 { 2 } } pub fn main_fn() -> usize { #[allow(unused_imports)] use crate::loc::*; use std::mem::size_of as helper; helper::<u8>() }",
            ),
            // 8. #1076 BLK-2 음성 대조: `pub use super::*;` 글로브 재수출을 거친 외부 별칭 명시 수입(`use crate::a::helper;`)은 형제 `other::helper` 를 끌어오지 않는다.
            (
                "use std::mem::size_of as helper; pub mod other { pub fn helper() -> u32 { 1 } } pub mod a { pub use super::*; } pub mod b { use crate::a::helper; pub fn main_fn() -> usize { helper::<u8>() } }",
                "use std::mem::size_of as helper; pub mod other { pub fn helper() -> u32 { 2 } } pub mod a { pub use super::*; } pub mod b { use crate::a::helper; pub fn main_fn() -> usize { helper::<u8>() } }",
            ),
            // 9. #1076 BLK-3 음성 대조: 10단 외부 별칭 이름 변경 재수출 체인도 절단 없이 외부 별칭으로 해석돼 죽은 바깥 `fn helper` 를 가린다.
            (
                "#[allow(dead_code)] fn helper() -> u32 { 1 } mod m0 { pub use std::mem::size_of as h0; } mod m1 { pub use super::m0::h0 as h1; } mod m2 { pub use super::m1::h1 as h2; } mod m3 { pub use super::m2::h2 as h3; } mod m4 { pub use super::m3::h3 as h4; } mod m5 { pub use super::m4::h4 as h5; } mod m6 { pub use super::m5::h5 as h6; } mod m7 { pub use super::m6::h6 as h7; } mod m8 { pub use super::m7::h7 as h8; } mod m9 { pub use super::m8::h8 as h9; } pub fn main_fn() -> usize { use m9::h9 as helper; helper::<u8>() }",
                "#[allow(dead_code)] fn helper() -> u32 { 2 } mod m0 { pub use std::mem::size_of as h0; } mod m1 { pub use super::m0::h0 as h1; } mod m2 { pub use super::m1::h1 as h2; } mod m3 { pub use super::m2::h2 as h3; } mod m4 { pub use super::m3::h3 as h4; } mod m5 { pub use super::m4::h4 as h5; } mod m6 { pub use super::m5::h5 as h6; } mod m7 { pub use super::m6::h6 as h7; } mod m8 { pub use super::m7::h7 as h8; } mod m9 { pub use super::m8::h8 as h9; } pub fn main_fn() -> usize { use m9::h9 as helper; helper::<u8>() }",
            ),
            // 10. #1087 BLK-1 음성 대조: 같은 스코프의 외부 trait 별칭(`Debug as helper`)과 외부 값 글로브(`ext::*` -> `size_of as helper`) 공존 시 바깥 죽은 `fn helper` 를 가린다.
            (
                "#[allow(dead_code)] fn helper() -> u32 { 1 } pub mod ext { pub use std::mem::size_of as helper; } pub fn main_fn() -> usize { { #[allow(unused_imports)] use std::fmt::Debug as helper; use crate::ext::*; helper::<u8>() } }",
                "#[allow(dead_code)] fn helper() -> u32 { 2 } pub mod ext { pub use std::mem::size_of as helper; } pub fn main_fn() -> usize { { #[allow(unused_imports)] use std::fmt::Debug as helper; use crate::ext::*; helper::<u8>() } }",
            ),
            // 11. #1087 BLK-2 음성 대조: 모듈 별칭을 거친 글로브(`use crate::a::b::*;`)가 외부 값 별칭을 들여오면 바깥 죽은 `fn helper` 를 가린다.
            (
                "#[allow(dead_code)] fn helper() -> u32 { 1 } pub mod real { pub use std::mem::size_of as helper; } pub mod a { pub use crate::real as b; } pub fn main_fn() -> usize { { use crate::a::b::*; helper::<u8>() } }",
                "#[allow(dead_code)] fn helper() -> u32 { 2 } pub mod real { pub use std::mem::size_of as helper; } pub mod a { pub use crate::real as b; } pub fn main_fn() -> usize { { use crate::a::b::*; helper::<u8>() } }",
            ),
        ];
        for (a, b) in neg_pairs {
            assert_valid_rust(snippet_idx, a);
            assert_valid_rust(snippet_idx + 1, b);
            snippet_idx += 2;
            let out_a = buildsig::extract_fn_normalized(a, &["main_fn"]).unwrap();
            let out_b = buildsig::extract_fn_normalized(b, &["main_fn"]).unwrap();
            assert_eq!(
                out_a, out_b,
                "visible external alias must shadow unrelated local fn helper: {a}"
            );
            assert!(
                out_a.contains("unresolved:helper") && !out_a.contains("helper:fn:helper"),
                "visible external alias must stay unresolved without pulling local fn: {out_a}"
            );
        }
        // 비정상(순환) 재수출 입력에 대한 사이클 가드·fail-closed 종료 검증(무한 재귀 없음 및 로컬 후보 보존):
        let cyc_a = "mod a { pub use super::b::h2 as h1; } mod b { pub use super::a::h1 as h2; } fn h1() -> u32 { 1 } pub fn main_fn() -> u32 { use a::h1 as helper; helper() }";
        let cyc_b = "mod a { pub use super::b::h2 as h1; } mod b { pub use super::a::h1 as h2; } fn h1() -> u32 { 2 } pub fn main_fn() -> u32 { use a::h1 as helper; helper() }";
        assert_ne!(
            buildsig::extract_fn_normalized(cyc_a, &["main_fn"]).unwrap(),
            buildsig::extract_fn_normalized(cyc_b, &["main_fn"]).unwrap(),
            "cyclic reexport guard must terminate and fail-closed toward tracking local candidates"
        );
        let cyc_mod_a = "pub mod a { pub use crate::b as x; } pub mod b { pub use crate::a as x; } fn helper() -> u32 { 1 } pub fn main_fn() -> u32 { use crate::a::x::x::*; helper() }";
        let cyc_mod_b = "pub mod a { pub use crate::b as x; } pub mod b { pub use crate::a as x; } fn helper() -> u32 { 2 } pub fn main_fn() -> u32 { use crate::a::x::x::*; helper() }";
        assert_ne!(
            buildsig::extract_fn_normalized(cyc_mod_a, &["main_fn"]).unwrap(),
            buildsig::extract_fn_normalized(cyc_mod_b, &["main_fn"]).unwrap(),
            "cyclic module-alias glob guard must terminate and fail-closed toward tracking local candidates"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn inv10_1087_adv_self_mod_alias_and_local_name_collision() {
        use super::buildsig;
        let dir = mk_temp_dir("inv10_1087_adv");
        let rustc_bin = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
        let assert_valid_rust = |idx: usize, code: &str| {
            let rs = dir.join(format!("adv_case_{idx}.rs"));
            let rmeta = dir.join(format!("libadv_case_{idx}.rmeta"));
            fs::write(&rs, code).unwrap();
            let out = Command::new(&rustc_bin)
                .args([
                    "--edition",
                    "2021",
                    "--crate-type=lib",
                    "--emit=metadata",
                    "-o",
                ])
                .arg(&rmeta)
                .arg(&rs)
                .output()
                .expect("rustc must run for INV-03 valid-Rust test check");
            assert!(
                out.status.success(),
                "test snippet #{idx} must be valid Rust (rc=0): {code}\n{}",
                String::from_utf8_lossy(&out.stderr)
            );
        };

        // 양성 대조 4쌍: 단독 `self` 모듈 별칭 3변형(ADV-A1~A3)과 로컬 동명 mod/fn 충돌(ADV-B1)에서도
        // 별칭이 가리키는 실제 피호출(`deep_h`) 변경은 서명을 회전시켜야 한다(INV-06 과소무효화 금지).
        let pos_pairs: [(&str, &str); 4] = [
            // ADV-A1: 함수 블록 로컬 `use self as me; use me::real::*;`
            (
                "pub fn deep_h() -> u32 { 1 } pub mod real { pub use crate::deep_h as helper; } pub fn main_fn() -> u32 { use self as me; use me::real::*; helper() }",
                "pub fn deep_h() -> u32 { 2 } pub mod real { pub use crate::deep_h as helper; } pub fn main_fn() -> u32 { use self as me; use me::real::*; helper() }",
            ),
            // ADV-A2: 하위 모듈 `pub use self as me;` + `use crate::sub::me::real::*;`
            (
                "pub fn deep_h() -> u32 { 1 } pub mod sub { pub use self as me; pub mod real { pub use crate::deep_h as helper; } } pub fn main_fn() -> u32 { use crate::sub::me::real::*; helper() }",
                "pub fn deep_h() -> u32 { 2 } pub mod sub { pub use self as me; pub mod real { pub use crate::deep_h as helper; } } pub fn main_fn() -> u32 { use crate::sub::me::real::*; helper() }",
            ),
            // ADV-A3: 루트 `pub use self::{self as me};` + `use me::real::*;`
            (
                "pub fn deep_h() -> u32 { 1 } pub mod real { pub use crate::deep_h as helper; } pub use self::{self as me}; pub fn main_fn() -> u32 { use me::real::*; helper() }",
                "pub fn deep_h() -> u32 { 2 } pub mod real { pub use crate::deep_h as helper; } pub use self::{self as me}; pub fn main_fn() -> u32 { use me::real::*; helper() }",
            ),
            // ADV-B1: 무관한 로컬 `pub mod ffi {}` + `pub fn c_int()` 공존 하에서도 `std::ffi::c_int` 별칭은
            // 값 바인딩으로 오판되지 않고 같은 스코프 값 글로브(`real::*`)의 `deep_h` 를 추적한다.
            (
                "pub fn deep_h() -> u32 { 1 } pub mod unrelated_a { pub mod ffi {} } pub mod unrelated_b { pub fn c_int() -> u32 { 99 } } pub mod real { pub use crate::deep_h as helper; } pub fn main_fn() -> u32 { #[allow(unused_imports)] use std::ffi::c_int as helper; use crate::real::*; helper() }",
                "pub fn deep_h() -> u32 { 2 } pub mod unrelated_a { pub mod ffi {} } pub mod unrelated_b { pub fn c_int() -> u32 { 99 } } pub mod real { pub use crate::deep_h as helper; } pub fn main_fn() -> u32 { #[allow(unused_imports)] use std::ffi::c_int as helper; use crate::real::*; helper() }",
            ),
        ];
        let mut snippet_idx = 0usize;
        for (a, b) in pos_pairs {
            assert_valid_rust(snippet_idx, a);
            assert_valid_rust(snippet_idx + 1, b);
            snippet_idx += 2;
            assert_ne!(
                buildsig::extract_fn_normalized(a, &["main_fn"]).unwrap(),
                buildsig::extract_fn_normalized(b, &["main_fn"]).unwrap(),
                "self module alias or local name collision must not block value-namespace callee: {a}"
            );
        }

        // 음성 대조 4쌍: 같은 입력에서 실제 피호출이 아닌 무관한 정의 변경은 서명을 회전시키지 않는다.
        let neg_pairs: [(&str, &str); 4] = [
            // ADV-A1 음성: 무관한 `bystander` fn 변경은 무시한다.
            (
                "pub fn deep_h() -> u32 { 1 } pub fn bystander() -> u32 { 99 } pub mod real { pub use crate::deep_h as helper; } pub fn main_fn() -> u32 { use self as me; use me::real::*; helper() }",
                "pub fn deep_h() -> u32 { 1 } pub fn bystander() -> u32 { 100 } pub mod real { pub use crate::deep_h as helper; } pub fn main_fn() -> u32 { use self as me; use me::real::*; helper() }",
            ),
            // ADV-A2 음성: 무관한 `bystander` fn 변경은 무시한다.
            (
                "pub fn deep_h() -> u32 { 1 } pub fn bystander() -> u32 { 99 } pub mod sub { pub use self as me; pub mod real { pub use crate::deep_h as helper; } } pub fn main_fn() -> u32 { use crate::sub::me::real::*; helper() }",
                "pub fn deep_h() -> u32 { 1 } pub fn bystander() -> u32 { 100 } pub mod sub { pub use self as me; pub mod real { pub use crate::deep_h as helper; } } pub fn main_fn() -> u32 { use crate::sub::me::real::*; helper() }",
            ),
            // ADV-A3 음성: 무관한 `bystander` fn 변경은 무시한다.
            (
                "pub fn deep_h() -> u32 { 1 } pub fn bystander() -> u32 { 99 } pub mod real { pub use crate::deep_h as helper; } pub use self::{self as me}; pub fn main_fn() -> u32 { use me::real::*; helper() }",
                "pub fn deep_h() -> u32 { 1 } pub fn bystander() -> u32 { 100 } pub mod real { pub use crate::deep_h as helper; } pub use self::{self as me}; pub fn main_fn() -> u32 { use me::real::*; helper() }",
            ),
            // ADV-B1 음성: 같은 로컬 `ffi`/`c_int` 충돌 환경에서도 허용목록 값 경로(`std::mem::size_of`)가
            // 확정되면 바깥 동명 `fn helper` 변경은 서명을 회전시키지 않는다.
            (
                "#[allow(dead_code)] fn helper() -> u32 { 99 } pub mod unrelated_a { pub mod ffi {} } pub mod unrelated_b { pub fn c_int() -> u32 { 99 } } pub fn main_fn() -> usize { #[allow(unused_imports)] use std::ffi::c_int as alias_t; use std::mem::size_of as helper; helper::<u8>() }",
                "#[allow(dead_code)] fn helper() -> u32 { 100 } pub mod unrelated_a { pub mod ffi {} } pub mod unrelated_b { pub fn c_int() -> u32 { 99 } } pub fn main_fn() -> usize { #[allow(unused_imports)] use std::ffi::c_int as alias_t; use std::mem::size_of as helper; helper::<u8>() }",
            ),
        ];
        for (a, b) in neg_pairs {
            assert_valid_rust(snippet_idx, a);
            assert_valid_rust(snippet_idx + 1, b);
            snippet_idx += 2;
            assert_eq!(
                buildsig::extract_fn_normalized(a, &["main_fn"]).unwrap(),
                buildsig::extract_fn_normalized(b, &["main_fn"]).unwrap(),
                "unrelated definition change must not rotate resolved callee signature: {a}"
            );
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn inv10_1087_adv_c_leading_colon_single_seg_macro_mod_and_priv_glob() {
        use super::buildsig;
        let dir = mk_temp_dir("inv10_1087_adv_c");
        let rustc_bin = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
        let assert_valid_rust = |idx: usize, code: &str| {
            let rs = dir.join(format!("adv_c_case_{idx}.rs"));
            let rmeta = dir.join(format!("libadv_c_case_{idx}.rmeta"));
            fs::write(&rs, code).unwrap();
            let out = Command::new(&rustc_bin)
                .args([
                    "--edition",
                    "2021",
                    "--crate-type=lib",
                    "--emit=metadata",
                    "-o",
                ])
                .arg(&rmeta)
                .arg(&rs)
                .output()
                .expect("rustc must run for INV-03 valid-Rust test check");
            assert!(
                out.status.success(),
                "test snippet #{idx} must be valid Rust (rc=0): {code}\n{}",
                String::from_utf8_lossy(&out.stderr)
            );
        };

        // 양성 대조 12쌍(ADV-C1~C4 + 검증 2/2 BLK-1 std/core 모듈 별칭 + 매크로 생성 하위 모듈 차폐 + 선행 `::` + extern crate + 비공개 글로브 가시성):
        // 실제 호출되는 피호출 본문이 바뀔 때 서명이 반드시 회전해야 한다(INV-06 과소무효화 0).
        let pos_pairs: [(&str, &str); 12] = [
            // 1. ADV-C1: 단일 세그먼트 `use std as helper;` 가 타 모듈 동명 `fn std()` 에 오염되지 않고 값 글로브를 추적한다.
            (
                "pub mod unrelated { pub fn std() -> u32 { 99 } } pub fn deep_h() -> u32 { 1 } pub mod real { pub use crate::deep_h as helper; } pub fn main_fn() -> u32 { #[allow(unused_imports)] use std as helper; use crate::real::*; helper() }",
                "pub mod unrelated { pub fn std() -> u32 { 99 } } pub fn deep_h() -> u32 { 2 } pub mod real { pub use crate::deep_h as helper; } pub fn main_fn() -> u32 { #[allow(unused_imports)] use std as helper; use crate::real::*; helper() }",
            ),
            // 2. ADV-C2: 선행 `::` 단일 세그먼트 `use ::core as helper;` 가 타 모듈 동명 `fn core()` 에 오염되지 않는다.
            (
                "pub mod unrelated { pub fn core() -> u32 { 99 } } pub fn deep_h() -> u32 { 1 } pub mod real { pub use crate::deep_h as helper; } pub fn main_fn() -> u32 { #[allow(unused_imports)] use ::core as helper; use crate::real::*; helper() }",
                "pub mod unrelated { pub fn core() -> u32 { 99 } } pub fn deep_h() -> u32 { 2 } pub mod real { pub use crate::deep_h as helper; } pub fn main_fn() -> u32 { #[allow(unused_imports)] use ::core as helper; use crate::real::*; helper() }",
            ),
            // 3. ADV-C3: 로컬 모듈 `m` 해석 성공 후 매개변수 매크로 생성 타입(`mk_ty!(c_int)`) 미색인 시 타 모듈 `unrelated::c_int` 로 폴백하지 않는다.
            (
                "macro_rules! mk_ty { ($n:ident) => { pub trait $n {} }; } pub mod m { mk_ty!(c_int); } pub mod unrelated { pub fn c_int() -> u32 { 99 } } pub fn deep_h() -> u32 { 1 } pub mod real { pub use crate::deep_h as helper; } pub fn main_fn() -> u32 { #[allow(unused_imports)] use crate::m::c_int as helper; use crate::real::*; helper() }",
                "macro_rules! mk_ty { ($n:ident) => { pub trait $n {} }; } pub mod m { mk_ty!(c_int); } pub mod unrelated { pub fn c_int() -> u32 { 99 } } pub fn deep_h() -> u32 { 2 } pub mod real { pub use crate::deep_h as helper; } pub fn main_fn() -> u32 { #[allow(unused_imports)] use crate::m::c_int as helper; use crate::real::*; helper() }",
            ),
            // 4. ADV-C4: 로컬 `pub mod std { pub mod mem { mk_ty!(size_of); } }` 해석 성공 후 `is_known_external_value_path` 로 폴스루하지 않는다.
            (
                "#[macro_use] macro_rules! mk_ty { ($n:ident) => { pub trait $n {} }; } pub mod std { pub mod mem { mk_ty!(size_of); } } pub fn deep_h() -> u32 { 1 } pub mod real { pub use crate::deep_h as helper; } pub fn main_fn() -> u32 { #[allow(unused_imports)] use std::mem::size_of as helper; use crate::real::*; helper() }",
                "#[macro_use] macro_rules! mk_ty { ($n:ident) => { pub trait $n {} }; } pub mod std { pub mod mem { mk_ty!(size_of); } } pub fn deep_h() -> u32 { 2 } pub mod real { pub use crate::deep_h as helper; } pub fn main_fn() -> u32 { #[allow(unused_imports)] use std::mem::size_of as helper; use crate::real::*; helper() }",
            ),
            // 5. 선행 `::std::ffi::c_int` 는 로컬 `pub mod std { pub mod ffi { pub fn c_int() } }` 와 매칭되지 않는다.
            (
                "pub fn deep_h() -> u32 { 1 } pub mod std { pub mod ffi { pub fn c_int() -> u32 { 99 } } } pub mod real { pub use crate::deep_h as helper; } pub fn main_fn() -> u32 { #[allow(unused_imports)] use ::std::ffi::c_int as helper; use crate::real::*; helper() }",
                "pub fn deep_h() -> u32 { 2 } pub mod std { pub mod ffi { pub fn c_int() -> u32 { 99 } } } pub mod real { pub use crate::deep_h as helper; } pub fn main_fn() -> u32 { #[allow(unused_imports)] use ::std::ffi::c_int as helper; use crate::real::*; helper() }",
            ),
            // 6. 선행 `::core::prelude::v1::*` 글로브는 로컬 `pub mod core` 로 오해석되어 바깥 값 별칭을 가리지 않는다.
            (
                "mod real { pub fn real_h() -> u32 { 1 } } pub mod core { pub mod prelude { pub mod v1 { pub fn helper() -> u32 { 99 } } } } pub fn main_fn() -> u32 { use real::real_h as helper; { #[allow(unused_imports)] use ::core::prelude::v1::*; helper() } }",
                "mod real { pub fn real_h() -> u32 { 2 } } pub mod core { pub mod prelude { pub mod v1 { pub fn helper() -> u32 { 99 } } } } pub fn main_fn() -> u32 { use real::real_h as helper; { #[allow(unused_imports)] use ::core::prelude::v1::*; helper() } }",
            ),
            // 7. 로컬 모듈 안 `pub extern crate core as item;` 별칭도 타 모듈 `unrelated::item` 함수로 오판되지 않는다.
            (
                "pub fn deep_h() -> u32 { 1 } pub mod m { pub extern crate core as item; } pub mod unrelated { pub fn item() -> u32 { 99 } } pub mod real { pub use crate::deep_h as helper; } pub fn main_fn() -> u32 { #[allow(unused_imports)] use crate::m::item as helper; use crate::real::*; helper() }",
                "pub fn deep_h() -> u32 { 2 } pub mod m { pub extern crate core as item; } pub mod unrelated { pub fn item() -> u32 { 99 } } pub mod real { pub use crate::deep_h as helper; } pub fn main_fn() -> u32 { #[allow(unused_imports)] use crate::m::item as helper; use crate::real::*; helper() }",
            ),
            // 8. 외부 스코프 글로브(`use crate::m_priv::*;`)에서 대상 모듈의 비공개 `fn helper()` 는 바깥 값 별칭을 가리지 않는다.
            (
                "mod real { pub fn real_h() -> u32 { 1 } } pub mod m_priv { #[allow(dead_code)] fn helper() -> u32 { 99 } pub const USED: u32 = 0; } pub fn main_fn() -> u32 { use real::real_h as helper; { use crate::m_priv::*; let _ = USED; helper() } }",
                "mod real { pub fn real_h() -> u32 { 2 } } pub mod m_priv { #[allow(dead_code)] fn helper() -> u32 { 99 } pub const USED: u32 = 0; } pub fn main_fn() -> u32 { use real::real_h as helper; { use crate::m_priv::*; let _ = USED; helper() } }",
            ),
            // 9. 외부 스코프 글로브(`use crate::m_priv::*;`)에서 대상 모듈의 비공개 외부 값 `use` 는 바깥 로컬 `fn helper` 를 억제하지 않는다.
            (
                "fn helper() -> u32 { 1 } pub mod m_priv { #[allow(unused_imports)] use std::mem::size_of as helper; pub const USED: u32 = 0; } pub fn main_fn() -> u32 { { use crate::m_priv::*; let _ = USED; helper() } }",
                "fn helper() -> u32 { 2 } pub mod m_priv { #[allow(unused_imports)] use std::mem::size_of as helper; pub const USED: u32 = 0; } pub fn main_fn() -> u32 { { use crate::m_priv::*; let _ = USED; helper() } }",
            ),
            // 10. 검증 2/2 BLK-1 (`std` 모듈 별칭): 글로브 모듈 `a` 내부 `pub use crate::local_std as std; pub use std::mem::size_of as helper;` 가 매크로 생성 trait 일 때 `real::*` 값 피호출을 가리지 않는다.
            (
                "macro_rules! mk_ty { ($n:ident) => { pub trait $n {} }; } pub mod local_std { pub mod mem { mk_ty!(size_of); } } pub fn deep_h() -> u32 { 1 } #[allow(dead_code)] fn helper() -> u32 { 99 } pub mod real { pub use crate::deep_h as helper; } pub mod a { pub use crate::local_std as std; #[allow(unused_imports)] pub use std::mem::size_of as helper; pub use crate::real::*; } pub fn main_fn() -> u32 { { use crate::a::*; helper() } }",
                "macro_rules! mk_ty { ($n:ident) => { pub trait $n {} }; } pub mod local_std { pub mod mem { mk_ty!(size_of); } } pub fn deep_h() -> u32 { 2 } #[allow(dead_code)] fn helper() -> u32 { 99 } pub mod real { pub use crate::deep_h as helper; } pub mod a { pub use crate::local_std as std; #[allow(unused_imports)] pub use std::mem::size_of as helper; pub use crate::real::*; } pub fn main_fn() -> u32 { { use crate::a::*; helper() } }",
            ),
            // 11. 검증 2/2 BLK-1 (`core` 모듈 별칭): `pub use crate::local_core as core; pub use core::mem::size_of_val as helper;` 변형도 값 글로브를 가리지 않는다.
            (
                "macro_rules! mk_ty { ($n:ident) => { pub trait $n {} }; } pub mod local_core { pub mod mem { mk_ty!(size_of_val); } } pub fn deep_h() -> u32 { 1 } #[allow(dead_code)] fn helper() -> u32 { 99 } pub mod real { pub use crate::deep_h as helper; } pub mod a { pub use crate::local_core as core; #[allow(unused_imports)] pub use core::mem::size_of_val as helper; pub use crate::real::*; } pub fn main_fn() -> u32 { { use crate::a::*; helper() } }",
                "macro_rules! mk_ty { ($n:ident) => { pub trait $n {} }; } pub mod local_core { pub mod mem { mk_ty!(size_of_val); } } pub fn deep_h() -> u32 { 2 } #[allow(dead_code)] fn helper() -> u32 { 99 } pub mod real { pub use crate::deep_h as helper; } pub mod a { pub use crate::local_core as core; #[allow(unused_imports)] pub use core::mem::size_of_val as helper; pub use crate::real::*; } pub fn main_fn() -> u32 { { use crate::a::*; helper() } }",
            ),
            // 12. 첫 세그먼트 로컬 차폐 + 매크로 생성 하위 모듈(`mk_mod!(mem, size_of)`): 중간 모듈이 매크로로 생성되어 전체 접두 해석이 실패해도 첫 세그먼트 `std` 가 로컬 차폐되어 있으면 외부 허용목록으로 폴스루하지 않는다.
            (
                "macro_rules! mk_mod { ($m:ident, $n:ident) => { pub mod $m { pub trait $n {} } }; } pub mod local_std { mk_mod!(mem, size_of); } pub fn deep_h() -> u32 { 1 } pub mod real { pub use crate::deep_h as helper; } pub mod a { pub use crate::local_std as std; #[allow(unused_imports)] pub use std::mem::size_of as helper; pub use crate::real::*; } pub fn main_fn() -> u32 { { use crate::a::*; helper() } }",
                "macro_rules! mk_mod { ($m:ident, $n:ident) => { pub mod $m { pub trait $n {} } }; } pub mod local_std { mk_mod!(mem, size_of); } pub fn deep_h() -> u32 { 2 } pub mod real { pub use crate::deep_h as helper; } pub mod a { pub use crate::local_std as std; #[allow(unused_imports)] pub use std::mem::size_of as helper; pub use crate::real::*; } pub fn main_fn() -> u32 { { use crate::a::*; helper() } }",
            ),
        ];
        let mut snippet_idx = 0usize;
        for (a, b) in pos_pairs {
            assert_valid_rust(snippet_idx, a);
            assert_valid_rust(snippet_idx + 1, b);
            snippet_idx += 2;
            assert_ne!(
                buildsig::extract_fn_normalized(a, &["main_fn"]).unwrap(),
                buildsig::extract_fn_normalized(b, &["main_fn"]).unwrap(),
                "ADV-C/D under-invalidation regression: {a}"
            );
        }

        // 음성 대조 6쌍: 확정된 값 경로·가시 하위 모듈 수입에서는 무관한 정의 변경이 서명을 회전시키지 않는다.
        let neg_pairs: [(&str, &str); 6] = [
            // 1. ADV-C4 음성 대조: 로컬 `pub mod std` 가 있어도 선행 `::std::mem::size_of as helper` 는 외부 허용목록 값으로 확정되어 죽은 바깥 `fn helper` 변경을 억제한다.
            (
                "#[macro_use] macro_rules! mk_ty { ($n:ident) => { pub trait $n {} }; } #[allow(dead_code)] fn helper() -> u32 { 99 } pub mod std { pub mod mem { mk_ty!(size_of); } } pub fn main_fn() -> usize { use ::std::mem::size_of as helper; helper::<u8>() }",
                "#[macro_use] macro_rules! mk_ty { ($n:ident) => { pub trait $n {} }; } #[allow(dead_code)] fn helper() -> u32 { 100 } pub mod std { pub mod mem { mk_ty!(size_of); } } pub fn main_fn() -> usize { use ::std::mem::size_of as helper; helper::<u8>() }",
            ),
            // 2. 타 모듈에 동명 `pub fn size_of()` 가 있어도 `use std::mem::size_of as helper` 의 외부 값 억제가 깨지지 않는다.
            (
                "#[allow(dead_code)] fn helper() -> u32 { 1 } pub mod unrelated { pub fn size_of() -> usize { 99 } } pub fn main_fn() -> usize { use std::mem::size_of as helper; helper::<u8>() }",
                "#[allow(dead_code)] fn helper() -> u32 { 2 } pub mod unrelated { pub fn size_of() -> usize { 99 } } pub fn main_fn() -> usize { use std::mem::size_of as helper; helper::<u8>() }",
            ),
            // 3. 타 모듈에 동명 `pub mod mem {}` 이 있어도 `use std::mem::size_of as helper` 의 외부 값 억제가 깨지지 않는다.
            (
                "#[allow(dead_code)] fn helper() -> u32 { 1 } pub mod unrelated { pub mod mem {} } pub fn main_fn() -> usize { use std::mem::size_of as helper; helper::<u8>() }",
                "#[allow(dead_code)] fn helper() -> u32 { 2 } pub mod unrelated { pub mod mem {} } pub fn main_fn() -> usize { use std::mem::size_of as helper; helper::<u8>() }",
            ),
            // 4. 비공개 `use std::mem::size_of as helper;` 도 부모 모듈의 자식 모듈(`use super::*;`)에는 정상 가시하므로 바깥 죽은 `fn helper` 를 억제한다.
            (
                "#[allow(dead_code)] fn helper() -> u32 { 1 } pub mod parent { use std::mem::size_of as helper; pub mod child { use super::*; pub fn run() -> usize { helper::<u8>() } } } pub fn main_fn() -> usize { parent::child::run() }",
                "#[allow(dead_code)] fn helper() -> u32 { 2 } pub mod parent { use std::mem::size_of as helper; pub mod child { use super::*; pub fn run() -> usize { helper::<u8>() } } } pub fn main_fn() -> usize { parent::child::run() }",
            ),
            // 5. 단일 세그먼트 로컬 루트 함수 별칭(`use root_v as helper;`)은 무관한 `bystander` 변경에 회전하지 않는다.
            (
                "fn root_v() -> u32 { 7 } pub fn bystander() -> u32 { 1 } pub fn main_fn() -> u32 { use root_v as helper; helper() }",
                "fn root_v() -> u32 { 7 } pub fn bystander() -> u32 { 2 } pub fn main_fn() -> u32 { use root_v as helper; helper() }",
            ),
            // 6. 검증 2/2 NB-1: 로컬 `std` 모듈 별칭(`use crate::local_std as std;`)이 있어도 선행 `::std::mem::size_of as helper` 는 실제 표준 라이브러리 값 함수로 확정되어 바깥 죽은 `fn helper` 변경에 회전하지 않는다.
            (
                "macro_rules! mk_ty { ($n:ident) => { pub trait $n {} }; } pub mod local_std { pub mod mem { mk_ty!(size_of); } } #[allow(dead_code)] fn helper() -> u32 { 99 } pub fn main_fn() -> usize { #[allow(unused_imports)] use crate::local_std as std; use ::std::mem::size_of as helper; helper::<u8>() }",
                "macro_rules! mk_ty { ($n:ident) => { pub trait $n {} }; } pub mod local_std { pub mod mem { mk_ty!(size_of); } } #[allow(dead_code)] fn helper() -> u32 { 100 } pub fn main_fn() -> usize { #[allow(unused_imports)] use crate::local_std as std; use ::std::mem::size_of as helper; helper::<u8>() }",
            ),
        ];
        for (a, b) in neg_pairs {
            assert_valid_rust(snippet_idx, a);
            assert_valid_rust(snippet_idx + 1, b);
            snippet_idx += 2;
            assert_eq!(
                buildsig::extract_fn_normalized(a, &["main_fn"]).unwrap(),
                buildsig::extract_fn_normalized(b, &["main_fn"]).unwrap(),
                "negative contrast must not rotate on unrelated or suppressed definition: {a}"
            );
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn inv10_1087_raw_ident_and_macro_glob_reexport() {
        use super::buildsig;
        let dir = mk_temp_dir("inv10_1087_raw_macro_glob");
        let rustc_bin = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
        let assert_valid_rust = |idx: usize, code: &str| {
            let rs = dir.join(format!("raw_macro_case_{idx}.rs"));
            let rmeta = dir.join(format!("libraw_macro_case_{idx}.rmeta"));
            fs::write(&rs, code).unwrap();
            let out = Command::new(&rustc_bin)
                .args([
                    "--edition",
                    "2021",
                    "--crate-type=lib",
                    "--emit=metadata",
                    "-o",
                ])
                .arg(&rmeta)
                .arg(&rs)
                .output()
                .expect("rustc must run for INV-03 valid-Rust test check");
            assert!(
                out.status.success(),
                "test snippet #{idx} must be valid Rust (rc=0): {code}\n{}",
                String::from_utf8_lossy(&out.stderr)
            );
        };

        // 양성 대조 8쌍: raw identifier 차폐·별칭과 매크로 생성 글로브 재수출 체인에서도
        // 실제 피호출(`deep_h`) 변경은 서명을 회전시켜야 한다(INV-06 과소무효화 0).
        let pos_pairs: [(&str, &str); 8] = [
            // 1. `pub mod r#std` 로컬 차폐: `use std::mem::size_of as helper` 를 외부 값으로 확정하지 않는다.
            (
                "pub mod r#std { pub mod mem { pub trait size_of {} } } pub fn deep_h() -> u32 { 1 } pub mod real { pub use crate::deep_h as helper; } pub fn main_fn() -> u32 { #[allow(unused_imports)] use std::mem::size_of as helper; use crate::real::*; helper() }",
                "pub mod r#std { pub mod mem { pub trait size_of {} } } pub fn deep_h() -> u32 { 2 } pub mod real { pub use crate::deep_h as helper; } pub fn main_fn() -> u32 { #[allow(unused_imports)] use std::mem::size_of as helper; use crate::real::*; helper() }",
            ),
            // 2. 매크로 생성 trait를 품은 `pub mod r#std { pub mod mem { mk_ty!(size_of); } }` 형태(2차 검증 재현).
            (
                "#[macro_use] macro_rules! mk_ty { ($n:ident) => { pub trait $n {} }; } pub mod r#std { pub mod mem { mk_ty!(size_of); } } pub fn deep_h() -> u32 { 1 } pub mod real { pub use crate::deep_h as helper; } pub fn main_fn() -> u32 { #[allow(unused_imports)] use std::mem::size_of as helper; use crate::real::*; helper() }",
                "#[macro_use] macro_rules! mk_ty { ($n:ident) => { pub trait $n {} }; } pub mod r#std { pub mod mem { mk_ty!(size_of); } } pub fn deep_h() -> u32 { 2 } pub mod real { pub use crate::deep_h as helper; } pub fn main_fn() -> u32 { #[allow(unused_imports)] use std::mem::size_of as helper; use crate::real::*; helper() }",
            ),
            // 3. `pub use crate::local_std as r#std;` 별칭 차폐.
            (
                "pub mod local_std { pub mod mem { pub trait size_of {} } } pub fn deep_h() -> u32 { 1 } pub mod real { pub use crate::deep_h as helper; } pub mod a { pub use crate::local_std as r#std; #[allow(unused_imports)] pub use std::mem::size_of as helper; pub use crate::real::*; } pub fn main_fn() -> u32 { use crate::a::*; helper() }",
                "pub mod local_std { pub mod mem { pub trait size_of {} } } pub fn deep_h() -> u32 { 2 } pub mod real { pub use crate::deep_h as helper; } pub mod a { pub use crate::local_std as r#std; #[allow(unused_imports)] pub use std::mem::size_of as helper; pub use crate::real::*; } pub fn main_fn() -> u32 { use crate::a::*; helper() }",
            ),
            // 4. use 경로 세그먼트 자체가 raw인 `use r#std::mem::size_of as helper;`.
            (
                "pub mod std { pub mod mem { pub trait size_of {} } } pub fn deep_h() -> u32 { 1 } pub mod real { pub use crate::deep_h as helper; } pub fn main_fn() -> u32 { #[allow(unused_imports)] use r#std::mem::size_of as helper; use crate::real::*; helper() }",
                "pub mod std { pub mod mem { pub trait size_of {} } } pub fn deep_h() -> u32 { 2 } pub mod real { pub use crate::deep_h as helper; } pub fn main_fn() -> u32 { #[allow(unused_imports)] use r#std::mem::size_of as helper; use crate::real::*; helper() }",
            ),
            // 5. 참조·정의 이름의 raw 형태(`r#helper()` 호출, `fn r#helper` 정의)가 같은 이름으로 비교된다.
            (
                "pub fn deep_h() -> u32 { 1 } pub mod real { pub use crate::deep_h as helper; } pub fn main_fn() -> u32 { use crate::real::*; r#helper() }",
                "pub fn deep_h() -> u32 { 2 } pub mod real { pub use crate::deep_h as helper; } pub fn main_fn() -> u32 { use crate::real::*; r#helper() }",
            ),
            // 6. 매크로 생성 글로브 재수출 체인(2차 검증 재현): `a { mk_glob!(crate::real); }` + `use crate::a::*;`.
            (
                "macro_rules! mk_glob { ($p:path) => { pub use $p::*; }; } pub fn deep_h() -> u32 { 1 } pub mod real { pub use crate::deep_h as helper; } pub mod a { mk_glob!(crate::real); } pub fn main_fn() -> u32 { use crate::a::*; helper() }",
                "macro_rules! mk_glob { ($p:path) => { pub use $p::*; }; } pub fn deep_h() -> u32 { 2 } pub mod real { pub use crate::deep_h as helper; } pub mod a { mk_glob!(crate::real); } pub fn main_fn() -> u32 { use crate::a::*; helper() }",
            ),
            // 7. 매크로 글로브 모듈을 명시 별칭으로 수입하는 형태: `use crate::a::helper;`.
            (
                "macro_rules! mk_glob { ($p:path) => { pub use $p::*; }; } pub fn deep_h() -> u32 { 1 } pub mod real { pub use crate::deep_h as helper; } pub mod a { mk_glob!(crate::real); } pub fn main_fn() -> u32 { use crate::a::helper; helper() }",
                "macro_rules! mk_glob { ($p:path) => { pub use $p::*; }; } pub fn deep_h() -> u32 { 2 } pub mod real { pub use crate::deep_h as helper; } pub mod a { mk_glob!(crate::real); } pub fn main_fn() -> u32 { use crate::a::helper; helper() }",
            ),
            // 8. 매크로가 피호출 자체를 생성하는 형태: `a { mk_fn!(); }` + `use crate::a::*;`.
            (
                "macro_rules! mk_fn { () => { pub fn helper() -> u32 { crate::deep_h() } }; } pub fn deep_h() -> u32 { 1 } pub mod a { mk_fn!(); } pub fn main_fn() -> u32 { use crate::a::*; helper() }",
                "macro_rules! mk_fn { () => { pub fn helper() -> u32 { crate::deep_h() } }; } pub fn deep_h() -> u32 { 2 } pub mod a { mk_fn!(); } pub fn main_fn() -> u32 { use crate::a::*; helper() }",
            ),
        ];
        let mut snippet_idx = 0usize;
        for (a, b) in pos_pairs {
            assert_valid_rust(snippet_idx, a);
            assert_valid_rust(snippet_idx + 1, b);
            snippet_idx += 2;
            assert_ne!(
                buildsig::extract_fn_normalized(a, &["main_fn"]).unwrap(),
                buildsig::extract_fn_normalized(b, &["main_fn"]).unwrap(),
                "raw identifier or macro glob re-export must rotate with callee: {a}"
            );
        }

        // 음성 대조 5쌍: 확정된 외부 값·무관한 모듈의 매크로·별칭 대상이 아닌 정의 변경은 회전시키지 않는다.
        let neg_pairs: [(&str, &str); 5] = [
            // 1. `pub mod r#std` 가 있어도 선행 `::std::mem::size_of` 는 외부 값으로 확정되어 죽은 `fn helper` 변경을 억제한다.
            (
                "#[allow(dead_code)] fn helper() -> u32 { 99 } pub mod r#std { pub mod mem { pub trait size_of {} } } pub fn main_fn() -> usize { use ::std::mem::size_of as helper; helper::<u8>() }",
                "#[allow(dead_code)] fn helper() -> u32 { 100 } pub mod r#std { pub mod mem { pub trait size_of {} } } pub fn main_fn() -> usize { use ::std::mem::size_of as helper; helper::<u8>() }",
            ),
            // 2. 수입하지 않는 무관한 모듈의 매크로 글로브는 외부 값 억제를 깨지 않는다.
            (
                "macro_rules! mk_glob { ($p:path) => { pub use $p::*; }; } #[allow(dead_code)] fn helper() -> u32 { 99 } pub fn deep_h() -> u32 { 1 } pub mod real { pub use crate::deep_h as helper; } pub mod other { mk_glob!(crate::real); } pub fn main_fn() -> usize { use std::mem::size_of as helper; helper::<u8>() }",
                "macro_rules! mk_glob { ($p:path) => { pub use $p::*; }; } #[allow(dead_code)] fn helper() -> u32 { 100 } pub fn deep_h() -> u32 { 1 } pub mod real { pub use crate::deep_h as helper; } pub mod other { mk_glob!(crate::real); } pub fn main_fn() -> usize { use std::mem::size_of as helper; helper::<u8>() }",
            ),
            // 3. 매크로 글로브 체인에서도 별칭 대상이 아닌 무관한 정의 변경은 회전시키지 않는다.
            (
                "macro_rules! mk_glob { ($p:path) => { pub use $p::*; }; } pub fn deep_h() -> u32 { 1 } pub fn bystander() -> u32 { 1 } pub mod real { pub use crate::deep_h as helper; } pub mod a { mk_glob!(crate::real); } pub fn main_fn() -> u32 { use crate::a::*; helper() }",
                "macro_rules! mk_glob { ($p:path) => { pub use $p::*; }; } pub fn deep_h() -> u32 { 1 } pub fn bystander() -> u32 { 2 } pub mod real { pub use crate::deep_h as helper; } pub mod a { mk_glob!(crate::real); } pub fn main_fn() -> u32 { use crate::a::*; helper() }",
            ),
            // 4. 문자 그대로의 글로브 재수출에서 무관한 정의 변경은 회전시키지 않는다.
            (
                "pub fn deep_h() -> u32 { 1 } pub fn bystander() -> u32 { 1 } pub mod real { pub use crate::deep_h as helper; } pub mod a { pub use crate::real::*; } pub fn main_fn() -> u32 { use crate::a::*; helper() }",
                "pub fn deep_h() -> u32 { 1 } pub fn bystander() -> u32 { 2 } pub mod real { pub use crate::deep_h as helper; } pub mod a { pub use crate::real::*; } pub fn main_fn() -> u32 { use crate::a::*; helper() }",
            ),
            // 5. 함수 본문 식 위치 매크로(`vec!`)는 이름 바인딩을 만들지 않아 외부 값 억제를 깨지 않는다.
            (
                "#[allow(dead_code)] fn helper() -> u32 { 99 } pub fn main_fn() -> usize { let _v = vec![1u8]; use std::mem::size_of as helper; helper::<u8>() }",
                "#[allow(dead_code)] fn helper() -> u32 { 100 } pub fn main_fn() -> usize { let _v = vec![1u8]; use std::mem::size_of as helper; helper::<u8>() }",
            ),
        ];
        for (a, b) in neg_pairs {
            assert_valid_rust(snippet_idx, a);
            assert_valid_rust(snippet_idx + 1, b);
            snippet_idx += 2;
            assert_eq!(
                buildsig::extract_fn_normalized(a, &["main_fn"]).unwrap(),
                buildsig::extract_fn_normalized(b, &["main_fn"]).unwrap(),
                "negative contrast must not rotate on unrelated or suppressed definition: {a}"
            );
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn inv10_1087_dual_namespace_type_alias_and_mod_alias_glob() {
        use super::buildsig;
        let dir = mk_temp_dir("inv10_1087_dual_ns");
        let rustc_bin = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
        let assert_valid_rust = |idx: usize, code: &str| {
            let rs = dir.join(format!("case_{idx}.rs"));
            let rmeta = dir.join(format!("libcase_{idx}.rmeta"));
            fs::write(&rs, code).unwrap();
            let out = Command::new(&rustc_bin)
                .args([
                    "--edition",
                    "2021",
                    "--crate-type=lib",
                    "--emit=metadata",
                    "-o",
                ])
                .arg(&rmeta)
                .arg(&rs)
                .output()
                .expect("rustc must run for INV-03 valid-Rust test check");
            assert!(
                out.status.success(),
                "test snippet #{idx} must be valid Rust (rc=0): {code}\n{}",
                String::from_utf8_lossy(&out.stderr)
            );
        };

        // 양성 대조: 타입 전용 별칭·순수 타입 글로브 매칭이 값 이름공간 후보를 가리면 안 된다.
        let pos_pairs: [(&str, &str); 7] = [
            // 1. 모듈 안 타입 전용 별칭(중괄호 구조체) + 같은 모듈 값 글로브.
            (
                "mod types { pub struct Thing { pub x: u32 } } mod real { pub fn helper() -> u32 { 1 } } pub mod a { pub use crate::types::Thing as helper; pub use crate::real::*; } pub fn main_fn() -> u32 { { use crate::a::*; helper() } }",
                "mod types { pub struct Thing { pub x: u32 } } mod real { pub fn helper() -> u32 { 2 } } pub mod a { pub use crate::types::Thing as helper; pub use crate::real::*; } pub fn main_fn() -> u32 { { use crate::a::*; helper() } }",
            ),
            // 2. 모듈 안 외부 타입 별칭(`std::fmt::Debug`) + 같은 모듈 값 글로브.
            (
                "mod real { pub fn helper() -> u32 { 1 } } pub mod a { pub use std::fmt::Debug as helper; pub use crate::real::*; } pub fn main_fn() -> u32 { { use crate::a::*; helper() } }",
                "mod real { pub fn helper() -> u32 { 2 } } pub mod a { pub use std::fmt::Debug as helper; pub use crate::real::*; } pub fn main_fn() -> u32 { { use crate::a::*; helper() } }",
            ),
            // 3. 같은 스코프 외부 타입 별칭 + 같은 스코프 값 글로브.
            (
                "mod real { pub fn helper() -> u32 { 1 } } pub fn main_fn() -> u32 { use std::fmt::Debug as helper; use crate::real::*; helper() }",
                "mod real { pub fn helper() -> u32 { 2 } } pub fn main_fn() -> u32 { use std::fmt::Debug as helper; use crate::real::*; helper() }",
            ),
            // 4. 같은 스코프 로컬 중괄호 구조체 별칭 + 같은 스코프 값 글로브.
            (
                "mod types { pub struct Thing { pub x: u32 } } mod real { pub fn helper() -> u32 { 1 } } pub fn main_fn() -> u32 { use crate::types::Thing as helper; use crate::real::*; helper() }",
                "mod types { pub struct Thing { pub x: u32 } } mod real { pub fn helper() -> u32 { 2 } } pub fn main_fn() -> u32 { use crate::types::Thing as helper; use crate::real::*; helper() }",
            ),
            // 5. 글로브가 순수 타입 자유 정의(`trait`)만 매칭하면 바깥 값 별칭으로 폴스루한다.
            (
                "pub mod a { pub trait helper {} } mod real { pub fn real_h() -> u32 { 1 } } use real::real_h as helper; pub fn main_fn() -> u32 { { use crate::a::*; helper() } }",
                "pub mod a { pub trait helper {} } mod real { pub fn real_h() -> u32 { 2 } } use real::real_h as helper; pub fn main_fn() -> u32 { { use crate::a::*; helper() } }",
            ),
            // 6. BLK-2: 모듈 별칭(`pub use crate::real as b;`)을 거친 글로브의 이름 변경 별칭을 추적한다.
            (
                "pub fn deep_h() -> u32 { 1 } pub mod real { pub use crate::deep_h as real_h; } pub mod a { pub use crate::real as b; } pub fn main_fn() -> u32 { { use crate::a::b::*; real_h() } }",
                "pub fn deep_h() -> u32 { 2 } pub mod real { pub use crate::deep_h as real_h; } pub mod a { pub use crate::real as b; } pub fn main_fn() -> u32 { { use crate::a::b::*; real_h() } }",
            ),
            // 7. BLK-2: 루트 모듈 별칭(`use crate::real as a;`)을 거친 글로브를 추적한다.
            (
                "pub mod real { pub fn helper() -> u32 { 1 } } pub fn main_fn() -> u32 { use crate::real as a; use a::*; helper() }",
                "pub mod real { pub fn helper() -> u32 { 2 } } pub fn main_fn() -> u32 { use crate::real as a; use a::*; helper() }",
            ),
        ];
        let mut snippet_idx = 0usize;
        for (a, b) in pos_pairs {
            assert_valid_rust(snippet_idx, a);
            assert_valid_rust(snippet_idx + 1, b);
            snippet_idx += 2;
            assert_ne!(
                buildsig::extract_fn_normalized(a, &["main_fn"]).unwrap(),
                buildsig::extract_fn_normalized(b, &["main_fn"]).unwrap(),
                "type-only alias or pure-type glob must not block value-namespace callee: {a}"
            );
        }

        // 음성 대조: 값 이름공간 해석이 고정되면 무관한 동명 정의 변경은 회전시키지 않는다.
        let neg_pairs: [(&str, &str); 3] = [
            // 1. 타입 별칭(`std::fmt::Debug as helper`) + 값 글로브(`real::*` -> 허용목록 값 경로 `std::mem::size_of`)로
            //    `real::helper` 가 확정되면 바깥 죽은 `fn helper` 변경은 무시한다.
            //    (#1090 BLK-1 이후 허용목록 밖 외부 별칭은 타입 전용으로 단정하지 않으므로, 값 이름공간 확정·억제는
            //     글로브 쪽 값 경로가 표준 라이브러리 자유 함수 허용목록에 있을 때 성립한다.)
            (
                "#[allow(dead_code)] fn helper() -> u32 { 99 } pub mod real { pub use std::mem::size_of as helper; } pub mod a { #[allow(unused_imports)] pub use std::fmt::Debug as helper; pub use crate::real::*; } pub fn main_fn() -> usize { { use crate::a::*; helper::<u8>() } }",
                "#[allow(dead_code)] fn helper() -> u32 { 100 } pub mod real { pub use std::mem::size_of as helper; } pub mod a { #[allow(unused_imports)] pub use std::fmt::Debug as helper; pub use crate::real::*; } pub fn main_fn() -> usize { { use crate::a::*; helper::<u8>() } }",
            ),
            // 2. BLK-2 모듈 별칭 글로브가 `deep_h` 로 확정되면 형제 `other::real_h` 변경은 무시한다.
            (
                "pub mod other { pub fn real_h() -> u32 { 99 } } pub mod real { pub use std::mem::size_of as real_h; } pub mod a { pub use crate::real as b; } pub fn main_fn() -> usize { { use crate::a::b::*; real_h::<u8>() } }",
                "pub mod other { pub fn real_h() -> u32 { 100 } } pub mod real { pub use std::mem::size_of as real_h; } pub mod a { pub use crate::real as b; } pub fn main_fn() -> usize { { use crate::a::b::*; real_h::<u8>() } }",
            ),
            // 3. 순수 타입 글로브 뒤 바깥 외부 값 별칭(`size_of`)이 확정되면 바깥 죽은 `fn helper` 변경은 무시한다.
            (
                "pub mod a { pub trait helper {} } pub fn main_fn() -> usize { use std::mem::size_of as helper; { use crate::a::*; helper::<u8>() } }",
                "pub mod a { pub trait helper {} } pub fn main_fn() -> usize { use std::mem::size_of as helper; { use crate::a::*; helper::<u8>() } }",
            ),
        ];
        for (a, b) in neg_pairs {
            assert_valid_rust(snippet_idx, a);
            assert_valid_rust(snippet_idx + 1, b);
            snippet_idx += 2;
            assert_eq!(
                buildsig::extract_fn_normalized(a, &["main_fn"]).unwrap(),
                buildsig::extract_fn_normalized(b, &["main_fn"]).unwrap(),
                "resolved value-namespace callee must not pull unrelated same-name fn: {a}"
            );
        }

        // fail-closed 대조(#1090 리뷰 A BLK-1): 허용목록 밖 외부 별칭(`std::fmt::Debug as helper`)은
        // 타입 전용임을 파일만으로 증명할 수 없으므로, 같은 스코프 값 글로브가 로컬 `real::deep_h` 를
        // 가리켜도 바깥 동명 `fn helper` 후보를 억제하지 않는다(과잉 무효화 방향, 과소무효화 0 우선).
        // #1092 당시의 대문자 휴리스틱 억제 기대는 이 fail-closed 계약으로 대체됐다.
        let fc_a = "pub fn deep_h() -> u32 { 1 } #[allow(dead_code)] fn helper() -> u32 { 99 } pub mod real { pub use crate::deep_h as helper; } pub mod a { #[allow(unused_imports)] pub use std::fmt::Debug as helper; pub use crate::real::*; } pub fn main_fn() -> u32 { { use crate::a::*; helper() } }";
        let fc_b = "pub fn deep_h() -> u32 { 1 } #[allow(dead_code)] fn helper() -> u32 { 100 } pub mod real { pub use crate::deep_h as helper; } pub mod a { #[allow(unused_imports)] pub use std::fmt::Debug as helper; pub use crate::real::*; } pub fn main_fn() -> u32 { { use crate::a::*; helper() } }";
        assert_valid_rust(snippet_idx, fc_a);
        assert_valid_rust(snippet_idx + 1, fc_b);
        assert_ne!(
            buildsig::extract_fn_normalized(fc_a, &["main_fn"]).unwrap(),
            buildsig::extract_fn_normalized(fc_b, &["main_fn"]).unwrap(),
            "unlisted external alias must fail closed toward keeping same-name local fn candidates"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn b3_r3_multi_where_impl_and_trait_classification_inv10() {
        use super::buildsig;
        // B-3 양성 대조: 다항 `where` 절(predicate 콤마)이 있는 impl/trait 헤더가 Items 로 분류돼
        // 소속 타입 메서드(`s.helper()`) 색인이 동작해야 한다.
        let pos_pairs: [(&str, &str); 5] = [
            (
                "struct S<T>(T); trait Mk { fn mk(&self) -> u8; } impl<T> S<T> where T: Copy, T: Mk { fn helper(&self) -> u32 { self.0.mk() as u32 + 1 } } pub fn main_fn(s: S<u8>) -> u32 { s.helper() }",
                "struct S<T>(T); trait Mk { fn mk(&self) -> u8; } impl<T> S<T> where T: Copy, T: Mk { fn helper(&self) -> u32 { self.0.mk() as u32 + 2 } } pub fn main_fn(s: S<u8>) -> u32 { s.helper() }",
            ),
            (
                "struct S<T>(T); trait Tr { fn helper(&self) -> u32; } impl<T> Tr for S<T> where T: Copy, T: Clone { fn helper(&self) -> u32 { 1 } } pub fn main_fn(s: S<u8>) -> u32 { s.helper() }",
                "struct S<T>(T); trait Tr { fn helper(&self) -> u32; } impl<T> Tr for S<T> where T: Copy, T: Clone { fn helper(&self) -> u32 { 2 } } pub fn main_fn(s: S<u8>) -> u32 { s.helper() }",
            ),
            (
                "struct S<T>(T); trait Mk { fn mk(&self) -> u8; } impl<T> S<T> where T: Copy, T: Clone, T: Mk { fn helper(&self) -> u32 { 1 } } pub fn main_fn(s: S<u8>) -> u32 { s.helper() }",
                "struct S<T>(T); trait Mk { fn mk(&self) -> u8; } impl<T> S<T> where T: Copy, T: Clone, T: Mk { fn helper(&self) -> u32 { 2 } } pub fn main_fn(s: S<u8>) -> u32 { s.helper() }",
            ),
            (
                "struct S<T>(T); impl<T> S<T> where for<'a> &'a T: Into<u32>, T: Copy { fn helper(&self) -> u32 { 1 } } pub fn main_fn(s: S<u8>) -> u32 { s.helper() }",
                "struct S<T>(T); impl<T> S<T> where for<'a> &'a T: Into<u32>, T: Copy { fn helper(&self) -> u32 { 2 } } pub fn main_fn(s: S<u8>) -> u32 { s.helper() }",
            ),
            (
                "trait Tr where Self: Copy, Self: Clone { fn helper(&self) -> u32; } struct S; impl Tr for S { fn helper(&self) -> u32 { 1 } } pub fn main_fn(s: S) -> u32 { s.helper() }",
                "trait Tr where Self: Copy, Self: Clone { fn helper(&self) -> u32; } struct S; impl Tr for S { fn helper(&self) -> u32 { 2 } } pub fn main_fn(s: S) -> u32 { s.helper() }",
            ),
        ];
        for (a, b) in pos_pairs {
            assert_ne!(
                buildsig::extract_fn_normalized(a, &["main_fn"]).unwrap(),
                buildsig::extract_fn_normalized(b, &["main_fn"]).unwrap(),
                "multi-predicate where impl/trait method change must rotate extract: {a}"
            );
        }
        // B-3 음성 대조: 다항 `where` impl 안의 `#[cfg(test)]` 아이템만 바뀌면 해시·추출 모두 무회전.
        let neg_strip: [(&str, &str); 2] = [
            (
                "struct S<T>(T); trait Mk { fn mk(&self) -> u8; } impl<T> S<T> where T: Copy, T: Mk { #[cfg(test)] fn t() -> u32 { 1 } fn prod() -> u32 { 7 } }",
                "struct S<T>(T); trait Mk { fn mk(&self) -> u8; } impl<T> S<T> where T: Copy, T: Mk { #[cfg(test)] fn t() -> u32 { 2 } fn prod() -> u32 { 7 } }",
            ),
            (
                "trait T where Self: Copy, Self: Clone { #[cfg(test)] fn t() -> u32 { 1 } fn helper(&self); }",
                "trait T where Self: Copy, Self: Clone { #[cfg(test)] fn t() -> u32 { 2 } fn helper(&self); }",
            ),
        ];
        for (a, b) in neg_strip {
            assert_eq!(
                buildsig::strip_rust_for_hash(a),
                buildsig::strip_rust_for_hash(b),
                "test-only item inside multi-where impl/trait must not rotate hash: {a}"
            );
        }
        let neg_ext_a = "struct S<T>(T); trait Mk { fn mk(&self) -> u8; } impl<T> S<T> where T: Copy, T: Mk { #[cfg(test)] fn t() -> u32 { 1 } fn prod() -> u32 { 7 } }";
        let neg_ext_b = "struct S<T>(T); trait Mk { fn mk(&self) -> u8; } impl<T> S<T> where T: Copy, T: Mk { #[cfg(test)] fn t() -> u32 { 2 } fn prod() -> u32 { 7 } }";
        assert_eq!(
            buildsig::extract_fn_normalized(neg_ext_a, &["prod"]).unwrap(),
            buildsig::extract_fn_normalized(neg_ext_b, &["prod"]).unwrap(),
            "test-only method in multi-where impl must not rotate prod extract"
        );
        // 무관한 로컬 타입 메서드 동명(합성) 메서드는 끌어오지 않는다(과잉 무효화 방지 대조).
        let un_a = "struct S<T>(T); struct Unrel; impl Unrel { fn helper(&self) -> u32 { 1 } } impl<T> S<T> where T: Copy, T: Clone { fn other(&self) -> u32 { 7 } } pub fn main_fn(s: S<u8>) -> u32 { s.other() }";
        let un_b = "struct S<T>(T); struct Unrel; impl Unrel { fn helper(&self) -> u32 { 2 } } impl<T> S<T> where T: Copy, T: Clone { fn other(&self) -> u32 { 7 } } pub fn main_fn(s: S<u8>) -> u32 { s.other() }";
        assert_eq!(
            buildsig::extract_fn_normalized(un_a, &["main_fn"]).unwrap(),
            buildsig::extract_fn_normalized(un_b, &["main_fn"]).unwrap(),
            "unrelated same-name method in another impl must not cascade"
        );
    }

    #[test]
    fn b2_local_scope_plain_fn_ref_tracking_inv10() {
        use super::buildsig;
        // #1060 B-2 양성 대조(5종): 블록·루프·클로저 스코프 안에 동명 지역 바인딩이 있어도
        // 스코프 밖 plain `fn` 참조(`let f = helper; f()`)는 같은 파일 `fn helper` 를 추적해야 한다.
        // 5종 입력 모두 `rustc --edition 2021 --crate-type=lib` 로 유효 Rust 임을 확인했다.
        let pos_pairs: [(&str, &str); 5] = [
            // (1) `if let`: 바인딩은 then-블록에만 가시.
            (
                "fn helper() -> u32 { 1 } pub fn main_fn(x: Option<u32>) -> u32 { if let Some(helper) = x { return helper; } let f = helper; f() }",
                "fn helper() -> u32 { 2 } pub fn main_fn(x: Option<u32>) -> u32 { if let Some(helper) = x { return helper; } let f = helper; f() }",
            ),
            // (2) 내부 블록 `let`.
            (
                "fn helper() -> u32 { 1 } pub fn main_fn() -> u32 { { let helper = 5u32; let _ = helper; } let f = helper; f() }",
                "fn helper() -> u32 { 2 } pub fn main_fn() -> u32 { { let helper = 5u32; let _ = helper; } let f = helper; f() }",
            ),
            // (3) `for`: 바인딩은 루프 본문에만 가시.
            (
                "fn helper() -> u32 { 1 } pub fn main_fn() -> u32 { for helper in 0..1u32 { let _ = helper; } let f = helper; f() }",
                "fn helper() -> u32 { 2 } pub fn main_fn() -> u32 { for helper in 0..1u32 { let _ = helper; } let f = helper; f() }",
            ),
            // (4) `while let`: 바인딩은 루프 본문에만 가시.
            (
                "fn helper() -> u32 { 1 } pub fn main_fn(x: &mut std::vec::IntoIter<u32>) -> u32 { while let Some(helper) = x.next() { let _ = helper; } let f = helper; f() }",
                "fn helper() -> u32 { 2 } pub fn main_fn(x: &mut std::vec::IntoIter<u32>) -> u32 { while let Some(helper) = x.next() { let _ = helper; } let f = helper; f() }",
            ),
            // (5) 클로저 `|helper|`: 매개변수는 클로저 본문에만 가시.
            (
                "fn helper() -> u32 { 1 } pub fn main_fn() -> u32 { let c = |helper: u32| helper + 1; let f = helper; f() + c(0) }",
                "fn helper() -> u32 { 2 } pub fn main_fn() -> u32 { let c = |helper: u32| helper + 1; let f = helper; f() + c(0) }",
            ),
        ];
        for (a, b) in pos_pairs {
            assert_ne!(
                buildsig::extract_fn_normalized(a, &["main_fn"]).unwrap(),
                buildsig::extract_fn_normalized(b, &["main_fn"]).unwrap(),
                "out-of-scope plain fn reference must rotate with same-file fn helper: {a}"
            );
        }

        // 음성 대조: 바인딩이 실제로 가리는 스코프 안의 plain 참조는 계속 억제(같은 이름 fn 변경에 무회전).
        let neg_pairs: [(&str, &str); 6] = [
            (
                "fn helper() -> u32 { 1 } pub fn main_fn(x: Option<u32>) -> u32 { if let Some(helper) = x { helper + 1 } else { 0 } }",
                "fn helper() -> u32 { 2 } pub fn main_fn(x: Option<u32>) -> u32 { if let Some(helper) = x { helper + 1 } else { 0 } }",
            ),
            (
                "fn helper() -> u32 { 1 } pub fn main_fn() -> u32 { { let helper = 5u32; helper + 1 } }",
                "fn helper() -> u32 { 2 } pub fn main_fn() -> u32 { { let helper = 5u32; helper + 1 } }",
            ),
            (
                "fn helper() -> u32 { 1 } pub fn main_fn() -> u32 { let mut s = 0u32; for helper in 0..3u32 { s += helper; } s }",
                "fn helper() -> u32 { 2 } pub fn main_fn() -> u32 { let mut s = 0u32; for helper in 0..3u32 { s += helper; } s }",
            ),
            (
                "fn helper() -> u32 { 1 } pub fn main_fn(x: &mut std::vec::IntoIter<u32>) -> u32 { let mut s = 0u32; while let Some(helper) = x.next() { s += helper; } s }",
                "fn helper() -> u32 { 2 } pub fn main_fn(x: &mut std::vec::IntoIter<u32>) -> u32 { let mut s = 0u32; while let Some(helper) = x.next() { s += helper; } s }",
            ),
            (
                "fn helper() -> u32 { 1 } pub fn main_fn() -> u32 { let c = |helper: u32| helper + 1; c(0) }",
                "fn helper() -> u32 { 2 } pub fn main_fn() -> u32 { let c = |helper: u32| helper + 1; c(0) }",
            ),
            // match 갈래 패턴 바인딩도 해당 갈래 본문에만 가시.
            (
                "fn helper() -> u32 { 1 } pub fn main_fn(x: Option<u32>) -> u32 { match x { Some(helper) => helper + 1, None => 0 } }",
                "fn helper() -> u32 { 2 } pub fn main_fn(x: Option<u32>) -> u32 { match x { Some(helper) => helper + 1, None => 0 } }",
            ),
        ];
        for (a, b) in neg_pairs {
            assert_eq!(
                buildsig::extract_fn_normalized(a, &["main_fn"]).unwrap(),
                buildsig::extract_fn_normalized(b, &["main_fn"]).unwrap(),
                "in-scope shadowed plain reference must not pull in same-named fn: {a}"
            );
        }

        // 스코프 경계: 초기화 식·else 블록·iter 식·match 갈래 밖은 바인딩이 보이지 않으므로 같은 이름 fn 을 추적한다.
        let boundary_pairs: [(&str, &str); 5] = [
            // `let` 바인딩은 초기화 식 이후부터 가시.
            (
                "fn helper() -> u32 { 1 } pub fn main_fn() -> u32 { let helper = { let g = helper; g() }; helper }",
                "fn helper() -> u32 { 2 } pub fn main_fn() -> u32 { let helper = { let g = helper; g() }; helper }",
            ),
            // `if let` 바인딩은 else 블록에 비가시.
            (
                "fn helper() -> u32 { 1 } pub fn main_fn(x: Option<u32>) -> u32 { if let Some(helper) = x { helper } else { let f = helper; f() } }",
                "fn helper() -> u32 { 2 } pub fn main_fn(x: Option<u32>) -> u32 { if let Some(helper) = x { helper } else { let f = helper; f() } }",
            ),
            // `for` 패턴 바인딩은 iter 식에 비가시.
            (
                "fn helper() -> u32 { 1 } pub fn main_fn() -> u32 { for helper in { let f = helper; 0..f() } { let _ = helper; } 0 }",
                "fn helper() -> u32 { 2 } pub fn main_fn() -> u32 { for helper in { let f = helper; 0..f() } { let _ = helper; } 0 }",
            ),
            // `while let` 패턴 바인딩은 조건식(scrutinee)에 비가시.
            (
                "fn helper() -> u32 { 1 } pub fn main_fn() -> u32 { while let Some(helper) = { let f = helper; if f() > 0 { Some(1u32) } else { None } } { let _ = helper; } 0 }",
                "fn helper() -> u32 { 2 } pub fn main_fn() -> u32 { while let Some(helper) = { let f = helper; if f() > 0 { Some(1u32) } else { None } } { let _ = helper; } 0 }",
            ),
            // match 갈래 패턴 바인딩은 갈래 밖에 비가시.
            (
                "fn helper() -> u32 { 1 } pub fn main_fn(x: Option<u32>) -> u32 { (match x { Some(helper) => helper, None => 0 }) + { let f = helper; f() } }",
                "fn helper() -> u32 { 2 } pub fn main_fn(x: Option<u32>) -> u32 { (match x { Some(helper) => helper, None => 0 }) + { let f = helper; f() } }",
            ),
        ];
        for (a, b) in boundary_pairs {
            assert_ne!(
                buildsig::extract_fn_normalized(a, &["main_fn"]).unwrap(),
                buildsig::extract_fn_normalized(b, &["main_fn"]).unwrap(),
                "scope boundary: binding must not hide same-file fn outside its scope: {a}"
            );
        }

        // 무관 함수 변경 불변: 5종 패턴 각각에서 무관한 같은 파일 fn 변경은 추출을 회전시키지 않는다.
        let unrelated_pairs: [(&str, &str); 5] = [
            (
                "fn helper() -> u32 { 1 } pub fn main_fn(x: Option<u32>) -> u32 { if let Some(helper) = x { return helper; } let f = helper; f() } fn unrelated() -> u32 { 9 }",
                "fn helper() -> u32 { 1 } pub fn main_fn(x: Option<u32>) -> u32 { if let Some(helper) = x { return helper; } let f = helper; f() } fn unrelated() -> u32 { 10 }",
            ),
            (
                "fn helper() -> u32 { 1 } pub fn main_fn() -> u32 { { let helper = 5u32; let _ = helper; } let f = helper; f() } fn unrelated() -> u32 { 9 }",
                "fn helper() -> u32 { 1 } pub fn main_fn() -> u32 { { let helper = 5u32; let _ = helper; } let f = helper; f() } fn unrelated() -> u32 { 10 }",
            ),
            (
                "fn helper() -> u32 { 1 } pub fn main_fn() -> u32 { for helper in 0..1u32 { let _ = helper; } let f = helper; f() } fn unrelated() -> u32 { 9 }",
                "fn helper() -> u32 { 1 } pub fn main_fn() -> u32 { for helper in 0..1u32 { let _ = helper; } let f = helper; f() } fn unrelated() -> u32 { 10 }",
            ),
            (
                "fn helper() -> u32 { 1 } pub fn main_fn(x: &mut std::vec::IntoIter<u32>) -> u32 { while let Some(helper) = x.next() { let _ = helper; } let f = helper; f() } fn unrelated() -> u32 { 9 }",
                "fn helper() -> u32 { 1 } pub fn main_fn(x: &mut std::vec::IntoIter<u32>) -> u32 { while let Some(helper) = x.next() { let _ = helper; } let f = helper; f() } fn unrelated() -> u32 { 10 }",
            ),
            (
                "fn helper() -> u32 { 1 } pub fn main_fn() -> u32 { let c = |helper: u32| helper + 1; let f = helper; f() + c(0) } fn unrelated() -> u32 { 9 }",
                "fn helper() -> u32 { 1 } pub fn main_fn() -> u32 { let c = |helper: u32| helper + 1; let f = helper; f() + c(0) } fn unrelated() -> u32 { 10 }",
            ),
        ];
        for (a, b) in unrelated_pairs {
            assert_eq!(
                buildsig::extract_fn_normalized(a, &["main_fn"]).unwrap(),
                buildsig::extract_fn_normalized(b, &["main_fn"]).unwrap(),
                "unrelated fn change must not rotate main_fn extract: {a}"
            );
        }
    }

    #[test]
    fn blk1_1078_scrutiny_iter_block_control_scope_inv10() {
        use super::buildsig;
        // #1078 BLK-1: 스크루티니/iter 식 자체가 블록 `{ ... }` 인 `if let`/`for`/`while let` 에서
        // 패턴 바인딩은 then/루프 본문에만 가시다(블록 스크루티니/iter 식 안이 아니다).
        // 본문에서 바인딩을 plain 참조하지 않는 형태로, 블록 스크루티니/iter 안 plain `helper` 참조가
        // 같은 파일 `fn helper` 변경에 회전해야 한다(양성). 전부 `rustc --edition 2021 --crate-type=lib` 유효 Rust.
        let pos_pairs: [(&str, &str); 4] = [
            // (1) `if let` 블록 스크루티니.
            (
                "fn helper() -> u32 { 1 } pub fn main_fn() -> u32 { if let Some(helper) = { let f = helper; Some(f()) } { 1 } else { 0 } }",
                "fn helper() -> u32 { 2 } pub fn main_fn() -> u32 { if let Some(helper) = { let f = helper; Some(f()) } { 1 } else { 0 } }",
            ),
            // (2) `for` 블록 iter 식.
            (
                "fn helper() -> u32 { 1 } pub fn main_fn() -> u32 { for helper in { let f = helper; 0..f() } {} 0 }",
                "fn helper() -> u32 { 2 } pub fn main_fn() -> u32 { for helper in { let f = helper; 0..f() } {} 0 }",
            ),
            // (3) `while let` 블록 스크루티니.
            (
                "fn helper() -> u32 { 1 } pub fn main_fn(mut it: std::vec::IntoIter<u32>) -> u32 { while let Some(helper) = { let f = helper; it.next() } {} 0 }",
                "fn helper() -> u32 { 2 } pub fn main_fn(mut it: std::vec::IntoIter<u32>) -> u32 { while let Some(helper) = { let f = helper; it.next() } {} 0 }",
            ),
            // (4) 헤더에 중첩 제어 흐름 식(`match`)이 있으면 본문 경계를 확정할 수 없어 바인딩을 등록하지 않는
            //     과잉무효화 방향 degrade — 그래서 스크루티니 안 plain `helper` 참조가 회전을 보장해야 한다.
            (
                "fn helper() -> u32 { 1 } pub fn main_fn(x: Option<u32>) -> u32 { if let Some(helper) = match x { Some(_) => { let f = helper; Some(f()) }, None => None } { 1 } else { 0 } }",
                "fn helper() -> u32 { 2 } pub fn main_fn(x: Option<u32>) -> u32 { if let Some(helper) = match x { Some(_) => { let f = helper; Some(f()) }, None => None } { 1 } else { 0 } }",
            ),
        ];
        for (a, b) in pos_pairs {
            assert_ne!(
                buildsig::extract_fn_normalized(a, &["main_fn"]).unwrap(),
                buildsig::extract_fn_normalized(b, &["main_fn"]).unwrap(),
                "scrutiny/iter block: plain fn reference inside the header block must rotate with same-file fn helper: {a}"
            );
        }

        // 음성 대조: 블록 스크루티니/iter 식에는 `helper` 참조가 없고 본문에서만 바인딩을 plain 참조한다.
        // 바인딩 가시 구간이 실제 본문으로 한정되어 같은 이름 fn 변경에 무회전이어야 한다.
        let neg_pairs: [(&str, &str); 3] = [
            (
                "fn helper() -> u32 { 1 } pub fn main_fn() -> u32 { if let Some(helper) = { Some(1u32) } { helper + 1 } else { 0 } }",
                "fn helper() -> u32 { 2 } pub fn main_fn() -> u32 { if let Some(helper) = { Some(1u32) } { helper + 1 } else { 0 } }",
            ),
            (
                "fn helper() -> u32 { 1 } pub fn main_fn() -> u32 { for helper in { 0..1u32 } { let _ = helper; } 0 }",
                "fn helper() -> u32 { 2 } pub fn main_fn() -> u32 { for helper in { 0..1u32 } { let _ = helper; } 0 }",
            ),
            (
                "fn helper() -> u32 { 1 } pub fn main_fn(mut it: std::vec::IntoIter<u32>) -> u32 { while let Some(helper) = { it.next() } { let _ = helper; } 0 }",
                "fn helper() -> u32 { 2 } pub fn main_fn(mut it: std::vec::IntoIter<u32>) -> u32 { while let Some(helper) = { it.next() } { let _ = helper; } 0 }",
            ),
        ];
        for (a, b) in neg_pairs {
            assert_eq!(
                buildsig::extract_fn_normalized(a, &["main_fn"]).unwrap(),
                buildsig::extract_fn_normalized(b, &["main_fn"]).unwrap(),
                "scrutiny/iter block: in-body shadowed plain reference must not pull in same-named fn: {a}"
            );
        }

        // 음성 대조 2: 같은 양성 입력에서 무관한 같은 파일 fn 변경은 추출을 회전시키지 않는다.
        let unrelated_pairs: [(&str, &str); 3] = [
            (
                "fn helper() -> u32 { 1 } pub fn main_fn() -> u32 { if let Some(helper) = { let f = helper; Some(f()) } { 1 } else { 0 } } fn unrelated() -> u32 { 9 }",
                "fn helper() -> u32 { 1 } pub fn main_fn() -> u32 { if let Some(helper) = { let f = helper; Some(f()) } { 1 } else { 0 } } fn unrelated() -> u32 { 10 }",
            ),
            (
                "fn helper() -> u32 { 1 } pub fn main_fn() -> u32 { for helper in { let f = helper; 0..f() } {} 0 } fn unrelated() -> u32 { 9 }",
                "fn helper() -> u32 { 1 } pub fn main_fn() -> u32 { for helper in { let f = helper; 0..f() } {} 0 } fn unrelated() -> u32 { 10 }",
            ),
            (
                "fn helper() -> u32 { 1 } pub fn main_fn(mut it: std::vec::IntoIter<u32>) -> u32 { while let Some(helper) = { let f = helper; it.next() } {} 0 } fn unrelated() -> u32 { 9 }",
                "fn helper() -> u32 { 1 } pub fn main_fn(mut it: std::vec::IntoIter<u32>) -> u32 { while let Some(helper) = { let f = helper; it.next() } {} 0 } fn unrelated() -> u32 { 10 }",
            ),
        ];
        for (a, b) in unrelated_pairs {
            assert_eq!(
                buildsig::extract_fn_normalized(a, &["main_fn"]).unwrap(),
                buildsig::extract_fn_normalized(b, &["main_fn"]).unwrap(),
                "unrelated fn change must not rotate main_fn extract: {a}"
            );
        }
    }

    #[test]
    fn blk1_1078_ambiguous_header_brace_degrade_inv10() {
        use super::buildsig;
        // #1078 BLK-1(리뷰 A 3형태): 헤더 중괄호 경계가 토큰만으로 모호한 세 형태
        //   1) 클로저 반환형 스크루티니(`|..| -> T { .. }`),
        //   2) RangeFrom iter(`0.. { .. }`),
        //   3) const generic 경로 스크루티니(`foo::<{1}> { .. }`).
        // find_control_block_open 은 경계를 확정할 수 없으면 None 을 돌려준다(바인딩 미등록 =
        // 과잉무효화 degrade). 그래서 헤더/본문 블록 안 plain `helper` 참조가 같은 파일 `fn helper` 변경에
        // 회전해야 한다(양성 대조). 전부 `rustc 1.100.1 --edition 2021 --crate-type=lib` 유효 Rust 입력.
        let pos_pairs: [(&str, &str); 3] = [
            // (1) `->` 뒤 클로저 본문 `{` 를 then 본문으로 확정하지 않는다.
            (
                "fn helper() -> u32 { 1 } pub fn main_fn() -> u32 { if let helper = |_x: u32| -> u32 { let f = helper; f() } { 0 } else { 0 } }",
                "fn helper() -> u32 { 2 } pub fn main_fn() -> u32 { if let helper = |_x: u32| -> u32 { let f = helper; f() } { 0 } else { 0 } }",
            ),
            // (2) `..` 바로 뒤 `{` 를 루프 본문/range 끝 블록 중 어느 쪽으로도 확정하지 않는다.
            (
                "fn helper() -> u32 { 1 } pub fn main_fn() -> u32 { for helper in 0.. { break; } { let f = helper; let _ = f; } 0 }",
                "fn helper() -> u32 { 2 } pub fn main_fn() -> u32 { for helper in 0.. { break; } { let f = helper; let _ = f; } 0 }",
            ),
            // (3) const generic 닫힘 `>` 뒤 `{` 를 비교 피연산자 블록/본문으로 확정하지 않는다.
            (
                "fn helper() -> u32 { 1 } fn foo<const N: usize>() -> u32 { N as u32 } pub fn main_fn() -> u32 { while let helper = foo::<{ 1 }> { break; } { let f = helper; let _ = f; } 0 }",
                "fn helper() -> u32 { 2 } fn foo<const N: usize>() -> u32 { N as u32 } pub fn main_fn() -> u32 { while let helper = foo::<{ 1 }> { break; } { let f = helper; let _ = f; } 0 }",
            ),
        ];
        for (a, b) in pos_pairs {
            assert_ne!(
                buildsig::extract_fn_normalized(a, &["main_fn"]).unwrap(),
                buildsig::extract_fn_normalized(b, &["main_fn"]).unwrap(),
                "ambiguous header brace must degrade to no binding (plain fn reference rotates): {a}"
            );
        }

        // degrade 대조: 같은 3형태에서 본문이 바인딩을 섀도하는 경우, 경계를 확정하지 않아 바인딩을
        // 등록하지 않으므로 무회전이 아니라 회전(과잉무효화 방향)이 기대값이다.
        let degrade_pairs: [(&str, &str); 3] = [
            (
                "fn helper() -> u32 { 1 } pub fn main_fn() -> u32 { if let helper = |_x: u32| -> u32 { 1 } { let _ = helper; 0 } else { 0 } }",
                "fn helper() -> u32 { 2 } pub fn main_fn() -> u32 { if let helper = |_x: u32| -> u32 { 1 } { let _ = helper; 0 } else { 0 } }",
            ),
            (
                "fn helper() -> u32 { 1 } pub fn main_fn() -> u32 { for helper in 0.. { let _ = helper; break; } 0 }",
                "fn helper() -> u32 { 2 } pub fn main_fn() -> u32 { for helper in 0.. { let _ = helper; break; } 0 }",
            ),
            (
                "fn helper() -> u32 { 1 } fn foo<const N: usize>() -> u32 { N as u32 } pub fn main_fn() -> u32 { while let helper = foo::<{ 1 }> { let _ = helper; break; } 0 }",
                "fn helper() -> u32 { 2 } fn foo<const N: usize>() -> u32 { N as u32 } pub fn main_fn() -> u32 { while let helper = foo::<{ 1 }> { let _ = helper; break; } 0 }",
            ),
        ];
        for (a, b) in degrade_pairs {
            assert_ne!(
                buildsig::extract_fn_normalized(a, &["main_fn"]).unwrap(),
                buildsig::extract_fn_normalized(b, &["main_fn"]).unwrap(),
                "ambiguous header degrade: over-invalidation rotation expected: {a}"
            );
        }

        // 무관 대조: 같은 3형태 양성 입력에서 무관한 같은 파일 fn 변경은 추출을 회전시키지 않는다.
        let unrelated_pairs: [(&str, &str); 3] = [
            (
                "fn helper() -> u32 { 1 } pub fn main_fn() -> u32 { if let helper = |_x: u32| -> u32 { let f = helper; f() } { 0 } else { 0 } } fn unrelated() -> u32 { 9 }",
                "fn helper() -> u32 { 1 } pub fn main_fn() -> u32 { if let helper = |_x: u32| -> u32 { let f = helper; f() } { 0 } else { 0 } } fn unrelated() -> u32 { 10 }",
            ),
            (
                "fn helper() -> u32 { 1 } pub fn main_fn() -> u32 { for helper in 0.. { break; } { let f = helper; let _ = f; } 0 } fn unrelated() -> u32 { 9 }",
                "fn helper() -> u32 { 1 } pub fn main_fn() -> u32 { for helper in 0.. { break; } { let f = helper; let _ = f; } 0 } fn unrelated() -> u32 { 10 }",
            ),
            (
                "fn helper() -> u32 { 1 } fn foo<const N: usize>() -> u32 { N as u32 } pub fn main_fn() -> u32 { while let helper = foo::<{ 1 }> { break; } { let f = helper; let _ = f; } 0 } fn unrelated() -> u32 { 9 }",
                "fn helper() -> u32 { 1 } fn foo<const N: usize>() -> u32 { N as u32 } pub fn main_fn() -> u32 { while let helper = foo::<{ 1 }> { break; } { let f = helper; let _ = f; } 0 } fn unrelated() -> u32 { 10 }",
            ),
        ];
        for (a, b) in unrelated_pairs {
            assert_eq!(
                buildsig::extract_fn_normalized(a, &["main_fn"]).unwrap(),
                buildsig::extract_fn_normalized(b, &["main_fn"]).unwrap(),
                "unrelated fn change must not rotate main_fn extract: {a}"
            );
        }

        // 비모호 대조: `..` 뒤 `{` 가 아닌 이웃 형태(`for helper in 0..3 { .. }`)는 경계가 확정되어
        // 본문 바인딩이 계속 plain 참조를 섀도한다(무회전).
        let bounded_pairs: [(&str, &str); 2] = [
            (
                "fn helper() -> u32 { 1 } pub fn main_fn() -> u32 { if let Some(helper) = Some(1u32) { helper + 1 } else { 0 } }",
                "fn helper() -> u32 { 2 } pub fn main_fn() -> u32 { if let Some(helper) = Some(1u32) { helper + 1 } else { 0 } }",
            ),
            (
                "fn helper() -> u32 { 1 } pub fn main_fn() -> u32 { for helper in 0..3 { let _ = helper; } 0 }",
                "fn helper() -> u32 { 2 } pub fn main_fn() -> u32 { for helper in 0..3 { let _ = helper; } 0 }",
            ),
        ];
        for (a, b) in bounded_pairs {
            assert_eq!(
                buildsig::extract_fn_normalized(a, &["main_fn"]).unwrap(),
                buildsig::extract_fn_normalized(b, &["main_fn"]).unwrap(),
                "unambiguous header must keep precise in-body shadowing: {a}"
            );
        }
    }

    #[test]
    fn b5_files_sha_requires_full_meta_axes_and_rejects_missing_meta_row() {
        let dir = mk_temp_dir("b5_files_sha_axes");
        let xml = dir.join("law.xml");
        fs::write(&xml, b"<law id=\"A1\"/>\n").unwrap();
        let key = xml.to_string_lossy().into_owned();
        let good = "a".repeat(64);
        let row = meta_row_for_load_test(&xml);
        let wanted = vec![key.clone()];
        // 양성: 5축(size·mtime·ctime·ino·dev)이 모두 현재와 같으면 재사용한다.
        let ok_state = dir.join("ok.json");
        fs::write(&ok_state, json!({"files_sha256": { key.clone(): good.clone() }, "files_meta": { key.clone(): row.clone() }}).to_string()).unwrap();
        assert_eq!(load_files_sha(&ok_state.to_string_lossy(), &wanted).unwrap().get(&key), Some(&good));
        // 음성: files_meta 행이 없는 대조표는 크기·변경 시각 대조 근거가 없어 재사용을 거부한다(B5 무메타 오적중).
        let no_meta = dir.join("nometa.json");
        fs::write(&no_meta, json!({"files_sha256": { key.clone(): good.clone() }}).to_string()).unwrap();
        assert!(load_files_sha(&no_meta.to_string_lossy(), &wanted).is_none(), "meta-less table must not reuse stale hash");
        // 음성: dev 축이 0/누락인 구형 행도 재사용을 거부한다.
        let no_dev = dir.join("nodev.json");
        let mut row_no_dev = row.clone();
        row_no_dev.as_object_mut().unwrap().remove("dev");
        fs::write(&no_dev, json!({"files_sha256": { key.clone(): good.clone() }, "files_meta": { key.clone(): row_no_dev }}).to_string()).unwrap();
        assert!(load_files_sha(&no_dev.to_string_lossy(), &wanted).is_none(), "legacy meta row without dev must not reuse");
        let _ = fs::remove_dir_all(&dir);
    }
    #[test]
    fn nb_pack_pending_prepush_combined_bound_and_empty_lock_fail_closed() {
        // 양성: 합산 상한을 넘기기 전에 비워 대기열이 상한을 초과하지 않는다.
        let mut pending: Vec<(String, Vec<u8>)> = Vec::new();
        let mut pending_bytes = 0usize;
        let half = PACK_PENDING_MAX_BYTES / 2 + 1;
        pack_pending_push(&[], &mut pending, &mut pending_bytes, half, "t", "k1".into(), vec![0u8; half]).unwrap();
        assert!(pending_bytes <= PACK_PENDING_MAX_BYTES);
        // 음성: 단일 초대형 항목은 대기열에 쌓지 않는다.
        let mut pending2: Vec<(String, Vec<u8>)> = Vec::new();
        let mut bytes2 = 0usize;
        pack_pending_push(&[], &mut pending2, &mut bytes2, 0, "t", "big".into(), vec![0u8; PACK_PENDING_MAX_BYTES + 1]).unwrap();
        assert!(pending2.is_empty() && bytes2 == 0);
        // 음성: 빈 Cargo.lock·지정 패키지 부재는 빈 지문으로 통과하지 않는다.
        assert!(buildsig::extract_cargolock_dep_specs("", &["serde_json"]).is_err());
        assert!(buildsig::extract_cargolock_dep_specs(TEST_CARGO_LOCK, &["없는패키지"]).is_err());
        assert!(buildsig::extract_cargolock_dep_specs(TEST_CARGO_LOCK, &["serde_json"]).is_ok());
    }

    #[test]
    fn blk_buildsig_const_generic_const_str_and_toml_array_fail_closed() {
        use super::buildsig;
        // 양성: const-generic 중괄호를 본문으로 오인하지 않는다.
        let src = "fn f<const N: usize>(x: [u8; N]) -> usize { N + 1 }\nfn g() -> u32 { 2 }";
        let out = buildsig::extract_fn_normalized(src, &["f"]).unwrap();
        assert!(out.contains("N + 1"), "const-generic body must be included: {out}");
        let src2 = "fn f<const N: usize>(x: [u8; N]) -> usize { N + 2 }";
        assert_ne!(out, buildsig::extract_fn_normalized(src2, &["f"]).unwrap());
        // 음성: 주석·문자열 속 가짜 const 선언에 속지 않는다.
        let fake = "// const PACK_SEMANTIC_VER: &str = \"fake\";\nconst S: &str = \"const PACK_SEMANTIC_VER: &str = \\\"fake2\\\";\";\npub const PACK_SEMANTIC_VER: &str = \"real\";";
        assert_eq!(buildsig::extract_const_str(fake, "PACK_SEMANTIC_VER").unwrap(), "real");
        // 음성: 토큰화 실패는 표식으로 구분된다.
        assert!(buildsig::strip_rust_for_hash("fn f( { \"unterminated").starts_with("TOKENIZE-FAIL"));
        // 음성: Cargo.lock dependencies 배열의 주석/비인용 토큰은 전이 의존성을 조용히 버리지 않는다.
        let bad_lock = "version = 3\n\n[[package]]\nname = \"serde_json\"\nversion = \"1.0.0\"\ndependencies = [\n serde,\n]\n";
        assert!(buildsig::extract_cargolock_dep_specs(bad_lock, &["serde_json"]).is_err());
    }

    #[test]
    fn inv10_blk5_runtime_parse_cache_ver_pkl_name_rotates_with_probe_and_falls_back_when_empty() {
        // 양성: probe 의 parse_cache_ver 가 비어 있으면 컴파일 타임 베이스 버전을 쓴다.
        assert_eq!(runtime_parse_cache_ver(""), PARSE_CACHE_VER_BASE);
        assert_eq!(
            persistent_parse_pkl_name(""),
            format!("parse_v_{PARSE_CACHE_VER_BASE}.pkl")
        );
        // 음성/회전 대조: klaw-xml 바이너리 다이제스트로 런타임 parse_cache_ver 가 회전하면
        // run_full 의 law/ordin/샤드 ordin 경로 모두 베이스 상수가 아니라 회전된 런타임 파일명을 가리킨다.
        let rotated = hash_tag(&[b"parse_raw_rt_v2", PARSE_CACHE_VER_BASE.as_bytes(), b"xml_digest_v2"]);
        assert_ne!(rotated, PARSE_CACHE_VER_BASE);
        assert_eq!(
            persistent_parse_pkl_name(&rotated),
            format!("parse_v_{rotated}.pkl")
        );
        assert_ne!(
            persistent_parse_pkl_name(&rotated),
            format!("parse_v_{PARSE_CACHE_VER_BASE}.pkl")
        );
    }

    #[test]
    fn inv10_blk9_dag_3way_partial_failure_records_completed_siblings_for_resume() {
        let dir = mk_temp_dir("inv10_blk9_dag_partial_ckpt");
        let raw_dir = dir.join("raw");
        let out_dir = dir.join("out");
        let cache_dir = dir.join("cache");
        fs::create_dir_all(&raw_dir).unwrap();
        fs::create_dir_all(&out_dir).unwrap();
        fs::create_dir_all(&cache_dir).unwrap();
        let xml_p = raw_dir.join("law.xml");
        fs::write(&xml_p, b"<law id=\"L1\"/>\n").unwrap();

        let make_build = || -> Build {
            let a = parse_args(&[
                "all".into(),
                "--raw".into(),
                raw_dir.to_string_lossy().into(),
                "--out".into(),
                out_dir.to_string_lossy().into(),
                "--cache-dir".into(),
                cache_dir.to_string_lossy().into(),
                "--incremental".into(),
                "--no-lean".into(),
            ]);
            Build::new(
                a,
                Env {
                    rust_root: dir.clone(),
                    bins: HashMap::new(),
                    probe: json!({
                        "parse_cache_ver": PARSE_CACHE_VER_BASE,
                        "parse_ctx_ver": PARSE_CTX_VER_BASE,
                        "sem_version": SEM_VER_BASE,
                    }),
                },
            )
            .unwrap()
        };

        let mut b1 = make_build();
        stage_ckpt::init_runtime(&mut b1);
        // 선행 단계(parse -> resolve -> incremental -> check) 산출물·블롭을 최소 생산자 계약대로 채워 기록한다.
        let laws_p = out_dir.join("_laws.jsonl");
        fs::write(&laws_p, b"{\"id\":\"001\",\"name\":\"T\",\"articles\":[]}\n").unwrap();
        b1.laws_path = Some(laws_p);
        let res_dir = out_dir.join("_resolve");
        fs::create_dir_all(&res_dir).unwrap();
        for f in ["refs.jsonl", "deleg.jsonl", "junyong.jsonl", "annex.jsonl"] {
            fs::write(res_dir.join(f), b"").unwrap();
        }
        b1.resolve_dir = Some(res_dir);
        let rc_p = out_dir.join("_refs.checked.jsonl");
        fs::write(&rc_p, b"").unwrap();
        b1.refs_checked = Some(rc_p);
        for f in ["faults.jsonl", "expiry.jsonl", "summary.json"] {
            fs::write(out_dir.join(f), b"{}\n").unwrap();
        }
        for f in [
            "brackets.jsonl",
            "equiv.jsonl",
            "caps.jsonl",
            "surcharges.jsonl",
            "amend_impact.jsonl",
            "quorum.jsonl",
            "deleg.jsonl",
            "mirrors.jsonl",
            "limitation.jsonl",
            "hours.jsonl",
        ] {
            fs::write(out_dir.join(f), b"").unwrap();
        }
        stage_ckpt::record_stage_after_exec(&mut b1, "parse", &[]).unwrap();
        stage_ckpt::record_stage_after_exec(&mut b1, "resolve", &[]).unwrap();
        stage_ckpt::record_stage_after_exec(&mut b1, "incremental", &[]).unwrap();
        stage_ckpt::record_stage_after_exec(&mut b1, "check", &[]).unwrap();
        flush_manifest_after_stage(&mut b1).unwrap();

        // 3-way 병렬 중 emit·tables 는 성공하고 sem 은 실패한 상황을 시뮬레이션한다.
        let mut mem = HashMap::new();
        let err_msg = record_dag_3way_partial_completions(
            &mut b1,
            &mut mem,
            &Value::Null,
            Ok((Vec::new(), Vec::new(), false)),
            0.12,
            Ok((Vec::new(), Vec::new())),
            0.08,
            Err("simulated klaw-sem failure".into()),
            0.50,
        );
        assert!(err_msg.contains("[sem] simulated klaw-sem failure"), "combined error must report failed sem: {err_msg}");
        drop(b1);

        // 재개 빌드: 이미 성공해 flush 된 emit·tables 는 건너뛰고(any_emit_tables_sem_may_skip == true),
        // 실패한 sem 은 절대 건너뛰지 않아야 한다(음성 대조).
        let mut b2 = make_build();
        stage_ckpt::init_runtime(&mut b2);
        assert_eq!(stage_ckpt::try_skip_stage(&mut b2, "parse").unwrap(), true);
        assert_eq!(stage_ckpt::try_skip_stage(&mut b2, "resolve").unwrap(), true);
        assert_eq!(stage_ckpt::try_skip_stage(&mut b2, "incremental").unwrap(), true);
        assert_eq!(stage_ckpt::try_skip_stage(&mut b2, "check").unwrap(), true);
        assert!(
            stage_ckpt::any_emit_tables_sem_may_skip(&b2),
            "resumed build must detect checkpointed sibling in 3-way group and bypass full 3-way rerun"
        );
        assert_eq!(stage_ckpt::try_skip_stage(&mut b2, "emit").unwrap(), true, "completed emit sibling must skip on resume");
        assert_eq!(stage_ckpt::try_skip_stage(&mut b2, "tables").unwrap(), true, "completed tables sibling must skip on resume");
        assert_eq!(stage_ckpt::try_skip_stage(&mut b2, "sem").unwrap(), false, "failed sem must NOT skip on resume");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn inv10_nb3_hash_files_rust_normalized_ignores_comments_and_tests_but_rotates_on_prod_code() {
        use super::buildsig;
        let dir = mk_temp_dir("inv10_nb3_rust_norm_hash");
        let rs_p = dir.join("sample.rs");
        let lean_p = dir.join("Core.lean");
        fs::write(&lean_p, b"def x : Nat := 1\n").unwrap();
        fs::write(
            &rs_p,
            b"pub fn prod_logic(v: u32) -> u32 { v + 1 }\n#[cfg(test)]\nmod tests { #[test] fn t1() { assert_eq!(1, 1); } }\n",
        )
        .unwrap();
        let h_base =
            buildsig::hash_files_rust_normalized(&dir, &[rs_p.clone(), lean_p.clone()], &[("dep", b"v1")])
                .unwrap();

        // 양성(불변): 주석·공백·#[cfg(test)] 단위 시험 추가는 서명을 회전시키지 않는다(NB-3).
        fs::write(
            &rs_p,
            "// 주석 추가\npub fn prod_logic( v : u32 ) -> u32 { /* comment */ v + 1 }\n#[cfg(test)]\nmod tests { #[test] fn t1() { assert_eq!(2, 2); } #[test] fn t2() {} }\n".as_bytes(),
        )
        .unwrap();
        let h_comment_test =
            buildsig::hash_files_rust_normalized(&dir, &[rs_p.clone(), lean_p.clone()], &[("dep", b"v1")])
                .unwrap();
        assert_eq!(h_base, h_comment_test, "comments and #[cfg(test)] edits must not rotate build/pipeline hash");

        // 음성(회전): 생산 함수 본문·Lean 파일·비코덱 의존성 스펙 변경은 반드시 서명을 회전시킨다(INV-05).
        fs::write(&rs_p, b"pub fn prod_logic(v: u32) -> u32 { v + 2 }\n").unwrap();
        let h_prod_changed =
            buildsig::hash_files_rust_normalized(&dir, &[rs_p.clone(), lean_p.clone()], &[("dep", b"v1")])
                .unwrap();
        assert_ne!(h_base, h_prod_changed, "production Rust code change must rotate hash");

        let h_dep_changed =
            buildsig::hash_files_rust_normalized(&dir, &[rs_p.clone(), lean_p.clone()], &[("dep", b"v2")])
                .unwrap();
        assert_ne!(h_prod_changed, h_dep_changed, "non-codec dep spec change must rotate hash");

        fs::write(&lean_p, b"def x : Nat := 2\n").unwrap();
        let h_lean_changed =
            buildsig::hash_files_rust_normalized(&dir, &[rs_p.clone(), lean_p.clone()], &[("dep", b"v2")])
                .unwrap();
        assert_ne!(h_dep_changed, h_lean_changed, "Lean file change must rotate hash");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn issue_1054_round2_nb_partial_ctx_self_heal_readonly_own_ctx_strict_doc_gc_and_locks() {
        let dir = mk_temp_dir("inv10_1054_r2_nb");
        let law_raw = dir.join("law_raw");
        fs::create_dir_all(&law_raw).unwrap();
        let f1 = law_raw.join("law_01.xml");
        let f2 = law_raw.join("law_02.xml");
        fs::write(&f1, b"<law id=\"L1\">alpha</law>").unwrap();
        fs::write(&f2, b"<law id=\"L2\">beta_different_bucket</law>").unwrap();
        let sha1 = sha256_file(&f1.to_string_lossy()).unwrap();
        let sha2 = sha256_file(&f2.to_string_lossy()).unwrap();
        assert_ne!(sha1, sha2);

        let pver = "1234567890abcdef";
        let cver = "fedcba0987654321";
        let mk_law_json = |sha: &str, id: &str, is_ctx: bool, doc: Option<&str>| -> Value {
            let mut v = json!({
                "file": "x.xml",
                "sha256": sha,
                "id": id,
                "name": id,
                "kind": doc.unwrap_or("법률"),
                "effective": "20260101",
                "prom_date": "20251201",
                "org": "법제처",
                "articles": [{"no": "1", "title": "목적", "effective": "20260101", "text": "제1조.", "paras": []}],
                "amendment": "",
                "roundtrip_checked": 1,
                "roundtrip_ok": 1,
                "structure": "law",
                "eff_clause": Value::Null,
                "addendum": "",
                "addendum_date": "",
                "base_date": "20251201",
                "annex_known": true,
                "annexes": [],
                "expiry": {"targets": [], "skipped": []}
            });
            if is_ctx {
                v["context"] = Value::Bool(true);
            }
            if let Some(d) = doc {
                v["doc"] = Value::String(d.to_string());
            }
            v
        };
        let mut bins = HashMap::new();
        bins.insert("klaw-xml", dir.join("sentinel_no_klaw_xml").to_string_lossy().into_owned());
        let mk_probe = |pv: &str, cv: &str| {
            json!({
                "pipeline_ver": "p1",
                "parse_cache_ver": pv,
                "parse_ctx_ver": cv,
                "sem_version": "s1",
                "rec_ver": "r1",
                "knp_hash": "k1",
                "kiwi_args": Value::Null,
                "orjson": true,
                "lean_src": "/x",
                "lean_toolchain": "",
                "group_schema": 2,
                "np_avail": false
            })
        };

        // 잠금 해제 확인은 짧게 재시도한다. 병렬 테스트가 fork한 자식 프로세스가
        // 잠금 fd를 상속하면 Build drop 뒤에도 자식 종료까지 공유 잠금이 남을 수 있다.
        let wait_lock_released = |dir: &Path, name: &str| -> bool {
            for _ in 0..100 {
                if try_lock_cache_for_delete(dir, std::ffi::OsStr::new(name)).unwrap().is_some() {
                    return true;
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            false
        };

        // 1. A-NB1 + B-NB2: Partial `parse_ctx_v_<cver>` self-heal EVEN when directory exists AND `.pkl` already holds BOTH keys!
        let cd_partial = dir.join("cd_partial");
        fs::create_dir_all(&cd_partial).unwrap();
        let (law_raw_sub, _) = raw_pack_dir_and_gc_prefix(pver, "");
        let ctx_sub = format!("parse_ctx_v_{cver}");
        let raw_store = klaw_pack::parse_pack::ParsePackStore::new(cd_partial.join(&law_raw_sub));
        raw_store
            .put_batch(&[
                (
                    sha1.clone(),
                    std_line(&klaw_pack::parse_pack::strip_dynamic_fields(&mk_law_json(&sha1, "L1", false, None))),
                ),
                (
                    sha2.clone(),
                    std_line(&klaw_pack::parse_pack::strip_dynamic_fields(&mk_law_json(&sha2, "L2", false, None))),
                ),
            ])
            .unwrap();
        // Pre-populate `.pkl` with BOTH sha1 and sha2 (so `pending.contains_key` is true for BOTH!),
        // while `parse_ctx_v_<cver>` directory exists on disk with ONLY sha1!
        let pkl_p = cd_partial.join(format!("parse_v_{pver}.pkl"));
        {
            let mut w = klaw_pack::pickle::Writer::create(&pkl_p.to_string_lossy(), cver).unwrap();
            for (sha, id) in [(&sha1, "L1"), (&sha2, "L2")] {
                let sk = context_view(mk_law_json(sha, id, false, None));
                let lp = law_to_pv(&sk).unwrap();
                w.entry(
                    &PV::Str(sha.clone()),
                    &PV::Tuple(vec![PV::Str(id.into()), PV::Str(id.into()), lp]),
                )
                .unwrap();
            }
            w.finish().unwrap();
        }
        let ctx_store_init = klaw_pack::parse_pack::ParsePackStore::new(cd_partial.join(&ctx_sub));
        ctx_store_init
            .put_batch(&[(
                sha1.clone(),
                std_line(&klaw_pack::parse_pack::strip_dynamic_fields(&context_view(mk_law_json(&sha1, "L1", false, None)))),
            )])
            .unwrap();
        assert!(ctx_store_init.contains_live_bounded(&sha1));
        assert!(!ctx_store_init.contains_live_bounded(&sha2), "negative precondition: sha2 missing from partial ctx_pack");

        let out_heal = dir.join("out_partial_heal");
        let a_heal = parse_args(&[
            "all".into(),
            "--raw".into(), law_raw.to_string_lossy().into(),
            "--out".into(), out_heal.to_string_lossy().into(),
            "--no-lean".into(), "--no-sem".into(),
            "--cache-dir".into(), cd_partial.to_string_lossy().into(),
        ]);
        let mut b_heal = Build::new(a_heal, Env { rust_root: dir.clone(), bins: bins.clone(), probe: mk_probe(pver, cver) }).unwrap();
        stage_parse(&mut b_heal).expect("partial ctx_pack heal from raw_pack must succeed without spawning klaw-xml");
        let ctx_store_after = klaw_pack::parse_pack::ParsePackStore::new_with_mode(cd_partial.join(&ctx_sub), true);
        assert!(
            ctx_store_after.get(&sha1).is_some() && ctx_store_after.get(&sha2).is_some(),
            "A-NB1/B-NB2: partial parse_ctx_v_{cver} must self-heal missing sha2 even when .pkl already had sha2"
        );

        // 1a-cueNB: 경계는 유효하지만 payload 본문이 손상된 ctx 엔트리도 raw 적중으로 자가치유돼야 한다.
        // `contains_live_bounded` 만으로는 손상 본문을 통과시켜 보충이 영구히 건너뛰어진다(INV-07).
        let mut corrupted_any = false;
        for ent in fs::read_dir(cd_partial.join(&ctx_sub)).unwrap().flatten() {
            let p = ent.path();
            if p.extension().is_some_and(|x| x == "pack") {
                let mut bytes = fs::read(&p).unwrap();
                // 레코드 헤더·프레임 길이표가 아닌 실제 zstd 프레임 payload를
                // 손상시킨다. 헤더를 건드리면 경계 검사가 먼저 걸려
                // payload 손상 대조가 되지 않는다.
                let magic: [u8; 4] = [0x28, 0xb5, 0x2f, 0xfd];
                let frame_at = bytes
                    .windows(4)
                    .position(|w| w == magic)
                    .expect("ctx pack must contain a zstd frame to corrupt");
                let payload_at = frame_at + 16;
                assert!(payload_at < bytes.len(), "ctx pack frame must have payload bytes");
                bytes[payload_at] ^= 0xFF;
                fs::write(&p, &bytes).unwrap();
                corrupted_any = true;
            }
        }
        assert!(corrupted_any, "ctx pack files must exist for payload-corruption control");
        let ctx_store_corrupt = klaw_pack::parse_pack::ParsePackStore::new_with_mode(cd_partial.join(&ctx_sub), true);
        assert!(
            ctx_store_corrupt.contains_live_bounded(&sha1) && ctx_store_corrupt.contains_live_bounded(&sha2),
            "negative precondition: bounded check still passes payload-corrupted ctx entries"
        );
        assert!(
            ctx_store_corrupt.get(&sha1).is_none() || ctx_store_corrupt.get(&sha2).is_none(),
            "negative precondition: payload corruption must make at least one ctx entry unreadable"
        );
        assert!(
            !ctx_store_corrupt.get(&sha1).is_some() || !ctx_store_corrupt.get(&sha2).is_some(),
            "verified get must reject payload-corrupted ctx entries"
        );
        let out_heal2 = dir.join("out_partial_heal2");
        let a_heal2 = parse_args(&[
            "all".into(),
            "--raw".into(), law_raw.to_string_lossy().into(),
            "--out".into(), out_heal2.to_string_lossy().into(),
            "--no-lean".into(), "--no-sem".into(),
            "--cache-dir".into(), cd_partial.to_string_lossy().into(),
        ]);
        let mut b_heal2 = Build::new(a_heal2, Env { rust_root: dir.clone(), bins: bins.clone(), probe: mk_probe(pver, cver) }).unwrap();
        stage_parse(&mut b_heal2).expect("payload-corrupted ctx_pack heal from raw_pack must succeed without spawning klaw-xml");
        let ctx_store_healed = klaw_pack::parse_pack::ParsePackStore::new_with_mode(cd_partial.join(&ctx_sub), true);
        assert!(
            ctx_store_healed.get(&sha1).is_some() && ctx_store_healed.get(&sha2).is_some(),
            "cue NB: payload-corrupted ctx entries must self-heal from raw_pack hits"
        );

        // 1a-cueNB2: 무결하지만 표지(doc)가 잘못된 ctx 엔트리도 raw 적중으로 자가치유돼야 한다.
        // 조회는 표지 불일치를 미스로 처리하므로, 자가치유 판정이 무결성만 보면 보충이 건너뛰어진다.
        let ctx_store_wrong_marker = klaw_pack::parse_pack::ParsePackStore::new(cd_partial.join(&ctx_sub));
        let mut wrong_marker = context_view(mk_law_json(&sha1, "L1", false, None));
        wrong_marker["doc"] = Value::String("prec".into());
        ctx_store_wrong_marker
            .put_batch(&[(
                sha1.clone(),
                std_line(&klaw_pack::parse_pack::strip_dynamic_fields(&wrong_marker)),
            )])
            .unwrap();
        let ctx_store_wm_ro = klaw_pack::parse_pack::ParsePackStore::new_with_mode(cd_partial.join(&ctx_sub), true);
        assert!(
            ctx_store_wm_ro.get(&sha1).is_some(),
            "negative precondition: wrong-marker ctx entry is payload-intact"
        );
        assert!(
            !ctx_pack_entry_valid(&ctx_store_wm_ro, &sha1),
            "negative precondition: wrong-marker ctx entry must fail marker validation"
        );
        let out_heal3 = dir.join("out_partial_heal3");
        let a_heal3 = parse_args(&[
            "all".into(),
            "--raw".into(), law_raw.to_string_lossy().into(),
            "--out".into(), out_heal3.to_string_lossy().into(),
            "--no-lean".into(), "--no-sem".into(),
            "--cache-dir".into(), cd_partial.to_string_lossy().into(),
        ]);
        let mut b_heal3 = Build::new(a_heal3, Env { rust_root: dir.clone(), bins: bins.clone(), probe: mk_probe(pver, cver) }).unwrap();
        stage_parse(&mut b_heal3).expect("wrong-marker ctx_pack heal from raw_pack must succeed without spawning klaw-xml");
        let ctx_store_healed3 = klaw_pack::parse_pack::ParsePackStore::new_with_mode(cd_partial.join(&ctx_sub), true);
        assert!(
            ctx_pack_entry_valid(&ctx_store_healed3, &sha1) && ctx_pack_entry_valid(&ctx_store_healed3, &sha2),
            "cue NB2: wrong-marker ctx entry must self-heal from raw_pack hits"
        );

        // 1b. B-NB2 readonly shard own `--cache-dir` ctx_pack backfill (without touching readonly parent!):
        let ro_parent = dir.join("ro_parent_empty");
        let shard_cd = dir.join("shard_p01_cd");
        fs::create_dir_all(&ro_parent).unwrap();
        fs::create_dir_all(&shard_cd).unwrap();
        let shard_raw_store = klaw_pack::parse_pack::ParsePackStore::new(shard_cd.join(&law_raw_sub));
        shard_raw_store
            .put_batch(&[(
                sha1.clone(),
                std_line(&klaw_pack::parse_pack::strip_dynamic_fields(&mk_law_json(&sha1, "L1", false, None))),
            )])
            .unwrap();
        let single_raw = dir.join("single_raw");
        fs::create_dir_all(&single_raw).unwrap();
        fs::copy(&f1, single_raw.join("law_01.xml")).unwrap();
        let out_shard = dir.join("out_shard");
        let a_shard = parse_args(&[
            "all".into(),
            "--raw".into(), single_raw.to_string_lossy().into(),
            "--out".into(), out_shard.to_string_lossy().into(),
            "--no-lean".into(), "--no-sem".into(),
            "--cache-dir".into(), shard_cd.to_string_lossy().into(),
            "--parse-cache".into(), ro_parent.join(format!("parse_v_{pver}.pkl")).to_string_lossy().into(),
            "--parse-cache-readonly".into(),
        ]);
        let mut b_shard = Build::new(a_shard, Env { rust_root: dir.clone(), bins: bins.clone(), probe: mk_probe(pver, cver) }).unwrap();
        stage_parse(&mut b_shard).expect("readonly shard raw_pack hit must backfill own ctx_pack");
        let shard_ctx_after = klaw_pack::parse_pack::ParsePackStore::new_with_mode(shard_cd.join(&ctx_sub), true);
        assert!(shard_ctx_after.get(&sha1).is_some(), "B-NB2: readonly shard own --cache-dir ctx_pack must be backfilled");
        assert!(!ro_parent.join(&ctx_sub).exists(), "readonly parent must suffer 0 writes");

        // 2. A-NB3: Strict `doc` payload tag validation (empty `doc` rejected in `--doc prec`, non-empty `doc` rejected in `--context`).
        let doc_strict_cd = dir.join("doc_strict_cd");
        let (prec_sub, prec_gc_prefix) = raw_pack_dir_and_gc_prefix(pver, "prec");
        let untagged_prec_store = klaw_pack::parse_pack::ParsePackStore::new(doc_strict_cd.join(&prec_sub));
        untagged_prec_store
            .put_batch(&[(
                sha1.clone(),
                std_line(&klaw_pack::parse_pack::strip_dynamic_fields(&mk_law_json(&sha1, "P1", false, None))),
            )])
            .unwrap();
        let out_untagged = dir.join("out_untagged_doc");
        let a_untagged = parse_args(&[
            "all".into(),
            "--raw".into(), single_raw.to_string_lossy().into(),
            "--doc".into(), "prec".into(),
            "--out".into(), out_untagged.to_string_lossy().into(),
            "--no-lean".into(), "--no-sem".into(),
            "--cache-dir".into(), doc_strict_cd.to_string_lossy().into(),
        ]);
        let mut b_untagged = Build::new(a_untagged, Env { rust_root: dir.clone(), bins: bins.clone(), probe: mk_probe(pver, cver) }).unwrap();
        let err_untagged = stage_parse(&mut b_untagged).expect_err("A-NB3 negative: empty `doc` entry must be rejected in `--doc prec` mode");
        assert!(err_untagged.contains("klaw-xml"));

        let polluted_ctx_cd = dir.join("polluted_ctx_cd");
        let polluted_ctx_store = klaw_pack::parse_pack::ParsePackStore::new(polluted_ctx_cd.join(&ctx_sub));
        polluted_ctx_store
            .put_batch(&[(
                sha2.clone(),
                std_line(&klaw_pack::parse_pack::strip_dynamic_fields(&mk_law_json(&sha2, "D2", true, Some("prec")))),
            )])
            .unwrap();
        let ctx_only_dir = dir.join("ctx_only_dir");
        fs::create_dir_all(&ctx_only_dir).unwrap();
        fs::copy(&f2, ctx_only_dir.join("law_02.xml")).unwrap();
        let a_polluted_ctx = parse_args(&[
            "all".into(),
            "--raw".into(), single_raw.to_string_lossy().into(),
            "--context".into(), ctx_only_dir.to_string_lossy().into(),
            "--out".into(), dir.join("out_polluted_ctx").to_string_lossy().into(),
            "--no-lean".into(), "--no-sem".into(),
            "--cache-dir".into(), shard_cd.to_string_lossy().into(),
            "--parse-cache".into(), polluted_ctx_cd.join(format!("parse_v_{pver}.pkl")).to_string_lossy().into(),
            "--parse-cache-readonly".into(),
        ]);
        let mut b_polluted_ctx = Build::new(a_polluted_ctx, Env { rust_root: dir.clone(), bins: bins.clone(), probe: mk_probe(pver, cver) }).unwrap();
        let err_ctx_doc = stage_parse(&mut b_polluted_ctx).expect_err("A-NB3 negative: non-empty `doc` entry in ctx_pack must be rejected");
        assert!(err_ctx_doc.contains("klaw-xml"));

        // 3. B-NB4: `gc_cache_versions` on `parse_raw_doc_<doc16>_v_*` + non-interference with `parse_raw_v_*`/other kinds/locked versions.
        let gc_cd = dir.join("gc_doc_cd");
        fs::create_dir_all(&gc_cd).unwrap();
        let (prec_v1, _) = raw_pack_dir_and_gc_prefix("1111111111111111", "prec");
        let (prec_v2_locked, _) = raw_pack_dir_and_gc_prefix("2222222222222222", "prec");
        let (prec_v3, _) = raw_pack_dir_and_gc_prefix("3333333333333333", "prec");
        let (prec_v4_cur, _) = raw_pack_dir_and_gc_prefix("4444444444444444", "prec");
        let (detc_v1, _) = raw_pack_dir_and_gc_prefix("1111111111111111", "detc");
        let (law_v1, _) = raw_pack_dir_and_gc_prefix("1111111111111111", "");
        for dname in [&prec_v1, &prec_v2_locked, &prec_v3, &prec_v4_cur, &detc_v1, &law_v1] {
            fs::create_dir_all(gc_cd.join(dname)).unwrap();
        }
        let _held_lock = acquire_cache_use_lock(&gc_cd, std::ffi::OsStr::new(&prec_v2_locked)).unwrap();
        gc_cache_versions(&gc_cd, &prec_gc_prefix, &prec_v4_cur, 2);
        assert!(gc_cd.join(&prec_v4_cur).is_dir(), "current prec version must remain");
        assert!(gc_cd.join(&prec_v2_locked).is_dir(), "shared-locked prec version must survive GC");
        assert!(
            !gc_cd.join(&prec_v1).exists() || !gc_cd.join(&prec_v3).exists(),
            "unlocked old prec doc versions exceeding keep=2 must be garbage-collected"
        );
        assert!(gc_cd.join(&detc_v1).is_dir(), "other doc kind must NOT be touched by prec GC");
        assert!(gc_cd.join(&law_v1).is_dir(), "general parse_raw_v_* must NOT be touched by prec GC");

        // 4. B-NB4 + B-NB3: `parse_cache_parent_dirs` dedup & `--cache-dir`-less shared use_lock coverage.
        let sub_a = dir.join("dedup_a");
        let sub_b = dir.join("dedup_b");
        fs::create_dir_all(&sub_a).unwrap();
        fs::create_dir_all(&sub_b).unwrap();
        let deduped = parse_cache_parent_dirs(&format!(
            "bare1.pkl, ./bare2.pkl, {}/x.pkl, {}/../dedup_a/y.pkl, {}/z.pkl",
            sub_a.display(),
            sub_a.display(),
            sub_b.display()
        ));
        assert_eq!(deduped.len(), 3, "bare/./ and canonical alias parents must deduplicate: {deduped:?}");
        assert_eq!(deduped[0], PathBuf::from("."));

        // Lock coverage without `--cache-dir`: writable explicit versioned `--parse-cache` holds shared locks on ctx_p_name & raw_p_name,
        // and readonly without `--cache-dir` acquires existing locks!
        let nocd_lock_dir = dir.join("nocd_lock_dir");
        fs::create_dir_all(&nocd_lock_dir).unwrap();
        let a_nocd_wr = parse_args(&[
            "all".into(),
            "--raw".into(), single_raw.to_string_lossy().into(),
            "--out".into(), dir.join("out_nocd_wr").to_string_lossy().into(),
            "--no-lean".into(), "--no-sem".into(),
            "--parse-cache".into(), nocd_lock_dir.join(format!("parse_v_{pver}.pkl")).to_string_lossy().into(),
        ]);
        let b_nocd_wr = Build::new(a_nocd_wr, Env { rust_root: dir.clone(), bins: bins.clone(), probe: mk_probe(pver, cver) }).unwrap();
        assert!(
            try_lock_cache_for_delete(&nocd_lock_dir, std::ffi::OsStr::new(&ctx_sub)).unwrap().is_none(),
            "B-NB3: writable explicit --parse-cache without --cache-dir must hold shared use_lock on ctx_pack"
        );
        assert!(
            try_lock_cache_for_delete(&nocd_lock_dir, std::ffi::OsStr::new(&law_raw_sub)).unwrap().is_none(),
            "B-NB3: writable explicit --parse-cache without --cache-dir must hold shared use_lock on raw_pack"
        );
        drop(b_nocd_wr);
        assert!(
            wait_lock_released(&nocd_lock_dir, &ctx_sub),
            "dropping Build must release shared use_lock"
        );

        // Negative/positive pair: non-versioned explicit --parse-cache in a fresh
        // dir (no .locks yet) must still hold ctx/raw shared locks (#1054 B-NB3).
        let nocd_lock_dir2 = dir.join("nocd_lock_dir2");
        fs::create_dir_all(&nocd_lock_dir2).unwrap();
        let a_nocd_custom = parse_args(&[
            "all".into(),
            "--raw".into(), single_raw.to_string_lossy().into(),
            "--out".into(), dir.join("out_nocd_custom").to_string_lossy().into(),
            "--no-lean".into(), "--no-sem".into(),
            "--parse-cache".into(), nocd_lock_dir2.join("custom.pkl").to_string_lossy().into(),
        ]);
        let b_nocd_custom = Build::new(a_nocd_custom, Env { rust_root: dir.clone(), bins: bins.clone(), probe: mk_probe(pver, cver) }).unwrap();
        assert!(
            try_lock_cache_for_delete(&nocd_lock_dir2, std::ffi::OsStr::new(&ctx_sub)).unwrap().is_none(),
            "B-NB3: non-versioned explicit --parse-cache must hold shared use_lock on ctx_pack"
        );
        assert!(
            try_lock_cache_for_delete(&nocd_lock_dir2, std::ffi::OsStr::new(&law_raw_sub)).unwrap().is_none(),
            "B-NB3: non-versioned explicit --parse-cache must hold shared use_lock on raw_pack"
        );
        drop(b_nocd_custom);
        assert!(
            wait_lock_released(&nocd_lock_dir2, &ctx_sub),
            "dropping Build must release non-versioned explicit shared use_lock"
        );

        let a_nocd_ro = parse_args(&[
            "all".into(),
            "--raw".into(), single_raw.to_string_lossy().into(),
            "--out".into(), dir.join("out_nocd_ro").to_string_lossy().into(),
            "--no-lean".into(), "--no-sem".into(),
            "--parse-cache".into(), nocd_lock_dir.join(format!("parse_v_{pver}.pkl")).to_string_lossy().into(),
            "--parse-cache-readonly".into(),
        ]);
        let b_nocd_ro = Build::new(a_nocd_ro, Env { rust_root: dir.clone(), bins, probe: mk_probe(pver, cver) }).unwrap();
        assert!(
            try_lock_cache_for_delete(&nocd_lock_dir, std::ffi::OsStr::new(&ctx_sub)).unwrap().is_none(),
            "B-NB3: readonly explicit --parse-cache without --cache-dir must hold existing shared use_lock on ctx_pack"
        );
        drop(b_nocd_ro);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn inv10_issue1063_blk1_klaw_pack_sources_rotate_build_pipe_and_ctx_sigs() {
        use super::buildsig;

        let lock = r#"{"schema":1,"repos":{"klaw-ingest":{"rev":"1111111111111111111111111111111111111111"},"klaw-parser":{"rev":"2222222222222222222222222222222222222222"},"klaw-verify":{"rev":"3333333333333333333333333333333333333333"}}}"#;
        let root_toml = "[workspace.dependencies]\nklaw-xml = { git = \"https://example/klaw-ingest\", tag = \"v0.1.0\" }\nksem-front = { git = \"https://example/klaw-parser\", tag = \"v0.1.0\" }\nklaw-norm = { git = \"https://example/klaw-verify\", tag = \"v0.1.0\" }\nserde_json = { version = \"1\", features = [\"preserve_order\"] }\n";
        let crate_toml = "[dependencies]\nklaw-pack.workspace = true\nklaw-xml.workspace = true\n";
        let pack_toml = "[dependencies]\nklaw-xml.workspace = true\nserde_json.workspace = true\nzstd.workspace = true\nflate2.workspace = true\n";
        let pack_rs = pack_src_with("pub fn strip_dynamic_fields(x: u32) -> u32 { x + 1 }\npub fn internal_codec_knob() -> i32 { 3 }");
        let pack_rs_codec_only_chg = pack_src_with("pub fn strip_dynamic_fields(x: u32) -> u32 { x + 1 }\npub fn internal_codec_knob() -> i32 { 9 }");
        let main_rs = "fn skeleton(x: u32) -> u32 { x }\nfn context_view(x: u32) -> u32 { x }";

        // 임시 트리에서 build.rs 와 동일한 build_hash_files / pipe_files_hash 를 구성해 파일 집합 수준까지 검증한다.
        let dir = mk_temp_dir("inv10_1063_blk1");
        let kb_src = dir.join("crates/klaw-build/src");
        let kp_src = dir.join("crates/klaw-pack/src");
        fs::create_dir_all(&kb_src).unwrap();
        fs::create_dir_all(&kp_src).unwrap();
        fs::write(kb_src.join("main.rs"), main_rs).unwrap();
        fs::write(kp_src.join("lib.rs"), "pub mod conv;\npub mod parse_pack;\npub mod pickle;\npub mod pyjson;\n").unwrap();
        fs::write(kp_src.join("parse_pack.rs"), &pack_rs).unwrap();
        let conv_v1 = "pub fn pv_to_json(x: u32) -> u32 { x + 1 }\npub fn law_to_pv(x: u32) -> u32 { x }";
        let pickle_v1 = "pub fn stream_entries(x: u32) -> u32 { x + 1 }";
        let pyjson_v1 = "pub fn std_line(x: u32) -> u32 { x + 1 }";
        fs::write(kp_src.join("conv.rs"), conv_v1).unwrap();
        fs::write(kp_src.join("pickle.rs"), pickle_v1).unwrap();
        fs::write(kp_src.join("pyjson.rs"), pyjson_v1).unwrap();

        let compute_all = |parse_pack_s: &str, conv_s: &str, pickle_s: &str, pyjson_s: &str, p_toml: &str| {
            fs::write(kp_src.join("parse_pack.rs"), parse_pack_s).unwrap();
            fs::write(kp_src.join("conv.rs"), conv_s).unwrap();
            fs::write(kp_src.join("pickle.rs"), pickle_s).unwrap();
            fs::write(kp_src.join("pyjson.rs"), pyjson_s).unwrap();
            let mut files = buildsig::collect_files(&kb_src, None, &[]).unwrap().files;
            files.extend(buildsig::collect_files(&kp_src, None, &[]).unwrap().files);
            let parse_pack_path = kp_src.join("parse_pack.rs");
            let hash_files: Vec<PathBuf> = files.into_iter().filter(|p| p != &parse_pack_path).collect();
            let build_hash = buildsig::hash_files_rust_normalized(&dir, &hash_files, &[]).unwrap();
            let pipe_hash = buildsig::hash_files_rust_normalized(&dir, &hash_files, &[]).unwrap();
            let ps = buildsig::KlawPackSources {
                parse_pack_rs: parse_pack_s,
                conv_rs: conv_s,
                pickle_rs: pickle_s,
                pyjson_rs: pyjson_s,
                pack_cargo_toml: p_toml,
            };
            let sigs = buildsig::compute_stage_base_sigs(
                lock,
                root_toml,
                crate_toml,
                TEST_CARGO_LOCK,
                &ps,
                main_rs,
                &pipe_hash,
            )
            .unwrap();
            (build_hash, sigs)
        };

        let (bh_base, sig_base) = compute_all(&pack_rs, conv_v1, pickle_v1, pyjson_v1, pack_toml);

        // 음성 1(INV-10): conv/pickle/pyjson 의 주석·공백·#[cfg(test)] 추가 및 parse_pack 의 코덱 내부 변경은 전 서명 불변.
        let (bh_cos, sig_cos) = compute_all(
            &pack_rs_codec_only_chg,
            "// 주석\npub fn pv_to_json( x : u32 ) -> u32 { x + 1 }\npub fn law_to_pv(x: u32) -> u32 { x }\n#[cfg(test)] mod t { #[test] fn a() { assert_eq!(1, 1); } }",
            "/* block */\npub fn stream_entries(x: u32) -> u32 { x + 1 }\n#[cfg(test)] fn helper() {}",
            "// pyjson comment\npub fn std_line( x : u32 ) -> u32 { x + 1 }",
            pack_toml,
        );
        assert_eq!(bh_base, bh_cos, "comments/cfg(test)/codec-only edits must not rotate build_hash");
        assert_eq!(sig_base, sig_cos, "comments/cfg(test)/codec-only edits must not rotate stage sigs");

        // 양성 1(INV-10): conv.rs 의미 변경 → build_hash, pipeline_base_ver, parse_ctx_ver 회전 (parse_raw_ver 는 불변).
        let (bh_conv, sig_conv) = compute_all(
            &pack_rs,
            "pub fn pv_to_json(x: u32) -> u32 { x + 2 }\npub fn law_to_pv(x: u32) -> u32 { x }",
            pickle_v1,
            pyjson_v1,
            pack_toml,
        );
        assert_ne!(bh_base, bh_conv, "conv.rs semantic change must rotate build_hash");
        assert_ne!(sig_base.pipeline_base_ver, sig_conv.pipeline_base_ver, "conv.rs semantic change must rotate pipeline_base_ver");
        assert_ne!(sig_base.parse_ctx_ver, sig_conv.parse_ctx_ver, "conv.rs semantic change must rotate parse_ctx_ver");
        assert_eq!(sig_base.parse_raw_ver, sig_conv.parse_raw_ver, "conv.rs change must not over-invalidate parse_raw_ver");

        // 양성 2(INV-10): pickle.rs 의미 변경 → build_hash, pipeline_base_ver, parse_ctx_ver 회전 (parse_raw_ver 는 불변).
        let (bh_pkl, sig_pkl) = compute_all(
            &pack_rs,
            conv_v1,
            "pub fn stream_entries(x: u32) -> u32 { x + 9 }",
            pyjson_v1,
            pack_toml,
        );
        assert_ne!(bh_base, bh_pkl, "pickle.rs semantic change must rotate build_hash");
        assert_ne!(sig_base.pipeline_base_ver, sig_pkl.pipeline_base_ver, "pickle.rs semantic change must rotate pipeline_base_ver");
        assert_ne!(sig_base.parse_ctx_ver, sig_pkl.parse_ctx_ver, "pickle.rs semantic change must rotate parse_ctx_ver");
        assert_eq!(sig_base.parse_raw_ver, sig_pkl.parse_raw_ver, "pickle.rs change must not over-invalidate parse_raw_ver");

        // 양성 3(INV-10): pyjson.rs 직렬화 의미 변경 → parse_raw_ver, parse_ctx_ver, build_hash, pipeline_base_ver 모두 회전.
        let (bh_pyj, sig_pyj) = compute_all(
            &pack_rs,
            conv_v1,
            pickle_v1,
            "pub fn std_line(x: u32) -> u32 { x + 7 }",
            pack_toml,
        );
        assert_ne!(bh_base, bh_pyj, "pyjson.rs semantic change must rotate build_hash");
        assert_ne!(sig_base.parse_raw_ver, sig_pyj.parse_raw_ver, "pyjson.rs semantic change must rotate parse_raw_ver");
        assert_ne!(sig_base.parse_ctx_ver, sig_pyj.parse_ctx_ver, "pyjson.rs semantic change must rotate parse_ctx_ver");
        assert_ne!(sig_base.pipeline_base_ver, sig_pyj.pipeline_base_ver, "pyjson.rs semantic change must rotate pipeline_base_ver");

        // 양성 4(INV-10): klaw-pack/Cargo.toml 의 serde_json 피처 변경 → parse_raw_ver, parse_ctx_ver, pipeline_base_ver 회전.
        let pack_toml_feat = "[dependencies]\nklaw-xml.workspace = true\nserde_json = { workspace = true, features = [\"arbitrary_precision\"] }\nzstd.workspace = true\n";
        let (_, sig_ptoml) = compute_all(&pack_rs, conv_v1, pickle_v1, pyjson_v1, pack_toml_feat);
        assert_ne!(sig_base.parse_raw_ver, sig_ptoml.parse_raw_ver, "klaw-pack Cargo.toml serde_json feature must rotate parse_raw_ver");
        assert_ne!(sig_base.pipeline_base_ver, sig_ptoml.pipeline_base_ver);

        // 음성 2(fail-closed, INV-03): 빈 모듈이나 토큰화 오류 소스는 침묵 통과 없이 Err 를 반환한다.
        let empty_conv = buildsig::KlawPackSources {
            parse_pack_rs: &pack_rs,
            conv_rs: "// comments only\n",
            pickle_rs: pickle_v1,
            pyjson_rs: pyjson_v1,
            pack_cargo_toml: pack_toml,
        };
        assert!(
            buildsig::compute_stage_base_sigs(lock, root_toml, crate_toml, TEST_CARGO_LOCK, &empty_conv, main_rs, "p").is_err(),
            "empty normalized conv.rs must fail closed"
        );
        let broken_pyjson = buildsig::KlawPackSources {
            parse_pack_rs: &pack_rs,
            conv_rs: conv_v1,
            pickle_rs: pickle_v1,
            pyjson_rs: "pub fn std_line() { \"unterminated",
            pack_cargo_toml: pack_toml,
        };
        assert!(
            buildsig::compute_stage_base_sigs(lock, root_toml, crate_toml, TEST_CARGO_LOCK, &broken_pyjson, main_rs, "p").is_err(),
            "unterminated literal in pyjson.rs must fail closed"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    fn ctx_test_law_json(sha: &str, id: &str, context: bool, doc: Option<&str>, with_future: bool) -> Value {
        let articles = if with_future {
            json!([{"no": "1", "title": "목적", "effective": "20260101", "text": "", "paras": [], "future": true}])
        } else {
            json!([])
        };
        let mut v = json!({
            "sha256": sha,
            "id": id,
            "name": "문맥법",
            "kind": "법률",
            "effective": "20260101",
            "prom_date": "",
            "org": "",
            "articles": articles,
            "amendment": "",
            "roundtrip_checked": 0,
            "roundtrip_ok": 0,
            "structure": "law",
            "eff_clause": Value::Null,
            "addendum": "",
            "addendum_date": "",
            "base_date": "",
            "annex_known": true,
            "annexes": [],
            "expiry": {"targets": [], "skipped": []},
            "context": context
        });
        if let Some(d) = doc {
            v["doc"] = Value::String(d.to_string());
        }
        v
    }

    fn write_ctx_test_pkl(pc: &Path, ver: &str, sha: &str, law: &Value) {
        let mut w = klaw_pack::pickle::Writer::create(&pc.to_string_lossy(), ver).unwrap();
        let ent = PV::Tuple(vec![
            json_to_pv_s(&law["id"]).unwrap(),
            json_to_pv_s(&law["name"]).unwrap(),
            law_to_pv(law).unwrap(),
        ]);
        w.entry(&PV::Str(sha.to_string()), &ent).unwrap();
        w.finish().unwrap();
    }

    fn ctx_test_probe() -> Value {
        json!({
            "pipeline_ver": "p1",
            "parse_cache_ver": PARSE_CACHE_VER_BASE,
            "parse_ctx_ver": PARSE_CTX_VER_BASE,
            "sem_version": "s1",
            "rec_ver": "r1",
            "knp_hash": "k1",
            "kiwi_args": Value::Null,
            "orjson": true,
            "lean_src": "/x",
            "lean_toolchain": "",
            "group_schema": 2,
            "np_avail": false
        })
    }

    fn run_ctx_pkl_case(
        dir: &Path,
        tag: &str,
        pkl_header: &str,
        law: &Value,
        readonly: bool,
    ) -> (Result<(), String>, Option<Vec<u8>>, Option<Value>) {
        let raw_dir = dir.join("raw");
        let ctx_dir = dir.join("ctx");
        fs::create_dir_all(&raw_dir).unwrap();
        fs::create_dir_all(&ctx_dir).unwrap();
        let ctx_xml = ctx_dir.join("ctx_law.xml");
        fs::write(&ctx_xml, b"<law id=\"090001\"/>\n").unwrap();
        let ctx_sha = sha256_file(&ctx_xml.to_string_lossy()).unwrap();
        let case_dir = dir.join(tag);
        fs::create_dir_all(&case_dir).unwrap();
        let pc = case_dir.join(format!("parse_v_{PARSE_CACHE_VER_BASE}.pkl"));
        write_ctx_test_pkl(&pc, pkl_header, &ctx_sha, law);
        let cache_dir = case_dir.join("cache");
        fs::create_dir_all(&cache_dir).unwrap();
        let mut bins = HashMap::new();
        bins.insert("klaw-xml", dir.join("sentinel_no_klaw_xml").to_string_lossy().into_owned());
        let mut argv: Vec<String> = vec![
            "all".into(),
            "--raw".into(),
            raw_dir.to_string_lossy().into(),
            "--context".into(),
            ctx_dir.to_string_lossy().into(),
            "--out".into(),
            case_dir.join("out").to_string_lossy().into(),
            "--parse-cache".into(),
            pc.to_string_lossy().into(),
            "--no-lean".into(),
            "--no-sem".into(),
        ];
        if readonly {
            argv.push("--parse-cache-readonly".into());
        } else {
            argv.push("--cache-dir".into());
            argv.push(cache_dir.to_string_lossy().into());
        }
        let mut b = Build::new(
            parse_args(&argv),
            Env { rust_root: dir.to_path_buf(), bins, probe: ctx_test_probe() },
        )
        .unwrap();
        let res = stage_parse(&mut b).map(|_| ());
        let laws = b
            .laws_path
            .as_ref()
            .and_then(|p| fs::read(p).ok())
            .and_then(|x| serde_json::from_slice::<Value>(&x).ok());
        let migrated = if readonly {
            None
        } else {
            klaw_pack::parse_pack::ParsePackStore::new(
                cache_dir.join(format!("parse_ctx_v_{PARSE_CTX_VER_BASE}")),
            )
            .get(&ctx_sha)
        };
        (res, migrated, laws)
    }

    #[test]
    fn inv10_issue1101_blk2_pkl_hit_rejects_contaminated_envelope_and_accepts_clean_migration() {
        let dir = mk_temp_dir("inv10_blk2_env");
        let raw_dir = dir.join("raw");
        let ctx_dir = dir.join("ctx");
        fs::create_dir_all(&raw_dir).unwrap();
        fs::create_dir_all(&ctx_dir).unwrap();
        let ctx_xml = ctx_dir.join("ctx_law.xml");
        fs::write(&ctx_xml, b"<law id=\"090001\"/>\n").unwrap();
        let ctx_sha = sha256_file(&ctx_xml.to_string_lossy()).unwrap();

        // 음성 대조 1~5: 봉투 표지가 어긋난 .pkl 엔트리는 히트도, ctx_pack 이주도 허용하지 않는다.
        let other_sha = "f".repeat(64);
        let mut bad_cases: Vec<(&str, Value)> = vec![
            ("wrong_sha_key", ctx_test_law_json(&other_sha, "090001", true, None, false)),
            ("context_false", ctx_test_law_json(&ctx_sha, "090001", false, None, false)),
            ("doc_polluted", ctx_test_law_json(&ctx_sha, "090001", true, Some("prec"), false)),
        ];
        let mut no_ctx = ctx_test_law_json(&ctx_sha, "090001", true, None, false);
        no_ctx.as_object_mut().unwrap().remove("context");
        bad_cases.push(("context_missing", no_ctx));
        let mut bad_doc_type = ctx_test_law_json(&ctx_sha, "090001", true, None, false);
        bad_doc_type["doc"] = json!(123);
        bad_cases.push(("doc_wrong_type", bad_doc_type));

        for (tag, bad_law) in &bad_cases {
            let (res, migrated, _laws) =
                run_ctx_pkl_case(&dir, tag, PARSE_CTX_VER_BASE, bad_law, false);
            let err = res.expect_err(&format!("{tag}: contaminated pkl entry must miss and spawn klaw-xml"));
            assert!(err.contains("klaw-xml"), "{tag}: expected sentinel klaw-xml spawn error, got {err}");
            assert!(migrated.is_none(), "{tag}: contaminated entry must not migrate into ctx_pack");
        }

        // 양성 대조: 봉투가 정합적인 문맥 골격은 klaw-xml 없이 히트하고 ctx_pack 으로 정상 이주한다.
        let clean = ctx_test_law_json(&ctx_sha, "090001", true, None, false);
        let (res, migrated, laws) = run_ctx_pkl_case(&dir, "clean", PARSE_CTX_VER_BASE, &clean, false);
        res.expect("clean ctx .pkl entry must hit without spawning klaw-xml");
        let migrated = migrated.expect("clean ctx .pkl hit must migrate into ctx_pack");
        let migrated_v: Value = serde_json::from_slice(&migrated).unwrap();
        assert_eq!(migrated_v["sha256"], json!(ctx_sha));
        assert_eq!(migrated_v["context"], json!(true));
        let laws = laws.expect("laws.jsonl must be written");
        assert_eq!(laws["sha256"], json!(ctx_sha));
        assert_eq!(laws["context"], json!(true));
        assert_eq!(laws.as_object().unwrap().keys().next().map(String::as_str), Some("file"));

        // doc: "" 빈 문자열과 doc: null 은 유효한 문맥 골격이다(양성 대조).
        let mut empty_doc = clean.clone();
        empty_doc["doc"] = json!("");
        let (res, _m, _l) = run_ctx_pkl_case(&dir, "doc_empty_ok", PARSE_CTX_VER_BASE, &empty_doc, false);
        res.expect("doc=\"\" must be accepted as valid ctx envelope");
        let mut null_doc = clean.clone();
        null_doc["doc"] = Value::Null;
        let (res, _m, _l) = run_ctx_pkl_case(&dir, "doc_null_ok", PARSE_CTX_VER_BASE, &null_doc, false);
        res.expect("doc=null must be accepted as valid ctx envelope");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn inv10_issue1101_blk2_readonly_pkl_hit_normalizes_dynamic_fields_and_rejects_contamination() {
        let dir = mk_temp_dir("inv10_blk2_ro");
        let raw_dir = dir.join("raw");
        let ctx_dir = dir.join("ctx");
        fs::create_dir_all(&raw_dir).unwrap();
        fs::create_dir_all(&ctx_dir).unwrap();
        let ctx_xml = ctx_dir.join("ctx_law.xml");
        fs::write(&ctx_xml, b"<law id=\"090001\"/>\n").unwrap();
        let ctx_sha = sha256_file(&ctx_xml.to_string_lossy()).unwrap();
        // file 필드가 없는 골격 + 기준일과 무관한 stale future 표지.
        let skel = ctx_test_law_json(&ctx_sha, "090001", true, None, true);

        let expected_law = {
            let stripped = klaw_pack::parse_pack::strip_dynamic_fields(&skel);
            klaw_pack::parse_pack::inject_file_and_future_flags(stripped, "ctx_law.xml", "", true).0
        };

        // 양성(읽기 전용) + 양성(일반 경로)의 laws.jsonl 이 정규화 기준 바이트와 0-Diff 일치해야 한다.
        let (res_ro, _m, laws_ro) = run_ctx_pkl_case(&dir, "ro_ok", PARSE_CTX_VER_BASE, &skel, true);
        res_ro.expect("readonly .pkl hit must succeed without spawning klaw-xml");
        let air_ro = laws_ro.expect("readonly laws.jsonl must exist");
        assert_eq!(
            air_ro.as_object().unwrap().keys().next().map(String::as_str),
            Some("file"),
            "readonly .pkl hit must place `file` first like cold parse"
        );
        assert!(air_ro["articles"][0].get("future").is_none(), "stale future flag must be stripped");
        assert_eq!(serde_json::to_value(&air_ro).unwrap(), serde_json::to_value(&expected_law).unwrap());
        assert_eq!(
            std_line(&air_ro),
            std_line(&expected_law),
            "readonly .pkl hit output must be byte-identical to canonical dynamic-field normalization (0-Diff)"
        );

        let (res_rw, _m, laws_rw) = run_ctx_pkl_case(&dir, "rw_ok", PARSE_CTX_VER_BASE, &skel, false);
        res_rw.expect("normal .pkl hit must succeed without spawning klaw-xml");
        let air_rw = laws_rw.expect("normal laws.jsonl must exist");
        assert_eq!(std_line(&air_rw), std_line(&air_ro), "readonly vs normal .pkl hit output must be 0-Diff");

        // 음성 대조: 읽기 전용 경로도 오염 봉투(context=false)를 히트로 받지 않는다.
        let bad = ctx_test_law_json(&ctx_sha, "090001", false, None, false);
        let (res_bad, _m, _l) = run_ctx_pkl_case(&dir, "ro_bad", PARSE_CTX_VER_BASE, &bad, true);
        let err = res_bad.expect_err("readonly contaminated .pkl entry must miss and spawn klaw-xml");
        assert!(err.contains("klaw-xml"), "expected sentinel klaw-xml spawn error, got {err}");

        let _ = fs::remove_dir_all(&dir);
    }

    fn run_pack_hit_case(
        dir: &Path,
        tag: &str,
        is_ctx_pack: bool,
        law: &Value,
    ) -> (Result<(), String>, Option<Value>) {
        let raw_dir = dir.join("raw");
        let ctx_dir = dir.join("ctx");
        fs::create_dir_all(&raw_dir).unwrap();
        fs::create_dir_all(&ctx_dir).unwrap();
        let xml_path = if is_ctx_pack {
            ctx_dir.join("ctx_law.xml")
        } else {
            raw_dir.join("raw_law.xml")
        };
        fs::write(&xml_path, b"<law id=\"090001\"/>\n").unwrap();
        let sha = sha256_file(&xml_path.to_string_lossy()).unwrap();
        let mut law = law.clone();
        law["sha256"] = json!(sha);
        let case_dir = dir.join(tag);
        fs::create_dir_all(&case_dir).unwrap();
        let cache_dir = case_dir.join("cache");
        let pack_subdir = if is_ctx_pack {
            format!("parse_ctx_v_{PARSE_CTX_VER_BASE}")
        } else {
            format!("parse_raw_v_{PARSE_CACHE_VER_BASE}")
        };
        let store = klaw_pack::parse_pack::ParsePackStore::new(cache_dir.join(pack_subdir));
        store.put_batch(&[(sha, std_line(&law))]).unwrap();
        let mut bins = HashMap::new();
        bins.insert("klaw-xml", dir.join("sentinel_no_klaw_xml").to_string_lossy().into_owned());
        let mut argv: Vec<String> = vec![
            "all".into(),
            "--raw".into(),
            raw_dir.to_string_lossy().into(),
            "--out".into(),
            case_dir.join("out").to_string_lossy().into(),
            "--parse-cache".into(),
            case_dir.join("missing.pkl").to_string_lossy().into(),
            "--no-lean".into(),
            "--no-sem".into(),
            "--cache-dir".into(),
            cache_dir.to_string_lossy().into(),
        ];
        if is_ctx_pack {
            argv.push("--context".into());
            argv.push(ctx_dir.to_string_lossy().into());
        }
        let mut b = Build::new(
            parse_args(&argv),
            Env { rust_root: dir.to_path_buf(), bins, probe: ctx_test_probe() },
        )
        .unwrap();
        let res = stage_parse(&mut b).map(|_| ());
        let laws = b
            .laws_path
            .as_ref()
            .and_then(|p| fs::read(p).ok())
            .and_then(|x| serde_json::from_slice::<Value>(&x).ok());
        (res, laws)
    }

    #[test]
    fn inv10_issue1104_pack_hit_envelope_strict_variants() {
        let dir = mk_temp_dir("inv10_1104_pack_env");

        // 양성(문맥): 정합 문맥 골격은 klaw-xml 없이 히트하고 file 우선 정규화된다.
        let clean_ctx = ctx_test_law_json("", "090001", true, None, false);
        let (res, laws) = run_pack_hit_case(&dir, "ctx_clean", true, &clean_ctx);
        res.expect("clean ctx Pack entry must hit without spawning klaw-xml");
        let laws = laws.expect("laws.jsonl must exist");
        assert_eq!(laws["context"], json!(true));
        assert_eq!(laws.as_object().unwrap().keys().next().map(String::as_str), Some("file"));

        // 양성(문맥): doc="" 와 doc=null 은 유효한 문맥 봉투다.
        let mut empty_doc = clean_ctx.clone();
        empty_doc["doc"] = json!("");
        let (res, _laws) = run_pack_hit_case(&dir, "ctx_doc_empty_ok", true, &empty_doc);
        res.expect("doc=\"\" must be accepted as valid ctx envelope");
        let mut null_doc = clean_ctx.clone();
        null_doc["doc"] = Value::Null;
        let (res, _laws) = run_pack_hit_case(&dir, "ctx_doc_null_ok", true, &null_doc);
        res.expect("doc=null must be accepted as valid ctx envelope");

        // 음성 1: context 가 JSON true 가 아닌 문자열 "false" → 히트 금지(미스→klaw-xml).
        let mut ctx_str = clean_ctx.clone();
        ctx_str["context"] = json!("false");
        let (res_s, laws_s) = run_pack_hit_case(&dir, "ctx_string_false", true, &ctx_str);
        let err = res_s.expect_err("context:\"false\" string must not hit as valid ctx envelope");
        assert!(err.contains("klaw-xml"), "expected sentinel klaw-xml spawn error, got {err}");
        assert!(laws_s.is_none());

        // 음성 2: doc 타입 오류(숫자) → 히트 금지.
        let mut doc_num = clean_ctx.clone();
        doc_num["doc"] = json!(123);
        let (res_d, laws_d) = run_pack_hit_case(&dir, "ctx_doc_num", true, &doc_num);
        let err = res_d.expect_err("doc:123 must not hit as valid ctx envelope");
        assert!(err.contains("klaw-xml"), "expected sentinel klaw-xml spawn error, got {err}");
        assert!(laws_d.is_none());

        // 음성 3: context 필드 누락 → 히트 금지.
        let mut no_ctx = clean_ctx.clone();
        no_ctx.as_object_mut().unwrap().remove("context");
        let (res_m, _laws_m) = run_pack_hit_case(&dir, "ctx_missing", true, &no_ctx);
        let err = res_m.expect_err("context missing must not hit as valid ctx envelope");
        assert!(err.contains("klaw-xml"), "expected sentinel klaw-xml spawn error, got {err}");

        // 양성(raw): 정합 원시 골격은 히트한다.
        let clean_raw = ctx_test_law_json("", "090001", false, None, false);
        let (res_r, laws_r) = run_pack_hit_case(&dir, "raw_clean", false, &clean_raw);
        res_r.expect("clean raw Pack entry must hit without spawning klaw-xml");
        let laws_r = laws_r.expect("raw laws.jsonl must exist");
        assert_eq!(laws_r.as_object().unwrap().keys().next().map(String::as_str), Some("file"));

        // 음성 4(raw): doc 타입 오류(숫자) → 히트 금지.
        let mut raw_doc_num = clean_raw.clone();
        raw_doc_num["doc"] = json!(123);
        let (res_rd, _laws_rd) = run_pack_hit_case(&dir, "raw_doc_num", false, &raw_doc_num);
        let err = res_rd.expect_err("raw doc:123 must not hit as valid raw envelope");
        assert!(err.contains("klaw-xml"), "expected sentinel klaw-xml spawn error, got {err}");

        // 음성 5(raw): context 가 문자열 "false"(truthy) → 히트 금지.
        let mut raw_ctx_str = clean_raw.clone();
        raw_ctx_str["context"] = json!("false");
        let (res_rs, _laws_rs) = run_pack_hit_case(&dir, "raw_ctx_string_false", false, &raw_ctx_str);
        let err = res_rs.expect_err("raw context:\"false\" string must not hit as raw envelope");
        assert!(err.contains("klaw-xml"), "expected sentinel klaw-xml spawn error, got {err}");

        // 음성 6(raw): context 가 JSON true(문맥 표지) → 히트 금지.
        let mut raw_ctx_true = clean_raw.clone();
        raw_ctx_true["context"] = json!(true);
        let (res_rt, _laws_rt) = run_pack_hit_case(&dir, "raw_ctx_true", false, &raw_ctx_true);
        let err = res_rt.expect_err("raw context:true must not hit as raw envelope");
        assert!(err.contains("klaw-xml"), "expected sentinel klaw-xml spawn error, got {err}");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn inv10_917_read_capped_line_enforces_cap_and_strips_crlf() {
        use std::io::Cursor;
        let mut rd = BufReader::new(Cursor::new(b"ok\r\nsecond\n".to_vec()));
        assert_eq!(read_capped_line(&mut rd, 16).unwrap().as_deref(), Some("ok"));
        assert_eq!(read_capped_line(&mut rd, 16).unwrap().as_deref(), Some("second"));
        assert_eq!(read_capped_line(&mut rd, 16).unwrap(), None);
        let mut rd = BufReader::new(Cursor::new(vec![b'x'; 17]));
        assert!(read_capped_line(&mut rd, 16).is_err());
        let mut rd = BufReader::new(Cursor::new(b"\xff\n".to_vec()));
        assert!(read_capped_line(&mut rd, 16).is_err());
    }
}

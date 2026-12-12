//! 전체 빌드(`full`)와 부분 빌드(`slice`) (`ksem/kbuild.py` 포팅).

use rayon::prelude::*;
use regex::Regex;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::OnceLock;
use std::time::Instant;

use crate::json_fmt::{dumps_indent, write_json_indent};
use crate::pipeline::{collect_xml_files, normalize_ymd, parse_cache_ver, run_pipeline, AllOpts};
use crate::source_audit::{run_source_audit, SourceAuditOpts};

pub const CORPORA_LAW: [&str; 2] = ["law", "admrul"];
pub const CORPUS_ORDIN: &str = "ordin";
const SUFFIX_PARENTS: [(&str, &[&str]); 2] = [
    (" 시행규칙", &[" 시행령", ""]),
    (" 시행령", &[""]),
];

static STAGE_SEQ: AtomicUsize = AtomicUsize::new(0);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocMeta {
    pub name: String,
    pub kind: String,
    pub level: i64,
    pub file: PathBuf,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BaseArgs {
    pub date: String,
    pub detc: String,
}

#[derive(Clone, Debug)]
pub struct FullOpts {
    pub snap: PathBuf,
    pub out: PathBuf,
    pub jobs: usize,
    pub date: String,
    pub no_lean: bool,
    pub no_sem: bool,
    pub lake: bool,
    pub dry_run: bool,
    pub law_only: bool,
    pub detc: bool,
}

#[derive(Clone, Debug)]
pub struct SliceOpts {
    pub base: PathBuf,
    pub target: String,
    pub out: PathBuf,
    pub jobs: usize,
    pub date: String,
    pub no_lean: bool,
    pub no_sem: bool,
    pub lake: bool,
    pub dry_run: bool,
    pub down: bool,
}

fn strip_verbatim_prefix(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        let s = path.to_string_lossy();
        if let Some(rest) = s.strip_prefix(r"\\?\") {
            return PathBuf::from(rest);
        }
    }
    path
}

fn abs_path(path: &Path) -> Result<PathBuf, String> {
    if path.exists() {
        fs::canonicalize(path)
            .map(strip_verbatim_prefix)
            .map_err(|e| format!("{}: {e}", path.display()))
    } else if path.is_absolute() {
        Ok(path.to_path_buf())
    } else {
        let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
        Ok(cwd.join(path))
    }
}

fn snap_date_rx() -> &'static Regex {
    static RX: OnceLock<Regex> = OnceLock::new();
    RX.get_or_init(|| Regex::new(r"(\d{4})-?(\d{2})-?(\d{2})").unwrap())
}

pub fn corpus_dir(snap: &Path, name: &str) -> Option<PathBuf> {
    let body = snap.join(name).join("body");
    if body.is_dir() {
        return Some(body);
    }
    let dir = snap.join(name);
    if dir.is_dir() {
        Some(dir)
    } else {
        None
    }
}

pub fn snap_date(snap: &Path) -> String {
    let normalized: PathBuf = snap.components().collect();
    let base = normalized
        .file_name()
        .map(|s| s.to_string_lossy())
        .unwrap_or_default();
    if let Some(caps) = snap_date_rx().captures(&base) {
        format!(
            "{}{}{}",
            caps.get(1).map_or("", |m| m.as_str()),
            caps.get(2).map_or("", |m| m.as_str()),
            caps.get(3).map_or("", |m| m.as_str()),
        )
    } else {
        String::new()
    }
}

pub fn norm_name(s: &str) -> String {
    s.chars().filter(|&c| !klaw_xml::py::is_space(c)).collect()
}

pub fn name_parents(name: &str, by_name: &HashMap<String, Vec<String>>) -> Vec<String> {
    for &(suf, parents) in &SUFFIX_PARENTS {
        if let Some(base) = name.strip_suffix(suf) {
            let mut out = Vec::new();
            for p in parents {
                let key = norm_name(&format!("{base}{p}"));
                if let Some(ids) = by_name.get(&key) {
                    out.extend(ids.iter().cloned());
                }
            }
            return out;
        }
    }
    Vec::new()
}

pub fn upward_slice(
    targets: &[String],
    edges: &[(String, String)],
    meta: &HashMap<String, DocMeta>,
    down: bool,
) -> (HashSet<String>, HashSet<String>) {
    let mut out_e: HashMap<&str, HashSet<&str>> = HashMap::new();
    let mut in_e: HashMap<&str, HashSet<&str>> = HashMap::new();
    for (s, d) in edges {
        if s != d {
            out_e.entry(s.as_str()).or_default().insert(d.as_str());
            in_e.entry(d.as_str()).or_default().insert(s.as_str());
        }
    }
    let mut by_name: HashMap<String, Vec<String>> = HashMap::new();
    for (id, m) in meta {
        by_name
            .entry(norm_name(&m.name))
            .or_default()
            .push(id.clone());
    }
    let lv = |id: &str| -> i64 { meta.get(id).map_or(99, |m| m.level) };

    let mut seen: HashSet<String> = HashSet::new();
    let mut stack: Vec<String> = {
        let mut t: Vec<String> = targets.iter().cloned().collect();
        t.sort();
        t.dedup();
        t
    };

    while let Some(id) = stack.pop() {
        if !seen.insert(id.clone()) {
            continue;
        }
        let mut nxt: Vec<String> = Vec::new();
        if let Some(ds) = out_e.get(id.as_str()) {
            let cur_lv = lv(&id);
            for &d in ds {
                if meta.contains_key(d) && lv(d) <= cur_lv {
                    nxt.push(d.to_string());
                }
            }
        }
        if let Some(m) = meta.get(&id) {
            nxt.extend(name_parents(&m.name, &by_name));
        }
        nxt.sort();
        nxt.dedup();
        for n in nxt {
            if !seen.contains(&n) {
                stack.push(n);
            }
        }
    }

    for (id, m) in meta {
        if m.level == 0 {
            seen.insert(id.clone());
        }
    }
    if down {
        for t in targets {
            if let Some(srcs) = in_e.get(t.as_str()) {
                for &s in srcs {
                    if meta.contains_key(s) {
                        seen.insert(s.to_string());
                    }
                }
            }
        }
    }

    let mut ctx: HashSet<String> = HashSet::new();
    for id in &seen {
        if let Some(ds) = out_e.get(id.as_str()) {
            for &d in ds {
                if meta.contains_key(d) && !seen.contains(d) {
                    ctx.insert(d.to_string());
                }
            }
        }
    }
    (seen, ctx)
}

pub fn find_targets(spec: &str, meta: &HashMap<String, DocMeta>) -> Result<Vec<String>, String> {
    let mut by_name: HashMap<String, Vec<String>> = HashMap::new();
    for (id, m) in meta {
        by_name
            .entry(norm_name(&m.name))
            .or_default()
            .push(id.clone());
    }
    let mut ids = Vec::new();
    for t in spec.split(',').map(|s| s.trim()).filter(|s| !s.is_empty()) {
        if meta.contains_key(t) {
            ids.push(t.to_string());
            continue;
        }
        let mut hit = by_name.get(&norm_name(t)).cloned().unwrap_or_default();
        if hit.is_empty() {
            return Err(format!(
                "대상을 찾지 못함: {:?} (이름은 공백을 빼고 정확히 같아야 합니다. 법령ID 도 됩니다)",
                t
            ));
        }
        if hit.len() > 1 {
            hit.sort();
            return Err(format!(
                "이름이 같은 문서가 {}개: {:?} → 법령ID 로 고르세요: {}",
                hit.len(),
                t,
                hit.join(", ")
            ));
        }
        ids.push(hit.remove(0));
    }
    Ok(ids)
}

fn sha256_file_hex(path: &Path) -> Result<String, String> {
    let data = fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut h = Sha256::new();
    h.update(&data);
    Ok(format!("{:x}", h.finalize()))
}

fn load_rust_parse_meta_cache(base: &Path) -> HashMap<String, (String, String)> {
    let p = base.join("_parse_cache.rust.jsonl");
    let Ok(f) = File::open(&p) else {
        return HashMap::new();
    };
    let mut lines = BufReader::new(f).lines();
    let Some(Ok(first)) = lines.next() else {
        return HashMap::new();
    };
    let Ok(hdr) = serde_json::from_str::<Value>(&first) else {
        return HashMap::new();
    };
    if hdr.get("_ver").and_then(|v| v.as_str()) != Some(parse_cache_ver().as_str()) {
        return HashMap::new();
    }
    let mut out = HashMap::new();
    for line in lines.flatten() {
        if line.trim().is_empty() {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let Some(sha) = v.get("sha256").and_then(|x| x.as_str()) else {
            continue;
        };
        let name = v
            .get("name")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_string();
        let kind = v
            .get("skel")
            .and_then(|s| s.get("kind"))
            .or_else(|| v.get("full").and_then(|f| f.get("kind")))
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_string();
        if !name.is_empty() || !kind.is_empty() {
            out.insert(sha.to_string(), (name, kind));
        }
    }
    out
}

pub fn load_base(
    base: &Path,
) -> Result<(Vec<(String, String)>, HashMap<String, DocMeta>, BaseArgs), String> {
    let sp = base.join("state.json");
    if !sp.exists() {
        return Err(format!(
            "{} 이 없습니다. 먼저 full 로 전체 빌드를 돌리세요",
            sp.display()
        ));
    }
    let st_raw = fs::read_to_string(&sp).map_err(|e| format!("{}: {e}", sp.display()))?;
    let st: Value =
        serde_json::from_str(&st_raw).map_err(|e| format!("{}: {e}", sp.display()))?;

    let mut sha_to_id: HashMap<String, String> = HashMap::new();
    if let Some(obj) = st.get("sha256").and_then(|v| v.as_object()) {
        for (id, sha_v) in obj {
            if let Some(sha) = sha_v.as_str() {
                sha_to_id.insert(sha.to_string(), id.clone());
            }
        }
    }

    let sig: Vec<Value> = st
        .get("args_sig")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let sig_str = |idx: usize| -> String {
        sig.get(idx)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    };

    // fsha 순서를 유지해야 중복 ID 발생 시 klawc 와 동일하게 첫 번째 파일을 선택한다.
    let mut fsha_ordered: Vec<(String, String)> = Vec::new();
    if let Some(fobj) = st.get("files_sha256").and_then(|v| v.as_object()) {
        for (f, h) in fobj {
            if let Some(hs) = h.as_str() {
                fsha_ordered.push((f.clone(), hs.to_string()));
            }
        }
    }
    if fsha_ordered.is_empty() {
        let mut dirs: Vec<String> = Vec::new();
        for idx in [1usize, 3] {
            let s = sig_str(idx);
            for d in s.split(',').filter(|x| !x.is_empty()) {
                dirs.push(d.to_string());
            }
        }
        let files = collect_xml_files(&dirs);
        if files.is_empty() {
            return Err(format!(
                "{} 에 files_sha256 이 없고 원문 디렉터리도 찾지 못했습니다 ({:?})",
                sp.display(),
                dirs
            ));
        }
        println!(
            "[kbuild] 기준 빌드에 files_sha256 이 없어(해석 실패나 법령ID 중복) 원문 {}개의 해시를 다시 셉니다",
            files.len()
        );
        let hashed: Vec<Result<(String, String), String>> = files
            .into_par_iter()
            .map(|f| {
                let h = sha256_file_hex(Path::new(&f))?;
                Ok((f, h))
            })
            .collect();
        for item in hashed {
            fsha_ordered.push(item?);
        }
    }

    let mut id_file: Vec<(String, String, String)> = Vec::new();
    let mut seen_ids: HashSet<String> = HashSet::new();
    for (f, h) in &fsha_ordered {
        if let Some(id) = sha_to_id.get(h) {
            if seen_ids.insert(id.clone()) {
                id_file.push((id.clone(), f.clone(), h.clone()));
            }
        }
    }

    let cache_map = load_rust_parse_meta_cache(base);
    let parsed_meta: Vec<Result<(String, DocMeta), String>> = id_file
        .into_par_iter()
        .map(|(id, f, h)| {
            let (name, kind) = if let Some((n, k)) = cache_map.get(&h) {
                if !k.is_empty() || !n.is_empty() {
                    (n.clone(), k.clone())
                } else {
                    let law = klaw_xml::parse_law_xml(&f, true, None, false)?;
                    (law.name, law.kind)
                }
            } else {
                let law = klaw_xml::parse_law_xml(&f, true, None, false)?;
                (law.name, law.kind)
            };
            let level = klaw_rec::text::level_of(Some(&kind), Some(&name));
            Ok((
                id,
                DocMeta {
                    name,
                    kind,
                    level,
                    file: PathBuf::from(f),
                },
            ))
        })
        .collect();

    let mut meta: HashMap<String, DocMeta> = HashMap::new();
    for item in parsed_meta {
        let (id, dm) = item?;
        meta.insert(id, dm);
    }

    let base_args = BaseArgs {
        date: sig_str(4),
        detc: sig_str(6),
    };
    let mut edges: Vec<(String, String)> = Vec::new();
    if let Some(arr) = st.get("edges").and_then(|v| v.as_array()) {
        for e in arr {
            if let Some(pair) = e.as_array() {
                if pair.len() >= 2 {
                    if let (Some(a), Some(b)) = (pair[0].as_str(), pair[1].as_str()) {
                        edges.push((a.to_string(), b.to_string()));
                    }
                }
            }
        }
    }
    Ok((edges, meta, base_args))
}

pub fn local_iso_timestamp() -> String {
    #[cfg(unix)]
    {
        use std::time::{SystemTime, UNIX_EPOCH};
        let secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as libc::time_t)
            .unwrap_or(0);
        let mut tm: libc::tm = unsafe { std::mem::zeroed() };
        let ok = unsafe { !libc::localtime_r(&secs, &mut tm).is_null() };
        if !ok {
            return format!("1970-01-01T00:00:00+0000");
        }
        let offset_min = tm.tm_gmtoff / 60;
        let sign = if offset_min >= 0 { '+' } else { '-' };
        let abs = offset_min.abs();
        format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}{}{:02}{:02}",
            tm.tm_year + 1900,
            tm.tm_mon + 1,
            tm.tm_mday,
            tm.tm_hour,
            tm.tm_min,
            tm.tm_sec,
            sign,
            abs / 60,
            abs % 60
        )
    }
    #[cfg(windows)]
    {
        #[repr(C)]
        #[allow(non_snake_case)]
        struct SystemTimeWin {
            wYear: u16,
            wMonth: u16,
            wDayOfWeek: u16,
            wDay: u16,
            wHour: u16,
            wMinute: u16,
            wSecond: u16,
            wMilliseconds: u16,
        }
        #[repr(C)]
        #[allow(non_snake_case)]
        struct TimeZoneInfo {
            Bias: i32,
            StandardName: [u16; 32],
            StandardDate: SystemTimeWin,
            StandardBias: i32,
            DaylightName: [u16; 32],
            DaylightDate: SystemTimeWin,
            DaylightBias: i32,
        }
        #[link(name = "kernel32")]
        extern "system" {
            fn GetLocalTime(lpSystemTime: *mut SystemTimeWin);
            fn GetTimeZoneInformation(lpTimeZoneInformation: *mut TimeZoneInfo) -> u32;
        }
        let mut st: SystemTimeWin = unsafe { std::mem::zeroed() };
        let mut tzi: TimeZoneInfo = unsafe { std::mem::zeroed() };
        let tz_id = unsafe {
            GetLocalTime(&mut st);
            GetTimeZoneInformation(&mut tzi)
        };
        let extra = match tz_id {
            1 => tzi.StandardBias,
            2 => tzi.DaylightBias,
            _ => 0,
        };
        let offset_min = -(tzi.Bias + extra);
        let sign = if offset_min >= 0 { '+' } else { '-' };
        let abs = offset_min.abs();
        format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}{}{:02}{:02}",
            st.wYear,
            st.wMonth,
            st.wDay,
            st.wHour,
            st.wMinute,
            st.wSecond,
            sign,
            abs / 60,
            abs % 60
        )
    }
}

pub struct Run {
    out: PathBuf,
    _lock: File,
    status: Map<String, Value>,
    steps: Vec<Value>,
}

impl Run {
    pub fn new(out: &Path, mode: &str, info: Map<String, Value>) -> Result<Self, String> {
        fs::create_dir_all(out).map_err(|e| format!("{}: {e}", out.display()))?;
        let lock_path = out.join(".kbuild.lock");
        let lock_msg = || {
            format!(
                "{} 에서 다른 빌드가 돌고 있습니다(.kbuild.lock). 다른 --out 을 쓰거나 끝나기를 기다리세요",
                out.display()
            )
        };
        let lock = match OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .open(&lock_path)
        {
            Ok(f) => f,
            Err(e) => {
                if matches!(e.raw_os_error(), Some(32 | 33)) {
                    return Err(lock_msg());
                }
                return Err(format!("{}: {e}", lock_path.display()));
            }
        };
        match lock.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => return Err(lock_msg()),
            Err(TryLockError::Error(e)) => {
                if matches!(e.raw_os_error(), Some(32 | 33)) {
                    return Err(lock_msg());
                }
                return Err(format!("{}: {e}", lock_path.display()));
            }
        }
        let mut status = Map::new();
        status.insert("mode".into(), json!(mode));
        for (k, v) in info {
            status.insert(k, v);
        }
        status.insert("started".into(), json!(local_iso_timestamp()));
        status.insert("steps".into(), json!([]));
        status.insert("result".into(), json!("running"));
        let mut run = Self {
            out: out.to_path_buf(),
            _lock: lock,
            status,
            steps: Vec::new(),
        };
        run.save()?;
        Ok(run)
    }

    pub fn save(&mut self) -> Result<(), String> {
        self.status
            .insert("steps".into(), Value::Array(self.steps.clone()));
        let p = self.out.join("build_status.json");
        write_json_indent(&p, &Value::Object(self.status.clone()), 1, false)
    }

    pub fn step_inproc(
        &mut self,
        name: &str,
        cmd_display: Vec<String>,
        f: impl FnOnce() -> Result<(), String>,
    ) -> Result<(), String> {
        let t0 = Instant::now();
        println!("[kbuild] {}: {}", name, cmd_display.join(" "));
        let res = f();
        let secs = (t0.elapsed().as_secs_f64() * 10.0).round() / 10.0;
        let rc = if res.is_ok() { 0 } else { 1 };
        self.steps.push(json!({
            "name": name,
            "cmd": cmd_display,
            "rc": rc,
            "seconds": secs,
        }));
        self.save()?;
        if let Err(e) = res {
            let _ = self.finish(&format!("failed: {name} (rc {rc})"));
            return Err(e);
        }
        Ok(())
    }

    pub fn step_external(
        &mut self,
        name: &str,
        cmd: Vec<String>,
        cwd: Option<&Path>,
    ) -> Result<(), String> {
        if cmd.is_empty() {
            return Err("empty external command".to_string());
        }
        let t0 = Instant::now();
        println!("[kbuild] {}: {}", name, cmd.join(" "));
        let mut command = Command::new(&cmd[0]);
        command.args(&cmd[1..]);
        if let Some(d) = cwd {
            command.current_dir(d);
        }
        let status = command
            .status()
            .map_err(|e| format!("{}: {e}", cmd.join(" ")))?;
        let rc = status.code().unwrap_or(1);
        let secs = (t0.elapsed().as_secs_f64() * 10.0).round() / 10.0;
        self.steps.push(json!({
            "name": name,
            "cmd": cmd,
            "rc": rc,
            "seconds": secs,
        }));
        self.save()?;
        if rc != 0 {
            let _ = self.finish(&format!("failed: {name} (rc {rc})"));
            return Err(format!("{name} failed with exit code {rc}"));
        }
        Ok(())
    }

    pub fn finish(&mut self, result: &str) -> Result<(), String> {
        self.status.insert("result".into(), json!(result));
        self.status
            .insert("finished".into(), json!(local_iso_timestamp()));
        self.save()?;
        println!("[kbuild] {result}");
        Ok(())
    }
}

fn exe_label() -> String {
    std::env::current_exe()
        .map(|p| strip_verbatim_prefix(p).to_string_lossy().into_owned())
        .unwrap_or_else(|_| "klaw-pipeline".to_string())
}

fn format_klawc_cmd(
    raw: &[String],
    out: &Path,
    jobs: usize,
    no_lean: bool,
    no_sem: bool,
    context: &[String],
    extra: &[String],
) -> Vec<String> {
    let mut cmd = vec![
        exe_label(),
        "all".to_string(),
        "--raw".to_string(),
        raw.join(","),
        "--out".to_string(),
        out.to_string_lossy().into_owned(),
    ];
    if !context.is_empty() {
        cmd.push("--context".to_string());
        cmd.push(context.join(","));
    }
    if jobs > 0 {
        cmd.push("--jobs".to_string());
        cmd.push(jobs.to_string());
    }
    if no_lean {
        cmd.push("--no-lean".to_string());
    }
    if no_sem {
        cmd.push("--no-sem".to_string());
    }
    cmd.extend(extra.iter().cloned());
    cmd
}

fn lake_step(run: &mut Run, lean_dir: &Path) -> Result<(), String> {
    if lean_dir.is_dir() {
        let label = lean_dir
            .parent()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        run.step_external(
            &format!("lake build {label}"),
            vec!["lake".to_string(), "build".to_string()],
            Some(lean_dir),
        )?;
    }
    Ok(())
}

fn link_or_copy_file(src: &Path, dst: &Path) -> Result<(), String> {
    #[cfg(unix)]
    if std::os::unix::fs::symlink(src, dst).is_ok() {
        return Ok(());
    }
    #[cfg(windows)]
    if std::os::windows::fs::symlink_file(src, dst).is_ok() {
        return Ok(());
    }
    if fs::hard_link(src, dst).is_ok() {
        return Ok(());
    }
    fs::copy(src, dst)
        .map(|_| ())
        .map_err(|e| format!("copy {} -> {}: {e}", src.display(), dst.display()))
}

struct StageGuard(PathBuf);
impl Drop for StageGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub fn cmd_full(opts: FullOpts) -> Result<(), String> {
    let snap = abs_path(&opts.snap)?;
    let mut law_dirs: Vec<String> = Vec::new();
    for corp in CORPORA_LAW {
        if let Some(d) = corpus_dir(&snap, corp) {
            law_dirs.push(d.to_string_lossy().into_owned());
        }
    }
    if law_dirs.is_empty() {
        return Err(format!("{} 에 law/admrul 디렉터리가 없습니다", snap.display()));
    }
    let ordin = corpus_dir(&snap, CORPUS_ORDIN).map(|p| p.to_string_lossy().into_owned());
    let date = if !opts.date.is_empty() {
        normalize_ymd(&opts.date)?
    } else {
        snap_date(&snap)
    };
    let detc = if opts.detc {
        corpus_dir(&snap, "detc").map(|p| p.to_string_lossy().into_owned())
    } else {
        None
    };

    let mut source_types: Vec<String> = Vec::new();
    if let Ok(entries) = fs::read_dir(&snap) {
        for ent in entries.flatten() {
            let p = ent.path();
            if p.is_dir()
                && (p.join("catalog.jsonl").is_file()
                    || p.join("body").is_dir()
                    || p.join("list").is_dir())
            {
                if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
                    source_types.push(name.to_string());
                }
            }
        }
    }
    source_types.sort();

    let mut plan = Map::new();
    plan.insert("snap".into(), json!(snap.to_string_lossy()));
    plan.insert("date".into(), json!(date));
    plan.insert("law".into(), json!(law_dirs));
    plan.insert("ordin".into(), json!(ordin));
    plan.insert("detc".into(), json!(detc));
    plan.insert("source_types".into(), json!(source_types));

    if opts.dry_run {
        println!("{}", dumps_indent(&Value::Object(plan), 1));
        return Ok(());
    }

    let mut run = Run::new(&opts.out, "full", plan)?;
    let audit_jobs = if opts.jobs > 0 {
        opts.jobs
    } else {
        std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1)
    };
    let mut scopes = vec!["law+admrul".to_string()];
    if ordin.is_some() && !opts.law_only {
        scopes.push("ordin".to_string());
    }
    if detc.is_some() {
        scopes.push("detc".to_string());
    }
    let mut audit_cmd = vec![
        exe_label(),
        "source-audit".to_string(),
        "--snap".to_string(),
        snap.to_string_lossy().into_owned(),
        "--out".to_string(),
        opts.out.to_string_lossy().into_owned(),
        "--jobs".to_string(),
        audit_jobs.to_string(),
    ];
    for sc in &scopes {
        audit_cmd.push("--semantic-scope".to_string());
        audit_cmd.push(sc.clone());
    }
    let snap_c = snap.clone();
    let out_c = opts.out.clone();
    let scopes_c = scopes.clone();
    run.step_inproc("all-source-xml-audit", audit_cmd, move || {
        let rc = run_source_audit(&SourceAuditOpts {
            snap: snap_c,
            out: out_c,
            jobs: audit_jobs,
            semantic_scope: scopes_c,
        })?;
        if rc != 0 {
            return Err(format!("all-source-xml-audit failed with exit code {rc}"));
        }
        Ok(())
    })?;

    let mut extra_law = vec!["--incremental".to_string()];
    if !date.is_empty() {
        extra_law.push("--date".to_string());
        extra_law.push(date.clone());
    }
    if let Some(ref d) = detc {
        extra_law.push("--detc".to_string());
        extra_law.push(d.clone());
    }
    let law_out = opts.out.join("law");
    let law_cmd = format_klawc_cmd(
        &law_dirs,
        &law_out,
        opts.jobs,
        opts.no_lean,
        opts.no_sem,
        &[],
        &extra_law,
    );
    let law_opts = AllOpts {
        raw: law_dirs.clone(),
        raw_arg: law_dirs.join(","),
        out: law_out.clone(),
        no_lean: opts.no_lean,
        no_sem: opts.no_sem,
        jobs: opts.jobs,
        context: String::new(),
        incremental: true,
        part: None,
        part_raw: String::new(),
        detc: detc.clone().unwrap_or_default(),
        date: date.clone(),
    };
    run.step_inproc("law+admrul", law_cmd, move || run_pipeline(law_opts))?;

    if let Some(ref ord_dir) = ordin {
        if !opts.law_only {
            let mut extra_ord = vec!["--incremental".to_string()];
            if !date.is_empty() {
                extra_ord.push("--date".to_string());
                extra_ord.push(date.clone());
            }
            let ord_raw = vec![ord_dir.clone()];
            let ord_ctx = vec![law_dirs[0].clone()];
            let ord_out = opts.out.join("ordin");
            let ord_cmd = format_klawc_cmd(
                &ord_raw,
                &ord_out,
                opts.jobs,
                opts.no_lean,
                opts.no_sem,
                &ord_ctx,
                &extra_ord,
            );
            let ord_opts = AllOpts {
                raw: ord_raw,
                raw_arg: ord_dir.clone(),
                out: ord_out,
                no_lean: opts.no_lean,
                no_sem: opts.no_sem,
                jobs: opts.jobs,
                context: law_dirs[0].clone(),
                incremental: true,
                part: None,
                part_raw: String::new(),
                detc: String::new(),
                date: date.clone(),
            };
            run.step_inproc("ordin", ord_cmd, move || run_pipeline(ord_opts))?;
        }
    }

    if opts.lake && !opts.no_lean {
        lake_step(&mut run, &law_out.join("lean"))?;
        if ordin.is_some() && !opts.law_only {
            lake_step(&mut run, &opts.out.join("ordin").join("lean"))?;
        }
    }

    run.finish("ok")
}

pub fn cmd_slice(opts: SliceOpts) -> Result<(), String> {
    let (edges, meta, base_args) = load_base(&opts.base)?;
    let opt_date = normalize_ymd(&opts.date)?;
    let date = if !opt_date.is_empty() {
        opt_date.clone()
    } else {
        base_args.date.clone()
    };
    if !opt_date.is_empty() && !base_args.date.is_empty() && opt_date != base_args.date {
        println!(
            "[kbuild] 주의: --date {} 가 기준 빌드의 기준일 {} 와 다릅니다. 결과를 기준과 그대로 견줄 수 없습니다",
            opt_date, base_args.date
        );
    }
    let detc = base_args.detc;
    let targets = find_targets(&opts.target, &meta)?;
    let (sl, ctx) = upward_slice(&targets, &edges, &meta, opts.down);
    let mut rows: Vec<String> = sl.iter().cloned().collect();
    rows.sort_by(|a, b| {
        let ma = &meta[a];
        let mb = &meta[b];
        (ma.level, &ma.name, a).cmp(&(mb.level, &mb.name, b))
    });

    let slice_json: Vec<Value> = rows
        .iter()
        .map(|id| {
            let m = &meta[id];
            json!({"id": id, "name": m.name, "level": m.level})
        })
        .collect();
    let base_abs = abs_path(&opts.base)?;
    let mut plan = Map::new();
    plan.insert("base".into(), json!(base_abs.to_string_lossy()));
    plan.insert("target".into(), json!(opts.target));
    plan.insert("target_ids".into(), json!(targets));
    plan.insert("down".into(), json!(opts.down));
    plan.insert("slice".into(), Value::Array(slice_json.clone()));
    plan.insert("context_count".into(), json!(ctx.len()));
    plan.insert("date".into(), json!(date));
    plan.insert("detc".into(), json!(detc));

    let tnames: Vec<&str> = targets.iter().map(|t| meta[t].name.as_str()).collect();
    println!(
        "[kbuild] 대상 {} → 묶음 {}개, 문맥 {}개",
        tnames.join(", "),
        sl.len(),
        ctx.len()
    );
    for id in &rows {
        let m = &meta[id];
        println!("         L{} {} ({})", m.level, m.name, id);
    }
    if opts.dry_run {
        return Ok(());
    }

    fs::create_dir_all(&opts.out).map_err(|e| format!("{}: {e}", opts.out.display()))?;
    let mut run = Run::new(&opts.out, "slice", plan)?;
    let seq = STAGE_SEQ.fetch_add(1, Ordering::Relaxed);
    let stage = opts
        .out
        .join(format!("stage-{}-{seq}", std::process::id()));
    let _guard = StageGuard(stage.clone());
    let raw_d = stage.join("raw");
    let ctx_d = stage.join("ctx");

    for (dir, ids) in [(&raw_d, &sl), (&ctx_d, &ctx)] {
        fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let mut sorted: Vec<&String> = ids.iter().collect();
        sorted.sort();
        for (k, id) in sorted.into_iter().enumerate() {
            let src = abs_path(&meta[id].file)?;
            let base_name = src
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| format!("{id}.xml"));
            let dst = dir.join(format!("{k:06}_{base_name}"));
            link_or_copy_file(&src, &dst)?;
        }
    }

    let mut extra = Vec::new();
    if !date.is_empty() {
        extra.push("--date".to_string());
        extra.push(date.clone());
    }
    if !detc.is_empty() {
        extra.push("--detc".to_string());
        extra.push(detc.clone());
    }
    let raw_s = raw_d.to_string_lossy().into_owned();
    let ctx_s = if ctx.is_empty() {
        String::new()
    } else {
        ctx_d.to_string_lossy().into_owned()
    };
    let build_out = opts.out.join("build");
    let ctx_vec: Vec<String> = if ctx.is_empty() {
        vec![]
    } else {
        vec![ctx_s.clone()]
    };
    let cmd_disp = format_klawc_cmd(
        std::slice::from_ref(&raw_s),
        &build_out,
        opts.jobs,
        opts.no_lean,
        opts.no_sem,
        &ctx_vec,
        &extra,
    );
    let slice_all = AllOpts {
        raw: vec![raw_s.clone()],
        raw_arg: raw_s,
        out: build_out.clone(),
        no_lean: opts.no_lean,
        no_sem: opts.no_sem,
        jobs: opts.jobs,
        context: ctx_s,
        incremental: false,
        part: None,
        part_raw: String::new(),
        detc,
        date,
    };
    run.step_inproc("slice", cmd_disp, move || run_pipeline(slice_all))?;
    drop(_guard);

    if opts.lake && !opts.no_lean {
        lake_step(&mut run, &build_out.join("lean"))?;
    }

    run.finish("ok")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Self {
            let ns = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let p = std::env::temp_dir().join(format!(
                "klaw_kbuild_{tag}_{}_{ns}",
                std::process::id()
            ));
            fs::create_dir_all(&p).unwrap();
            Self(p)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn doc(name: &str, level: i64) -> DocMeta {
        DocMeta {
            name: name.to_string(),
            kind: String::new(),
            level,
            file: PathBuf::from(format!("{name}.xml")),
        }
    }

    #[test]
    fn upward_slice_and_targets_match_python() {
        let mut meta = HashMap::new();
        meta.insert("C".into(), doc("대한민국헌법", 0));
        meta.insert("L".into(), doc("갑법", 1));
        meta.insert("D".into(), doc("갑법 시행령", 2));
        meta.insert("R".into(), doc("갑법 시행규칙", 3));
        meta.insert("M".into(), doc("을법", 1));
        meta.insert("O".into(), doc("갑시 조례", 5));
        meta.insert("X".into(), doc("병법 시행령", 2));

        let edges = vec![
            ("R".into(), "M".into()),
            ("R".into(), "X".into()),
            ("M".into(), "X".into()),
            ("O".into(), "R".into()),
            ("L".into(), "D".into()),
        ];

        let (s, ctx) = upward_slice(&["R".into()], &edges, &meta, false);
        assert_eq!(
            s,
            HashSet::from(["R", "D", "L", "M", "X", "C"].map(String::from))
        );
        assert!(ctx.is_empty());

        let (s2, ctx2) = upward_slice(&["L".into()], &edges, &meta, false);
        assert_eq!(s2, HashSet::from(["L".into(), "C".into()]));
        assert_eq!(ctx2, HashSet::from(["D".into()]));

        let (s3, _) = upward_slice(&["R".into()], &edges, &meta, true);
        assert!(s3.contains("O"));

        let rev: Vec<_> = edges.iter().cloned().rev().collect();
        assert_eq!(
            upward_slice(&["R".into()], &edges, &meta, false),
            upward_slice(&["R".into()], &rev, &meta, false)
        );

        assert_eq!(find_targets("갑법시행령", &meta).unwrap(), vec!["D"]);
        assert_eq!(find_targets("L, M", &meta).unwrap(), vec!["L", "M"]);
        assert!(find_targets("없는법", &meta).is_err());

        let mut dup_meta = meta.clone();
        dup_meta.insert("L2".into(), doc("갑 법", 1));
        let err = find_targets("갑법", &dup_meta).unwrap_err();
        assert!(err.contains("법령ID"), "{err}");

        assert_eq!(snap_date(Path::new("/x/snap/2026-12-09")), "20261209");
        assert_eq!(snap_date(Path::new("/x/y")), "");
    }

    #[test]
    fn lock_contention_and_timestamp() {
        let ts = local_iso_timestamp();
        assert!(ts.len() == 24 && ts.contains('T'), "{ts}");

        let tmp = TempDir::new("lock");
        let run1 = Run::new(&tmp.0, "slice", Map::new()).unwrap();
        let err = Run::new(&tmp.0, "slice", Map::new())
            .err()
            .expect("second lock must fail");
        assert!(err.contains(".kbuild.lock"), "{err}");
        drop(run1);

        let mut run2 = Run::new(&tmp.0, "slice", Map::new()).unwrap();
        run2.finish("ok").unwrap();
        let status: Value =
            serde_json::from_str(&fs::read_to_string(tmp.0.join("build_status.json")).unwrap())
                .unwrap();
        assert_eq!(status["result"], "ok");
    }

    #[test]
    fn dry_run_full_does_not_create_out() {
        let tmp = TempDir::new("dry");
        let snap = tmp.0.join("snap-2026-12-09");
        fs::create_dir_all(snap.join("law").join("body")).unwrap();
        let out = tmp.0.join("never_created_out");
        cmd_full(FullOpts {
            snap,
            out: out.clone(),
            jobs: 1,
            date: String::new(),
            no_lean: true,
            no_sem: true,
            lake: false,
            dry_run: true,
            law_only: false,
            detc: false,
        })
        .unwrap();
        assert!(!out.exists());
    }
}

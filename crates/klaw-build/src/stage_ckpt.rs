//! `#1017` Chunk 2 + Post-`#1032` Hardening:
//! 하위 바이너리 `--cache-sig` 병렬 수집(5초 타임아웃·64 KiB 상한·`bin` 정체성 대조·무제한 스트리밍 해시 폴백),
//! 12-노드 `StageSigs` DAG(`--ordin-shard`·`--gpu` 반영 및 실제 서브해시 스키마 정합),
//! 배타 파일 잠금(`.manifest.lock`) 기반 `<cache>/stage_ckpt/manifest.json` 영속화,
//! 및 비공허(`INV-03`) 산출물 해시 검증 기반 0초 단계 스킵 게이트.

use klaw_pack::pyjson::indent1;
use crate::{
    create_new_file, e, env_flag, find_klaw_store_bin, has_core_lean_mods,
    hash_files_with_meta_guard, is_exec, read_json, sha256_file, slice, unique_tmp_path,
    write_bytes, Build, FileMetaGuard, LawMeta, BINS, R,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const CKPT_SCHEMA: u32 = 2;
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);
const PROBE_STDOUT_CAP_BYTES: usize = 64 * 1024;
const MANIFEST_LOCK_TIMEOUT: Duration = Duration::from_secs(30);
/// 매니페스트에 남기는 슬라이스 상한. slice key 가 날짜·출력·스토어·샤드·GPU 차원을 포함하므로
/// 상한이 없으면 장기 캐시에서 manifest.json 과 매 flush 의 load-merge-serialize 비용이 단조 증가한다.
/// 초과분은 마지막 flush 시각이 오래된 순서(LRU)로 축출한다. 축출된 슬라이스는 다음 빌드에서
/// 체크포인트 없이 재실행될 뿐 산출물 정확성에는 영향이 없다(과잉 무효화 방향).
const MAX_SLICES: usize = 64;
/// 축출·고아 블롭 디렉터리(`stage_ckpt/blobs/<slice_key>`) GC 유예 기간.
/// 매니페스트에 없는 블롭이라도 최근에 수정됐으면 다른 빌드가 쓰는 중일 수 있어 남기고,
/// 유예 기간이 지난 것만 flush 시 매니페스트 잠금 아래에서 지운다. 따라서 블롭 디스크 사용량은
/// `MAX_SLICES`개 슬라이스 + 유예 기간 안에 수정된 고아 디렉터리로 상한이 정해진다.
const BLOB_GC_GRACE_MS: u64 = 24 * 60 * 60 * 1000;
/// 미래 mtime 허용 오차(ms). 파일시스템 해상도 반올림·미세 클록 드리프트로 생긴
/// 수십 초 미래까지 「믿을 수 없는 시계」로 접으면 방금 만든 블롭이 먼저 GC 된다.
/// 이보다 먼 미래 mtime 은 시계가 앞으로 튄 순간의 값으로 보고 가장 오래된 것으로
/// 취급한다(캐시 버전 GC 와 같은 60초 기준, #929).
const BLOB_GC_FUTURE_SKEW_MS: u64 = 60 * 1000;

static NONCE_SEQ: AtomicU64 = AtomicU64::new(1);

/// 읽기 실패·순환 심링크·프로브 스레드 패닉 시 절대 이전 실행과 일치하지 않는 일회용 논스를 발급해
/// 침묵 캐시 히트(과소 무효화, `INV-03`)를 원천 차단한다 (`#1017` B5 / N1 / N2).
fn fresh_fail_closed_nonce(tag: &str) -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let pid = std::process::id();
    let seq = NONCE_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("fail_closed_nonce:{tag}:{pid}:{nanos}:{seq}")
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BinSigEntry {
    Semantic {
        bin: String,
        code_sem_hash: String,
        #[serde(default)]
        sub_hashes: BTreeMap<String, String>,
        #[serde(default)]
        data_hashes: BTreeMap<String, String>,
    },
    Fallback {
        path: String,
        len: u64,
        mtime: String,
        content_sha256: String,
    },
    Missing {
        path: String,
    },
}

impl BinSigEntry {
    pub fn full_digest(&self) -> String {
        match self {
            BinSigEntry::Semantic {
                bin,
                code_sem_hash,
                sub_hashes,
                data_hashes,
            } => {
                let mut parts: Vec<String> = vec![
                    "sem_v1".into(),
                    bin.clone(),
                    code_sem_hash.clone(),
                    format!("subs:{}", sub_hashes.len()),
                ];
                for (k, v) in sub_hashes {
                    parts.push(format!("s:{k}={v}"));
                }
                parts.push(format!("data:{}", data_hashes.len()));
                for (k, v) in data_hashes {
                    parts.push(format!("d:{k}={v}"));
                }
                let refs: Vec<&str> = parts.iter().map(String::as_str).collect();
                sha256_strs(&refs)
            }
            BinSigEntry::Fallback {
                path,
                len,
                mtime,
                content_sha256,
            } => sha256_strs(&["fb_v2", path, &len.to_string(), mtime, content_sha256]),
            BinSigEntry::Missing { path } => sha256_strs(&["missing_v1", path]),
        }
    }

    pub fn sub_or_full(&self, sub_key: &str) -> String {
        if let BinSigEntry::Semantic {
            bin,
            sub_hashes,
            data_hashes,
            ..
        } = self
        {
            if let Some(sv) = sub_hashes.get(sub_key) {
                let mut parts = vec![
                    "sub_v1".to_string(),
                    bin.clone(),
                    sub_key.to_string(),
                    sv.clone(),
                ];
                for (k, v) in data_hashes {
                    parts.push(format!("d:{k}={v}"));
                }
                let refs: Vec<&str> = parts.iter().map(String::as_str).collect();
                return sha256_strs(&refs);
            }
        }
        self.full_digest()
    }

    pub fn multi_subs_or_full(&self, sub_keys: &[&str]) -> String {
        if let BinSigEntry::Semantic {
            bin,
            sub_hashes,
            data_hashes,
            ..
        } = self
        {
            if sub_keys.iter().all(|k| sub_hashes.contains_key(*k)) {
                let mut parts = vec!["msub_v1".to_string(), bin.clone()];
                for &k in sub_keys {
                    parts.push(format!("s:{k}={}", &sub_hashes[k]));
                }
                for (k, v) in data_hashes {
                    parts.push(format!("d:{k}={v}"));
                }
                let refs: Vec<&str> = parts.iter().map(String::as_str).collect();
                return sha256_strs(&refs);
            }
        }
        self.full_digest()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BinSigMap {
    pub entries: BTreeMap<String, BinSigEntry>,
}

impl BinSigMap {
    pub fn full_digest(&self, name: &str) -> String {
        match self.entries.get(name) {
            Some(e) => e.full_digest(),
            None => sha256_strs(&["absent_v1", name]),
        }
    }

    pub fn opt_digest(&self, name: &str) -> String {
        match self.entries.get(name) {
            Some(BinSigEntry::Missing { .. }) | None => "opt_absent".to_string(),
            Some(e) => e.full_digest(),
        }
    }

    pub fn sub_or_full(&self, name: &str, sub_key: &str) -> String {
        match self.entries.get(name) {
            Some(e) => e.sub_or_full(sub_key),
            None => sha256_strs(&["absent_v1", name, sub_key]),
        }
    }

    pub fn multi_subs_or_full(&self, name: &str, sub_keys: &[&str]) -> String {
        match self.entries.get(name) {
            Some(e) => e.multi_subs_or_full(sub_keys),
            None => sha256_strs(&["absent_v1", name]),
        }
    }

    #[allow(dead_code)]
    pub fn has_semantic(&self, name: &str) -> bool {
        matches!(self.entries.get(name), Some(BinSigEntry::Semantic { .. }))
    }

    /// `Semantic` 뿐 아니라 `--cache-sig` 미지원 `Fallback` 바이너리도 실존 시 `true` 를 반환해
    /// `parse_cache_ver`/`sem_version`/`rec_ver`/`knp_hash` 버전에 폴백 바이트 다이제스트를 반영한다 (`#1017` B4).
    pub fn is_present(&self, name: &str) -> bool {
        matches!(
            self.entries.get(name),
            Some(BinSigEntry::Semantic { .. } | BinSigEntry::Fallback { .. })
        )
    }
}

pub fn sha256_strs(parts: &[&str]) -> String {
    let mut h = Sha256::new();
    h.update((parts.len() as u64).to_le_bytes());
    for p in parts {
        h.update((p.len() as u64).to_le_bytes());
        h.update(p.as_bytes());
    }
    hex_lower(&h.finalize())
}

fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

pub fn find_optional_bin(rust_root: &Path, crate_dir: &str, bin_name: &str) -> Option<PathBuf> {
    let exe_name = format!("{bin_name}{}", std::env::consts::EXE_SUFFIX);
    for cand in [
        rust_root
            .join(crate_dir)
            .join("target")
            .join("release")
            .join(&exe_name),
        rust_root.join("target").join("release").join(&exe_name),
        rust_root
            .join(crate_dir)
            .join("target")
            .join("debug")
            .join(&exe_name),
        rust_root.join("target").join("debug").join(&exe_name),
    ] {
        if is_exec(&cand) {
            return Some(cand);
        }
    }
    None
}

fn is_valid_sig_token(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && s.bytes()
            .all(|b| b.is_ascii_graphic() && !matches!(b, b'"' | b'\\' | b'\0'))
}

pub(crate) fn parse_cache_sig_stdout(stdout: &[u8], expected_bin: &str) -> Option<BinSigEntry> {
    if stdout.len() > PROBE_STDOUT_CAP_BYTES {
        return None;
    }
    let v: Value = serde_json::from_slice(stdout).ok()?;
    let obj = v.as_object()?;
    if obj.get("schema").and_then(Value::as_u64) != Some(1) {
        return None;
    }
    let bin = obj.get("bin").and_then(Value::as_str)?.trim();
    if bin != expected_bin || !is_valid_sig_token(bin) {
        return None;
    }
    let code_sem_hash = obj
        .get("code_sem_hash")
        .and_then(Value::as_str)?
        .trim()
        .to_string();
    if !is_valid_sig_token(&code_sem_hash) {
        return None;
    }
    let mut sub_hashes = BTreeMap::new();
    if let Some(subs) = obj.get("sub_hashes") {
        let sm = subs.as_object()?;
        if sm.len() > 64 {
            return None;
        }
        for (k, val) in sm {
            let s = val.as_str()?.trim().to_string();
            if !is_valid_sig_token(k) || !is_valid_sig_token(&s) {
                return None;
            }
            sub_hashes.insert(k.clone(), s);
        }
    }
    let mut data_hashes = BTreeMap::new();
    if let Some(dh) = obj.get("data_hashes") {
        let dm = dh.as_object()?;
        if dm.len() > 64 {
            return None;
        }
        for (k, val) in dm {
            let s = val.as_str()?.trim().to_string();
            if !is_valid_sig_token(k) || !is_valid_sig_token(&s) {
                return None;
            }
            data_hashes.insert(k.clone(), s);
        }
    }
    Some(BinSigEntry::Semantic {
        bin: bin.to_string(),
        code_sem_hash,
        sub_hashes,
        data_hashes,
    })
}

fn has_executable_magic(p: &Path, len: u64) -> bool {
    if len < 4 || !is_exec(p) {
        return false;
    }
    let Ok(mut f) = fs::File::open(p) else {
        return false;
    };
    let mut hdr = [0u8; 4];
    if f.read(&mut hdr).unwrap_or(0) < 2 {
        return false;
    }
    hdr == [0x7f, b'E', b'L', b'F']
        || (hdr[0] == b'M' && hdr[1] == b'Z')
        || (hdr[0] == b'#' && hdr[1] == b'!')
        || matches!(
            u32::from_be_bytes(hdr),
            0xFEEDFACE | 0xFEEDFACF | 0xCEFAEDFE | 0xCFFAEDFE | 0xCAFEBABE
        )
}

fn run_cache_sig_bounded(p: &Path, expected_bin: &str, timeout: Duration) -> Option<BinSigEntry> {
    let mut child = Command::new(p)
        .arg("--cache-sig")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let stdout = child.stdout.take()?;
    // 리더 결과를 채널로 받아 기한이 있게 기다린다. 자식이 종료해도 손자 프로세스가 stdout
    // 파이프를 물고 있으면 리더 스레드는 EOF를 보지 못하므로, join 을 무기한 기다리지 않는다.
    let (tx, rx) = std::sync::mpsc::channel::<Vec<u8>>();
    let _reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stdout
            .take((PROBE_STDOUT_CAP_BYTES + 1) as u64)
            .read_to_end(&mut buf);
        let _ = tx.send(buf);
    });
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Some(st),
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    eprintln!(
                        "[주의] {expected_bin} --cache-sig 시간 초과 ({:.1}s, {}) — 바이트 해시 폴백으로 전환합니다",
                        timeout.as_secs_f64(),
                        p.display()
                    );
                    return None;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }?;
    let remaining = deadline.saturating_duration_since(Instant::now());
    let out_bytes = match rx.recv_timeout(remaining.max(Duration::from_millis(1))) {
        Ok(buf) => buf,
        Err(_) => {
            eprintln!(
                "[주의] {expected_bin} --cache-sig stdout 리더가 기한 안에 끝나지 않았습니다 (손자 프로세스가 파이프를 쥐고 있을 수 있음, {}) — 바이트 해시 폴백으로 전환합니다",
                p.display()
            );
            return None;
        }
    };
    if !status.success() || out_bytes.len() > PROBE_STDOUT_CAP_BYTES {
        return None;
    }
    parse_cache_sig_stdout(&out_bytes, expected_bin)
}

pub(crate) fn probe_one_bin_with_timeout(
    expected_bin: &str,
    path_str: &str,
    timeout: Duration,
) -> BinSigEntry {
    if path_str.is_empty() {
        return BinSigEntry::Missing {
            path: String::new(),
        };
    }
    let p = Path::new(path_str);
    let Ok(md) = fs::metadata(p) else {
        return BinSigEntry::Missing {
            path: path_str.to_string(),
        };
    };
    if !md.is_file() {
        return BinSigEntry::Missing {
            path: path_str.to_string(),
        };
    }
    if has_executable_magic(p, md.len()) {
        if let Some(sem) = run_cache_sig_bounded(p, expected_bin, timeout) {
            return sem;
        }
    }
    let len = md.len();
    let mtime = md.modified().ok().map(crate::fmt_mtime).unwrap_or_default();
    // 64 MiB 상한 없이 전 파일 크기에 대해 스트리밍 SHA-256 을 계산하며,
    // 읽기 실패 시 빈 문자열("") 대신 일회용 논스를 넣어 오탐 캐시 재사용을 막는다 (#1017 B5 / N1).
    let content_sha256 = match sha256_file(path_str) {
        Ok(sha) => sha,
        Err(err) => {
            eprintln!(
                "[주의] {expected_bin} 바이너리 바이트 해시 계산 실패 ({path_str}): {err} — 일회용 논스로 캐시 재사용을 차단합니다"
            );
            fresh_fail_closed_nonce("bin_hash_err")
        }
    };
    BinSigEntry::Fallback {
        path: path_str.to_string(),
        len,
        mtime,
        content_sha256,
    }
}

fn probe_one_bin(expected_bin: &str, path_str: &str) -> BinSigEntry {
    probe_one_bin_with_timeout(expected_bin, path_str, PROBE_TIMEOUT)
}

/// 전 하위 바이너리의 `--cache-sig` 를 병렬 수집한다 (`std::thread::scope`).
pub fn collect_bin_cache_sigs(bins: &HashMap<&'static str, String>, rust_root: &Path) -> BinSigMap {
    let mut targets: Vec<(String, String)> = Vec::with_capacity(11);
    for &(_crate_name, exe) in &BINS {
        let p = bins.get(exe).cloned().unwrap_or_default();
        targets.push((exe.to_string(), p));
    }
    let knp_path = bins
        .get("klaw-knp")
        .cloned()
        .or_else(|| {
            find_optional_bin(rust_root, "klaw-knp", "klaw-knp")
                .map(|p| p.to_string_lossy().into_owned())
        })
        .unwrap_or_default();
    targets.push(("klaw-knp".to_string(), knp_path));

    let store_path = bins
        .get("klaw-store")
        .cloned()
        .or_else(|| find_klaw_store_bin(rust_root).map(|p| p.to_string_lossy().into_owned()))
        .unwrap_or_default();
    targets.push(("klaw-store".to_string(), store_path));

    let results: Vec<(String, BinSigEntry)> = std::thread::scope(|sc| {
        let handles: Vec<_> = targets
            .iter()
            .map(|(name, path)| {
                let n = name.clone();
                let p = path.clone();
                let h = sc.spawn(move || probe_one_bin(&n, &p));
                (name.clone(), path.clone(), h)
            })
            .collect();
        handles
            .into_iter()
            .map(|(name, path, h)| match h.join() {
                Ok(ent) => (name, ent),
                Err(_) => {
                    eprintln!(
                        "[주의] {name} --cache-sig 프로브 스레드 패닉 ({path}) — 일회용 논스로 캐시 재사용을 차단합니다"
                    );
                    (
                        name,
                        BinSigEntry::Fallback {
                            path,
                            len: 0,
                            mtime: String::new(),
                            content_sha256: fresh_fail_closed_nonce("probe_panic"),
                        },
                    )
                }
            })
            .collect()
    });

    let mut entries = BTreeMap::new();
    for (name, ent) in results {
        entries.insert(name, ent);
    }
    BinSigMap { entries }
}

pub fn hash_lean_kernel_tree(lean_src: &str) -> String {
    if lean_src.is_empty() {
        // 경로 부재·미지정 표시는 args_sig 결정론 계약(`issue_865`)상 고정 문자열을 유지한다.
        // 이 구성에서는 emit 가 실제로 실패해 체크포인트가 남지 않으므로 캐시 재사용이 성립하지 않는다.
        return "no_kernel_path".to_string();
    }
    let root = Path::new(lean_src);
    if !root.is_dir() {
        return format!("missing_kernel:{lean_src}");
    }
    let mut files = Vec::new();
    let mut ancestors = BTreeSet::new();
    let mut had_err = false;
    collect_regular_files_checked(root, root, &mut ancestors, &mut files, &mut had_err);
    if had_err {
        let nonce = fresh_fail_closed_nonce("lean_kernel_walk_err");
        eprintln!(
            "[주의] Lean 커널 트리 탐색 중 읽기 불가/심볼릭 링크 순환 감지 ({lean_src}) — 일회용 논스로 캐시 재사용을 차단합니다"
        );
        return nonce;
    }
    if files.is_empty() {
        eprintln!(
            "[주의] Lean 커널 트리에 파일이 없습니다 ({lean_src}) — 일회용 논스로 캐시 재사용을 차단합니다"
        );
        return fresh_fail_closed_nonce("lean_kernel_empty");
    }
    files.sort();
    let mut h = Sha256::new();
    h.update(b"lean_kernel_v2\0");
    h.update((files.len() as u64).to_le_bytes());
    for rel in files {
        let full = root.join(&rel);
        let rel_norm = rel.to_string_lossy().replace('\\', "/");
        h.update((rel_norm.len() as u64).to_le_bytes());
        h.update(rel_norm.as_bytes());
        match sha256_file(&full.to_string_lossy()) {
            Ok(sha) => {
                h.update(sha.as_bytes());
            }
            Err(err) => {
                let nonce = fresh_fail_closed_nonce("lean_kernel_read_err");
                eprintln!(
                    "[주의] Lean 커널 파일 해시 실패 ({}): {err} — 일회용 논스로 캐시 재사용을 차단합니다",
                    full.display()
                );
                return nonce;
            }
        }
    }
    hex_lower(&h.finalize())
}

fn collect_regular_files_checked(
    base: &Path,
    dir: &Path,
    ancestors: &mut BTreeSet<PathBuf>,
    out: &mut Vec<PathBuf>,
    had_err: &mut bool,
) {
    collect_regular_files_checked_ex(base, dir, ancestors, out, had_err, false)
}

/// `skip_dot_lake` 이면 `.lake` 디렉터리(영속 캐시 심링크 포함)를 순회하지 않는다.
/// Lean 소스 트리 총계·계수는 빌드 산출물 캐시(`.lake` 너머 `.olean`·패키지 소스)와
/// 무관해야 하며, 캐시 크기에 비례하는 순회나 깨진 심링크로 스킵이 꺼지면 안 된다.
fn collect_regular_files_checked_ex(
    base: &Path,
    dir: &Path,
    ancestors: &mut BTreeSet<PathBuf>,
    out: &mut Vec<PathBuf>,
    had_err: &mut bool,
    skip_dot_lake: bool,
) {
    let Ok(canon) = fs::canonicalize(dir) else {
        *had_err = true;
        return;
    };
    if !ancestors.insert(canon.clone()) {
        *had_err = true;
        return;
    }
    let Ok(rd) = fs::read_dir(dir) else {
        *had_err = true;
        ancestors.remove(&canon);
        return;
    };
    let mut entries: Vec<PathBuf> = Vec::new();
    for ent in rd {
        match ent {
            Ok(e) => entries.push(e.path()),
            Err(_) => {
                *had_err = true;
                ancestors.remove(&canon);
                return;
            }
        }
    }
    entries.sort();
    for p in entries {
        if skip_dot_lake && p.file_name().and_then(|n| n.to_str()) == Some(".lake") {
            continue;
        }
        let Ok(sym_md) = fs::symlink_metadata(&p) else {
            *had_err = true;
            continue;
        };
        let md = if sym_md.file_type().is_symlink() {
            match fs::metadata(&p) {
                Ok(m) => m,
                Err(_) => {
                    *had_err = true;
                    continue;
                }
            }
        } else {
            sym_md
        };
        if md.is_dir() {
            collect_regular_files_checked_ex(base, &p, ancestors, out, had_err, skip_dot_lake);
        } else if md.is_file() {
            match p.strip_prefix(base) {
                Ok(rel) => out.push(rel.to_path_buf()),
                Err(_) => *had_err = true,
            }
        } else {
            *had_err = true;
        }
    }
    ancestors.remove(&canon);
}

/// 12-노드 단계별 서명 DAG (`#1017` 2절/4절).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StageSigs {
    pub parse_raw: String,
    pub parse_ctx: String,
    pub laws_set: String,
    pub resolve: String,
    pub check: String,
    pub emit_laws: String,
    pub tables: String,
    pub sem: String,
    pub rec: String,
    pub norm: String,
    pub lake: String,
    pub store: String,
}

pub struct StageSigInputs<'a> {
    pub parse_cache_ver_base: &'a str,
    pub parse_ctx_ver_base: &'a str,
    pub build_src_hash: &'a str,
    pub raw: &'a str,
    pub part: &'a str,
    pub context: &'a str,
    pub date: &'a str,
    pub eff_date: &'a str,
    pub detc: &'a str,
    pub prec: &'a str,
    pub trty: &'a str,
    pub has_trty: bool,
    pub no_lean: bool,
    pub no_sem: bool,
    pub np_layer: Option<bool>,
    pub latest_mst: bool,
    pub doc: &'a str,
    pub ordin_shard: Option<&'a str>,
    pub gpu_mode: &'a str,
    pub python: &'a str,
    pub ksem: &'a str,
    pub parse_cache: &'a str,
    pub parse_cache_readonly: bool,
    pub files_sha: &'a str,
    pub cache_dir: &'a str,
    pub ord_deleg_sig: &'a str,
    pub knp_hash: &'a str,
    pub kiwi_args_json: &'a str,
    pub kb_salt_hex: &'a str,
    pub lean_src: &'a str,
    pub lean_toolchain: &'a str,
    pub group_schema: &'a str,
    pub store_dir: Option<&'a str>,
    pub bin_sigs: &'a BinSigMap,
}

pub const TABLES_STAGE_SUB_KEYS: [&str; 9] = [
    "ktax", "kequiv", "kmirror", "kdeleg", "ksurch", "klimit", "kamend", "kquorum", "khours",
];

impl StageSigs {
    pub fn compute(inp: &StageSigInputs<'_>) -> Self {
        let parse_raw = sha256_strs(&[
            "sig.parse_raw.v2",
            inp.parse_cache_ver_base,
            &inp.bin_sigs.full_digest("klaw-xml"),
        ]);
        let parse_ctx = sha256_strs(&["sig.parse_ctx.v2", &parse_raw, inp.parse_ctx_ver_base]);
        let laws_set = sha256_strs(&[
            "sig.laws_set.v2",
            &parse_raw,
            &parse_ctx,
            inp.build_src_hash,
            inp.raw,
            inp.part,
            inp.context,
            inp.date,
            inp.eff_date,
            if inp.latest_mst {
                "latest_mst:1"
            } else {
                "latest_mst:0"
            },
            inp.doc,
            inp.ordin_shard.unwrap_or(""),
            inp.parse_cache,
            if inp.parse_cache_readonly {
                "ro:1"
            } else {
                "ro:0"
            },
            inp.files_sha,
            inp.cache_dir,
        ]);
        let resolve = sha256_strs(&[
            "sig.resolve.v2",
            &laws_set,
            &inp.bin_sigs.full_digest("klaw-resolve"),
        ]);
        // 실제 `klaw-tables --cache-sig` 서브해시 키(`"ktrty"`)와 정합 (#1017 B3).
        let trty_bin_sig = if inp.has_trty {
            inp.bin_sigs.sub_or_full("klaw-tables", "ktrty")
        } else {
            "no_trty".to_string()
        };
        let check = sha256_strs(&[
            "sig.check.v2",
            &resolve,
            inp.detc,
            inp.prec,
            if inp.has_trty { inp.trty } else { "" },
            inp.date,
            inp.eff_date,
            &inp.bin_sigs.full_digest("klaw-check"),
            &trty_bin_sig,
        ]);
        let emit_laws = if inp.no_lean {
            "disabled:no_lean".to_string()
        } else {
            let kernel_h = hash_lean_kernel_tree(inp.lean_src);
            sha256_strs(&[
                "sig.emit_laws.v2",
                &check,
                &kernel_h,
                inp.gpu_mode,
                &inp.bin_sigs.sub_or_full("klaw-emit", "laws_refs"),
            ])
        };
        // 실제 `klaw-tables --cache-sig`(`ktax..khours`) 및 `klaw-num --cache-sig`(`caps` 는 코어 `full_digest`) 정합 (#1017 B3).
        let tables_subs = inp
            .bin_sigs
            .multi_subs_or_full("klaw-tables", &TABLES_STAGE_SUB_KEYS);
        let tables = sha256_strs(&[
            "sig.tables.v2",
            &laws_set,
            inp.date,
            inp.eff_date,
            if inp.no_lean { "no_lean" } else { "lean" },
            &tables_subs,
            &inp.bin_sigs.full_digest("klaw-num"),
        ]);
        let np_str = match inp.np_layer {
            None => "null",
            Some(true) => "true",
            Some(false) => "false",
        };
        let sem = if inp.no_sem {
            "disabled:no_sem".to_string()
        } else {
            sha256_strs(&[
                "sig.sem.v2",
                &check,
                inp.ord_deleg_sig,
                np_str,
                inp.gpu_mode,
                inp.knp_hash,
                inp.kiwi_args_json,
                inp.kb_salt_hex,
                inp.python,
                inp.ksem,
                &inp.bin_sigs.full_digest("klaw-sem"),
                &inp.bin_sigs.opt_digest("klaw-knp"),
            ])
        };
        let rec = if inp.no_sem {
            "disabled:no_sem".to_string()
        } else {
            sha256_strs(&[
                "sig.rec.v2",
                &sem,
                &inp.bin_sigs.full_digest("klaw-rec"),
                &inp.bin_sigs.sub_or_full("klaw-sem", "rec"),
            ])
        };
        let emit_chk_sig = if inp.no_lean {
            "no_lean".to_string()
        } else {
            inp.bin_sigs.sub_or_full("klaw-emit", "checks_shards")
        };
        let norm = if inp.no_sem {
            "disabled:no_sem".to_string()
        } else {
            sha256_strs(&[
                "sig.norm.v2",
                &sem,
                &rec,
                &emit_laws,
                &tables,
                if inp.no_lean { "no_lean" } else { "lean" },
                inp.gpu_mode,
                inp.group_schema,
                &inp.bin_sigs.full_digest("klaw-norm"),
                &inp.bin_sigs.sub_or_full("klaw-num", "fines"),
                &emit_chk_sig,
            ])
        };
        let lake = if inp.no_lean {
            "disabled:no_lean".to_string()
        } else {
            sha256_strs(&[
                "sig.lake.v2",
                &emit_laws,
                &tables,
                &norm,
                inp.lean_toolchain,
                &emit_chk_sig,
            ])
        };
        let store_bin_sig = if inp.store_dir.is_some() {
            inp.bin_sigs.opt_digest("klaw-store")
        } else {
            "no_store".to_string()
        };
        let store = sha256_strs(&[
            "sig.store.v2",
            &check,
            &tables,
            &norm,
            &lake,
            inp.store_dir.unwrap_or(""),
            inp.eff_date,
            inp.gpu_mode,
            &store_bin_sig,
        ]);
        StageSigs {
            parse_raw,
            parse_ctx,
            laws_set,
            resolve,
            check,
            emit_laws,
            tables,
            sem,
            rec,
            norm,
            lake,
            store,
        }
    }

    pub fn append_to_args_sig(&self, sig_v: &mut Vec<Value>) {
        for (k, v) in [
            ("parse_raw", &self.parse_raw),
            ("parse_ctx", &self.parse_ctx),
            ("laws_set", &self.laws_set),
            ("resolve", &self.resolve),
            ("check", &self.check),
            ("emit_laws", &self.emit_laws),
            ("tables", &self.tables),
            ("sem", &self.sem),
            ("rec", &self.rec),
            ("norm", &self.norm),
            ("lake", &self.lake),
            ("store", &self.store),
        ] {
            sig_v.push(Value::String(format!("stage_sig:{k}:{v}")));
        }
    }

    pub fn sig_for_stage(&self, stage: &str) -> Option<String> {
        match stage {
            "parse" => Some(self.laws_set.clone()),
            "resolve" => Some(self.resolve.clone()),
            "incremental" => Some(self.resolve.clone()),
            "check" => Some(self.check.clone()),
            "emit" => Some(self.emit_laws.clone()),
            "tables" => Some(self.tables.clone()),
            "sem" => Some(sha256_strs(&["sig.sem_plus_rec.v1", &self.sem, &self.rec])),
            "norm_checks" => Some(self.norm.clone()),
            "shards" => Some(self.lake.clone()),
            "state" => Some(self.store.clone()),
            _ => None,
        }
    }
}

pub fn hex_encode_bytes(bytes: &[u8]) -> String {
    hex_lower(bytes)
}

// ───────────────────────────────────────────────────────── 체크포인트 매니페스트 스키마

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct CkptManifest {
    schema: u32,
    #[serde(default)]
    slices: BTreeMap<String, SliceCkpt>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct SliceCkpt {
    /// 마지막 flush 시각(unix ms). MAX_SLICES LRU 축출 기준이며, 구 매니페스트에는 없어 0으로 읽힌다.
    /// 매니페스트는 캐시 메타데이터라 입력 파일 mtime/ino 가드와 마찬가지로 시각을 담아도
    /// 파이프라인 산출물 결정론(INV-06)에는 닿지 않는다.
    #[serde(default)]
    last_flush_unix_ms: u64,
    #[serde(default)]
    input_files_sha256: BTreeMap<String, String>,
    #[serde(default)]
    input_files_meta: BTreeMap<String, FileMetaGuardSerial>,
    #[serde(default)]
    stages: BTreeMap<String, StageRecord>,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
struct FileMetaGuardSerial {
    size: u64,
    mtime_ns: u64,
    #[serde(default)]
    ctime_ns: u64,
    #[serde(default)]
    ino: u64,
    #[serde(default)]
    dev: u64,
}

impl From<FileMetaGuard> for FileMetaGuardSerial {
    fn from(g: FileMetaGuard) -> Self {
        Self {
            size: g.size,
            mtime_ns: g.mtime_ns,
            ctime_ns: g.ctime_ns,
            ino: g.ino,
            dev: g.dev,
        }
    }
}

impl From<FileMetaGuardSerial> for FileMetaGuard {
    fn from(g: FileMetaGuardSerial) -> Self {
        Self {
            size: g.size,
            mtime_ns: g.mtime_ns,
            ctime_ns: g.ctime_ns,
            ino: g.ino,
            dev: g.dev,
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct StageRecord {
    sig: String,
    #[serde(default)]
    blobs: BTreeMap<String, String>,
    #[serde(default)]
    outputs: BTreeMap<String, String>,
    #[serde(default)]
    store_outputs: BTreeMap<String, String>,
    #[serde(default)]
    store_file_count: Option<usize>,
    #[serde(default)]
    absent_outputs: Vec<String>,
    #[serde(default)]
    dir_counts: BTreeMap<String, usize>,
    #[serde(default)]
    meta: Value,
}

impl StageRecord {
    fn is_vacuous(&self) -> bool {
        self.blobs.is_empty()
            && self.outputs.is_empty()
            && self.store_outputs.is_empty()
            && self.absent_outputs.is_empty()
            && self.dir_counts.is_empty()
            && self.meta.get("ephemeral_incremental") != Some(&Value::Bool(true))
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct LawMetaSerial {
    id: String,
    sha: String,
    ctx: bool,
    n_articles: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct ParseCkptMeta {
    laws: Vec<LawMetaSerial>,
    roundtrip_checked: i64,
    roundtrip_ok: i64,
    bad: Vec<String>,
    dup: Vec<String>,
    superseded: Vec<String>,
    manifest_rows: Vec<slice::LawManifestRow>,
    files_sha256: Vec<(String, String)>,
    nfuture: i64,
    expiry_targets: i64,
    expiry_unmarked: i64,
    expiry_skipped: BTreeMap<String, i64>,
    expiry_rows: Vec<Value>,
    doc_stats: BTreeMap<String, i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct ResolveCkptMeta {
    junyong_idx: Vec<usize>,
    nrefs: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ndeleg: Option<usize>,
    edges: Vec<(String, String)>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct CheckCkptMeta {
    faults_n: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct EmitCkptMeta {
    emit_mods: Vec<Value>,
    #[serde(default)]
    emit_ran: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct TablesCkptMeta {
    tables_mods: Vec<Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct SemCkptMeta {
    no_sem: bool,
    gpu_sem_report: Option<Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct NormCkptMeta {
    no_sem: bool,
    norm_mods: Vec<Value>,
}

pub struct StageCkptRuntime {
    enabled: bool,
    slice_key: String,
    ckpt_root: Option<PathBuf>,
    blobs_dir: Option<PathBuf>,
    prev_slice: Option<SliceCkpt>,
    cur_input_sha: BTreeMap<String, String>,
    inputs_match: bool,
    pub skipped_stages: Vec<String>,
    skipped_set: BTreeSet<String>,
    invalidated_state_once: bool,
    new_stages: BTreeMap<String, StageRecord>,
    record_failed_stages: BTreeSet<String>,
}

impl StageCkptRuntime {
    /// 이번 실행에서 매니페스트에 반영할 변경(신규/복원 단계 레코드 또는 기록 실패로 인한 단계 제외)이 있는지.
    pub fn has_manifest_updates(&self) -> bool {
        !self.new_stages.is_empty() || !self.record_failed_stages.is_empty()
    }
}

impl Default for StageCkptRuntime {
    fn default() -> Self {
        Self {
            enabled: false,
            slice_key: String::new(),
            ckpt_root: None,
            blobs_dir: None,
            prev_slice: None,
            cur_input_sha: BTreeMap::new(),
            inputs_match: false,
            skipped_stages: Vec::new(),
            skipped_set: BTreeSet::new(),
            invalidated_state_once: false,
            new_stages: BTreeMap::new(),
            record_failed_stages: BTreeSet::new(),
        }
    }
}

/// 공유 `--cache-dir` 내 슬라이스 충돌을 원천 차단하기 위해 전 슬라이스 결정 차원을 포함한
/// 64-hex 전체 SHA-256 키를 반환한다 (`#1017` B6).
pub fn compute_slice_key(b: &Build) -> String {
    let out_norm = b.out.to_string_lossy().replace('\\', "/");
    let store_norm = b.a.store.as_deref().unwrap_or("").replace('\\', "/");
    sha256_strs(&[
        "slice_key_v2",
        &out_norm,
        &store_norm,
        &b.a.raw,
        &b.a.part,
        &b.a.context,
        &b.a.doc,
        &b.a.detc,
        &b.a.prec,
        &b.a.trty,
        &b.a.date,
        &b.eff_date,
        if b.a.no_lean {
            "no_lean:1"
        } else {
            "no_lean:0"
        },
        if b.a.no_sem { "no_sem:1" } else { "no_sem:0" },
        b.a.ordin_shard.as_deref().unwrap_or(""),
        b.a.gpu.as_str(),
        if b.a.latest_mst {
            "latest_mst:1"
        } else {
            "latest_mst:0"
        },
    ])
}

fn manifest_path(cache_dir: &Path) -> PathBuf {
    cache_dir.join("stage_ckpt").join("manifest.json")
}

fn load_manifest_warn(cache_dir: &Path) -> Option<CkptManifest> {
    let mp = manifest_path(cache_dir);
    if !mp.exists() {
        return None;
    }
    let raw = match fs::read_to_string(&mp) {
        Ok(s) => s,
        Err(err) => {
            eprintln!(
                "[주의] stage_ckpt/manifest.json 읽기 실패 ({}): {err} — 체크포인트 없이 실행합니다",
                mp.display()
            );
            return None;
        }
    };
    match serde_json::from_str::<CkptManifest>(&raw) {
        Ok(m) if m.schema == CKPT_SCHEMA => Some(m),
        Ok(m) => {
            eprintln!(
                "[주의] stage_ckpt/manifest.json 버전 불일치 ({} != {CKPT_SCHEMA}) — 체크포인트를 갱신합니다",
                m.schema
            );
            None
        }
        Err(err) => {
            eprintln!(
                "[주의] stage_ckpt/manifest.json 손상 감지 ({}): {err} — 체크포인트 없이 재실행합니다",
                mp.display()
            );
            None
        }
    }
}

fn verify_map_files(
    base: &Path,
    expected: &BTreeMap<String, String>,
    label: &str,
) -> Result<(), String> {
    for (rel, want_sha) in expected {
        let p = base.join(rel);
        if !p.is_file() {
            return Err(format!("{label} 파일 누락: {}", p.display()));
        }
        let got_sha = sha256_file(&p.to_string_lossy())
            .map_err(|e| format!("{label} 해시 실패 ({}): {e}", p.display()))?;
        if &got_sha != want_sha {
            return Err(format!(
                "{label} 해시 불일치 ({}): expected {want_sha}, got {got_sha}",
                p.display()
            ));
        }
    }
    Ok(())
}

/// 디렉터리에서 확장자 필터에 맞는 파일 상대 경로 목록(정렬됨). 디렉터리가 없으면 빈 목록이다.
fn list_dir_matching_strict(
    dir: &Path,
    ext_filter: Option<&str>,
    recursive: bool,
) -> Result<Vec<PathBuf>, String> {
    list_dir_matching_strict_ex(dir, ext_filter, recursive, false)
}

fn list_dir_matching_strict_ex(
    dir: &Path,
    ext_filter: Option<&str>,
    recursive: bool,
    skip_dot_lake: bool,
) -> Result<Vec<PathBuf>, String> {
    if !dir.exists() {
        return Ok(Vec::new());
    }
    if !dir.is_dir() {
        return Err(format!("디렉터리가 아닌 경로: {}", dir.display()));
    }
    let mut files = if recursive {
        let mut rels = Vec::new();
        let mut ancestors = BTreeSet::new();
        let mut had_err = false;
        collect_regular_files_checked_ex(
            dir,
            dir,
            &mut ancestors,
            &mut rels,
            &mut had_err,
            skip_dot_lake,
        );
        if had_err {
            return Err(format!(
                "디렉터리 재귀 탐색 오류 또는 심볼릭 링크 순환: {}",
                dir.display()
            ));
        }
        rels
    } else {
        let rd = fs::read_dir(dir)
            .map_err(|e| format!("디렉터리 읽기 실패 ({}): {e}", dir.display()))?;
        let mut rels = Vec::new();
        for ent in rd {
            let ent = ent.map_err(|e| format!("디렉터리 항목 오류 ({}): {e}", dir.display()))?;
            let p = ent.path();
            if skip_dot_lake && p.file_name().and_then(|n| n.to_str()) == Some(".lake") {
                continue;
            }
            let md = fs::symlink_metadata(&p)
                .map_err(|e| format!("항목 메타데이터 실패 ({}): {e}", p.display()))?;
            if !md.is_file() {
                continue;
            }
            if let Some(name) = p.file_name() {
                rels.push(PathBuf::from(name));
            }
        }
        rels
    };
    if let Some(ext) = ext_filter {
        files.retain(|r| r.extension().and_then(|s| s.to_str()) == Some(ext));
    }
    files.sort();
    Ok(files)
}

fn count_dir_matching_strict(
    dir: &Path,
    ext_filter: Option<&str>,
    recursive: bool,
) -> Result<usize, String> {
    Ok(list_dir_matching_strict(dir, ext_filter, recursive)?.len())
}

fn parse_dir_count_spec(spec: &str) -> (&str, Option<&str>, bool) {
    let mut parts = spec.split('|');
    let rel_dir = parts.next().unwrap_or(spec);
    let ext_opt = match parts.next() {
        None | Some("") => None,
        Some(ext) => Some(ext),
    };
    let recursive = matches!(parts.next(), Some("rec"));
    (rel_dir, ext_opt, recursive)
}

/// Lean 소스 트리 아래 계수인지. 이 경우 `.lake` 빌드 캐시는 계수에서 제외한다.
fn is_lean_rel_dir(rel_dir: &str) -> bool {
    rel_dir == "lean" || rel_dir.starts_with("lean/")
}

fn check_dir_count_spec(out: &Path, spec: &str, expected: usize) -> Result<(), String> {
    let (rel_dir, ext_opt, recursive) = parse_dir_count_spec(spec);
    let dir = out.join(rel_dir);
    let files = list_dir_matching_strict_ex(&dir, ext_opt, recursive, is_lean_rel_dir(rel_dir))?;
    if files.len() != expected {
        // 어떤 잔재를 지워야 검증이 풀리는지 파일 이름까지 드러낸다(상한 10개).
        let shown: Vec<String> = files
            .iter()
            .take(10)
            .map(|r| dir.join(r).display().to_string())
            .collect();
        let more = if files.len() > shown.len() {
            format!(" 외 {}개", files.len() - shown.len())
        } else {
            String::new()
        };
        return Err(format!(
            "디렉터리 파일 수 불일치 ({}, spec={spec}): expected {expected}, got {} — 실제 파일: {}{more}",
            dir.display(),
            files.len(),
            shown.join(", ")
        ));
    }
    Ok(())
}

fn verify_stage_record_artifacts(
    out: &Path,
    blobs_dir: &Path,
    store_dir: Option<&str>,
    rec: &StageRecord,
    skip_mutated_summary: bool,
    skip_mutated_coverage: bool,
) -> Result<(), String> {
    if rec.is_vacuous() {
        return Err("공허(vacuous) 단계 체크포인트 레코드".into());
    }
    verify_map_files(blobs_dir, &rec.blobs, "ckpt blob")?;
    for (rel, want_sha) in &rec.outputs {
        if skip_mutated_summary && rel == "summary.json" {
            continue;
        }
        if skip_mutated_coverage && rel == "coverage.json" {
            continue;
        }
        let p = out.join(rel);
        if !p.is_file() {
            return Err(format!("산출물 누락: {}", p.display()));
        }
        let got_sha = sha256_file(&p.to_string_lossy())
            .map_err(|e| format!("산출물 해시 실패 ({}): {e}", p.display()))?;
        if &got_sha != want_sha {
            return Err(format!(
                "산출물 해시 불일치 ({}): expected {want_sha}, got {got_sha}",
                p.display()
            ));
        }
    }
    for rel in &rec.absent_outputs {
        let p = out.join(rel);
        if p.exists() || fs::symlink_metadata(&p).is_ok() {
            return Err(format!(
                "존재하면 안 되는 잔재 산출물 감지: {}",
                p.display()
            ));
        }
    }
    for (spec, &cnt) in &rec.dir_counts {
        check_dir_count_spec(out, spec, cnt)?;
    }
    if !rec.store_outputs.is_empty() || rec.store_file_count.is_some() {
        let Some(sd) = store_dir else {
            return Err("store 경로가 없는데 store_outputs 검증 요청됨".into());
        };
        let sp = Path::new(sd);
        verify_map_files(sp, &rec.store_outputs, "store 산출물")?;
        if let Some(expected_n) = rec.store_file_count {
            let actual_n = count_dir_matching_strict(sp, None, true)?;
            if actual_n != expected_n {
                return Err(format!(
                    "store 디렉터리 파일 수 불일치 ({}): expected {expected_n}, got {actual_n}",
                    sp.display()
                ));
            }
        }
    }
    Ok(())
}

/// 빠른 스킵이 요구하는 단계 레코드 전수. 모드(`--no-lean`/`--no-sem`)와 무관하게 모든 단계가
/// 실행되고 미실행 기대값(부재·0개 계수)까지 기록하므로, 레코드가 없으면 기록 실패로 생략된
/// 것이며 그 단계의 기대값이 통째로 빠진 채 빠른 스킵이 열리면 안 된다 (`INV-03`).
fn required_active_stages() -> [&'static str; 10] {
    [
        "parse",
        "resolve",
        "incremental",
        "check",
        "emit",
        "tables",
        "sem",
        "norm_checks",
        "shards",
        "state",
    ]
}

/// check 단계의 `summary.json` 이 이후 단계에서 바뀔 수 있는지 (#1187 blk-1).
/// `emit` 은 `!no_lean` 일 때 `emit_inputs` 를 주입하고, `norm_checks` 는 `!no_sem` 일 때
/// 준용 간선·`emit_inputs` 를 다시 넣으므로 둘 중 하나라도 켜져 있으면 check 가 기록한
/// `summary.json` 해시를 스킵 검증에서 면제한다. `--no-sem --no-lean` 에서는 아무도
/// `summary.json` 을 바꾸지 않으므로 check 의 해시를 그대로 검증한다.
fn check_summary_mutated_after_check(b: &Build) -> bool {
    !b.a.no_sem || !b.a.no_lean
}

/// `stage_fast_unchanged` 에서 공허 통과(`INV-03`)를 막기 위한 산출물·저장소·체크포인트 완전성 검사 (`#1017` B2).
pub fn verify_fast_unchanged_guard(b: &Build) -> bool {
    if let Some(sd) = b.a.store.as_deref() {
        let sp = Path::new(sd);
        if !sp.is_dir() || !sp.join("laws_manifest.jsonl").is_file() {
            eprintln!(
                "[주의] --store 산출물 누락 감지 ({}) — 빠른 스킵을 건너뜁니다",
                sp.display()
            );
            return false;
        }
    }
    let Some(cd) = b.cache_dir.as_deref() else {
        return true;
    };
    if !env_flag("KLAW_STAGE_CKPT", true) {
        return true;
    }
    let Some(m) = load_manifest_warn(cd) else {
        eprintln!(
            "[주의] stage_ckpt/manifest.json 부재 또는 손상 ({}) — 빠른 스킵을 건너뜁니다",
            manifest_path(cd).display()
        );
        return false;
    };
    let sk = compute_slice_key(b);
    let Some(sl) = m.slices.get(&sk) else {
        eprintln!("[주의] stage_ckpt 슬라이스 레코드 부재 ({sk}) — 빠른 스킵을 건너뜁니다");
        return false;
    };
    // 빈 슬라이스 해시는 별도 분기가 필요 없다: 현재 해시가 비면 첫 조건이, 비어 있지 않으면
    // 빈 맵과의 불일치가 거부한다 (Mut-C 생존 분기 제거, 레거시 빈 해시 거부는 테스트로 고정).
    if b.ckpt.cur_input_sha.is_empty() || sl.input_files_sha256 != b.ckpt.cur_input_sha {
        eprintln!(
            "[주의] 빠른 스킵 무결성 검증 실패 (stage_ckpt 입력 파일 해시 부재 또는 불일치) — 단계별 체크포인트 게이트로 전환합니다"
        );
        return false;
    }
    let blobs_dir = cd.join("stage_ckpt").join("blobs").join(&sk);
    for req_stage in required_active_stages() {
        let Some(rec) = sl.stages.get(req_stage) else {
            eprintln!(
                "[주의] 빠른 스킵 무결성 검증 실패 ({req_stage}: 체크포인트 단계 레코드 누락) — 단계별 체크포인트 게이트로 전환합니다"
            );
            return false;
        };
        if let Some(want_sig) = b.stage_sigs.sig_for_stage(req_stage) {
            if rec.sig != want_sig {
                eprintln!(
                    "[주의] 빠른 스킵 서명 불일치 ({req_stage}) — 단계별 체크포인트 게이트로 전환합니다"
                );
                return false;
            }
        }
        if req_stage == "state"
            && b.a.store.is_some()
            && (rec.store_outputs.is_empty() || rec.store_file_count.unwrap_or(0) == 0)
        {
            eprintln!(
                "[주의] 빠른 스킵 무결성 검증 실패 (state: --store 산출물 해시 레코드 누락) — 단계별 체크포인트 게이트로 전환합니다"
            );
            return false;
        }
    }
    for (st_name, rec) in &sl.stages {
        let skip_sum = st_name == "check" && check_summary_mutated_after_check(b);
        let skip_cov = st_name == "norm_checks" && !b.a.no_lean;
        if let Err(reason) = verify_stage_record_artifacts(
            &b.out,
            &blobs_dir,
            b.a.store.as_deref(),
            rec,
            skip_sum,
            skip_cov,
        ) {
            eprintln!(
                "[주의] 빠른 스킵 무결성 검증 실패 ({st_name}: {reason}) — 단계별 체크포인트 게이트로 전환합니다"
            );
            return false;
        }
    }
    true
}

pub fn init_runtime(b: &mut Build) {
    let mut rt = StageCkptRuntime::default();
    let Some(cd) = b.cache_dir.clone() else {
        b.ckpt = rt;
        return;
    };
    if !env_flag("KLAW_STAGE_CKPT", true) {
        b.ckpt = rt;
        return;
    }
    let sk = compute_slice_key(b);
    let ckpt_root = cd.join("stage_ckpt");
    let blobs_dir = ckpt_root.join("blobs").join(&sk);
    rt.enabled = true;
    rt.slice_key = sk.clone();
    rt.ckpt_root = Some(ckpt_root);
    rt.blobs_dir = Some(blobs_dir);

    let mut all_in = b.all_files();
    all_in.extend(b.detc_files.iter().cloned());
    all_in.extend(b.prec_files.iter().cloned());
    all_in.extend(b.trty_files.iter().cloned());

    // BLK-8: 이전 빌드가 중간 실패(prev_incomplete)여도 매니페스트에 남은 슬라이스는 해시 검증 후 재사용한다.
    let prev_slice = if b.a.incremental {
        load_manifest_warn(&cd).and_then(|mut m| m.slices.remove(&sk))
    } else {
        None
    };

    let cur_map: HashMap<String, String> = if let Some(pre) = b.cur_fsha_pre.clone() {
        let missing: Vec<String> = all_in
            .iter()
            .filter(|f| !pre.contains_key(*f))
            .cloned()
            .collect();
        let mut m = pre;
        if !missing.is_empty() {
            if let Ok(extra) = crate::sha256_many(&missing, b.effective_jobs()) {
                m.extend(extra);
            }
        }
        m
    } else if let Some(ps) = prev_slice.as_ref() {
        let prev_sha: HashMap<String, String> = ps
            .input_files_sha256
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let prev_meta: HashMap<String, FileMetaGuard> = ps
            .input_files_meta
            .iter()
            .map(|(k, v)| (k.clone(), (*v).into()))
            .collect();
        match hash_files_with_meta_guard(
            &all_in,
            &prev_sha,
            Some(&prev_meta),
            b.a.verify_input_sha,
            b.effective_jobs(),
        ) {
            Ok((m, _, _)) => m,
            Err(_) => HashMap::new(),
        }
    } else {
        crate::sha256_many(&all_in, b.effective_jobs()).unwrap_or_default()
    };

    if !cur_map.is_empty() && cur_map.len() == all_in.len() {
        b.cur_fsha_pre = Some(cur_map.clone());
        let btree_cur: BTreeMap<String, String> = cur_map.into_iter().collect();
        if let Some(ps) = prev_slice.as_ref() {
            rt.inputs_match =
                !ps.input_files_sha256.is_empty() && ps.input_files_sha256 == btree_cur;
        }
        rt.cur_input_sha = btree_cur;
    }
    rt.prev_slice = prev_slice;
    b.ckpt = rt;
}

fn parents_skipped(b: &Build, stage: &str) -> bool {
    let s = &b.ckpt.skipped_set;
    match stage {
        "parse" => b.ckpt.inputs_match,
        "resolve" => s.contains("parse"),
        "incremental" => s.contains("parse") && s.contains("resolve"),
        "check" => s.contains("resolve"),
        "emit" => s.contains("check"),
        "tables" => s.contains("parse"),
        "sem" => s.contains("check"),
        "norm_checks" => s.contains("emit") && s.contains("tables") && s.contains("sem"),
        "shards" => s.contains("emit") && s.contains("tables") && s.contains("norm_checks"),
        "state" => {
            s.contains("check")
                && s.contains("tables")
                && s.contains("norm_checks")
                && s.contains("shards")
        }
        _ => false,
    }
}

/// 단계 실행 전 체크포인트 스킵 가능 여부를 검사하고, 적중 시 `Build` 인메모리 상태를 복원한다.
pub fn try_skip_stage(b: &mut Build, stage: &str) -> R<bool> {
    // BLK-8: prev_incomplete 여부는 게이트로 쓰지 않는다. 단계 서명·부모 스킵·산출물 해시 검증을
    // 모두 통과한 단계만 건너뛰므로 미완성·부분 기록이 안전하게 걸러진다.
    if !b.ckpt.enabled || !b.a.incremental {
        return Ok(false);
    }
    let Some(want_sig) = b.stage_sigs.sig_for_stage(stage) else {
        return Ok(false);
    };
    if !parents_skipped(b, stage) {
        return Ok(false);
    }
    let Some(rec) = b
        .ckpt
        .prev_slice
        .as_ref()
        .and_then(|sl| sl.stages.get(stage))
        .cloned()
    else {
        return Ok(false);
    };
    if rec.sig != want_sig {
        return Ok(false);
    }
    if stage == "state"
        && b.a.store.is_some()
        && (rec.store_outputs.is_empty() || rec.store_file_count.unwrap_or(0) == 0)
    {
        return Ok(false);
    }
    let blobs_dir = b.ckpt.blobs_dir.as_ref().unwrap().clone();
    let skip_sum = stage == "check" && check_summary_mutated_after_check(b);
    let skip_cov = stage == "norm_checks" && !b.a.no_lean;
    if let Err(reason) = verify_stage_record_artifacts(
        &b.out,
        &blobs_dir,
        b.a.store.as_deref(),
        &rec,
        skip_sum,
        skip_cov,
    ) {
        eprintln!(
            "[주의] {stage} 단계 체크포인트 무결성 불일치 ({reason}) — 해당 단계부터 재실행합니다"
        );
        return Ok(false);
    }

    restore_stage_into_build(b, stage, &blobs_dir, &rec)?;
    println!("[ckpt] {stage} 단계 0초 스킵 (서명·산출물 해시 일치)");
    b.ckpt.skipped_stages.push(stage.to_string());
    b.ckpt.skipped_set.insert(stage.to_string());
    b.ckpt.record_failed_stages.remove(stage);
    b.ckpt.new_stages.insert(stage.to_string(), rec);
    Ok(true)
}

fn restore_stage_into_build(
    b: &mut Build,
    stage: &str,
    blobs_dir: &Path,
    rec: &StageRecord,
) -> R<()> {
    match stage {
        "parse" => {
            let pm: ParseCkptMeta =
                serde_json::from_value(rec.meta.clone()).map_err(e("ckpt parse meta"))?;
            b.laws = pm
                .laws
                .into_iter()
                .map(|l| LawMeta {
                    id: l.id,
                    sha: l.sha,
                    ctx: l.ctx,
                    n_articles: l.n_articles,
                })
                .collect();
            b.roundtrip_checked = pm.roundtrip_checked;
            b.roundtrip_ok = pm.roundtrip_ok;
            b.bad = pm.bad;
            b.dup = pm.dup;
            b.superseded = pm.superseded;
            b.manifest_rows = pm.manifest_rows;
            b.files_sha256 = pm.files_sha256.into_iter().collect();
            b.nfuture = pm.nfuture;
            b.expiry_targets = pm.expiry_targets;
            b.expiry_unmarked = pm.expiry_unmarked;
            b.expiry_skipped = pm.expiry_skipped;
            b.expiry_rows = pm.expiry_rows;
            b.doc_stats = pm.doc_stats;
            b.laws_path = Some(blobs_dir.join("laws.jsonl"));
            if let Some(sd) = &b.a.store {
                let sp = Path::new(sd);
                if !sp.join("laws_manifest.jsonl").is_file() {
                    slice::write_laws_manifest(sp, b.manifest_rows.clone())?;
                }
            }
        }
        "resolve" => {
            let rm: ResolveCkptMeta =
                serde_json::from_value(rec.meta.clone()).map_err(e("ckpt resolve meta"))?;
            b.junyong_idx = rm.junyong_idx;
            b.nrefs = rm.nrefs;
            b.resolve_counts = rm.ndeleg.map(|nd| (rm.nrefs, nd));
            b.edges = rm.edges;
            b.resolve_dir = Some(blobs_dir.join("resolve"));
        }
        "incremental" => {
            write_bytes(
                &b.out.join("incremental.json"),
                b"{\"changed\": [], \"dirty\": []}",
            )?;
        }
        "check" => {
            let cm: CheckCkptMeta =
                serde_json::from_value(rec.meta.clone()).map_err(e("ckpt check meta"))?;
            b.faults_n = cm.faults_n;
            b.refs_checked = Some(blobs_dir.join("refs.checked.jsonl"));
        }
        "emit" => {
            let em: EmitCkptMeta =
                serde_json::from_value(rec.meta.clone()).map_err(e("ckpt emit meta"))?;
            b.mods = em.emit_mods;
            b.emit_ran = em.emit_ran;
        }
        "tables" => {
            let tm: TablesCkptMeta =
                serde_json::from_value(rec.meta.clone()).map_err(e("ckpt tables meta"))?;
            b.mods.extend(tm.tables_mods);
        }
        "sem" => {
            let sm: SemCkptMeta =
                serde_json::from_value(rec.meta.clone()).map_err(e("ckpt sem meta"))?;
            if !sm.no_sem {
                let rep = read_json(&blobs_dir.join("sem_coverage.json"))?;
                b.rep = Some(rep);
                b.typing_path = Some(blobs_dir.join("sem_typing.jsonl"));
                b.penalty = Some((
                    blobs_dir.join("sem_penalty_targets.jsonl"),
                    blobs_dir.join("sem_penalty_stats.json"),
                ));
                b.gpu_sem_report = sm.gpu_sem_report;
            }
        }
        "norm_checks" => {
            let nm: NormCkptMeta =
                serde_json::from_value(rec.meta.clone()).map_err(e("ckpt norm meta"))?;
            if !nm.no_sem {
                b.mods.extend(nm.norm_mods);
                let rep = read_json(&blobs_dir.join("norm_coverage.json"))?;
                b.rep = Some(rep);
            }
        }
        "shards" | "state" => {}
        _ => {}
    }
    Ok(())
}

/// 스킵되지 않고 실제 실행되는 단계 진입 직전에 선행 복원·`state.json` 무효화를 수행한다.
pub fn prepare_before_stage_exec(b: &mut Build, stage: &str) -> R<()> {
    if matches!(
        stage,
        "parse"
            | "resolve"
            | "check"
            | "emit"
            | "tables"
            | "sem"
            | "norm_checks"
            | "shards"
            | "state"
    ) && !b.ckpt.invalidated_state_once
        && stage != "state"
    {
        crate::invalidate_state_file(&b.state_path())?;
        b.ckpt.invalidated_state_once = true;
    }
    if !b.ckpt.enabled {
        return Ok(());
    }
    let Some(blobs_dir) = b.ckpt.blobs_dir.as_ref() else {
        return Ok(());
    };
    // check 를 건너뛴 채 emit·norm_checks 가 다시 실행되면 OUT/summary.json 에는 이전 빌드의
    // emit_inputs·준용 간선이 남아 있다. check 단계의 원본 블롭으로 먼저 되돌려 새 실행이
    // 새 빌드와 같은 순서(summary → emit_inputs → norm_checks)로 다시 채우게 한다(#1187 blk-1).
    let summary_rewriter =
        (stage == "emit" && !b.a.no_lean) || (stage == "norm_checks" && !b.a.no_sem);
    if summary_rewriter && b.ckpt.skipped_set.contains("check") {
        let src = blobs_dir.join("summary_check.json");
        if src.is_file() {
            copy_atomic(&src, &b.out.join("summary.json"))?;
        }
    }
    if stage == "shards" && !b.a.no_sem && b.ckpt.skipped_set.contains("norm_checks") {
        let src = blobs_dir.join("norm_coverage.json");
        if src.is_file() {
            copy_atomic(&src, &b.out.join("coverage.json"))?;
        }
    }
    if stage == "state" && b.ckpt.skipped_set.contains("parse") {
        if let Some(sd) = &b.a.store {
            slice::write_laws_manifest(Path::new(sd), b.manifest_rows.clone())?;
        }
    }
    Ok(())
}

fn copy_atomic(src: &Path, dst: &Path) -> R<()> {
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent).map_err(e("mkdir ckpt blob"))?;
    }
    let tmp = unique_tmp_path(dst);
    fs::copy(src, &tmp)
        .map_err(|x| format!("ckpt copy ({} -> {}): {x}", src.display(), tmp.display()))?;
    fs::rename(&tmp, dst).map_err(|x| {
        let _ = fs::remove_file(&tmp);
        format!("ckpt rename ({} -> {}): {x}", tmp.display(), dst.display())
    })
}

fn record_blob(
    blobs_dir: &Path,
    blobs_map: &mut BTreeMap<String, String>,
    rel: &str,
    src: &Path,
) -> R<()> {
    if !src.is_file() {
        return Err(format!("필수 ckpt 블롭 원본 파일 누락: {}", src.display()));
    }
    let dst = blobs_dir.join(rel);
    if src != dst {
        copy_atomic(src, &dst)?;
    }
    let sha = sha256_file(&dst.to_string_lossy()).map_err(e("blob sha256"))?;
    blobs_map.insert(rel.to_string(), sha);
    Ok(())
}

fn record_required_out_file(
    out: &Path,
    outputs_map: &mut BTreeMap<String, String>,
    rel: &str,
) -> R<()> {
    let p = out.join(rel);
    if !p.is_file() {
        return Err(format!("필수 단계 산출물 누락: {}", p.display()));
    }
    let sha = sha256_file(&p.to_string_lossy()).map_err(e("output sha256"))?;
    outputs_map.insert(rel.replace('\\', "/"), sha);
    Ok(())
}

fn record_optional_out_file(
    out: &Path,
    outputs_map: &mut BTreeMap<String, String>,
    absent_list: &mut Vec<String>,
    rel: &str,
) -> R<()> {
    let p = out.join(rel);
    let norm = rel.replace('\\', "/");
    match fs::symlink_metadata(&p) {
        Ok(md) if md.is_file() => {
            let sha = sha256_file(&p.to_string_lossy()).map_err(e("optional output sha256"))?;
            outputs_map.insert(norm, sha);
            Ok(())
        }
        Ok(_) if p.is_file() => {
            let sha = sha256_file(&p.to_string_lossy()).map_err(e("optional output sha256"))?;
            outputs_map.insert(norm, sha);
            Ok(())
        }
        Ok(_) => Err(format!(
            "선택 산출물 경로가 일반 파일이 아님: {}",
            p.display()
        )),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            absent_list.push(norm);
            Ok(())
        }
        Err(err) => Err(format!(
            "선택 산출물 상태 확인 실패 ({}): {err}",
            p.display()
        )),
    }
}

fn record_out_dir_files(
    out: &Path,
    outputs_map: &mut BTreeMap<String, String>,
    rel_dir: &str,
    ext_filter: Option<&str>,
    recursive: bool,
) -> R<usize> {
    let dir = out.join(rel_dir);
    if !dir.exists() {
        return Ok(0);
    }
    if !dir.is_dir() {
        return Err(format!("산출물 디렉터리가 아님: {}", dir.display()));
    }
    let mut count = 0usize;
    if recursive {
        let mut rels = Vec::new();
        let mut ancestors = BTreeSet::new();
        let mut had_err = false;
        collect_regular_files_checked_ex(
            out,
            &dir,
            &mut ancestors,
            &mut rels,
            &mut had_err,
            is_lean_rel_dir(rel_dir),
        );
        if had_err {
            return Err(format!("산출물 디렉터리 재귀 탐색 오류: {}", dir.display()));
        }
        rels.sort();
        for r in rels {
            if let Some(ext) = ext_filter {
                if r.extension().and_then(|s| s.to_str()) != Some(ext) {
                    continue;
                }
            }
            let rel_s = r.to_string_lossy().replace('\\', "/");
            record_required_out_file(out, outputs_map, &rel_s)?;
            count += 1;
        }
    } else {
        let rd = fs::read_dir(&dir)
            .map_err(|x| format!("산출물 디렉터리 읽기 실패 ({}): {x}", dir.display()))?;
        let mut ents: Vec<PathBuf> = Vec::new();
        for ent in rd {
            let ent = ent.map_err(|x| format!("디렉터리 항목 오류 ({}): {x}", dir.display()))?;
            ents.push(ent.path());
        }
        ents.sort();
        for p in ents {
            let md = fs::symlink_metadata(&p)
                .map_err(|x| format!("항목 메타데이터 실패 ({}): {x}", p.display()))?;
            if !md.is_file() {
                continue;
            }
            if let Some(ext) = ext_filter {
                if p.extension().and_then(|s| s.to_str()) != Some(ext) {
                    continue;
                }
            }
            let r = p
                .strip_prefix(out)
                .map_err(|x| format!("strip_prefix 실패 ({}): {x}", p.display()))?;
            let rel_s = r.to_string_lossy().replace('\\', "/");
            record_required_out_file(out, outputs_map, &rel_s)?;
            count += 1;
        }
    }
    Ok(count)
}

/// 부재 기대값을 중복 없이 기록한다.
fn record_absent_expectation(rec: &mut StageRecord, rel: &str) {
    if !rec.absent_outputs.iter().any(|x| x == rel) {
        rec.absent_outputs.push(rel.into());
    }
}

/// 조문 법령 0개 emit(미실행) 기대 상태: 필수 Lean 파일은 부재하고 Core/Theories/Laws `.lean` 계수는
/// 0이다. 옛 잔재가 남아 있으면 유효 산출물로 기록하지 않고 검증 단계에서 거부한다 (`INV-03`).
fn record_emit_not_ran_expectations(rec: &mut StageRecord) {
    // emit 이 돌지 않은 빌드(--no-lean·조문 법령 0개)는 방출 입력 집계 파일이 없어야 한다(#1186 후속).
    record_absent_expectation(rec, "emit_inputs.json");
    for f in [
        "lean/lakefile.lean",
        "lean/lakefile.toml",
        "lean/lean-toolchain",
        "lean/lake-manifest.json",
        "lean/KLawC/Core.lean",
        "lean/KLawC/Theories.lean",
        "lean/KLawC/AuditCmd.lean",
        "lean/KLawC/Dates.lean",
        "lean/KLawC/Periods.lean",
    ] {
        record_absent_expectation(rec, f);
    }
    for spec in [
        "lean/KLawC/Core|lean|rec",
        "lean/KLawC/Theories|lean|rec",
        "lean/KLawC/Laws|lean|rec",
        "lean/KLawC/Refs|lean|rec",
    ] {
        rec.dir_counts.insert(spec.into(), 0);
    }
}

/// 핵심 Lean 모듈이 없어 샤드 생성을 건너뛴 경우 기대 상태: `lean/KLawC.lean` 부재,
/// `lean/KLawC/Shards` `.lean` 계수 0. 옛 잔재는 검증에서 거부된다.
fn record_shards_not_ran_expectations(rec: &mut StageRecord) {
    record_absent_expectation(rec, "lean/KLawC.lean");
    rec.dir_counts
        .insert("lean/KLawC/Shards|lean|rec".into(), 0);
}

/// norm_checks 가 Lean 을 만들지 않은 경우(핵심 모듈 부재·`--no-lean`·`--no-sem`) 기대 상태:
/// Checks `.lean` 계수 0, PenaltyTargets·check_symbols 부재. 옛 잔재를 해시로 고정하지 않는다.
fn record_norm_lean_not_ran_expectations(rec: &mut StageRecord) {
    record_absent_expectation(rec, "check_symbols.json");
    record_absent_expectation(rec, "lean/KLawC/PenaltyTargets.lean");
    rec.dir_counts
        .insert("lean/KLawC/Checks|lean|rec".into(), 0);
}

/// 핵심 모듈(Core/Theories) 밖 모듈이 없어 샤드 0개가 정당 부재인 경우인지.
/// `parse_shards_out` 도 같은 기준으로 0개를 허용한다(main.rs).
fn shards_zero_is_legitimate(mods: &[Value]) -> bool {
    !mods
        .iter()
        .any(|m| !matches!(m.as_str(), Some("KLawC.Core" | "KLawC.Theories")))
}

/// tables 단계 Lean 산출물을 기록한다(`--no-lean` 이 아닐 때).
/// 현재 모듈이 사는 최상위 디렉터리는 재귀 계수·해시를 고정하고, 모듈이 없는 비소유
/// 디렉터리·단일 파일은 0개 계수·부재를 고정해 옛 테이블 잔재가 유효 산출물로 기록되지 않게 한다.
/// 소유 디렉터리(Core/Theories/Laws/Refs/Checks/Shards)와 소유 단일 파일(Core/Theories/
/// AuditCmd/Dates/Periods/PenaltyTargets/KLawC.lean)은 각 소유 단계 레코드가 고정하므로
/// 여기서 건드리지 않는다. Refs/Dates/Periods 는 klaw-emit 산출물이라 tables 가 잔재로
/// 취급하면 정상 빌드의 스킵이 영구히 거부된다.
fn record_tables_lean_outputs(
    out: &Path,
    rec: &mut StageRecord,
    stage_added_mods: &[Value],
) -> R<()> {
    const OWNED_DIRS: [&str; 6] = ["Core", "Theories", "Laws", "Refs", "Checks", "Shards"];
    const OWNED_FILES: [&str; 6] = [
        "Core.lean",
        "Theories.lean",
        "AuditCmd.lean",
        "Dates.lean",
        "Periods.lean",
        "PenaltyTargets.lean",
    ];
    let mut module_rels: BTreeSet<String> = BTreeSet::new();
    let mut module_top_dirs: BTreeSet<String> = BTreeSet::new();
    for mv in stage_added_mods {
        if let Some(ms) = mv.as_str() {
            let rel = format!("lean/{}.lean", ms.replace('.', "/"));
            record_required_out_file(out, &mut rec.outputs, &rel)?;
            if let Some(rest) = rel.strip_prefix("lean/KLawC/") {
                if let Some((top, _)) = rest.split_once('/') {
                    module_top_dirs.insert(top.to_string());
                }
            }
            module_rels.insert(rel);
        }
    }
    // 모듈이 사는 최상위 디렉터리 전체를 재귀 고정한다(형제 하위 디렉터리 잔재 포함).
    for top in &module_top_dirs {
        if OWNED_DIRS.contains(&top.as_str()) {
            continue;
        }
        let dir_rel = format!("lean/KLawC/{top}");
        let n = record_out_dir_files(out, &mut rec.outputs, &dir_rel, Some("lean"), true)?;
        rec.dir_counts.insert(format!("{dir_rel}|lean|rec"), n);
    }
    // 현재 모듈이 없는 비소유 디렉터리·단일 파일은 잔재 기대값으로 고정한다.
    let klawc = out.join("lean").join("KLawC");
    if klawc.is_dir() {
        let rd = fs::read_dir(&klawc).map_err(e("read lean/KLawC"))?;
        let mut ents: Vec<PathBuf> = Vec::new();
        for ent in rd {
            ents.push(ent.map_err(e("lean/KLawC entry"))?.path());
        }
        ents.sort();
        for path in ents {
            let Some(name) = path
                .file_name()
                .and_then(|n| n.to_str())
                .map(str::to_string)
            else {
                continue;
            };
            if path.is_dir() {
                if !OWNED_DIRS.contains(&name.as_str()) && !module_top_dirs.contains(&name) {
                    rec.dir_counts
                        .insert(format!("lean/KLawC/{name}|lean|rec"), 0);
                }
            } else if name.ends_with(".lean") && !OWNED_FILES.contains(&name.as_str()) {
                let rel = format!("lean/KLawC/{name}");
                if !module_rels.contains(&rel) {
                    record_absent_expectation(rec, &rel);
                }
            }
        }
    }
    // lean/ 바로 아래 단일 .lean 파일(lakefile·KLawC.lean 제외)도 tables 모듈이 아니면 잔재다.
    let lean = out.join("lean");
    if lean.is_dir() {
        let rd = fs::read_dir(&lean).map_err(e("read lean"))?;
        let mut ents: Vec<PathBuf> = Vec::new();
        for ent in rd {
            ents.push(ent.map_err(e("lean entry"))?.path());
        }
        ents.sort();
        for path in ents {
            if path.is_dir() {
                continue;
            }
            let Some(name) = path
                .file_name()
                .and_then(|n| n.to_str())
                .map(str::to_string)
            else {
                continue;
            };
            if name.ends_with(".lean") && name != "lakefile.lean" && name != "KLawC.lean" {
                let rel = format!("lean/{name}");
                if !module_rels.contains(&rel) {
                    record_absent_expectation(rec, &rel);
                }
            }
        }
    }
    Ok(())
}

/// 부재·0개 기대값과 어긋난 잔재 파일 목록(기록 시점 경고용). 비어 있으면 기대 상태와 일치한다.
fn leftover_expectation_violations(out: &Path, rec: &StageRecord) -> Vec<String> {
    let mut bad: Vec<String> = Vec::new();
    for rel in &rec.absent_outputs {
        let p = out.join(rel);
        if p.exists() || fs::symlink_metadata(&p).is_ok() {
            bad.push(p.display().to_string());
        }
    }
    for (spec, &cnt) in &rec.dir_counts {
        if cnt != 0 {
            continue;
        }
        let (rel_dir, ext_opt, recursive) = parse_dir_count_spec(spec);
        let dir = out.join(rel_dir);
        if let Ok(files) =
            list_dir_matching_strict_ex(&dir, ext_opt, recursive, is_lean_rel_dir(rel_dir))
        {
            for r in files.iter().take(10) {
                bad.push(dir.join(r).display().to_string());
            }
            if files.len() > 10 {
                bad.push(format!("{} 외 {}개", dir.display(), files.len() - 10));
            }
        }
    }
    bad.sort();
    bad.dedup();
    bad
}

/// Lean 산출물을 소유한 단계 레코드들이 해시로 고정한 `lean/**/*.lean` 상대 경로 합집합.
/// 소유 단계 레코드가 하나라도 없으면(기록 실패로 생략) 합집합이 불완전하므로 `None` 이다.
/// 그 경우 다음 실행에서 해당 단계가 재실행되고 부모 스킵 연쇄가 끊겨 state 스킵과 빠른
/// 스킵이 모두 열리지 않으므로, 불완전한 총계를 고정하는 것보다 안전하다.
fn pinned_lean_outputs(stages: &BTreeMap<String, StageRecord>) -> Option<BTreeSet<String>> {
    let mut pinned = BTreeSet::new();
    for stage in ["emit", "tables", "norm_checks", "shards"] {
        let rec = stages.get(stage)?;
        for rel in rec.outputs.keys() {
            if rel.starts_with("lean/") && rel.ends_with(".lean") {
                pinned.insert(rel.clone());
            }
        }
    }
    Some(pinned)
}

/// 모듈 목록에 `root_mod`(`KLawC.Laws`·`KLawC.Refs`·`KLawC.Checks` 등) 모듈이 있으면
/// 각 구체 모듈 파일(`KLawC.<Dir>.<Name>` -> `lean/KLawC/<Dir>/<Name>.lean`) 존재를 필수로 고정하고,
/// `dir_rel` 전체 재귀 `.lean` 해시·계수를 기록하되 계수가 0이면 오류를 돌려준다 (`INV-03`, `INV-10`).
/// 모듈이 없으면 남은 파일이 잔재로 거부되도록 0을 돌려준다.
fn record_prefixed_module_dir_outputs(
    out: &Path,
    outputs: &mut BTreeMap<String, String>,
    stage_added_mods: &[Value],
    root_mod: &str,
    dir_rel: &str,
) -> R<usize> {
    let dot_prefix = format!("{root_mod}.");
    let mut has_mod = false;
    for mv in stage_added_mods {
        let Some(ms) = mv.as_str() else { continue };
        if ms == root_mod {
            has_mod = true;
        } else if let Some(rest) = ms.strip_prefix(&dot_prefix) {
            has_mod = true;
            if rest.is_empty()
                || rest.split('.').any(|seg| {
                    seg.is_empty() || seg == "." || seg == ".." || seg.contains(['/', '\\'])
                })
            {
                return Err(format!("안전하지 않은 Lean 모듈 이름 거부: {ms}"));
            }
            let rel = format!("lean/{}.lean", ms.replace('.', "/"));
            record_required_out_file(out, outputs, &rel)?;
        }
    }
    if !has_mod {
        return Ok(0);
    }
    let n = record_out_dir_files(out, outputs, dir_rel, Some("lean"), true)?;
    if n == 0 {
        return Err(format!(
            "{root_mod} 모듈이 있는데 {dir_rel} 에 .lean 파일이 0개다 (생산자 계약 위반)"
        ));
    }
    Ok(n)
}

/// emit 단계의 Lean 산출물을 기록한다(`--no-lean` 이 아닐 때). 실제 klaw-emit 생산자 계약
/// (`crates/klaw-emit/src/lib.rs`)의 산출물을 모듈 목록 기준으로 고정한다.
fn record_emit_lean_outputs(
    out: &Path,
    rec: &mut StageRecord,
    stage_added_mods: &[Value],
    emit_ran: bool,
) -> R<()> {
    if !(emit_ran || !stage_added_mods.is_empty() || has_core_lean_mods(stage_added_mods)) {
        // 조문 법령 0개 코퍼스(`prepare_emit_inputs == None`): 옛 잔재를 유효 산출물로
        // 고정하지 않고 부재·0개 계수를 기대값으로 기록한다 (#1017 B2 / N3).
        record_emit_not_ran_expectations(rec);
        return Ok(());
    }
    // 방출 입력 집계(`emit_inputs.json`)는 emit 이 실제로 돈 경우에만 생긴다(#1186 후속).
    // 해시로 고정해 warm 체크포인트 스킵 뒤 `stage_norm_checks` 가 요약에 다시 넣을 때
    // 파일이 사라지거나 바뀐 채 쓰이지 않게 한다(INV-03).
    record_required_out_file(out, &mut rec.outputs, "emit_inputs.json")?;
    // klaw-emit 생산자 계약: lakefile.toml·lean-toolchain·lake-manifest.json·커널 루트
    // Core/Theories/AuditCmd 를 쓴다. lakefile.lean 은 생산자가 쓰지 않는 선택 설정이라
    // 있으면 해시로, 없으면 부재로 고정한다.
    for f in [
        "lean/lakefile.toml",
        "lean/lean-toolchain",
        "lean/lake-manifest.json",
        "lean/KLawC/Core.lean",
        "lean/KLawC/Theories.lean",
        "lean/KLawC/AuditCmd.lean",
    ] {
        record_required_out_file(out, &mut rec.outputs, f)?;
    }
    record_optional_out_file(
        out,
        &mut rec.outputs,
        &mut rec.absent_outputs,
        "lean/lakefile.lean",
    )?;
    let n_core =
        record_out_dir_files(out, &mut rec.outputs, "lean/KLawC/Core", Some("lean"), true)?;
    let n_theories = record_out_dir_files(
        out,
        &mut rec.outputs,
        "lean/KLawC/Theories",
        Some("lean"),
        true,
    )?;
    // Laws·Refs 모듈이 있으면 각 구체 모듈 파일 존재와 디렉터리 계수 > 0 을 강제하고,
    // 모듈이 없으면 남은 파일이 잔재로 거부되도록 0개 계수를 건다 (`INV-03`, `INV-10`).
    let n_laws = record_prefixed_module_dir_outputs(
        out,
        &mut rec.outputs,
        stage_added_mods,
        "KLawC.Laws",
        "lean/KLawC/Laws",
    )?;
    let n_refs = record_prefixed_module_dir_outputs(
        out,
        &mut rec.outputs,
        stage_added_mods,
        "KLawC.Refs",
        "lean/KLawC/Refs",
    )?;
    for (module, rel) in [
        ("KLawC.Dates", "lean/KLawC/Dates.lean"),
        ("KLawC.Periods", "lean/KLawC/Periods.lean"),
    ] {
        if stage_added_mods.iter().any(|m| m.as_str() == Some(module)) {
            record_required_out_file(out, &mut rec.outputs, rel)?;
        } else {
            record_absent_expectation(rec, rel);
        }
    }
    rec.dir_counts
        .insert("lean/KLawC/Refs|lean|rec".into(), n_refs);
    rec.dir_counts
        .insert("lean/KLawC/Core|lean|rec".into(), n_core);
    rec.dir_counts
        .insert("lean/KLawC/Theories|lean|rec".into(), n_theories);
    rec.dir_counts
        .insert("lean/KLawC/Laws|lean|rec".into(), n_laws);
    Ok(())
}

/// 최종 Lean 트리 전체의 재귀 `.lean` 총계를 state 레코드에 고정한다 (`INV-03`, `INV-05`).
/// 기대값은 기록 시점에 열거한 실제 파일 수가 아니라 소유 단계들이 해시로 고정한 파일
/// 합집합의 크기다. 그래야 기록 시점에 이미 있던 미열거 잔재도, 기록 이후 주입된
/// 잔재(`lean/KLawC/Equivs/E1.lean`·`lean/KLawC/StaleSingle.lean`·`lean/Foreign.lean` 등
/// 어느 단계 레코드도 모르는 파일)도 총계 불일치로 검증에서 거부된다.
/// 반환값은 기록 시점에 고정 합집합 밖에 있던 실제 파일 목록(경고용)이다.
fn record_lean_tree_total(
    out: &Path,
    stages: &BTreeMap<String, StageRecord>,
    rec: &mut StageRecord,
) -> R<Vec<String>> {
    let Some(pinned) = pinned_lean_outputs(stages) else {
        return Ok(Vec::new());
    };
    rec.dir_counts.insert("lean|lean|rec".into(), pinned.len());
    let actual = list_dir_matching_strict_ex(&out.join("lean"), Some("lean"), true, true)
        .map_err(|x| format!("Lean 트리 전체 계수 실패: {x}"))?;
    let mut extras: Vec<String> = actual
        .iter()
        .map(|r| format!("lean/{}", r.to_string_lossy().replace('\\', "/")))
        .filter(|rel| !pinned.contains(rel))
        .collect();
    extras.sort();
    Ok(extras)
}

fn record_stage_after_exec_inner(
    b: &mut Build,
    stage: &str,
    stage_added_mods: &[Value],
) -> R<Option<StageRecord>> {
    let Some(sig) = b.stage_sigs.sig_for_stage(stage) else {
        return Ok(None);
    };
    let blobs_dir = b
        .ckpt
        .blobs_dir
        .as_ref()
        .ok_or_else(|| "ckpt blobs_dir 미초기화".to_string())?
        .clone();
    fs::create_dir_all(&blobs_dir).map_err(e("mkdir blobs_dir"))?;

    let mut rec = StageRecord {
        sig,
        ..Default::default()
    };

    match stage {
        "parse" => {
            let lp = b
                .laws_path
                .as_ref()
                .ok_or_else(|| "parse 단계 laws_path 부재".to_string())?;
            record_blob(&blobs_dir, &mut rec.blobs, "laws.jsonl", lp)?;
            let pm = ParseCkptMeta {
                laws: b
                    .laws
                    .iter()
                    .map(|l| LawMetaSerial {
                        id: l.id.clone(),
                        sha: l.sha.clone(),
                        ctx: l.ctx,
                        n_articles: l.n_articles,
                    })
                    .collect(),
                roundtrip_checked: b.roundtrip_checked,
                roundtrip_ok: b.roundtrip_ok,
                bad: b.bad.clone(),
                dup: b.dup.clone(),
                superseded: b.superseded.clone(),
                manifest_rows: b.manifest_rows.clone(),
                files_sha256: b
                    .files_sha256
                    .iter()
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect(),
                nfuture: b.nfuture,
                expiry_targets: b.expiry_targets,
                expiry_unmarked: b.expiry_unmarked,
                expiry_skipped: b.expiry_skipped.clone(),
                expiry_rows: b.expiry_rows.clone(),
                doc_stats: b.doc_stats.clone(),
            };
            rec.meta = serde_json::to_value(pm).map_err(e("parse meta to_value"))?;
        }
        "resolve" => {
            let rd = b
                .resolve_dir
                .as_ref()
                .ok_or_else(|| "resolve 단계 resolve_dir 부재".to_string())?;
            // 정당 부재 경계: refs/deleg/junyong 은 stage_resolve 자신이 읽어 없으면 단계가
            // 실패하고, annex 는 뒤 check 단계 입력이라 없으면 빌드가 실패한다. 즉 빈 코퍼스에서도
            // 파일은 존재(빈 파일)해야 하며, 부재는 생산자 계약 위반이라 기록 생략+경고가 맞다.
            for f in ["refs.jsonl", "deleg.jsonl", "junyong.jsonl", "annex.jsonl"] {
                record_blob(
                    &blobs_dir,
                    &mut rec.blobs,
                    &format!("resolve/{f}"),
                    &rd.join(f),
                )?;
            }
            let rm = ResolveCkptMeta {
                junyong_idx: b.junyong_idx.clone(),
                nrefs: b.nrefs,
                ndeleg: b.resolve_counts.map(|(_, nd)| nd),
                edges: b.edges.clone(),
            };
            rec.meta = serde_json::to_value(rm).map_err(e("resolve meta to_value"))?;
        }
        "incremental" => {
            // `OUT/incremental.json` 은 `stage_fast_unchanged` 가 매니페스트 갱신 없이 덮어쓰는 실행별 임시 상태 파일이므로
            // `absent_outputs`/`outputs` 에 고정하지 않고 전용 비공허 메타 마커로 기록한다.
            rec.meta = serde_json::json!({ "ephemeral_incremental": true });
        }
        "check" => {
            let rc = b
                .refs_checked
                .as_ref()
                .ok_or_else(|| "check 단계 refs_checked 부재".to_string())?;
            record_blob(&blobs_dir, &mut rec.blobs, "refs.checked.jsonl", rc)?;
            record_blob(
                &blobs_dir,
                &mut rec.blobs,
                "summary_check.json",
                &b.out.join("summary.json"),
            )?;
            record_required_out_file(&b.out, &mut rec.outputs, "faults.jsonl")?;
            record_required_out_file(&b.out, &mut rec.outputs, "expiry.jsonl")?;
            record_required_out_file(&b.out, &mut rec.outputs, "summary.json")?;
            if !b.trty_dirs.is_empty() {
                record_required_out_file(&b.out, &mut rec.outputs, "treaty_cites.jsonl")?;
            } else {
                rec.absent_outputs.push("treaty_cites.jsonl".into());
            }
            rec.meta = serde_json::to_value(CheckCkptMeta {
                faults_n: b.faults_n,
            })
            .map_err(e("check meta"))?;
        }
        "emit" => {
            if !b.a.no_lean {
                record_emit_lean_outputs(&b.out, &mut rec, stage_added_mods, b.emit_ran)?;
                if b.a.no_sem {
                    // --no-sem 빌드에서는 norm_checks 가 돌지 않아 emit 이 바꾼 summary.json 이
                    // 최종 상태다. check 레코드의 summary.json 해시는 emit 전 값이라 스킵 검증에서
                    // 면제되므로, 최종 해시를 emit 레코드에 고정해 warm 스킵 뒤 변조·누락을 막는다
                    // (#1187 blk-1, INV-03).
                    record_required_out_file(&b.out, &mut rec.outputs, "summary.json")?;
                }
            } else {
                // --no-lean 빌드도 Lean 산출물이 없어야 한다: 옛 잔재를 부재·0개 계수로 고정한다.
                record_emit_not_ran_expectations(&mut rec);
            }
            rec.meta = serde_json::to_value(EmitCkptMeta {
                emit_mods: stage_added_mods.to_vec(),
                emit_ran: b.emit_ran,
            })
            .map_err(e("emit meta"))?;
        }
        "tables" => {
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
                record_required_out_file(&b.out, &mut rec.outputs, f)?;
            }
            if !b.a.no_lean {
                record_tables_lean_outputs(&b.out, &mut rec, stage_added_mods)?;
            } else {
                // --no-lean 빌드는 어떤 단계도 Lean 을 만들지 않는다. lean/ 아래 .lean 잔재
                // 전체(tables 모듈 디렉터리·단일 파일 포함)를 0개 계수로 고정한다.
                rec.dir_counts.insert("lean|lean|rec".into(), 0);
            }
            rec.meta = serde_json::to_value(TablesCkptMeta {
                tables_mods: stage_added_mods.to_vec(),
            })
            .map_err(e("tables meta"))?;
        }
        "sem" => {
            if !b.a.no_sem {
                let rep = b
                    .rep
                    .as_ref()
                    .ok_or_else(|| "sem 단계 coverage rep 부재".to_string())?;
                let cov_blob = blobs_dir.join("sem_coverage.json");
                write_bytes(&cov_blob, &indent1(rep))?;
                let sha = sha256_file(&cov_blob.to_string_lossy()).map_err(e("sem cov sha"))?;
                rec.blobs.insert("sem_coverage.json".into(), sha);

                // 정당 부재 경계: typing/penalty 파일은 klaw-sem 에 출력 경로로 넘긴 것이고
                // 뒤 norm_checks 가 읽어 없으면 빌드가 실패한다. 빈 코퍼스에서도 빈 파일로
                // 존재해야 하며, 부재는 생산자 계약 위반이라 기록 생략+경고가 맞다.
                let tp = b
                    .typing_path
                    .as_ref()
                    .ok_or_else(|| "sem 단계 typing_path 부재".to_string())?;
                record_blob(&blobs_dir, &mut rec.blobs, "sem_typing.jsonl", tp)?;

                let (pen, pst) = b
                    .penalty
                    .as_ref()
                    .ok_or_else(|| "sem 단계 penalty 경로 부재".to_string())?;
                record_blob(&blobs_dir, &mut rec.blobs, "sem_penalty_targets.jsonl", pen)?;
                record_blob(&blobs_dir, &mut rec.blobs, "sem_penalty_stats.json", pst)?;

                if !b.out.join("shards").is_dir() || !b.out.join("sem").is_dir() {
                    return Err("sem 단계 shards/ 또는 sem/ 디렉터리 누락".into());
                }
                let n_sh = record_out_dir_files(&b.out, &mut rec.outputs, "shards", None, false)?;
                rec.dir_counts.insert("shards|".into(), n_sh);
                let n_sem =
                    record_out_dir_files(&b.out, &mut rec.outputs, "sem", Some("jsonl"), false)?;
                rec.dir_counts.insert("sem|jsonl".into(), n_sem);
            } else {
                // --no-sem: cleanup_sem_outputs 가 지우는 산출물과 sem/ 샤드 잔재를 부재·0개로 고정한다.
                for f in ["shards/.complete", "coverage.json", "typing.jsonl"] {
                    record_absent_expectation(&mut rec, f);
                }
                rec.dir_counts.insert("shards||rec".into(), 0);
                rec.dir_counts.insert("sem|jsonl|rec".into(), 0);
            }
            rec.meta = serde_json::to_value(SemCkptMeta {
                no_sem: b.a.no_sem,
                gpu_sem_report: b.gpu_sem_report.clone(),
            })
            .map_err(e("sem meta"))?;
        }
        "norm_checks" => {
            if !b.a.no_sem {
                record_blob(
                    &blobs_dir,
                    &mut rec.blobs,
                    "norm_coverage.json",
                    &b.out.join("coverage.json"),
                )?;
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
                    "summary.json",
                    "coverage.json",
                ] {
                    record_required_out_file(&b.out, &mut rec.outputs, f)?;
                }
                if !b.a.no_lean && has_core_lean_mods(&b.mods) {
                    // 핵심 모듈이 있어 klaw-emit checks/penalty 가 실제로 돌았다.
                    // check_symbols.json 은 검사 모듈 0개여도 klaw-emit checks 가 쓴다(빈 표).
                    record_optional_out_file(
                        &b.out,
                        &mut rec.outputs,
                        &mut rec.absent_outputs,
                        "check_symbols.json",
                    )?;
                    if stage_added_mods
                        .iter()
                        .any(|m| m.as_str() == Some("KLawC.PenaltyTargets"))
                    {
                        record_required_out_file(
                            &b.out,
                            &mut rec.outputs,
                            "lean/KLawC/PenaltyTargets.lean",
                        )?;
                    } else {
                        // 벌칙 대상 0행이면 PenaltyTargets 모듈이 없다. 남은 파일은 잔재다.
                        record_absent_expectation(&mut rec, "lean/KLawC/PenaltyTargets.lean");
                    }
                    let n_chk = record_prefixed_module_dir_outputs(
                        &b.out,
                        &mut rec.outputs,
                        stage_added_mods,
                        "KLawC.Checks",
                        "lean/KLawC/Checks",
                    )?;
                    rec.dir_counts
                        .insert("lean/KLawC/Checks|lean|rec".into(), n_chk);
                } else {
                    // 핵심 모듈 부재 또는 --no-lean: Checks/PenaltyTargets 를 만들지 않았으므로
                    // 옛 잔재를 해시로 고정하지 않고 부재·0개 기대값으로 기록한다.
                    record_norm_lean_not_ran_expectations(&mut rec);
                }
            } else {
                // --no-sem: norm 산출물 전체와 Lean 잔재를 부재·0개로 고정한다.
                // (cleanup_sem_outputs 가 대부분 지우지만, 지우지 못한 잔재는 여기서 드러난다.)
                for f in [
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
                    record_absent_expectation(&mut rec, f);
                }
                record_norm_lean_not_ran_expectations(&mut rec);
            }
            rec.meta = serde_json::to_value(NormCkptMeta {
                no_sem: b.a.no_sem,
                norm_mods: stage_added_mods.to_vec(),
            })
            .map_err(e("norm meta"))?;
        }
        "shards" => {
            if !b.a.no_sem {
                record_required_out_file(&b.out, &mut rec.outputs, "coverage.json")?;
            }
            if !b.a.no_lean && has_core_lean_mods(&b.mods) {
                record_required_out_file(&b.out, &mut rec.outputs, "lean/KLawC.lean")?;
                if shards_zero_is_legitimate(&b.mods) {
                    // 핵심 모듈뿐이면 샤드 0개가 정당하다(parse_shards_out 과 같은 기준).
                    // 남은 샤드 파일은 잔재로 거부한다.
                    rec.dir_counts
                        .insert("lean/KLawC/Shards|lean|rec".into(), 0);
                } else {
                    let n_sh = record_out_dir_files(
                        &b.out,
                        &mut rec.outputs,
                        "lean/KLawC/Shards",
                        Some("lean"),
                        true,
                    )?;
                    if n_sh == 0 {
                        return Err("shards 단계 Lean 샤드 파일 0개".into());
                    }
                    rec.dir_counts
                        .insert("lean/KLawC/Shards|lean|rec".into(), n_sh);
                }
            } else {
                // --no-lean 이거나 핵심 모듈이 없어 샤드를 만들지 않았다(--no-sem 여부와 무관).
                record_shards_not_ran_expectations(&mut rec);
            }
        }
        "state" => {
            record_required_out_file(&b.out, &mut rec.outputs, "state.json")?;
            if let Some(sd) = b.a.store.as_deref() {
                let sp = Path::new(sd);
                if !sp.is_dir() || !sp.join("laws_manifest.jsonl").is_file() {
                    return Err(format!(
                        "state 단계 --store 디렉터리 또는 laws_manifest.jsonl 누락: {}",
                        sp.display()
                    ));
                }
                let mut rels = Vec::new();
                let mut ancestors = BTreeSet::new();
                let mut had_err = false;
                collect_regular_files_checked(sp, sp, &mut ancestors, &mut rels, &mut had_err);
                if had_err {
                    return Err(format!("--store 디렉터리 재귀 탐색 실패: {}", sp.display()));
                }
                rels.sort();
                for r in rels {
                    let full = sp.join(&r);
                    let sha = sha256_file(&full.to_string_lossy()).map_err(e("store file sha"))?;
                    rec.store_outputs
                        .insert(r.to_string_lossy().replace('\\', "/"), sha);
                }
                rec.store_file_count = Some(rec.store_outputs.len());
            }
            // 최종 단계인 state 가 Lean 트리 전체 총계를 고정해, 어느 단계 레코드도
            // 열거하지 않은 잔재가 기록 이후 주입돼도 스킵·빠른 스킵이 열리지 않게 한다.
            let extras = record_lean_tree_total(&b.out, &b.ckpt.new_stages, &mut rec)?;
            if !extras.is_empty() {
                eprintln!(
                    "[주의] state 단계 Lean 트리에 소유 단계가 고정하지 않은 .lean 파일 {}개가 있습니다. 아래 파일을 삭제해야 다음 실행 스킵이 활성화됩니다: {}",
                    extras.len(),
                    extras.join(", ")
                );
            }
        }
        _ => return Ok(None),
    }

    Ok(Some(rec))
}

/// `KLAW_STRICT_STAGE_CKPT` 값 해석 (#1159, #1170 validNB-1).
/// 표준 참·거짓 토큰(#903)은 그대로 따르고, 비어 있지 않은 해석 불가 값은 경고 후
/// 엄격(true)으로 간주한다(fail-closed) — 운영자가 엄격 모드를 의도했을 수 있는데
/// 비엄격(false)으로 내려가 체크포인트 기록 실패를 경고만 남기고 넘기지 않게 한다.
/// 미설정·빈 값은 기본 비엄격(false).
pub(crate) fn parse_strict_stage_ckpt(raw: Option<&str>) -> bool {
    match raw.map(str::trim) {
        None | Some("") => false,
        Some(t) => match crate::parse_bool_token(t) {
            Some(v) => v,
            None => {
                eprintln!(
                    "klaw-build: KLAW_STRICT_STAGE_CKPT={t:?} 를 참·거짓으로 해석할 수 없어 엄격 모드(true)로 간주합니다"
                );
                true
            }
        },
    }
}

pub(crate) fn strict_stage_ckpt_enabled() -> bool {
    match std::env::var("KLAW_STRICT_STAGE_CKPT") {
        Ok(raw) => parse_strict_stage_ckpt(Some(&raw)),
        Err(std::env::VarError::NotPresent) => parse_strict_stage_ckpt(None),
        Err(std::env::VarError::NotUnicode(_)) => {
            eprintln!(
                "klaw-build: KLAW_STRICT_STAGE_CKPT 값이 UTF-8 이 아니어서 엄격 모드(true)로 간주합니다"
            );
            true
        }
    }
}

/// 단계가 성공적으로 실행된 직후 산출물 해시와 중간 블롭을 기록한다 (`#1017` B2 / N5, `#1159`).
/// 기본적으로 체크포인트 기록 실패는 경고 후 해당 단계 레코드를 생략(스킵 비활성화)하여 본 빌드를 중단시키지 않으며,
/// `KLAW_STRICT_STAGE_CKPT=1` 설정 시에는 즉시 오류로 실패시킨다.
pub fn record_stage_after_exec(b: &mut Build, stage: &str, stage_added_mods: &[Value]) -> R<()> {
    record_stage_after_exec_with_strict(
        b,
        stage,
        stage_added_mods,
        strict_stage_ckpt_enabled(),
    )
}

pub(crate) fn record_stage_after_exec_with_strict(
    b: &mut Build,
    stage: &str,
    stage_added_mods: &[Value],
    strict: bool,
) -> R<()> {
    if !b.ckpt.enabled {
        return Ok(());
    }
    match record_stage_after_exec_inner(b, stage, stage_added_mods) {
        Ok(Some(rec)) => {
            // 부재·0개 기대값과 어긋난 잔재가 있으면 기록은 유지하되(잔재를 지우면 바로
            // 검증이 풀린다) 어떤 파일을 지워야 스킵이 활성화되는지 명시 경고한다.
            // 경고 없이 두면 검증 실패로 스킵만 영구히 꺼진 채 이유가 묻힌다.
            let leftovers = leftover_expectation_violations(&b.out, &rec);
            if !leftovers.is_empty() {
                eprintln!(
                    "[주의] {stage} 단계 잔재 산출물 {}개가 부재 기대값과 어긋납니다. 아래 파일을 삭제해야 다음 실행 스킵이 활성화됩니다: {}",
                    leftovers.len(),
                    leftovers.join(", ")
                );
            }
            b.ckpt.record_failed_stages.remove(stage);
            b.ckpt.new_stages.insert(stage.to_string(), rec);
            Ok(())
        }
        Ok(None) => Ok(()),
        Err(err) => {
            b.ckpt.new_stages.remove(stage);
            b.ckpt.record_failed_stages.insert(stage.to_string());
            if strict {
                Err(err)
            } else {
                eprintln!(
                    "[주의] {stage} 단계 체크포인트 기록 생략 ({err}) — 빌드는 계속하며 다음 실행 스킵 대상에서 제외합니다"
                );
                Ok(())
            }
        }
    }
}

fn acquire_manifest_exclusive_lock(ckpt_root: &Path) -> R<fs::File> {
    let lock_p = ckpt_root.join(".manifest.lock");
    let f = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .open(&lock_p)
        .map_err(|x| format!("stage_ckpt 잠금 파일 열기 실패 ({}): {x}", lock_p.display()))?;
    let deadline = Instant::now() + MANIFEST_LOCK_TIMEOUT;
    loop {
        match f.try_lock() {
            Ok(()) => return Ok(f),
            Err(std::fs::TryLockError::WouldBlock) => {
                if Instant::now() >= deadline {
                    return Err(format!(
                        "stage_ckpt/.manifest.lock 배타 잠금 시간 초과 ({}s): {}",
                        MANIFEST_LOCK_TIMEOUT.as_secs(),
                        lock_p.display()
                    ));
                }
                std::thread::sleep(Duration::from_millis(15));
            }
            Err(std::fs::TryLockError::Error(x)) => {
                return Err(format!(
                    "stage_ckpt/.manifest.lock 배타 잠금 실패 ({}): {x}",
                    lock_p.display()
                ));
            }
        }
    }
}

/// 빌드 성공 완료 시 `.manifest.lock` 배타 잠금 아래 `<cache>/stage_ckpt/manifest.json` 에 원자적으로 병합·기록한다 (`INV-07`, `#1017` B6).
pub fn flush_manifest(b: &mut Build) -> R<()> {
    if !b.ckpt.enabled {
        return Ok(());
    }
    let Some(cd) = b.cache_dir.as_deref() else {
        return Ok(());
    };
    if b.rep
        .as_ref()
        .and_then(|r| r.get("errors"))
        .and_then(|e| e.as_object())
        .is_some_and(|m| !m.is_empty())
    {
        return Ok(());
    }
    let mut input_sha = b.ckpt.cur_input_sha.clone();
    if input_sha.is_empty() {
        for (k, v) in &b.files_sha256 {
            input_sha.insert(k.clone(), v.clone());
        }
    }
    let mut input_meta = BTreeMap::new();
    for k in input_sha.keys() {
        if let Some(g) = b.files_meta.get(k) {
            input_meta.insert(k.clone(), (*g).into());
        }
    }
    let slice_ckpt = SliceCkpt {
        last_flush_unix_ms: 0,
        input_files_sha256: input_sha,
        input_files_meta: input_meta,
        stages: b.ckpt.new_stages.clone(),
    };
    flush_slice_to_manifest_locked_with_exclusions(
        cd,
        &b.ckpt.slice_key,
        slice_ckpt,
        &b.ckpt.record_failed_stages,
    )
}

/// `record_stage_after_exec` 와 동일한 실패 정책으로 `stage_ckpt/manifest.json` 을 기록한다 (`#1159`).
/// 기본 모드(`KLAW_STRICT_STAGE_CKPT=0`/미설정)에서는 매니페스트 잠금·쓰기 실패 시 경고를 남기고
/// 본 빌드를 계속 진행하며(미기록 단계는 다음 실행 스킵 비활성화),
/// `KLAW_STRICT_STAGE_CKPT=1` 설정 시에는 즉시 오류(`[ckpt:manifest] ...`)로 빌드를 실패시킨다.
pub fn flush_manifest_with_policy(b: &mut Build, context: &str) -> R<()> {
    flush_manifest_with_strict(b, context, strict_stage_ckpt_enabled())
}

pub(crate) fn flush_manifest_with_strict(b: &mut Build, context: &str, strict: bool) -> R<()> {
    match flush_manifest(b) {
        Ok(()) => Ok(()),
        Err(err) => {
            if strict {
                Err(format!("[ckpt:manifest] {err}"))
            } else {
                // 공유 `--cache-dir` 의 다른 슬라이스 빌드가 기록한 `manifest.json` 을 잠금 없이 지우지 않는다.
                // 이전 매니페스트 레코드가 남아 있어도 다음 실행에서 `cur_input_sha`·`want_sig`·산출물/블롭 SHA-256
                // 전수 대조가 불일치 레코드를 거부하므로 과소무효화 없이 해당 슬라이스의 신규 스킵 영속화만 생략된다.
                eprintln!(
                    "[주의] {context} stage_ckpt/manifest.json 기록 생략 ({err}) — 빌드는 계속하며 다음 실행 스킵 영속화를 생략합니다"
                );
                Ok(())
            }
        }
    }
}

/// 슬라이스 키 형식(64-hex SHA-256)인지. GC 가 지울 디렉터리 이름을 이 형식으로 제한해
/// 매니페스트·캐시 디렉터리에 섞인 외부 이름이 삭제 대상이 되지 않게 한다.
fn is_slice_key_name(name: &str) -> bool {
    name.len() == 64
        && name
            .bytes()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
}

/// 디렉터리와 그 아래 항목들의 최신 mtime(ms). 블롭 파일 내용 수정은 디렉터리 자체
/// mtime 을 갱신하지 않으므로 재귀로 봐야 오래 도는 다른 빌드의 블롭을 지우지 않는다.
/// 심링크는 따라가지 않고 링크 자체 mtime 만 본다. 읽기 실패 시 `None`(보존 방향).
/// epoch 이전 mtime 은 `None` 으로 접지 않고 가장 오래된 시각 `0` 으로 센다 — 접으면
/// 호출부가 「방금 수정됨」으로 오인해 고아 디렉터리가 영원히 수거되지 않는다(#929).
fn newest_mtime_ms(path: &Path) -> Option<u64> {
    let md = fs::symlink_metadata(path).ok()?;
    let mut newest = md.modified().ok().map(|t| {
        t.duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0)
    })?;
    if md.is_dir() {
        for ent in fs::read_dir(path).ok()? {
            let ent = ent.ok()?;
            newest = newest.max(newest_mtime_ms(&ent.path())?);
        }
    }
    Some(newest)
}

/// 매니페스트에 없는 블롭 디렉터리 중 유예 기간(`BLOB_GC_GRACE_MS`)이 지난 것을 지운다.
/// 호출자는 매니페스트 배타 잠금을 쥐고 있어야 한다. 최근 수정된 고아는 다른 빌드가 쓰는
/// 중일 수 있어 남기며, 다음 flush 에서 유예가 지나면 정리된다. 유예 판정은 디렉터리
/// 자체가 아니라 재귀 최신 mtime 기준이다. `BLOB_GC_FUTURE_SKEW_MS` 를 넘는 미래 mtime 은
/// 시계를 믿을 수 없으므로 가장 오래된 것으로 취급해 유예에 영구히 면제되지 않게
/// 한다(#929). `now_unix_ms == 0`(시계가 epoch 이전으로 접힌 값)이면 정상 mtime 이
/// 전부 「먼 미래」로 보여 유예 안 고아까지 수거되므로 판정을 건너뛰고 보존한다
/// (#1252 후속). 삭제 실패는 경고만 하고 빌드를 막지 않는다(다음 flush 에서 재시도된다).
fn gc_orphan_blob_dirs(
    ckpt_root: &Path,
    keep: &BTreeSet<String>,
    now_unix_ms: u64,
    grace_ms: u64,
) -> usize {
    // 깨진 시계(now == 0)에서는 모든 정상 mtime 이 `BLOB_GC_FUTURE_SKEW_MS` 를 넘는
    // 미래로 보여 최근 고아까지 수거된다. 아무것도 지우지 않는 보존 방향으로 건너뛴다.
    if now_unix_ms == 0 {
        return 0;
    }
    let blobs_root = ckpt_root.join("blobs");
    let Ok(rd) = fs::read_dir(&blobs_root) else {
        return 0;
    };
    let mut removed = 0usize;
    for ent in rd.flatten() {
        let name = ent.file_name().to_string_lossy().into_owned();
        if keep.contains(&name) || !is_slice_key_name(&name) {
            continue;
        }
        let path = ent.path();
        let Ok(md) = fs::symlink_metadata(&path) else {
            continue;
        };
        if !md.is_dir() {
            continue;
        }
        let modified_ms = newest_mtime_ms(&path).unwrap_or(now_unix_ms);
        // 시계가 앞으로 튄 순간 만들어진 미래 mtime 은 `now - modified` 를 0 으로 만들어
        // 고아 디렉터리를 유예 기간 뒤에도 영원히 남긴다. 60초를 넘는 미래 시각은 믿을 수
        // 없는 값이라 가장 오래된 것으로 취급해 수거한다(#929).
        let far_future = modified_ms.saturating_sub(now_unix_ms) > BLOB_GC_FUTURE_SKEW_MS;
        if !far_future && now_unix_ms.saturating_sub(modified_ms) < grace_ms {
            continue;
        }
        match fs::remove_dir_all(&path) {
            Ok(()) => removed += 1,
            Err(x) => {
                eprintln!(
                    "[주의] 축출된 stage_ckpt 블롭 디렉터리 정리 실패 ({}): {x}",
                    path.display()
                );
            }
        }
    }
    removed
}

#[cfg(test)]
fn flush_slice_to_manifest_locked(
    cache_dir: &Path,
    slice_key: &str,
    slice_ckpt: SliceCkpt,
) -> R<()> {
    flush_slice_to_manifest_locked_with_exclusions(
        cache_dir,
        slice_key,
        slice_ckpt,
        &BTreeSet::new(),
    )
}

fn flush_slice_to_manifest_locked_with_exclusions(
    cache_dir: &Path,
    slice_key: &str,
    slice_ckpt: SliceCkpt,
    failed_stages: &BTreeSet<String>,
) -> R<()> {
    let ckpt_root = cache_dir.join("stage_ckpt");
    fs::create_dir_all(&ckpt_root).map_err(e("mkdir stage_ckpt"))?;
    let _guard = acquire_manifest_exclusive_lock(&ckpt_root)?;
    let mp = ckpt_root.join("manifest.json");
    let mut manifest = load_manifest_warn(cache_dir).unwrap_or(CkptManifest {
        schema: CKPT_SCHEMA,
        slices: BTreeMap::new(),
    });
    manifest.schema = CKPT_SCHEMA;
    let mut slice_ckpt = slice_ckpt;
    // 부분 재실행 flush 가 이전 매니페스트의 후단 단계 레코드를 지우지 않게 병합하되,
    // 병합은 양쪽 입력 해시가 비어 있지 않고 일치할 때만 허용한다. 입력이 바뀌었거나
    // 어느 한쪽 해시가 비어 있으면 이전 단계 레코드는 낡은 입력의 산출물을 가리킬 수
    // 있으므로 병합하지 않고 과잉무효화한다 (BLK-1, #1170). 이번 실행에서 기록에 실패한
    // 단계(`failed_stages`)도 이전 레코드를 되살리지 않고 제거해 다음 실행 스킵을
    // 확실히 비활성화한다 (#1159). 빈 해시 flush 가 이전 해시를 상속하던 폴백(Mut-D)은
    // 낡은 해시 아래 단계 레코드를 되살리는 경로라 제거했다.
    if let Some(prev) = manifest.slices.get(slice_key) {
        let same_inputs = !slice_ckpt.input_files_sha256.is_empty()
            && slice_ckpt.input_files_sha256 == prev.input_files_sha256;
        if same_inputs {
            for (stage, rec) in &prev.stages {
                if failed_stages.contains(stage) {
                    continue;
                }
                slice_ckpt
                    .stages
                    .entry(stage.clone())
                    .or_insert_with(|| rec.clone());
            }
            // 해시가 같음이 확인된 경우에만, 이번 flush 에 메타가 없을 때 이전 메타를
            // 이어받아 다음 실행의 mtime 가드 재해싱을 피한다.
            if slice_ckpt.input_files_meta.is_empty() {
                slice_ckpt.input_files_meta = prev.input_files_meta.clone();
            }
        }
    }
    slice_ckpt.last_flush_unix_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    manifest.slices.insert(slice_key.to_string(), slice_ckpt);
    // MAX_SLICES 상한: 방금 flush 한 슬라이스는 남기고 오래된 순서(LRU)로 축출한다.
    // 축출된 슬라이스의 블롭 디렉터리는 아래 GC 가 유예 기간 경과 후 잠금 아래에서 정리한다.
    while manifest.slices.len() > MAX_SLICES {
        let victim = manifest
            .slices
            .iter()
            .filter(|(k, _)| k.as_str() != slice_key)
            .min_by(|(ka, a), (kb, b)| {
                a.last_flush_unix_ms
                    .cmp(&b.last_flush_unix_ms)
                    .then_with(|| ka.cmp(kb))
            })
            .map(|(k, _)| k.clone());
        let Some(victim) = victim else {
            break;
        };
        manifest.slices.remove(&victim);
    }

    let body = serde_json::to_vec_pretty(&manifest).map_err(e("serialize stage_ckpt manifest"))?;
    let tmp = unique_tmp_path(&mp);
    let tmp_write = (|| -> R<()> {
        let mut f = create_new_file(&tmp)?;
        f.write_all(&body)
            .map_err(e("write stage_ckpt manifest tmp"))?;
        f.sync_all().map_err(e("sync stage_ckpt manifest tmp"))?;
        Ok(())
    })();
    if let Err(err) = tmp_write {
        // write_all/sync_all 부분 실패(예: ENOSPC)로 남은 부분 tmp 파일도 정리한다 (#1170).
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    fs::rename(&tmp, &mp).map_err(|x| {
        let _ = fs::remove_file(&tmp);
        format!("rename stage_ckpt manifest: {x}")
    })?;
    #[cfg(unix)]
    if let Ok(dir) = fs::File::open(&ckpt_root) {
        let _ = dir.sync_all();
    }
    // 매니페스트에서 축출된 슬라이스와 과거 고아 블롭을 정리해 캐시 디스크 성장을 묶는다.
    // 유예 기간 안의 고아는 다른 빌드가 쓰는 중일 수 있어 다음 flush 로 미룬다.
    let keep: BTreeSet<String> = manifest.slices.keys().cloned().collect();
    let now_unix_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    gc_orphan_blob_dirs(&ckpt_root, &keep, now_unix_ms, BLOB_GC_GRACE_MS);
    Ok(())
}

pub fn any_emit_tables_sem_may_skip(b: &Build) -> bool {
    if !b.ckpt.enabled || !b.a.incremental {
        return false;
    }
    let Some(sl) = b.ckpt.prev_slice.as_ref() else {
        return false;
    };
    for st in ["emit", "tables", "sem"] {
        if parents_skipped(b, st) {
            if let (Some(want), Some(rec)) = (b.stage_sigs.sig_for_stage(st), sl.stages.get(st)) {
                if rec.sig == want && !rec.is_vacuous() {
                    return true;
                }
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_bin_sigs() -> BinSigMap {
        let mut entries = BTreeMap::new();
        let mut tbl_subs = BTreeMap::new();
        for k in TABLES_STAGE_SUB_KEYS {
            tbl_subs.insert(k.to_string(), format!("{k}_v1"));
        }
        tbl_subs.insert("ktrty".to_string(), "ktrty_v1".to_string());
        entries.insert(
            "klaw-tables".into(),
            BinSigEntry::Semantic {
                bin: "klaw-tables".into(),
                code_sem_hash: "tbl_all_v1".into(),
                sub_hashes: tbl_subs,
                data_hashes: BTreeMap::new(),
            },
        );
        let mut num_subs = BTreeMap::new();
        num_subs.insert("fines".into(), "fines_v1".into());
        entries.insert(
            "klaw-num".into(),
            BinSigEntry::Semantic {
                bin: "klaw-num".into(),
                code_sem_hash: "num_all_v1".into(),
                sub_hashes: num_subs,
                data_hashes: BTreeMap::new(),
            },
        );
        let mut emit_subs = BTreeMap::new();
        emit_subs.insert("laws_refs".into(), "lr_v1".into());
        emit_subs.insert("checks_shards".into(), "cs_v1".into());
        entries.insert(
            "klaw-emit".into(),
            BinSigEntry::Semantic {
                bin: "klaw-emit".into(),
                code_sem_hash: "emit_all_v1".into(),
                sub_hashes: emit_subs,
                data_hashes: BTreeMap::new(),
            },
        );
        let mut sem_subs = BTreeMap::new();
        sem_subs.insert("rec".into(), "sem_rec_v1".into());
        sem_subs.insert("worker".into(), "sem_w_v1".into());
        entries.insert(
            "klaw-sem".into(),
            BinSigEntry::Semantic {
                bin: "klaw-sem".into(),
                code_sem_hash: "sem_all_v1".into(),
                sub_hashes: sem_subs,
                data_hashes: BTreeMap::new(),
            },
        );
        BinSigMap { entries }
    }

    fn compute_with<'a>(
        bs: &'a BinSigMap,
        ordin_shard: Option<&'a str>,
        gpu_mode: &'a str,
        has_trty: bool,
    ) -> StageSigs {
        StageSigs::compute(&StageSigInputs {
            parse_cache_ver_base: "pv1",
            parse_ctx_ver_base: "cv1",
            build_src_hash: "bsh1",
            raw: "raw_dir",
            part: "",
            context: "",
            date: "20261219",
            eff_date: "20261219",
            detc: "",
            prec: "",
            trty: if has_trty { "trty_dir" } else { "" },
            has_trty,
            no_lean: false,
            no_sem: false,
            np_layer: Some(false),
            latest_mst: false,
            doc: "",
            ordin_shard,
            gpu_mode,
            python: "python3",
            ksem: "",
            parse_cache: "",
            parse_cache_readonly: false,
            files_sha: "",
            cache_dir: "cache",
            ord_deleg_sig: "",
            knp_hash: "knp1",
            kiwi_args_json: "null",
            kb_salt_hex: "",
            lean_src: "",
            lean_toolchain: "leanprover/lean4:v4.35.0",
            group_schema: "2",
            store_dir: Some("store"),
            bin_sigs: bs,
        })
    }

    #[test]
    fn inv10_b1_b3_ordin_shard_gpu_mode_and_real_subhash_schema_isolation() {
        let bs1 = sample_bin_sigs();
        let base = compute_with(&bs1, None, "off", false);
        let shard_p00 = compute_with(&bs1, Some("p00"), "off", false);
        let shard_p01 = compute_with(&bs1, Some("p01"), "off", false);
        assert_ne!(
            base.laws_set, shard_p00.laws_set,
            "--ordin-shard must change laws_set"
        );
        assert_ne!(shard_p00.laws_set, shard_p01.laws_set);
        assert_ne!(base.resolve, shard_p00.resolve);
        assert_ne!(base.store, shard_p00.store);

        let gpu_on = compute_with(&bs1, None, "on", false);
        assert_eq!(
            base.laws_set, gpu_on.laws_set,
            "--gpu must not invalidate laws_set/parse"
        );
        assert_eq!(
            base.tables, gpu_on.tables,
            "--gpu must not invalidate tables"
        );
        assert_ne!(
            base.emit_laws, gpu_on.emit_laws,
            "--gpu must change emit_laws"
        );
        assert_ne!(base.sem, gpu_on.sem, "--gpu must change sem");
        assert_ne!(base.norm, gpu_on.norm, "--gpu must change norm");
        assert_ne!(base.store, gpu_on.store, "--gpu must change store");

        // B3: ktrty sub-hash only change must NOT invalidate `tables` (or `check` when has_trty=false),
        // AND MUST invalidate `check` when has_trty=true!
        let mut bs_ktrty = bs1.clone();
        if let Some(BinSigEntry::Semantic {
            code_sem_hash,
            sub_hashes,
            ..
        }) = bs_ktrty.entries.get_mut("klaw-tables")
        {
            *code_sem_hash = "tbl_all_v2_ktrty_only".into();
            sub_hashes.insert("ktrty".into(), "ktrty_v2".into());
        }
        let no_trty_after = compute_with(&bs_ktrty, None, "off", false);
        assert_eq!(
            base.tables, no_trty_after.tables,
            "ktrty-only sub-hash change must NOT invalidate tables stage (proves real ktax..khours keys hit multi_subs_or_full)"
        );
        assert_eq!(base.check, no_trty_after.check);

        let with_trty_before = compute_with(&bs1, None, "off", true);
        let with_trty_after = compute_with(&bs_ktrty, None, "off", true);
        assert_ne!(
            with_trty_before.check, with_trty_after.check,
            "ktrty sub-hash change MUST invalidate check when has_trty=true"
        );

        // B3: klaw-num fines sub-hash vs core hash routing
        let mut bs_fines = bs1.clone();
        if let Some(BinSigEntry::Semantic { sub_hashes, .. }) = bs_fines.entries.get_mut("klaw-num")
        {
            sub_hashes.insert("fines".into(), "fines_v2".into());
        }
        let after_fines = compute_with(&bs_fines, None, "off", false);
        assert_ne!(
            base.norm, after_fines.norm,
            "klaw-num fines change must invalidate norm"
        );
    }

    #[test]
    fn inv10_b3_real_klaw_emit_cache_sig_schema_contract() {
        // Build or invoke real workspace `klaw-emit --cache-sig` and verify parse_cache_sig_stdout contract
        let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let ws_root = manifest_dir.parent().and_then(|p| p.parent()).unwrap();
        let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
        let out = Command::new(&cargo)
            .current_dir(ws_root)
            .args([
                "run",
                "--locked",
                "--quiet",
                "-p",
                "klaw-emit",
                "--",
                "--cache-sig",
            ])
            .output()
            .expect("cargo run -p klaw-emit -- --cache-sig");
        assert!(
            out.status.success(),
            "klaw-emit --cache-sig failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let parsed = parse_cache_sig_stdout(&out.stdout, "klaw-emit")
            .expect("real klaw-emit --cache-sig must parse cleanly");
        assert!(
            parse_cache_sig_stdout(&out.stdout, "klaw-norm").is_none(),
            "mismatched expected_bin must be rejected"
        );
        match parsed {
            BinSigEntry::Semantic {
                bin, sub_hashes, ..
            } => {
                assert_eq!(bin, "klaw-emit");
                assert!(sub_hashes.contains_key("laws_refs"));
                assert!(sub_hashes.contains_key("checks_shards"));
            }
            other => panic!("expected Semantic entry, got {other:?}"),
        }
    }

    #[test]
    fn inv07_b5_probe_timeout_stdout_cap_expected_bin_and_kernel_fail_closed() {
        let dir = std::env::temp_dir().join(format!(
            "klaw_ckpt_b5_{}_{}",
            std::process::id(),
            NONCE_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        // 1) >64 KiB stdout cap & wrong bin name rejection
        let huge_json = format!(
            "{{\"bin\":\"klaw-xml\",\"schema\":1,\"code_sem_hash\":\"h1\",\"sub_hashes\":{{\"pad\":\"{}\"}},\"data_hashes\":{{}}}}",
            "x".repeat(PROBE_STDOUT_CAP_BYTES + 128)
        );
        assert!(parse_cache_sig_stdout(huge_json.as_bytes(), "klaw-xml").is_none());
        let wrong_bin = br#"{"bin":"klaw-other","schema":1,"code_sem_hash":"h1","sub_hashes":{},"data_hashes":{}}"#;
        assert!(parse_cache_sig_stdout(wrong_bin, "klaw-xml").is_none());

        // 2) Hung binary timeout -> killed and falls back to streaming content_sha256
        let hung_rs = dir.join("hung_probe.rs");
        fs::write(
            &hung_rs,
            r#"fn main() { std::thread::sleep(std::time::Duration::from_secs(30)); }"#,
        )
        .unwrap();
        let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".into());
        let hung_exe = dir.join(format!("klaw-hung{}", std::env::consts::EXE_SUFFIX));
        let st = Command::new(&rustc)
            .arg("--edition=2021")
            .arg(&hung_rs)
            .arg("-o")
            .arg(&hung_exe)
            .status()
            .unwrap();
        assert!(st.success());
        let t0 = Instant::now();
        let fb = probe_one_bin_with_timeout(
            "klaw-hung",
            &hung_exe.to_string_lossy(),
            Duration::from_millis(150),
        );
        assert!(
            t0.elapsed() < Duration::from_secs(5),
            "hung probe must terminate promptly"
        );
        match fb {
            BinSigEntry::Fallback { content_sha256, .. } => {
                assert_eq!(
                    content_sha256.len(),
                    64,
                    "fallback must compute full SHA-256"
                );
            }
            other => panic!("expected Fallback on timeout, got {other:?}"),
        }

        // 3) Unix symlink cycle in hash_lean_kernel_tree -> unique non-reusable fail-closed nonce
        #[cfg(unix)]
        {
            let kdir = dir.join("kernel_cycle");
            fs::create_dir_all(&kdir).unwrap();
            fs::write(kdir.join("Core.lean"), "-- core\n").unwrap();
            std::os::unix::fs::symlink(&kdir, kdir.join("loop")).unwrap();
            let h1 = hash_lean_kernel_tree(&kdir.to_string_lossy());
            let h2 = hash_lean_kernel_tree(&kdir.to_string_lossy());
            assert!(h1.starts_with("fail_closed_nonce:"));
            assert_ne!(
                h1, h2,
                "fail-closed nonces must never collide across invocations"
            );
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn inv07_b6_concurrent_flush_manifest_preserves_all_slices() {
        let dir = std::env::temp_dir().join(format!(
            "klaw_ckpt_b6_lock_{}_{}",
            std::process::id(),
            NONCE_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        std::thread::scope(|sc| {
            for idx in 0..8usize {
                let cd = dir.clone();
                sc.spawn(move || {
                    let mut stages = BTreeMap::new();
                    let mut outputs = BTreeMap::new();
                    outputs.insert("state.json".into(), format!("sha_{idx:02}"));
                    stages.insert(
                        "state".into(),
                        StageRecord {
                            sig: format!("sig_{idx:02}"),
                            outputs,
                            ..Default::default()
                        },
                    );
                    let sl = SliceCkpt {
                        stages,
                        ..Default::default()
                    };
                    let sk = sha256_strs(&["slice_test", &idx.to_string()]);
                    flush_slice_to_manifest_locked(&cd, &sk, sl).unwrap();
                });
            }
        });

        let loaded = load_manifest_warn(&dir).expect("manifest must load cleanly");
        assert_eq!(
            loaded.slices.len(),
            8,
            "all 8 concurrent slice flushes must be preserved under .manifest.lock without lost updates"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn inv07_b1_b2_recursive_dirs_grandchild_pipe_and_zero_law_expectations() {
        let dir = std::env::temp_dir().join(format!(
            "klaw_ckpt_b1_b2_extra_{}_{}",
            std::process::id(),
            NONCE_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let blobs = dir.join("blobs");
        fs::create_dir_all(&blobs).unwrap();

        // 1) Laws/Checks/Shards 재귀 계수: 하위 디렉터리·심링크 잔재까지 검출한다 (B1).
        let base = dir.join("out_dirs");
        fs::create_dir_all(base.join("lean/KLawC/Laws")).unwrap();
        fs::write(base.join("lean/KLawC/Laws/B000.lean"), "-- b\n").unwrap();
        let mut outputs = BTreeMap::new();
        let n = record_out_dir_files(&base, &mut outputs, "lean/KLawC/Laws", Some("lean"), true)
            .unwrap();
        assert_eq!(n, 1);
        let mut rec = StageRecord {
            sig: "sig_emit".into(),
            outputs,
            ..Default::default()
        };
        rec.dir_counts.insert("lean/KLawC/Laws|lean|rec".into(), n);
        assert!(
            verify_stage_record_artifacts(&base, &blobs, None, &rec, false, false).is_ok(),
            "clean recursive Laws record must verify"
        );
        fs::create_dir_all(base.join("lean/KLawC/Laws/sub")).unwrap();
        fs::write(base.join("lean/KLawC/Laws/sub/Stale.lean"), "-- stale\n").unwrap();
        assert!(
            verify_stage_record_artifacts(&base, &blobs, None, &rec, false, false).is_err(),
            "nested stale .lean under Laws must fail recursive dir_counts verification"
        );
        fs::remove_dir_all(base.join("lean/KLawC/Laws/sub")).unwrap();
        #[cfg(unix)]
        {
            let tgt = dir.join("target_stale.lean");
            fs::write(&tgt, "-- target\n").unwrap();
            std::os::unix::fs::symlink(&tgt, base.join("lean/KLawC/Laws/Link.lean")).unwrap();
            assert!(
                verify_stage_record_artifacts(&base, &blobs, None, &rec, false, false).is_err(),
                "symlinked stale .lean under Laws must fail recursive dir_counts verification"
            );
            fs::remove_file(base.join("lean/KLawC/Laws/Link.lean")).unwrap();
        }

        let tb = dir.join("out_tables");
        fs::create_dir_all(tb.join("lean/KLawC/Brackets")).unwrap();
        fs::write(tb.join("lean/KLawC/Brackets/B1.lean"), "-- b1\n").unwrap();
        let mut t_out = BTreeMap::new();
        let tn = record_out_dir_files(&tb, &mut t_out, "lean/KLawC/Brackets", Some("lean"), true)
            .unwrap();
        let mut t_rec = StageRecord {
            sig: "sig_tables".into(),
            outputs: t_out,
            ..Default::default()
        };
        t_rec
            .dir_counts
            .insert("lean/KLawC/Brackets|lean|rec".into(), tn);
        assert!(verify_stage_record_artifacts(&tb, &blobs, None, &t_rec, false, false).is_ok());
        fs::create_dir_all(tb.join("lean/KLawC/Brackets/sub")).unwrap();
        fs::write(tb.join("lean/KLawC/Brackets/sub/Stale.lean"), "-- stale\n").unwrap();
        assert!(
            verify_stage_record_artifacts(&tb, &blobs, None, &t_rec, false, false).is_err(),
            "stale .lean under tables module dir must be rejected"
        );

        // 2) 조문 법령 0개 emit / no-core shards: 옛 잔재는 유효 산출물로 고정되지 않고 거부된다 (A1).
        let out_e = dir.join("out_emit_zero");
        fs::create_dir_all(out_e.join("lean/KLawC/Core")).unwrap();
        fs::create_dir_all(out_e.join("lean/KLawC/Laws")).unwrap();
        fs::write(out_e.join("lean/lakefile.lean"), "-- stale\n").unwrap();
        fs::write(out_e.join("lean/KLawC/Core.lean"), "-- stale\n").unwrap();
        fs::write(out_e.join("lean/KLawC/Laws/B000.lean"), "-- stale\n").unwrap();
        let mut e_rec = StageRecord {
            sig: "sig_emit_zero".into(),
            ..Default::default()
        };
        record_emit_not_ran_expectations(&mut e_rec);
        assert!(!e_rec.is_vacuous());
        assert!(
            verify_stage_record_artifacts(&out_e, &blobs, None, &e_rec, false, false).is_err(),
            "0-law emit leftover Lean files must fail absent/zero-count expectations"
        );
        fs::remove_dir_all(out_e.join("lean")).unwrap();
        assert!(
            verify_stage_record_artifacts(&out_e, &blobs, None, &e_rec, false, false).is_ok(),
            "0-law emit with no leftovers must verify"
        );

        let out_s = dir.join("out_shards_none");
        fs::create_dir_all(out_s.join("lean/KLawC/Shards")).unwrap();
        fs::write(out_s.join("lean/KLawC.lean"), "-- stale\n").unwrap();
        fs::write(out_s.join("lean/KLawC/Shards/S000.lean"), "-- stale\n").unwrap();
        let mut s_rec = StageRecord {
            sig: "sig_shards_none".into(),
            ..Default::default()
        };
        record_shards_not_ran_expectations(&mut s_rec);
        assert!(
            verify_stage_record_artifacts(&out_s, &blobs, None, &s_rec, false, false).is_err(),
            "no-core shards leftover files must fail expectations"
        );
        fs::remove_dir_all(out_s.join("lean")).unwrap();
        assert!(
            verify_stage_record_artifacts(&out_s, &blobs, None, &s_rec, false, false).is_ok(),
            "no-core shards with no leftovers must verify"
        );

        // 3) stdouts 리더가 손자 프로세스의 파이프 점유로 막혀도 프로브 상한이 선다 (B1 NB2).
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            // `#!` 스크립트(작은 파일)라 디버그 빌드의 폴백 SHA-256 비용이 무시할 정도다.
            let holder = dir.join("klaw-holder");
            fs::write(&holder, "#!/bin/sh\nsleep 5 &\nsleep 0.15\nexit 0\n").unwrap();
            fs::set_permissions(&holder, fs::Permissions::from_mode(0o755)).unwrap();
            let t0 = Instant::now();
            let ent = probe_one_bin_with_timeout(
                "klaw-holder",
                &holder.to_string_lossy(),
                Duration::from_millis(400),
            );
            assert!(
                t0.elapsed() < Duration::from_millis(3500),
                "grandchild holding stdout pipe must not block probe past its timeout (elapsed {:?})",
                t0.elapsed()
            );
            assert!(
                matches!(ent, BinSigEntry::Fallback { .. }),
                "blocked stdout reader must fall back to content hash, got {ent:?}"
            );
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn inv07_b2_b3_vacuous_stage_record_and_missing_required_emit_files_rejected() {
        let dir = std::env::temp_dir().join(format!(
            "klaw_ckpt_b2_b3_{}_{}",
            std::process::id(),
            NONCE_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        let out_d = dir.join("out");
        let blobs_d = dir.join("blobs");
        fs::create_dir_all(&out_d).unwrap();
        fs::create_dir_all(&blobs_d).unwrap();

        // 1) Completely vacuous StageRecord (empty outputs/blobs/absent_outputs/dir_counts) MUST fail closed
        let vacuous = StageRecord {
            sig: "sig_emit".into(),
            ..Default::default()
        };
        assert!(vacuous.is_vacuous());
        assert!(
            verify_stage_record_artifacts(&out_d, &blobs_d, None, &vacuous, false, false).is_err(),
            "vacuous StageRecord must never pass verify_stage_record_artifacts"
        );

        // 2) Missing lean/KLawC/Core.lean MUST fail record_required_out_file AND verify_stage_record_artifacts
        let mut outputs = BTreeMap::new();
        assert!(
            record_required_out_file(&out_d, &mut outputs, "lean/KLawC/Core.lean").is_err(),
            "missing lean/KLawC/Core.lean must fail record_required_out_file"
        );
        fs::create_dir_all(out_d.join("lean/KLawC/Core")).unwrap();
        fs::write(out_d.join("lean/KLawC/Core.lean"), "-- core\n").unwrap();
        record_required_out_file(&out_d, &mut outputs, "lean/KLawC/Core.lean").unwrap();
        let mut dir_counts = BTreeMap::new();
        dir_counts.insert("lean/KLawC/Core|lean|rec".into(), 0);
        let rec = StageRecord {
            sig: "sig_emit".into(),
            outputs,
            dir_counts,
            ..Default::default()
        };
        assert!(verify_stage_record_artifacts(&out_d, &blobs_d, None, &rec, false, false).is_ok());

        // Injecting an extra stale .lean file into lean/KLawC/Core MUST reject artifact verification
        fs::write(out_d.join("lean/KLawC/Core/StaleExtra.lean"), "-- stale\n").unwrap();
        assert!(
            verify_stage_record_artifacts(&out_d, &blobs_d, None, &rec, false, false).is_err(),
            "extra stale file in lean/KLawC/Core must fail dir_counts verification"
        );
        fs::remove_file(out_d.join("lean/KLawC/Core/StaleExtra.lean")).unwrap();

        // Deleting lean/KLawC/Core.lean MUST reject artifact verification
        fs::remove_file(out_d.join("lean/KLawC/Core.lean")).unwrap();
        assert!(
            verify_stage_record_artifacts(&out_d, &blobs_d, None, &rec, false, false).is_err(),
            "deleted lean/KLawC/Core.lean must fail outputs SHA verification"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn inv03_not_ran_lean_leftovers_legit_absence_and_slice_cap() {
        let dir = std::env::temp_dir().join(format!(
            "klaw_ckpt_not_ran_{}_{}",
            std::process::id(),
            NONCE_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let blobs = dir.join("blobs");
        fs::create_dir_all(&blobs).unwrap();

        // 1) norm_checks Lean 미실행: Checks/PenaltyTargets/check_symbols 잔재를 고정하지 않고 거부한다.
        let out_n = dir.join("out_norm");
        fs::create_dir_all(out_n.join("lean/KLawC/Checks")).unwrap();
        fs::write(out_n.join("lean/KLawC/Checks/T9999.lean"), "-- stale\n").unwrap();
        fs::write(out_n.join("lean/KLawC/PenaltyTargets.lean"), "-- stale\n").unwrap();
        fs::write(out_n.join("check_symbols.json"), "{}\n").unwrap();
        let mut n_rec = StageRecord {
            sig: "sig_norm".into(),
            ..Default::default()
        };
        record_norm_lean_not_ran_expectations(&mut n_rec);
        assert!(
            verify_stage_record_artifacts(&out_n, &blobs, None, &n_rec, false, false).is_err(),
            "norm Lean leftovers must fail absent/zero expectations"
        );
        let violations = leftover_expectation_violations(&out_n, &n_rec);
        assert_eq!(
            violations.len(),
            3,
            "warning must name every leftover: {violations:?}"
        );
        assert!(violations.iter().any(|v| v.contains("T9999.lean")));
        fs::remove_dir_all(out_n.join("lean")).unwrap();
        fs::remove_file(out_n.join("check_symbols.json")).unwrap();
        assert!(
            verify_stage_record_artifacts(&out_n, &blobs, None, &n_rec, false, false).is_ok(),
            "norm Lean not-ran with no leftovers must verify"
        );
        assert!(leftover_expectation_violations(&out_n, &n_rec).is_empty());

        // 2) tables: 현재 모듈 디렉터리·단일 파일은 고정하고, 모듈 없는 비소유 디렉터리·
        //    단일 파일 잔재는 거부한다. 소유 단계 파일(Checks/PenaltyTargets/KLawC.lean)은 건드리지 않는다.
        let out_t = dir.join("out_tables");
        for rel in [
            "lean/KLawC/Brackets/B1.lean",
            "lean/KLawC/AmendImpact.lean",
            "lean/KLawC/Equivs/E1.lean",
            "lean/KLawC/StaleSingle.lean",
            "lean/Foreign.lean",
            "lean/KLawC/Checks/C1.lean",
            "lean/KLawC/PenaltyTargets.lean",
            "lean/KLawC.lean",
        ] {
            let f = out_t.join(rel);
            fs::create_dir_all(f.parent().unwrap()).unwrap();
            fs::write(&f, "-- x\n").unwrap();
        }
        let mods = vec![
            Value::String("KLawC.Brackets.B1".into()),
            Value::String("KLawC.AmendImpact".into()),
        ];
        let mut t_rec = StageRecord {
            sig: "sig_tables".into(),
            ..Default::default()
        };
        record_tables_lean_outputs(&out_t, &mut t_rec, &mods).unwrap();
        assert!(
            verify_stage_record_artifacts(&out_t, &blobs, None, &t_rec, false, false).is_err(),
            "stale tables module leftovers must fail verification"
        );
        let violations = leftover_expectation_violations(&out_t, &t_rec);
        assert!(
            violations.iter().any(|v| v.contains("Equivs")),
            "{violations:?}"
        );
        assert!(
            violations.iter().any(|v| v.contains("StaleSingle.lean")),
            "{violations:?}"
        );
        assert!(
            violations.iter().any(|v| v.contains("Foreign.lean")),
            "{violations:?}"
        );
        assert!(
            !violations
                .iter()
                .any(|v| v.contains("Checks") || v.contains("PenaltyTargets")),
            "owned-stage files must not be pinned by tables: {violations:?}"
        );
        fs::remove_dir_all(out_t.join("lean/KLawC/Equivs")).unwrap();
        fs::remove_file(out_t.join("lean/KLawC/StaleSingle.lean")).unwrap();
        fs::remove_file(out_t.join("lean/Foreign.lean")).unwrap();
        assert!(
            verify_stage_record_artifacts(&out_t, &blobs, None, &t_rec, false, false).is_ok(),
            "clean tables record must verify even with owned-stage files present"
        );
        // 모듈 0개면 기존 모듈 디렉터리도 잔재 기대값(0개)으로 고정된다.
        let mut t0_rec = StageRecord {
            sig: "sig_tables0".into(),
            ..Default::default()
        };
        record_tables_lean_outputs(&out_t, &mut t0_rec, &[]).unwrap();
        assert!(
            verify_stage_record_artifacts(&out_t, &blobs, None, &t0_rec, false, false).is_err(),
            "zero-module tables must reject leftover module files"
        );

        // 3) 샤드 정당 부재 경계: 핵심 모듈뿐이면 0개가 정당하고, 핵심 밖 모듈이 있으면 아니다.
        let core_only = vec![
            Value::String("KLawC.Core".into()),
            Value::String("KLawC.Theories".into()),
        ];
        assert!(shards_zero_is_legitimate(&core_only));
        let mut with_law = core_only.clone();
        with_law.push(Value::String("KLawC.Laws.B000".into()));
        assert!(!shards_zero_is_legitimate(&with_law));

        // 4) 필수 산출물 정당 부재 경계: 빈 파일(빈 코퍼스)은 기록·검증되고, 부재는 오류다.
        let out_r = dir.join("out_resolve");
        fs::create_dir_all(&out_r).unwrap();
        let mut blobs_map = BTreeMap::new();
        for f in ["refs.jsonl", "deleg.jsonl", "junyong.jsonl", "annex.jsonl"] {
            fs::write(out_r.join(f), "").unwrap();
            record_blob(
                &blobs,
                &mut blobs_map,
                &format!("resolve/{f}"),
                &out_r.join(f),
            )
            .unwrap();
        }
        let r_rec = StageRecord {
            sig: "sig_resolve".into(),
            blobs: blobs_map,
            ..Default::default()
        };
        assert!(
            verify_stage_record_artifacts(&out_r, &blobs, None, &r_rec, false, false).is_ok(),
            "empty-but-present required outputs must record and verify"
        );
        let mut blobs_map2 = BTreeMap::new();
        assert!(
            record_blob(
                &blobs,
                &mut blobs_map2,
                "sem_typing.jsonl",
                &out_r.join("missing.jsonl")
            )
            .is_err(),
            "absent required output is a producer contract violation, not legitimate absence"
        );

        // 5) 매니페스트 슬라이스 상한: MAX_SLICES 초과 시 오래된 순서로 축출하고,
        //    재flush 한 슬라이스는 최근으로 갱신돼 살아남는다.
        let cd = dir.join("cache");
        let ckpt_root = cd.join("stage_ckpt");
        fs::create_dir_all(&ckpt_root).unwrap();
        let mut slices = BTreeMap::new();
        for i in 1..=MAX_SLICES {
            slices.insert(
                format!("slice_{i:02}"),
                SliceCkpt {
                    last_flush_unix_ms: i as u64,
                    ..Default::default()
                },
            );
        }
        let manifest = CkptManifest {
            schema: CKPT_SCHEMA,
            slices,
        };
        fs::write(
            ckpt_root.join("manifest.json"),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();
        flush_slice_to_manifest_locked(&cd, "slice_new", SliceCkpt::default()).unwrap();
        let loaded = load_manifest_warn(&cd).expect("manifest must load");
        assert_eq!(loaded.slices.len(), MAX_SLICES);
        assert!(
            !loaded.slices.contains_key("slice_01"),
            "oldest slice must be evicted"
        );
        assert!(loaded.slices.contains_key("slice_new"));
        flush_slice_to_manifest_locked(&cd, "slice_02", SliceCkpt::default()).unwrap();
        flush_slice_to_manifest_locked(&cd, "slice_new2", SliceCkpt::default()).unwrap();
        let loaded = load_manifest_warn(&cd).expect("manifest must load");
        assert_eq!(loaded.slices.len(), MAX_SLICES);
        assert!(
            loaded.slices.contains_key("slice_02"),
            "re-flushed slice must survive"
        );
        assert!(
            !loaded.slices.contains_key("slice_03"),
            "next-oldest slice must be evicted"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn inv03_post_record_injected_lean_leftovers_required_stages_and_blob_gc() {
        let dir = std::env::temp_dir().join(format!(
            "klaw_ckpt_post_record_{}_{}",
            std::process::id(),
            NONCE_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        let out = dir.join("out");
        let blobs = dir.join("blobs");
        fs::create_dir_all(&blobs).unwrap();

        // 깨끗한 빌드의 소유 단계 레코드: 각 단계가 해시로 고정한 .lean 합집합이
        // state 총계 기대값이 된다. AuditCmd.lean 은 emit 소유라 tables 가 건드리지 않는다.
        let stage_files: [(&str, &[&str]); 4] = [
            (
                "emit",
                &[
                    "lean/KLawC/Core.lean",
                    "lean/KLawC/Theories.lean",
                    "lean/KLawC/AuditCmd.lean",
                    "lean/KLawC/Core/Level.lean",
                    "lean/KLawC/Laws/B000.lean",
                ],
            ),
            ("tables", &["lean/KLawC/Brackets/B1.lean"]),
            (
                "norm_checks",
                &[
                    "lean/KLawC/Checks/C1.lean",
                    "lean/KLawC/PenaltyTargets.lean",
                ],
            ),
            (
                "shards",
                &["lean/KLawC.lean", "lean/KLawC/Shards/S000.lean"],
            ),
        ];
        let mut stages: BTreeMap<String, StageRecord> = BTreeMap::new();
        for (stage, files) in stage_files {
            let mut outputs = BTreeMap::new();
            for rel in files {
                let f = out.join(rel);
                fs::create_dir_all(f.parent().unwrap()).unwrap();
                fs::write(&f, "-- x\n").unwrap();
                record_required_out_file(&out, &mut outputs, rel).unwrap();
            }
            stages.insert(
                stage.into(),
                StageRecord {
                    sig: format!("sig_{stage}"),
                    outputs,
                    ..Default::default()
                },
            );
        }
        fs::write(out.join("state.json"), "{}\n").unwrap();
        let mut state_rec = StageRecord {
            sig: "sig_state".into(),
            ..Default::default()
        };
        record_required_out_file(&out, &mut state_rec.outputs, "state.json").unwrap();
        let extras = record_lean_tree_total(&out, &stages, &mut state_rec).unwrap();
        assert!(
            extras.is_empty(),
            "clean tree must have no extras: {extras:?}"
        );
        assert_eq!(state_rec.dir_counts.get("lean|lean|rec"), Some(&10));
        assert!(
            verify_stage_record_artifacts(&out, &blobs, None, &state_rec, false, false).is_ok(),
            "clean recorded Lean tree must verify (positive control)"
        );

        // 기록 이후 주입된 미열거 잔재는 어느 위치든 총계 불일치로 거부된다 (음성 대조).
        for rel in [
            "lean/KLawC/Equivs/E1.lean",
            "lean/KLawC/StaleSingle.lean",
            "lean/Foreign.lean",
        ] {
            let f = out.join(rel);
            fs::create_dir_all(f.parent().unwrap()).unwrap();
            fs::write(&f, "-- injected after record\n").unwrap();
            assert!(
                verify_stage_record_artifacts(&out, &blobs, None, &state_rec, false, false)
                    .is_err(),
                "post-record injected leftover {rel} must fail total-count verification"
            );
            fs::remove_file(&f).unwrap();
            assert!(
                verify_stage_record_artifacts(&out, &blobs, None, &state_rec, false, false).is_ok(),
                "removing injected leftover {rel} must restore verification"
            );
        }

        // 기록 시점에 이미 있던 미열거 잔재도 기대값에 흡수되지 않고 extras 로 드러난다.
        let pre = out.join("lean/KLawC/Equivs/E1.lean");
        fs::create_dir_all(pre.parent().unwrap()).unwrap();
        fs::write(&pre, "-- pre-existing leftover\n").unwrap();
        let mut state_rec2 = StageRecord {
            sig: "sig_state".into(),
            ..Default::default()
        };
        record_required_out_file(&out, &mut state_rec2.outputs, "state.json").unwrap();
        let extras = record_lean_tree_total(&out, &stages, &mut state_rec2).unwrap();
        assert_eq!(extras, vec!["lean/KLawC/Equivs/E1.lean".to_string()]);
        assert_eq!(
            state_rec2.dir_counts.get("lean|lean|rec"),
            Some(&10),
            "expected total must come from pinned union, not observed count"
        );
        assert!(
            verify_stage_record_artifacts(&out, &blobs, None, &state_rec2, false, false).is_err(),
            "pre-existing unenumerated leftover must fail verification until removed"
        );
        fs::remove_dir_all(out.join("lean/KLawC/Equivs")).unwrap();

        // 소유 단계 레코드가 없으면 불완전한 총계를 고정하지 않는다(스킵 연쇄가 끊기는 방향).
        let mut partial = stages.clone();
        partial.remove("emit");
        let mut state_rec3 = StageRecord {
            sig: "sig_state".into(),
            ..Default::default()
        };
        let extras = record_lean_tree_total(&out, &partial, &mut state_rec3).unwrap();
        assert!(extras.is_empty());
        assert!(!state_rec3.dir_counts.contains_key("lean|lean|rec"));

        // tables 는 emit 소유 AuditCmd.lean 에 부재 기대값을 걸지 않는다.
        let mut t_rec = StageRecord {
            sig: "sig_tables".into(),
            ..Default::default()
        };
        record_tables_lean_outputs(&out, &mut t_rec, &[]).unwrap();
        assert!(
            !t_rec
                .absent_outputs
                .iter()
                .any(|x| x == "lean/KLawC/AuditCmd.lean"),
            "AuditCmd.lean is emit-owned and must not get a tables absent expectation"
        );

        // 빠른 스킵 필수 단계는 모드와 무관하게 전 단계다.
        let req = required_active_stages();
        for stage in [
            "parse",
            "resolve",
            "incremental",
            "check",
            "emit",
            "tables",
            "sem",
            "norm_checks",
            "shards",
            "state",
        ] {
            assert!(req.contains(&stage), "required stages must include {stage}");
        }

        // 블롭 GC: 유예 지난 고아만 지우고, 매니페스트 슬라이스·최근 고아·외부 이름은 남긴다.
        let ckpt_root = dir.join("cache/stage_ckpt");
        let blobs_root = ckpt_root.join("blobs");
        let keep_key = "a".repeat(64);
        let old_orphan = "b".repeat(64);
        let recent_orphan = "c".repeat(64);
        for name in [&keep_key, &old_orphan, &recent_orphan, "foreign_dir"] {
            let d = blobs_root.join(name);
            fs::create_dir_all(&d).unwrap();
            fs::write(d.join("laws.jsonl"), "{}\n").unwrap();
        }
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;
        // 유예 기간을 0 으로 주면 고아는 전부 대상이지만 keep·외부 이름은 남는다.
        let keep: BTreeSet<String> = [keep_key.clone()].into_iter().collect();
        let removed = gc_orphan_blob_dirs(&ckpt_root, &keep, now_ms, 0);
        assert_eq!(removed, 2, "both orphan slice blob dirs must be collected");
        assert!(
            blobs_root.join(&keep_key).is_dir(),
            "manifest slice blobs must survive GC"
        );
        assert!(!blobs_root.join(&old_orphan).exists());
        assert!(!blobs_root.join(&recent_orphan).exists());
        assert!(
            blobs_root.join("foreign_dir").is_dir(),
            "non-slice-key directories must never be collected"
        );
        // 유예 기간 안의 고아는 남는다(다른 빌드가 쓰는 중일 수 있다).
        let grace_orphan = "d".repeat(64);
        fs::create_dir_all(blobs_root.join(&grace_orphan)).unwrap();
        let removed = gc_orphan_blob_dirs(&ckpt_root, &keep, now_ms, BLOB_GC_GRACE_MS);
        assert_eq!(removed, 0, "orphan inside grace period must survive");
        assert!(blobs_root.join(&grace_orphan).is_dir());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn inv10_emit_refs_dates_periods_lake_exclusion_and_blob_gc_mtime() {
        let dir = std::env::temp_dir().join(format!(
            "klaw_ckpt_refs_dates_{}_{}",
            std::process::id(),
            NONCE_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        let out = dir.join("out");
        let blobs = dir.join("blobs");
        fs::create_dir_all(&blobs).unwrap();

        // 실제 klaw-emit 계약대로 Refs/Dates/Periods 를 포함한 깨끗한 트리 (양성).
        let emit_files = [
            "lean/KLawC/Core.lean",
            "lean/KLawC/Theories.lean",
            "lean/KLawC/AuditCmd.lean",
            "lean/KLawC/Laws/B000.lean",
            "lean/KLawC/Refs/R000.lean",
            "lean/KLawC/Dates.lean",
            "lean/KLawC/Periods.lean",
        ];
        let mut stages: BTreeMap<String, StageRecord> = BTreeMap::new();
        for (stage, files) in [
            ("emit", &emit_files[..]),
            ("tables", &["lean/KLawC/Brackets/B1.lean"][..]),
            ("norm_checks", &[][..]),
            ("shards", &["lean/KLawC.lean"][..]),
        ] {
            let mut outputs = BTreeMap::new();
            for rel in files {
                let f = out.join(rel);
                fs::create_dir_all(f.parent().unwrap()).unwrap();
                fs::write(&f, "-- x\n").unwrap();
                record_required_out_file(&out, &mut outputs, rel).unwrap();
            }
            stages.insert(
                stage.into(),
                StageRecord {
                    sig: format!("sig_{stage}"),
                    outputs,
                    ..Default::default()
                },
            );
        }
        // tables 는 emit 소유 Refs/Dates/Periods 에 0개·부재 기대값을 걸지 않는다.
        let mut t_rec = StageRecord {
            sig: "sig_tables".into(),
            ..Default::default()
        };
        record_tables_lean_outputs(&out, &mut t_rec, &[serde_json::json!("KLawC.Brackets.B1")])
            .unwrap();
        assert!(
            !t_rec.dir_counts.contains_key("lean/KLawC/Refs|lean|rec"),
            "Refs is emit-owned; tables must not pin a zero count: {:?}",
            t_rec.dir_counts
        );
        for rel in ["lean/KLawC/Dates.lean", "lean/KLawC/Periods.lean"] {
            assert!(
                !t_rec.absent_outputs.iter().any(|x| x == rel),
                "{rel} is emit-owned; tables must not pin absence"
            );
        }
        assert!(
            verify_stage_record_artifacts(&out, &blobs, None, &t_rec, false, false).is_ok(),
            "tables record must not reject legitimate emit outputs"
        );

        fs::write(out.join("state.json"), "{}\n").unwrap();
        let mut state_rec = StageRecord {
            sig: "sig_state".into(),
            ..Default::default()
        };
        record_required_out_file(&out, &mut state_rec.outputs, "state.json").unwrap();
        let extras = record_lean_tree_total(&out, &stages, &mut state_rec).unwrap();
        assert!(
            extras.is_empty(),
            "Refs/Dates/Periods are pinned emit outputs, not extras: {extras:?}"
        );
        assert_eq!(state_rec.dir_counts.get("lean|lean|rec"), Some(&9));
        assert!(
            verify_stage_record_artifacts(&out, &blobs, None, &state_rec, false, false).is_ok(),
            "clean tree with Refs/Dates/Periods must verify (positive control)"
        );

        // 기록 후 Refs 아래 주입된 잔재는 총계 불일치로 거부된다 (음성 대조).
        let injected = out.join("lean/KLawC/Refs/R999.lean");
        fs::write(&injected, "-- injected\n").unwrap();
        assert!(
            verify_stage_record_artifacts(&out, &blobs, None, &state_rec, false, false).is_err(),
            "post-record injected Refs leftover must fail verification"
        );
        fs::remove_file(&injected).unwrap();

        // lean/.lake 영속 캐시(패키지 .lean·깨진 심링크)는 총계 탐색에서 제외된다.
        let lake_pkg = out.join("lean/.lake/packages/pkg/Pkg.lean");
        fs::create_dir_all(lake_pkg.parent().unwrap()).unwrap();
        fs::write(&lake_pkg, "-- package source\n").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(
            out.join("lean/.lake/does-not-exist"),
            out.join("lean/.lake/broken-link"),
        )
        .unwrap();
        let mut state_rec2 = StageRecord {
            sig: "sig_state".into(),
            ..Default::default()
        };
        record_required_out_file(&out, &mut state_rec2.outputs, "state.json").unwrap();
        let extras = record_lean_tree_total(&out, &stages, &mut state_rec2).unwrap();
        assert!(
            extras.is_empty(),
            ".lake cache contents must not count as extras: {extras:?}"
        );
        assert!(
            verify_stage_record_artifacts(&out, &blobs, None, &state_rec2, false, false).is_ok(),
            ".lake cache must not break total-count verification"
        );

        // emit 미실행 기대값은 Dates/Periods 부재와 Refs 0개를 포함한다.
        let mut not_ran = StageRecord {
            sig: "sig_emit".into(),
            ..Default::default()
        };
        record_emit_not_ran_expectations(&mut not_ran);
        for rel in ["lean/KLawC/Dates.lean", "lean/KLawC/Periods.lean"] {
            assert!(not_ran.absent_outputs.iter().any(|x| x == rel));
        }
        assert_eq!(not_ran.dir_counts.get("lean/KLawC/Refs|lean|rec"), Some(&0));
        let violations = leftover_expectation_violations(&out, &not_ran);
        assert!(
            violations
                .iter()
                .any(|v| v.replace('\\', "/").ends_with("Refs/R000.lean")),
            "not-ran expectations must name leftover Refs files: {violations:?}"
        );

        // 블롭 GC 유예는 재귀 최신 mtime 기준이다: 디렉터리 mtime 이 오래됐어도
        // 안쪽 블롭 파일이 최근이면 다른 빌드가 쓰는 중일 수 있어 남긴다.
        let ckpt_root = dir.join("cache/stage_ckpt");
        let orphan = "e".repeat(64);
        let orphan_dir = ckpt_root.join("blobs").join(&orphan);
        fs::create_dir_all(orphan_dir.join("resolve")).unwrap();
        fs::write(orphan_dir.join("resolve/refs.jsonl"), "{}\n").unwrap();
        #[cfg(unix)]
        {
            let st = std::process::Command::new("touch")
                .arg("-d")
                .arg("@1000000000")
                .arg(&orphan_dir)
                .status()
                .unwrap();
            assert!(st.success(), "touch must backdate the orphan directory");
        }
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;
        let keep: BTreeSet<String> = BTreeSet::new();
        let removed = gc_orphan_blob_dirs(&ckpt_root, &keep, now_ms, BLOB_GC_GRACE_MS);
        assert_eq!(
            removed, 0,
            "orphan with a recent nested blob file must survive GC"
        );
        assert!(orphan_dir.is_dir());
        // 유예가 재귀 최신 mtime 기준으로도 지나면 정리된다.
        let removed = gc_orphan_blob_dirs(
            &ckpt_root,
            &keep,
            now_ms + BLOB_GC_GRACE_MS + 1,
            BLOB_GC_GRACE_MS,
        );
        assert_eq!(
            removed, 1,
            "orphan past grace by newest mtime must be collected"
        );
        assert!(!orphan_dir.exists());

        let _ = fs::remove_dir_all(&dir);
    }

    /// #929: 고아 블롭 디렉터리의 유예 판정이 미래 mtime·epoch 이전 mtime 때문에
    /// 영구히 면제되면 안 된다. 60초를 넘는 미래 mtime 은 믿을 수 없는 시계 값이라
    /// 가장 오래된 것으로 보고 수거하고, 60초 안의 미세한 미래는 유예로 보호한다.
    #[cfg(unix)]
    #[test]
    fn inv10_blob_gc_future_and_pre_epoch_mtime_are_not_immortal_929() {
        let dir = std::env::temp_dir().join(format!(
            "klaw_ckpt_blob_gc_clock_929_{}_{}",
            std::process::id(),
            NONCE_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        let ckpt_root = dir.join("stage_ckpt");
        let blobs_root = ckpt_root.join("blobs");
        let keep_key = "a".repeat(64);
        let far_future = "b".repeat(64);
        let slight_future = "c".repeat(64);
        let pre_epoch = "d".repeat(64);
        let nested_future = "e".repeat(64);
        let recent_orphan = "f".repeat(64);
        for name in [
            &keep_key,
            &far_future,
            &slight_future,
            &pre_epoch,
            &nested_future,
            &recent_orphan,
        ] {
            let d = blobs_root.join(name);
            fs::create_dir_all(d.join("resolve")).unwrap();
            fs::write(d.join("resolve/laws.jsonl"), "{}\n").unwrap();
        }
        let now_secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        let touch = |p: &Path, secs: i64| {
            let st = std::process::Command::new("touch")
                .arg("-d")
                .arg(format!("@{secs}"))
                .arg(p)
                .status()
                .unwrap();
            assert!(st.success(), "touch must set mtime of {}", p.display());
        };
        touch(&blobs_root.join(&far_future), now_secs + 365 * 24 * 3600);
        touch(&blobs_root.join(&slight_future), now_secs + 30);
        // epoch 이전 mtime 은 트리 전체(디렉터리·안쪽 디렉터리·파일)에 걸쳐 있어야
        // 재귀 최신 mtime 이 epoch 이전으로 남는다. 방금 쓴 안쪽 디렉터리 mtime 이
        // 지금이면 최신 mtime 은 지금이 된다.
        let pe = blobs_root.join(&pre_epoch);
        touch(&pe.join("resolve/laws.jsonl"), -315_619_200);
        touch(&pe.join("resolve"), -315_619_200);
        touch(&pe, -315_619_200);
        // 디렉터리 자체는 최근이지만 안쪽 블롭이 먼 미래다.
        touch(
            &blobs_root.join(&nested_future).join("resolve/laws.jsonl"),
            now_secs + 365 * 24 * 3600,
        );
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;
        let keep: BTreeSet<String> = [keep_key.clone()].into_iter().collect();
        let removed = gc_orphan_blob_dirs(&ckpt_root, &keep, now_ms, BLOB_GC_GRACE_MS);
        assert!(
            blobs_root.join(&keep_key).is_dir(),
            "manifest slice blobs must survive GC"
        );
        assert!(
            blobs_root.join(&slight_future).is_dir(),
            "orphan only 30s in the future is within the skew tolerance and stays inside grace"
        );
        assert!(
            blobs_root.join(&recent_orphan).is_dir(),
            "recent orphan inside grace must survive GC"
        );
        assert_eq!(
            removed, 3,
            "far-future, pre-epoch and nested-future orphans must not be immortal"
        );
        assert!(!blobs_root.join(&far_future).exists());
        assert!(!blobs_root.join(&pre_epoch).exists());
        assert!(!blobs_root.join(&nested_future).exists());

        let _ = fs::remove_dir_all(&dir);
    }

    /// #929 후속: `BLOB_GC_FUTURE_SKEW_MS`(60초) 허용 오차 경계를 시험으로 고정한다.
    /// 정확히 `now + 60초` 미래 mtime 은 허용 오차 안이라 유예로 보존하고,
    /// `now + 60초 + 1ms` 는 허용 오차를 넘어 수거한다. `>` 를 `>=` 로 바꾸는
    /// 경계 변이는 정확히 60초 케이스가 수거되어 이 시험에서 KILLED 된다.
    #[cfg(unix)]
    #[test]
    fn inv10_blob_gc_future_skew_60s_boundary_is_pinned_929() {
        let dir = std::env::temp_dir().join(format!(
            "klaw_ckpt_blob_gc_skew_boundary_929_{}_{}",
            std::process::id(),
            NONCE_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        let ckpt_root = dir.join("stage_ckpt");
        let blobs_root = ckpt_root.join("blobs");
        let exact_boundary = "a".repeat(64); // now + 60_000ms: 허용 오차 안 → 보존
        let over_boundary = "b".repeat(64); // now + 60_001ms: 허용 오차 밖 → 수거
        let inside_boundary = "c".repeat(64); // now + 30_000ms: 대조군 → 보존
        for name in [&exact_boundary, &over_boundary, &inside_boundary] {
            let d = blobs_root.join(name);
            fs::create_dir_all(d.join("resolve")).unwrap();
            fs::write(d.join("resolve/laws.jsonl"), "{}\n").unwrap();
        }
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;
        let set_mtime_ms = |p: &Path, ms: u64| {
            fs::File::open(p)
                .unwrap()
                .set_modified(UNIX_EPOCH + Duration::from_millis(ms))
                .unwrap();
        };
        // 디렉터리 자체의 mtime 이 트리 최신 mtime 이 되도록 안쪽 항목보다 미래로 둔다.
        set_mtime_ms(
            &blobs_root.join(&exact_boundary),
            now_ms + BLOB_GC_FUTURE_SKEW_MS,
        );
        set_mtime_ms(
            &blobs_root.join(&over_boundary),
            now_ms + BLOB_GC_FUTURE_SKEW_MS + 1,
        );
        set_mtime_ms(
            &blobs_root.join(&inside_boundary),
            now_ms + BLOB_GC_FUTURE_SKEW_MS / 2,
        );
        let keep: BTreeSet<String> = BTreeSet::new();
        let removed = gc_orphan_blob_dirs(&ckpt_root, &keep, now_ms, BLOB_GC_GRACE_MS);
        assert!(
            blobs_root.join(&exact_boundary).is_dir(),
            "orphan exactly at now + 60s (BLOB_GC_FUTURE_SKEW_MS) is within the skew tolerance and must survive"
        );
        assert!(
            blobs_root.join(&inside_boundary).is_dir(),
            "orphan inside the skew tolerance must survive"
        );
        assert_eq!(
            removed, 1,
            "only the orphan 1ms past the 60s skew tolerance must be collected"
        );
        assert!(!blobs_root.join(&over_boundary).exists());

        let _ = fs::remove_dir_all(&dir);
    }

    /// #929 후속: 시계가 epoch 이전으로 접혀 `now_unix_ms == 0` 이 되면 모든 정상
    /// mtime 이 `BLOB_GC_FUTURE_SKEW_MS` 를 넘는 미래로 보여 최근 고아까지 수거된다.
    /// 이 깨진 시계에서는 GC 를 건너뛰어 아무것도 지우지 않는다(보존 방향).
    /// 같은 디렉터리들에 정상 시각을 주면 유예 지난 고아만 수거되는 양성 대조를 함께 둔다.
    #[cfg(unix)]
    #[test]
    fn inv10_blob_gc_skips_when_clock_folded_to_epoch_929() {
        let dir = std::env::temp_dir().join(format!(
            "klaw_ckpt_blob_gc_epoch_folded_929_{}_{}",
            std::process::id(),
            NONCE_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        let ckpt_root = dir.join("stage_ckpt");
        let blobs_root = ckpt_root.join("blobs");
        let keep_key = "a".repeat(64);
        let recent_orphan = "b".repeat(64);
        let aged_orphan = "c".repeat(64);
        let future_orphan = "d".repeat(64);
        for name in [&keep_key, &recent_orphan, &aged_orphan, &future_orphan] {
            let d = blobs_root.join(name);
            fs::create_dir_all(d.join("resolve")).unwrap();
            fs::write(d.join("resolve/laws.jsonl"), "{}\n").unwrap();
        }
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;
        let set_mtime_ms = |p: &Path, ms: u64| {
            fs::File::open(p)
                .unwrap()
                .set_modified(UNIX_EPOCH + Duration::from_millis(ms))
                .unwrap();
        };
        // aged 고아는 트리 전체(파일·안쪽 디렉터리·바깥 디렉터리)를 유예 밖으로 물린다.
        let aged = blobs_root.join(&aged_orphan);
        set_mtime_ms(
            &aged.join("resolve/laws.jsonl"),
            now_ms - 2 * BLOB_GC_GRACE_MS,
        );
        set_mtime_ms(&aged.join("resolve"), now_ms - 2 * BLOB_GC_GRACE_MS);
        set_mtime_ms(&aged, now_ms - 2 * BLOB_GC_GRACE_MS);
        // recent 고아는 최근 수정(유예 안), future 고아는 60초를 넘는 먼 미래 mtime.
        set_mtime_ms(&blobs_root.join(&recent_orphan), now_ms - 1_000);
        set_mtime_ms(
            &blobs_root.join(&future_orphan),
            now_ms + 365 * 24 * 3600 * 1000,
        );
        let keep: BTreeSet<String> = [keep_key.clone()].into_iter().collect();

        // 1) 깨진 시계(now == 0): 판정을 건너뛰고 매니페스트 밖 고아까지 전부 보존한다.
        let removed = gc_orphan_blob_dirs(&ckpt_root, &keep, 0, BLOB_GC_GRACE_MS);
        assert_eq!(
            removed, 0,
            "now_unix_ms == 0 (clock folded before the epoch) must skip orphan blob GC"
        );
        for name in [&keep_key, &recent_orphan, &aged_orphan, &future_orphan] {
            assert!(
                blobs_root.join(name).is_dir(),
                "epoch-folded clock must not collect any blob dir ({name})"
            );
        }

        // 2) 정상 시계 양성 대조: 유예 지난 고아와 먼 미래 고아만 수거되고 keep·recent 는 남는다.
        let removed = gc_orphan_blob_dirs(&ckpt_root, &keep, now_ms, BLOB_GC_GRACE_MS);
        assert_eq!(
            removed, 2,
            "aged and far-future orphans must be collected with a sane clock"
        );
        assert!(blobs_root.join(&keep_key).is_dir());
        assert!(blobs_root.join(&recent_orphan).is_dir());
        assert!(!blobs_root.join(&aged_orphan).exists());
        assert!(!blobs_root.join(&future_orphan).exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn inv03_inv10_emit_manifest_pin_and_refs_module_requires_files() {
        let dir = std::env::temp_dir().join(format!(
            "klaw_ckpt_emit_manifest_refs_{}_{}",
            std::process::id(),
            NONCE_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        let out = dir.join("out");
        let blobs = dir.join("blobs");
        fs::create_dir_all(&blobs).unwrap();

        let write_emit_tree = || {
            for (rel, body) in [
                ("emit_inputs.json", "{\"live_paras_merged\":0}\n"),
                ("lean/lakefile.toml", "-- lakefile\n"),
                ("lean/lean-toolchain", "leanprover/lean4:v4.35.0\n"),
                ("lean/lake-manifest.json", "{\"version\":\"1.3.0\"}\n"),
                ("lean/KLawC/Core.lean", "-- core\n"),
                ("lean/KLawC/Theories.lean", "-- theories\n"),
                ("lean/KLawC/AuditCmd.lean", "-- audit\n"),
            ] {
                let f = out.join(rel);
                fs::create_dir_all(f.parent().unwrap()).unwrap();
                fs::write(&f, body).unwrap();
            }
        };

        // 1) 양성: 실제 klaw-emit 계약 트리(manifest + Refs/R000.lean + 모듈)는 기록되고 검증된다.
        write_emit_tree();
        fs::create_dir_all(out.join("lean/KLawC/Refs")).unwrap();
        fs::write(out.join("lean/KLawC/Refs/R000.lean"), "-- refs\n").unwrap();
        let mods = vec![
            serde_json::json!("KLawC.Core"),
            serde_json::json!("KLawC.Theories"),
            serde_json::json!("KLawC.Refs.R000"),
        ];
        let mut rec = StageRecord {
            sig: "sig_emit".into(),
            ..Default::default()
        };
        record_emit_lean_outputs(&out, &mut rec, &mods, true).unwrap();
        assert!(
            rec.outputs.contains_key("lean/lake-manifest.json"),
            "lean/lake-manifest.json must be pinned as a required producer output: {:?}",
            rec.outputs.keys().collect::<Vec<_>>()
        );
        assert_eq!(rec.dir_counts.get("lean/KLawC/Refs|lean|rec"), Some(&1));
        assert!(
            verify_stage_record_artifacts(&out, &blobs, None, &rec, false, false).is_ok(),
            "clean emit record with manifest and Refs file must verify (positive control)"
        );

        // 2) 음성: 기록 후 manifest 변조·삭제는 산출물 검증을 실패시킨다.
        fs::write(
            out.join("lean/lake-manifest.json"),
            "{\"version\":\"9.9.9\"}\n",
        )
        .unwrap();
        assert!(
            verify_stage_record_artifacts(&out, &blobs, None, &rec, false, false).is_err(),
            "tampered lean/lake-manifest.json must fail verification"
        );
        fs::remove_file(out.join("lean/lake-manifest.json")).unwrap();
        assert!(
            verify_stage_record_artifacts(&out, &blobs, None, &rec, false, false).is_err(),
            "deleted lean/lake-manifest.json must fail verification"
        );
        write_emit_tree();
        assert!(
            verify_stage_record_artifacts(&out, &blobs, None, &rec, false, false).is_ok(),
            "restored original manifest must verify again"
        );

        // 3) 음성: KLawC.Refs.* 모듈이 있는데 Refs 파일이 0개(디렉터리 부재·빈 디렉터리)면 기록이 실패한다.
        fs::remove_dir_all(out.join("lean/KLawC/Refs")).unwrap();
        let mut rec_missing = StageRecord {
            sig: "sig_emit".into(),
            ..Default::default()
        };
        let err = record_emit_lean_outputs(&out, &mut rec_missing, &mods, true)
            .expect_err("KLawC.Refs.* module with absent Refs dir must fail recording");
        assert!(err.contains("Refs"), "{err}");
        fs::create_dir_all(out.join("lean/KLawC/Refs")).unwrap();
        let mut rec_empty = StageRecord {
            sig: "sig_emit".into(),
            ..Default::default()
        };
        let err = record_emit_lean_outputs(&out, &mut rec_empty, &mods, true)
            .expect_err("KLawC.Refs.* module with 0 Refs files must fail recording");
        assert!(err.contains("Refs"), "{err}");
        // 양성 대조: Refs 모듈이 없으면 0개 계수 기대값으로 통과한다.
        let core_mods = vec![
            serde_json::json!("KLawC.Core"),
            serde_json::json!("KLawC.Theories"),
        ];
        let mut rec_no_refs = StageRecord {
            sig: "sig_emit".into(),
            ..Default::default()
        };
        record_emit_lean_outputs(&out, &mut rec_no_refs, &core_mods, true).unwrap();
        assert_eq!(
            rec_no_refs.dir_counts.get("lean/KLawC/Refs|lean|rec"),
            Some(&0)
        );

        // 4) 음성: emit 미실행 기대값은 manifest 잔재를 거부하고 파일 이름을 경고한다.
        let mut not_ran = StageRecord {
            sig: "sig_emit".into(),
            ..Default::default()
        };
        record_emit_not_ran_expectations(&mut not_ran);
        assert!(
            not_ran
                .absent_outputs
                .iter()
                .any(|x| x == "lean/lake-manifest.json"),
            "emit not-ran expectations must pin manifest absence: {:?}",
            not_ran.absent_outputs
        );
        assert!(
            verify_stage_record_artifacts(&out, &blobs, None, &not_ran, false, false).is_err(),
            "leftover lean/lake-manifest.json must fail emit not-ran verification"
        );
        let violations = leftover_expectation_violations(&out, &not_ran);
        assert!(
            violations.iter().any(|v| v.ends_with("lake-manifest.json")),
            "leftover warnings must name lake-manifest.json: {violations:?}"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn inv03_issue1187_emit_inputs_json_pinned_and_absent_when_not_ran() {
        // emit 이 돈 빌드는 emit_inputs.json 을 해시로 고정해 warm 스킵 뒤 누락·변조를 거부하고,
        // emit 미실행(--no-lean·0조문) 빌드는 부재 기대값으로 옛 잔재를 거부한다(#1186 후속, INV-03).
        let dir = std::env::temp_dir().join(format!(
            "klaw_ckpt_emit_inputs_{}_{}",
            std::process::id(),
            NONCE_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        let out = dir.join("out");
        let blobs = dir.join("blobs");
        fs::create_dir_all(&blobs).unwrap();
        for (rel, body) in [
            ("lean/lakefile.toml", "-- lakefile\n"),
            ("lean/lean-toolchain", "leanprover/lean4:v4.35.0\n"),
            ("lean/lake-manifest.json", "{\"version\":\"1.3.0\"}\n"),
            ("lean/KLawC/Core.lean", "-- core\n"),
            ("lean/KLawC/Theories.lean", "-- theories\n"),
            ("lean/KLawC/AuditCmd.lean", "-- audit\n"),
            ("emit_inputs.json", "{\"live_paras_merged\":2}\n"),
        ] {
            let f = out.join(rel);
            fs::create_dir_all(f.parent().unwrap()).unwrap();
            fs::write(&f, body).unwrap();
        }
        let mods = vec![
            serde_json::json!("KLawC.Core"),
            serde_json::json!("KLawC.Theories"),
        ];
        let mut rec = StageRecord {
            sig: "sig_emit".into(),
            ..Default::default()
        };
        record_emit_lean_outputs(&out, &mut rec, &mods, true).unwrap();
        assert!(
            rec.outputs.contains_key("emit_inputs.json"),
            "emit_inputs.json must be pinned as a produced output: {:?}",
            rec.outputs.keys().collect::<Vec<_>>()
        );
        assert!(
            verify_stage_record_artifacts(&out, &blobs, None, &rec, false, false).is_ok(),
            "emit record with emit_inputs.json must verify (positive control)"
        );
        // 음성: warm 스킵 검증 전에 emit_inputs.json 이 사라지거나 바뀌면 거부된다.
        fs::remove_file(out.join("emit_inputs.json")).unwrap();
        assert!(
            verify_stage_record_artifacts(&out, &blobs, None, &rec, false, false).is_err(),
            "deleted emit_inputs.json must fail verification"
        );
        fs::write(out.join("emit_inputs.json"), "{\"live_paras_merged\":99}\n").unwrap();
        assert!(
            verify_stage_record_artifacts(&out, &blobs, None, &rec, false, false).is_err(),
            "tampered emit_inputs.json must fail verification"
        );
        fs::write(out.join("emit_inputs.json"), "{\"live_paras_merged\":2}\n").unwrap();
        assert!(verify_stage_record_artifacts(&out, &blobs, None, &rec, false, false).is_ok());

        // emit 미실행 기대값: emit_inputs.json 이 absent_outputs 에 들어가 잔재를 거부한다.
        let mut not_ran = StageRecord {
            sig: "sig_emit".into(),
            ..Default::default()
        };
        record_emit_not_ran_expectations(&mut not_ran);
        assert!(
            not_ran.absent_outputs.iter().any(|x| x == "emit_inputs.json"),
            "emit not-ran expectations must pin emit_inputs.json absence: {:?}",
            not_ran.absent_outputs
        );
        assert!(
            verify_stage_record_artifacts(&out, &blobs, None, &not_ran, false, false).is_err(),
            "stale emit_inputs.json must fail not-ran verification"
        );
        fs::remove_file(out.join("emit_inputs.json")).unwrap();
        assert!(
            verify_stage_record_artifacts(&out, &blobs, None, &not_ran, false, false).is_err(),
            "leftover Lean files still fail not-ran verification"
        );
        fs::remove_dir_all(out.join("lean")).unwrap();
        assert!(
            verify_stage_record_artifacts(&out, &blobs, None, &not_ran, false, false).is_ok(),
            "not-ran record without stale emit_inputs.json or Lean files must verify"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn inv03_issue1187_no_sem_check_summary_skip_and_emit_pin() {
        // --incremental --no-sem 에서도 emit 이 summary.json 에 emit_inputs 를 주입해 check
        // 레코드의 summary.json 해시가 낡는다. check 레코드는 summary.json 해시를 면제하되
        // (!no_sem || !no_lean), emit 레코드가 최종 summary.json 해시를 고정해 변조를 막는다
        // (#1187 blk-1, INV-03/INV-07).
        let dir = std::env::temp_dir().join(format!(
            "klaw_ckpt_1187_nosem_{}_{}",
            std::process::id(),
            NONCE_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        let raw_dir = dir.join("raw");
        let out_dir = dir.join("out");
        let cache_dir = dir.join("cache");
        fs::create_dir_all(&raw_dir).unwrap();
        fs::create_dir_all(&out_dir).unwrap();
        fs::create_dir_all(&cache_dir).unwrap();
        fs::write(
            raw_dir.join("001.xml"),
            "<법령><기본정보><법령ID>001</법령ID></기본정보></법령>\n",
        )
        .unwrap();
        let mk_build = |extra: &[&str]| -> Build {
            let mut v: Vec<String> = vec![
                "all".into(),
                "--raw".into(),
                raw_dir.to_string_lossy().into(),
                "--out".into(),
                out_dir.to_string_lossy().into(),
                "--cache-dir".into(),
                cache_dir.to_string_lossy().into(),
                "--date".into(),
                "20261223".into(),
                "--incremental".into(),
                "--no-sem".into(),
                "--jobs".into(),
                "1".into(),
            ];
            for x in extra {
                v.push((*x).to_string());
            }
            let args = crate::parse_args(&v);
            let env = crate::Env {
                rust_root: dir.clone(),
                bins: HashMap::new(),
                probe: serde_json::json!({}),
            };
            let mut b = Build::new(args, env).unwrap();
            init_runtime(&mut b);
            b
        };
        let b_base = mk_build(&[]);
        let slice_key = b_base.ckpt.slice_key.clone();
        let blobs_dir = b_base.ckpt.blobs_dir.clone().unwrap();
        fs::create_dir_all(&blobs_dir).unwrap();
        let s0 = "{\"laws\":1}\n";
        let s1 = "{\"laws\":1,\"emit_inputs\":{\"live_paras_merged\":2}}\n";
        fs::write(blobs_dir.join("summary_check.json"), s0).unwrap();
        fs::write(out_dir.join("summary.json"), s1).unwrap();
        fs::write(
            out_dir.join("emit_inputs.json"),
            "{\"live_paras_merged\":2}\n",
        )
        .unwrap();
        let s0_sha = sha256_file(&blobs_dir.join("summary_check.json").to_string_lossy()).unwrap();
        let s1_sha = sha256_file(&out_dir.join("summary.json").to_string_lossy()).unwrap();
        let ei_sha = sha256_file(&out_dir.join("emit_inputs.json").to_string_lossy()).unwrap();

        let mut stages = BTreeMap::new();
        for st in required_active_stages() {
            let mut rec = StageRecord {
                sig: b_base.stage_sigs.sig_for_stage(st).unwrap_or_default(),
                ..Default::default()
            };
            if st == "check" {
                rec.blobs
                    .insert("summary_check.json".into(), s0_sha.clone());
                rec.outputs.insert("summary.json".into(), s0_sha.clone());
            } else if st == "emit" {
                rec.outputs.insert("summary.json".into(), s1_sha.clone());
                rec.outputs
                    .insert("emit_inputs.json".into(), ei_sha.clone());
            } else {
                rec.absent_outputs
                    .push(format!("__absent_probe_{st}__.out"));
            }
            stages.insert(st.to_string(), rec);
        }
        let manifest = CkptManifest {
            schema: CKPT_SCHEMA,
            slices: BTreeMap::from([(
                slice_key.clone(),
                SliceCkpt {
                    last_flush_unix_ms: 0,
                    input_files_sha256: b_base.ckpt.cur_input_sha.clone(),
                    input_files_meta: BTreeMap::new(),
                    stages,
                },
            )]),
        };
        let mp = manifest_path(&cache_dir);
        fs::create_dir_all(mp.parent().unwrap()).unwrap();
        fs::write(&mp, serde_json::to_vec(&manifest).unwrap()).unwrap();

        // 양성 대조: check 의 summary.json 해시는 emit 전 값(S0)이라 면제되고 emit 이 S1 을 고정한다.
        let b_pos = mk_build(&[]);
        assert!(
            verify_fast_unchanged_guard(&b_pos),
            "no-sem slice with check(S0) + emit(S1) summary pins must pass fast_unchanged guard"
        );
        // 음성 대조: emit 이 고정한 최종 summary.json 이 변조되면 가드가 거부한다.
        fs::write(
            out_dir.join("summary.json"),
            "{\"laws\":1,\"emit_inputs\":{\"live_paras_merged\":99}}\n",
        )
        .unwrap();
        let b_neg = mk_build(&[]);
        assert!(
            !verify_fast_unchanged_guard(&b_neg),
            "tampered final summary.json must fail fast_unchanged guard in no-sem slice"
        );

        // --no-sem --no-lean 슬라이스에서는 emit·norm_checks 둘 다 summary.json 을 바꾸지 않는다.
        // check 레코드의 summary.json 해시를 그대로 검증해야 한다(조건의 no_lean 축 고정).
        let b_nl = mk_build(&["--no-lean"]);
        let slice_nl = b_nl.ckpt.slice_key.clone();
        assert_ne!(slice_nl, slice_key, "--no-lean must change the slice key");
        let blobs_nl = b_nl.ckpt.blobs_dir.clone().unwrap();
        fs::create_dir_all(&blobs_nl).unwrap();
        let s0_nl = "{\"laws\":1}\n";
        let s1_nl = "{\"laws\":1,\"emit_inputs\":{\"live_paras_merged\":2}}\n";
        fs::write(blobs_nl.join("summary_check.json"), s0_nl).unwrap();
        fs::write(out_dir.join("summary.json"), s0_nl).unwrap();
        let s0n_sha = sha256_file(&blobs_nl.join("summary_check.json").to_string_lossy()).unwrap();
        let mut stages_nl = BTreeMap::new();
        for st in required_active_stages() {
            let mut rec = StageRecord {
                sig: b_nl.stage_sigs.sig_for_stage(st).unwrap_or_default(),
                ..Default::default()
            };
            if st == "check" {
                rec.blobs
                    .insert("summary_check.json".into(), s0n_sha.clone());
                rec.outputs.insert("summary.json".into(), s0n_sha.clone());
            } else {
                rec.absent_outputs
                    .push(format!("__absent_probe_{st}__.out"));
            }
            stages_nl.insert(st.to_string(), rec);
        }
        let manifest_nl = CkptManifest {
            schema: CKPT_SCHEMA,
            slices: BTreeMap::from([(
                slice_nl.clone(),
                SliceCkpt {
                    last_flush_unix_ms: 0,
                    input_files_sha256: b_nl.ckpt.cur_input_sha.clone(),
                    input_files_meta: BTreeMap::new(),
                    stages: stages_nl,
                },
            )]),
        };
        fs::write(&mp, serde_json::to_vec(&manifest_nl).unwrap()).unwrap();
        let b_nl_ok = mk_build(&["--no-lean"]);
        assert!(
            verify_fast_unchanged_guard(&b_nl_ok),
            "no-sem no-lean slice with intact check summary must pass fast_unchanged guard"
        );
        fs::write(out_dir.join("summary.json"), s1_nl).unwrap();
        let b_nl_tamper = mk_build(&["--no-lean"]);
        assert!(
            !verify_fast_unchanged_guard(&b_nl_tamper),
            "no-sem no-lean slice: tampered summary.json must fail (check verifies summary hash)"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn inv03_issue1187_no_sem_emit_restores_check_summary_blob() {
        // check 를 체크포인트로 건너뛰고 emit 이 다시 실행될 때는 summary.json 을 check 의 원본
        // 블롭(summary_check.json)으로 되돌린 뒤 emit 이 다시 쓰게 한다. --no-sem 의 norm_checks 나
        // --no-lean 의 emit 처럼 summary.json 을 다시 쓰지 않는 단계는 되돌리지 않는다(#1187 blk-1).
        let dir = std::env::temp_dir().join(format!(
            "klaw_ckpt_1187_restore_{}_{}",
            std::process::id(),
            NONCE_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        let raw_dir = dir.join("raw");
        let out_dir = dir.join("out");
        let cache_dir = dir.join("cache");
        fs::create_dir_all(&raw_dir).unwrap();
        fs::create_dir_all(&out_dir).unwrap();
        fs::create_dir_all(&cache_dir).unwrap();
        fs::write(
            raw_dir.join("001.xml"),
            "<법령><기본정보><법령ID>001</법령ID></기본정보></법령>\n",
        )
        .unwrap();
        let mk_build = |extra: &[&str]| -> Build {
            let mut v: Vec<String> = vec![
                "all".into(),
                "--raw".into(),
                raw_dir.to_string_lossy().into(),
                "--out".into(),
                out_dir.to_string_lossy().into(),
                "--cache-dir".into(),
                cache_dir.to_string_lossy().into(),
                "--date".into(),
                "20261223".into(),
                "--incremental".into(),
                "--no-sem".into(),
                "--jobs".into(),
                "1".into(),
            ];
            for x in extra {
                v.push((*x).to_string());
            }
            let args = crate::parse_args(&v);
            let env = crate::Env {
                rust_root: dir.clone(),
                bins: HashMap::new(),
                probe: serde_json::json!({}),
            };
            let mut b = Build::new(args, env).unwrap();
            init_runtime(&mut b);
            b
        };
        let s0 = "{\"laws\":1}\n";
        let s1 = "{\"laws\":1,\"emit_inputs\":{\"live_paras_merged\":2}}\n";

        let mut b = mk_build(&[]);
        let blobs_dir = b.ckpt.blobs_dir.clone().unwrap();
        fs::create_dir_all(&blobs_dir).unwrap();
        fs::write(blobs_dir.join("summary_check.json"), s0).unwrap();
        fs::write(out_dir.join("summary.json"), s1).unwrap();
        b.ckpt.skipped_set.insert("check".into());
        b.ckpt.invalidated_state_once = true;

        // 양성: --no-sem && !no_lean 에서 check 를 건너뛰고 emit 을 다시 실행하면 check 블롭으로 복원.
        prepare_before_stage_exec(&mut b, "emit").unwrap();
        assert_eq!(
            fs::read_to_string(out_dir.join("summary.json")).unwrap(),
            s0,
            "no-sem emit re-exec after check skip must restore summary_check.json first"
        );

        // --no-sem norm_checks 는 summary.json 을 쓰지 않으므로 되돌리지 않는다.
        fs::write(out_dir.join("summary.json"), s1).unwrap();
        prepare_before_stage_exec(&mut b, "norm_checks").unwrap();
        assert_eq!(
            fs::read_to_string(out_dir.join("summary.json")).unwrap(),
            s1,
            "no-sem norm_checks must not restore summary.json"
        );

        // --no-lean emit 도 summary.json 을 쓰지 않으므로 되돌리지 않는다.
        let mut b_nl = mk_build(&["--no-lean"]);
        let blobs_nl = b_nl.ckpt.blobs_dir.clone().unwrap();
        fs::create_dir_all(&blobs_nl).unwrap();
        fs::write(blobs_nl.join("summary_check.json"), s0).unwrap();
        fs::write(out_dir.join("summary.json"), s1).unwrap();
        b_nl.ckpt.skipped_set.insert("check".into());
        b_nl.ckpt.invalidated_state_once = true;
        prepare_before_stage_exec(&mut b_nl, "emit").unwrap();
        assert_eq!(
            fs::read_to_string(out_dir.join("summary.json")).unwrap(),
            s1,
            "no-lean emit must not restore summary.json"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn inv03_issue1187_sem_no_lean_check_summary_exempt_and_norm_pin() {
        // --no-lean 이어도 sem 이 켜져 있으면 norm_checks 가 summary.json 을 다시 쓰므로
        // check 레코드의 summary.json 해시는 면제되고(!no_sem 축), 최종 해시는 norm_checks
        // 레코드가 고정한다. 면제 조건에서 !no_sem 축을 빼는 뮤턴트(!no_lean 만)는
        // no-sem 슬라이스 테스트만으로는 생존하므로 이 슬라이스로 고정한다(INV-03/INV-07).
        let dir = std::env::temp_dir().join(format!(
            "klaw_ckpt_1187_sem_nolean_{}_{}",
            std::process::id(),
            NONCE_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        let raw_dir = dir.join("raw");
        let out_dir = dir.join("out");
        let cache_dir = dir.join("cache");
        fs::create_dir_all(&raw_dir).unwrap();
        fs::create_dir_all(&out_dir).unwrap();
        fs::create_dir_all(&cache_dir).unwrap();
        fs::write(
            raw_dir.join("001.xml"),
            "<법령><기본정보><법령ID>001</법령ID></기본정보></법령>\n",
        )
        .unwrap();
        let mk_build = || -> Build {
            let v: Vec<String> = vec![
                "all".into(),
                "--raw".into(),
                raw_dir.to_string_lossy().into(),
                "--out".into(),
                out_dir.to_string_lossy().into(),
                "--cache-dir".into(),
                cache_dir.to_string_lossy().into(),
                "--date".into(),
                "20261223".into(),
                "--incremental".into(),
                "--no-lean".into(),
                "--jobs".into(),
                "1".into(),
            ];
            let args = crate::parse_args(&v);
            let env = crate::Env {
                rust_root: dir.clone(),
                bins: HashMap::new(),
                probe: serde_json::json!({}),
            };
            let mut b = Build::new(args, env).unwrap();
            init_runtime(&mut b);
            b
        };
        let b_base = mk_build();
        let slice_key = b_base.ckpt.slice_key.clone();
        let blobs_dir = b_base.ckpt.blobs_dir.clone().unwrap();
        fs::create_dir_all(&blobs_dir).unwrap();
        let s0 = "{\"laws\":1}\n";
        let s1 = "{\"laws\":1,\"norm_edges\":2}\n";
        fs::write(blobs_dir.join("summary_check.json"), s0).unwrap();
        fs::write(out_dir.join("summary.json"), s1).unwrap();
        let s0_sha = sha256_file(&blobs_dir.join("summary_check.json").to_string_lossy()).unwrap();
        let s1_sha = sha256_file(&out_dir.join("summary.json").to_string_lossy()).unwrap();
        let mut stages = BTreeMap::new();
        for st in required_active_stages() {
            let mut rec = StageRecord {
                sig: b_base.stage_sigs.sig_for_stage(st).unwrap_or_default(),
                ..Default::default()
            };
            if st == "check" {
                rec.blobs.insert("summary_check.json".into(), s0_sha.clone());
                rec.outputs.insert("summary.json".into(), s0_sha.clone());
            } else if st == "norm_checks" {
                rec.outputs.insert("summary.json".into(), s1_sha.clone());
            } else {
                rec.absent_outputs
                    .push(format!("__absent_probe_{st}__.out"));
            }
            stages.insert(st.to_string(), rec);
        }
        let manifest = CkptManifest {
            schema: CKPT_SCHEMA,
            slices: BTreeMap::from([(
                slice_key,
                SliceCkpt {
                    last_flush_unix_ms: 0,
                    input_files_sha256: b_base.ckpt.cur_input_sha.clone(),
                    input_files_meta: BTreeMap::new(),
                    stages,
                },
            )]),
        };
        let mp = manifest_path(&cache_dir);
        fs::create_dir_all(mp.parent().unwrap()).unwrap();
        fs::write(&mp, serde_json::to_vec(&manifest).unwrap()).unwrap();
        // 양성: check 의 S0 해시는 norm_checks 재작성으로 면제되고 norm_checks 가 S1 을 고정한다.
        let b_pos = mk_build();
        assert!(
            verify_fast_unchanged_guard(&b_pos),
            "sem no-lean slice with check(S0) + norm_checks(S1) summary pins must pass"
        );
        // 음성: 최종 summary.json 변조는 norm_checks 고정에 걸려 거부된다.
        fs::write(out_dir.join("summary.json"), "{\"laws\":1,\"norm_edges\":99}\n").unwrap();
        let b_neg = mk_build();
        assert!(
            !verify_fast_unchanged_guard(&b_neg),
            "tampered final summary.json must fail fast_unchanged guard in sem no-lean slice"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn inv03_inv10_laws_and_checks_module_requires_files() {
        let dir = std::env::temp_dir().join(format!(
            "klaw_ckpt_laws_checks_req_{}_{}",
            std::process::id(),
            NONCE_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        let out = dir.join("out");
        let blobs = dir.join("blobs");
        fs::create_dir_all(&blobs).unwrap();

        for (rel, body) in [
            ("emit_inputs.json", "{\"live_paras_merged\":0}\n"),
            ("lean/lakefile.toml", "-- lakefile\n"),
            ("lean/lean-toolchain", "leanprover/lean4:v4.35.0\n"),
            ("lean/lake-manifest.json", "{\"version\":\"1.3.0\"}\n"),
            ("lean/KLawC/Core.lean", "-- core\n"),
            ("lean/KLawC/Theories.lean", "-- theories\n"),
            ("lean/KLawC/AuditCmd.lean", "-- audit\n"),
        ] {
            let f = out.join(rel);
            fs::create_dir_all(f.parent().unwrap()).unwrap();
            fs::write(&f, body).unwrap();
        }

        // 1) 음성: KLawC.Laws.* (및 KLawC.Laws) 모듈이 있는데 Laws 디렉터리가 부재하거나 빈 디렉터리(0개)면 기록이 실패한다.
        for law_mod in ["KLawC.Laws.B000", "KLawC.Laws"] {
            let mods = vec![
                serde_json::json!("KLawC.Core"),
                serde_json::json!("KLawC.Theories"),
                serde_json::json!(law_mod),
            ];
            let _ = fs::remove_dir_all(out.join("lean/KLawC/Laws"));
            let mut rec_absent = StageRecord {
                sig: "sig_emit".into(),
                ..Default::default()
            };
            let err = record_emit_lean_outputs(&out, &mut rec_absent, &mods, true)
                .expect_err("Laws module with absent Laws dir must fail recording");
            assert!(err.contains("Laws"), "{err}");

            fs::create_dir_all(out.join("lean/KLawC/Laws")).unwrap();
            let mut rec_empty = StageRecord {
                sig: "sig_emit".into(),
                ..Default::default()
            };
            let err = record_emit_lean_outputs(&out, &mut rec_empty, &mods, true)
                .expect_err("Laws module with 0 Laws files must fail recording");
            assert!(err.contains("Laws"), "{err}");
        }

        // 선언된 구체 모듈(B000.lean)이 없고 다른 파일(B999.lean)만 있어도 기록이 실패한다.
        fs::write(out.join("lean/KLawC/Laws/B999.lean"), "-- other\n").unwrap();
        let mods_b000 = vec![
            serde_json::json!("KLawC.Core"),
            serde_json::json!("KLawC.Theories"),
            serde_json::json!("KLawC.Laws.B000"),
        ];
        let mut rec_mismatch = StageRecord {
            sig: "sig_emit".into(),
            ..Default::default()
        };
        assert!(
            record_emit_lean_outputs(&out, &mut rec_mismatch, &mods_b000, true).is_err(),
            "declared KLawC.Laws.B000 missing on disk must fail even if B999.lean exists"
        );
        fs::remove_file(out.join("lean/KLawC/Laws/B999.lean")).unwrap();

        // 2) 양성 대조: Laws 모듈이 없으면 0개 계수 기대값으로 기록·검증되고, 잔재가 있으면 거부된다.
        let core_only = vec![
            serde_json::json!("KLawC.Core"),
            serde_json::json!("KLawC.Theories"),
        ];
        let mut rec_no_laws = StageRecord {
            sig: "sig_emit".into(),
            ..Default::default()
        };
        record_emit_lean_outputs(&out, &mut rec_no_laws, &core_only, true).unwrap();
        assert_eq!(
            rec_no_laws.dir_counts.get("lean/KLawC/Laws|lean|rec"),
            Some(&0)
        );
        assert!(
            verify_stage_record_artifacts(&out, &blobs, None, &rec_no_laws, false, false).is_ok(),
            "no Laws module + 0 Laws files must verify"
        );

        // 3) 양성 대조: KLawC.Laws.B000 + B000.lean 존재 시 기록·검증 통과.
        fs::write(out.join("lean/KLawC/Laws/B000.lean"), "-- b000\n").unwrap();
        assert!(
            verify_stage_record_artifacts(&out, &blobs, None, &rec_no_laws, false, false).is_err(),
            "leftover B000.lean under 0-count expectation must fail verification"
        );
        let mut rec_with_law = StageRecord {
            sig: "sig_emit".into(),
            ..Default::default()
        };
        record_emit_lean_outputs(&out, &mut rec_with_law, &mods_b000, true).unwrap();
        assert_eq!(
            rec_with_law.dir_counts.get("lean/KLawC/Laws|lean|rec"),
            Some(&1)
        );
        assert!(
            verify_stage_record_artifacts(&out, &blobs, None, &rec_with_law, false, false).is_ok(),
            "matching Laws module and file must verify"
        );

        // 4) norm_checks 의 KLawC.Checks.* 도 동일한 0파일·누락 거부 계약을 따른다.
        fs::create_dir_all(out.join("lean/KLawC/Checks")).unwrap();
        for chk_mod in ["KLawC.Checks.C000", "KLawC.Checks"] {
            let mut outs = BTreeMap::new();
            assert!(
                record_prefixed_module_dir_outputs(
                    &out,
                    &mut outs,
                    &[serde_json::json!(chk_mod)],
                    "KLawC.Checks",
                    "lean/KLawC/Checks",
                )
                .is_err(),
                "{chk_mod} with 0 files in lean/KLawC/Checks must fail recording"
            );
        }
        fs::write(out.join("lean/KLawC/Checks/C000.lean"), "-- c000\n").unwrap();
        let mut outs_ok = BTreeMap::new();
        let n_chk = record_prefixed_module_dir_outputs(
            &out,
            &mut outs_ok,
            &[serde_json::json!("KLawC.Checks.C000")],
            "KLawC.Checks",
            "lean/KLawC/Checks",
        )
        .unwrap();
        assert_eq!(n_chk, 1);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn inv10_issue1159_ckpt_write_failure_policy_unifies_stage_and_manifest() {
        let dir = std::env::temp_dir().join(format!(
            "klaw_ckpt_1159_policy_{}_{}",
            std::process::id(),
            NONCE_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        let raw_dir = dir.join("raw");
        let out_dir = dir.join("out");
        let cache_dir = dir.join("cache");
        fs::create_dir_all(&raw_dir).unwrap();
        fs::create_dir_all(&out_dir).unwrap();
        fs::create_dir_all(&cache_dir).unwrap();
        fs::write(
            raw_dir.join("001.xml"),
            "<법령><기본정보><법령ID>001</법령ID></기본정보></법령>\n",
        )
        .unwrap();

        let mk_build = || -> Build {
            let args = crate::parse_args(&[
                "all".into(),
                "--raw".into(),
                raw_dir.to_string_lossy().into(),
                "--out".into(),
                out_dir.to_string_lossy().into(),
                "--cache-dir".into(),
                cache_dir.to_string_lossy().into(),
                "--date".into(),
                "20261223".into(),
                "--incremental".into(),
                "--no-lean".into(),
                "--no-sem".into(),
                "--jobs".into(),
                "1".into(),
            ]);
            let env = crate::Env {
                rust_root: dir.clone(),
                bins: HashMap::new(),
                probe: serde_json::json!({}),
            };
            let mut b = Build::new(args, env).unwrap();
            init_runtime(&mut b);
            b
        };

        let laws_file = dir.join("laws_tmp.jsonl");
        fs::write(&laws_file, "{\"id\":\"001\"}\n").unwrap();

        // 1) 기준선 양성: 정상 기록 및 매니페스트 flush 후 다음 실행에서 parse 0초 스킵 적중.
        let mut b1 = mk_build();
        b1.laws_path = Some(laws_file.clone());
        record_stage_after_exec_with_strict(&mut b1, "parse", &[], false)
            .expect("baseline stage ckpt record must succeed");
        assert!(b1.ckpt.has_manifest_updates());
        flush_manifest_with_strict(&mut b1, "parse", false)
            .expect("baseline manifest flush must succeed");

        let mut b_warm = mk_build();
        assert_eq!(
            try_skip_stage(&mut b_warm, "parse").unwrap(),
            true,
            "cleanly recorded parse stage must skip on warm rerun"
        );

        // 2) 단계 블롭 경로 쓰기 실패 주입(결정론적: blobs_dir 자리를 일반 파일로 치환 -> 어떤 uid/OS 에서도
        //    record_stage_after_exec_inner 의 `fs::create_dir_all(&blobs_dir)` 가 실패한다):
        //    - 기존 매니페스트의 parse 레코드는 prev.stages 에 남아 있으므로, 기록 실패한 단계를 매니페스트 병합 시
        //      제거하지 않으면(M3) 낡은 레코드가 되살아난다.
        //    - 기본 모드(strict=false): 경고 후 Ok(()) 로 본 빌드 계속 진행 + 기존 매니페스트의 parse 레코드 제거로 다음 실행 스킵 비활성화.
        //    - 엄격 모드(strict=true): 즉시 Err 반환.
        let blobs_dir = b1.ckpt.blobs_dir.clone().unwrap();
        let _ = fs::remove_dir_all(&blobs_dir);
        fs::write(&blobs_dir, b"not a directory\n").unwrap();
        assert!(
            fs::create_dir_all(&blobs_dir).is_err(),
            "regular file at blobs_dir must deterministically fail create_dir_all on any uid/OS"
        );

        let mut b_blob_strict = mk_build();
        b_blob_strict.laws_path = Some(laws_file.clone());
        assert!(
            record_stage_after_exec_with_strict(&mut b_blob_strict, "parse", &[], true).is_err(),
            "strict mode must fail immediately on stage ckpt blob write error"
        );

        let mut b_blob_warn = mk_build();
        b_blob_warn.laws_path = Some(laws_file.clone());
        record_stage_after_exec_with_strict(&mut b_blob_warn, "parse", &[], false)
            .expect("default non-strict mode must warn and continue when stage ckpt blob write fails");
        assert!(
            b_blob_warn.ckpt.has_manifest_updates(),
            "failed stage record must mark manifest exclusion update"
        );
        flush_manifest_with_strict(&mut b_blob_warn, "parse", false)
            .expect("manifest flush removing failed stage record must succeed");

        let persisted_after_blob_fail = load_manifest_warn(&cache_dir).expect("manifest exists");
        assert!(
            !persisted_after_blob_fail
                .slices
                .get(&b1.ckpt.slice_key)
                .unwrap()
                .stages
                .contains_key("parse"),
            "failed stage record must be evicted from persisted manifest instead of resurrected from prev.stages"
        );
        let mut b_after_blob_fail = mk_build();
        assert_eq!(
            try_skip_stage(&mut b_after_blob_fail, "parse").unwrap(),
            false,
            "stage whose ckpt record failed must be excluded from warm skip even when old blobs remain on disk"
        );
        assert!(
            !verify_fast_unchanged_guard(&b_after_blob_fail),
            "fast_unchanged guard must also reject slice missing failed stage record"
        );

        // 주입 제거: blobs_dir 를 다시 디렉터리로 되돌려 3) 의 정상 단계 기록이 가능하게 한다.
        fs::remove_file(&blobs_dir).unwrap();
        fs::create_dir_all(&blobs_dir).unwrap();

        // 3) 매니페스트 flush 쓰기 실패 주입(manifest.json 경로를 비어 있지 않은 디렉터리로 치환 -> rename EISDIR):
        //    - 단계 기록(record_stage_after_exec)은 성공한 상태에서 단계 직후 flush_manifest_after_stage 가 호출되더라도
        //      기본 모드(strict=false)는 빌드를 중단시키지 않고 Ok(()) 를 반환하며 다음 실행 스킵만 비활성화.
        //    - 엄격 모드(strict=true)는 즉시 Err("[ckpt:manifest] ...") 반환.
        let mp = manifest_path(&cache_dir);
        let _ = fs::remove_file(&mp);
        fs::create_dir_all(mp.join("blocker")).unwrap();

        let mut b_mf_strict = mk_build();
        b_mf_strict.laws_path = Some(laws_file.clone());
        record_stage_after_exec_with_strict(&mut b_mf_strict, "parse", &[], true).unwrap();
        let strict_err = flush_manifest_with_strict(&mut b_mf_strict, "parse", true)
            .expect_err("strict mode must fail when manifest.json flush fails");
        assert!(strict_err.starts_with("[ckpt:manifest]"), "{strict_err}");

        let mut b_mf_warn = mk_build();
        b_mf_warn.laws_path = Some(laws_file);
        record_stage_after_exec_with_strict(&mut b_mf_warn, "parse", &[], false).unwrap();
        crate::flush_manifest_after_stage(&mut b_mf_warn, "parse")
            .expect("default flush_manifest_after_stage must warn and keep build running on manifest write failure");

        let mut b_after_mf_fail = mk_build();
        assert_eq!(
            try_skip_stage(&mut b_after_mf_fail, "parse").unwrap(),
            false,
            "unflushed manifest must keep warm skip disabled on next run"
        );
        assert!(
            !verify_fast_unchanged_guard(&b_after_mf_fail),
            "unflushed manifest must keep fast_unchanged disabled on next run"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn inv10_issue1159_fast_unchanged_guard_rejects_stale_input_sha() {
        let dir = std::env::temp_dir().join(format!(
            "klaw_ckpt_1159_guard_{}_{}",
            std::process::id(),
            NONCE_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        let raw_dir = dir.join("raw");
        let out_dir = dir.join("out");
        let cache_dir = dir.join("cache");
        fs::create_dir_all(&raw_dir).unwrap();
        fs::create_dir_all(&out_dir).unwrap();
        fs::create_dir_all(&cache_dir).unwrap();
        let raw_xml = raw_dir.join("001.xml");
        fs::write(
            &raw_xml,
            "<법령><기본정보><법령ID>001</법령ID></기본정보></법령>\n",
        )
        .unwrap();

        let mk_build = || -> Build {
            let args = crate::parse_args(&[
                "all".into(),
                "--raw".into(),
                raw_dir.to_string_lossy().into(),
                "--out".into(),
                out_dir.to_string_lossy().into(),
                "--cache-dir".into(),
                cache_dir.to_string_lossy().into(),
                "--date".into(),
                "20261223".into(),
                "--incremental".into(),
                "--no-lean".into(),
                "--no-sem".into(),
                "--jobs".into(),
                "1".into(),
            ]);
            let env = crate::Env {
                rust_root: dir.clone(),
                bins: HashMap::new(),
                probe: serde_json::json!({}),
            };
            let mut b = Build::new(args, env).unwrap();
            init_runtime(&mut b);
            b
        };

        let b_base = mk_build();
        assert!(
            !b_base.ckpt.cur_input_sha.is_empty(),
            "baseline input file sha must be computed"
        );
        let slice_key = b_base.ckpt.slice_key.clone();

        // 가드를 통과할 수 있는 합성 슬라이스: required_active_stages() 10개 레코드가 현재 빌드의
        // 단계 서명과 일치하고, 산출물 검증은 존재하지 않는 absent_outputs 로 비공허(vacuous 아님)를 만족한다.
        let mut stages = BTreeMap::new();
        for st in required_active_stages() {
            stages.insert(
                st.to_string(),
                StageRecord {
                    sig: b_base.stage_sigs.sig_for_stage(st).unwrap_or_default(),
                    blobs: BTreeMap::new(),
                    outputs: BTreeMap::new(),
                    store_outputs: BTreeMap::new(),
                    store_file_count: None,
                    absent_outputs: vec![format!("__absent_probe_{st}__.out")],
                    dir_counts: BTreeMap::new(),
                    meta: Value::Null,
                },
            );
        }
        let write_slice = |input_sha: BTreeMap<String, String>| {
            let mut m = CkptManifest {
                schema: CKPT_SCHEMA,
                slices: BTreeMap::new(),
            };
            m.slices.insert(
                slice_key.clone(),
                SliceCkpt {
                    last_flush_unix_ms: 0,
                    input_files_sha256: input_sha,
                    input_files_meta: BTreeMap::new(),
                    stages: stages.clone(),
                },
            );
            let mp = manifest_path(&cache_dir);
            fs::create_dir_all(mp.parent().unwrap()).unwrap();
            fs::write(&mp, serde_json::to_vec(&m).unwrap()).unwrap();
        };

        // 1) 양성 대조: 슬라이스의 input_files_sha256 이 현재 입력과 같으면 가드가 통과한다.
        write_slice(b_base.ckpt.cur_input_sha.clone());
        let b_pos = mk_build();
        assert!(
            verify_fast_unchanged_guard(&b_pos),
            "matching input sha slice must pass fast_unchanged guard (positive control)"
        );

        // 2) 음성 대조(BLK-1 / 변이 M6): 원문 내용이 바뀌어 현재 입력 해시가 슬라이스와 달라지면
        //    단계 서명·산출물 검증은 모두 통과하더라도 가드는 반드시 false 를 반환해야 한다.
        fs::write(
            &raw_xml,
            "<법령><기본정보><법령ID>001</법령ID><조문내용>개정</조문내용></기본정보></법령>\n",
        )
        .unwrap();
        let b_neg = mk_build();
        assert_ne!(
            b_neg.ckpt.cur_input_sha, b_base.ckpt.cur_input_sha,
            "changed raw input must change cur_input_sha"
        );
        assert!(
            !verify_fast_unchanged_guard(&b_neg),
            "stale slice input_files_sha256 must be rejected by fast_unchanged guard after input change"
        );
        let mut b_neg_skip = mk_build();
        assert_eq!(
            try_skip_stage(&mut b_neg_skip, "parse").unwrap(),
            false,
            "stale slice must not 0s-skip parse after input content change"
        );

        // 3) 레거시 슬라이스(input_files_sha256 이 빈 맵)도 보수적으로 거부한다.
        write_slice(BTreeMap::new());
        let b_legacy = mk_build();
        assert!(
            !verify_fast_unchanged_guard(&b_legacy),
            "legacy slice without input_files_sha256 must be rejected conservatively"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn inv10_issue1170_empty_cur_input_sha_and_readable_old_manifest_fail_closed() {
        let dir = std::env::temp_dir().join(format!(
            "klaw_ckpt_1170_empty_sha_{}_{}",
            std::process::id(),
            NONCE_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        let raw_dir = dir.join("raw");
        let out_dir = dir.join("out");
        let cache_dir = dir.join("cache");
        fs::create_dir_all(&raw_dir).unwrap();
        fs::create_dir_all(&out_dir).unwrap();
        fs::create_dir_all(&cache_dir).unwrap();

        for f in [
            "summary.json", "faults.jsonl", "brackets.jsonl", "equiv.jsonl",
            "caps.jsonl", "surcharges.jsonl", "amend_impact.jsonl", "quorum.jsonl",
            "deleg.jsonl", "mirrors.jsonl", "limitation.jsonl", "hours.jsonl", "expiry.jsonl",
        ] {
            let init = if f == "summary.json" { r#"{"laws":0}"# } else { "" };
            fs::write(out_dir.join(f), init).unwrap();
        }
        assert!(crate::outputs_ready(&out_dir, true, true, false));

        let raw_xml = raw_dir.join("001.xml");
        let v1_bytes = "<법령><기본정보><법령ID>001</법령ID></기본정보></법령>\n";
        let v2_bytes = "<법령><기본정보><법령ID>001</법령ID><조문내용>개정</조문내용></기본정보></법령>\n";
        fs::write(&raw_xml, v1_bytes).unwrap();

        let mk_raw_build = || -> Build {
            let args = crate::parse_args(&[
                "all".into(), "--raw".into(), raw_dir.to_string_lossy().into(),
                "--out".into(), out_dir.to_string_lossy().into(),
                "--cache-dir".into(), cache_dir.to_string_lossy().into(),
                "--date".into(), "20261223".into(), "--incremental".into(),
                "--no-lean".into(), "--no-sem".into(), "--jobs".into(), "1".into(),
            ]);
            let env = crate::Env {
                rust_root: dir.clone(),
                bins: HashMap::new(),
                probe: serde_json::json!({}),
            };
            Build::new(args, env).unwrap()
        };

        let mut b_v1 = mk_raw_build();
        init_runtime(&mut b_v1);
        let v1_sha = b_v1.ckpt.cur_input_sha.clone();
        assert!(!v1_sha.is_empty());
        let slice_key = b_v1.ckpt.slice_key.clone();

        for st in required_active_stages() {
            b_v1.ckpt.new_stages.insert(
                st.to_string(),
                StageRecord {
                    sig: b_v1.stage_sigs.sig_for_stage(st).unwrap_or_default(),
                    blobs: BTreeMap::new(),
                    outputs: BTreeMap::new(),
                    store_outputs: BTreeMap::new(),
                    store_file_count: None,
                    absent_outputs: vec![format!("__absent_probe_{st}__.out")],
                    dir_counts: BTreeMap::new(),
                    meta: Value::Null,
                },
            );
        }
        flush_manifest(&mut b_v1).expect("V1 manifest flush must succeed");

        let write_state_json = |b_ref: &Build, sha_map: &BTreeMap<String, String>| {
            let st_val = serde_json::json!({
                "sha256": { "001": "law_sha" },
                "files_sha256": sha_map,
                "args_sig": b_ref.args_sig,
                "edges": []
            });
            fs::write(b_ref.state_path(), serde_json::to_vec(&st_val).unwrap()).unwrap();
        };

        // 1) 양성 대조: 정상 cur_input_sha + 일치하는 매니페스트·state.json 에서는 실제 stage_fast_unchanged 가 true 반환.
        write_state_json(&b_v1, &v1_sha);
        let mut b_pos = mk_raw_build();
        init_runtime(&mut b_pos);
        crate::stage_prepare(&mut b_pos).unwrap();
        assert!(b_pos.outputs_ok && verify_fast_unchanged_guard(&b_pos));
        assert!(crate::stage_fast_unchanged(&mut b_pos).unwrap());

        // 2) 읽기 가능한 구 매니페스트 케이스: .manifest.lock 잠금 실패 시 기존 V1 manifest.json 은 읽기 가능하게 남고,
        //    비엄격 모드는 계속 진행해 state.json 만 V2 해시로 갱신될 수 있다.
        fs::write(&raw_xml, v2_bytes).unwrap();
        let lock_p = cache_dir.join("stage_ckpt").join(".manifest.lock");
        let _ = fs::remove_file(&lock_p);
        fs::create_dir_all(lock_p.join("blocker")).unwrap();

        let mut b_v2_flush = mk_raw_build();
        init_runtime(&mut b_v2_flush);
        let v2_sha = b_v2_flush.ckpt.cur_input_sha.clone();
        assert!(!v2_sha.is_empty() && v2_sha != v1_sha);
        b_v2_flush.ckpt.new_stages = b_v1.ckpt.new_stages.clone();

        let strict_err = flush_manifest_with_strict(&mut b_v2_flush, "final", true).unwrap_err();
        assert!(strict_err.starts_with("[ckpt:manifest]"), "{strict_err}");
        crate::flush_manifest_after_stage(&mut b_v2_flush, "final").unwrap();

        let readable_old_mf = load_manifest_warn(&cache_dir)
            .expect("old V1 manifest.json must remain intact and readable");
        assert_eq!(readable_old_mf.slices[&slice_key].input_files_sha256, v1_sha);
        write_state_json(&b_v2_flush, &v2_sha);

        let mut b_v2_norm = mk_raw_build();
        init_runtime(&mut b_v2_norm);
        crate::stage_prepare(&mut b_v2_norm).unwrap();
        assert!(!verify_fast_unchanged_guard(&b_v2_norm));
        assert!(!crate::stage_fast_unchanged(&mut b_v2_norm).unwrap());
        assert!(!try_skip_stage(&mut b_v2_norm, "parse").unwrap());

        // 3) BLK-1 회귀: init_runtime 시점에 일시적 원문 부재로 cur_input_sha 가 비어 있고,
        //    stage_fast_unchanged 직전 V2 원문이 복구되어 state.json(V2)과 일치하더라도 fail-closed(false) 여야 한다.
        let mut b_transient = mk_raw_build();
        fs::remove_file(&raw_xml).unwrap();
        init_runtime(&mut b_transient);
        assert!(b_transient.ckpt.cur_input_sha.is_empty());
        fs::write(&raw_xml, v2_bytes).unwrap();
        crate::stage_prepare(&mut b_transient).unwrap();
        assert!(b_transient.outputs_ok);
        assert!(!verify_fast_unchanged_guard(&b_transient));
        assert!(!crate::stage_fast_unchanged(&mut b_transient).unwrap());
        assert!(!try_skip_stage(&mut b_transient, "parse").unwrap());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn inv10_issue1170_flush_merges_prev_stages_only_on_matching_input_sha() {
        // BLK-1 (#1170): 입력 해시가 바뀐 부분 flush 가 이전 입력의 단계 레코드를 새 해시
        // 아래 병합하면 다음 실행이 낡은 블롭을 스킵할 수 있다(과소무효화). 양쪽 해시가
        // 비어 있지 않고 일치할 때만 병합하고, 불일치·빈값은 과잉무효화해야 한다.
        let dir = std::env::temp_dir().join(format!(
            "klaw_ckpt_1170_merge_{}_{}",
            std::process::id(),
            NONCE_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let sk = "slice_merge_probe";

        let sha = |v: &str| -> BTreeMap<String, String> {
            BTreeMap::from([("001.xml".to_string(), v.to_string())])
        };
        let meta = |size: u64| -> BTreeMap<String, FileMetaGuardSerial> {
            BTreeMap::from([(
                "001.xml".to_string(),
                FileMetaGuardSerial {
                    size,
                    mtime_ns: 7,
                    ctime_ns: 0,
                    ino: 0,
                    dev: 0,
                },
            )])
        };
        let rec = |sig: &str| StageRecord {
            sig: sig.to_string(),
            ..Default::default()
        };
        let slice = |input: BTreeMap<String, String>,
                     input_meta: BTreeMap<String, FileMetaGuardSerial>,
                     stages: &[(&str, &str)]|
         -> SliceCkpt {
            SliceCkpt {
                last_flush_unix_ms: 0,
                input_files_sha256: input,
                input_files_meta: input_meta,
                stages: stages
                    .iter()
                    .map(|(st, sig)| (st.to_string(), rec(sig)))
                    .collect(),
            }
        };
        let seed_prev = |prev: SliceCkpt| {
            let mp = manifest_path(&dir);
            fs::create_dir_all(mp.parent().unwrap()).unwrap();
            let m = CkptManifest {
                schema: CKPT_SCHEMA,
                slices: BTreeMap::from([(sk.to_string(), prev)]),
            };
            fs::write(&mp, serde_json::to_vec(&m).unwrap()).unwrap();
        };
        let persisted = || load_manifest_warn(&dir).unwrap().slices.remove(sk).unwrap();

        // 1) 양성 대조: 같은 입력 해시의 부분 flush 는 이전 후단 레코드를 병합하고,
        //    이번 flush 에 메타가 없으면 이전 메타를 이어받는다. 기록 실패 단계는 제외한다.
        seed_prev(slice(
            sha("V1SHA"),
            meta(11),
            &[("parse", "V1SIG"), ("check", "V1CHK")],
        ));
        let failed = BTreeSet::from(["check".to_string()]);
        flush_slice_to_manifest_locked_with_exclusions(
            &dir,
            sk,
            slice(sha("V1SHA"), BTreeMap::new(), &[("resolve", "V1RES")]),
            &failed,
        )
        .unwrap();
        let p = persisted();
        assert_eq!(
            p.stages["parse"].sig, "V1SIG",
            "same-input prev stage must merge"
        );
        assert_eq!(p.stages["resolve"].sig, "V1RES");
        assert!(
            !p.stages.contains_key("check"),
            "failed stage must stay evicted even on same-input merge"
        );
        assert_eq!(
            p.input_files_meta["001.xml"].size, 11,
            "same-input flush without meta must inherit prev meta"
        );

        // 2) 음성 대조(BLK-1 실측 프로브 재현): V1 parse 뒤 V2 해시로 resolve 만 flush 하면
        //    V1 parse 레코드가 V2 해시 아래 남으면 안 된다.
        seed_prev(slice(sha("V1SHA"), meta(11), &[("parse", "V1SIG")]));
        flush_slice_to_manifest_locked(
            &dir,
            sk,
            slice(sha("V2SHA"), BTreeMap::new(), &[("resolve", "V2RES")]),
        )
        .unwrap();
        let p = persisted();
        assert_eq!(p.input_files_sha256, sha("V2SHA"));
        assert!(
            !p.stages.contains_key("parse"),
            "stale V1 stage record must not survive under V2 input hash"
        );
        assert_eq!(p.stages.len(), 1);
        assert!(
            p.input_files_meta.is_empty(),
            "meta from a different input must not be inherited"
        );

        // 3) 음성 대조: 빈 해시 flush 는 이전 해시·단계·메타를 상속하지 않는다(Mut-D 폴백 제거).
        seed_prev(slice(sha("V1SHA"), meta(11), &[("parse", "V1SIG")]));
        flush_slice_to_manifest_locked(
            &dir,
            sk,
            slice(BTreeMap::new(), BTreeMap::new(), &[("resolve", "RES")]),
        )
        .unwrap();
        let p = persisted();
        assert!(
            p.input_files_sha256.is_empty(),
            "empty-hash flush must not inherit prev input hash"
        );
        assert!(!p.stages.contains_key("parse"));
        assert!(p.input_files_meta.is_empty());

        // 4) 음성 대조: 이전 해시가 빈 레거시 슬라이스의 단계도 병합하지 않는다.
        seed_prev(slice(BTreeMap::new(), meta(11), &[("parse", "OLDSIG")]));
        flush_slice_to_manifest_locked(
            &dir,
            sk,
            slice(sha("V1SHA"), BTreeMap::new(), &[("resolve", "V1RES")]),
        )
        .unwrap();
        let p = persisted();
        assert!(
            !p.stages.contains_key("parse"),
            "legacy prev slice without input hash must not merge stages"
        );
        assert!(p.input_files_meta.is_empty());

        let _ = fs::remove_dir_all(&dir);
    }

    /// `KLAW_STRICT_STAGE_CKPT` 해석 (#1170 validNB-1, INV-10 양성·음성 대조):
    /// 표준 참·거짓 토큰(#903)은 그대로 따르고, 해석할 수 없는 비어 있지 않은 값은
    /// 경고 후 엄격(true)으로 간주한다(fail-closed). 미설정·빈 값은 기본 비엄격(false).
    #[test]
    fn inv10_issue1170_strict_stage_ckpt_invalid_value_fails_closed() {
        // 양성 대조: 켜는 표준 토큰(대소문자·앞뒤 공백 무시)은 엄격 모드.
        for on in ["1", "true", "TRUE", "yes", "on", " y ", "\tt\n"] {
            assert!(
                parse_strict_stage_ckpt(Some(on)),
                "strict token {on:?} must enable strict mode"
            );
        }
        // 양성 대조: 끄는 표준 토큰은 비엄격.
        for off in ["0", "false", "FALSE", "no", "off", "disabled", "disable", " N "] {
            assert!(
                !parse_strict_stage_ckpt(Some(off)),
                "off token {off:?} must keep non-strict mode"
            );
        }
        // 기본값: 미설정·빈 값·공백만 있는 값은 비엄격(기본 모드 그대로).
        assert!(!parse_strict_stage_ckpt(None));
        assert!(!parse_strict_stage_ckpt(Some("")));
        assert!(!parse_strict_stage_ckpt(Some("   ")));
        // 음성 대조(회귀 고정): 해석 불가 값은 이전 env_flag 기본값(false)으로 내려갔지만
        // 이제는 fail-closed로 엄격 모드다. #903 공통 토큰 해석 자체는 바꾸지 않았다.
        for bad in ["2", "01", "strict", "flase", "엄격"] {
            assert!(
                parse_strict_stage_ckpt(Some(bad)),
                "unparseable KLAW_STRICT_STAGE_CKPT={bad:?} must fail closed to strict mode"
            );
            assert_eq!(
                crate::parse_bool_token(bad),
                None,
                "token {bad:?} must stay unparseable for the #903 env_flag convention"
            );
        }
        assert_eq!(crate::parse_bool_token("1"), Some(true));
        assert_eq!(crate::parse_bool_token("off"), Some(false));
    }

    /// `KLAW_STRICT_STAGE_CKPT` 해석 불가 값이 공개 호출부 두 곳(`record_stage_after_exec`,
    /// `flush_manifest_with_policy`) 모두에 엄격 모드로 전파되는지 자식 프로세스로 고정한다
    /// (#1170 validNB-1, INV-10 양성·음성 대조 — 블롭 기록 실패·매니페스트 flush 실패 각 1회).
    /// 환경변수는 프로세스 전역이라 다른 테스트와 경합하지 않게 `--exact` 단일 테스트
    /// 자식 프로세스에서 `KLAW_STRICT_STAGE_CKPT=2` 를 넣고 실행한다.
    #[test]
    fn inv10_issue1170_strict_stage_ckpt_invalid_token_fails_closed_end_to_end() {
        let me = "stage_ckpt::tests::inv10_issue1170_strict_stage_ckpt_invalid_token_fails_closed_end_to_end";
        if std::env::var("KLAW_TEST_1170_CHILD").ok().as_deref() != Some("1") {
            let exe = std::env::current_exe().expect("current_exe for strict-env child test");
            let out = std::process::Command::new(&exe)
                .arg(me)
                .arg("--exact")
                .arg("--nocapture")
                .env("KLAW_STRICT_STAGE_CKPT", "2")
                .env("KLAW_TEST_1170_CHILD", "1")
                .output()
                .expect("spawn child test process with invalid KLAW_STRICT_STAGE_CKPT=2");
            assert!(
                out.status.success(),
                "child strict-env test failed (rc={:?})\nstdout:\n{}\nstderr:\n{}",
                out.status.code(),
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            return;
        }
        assert_eq!(
            std::env::var("KLAW_STRICT_STAGE_CKPT").ok().as_deref(),
            Some("2"),
            "parent must pass the invalid token to the child"
        );
        assert!(
            strict_stage_ckpt_enabled(),
            "invalid KLAW_STRICT_STAGE_CKPT token must enable strict mode"
        );

        // 두 공개 호출부가 모두 해석 불가 토큰을 엄격(true)으로 전파하는지 대조한다.
        let dir = std::env::temp_dir().join(format!(
            "klaw_ckpt_1170_strict_env_{}_{}",
            std::process::id(),
            NONCE_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        let mk_case = |tag: &str| -> (std::path::PathBuf, Build, std::path::PathBuf) {
            let case_dir = dir.join(tag);
            let raw_dir = case_dir.join("raw");
            let out_dir = case_dir.join("out");
            let cache_dir = case_dir.join("cache");
            fs::create_dir_all(&raw_dir).unwrap();
            fs::create_dir_all(&out_dir).unwrap();
            fs::create_dir_all(&cache_dir).unwrap();
            fs::write(
                raw_dir.join("001.xml"),
                "<법령><기본정보><법령ID>001</법령ID></기본정보></법령>\n",
            )
            .unwrap();
            let args = crate::parse_args(&[
                "all".into(),
                "--raw".into(),
                raw_dir.to_string_lossy().into(),
                "--out".into(),
                out_dir.to_string_lossy().into(),
                "--cache-dir".into(),
                cache_dir.to_string_lossy().into(),
                "--date".into(),
                "20261223".into(),
                "--incremental".into(),
                "--no-lean".into(),
                "--no-sem".into(),
                "--jobs".into(),
                "1".into(),
            ]);
            let env = crate::Env {
                rust_root: case_dir.clone(),
                bins: HashMap::new(),
                probe: serde_json::json!({}),
            };
            let laws_file = case_dir.join("laws_tmp.jsonl");
            fs::write(&laws_file, "{\"id\":\"001\"}\n").unwrap();
            let mut b = Build::new(args, env).unwrap();
            b.laws_path = Some(laws_file);
            init_runtime(&mut b);
            (case_dir, b, cache_dir)
        };

        // 1) 매니페스트 flush 실패 주입: manifest.json 자리를 비어 있지 않은 디렉터리로
        //    치환하면 rename 이 EISDIR 로 실패한다. record_stage_after_exec 는 성공하고,
        //    이어지는 flush_manifest_with_policy 가 엄격(true)으로 Err 를 내야 한다.
        let (_c_flush, mut b_flush, cache_dir_flush) = mk_case("flush");
        let mp = manifest_path(&cache_dir_flush);
        fs::create_dir_all(mp.join("blocker")).unwrap();
        record_stage_after_exec(&mut b_flush, "parse", &[])
            .expect("stage ckpt record itself must succeed before the manifest blocker");
        let err = crate::stage_ckpt::flush_manifest_with_policy(&mut b_flush, "parse").expect_err(
            "invalid KLAW_STRICT_STAGE_CKPT token must act as strict and fail manifest flush",
        );
        assert!(err.starts_with("[ckpt:manifest]"), "{err}");

        // 2) 블롭 기록 실패 주입(결정론적): blobs_dir 자리를 일반 파일로 치환하면
        //    record_stage_after_exec_inner 의 create_dir_all 이 어떤 uid/OS 에서도 실패한다.
        //    해석 불가 토큰이 엄격(true)으로 전파되어 record_stage_after_exec 자체가 Err 를
        //    내야 한다(record_stage_after_exec 호출부 env_flag 복귀 뮤턴트 V3 검출, #1170).
        let (_c_blob, mut b_blob, _cache_dir_blob) = mk_case("blob");
        let blobs_dir = b_blob.ckpt.blobs_dir.clone().unwrap();
        fs::create_dir_all(blobs_dir.parent().unwrap()).unwrap();
        let _ = fs::remove_dir_all(&blobs_dir);
        fs::write(&blobs_dir, b"not a directory\n").unwrap();
        assert!(
            fs::create_dir_all(&blobs_dir).is_err(),
            "regular file at blobs_dir must deterministically fail create_dir_all on any uid/OS"
        );
        let blob_err = record_stage_after_exec(&mut b_blob, "parse", &[]).expect_err(
            "invalid KLAW_STRICT_STAGE_CKPT token must make record_stage_after_exec fail on blob write error",
        );
        assert!(!blob_err.is_empty(), "strict record error must not be empty");

        let _ = fs::remove_dir_all(&dir);
    }

    /// `KLAW_STRICT_STAGE_CKPT` 값이 UTF-8 이 아니면 `env::var` 가 `NotUnicode` 로
    /// 실패하지만, 엄격 모드는 fail-closed 로 `true` 여야 한다 (#1170 validNB-1, INV-10).
    /// 환경변수는 프로세스 전역이라 `--exact` 단일 테스트 자식 프로세스에서
    /// `KLAW_STRICT_STAGE_CKPT=OsStr::from_bytes(b"\xff")` 를 넣고 실행한다.
    #[cfg(unix)]
    #[test]
    fn inv10_issue1170_strict_stage_ckpt_non_utf8_value_fails_closed() {
        use std::os::unix::ffi::OsStrExt;
        let me = "stage_ckpt::tests::inv10_issue1170_strict_stage_ckpt_non_utf8_value_fails_closed";
        if std::env::var("KLAW_TEST_1170_NONUTF8_CHILD").ok().as_deref() != Some("1") {
            let exe = std::env::current_exe()
                .expect("current_exe for non-UTF-8 strict-env child test");
            let out = std::process::Command::new(&exe)
                .arg(me)
                .arg("--exact")
                .arg("--nocapture")
                .env("KLAW_STRICT_STAGE_CKPT", std::ffi::OsStr::from_bytes(b"\xff"))
                .env("KLAW_TEST_1170_NONUTF8_CHILD", "1")
                .output()
                .expect("spawn child test process with non-UTF-8 KLAW_STRICT_STAGE_CKPT");
            assert!(
                out.status.success(),
                "child non-UTF-8 strict-env test failed (rc={:?})\nstdout:\n{}\nstderr:\n{}",
                out.status.code(),
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            return;
        }
        match std::env::var("KLAW_STRICT_STAGE_CKPT") {
            Err(std::env::VarError::NotUnicode(raw)) => {
                assert_eq!(
                    raw.as_bytes(),
                    b"\xff",
                    "parent must pass the raw non-UTF-8 bytes"
                );
            }
            other => panic!(
                "child must observe NotUnicode for non-UTF-8 KLAW_STRICT_STAGE_CKPT, got {other:?}"
            ),
        }
        assert!(
            strict_stage_ckpt_enabled(),
            "non-UTF-8 KLAW_STRICT_STAGE_CKPT value must fail closed to strict mode"
        );
    }

    #[test]
    fn inv10_m2s3b_prec_rotates_check_emit_store_without_invalidating_upstream() {
        let bs = sample_bin_sigs();
        let mk = |prec: &str, detc: &str| {
            StageSigs::compute(&StageSigInputs {
                parse_cache_ver_base: "pv1",
                parse_ctx_ver_base: "cv1",
                build_src_hash: "bsh1",
                raw: "raw_dir",
                part: "",
                context: "",
                date: "20261219",
                eff_date: "20261219",
                detc,
                prec,
                trty: "",
                has_trty: false,
                no_lean: false,
                no_sem: false,
                np_layer: Some(false),
                latest_mst: false,
                doc: "",
                ordin_shard: None,
                gpu_mode: "off",
                python: "python3",
                ksem: "",
                parse_cache: "",
                parse_cache_readonly: false,
                files_sha: "",
                cache_dir: "cache",
                ord_deleg_sig: "",
                knp_hash: "knp1",
                kiwi_args_json: "null",
                kb_salt_hex: "",
                lean_src: "",
                lean_toolchain: "leanprover/lean4:v4.35.0",
                group_schema: "2",
                store_dir: Some("store"),
                bin_sigs: &bs,
            })
        };
        let base = mk("", "");
        let with_prec_a = mk("snap/prec/body", "");
        let with_prec_b = mk("snap/prec2/body", "");
        let with_detc_only = mk("", "snap/detc/body");

        // Upstream stages and `tables` must NOT be invalidated by `--prec` changes.
        assert_eq!(base.parse_raw, with_prec_a.parse_raw);
        assert_eq!(base.parse_ctx, with_prec_a.parse_ctx);
        assert_eq!(base.laws_set, with_prec_a.laws_set);
        assert_eq!(base.resolve, with_prec_a.resolve);
        assert_eq!(base.tables, with_prec_a.tables);

        // `check` and downstream consumers (`emit_laws`, `sem`, `rec`, `norm`, `lake`, `store`) MUST rotate.
        assert_ne!(base.check, with_prec_a.check, "--prec must rotate StageSigs.check (INV-04)");
        assert_ne!(with_prec_a.check, with_prec_b.check, "distinct --prec paths must not collide");
        assert_ne!(
            with_prec_a.check, with_detc_only.check,
            "--prec and --detc positions in sig.check.v2 must be domain-separated"
        );
        assert_ne!(base.emit_laws, with_prec_a.emit_laws);
        assert_ne!(base.store, with_prec_a.store);
    }

    #[test]
    fn inv10_issue1182_check_detc_prec_positions_anchored() {
        // `sig.check.v2` must hash `detc` in slot 2 and `prec` in slot 3 (after `resolve`,
        // before trty/date/eff_date/binary digests). The rotation test above only asserts
        // inequality, which still passes when the two arguments are swapped; here the
        // expected digest is independently recomputed with `sha256_strs` in exact slot order.
        let bs = sample_bin_sigs();
        let mk = |detc: &str, prec: &str| {
            StageSigs::compute(&StageSigInputs {
                parse_cache_ver_base: "pv1",
                parse_ctx_ver_base: "cv1",
                build_src_hash: "bsh1",
                raw: "raw_dir",
                part: "",
                context: "",
                date: "20261219",
                eff_date: "20261219",
                detc,
                prec,
                trty: "",
                has_trty: false,
                no_lean: false,
                no_sem: false,
                np_layer: Some(false),
                latest_mst: false,
                doc: "",
                ordin_shard: None,
                gpu_mode: "off",
                python: "python3",
                ksem: "",
                parse_cache: "",
                parse_cache_readonly: false,
                files_sha: "",
                cache_dir: "cache",
                ord_deleg_sig: "",
                knp_hash: "knp1",
                kiwi_args_json: "null",
                kb_salt_hex: "",
                lean_src: "",
                lean_toolchain: "leanprover/lean4:v4.35.0",
                group_schema: "2",
                store_dir: Some("store"),
                bin_sigs: &bs,
            })
        };
        // Independent recomputation of `sig.check.v2` with `has_trty == false`.
        let anchored_check = |resolve: &str, detc: &str, prec: &str| {
            sha256_strs(&[
                "sig.check.v2",
                resolve,
                detc,
                prec,
                "",
                "20261219",
                "20261219",
                &bs.full_digest("klaw-check"),
                "no_trty",
            ])
        };

        // 1. Positive anchor: each input lands in its exact slot.
        let base = mk("", "");
        assert_eq!(base.check, anchored_check(&base.resolve, "", ""));
        let detc_only = mk("snap/detc/body", "");
        let prec_only = mk("", "snap/prec/body");
        assert_eq!(
            detc_only.check,
            anchored_check(&detc_only.resolve, "snap/detc/body", ""),
            "detc must hash into the slot right after resolve"
        );
        assert_eq!(
            prec_only.check,
            anchored_check(&prec_only.resolve, "", "snap/prec/body"),
            "prec must hash into the slot right after detc"
        );
        // Swapped slots must NOT match the anchored digest.
        assert_ne!(
            detc_only.check,
            anchored_check(&detc_only.resolve, "", "snap/detc/body"),
            "detc hashed in the prec slot (mutant E) must mismatch the anchored digest"
        );
        assert_ne!(
            prec_only.check,
            anchored_check(&prec_only.resolve, "snap/prec/body", ""),
            "prec hashed in the detc slot (mutant E) must mismatch the anchored digest"
        );

        // 2. Equivalence: detc == prec is order-independent and still matches the anchor.
        let shared = "snap/shared/body";
        let same = mk(shared, shared);
        assert_eq!(same.check, anchored_check(&same.resolve, shared, shared));
        assert_ne!(same.check, base.check);
        assert_ne!(same.check, detc_only.check);
        assert_ne!(same.check, prec_only.check);

        // 3. Single-side negatives: changing only detc or only prec must rotate `check`
        //    without leaking into `resolve`/upstream stages.
        assert_ne!(base.check, detc_only.check, "detc-only change must rotate check");
        assert_ne!(base.check, prec_only.check, "prec-only change must rotate check");
        assert_ne!(
            detc_only.check, prec_only.check,
            "detc-only and prec-only must not collide"
        );
        for (name, sig) in [
            ("base", &base),
            ("detc_only", &detc_only),
            ("prec_only", &prec_only),
            ("same", &same),
        ] {
            assert_eq!(sig.resolve, base.resolve, "{name}: check inputs must not leak into resolve");
            assert_eq!(sig.parse_raw, base.parse_raw, "{name}: parse_raw must stay unchanged");
            assert_eq!(sig.laws_set, base.laws_set, "{name}: laws_set must stay unchanged");
            assert_eq!(sig.tables, base.tables, "{name}: tables must stay unchanged");
        }
    }

    #[test]
    fn inv10_m2s3b_validnb_compute_slice_key_rotates_on_prec_and_separates_detc() {
        let dir = std::env::temp_dir().join(format!(
            "klaw_slice_key_prec_inv10_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let raw_dir = dir.join("raw");
        let out_dir = dir.join("out");
        let cache_dir = dir.join("cache");
        let prec_a = dir.join("prec_a");
        let prec_b = dir.join("prec_b");
        let shared = dir.join("shared_detc_prec");
        for d in [&raw_dir, &out_dir, &cache_dir, &prec_a, &prec_b, &shared] {
            fs::create_dir_all(d).unwrap();
        }
        fs::write(
            raw_dir.join("001.xml"),
            "<법령><기본정보><법령ID>001</법령ID></기본정보></법령>\n",
        )
        .unwrap();

        let mk_key = |detc_opt: Option<&Path>, prec_opt: Option<&Path>| -> String {
            let mut argv = vec![
                "all".into(),
                "--raw".into(),
                raw_dir.to_string_lossy().into(),
                "--out".into(),
                out_dir.to_string_lossy().into(),
                "--cache-dir".into(),
                cache_dir.to_string_lossy().into(),
                "--date".into(),
                "20261219".into(),
                "--incremental".into(),
                "--no-lean".into(),
                "--no-sem".into(),
                "--jobs".into(),
                "1".into(),
            ];
            if let Some(dp) = detc_opt {
                argv.push("--detc".into());
                argv.push(dp.to_string_lossy().into());
            }
            if let Some(pp) = prec_opt {
                argv.push("--prec".into());
                argv.push(pp.to_string_lossy().into());
            }
            let args = crate::parse_args(&argv);
            let env = crate::Env {
                rust_root: dir.clone(),
                bins: HashMap::new(),
                probe: serde_json::json!({}),
            };
            let b = Build::new(args, env).unwrap();
            compute_slice_key(&b)
        };

        let k_base = mk_key(None, None);
        let k_base_repeat = mk_key(None, None);
        let k_prec_a = mk_key(None, Some(&prec_a));
        let k_prec_b = mk_key(None, Some(&prec_b));
        let k_prec_shared = mk_key(None, Some(&shared));
        let k_detc_shared = mk_key(Some(&shared), None);
        let k_both_shared = mk_key(Some(&shared), Some(&shared));

        // Determinism (INV-06): identical inputs yield identical 64-hex slice_key.
        assert_eq!(k_base.len(), 64);
        assert_eq!(k_base, k_base_repeat);

        // Positive rotation (M1182_2): adding or changing `--prec` MUST rotate slice_key.
        assert_ne!(k_base, k_prec_a, "--prec must rotate compute_slice_key");
        assert_ne!(
            k_prec_a, k_prec_b,
            "distinct --prec directories must produce distinct slice_keys"
        );

        // Negative collision / slot anchor: identical path in `--detc` vs `--prec` must NOT collide,
        // and each input must land in its exact `slice_key_v2` slot (`detc` right before `prec`).
        let out_norm = out_dir.to_string_lossy().replace('\\', "/");
        let raw_s = raw_dir.to_string_lossy().into_owned();
        let shared_s = shared.to_string_lossy().into_owned();
        let anchored_slice_key = |detc: &str, prec: &str| {
            sha256_strs(&[
                "slice_key_v2",
                &out_norm,
                "",
                &raw_s,
                "",
                "",
                "",
                detc,
                prec,
                "",
                "20261219",
                "20261219",
                "no_lean:1",
                "no_sem:1",
                "",
                "off",
                "latest_mst:0",
            ])
        };
        assert_eq!(k_base, anchored_slice_key("", ""));
        assert_eq!(
            k_detc_shared,
            anchored_slice_key(&shared_s, ""),
            "detc must hash into the slot right before prec in slice_key_v2"
        );
        assert_eq!(
            k_prec_shared,
            anchored_slice_key("", &shared_s),
            "prec must hash into the slot right after detc in slice_key_v2"
        );
        assert_ne!(
            k_detc_shared, k_prec_shared,
            "--detc and --prec slots in slice_key_v2 must be domain-separated"
        );
        assert_ne!(k_both_shared, k_detc_shared);
        assert_ne!(k_both_shared, k_prec_shared);

        let _ = fs::remove_dir_all(&dir);
    }
}

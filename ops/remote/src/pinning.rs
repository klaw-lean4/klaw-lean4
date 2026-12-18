//! 입력 고정 · 버전 검증 · 스냅샷 동기화 (#279).

use crate::cas::sha256_hex;
use crate::paths::{prepare_target, rel_posix};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

pub const SYNCING_MARKER: &str = ".syncing";
pub const SYNC_LOCK_FILE: &str = ".sync.lock";

/// 스냅샷 읽기(워커 실행·제출) 동안 배타적 동기화를 막는 공유 잠금 (#911).
/// 잡지 않은 채 입장 검사를 통과하면 실행 중에 별도 프로세스가 스냅샷을 바꿔
/// 옛 파일과 새 파일이 섞인 입력으로 결과가 만들어지고 옛 핀으로 제출이 통과한다.
/// 내부 `fs::File` 이 닫힐 때 커널이 `flock` 잠금을 자동 해제한다.
pub struct SnapshotReadGuard(#[allow(dead_code)] fs::File);

pub fn lock_snapshot_read(snap_dir: &Path) -> Result<SnapshotReadGuard, String> {
    let lock_path = snap_dir.join(SYNC_LOCK_FILE);
    let f = match open_no_follow(&lock_path, false) {
        Ok(f) => f,
        Err(e)
            if matches!(
                e.kind(),
                std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::ReadOnlyFilesystem
            ) =>
        {
            // 읽기 전용으로 마운트·권한 고정된 스냅샷에서도 공유 flock 을 잡을 수 있게 한다.
            crate::sys::open_no_follow(
                &lock_path,
                crate::sys::NoFollowOpenOptions::new().read(true),
            )
            .or_else(|_| {
                crate::sys::open_no_follow(
                    snap_dir,
                    crate::sys::NoFollowOpenOptions::new().read(true),
                )
            })
            .map_err(|e2| format!("open {}: {e} (readonly fallback: {e2})", lock_path.display()))?
        }
        Err(e) => return Err(format!("open {}: {e}", lock_path.display())),
    };
    crate::fsatom::flock_shared(&f).map_err(|e| format!("flock {}: {e}", lock_path.display()))?;
    Ok(SnapshotReadGuard(f))
}

struct SyncMarkerGuard {
    path: PathBuf,
    remove_on_drop: bool,
}
impl Drop for SyncMarkerGuard {
    fn drop(&mut self) {
        if self.remove_on_drop {
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// 매니페스트 항목의 종류. 디렉터리 항목은 빈 디렉터리만 기록한다(자식이 있으면 자식이 대신한다).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EntryKind {
    #[default]
    File,
    Dir,
}

impl EntryKind {
    fn as_str(self) -> &'static str {
        match self {
            EntryKind::File => "file",
            EntryKind::Dir => "dir",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestEntry {
    pub size: u64,
    pub sha256: String,
    /// 항목 종류. 예전 매니페스트에는 없으므로 기본값은 파일이다.
    #[serde(default)]
    pub kind: EntryKind,
    /// 일반 파일의 권한 비트(`& 0o777`). 실행 비트가 사라지면 빌드가 달라지므로 해시에 넣는다 (#711).
    /// 디렉터리는 0으로 적는다 — 대상 디렉터리 모드는 umask를 따르고, 모드만 다른 상태를 되돌릴 수 없다.
    #[serde(default)]
    pub mode: u32,
}

fn sha256_file(path: &Path) -> Result<String, String> {
    let mut f = fs::File::open(path).map_err(|e| e.to_string())?;
    let mut h = Sha256::new();
    let mut buf = [0u8; 65536];
    loop {
        let n = f.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    let d = h.finalize();
    let mut s = String::with_capacity(64);
    for b in d {
        use std::fmt::Write;
        let _ = write!(&mut s, "{b:02x}");
    }
    Ok(s)
}

/// 스냅샷 트리를 매니페스트로 옮겨 적는다.
///
/// - `.syncing`·`.sync.lock`은 **루트에서만** 제외한다. 하위 디렉터리에 같은 이름이 있으면
///   내용이 있는 파일로 기록한다. 이름만 보고 어느 깊이든 빼면 서로 다른 트리가 같은 해시가 된다 (#711).
/// - 심볼릭 링크는 따라가지 않고 거부한다. 따라가면 순환(`loop -> .`)이 유령 복사본으로 전개되고,
///   스냅샷 밖 파일이 대상 안 내용처럼 기록된다 (#711).
/// - FIFO·소켓·장치 파일은 기록할 표현이 없으므로 거부한다. 조용히 빼면 파일 누락이 된다 (#711).
/// - 빈 디렉터리는 [`EntryKind::Dir`] 항목으로 기록한다. 그러지 않으면 빈 디렉터리가 있는 트리와
///   없는 트리의 해시가 같고, 동기화도 빈 디렉터리를 만들지 않는다 (#711).
/// - 디렉터리 항목 읽기 오류는 조용히 버리지 않고 오류로 드러낸다 (#711).
fn walk_manifest(
    root: &Path,
    cur: &Path,
    out: &mut BTreeMap<String, ManifestEntry>,
) -> Result<(), String> {
    let mut entries: Vec<PathBuf> = Vec::new();
    for e in fs::read_dir(cur).map_err(|e| format!("read directory {}: {e}", cur.display()))? {
        let e = e.map_err(|e| format!("read directory {}: {e}", cur.display()))?;
        entries.push(e.path());
    }
    entries.sort();
    for p in entries {
        let name = p.file_name().and_then(|x| x.to_str()).unwrap_or("");
        if cur == root && (name == SYNCING_MARKER || name == SYNC_LOCK_FILE) {
            continue;
        }
        let md = fs::symlink_metadata(&p).map_err(|e| format!("stat {}: {e}", p.display()))?;
        let ft = md.file_type();
        if ft.is_symlink() {
            return Err(format!(
                "symbolic link not allowed in snapshot: {}",
                rel_posix(root, &p).unwrap_or_else(|_| p.display().to_string())
            ));
        }
        if ft.is_dir() {
            let before = out.len();
            walk_manifest(root, &p, out)?;
            if out.len() == before {
                let rel = rel_posix(root, &p)?;
                out.insert(
                    rel,
                    ManifestEntry { size: 0, sha256: String::new(), kind: EntryKind::Dir, mode: 0 },
                );
            }
        } else if ft.is_file() {
            let rel = rel_posix(root, &p)?;
            let mode = crate::sys::file_mode(&md);
            let sha256 = sha256_file(&p)?;
            out.insert(rel, ManifestEntry { size: md.len(), sha256, kind: EntryKind::File, mode });
        } else {
            return Err(format!(
                "unsupported file type in snapshot: {} ({ft:?})",
                rel_posix(root, &p).unwrap_or_else(|_| p.display().to_string())
            ));
        }
    }
    Ok(())
}

/// 스냅샷 디렉터리의 결정적 매니페스트와 단일 해시를 계산한다(루트 `.syncing`·`.sync.lock` 제외).
pub fn snapshot_manifest(snap_dir: &Path) -> Result<(BTreeMap<String, ManifestEntry>, String), String> {
    if !snap_dir.is_dir() {
        return Err(format!("snapshot directory not found: {}", snap_dir.display()));
    }
    let mut entries = BTreeMap::new();
    walk_manifest(snap_dir, snap_dir, &mut entries)?;
    let mut h = Sha256::new();
    for (rel, rec) in &entries {
        h.update(
            format!(
                "{rel}\0{}\0{:o}\0{}\0{}\n",
                rec.kind.as_str(),
                rec.mode,
                rec.size,
                rec.sha256
            )
            .as_bytes(),
        );
    }
    let d = h.finalize();
    let mut digest = String::with_capacity(64);
    for b in d {
        use std::fmt::Write;
        let _ = write!(&mut digest, "{b:02x}");
    }
    Ok((entries, digest))
}

fn cmd_stdout(prog: &str, args: &[&str]) -> String {
    Command::new(prog)
        .args(args)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_else(|| "missing".into())
}

/// 툴체인 고정에 쓰는 필수 입력. 저장소에 실제로 있는(추적되는) 파일만 적는다.
/// `rust/Cargo.lock`은 `rust/.gitignore`가 무시해 어떤 체크아웃에도 없으므로 넣지 않는다 (#714).
const TOOLCHAIN_INPUT_FILES: &[&str] = &[
    "lean/lean-toolchain",
    "rust/Cargo.toml",
    "rust/ksem-front/norm_rules.json",
    "rust/klaw-gpu/Cargo.toml",
    "rust/klaw-gpu/shaders/earley.wgsl",
    "rust/klaw-gpu/shaders/cyk.wgsl",
    "rust/klaw-gpu/shaders/norm_sat.wgsl",
    "rust/klaw-gpu/shaders/kernels.cu",
    "rust/klaw-gpu/shaders/kernels.ptx",
    "ops/remote/Cargo.toml",
    "ops/remote/Cargo.lock",
];

/// Rust·Lean 툴체인 버전과 현재 저장소의 핵심 매니페스트 파일 해시를 묶은 결정적 해시.
/// `repo_root`가 주어졌는데 디렉터리가 없거나 필수 파일이 누락·읽기 실패하면 오류를 반환한다 (#622).
pub fn toolchain_hash_checked(repo_root: Option<&Path>) -> Result<String, String> {
    let mut parts = vec![
        format!("rustc={}", cmd_stdout("rustc", &["--version"])),
        format!("cargo={}", cmd_stdout("cargo", &["--version"])),
    ];
    if let Some(rr) = repo_root {
        if !rr.is_dir() {
            return Err(format!("repo root not found: {}", rr.display()));
        }
        for rel in TOOLCHAIN_INPUT_FILES {
            let p = rr.join(rel);
            let h = sha256_file(&p)
                .map_err(|e| format!("missing or unreadable toolchain input {}: {e}", p.display()))?;
            parts.push(format!("file:{rel}={h}"));
        }
    }
    Ok(sha256_hex(parts.join("\n").as_bytes()))
}

/// Rust·Lean 툴체인 버전과 핵심 매니페스트 파일 해시를 묶은 결정적 해시(호환 래퍼).
pub fn toolchain_hash(repo_root: Option<&Path>) -> String {
    if let Ok(h) = toolchain_hash_checked(repo_root) {
        return h;
    }
    let mut parts = vec![
        format!("rustc={}", cmd_stdout("rustc", &["--version"])),
        format!("cargo={}", cmd_stdout("cargo", &["--version"])),
    ];
    if let Some(rr) = repo_root {
        for rel in TOOLCHAIN_INPUT_FILES {
            let p = rr.join(rel);
            if let Ok(h) = sha256_file(&p) {
                parts.push(format!("file:{rel}={h}"));
            }
        }
    }
    sha256_hex(parts.join("\n").as_bytes())
}

pub fn git_head_commit(repo_root: &Path) -> String {
    Command::new("git")
        .args(["-C", &repo_root.to_string_lossy(), "rev-parse", "HEAD"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default()
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InputPin {
    #[serde(default)]
    pub shard_id: String,
    pub commit: String,
    pub snapshot_hash: String,
    pub toolchain_hash: String,
}

impl InputPin {
    pub fn new(shard_id: &str, commit: &str, snapshot_hash: &str, toolchain_hash: &str) -> Self {
        Self {
            shard_id: shard_id.to_string(),
            commit: commit.to_string(),
            snapshot_hash: snapshot_hash.to_string(),
            toolchain_hash: toolchain_hash.to_string(),
        }
    }
}

/// 워커 고정값이 작업 고정값과 일치하는지 검증한다. 하나라도 다르면 사유 목록을 반환한다.
pub fn verify_pin(worker_pin: &InputPin, job_pin: &InputPin) -> (bool, Vec<&'static str>) {
    let mut diffs = Vec::new();
    if worker_pin.commit.is_empty() || worker_pin.commit != job_pin.commit {
        diffs.push("commit");
    }
    if worker_pin.snapshot_hash.is_empty() || worker_pin.snapshot_hash != job_pin.snapshot_hash {
        diffs.push("snapshot_hash");
    }
    if worker_pin.toolchain_hash.is_empty() || worker_pin.toolchain_hash != job_pin.toolchain_hash {
        diffs.push("toolchain_hash");
    }
    if !job_pin.shard_id.is_empty() && worker_pin.shard_id != job_pin.shard_id {
        diffs.push("shard_id");
    }
    (diffs.is_empty(), diffs)
}

/// 표식 자리에 무엇이든 있으면 동기화 중으로 본다. `exists()`는 깨진 심볼릭 링크를 거짓으로
/// 돌려주므로, 링크 표식을 두고 동기화가 끝난 것처럼 입장이 통과했다 (#711).
pub fn is_syncing(snap_dir: &Path) -> bool {
    fs::symlink_metadata(snap_dir.join(SYNCING_MARKER)).is_ok()
}

/// 표식 파일을 심볼릭 링크를 따라 쓰지 않고 연다. 자리에 링크가 있으면 링크만 지우고
/// 새로 만든다(링크 대상은 건드리지 않는다). 링크와 무관한 오류에서는 링크를 지우지
/// 않는다(#890). `truncate`는 `.syncing` 표식처럼 내용을 새로 쓸 때 쓴다.
fn open_no_follow(path: &Path, truncate: bool) -> std::io::Result<fs::File> {
    crate::sys::open_no_follow_replacing_link(
        path,
        crate::sys::NoFollowOpenOptions::new()
            .write(true)
            .create(true)
            .truncate(truncate),
    )
}

/// 대상에만 있는 빈 디렉터리를 깊은 것부터 지운다. 파일을 지운 뒤에야 비는 디렉터리도 있어
/// (예: `sub/.syncing`만 있던 `sub`) 대상 매니페스트를 만들기 전에 한 번 훑어야 한다 (#711).
fn remove_stale_empty_dirs(
    root: &Path,
    src_m: &BTreeMap<String, ManifestEntry>,
) -> Result<(), String> {
    let mut dirs: Vec<String> = Vec::new();
    collect_dirs(root, root, &mut dirs)?;
    dirs.sort_by_key(|rel| std::cmp::Reverse(rel.matches('/').count()));
    for rel in dirs {
        if matches!(src_m.get(&rel), Some(e) if e.kind == EntryKind::Dir) {
            continue;
        }
        let p = root.join(&rel);
        if fs::read_dir(&p).map(|mut rd| rd.next().is_none()).unwrap_or(false) {
            let _ = fs::remove_dir(&p);
        }
    }
    Ok(())
}

fn collect_dirs(root: &Path, cur: &Path, out: &mut Vec<String>) -> Result<(), String> {
    for e in fs::read_dir(cur).map_err(|e| format!("read directory {}: {e}", cur.display()))? {
        let e = e.map_err(|e| format!("read directory {}: {e}", cur.display()))?;
        let p = e.path();
        let md = fs::symlink_metadata(&p).map_err(|e| format!("stat {}: {e}", p.display()))?;
        if md.is_dir() {
            out.push(rel_posix(root, &p)?);
            collect_dirs(root, &p, out)?;
        }
    }
    Ok(())
}

/// 대상에 남은 비정규 항목(심볼릭 링크·FIFO 등)을 걷어 낸다. 스냅샷은 그런 항목을 표현하지
/// 않으므로(매니페스트가 거부한다) 대상에 남아 있으면 정리해야 매니페스트를 맞출 수 있다 (#711).
/// 루트 표식·잠금 파일은 건드리지 않는다.
fn prune_irregular(root: &Path, cur: &Path) -> Result<(), String> {
    for e in fs::read_dir(cur).map_err(|e| format!("read directory {}: {e}", cur.display()))? {
        let e = e.map_err(|e| format!("read directory {}: {e}", cur.display()))?;
        let p = e.path();
        let name = p.file_name().and_then(|x| x.to_str()).unwrap_or("");
        if cur == root && (name == SYNCING_MARKER || name == SYNC_LOCK_FILE) {
            continue;
        }
        let md = fs::symlink_metadata(&p).map_err(|e| format!("stat {}: {e}", p.display()))?;
        let ft = md.file_type();
        if ft.is_symlink() || !(ft.is_dir() || ft.is_file()) {
            fs::remove_file(&p).map_err(|e| format!("remove irregular entry {}: {e}", p.display()))?;
        } else if ft.is_dir() {
            prune_irregular(root, &p)?;
        }
    }
    Ok(())
}

/// 원본 스냅샷에서 바뀐 부분만 대상으로 맞춘 뒤 양쪽 매니페스트 해시를 대조한다.
pub fn sync_snapshot(src_dir: &Path, dst_dir: &Path, use_rsync: bool) -> (bool, String, String) {
    if !src_dir.is_dir() {
        return (false, String::new(), String::new());
    }
    // 원본이 표현할 수 없는 트리(링크·FIFO·비UTF-8 이름)면 대상에 손대지 않고 실패한다 (#711).
    // 여기서 만든 매니페스트와 해시는 폴백 복사 및 최종 검증에 그대로 쓴다.
    let Ok((src_m, src_hash)) = snapshot_manifest(src_dir) else {
        return (false, String::new(), String::new());
    };
    if fs::create_dir_all(dst_dir).is_err() {
        return (false, String::new(), String::new());
    }
    // 동시 sync_snapshot 호출 간 경합을 직렬화한다 (#539). 잠금 파일도 링크를 따라 열지 않는다 (#711).
    // 잠금 자체는 OS별 배타 잠금(Unix flock, Windows LockFileEx)을 쓰는 공용 가드에 맡긴다 (#890).
    // 링크 자리는 가드가 링크 전용 오류를 받았을 때만 링크만 지우고 다시 연다 — 잠겨 있는
    // 일반 잠금 파일을 미리 지워 직렬화를 깨는 일이 없다.
    let lock_path = dst_dir.join(SYNC_LOCK_FILE);
    let Ok(_lock_guard) = crate::sys::ExclusiveFileLock::acquire(&lock_path) else {
        return (false, String::new(), String::new());
    };

    let marker = dst_dir.join(SYNCING_MARKER);
    let Ok(mut marker_file) = open_no_follow(&marker, true) else {
        return (false, String::new(), String::new());
    };
    if marker_file.write_all(b"syncing\n").is_err() {
        return (false, String::new(), String::new());
    }
    drop(marker_file);
    // 조기 반환·폴백 실패 시에도 .syncing 마커가 잔류하지 않도록 RAII 가드로 정리한다 (#539).
    let _marker_guard = SyncMarkerGuard {
        path: marker.clone(),
        remove_on_drop: true,
    };

    // 대상에 남은 링크·특수 파일은 스냅샷이 표현하지 못하므로 먼저 걷어 낸다. 그러지 않으면
    // 대상 매니페스트를 만들 수 없어 동기화가 영영 실패한다 (#711).
    if prune_irregular(dst_dir, dst_dir).is_err() {
        return (false, String::new(), String::new());
    }

    // 제외 패턴은 전송 루트에 고정한다(`/`). 슬래시가 없으면 어느 깊이의 `.syncing`·`.sync.lock`도
    // 빠져, 대상에 남은 중첩 잔류물이 정리되지 않는다 (#711).
    let did_rsync = if use_rsync && !cfg!(windows) {
        Command::new("rsync")
            .args([
                "-az",
                "--delete",
                &format!("--exclude=/{SYNCING_MARKER}"),
                &format!("--exclude=/{SYNC_LOCK_FILE}"),
                &format!("{}/", src_dir.display()),
                &format!("{}/", dst_dir.display()),
            ])
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    } else {
        false
    };

    if !did_rsync {
        let Ok((dst_m, _)) = snapshot_manifest(dst_dir) else {
            return (false, String::new(), String::new());
        };
        let mut created = Vec::new();
        for (rel, meta) in &src_m {
            if dst_m.get(rel) == Some(meta) {
                continue;
            }
            created.clear();
            if meta.kind == EntryKind::Dir {
                if prepare_target(dst_dir, rel, true, true, &mut created).is_err() {
                    return (false, String::new(), String::new());
                }
                continue;
            }
            let Ok(dp) = prepare_target(dst_dir, rel, false, true, &mut created) else {
                return (false, String::new(), String::new());
            };
            // 기존 항목을 지우고 새로 쓴다. 읽기 전용 파일이나 링크 자리에 그대로 덮어쓰면
            // 내용·권한이 어긋난 채 실패하거나(권한 없음) 링크 대상을 건드린다 (#711).
            if fs::symlink_metadata(&dp).is_ok() {
                // Windows는 읽기 전용 일반 파일을 지울 수 없어 링크를 따라가지 않는 속성
                // 핸들로 쓰기 가능 속성만 푼다. 링크 자리면 링크 대상을 건드리지 않고
                // 링크 자체만 지운다 (#711·#890).
                let _ = crate::sys::prepare_removal(&dp);
                let _ = fs::remove_file(&dp);
            }
            if fs::copy(src_dir.join(rel), &dp).is_err() {
                return (false, String::new(), String::new());
            }
            // `fs::copy`가 권한을 옮기지만, 실행 비트를 계약으로 남긴다 (#711).
            // 링크를 따라가지 않는 핸들에 적용해 경합으로 경로가 링크로 바뀌어도 대상을
            // 건드리지 않는다 (#890).
            let _ = crate::sys::set_file_mode_no_follow(&dp, meta.mode);
        }
        // 대상에만 있는 파일을 지우고, 그 결과 비게 된 디렉터리도 정리한다.
        for (rel, meta) in &dst_m {
            if src_m.contains_key(rel) || meta.kind == EntryKind::Dir {
                continue;
            }
            let _ = fs::remove_file(dst_dir.join(rel));
        }
        if remove_stale_empty_dirs(dst_dir, &src_m).is_err() {
            return (false, String::new(), String::new());
        }
    }

    let Ok((_, dst_hash)) = snapshot_manifest(dst_dir) else {
        return (false, String::new(), String::new());
    };
    if src_hash == dst_hash {
        let _ = fs::remove_file(&marker);
        (true, src_hash, dst_hash)
    } else {
        (false, src_hash, dst_hash)
    }
}

pub fn write_manifest_file(snap_dir: &Path, out_path: &Path) -> Result<String, String> {
    let (entries, digest) = snapshot_manifest(snap_dir)?;
    let payload = serde_json::json!({
        "manifest_hash": digest,
        "files": entries,
    });
    let text = serde_json::to_string(&payload).map_err(|e| e.to_string())?;
    crate::fsatom::write_atomic_str(out_path, &text)?;
    Ok(digest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verify_pin_rejects_empty_worker_shard_id_when_job_requires_one() {
        let job_pin = InputPin::new("S001", "abc", "snap", "tool");
        let worker_pin = InputPin::new("", "abc", "snap", "tool");
        let (ok, diffs) = verify_pin(&worker_pin, &job_pin);
        assert!(!ok, "job_pin.shard_id 지정 시 빈 worker_pin.shard_id 통과 금지 (#539)");
        assert_eq!(diffs, vec!["shard_id"]);
    }

    #[test]
    fn sync_snapshot_removes_syncing_marker_on_failure_and_success() {
        let base = std::env::temp_dir().join(format!("klaw_pin_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let src = base.join("src");
        let dst = base.join("dst");
        fs::create_dir_all(&src).unwrap();
        fs::write(src.join("a.txt"), "hello").unwrap();

        let (ok, h1, h2) = sync_snapshot(&src, &dst, false);
        assert!(ok);
        assert_eq!(h1, h2);
        assert!(!is_syncing(&dst), "동기화 완료 후 .syncing 마커가 제거되어야 함 (#539)");

        // 존재하지 않는 src는 실패 반환(대상 파괴 금지) + .syncing 마커 잔류 없음
        let missing = base.join("missing");
        let (ok_fail, _, _) = sync_snapshot(&missing, &dst, false);
        assert!(!ok_fail);
        assert!(dst.join("a.txt").exists(), "src 미존재 시 dst 기존 파일이 삭제되면 안 됨");
        assert!(!is_syncing(&dst), "실패 시 .syncing 마커가 잔류하면 안 됨 (#539)");

        // .syncing 기록 이후 폴백 복사 도중 실패(파일-디렉터리 충돌) 시에도 RAII 가드가 .syncing 정리
        fs::create_dir_all(src.join("sub")).unwrap();
        fs::write(src.join("sub/b.txt"), "world").unwrap();
        fs::write(dst.join("sub"), "blocking file").unwrap();
        let (ok_mid_fail, _, _) = sync_snapshot(&src, &dst, false);
        assert!(!ok_mid_fail);
        assert!(!is_syncing(&dst), "조기 실패 시에도 .syncing 마커가 제거되어야 함 (#539)");
        let _ = fs::remove_dir_all(&base);
    }
}

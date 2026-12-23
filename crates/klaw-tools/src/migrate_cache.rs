//! 기존 빌드 산출물(`sem/*.jsonl`, `shards/*.jsonl`)을 재파싱 없이
//! `klaw-verify`(`#35`)/`klaw-store`(`#18`) 호환 v2 머클 매니페스트(`_manifest.jsonl`)로
//! 무손실 원자적 승격하는 도구 (#1018).
//!
//! 사용법: `klaw-tools migrate-cache --build <OUT_DIR>`

use klaw_pack::pickle::PV;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

struct ScannedEntry {
    file_name: String,
    stem_id: String,
    sha256: String,
    rows: u64,
    byte_len: u64,
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hex = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex
}

fn scan_jsonl_file(path: &Path, require_sem_meta: bool) -> Result<(String, u64, u64), String> {
    let f = File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut reader = BufReader::with_capacity(64 * 1024, f);
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    let mut total_lines = 0u64;
    let mut byte_len = 0u64;
    let mut last_byte: Option<u8> = None;
    let mut first_line: Vec<u8> = Vec::new();
    let mut first_line_done = false;

    loop {
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                let chunk = &buf[..n];
                if !first_line_done {
                    if let Some(pos) = chunk.iter().position(|&b| b == 10u8) {
                        let take = pos.min(4096usize.saturating_sub(first_line.len()));
                        first_line.extend_from_slice(&chunk[..take]);
                        first_line_done = true;
                    } else if first_line.len() < 4096 {
                        let take = chunk.len().min(4096 - first_line.len());
                        first_line.extend_from_slice(&chunk[..take]);
                    }
                }
                hasher.update(chunk);
                byte_len += n as u64;
                total_lines += chunk.iter().filter(|&&b| b == 10u8).count() as u64;
                last_byte = chunk.last().copied();
            }
            Err(ref e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(format!("{}: {e}", path.display())),
        }
    }

    if byte_len > 0 && last_byte != Some(10u8) {
        return Err(format!("{}: JSONL 파일 끝 개행이 없습니다(절단 의심)", path.display()));
    }

    if require_sem_meta {
        if byte_len == 0 || total_lines == 0 {
            return Err(format!(
                "{}: 빈 sem 캐시 파일은 매니페스트에 수록할 수 없습니다 (INV-03/05)",
                path.display()
            ));
        }
        let is_meta = first_line_done
            && serde_json::from_slice::<Value>(&first_line)
                .ok()
                .and_then(|v| v.get("_meta").and_then(|m| m.as_bool()))
                == Some(true);
        if !is_meta {
            return Err(format!(
                "{}: 첫 줄 `_meta: true` 헤더가 없습니다",
                path.display()
            ));
        }
        Ok((sha256_hex(&hasher.finalize()), total_lines - 1, byte_len))
    } else {
        Ok((sha256_hex(&hasher.finalize()), total_lines, byte_len))
    }
}

fn build_manifest_bytes(dir: &Path, is_shard: bool) -> Result<(usize, Vec<u8>), String> {
    let mut names: Vec<String> = Vec::new();
    let rd = fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    for ent in rd {
        let ent = ent.map_err(|e| format!("{}: {e}", dir.display()))?;
        let os_name = ent.file_name();
        let Some(name_str) = os_name.to_str() else {
            return Err(format!(
                "비UTF-8 파일명은 매니페스트에 수록할 수 없습니다 (INV-05): {}",
                ent.path().display()
            ));
        };
        if name_str.starts_with("_") || !name_str.ends_with(".jsonl") {
            continue;
        }
        if is_shard
            && !(name_str.starts_with("norm-")
                || name_str.starts_with("qty-")
                || name_str.starts_with("def-")
                || name_str.starts_with("dl-"))
        {
            return Err(format!(
                "{}: 허용되지 않은 샤드 파일 접두사입니다(norm-/qty-/def-/dl- 만 허용, INV-05)",
                ent.path().display()
            ));
        }
        let p = ent.path();
        let ft = ent
            .file_type()
            .map_err(|e| format!("{}: {e}", p.display()))?;
        if ft.is_dir() {
            return Err(format!(
                "{}: 디렉터리가 .jsonl 확장자를 가집니다 (INV-05)",
                p.display()
            ));
        } else if ft.is_symlink() {
            let meta = fs::metadata(&p).map_err(|e| {
                format!("{}: 깨진 심볼릭 링크 .jsonl 항목입니다 (INV-05): {e}", p.display())
            })?;
            if !meta.is_file() {
                return Err(format!(
                    "{}: 심볼릭 링크 대상이 일반 파일이 아닙니다 (INV-05)",
                    p.display()
                ));
            }
            eprintln!(
                "migrate-cache 경고: 심볼릭 링크 .jsonl 대상을 따라 해싱합니다: {}",
                p.display()
            );
            names.push(name_str.to_string());
        } else if ft.is_file() {
            names.push(name_str.to_string());
        } else {
            return Err(format!(
                "{}: 일반 파일이 아닌 특수 .jsonl 항목입니다 (INV-05)",
                p.display()
            ));
        }
    }
    names.sort();
    if names.is_empty() {
        return Ok((0, Vec::new()));
    }

    let mut entries: Vec<ScannedEntry> = Vec::with_capacity(names.len());
    for name in names {
        let (sha256, rows, byte_len) = scan_jsonl_file(&dir.join(&name), !is_shard)?;
        let stem_id = name
            .strip_suffix(".jsonl")
            .ok_or_else(|| format!("invalid jsonl name: {name}"))?
            .to_string();
        entries.push(ScannedEntry {
            file_name: name,
            stem_id,
            sha256,
            rows,
            byte_len,
        });
    }

    let mut merkle = Sha256::new();
    merkle.update(if is_shard {
        b"klaw-shards-manifest-v1\n".as_slice()
    } else {
        b"klaw-sem-manifest-v1\n".as_slice()
    });

    let mut out = Vec::with_capacity(entries.len() * 140 + 160);
    let mut sum_rows = 0u64;
    let mut sum_bytes = 0u64;
    for e in &entries {
        sum_rows = sum_rows
            .checked_add(e.rows)
            .ok_or_else(|| "manifest row count overflow".to_string())?;
        sum_bytes = sum_bytes
            .checked_add(e.byte_len)
            .ok_or_else(|| "manifest byte count overflow".to_string())?;
        let key_id = if is_shard { &e.file_name } else { &e.stem_id };
        merkle.update(key_id.as_bytes());
        merkle.update(b"\t");
        merkle.update(e.sha256.as_bytes());
        merkle.update(b"\t");
        merkle.update(e.rows.to_string().as_bytes());
        merkle.update(b"\t");
        merkle.update(e.byte_len.to_string().as_bytes());
        merkle.update(b"\n");

        let row_val = if is_shard {
            json!({
                "shard_file": e.file_name,
                "sha256": e.sha256,
                "rows": e.rows,
                "byte_len": e.byte_len,
            })
        } else {
            json!({
                "law_id": e.stem_id,
                "sem_sha256": e.sha256,
                "rows": e.rows,
                "byte_len": e.byte_len,
            })
        };
        serde_json::to_writer(&mut out, &row_val).map_err(|err| err.to_string())?;
        out.push(10u8);
    }

    let merkle_root = sha256_hex(&merkle.finalize());
    let footer = json!({
        "_merkle_root": merkle_root,
        "count": entries.len(),
        "total_rows": sum_rows,
        "total_bytes": sum_bytes,
    });
    serde_json::to_writer(&mut out, &footer).map_err(|err| err.to_string())?;
    out.push(10u8);
    Ok((entries.len(), out))
}

fn stage_temp_file(dir: &Path, bytes: &[u8]) -> Result<PathBuf, String> {
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = dir.join(format!(
        "._manifest.jsonl.tmp-{}-{seq}",
        std::process::id()
    ));
    let res = (|| -> Result<(), String> {
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
            .map_err(|e| format!("{}: {e}", tmp.display()))?;
        f.write_all(bytes).map_err(|e| format!("{}: {e}", tmp.display()))?;
        f.flush().map_err(|e| format!("{}: {e}", tmp.display()))?;
        f.sync_all().map_err(|e| format!("{}: {e}", tmp.display()))?;
        Ok(())
    })();
    if let Err(e) = res {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(tmp)
}

#[cfg(unix)]
fn sync_dir_best_effort(dir: &Path) {
    if let Ok(f) = File::open(dir) {
        let _ = f.sync_all();
    }
}

#[cfg(not(unix))]
fn sync_dir_best_effort(_dir: &Path) {}

/// 디렉터리 fsync. 실패를 호출자가 보고할 수 있도록 결과로 돌려준다 (INV-07).
#[cfg(unix)]
fn sync_dir(dir: &Path) -> Result<(), String> {
    let f = File::open(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    f.sync_all().map_err(|e| format!("{}: {e}", dir.display()))
}

#[cfg(not(unix))]
fn sync_dir(_dir: &Path) -> Result<(), String> {
    Ok(())
}

/// 기존 매니페스트 바이트를 임시 파일 스테이징 + rename + 디렉터리 fsync 로 원자적 복원한다 (INV-07).
fn restore_manifest_bytes(target: &Path, bytes: &[u8]) -> Result<(), String> {
    let dir = target
        .parent()
        .ok_or_else(|| format!("{}: 부모 디렉터리가 없습니다", target.display()))?;
    let tmp = stage_temp_file(dir, bytes)?;
    if let Err(e) = fs::rename(&tmp, target) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("{}: rename 실패: {e}", target.display()));
    }
    sync_dir(dir).map_err(|e| format!("{}: 디렉터리 fsync 실패: {e}", dir.display()))
}

/// rename 대상 매니페스트 자리의 종류를 링크 자체 기준(`symlink_metadata`)으로 판정한다 (INV-07, #1167 BLK-2).
/// - `Ok(true)`: 일반 파일이 이미 있어 원자적 rename 교체가 안전함
/// - `Ok(false)`: 아직 없음
/// - `Err`: 심볼릭 링크·디렉터리 등 일반 파일이 아니거나 메타데이터를 읽지 못함 → 사전 오류로 닫는다
fn inspect_manifest_dest(path: &Path) -> Result<bool, String> {
    match fs::symlink_metadata(path) {
        Ok(md) if md.file_type().is_file() => Ok(true),
        Ok(md) => Err(format!(
            "{}: 일반 파일이 아닙니다 ({:?})",
            path.display(),
            md.file_type()
        )),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(format!("{}: 메타데이터 확인 실패: {e}", path.display())),
    }
}

/// sem rename 뒤 shards rename 이 실패했을 때 sem 매니페스트를 승격 전 상태로 되돌린다 (INV-07).
fn rollback_sem_manifest(sem_dst: &Path, old_sem_backup: Option<&[u8]>) -> Result<(), String> {
    let dir = sem_dst
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    match old_sem_backup {
        Some(prev) => restore_manifest_bytes(sem_dst, prev),
        None => match fs::remove_file(sem_dst) {
            Ok(()) => sync_dir(dir),
            Err(re) if re.kind() == std::io::ErrorKind::NotFound => sync_dir(dir),
            Err(re) => Err(format!("{}: 삭제 실패: {re}", sem_dst.display())),
        },
    }
}

/// 문맥 `.pkl` → `parse_ctx_v2` Pack 스트리밍 청크 상한(`klaw-build` `PACK_PENDING_MAX_*` 와 동일 예산, #1064 NB-3).
const CTX_MIGRATE_CHUNK_MAX_ENTRIES: usize = 2048;
const CTX_MIGRATE_CHUNK_MAX_BYTES: usize = 64 * 1024 * 1024;

/// `klaw-build::ctx_pack_entry_valid` 조회 기준과 1:1 일치하는 문맥 골격 봉투 검증(#1064 BLK-2, INV-03/04/05).
/// - `stripped` 가 JSON 객체여야 함
/// - `sha256` 문자열 필드가 소문자 정규화 64자리 키(`norm_sha`)와 정확히 일치해야 함
/// - `context` 표지가 `true` 여야 함
/// - `doc` 필드는 없거나 `null` 이거나 빈 문자열(`""`)이어야 함 (`--doc` 부속 문서 혼입 차단)
fn validate_ctx_skeleton_envelope(norm_sha: &str, stripped: &Value) -> Result<(), String> {
    let Some(obj) = stripped.as_object() else {
        return Err(format!("{norm_sha}: law 페이로드가 JSON 객체가 아닙니다"));
    };
    match obj.get("sha256").and_then(Value::as_str) {
        Some(s) if s == norm_sha => {}
        Some(s) => {
            return Err(format!(
                "{norm_sha}: 봉투 law.sha256 이 키와 일치하지 않습니다 ({s})"
            ))
        }
        None => {
            return Err(format!(
                "{norm_sha}: 봉투 law.sha256 문자열 필드가 없거나 타입이 잘못되었습니다"
            ))
        }
    }
    match obj.get("context") {
        Some(Value::Bool(true)) => {}
        Some(other) => {
            return Err(format!(
                "{norm_sha}: 문맥 골격 표지(law.context == true)가 아닙니다 ({other})"
            ))
        }
        None => {
            return Err(format!(
                "{norm_sha}: 문맥 골격 표지(law.context) 필드가 없습니다"
            ))
        }
    }
    match obj.get("doc") {
        None | Some(Value::Null) => {}
        Some(Value::String(s)) if s.is_empty() => {}
        Some(Value::String(s)) => {
            return Err(format!(
                "{norm_sha}: 문맥 캐시에 비어 있지 않은 doc 표지가 혼입되었습니다 ({s})"
            ))
        }
        Some(other) => {
            return Err(format!(
                "{norm_sha}: 봉투 law.doc 타입이 잘못되었습니다 ({other})"
            ))
        }
    }
    Ok(())
}

/// `put_batch` 부분 실패 또는 read-back 검증 실패 시 `pack_dir` 을 승격 전 상태로 되돌리는 백업 스냅샷(#1064 NB-2, INV-07).
struct PackDirBackup {
    target_dir: PathBuf,
    existed_before: bool,
    backup_dir: Option<PathBuf>,
    /// 롤백 복원이 실패하면 유일한 승격 전 복사본인 백업을 `Drop`에서도 지우지 않는다(INV-07).
    preserve_backup: bool,
}

impl PackDirBackup {
    fn capture(target_dir: &Path) -> Result<Self, String> {
        // 깨진 심볼릭 링크를 "없음"으로 오인하면 롤백이 링크를 지우지 못하거나
        // 승격이 링크를 따라갈 수 있어, 존재 판정은 링크 자체 기준으로 한다.
        let md = match fs::symlink_metadata(target_dir) {
            Ok(md) => md,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self {
                    target_dir: target_dir.to_path_buf(),
                    existed_before: false,
                    backup_dir: None,
                    preserve_backup: false,
                });
            }
            Err(e) => {
                return Err(format!(
                    "{}: 메타데이터 확인 실패: {e}",
                    target_dir.display()
                ));
            }
        };
        if !md.is_dir() {
            return Err(format!(
                "{}: 대상 Pack 경로가 디렉터리가 아닙니다",
                target_dir.display()
            ));
        }
        let parent = target_dir
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        // 배타 생성(`create_dir`)으로만 백업 디렉터리를 만든다. 크래시로 남은 동명
        // 디렉터리(pid+seq 재사용)가 있으면 그 안의 낡은 파일이 백업에 섞여 롤백 때
        // 복원될 수 있으므로(INV-07), 충돌 시 기존 디렉터리를 건드리지 않고 다음 seq로 재시도한다.
        let mut bdir = None;
        for _ in 0..1024 {
            let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
            match Self::try_create_backup_dir(parent, seq) {
                Ok(dir) => {
                    bdir = Some(dir);
                    break;
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => {
                    return Err(format!(
                        "{}: 롤백 백업 디렉터리 생성 실패: {e}",
                        parent.display()
                    ));
                }
            }
        }
        let Some(bdir) = bdir else {
            return Err(format!(
                "{}: 롤백 백업 디렉터리 배타 생성 실패(동명 디렉터리 충돌 반복)",
                parent.display()
            ));
        };
        let copy_res = Self::copy_dir_tree(target_dir, &bdir);
        if let Err(e) = copy_res {
            // 캡처 실패 시점에는 대상이 아직 변경되지 않았으므로 부분 백업은 버려도 되지만,
            // 삭제까지 실패하면 남은 경로를 오류에 남겨 수동 정리가 가능하게 한다.
            return Err(match fs::remove_dir_all(&bdir) {
                Ok(()) => e,
                Err(rm_e) => format!(
                    "{e} (부분 백업 삭제 실패: {}: {rm_e})",
                    bdir.display()
                ),
            });
        }
        Ok(Self {
            target_dir: target_dir.to_path_buf(),
            existed_before: true,
            backup_dir: Some(bdir),
            preserve_backup: false,
        })
    }

    /// `seq` 이름의 백업 디렉터리를 배타 생성한다. 이미 있으면 `AlreadyExists`를 반환하고
    /// 기존 디렉터리(낡은 잔재일 수 있음)는 절대 재사용·병합하지 않는다(INV-07).
    fn try_create_backup_dir(parent: &Path, seq: u64) -> std::io::Result<PathBuf> {
        let bdir = parent.join(format!(
            ".ctx_pack_rollback.{}.{seq}",
            std::process::id()
        ));
        fs::create_dir(&bdir)?;
        Ok(bdir)
    }

    fn create_symlink(src: &Path, dst: &Path) -> Result<(), String> {
        #[cfg(unix)]
        {
            let target = fs::read_link(src)
                .map_err(|e| format!("{}: 심볼릭 링크 대상 읽기 실패: {e}", src.display()))?;
            std::os::unix::fs::symlink(&target, dst).map_err(|e| {
                format!(
                    "{} -> {}: 심볼릭 링크 복원 실패: {e}",
                    dst.display(),
                    target.display()
                )
            })
        }
        #[cfg(not(unix))]
        {
            let _ = dst;
            Err(format!(
                "{}: 이 플랫폼에서는 심볼릭 링크를 보존할 수 없어 롤백 백업을 거부합니다",
                src.display()
            ))
        }
    }

    fn copy_dir_tree(src: &Path, dst: &Path) -> Result<(), String> {
        let rd = fs::read_dir(src).map_err(|e| format!("{}: {e}", src.display()))?;
        for ent in rd {
            let ent = ent.map_err(|e| format!("{}: {e}", src.display()))?;
            let name = ent.file_name();
            if name == ".locks" {
                continue;
            }
            let sp = ent.path();
            let dp = dst.join(&name);
            let ft = ent
                .file_type()
                .map_err(|e| format!("{}: {e}", sp.display()))?;
            if ft.is_symlink() {
                // 링크 자체를 보존한다. 조용히 건너뛰면 prune이 대상 링크를 지운 뒤
                // 복원되지 않아 승격 전 상태가 유실된다(INV-07).
                Self::create_symlink(&sp, &dp)?;
            } else if ft.is_dir() {
                fs::create_dir(&dp).map_err(|e| format!("{}: {e}", dp.display()))?;
                Self::copy_dir_tree(&sp, &dp)?;
            } else if ft.is_file() {
                fs::copy(&sp, &dp).map_err(|e| format!("{} -> {}: {e}", sp.display(), dp.display()))?;
            } else {
                // FIFO·소켓·장치 등 비정규 항목은 복원할 수 없으므로 캡처 단계에서 거부한다.
                // 조용히 건너뛰면 롤백이 그 항목을 삭제한 채 성공으로 보고될 수 있다(INV-07).
                return Err(format!(
                    "{}: 비정규 항목은 롤백 백업으로 보존할 수 없습니다",
                    sp.display()
                ));
            }
        }
        Ok(())
    }

    fn rollback(&mut self) -> Result<(), String> {
        if !self.existed_before {
            if let Ok(md) = fs::symlink_metadata(&self.target_dir) {
                let rm_res = if md.is_dir() {
                    fs::remove_dir_all(&self.target_dir)
                } else {
                    fs::remove_file(&self.target_dir)
                };
                rm_res.map_err(|e| {
                    format!("{}: 신규 Pack 디렉터리 롤백 삭제 실패: {e}", self.target_dir.display())
                })?;
                if let Some(parent) = self.target_dir.parent() {
                    sync_dir_best_effort(parent);
                }
            }
            return Ok(());
        }
        let Some(bdir) = self.backup_dir.clone() else {
            return Ok(());
        };
        let restore_res = (|| -> Result<(), String> {
            // 승격 중 대상이 파일·심볼릭 링크로 바뀌었으면 링크를 따라가 엉뚱한
            // 디렉터리를 비우지 않도록 항목 자체를 제거하고 다시 만든다.
            if let Ok(md) = fs::symlink_metadata(&self.target_dir) {
                if !md.is_dir() {
                    fs::remove_file(&self.target_dir)
                        .map_err(|e| format!("{}: {e}", self.target_dir.display()))?;
                }
            }
            fs::create_dir_all(&self.target_dir)
                .map_err(|e| format!("{}: {e}", self.target_dir.display()))?;
            Self::prune_added_entries(&self.target_dir, &bdir)?;
            Self::restore_dir_tree(&bdir, &self.target_dir)?;
            sync_dir_best_effort(&self.target_dir);
            Ok(())
        })();
        match restore_res {
            Ok(()) => match fs::remove_dir_all(&bdir) {
                Ok(()) => {
                    self.backup_dir = None;
                    Ok(())
                }
                Err(e) => {
                    // 복원은 됐지만 백업 정리에 실패했다. 남은 경로를 보고하고 보존한다.
                    self.preserve_backup = true;
                    Err(format!(
                        "롤백 복원은 완료됐으나 백업 삭제 실패: {}: {e} (백업 보존 경로: {})",
                        bdir.display(),
                        bdir.display()
                    ))
                }
            },
            Err(e) => {
                // 복원 실패 시 백업은 승격 전 상태의 유일한 복사본이다. 삭제하지 않고
                // 경로를 오류에 남겨 수동 복구가 가능하게 한다(INV-07).
                self.preserve_backup = true;
                Err(format!(
                    "{e} (롤백 복원 실패로 백업 보존 경로: {})",
                    bdir.display()
                ))
            }
        }
    }

    fn prune_added_entries(target: &Path, backup: &Path) -> Result<(), String> {
        let rd = fs::read_dir(target).map_err(|e| format!("{}: {e}", target.display()))?;
        for ent in rd {
            let ent = ent.map_err(|e| format!("{}: {e}", target.display()))?;
            let name = ent.file_name();
            if name == ".locks" {
                continue;
            }
            let tp = ent.path();
            let bp = backup.join(&name);
            let ft = ent.file_type().map_err(|e| format!("{}: {e}", tp.display()))?;
            // 깨진 심볼릭 링크도 백업 항목으로 존재한다(`exists()`는 링크 대상 기준이라 부적합).
            let backup_ft = match fs::symlink_metadata(&bp) {
                Ok(md) => Some(md.file_type()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                Err(e) => return Err(format!("{}: {e}", bp.display())),
            };
            match backup_ft {
                None => {
                    if ft.is_dir() {
                        fs::remove_dir_all(&tp).map_err(|e| format!("{}: {e}", tp.display()))?;
                    } else {
                        fs::remove_file(&tp).map_err(|e| format!("{}: {e}", tp.display()))?;
                    }
                }
                Some(bft) if bft.is_dir() && ft.is_dir() => {
                    Self::prune_added_entries(&tp, &bp)?;
                }
                Some(bft) if bft.is_dir() != ft.is_dir() => {
                    // 승격 중 항목 종류가 바뀐 경우(파일↔디렉터리·링크↔디렉터리) 대상을
                    // 비워야 복원이 백업 종류로 다시 만들 수 있다.
                    if ft.is_dir() {
                        fs::remove_dir_all(&tp).map_err(|e| format!("{}: {e}", tp.display()))?;
                    } else {
                        fs::remove_file(&tp).map_err(|e| format!("{}: {e}", tp.display()))?;
                    }
                }
                Some(_) => {}
            }
        }
        Ok(())
    }

    fn restore_dir_tree(backup: &Path, target: &Path) -> Result<(), String> {
        let rd = fs::read_dir(backup).map_err(|e| format!("{}: {e}", backup.display()))?;
        for ent in rd {
            let ent = ent.map_err(|e| format!("{}: {e}", backup.display()))?;
            let name = ent.file_name();
            let bp = ent.path();
            let tp = target.join(&name);
            let ft = ent.file_type().map_err(|e| format!("{}: {e}", bp.display()))?;
            if ft.is_symlink() {
                if let Ok(md) = fs::symlink_metadata(&tp) {
                    if md.is_dir() {
                        fs::remove_dir_all(&tp).map_err(|e| format!("{}: {e}", tp.display()))?;
                    } else {
                        fs::remove_file(&tp).map_err(|e| format!("{}: {e}", tp.display()))?;
                    }
                }
                Self::create_symlink(&bp, &tp)?;
            } else if ft.is_dir() {
                if let Ok(md) = fs::symlink_metadata(&tp) {
                    if !md.is_dir() {
                        fs::remove_file(&tp).map_err(|e| format!("{}: {e}", tp.display()))?;
                    }
                }
                fs::create_dir_all(&tp).map_err(|e| format!("{}: {e}", tp.display()))?;
                Self::restore_dir_tree(&bp, &tp)?;
            } else if ft.is_file() {
                if let Ok(md) = fs::symlink_metadata(&tp) {
                    if md.is_dir() {
                        fs::remove_dir_all(&tp).map_err(|e| format!("{}: {e}", tp.display()))?;
                    }
                }
                let bytes = fs::read(&bp).map_err(|e| format!("{}: {e}", bp.display()))?;
                let tmp = stage_temp_file(target, &bytes)?;
                if let Err(e) = fs::rename(&tmp, &tp) {
                    let _ = fs::remove_file(&tmp);
                    return Err(format!("{} 롤백 복원 실패: {e}", tp.display()));
                }
            } else {
                return Err(format!(
                    "{}: 비정규 백업 항목은 복원할 수 없습니다",
                    bp.display()
                ));
            }
        }
        Ok(())
    }

    fn commit(mut self) {
        if let Some(bdir) = self.backup_dir.take() {
            let _ = fs::remove_dir_all(&bdir);
        }
    }
}

impl Drop for PackDirBackup {
    fn drop(&mut self) {
        if self.preserve_backup {
            // 복원 실패로 보존하기로 한 백업은 유일한 승격 전 복사본이라 지우지 않는다.
            return;
        }
        if let Some(bdir) = self.backup_dir.take() {
            let _ = fs::remove_dir_all(&bdir);
        }
    }
}

/// 레거시 `_parse_cache.pkl` 의 문맥 캐시를 재파싱 없이 `parse_ctx_v2` 256-버킷 Pack으로 승격한다 (#1063, #1064, #1101).
///
/// 0. **디렉터리 버전 결박**: `ctx_ver` 는 소문자 16자리 16진수여야 하고 `pack_dir` basename 이
///    `parse_ctx_v_<ctx_ver>` 와 정확히 같아야 한다; 다르면 디스크를 건드리기 전에 거부한다.
/// 1. **1차 전수 검증 패스(O(1) 페이로드 메모리)**: 디스크를 전혀 건드리기 전에 모든 엔트리의 키 형식·대소문자 정규화 중복·
///    3-튜플 형식·버전·비어 있지 않음·문맥 골격 봉투(`law.sha256 == key`, `context == true`, `doc` 비어 있음)를 전수 검증한다(`BLK-2`).
/// 2. **2차 상한 스트리밍 청크 적재 + read-back 대조 + 원자적 롤백(`NB-2`, `NB-3`)**: 기존 `pack_dir` 백업 스냅샷을 잡은 뒤
///    고정 상한(`2048`건 / `64 MiB`) 청크 단위로 `put_batch` 와 즉시 read-back 바이트·봉투 대조를 수행하고,
///    중간 버킷 기록 실패나 read-back 불일치가 나면 `pack_dir` 전체를 승격 전 상태로 롤백한다(`INV-07`).
/// 3. 대상 `PackManifest` 는 `semantic_ver = ctx_ver` 를 기록하며, 다른 의미 버전 매니페스트·레코드는
///    조회에서 제외하고 salvage 하지 않는다(`klaw-pack::parse_pack`).
fn migrate_ctx_pkl(pkl_path: &str, pack_dir: &str, ctx_ver: &str) -> Result<usize, String> {
    migrate_ctx_pkl_chunked_with_hook(
        pkl_path,
        pack_dir,
        ctx_ver,
        CTX_MIGRATE_CHUNK_MAX_ENTRIES,
        CTX_MIGRATE_CHUNK_MAX_BYTES,
        &mut |_chunk_idx, _store| Ok(()),
    )
}

fn migrate_ctx_pkl_chunked_with_hook(
    pkl_path: &str,
    pack_dir: &str,
    ctx_ver: &str,
    chunk_max_entries: usize,
    chunk_max_bytes: usize,
    after_chunk_put: &mut dyn FnMut(usize, &klaw_pack::parse_pack::ParsePackStore) -> Result<(), String>,
) -> Result<usize, String> {
    use klaw_pack::{conv, parse_pack, pickle, pyjson};
    use std::io::{Error as IoError, ErrorKind};

    // 대상 Pack 디렉터리 이름과 --ctx-ver 를 1:1 로 결박한다(#1101 BLK-1).
    // `parse_ctx_v_<ctx_ver>`(소문자 16진 16자) 규격이 아니거나 basename 이 다르면
    // 구버전 .pkl 을 신버전 디렉터리에 침묵 기록하는 과소무효화를 막기 위해 즉시 거부한다.
    let is_lower_hex16 = |s: &str| {
        s.len() == 16 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    };
    if !is_lower_hex16(ctx_ver) {
        return Err(format!(
            "버전 형식 오류: --ctx-ver 는 소문자 16자리 16진수여야 합니다 ({ctx_ver})"
        ));
    }
    let expected_basename = format!("parse_ctx_v_{ctx_ver}");
    let pack_path = Path::new(pack_dir);
    if pack_path.file_name().and_then(|s| s.to_str()) != Some(expected_basename.as_str()) {
        return Err(format!(
            "--ctx-pack 디렉터리 이름이 parse_ctx_v_<ctx_ver> 와 일치하지 않습니다: {pack_dir} (기대 {expected_basename})"
        ));
    }
    let chunk_max_entries = chunk_max_entries.max(1);
    let chunk_max_bytes = chunk_max_bytes.max(1);
    let bad = |m: String| IoError::new(ErrorKind::InvalidData, m);
    let refs = pickle::scan(pkl_path).map_err(|e| format!("{pkl_path}: scan 실패: {e}"))?;

    let decode_and_validate_entry =
        |k: &PV, v: &PV, seen_norm: &mut Option<HashSet<String>>| -> Result<(String, Value), IoError> {
            let PV::Str(ref sha) = *k else {
                return Err(bad("키가 문자열이 아닙니다".to_string()));
            };
            if sha.len() != 64 || !sha.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(bad(format!("키가 64자리 16진수 sha256이 아닙니다: {sha}")));
            }
            let norm_sha = sha.to_ascii_lowercase();
            if let Some(set) = seen_norm.as_mut() {
                if !set.insert(norm_sha.clone()) {
                    return Err(bad(format!(
                        "대소문자 정규화 기준 중복 sha256 키입니다: {sha}"
                    )));
                }
            }
            if *sha != norm_sha {
                return Err(bad(format!(
                    "키가 소문자 64자리 16진수 sha256이 아닙니다: {sha}"
                )));
            }
            let PV::Tuple(ref t) = *v else {
                return Err(bad(format!("{norm_sha}: 값이 3-튜플이 아닙니다")));
            };
            if t.len() != 3 || matches!(t[2], PV::None) {
                return Err(bad(format!(
                    "{norm_sha}: (raw, skeleton, law) 3-튜플 형식이 아닙니다"
                )));
            }
            let law = conv::pv_to_json(&t[2])
                .map_err(|e| bad(format!("{norm_sha}: pv_to_json 실패: {e}")))?;
            let stripped = parse_pack::strip_dynamic_fields(&law);
            validate_ctx_skeleton_envelope(&norm_sha, &stripped).map_err(bad)?;
            Ok((norm_sha, stripped))
        };

    // 1차 패스: 페이로드 누적 없이 전 항목 형식·봉투·버전 전수 검증.
    let mut pass1_count = 0usize;
    let mut seen_norm: Option<HashSet<String>> = Some(HashSet::new());
    let seen_pass1 = pickle::stream_entries(pkl_path, &refs, &|v| v == ctx_ver, &mut |k, v| {
        pass1_count += 1;
        let _ = decode_and_validate_entry(&k, &v, &mut seen_norm)?;
        Ok(())
    });
    drop(seen_norm);
    match seen_pass1 {
        Err(e) => return Err(format!("{pkl_path}: stream_entries 실패: {e}")),
        Ok(None) => return Err(format!("버전 불일치: {pkl_path} 의 버전이 {ctx_ver} 가 아닙니다")),
        Ok(Some(ver)) if ver != ctx_ver => {
            return Err(format!("버전 불일치: {pkl_path} 의 버전이 {ctx_ver} 가 아닙니다"))
        }
        Ok(Some(_)) => {}
    }
    if pass1_count == 0 {
        return Err(format!("{pkl_path}: 항목이 없습니다"));
    }

    // 2차 패스: 기존 Pack 디렉터리 롤백 스냅샷 확보 후 상한 청크 단위로 스트리밍 적재 + 즉시 read-back 검증.
    let mut backup = PackDirBackup::capture(pack_path)?;
    let store = parse_pack::ParsePackStore::new(pack_path.to_path_buf());

    let flush_chunk = |chunk_idx: usize,
                       batch: &mut Vec<(String, Vec<u8>)>,
                       batch_bytes: &mut usize,
                       hook: &mut dyn FnMut(
                           usize,
                           &klaw_pack::parse_pack::ParsePackStore,
                       ) -> Result<(), String>|
     -> Result<usize, String> {
        if batch.is_empty() {
            return Ok(0);
        }
        let n = batch.len();
        let written = store
            .put_batch(batch)
            .map_err(|e| format!("{pack_dir}: put_batch 실패: {e}"))?;
        if written > n {
            return Err(format!("put_batch가 {written}건을 썼습니다 (기대 최대 {n})"));
        }
        hook(chunk_idx, &store)?;
        for (sha, bytes) in batch.iter() {
            match store.get(sha) {
                Some(got) if &got == bytes => {
                    let val: Value = serde_json::from_slice(&got).map_err(|e| {
                        format!("{sha}: 승격 후 read-back JSON 역직렬화 실패: {e}")
                    })?;
                    validate_ctx_skeleton_envelope(sha, &val)?;
                }
                _ => return Err(format!("{sha}: 승격 후 다시 읽은 바이트가 다릅니다")),
            }
        }
        batch.clear();
        *batch_bytes = 0;
        Ok(n)
    };

    let write_res = (|| -> Result<usize, String> {
        let mut chunk_batch: Vec<(String, Vec<u8>)> = Vec::new();
        let mut chunk_bytes = 0usize;
        let mut chunk_idx = 0usize;
        let mut flushed_total = 0usize;
        let mut no_dedup_set: Option<HashSet<String>> = None;

        let seen_pass2 =
            pickle::stream_entries(pkl_path, &refs, &|v| v == ctx_ver, &mut |k, v| {
                let (norm_sha, stripped) =
                    decode_and_validate_entry(&k, &v, &mut no_dedup_set)?;
                let bytes = pyjson::std_line(&stripped);
                if !chunk_batch.is_empty()
                    && (chunk_batch.len() >= chunk_max_entries
                        || chunk_bytes.saturating_add(bytes.len()) > chunk_max_bytes)
                {
                    let n = flush_chunk(
                        chunk_idx,
                        &mut chunk_batch,
                        &mut chunk_bytes,
                        after_chunk_put,
                    )
                    .map_err(IoError::other)?;
                    flushed_total += n;
                    chunk_idx += 1;
                }
                chunk_bytes = chunk_bytes.saturating_add(bytes.len());
                chunk_batch.push((norm_sha, bytes));
                if chunk_batch.len() >= chunk_max_entries || chunk_bytes >= chunk_max_bytes {
                    let n = flush_chunk(
                        chunk_idx,
                        &mut chunk_batch,
                        &mut chunk_bytes,
                        after_chunk_put,
                    )
                    .map_err(IoError::other)?;
                    flushed_total += n;
                    chunk_idx += 1;
                }
                Ok(())
            });

        match seen_pass2 {
            Err(e) => return Err(format!("{pkl_path}: 2차 스트리밍 적재 실패: {e}")),
            Ok(Some(ver)) if ver == ctx_ver => {}
            _ => {
                return Err(format!(
                    "버전 불일치: 2차 패스 중 {pkl_path} 의 버전이 {ctx_ver} 에서 변경되었습니다"
                ))
            }
        }
        if !chunk_batch.is_empty() {
            let n = flush_chunk(
                chunk_idx,
                &mut chunk_batch,
                &mut chunk_bytes,
                after_chunk_put,
            )?;
            flushed_total += n;
        }
        if flushed_total != pass1_count {
            return Err(format!(
                "{pkl_path}: 1차 검증 건수({pass1_count})와 2차 적재 건수({flushed_total})가 일치하지 않습니다"
            ));
        }
        Ok(flushed_total)
    })();

    match write_res {
        Ok(total) => {
            backup.commit();
            Ok(total)
        }
        Err(err) => match backup.rollback() {
            Ok(()) => Err(format!("{err} (pack 롤백 완료)")),
            Err(rb_err) => Err(format!("{err} (pack 롤백 중 추가 오류: {rb_err})")),
        },
    }
}

pub fn run(args: &[String]) -> i32 {
    if args.first().map(String::as_str) == Some("-h")
        || args.first().map(String::as_str) == Some("--help")
    {
        println!("usage: klaw-tools migrate-cache [--build <OUT_DIR>] [--ctx-pkl <FILE> --ctx-pack <DIR> --ctx-ver <VER>]");
        return if args.len() == 1 { 0 } else { 2 };
    }
    const USAGE: &str = "usage: klaw-tools migrate-cache [--build <OUT_DIR>] [--ctx-pkl <FILE> --ctx-pack <DIR> --ctx-ver <VER>]";
    let mut build_dir: Option<&str> = None;
    let mut ctx_pkl: Option<&str> = None;
    let mut ctx_pack: Option<&str> = None;
    let mut ctx_ver: Option<&str> = None;
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--build" if i + 1 < args.len() => {
                if build_dir.is_some() {
                    eprintln!("migrate-cache: --build 옵션은 한 번만 지정할 수 있습니다");
                    return 2;
                }
                build_dir = Some(&args[i + 1]);
                i += 2;
            }
            "--ctx-pkl" if i + 1 < args.len() => {
                if ctx_pkl.is_some() {
                    eprintln!("migrate-cache: --ctx-pkl 은 한 번만 지정할 수 있습니다");
                    return 2;
                }
                ctx_pkl = Some(&args[i + 1]);
                i += 2;
            }
            "--ctx-pack" if i + 1 < args.len() => {
                if ctx_pack.is_some() {
                    eprintln!("migrate-cache: --ctx-pack 은 한 번만 지정할 수 있습니다");
                    return 2;
                }
                ctx_pack = Some(&args[i + 1]);
                i += 2;
            }
            "--ctx-ver" if i + 1 < args.len() => {
                if ctx_ver.is_some() {
                    eprintln!("migrate-cache: --ctx-ver 은 한 번만 지정할 수 있습니다");
                    return 2;
                }
                ctx_ver = Some(&args[i + 1]);
                i += 2;
            }
            _ => {
                eprintln!("{USAGE}");
                return 2;
            }
        }
    }
    let any_ctx = ctx_pkl.is_some() || ctx_pack.is_some() || ctx_ver.is_some();
    let all_ctx = ctx_pkl.is_some() && ctx_pack.is_some() && ctx_ver.is_some();
    if any_ctx && !all_ctx {
        eprintln!(
            "migrate-cache: --ctx-pkl, --ctx-pack, --ctx-ver 는 세 옵션을 모두 함께 지정해야 합니다.\n{USAGE}"
        );
        return 2;
    }
    if build_dir.is_none() && !all_ctx {
        eprintln!("{USAGE}");
        return 2;
    }
    if let Some(b) = build_dir {
        if b.trim().is_empty() {
            eprintln!("migrate-cache: 빈 --build 경로는 허용되지 않습니다");
            return 2;
        }
        let root = Path::new(b);
        if !root.is_dir() {
            eprintln!("migrate-cache: 디렉터리가 없음: {b}");
            return 2;
        }
        if !root.join("sem").is_dir() || !root.join("shards").is_dir() {
            eprintln!(
                "migrate-cache: 유효한 빌드 산출물 디렉터리(sem/ 및 shards/)가 없습니다 (INV-03): {b}"
            );
            return 2;
        }
    }
    if all_ctx {
        let (pkl, pack, ver) = (ctx_pkl.unwrap(), ctx_pack.unwrap(), ctx_ver.unwrap());
        if pkl.trim().is_empty() || pack.trim().is_empty() || ver.trim().is_empty() {
            eprintln!("migrate-cache: --ctx-pkl/--ctx-pack/--ctx-ver 에 빈 값은 허용되지 않습니다");
            return 2;
        }
        match migrate_ctx_pkl(pkl, pack, ver) {
            Ok(n) => eprintln!("migrate-cache: ctx-pkl {n}건 parse_ctx_v2 Pack 승격 완료"),
            Err(e) => {
                eprintln!("migrate-cache: ctx-pkl 승격 실패: {e}");
                return 1;
            }
        }
        if build_dir.is_none() {
            return 0;
        }
    }
    let Some(root_str) = build_dir else {
        eprintln!("{USAGE}");
        return 2;
    };
    let root = Path::new(root_str);
    if !root.is_dir() {
        eprintln!("migrate-cache: 디렉터리가 없음: {root_str}");
        return 2;
    }
    let sem_dir = root.join("sem");
    let shards_dir = root.join("shards");
    if !sem_dir.is_dir() || !shards_dir.is_dir() {
        eprintln!(
            "migrate-cache: 유효한 빌드 산출물 디렉터리(sem/ 및 shards/)가 없습니다 (INV-03): {root_str}"
        );
        return 2;
    }

    let (sem_n, sem_bytes) = match build_manifest_bytes(&sem_dir, false) {
        Ok(pair) => pair,
        Err(e) => {
            eprintln!("migrate-cache sem FAIL: {e}");
            return 1;
        }
    };
    let (shard_n, shard_bytes) = match build_manifest_bytes(&shards_dir, true) {
        Ok(pair) => pair,
        Err(e) => {
            eprintln!("migrate-cache shards FAIL: {e}");
            return 1;
        }
    };
    if sem_n == 0 || shard_n == 0 {
        eprintln!(
            "migrate-cache: 마이그레이션 대상 .jsonl 산출물이 비어 있습니다 (sem={sem_n}, shards={shard_n}; INV-03)"
        );
        return 2;
    }

    let sem_tmp = match stage_temp_file(&sem_dir, &sem_bytes) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("migrate-cache sem stage FAIL: {e}");
            return 1;
        }
    };
    let shard_tmp = match stage_temp_file(&shards_dir, &shard_bytes) {
        Ok(p) => p,
        Err(e) => {
            let _ = fs::remove_file(&sem_tmp);
            eprintln!("migrate-cache shards stage FAIL: {e}");
            return 1;
        }
    };

    let sem_dst = sem_dir.join("_manifest.jsonl");
    let shard_dst = shards_dir.join("_manifest.jsonl");
    // 기존 매니페스트 존재·종류 판정은 링크 자체 기준(`symlink_metadata`)으로 한다.
    // `fs::read` 는 심볼릭 링크를 따라가 깨진 링크를 "없음"으로 오분류해 롤백이 링크를
    // 지우거나 유효 링크를 일반 파일로 치환하게 된다 (INV-07, #1167 BLK-2).
    let sem_exists = match inspect_manifest_dest(&sem_dst) {
        Ok(v) => v,
        Err(e) => {
            let _ = fs::remove_file(&sem_tmp);
            let _ = fs::remove_file(&shard_tmp);
            eprintln!("migrate-cache sem 백업 FAIL: {e}");
            return 1;
        }
    };
    if let Err(e) = inspect_manifest_dest(&shard_dst) {
        let _ = fs::remove_file(&sem_tmp);
        let _ = fs::remove_file(&shard_tmp);
        eprintln!("migrate-cache shards 대상 FAIL: {e}");
        return 1;
    }
    let old_sem_backup = if sem_exists {
        // 일반 파일임을 확인한 뒤에만 읽는다. 여기서의 읽기 실패(권한·I/O 오류)는
        // rename 전 사전 오류로 닫아 기존 매니페스트를 잃지 않는다 (INV-07).
        match fs::read(&sem_dst) {
            Ok(prev) => Some(prev),
            Err(e) => {
                let _ = fs::remove_file(&sem_tmp);
                let _ = fs::remove_file(&shard_tmp);
                eprintln!("migrate-cache sem 백업 읽기 FAIL: {}: {e}", sem_dst.display());
                return 1;
            }
        }
    } else {
        None
    };

    if let Err(e) = fs::rename(&sem_tmp, &sem_dst) {
        let _ = fs::remove_file(&sem_tmp);
        let _ = fs::remove_file(&shard_tmp);
        eprintln!("migrate-cache sem rename FAIL: {}: {e}", sem_dst.display());
        return 1;
    }
    if let Err(e) = fs::rename(&shard_tmp, &shard_dst) {
        let _ = fs::remove_file(&shard_tmp);
        let rollback = rollback_sem_manifest(&sem_dst, old_sem_backup.as_deref());
        if let Err(re) = rollback {
            eprintln!(
                "migrate-cache 오류: sem 매니페스트 롤백 실패 ({}): {re}",
                sem_dst.display()
            );
        }
        eprintln!("migrate-cache shards rename FAIL: {}: {e}", shard_dst.display());
        return 1;
    }
    // 성공 후에도 디렉터리 fsync 실패를 침묵하지 않는다 (INV-07).
    let mut sync_errs: Vec<String> = Vec::new();
    if let Err(se) = sync_dir(&sem_dir) {
        sync_errs.push(format!("{}: {se}", sem_dir.display()));
    }
    if let Err(se) = sync_dir(&shards_dir) {
        sync_errs.push(format!("{}: {se}", shards_dir.display()));
    }
    if !sync_errs.is_empty() {
        for se in &sync_errs {
            eprintln!("migrate-cache 디렉터리 fsync FAIL: {se}");
        }
        return 1;
    }

    println!("migrate-cache OK (sem={sem_n}, shards={shard_n})");
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    const V1: &str = "0123456789abcdef";
    const V2: &str = "fedcba9876543210";

    #[test]
    fn inv10_migrate_cache_writes_deterministic_manifests() {
        let root = std::env::temp_dir().join(format!("klaw_migrate_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("sem")).unwrap();
        fs::create_dir_all(root.join("shards")).unwrap();
        fs::write(root.join("sem/002.jsonl"), "{\"_meta\":true}\n{\"id\":2}\n").unwrap();
        fs::write(root.join("sem/001.jsonl"), "{\"_meta\":true}\n{\"id\":1}\n").unwrap();
        fs::write(root.join("shards/norm-0.jsonl"), "{\"n\":1}\n").unwrap();

        let code = run(&["--build".into(), root.to_string_lossy().into_owned()]);
        assert_eq!(code, 0);

        let sem_m = fs::read_to_string(root.join("sem/_manifest.jsonl")).unwrap();
        let lines: Vec<&str> = sem_m.lines().collect();
        assert_eq!(lines.len(), 3);
        assert!(lines[0].contains("\"law_id\":\"001\""));
        assert!(lines[1].contains("\"law_id\":\"002\""));
        assert!(lines[2].contains("\"_merkle_root\""));

        let shards_m = fs::read_to_string(root.join("shards/_manifest.jsonl")).unwrap();
        assert_eq!(shards_m.lines().count(), 2);
        assert!(shards_m.contains("\"shard_file\":\"norm-0.jsonl\""));

        // 재실행 시 동일 바이트(결정론)
        let code2 = run(&["--build".into(), root.to_string_lossy().into_owned()]);
        assert_eq!(code2, 0);
        assert_eq!(fs::read_to_string(root.join("sem/_manifest.jsonl")).unwrap(), sem_m);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn stage0_repro_migrate_cache_rejects_empty_and_matches_v2_merkle_schema() {
        let empty_root = std::env::temp_dir().join(format!("klaw_migrate_empty_{}", std::process::id()));
        let _ = fs::remove_dir_all(&empty_root);
        fs::create_dir_all(&empty_root).unwrap();

        // 반례 1 (INV-03): 마이그레이션 대상 파일이 총 0건이면 종료 코드 0 으로 침묵 통과하면 안 됨
        let empty_code = run(&["--build".into(), empty_root.to_string_lossy().into_owned()]);
        let _ = fs::remove_dir_all(&empty_root);
        assert_ne!(empty_code, 0, "0-file migrate-cache must fail instead of vacuous exit 0");

        // 반례 2 (교차 스키마 계약): klaw-verify#41 / klaw-store#20 과 호환되는 `_merkle_root` 푸터 및 `_` 접두 메타 제외 필수
        let root = std::env::temp_dir().join(format!("klaw_migrate_schema_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("sem")).unwrap();
        fs::create_dir_all(root.join("shards")).unwrap();
        fs::write(root.join("sem/001.jsonl"), "{\"_meta\":true}\n{\"k\":1}\n").unwrap();
        fs::write(root.join("sem/_other_meta.jsonl"), "{\"ignore\":true}\n").unwrap();
        fs::write(root.join("shards/norm-0.jsonl"), "{\"n\":1}\n").unwrap();

        assert_eq!(run(&["--build".into(), root.to_string_lossy().into_owned()]), 0);
        let sem_raw = fs::read_to_string(root.join("sem/_manifest.jsonl")).unwrap();
        let _ = fs::remove_dir_all(&root);

        assert!(
            !sem_raw.contains("_other_meta.jsonl"),
            "`_`-prefixed meta jsonl must be excluded from sem/_manifest.jsonl"
        );
        let last = sem_raw.lines().last().expect("non-empty manifest");
        let v: serde_json::Value = serde_json::from_str(last).expect("valid JSON footer");
        assert!(
            v.get("_merkle_root").and_then(|m| m.as_str()).is_some_and(|s| s.len() == 64),
            "sem/_manifest.jsonl must end with 64-hex `_merkle_root` footer for klaw-store compatibility: {last}"
        );
    }

    #[test]
    fn inv10_migrate_cache_rejects_partial_duplicate_flag_corrupt_and_matches_store_merkle() {
        let root = std::env::temp_dir().join(format!(
            "klaw_migrate_inv10_{}_{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        fs::create_dir_all(root.join("sem")).unwrap();
        fs::create_dir_all(root.join("shards")).unwrap();
        let root_s = root.to_string_lossy().into_owned();

        // 1) 중복 --build 거부
        assert_eq!(
            run(&["--build".into(), root_s.clone(), "--build".into(), root_s.clone()]),
            2
        );

        // 2) 한쪽(shards)이 비어 있으면 종료 2 및 기존 _manifest.jsonl 보존
        fs::write(root.join("sem/_manifest.jsonl"), "OLD_KEEP\n").unwrap();
        fs::write(root.join("sem/001.jsonl"), "{\"_meta\":true}\n{\"a\":1}\n").unwrap();
        assert_eq!(run(&["--build".into(), root_s.clone()]), 2);
        assert_eq!(
            fs::read_to_string(root.join("sem/_manifest.jsonl")).unwrap(),
            "OLD_KEEP\n",
            "failed migration must preserve existing manifest"
        );

        // 3) _meta: true 가 없거나 개행이 잘린 sem 파일은 종료 1 거부 및 기존 매니페스트 보존
        fs::write(root.join("shards/norm-00.jsonl"), "{\"n\":1}\n{\"n\":2}\n").unwrap();
        fs::write(root.join("sem/002.jsonl"), "{\"no_meta\":true}\n").unwrap();
        assert_eq!(run(&["--build".into(), root_s.clone()]), 1);
        assert_eq!(fs::read_to_string(root.join("sem/_manifest.jsonl")).unwrap(), "OLD_KEEP\n");

        // 4) 정상 파일 복구 후 klaw-store(#18) 머클 루트 산식과 100% 일치 검증
        let s1 = "{\"_meta\":true}\n{\"a\":1}\n";
        let s2 = "{\"_meta\":true}\n{\"b\":2}\n{\"c\":3}\n";
        fs::write(root.join("sem/001.jsonl"), s1).unwrap();
        fs::write(root.join("sem/002.jsonl"), s2).unwrap();
        assert_eq!(run(&["--build".into(), root_s.clone()]), 0);

        let sem_raw = fs::read_to_string(root.join("sem/_manifest.jsonl")).unwrap();
        let sem_lines: Vec<Value> = sem_raw
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(sem_lines.len(), 3);
        assert_eq!(sem_lines[0]["law_id"], "001");
        assert_eq!(sem_lines[0]["rows"], 1);
        assert_eq!(sem_lines[0]["byte_len"], s1.len() as u64);
        assert_eq!(sem_lines[1]["law_id"], "002");
        assert_eq!(sem_lines[1]["rows"], 2);
        assert_eq!(sem_lines[1]["byte_len"], s2.len() as u64);
        assert_eq!(sem_lines[2]["count"], 2);
        assert_eq!(sem_lines[2]["total_rows"], 3);
        assert_eq!(sem_lines[2]["total_bytes"], (s1.len() + s2.len()) as u64);

        let mut expected_merkle = Sha256::new();
        expected_merkle.update(b"klaw-sem-manifest-v1\n");
        for item in &sem_lines[..2] {
            let lid = item["law_id"].as_str().unwrap();
            let sha = item["sem_sha256"].as_str().unwrap();
            let rows = item["rows"].as_u64().unwrap();
            let bl = item["byte_len"].as_u64().unwrap();
            expected_merkle.update(format!("{lid}\t{sha}\t{rows}\t{bl}\n").as_bytes());
        }
        assert_eq!(
            sem_lines[2]["_merkle_root"].as_str().unwrap(),
            sha256_hex(&expected_merkle.finalize())
        );

        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let ext_target = root.join("external_sem.jsonl");
            fs::write(&ext_target, "{\"_meta\":true}\n{\"ext\":1}\n").unwrap();
            symlink(&ext_target, root.join("sem/003.jsonl")).unwrap();
            assert_eq!(run(&["--build".into(), root_s.clone()]), 0);
            let after_link = fs::read_to_string(root.join("sem/_manifest.jsonl")).unwrap();
            assert!(after_link.contains("\"law_id\":\"003\""), "valid symlink jsonl must be included");

            fs::remove_file(&ext_target).unwrap();
            assert_eq!(
                run(&["--build".into(), root_s]),
                1,
                "broken symlink jsonl must fail explicitly instead of silent omission"
            );
        }

        let _ = fs::remove_dir_all(&root);
    }
    fn write_ctx_pkl(path: &Path, ver: &str, entries: &[(&str, serde_json::Value)]) {
        use klaw_pack::{conv, pickle};
        let mut w = pickle::Writer::create(path.to_str().unwrap(), ver).unwrap();
        for (sha, law) in entries {
            let law_pv = conv::law_to_pv(law).unwrap();
            let v = pickle::PV::Tuple(vec![pickle::PV::None, pickle::PV::None, law_pv]);
            w.entry(&pickle::PV::Str(sha.to_string()), &v).unwrap();
        }
        w.finish().unwrap();
    }

    fn ctx_test_root(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("klaw_ctx_{name}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        root
    }

    fn sample_ctx_skeleton(sha: &str, id: &str, file_name: &str, with_future_art: bool) -> serde_json::Value {
        let articles = if with_future_art {
            serde_json::json!([{
                "no": "1",
                "title": "목적",
                "future": true,
                "text": "",
                "paras": []
            }])
        } else {
            serde_json::json!([])
        };
        serde_json::json!({
            "file": file_name,
            "sha256": sha,
            "id": id,
            "name": format!("문맥법_{id}"),
            "kind": "법률",
            "effective": "20260101",
            "prom_date": "20251201",
            "org": "",
            "articles": articles,
            "amendment": "",
            "roundtrip_checked": 0,
            "roundtrip_ok": 0,
            "structure": "law",
            "eff_clause": serde_json::Value::Null,
            "addendum": "",
            "addendum_date": "",
            "base_date": "",
            "annex_known": true,
            "annexes": [],
            "expiry": {"targets": [], "skipped": []},
            "context": true
        })
    }

    fn snapshot_dir_files(dir: &Path) -> Vec<(String, Vec<u8>)> {
        if !dir.exists() {
            return Vec::new();
        }
        let mut rows = Vec::new();
        for ent in fs::read_dir(dir).unwrap() {
            let ent = ent.unwrap();
            let name = ent.file_name().to_string_lossy().into_owned();
            if name == ".locks" {
                continue;
            }
            let p = ent.path();
            if p.is_file() {
                rows.push((name, fs::read(&p).unwrap()));
            }
        }
        rows.sort_by(|a, b| a.0.cmp(&b.0));
        rows
    }

    #[test]
    fn inv10_issue1063_ctx_pkl_to_pack_strips_dynamic_fields() {
        use klaw_pack::{conv, parse_pack, pyjson};
        let root = ctx_test_root("ok");
        let pkl = root.join("parse_cache.pkl");
        let pack = root.join(format!("parse_ctx_v_{V1}"));
        let sha1 = "a".repeat(64);
        let sha2 = "b".repeat(64);
        let law1 = sample_ctx_skeleton(&sha1, "000001", "law1.xml", true);
        let law2 = sample_ctx_skeleton(&sha2, "000002", "law2.xml", false);
        write_ctx_pkl(&pkl, V1, &[(sha1.as_str(), law1.clone()), (sha2.as_str(), law2.clone())]);

        assert_eq!(migrate_ctx_pkl(pkl.to_str().unwrap(), pack.to_str().unwrap(), V1), Ok(2));

        let store = parse_pack::ParsePackStore::new(pack.clone());
        for (sha, law) in [(sha1.as_str(), &law1), (sha2.as_str(), &law2)] {
            let expected = pyjson::std_line(&parse_pack::strip_dynamic_fields(law));
            assert_eq!(store.get(sha).as_deref(), Some(expected.as_slice()), "{sha}");
        }
        // 동적 필드(file, future)는 제거되고 봉투 표지(sha256, context, doc 부재)는 유지된다.
        let got: serde_json::Value =
            serde_json::from_slice(&store.get(sha1.as_str()).unwrap()).unwrap();
        assert!(!got.as_object().unwrap().contains_key("file"));
        assert!(!got["articles"][0].as_object().unwrap().contains_key("future"));
        assert_eq!(got["sha256"], sha1);
        assert_eq!(got["context"], true);
        assert!(validate_ctx_skeleton_envelope(&sha1, &got).is_ok());
        let _ = conv::pv_to_json;
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn inv03_issue1063_ctx_pkl_version_mismatch_writes_nothing() {
        let root = ctx_test_root("ver");
        let pkl = root.join("parse_cache.pkl");
        let pack = root.join(format!("parse_ctx_v_{V2}"));
        let sha = "c".repeat(64);
        let skel = sample_ctx_skeleton(&sha, "000003", "law3.xml", false);
        write_ctx_pkl(&pkl, V1, &[(sha.as_str(), skel)]);

        let err = migrate_ctx_pkl(pkl.to_str().unwrap(), pack.to_str().unwrap(), V2).unwrap_err();
        assert!(err.contains("버전 불일치"), "{err}");
        assert!(!pack.exists() || fs::read_dir(&pack).unwrap().next().is_none());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn inv07_issue1063_ctx_pkl_rejects_malformed_value() {
        use klaw_pack::{parse_pack, pickle, pyjson};
        let root = ctx_test_root("bad");
        let pkl = root.join("parse_cache.pkl");
        let pack = root.join(format!("parse_ctx_v_{V1}"));
        let sha = "d".repeat(64);
        let mut w = pickle::Writer::create(pkl.to_str().unwrap(), V1).unwrap();
        w.entry(&pickle::PV::Str(sha), &pickle::PV::Str("not-a-tuple".into())).unwrap();
        w.finish().unwrap();

        // 1) 비어 있던 대상 Pack 경로는 실패 후에도 생성/변경되지 않아야 한다 (NB-2).
        let err = migrate_ctx_pkl(pkl.to_str().unwrap(), pack.to_str().unwrap(), V1).unwrap_err();
        assert!(err.contains("3-튜플"), "{err}");
        assert!(!pack.exists(), "malformed pkl must not create pack directory");

        // 2) 이미 정상 버킷이 들어 있던 Pack 디렉터리도 손상 입력 실패 시 바이트 무변경이어야 한다 (NB-2).
        let existing_sha = "1".repeat(64);
        let existing_skel = parse_pack::strip_dynamic_fields(&sample_ctx_skeleton(
            &existing_sha,
            "000010",
            "existing.xml",
            false,
        ));
        parse_pack::ParsePackStore::new(pack.clone())
            .put_batch(&[(existing_sha.clone(), pyjson::std_line(&existing_skel))])
            .unwrap();
        let before_snap = snapshot_dir_files(&pack);
        let err2 = migrate_ctx_pkl(pkl.to_str().unwrap(), pack.to_str().unwrap(), V1).unwrap_err();
        assert!(err2.contains("3-튜플"), "{err2}");
        assert_eq!(
            snapshot_dir_files(&pack),
            before_snap,
            "malformed pkl must leave pre-existing pack directory byte-identical"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn inv10_issue1063_ctx_pkl_migration_is_idempotent() {
        use klaw_pack::parse_pack;
        let root = ctx_test_root("idem");
        let pkl = root.join("parse_cache.pkl");
        let pack = root.join(format!("parse_ctx_v_{V1}"));
        let sha = "e".repeat(64);
        let skel = sample_ctx_skeleton(&sha, "000004", "l.xml", false);
        write_ctx_pkl(&pkl, V1, &[(sha.as_str(), skel)]);

        assert_eq!(migrate_ctx_pkl(pkl.to_str().unwrap(), pack.to_str().unwrap(), V1), Ok(1));
        let first = parse_pack::ParsePackStore::new(pack.clone()).get(sha.as_str());
        assert_eq!(migrate_ctx_pkl(pkl.to_str().unwrap(), pack.to_str().unwrap(), V1), Ok(1));
        assert_eq!(parse_pack::ParsePackStore::new(pack.clone()).get(sha.as_str()), first);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn inv10_issue1063_blk2_rejects_invalid_envelopes_and_case_duplicate_keys() {
        use klaw_pack::pickle;
        let root = ctx_test_root("blk2_env");
        let pack = root.join(format!("parse_ctx_v_{V1}"));
        let sha = "a1".repeat(32);
        let other_sha = "b2".repeat(32);

        // 음성 1: law.sha256 누락
        let mut no_sha = sample_ctx_skeleton(&sha, "001", "a.xml", false);
        no_sha.as_object_mut().unwrap().remove("sha256");
        // 음성 2: law.sha256 != 키
        let wrong_sha = sample_ctx_skeleton(&other_sha, "001", "a.xml", false);
        // 음성 3: context 표지 누락
        let mut no_ctx = sample_ctx_skeleton(&sha, "001", "a.xml", false);
        no_ctx.as_object_mut().unwrap().remove("context");
        // 음성 4: context == false (전체 AST 혼입)
        let mut false_ctx = sample_ctx_skeleton(&sha, "001", "a.xml", false);
        false_ctx["context"] = serde_json::Value::Bool(false);
        // 음성 5: doc 비어 있지 않음 (`--doc prec` 혼입)
        let mut polluted_doc = sample_ctx_skeleton(&sha, "001", "a.xml", false);
        polluted_doc["doc"] = serde_json::Value::String("prec".into());
        // 음성 6: doc 타입 오염
        let mut bad_doc_type = sample_ctx_skeleton(&sha, "001", "a.xml", false);
        bad_doc_type["doc"] = serde_json::json!(123);

        for (idx, bad_law) in [no_sha, wrong_sha, no_ctx, false_ctx, polluted_doc, bad_doc_type]
            .into_iter()
            .enumerate()
        {
            let pkl = root.join(format!("bad_{idx}.pkl"));
            write_ctx_pkl(&pkl, V1, &[(sha.as_str(), bad_law)]);
            let res = migrate_ctx_pkl(pkl.to_str().unwrap(), pack.to_str().unwrap(), V1);
            assert!(res.is_err(), "case {idx} must be rejected");
            assert!(!pack.exists(), "case {idx} must write nothing to pack");
        }

        // 음성 7: law 가 JSON 객체가 아닌 스칼라/배열인 경우 거부
        let pkl_non_obj = root.join("non_obj.pkl");
        {
            let mut w = pickle::Writer::create(pkl_non_obj.to_str().unwrap(), V1).unwrap();
            let tup = pickle::PV::Tuple(vec![
                pickle::PV::None,
                pickle::PV::None,
                pickle::PV::List(vec![]),
            ]);
            w.entry(&pickle::PV::Str(sha.clone()), &tup).unwrap();
            w.finish().unwrap();
        }
        assert!(migrate_ctx_pkl(pkl_non_obj.to_str().unwrap(), pack.to_str().unwrap(), V1).is_err());
        assert!(!pack.exists());

        // 음성 8: 대소문자만 다른 동일 sha256 키 중복(`aa..` vs `AA..`) 및 대문자 키 거부
        let upper_sha = sha.to_ascii_uppercase();
        let pkl_case_dup = root.join("case_dup.pkl");
        write_ctx_pkl(
            &pkl_case_dup,
            V1,
            &[
                (sha.as_str(), sample_ctx_skeleton(&sha, "001", "a.xml", false)),
                (
                    upper_sha.as_str(),
                    sample_ctx_skeleton(&sha, "001", "a2.xml", false),
                ),
            ],
        );
        let dup_err =
            migrate_ctx_pkl(pkl_case_dup.to_str().unwrap(), pack.to_str().unwrap(), V1)
                .unwrap_err();
        assert!(dup_err.contains("중복"), "{dup_err}");
        assert!(!pack.exists());

        // 양성: doc: "" 빈 문자열 표지는 유효한 문맥 골격으로 허용된다.
        let mut empty_doc_ok = sample_ctx_skeleton(&sha, "001", "a.xml", false);
        empty_doc_ok["doc"] = serde_json::Value::String(String::new());
        let pkl_ok = root.join("empty_doc_ok.pkl");
        write_ctx_pkl(&pkl_ok, V1, &[(sha.as_str(), empty_doc_ok)]);
        assert_eq!(
            migrate_ctx_pkl(pkl_ok.to_str().unwrap(), pack.to_str().unwrap(), V1),
            Ok(1)
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn inv10_issue1063_nb1_cli_rejects_partial_ctx_flags_even_with_build() {
        let root = ctx_test_root("nb1_cli");
        let build_out = root.join("out");
        fs::create_dir_all(build_out.join("sem")).unwrap();
        fs::create_dir_all(build_out.join("shards")).unwrap();
        fs::write(build_out.join("sem/001.jsonl"), "{\"_meta\":true}\n{\"u\":1}\n").unwrap();
        fs::write(build_out.join("shards/norm-00.jsonl"), "{\"n\":1}\n").unwrap();
        let build_s = build_out.to_str().unwrap().to_string();
        let pack_s = root.join("pack").to_str().unwrap().to_string();
        let pkl_s = root.join("c.pkl").to_str().unwrap().to_string();

        for bad_args in [
            vec!["--build".into(), build_s.clone(), "--ctx-pack".into(), pack_s.clone()],
            vec!["--build".into(), build_s.clone(), "--ctx-ver".into(), "v1".into()],
            vec![
                "--build".into(),
                build_s.clone(),
                "--ctx-pack".into(),
                pack_s.clone(),
                "--ctx-ver".into(),
                "v1".into(),
            ],
            vec!["--ctx-pack".into(), pack_s.clone(), "--ctx-ver".into(), "v1".into()],
            vec!["--ctx-pkl".into(), pkl_s, "--ctx-pack".into(), pack_s.clone()],
        ] {
            assert_eq!(
                run(&bad_args),
                2,
                "partial ctx options must fail with exit 2 instead of silent ignore: {bad_args:?}"
            );
            assert!(
                !build_out.join("sem/_manifest.jsonl").exists(),
                "--build must not run when accompanying --ctx-* flags are incomplete"
            );
            assert!(!Path::new(&pack_s).exists());
        }
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn inv07_issue1063_nb2_nb3_chunked_streaming_and_mid_flight_rollback_restores_pack() {
        use klaw_pack::{parse_pack, pyjson};
        let root = ctx_test_root("nb2_nb3");
        let pkl = root.join("multi.pkl");
        let shas: Vec<String> = ["aa", "bb", "cc", "dd", "ee"]
            .iter()
            .map(|p| p.repeat(32))
            .collect();
        let entries_owned: Vec<(String, serde_json::Value)> = shas
            .iter()
            .enumerate()
            .map(|(i, s)| (s.clone(), sample_ctx_skeleton(s, &format!("00{i}"), &format!("f{i}.xml"), i % 2 == 0)))
            .collect();
        let entries_ref: Vec<(&str, serde_json::Value)> = entries_owned
            .iter()
            .map(|(s, v)| (s.as_str(), v.clone()))
            .collect();
        write_ctx_pkl(&pkl, V1, &entries_ref);

        // 양성(NB-3): chunk_max_entries=2 다중 스트리밍 청크 적재 결과가 단일 배치 적재와 100% 동일한 페이로드를 만든다.
        let pack_chunked = root.join("chunked").join(format!("parse_ctx_v_{V1}"));
        let pack_single = root.join("single").join(format!("parse_ctx_v_{V1}"));
        let mut chunk_callbacks = 0usize;
        let n_ch = migrate_ctx_pkl_chunked_with_hook(
            pkl.to_str().unwrap(),
            pack_chunked.to_str().unwrap(),
            V1,
            2,
            1024 * 1024,
            &mut |_idx, _st| {
                chunk_callbacks += 1;
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(n_ch, 5);
        assert_eq!(chunk_callbacks, 3, "5 entries at chunk=2 must stream in 3 bounded chunks");
        assert_eq!(
            migrate_ctx_pkl(pkl.to_str().unwrap(), pack_single.to_str().unwrap(), V1),
            Ok(5)
        );
        let st_ch = parse_pack::ParsePackStore::new(pack_chunked.clone());
        let st_sg = parse_pack::ParsePackStore::new(pack_single.clone());
        for s in &shas {
            assert_eq!(st_ch.get(s), st_sg.get(s), "chunked vs single payload mismatch for {s}");
        }

        // 음성 1(NB-2): 빈 대상 경로에서 1번째 청크가 실제 디스크 버킷을 쓴 뒤 2번째 청크/검증에서 실패하면 디렉터리가 완전히 롤백된다.
        let pack_fresh_fail = root.join("fresh_fail").join(format!("parse_ctx_v_{V1}"));
        let err_fresh = migrate_ctx_pkl_chunked_with_hook(
            pkl.to_str().unwrap(),
            pack_fresh_fail.to_str().unwrap(),
            V1,
            2,
            1024 * 1024,
            &mut |idx, _st| {
                if idx == 0 {
                    assert!(pack_fresh_fail.is_dir(), "precondition: chunk 0 wrote bucket files");
                    Ok(())
                } else {
                    Err("주입된 2번째 청크 read-back/기록 실패".into())
                }
            },
        )
        .unwrap_err();
        assert!(err_fresh.contains("롤백 완료"), "{err_fresh}");
        assert!(
            !pack_fresh_fail.exists(),
            "failed multi-chunk migration on new pack_dir must roll back completely"
        );

        // 음성 2(NB-2): 기존 버킷이 있던 Pack 디렉터리에서 1번째 청크가 기존 버킷(`aa`) 덮어쓰기 + 신규 버킷(`bb`) 추가 후
        // 2번째 청크에서 실패하면, 기존 버킷과 매니페스트가 바이트 단위로 승격 전 상태로 복원되어야 한다.
        let pack_existing = root.join("existing").join(format!("parse_ctx_v_{V1}"));
        let pre_sha_same_bucket = format!("aa{}", "0".repeat(62));
        let pre_skel = parse_pack::strip_dynamic_fields(&sample_ctx_skeleton(
            &pre_sha_same_bucket,
            "999",
            "pre.xml",
            false,
        ));
        let pre_bytes = pyjson::std_line(&pre_skel);
        parse_pack::ParsePackStore::new(pack_existing.clone())
            .put_batch(&[(pre_sha_same_bucket.clone(), pre_bytes.clone())])
            .unwrap();
        let before_files = snapshot_dir_files(&pack_existing);
        assert!(!before_files.is_empty());

        let err_existing = migrate_ctx_pkl_chunked_with_hook(
            pkl.to_str().unwrap(),
            pack_existing.to_str().unwrap(),
            V1,
            2,
            1024 * 1024,
            &mut |idx, st| {
                if idx == 0 {
                    assert!(st.get(&shas[0]).is_some() && st.get(&shas[1]).is_some());
                    Ok(())
                } else {
                    Err("주입된 중간 청크 실패".into())
                }
            },
        )
        .unwrap_err();
        assert!(err_existing.contains("롤백 완료"), "{err_existing}");
        assert_eq!(
            snapshot_dir_files(&pack_existing),
            before_files,
            "failed mid-flight migration must restore pre-existing pack directory byte-for-byte"
        );
        let st_restored = parse_pack::ParsePackStore::new(pack_existing.clone());
        assert_eq!(
            st_restored.get(&pre_sha_same_bucket).as_deref(),
            Some(pre_bytes.as_slice())
        );
        assert!(st_restored.get(&shas[0]).is_none());
        assert!(st_restored.get(&shas[1]).is_none());

        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn inv07_issue1063_nb1_rollback_failure_preserves_backup_and_symlink() {
        use std::os::unix::fs::symlink;

        let root = ctx_test_root("nb1_rollback_preserve");

        // 양성 1: 심볼릭 링크(깨진 링크 포함)와 파일이 롤백으로 그대로 복원되고,
        // 승격 중 추가된 항목은 제거되며, 성공한 롤백 뒤에는 백업이 남지 않는다.
        let pack = root.join("pack_link");
        fs::create_dir_all(pack.join("sub")).unwrap();
        fs::write(pack.join("sub/data.bin"), b"original").unwrap();
        symlink("sub/data.bin", pack.join("link")).unwrap();
        symlink("missing-target", pack.join("broken")).unwrap();
        let mut backup = PackDirBackup::capture(&pack).unwrap();
        let bdir = backup.backup_dir.clone().unwrap();
        fs::write(pack.join("sub/data.bin"), b"mutated").unwrap();
        fs::remove_file(pack.join("link")).unwrap();
        fs::write(pack.join("link"), b"not-a-link").unwrap();
        fs::remove_file(pack.join("broken")).unwrap();
        fs::write(pack.join("added.bin"), b"added").unwrap();
        backup.rollback().unwrap();
        assert_eq!(fs::read(pack.join("sub/data.bin")).unwrap(), b"original");
        assert_eq!(
            fs::read_link(pack.join("link")).unwrap(),
            Path::new("sub/data.bin")
        );
        assert_eq!(
            fs::read_link(pack.join("broken")).unwrap(),
            Path::new("missing-target")
        );
        assert!(!pack.join("added.bin").exists());
        assert!(!bdir.exists(), "successful rollback must remove its backup");
        drop(backup);

        // 양성 2: 동명 백업 디렉터리(stale 잔재)는 배타 생성에서 재사용·병합되지 않는다.
        let stale_parent = root.join("stale_parent");
        fs::create_dir_all(&stale_parent).unwrap();
        let first = PackDirBackup::try_create_backup_dir(&stale_parent, 424242).unwrap();
        fs::write(first.join("stale.bin"), b"stale").unwrap();
        let second = PackDirBackup::try_create_backup_dir(&stale_parent, 424242);
        assert_eq!(
            second.unwrap_err().kind(),
            std::io::ErrorKind::AlreadyExists,
            "existing backup dir must not be reused"
        );
        assert_eq!(fs::read(first.join("stale.bin")).unwrap(), b"stale");

        // 음성 1: 비정규 항목(FIFO)이 있으면 캡처가 거부하고 대상은 그대로 남는다.
        let pack_fifo = root.join("pack_fifo");
        fs::create_dir_all(&pack_fifo).unwrap();
        fs::write(pack_fifo.join("keep.bin"), b"keep").unwrap();
        let fifo = pack_fifo.join("pipe");
        let mkfifo = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .expect("mkfifo must run for INV-10 special-file check");
        assert!(mkfifo.success(), "mkfifo must create the FIFO fixture");
        let fifo_err = match PackDirBackup::capture(&pack_fifo) {
            Ok(_) => panic!("capture must reject special files instead of skipping them"),
            Err(e) => e,
        };
        assert!(fifo_err.contains("비정규"), "{fifo_err}");
        assert_eq!(fs::read(pack_fifo.join("keep.bin")).unwrap(), b"keep");

        // 음성 2(복원 실패 주입): 백업 안에 비정규 항목(FIFO)이 끼어 있으면 복원이
        // 실패하고, 백업이 삭제되지 않으며, 오류에 백업 경로가 남고, Drop 뒤에도
        // 보존된다. 읽기 전용 권한 주입은 root 실행에서 권한이 우회돼 복원이
        // 성공해 버리므로(INV-10 테스트가 환경에 따라 무효), 권한과 무관하게
        // 항상 실패하는 주입을 쓴다.
        let pack_fail = root.join("pack_fail");
        fs::create_dir_all(pack_fail.join("sub")).unwrap();
        fs::write(pack_fail.join("sub/data.bin"), b"pre-promotion").unwrap();
        let mut backup_fail = PackDirBackup::capture(&pack_fail).unwrap();
        let fail_bdir = backup_fail.backup_dir.clone().unwrap();
        fs::write(pack_fail.join("sub/data.bin"), b"mutated").unwrap();
        let backup_fifo = fail_bdir.join("pipe");
        let mkfifo = std::process::Command::new("mkfifo")
            .arg(&backup_fifo)
            .status()
            .expect("mkfifo must run for INV-10 rollback-failure injection");
        assert!(mkfifo.success(), "mkfifo must create the FIFO fixture");
        let rb_err = backup_fail.rollback().unwrap_err();
        assert!(
            rb_err.contains("비정규"),
            "injected FIFO must be the restore failure cause: {rb_err}"
        );
        assert!(
            rb_err.contains(&fail_bdir.display().to_string()),
            "rollback error must report the preserved backup path: {rb_err}"
        );
        assert!(
            fail_bdir.join("sub/data.bin").exists(),
            "failed rollback must preserve the only pre-promotion copy"
        );
        assert_eq!(
            fs::read(fail_bdir.join("sub/data.bin")).unwrap(),
            b"pre-promotion"
        );
        drop(backup_fail);
        assert!(
            fail_bdir.exists(),
            "Drop must not delete a backup preserved after rollback failure"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn inv10_issue1101_ctx_pack_dir_version_binding_and_manifest_semantic_ver() {
        let root = ctx_test_root("blk1");
        let pkl = root.join("parse_cache.pkl");
        let sha = "a".repeat(64);
        let skel = sample_ctx_skeleton(&sha, "001", "a.xml", false);
        write_ctx_pkl(&pkl, V1, &[(sha.as_str(), skel)]);

        // 음성 1: V1 헤더 .pkl 을 V2 디렉터리로 --ctx-ver V1 로 승격 시도 → basename/버전 불일치 거부
        let wrong_pack = root.join(format!("parse_ctx_v_{V2}"));
        let err = migrate_ctx_pkl(pkl.to_str().unwrap(), wrong_pack.to_str().unwrap(), V1).unwrap_err();
        assert!(err.contains("parse_ctx_v_<ctx_ver>"), "{err}");
        assert!(!wrong_pack.exists(), "mismatched pack dir must not be created");
        let code = run(&[
            "--ctx-pkl".into(),
            pkl.to_string_lossy().into_owned(),
            "--ctx-pack".into(),
            wrong_pack.to_string_lossy().into_owned(),
            "--ctx-ver".into(),
            V1.into(),
        ]);
        assert_eq!(code, 1, "CLI must fail closed on mismatched ctx-pack dir");
        assert!(!wrong_pack.exists());

        // 음성 2: 대문자·비16자리 ctx_ver 거부
        let upper = V1.to_ascii_uppercase();
        let bad_case = root.join(format!("parse_ctx_v_{upper}"));
        assert!(migrate_ctx_pkl(pkl.to_str().unwrap(), bad_case.to_str().unwrap(), &upper).is_err());
        assert!(migrate_ctx_pkl(
            pkl.to_str().unwrap(),
            root.join("parse_ctx_v_short").to_str().unwrap(),
            "short"
        )
        .is_err());

        // 양성: 정합 디렉터리 parse_ctx_v_<V1> 승격 → manifest.semantic_ver == V1 기록
        let pack = root.join(format!("parse_ctx_v_{V1}"));
        assert_eq!(migrate_ctx_pkl(pkl.to_str().unwrap(), pack.to_str().unwrap(), V1), Ok(1));
        let manifest: Value =
            serde_json::from_slice(&fs::read(pack.join("_manifest.json")).unwrap()).unwrap();
        assert_eq!(manifest["schema"], serde_json::json!(klaw_pack::parse_pack::MANIFEST_SCHEMA));
        assert_eq!(manifest["semantic_ver"], serde_json::json!(V1));
        assert!(klaw_pack::parse_pack::ParsePackStore::new(pack.clone()).get(&sha).is_some());

        // 음성 3: V1 매니페스트·버킷을 V2 디렉터리로 복사해도 V2 의미 버전으로 조회되지 않는다.
        let pack_v2 = root.join(format!("parse_ctx_v_{V2}"));
        fs::create_dir_all(&pack_v2).unwrap();
        for ent in fs::read_dir(&pack).unwrap().flatten() {
            fs::copy(ent.path(), pack_v2.join(ent.file_name())).unwrap();
        }
        let v2_store = klaw_pack::parse_pack::ParsePackStore::new(pack_v2.clone());
        assert!(
            v2_store.get(&sha).is_none(),
            "foreign semantic_ver manifest must never be served under V2 dir"
        );

        // 음성 4(교체): V2 pkl 을 V2 디렉터리에 승격하면 V1 기록을 salvage 하지 않고 교체한다.
        let skel_v2 = sample_ctx_skeleton(&sha, "002", "a2.xml", false);
        let pkl_v2 = root.join("parse_cache_v2.pkl");
        write_ctx_pkl(&pkl_v2, V2, &[(sha.as_str(), skel_v2)]);
        assert_eq!(migrate_ctx_pkl(pkl_v2.to_str().unwrap(), pack_v2.to_str().unwrap(), V2), Ok(1));
        let manifest_v2: Value =
            serde_json::from_slice(&fs::read(pack_v2.join("_manifest.json")).unwrap()).unwrap();
        assert_eq!(manifest_v2["semantic_ver"], serde_json::json!(V2));
        let got_v2 = klaw_pack::parse_pack::ParsePackStore::new(pack_v2.clone())
            .get(&sha)
            .expect("V2 entry must be readable");
        let got_v2_str = String::from_utf8_lossy(&got_v2);
        assert!(got_v2_str.contains("\"id\": \"002\""), "{got_v2_str}");
        assert!(!got_v2_str.contains("\"id\": \"001\""), "old V1 record must not be salvaged: {got_v2_str}");
        let _ = fs::remove_dir_all(&root);
    }

    fn leftover_manifest_temps(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .filter_map(|e| {
                let e = e.ok()?;
                let n = e.file_name().to_string_lossy().into_owned();
                n.starts_with("._manifest.jsonl.tmp-").then_some(n)
            })
            .collect();
        v.sort();
        v
    }

    #[test]
    fn inv10_migrate_cache_rejects_non_prefix_shard_files_and_preserves_manifests() {
        let root = std::env::temp_dir().join(format!("klaw_migrate_prefix1158_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("sem")).unwrap();
        fs::create_dir_all(root.join("shards")).unwrap();
        let root_s = root.to_string_lossy().into_owned();
        fs::write(root.join("sem/001.jsonl"), "{\"_meta\":true}\n{\"a\":1}\n").unwrap();
        fs::write(root.join("shards/norm-0.jsonl"), "{\"n\":1}\n").unwrap();
        fs::write(root.join("sem/_manifest.jsonl"), "OLD_SEM\n").unwrap();
        fs::write(root.join("shards/_manifest.jsonl"), "OLD_SHARDS\n").unwrap();

        for bad in ["norms.jsonl", ".hidden.jsonl"] {
            let p = root.join("shards").join(bad);
            fs::write(&p, "{\"x\":1}\n").unwrap();
            assert_eq!(
                run(&["--build".into(), root_s.clone()]),
                1,
                "접두사 밖 샤드 {bad} 는 명시 실패해야 한다"
            );
            assert_eq!(
                fs::read_to_string(root.join("sem/_manifest.jsonl")).unwrap(),
                "OLD_SEM\n",
                "접두사 거부 시 기존 sem 매니페스트를 보존해야 한다"
            );
            assert_eq!(
                fs::read_to_string(root.join("shards/_manifest.jsonl")).unwrap(),
                "OLD_SHARDS\n",
                "접두사 거부 시 기존 shards 매니페스트를 보존해야 한다"
            );
            assert!(leftover_manifest_temps(&root.join("sem")).is_empty());
            assert!(leftover_manifest_temps(&root.join("shards")).is_empty());
            fs::remove_file(&p).unwrap();
        }

        // 양성 대조: 거부 파일을 치우면 같은 입력이 성공한다.
        assert_eq!(run(&["--build".into(), root_s]), 0);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn inv10_migrate_cache_shards_merkle_root_and_footer_match_schema() {
        fn sha_of(s: &str) -> String {
            let mut h = Sha256::new();
            h.update(s.as_bytes());
            sha256_hex(&h.finalize())
        }
        let root = std::env::temp_dir().join(format!("klaw_migrate_shards1158_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("sem")).unwrap();
        fs::create_dir_all(root.join("shards")).unwrap();
        fs::write(root.join("sem/001.jsonl"), "{\"_meta\":true}\n{\"a\":1}\n").unwrap();
        let s1 = "{\"n\":1}\n{\"n\":2}\n";
        let s2 = "{\"q\":1}\n";
        fs::write(root.join("shards/norm-0.jsonl"), s1).unwrap();
        fs::write(root.join("shards/qty-1.jsonl"), s2).unwrap();

        assert_eq!(run(&["--build".into(), root.to_string_lossy().into_owned()]), 0);
        let raw = fs::read_to_string(root.join("shards/_manifest.jsonl")).unwrap();
        let lines: Vec<Value> = raw.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0]["shard_file"], "norm-0.jsonl");
        assert_eq!(lines[0]["sha256"], sha_of(s1));
        assert_eq!(lines[0]["rows"], 2);
        assert_eq!(lines[0]["byte_len"], s1.len() as u64);
        assert_eq!(lines[1]["shard_file"], "qty-1.jsonl");
        assert_eq!(lines[1]["sha256"], sha_of(s2));
        assert_eq!(lines[1]["rows"], 1);
        assert_eq!(lines[1]["byte_len"], s2.len() as u64);
        assert_eq!(lines[2]["count"], 2);
        assert_eq!(lines[2]["total_rows"], 3);
        assert_eq!(lines[2]["total_bytes"], (s1.len() + s2.len()) as u64);

        let mut expected = Sha256::new();
        expected.update(b"klaw-shards-manifest-v1\n");
        expected.update(format!("norm-0.jsonl\t{}\t2\t{}\n", sha_of(s1), s1.len()).as_bytes());
        expected.update(format!("qty-1.jsonl\t{}\t1\t{}\n", sha_of(s2), s2.len()).as_bytes());
        assert_eq!(
            lines[2]["_merkle_root"].as_str().unwrap(),
            sha256_hex(&expected.finalize()),
            "shards 머클 루트는 도메인 문자열과 파일명 키 산식으로 계산돼야 한다"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn inv07_migrate_cache_backup_read_error_closes_before_rename() {
        use std::os::unix::fs::symlink;
        let root = std::env::temp_dir().join(format!("klaw_migrate_bkerr1158_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("sem")).unwrap();
        fs::create_dir_all(root.join("shards")).unwrap();
        fs::write(root.join("sem/001.jsonl"), "{\"_meta\":true}\n{\"a\":1}\n").unwrap();
        fs::write(root.join("shards/norm-0.jsonl"), "{\"n\":1}\n").unwrap();
        // 기존 매니페스트가 자기 자신을 가리켜 읽기가 NotFound 가 아닌 오류(ELOOP)로 실패하게 한다.
        symlink("_manifest.jsonl", root.join("sem/_manifest.jsonl")).unwrap();
        // shards rename 이 실패하도록 대상을 비어 있지 않은 디렉터리로 둔다.
        fs::create_dir(root.join("shards/_manifest.jsonl")).unwrap();
        fs::write(root.join("shards/_manifest.jsonl/keep"), "x").unwrap();

        let code = run(&["--build".into(), root.to_string_lossy().into_owned()]);
        assert_eq!(code, 1, "백업 읽기 실패는 사전 오류로 닫아야 한다");
        let md = fs::symlink_metadata(root.join("sem/_manifest.jsonl")).unwrap();
        assert!(
            md.file_type().is_symlink(),
            "백업 읽기 실패 시 sem rename 을 수행하면 안 된다"
        );
        assert_eq!(
            fs::read_link(root.join("sem/_manifest.jsonl")).unwrap(),
            PathBuf::from("_manifest.jsonl")
        );
        assert!(leftover_manifest_temps(&root.join("sem")).is_empty());
        assert!(leftover_manifest_temps(&root.join("shards")).is_empty());
        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn inv07_migrate_cache_nonfile_shards_manifest_dest_closes_before_rename() {
        let root = std::env::temp_dir().join(format!("klaw_migrate_rb1158_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("sem")).unwrap();
        fs::create_dir_all(root.join("shards")).unwrap();
        fs::write(root.join("sem/001.jsonl"), "{\"_meta\":true}\n{\"a\":1}\n").unwrap();
        fs::write(root.join("shards/norm-0.jsonl"), "{\"n\":1}\n").unwrap();
        fs::write(root.join("sem/_manifest.jsonl"), "OLD_SEM_MANIFEST\n").unwrap();
        // shards 매니페스트 자리가 일반 파일이 아니면(비어 있지 않은 디렉터리) rename 전 사전 오류로 닫는다.
        fs::create_dir(root.join("shards/_manifest.jsonl")).unwrap();
        fs::write(root.join("shards/_manifest.jsonl/keep"), "x").unwrap();

        let code = run(&["--build".into(), root.to_string_lossy().into_owned()]);
        assert_eq!(code, 1);
        assert_eq!(
            fs::read_to_string(root.join("sem/_manifest.jsonl")).unwrap(),
            "OLD_SEM_MANIFEST\n",
            "shards 대상 사전 오류 시 sem rename 전에 닫아 기존 매니페스트가 그대로 남아야 한다"
        );
        assert!(
            fs::symlink_metadata(root.join("sem/_manifest.jsonl"))
                .unwrap()
                .file_type()
                .is_file()
        );
        assert!(root.join("shards/_manifest.jsonl").is_dir());
        assert!(leftover_manifest_temps(&root.join("sem")).is_empty());
        assert!(leftover_manifest_temps(&root.join("shards")).is_empty());
        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn inv07_migrate_cache_rollback_helper_restores_previous_sem_manifest_atomically() {
        let root =
            std::env::temp_dir().join(format!("klaw_migrate_rbhelper1158_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let sem_dir = root.join("sem");
        fs::create_dir_all(&sem_dir).unwrap();
        let sem_dst = sem_dir.join("_manifest.jsonl");
        // sem rename 이 끝난 직후 상태를 만든 뒤 롤백 헬퍼를 직접 호출한다.
        fs::write(&sem_dst, "NEW_SEM_MANIFEST\n").unwrap();
        assert!(rollback_sem_manifest(&sem_dst, Some(b"OLD_SEM_MANIFEST\n")).is_ok());
        assert_eq!(fs::read_to_string(&sem_dst).unwrap(), "OLD_SEM_MANIFEST\n");
        assert!(fs::symlink_metadata(&sem_dst)
            .unwrap()
            .file_type()
            .is_file());
        assert!(leftover_manifest_temps(&sem_dir).is_empty());

        // 이전 매니페스트가 없던 경우엔 새로 쓴 매니페스트를 지운다(삭제 후 NotFound 도 성공).
        assert!(rollback_sem_manifest(&sem_dst, None).is_ok());
        assert!(!sem_dst.exists());
        assert!(rollback_sem_manifest(&sem_dst, None).is_ok());
        assert!(leftover_manifest_temps(&sem_dir).is_empty());
        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn inv07_migrate_cache_broken_sem_manifest_symlink_closes_before_rename() {
        use std::os::unix::fs::symlink;
        let root = std::env::temp_dir().join(format!(
            "klaw_migrate_brokenlink1158_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("sem")).unwrap();
        fs::create_dir_all(root.join("shards")).unwrap();
        fs::write(root.join("sem/001.jsonl"), "{\"_meta\":true}\n{\"a\":1}\n").unwrap();
        fs::write(root.join("shards/norm-0.jsonl"), "{\"n\":1}\n").unwrap();
        // 깨진 심볼릭 링크를 "기존 매니페스트 없음"으로 오분류하면 rename 이 링크를 지운다 (BLK-2 반례 1).
        symlink("nonexistent_target", root.join("sem/_manifest.jsonl")).unwrap();

        let code = run(&["--build".into(), root.to_string_lossy().into_owned()]);
        assert_eq!(
            code, 1,
            "깨진 심볼릭 링크 매니페스트는 사전 오류로 닫아야 한다"
        );
        let md = fs::symlink_metadata(root.join("sem/_manifest.jsonl")).unwrap();
        assert!(
            md.file_type().is_symlink(),
            "롤백/rename 이 기존 심볼릭 링크를 지우면 안 된다"
        );
        assert_eq!(
            fs::read_link(root.join("sem/_manifest.jsonl")).unwrap(),
            PathBuf::from("nonexistent_target")
        );
        assert!(!root.join("shards/_manifest.jsonl").exists());
        assert!(leftover_manifest_temps(&root.join("sem")).is_empty());
        assert!(leftover_manifest_temps(&root.join("shards")).is_empty());

        // 양성 대조: 링크를 치우면 같은 입력이 정상 완료된다.
        fs::remove_file(root.join("sem/_manifest.jsonl")).unwrap();
        assert_eq!(
            run(&["--build".into(), root.to_string_lossy().into_owned()]),
            0
        );
        assert!(root.join("sem/_manifest.jsonl").is_file());
        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn inv07_migrate_cache_valid_sem_manifest_symlink_closes_before_rename() {
        use std::os::unix::fs::symlink;
        let root =
            std::env::temp_dir().join(format!("klaw_migrate_validlink1158_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("sem")).unwrap();
        fs::create_dir_all(root.join("shards")).unwrap();
        fs::write(root.join("sem/001.jsonl"), "{\"_meta\":true}\n{\"a\":1}\n").unwrap();
        fs::write(root.join("shards/norm-0.jsonl"), "{\"n\":1}\n").unwrap();
        fs::write(root.join("outside.txt"), "OUTSIDE\n").unwrap();
        // 유효 심볼릭 링크를 일반 파일로 치환하면 링크 구조가 소실된다 (BLK-2 반례 2).
        symlink("../outside.txt", root.join("sem/_manifest.jsonl")).unwrap();

        let code = run(&["--build".into(), root.to_string_lossy().into_owned()]);
        assert_eq!(code, 1, "심볼릭 링크 매니페스트는 사전 오류로 닫아야 한다");
        let md = fs::symlink_metadata(root.join("sem/_manifest.jsonl")).unwrap();
        assert!(
            md.file_type().is_symlink(),
            "유효 링크를 일반 파일로 바꾸면 안 된다"
        );
        assert_eq!(
            fs::read_link(root.join("sem/_manifest.jsonl")).unwrap(),
            PathBuf::from("../outside.txt")
        );
        assert_eq!(
            fs::read_to_string(root.join("outside.txt")).unwrap(),
            "OUTSIDE\n"
        );
        assert!(!root.join("shards/_manifest.jsonl").exists());
        assert!(leftover_manifest_temps(&root.join("sem")).is_empty());
        assert!(leftover_manifest_temps(&root.join("shards")).is_empty());
        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn inv07_migrate_cache_symlink_shards_manifest_closes_before_rename() {
        use std::os::unix::fs::symlink;
        let root =
            std::env::temp_dir().join(format!("klaw_migrate_shlink1158_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("sem")).unwrap();
        fs::create_dir_all(root.join("shards")).unwrap();
        fs::write(root.join("sem/001.jsonl"), "{\"_meta\":true}\n{\"a\":1}\n").unwrap();
        fs::write(root.join("shards/norm-0.jsonl"), "{\"n\":1}\n").unwrap();
        fs::write(root.join("sem/_manifest.jsonl"), "OLD_SEM_MANIFEST\n").unwrap();
        fs::write(root.join("outside.txt"), "OUTSIDE\n").unwrap();
        symlink("../outside.txt", root.join("shards/_manifest.jsonl")).unwrap();

        let code = run(&["--build".into(), root.to_string_lossy().into_owned()]);
        assert_eq!(
            code, 1,
            "shards 매니페스트 자리가 심볼릭 링크면 사전 오류로 닫아야 한다"
        );
        assert_eq!(
            fs::read_to_string(root.join("sem/_manifest.jsonl")).unwrap(),
            "OLD_SEM_MANIFEST\n",
            "사전 오류 시 sem 매니페스트는 그대로여야 한다"
        );
        let md = fs::symlink_metadata(root.join("shards/_manifest.jsonl")).unwrap();
        assert!(
            md.file_type().is_symlink(),
            "shards 의 기존 심볼릭 링크를 덮어쓰면 안 된다"
        );
        assert_eq!(
            fs::read_link(root.join("shards/_manifest.jsonl")).unwrap(),
            PathBuf::from("../outside.txt")
        );
        assert_eq!(
            fs::read_to_string(root.join("outside.txt")).unwrap(),
            "OUTSIDE\n"
        );
        assert!(leftover_manifest_temps(&root.join("sem")).is_empty());
        assert!(leftover_manifest_temps(&root.join("shards")).is_empty());
        let _ = fs::remove_dir_all(&root);
    }
}

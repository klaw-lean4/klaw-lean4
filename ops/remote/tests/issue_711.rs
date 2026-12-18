//! #711 재현·회귀 시험: `ops/remote` 입력 고정·결과 패키징 경계.
//!
//! 각 시험은 이슈 본문의 재현 입력을 그대로 옮겨, 고치기 전 코드에서 실패하는 것을 먼저 확인했다.
//! - 1: 매니페스트 침묵 제외(중첩 마커·빈 디렉터리·특수 파일)와 심볼릭 링크 추종
//! - 2: 역슬래시·비UTF-8 이름 충돌
//! - 3: 심볼릭 링크 순환 유령 복사
//! - 4: 동기화 성공 판정이 잔류물·링크 절삭을 보지 못함
//! - 5: `pack` 상한 불일치와 실행 비트·빈 디렉터리 소실
//! - 6: `verify` 통과 아카이브의 중복·파일/디렉터리 충돌
//! - 7: `unpack` 이 대상 안 기존 링크를 따라 밖으로 씀
//! - 8: `toolchain` 여분 인자 침묵 무시와 `verify` 무상한 읽기

use flate2::Compression;
use flate2::write::GzEncoder;
use klaw_remote::cas::{
    MAX_ARCHIVE_ENTRIES, pack_result_dir, sha256_hex, unpack_result_bytes, verify_archive_bytes,
};
use klaw_remote::pinning::{SYNCING_MARKER, is_syncing, snapshot_manifest, sync_snapshot};
use std::ffi::OsStr;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static TMP_SEQ: AtomicU64 = AtomicU64::new(1);

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let id = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let p = std::env::temp_dir().join(format!("klaw_711_{tag}_{}_{id}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        Self(p)
    }
    fn path(&self) -> &PathBuf {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// 손으로 만든 tar.gz. `None` 은 디렉터리 항목이다.
fn tar_gz(entries: &[(&str, Option<&[u8]>)]) -> Vec<u8> {
    let mut raw = Vec::new();
    {
        let gz = GzEncoder::new(&mut raw, Compression::default());
        let mut tar = tar::Builder::new(gz);
        for (path, data) in entries {
            let mut header = tar::Header::new_gnu();
            header.set_mtime(0);
            header.set_uid(0);
            header.set_gid(0);
            match data {
                Some(bytes) => {
                    header.set_size(bytes.len() as u64);
                    header.set_mode(0o644);
                    header.set_entry_type(tar::EntryType::Regular);
                    header.set_cksum();
                    tar.append_data(&mut header, path, std::io::Cursor::new(*bytes)).unwrap();
                }
                None => {
                    header.set_size(0);
                    header.set_mode(0o755);
                    header.set_entry_type(tar::EntryType::Directory);
                    header.set_cksum();
                    tar.append_data(&mut header, path, std::io::empty()).unwrap();
                }
            }
        }
        tar.into_inner().unwrap().finish().unwrap();
    }
    raw
}

/// 실패 사유를 돌려주되, 성공한 값(매니페스트·아카이브 바이트)은 로그에 쏟지 않는다.
fn expect_err<T>(r: Result<T, String>, msg: &str) -> String {
    match r {
        Ok(_) => panic!("{msg}"),
        Err(e) => e,
    }
}

fn mode_of(p: &Path) -> u32 {
    fs::metadata(p).unwrap().permissions().mode() & 0o777
}

fn entry_names(dir: &Path) -> usize {
    fs::read_dir(dir).map(|rd| rd.count()).unwrap_or(0)
}

#[test]
fn test_711_1_manifest_rejects_links_and_irregular_files_and_records_markers_and_empty_dirs() {
    let td = TempDir::new("1");
    let src = td.path().join("snap");
    fs::create_dir_all(src.join("sub")).unwrap();
    fs::create_dir_all(src.join("empty")).unwrap();
    fs::write(src.join("a.txt"), "a").unwrap();
    fs::write(src.join(SYNCING_MARKER), "syncing\n").unwrap();
    fs::write(src.join("sub/.syncing"), "nested").unwrap();
    fs::write(src.join("sub/.sync.lock"), "").unwrap();
    let outside = td.path().join("outside.txt");
    fs::write(&outside, "outside-content").unwrap();
    std::os::unix::fs::symlink(&outside, src.join("link.txt")).unwrap();
    std::os::unix::fs::symlink("nowhere", src.join("broken_link")).unwrap();
    let fifo = src.join("pipe");
    assert!(Command::new("mkfifo").arg(&fifo).status().unwrap().success());

    let err = expect_err(
        snapshot_manifest(&src),
        "심볼릭 링크·FIFO·깨진 링크가 있는 스냅샷은 조용히 빠지지 않고 거부되어야 함 (#711-1)",
    );
    assert!(
        err.contains("link") || err.contains("pipe") || err.contains("unsupported"),
        "거부 사유에 문제 항목이 드러나야 함: {err}"
    );

    // 링크·특수 파일을 걷어 내면 중첩 마커는 기록되고 루트 마커만 빠지며, 빈 디렉터리는 항목이 된다.
    fs::remove_file(src.join("link.txt")).unwrap();
    fs::remove_file(src.join("broken_link")).unwrap();
    fs::remove_file(&fifo).unwrap();
    let (entries, with_empty) = snapshot_manifest(&src).unwrap();
    let keys: Vec<&str> = entries.keys().map(|s| s.as_str()).collect();
    assert!(keys.contains(&"sub/.syncing"), "중첩 .syncing 이 빠짐: {keys:?}");
    assert!(keys.contains(&"sub/.sync.lock"), "중첩 .sync.lock 이 빠짐: {keys:?}");
    assert!(!keys.contains(&SYNCING_MARKER), "루트 .syncing 은 제외되어야 함: {keys:?}");
    assert!(!keys.contains(&".sync.lock"), "루트 .sync.lock 은 제외되어야 함: {keys:?}");
    assert!(keys.contains(&"empty"), "빈 디렉터리가 항목으로 기록되지 않음: {keys:?}");

    fs::remove_dir(src.join("empty")).unwrap();
    let (_, without_empty) = snapshot_manifest(&src).unwrap();
    assert_ne!(
        with_empty, without_empty,
        "빈 디렉터리가 있는 트리와 없는 트리의 매니페스트 해시가 같음 (#711-1)"
    );
}

#[test]
fn test_711_2_backslash_and_non_utf8_names_are_rejected() {
    let td = TempDir::new("2");
    let src = td.path().join("snap");
    fs::create_dir_all(src.join("a")).unwrap();
    fs::write(src.join("a/b"), "nested").unwrap();
    fs::write(src.join("a\\b"), "backslash-name").unwrap();

    let err = expect_err(snapshot_manifest(&src), "역슬래시 이름이 `a/b` 로 뭉개지면 안 됨 (#711-2)");
    assert!(err.contains('\\') || err.contains("backslash"), "{err}");
    let perr = expect_err(pack_result_dir(&src), "pack 도 같은 이름을 거부해야 함 (#711-2)");
    assert!(perr.contains('\\') || perr.contains("backslash"), "{perr}");

    let src2 = td.path().join("snap_non_utf8");
    fs::create_dir_all(&src2).unwrap();
    fs::write(src2.join(OsStr::from_bytes(b"bad\xff.txt")), "first").unwrap();
    fs::write(src2.join(OsStr::from_bytes(b"bad\xfe.txt")), "second").unwrap();
    assert!(
        snapshot_manifest(&src2).is_err(),
        "비UTF-8 이름이 대체 문자 하나로 뭉개져 키 하나만 남으면 안 됨 (#711-2)"
    );
    assert!(pack_result_dir(&src2).is_err(), "pack 도 비UTF-8 이름을 거부해야 함 (#711-2)");
}

#[test]
fn test_711_3_symlink_cycle_is_rejected() {
    let td = TempDir::new("3");
    let src = td.path().join("snap");
    fs::create_dir_all(&src).unwrap();
    fs::write(src.join("a.txt"), "a").unwrap();
    std::os::unix::fs::symlink(".", src.join("loop")).unwrap();

    let err = expect_err(
        snapshot_manifest(&src),
        "디렉터리 순환 링크가 유령 복사본으로 전개되면 안 됨 (#711-3)",
    );
    assert!(err.contains("loop") || err.contains("link"), "{err}");
    assert!(pack_result_dir(&src).is_err(), "pack 도 순환 링크를 따라가면 안 됨 (#711-3)");
}

#[test]
fn test_711_4_sync_cleans_residue_creates_empty_dirs_and_never_writes_through_links() {
    let td = TempDir::new("4");
    let src = td.path().join("src");
    let dst = td.path().join("dst");
    fs::create_dir_all(src.join("empty")).unwrap();
    fs::write(src.join("a.txt"), "A").unwrap();
    fs::create_dir_all(dst.join("sub")).unwrap();
    fs::write(dst.join("sub/.syncing"), "stale-marker").unwrap();
    fs::write(dst.join("a.txt"), "A").unwrap();

    // (가) 대상 잔류물이 정리되고 빈 디렉터리도 맞춰진다.
    let (ok, sh, dh) = sync_snapshot(&src, &dst, false);
    assert!(ok, "동기화가 실패로 남음: {sh} / {dh}");
    assert!(dst.join("empty").is_dir(), "빈 디렉터리가 대상에 생기지 않음 (#711-4)");
    assert!(!dst.join("sub/.syncing").exists(), "중첩 잔류 마커가 그대로 남음 (#711-4)");
    assert!(!dst.join("sub").exists(), "잔류물만 있던 디렉터리가 남음 (#711-4)");

    // (나) 대상의 링크를 따라 밖 파일을 덮어쓰지 않고, 대상 안 파일을 교체한다.
    let outside = td.path().join("outside.txt");
    fs::write(&outside, "OUTSIDE").unwrap();
    fs::write(src.join("x.txt"), "new").unwrap();
    std::os::unix::fs::symlink(&outside, dst.join("x.txt")).unwrap();
    let (ok_link, sl, dl) = sync_snapshot(&src, &dst, false);
    assert!(ok_link, "링크 교체 동기화가 실패로 남음: {sl} / {dl}");
    assert_eq!(fs::read_to_string(&outside).unwrap(), "OUTSIDE", "대상 밖 파일이 절삭됨 (#711-4)");
    assert!(
        !fs::symlink_metadata(dst.join("x.txt")).unwrap().file_type().is_symlink(),
        "대상 링크가 그대로 남음 (#711-4)"
    );
    assert_eq!(fs::read_to_string(dst.join("x.txt")).unwrap(), "new");

    // (다) `.syncing` 마커가 링크여도 밖 파일을 절삭하지 않고, 링크 마커도 '동기화 중'으로 본다.
    let marker_target = td.path().join("marker_target.txt");
    fs::write(&marker_target, "keep-me").unwrap();
    let _ = fs::remove_file(dst.join(SYNCING_MARKER));
    std::os::unix::fs::symlink(&marker_target, dst.join(SYNCING_MARKER)).unwrap();
    assert!(is_syncing(&dst), "링크인 `.syncing` 마커를 '동기화 중 아님'으로 보면 안 됨 (#711-4)");
    fs::write(src.join("y.txt"), "Y").unwrap();
    let (ok_marker, sm, dm) = sync_snapshot(&src, &dst, false);
    assert!(ok_marker, "마커 링크 상태의 동기화가 실패로 남음: {sm} / {dm}");
    assert_eq!(fs::read_to_string(&marker_target).unwrap(), "keep-me", "마커 링크 대상이 절삭됨 (#711-4)");
    assert!(!is_syncing(&dst), "동기화가 끝나면 링크 마커도 사라져야 함");

    // (라) 실행 비트가 대상에 보존된다.
    let run = src.join("run.sh");
    fs::write(&run, "#!/bin/sh\necho hi\n").unwrap();
    fs::set_permissions(&run, fs::Permissions::from_mode(0o755)).unwrap();
    let (ok_mode, _, _) = sync_snapshot(&src, &dst, false);
    assert!(ok_mode);
    assert_eq!(mode_of(&dst.join("run.sh")), 0o755, "실행 비트가 사라짐 (#711-4)");
}

#[test]
fn test_711_5_pack_respects_verify_limits_and_keeps_mode_and_empty_dirs() {
    let td = TempDir::new("5");

    // verify 상한(4,096항목)을 넘는 아카이브는 pack 단계에서 거부되어야 한다.
    let many = td.path().join("many");
    fs::create_dir_all(&many).unwrap();
    for i in 0..=(MAX_ARCHIVE_ENTRIES) {
        fs::write(many.join(format!("f{i:04}.txt")), "x").unwrap();
    }
    let err = match pack_result_dir(&many) {
        Ok(_) => panic!("verify 가 거부하는 항목 수의 아카이브를 pack 이 만들면 안 됨 (#711-5)"),
        Err(e) => e,
    };
    assert!(
        err.contains("entry") || err.contains(&MAX_ARCHIVE_ENTRIES.to_string()),
        "{err}"
    );

    // 정상 트리: pack 결과는 자기 verify 를 통과하고, 실행 비트와 빈 디렉터리를 보존한다.
    let out = td.path().join("out");
    fs::create_dir_all(out.join("empty")).unwrap();
    fs::write(out.join("run.sh"), "#!/bin/sh\necho hi\n").unwrap();
    fs::set_permissions(out.join("run.sh"), fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(out.join("data.json"), "{}").unwrap();
    fs::set_permissions(out.join("data.json"), fs::Permissions::from_mode(0o644)).unwrap();
    let (data, sha) = pack_result_dir(&out).unwrap();
    let (verified, reason) = verify_archive_bytes(&data, &sha);
    assert!(verified, "pack 이 만든 아카이브가 자기 verify 를 통과하지 못함: {reason}");

    let dst = td.path().join("unpacked");
    unpack_result_bytes(&data, &dst).unwrap();
    assert!(dst.join("empty").is_dir(), "빈 디렉터리가 사라짐 (#711-5)");
    assert_eq!(mode_of(&dst.join("run.sh")), 0o755, "실행 비트가 사라짐 (#711-5)");
    assert_eq!(mode_of(&dst.join("data.json")), 0o644);
}

#[test]
fn test_711_6_verify_rejects_duplicate_and_file_directory_conflicts() {
    let td = TempDir::new("6");

    let dup = tar_gz(&[("a.txt", Some(b"one")), ("a.txt", Some(b"two"))]);
    let dup_sha = sha256_hex(&dup);
    let (ok, reason) = verify_archive_bytes(&dup, &dup_sha);
    assert!(!ok, "뒤 항목이 앞 항목을 조용히 덮어쓰는 아카이브가 검증을 통과함 (#711-6)");
    assert!(reason.contains("duplicate") || reason.contains("conflict"), "{reason}");

    let dup_dst = td.path().join("dup_dst");
    assert!(unpack_result_bytes(&dup, &dup_dst).is_err(), "중복 항목 아카이브를 풀면 안 됨 (#711-6)");
    assert_eq!(entry_names(&dup_dst), 0, "실패한 풀기가 부분 결과를 남김 (#711-6)");

    let conflict = tar_gz(&[("a", Some(b"file")), ("a/b", Some(b"child"))]);
    let conflict_sha = sha256_hex(&conflict);
    let (ok2, reason2) = verify_archive_bytes(&conflict, &conflict_sha);
    assert!(!ok2, "파일/디렉터리 충돌 아카이브가 검증을 통과함 (#711-6)");
    assert!(reason2.contains("conflict") || reason2.contains("duplicate"), "{reason2}");

    let conflict_dst = td.path().join("conflict_dst");
    assert!(unpack_result_bytes(&conflict, &conflict_dst).is_err());
    assert_eq!(entry_names(&conflict_dst), 0, "실패한 풀기가 부분 결과를 남김 (#711-6)");
}

#[test]
fn test_711_7_unpack_rejects_writes_through_existing_destination_links() {
    let td = TempDir::new("7");
    let outside_dir = td.path().join("outside_dir");
    let outside_file = td.path().join("outside.txt");
    fs::create_dir_all(&outside_dir).unwrap();
    fs::write(&outside_file, "ORIGINAL").unwrap();

    let dst = td.path().join("dst");
    fs::create_dir_all(&dst).unwrap();
    std::os::unix::fs::symlink(&outside_dir, dst.join("sub")).unwrap();
    std::os::unix::fs::symlink(&outside_file, dst.join("x.txt")).unwrap();

    let data = tar_gz(&[("sub/evil.txt", Some(b"evil")), ("x.txt", Some(b"overwritten"))]);
    assert!(
        unpack_result_bytes(&data, &dst).is_err(),
        "대상 안 기존 링크를 따라 밖으로 쓰는 아카이브가 통과함 (#711-7)"
    );
    assert_eq!(entry_names(&outside_dir), 0, "대상 밖 디렉터리에 파일이 생김 (#711-7)");
    assert_eq!(
        fs::read_to_string(&outside_file).unwrap(),
        "ORIGINAL",
        "대상 밖 파일이 절삭·교체됨 (#711-7)"
    );
}

#[test]
fn test_711_8_cli_toolchain_arity_and_verify_size_cap() {
    let td = TempDir::new("8");
    let bin = env!("CARGO_BIN_EXE_klaw-remote");

    let ok = Command::new(bin).arg("toolchain").output().unwrap();
    assert!(ok.status.success(), "인자 없는 toolchain 은 성공해야 함");

    let extra = Command::new(bin).args(["toolchain", "EXTRA", "MORE"]).output().unwrap();
    assert_eq!(
        extra.status.code(),
        Some(2),
        "toolchain 여분 인자가 침묵 무시됨 (사용법 오류 2 여야 함) (#711-8): stdout={}",
        String::from_utf8_lossy(&extra.stdout)
    );
    assert!(String::from_utf8_lossy(&extra.stderr).contains("usage"));

    let big = td.path().join("big.tar.gz");
    let f = fs::File::create(&big).unwrap();
    f.set_len(65 * 1024 * 1024).unwrap();
    drop(f);
    let zero_sha = "0".repeat(64);
    let out = Command::new(bin)
        .args(["verify", big.to_str().unwrap(), &zero_sha])
        .output()
        .unwrap();
    assert!(!out.status.success());
    let msg = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        msg.contains("size limit") || msg.contains("compressed"),
        "압축 크기 상한보다 큰 파일을 읽기 전에 거부해야 함 (#711-8): {msg}"
    );
}

#[test]
fn test_711_4b_rsync_path_anchors_root_markers_and_cleans_nested_residue() {
    // rsync 가 없는 환경에서는 이 경로를 확인할 수 없다. 폴백 경로는 위 시험이 본다.
    let has_rsync = Command::new("rsync")
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    if !has_rsync {
        eprintln!("rsync 없음: rsync 경로 시험을 건너뜀");
        return;
    }

    let td = TempDir::new("4b");
    let src = td.path().join("src");
    let dst = td.path().join("dst");
    fs::create_dir_all(src.join("empty")).unwrap();
    fs::write(src.join("a.txt"), "A").unwrap();
    fs::create_dir_all(dst.join("sub")).unwrap();
    fs::write(dst.join("sub/.syncing"), "stale-marker").unwrap();
    fs::write(dst.join("stale.txt"), "stale").unwrap();

    let (ok, sh, dh) = sync_snapshot(&src, &dst, true);
    assert!(ok, "rsync 경로 동기화가 실패로 남음: {sh} / {dh}");
    assert!(dst.join("empty").is_dir(), "rsync 경로에서 빈 디렉터리가 빠짐 (#711-4)");
    assert!(!dst.join("sub/.syncing").exists(), "중첩 잔류 마커가 남음 (#711-4)");
    assert!(!dst.join("stale.txt").exists(), "대상에만 있는 파일이 남음 (#711-4)");
    assert!(!is_syncing(&dst), "동기화 뒤 표식이 남음");
}

#[test]
fn test_711_6b_verify_rejects_file_after_nested_file_without_explicit_dir() {
    // 명시적 `a/` 디렉터리 항목 없이 파일 `a/b` 뒤에 파일 `a`가 오면 verify 단계에서 거부해야 한다.
    let raw = tar_gz(&[("a/b", Some(b"child")), ("a", Some(b"parent-file"))]);
    let sha = sha256_hex(&raw);
    let (ok, reason) = verify_archive_bytes(&raw, &sha);
    assert!(!ok, "a/b 뒤의 파일 a가 verify를 통과함: {reason}");
    assert!(reason.contains("conflict"), "예상 외 거부 사유: {reason}");

    let td = TempDir::new("6b");
    let dst = td.path().join("out");
    let err = expect_err(unpack_result_bytes(&raw, &dst), "a/b 뒤 파일 a 풀기");
    assert!(err.contains("conflict"), "예상 외 풀기 거부 사유: {err}");
}

#[test]
fn test_890_sync_clears_readonly_and_replaces_links_without_touching_target_mode() {
    let td = TempDir::new("890-readonly");
    let src = td.path().join("src");
    let dst = td.path().join("dst");
    fs::create_dir_all(&src).unwrap();
    fs::create_dir_all(&dst).unwrap();
    fs::write(src.join("x.txt"), "new").unwrap();

    // 읽기 전용 링크 대상: 링크 교체가 대상 권한을 풀면 안 된다 (#890).
    let outside = td.path().join("outside.txt");
    fs::write(&outside, "ORIGINAL").unwrap();
    fs::set_permissions(&outside, fs::Permissions::from_mode(0o444)).unwrap();
    std::os::unix::fs::symlink(&outside, dst.join("x.txt")).unwrap();

    // 읽기 전용 일반 파일: 교체가 성공해야 한다 (#890).
    fs::write(dst.join("ro.txt"), "old").unwrap();
    fs::set_permissions(dst.join("ro.txt"), fs::Permissions::from_mode(0o444)).unwrap();
    fs::write(src.join("ro.txt"), "replaced").unwrap();

    let (ok, sh, dh) = sync_snapshot(&src, &dst, false);
    assert!(ok, "읽기 전용 파일·링크 교체 동기화가 실패로 남음: {sh} / {dh}");
    assert_eq!(fs::read_to_string(&outside).unwrap(), "ORIGINAL", "링크 대상 내용이 바뀜 (#890)");
    assert_eq!(mode_of(&outside), 0o444, "링크 대상 권한이 풀림 (#890)");
    assert_eq!(fs::read_to_string(dst.join("x.txt")).unwrap(), "new");
    assert_eq!(mode_of(&dst.join("x.txt")), mode_of(&src.join("x.txt")));
    assert_eq!(fs::read_to_string(dst.join("ro.txt")).unwrap(), "replaced");
    assert_eq!(mode_of(&dst.join("ro.txt")), mode_of(&src.join("ro.txt")));
}

#[test]
fn test_890_sync_replaces_symlinked_lock_without_touching_target() {
    let td = TempDir::new("890-lock");
    let src = td.path().join("src");
    let dst = td.path().join("dst");
    fs::create_dir_all(&src).unwrap();
    fs::create_dir_all(&dst).unwrap();
    fs::write(src.join("a.txt"), "A").unwrap();
    let outside = td.path().join("lock_target.txt");
    fs::write(&outside, "LOCKTARGET").unwrap();
    let lock_path = dst.join(".sync.lock");
    std::os::unix::fs::symlink(&outside, &lock_path).unwrap();

    let (ok, sh, dh) = sync_snapshot(&src, &dst, false);
    assert!(ok, "잠금 파일이 링크인 상태의 동기화가 실패로 남음: {sh} / {dh}");
    assert_eq!(fs::read_to_string(&outside).unwrap(), "LOCKTARGET", "잠금 링크 대상이 바뀜 (#890)");
    assert!(
        !fs::symlink_metadata(&lock_path).unwrap().file_type().is_symlink(),
        "잠금 자리 링크가 일반 잠금 파일로 교체되어야 함 (#890)"
    );
}

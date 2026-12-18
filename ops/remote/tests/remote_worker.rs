//! 원격 빌드 워커 전체 장애 시나리오 시험 (#281: #276, #277, #278, #279, #280).

use klaw_remote::cas::{
    ArchiveCompression, ContentStore, MAX_ARCHIVE_COMPRESSED_BYTES, ResultBuffer, detect_archive_compression,
    pack_result_dir, pack_result_dir_with_compression, sha256_hex, unpack_result_bytes,
    unpack_result_bytes_with_limits, verify_archive_bytes, verify_archive_bytes_with_limits,
};
use klaw_remote::coordinator::{Coordinator, JobSpec, WorkerInfo, WorkerSummaryRow};
use klaw_remote::dispatch::{dispatch_sem_shards, reconcile_late_shard_result};
use klaw_remote::pinning::{
    InputPin, SYNCING_MARKER, is_syncing, snapshot_manifest, sync_snapshot, toolchain_hash, verify_pin,
    write_manifest_file,
};
use klaw_remote::worker::{AdmissionPolicy, RemoteWorker};
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

static TMP_SEQ: AtomicU64 = AtomicU64::new(1);

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let id = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let p = std::env::temp_dir().join(format!("klaw_remote_{tag}_{}_{id}", std::process::id()));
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

#[test]
fn test_279_pinning_and_sync() {
    let td = TempDir::new("279");
    let src = td.path().join("src_snap");
    let dst = td.path().join("dst_snap");
    fs::create_dir_all(src.join("law")).unwrap();
    fs::write(src.join("law/a.xml"), "<law>A</law>").unwrap();
    fs::write(src.join("law/b.xml"), "<law>B</law>").unwrap();

    let (ok, sh, dh) = sync_snapshot(&src, &dst, false);
    assert!(ok && sh == dh && !is_syncing(&dst));

    let tc = toolchain_hash(None);
    let job_pin = InputPin::new("p00", "abc111", &sh, &tc);

    let (ok_c, diffs_c) = verify_pin(&InputPin::new("p00", "old000", &dh, &tc), &job_pin);
    assert!(!ok_c && diffs_c == vec!["commit"]);
    let (ok_c2, _) = verify_pin(&InputPin::new("p00", "abc111", &dh, &tc), &job_pin);
    assert!(ok_c2);
    let (ok_empty_s, diffs_empty_s) = verify_pin(&InputPin::new("", "abc111", &dh, &tc), &job_pin);
    assert!(!ok_empty_s && diffs_empty_s == vec!["shard_id"]);

    fs::write(src.join("law/c.xml"), "<law>C</law>").unwrap();
    fs::write(dst.join(SYNCING_MARKER), "syncing").unwrap();
    assert!(is_syncing(&dst));
    let (_, sh2) = snapshot_manifest(&src).unwrap();
    let (_, dh_old) = snapshot_manifest(&dst).unwrap();
    assert_ne!(sh2, dh_old);
    let (ok_s, dh2_s, dh2_d) = sync_snapshot(&src, &dst, false);
    assert!(ok_s && dh2_s == dh2_d && dh2_d == sh2 && !is_syncing(&dst));

    let (ok_t, diffs_t) = verify_pin(&InputPin::new("p00", "abc111", &sh, "diff_tc"), &job_pin);
    assert!(!ok_t && diffs_t == vec!["toolchain_hash"]);
}

#[test]
fn test_276_lease_heartbeat_requeue_and_restart() {
    let td = TempDir::new("276");
    let pin = InputPin::new("p00", "c1", "s1", "t1");
    let coord = Coordinator::new(td.path().join("coord"), 300.0, 300.0).unwrap();
    coord
        .enqueue_job(
            "j1",
            "p00",
            pin.clone(),
            JobSpec { req_cpu: 2.0, req_mem_mb: 2048, ..Default::default() },
            Some(1000.0),
        )
        .unwrap();

    let r1 = coord.request_lease("worker-a", &pin, 4.0, 4096, false, 0, Some(1000.0)).unwrap();
    assert!(r1.ok);
    let tok = r1.lease.unwrap().token;
    let hb = coord.heartbeat("j1", &tok, 0, Some(1060.0)).unwrap();
    assert!(hb.ok && hb.expires_at == Some(1360.0));

    let coord2 = Coordinator::new(td.path().join("coord"), 300.0, 300.0).unwrap();
    let hb2 = coord2.heartbeat("j1", &tok, 0, Some(1120.0)).unwrap();
    assert!(hb2.ok && hb2.expires_at == Some(1420.0));

    let r2 = coord2.request_lease("worker-b", &pin, 4.0, 4096, false, 0, Some(1421.0)).unwrap();
    assert!(r2.ok && r2.lease.unwrap().worker == "worker-b");
    assert_eq!(coord2.get_job("j1").unwrap().unwrap().attempts, 2);

    let snap_d = td.path().join("snap");
    fs::create_dir_all(&snap_d).unwrap();
    let w = RemoteWorker::new(
        "worker-lowdisk",
        4.0,
        4096,
        false,
        &snap_d,
        td.path().join("buf"),
        pin,
        AdmissionPolicy { min_disk_gb: 20.0, ..Default::default() },
    )
    .unwrap();
    let res = w
        .step(Some(&coord2), |_, _| Ok(()), &td.path().join("work"), 0, 0.0, Some(5.0), Some(1425.0), true)
        .unwrap();
    assert_eq!(res.status, "idle");
    assert!(res.reason.unwrap().contains("디스크"));
}

#[test]
fn test_277_cas_resume_buffer_and_determinism() {
    let td = TempDir::new("277");
    let store = ContentStore::new(td.path().join("cas")).unwrap();
    let out_a = td.path().join("out_a");
    fs::create_dir_all(&out_a).unwrap();
    fs::write(out_a.join("sem.jsonl"), "{\"ok\": true}\n").unwrap();
    let (data_a, sha_a) = pack_result_dir(&out_a).unwrap();

    let unp = td.path().join("unpacked");
    unpack_result_bytes(&data_a, &unp).unwrap();
    assert_eq!(fs::read_to_string(unp.join("sem.jsonl")).unwrap(), "{\"ok\": true}\n");

    let mid = data_a.len() / 2;
    assert_eq!(store.append_chunk("up1", 0, &data_a[..mid]).unwrap(), mid as u64);
    assert_eq!(store.upload_offset("up1"), mid as u64);
    assert_eq!(store.append_chunk("up1", mid as u64, &data_a[mid..]).unwrap(), data_a.len() as u64);
    let fin = store.finalize_upload("up1", "p00", &sha_a, "worker-a");
    assert!(fin.ok && fin.status == "stored" && store.has_blob(&sha_a));

    // 완료된 upload_id 에 늦은 청크가 오면 오류이고 빈 .part 가 남지 않는다.
    assert!(store.append_chunk("up1", data_a.len() as u64, b"late").is_err());
    assert_eq!(store.upload_offset("up1"), 0);
    let parts: Vec<_> = fs::read_dir(td.path().join("cas/uploads")).unwrap().flatten().collect();
    assert!(parts.is_empty(), "late chunk left part files: {parts:?}");

    let dup = store.put_result("p00", &data_a, &sha_a, "worker-b");
    assert!(dup.ok && dup.status == "deduplicated" && dup.shas.len() == 1);

    let out_b = td.path().join("out_b");
    fs::create_dir_all(&out_b).unwrap();
    fs::write(out_b.join("sem.jsonl"), "{\"ok\": false}\n").unwrap();
    let (data_b, sha_b) = pack_result_dir(&out_b).unwrap();
    let bad = store.put_result("p00", &data_b, &sha_b, "worker-c");
    assert!(!bad.ok && bad.status == "determinism_failed");
    assert!(store.has_blob(&sha_a) && store.has_blob(&sha_b));
    assert_eq!(store.shard_record("p00").unwrap().status, "determinism_failed");

    let corrupt = b"not-a-valid-gzip-tar";
    let corrupt_sha = sha256_hex(corrupt);
    let rej = store.put_result("p01", corrupt, &corrupt_sha, "worker-d");
    assert!(!rej.ok && rej.status == "rejected");
    assert!(rej.reason.unwrap().contains("corrupt archive"));
    assert!(fs::read_to_string(&store.audit).unwrap().contains("reject"));

    let buf = ResultBuffer::new(td.path().join("buf")).unwrap();
    let pin = InputPin::new("p02", "c1", "s1", "t1");
    let coord = Coordinator::new(td.path().join("coord"), 300.0, 300.0).unwrap();
    coord.enqueue_job("j2", "p02", pin.clone(), JobSpec::default(), Some(1000.0)).unwrap();
    let lease_j2 = coord
        .request_lease("worker-a", &pin, 4.0, 4096, false, 0, Some(1000.0))
        .unwrap()
        .lease
        .unwrap();
    buf.enqueue("j2", "p02", &lease_j2.token, pin, &data_a, &sha_a).unwrap();
    assert_eq!(buf.count(), 1);

    let (sent0, rem0) = buf.flush(|_, _| Err("offline".into()));
    assert_eq!((sent0, rem0), (0, 1));

    let (sent1, rem1) = buf.flush(|rec, b| {
        coord.submit_result(&rec.job_id, "worker-a", &rec.token, &rec.pin, b, &rec.sha256, Some(1010.0))
    });
    assert_eq!((sent1, rem1), (1, 0));
    assert_eq!(coord.get_job("j2").unwrap().unwrap().state, "done");
}

#[test]
fn test_278_shard_dispatch_and_deadline() {
    let td = TempDir::new("278");
    let shards = vec![("p00", "A"), ("p01", "B")];
    let run_local = |sh: &(&str, &str)| -> String {
        let d = td.path().join("local").join(sh.0);
        fs::create_dir_all(&d).unwrap();
        fs::write(d.join("sem.jsonl"), format!("{{\"shard\":\"{}\",\"v\":\"{}\"}}\n", sh.0, sh.1)).unwrap();
        pack_result_dir(&d).unwrap().1
    };

    let base = dispatch_sem_shards(
        &shards,
        |s| s.0,
        run_local,
        None::<fn(&str) -> Option<(Vec<u8>, String)>>,
        60.0,
        2.0,
        0.05,
        || 0.0,
        |_| {},
    );
    assert_eq!(base["p00"].source, "local");
    assert_eq!(base["p01"].source, "local");

    let t_now = std::cell::Cell::new(0.0_f64);
    let mut remote_ready = HashMap::new();
    let p00_packed = pack_result_dir(&td.path().join("local/p00")).unwrap();
    remote_ready.insert("p00".to_string(), p00_packed);

    let mut got = dispatch_sem_shards(
        &shards,
        |s| s.0,
        run_local,
        Some(|sid: &str| remote_ready.get(sid).cloned()),
        1.0,
        2.0,
        0.5,
        || t_now.get(),
        |dt| t_now.set(t_now.get() + dt),
    );
    assert_eq!(got["p00"].source, "remote");
    assert_eq!(got["p00"].sha256, base["p00"].sha256);
    assert_eq!(got["p01"].source, "local_fallback");
    assert_eq!(got["p01"].sha256, base["p01"].sha256);

    let r_same = reconcile_late_shard_result(&mut got, "p01", &base["p01"].sha256);
    assert_eq!(r_same.status, "ok");
    assert_eq!(r_same.reconciled.as_deref(), Some("matched"));

    let r_diff = reconcile_late_shard_result(&mut got, "p01", &"0".repeat(64));
    assert_eq!(r_diff.status, "determinism_failed");
    assert_eq!(r_diff.reconciled.as_deref(), Some("mismatch"));
}

#[test]
fn test_280_resource_matching_and_summary() {
    let td = TempDir::new("280");
    let pin = InputPin::new("p00", "c1", "s1", "t1");
    let coord = Coordinator::new(td.path().join("coord"), 300.0, 300.0).unwrap();
    coord
        .enqueue_job(
            "big",
            "p00",
            pin.clone(),
            JobSpec { req_cpu: 4.0, req_mem_mb: 16384, ..Default::default() },
            Some(1000.0),
        )
        .unwrap();
    coord
        .enqueue_job(
            "lean",
            "p00",
            pin.clone(),
            JobSpec { req_cpu: 2.0, req_mem_mb: 4096, coordinator_only: true, ..Default::default() },
            Some(1000.0),
        )
        .unwrap();

    let r_small = coord.request_lease("worker-small", &pin, 4.0, 8192, false, 0, Some(1000.0)).unwrap();
    assert!(!r_small.ok);
    let reasons: HashMap<String, String> = r_small.rejections.into_iter().map(|r| (r.job_id, r.reason)).collect();
    assert_eq!(reasons["big"], "insufficient_resources");
    assert_eq!(reasons["lean"], "coordinator_only");

    let r_big = coord.request_lease("worker-big", &pin, 8.0, 32768, false, 0, Some(1000.0)).unwrap();
    assert!(r_big.ok && r_big.job.unwrap().job_id == "big");

    let sum_on: HashMap<String, _> = coord.worker_summary(Some(1060.0)).unwrap().into_iter().map(|w| (w.alias.clone(), w)).collect();
    assert!(sum_on["worker-big"].online && sum_on["worker-big"].leases == 1);

    let sum_off: HashMap<String, _> = coord.worker_summary(Some(1301.0)).unwrap().into_iter().map(|w| (w.alias.clone(), w)).collect();
    assert!(!sum_off["worker-big"].online && sum_off["worker-big"].leases == 0);
    assert_eq!(coord.get_job("big").unwrap().unwrap().state, "queued");

    let summary_json: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&coord.workers_summary_path).unwrap()).unwrap();
    assert_eq!(summary_json["workers"].as_array().unwrap().len(), 2);
}

#[test]
fn test_433_submit_result_lease_token_state_and_expiry() {
    let td = TempDir::new("433_lease");
    let pin = InputPin::new("", "c1", "s1", "t1");
    let coord = Coordinator::new(td.path().join("coord"), 300.0, 300.0).unwrap();

    let out_a = td.path().join("out_a");
    let out_b = td.path().join("out_b");
    fs::create_dir_all(&out_a).unwrap();
    fs::create_dir_all(&out_b).unwrap();
    fs::write(out_a.join("sem.jsonl"), "{\"v\":1}\n").unwrap();
    fs::write(out_b.join("sem.jsonl"), "{\"v\":2}\n").unwrap();
    let (data_a, sha_a) = pack_result_dir(&out_a).unwrap();
    let (data_b, sha_b) = pack_result_dir(&out_b).unwrap();

    coord.enqueue_job("j1", "p00", pin.clone(), JobSpec::default(), Some(1000.0)).unwrap();
    coord.enqueue_job("j2", "p01", pin.clone(), JobSpec::default(), Some(1000.0)).unwrap();

    // 1) 임대받지 않은 queued 작업에 제출 거부
    let r_unleased = coord
        .submit_result("j1", "worker-x", "forged-token", &pin, &data_a, &sha_a, Some(1001.0))
        .unwrap();
    assert!(!r_unleased.ok && r_unleased.status == "rejected");
    assert_eq!(r_unleased.reason.as_deref(), Some("not_leased"));
    assert_eq!(coord.get_job("j1").unwrap().unwrap().state, "queued");

    // 두 임대를 같은 시각에 발급해도 난수 토큰이 서로 달라야 함
    let l1 = coord
        .request_lease("worker-a", &pin, 4.0, 4096, false, 0, Some(1005.0))
        .unwrap()
        .lease
        .unwrap();
    let l2 = coord
        .request_lease("worker-b", &pin, 4.0, 4096, false, 0, Some(1005.0))
        .unwrap()
        .lease
        .unwrap();
    assert_eq!(l1.token.len(), 48);
    assert_ne!(l1.token, l2.token);

    // 2) 토큰 없는 제출 거부 + 활성 임대 보존
    let r_missing = coord
        .submit_result("j1", "worker-a", "", &pin, &data_a, &sha_a, Some(1010.0))
        .unwrap();
    assert!(!r_missing.ok && r_missing.reason.as_deref() == Some("missing_token"));

    // 3) 다른 워커의 토큰 또는 별칭 불일치 제출 거부 + 원래 워커의 heartbeat 유지
    let r_other_tok = coord
        .submit_result("j1", "worker-b", &l2.token, &pin, &data_b, &sha_b, Some(1015.0))
        .unwrap();
    assert!(!r_other_tok.ok && r_other_tok.reason.as_deref() == Some("invalid_token"));

    let r_wrong_alias = coord
        .submit_result("j1", "worker-b", &l1.token, &pin, &data_b, &sha_b, Some(1016.0))
        .unwrap();
    assert!(!r_wrong_alias.ok && r_wrong_alias.reason.as_deref() == Some("invalid_token"));

    let hb = coord.heartbeat("j1", &l1.token, 0, Some(1050.0)).unwrap();
    assert!(hb.ok && hb.expires_at == Some(1350.0));

    // 정상 임대 워커의 제출 성공
    let r_ok = coord
        .submit_result("j1", "worker-a", &l1.token, &pin, &data_a, &sha_a, Some(1100.0))
        .unwrap();
    assert!(r_ok.ok && r_ok.status == "stored");
    let done_job = coord.get_job("j1").unwrap().unwrap();
    assert_eq!(done_job.state, "done");
    assert_eq!(done_job.result_sha.as_deref(), Some(sha_a.as_str()));

    // 4) 이미 끝난 작업(done)에 다른 해시 제출 시 거부되고 상태가 determinism_failed 로 바뀌지 않음
    let r_after_done = coord
        .submit_result("j1", "worker-a", &l1.token, &pin, &data_b, &sha_b, Some(1110.0))
        .unwrap();
    assert!(!r_after_done.ok && r_after_done.reason.as_deref() == Some("already_finished"));
    let still_done = coord.get_job("j1").unwrap().unwrap();
    assert_eq!(still_done.state, "done");
    assert_eq!(still_done.result_sha.as_deref(), Some(sha_a.as_str()));
    assert_eq!(coord.store.shard_record("p00").unwrap().status, "ok");

    // 5) 만료된 임대의 늦은 제출 거부 및 재큐 확인
    let r_expired = coord
        .submit_result("j2", "worker-b", &l2.token, &pin, &data_a, &sha_a, Some(1305.0))
        .unwrap();
    assert!(!r_expired.ok && r_expired.reason.as_deref() == Some("lease_expired"));
    let requeued = coord.get_job("j2").unwrap().unwrap();
    assert_eq!(requeued.state, "queued");
    assert!(requeued.lease.is_none());

    // 오프라인 버퍼에 만료된 임대 항목이 남아 있어도 flush 시 정리되어 워커가 새 작업을 받을 수 있음
    let snap_d = td.path().join("snap");
    fs::create_dir_all(&snap_d).unwrap();
    let worker = RemoteWorker::new(
        "worker-b",
        4.0,
        4096,
        false,
        &snap_d,
        td.path().join("worker_buf"),
        pin,
        AdmissionPolicy::default(),
    )
    .unwrap();
    worker
        .buffer
        .enqueue("j2", "p01", &l2.token, worker.pin.clone(), &data_a, &sha_a)
        .unwrap();
    assert_eq!(worker.buffer.count(), 1);
    let step = worker
        .step(
            Some(&coord),
            |_, out| {
                fs::write(out.join("sem.jsonl"), "{\"v\":1}\n").map_err(|e| e.to_string())
            },
            &td.path().join("work"),
            12,
            10.0,
            Some(50.0),
            Some(1310.0),
            true,
        )
        .unwrap();
    assert_eq!(step.status, "submitted");
    assert_eq!(worker.buffer.count(), 0);
    assert_eq!(coord.get_job("j2").unwrap().unwrap().state, "done");
}

#[test]
fn test_433_archive_size_and_entry_limits() {
    let td = TempDir::new("433_bomb");
    let big_dir = td.path().join("big");
    fs::create_dir_all(&big_dir).unwrap();
    fs::write(big_dir.join("zeros.bin"), vec![0u8; 2 * 1024 * 1024]).unwrap();
    let (data, sha) = pack_result_dir(&big_dir).unwrap();
    assert!(data.len() < 32 * 1024);

    // 엔트리·전체 풀린 크기 상한 초과 거부
    let (ok_entry, reason_entry) =
        verify_archive_bytes_with_limits(&data, &sha, 512 * 1024, 4 * 1024 * 1024, 16);
    assert!(!ok_entry && reason_entry.contains("exceeds size limit"));

    let (ok_total, reason_total) =
        verify_archive_bytes_with_limits(&data, &sha, 4 * 1024 * 1024, 1024 * 1024, 16);
    assert!(!ok_total && reason_total.contains("exceeds limit"));

    let unpack_dst = td.path().join("unpack_bomb");
    let err = unpack_result_bytes_with_limits(&data, &unpack_dst, 512 * 1024, 4 * 1024 * 1024, 16)
        .unwrap_err();
    assert!(err.contains("exceeds size limit"));
    assert!(!unpack_dst.join("zeros.bin").exists());

    // 심볼릭 링크 엔트리 거부
    let mut raw_sym = Vec::new();
    {
        let gz = flate2::GzBuilder::new()
            .mtime(0)
            .write(&mut raw_sym, flate2::Compression::default());
        let mut tar = tar::Builder::new(gz);
        let mut hdr = tar::Header::new_gnu();
        hdr.set_entry_type(tar::EntryType::Symlink);
        hdr.set_size(0);
        hdr.set_mtime(0);
        hdr.set_mode(0o777);
        tar.append_link(&mut hdr, "escape_link", "/etc/passwd").unwrap();
        let gz = tar.into_inner().unwrap();
        gz.finish().unwrap();
    }
    let sym_sha = sha256_hex(&raw_sym);
    let (ok_sym, reason_sym) = verify_archive_bytes(&raw_sym, &sym_sha);
    assert!(!ok_sym && reason_sym.contains("unsupported archive entry type"));

    // tar EOF 뒤에 대용량 gzip 스트림을 덧붙인 압축 폭탄 거부
    let mut raw_trailing = Vec::new();
    {
        use std::io::Write;
        let mut gz = flate2::GzBuilder::new()
            .mtime(0)
            .write(&mut raw_trailing, flate2::Compression::default());
        {
            let mut tar = tar::Builder::new(&mut gz);
            let payload = b"ok\n";
            let mut hdr = tar::Header::new_gnu();
            hdr.set_entry_type(tar::EntryType::Regular);
            hdr.set_size(payload.len() as u64);
            hdr.set_mtime(0);
            hdr.set_mode(0o644);
            hdr.set_cksum();
            tar.append_data(&mut hdr, "sem.jsonl", &payload[..]).unwrap();
            tar.finish().unwrap();
        }
        gz.write_all(&vec![0u8; 6 * 1024 * 1024]).unwrap();
        gz.finish().unwrap();
    }
    let trailing_sha = sha256_hex(&raw_trailing);
    let (ok_tr, reason_tr) =
        verify_archive_bytes_with_limits(&raw_trailing, &trailing_sha, 65536, 65536, 16);
    assert!(!ok_tr && reason_tr.contains("exceeds limit"));

    // 100자를 넘는 긴 상대 경로(GNULongName 메타데이터 엔트리) 정상 허용 및 복원 확인
    let long_src = td.path().join("long_src");
    let long_rel = format!(
        "shards/{}/{}/sem_records_output.jsonl",
        "segment_alpha_".repeat(5),
        "segment_beta_".repeat(5)
    );
    assert!(long_rel.len() > 120);
    let long_file = long_src.join(&long_rel);
    fs::create_dir_all(long_file.parent().unwrap()).unwrap();
    fs::write(&long_file, "{\"long\":true}\n").unwrap();
    let (long_bytes, long_sha) = pack_result_dir(&long_src).unwrap();
    let (ok_long, reason_long) = verify_archive_bytes(&long_bytes, &long_sha);
    assert!(ok_long, "long path rejected: {reason_long}");
    let long_dst = td.path().join("long_dst");
    unpack_result_bytes(&long_bytes, &long_dst).unwrap();
    assert_eq!(fs::read_to_string(long_dst.join(&long_rel)).unwrap(), "{\"long\":true}\n");

    // 청크 업로드 압축 크기 상한 검증
    let store = ContentStore::new(td.path().join("cas")).unwrap();
    store.append_chunk("up_cap", 0, &[0u8; 16]).unwrap();
    let fake_len_err = {
        let part = td.path().join("cas/uploads");
        let part_file = fs::read_dir(&part).unwrap().next().unwrap().unwrap().path();
        let f = fs::OpenOptions::new().write(true).open(&part_file).unwrap();
        f.set_len(MAX_ARCHIVE_COMPRESSED_BYTES).unwrap();
        store.append_chunk("up_cap", MAX_ARCHIVE_COMPRESSED_BYTES, &[1u8])
    };
    assert!(fake_len_err.unwrap_err().contains("exceeds compressed archive limit"));
}

#[test]
fn test_528_phase5c_deterministic_archive_invariants_and_format_guards() {
    use flate2::read::GzDecoder;
    use std::io::Read;
    use std::time::{Duration, SystemTime};

    let td = TempDir::new("528_5c");
    let dir_a = td.path().join("a");
    let dir_b = td.path().join("b");
    fs::create_dir_all(&dir_a).unwrap();
    fs::create_dir_all(&dir_b).unwrap();

    let files: Vec<(&str, &[u8])> = vec![
        ("b/second.json", b"{\"second\":true}\n"),
        ("a/first.json", b"{\"first\":true}\n"),
        ("z/last.bin", b"\x00\x01\x02binary\n"),
        ("m/mid/nested.json", b"{\"nested\":1}\n"),
    ];

    // dir_a: 역순 생성 + 서로 다른 mtime + 0600 권한
    for (i, (rel, body)) in files.iter().enumerate().rev() {
        let p = dir_a.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, body).unwrap();
        let f = fs::OpenOptions::new().write(true).open(&p).unwrap();
        f.set_times(
            std::fs::FileTimes::new()
                .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(1_000 + i as u64 * 37)),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = fs::metadata(&p).unwrap().permissions();
            perms.set_mode(0o600);
            fs::set_permissions(&p, perms).unwrap();
        }
    }
    // dir_b: 정순 생성 + 다른 mtime + 0640 권한
    for (i, (rel, body)) in files.iter().enumerate() {
        let p = dir_b.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, body).unwrap();
        let f = fs::OpenOptions::new().write(true).open(&p).unwrap();
        f.set_times(
            std::fs::FileTimes::new()
                .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(9_000 + i as u64 * 7)),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = fs::metadata(&p).unwrap().permissions();
            // 실행 비트는 아카이브에 남으므로(#711-5) 여기서는 읽기·쓰기 비트만 다르게 둔다.
            perms.set_mode(0o640);
            fs::set_permissions(&p, perms).unwrap();
        }
    }

    let (data_a, sha_a) = pack_result_dir(&dir_a).unwrap();
    let (data_b, sha_b) = pack_result_dir(&dir_b).unwrap();
    assert_eq!(data_a, data_b, "파일 생성 순서·mtime·읽기/쓰기 권한이 달라도 아카이브 바이트가 같아야 한다");
    assert_eq!(sha_a, sha_b);
    let (data_a2, sha_a2) = pack_result_dir(&dir_a).unwrap();
    assert_eq!(data_a, data_a2);
    assert_eq!(sha_a, sha_a2);

    // tar 헤더 불변식: 경로 정렬 · 고정 mtime/uid/gid/mode · regular 엔트리
    let mut names = Vec::new();
    let mut gz = GzDecoder::new(&data_a[..]);
    let mut tar_bytes = Vec::new();
    gz.read_to_end(&mut tar_bytes).unwrap();
    let mut ar = tar::Archive::new(&tar_bytes[..]);
    for entry in ar.entries().unwrap() {
        let entry = entry.unwrap();
        let path = entry.path().unwrap().into_owned();
        names.push(path.to_string_lossy().replace('\\', "/"));
        let hdr = entry.header();
        assert_eq!(hdr.mtime().unwrap(), 0);
        assert_eq!(hdr.uid().unwrap(), 0);
        assert_eq!(hdr.gid().unwrap(), 0);
        assert_eq!(hdr.mode().unwrap(), 0o644);
        assert_eq!(hdr.entry_type(), tar::EntryType::Regular);
    }
    let mut expected: Vec<String> = files.iter().map(|(rel, _)| rel.to_string()).collect();
    expected.sort();
    assert_eq!(names, expected, "아카이브 엔트리는 상대 경로 사전순 정렬이어야 한다");

    // 매직 바이트 판별: gzip vs zstd(.tar.zst) vs 알 수 없음
    assert_eq!(detect_archive_compression(&data_a), ArchiveCompression::Gzip);
    let zstd_magic = [0x28, 0xb5, 0x2f, 0xfd, 0x00, 0x00, 0x00, 0x00];
    assert_eq!(detect_archive_compression(&zstd_magic), ArchiveCompression::Zstd);
    assert_eq!(detect_archive_compression(&[]), ArchiveCompression::Unknown);
    assert_eq!(detect_archive_compression(b"\x1f"), ArchiveCompression::Unknown);
    assert_eq!(detect_archive_compression(b"not-gzip"), ArchiveCompression::Unknown);

    // zstd 매직은 이중 읽기 전환 전까지 명시적으로 거부 (패닉 없음)
    let zstd_sha = sha256_hex(&zstd_magic);
    let (ok_z, reason_z) = verify_archive_bytes(&zstd_magic, &zstd_sha);
    assert!(!ok_z);
    assert!(reason_z.contains("zstd") && reason_z.contains("지원하지 않"), "{reason_z}");
    let err_z = unpack_result_bytes(&zstd_magic, &td.path().join("zstd_out")).unwrap_err();
    assert!(err_z.contains("zstd"), "{err_z}");

    // 손상·절단 gzip 입력: 대표 절단 지점마다 패닉 없이 false/Err
    let cuts = [0usize, 1, 2, 4, 8, data_a.len() / 2, data_a.len() - 1];
    for cut in cuts {
        let part = &data_a[..cut];
        let part_sha = sha256_hex(part);
        let (ok, _reason) = verify_archive_bytes(part, &part_sha);
        assert!(!ok, "truncated gzip at {cut} must be rejected");
        let dst = td.path().join(format!("trunc_out_{cut}"));
        assert!(unpack_result_bytes(part, &dst).is_err(), "truncated unpack at {cut}");
    }
    // 정상 아카이브 1바이트 변조 + 변조본 sha로도 거부
    let mut flipped = data_a.clone();
    let last = flipped.len() - 1;
    flipped[last] ^= 0xff;
    let flipped_sha = sha256_hex(&flipped);
    let (ok_f, _) = verify_archive_bytes(&flipped, &flipped_sha);
    assert!(!ok_f);

    // Phase 5C 천장 측정용 레벨 파라미터 경로: fast는 기본 경로와 동일, best도 결정적
    let (fast_data, fast_sha) =
        pack_result_dir_with_compression(&dir_a, flate2::Compression::fast()).unwrap();
    let (best_data, best_sha) =
        pack_result_dir_with_compression(&dir_a, flate2::Compression::best()).unwrap();
    assert_eq!(fast_data, data_a);
    assert_eq!(fast_sha, sha_a);
    assert!(best_data.len() <= fast_data.len());
    let (best_data2, best_sha2) =
        pack_result_dir_with_compression(&dir_a, flate2::Compression::best()).unwrap();
    assert_eq!(best_data, best_data2);
    assert_eq!(best_sha, best_sha2);
}

#[test]
fn test_456_gpu_e_offload_busy_vram_gate_1pct_audit_and_deadline_fallback() {
    use klaw_remote::dispatch::{GpuBatchTask, dispatch_gpu_batches};
    use klaw_remote::gpu_batch::{
        DEFAULT_AUDIT_SAMPLE_BPS, GpuBatchKind, GpuWorkerTelemetry, pack_gpu_batch_archive,
        select_audit_indices, unpack_gpu_batch_archive,
    };

    let td = TempDir::new("456_gpu_e");
    let pin = InputPin::new("", "commit_gpu_e", "snap_gpu_e", "tc_gpu_e");
    let coord = Coordinator::new(td.path().join("coord"), 300.0, 300.0).unwrap();

    // 미지원 batch_kind 등록 거부
    let bad_kind = coord.enqueue_job(
        "j_bad",
        "b_bad",
        pin.clone(),
        JobSpec {
            req_gpu: true,
            batch_kind: Some("unknown_gpu_batch".into()),
            ..Default::default()
        },
        Some(1000.0),
    );
    assert!(bad_kind.is_err());

    // 3종 GPU 배치 등록: earley(정상), cyk(원격 변조 주입 -> 감사 차단·로컬 재계산), norm_sat(네트워크 지연 -> 마감 폴백)
    for (jid, bid, kind, vram_mb) in [
        ("j_earley", "b_earley", GpuBatchKind::GpuEarleyBatch, 1536u64),
        ("j_cyk", "b_cyk", GpuBatchKind::GpuCykBatch, 1024u64),
        ("j_sat", "b_sat", GpuBatchKind::GpuNormSatBatch, 2048u64),
    ] {
        coord
            .enqueue_job(
                jid,
                bid,
                pin.clone(),
                JobSpec {
                    req_cpu: 2.0,
                    req_mem_mb: 2048,
                    req_gpu: true,
                    req_vram_mb: vram_mb,
                    batch_kind: Some(kind.as_str().into()),
                    ..Default::default()
                },
                Some(1000.0),
            )
            .unwrap();
    }

    // 1) 공용 GPU 바쁜 슬롯(gpu_busy == true)일 때 임대 거부(양보) 확인
    let r_busy = coord
        .request_lease_with_gpu(
            "worker-rtx",
            &pin,
            8.0,
            16384,
            GpuWorkerTelemetry::busy_gpu(8192),
            0,
            Some(1001.0),
        )
        .unwrap();
    assert!(!r_busy.ok);
    assert!(r_busy.rejections.iter().all(|r| r.reason == "gpu_busy"));

    // 2) GPU 가 유휴여도 가용 VRAM(512MB) < 요구 VRAM(1024~2048MB) 이면 임대 거부 확인
    let r_low_vram = coord
        .request_lease_with_gpu(
            "worker-6g",
            &pin,
            8.0,
            16384,
            GpuWorkerTelemetry::idle_gpu(512),
            0,
            Some(1002.0),
        )
        .unwrap();
    assert!(!r_low_vram.ok);
    assert!(r_low_vram.rejections.iter().all(|r| r.reason == "insufficient_vram"));

    let snap_d = td.path().join("snap");
    fs::create_dir_all(&snap_d).unwrap();
    let gpu_worker = RemoteWorker::new(
        "worker-16g",
        8.0,
        16384,
        true,
        &snap_d,
        td.path().join("wbuf"),
        pin.clone(),
        AdmissionPolicy {
            min_vram_mb: 1024,
            yield_when_gpu_busy: true,
            ..Default::default()
        },
    )
    .unwrap();

    // 워커 에이전트 자체 AdmissionPolicy 도 busy GPU 에서 선점 없이 gpu_yielded 반환
    let yielded = gpu_worker
        .step_gpu_batch(
            Some(&coord),
            GpuWorkerTelemetry::busy_gpu(12288),
            |_, _| unreachable!(),
            12,
            15.0,
            Some(50.0),
            Some(1003.0),
            true,
        )
        .unwrap();
    assert_eq!(yielded.status, "gpu_yielded");

    // 결정적 참조 페이로드 생성기: 항목 i(0..200) 마다 4바이트 리틀 엔디안 (tag ^ i*31)
    let make_expected_payload = |kind: GpuBatchKind, count: usize| -> Vec<u8> {
        let tag: u32 = match kind {
            GpuBatchKind::GpuEarleyBatch => 0xEA11_0000,
            GpuBatchKind::GpuCykBatch => 0xC1C0_0000,
            GpuBatchKind::GpuNormSatBatch => 0x5A70_0000,
        };
        let mut out = Vec::with_capacity(count * 4);
        for i in 0..count {
            let v = tag ^ ((i as u32).wrapping_mul(31));
            out.extend_from_slice(&v.to_le_bytes());
        }
        out
    };

    // 3) 유휴 16GB GPU 워커가 j_cyk 와 j_earley 2건을 처리 (j_cyk 는 의도적으로 모든 항목 비트를 뒤집어 변조 제출, j_sat 은 미처리 지연 상태로 남김)
    for step_t in [1005.0, 1006.0] {
        let out = gpu_worker
            .step_gpu_batch(
                Some(&coord),
                GpuWorkerTelemetry::idle_gpu(12288),
                |job, kind| {
                    let mut bytes = make_expected_payload(kind, 200);
                    if job.shard_id == "b_cyk" {
                        // 원격 계산 오류/변조 주입: 1% 표본 감사가 어떤 인덱스를 뽑더라도 100% 적발됨
                        for b in &mut bytes {
                            *b ^= 0xFF;
                        }
                    }
                    Ok((200, bytes))
                },
                12,
                15.0,
                Some(50.0),
                Some(step_t),
                true,
            )
            .unwrap();
        assert_eq!(out.status, "submitted");
    }

    // 1% 표본 인덱스 개수 확인: 200개 중 정확히 2개(1%), 50개 중 최소 1개
    assert_eq!(select_audit_indices(200, DEFAULT_AUDIT_SAMPLE_BPS, 42).len(), 2);
    assert_eq!(select_audit_indices(50, DEFAULT_AUDIT_SAMPLE_BPS, 42).len(), 1);

    // 아카이브 내부 페이로드 변조 시 unpack_gpu_batch_archive 가 차단하는지 별도 확인
    let (valid_ar, _valid_sha) =
        pack_gpu_batch_archive(GpuBatchKind::GpuEarleyBatch, 2, &[1, 2, 3, 4, 5, 6, 7, 8]).unwrap();
    assert!(unpack_gpu_batch_archive(&valid_ar, &"0".repeat(64)).is_err());

    // 4) 호스트 디스패처: 정상 수용(b_earley) + 1% 감사 적발 및 로컬 재계산(b_cyk) + 마감 초과 로컬 폴백(b_sat)
    let tasks = vec![
        GpuBatchTask {
            batch_id: "b_earley".into(),
            kind: GpuBatchKind::GpuEarleyBatch,
            item_count: 200,
        },
        GpuBatchTask {
            batch_id: "b_cyk".into(),
            kind: GpuBatchKind::GpuCykBatch,
            item_count: 200,
        },
        GpuBatchTask {
            batch_id: "b_sat".into(),
            kind: GpuBatchKind::GpuNormSatBatch,
            item_count: 200,
        },
    ];
    let job_by_batch: HashMap<&str, &str> = HashMap::from([
        ("b_earley", "j_earley"),
        ("b_cyk", "j_cyk"),
        ("b_sat", "j_sat"),
    ]);

    let now_cell = std::cell::Cell::new(1010.0_f64);
    let dispatched = dispatch_gpu_batches(
        &tasks,
        DEFAULT_AUDIT_SAMPLE_BPS,
        Some(0x2026_1215_0456u64),
        |task| make_expected_payload(task.kind, task.item_count),
        Some(|bid: &str| {
            let jid = *job_by_batch.get(bid)?;
            let job = coord.get_job(jid).ok().flatten()?;
            if job.state != "done" {
                return None;
            }
            let sha = job.result_sha?;
            let bytes = coord.store.read_blob(&sha).ok()?;
            Some((bytes, sha))
        }),
        |task, payload, idx| {
            let expected = make_expected_payload(task.kind, task.item_count);
            let s = idx * 4;
            payload.get(s..s + 4) == expected.get(s..s + 4)
        },
        |bid, _reason| {
            if let Some(&jid) = job_by_batch.get(bid) {
                let _ = coord.mark_determinism_failed(jid, Some(1011.0));
            }
        },
        1.0,
        2.0,
        0.5,
        || now_cell.get(),
        |dt| now_cell.set(now_cell.get() + dt),
    );

    // b_earley: 원격 GPU 결과 수용 + 1% 표본(200건 중 2건) 감사 통과
    assert_eq!(dispatched["b_earley"].source, "remote_gpu");
    assert_eq!(dispatched["b_earley"].audited_items, 2);
    assert_eq!(
        dispatched["b_earley"].payload,
        make_expected_payload(GpuBatchKind::GpuEarleyBatch, 200)
    );

    // b_cyk: 1% 표본 감사에서 변조 적발 -> 코디네이터 작업 상태가 determinism_failed 로 격리되고 로컬 재계산으로 정상 복원
    assert_eq!(dispatched["b_cyk"].source, "local_audit_fallback");
    assert!(
        dispatched["b_cyk"]
            .audit_failure_reason
            .as_deref()
            .unwrap_or("")
            .contains("sample_determinism_mismatch")
    );
    assert_eq!(
        dispatched["b_cyk"].payload,
        make_expected_payload(GpuBatchKind::GpuCykBatch, 200)
    );
    assert_eq!(
        coord.get_job("j_cyk").unwrap().unwrap().state,
        "determinism_failed"
    );

    // b_sat: 마감 초과 시 즉시 로컬 폴백 실행
    assert_eq!(dispatched["b_sat"].source, "local_deadline_fallback");
    assert_eq!(
        dispatched["b_sat"].payload,
        make_expected_payload(GpuBatchKind::GpuNormSatBatch, 200)
    );

    // 5) NVIDIA CUDA(nvidia-smi) 및 AMD ROCm(sysfs) 텔레메트리 파서 검증
    let cuda_idle = GpuWorkerTelemetry::parse_nvidia_smi_csv("4, 5812\n", 15).unwrap();
    assert!(cuda_idle.gpu && !cuda_idle.gpu_busy && cuda_idle.vram_free_mb == 5812);
    let cuda_busy = GpuWorkerTelemetry::parse_nvidia_smi_csv("42, 5812\n", 15).unwrap();
    assert!(cuda_busy.gpu && cuda_busy.gpu_busy);

    let rocm_idle = GpuWorkerTelemetry::from_rocm_sysfs_values(
        16 * 1024 * 1024 * 1024,
        2 * 1024 * 1024 * 1024,
        3,
        15,
    )
    .unwrap();
    assert!(rocm_idle.gpu && !rocm_idle.gpu_busy && rocm_idle.vram_free_mb == 14 * 1024);
    let rocm_busy = GpuWorkerTelemetry::from_rocm_sysfs_values(
        16 * 1024 * 1024 * 1024,
        12 * 1024 * 1024 * 1024,
        85,
        15,
    )
    .unwrap();
    assert!(rocm_busy.gpu && rocm_busy.gpu_busy && rocm_busy.vram_free_mb == 4 * 1024);
}

#[test]
fn test_cross_platform_sys_lock_rng_disk_sync_and_gpu_probe() {
    use klaw_remote::gpu_batch::{
        AuditVerdict, DEFAULT_AUDIT_SAMPLE_BPS, GpuWorkerTelemetry, audit_gpu_batch_items,
    };
    use klaw_remote::sys::ExclusiveFileLock;
    use klaw_remote::worker::disk_free_gb;

    let td = TempDir::new("xplat_sys");
    assert!(disk_free_gb(td.path()) > 0.0);
    // 존재하지 않는 상대 경로 및 파일 경로에서도 disk_free_gb 가 정상 동작해야 한다.
    assert!(disk_free_gb(std::path::Path::new("nonexistent_rel_probe_dir/file.bin")) > 0.0);
    let sample_file = td.path().join("sample.bin");
    fs::write(&sample_file, b"ok").unwrap();
    assert!(disk_free_gb(&sample_file) > 0.0);

    let lock_path = td.path().join("coord.lock");
    let g1 = ExclusiveFileLock::acquire(&lock_path).unwrap();
    assert!(ExclusiveFileLock::try_acquire_nonblocking(&lock_path).unwrap().is_none());
    drop(g1);
    assert!(ExclusiveFileLock::try_acquire_nonblocking(&lock_path).unwrap().is_some());

    let verdict = audit_gpu_batch_items(200, DEFAULT_AUDIT_SAMPLE_BPS, None, |_| true).unwrap();
    assert!(matches!(verdict, AuditVerdict::Passed { ref checked_indices } if checked_indices.len() == 2));

    let src = td.path().join("src_snap");
    let dst = td.path().join("dst_snap");
    fs::create_dir_all(&src).unwrap();
    fs::write(src.join("a.xml"), "<law>A</law>").unwrap();
    let (ok_sync, sh, dh) = sync_snapshot(&src, &dst, true);
    assert!(ok_sync && sh == dh);

    let tel = GpuWorkerTelemetry::probe_local(15);
    eprintln!("probe_local telemetry: {:?}", tel);
    // GPU가 있어도 여유 VRAM을 못 읽으면 미상(vram_known=false, 하한 0)으로
    // 보고돼야 한다. 측정된 0과 미상이 섞이면 안 된다(#741).
    assert!(!tel.gpu || tel.vram_known || tel.vram_free_mb == 0);
    assert!(tel.vram_known || tel.vram_free_mb == 0);

    // 6) CUDA / ROCm(rocm-smi, amd-smi) / wgpu-OS / CPU 프로브 파서 단위 테스트
    let cuda_det = GpuWorkerTelemetry::parse_nvidia_smi_detailed_csv(
        "NVIDIA GeForce RTX 4090, 21450, 7\n",
        15,
    )
    .unwrap();
    assert_eq!(cuda_det.gpu_backend, "cuda");
    assert_eq!(cuda_det.gpu_name.as_deref(), Some("NVIDIA GeForce RTX 4090"));
    assert!(cuda_det.telemetry.gpu && !cuda_det.telemetry.gpu_busy);
    assert_eq!(cuda_det.telemetry.vram_free_mb, 21450);

    let cuda_det_busy = GpuWorkerTelemetry::parse_nvidia_smi_detailed_csv(
        "NVIDIA RTX 4060 Laptop GPU, 6100, 68\n",
        15,
    )
    .unwrap();
    assert_eq!(cuda_det_busy.gpu_backend, "cuda");
    assert!(cuda_det_busy.telemetry.gpu_busy);

    let rocm_json = r#"{
        "card0": {
            "Card Series": "AMD Radeon RX 7900 XTX",
            "VRAM Total Memory (B)": "25753026560",
            "VRAM Total Used Memory (B)": "2147483648",
            "GPU use (%)": "4"
        }
    }"#;
    let rocm_det = GpuWorkerTelemetry::parse_rocm_smi_json(rocm_json, 15).unwrap();
    assert_eq!(rocm_det.gpu_backend, "rocm");
    assert_eq!(rocm_det.gpu_name.as_deref(), Some("AMD Radeon RX 7900 XTX"));
    assert!(rocm_det.telemetry.gpu && !rocm_det.telemetry.gpu_busy);
    assert_eq!(rocm_det.telemetry.vram_free_mb, 22512);

    let amd_smi_json = r#"[{
        "gpu": 0,
        "asic": { "market_name": "AMD Radeon RX 9070 XT" },
        "usage": { "gfx_activity": { "value": 45, "unit": "%" } },
        "mem_usage": { "free_vram": { "value": 15200, "unit": "MB" } }
    }]"#;
    let amd_det = GpuWorkerTelemetry::parse_amd_smi_json(amd_smi_json, 15).unwrap();
    assert_eq!(amd_det.gpu_backend, "rocm");
    assert_eq!(amd_det.gpu_name.as_deref(), Some("AMD Radeon RX 9070 XT"));
    assert!(amd_det.telemetry.gpu && amd_det.telemetry.gpu_busy);
    assert_eq!(amd_det.telemetry.vram_free_mb, 15200);

    let win_vc = "\
SudoMaker Virtual Display Adapter|0
AMD Radeon(TM) Graphics|536870912
AMD Radeon RX 9070 XT|4293918720
";
    let (win_name, win_mb) =
        klaw_remote::sys::parse_windows_video_controller_lines(win_vc).unwrap();
    assert_eq!(win_name, "AMD Radeon RX 9070 XT");
    assert!(win_mb.expect("adapter RAM known") >= 4095);
    // RAM을 읽지 못한 어댑터만 있으면 미상(None)이다. 측정된 0이 아니다.
    let (_, unknown_mb) = klaw_remote::sys::parse_windows_video_controller_lines(
        "AMD Radeon RX 9070 XT|0\n",
    )
    .unwrap();
    assert_eq!(unknown_mb, None);

    let lspci_out = "\
00:02.0 Host bridge: Advanced Micro Devices, Inc. [AMD] Device 14d8
00:08.0 VGA compatible controller: Microsoft Corporation Hyper-V virtual VGA
03:00.0 VGA compatible controller: Advanced Micro Devices, Inc. [AMD/ATI] Navi 48 [Radeon RX 9070 XT] (rev c0)
";
    assert_eq!(
        klaw_remote::sys::parse_lspci_gpu_name(lspci_out).as_deref(),
        Some("Advanced Micro Devices, Inc. [AMD/ATI] Navi 48 [Radeon RX 9070 XT]")
    );
    assert!(klaw_remote::sys::parse_lspci_gpu_name(
        "00:08.0 VGA compatible controller: Microsoft Corporation Hyper-V virtual VGA\n"
    )
    .is_none());

    let (tot_j, idle_j) =
        klaw_remote::sys::parse_proc_stat_cpu_line("cpu  1000 50 300 8000 100 0 20 0 0 0").unwrap();
    assert_eq!(tot_j, 9470);
    assert_eq!(idle_j, 8100);

    // 7) Vulkan (vulkaninfo --summary / JSON) 파싱 및 명시적 백엔드 선택 테스트
    let vk_summary = r#"
Devices:
========
GPU0:
	apiVersion         = 1.4.359
	driverVersion      = 2.0.416
	vendorID           = 0x1002
	deviceID           = 0x7550
	deviceType         = PHYSICAL_DEVICE_TYPE_INTEGRATED_GPU
	deviceName         = AMD Radeon(TM) Graphics
GPU1:
	apiVersion         = 1.4.359
	driverVersion      = 2.0.416
	vendorID           = 0x1002
	deviceID           = 0x7550
	deviceType         = PHYSICAL_DEVICE_TYPE_DISCRETE_GPU
	deviceName         = AMD Radeon RX 9070 XT
	size               = 17179869184
GPU2:
	deviceType         = PHYSICAL_DEVICE_TYPE_CPU
	deviceName         = llvmpipe (LLVM 17.0.6, 256 bits)
"#;
    let vk_det = GpuWorkerTelemetry::parse_vulkaninfo_summary(vk_summary).unwrap();
    assert_eq!(vk_det.gpu_backend, "vulkan");
    assert_eq!(vk_det.gpu_name.as_deref(), Some("AMD Radeon RX 9070 XT"));
    assert!(vk_det.telemetry.gpu && !vk_det.telemetry.gpu_busy);
    // 힙 크기(size)가 있어도 용량일 뿐 여유가 아니므로 미상이다.
    assert!(!vk_det.telemetry.vram_known);
    assert_eq!(vk_det.telemetry.vram_free_mb, 0);

    let vk_cpu_only = r#"
GPU0:
	deviceType         = PHYSICAL_DEVICE_TYPE_CPU
	deviceName         = llvmpipe (LLVM 17.0.6, 256 bits)
"#;
    assert!(GpuWorkerTelemetry::parse_vulkaninfo_summary(vk_cpu_only).is_none());

    let vk_json = r#"{
        "VkPhysicalDeviceProperties": {
            "deviceType": "PHYSICAL_DEVICE_TYPE_DISCRETE_GPU",
            "deviceName": "NVIDIA GeForce RTX 4090"
        },
        "VkPhysicalDeviceMemoryProperties": {
            "memoryHeaps": [
                { "size": 25757220864, "flags": ["VK_MEMORY_HEAP_DEVICE_LOCAL_BIT"] }
            ]
        }
    }"#;
    let vk_json_det = GpuWorkerTelemetry::parse_vulkaninfo_summary(vk_json).unwrap();
    assert_eq!(vk_json_det.gpu_backend, "vulkan");
    assert_eq!(vk_json_det.gpu_name.as_deref(), Some("NVIDIA GeForce RTX 4090"));
    // 힙 크기는 용량이지 여유가 아니므로 미상(하한 0)으로 보고된다.
    assert_eq!(vk_json_det.telemetry.vram_free_mb, 0);
    assert!(!vk_json_det.telemetry.vram_known);

    // #741 회귀: 이름·사용률만 있는 입력은 gpu=true여도 VRAM 미상으로 표시되고,
    // 측정된 여유 0은 vram_known=true로 구분된다.
    let rocm_name_only = GpuWorkerTelemetry::parse_rocm_smi_json(
        r#"{"card0": {"Card Series": "AMD Radeon RX 9070 XT", "GPU use (%)": "4"}}"#,
        15,
    )
    .unwrap();
    assert!(rocm_name_only.telemetry.gpu);
    assert!(!rocm_name_only.telemetry.vram_known);
    assert_eq!(rocm_name_only.telemetry.vram_free_mb, 0);

    let amd_name_only = GpuWorkerTelemetry::parse_amd_smi_json(
        r#"[{"asic": {"market_name": "AMD Radeon RX 9070 XT"}}]"#,
        15,
    )
    .unwrap();
    assert!(amd_name_only.telemetry.gpu);
    assert!(!amd_name_only.telemetry.vram_known);

    let cuda_full = GpuWorkerTelemetry::parse_nvidia_smi_csv("99, 0\n", 15).unwrap();
    assert!(cuda_full.gpu && cuda_full.gpu_busy);
    assert!(cuda_full.vram_known);
    assert_eq!(cuda_full.vram_free_mb, 0);

    // 총량만 있고 사용량이 없으면 여유 미상이다. 총량 전체를 여유로
    // 보고하면서 측정값으로 표시하면 안 된다.
    let rocm_total_only = GpuWorkerTelemetry::parse_rocm_smi_json(
        r#"{"card0": {"Card Series": "AMD Radeon RX 9070 XT", "VRAM Total Memory (B)": "17179869184", "GPU use (%)": "4"}}"#,
        15,
    )
    .unwrap();
    assert!(rocm_total_only.telemetry.gpu);
    assert!(!rocm_total_only.telemetry.vram_known);
    assert_eq!(rocm_total_only.telemetry.vram_free_mb, 0);

    let rocm_total_mb_only = GpuWorkerTelemetry::parse_rocm_smi_json(
        r#"{"card0": {"Card Series": "AMD Radeon RX 9070 XT", "VRAM Total Memory (MB)": "16384", "GPU use (%)": "4"}}"#,
        15,
    )
    .unwrap();
    assert!(!rocm_total_mb_only.telemetry.vram_known);
    assert_eq!(rocm_total_mb_only.telemetry.vram_free_mb, 0);

    let amd_total_only = GpuWorkerTelemetry::parse_amd_smi_json(
        r#"[{"asic": {"market_name": "AMD Radeon RX 9070 XT"}, "mem_usage": {"total_vram": {"value": 16384, "unit": "MB"}}}]"#,
        15,
    )
    .unwrap();
    assert!(amd_total_only.telemetry.gpu);
    assert!(!amd_total_only.telemetry.vram_known);
    assert_eq!(amd_total_only.telemetry.vram_free_mb, 0);

    // 옛 JSON(vram_known 키 없음): 0은 미상, 양수는 옛 프로브가 측정한
    // 값이라 측정값으로 인정한다(롤링 업그레이드 거부 방지).
    let legacy: GpuWorkerTelemetry =
        serde_json::from_str(r#"{"gpu":true,"gpu_busy":false,"vram_free_mb":0}"#).unwrap();
    assert!(legacy.gpu);
    assert!(!legacy.vram_known);
    assert_eq!(legacy.vram_free_mb, 0);

    let legacy_positive: GpuWorkerTelemetry =
        serde_json::from_str(r#"{"gpu":true,"gpu_busy":false,"vram_free_mb":8192}"#).unwrap();
    assert!(legacy_positive.vram_known);
    assert_eq!(legacy_positive.vram_free_mb, 8192);

    // 명시된 vram_known=false에 양수가 실려 있어도 "미상이면 하한 0"
    // 불변식으로 정규화된다.
    let explicit_unknown: GpuWorkerTelemetry = serde_json::from_str(
        r#"{"gpu":true,"gpu_busy":false,"vram_free_mb":8192,"vram_known":false}"#,
    )
    .unwrap();
    assert!(!explicit_unknown.vram_known);
    assert_eq!(explicit_unknown.vram_free_mb, 0);

    // 코디네이터 상태·요약 행도 같은 정규화를 탄다.
    let legacy_worker: WorkerInfo = serde_json::from_str(
        r#"{"alias":"w1","cpu":1.0,"mem_mb":1024,"gpu":true,"vram_free_mb":8192,"pin":null,"idle_reason":"","buffered":0,"last_seen":1.0}"#,
    )
    .unwrap();
    assert!(legacy_worker.vram_known);
    assert_eq!(legacy_worker.vram_free_mb, 8192);
    let unknown_worker: WorkerInfo = serde_json::from_str(
        r#"{"alias":"w1","cpu":1.0,"mem_mb":1024,"gpu":true,"vram_free_mb":8192,"vram_known":false,"pin":null,"idle_reason":"","buffered":0,"last_seen":1.0}"#,
    )
    .unwrap();
    assert!(!unknown_worker.vram_known);
    assert_eq!(unknown_worker.vram_free_mb, 0);
    let legacy_row: WorkerSummaryRow = serde_json::from_str(
        r#"{"alias":"w1","online":true,"last_seen":1.0,"leases":0,"buffered":0,"idle_reason":"","gpu":true,"vram_free_mb":8192}"#,
    )
    .unwrap();
    assert!(legacy_row.vram_known);
    assert_eq!(legacy_row.vram_free_mb, 8192);

    // 명시된 측정값 0은 그대로 구분된다.
    let explicit_zero: GpuWorkerTelemetry = serde_json::from_str(
        r#"{"gpu":true,"gpu_busy":true,"vram_free_mb":0,"vram_known":true}"#,
    )
    .unwrap();
    assert!(explicit_zero.vram_known);
    assert_eq!(explicit_zero.vram_free_mb, 0);

    let cpu_probe = GpuWorkerTelemetry::probe_local_with_backend(15, Some("cpu"));
    assert_eq!(cpu_probe.gpu_backend, "cpu");
    assert!(!cpu_probe.telemetry.gpu);
    assert_eq!(cpu_probe.telemetry.vram_free_mb, 0);
    assert!(!cpu_probe.telemetry.vram_known);

    for backend in ["auto", "cuda", "rocm", "vulkan", "wgpu"] {
        let p = GpuWorkerTelemetry::probe_local_with_backend(15, Some(backend));
        if p.telemetry.gpu && backend != "auto" {
            assert_eq!(p.gpu_backend, backend);
        } else if !p.telemetry.gpu {
            assert_eq!(p.gpu_backend, "cpu");
        }
        // 어느 백엔드든 미상이면 하한 0으로만 보고된다.
        assert!(p.telemetry.vram_known || p.telemetry.vram_free_mb == 0);
    }
}

#[test]
fn test_phase3_bucket_packing_and_sat_limits() {
    use klaw_remote::gpu_batch::{
        GPU_WARP_ALIGN, LengthBucket, pack_length_buckets, pack_norm_sat_batches,
    };

    // 1) Earley/CYK 길이 버킷 패킹: <=5 및 >63 은 CPU 패스트패스, 6..=16 / 17..=32 / 33..=63 은 버킷별 정렬 패킹
    let lengths = vec![3, 16, 8, 64, 33, 20, 6, 45, 5, 17, 63];
    let plan = pack_length_buckets(&lengths, 3);
    assert_eq!(plan.cpu_fast_path_indices, vec![0, 3, 8]);
    assert_eq!(plan.batches.len(), 3);

    assert_eq!(plan.batches[0].bucket, LengthBucket::B16);
    assert_eq!(plan.batches[0].indices, vec![6, 2, 1]); // len 6, 8, 16
    assert_eq!(plan.batches[0].warp_aligned_slots, GPU_WARP_ALIGN);

    assert_eq!(plan.batches[1].bucket, LengthBucket::B32);
    assert_eq!(plan.batches[1].indices, vec![9, 5]); // len 17, 20

    assert_eq!(plan.batches[2].bucket, LengthBucket::B63);
    assert_eq!(plan.batches[2].indices, vec![4, 7, 10]); // len 33, 45, 63

    // 2) 64-원자 SAT 배치 상한 및 절 수 상한 패킹
    let atoms = vec![16, 64, 65, 32, 8];
    let clauses = vec![100, 40, 20, 10, 80];
    let sat_plan = pack_norm_sat_batches(&atoms, &clauses, 4, 100);
    assert_eq!(sat_plan.cpu_fallback_indices, vec![2]); // 65 atoms > 64
    assert_eq!(sat_plan.batches.len(), 3);
    // 절 수 오름차순: idx 3(10), idx 1(40), idx 4(80), idx 0(100)
    assert_eq!(sat_plan.batches[0].indices, vec![3, 1]);
    assert_eq!(sat_plan.batches[0].total_clauses, 50);
    assert_eq!(sat_plan.batches[1].indices, vec![4]);
    assert_eq!(sat_plan.batches[1].total_clauses, 80);
    assert_eq!(sat_plan.batches[2].indices, vec![0]);
    assert_eq!(sat_plan.batches[2].total_clauses, 100);

    let sat_plan2 = pack_norm_sat_batches(&atoms, &clauses, 4, 130);
    assert_eq!(sat_plan2.batches.len(), 2);
    assert_eq!(sat_plan2.batches[0].indices, vec![3, 1, 4]); // 10 + 40 + 80 = 130
    assert_eq!(sat_plan2.batches[0].total_clauses, 130);
    assert_eq!(sat_plan2.batches[1].indices, vec![0]); // 100
}

#[test]
fn test_phase3_vram_gate_hysteresis_and_cooldown() {
    use klaw_remote::gpu_batch::{IdleVramGate, VramGateConfig};

    let mut gate = IdleVramGate::new(VramGateConfig {
        min_idle_vram_mb: 1024,
        vram_hysteresis_mb: 256,   // 해제 기준: >= 1280 MB
        busy_threshold_pct: 15,
        busy_hysteresis_pct: 5,    // 해제 기준: < 10%
        cooldown_sec: 10.0,
        trip_confirm_samples: 1,
    });

    // 정상 유휴 상태
    let d0 = gate.evaluate(true, 3, 4096, 100.0);
    assert!(d0.allowed && !gate.is_gated());

    // 스파이크 발생 -> 즉시 게이트 + 10초 쿨다운 진입
    let d1 = gate.evaluate(true, 45, 4096, 105.0);
    assert!(!d1.allowed && gate.is_gated());
    assert_eq!(d1.reason, "gpu_busy");
    assert!((d1.cooldown_remaining_sec - 10.0).abs() < 1e-6);

    // 2초 후 사용률이 2%로 떨어져도 쿨다운 동안은 계속 차단 (플립플롭 방지)
    let d2 = gate.evaluate(true, 2, 4096, 107.0);
    assert!(!d2.allowed && gate.is_gated());
    assert_eq!(d2.reason, "cooldown_active");

    // 쿨다운 만료 후에도 히스테리시스 구간(12% >= 10%)이면 차단 유지
    let d3 = gate.evaluate(true, 12, 4096, 116.0);
    assert!(!d3.allowed && gate.is_gated());
    assert_eq!(d3.reason, "hysteresis_busy");

    // 쿨다운 만료 + 히스테리시스 임계값 미만(< 10%) + VRAM 충분(>= 1280MB) 시 복구
    let d4 = gate.evaluate(true, 5, 4096, 117.0);
    assert!(d4.allowed && !gate.is_gated());
    assert_eq!(d4.reason, "ok");

    // VRAM 부족 스파이크 및 히스테리시스 확인
    let d5 = gate.evaluate(true, 2, 900, 120.0);
    assert!(!d5.allowed && d5.reason == "insufficient_vram");
    // 쿨다운(130.0) 이후 1100MB (< 1280MB) 이면 hysteresis_vram 유지
    let d6 = gate.evaluate(true, 2, 1100, 131.0);
    assert!(!d6.allowed && d6.reason == "hysteresis_vram");
    // 1300MB (>= 1280MB) 시 해제
    let d7 = gate.evaluate(true, 2, 1300, 132.0);
    assert!(d7.allowed && !gate.is_gated());

    // trip_confirm_samples = 2 설정 시 단일 일시 스파이크 무시
    let mut spike_filter = IdleVramGate::new(VramGateConfig {
        trip_confirm_samples: 2,
        ..Default::default()
    });
    assert!(spike_filter.evaluate(true, 90, 4096, 1.0).allowed);
    assert!(!spike_filter.is_gated());
    assert!(spike_filter.evaluate(true, 2, 4096, 2.0).allowed);
    assert!(!spike_filter.evaluate(true, 90, 4096, 3.0).allowed || !spike_filter.is_gated());
    // 2회 연속 스파이크 시 게이트 트립
    assert!(!spike_filter.evaluate(true, 90, 4096, 4.0).allowed);
    assert!(spike_filter.is_gated());
}

#[test]
fn test_phase3_async_audit_pipelining_fail_closed() {
    use klaw_remote::dispatch::{GpuBatchTask, dispatch_gpu_batches_pipelined};
    use klaw_remote::gpu_batch::{DEFAULT_AUDIT_SAMPLE_BPS, GpuBatchKind, pack_gpu_batch_archive};
    use std::sync::{Arc, Mutex};

    let make_expected = |kind: GpuBatchKind, count: usize| -> Vec<u8> {
        let tag: u32 = match kind {
            GpuBatchKind::GpuEarleyBatch => 0xEA11_0000,
            GpuBatchKind::GpuCykBatch => 0xC1C0_0000,
            GpuBatchKind::GpuNormSatBatch => 0x5A70_0000,
        };
        let mut out = Vec::with_capacity(count * 4);
        for i in 0..count {
            out.extend_from_slice(&(tag ^ ((i as u32).wrapping_mul(31))).to_le_bytes());
        }
        out
    };

    let (ok_bytes, ok_sha) = pack_gpu_batch_archive(
        GpuBatchKind::GpuEarleyBatch,
        200,
        &make_expected(GpuBatchKind::GpuEarleyBatch, 200),
    )
    .unwrap();

    let mut bad_payload = make_expected(GpuBatchKind::GpuCykBatch, 200);
    for b in &mut bad_payload {
        *b ^= 0xFF;
    }
    let (bad_bytes, bad_sha) =
        pack_gpu_batch_archive(GpuBatchKind::GpuCykBatch, 200, &bad_payload).unwrap();

    let tasks = vec![
        GpuBatchTask {
            batch_id: "b_ok".into(),
            kind: GpuBatchKind::GpuEarleyBatch,
            item_count: 200,
        },
        GpuBatchTask {
            batch_id: "b_bad".into(),
            kind: GpuBatchKind::GpuCykBatch,
            item_count: 200,
        },
        GpuBatchTask {
            batch_id: "b_late".into(),
            kind: GpuBatchKind::GpuNormSatBatch,
            item_count: 100,
        },
    ];

    let rejects: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let rejects_ref = Arc::clone(&rejects);
    let now_cell = std::cell::Cell::new(0.0_f64);

    let out = dispatch_gpu_batches_pipelined(
        &tasks,
        DEFAULT_AUDIT_SAMPLE_BPS,
        Some(0x517_0003u64),
        |task| make_expected(task.kind, task.item_count),
        Some(|bid: &str| match bid {
            "b_ok" => Some((ok_bytes.clone(), ok_sha.clone())),
            "b_bad" => Some((bad_bytes.clone(), bad_sha.clone())),
            _ => None,
        }),
        |task, payload, idx| {
            let expected = make_expected(task.kind, task.item_count);
            let s = idx * 4;
            payload.get(s..s + 4) == expected.get(s..s + 4)
        },
        |bid, _reason| {
            rejects_ref.lock().unwrap().push(bid.to_string());
        },
        1.0,
        2.0,
        0.5,
        || now_cell.get(),
        |dt| now_cell.set(now_cell.get() + dt),
    );

    assert_eq!(out["b_ok"].source, "remote_gpu");
    assert_eq!(out["b_ok"].audited_items, 2);
    assert_eq!(out["b_bad"].source, "local_audit_fallback");
    assert_eq!(
        out["b_bad"].payload,
        make_expected(GpuBatchKind::GpuCykBatch, 200)
    );
    assert_eq!(out["b_late"].source, "local_deadline_fallback");
    assert_eq!(rejects.lock().unwrap().as_slice(), &["b_bad"]);
}
#[test]
fn test_622_worker_isolated_workdir_and_unsafe_shard_id() {
    let td = TempDir::new("622_workdir");
    let pin = InputPin::new("", "c1", "s1", "t1");
    let coord = Coordinator::new(td.path().join("coord"), 300.0, 300.0).unwrap();
    coord.enqueue_job("j1", "p00", pin.clone(), JobSpec::default(), Some(1000.0)).unwrap();

    // 기존 work_dir/p00 에 과거 잔류 파일이 남아 있는 상황
    let work_dir = td.path().join("work");
    fs::create_dir_all(work_dir.join("p00")).unwrap();
    fs::write(work_dir.join("p00/stale.txt"), "old_garbage\n").unwrap();

    let snap_d = td.path().join("snap");
    fs::create_dir_all(&snap_d).unwrap();
    let worker = RemoteWorker::new(
        "worker-a",
        4.0,
        4096,
        false,
        &snap_d,
        td.path().join("buf"),
        pin.clone(),
        AdmissionPolicy::default(),
    )
    .unwrap();

    let step = worker
        .step(
            Some(&coord),
            |_, out| fs::write(out.join("fresh.jsonl"), "{\"ok\":true}\n").map_err(|e| e.to_string()),
            &work_dir,
            12,
            10.0,
            Some(50.0),
            Some(1010.0),
            true,
        )
        .unwrap();
    assert_eq!(step.status, "submitted");
    let sha = step.result.unwrap().sha256.unwrap();
    let unpack_dst = td.path().join("unpacked");
    let blob = fs::read(coord.store.blob_path(&sha)).unwrap();
    unpack_result_bytes(&blob, &unpack_dst).unwrap();
    assert!(unpack_dst.join("fresh.jsonl").is_file());
    assert!(
        !unpack_dst.join("stale.txt").exists(),
        "과거 잔류 파일이 아카이브에 혼입되면 안 됨"
    );

    // 경로 탈출 shard_id 거부 및 리스 반납 확인
    coord.enqueue_job("j_bad", "../escape", pin, JobSpec::default(), Some(1020.0)).unwrap();
    let err = worker
        .step(
            Some(&coord),
            |_, _| Ok(()),
            &work_dir,
            12,
            10.0,
            Some(50.0),
            Some(1025.0),
            true,
        )
        .unwrap_err();
    assert!(err.contains("unsafe shard_id"), "{err}");
    assert_eq!(coord.get_job("j_bad").unwrap().unwrap().state, "queued");
}

#[test]
fn test_622_io_error_preserves_local_buffer_and_lease() {
    let td = TempDir::new("622_io_err");
    let pin = InputPin::new("", "c1", "s1", "t1");
    let coord = Coordinator::new(td.path().join("coord"), 300.0, 300.0).unwrap();
    coord.enqueue_job("j1", "p00", pin.clone(), JobSpec::default(), Some(1000.0)).unwrap();

    let out_src = td.path().join("out_src");
    fs::create_dir_all(&out_src).unwrap();
    fs::write(out_src.join("sem.jsonl"), "{\"v\":1}\n").unwrap();
    let (data, sha) = pack_result_dir(&out_src).unwrap();

    let lease = coord
        .request_lease("worker-a", &pin, 4.0, 4096, false, 0, Some(1005.0))
        .unwrap()
        .lease
        .unwrap();

    // 1) blob 경로 자리에 디렉터리를 만들어 blob 쓰기 I/O 실패(EISDIR)를 유도
    let blob_blocker = coord.store.blob_path(&sha);
    fs::create_dir_all(&blob_blocker).unwrap();

    let resp = coord
        .submit_result("j1", "worker-a", &lease.token, &pin, &data, &sha, Some(1010.0))
        .unwrap();
    assert!(!resp.ok);
    assert_eq!(resp.status, "io_error");
    assert_eq!(coord.get_job("j1").unwrap().unwrap().state, "leased");

    // 로컬 버퍼에 보관 뒤 일시 I/O 실패 시 삭제되지 않고 보존돼야 함
    let buf = ResultBuffer::new(td.path().join("buf")).unwrap();
    buf.enqueue("j1", "p00", &lease.token, pin.clone(), &data, &sha).unwrap();
    let (sent1, rem1) = buf.flush(|item, bytes| {
        coord.submit_result(&item.job_id, "worker-a", &item.token, &item.pin, bytes, &item.sha256, Some(1015.0))
    });
    assert_eq!(sent1, 0);
    assert_eq!(rem1, 1, "일시 blob io_error 시 로컬 버퍼가 보존돼야 함");

    // 2) blob 장애 해소 후 shard 메타 쓰기 실패(EISDIR)에서도 io_error 및 버퍼 보존 확인
    fs::remove_dir_all(&blob_blocker).unwrap();
    let meta_safe = &sha256_hex(b"p00")[..24];
    let meta_blocker = td.path().join(format!("coord/cas/shards/{meta_safe}.json"));
    fs::create_dir_all(&meta_blocker).unwrap();
    let (sent_meta_err, rem_meta_err) = buf.flush(|item, bytes| {
        coord.submit_result(&item.job_id, "worker-a", &item.token, &item.pin, bytes, &item.sha256, Some(1018.0))
    });
    assert_eq!(sent_meta_err, 0);
    assert_eq!(rem_meta_err, 1, "일시 shard 메타 io_error 시에도 로컬 버퍼가 보존돼야 함");

    // 장애 완전 해소 후 재플러시 성공
    fs::remove_dir_all(&meta_blocker).unwrap();
    let (sent2, rem2) = buf.flush(|item, bytes| {
        coord.submit_result(&item.job_id, "worker-a", &item.token, &item.pin, bytes, &item.sha256, Some(1020.0))
    });
    assert_eq!(sent2, 1);
    assert_eq!(rem2, 0);
    assert_eq!(coord.get_job("j1").unwrap().unwrap().state, "done");
}

#[test]
fn test_622_manifest_and_toolchain_reject_missing_paths() {
    use klaw_remote::pinning::toolchain_hash_checked;

    let td = TempDir::new("622_missing");
    let missing_snap = td.path().join("no_such_snap");
    assert!(
        snapshot_manifest(&missing_snap).is_err(),
        "존재하지 않는 스냅샷 경로는 실패해야 함"
    );

    let missing_repo = td.path().join("no_such_repo");
    assert!(
        toolchain_hash_checked(Some(&missing_repo)).is_err(),
        "존재하지 않는 저장소 경로는 실패해야 함"
    );

    let empty_repo = td.path().join("empty_repo");
    fs::create_dir_all(&empty_repo).unwrap();
    assert!(
        toolchain_hash_checked(Some(&empty_repo)).is_err(),
        "핵심 파일이 누락된 저장소 경로는 실패해야 함"
    );

    // 실제 저장소 루트(ops/remote 의 두 단계 상위)에서는 정상 해시 반환
    let manifest_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let repo_root = manifest_dir.parent().unwrap().parent().unwrap();
    let h = toolchain_hash_checked(Some(repo_root)).expect("실제 저장소 루트 해시 성공");
    assert_eq!(h.len(), 64);
}

#[test]
fn test_703_duplicate_enqueue_nan_traversal_corrupt_meta_dispatch_and_expired_buffer() {
    let td = TempDir::new("703_all");
    let pin = InputPin::new("", "c1", "s1", "t1");

    // 1) NaN·Inf·음수 TTL 코디네이터 생성 거부 및 NaN 연산 거부 후 정상 동작 유지
    assert!(Coordinator::new(td.path().join("bad_c1"), f64::NAN, 300.0).is_err());
    assert!(Coordinator::new(td.path().join("bad_c2"), -10.0, 300.0).is_err());
    assert!(Coordinator::new(td.path().join("bad_c3"), 300.0, f64::INFINITY).is_err());

    let coord = Coordinator::new(td.path().join("coord"), 300.0, 300.0).unwrap();
    assert!(coord
        .enqueue_job(
            "j_nan",
            "p00",
            pin.clone(),
            JobSpec { req_cpu: f64::NAN, ..Default::default() },
            Some(1000.0),
        )
        .is_err());
    assert!(coord
        .report_worker("w-nan", f64::NAN, 4096, false, None, "idle", 0, Some(1000.0))
        .is_err());
    assert!(coord
        .report_worker("w-inf", 4.0, 4096, false, None, "idle", 0, Some(f64::INFINITY))
        .is_err());
    assert!(coord
        .request_lease("w-nan", &pin, f64::NAN, 4096, false, 0, Some(1000.0))
        .is_err());
    let adm = AdmissionPolicy::default();
    assert!(!adm.check(12, f64::NAN, 50.0, false).0);
    assert!(!adm.check(12, 10.0, f64::NAN, false).0);

    // 거부 뒤에도 state.json이 오염되지 않고 정상 작업 등록·임대·완료가 동작해야 함
    let out_a = td.path().join("out_a");
    let out_b = td.path().join("out_b");
    fs::create_dir_all(&out_a).unwrap();
    fs::create_dir_all(&out_b).unwrap();
    fs::write(out_a.join("sem.jsonl"), "{\"v\":1}\n").unwrap();
    fs::write(out_b.join("sem.jsonl"), "{\"v\":2}\n").unwrap();
    let (data_a, sha_a) = pack_result_dir(&out_a).unwrap();
    let (data_b, sha_b) = pack_result_dir(&out_b).unwrap();

    coord.enqueue_job("j1", "p00", pin.clone(), JobSpec::default(), Some(1000.0)).unwrap();
    let lease1 = coord
        .request_lease("worker-a", &pin, 4.0, 4096, false, 0, Some(1005.0))
        .unwrap()
        .lease
        .unwrap();
    // 임대 중(leased) 작업 재등록이 임대를 지우지 않음
    assert!(coord
        .enqueue_job("j1", "p00", pin.clone(), JobSpec::default(), Some(1006.0))
        .is_err());
    assert_eq!(coord.get_job("j1").unwrap().unwrap().state, "leased");

    coord
        .submit_result("j1", "worker-a", &lease1.token, &pin, &data_a, &sha_a, Some(1010.0))
        .unwrap();
    // 완료(done) 작업 재등록이 상태를 queued로 되살리지 않음
    assert!(coord
        .enqueue_job("j1", "p00", pin.clone(), JobSpec::default(), Some(1020.0))
        .is_err());
    let done_j1 = coord.get_job("j1").unwrap().unwrap();
    assert_eq!(done_j1.state, "done");
    assert_eq!(done_j1.result_sha.as_deref(), Some(sha_a.as_str()));
    assert_eq!(done_j1.attempts, 1);

    // 2) ContentStore sha256 경로 탈출 차단 + 기존 손상 블롭 재검증/복구 + 손상 샤드 메타 덮어쓰기 차단
    let outside = td.path().join("outside_secret.txt");
    fs::write(&outside, "do-not-read-or-delete").unwrap();
    assert!(!coord.store.has_blob("../../outside_secret"));
    assert!(coord.store.read_blob("../../outside_secret").is_err());
    assert!(coord.store.blob_path("../../outside_secret").starts_with(&coord.store.blobs));

    let store2 = ContentStore::new(td.path().join("cas2")).unwrap();
    let bp_a = store2.blob_path(&sha_a);
    fs::write(&bp_a, b"truncated-corrupt-blob").unwrap();
    assert!(!store2.has_blob(&sha_a));
    assert!(store2.read_blob(&sha_a).is_err());
    // put_result는 기존 손상 블롭을 건너뛰지 않고 검증된 바이트로 복구해야 함
    let healed = store2.put_result("s_heal", &data_a, &sha_a, "w1");
    assert!(healed.ok && healed.status == "stored");
    assert_eq!(store2.read_blob(&sha_a).unwrap(), data_a);

    // 손상된 샤드 메타 JSON이 있을 때 빈 기록으로 초기화해 determinism_failed를 우회하면 안 됨
    let shard_meta_dir = td.path().join("cas2/shards");
    for ent in fs::read_dir(&shard_meta_dir).unwrap().flatten() {
        fs::write(ent.path(), "{corrupt-json").unwrap();
    }
    let meta_err = store2.put_result("s_heal", &data_b, &sha_b, "w2");
    assert!(!meta_err.ok && meta_err.status == "io_error");
    assert!(store2.shard_record_checked("s_heal").is_err());

    // 3) ResultBuffer blob 경로 탈출 차단 + 손상 메타 격리 + 임대 만료 거부 시 버퍼 보존
    let buf = ResultBuffer::new(td.path().join("buf_sec")).unwrap();
    let escape_meta = serde_json::json!({
        "job_id": "j_esc",
        "shard_id": "p00",
        "token": "tok",
        "pin": pin,
        "sha256": sha_a,
        "blob": "../outside_secret.txt",
        "created_at": 1000.0
    });
    fs::write(buf.root.join("escape.json"), serde_json::to_string(&escape_meta).unwrap()).unwrap();
    fs::write(buf.root.join("broken.json"), "{not-valid-json").unwrap();
    assert_eq!(buf.count(), 2, "손상/비정상 메타가 침묵 0건으로 보이면 안 됨");
    let mut upload_called = false;
    let (_s, rem_after_q) = buf.flush(|_, _| {
        upload_called = true;
        Ok(klaw_remote::cas::PutResponse {
            ok: false,
            status: "rejected".into(),
            sha256: None,
            shas: vec![],
            reason: Some("invalid_token".into()),
        })
    });
    assert!(!upload_called, "경로 탈출 메타가 외부 파일을 읽어 업로드하면 안 됨");
    assert_eq!(rem_after_q, 0);
    assert_eq!(buf.quarantined_count(), 2);
    assert_eq!(fs::read_to_string(&outside).unwrap(), "do-not-read-or-delete");

    buf.enqueue("j_exp", "p09", "tok_exp", pin.clone(), &data_a, &sha_a).unwrap();
    let (s_exp, rem_exp) = buf.flush(|_, _| {
        Ok(klaw_remote::cas::PutResponse {
            ok: false,
            status: "rejected".into(),
            sha256: None,
            shas: vec![],
            reason: Some("lease_expired".into()),
        })
    });
    assert_eq!((s_exp, rem_exp), (0, 1), "임대 만료로 거부된 버퍼 결과는 삭제되면 안 됨");

    // 4) dispatch 원격 바이트 해시 검증, 중복 샤드 거부, 늦은 결과 누적 불일치 판정
    let dup_shards = vec![("p00", &data_a), ("p00", &data_b), ("p01", &data_a)];
    let mut dispatched = dispatch_sem_shards(
        &dup_shards,
        |s| s.0,
        |_| sha_a.clone(),
        Some(|sid: &str| {
            if sid == "p01" {
                Some((b"tampered-bytes".to_vec(), sha_a.clone()))
            } else {
                None
            }
        }),
        1.0,
        1.0,
        0.1,
        || 0.0,
        |_| {},
    );
    assert_eq!(dispatched["p00"].status, "duplicate_shard");
    assert_eq!(dispatched["p01"].status, "hash_mismatch");

    // 모르는 샤드의 늦은 결과와 서로 다른 두 늦은 결과, 불일치 뒤 일치 결과 모두 실패 상태 유지
    let u1 = reconcile_late_shard_result(&mut dispatched, "p_unknown", &sha_a);
    assert_eq!(u1.status, "unknown_shard");
    let u2 = reconcile_late_shard_result(&mut dispatched, "p_unknown", &sha_b);
    assert_eq!(u2.status, "determinism_failed");
    assert_eq!(u2.reconciled.as_deref(), Some("mismatch"));
    let u3 = reconcile_late_shard_result(&mut dispatched, "p_unknown", &sha_a);
    assert_eq!(u3.status, "determinism_failed");
    assert_eq!(u3.reconciled.as_deref(), Some("mismatch"));
}

/// #911: 코디네이터 상태 파일의 고정 `.tmp` 자리에 심은 링크를 따라 대상을 절삭하고, 0600 권한을
/// umask 기본값으로 되돌렸다. 고유 임시 파일·권한 승계·fsync 로 바뀌었는지 확인한다.
#[test]
fn issue_911_coordinator_state_write_does_not_follow_tmp_symlink_and_keeps_mode() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let td = TempDir::new("911_coord");
    let coord = Coordinator::new(td.path().join("coord"), 600.0, 60.0).unwrap();
    let pin = InputPin::new("p00", "c1", "s1", "t1");
    coord.enqueue_job("j1", "p00", pin.clone(), JobSpec::default(), Some(1.0)).unwrap();
    fs::set_permissions(&coord.state_path, fs::Permissions::from_mode(0o600)).unwrap();
    let victim = td.path().join("victim.txt");
    fs::write(&victim, b"original").unwrap();
    let old_tmp = coord.state_path.with_extension("tmp");
    let _ = fs::remove_file(&old_tmp);
    symlink(&victim, &old_tmp).unwrap();
    coord.enqueue_job("j2", "p01", pin, JobSpec::default(), Some(2.0)).unwrap();
    assert_eq!(fs::read(&victim).unwrap(), b"original", "미리 심은 tmp 링크 대상을 절삭했다");
    let mode = fs::metadata(&coord.state_path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600, "운영자가 조인 권한이 풀렸다");
}

/// #911: 버퍼 재enqueue 가 이미 meta 가 참조하는 blob 을 제자리에서 절삭하지 않는지,
/// 고정 tmp 링크를 따르지 않는지 확인한다.
#[test]
fn issue_911_result_buffer_enqueue_is_atomic_and_ignores_tmp_symlink() {
    use std::os::unix::fs::symlink;
    let td = TempDir::new("911_buf");
    let buf = ResultBuffer::new(td.path().join("buf")).unwrap();
    let pin = InputPin::new("p00", "c1", "s1", "t1");
    let data = b"payload-v1";
    let sha = sha256_hex(data);
    let meta = buf.enqueue("j1", "p00", "tok", pin.clone(), data, &sha).unwrap();
    let blob_name = fs::read_to_string(&meta).unwrap();
    let v: serde_json::Value = serde_json::from_str(&blob_name).unwrap();
    let blob = buf.root.join(v["blob"].as_str().unwrap());
    assert_eq!(fs::read(&blob).unwrap(), data);
    // 고정 tmp 자리에 링크를 심고 재enqueue
    let victim = td.path().join("victim.txt");
    fs::write(&victim, b"original").unwrap();
    let old_tmp = meta.with_extension("tmp");
    let _ = fs::remove_file(&old_tmp);
    symlink(&victim, &old_tmp).unwrap();
    let data2 = b"payload-v2";
    buf.enqueue("j1", "p00", "tok", pin, data2, &sha).unwrap();
    assert_eq!(fs::read(&victim).unwrap(), b"original", "tmp 링크 대상을 절삭했다");
    assert_eq!(fs::read(&blob).unwrap(), data2, "재enqueue 가 blob 을 갱신하지 않았다");
    assert_eq!(buf.count(), 1);
}

/// #911: 매니페스트 쓰기도 고정 `.tmp` 링크를 따라가 절삭했다.
#[test]
fn issue_911_manifest_write_does_not_follow_tmp_symlink() {
    use std::os::unix::fs::symlink;
    let td = TempDir::new("911_manifest");
    let snap = td.path().join("snap");
    fs::create_dir_all(&snap).unwrap();
    fs::write(snap.join("a.txt"), "hi").unwrap();
    let out = td.path().join("manifest.json");
    let victim = td.path().join("victim.txt");
    fs::write(&victim, b"original").unwrap();
    symlink(&victim, td.path().join("manifest.json.tmp")).unwrap();
    write_manifest_file(&snap, &out).unwrap();
    assert_eq!(fs::read(&victim).unwrap(), b"original");
    assert!(out.is_file());
}

/// #911: 입장 검사 뒤 실행 중에 스냅샷이 바뀌면 옛 핀으로 제출을 통과시키지 않고 리스를 반납해야 한다.
#[test]
fn issue_911_worker_rehashes_snapshot_and_rejects_changed_input() {
    let td = TempDir::new("911_toctou");
    let src = td.path().join("src");
    let snap = td.path().join("snap");
    fs::create_dir_all(&src).unwrap();
    fs::write(src.join("law.jsonl"), "v1\n").unwrap();
    let (ok, _, hash) = sync_snapshot(&src, &snap, false);
    assert!(ok);
    let pin = InputPin::new("p00", "c1", &hash, "t1");
    let coord = Coordinator::new(td.path().join("coord"), 300.0, 300.0).unwrap();
    coord.enqueue_job("j1", "p00", pin.clone(), JobSpec::default(), Some(100.0)).unwrap();
    let worker = RemoteWorker::new(
        "worker-a",
        4.0,
        4096,
        false,
        &snap,
        td.path().join("buf"),
        pin,
        AdmissionPolicy::default(),
    )
    .unwrap();
    let err = worker
        .step(
            Some(&coord),
            |_job, out| {
                // 실행 중 별도 과정이 스냅샷을 바꾼 상황
                fs::write(snap.join("law.jsonl"), "v2\n").unwrap();
                fs::write(out.join("r.jsonl"), "{}\n").map_err(|e| e.to_string())
            },
            &td.path().join("work"),
            12,
            10.0,
            Some(50.0),
            Some(101.0),
            true,
        )
        .unwrap_err();
    assert!(err.contains("snapshot hash mismatch"), "{err}");
    let job = coord.get_job("j1").unwrap().unwrap();
    assert_eq!(job.state, "queued", "바뀐 입력 결과를 제출하지 않고 리스를 반납해야 함");
    assert!(job.lease.is_none());
}

/// #911: 스냅샷이 새 버전으로 갱신된 뒤에도 이전 스냅샷에서 이미 마친 로컬 버퍼 결과는
/// 먼저 코디네이터로 비워지고, 그 뒤 새 작업 요청만 해시 불일치로 차단되어야 하며,
/// 읽기 전용으로 조여 둔 스냅샷 디렉터리에서도 공유 잠금이 동작해야 한다.
#[test]
fn issue_911_worker_flushes_prior_buffer_after_snapshot_advance_and_supports_readonly_snap() {
    use klaw_remote::pinning::lock_snapshot_read;
    use std::os::unix::fs::PermissionsExt;

    let td = TempDir::new("911_buf_advance");
    let src = td.path().join("src");
    let snap = td.path().join("snap");
    fs::create_dir_all(&src).unwrap();
    fs::write(src.join("law.jsonl"), "v1\n").unwrap();
    let (ok, _, hash1) = sync_snapshot(&src, &snap, false);
    assert!(ok);
    let pin1 = InputPin::new("p00", "c1", &hash1, "t1");
    let coord = Coordinator::new(td.path().join("coord"), 300.0, 300.0).unwrap();
    coord.enqueue_job("j1", "p00", pin1.clone(), JobSpec::default(), Some(100.0)).unwrap();
    let lease = coord
        .request_lease("worker-a", &pin1, 4.0, 4096, false, 0, Some(101.0))
        .unwrap()
        .lease
        .unwrap();

    let out_tmp = td.path().join("packed");
    fs::create_dir_all(&out_tmp).unwrap();
    fs::write(out_tmp.join("r.jsonl"), "{}\n").unwrap();
    let (archive, sha) = klaw_remote::cas::pack_result_dir(&out_tmp).unwrap();

    let worker = RemoteWorker::new(
        "worker-a",
        4.0,
        4096,
        false,
        &snap,
        td.path().join("buf"),
        pin1,
        AdmissionPolicy::default(),
    )
    .unwrap();
    worker
        .buffer
        .enqueue("j1", "p00", &lease.token, worker.pin.clone(), &archive, &sha)
        .unwrap();
    assert_eq!(worker.buffer.count(), 1);

    // 오프라인 사이 스냅샷이 v2 로 갱신됨
    fs::write(src.join("law.jsonl"), "v2\n").unwrap();
    let (ok2, _, _hash2) = sync_snapshot(&src, &snap, false);
    assert!(ok2);

    let err = worker
        .step(
            Some(&coord),
            |_job, _out| Ok(()),
            &td.path().join("work"),
            12,
            10.0,
            Some(50.0),
            Some(102.0),
            true,
        )
        .unwrap_err();
    assert!(err.contains("snapshot hash mismatch"), "{err}");
    assert_eq!(worker.buffer.count(), 0, "이전 스냅샷에서 완료된 버퍼 결과는 먼저 전송되어야 함");
    let job = coord.get_job("j1").unwrap().unwrap();
    assert_eq!(job.state, "done");

    // 읽기 전용(0555) 스냅샷 디렉터리(잠금 파일 없는 상태 포함)에서도 lock_snapshot_read 가 성공해야 함
    let ro_snap = td.path().join("ro_snap");
    fs::create_dir_all(&ro_snap).unwrap();
    fs::write(ro_snap.join("law.jsonl"), "ro\n").unwrap();
    fs::set_permissions(&ro_snap, fs::Permissions::from_mode(0o555)).unwrap();
    let g = lock_snapshot_read(&ro_snap);
    fs::set_permissions(&ro_snap, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(g.is_ok(), "읽기 전용 스냅샷 공유 잠금 실패: {:?}", g.err());
}



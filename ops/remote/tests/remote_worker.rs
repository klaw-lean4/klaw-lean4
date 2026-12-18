//! 원격 빌드 워커 전체 장애 시나리오 시험 (#281: #276, #277, #278, #279, #280).

use klaw_remote::cas::{
    ContentStore, MAX_ARCHIVE_COMPRESSED_BYTES, ResultBuffer, pack_result_dir, sha256_hex,
    unpack_result_bytes, unpack_result_bytes_with_limits, verify_archive_bytes,
    verify_archive_bytes_with_limits,
};
use klaw_remote::coordinator::{Coordinator, JobSpec};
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



//! 원격 빌드 워커 전체 장애 시나리오 시험 (#281: #276, #277, #278, #279, #280).

use klaw_remote::cas::{ContentStore, ResultBuffer, pack_result_dir, sha256_hex, unpack_result_bytes};
use klaw_remote::coordinator::{Coordinator, JobSpec};
use klaw_remote::dispatch::{dispatch_sem_shards, reconcile_late_shard_result};
use klaw_remote::pinning::{
    InputPin, SYNCING_MARKER, is_syncing, snapshot_manifest, sync_snapshot, toolchain_hash, verify_pin,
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

    let (ok_c, diffs_c) = verify_pin(&InputPin::new("", "old000", &dh, &tc), &job_pin);
    assert!(!ok_c && diffs_c == vec!["commit"]);
    let (ok_c2, _) = verify_pin(&InputPin::new("", "abc111", &dh, &tc), &job_pin);
    assert!(ok_c2);

    fs::write(src.join("law/c.xml"), "<law>C</law>").unwrap();
    fs::write(dst.join(SYNCING_MARKER), "syncing").unwrap();
    assert!(is_syncing(&dst));
    let (_, sh2) = snapshot_manifest(&src).unwrap();
    let (_, dh_old) = snapshot_manifest(&dst).unwrap();
    assert_ne!(sh2, dh_old);
    let (ok_s, dh2_s, dh2_d) = sync_snapshot(&src, &dst, false);
    assert!(ok_s && dh2_s == dh2_d && dh2_d == sh2 && !is_syncing(&dst));

    let (ok_t, diffs_t) = verify_pin(&InputPin::new("", "abc111", &sh, "diff_tc"), &job_pin);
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
    coord.enqueue_job("j2", "p02", pin.clone(), JobSpec::default(), None).unwrap();
    buf.enqueue("j2", "p02", pin, &data_a, &sha_a).unwrap();
    assert_eq!(buf.count(), 1);

    let (sent0, rem0) = buf.flush(|_, _| Err("offline".into()));
    assert_eq!((sent0, rem0), (0, 1));

    let (sent1, rem1) = buf.flush(|rec, b| coord.submit_result(&rec.job_id, "worker-a", &rec.pin, b, &rec.sha256, None));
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
    remote_ready.insert("p00".to_string(), (b"ok".to_vec(), base["p00"].sha256.clone()));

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

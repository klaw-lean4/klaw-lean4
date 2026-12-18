//! 문장층(sem) 조각 원격 위임·합치기 시한·늦은 결과 해시 대조 (#278, #703).

use crate::cas::{is_valid_sha256, sha256_hex};
use crate::gpu_batch::{
    AuditVerdict, GpuBatchKind, audit_gpu_batch_items, unpack_gpu_batch_archive,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShardResult {
    pub source: String,
    pub sha256: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reconciled: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub late_sha256: Option<String>,
}

/// 문장층 조각을 원격 위임하거나 합치기 시한(`expected_sec * deadline_factor`) 뒤 본 서버에서 직접 실행한다.
#[allow(clippy::too_many_arguments)]
pub fn dispatch_sem_shards<S, RunLocal, RemoteFetch, Clock, Sleep>(
    shards: &[S],
    shard_id_of: impl Fn(&S) -> &str,
    mut run_local: RunLocal,
    mut remote_fetch: Option<RemoteFetch>,
    expected_sec: f64,
    deadline_factor: f64,
    poll_sec: f64,
    mut clock: Clock,
    mut sleep_fn: Sleep,
) -> BTreeMap<String, ShardResult>
where
    RunLocal: FnMut(&S) -> String,
    RemoteFetch: FnMut(&str) -> Option<(Vec<u8>, String)>,
    Clock: FnMut() -> f64,
    Sleep: FnMut(f64),
{
    let mut results = BTreeMap::new();
    let mut seen_ids = BTreeSet::new();
    let mut dup_ids = BTreeSet::new();
    for sh in shards {
        let sid = shard_id_of(sh);
        if sid.trim().is_empty() || !seen_ids.insert(sid.to_string()) {
            dup_ids.insert(sid.to_string());
        }
    }
    for dup in &dup_ids {
        results.insert(
            dup.clone(),
            ShardResult {
                source: "invalid_input".into(),
                sha256: String::new(),
                status: "duplicate_shard".into(),
                reconciled: None,
                late_sha256: None,
            },
        );
    }

    let Some(ref mut fetch) = remote_fetch else {
        for sh in shards {
            let sid = shard_id_of(sh).to_string();
            if dup_ids.contains(&sid) {
                continue;
            }
            let sha = run_local(sh);
            results.insert(
                sid,
                ShardResult {
                    source: "local".into(),
                    sha256: sha,
                    status: "ok".into(),
                    reconciled: None,
                    late_sha256: None,
                },
            );
        }
        return results;
    };

    let raw_budget = expected_sec * deadline_factor;
    let budget = if raw_budget.is_finite() && raw_budget > 0.0 {
        raw_budget
    } else {
        0.0
    };
    let deadline = clock() + budget;
    let mut pending: BTreeMap<String, usize> = shards
        .iter()
        .enumerate()
        .filter_map(|(idx, sh)| {
            let sid = shard_id_of(sh).to_string();
            (!dup_ids.contains(&sid)).then_some((sid, idx))
        })
        .collect();

    while !pending.is_empty() {
        let keys: Vec<String> = pending.keys().cloned().collect();
        for sid in keys {
            if let Some((bytes, sha)) = fetch(&sid) {
                let actual_sha = sha256_hex(&bytes);
                let hash_ok = !bytes.is_empty()
                    && is_valid_sha256(&sha)
                    && actual_sha.eq_ignore_ascii_case(&sha);
                if hash_ok {
                    results.insert(
                        sid.clone(),
                        ShardResult {
                            source: "remote".into(),
                            sha256: actual_sha,
                            status: "ok".into(),
                            reconciled: None,
                            late_sha256: None,
                        },
                    );
                } else {
                    results.insert(
                        sid.clone(),
                        ShardResult {
                            source: "remote".into(),
                            sha256: actual_sha,
                            status: "hash_mismatch".into(),
                            reconciled: None,
                            late_sha256: Some(sha),
                        },
                    );
                }
                pending.remove(&sid);
            }
        }
        if pending.is_empty() || clock() >= deadline {
            break;
        }
        sleep_fn(poll_sec);
    }

    for (sid, idx) in pending {
        let sha = run_local(&shards[idx]);
        results.insert(
            sid,
            ShardResult {
                source: "local_fallback".into(),
                sha256: sha,
                status: "ok".into(),
                reconciled: None,
                late_sha256: None,
            },
        );
    }
    results
}

/// 본 서버가 이미 완료한 조각에 원격 결과가 늦게 도착했을 때 해시를 대조한다 (#703).
pub fn reconcile_late_shard_result<'a>(
    results: &'a mut BTreeMap<String, ShardResult>,
    shard_id: &str,
    late_sha256: &str,
) -> &'a ShardResult {
    if !results.contains_key(shard_id) {
        let status = if is_valid_sha256(late_sha256) {
            "unknown_shard"
        } else {
            "invalid_hash"
        };
        results.insert(
            shard_id.to_string(),
            ShardResult {
                source: "remote_late".into(),
                sha256: late_sha256.to_string(),
                status: status.into(),
                reconciled: Some(status.into()),
                late_sha256: Some(late_sha256.to_string()),
            },
        );
        return results.get(shard_id).unwrap();
    }

    let entry = results.get_mut(shard_id).unwrap();
    if !is_valid_sha256(late_sha256) || !is_valid_sha256(&entry.sha256) {
        entry.status = "invalid_hash".into();
        entry.reconciled = Some("invalid_hash".into());
        entry.late_sha256 = Some(late_sha256.to_string());
        return entry;
    }

    if !entry.sha256.eq_ignore_ascii_case(late_sha256) {
        entry.status = "determinism_failed".into();
        entry.reconciled = Some("mismatch".into());
        entry.late_sha256 = Some(late_sha256.to_string());
    } else if entry.status == "ok" {
        entry.reconciled = Some("matched".into());
    }
    entry
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GpuBatchTask {
    pub batch_id: String,
    pub kind: GpuBatchKind,
    pub item_count: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GpuBatchDispatchResult {
    pub source: String,
    pub status: String,
    pub payload: Vec<u8>,
    pub payload_sha256: String,
    pub audited_items: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audit_failure_reason: Option<String>,
}

/// 원격 GPU 워커 배치(`gpu_earley_batch`, `gpu_cyk_batch`, `gpu_norm_sat_batch`)를 수집하고,
/// 반환 배치마다 `#433` 압축 아카이브 검증 및 무작위 표본(기본 1%) 호스트 CPU 재실행 결정성 감사를 수행한다.
/// - 표본 불일치·페이로드 변조 시: `on_audit_reject` 를 호출해 원격 결과를 즉시 폐기하고 로컬에서 재실행한다(`local_audit_fallback`).
/// - 마감 시한(`expected_sec * deadline_factor`) 초과 시: 대기 없이 로컬에서 즉시 폴백 실행한다(`local_deadline_fallback`).
#[allow(clippy::too_many_arguments)]
pub fn dispatch_gpu_batches<RunLocal, RemoteFetch, VerifyItemCpu, OnReject, Clock, Sleep>(
    tasks: &[GpuBatchTask],
    sample_bps: u32,
    audit_seed: Option<u64>,
    mut run_local: RunLocal,
    mut remote_fetch: Option<RemoteFetch>,
    mut verify_item_cpu: VerifyItemCpu,
    mut on_audit_reject: OnReject,
    expected_sec: f64,
    deadline_factor: f64,
    poll_sec: f64,
    mut clock: Clock,
    mut sleep_fn: Sleep,
) -> BTreeMap<String, GpuBatchDispatchResult>
where
    RunLocal: FnMut(&GpuBatchTask) -> Vec<u8>,
    RemoteFetch: FnMut(&str) -> Option<(Vec<u8>, String)>,
    VerifyItemCpu: FnMut(&GpuBatchTask, &[u8], usize) -> bool,
    OnReject: FnMut(&str, &str),
    Clock: FnMut() -> f64,
    Sleep: FnMut(f64),
{
    let mut results = BTreeMap::new();
    let Some(ref mut fetch) = remote_fetch else {
        for task in tasks {
            let payload = run_local(task);
            let payload_sha256 = sha256_hex(&payload);
            results.insert(
                task.batch_id.clone(),
                GpuBatchDispatchResult {
                    source: "local".into(),
                    status: "ok".into(),
                    payload,
                    payload_sha256,
                    audited_items: 0,
                    audit_failure_reason: None,
                },
            );
        }
        return results;
    };

    let deadline = clock() + (expected_sec * deadline_factor).max(0.0);
    let mut pending: BTreeMap<String, usize> = tasks
        .iter()
        .enumerate()
        .map(|(idx, t)| (t.batch_id.clone(), idx))
        .collect();

    while !pending.is_empty() {
        let keys: Vec<String> = pending.keys().cloned().collect();
        for bid in keys {
            let Some((archive_bytes, archive_sha)) = fetch(&bid) else {
                continue;
            };
            let idx = pending.remove(&bid).unwrap();
            let task = &tasks[idx];

            let unpacked = unpack_gpu_batch_archive(&archive_bytes, &archive_sha);
            let (meta, remote_payload) = match unpacked {
                Ok(pair) => pair,
                Err(err) => {
                    let reason = format!("archive_invalid: {err}");
                    on_audit_reject(&bid, &reason);
                    let local_payload = run_local(task);
                    let payload_sha256 = sha256_hex(&local_payload);
                    results.insert(
                        bid,
                        GpuBatchDispatchResult {
                            source: "local_audit_fallback".into(),
                            status: "ok".into(),
                            payload: local_payload,
                            payload_sha256,
                            audited_items: 0,
                            audit_failure_reason: Some(reason),
                        },
                    );
                    continue;
                }
            };

            if meta.kind != task.kind || (meta.item_count as usize) != task.item_count {
                let reason = format!(
                    "batch_meta_mismatch: expected=({}, {}) actual=({}, {})",
                    task.kind.as_str(),
                    task.item_count,
                    meta.kind.as_str(),
                    meta.item_count
                );
                on_audit_reject(&bid, &reason);
                let local_payload = run_local(task);
                let payload_sha256 = sha256_hex(&local_payload);
                results.insert(
                    bid,
                    GpuBatchDispatchResult {
                        source: "local_audit_fallback".into(),
                        status: "ok".into(),
                        payload: local_payload,
                        payload_sha256,
                        audited_items: 0,
                        audit_failure_reason: Some(reason),
                    },
                );
                continue;
            }

            let item_seed = audit_seed.map(|s| s ^ ((idx as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15)));
            let verdict = audit_gpu_batch_items(task.item_count, sample_bps, item_seed, |item_i| {
                verify_item_cpu(task, &remote_payload, item_i)
            });

            match verdict {
                Ok(AuditVerdict::Passed { checked_indices }) => {
                    results.insert(
                        bid,
                        GpuBatchDispatchResult {
                            source: "remote_gpu".into(),
                            status: "ok".into(),
                            payload_sha256: meta.payload_sha256,
                            payload: remote_payload,
                            audited_items: checked_indices.len(),
                            audit_failure_reason: None,
                        },
                    );
                }
                Ok(AuditVerdict::Failed {
                    checked_indices,
                    mismatched_indices,
                }) => {
                    let reason = format!(
                        "sample_determinism_mismatch: bad_indices={mismatched_indices:?}"
                    );
                    on_audit_reject(&bid, &reason);
                    let local_payload = run_local(task);
                    let payload_sha256 = sha256_hex(&local_payload);
                    results.insert(
                        bid,
                        GpuBatchDispatchResult {
                            source: "local_audit_fallback".into(),
                            status: "ok".into(),
                            payload: local_payload,
                            payload_sha256,
                            audited_items: checked_indices.len(),
                            audit_failure_reason: Some(reason),
                        },
                    );
                }
                Err(seed_err) => {
                    let reason = format!("audit_seed_error: {seed_err}");
                    on_audit_reject(&bid, &reason);
                    let local_payload = run_local(task);
                    let payload_sha256 = sha256_hex(&local_payload);
                    results.insert(
                        bid,
                        GpuBatchDispatchResult {
                            source: "local_audit_fallback".into(),
                            status: "ok".into(),
                            payload: local_payload,
                            payload_sha256,
                            audited_items: 0,
                            audit_failure_reason: Some(reason),
                        },
                    );
                }
            }
        }

        if pending.is_empty() || clock() >= deadline {
            break;
        }
        sleep_fn(poll_sec);
    }

    for (bid, idx) in pending {
        let task = &tasks[idx];
        let local_payload = run_local(task);
        let payload_sha256 = sha256_hex(&local_payload);
        results.insert(
            bid,
            GpuBatchDispatchResult {
                source: "local_deadline_fallback".into(),
                status: "ok".into(),
                payload: local_payload,
                payload_sha256,
                audited_items: 0,
                audit_failure_reason: None,
            },
        );
    }

    results
}

/// 단일 원격 GPU 배치 아카이브를 검증하고 1% 무작위 표본 CPU 결정성 감사를 수행한다.
/// 불일치·변조 시 `on_audit_reject` 를 호출하고 `local_audit_fallback` 으로 폴백(fail-closed)한다.
pub fn verify_and_audit_gpu_batch<RunLocal, VerifyItemCpu, OnReject>(
    task: &GpuBatchTask,
    idx: usize,
    archive_bytes: &[u8],
    archive_sha: &str,
    sample_bps: u32,
    audit_seed: Option<u64>,
    run_local: &RunLocal,
    verify_item_cpu: &VerifyItemCpu,
    on_audit_reject: &OnReject,
) -> GpuBatchDispatchResult
where
    RunLocal: Fn(&GpuBatchTask) -> Vec<u8>,
    VerifyItemCpu: Fn(&GpuBatchTask, &[u8], usize) -> bool,
    OnReject: Fn(&str, &str),
{
    let bid = &task.batch_id;
    let unpacked = unpack_gpu_batch_archive(archive_bytes, archive_sha);
    let (meta, remote_payload) = match unpacked {
        Ok(pair) => pair,
        Err(err) => {
            let reason = format!("archive_invalid: {err}");
            on_audit_reject(bid, &reason);
            let local_payload = run_local(task);
            let payload_sha256 = sha256_hex(&local_payload);
            return GpuBatchDispatchResult {
                source: "local_audit_fallback".into(),
                status: "ok".into(),
                payload: local_payload,
                payload_sha256,
                audited_items: 0,
                audit_failure_reason: Some(reason),
            };
        }
    };

    if meta.kind != task.kind || (meta.item_count as usize) != task.item_count {
        let reason = format!(
            "batch_meta_mismatch: expected=({}, {}) actual=({}, {})",
            task.kind.as_str(),
            task.item_count,
            meta.kind.as_str(),
            meta.item_count
        );
        on_audit_reject(bid, &reason);
        let local_payload = run_local(task);
        let payload_sha256 = sha256_hex(&local_payload);
        return GpuBatchDispatchResult {
            source: "local_audit_fallback".into(),
            status: "ok".into(),
            payload: local_payload,
            payload_sha256,
            audited_items: 0,
            audit_failure_reason: Some(reason),
        };
    }

    let item_seed = audit_seed.map(|s| s ^ ((idx as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15)));
    let verdict = audit_gpu_batch_items(task.item_count, sample_bps, item_seed, |item_i| {
        verify_item_cpu(task, &remote_payload, item_i)
    });

    match verdict {
        Ok(AuditVerdict::Passed { checked_indices }) => GpuBatchDispatchResult {
            source: "remote_gpu".into(),
            status: "ok".into(),
            payload_sha256: meta.payload_sha256,
            payload: remote_payload,
            audited_items: checked_indices.len(),
            audit_failure_reason: None,
        },
        Ok(AuditVerdict::Failed {
            checked_indices,
            mismatched_indices,
        }) => {
            let reason =
                format!("sample_determinism_mismatch: bad_indices={mismatched_indices:?}");
            on_audit_reject(bid, &reason);
            let local_payload = run_local(task);
            let payload_sha256 = sha256_hex(&local_payload);
            GpuBatchDispatchResult {
                source: "local_audit_fallback".into(),
                status: "ok".into(),
                payload: local_payload,
                payload_sha256,
                audited_items: checked_indices.len(),
                audit_failure_reason: Some(reason),
            }
        }
        Err(seed_err) => {
            let reason = format!("audit_seed_error: {seed_err}");
            on_audit_reject(bid, &reason);
            let local_payload = run_local(task);
            let payload_sha256 = sha256_hex(&local_payload);
            GpuBatchDispatchResult {
                source: "local_audit_fallback".into(),
                status: "ok".into(),
                payload: local_payload,
                payload_sha256,
                audited_items: 0,
                audit_failure_reason: Some(reason),
            }
        }
    }
}

/// 원격 GPU 배치를 폴링하는 임계 반환 경로에서 1% CPU 결정성 감사를 비동기로 파이프라이닝한다.
/// 반환 전 모든 비동기 감사 스레드를 합류(join)하므로 불일치 시에도 fail-closed 를 100% 보장한다.
#[allow(clippy::too_many_arguments)]
pub fn dispatch_gpu_batches_pipelined<RunLocal, RemoteFetch, VerifyItemCpu, OnReject, Clock, Sleep>(
    tasks: &[GpuBatchTask],
    sample_bps: u32,
    audit_seed: Option<u64>,
    run_local: RunLocal,
    mut remote_fetch: Option<RemoteFetch>,
    verify_item_cpu: VerifyItemCpu,
    on_audit_reject: OnReject,
    expected_sec: f64,
    deadline_factor: f64,
    poll_sec: f64,
    mut clock: Clock,
    mut sleep_fn: Sleep,
) -> BTreeMap<String, GpuBatchDispatchResult>
where
    RunLocal: Fn(&GpuBatchTask) -> Vec<u8> + Sync,
    RemoteFetch: FnMut(&str) -> Option<(Vec<u8>, String)>,
    VerifyItemCpu: Fn(&GpuBatchTask, &[u8], usize) -> bool + Sync,
    OnReject: Fn(&str, &str) + Sync,
    Clock: FnMut() -> f64,
    Sleep: FnMut(f64),
{
    let mut results = BTreeMap::new();
    let Some(ref mut fetch) = remote_fetch else {
        for task in tasks {
            let payload = run_local(task);
            let payload_sha256 = sha256_hex(&payload);
            results.insert(
                task.batch_id.clone(),
                GpuBatchDispatchResult {
                    source: "local".into(),
                    status: "ok".into(),
                    payload,
                    payload_sha256,
                    audited_items: 0,
                    audit_failure_reason: None,
                },
            );
        }
        return results;
    };

    let deadline = clock() + (expected_sec * deadline_factor).max(0.0);
    let mut pending: BTreeMap<String, usize> = tasks
        .iter()
        .enumerate()
        .map(|(idx, t)| (t.batch_id.clone(), idx))
        .collect();

    let (audit_tx, audit_rx) = std::sync::mpsc::channel::<(String, GpuBatchDispatchResult)>();
    let run_local_ref = &run_local;
    let verify_ref = &verify_item_cpu;
    let reject_ref = &on_audit_reject;

    std::thread::scope(|scope| {
        let mut handles = Vec::new();
        while !pending.is_empty() {
            let keys: Vec<String> = pending.keys().cloned().collect();
            for bid in keys {
                let Some((archive_bytes, archive_sha)) = fetch(&bid) else {
                    continue;
                };
                let idx = pending.remove(&bid).unwrap();
                let task = &tasks[idx];
                let tx = audit_tx.clone();
                handles.push(scope.spawn(move || {
                    let res = verify_and_audit_gpu_batch(
                        task,
                        idx,
                        &archive_bytes,
                        &archive_sha,
                        sample_bps,
                        audit_seed,
                        run_local_ref,
                        verify_ref,
                        reject_ref,
                    );
                    let _ = tx.send((bid, res));
                }));
            }

            if pending.is_empty() || clock() >= deadline {
                break;
            }
            sleep_fn(poll_sec);
        }

        // 마감 초과 미수신 배치는 로컬 폴백 실행 (백그라운드 감사와 병렬 수행)
        for (bid, idx) in pending {
            let task = &tasks[idx];
            let local_payload = run_local_ref(task);
            let payload_sha256 = sha256_hex(&local_payload);
            results.insert(
                bid,
                GpuBatchDispatchResult {
                    source: "local_deadline_fallback".into(),
                    status: "ok".into(),
                    payload: local_payload,
                    payload_sha256,
                    audited_items: 0,
                    audit_failure_reason: None,
                },
            );
        }

        for h in handles {
            let _ = h.join();
        }
        drop(audit_tx);
        for (bid, res) in audit_rx {
            results.insert(bid, res);
        }
    });

    results
}

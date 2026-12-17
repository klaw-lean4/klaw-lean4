//! 문장층(sem) 조각 원격 위임·합치기 시한·늦은 결과 해시 대조 (#278, #703).

use crate::cas::{is_valid_sha256, sha256_hex};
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

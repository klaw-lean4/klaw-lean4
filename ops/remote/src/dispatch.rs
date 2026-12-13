//! 문장층(sem) 조각 원격 위임·합치기 시한·늦은 결과 해시 대조 (#278).

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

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
    let Some(ref mut fetch) = remote_fetch else {
        for sh in shards {
            let sid = shard_id_of(sh).to_string();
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

    let deadline = clock() + (expected_sec * deadline_factor).max(0.0);
    let mut pending: BTreeMap<String, usize> = shards
        .iter()
        .enumerate()
        .map(|(idx, sh)| (shard_id_of(sh).to_string(), idx))
        .collect();

    while !pending.is_empty() {
        let keys: Vec<String> = pending.keys().cloned().collect();
        for sid in keys {
            if let Some((_bytes, sha)) = fetch(&sid) {
                results.insert(
                    sid.clone(),
                    ShardResult {
                        source: "remote".into(),
                        sha256: sha,
                        status: "ok".into(),
                        reconciled: None,
                        late_sha256: None,
                    },
                );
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

/// 본 서버가 이미 완료한 조각에 원격 결과가 늦게 도착했을 때 해시를 대조한다.
pub fn reconcile_late_shard_result<'a>(
    results: &'a mut BTreeMap<String, ShardResult>,
    shard_id: &str,
    late_sha256: &str,
) -> &'a ShardResult {
    let entry = results.entry(shard_id.to_string()).or_insert_with(|| ShardResult {
        source: "remote_late".into(),
        sha256: late_sha256.to_string(),
        status: "ok".into(),
        reconciled: None,
        late_sha256: None,
    });
    if entry.source != "remote_late" {
        if entry.sha256 == late_sha256 {
            entry.reconciled = Some("matched".into());
        } else {
            entry.status = "determinism_failed".into();
            entry.reconciled = Some("mismatch".into());
            entry.late_sha256 = Some(late_sha256.to_string());
        }
    }
    entry
}

#!/usr/bin/env python3
"""원격 빌드 워커 코디네이터: 임대·하트비트·재큐(#276), 자원 매칭·현황판 요약(#280).

- 줄 상태(대기·임대·완료·워커)는 디스크(`state.json`)에 원자적으로 영속화해 재시작해도 이어진다.
- 워커가 pull로 일을 요청할 때 입력 고정값(#279)과 자원(CPU·메모리·GPU)을 함께 매칭한다.
- 임대는 기본 5분(300초) 유효하며 1분마다 하트비트로 갱신한다. 만료되면 자동으로 재큐한다.
- 현황판 요약(`workers.json`)에는 워커 별칭과 상태만 남긴다(주소·사양·사람 정보 제외).
"""
from __future__ import annotations

import contextlib
import fcntl
import json
import os
import secrets
import time
from pathlib import Path

from .cas import ContentStore
from .pinning import InputPin, verify_pin


DEFAULT_LEASE_TTL = 300.0      # 5분 동안 하트비트 없으면 재큐
DEFAULT_HEARTBEAT_SEC = 60.0   # 1분마다 하트비트 갱신
DEFAULT_OFFLINE_SEC = 300.0    # 5분 이상 무응답이면 오프라인 표시


class Coordinator:
    """디스크 영속 원격 워커 코디네이터."""

    def __init__(
        self,
        root: str | Path,
        *,
        lease_ttl: float = DEFAULT_LEASE_TTL,
        offline_sec: float = DEFAULT_OFFLINE_SEC,
    ):
        self.root = Path(root)
        self.root.mkdir(parents=True, exist_ok=True)
        self.state_path = self.root / "state.json"
        self.workers_summary_path = self.root / "workers.json"
        self.lock_path = self.root / ".lock"
        self.store = ContentStore(self.root / "cas")
        self.lease_ttl = lease_ttl
        self.offline_sec = offline_sec

    @contextlib.contextmanager
    def _locked_state(self):
        with self.lock_path.open("a+", encoding="utf-8") as lf:
            fcntl.flock(lf.fileno(), fcntl.LOCK_EX)
            try:
                if self.state_path.is_file():
                    state = json.loads(self.state_path.read_text(encoding="utf-8"))
                else:
                    state = {"jobs": {}, "workers": {}}
                yield state
                tmp = self.state_path.with_suffix(".tmp")
                tmp.write_text(json.dumps(state, ensure_ascii=False, sort_keys=True), encoding="utf-8")
                os.replace(tmp, self.state_path)
            finally:
                fcntl.flock(lf.fileno(), fcntl.LOCK_UN)

    def _write_worker_summary_unlocked(self, state: dict, now: float) -> list[dict[str, object]]:
        leased_by: dict[str, int] = {}
        for j in state["jobs"].values():
            if j.get("state") == "leased" and j.get("lease"):
                w = j["lease"]["worker"]
                leased_by[w] = leased_by.get(w, 0) + 1
        rows: list[dict[str, object]] = []
        for alias in sorted(state["workers"]):
            w = state["workers"][alias]
            last_seen = float(w.get("last_seen", 0.0))
            online = (now - last_seen) < self.offline_sec
            rows.append(
                {
                    "alias": alias,
                    "online": online,
                    "last_seen": last_seen,
                    "leases": leased_by.get(alias, 0),
                    "buffered": int(w.get("buffered", 0)),
                    "idle_reason": str(w.get("idle_reason", "")),
                }
            )
        tmp = self.workers_summary_path.with_suffix(".tmp")
        tmp.write_text(
            json.dumps({"updated_at": now, "workers": rows}, ensure_ascii=False, sort_keys=True),
            encoding="utf-8",
        )
        os.replace(tmp, self.workers_summary_path)
        return rows

    def enqueue_job(
        self,
        job_id: str,
        shard_id: str,
        pin: InputPin,
        *,
        req_cpu: float = 1.0,
        req_mem_mb: int = 1024,
        req_gpu: bool = False,
        coordinator_only: bool = False,
        payload: dict[str, object] | None = None,
        now: float | None = None,
    ) -> dict[str, object]:
        t = time.time() if now is None else now
        with self._locked_state() as st:
            job = {
                "job_id": job_id,
                "shard_id": shard_id,
                "pin": pin.to_dict(),
                "req_cpu": float(req_cpu),
                "req_mem_mb": int(req_mem_mb),
                "req_gpu": bool(req_gpu),
                "coordinator_only": bool(coordinator_only),
                "payload": payload or {},
                "state": "queued",
                "lease": None,
                "result_sha": None,
                "alt_shas": [],
                "attempts": 0,
                "created_at": t,
                "updated_at": t,
            }
            st["jobs"][job_id] = job
            return dict(job)

    def _reap_expired_unlocked(self, state: dict, now: float) -> list[str]:
        requeued: list[str] = []
        for jid, job in state["jobs"].items():
            if job.get("state") == "leased" and job.get("lease"):
                if float(job["lease"]["expires_at"]) <= now:
                    job["state"] = "queued"
                    job["lease"] = None
                    job["updated_at"] = now
                    requeued.append(jid)
        return requeued

    def reap_expired(self, *, now: float | None = None) -> list[str]:
        t = time.time() if now is None else now
        with self._locked_state() as st:
            requeued = self._reap_expired_unlocked(st, t)
            self._write_worker_summary_unlocked(st, t)
            return requeued

    def report_worker(
        self,
        alias: str,
        *,
        cpu: float = 1.0,
        mem_mb: int = 1024,
        gpu: bool = False,
        pin: InputPin | None = None,
        idle_reason: str = "",
        buffered: int = 0,
        now: float | None = None,
    ) -> None:
        t = time.time() if now is None else now
        with self._locked_state() as st:
            st["workers"][alias] = {
                "alias": alias,
                "cpu": float(cpu),
                "mem_mb": int(mem_mb),
                "gpu": bool(gpu),
                "pin": pin.to_dict() if pin else {},
                "idle_reason": idle_reason,
                "buffered": int(buffered),
                "last_seen": t,
            }
            self._write_worker_summary_unlocked(st, t)

    def request_lease(
        self,
        alias: str,
        worker_pin: InputPin,
        *,
        cpu: float,
        mem_mb: int,
        gpu: bool = False,
        buffered: int = 0,
        now: float | None = None,
    ) -> dict[str, object]:
        """원격 워커가 실행 가능한 작업 하나를 pull로 임대 요청한다."""
        t = time.time() if now is None else now
        with self._locked_state() as st:
            self._reap_expired_unlocked(st, t)
            st["workers"][alias] = {
                "alias": alias,
                "cpu": float(cpu),
                "mem_mb": int(mem_mb),
                "gpu": bool(gpu),
                "pin": worker_pin.to_dict(),
                "idle_reason": "",
                "buffered": int(buffered),
                "last_seen": t,
            }

            rejections: list[dict[str, object]] = []
            for jid in sorted(st["jobs"]):
                job = st["jobs"][jid]
                if job.get("state") != "queued":
                    continue
                if job.get("coordinator_only"):
                    rejections.append({"job_id": jid, "reason": "coordinator_only"})
                    continue
                job_pin = InputPin.from_dict(job["pin"])
                ok_pin, diffs = verify_pin(worker_pin, job_pin)
                if not ok_pin:
                    rejections.append({"job_id": jid, "reason": "pin_mismatch", "diffs": diffs})
                    continue
                if cpu < float(job["req_cpu"]) or mem_mb < int(job["req_mem_mb"]) or (job["req_gpu"] and not gpu):
                    rejections.append({"job_id": jid, "reason": "insufficient_resources"})
                    continue

                token = secrets.token_hex(12)
                lease = {
                    "worker": alias,
                    "token": token,
                    "leased_at": t,
                    "last_heartbeat": t,
                    "expires_at": t + self.lease_ttl,
                }
                job["state"] = "leased"
                job["lease"] = lease
                job["attempts"] = int(job.get("attempts", 0)) + 1
                job["updated_at"] = t
                self._write_worker_summary_unlocked(st, t)
                return {"ok": True, "job": dict(job), "lease": lease}

            self._write_worker_summary_unlocked(st, t)
            return {"ok": False, "job": None, "rejections": rejections}

    def heartbeat(
        self,
        job_id: str,
        token: str,
        *,
        buffered: int = 0,
        now: float | None = None,
    ) -> dict[str, object]:
        t = time.time() if now is None else now
        with self._locked_state() as st:
            job = st["jobs"].get(job_id)
            if not job or job.get("state") != "leased" or not job.get("lease"):
                return {"ok": False, "reason": "not_leased"}
            if job["lease"]["token"] != token:
                return {"ok": False, "reason": "invalid_token"}
            if float(job["lease"]["expires_at"]) <= t:
                job["state"] = "queued"
                job["lease"] = None
                job["updated_at"] = t
                self._write_worker_summary_unlocked(st, t)
                return {"ok": False, "reason": "expired"}
            job["lease"]["last_heartbeat"] = t
            job["lease"]["expires_at"] = t + self.lease_ttl
            job["updated_at"] = t
            alias = job["lease"]["worker"]
            if alias in st["workers"]:
                st["workers"][alias]["last_seen"] = t
                st["workers"][alias]["buffered"] = int(buffered)
            self._write_worker_summary_unlocked(st, t)
            return {"ok": True, "expires_at": job["lease"]["expires_at"]}

    def submit_result(
        self,
        job_id: str,
        worker_alias: str,
        worker_pin: InputPin,
        data: bytes,
        expected_sha256: str,
        *,
        now: float | None = None,
    ) -> dict[str, object]:
        """조각 결과를 받는다. 임대 만료 뒤에 도착해도 입력 고정값과 해시가 맞으면 수용한다."""
        t = time.time() if now is None else now
        with self._locked_state() as st:
            job = st["jobs"].get(job_id)
            if not job:
                return {"ok": False, "status": "rejected", "reason": "unknown_job"}
            job_pin = InputPin.from_dict(job["pin"])
            ok_pin, diffs = verify_pin(worker_pin, job_pin)
            if not ok_pin:
                return {"ok": False, "status": "rejected", "reason": "pin_mismatch", "diffs": diffs}

            res = self.store.put_result(job["shard_id"], data, expected_sha256, worker=worker_alias)
            if res["status"] == "rejected":
                return res

            if res["status"] == "determinism_failed":
                job["state"] = "determinism_failed"
                job["alt_shas"] = list(res["shas"])
            else:
                job["state"] = "done"
                job["result_sha"] = expected_sha256
                job["alt_shas"] = list(res["shas"])
            job["lease"] = None
            job["updated_at"] = t
            if worker_alias in st["workers"]:
                st["workers"][worker_alias]["last_seen"] = t
            self._write_worker_summary_unlocked(st, t)
            return res

    def get_job(self, job_id: str) -> dict[str, object] | None:
        with self._locked_state() as st:
            j = st["jobs"].get(job_id)
            return dict(j) if j else None

    def worker_summary(self, *, now: float | None = None) -> list[dict[str, object]]:
        t = time.time() if now is None else now
        with self._locked_state() as st:
            self._reap_expired_unlocked(st, t)
            return self._write_worker_summary_unlocked(st, t)

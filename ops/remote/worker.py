#!/usr/bin/env python3
"""원격 빌드 워커 에이전트 (#276, #277, #279, #280).

- 입장 조건(허용 시간대, CPU 사용률, 남은 디스크, 스냅샷 동기화 상태)을 스스로 점검한다.
- 코디네이터가 오프라인이면 받은 일만 끝내고 결과를 로컬 버퍼(`ResultBuffer`)에 쌓는다.
- 복귀하면 버퍼를 먼저 비우고(해시 확인 뒤 삭제) 새 일을 받는다.
"""
from __future__ import annotations

import dataclasses
import shutil
from pathlib import Path
from typing import Callable

from .cas import ResultBuffer, pack_result_dir
from .coordinator import Coordinator
from .pinning import InputPin, is_syncing


@dataclasses.dataclass
class AdmissionPolicy:
    """워커가 스스로 일을 요청해도 되는지 판단하는 입장 조건."""
    allowed_hours: tuple[int, ...] | None = None  # 예: (0,1,2,3,4,5,22,23). None이면 전 시간대
    max_cpu_pct: float = 80.0
    min_disk_gb: float = 10.0

    def check(
        self,
        *,
        hour: int,
        cpu_pct: float,
        free_disk_gb: float,
        syncing: bool,
    ) -> tuple[bool, str]:
        if syncing:
            return False, "스냅샷 동기화 중"
        if self.allowed_hours is not None and hour not in self.allowed_hours:
            return False, f"허용 시간대 아님({hour}시)"
        if cpu_pct > self.max_cpu_pct:
            return False, f"CPU 사용률 높음({cpu_pct:.0f}%)"
        if free_disk_gb < self.min_disk_gb:
            return False, f"남은 디스크 부족({free_disk_gb:.1f}GB)"
        return True, ""


def disk_free_gb(path: str | Path) -> float:
    st = shutil.disk_usage(path)
    return st.free / (1024 ** 3)


class RemoteWorker:
    """pull 기반 원격 워커."""

    def __init__(
        self,
        alias: str,
        *,
        cpu: float,
        mem_mb: int,
        gpu: bool = False,
        snap_dir: str | Path,
        buffer_dir: str | Path,
        pin: InputPin,
        policy: AdmissionPolicy | None = None,
    ):
        self.alias = alias
        self.cpu = cpu
        self.mem_mb = mem_mb
        self.gpu = gpu
        self.snap_dir = Path(snap_dir)
        self.buffer = ResultBuffer(buffer_dir)
        self.pin = pin
        self.policy = policy or AdmissionPolicy()

    def can_request_work(
        self,
        *,
        hour: int = 0,
        cpu_pct: float = 0.0,
        free_disk_gb: float | None = None,
    ) -> tuple[bool, str]:
        free_gb = disk_free_gb(self.buffer.root) if free_disk_gb is None else free_disk_gb
        return self.policy.check(
            hour=hour,
            cpu_pct=cpu_pct,
            free_disk_gb=free_gb,
            syncing=is_syncing(self.snap_dir),
        )

    def flush_buffer(
        self,
        coordinator: Coordinator,
        *,
        now: float | None = None,
    ) -> tuple[int, int]:
        def _upload(rec: dict[str, object], data: bytes) -> dict[str, object]:
            rec_pin = InputPin.from_dict(rec["pin"])  # type: ignore[arg-type]
            return coordinator.submit_result(
                str(rec["job_id"]),
                self.alias,
                rec_pin,
                data,
                str(rec["sha256"]),
                now=now,
            )

        return self.buffer.flush(_upload)

    def step(
        self,
        coordinator: Coordinator | None,
        run_shard_fn: Callable[[dict[str, object], Path], None],
        work_dir: str | Path,
        *,
        hour: int = 0,
        cpu_pct: float = 0.0,
        free_disk_gb: float | None = None,
        now: float | None = None,
        coordinator_online: bool = True,
    ) -> dict[str, object]:
        """워커 1사이클: (1) 버퍼 비우기 (2) 입장 조건 확인 (3) 임대 요청 및 실행·업로드."""
        if coordinator is None or not coordinator_online:
            return {"status": "coordinator_offline", "buffered": self.buffer.count()}

        if self.buffer.count() > 0:
            sent, rem = self.flush_buffer(coordinator, now=now)
            if rem > 0:
                return {"status": "buffer_pending", "sent": sent, "buffered": rem}

        ok_admit, reason = self.can_request_work(
            hour=hour,
            cpu_pct=cpu_pct,
            free_disk_gb=free_disk_gb,
        )
        if not ok_admit:
            coordinator.report_worker(
                self.alias,
                cpu=self.cpu,
                mem_mb=self.mem_mb,
                gpu=self.gpu,
                pin=self.pin,
                idle_reason=reason,
                buffered=self.buffer.count(),
                now=now,
            )
            return {"status": "idle", "reason": reason}

        lease_resp = coordinator.request_lease(
            self.alias,
            self.pin,
            cpu=self.cpu,
            mem_mb=self.mem_mb,
            gpu=self.gpu,
            buffered=self.buffer.count(),
            now=now,
        )
        if not lease_resp.get("ok"):
            return {"status": "no_work", "rejections": lease_resp.get("rejections", [])}

        job = lease_resp["job"]
        out_dir = Path(work_dir) / str(job["shard_id"])
        out_dir.mkdir(parents=True, exist_ok=True)
        run_shard_fn(job, out_dir)
        data, sha = pack_result_dir(out_dir)

        try:
            resp = coordinator.submit_result(
                str(job["job_id"]),
                self.alias,
                self.pin,
                data,
                sha,
                now=now,
            )
            return {"status": "submitted", "job_id": job["job_id"], "result": resp}
        except Exception:
            self.buffer.enqueue(str(job["job_id"]), str(job["shard_id"]), self.pin.to_dict(), data, sha)
            return {"status": "buffered", "job_id": job["job_id"], "buffered": self.buffer.count()}

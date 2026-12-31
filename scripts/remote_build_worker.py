#!/usr/bin/env python3
"""코퍼스 빌드 원격 워커 코디네이터/워커 (표준 라이브러리만 사용).

작업 단위는 (단계, 샤드) 쌍이다. 코디네이터가 lease 를 발급하고, 워커는
산출물과 파일별 sha256 매니페스트를 스테이징 디렉터리에 제출하며,
코디네이터는 전건 검증을 통과한 결과만 원자적 rename 으로 주입한다.

설계 원칙 (우선순위 순):
  1. 과소 무효화 0 — gpu 의존 단계를 gpu 무관으로 선언하면 거부하고,
     모르는 단계는 gpu 무관으로 정규화하지 않는다. 해시·완전성·작업
     바인딩 중 하나라도 어긋나면 주입하지 않는다.
  2. 재개 가능성 — lease 만료 시 재배정하고, 만료된 워커의 늦은 결과는
     fencing 토큰으로 거부한다. 부분 기록은 신뢰하지 않는다.
  3. 속도 — 위 둘을 해치지 않는 범위에서만.

전송 암호화·인증은 SSH/rsync 에 위임한다. 이 스크립트는 네트워크
리스너를 열지 않으며, 워커 식별은 이름만 쓴다. 코디네이터 상태
디렉터리가 유일한 권위 상태이고 코디네이터만 쓴다.

상태 배치 (코디네이터 루트 아래):
  jobs/<job_id>.json              작업 명세와 상태
  leases/<worker>/<job_id>.json   워커별 lease 파일 (원자적 rename 기록)
  .coordinator.lock               배타 잠금 파일

스테이징 배치 (워커 제출, 코디네이터 수신):
  <staging>/result/<산출물...>    기대 산출물과 정확히 일치해야 한다
  <staging>/result-manifest.json  파일별 sha256·크기와 작업 바인딩
"""

from __future__ import annotations

import argparse
import errno
import hashlib
import hmac
import json
import os
import re
import secrets
import shutil
import subprocess
import sys
import threading
import time
from contextlib import contextmanager
from pathlib import Path

try:
    import fcntl
except ImportError:  # pragma: no cover - POSIX 전용 도구다
    fcntl = None

SCHEMA = 1
MANIFEST_NAME = "result-manifest.json"
RESULT_DIR_NAME = "result"

# 단계 이름은 crates/klaw-build 의 StageSigs::sig_for_stage 가 쓰는 이름을
# 따른다. gpu 차원이 단계 서명에 직접 들어가거나(emit/sem/norm_checks/
# state) gpu 의존 단계를 경유해 전이적으로 들어가는(shards) 단계는
# gpu 의존이다. parse/resolve/incremental/check/tables 서명에는 gpu
# 차원이 들어가지 않는다.
GPU_INDEPENDENT_STAGES = frozenset(
    {"parse", "resolve", "incremental", "check", "tables"}
)
GPU_DEPENDENT_STAGES = frozenset({"emit", "sem", "norm_checks", "shards", "state"})
GPU_MODES = frozenset({"off", "local", "cuda", "rocm", "wgpu", "remote", "auto"})

_TOKEN_RE = re.compile(r"^[a-z][a-z0-9_-]{0,63}$")
_WORKER_RE = re.compile(r"^[a-z][a-z0-9_-]{0,31}$")
_JOB_ID_RE = re.compile(r"^[a-z][a-z0-9_-]{0,95}$")
_FIELD_VALUE_RE = re.compile(r"^[A-Za-z0-9][A-Za-z0-9._:+-]{0,127}$")
_SHA256_RE = re.compile(r"^[0-9a-f]{64}$")

_SPEC_KEYS = frozenset(
    {
        "schema",
        "job_id",
        "stage",
        "shard",
        "gpu",
        "gpu_dependent",
        "slice_fields",
        "target_slice_key",
        "input_hashes",
        "expected_outputs",
        "expected_output_hashes",
        "command",
    }
)


class WorkerError(Exception):
    """운영 오류. 상태 변경 없이 호출자에게 보고한다."""


class ValidationError(WorkerError):
    """명세·입력 검증 실패."""


class LeaseError(WorkerError):
    """lease 충돌·만료·토큰 불일치. 현재 lease 는 건드리지 않는다."""


class RejectError(WorkerError):
    """현재 lease 보유자의 결과가 검증에 실패해 거부·재배정 대상이다."""


# ---------------------------------------------------------------------------
# 기본 유틸리티
# ---------------------------------------------------------------------------


def canonical_json(obj) -> bytes:
    return json.dumps(
        obj, sort_keys=True, separators=(",", ":"), ensure_ascii=False
    ).encode("utf-8")


def sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1024 * 1024), b""):
            h.update(chunk)
    return h.hexdigest()


def _is_int(value) -> bool:
    """bool 은 int 의 서브클래스라 True == 1 로 검사를 우회하므로 제외한다."""
    return isinstance(value, int) and not isinstance(value, bool)


def _is_positive_number(value) -> bool:
    return (
        isinstance(value, (int, float))
        and not isinstance(value, bool)
        and value > 0
        and value not in (float("inf"), float("-inf"))
        and value == value  # NaN 거부
    )


# 디렉터리 fsync 를 지원하지 않는 파일시스템이 돌려주는 errno 만 용인한다.
# EIO/ENOSPC 같은 실제 내구성 오류는 삼키지 않고 전파한다 (INV-07).
_FSYNC_DIR_UNSUPPORTED = frozenset(
    e
    for e in (
        getattr(errno, "EINVAL", None),
        getattr(errno, "ENOTSUP", None),
        getattr(errno, "EOPNOTSUPP", None),
    )
    if e is not None
)


def _fsync_dir(path: Path) -> None:
    try:
        fd = os.open(path, os.O_RDONLY)
    except OSError as e:
        if e.errno in _FSYNC_DIR_UNSUPPORTED:
            return
        raise
    try:
        os.fsync(fd)
    except OSError as e:
        if e.errno not in _FSYNC_DIR_UNSUPPORTED:
            raise
    finally:
        os.close(fd)


def atomic_write_json(path: Path, obj) -> None:
    """같은 디렉터리 임시 파일 + fsync + rename 으로 원자적으로 기록한다."""
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp = path.parent / f".{path.name}.tmp-{os.getpid()}-{secrets.token_hex(6)}"
    data = json.dumps(obj, sort_keys=True, ensure_ascii=False, indent=1).encode(
        "utf-8"
    )
    fd = os.open(tmp, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    try:
        with os.fdopen(fd, "wb") as f:
            f.write(data)
            f.write(b"\n")
            f.flush()
            os.fsync(f.fileno())
        os.replace(tmp, path)
    except BaseException:
        try:
            os.unlink(tmp)
        except OSError:
            pass
        raise
    _fsync_dir(path.parent)


def read_json_file(path: Path, what: str):
    try:
        with open(path, "rb") as f:
            return json.loads(f.read().decode("utf-8"))
    except FileNotFoundError:
        raise WorkerError(f"{what} 파일이 없습니다") from None
    except (OSError, UnicodeDecodeError, json.JSONDecodeError) as e:
        raise WorkerError(f"{what} 파일을 읽을 수 없습니다: {e.__class__.__name__}") from None


def validate_rel_path(value, what: str) -> str:
    if not isinstance(value, str) or not value:
        raise ValidationError(f"{what}는 비어 있지 않은 상대 경로여야 합니다")
    if "\\" in value or "\x00" in value or value.startswith("/"):
        raise ValidationError(f"{what}에 허용되지 않는 경로가 있습니다: {value!r}")
    parts = value.split("/")
    if any(p in ("", ".", "..") for p in parts):
        raise ValidationError(f"{what}에 허용되지 않는 경로가 있습니다: {value!r}")
    return value


def validate_worker_name(worker) -> str:
    if not isinstance(worker, str) or not _WORKER_RE.match(worker):
        raise ValidationError(
            "워커 이름은 소문자·숫자·'-'·'_' 토큰이어야 합니다 (주소 금지)"
        )
    return worker


def _validate_sha256(value, what: str) -> str:
    if not isinstance(value, str) or not _SHA256_RE.match(value):
        raise ValidationError(f"{what}는 소문자 64자리 sha256 hex 여야 합니다")
    return value


# ---------------------------------------------------------------------------
# 작업 명세 정규화 (gpu 차원 정규화 포함)
# ---------------------------------------------------------------------------


def resolve_gpu_dependent(stage: str, declared) -> bool:
    """단계의 gpu 의존성을 확정한다. 모순 선언은 과소 무효화라 거부한다."""
    if declared is not None and not isinstance(declared, bool):
        raise ValidationError("gpu_dependent 는 bool 이어야 합니다")
    if stage in GPU_DEPENDENT_STAGES:
        if declared is False:
            raise ValidationError(
                f"단계 {stage} 는 gpu 의존 단계라 gpu_dependent=false 로 "
                "선언할 수 없습니다 (과소 무효화 방지)"
            )
        return True
    if stage in GPU_INDEPENDENT_STAGES:
        # 보수적으로 gpu 의존으로 선언하는 것은 허용한다 (과잉 무효화).
        return bool(declared)
    if declared is None:
        raise ValidationError(
            f"모르는 단계 {stage} 는 gpu_dependent 를 명시해야 합니다"
        )
    if declared is False:
        raise ValidationError(
            f"모르는 단계 {stage} 를 gpu 무관으로 선언할 수 없습니다 "
            "(과소 무효화 방지)"
        )
    return True


def normalize_job_spec(raw) -> dict:
    """원시 명세를 검증하고 정규화된 명세 dict 를 반환한다.

    gpu 무관 단계는 slice_fields 의 gpu 차원을 'any' 로 정규화하므로
    gpu off 로 제작한 결과와 gpu auto 드라이버의 작업이 같은
    normalized_slice_key·job_id 를 갖는다. gpu 의존 단계는 실제 gpu
    모드를 그대로 키에 넣는다.
    """
    if not isinstance(raw, dict):
        raise ValidationError("작업 명세는 JSON 객체여야 합니다")
    unknown = set(raw) - _SPEC_KEYS
    if unknown:
        raise ValidationError(f"작업 명세에 모르는 필드가 있습니다: {sorted(unknown)}")
    schema = raw.get("schema", SCHEMA)
    if not _is_int(schema) or schema != SCHEMA:
        raise ValidationError(f"지원하지 않는 명세 schema: {schema!r}")

    stage = raw.get("stage")
    if not isinstance(stage, str) or not _TOKEN_RE.match(stage):
        raise ValidationError("stage 는 소문자 토큰이어야 합니다")
    shard = raw.get("shard")
    if not isinstance(shard, str) or not _TOKEN_RE.match(shard):
        raise ValidationError("shard 는 소문자 토큰이어야 합니다 (예: p04)")

    gpu_dependent = resolve_gpu_dependent(stage, raw.get("gpu_dependent"))

    slice_fields = raw.get("slice_fields")
    if not isinstance(slice_fields, dict) or not slice_fields:
        raise ValidationError("slice_fields 는 비어 있지 않은 객체여야 합니다")
    fields = {}
    for key, value in slice_fields.items():
        if not isinstance(key, str) or not _TOKEN_RE.match(key):
            raise ValidationError(f"slice_fields 키가 토큰이 아닙니다: {key!r}")
        if not isinstance(value, str) or not _FIELD_VALUE_RE.match(value):
            raise ValidationError(
                f"slice_fields[{key}] 는 경로가 아닌 불투명 토큰이어야 합니다 "
                "(출력·스토어 차원은 해시 등 토큰으로 넘기세요)"
            )
        fields[key] = value

    gpu = raw.get("gpu", fields.get("gpu"))
    if gpu is None:
        raise ValidationError("gpu 차원을 명시해야 합니다 (gpu 필드 또는 slice_fields.gpu)")
    if "gpu" in fields and raw.get("gpu") is not None and fields["gpu"] != raw["gpu"]:
        raise ValidationError("gpu 필드와 slice_fields.gpu 가 다릅니다")
    if gpu == "any":
        if gpu_dependent:
            raise ValidationError("gpu 의존 단계는 gpu=any 로 정규화할 수 없습니다")
    elif gpu not in GPU_MODES:
        raise ValidationError(f"모르는 gpu 모드: {gpu!r}")

    normalized_fields = dict(fields)
    normalized_fields["gpu"] = gpu if gpu_dependent else "any"
    normalized_slice_key = sha256_bytes(
        canonical_json(
            {
                "schema": SCHEMA,
                "stage": stage,
                "shard": shard,
                "fields": normalized_fields,
            }
        )
    )

    target_slice_key = raw.get("target_slice_key")
    if target_slice_key is not None:
        _validate_sha256(target_slice_key, "target_slice_key")

    input_hashes_raw = raw.get("input_hashes")
    if not isinstance(input_hashes_raw, dict) or not input_hashes_raw:
        raise ValidationError(
            "input_hashes 는 비어 있지 않은 객체여야 합니다 (INV-03 공허 통과 금지)"
        )
    input_hashes = {}
    for name, digest in input_hashes_raw.items():
        validate_rel_path(name, "input_hashes 키")
        input_hashes[name] = _validate_sha256(digest, f"input_hashes[{name}]")
    input_digest = sha256_bytes(canonical_json(input_hashes))

    expected_raw = raw.get("expected_outputs")
    if not isinstance(expected_raw, list) or not expected_raw:
        raise ValidationError(
            "expected_outputs 는 비어 있지 않은 목록이어야 합니다 (INV-03)"
        )
    expected_outputs = []
    for item in expected_raw:
        validate_rel_path(item, "expected_outputs")
        if item == MANIFEST_NAME:
            raise ValidationError(f"expected_outputs 에 예약 이름 {MANIFEST_NAME} 를 쓸 수 없습니다")
        expected_outputs.append(item)
    if len(set(expected_outputs)) != len(expected_outputs):
        raise ValidationError("expected_outputs 에 중복이 있습니다")
    expected_outputs.sort()

    expected_hashes_raw = raw.get("expected_output_hashes") or {}
    if not isinstance(expected_hashes_raw, dict):
        raise ValidationError("expected_output_hashes 는 객체여야 합니다")
    expected_output_hashes = {}
    for name, digest in expected_hashes_raw.items():
        if name not in expected_outputs:
            raise ValidationError(
                f"expected_output_hashes 키가 expected_outputs 에 없습니다: {name}"
            )
        expected_output_hashes[name] = _validate_sha256(
            digest, f"expected_output_hashes[{name}]"
        )

    command = raw.get("command")
    if command is not None:
        if (
            not isinstance(command, list)
            or not command
            or any(not isinstance(c, str) or not c or "\x00" in c for c in command)
        ):
            raise ValidationError("command 는 비어 있지 않은 문자열 argv 목록이어야 합니다")

    job_id = raw.get("job_id")
    if job_id is None:
        identity = {
            "stage": stage,
            "shard": shard,
            "normalized_slice_key": normalized_slice_key,
            "input_digest": input_digest,
            "expected_outputs": expected_outputs,
            "expected_output_hashes": expected_output_hashes,
        }
        job_id = f"{stage}-{shard}-{sha256_bytes(canonical_json(identity))[:16]}"
    elif not isinstance(job_id, str) or not _JOB_ID_RE.match(job_id):
        raise ValidationError("job_id 는 소문자 토큰이어야 합니다")

    return {
        "schema": SCHEMA,
        "job_id": job_id,
        "stage": stage,
        "shard": shard,
        "gpu": gpu,
        "gpu_dependent": gpu_dependent,
        "slice_fields": fields,
        "normalized_slice_fields": normalized_fields,
        "normalized_slice_key": normalized_slice_key,
        "target_slice_key": target_slice_key,
        "input_hashes": input_hashes,
        "input_digest": input_digest,
        "expected_outputs": expected_outputs,
        "expected_output_hashes": expected_output_hashes,
        "command": command,
    }


def _spec_identity(spec: dict) -> dict:
    """작업 동일성 판정용 부분집합. target_slice_key·command·원본 gpu 는
    코디네이터 사정으로 바뀔 수 있어 동일성에서 제외한다."""
    return {
        k: spec[k]
        for k in (
            "job_id",
            "stage",
            "shard",
            "gpu_dependent",
            "normalized_slice_fields",
            "normalized_slice_key",
            "input_hashes",
            "input_digest",
            "expected_outputs",
            "expected_output_hashes",
        )
    }


# ---------------------------------------------------------------------------
# 산출물 디렉터리 검증
# ---------------------------------------------------------------------------


def collect_output_files(root: Path) -> dict:
    """root 아래 일반 파일만 {상대경로: Path} 로 모은다.

    심링크·특수 파일·빈 디렉터리는 거부한다 (부분 전송·우회 방지).
    """
    if root.is_symlink() or not root.is_dir():
        raise RejectError("산출물 디렉터리가 없거나 심링크입니다")
    files = {}
    for dirpath, dirnames, filenames in os.walk(root):
        dirnames.sort()
        for d in dirnames:
            p = Path(dirpath) / d
            if p.is_symlink():
                raise RejectError(f"산출물에 심링크 디렉터리가 있습니다: {d}")
        if not dirnames and not filenames and Path(dirpath) != root:
            raise RejectError("산출물에 빈 디렉터리가 있습니다 (부분 전송 의심)")
        for name in sorted(filenames):
            p = Path(dirpath) / name
            rel = p.relative_to(root).as_posix()
            if p.is_symlink() or not p.is_file():
                raise RejectError(f"산출물이 일반 파일이 아닙니다: {rel}")
            files[rel] = p
    return files


def verify_output_dir(spec: dict, root: Path, manifest_files=None) -> dict:
    """기대 산출물과 정확히 일치하는지, 해시가 맞는지 전건 검증한다.

    manifest_files 가 주어지면 {경로: {sha256, size}} 와도 대조한다.
    반환값은 {경로: {sha256, size}} 실측 매니페스트다.
    """
    files = collect_output_files(root)
    expected = set(spec["expected_outputs"])
    actual = set(files)
    if actual != expected:
        missing = sorted(expected - actual)
        extra = sorted(actual - expected)
        raise RejectError(
            f"산출물 집합이 기대와 다릅니다 (누락 {missing}, 예상 외 {extra})"
        )
    if manifest_files is not None and set(manifest_files) != expected:
        raise RejectError("결과 매니페스트의 파일 집합이 기대 산출물과 다릅니다")
    measured = {}
    for rel in spec["expected_outputs"]:
        p = files[rel]
        size = p.stat().st_size
        if size <= 0:
            raise RejectError(f"산출물이 비어 있습니다 (INV-03): {rel}")
        digest = sha256_file(p)
        if manifest_files is not None:
            entry = manifest_files[rel]
            if not isinstance(entry, dict):
                raise RejectError(f"결과 매니페스트 항목 형식이 잘못됐습니다: {rel}")
            if not _is_int(entry.get("size")) or entry.get("size") != size:
                raise RejectError(f"산출물 크기가 매니페스트와 다릅니다: {rel}")
            if entry.get("sha256") != digest:
                raise RejectError(f"산출물 해시가 매니페스트와 다릅니다: {rel}")
        known = spec["expected_output_hashes"].get(rel)
        if known is not None and known != digest:
            raise RejectError(f"산출물 해시가 기대 해시와 다릅니다: {rel}")
        measured[rel] = {"sha256": digest, "size": size}
    if not measured:
        raise RejectError("산출물이 0건입니다 (INV-03 공허 통과 금지)")
    return measured


# ---------------------------------------------------------------------------
# 코디네이터
# ---------------------------------------------------------------------------


class Coordinator:
    def __init__(self, root):
        self.root = Path(root)
        self.jobs_dir = self.root / "jobs"
        self.leases_dir = self.root / "leases"
        for d in (self.root, self.jobs_dir, self.leases_dir):
            d.mkdir(parents=True, exist_ok=True)
            try:
                os.chmod(d, 0o700)
            except OSError:
                pass

    # -- 내부 도우미 -------------------------------------------------------

    @contextmanager
    def _locked(self):
        if fcntl is None:
            raise WorkerError("배타 잠금(fcntl)을 쓸 수 없는 플랫폼입니다")
        lock_path = self.root / ".coordinator.lock"
        fd = os.open(lock_path, os.O_RDWR | os.O_CREAT, 0o600)
        try:
            fcntl.flock(fd, fcntl.LOCK_EX)
            yield
        finally:
            fcntl.flock(fd, fcntl.LOCK_UN)
            os.close(fd)

    def _job_path(self, job_id: str) -> Path:
        if not _JOB_ID_RE.match(job_id or ""):
            raise ValidationError("job_id 는 소문자 토큰이어야 합니다")
        return self.jobs_dir / f"{job_id}.json"

    def _lease_path(self, worker: str, job_id: str) -> Path:
        return self.leases_dir / worker / f"{job_id}.json"

    def _load_job(self, job_id: str) -> dict:
        path = self._job_path(job_id)
        if not path.is_file():
            raise WorkerError(f"모르는 job_id 입니다: {job_id}")
        return read_json_file(path, "작업")

    def _save_job(self, record: dict) -> None:
        atomic_write_json(self._job_path(record["spec"]["job_id"]), record)

    def _record_event(self, record: dict, now: float, event: str, detail: str = ""):
        record.setdefault("history", []).append(
            {"at": now, "event": event, "detail": detail}
        )
        record["updated_at"] = now

    def _find_lease(self, job_id: str):
        """(worker, lease, path) 또는 None. 워커별 lease 파일을 스캔한다."""
        found = []
        if self.leases_dir.is_dir():
            for worker_dir in sorted(self.leases_dir.iterdir()):
                if not worker_dir.is_dir():
                    continue
                path = worker_dir / f"{job_id}.json"
                if path.is_file():
                    lease = read_json_file(path, "lease")
                    found.append((worker_dir.name, lease, path))
        if len(found) > 1:
            raise WorkerError(
                f"job {job_id} 에 lease 파일이 {len(found)}개 있습니다 (상태 손상)"
            )
        return found[0] if found else None

    def _remove_lease_file(self, path: Path) -> None:
        try:
            os.unlink(path)
        except FileNotFoundError:
            pass
        _fsync_dir(path.parent)

    # -- 작업 등록 ---------------------------------------------------------

    def add_job(self, raw_spec, now=None) -> dict:
        now = time.time() if now is None else now
        spec = normalize_job_spec(raw_spec)
        with self._locked():
            path = self._job_path(spec["job_id"])
            if path.is_file():
                record = read_json_file(path, "작업")
                if _spec_identity(record["spec"]) != _spec_identity(spec):
                    raise ValidationError(
                        f"job_id {spec['job_id']} 가 다른 명세로 이미 등록돼 있습니다"
                    )
                if record["status"] == "pending":
                    # 코디네이터 사정(target 키·명령)만 갱신 허용.
                    record["spec"]["target_slice_key"] = spec["target_slice_key"]
                    record["spec"]["command"] = spec["command"]
                    record["spec"]["gpu"] = spec["gpu"]
                    record["spec"]["slice_fields"] = spec["slice_fields"]
                    self._record_event(record, now, "job_refreshed")
                    self._save_job(record)
                return record
            record = {
                "spec": spec,
                "status": "pending",
                "epoch": 0,
                "attempts": 0,
                "created_at": now,
                "updated_at": now,
                "history": [{"at": now, "event": "job_added", "detail": ""}],
            }
            self._save_job(record)
            return record

    def get_job(self, job_id: str) -> dict:
        with self._locked():
            return self._load_job(job_id)

    def list_jobs(self) -> list:
        with self._locked():
            records = []
            for path in sorted(self.jobs_dir.glob("*.json")):
                records.append(read_json_file(path, "작업"))
            return records

    # -- 할당·lease·heartbeat ---------------------------------------------

    def assign(self, job_id, worker, ttl_seconds=900, max_jobs_per_worker=None, now=None):
        validate_worker_name(worker)
        if not _is_positive_number(ttl_seconds):
            raise ValidationError("ttl_seconds 는 양수여야 합니다")
        if max_jobs_per_worker is not None and (
            not _is_int(max_jobs_per_worker) or max_jobs_per_worker <= 0
        ):
            raise ValidationError("max_jobs_per_worker 는 양의 정수여야 합니다")
        with self._locked():
            now = time.time() if now is None else now
            record = self._load_job(job_id)
            if record["status"] == "done":
                raise LeaseError(f"job {job_id} 는 이미 완료됐습니다")
            existing = self._find_lease(job_id)
            expired_lease = None
            if existing is not None:
                _, existing_lease, existing_path = existing
                if existing_lease["expires_at"] > now:
                    raise LeaseError(
                        f"job {job_id} 는 워커 {existing_lease['worker']} 에게 "
                        "이미 할당돼 있습니다 (중복 할당 방지)"
                    )
                expired_lease = (existing_lease, existing_path)
            # 상한 검사를 만료 lease 회수보다 먼저 한다. 회수 후 상한에서
            # 거부되면 lease 파일 없는 leased 상태로 고아가 돼 expire() 가
            # 다시 보지 못한다.
            if max_jobs_per_worker is not None:
                active = 0
                worker_dir = self.leases_dir / worker
                if worker_dir.is_dir():
                    for active_path in worker_dir.glob("*.json"):
                        active_lease = read_json_file(active_path, "lease")
                        if active_lease["expires_at"] > now:
                            active += 1
                if active >= max_jobs_per_worker:
                    raise LeaseError(
                        f"워커 {worker} 의 동시 작업 상한({max_jobs_per_worker})에 도달했습니다"
                    )
            if expired_lease is not None:
                old_lease, old_path = expired_lease
                # pending 기록을 lease 파일 삭제보다 먼저 영속화한다.
                # 이후 단계가 실패해도 작업은 재배정 가능한 상태로 남는다.
                record["status"] = "pending"
                self._record_event(record, now, "lease_expired", old_lease["worker"])
                self._save_job(record)
                self._remove_lease_file(old_path)
            epoch = record["epoch"] + 1
            lease = {
                "schema": SCHEMA,
                "job_id": job_id,
                "worker": worker,
                "token": secrets.token_hex(16),
                "epoch": epoch,
                "ttl_seconds": ttl_seconds,
                "assigned_at": now,
                "heartbeat_at": now,
                "expires_at": now + ttl_seconds,
            }
            atomic_write_json(self._lease_path(worker, job_id), lease)
            record["epoch"] = epoch
            record["status"] = "leased"
            self._record_event(record, now, "assigned", worker)
            self._save_job(record)
            return lease

    def heartbeat(self, job_id, worker, token, now=None) -> dict:
        validate_worker_name(worker)
        with self._locked():
            now = time.time() if now is None else now
            found = self._find_lease(job_id)
            if found is None:
                raise LeaseError(f"job {job_id} 에 활성 lease 가 없습니다")
            lease_worker, lease, path = found
            if lease_worker != worker or not hmac.compare_digest(
                lease["token"], token or ""
            ):
                raise LeaseError("heartbeat 토큰이 현재 lease 와 다릅니다")
            if lease["expires_at"] <= now:
                raise LeaseError("만료된 lease 는 heartbeat 로 되살릴 수 없습니다")
            if not _is_positive_number(lease.get("ttl_seconds")):
                raise LeaseError("lease ttl_seconds 가 잘못됐습니다")
            lease["heartbeat_at"] = now
            lease["expires_at"] = now + lease["ttl_seconds"]
            atomic_write_json(path, lease)
            return lease

    def expire(self, now=None) -> dict:
        """만료 lease 를 회수해 작업을 재배정 가능 상태로 되돌린다."""
        with self._locked():
            now = time.time() if now is None else now
            expired, cleaned = [], []
            if self.leases_dir.is_dir():
                for worker_dir in sorted(self.leases_dir.iterdir()):
                    if not worker_dir.is_dir():
                        continue
                    for path in sorted(worker_dir.glob("*.json")):
                        lease = read_json_file(path, "lease")
                        job_id = lease["job_id"]
                        record = self._load_job(job_id)
                        if record["status"] == "done":
                            self._remove_lease_file(path)
                            cleaned.append(job_id)
                        elif lease["expires_at"] <= now:
                            record["status"] = "pending"
                            self._record_event(
                                record, now, "lease_expired", lease["worker"]
                            )
                            self._save_job(record)
                            self._remove_lease_file(path)
                            expired.append(job_id)
            return {"expired": expired, "cleaned": cleaned}

    # -- 결과 수신·주입 -----------------------------------------------------

    def _verify_manifest_binding(self, spec, manifest):
        if (
            not isinstance(manifest, dict)
            or not _is_int(manifest.get("schema"))
            or manifest.get("schema") != SCHEMA
        ):
            raise RejectError("결과 매니페스트 schema 가 잘못됐습니다")
        for key in ("job_id", "stage", "shard", "normalized_slice_key", "input_digest"):
            if manifest.get(key) != spec[key]:
                raise RejectError(f"결과 매니페스트의 {key} 가 작업 명세와 다릅니다")
        if not isinstance(manifest.get("files"), dict) or not manifest["files"]:
            raise RejectError("결과 매니페스트에 파일이 0건입니다 (INV-03)")

    def accept(self, job_id, staging_dir, dest_dir, now=None) -> dict:
        """스테이징 결과를 전건 검증한 뒤에만 dest 로 원자적 rename 한다.

        - 현재 lease 토큰과 다른 결과(만료 워커의 늦은 제출)는 현재
          lease 를 건드리지 않고 거부한다 (fencing).
        - 현재 lease 보유자의 결과가 검증에 실패하면 lease 를 회수하고
          작업을 pending 으로 되돌려 재배정한다.
        - dest 가 이미 같은 내용이면 멱등하게 완료로 본다 (주입 직후
          중단됐다가 재개하는 경우). 다른 내용이면 덮어쓰지 않는다.
        """
        staging_dir = Path(staging_dir)
        dest_dir = Path(dest_dir)
        manifest_path = staging_dir / MANIFEST_NAME
        if (
            staging_dir.is_symlink()
            or manifest_path.is_symlink()
            or not manifest_path.is_file()
        ):
            raise WorkerError("스테이징 결과 매니페스트가 없습니다 (운영 오류로 보고, lease 유지)")
        # dest 가 스테이징 안(예: staging/result)이거나 스테이징을 품으면
        # 멱등 분기로 빠져 산출물이 임시 스테이징에 남은 채 done 이 된다.
        staging_resolved = staging_dir.resolve()
        dest_resolved = dest_dir.resolve()
        if (
            dest_resolved == staging_resolved
            or dest_resolved.is_relative_to(staging_resolved)
            or staging_resolved.is_relative_to(dest_resolved)
        ):
            raise WorkerError(
                "주입 대상과 스테이징 디렉터리가 겹칩니다 (운영 오류로 보고, lease 유지)"
            )
        manifest = read_json_file(manifest_path, "결과 매니페스트")

        with self._locked():
            now = time.time() if now is None else now
            record = self._load_job(job_id)
            spec = record["spec"]

            if record["status"] == "done":
                self._verify_manifest_binding(spec, manifest)
                measured = verify_output_dir(spec, dest_dir, manifest["files"])
                return {
                    "job_id": job_id,
                    "status": "done",
                    "already_done": True,
                    "files": len(measured),
                    "total_bytes": sum(v["size"] for v in measured.values()),
                }

            found = self._find_lease(job_id)
            if found is None:
                raise LeaseError(f"job {job_id} 에 활성 lease 가 없습니다")
            lease_worker, lease, lease_path = found
            token_hash = sha256_bytes(lease["token"].encode("utf-8"))
            if (
                manifest.get("worker") != lease_worker
                or not _is_int(manifest.get("epoch"))
                or manifest.get("epoch") != lease["epoch"]
                or not hmac.compare_digest(
                    str(manifest.get("lease_token_sha256", "")), token_hash
                )
            ):
                raise LeaseError(
                    "결과가 현재 lease 와 바인딩되지 않았습니다 "
                    "(만료·재배정된 워커의 늦은 결과로 보고 거부, 현재 lease 유지)"
                )
            if lease["expires_at"] <= now:
                record["status"] = "pending"
                self._record_event(record, now, "lease_expired", lease_worker)
                self._save_job(record)
                self._remove_lease_file(lease_path)
                raise LeaseError("lease 가 만료돼 결과를 받지 않습니다 (재배정 대상)")

            try:
                self._verify_manifest_binding(spec, manifest)
                result_dir = staging_dir / RESULT_DIR_NAME
                measured = verify_output_dir(spec, result_dir, manifest["files"])

                if dest_dir.is_symlink() or (
                    dest_dir.exists() and not dest_dir.is_dir()
                ):
                    raise RejectError("주입 대상이 디렉터리가 아닙니다 (덮어쓰지 않음)")
                if dest_dir.is_dir():
                    # 이미 주입된 동일 내용이면 멱등 완료, 다르면 거부.
                    verify_output_dir(spec, dest_dir, manifest["files"])
                    already = True
                else:
                    dest_dir.parent.mkdir(parents=True, exist_ok=True)
                    if os.stat(result_dir).st_dev != os.stat(dest_dir.parent).st_dev:
                        raise WorkerError(
                            "스테이징과 주입 대상이 다른 파일시스템이라 원자적 "
                            "rename 을 보장할 수 없습니다 (같은 파일시스템에 "
                            "스테이징을 두세요, lease 유지)"
                        )
                    os.rename(result_dir, dest_dir)
                    _fsync_dir(dest_dir.parent)
                    already = False
            except RejectError as e:
                record["status"] = "pending"
                record["attempts"] += 1
                self._record_event(record, now, "result_rejected", str(e)[:200])
                self._save_job(record)
                self._remove_lease_file(lease_path)
                raise

            record["status"] = "done"
            self._record_event(record, now, "accepted", lease_worker)
            self._save_job(record)
            self._remove_lease_file(lease_path)
            return {
                "job_id": job_id,
                "status": "done",
                "already_done": already,
                "files": len(measured),
                "total_bytes": sum(v["size"] for v in measured.values()),
                "normalized_slice_key": spec["normalized_slice_key"],
                "target_slice_key": spec["target_slice_key"],
            }


# ---------------------------------------------------------------------------
# 워커
# ---------------------------------------------------------------------------


def build_result_manifest(spec, worker, token, epoch, output_dir) -> dict:
    validate_worker_name(worker)
    if not _is_int(epoch) or epoch <= 0:
        raise ValidationError("epoch 는 양의 정수여야 합니다")
    measured = verify_output_dir(spec, Path(output_dir))
    return {
        "schema": SCHEMA,
        "job_id": spec["job_id"],
        "stage": spec["stage"],
        "shard": spec["shard"],
        "worker": worker,
        "epoch": epoch,
        "lease_token_sha256": sha256_bytes((token or "").encode("utf-8")),
        "normalized_slice_key": spec["normalized_slice_key"],
        "input_digest": spec["input_digest"],
        "files": measured,
    }


def submit_result(spec, worker, token, epoch, output_dir, staging_dir) -> dict:
    """산출물을 스테이징에 원자적으로 제출한다 (임시 디렉터리 후 rename).

    복사 후 해시를 다시 재서 원본 매니페스트와 대조하므로, 복사 중
    손상·부분 복사는 제출 자체가 실패한다.
    """
    output_dir = Path(output_dir)
    staging_dir = Path(staging_dir)
    manifest = build_result_manifest(spec, worker, token, epoch, output_dir)
    if staging_dir.exists():
        raise WorkerError("스테이징 디렉터리가 이미 있습니다 (덮어쓰지 않음)")
    staging_dir.parent.mkdir(parents=True, exist_ok=True)
    tmp = staging_dir.parent / f".{staging_dir.name}.tmp-{os.getpid()}-{secrets.token_hex(6)}"
    try:
        result_tmp = tmp / RESULT_DIR_NAME
        for rel in spec["expected_outputs"]:
            dst = result_tmp / rel
            dst.parent.mkdir(parents=True, exist_ok=True)
            # 쓰기 fd 를 fsync 한다. 읽기 전용 fd fsync 는 엄격한 POSIX
            # 파일시스템에서 EBADF/EINVAL 로 실패할 수 있다.
            with open(output_dir / rel, "rb") as src, open(dst, "wb") as out:
                shutil.copyfileobj(src, out, length=1024 * 1024)
                out.flush()
                os.fsync(out.fileno())
        # 복사본 전건 재검증 (부분 복사·손상 차단).
        verify_output_dir(spec, result_tmp, manifest["files"])
        for dirpath, _dirnames, _filenames in os.walk(result_tmp, topdown=False):
            _fsync_dir(Path(dirpath))
        _fsync_dir(tmp)
        atomic_write_json(tmp / MANIFEST_NAME, manifest)
        os.rename(tmp, staging_dir)
        _fsync_dir(staging_dir.parent)
    except BaseException:
        shutil.rmtree(tmp, ignore_errors=True)
        raise
    return manifest


def run_job(
    spec,
    worker,
    token,
    epoch,
    workdir,
    output_dir,
    staging_dir,
    command=None,
    allow_job_command=False,
    timeout=None,
    heartbeat_fn=None,
    heartbeat_interval=60,
) -> dict:
    """작업 명령을 셸 없이 실행하고 성공 시에만 결과를 제출한다.

    명세에 실린 명령은 코디네이터가 보낸 것이므로, 워커 운영자가
    --allow-job-command 로 명시 허용한 경우에만 실행한다. 운영자가
    직접 준 명령(command 인자)은 항상 우선한다.
    """
    if timeout is not None and not _is_positive_number(timeout):
        raise WorkerError("timeout 은 양수여야 합니다")
    if not _is_positive_number(heartbeat_interval):
        raise WorkerError("heartbeat_interval 은 양수여야 합니다")
    if command is None:
        if spec.get("command") is None:
            raise WorkerError("실행할 명령이 없습니다 (명세 command 도, 직접 명령도 없음)")
        if not allow_job_command:
            raise WorkerError(
                "명세에 실린 명령은 --allow-job-command 없이는 실행하지 않습니다"
            )
        command = spec["command"]
    workdir = Path(workdir)
    output_dir = Path(output_dir)
    output_dir.mkdir(parents=True, exist_ok=True)
    env = dict(os.environ)
    env.update(
        {
            "KLAW_JOB_ID": spec["job_id"],
            "KLAW_STAGE": spec["stage"],
            "KLAW_SHARD": spec["shard"],
            "KLAW_NORMALIZED_SLICE_KEY": spec["normalized_slice_key"],
            "KLAW_OUTPUT_DIR": str(output_dir.resolve()),
        }
    )
    stop = threading.Event()
    hb_thread = None
    if heartbeat_fn is not None:
        def _beat():
            while not stop.wait(heartbeat_interval):
                try:
                    heartbeat_fn()
                except Exception:
                    # heartbeat 실패는 lease 만료로 이어져 코디네이터가
                    # 재배정한다. 여기서 작업을 죽이지 않는다.
                    pass

        hb_thread = threading.Thread(target=_beat, daemon=True)
        hb_thread.start()
    try:
        proc = subprocess.Popen(
            command, cwd=str(workdir), env=env, start_new_session=True
        )
        try:
            rc = proc.wait(timeout=timeout)
        except subprocess.TimeoutExpired:
            try:
                os.killpg(proc.pid, 9)
            except (ProcessLookupError, PermissionError):
                proc.kill()
            proc.wait()
            raise WorkerError(f"작업 명령이 시간 제한({timeout}초)을 넘겨 종료됐습니다") from None
        if rc != 0:
            raise WorkerError(f"작업 명령이 실패했습니다 (exit {rc}), 제출하지 않습니다")
        # 제출(복사·이중 해시) 중에도 heartbeat 를 유지한다. 먼저 멈추면
        # 큰 샤드 제출 도중 lease 가 만료돼 재배정될 수 있다.
        return submit_result(spec, worker, token, epoch, output_dir, staging_dir)
    finally:
        stop.set()
        if hb_thread is not None:
            hb_thread.join(timeout=5)


# ---------------------------------------------------------------------------
# CLI
# ---------------------------------------------------------------------------


def _load_spec_file(path) -> dict:
    data = read_json_file(Path(path), "작업 명세")
    if not isinstance(data, dict):
        raise WorkerError("작업 명세 파일은 JSON 객체여야 합니다")
    if isinstance(data, dict) and "spec" in data and isinstance(data["spec"], dict):
        data = data["spec"]
    # 정규화는 멱등이다: 코디네이터가 준 정규화 명세를 다시 통과시켜도
    # 같은 normalized_slice_key·job_id 가 나온다.
    raw = {
        k: data[k]
        for k in (
            "schema",
            "job_id",
            "stage",
            "shard",
            "gpu",
            "gpu_dependent",
            "slice_fields",
            "target_slice_key",
            "input_hashes",
            "expected_outputs",
            "expected_output_hashes",
            "command",
        )
        if k in data
    }
    return normalize_job_spec(raw)


def _load_lease_file(path) -> dict:
    lease = read_json_file(Path(path), "lease")
    if not isinstance(lease, dict):
        raise WorkerError("lease 파일은 JSON 객체여야 합니다")
    for key in ("job_id", "worker", "token", "epoch"):
        if key not in lease:
            raise WorkerError(f"lease 파일에 {key} 가 없습니다")
    if not _is_int(lease["epoch"]) or lease["epoch"] <= 0:
        raise WorkerError("lease epoch 는 양의 정수여야 합니다")
    for key in ("job_id", "worker", "token"):
        if not isinstance(lease[key], str) or not lease[key]:
            raise WorkerError(f"lease {key} 는 비어 있지 않은 문자열이어야 합니다")
    return lease


def _load_token_file(path) -> str:
    try:
        text = Path(path).read_text(encoding="utf-8").strip()
    except OSError as e:
        raise WorkerError(
            f"토큰 파일을 읽을 수 없습니다: {e.__class__.__name__}"
        ) from None
    except UnicodeDecodeError:
        raise WorkerError("토큰 파일이 UTF-8 텍스트가 아닙니다") from None
    if text.startswith("{"):
        try:
            data = json.loads(text)
        except json.JSONDecodeError:
            raise WorkerError("토큰 파일 JSON 형식이 잘못됐습니다") from None
        token = data.get("token") if isinstance(data, dict) else None
        if not isinstance(token, str) or not token:
            raise WorkerError("토큰 파일 JSON 에 token 문자열이 없습니다")
        return token
    return text


def _print_json(obj) -> None:
    print(json.dumps(obj, sort_keys=True, ensure_ascii=False))


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(
        description="코퍼스 빌드 원격 워커 코디네이터/워커"
    )
    sub = parser.add_subparsers(dest="cmd", required=True)

    p = sub.add_parser("add-job", help="작업 명세 등록 (코디네이터)")
    p.add_argument("--root", required=True)
    p.add_argument("--spec", required=True)

    p = sub.add_parser("assign", help="워커에게 lease 발급 (코디네이터)")
    p.add_argument("--root", required=True)
    p.add_argument("--job", required=True)
    p.add_argument("--worker", required=True)
    p.add_argument("--ttl", type=int, default=900)
    p.add_argument("--max-jobs", type=int, default=None)
    p.add_argument("--lease-out", default=None, help="lease JSON 을 0600 파일로 기록")

    p = sub.add_parser("heartbeat", help="lease 연장 (코디네이터 쪽 실행)")
    p.add_argument("--root", required=True)
    p.add_argument("--job", required=True)
    p.add_argument("--worker", required=True)
    p.add_argument("--token-file", default=None)
    p.add_argument("--token-env", default="KLAW_LEASE_TOKEN")

    p = sub.add_parser("expire", help="만료 lease 회수 (코디네이터)")
    p.add_argument("--root", required=True)

    p = sub.add_parser("accept", help="스테이징 결과 검증·주입 (코디네이터)")
    p.add_argument("--root", required=True)
    p.add_argument("--job", required=True)
    p.add_argument("--staging", required=True)
    p.add_argument("--dest", required=True)

    p = sub.add_parser("status", help="작업 상태 목록 (코디네이터)")
    p.add_argument("--root", required=True)

    p = sub.add_parser("show-job", help="워커로 보낼 작업 명세 출력 (코디네이터)")
    p.add_argument("--root", required=True)
    p.add_argument("--job", required=True)

    p = sub.add_parser("submit", help="산출물 제출 (워커)")
    p.add_argument("--spec", required=True)
    p.add_argument("--lease", required=True)
    p.add_argument("--output-dir", required=True)
    p.add_argument("--staging", required=True)

    p = sub.add_parser("run", help="작업 명령 실행 후 제출 (워커)")
    p.add_argument("--spec", required=True)
    p.add_argument("--lease", required=True)
    p.add_argument("--workdir", required=True)
    p.add_argument("--output-dir", required=True)
    p.add_argument("--staging", required=True)
    p.add_argument("--allow-job-command", action="store_true")
    p.add_argument("--timeout", type=int, default=None)
    p.add_argument("--heartbeat-root", default=None,
                   help="코디네이터 루트에 직접 닿을 때만 heartbeat")
    p.add_argument("--heartbeat-interval", type=int, default=60)
    p.add_argument("command", nargs=argparse.REMAINDER,
                   help="'--' 뒤에 운영자가 직접 주는 명령")

    args = parser.parse_args(argv)
    try:
        if args.cmd == "add-job":
            coord = Coordinator(args.root)
            record = coord.add_job(read_json_file(Path(args.spec), "작업 명세"))
            _print_json({"ok": True, "job_id": record["spec"]["job_id"],
                         "status": record["status"],
                         "normalized_slice_key": record["spec"]["normalized_slice_key"]})
        elif args.cmd == "assign":
            coord = Coordinator(args.root)
            lease = coord.assign(args.job, args.worker, ttl_seconds=args.ttl,
                                 max_jobs_per_worker=args.max_jobs)
            if args.lease_out:
                atomic_write_json(Path(args.lease_out), lease)
                _print_json({"ok": True, "job_id": lease["job_id"],
                             "worker": lease["worker"], "epoch": lease["epoch"],
                             "expires_at": lease["expires_at"]})
            else:
                # 토큰 포함: 비밀값이므로 로그에 남기지 말고 SSH 로만 전달.
                _print_json({"ok": True, "lease": lease})
        elif args.cmd == "heartbeat":
            if args.token_file:
                token = _load_token_file(args.token_file)
            else:
                token = os.environ.get(args.token_env, "")
            if not token:
                raise WorkerError("lease 토큰이 없습니다 (--token-file 또는 환경변수)")
            coord = Coordinator(args.root)
            lease = coord.heartbeat(args.job, args.worker, token)
            _print_json({"ok": True, "job_id": lease["job_id"],
                         "expires_at": lease["expires_at"]})
        elif args.cmd == "expire":
            coord = Coordinator(args.root)
            _print_json({"ok": True, **coord.expire()})
        elif args.cmd == "accept":
            coord = Coordinator(args.root)
            _print_json({"ok": True, **coord.accept(args.job, args.staging, args.dest)})
        elif args.cmd == "status":
            coord = Coordinator(args.root)
            _print_json({"ok": True, "jobs": [
                {"job_id": r["spec"]["job_id"], "stage": r["spec"]["stage"],
                 "shard": r["spec"]["shard"], "status": r["status"],
                 "epoch": r["epoch"], "attempts": r["attempts"]}
                for r in coord.list_jobs()
            ]})
        elif args.cmd == "show-job":
            coord = Coordinator(args.root)
            _print_json(coord.get_job(args.job)["spec"])
        elif args.cmd == "submit":
            spec = _load_spec_file(args.spec)
            lease = _load_lease_file(args.lease)
            if lease["job_id"] != spec["job_id"]:
                raise WorkerError("lease 와 작업 명세의 job_id 가 다릅니다")
            manifest = submit_result(spec, lease["worker"], lease["token"],
                                     lease["epoch"], args.output_dir, args.staging)
            _print_json({"ok": True, "job_id": spec["job_id"],
                         "files": len(manifest["files"])})
        elif args.cmd == "run":
            spec = _load_spec_file(args.spec)
            lease = _load_lease_file(args.lease)
            if lease["job_id"] != spec["job_id"]:
                raise WorkerError("lease 와 작업 명세의 job_id 가 다릅니다")
            command = args.command[1:] if args.command[:1] == ["--"] else args.command
            heartbeat_fn = None
            if args.heartbeat_root:
                coord = Coordinator(args.heartbeat_root)
                heartbeat_fn = lambda: coord.heartbeat(  # noqa: E731
                    lease["job_id"], lease["worker"], lease["token"]
                )
            manifest = run_job(
                spec, lease["worker"], lease["token"], lease["epoch"],
                args.workdir, args.output_dir, args.staging,
                command=command or None,
                allow_job_command=args.allow_job_command,
                timeout=args.timeout,
                heartbeat_fn=heartbeat_fn,
                heartbeat_interval=args.heartbeat_interval,
            )
            _print_json({"ok": True, "job_id": spec["job_id"],
                         "files": len(manifest["files"])})
    except WorkerError as e:
        print(json.dumps({"ok": False, "error": str(e)}, ensure_ascii=False),
              file=sys.stderr)
        return 2
    except OSError as e:
        # 파일시스템 운영 오류(EIO/ENOSPC 등)는 traceback 대신 구조화해
        # 보고한다. 프로그래밍 오류는 그대로 드러낸다.
        print(json.dumps({"ok": False,
                          "error": f"{e.__class__.__name__}: {e}"},
                         ensure_ascii=False),
              file=sys.stderr)
        return 2
    return 0


if __name__ == "__main__":
    sys.exit(main())

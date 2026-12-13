#!/usr/bin/env python3
"""결과 업로드 · 내용 해시 저장소(CAS) · 워커 로컬 버퍼 (#277).

- 조각 결과 디렉터리를 결정적 tar.gz로 묶고 sha256을 내용 주소로 저장한다.
- 청크 단위 이어 올리기(resume)와 완료 시 해시·압축 무결성 검증을 지원한다.
- 같은 조각에 다른 해시가 도착하면 둘 다 보관하고 결정성 깨짐(determinism_failed)으로 기록한다.
- 코디네이터가 내려가 있으면 워커는 완료된 결과를 로컬 버퍼에 쌓았다가 복귀 후 해시 확인 뒤에 삭제한다.
"""
from __future__ import annotations

import gzip
import hashlib
import io
import json
import os
import tarfile
import time
from pathlib import Path
from typing import Callable


def pack_result_dir(src_dir: str | Path) -> tuple[bytes, str]:
    """디렉터리 내용을 결정적 tar.gz 바이트와 sha256 해시로 묶는다."""
    root = Path(src_dir)
    buf = io.BytesIO()
    with gzip.GzipFile(filename="", mode="wb", fileobj=buf, mtime=0) as gz:
        with tarfile.open(fileobj=gz, mode="w", format=tarfile.GNU_FORMAT) as tf:
            rels: list[Path] = []
            for dirpath, dirnames, filenames in os.walk(root):
                dirnames.sort()
                filenames.sort()
                for fn in filenames:
                    p = Path(dirpath) / fn
                    if p.is_file():
                        rels.append(p)
            for p in rels:
                rel = p.relative_to(root).as_posix()
                data = p.read_bytes()
                ti = tarfile.TarInfo(name=rel)
                ti.size = len(data)
                ti.mtime = 0
                ti.uid = 0
                ti.gid = 0
                ti.uname = ""
                ti.gname = ""
                ti.mode = 0o644
                tf.addfile(ti, io.BytesIO(data))
    raw = buf.getvalue()
    return raw, hashlib.sha256(raw).hexdigest()


def verify_archive_bytes(data: bytes, expected_sha256: str) -> tuple[bool, str]:
    """바이트의 sha256과 tar.gz 압축 무결성을 함께 확인한다."""
    actual = hashlib.sha256(data).hexdigest()
    if actual != expected_sha256:
        return False, f"sha256 mismatch: expected={expected_sha256} actual={actual}"
    try:
        with gzip.GzipFile(fileobj=io.BytesIO(data), mode="rb") as gz:
            with tarfile.open(fileobj=gz, mode="r:*") as tf:
                for member in tf.getmembers():
                    if member.name.startswith("/") or ".." in Path(member.name).parts:
                        return False, f"unsafe archive member: {member.name}"
                    if member.isfile():
                        f = tf.extractfile(member)
                        if f is not None:
                            _ = f.read()
    except Exception as exc:
        return False, f"corrupt archive: {exc}"
    return True, "ok"


def unpack_result_bytes(data: bytes, dst_dir: str | Path) -> None:
    dst = Path(dst_dir)
    dst.mkdir(parents=True, exist_ok=True)
    with gzip.GzipFile(fileobj=io.BytesIO(data), mode="rb") as gz:
        with tarfile.open(fileobj=gz, mode="r:*") as tf:
            for member in tf.getmembers():
                if member.name.startswith("/") or ".." in Path(member.name).parts:
                    raise ValueError(f"unsafe archive member: {member.name}")
                if member.isfile():
                    target = dst / member.name
                    target.parent.mkdir(parents=True, exist_ok=True)
                    f = tf.extractfile(member)
                    if f is not None:
                        target.write_bytes(f.read())


class ContentStore:
    """코디네이터 측 내용 주소 저장소(CAS) + 이어 올리기 세션 관리."""

    def __init__(self, root: str | Path):
        self.root = Path(root)
        self.blobs = self.root / "blobs"
        self.uploads = self.root / "uploads"
        self.shards = self.root / "shards"
        self.audit = self.root / "audit.jsonl"
        for d in (self.blobs, self.uploads, self.shards):
            d.mkdir(parents=True, exist_ok=True)

    def _log_audit(self, event: str, **fields: object) -> None:
        rec = {"at": time.time(), "event": event, **fields}
        with self.audit.open("a", encoding="utf-8") as f:
            f.write(json.dumps(rec, ensure_ascii=False, sort_keys=True) + "\n")

    def blob_path(self, sha256: str) -> Path:
        return self.blobs / f"{sha256}.tar.gz"

    def has_blob(self, sha256: str) -> bool:
        return self.blob_path(sha256).is_file()

    def read_blob(self, sha256: str) -> bytes:
        return self.blob_path(sha256).read_bytes()

    def _part_path(self, upload_id: str) -> Path:
        safe = hashlib.sha256(upload_id.encode("utf-8")).hexdigest()[:24]
        return self.uploads / f"{safe}.part"

    def upload_offset(self, upload_id: str) -> int:
        p = self._part_path(upload_id)
        return p.stat().st_size if p.is_file() else 0

    def append_chunk(self, upload_id: str, offset: int, chunk: bytes) -> int:
        p = self._part_path(upload_id)
        cur = p.stat().st_size if p.is_file() else 0
        if offset != cur:
            raise ValueError(f"offset mismatch: expected={cur} got={offset}")
        with p.open("ab") as f:
            f.write(chunk)
        return cur + len(chunk)

    def finalize_upload(
        self,
        upload_id: str,
        shard_id: str,
        expected_sha256: str,
        *,
        worker: str = "",
    ) -> dict[str, object]:
        p = self._part_path(upload_id)
        if not p.is_file():
            self._log_audit("reject", shard_id=shard_id, worker=worker, reason="missing upload")
            return {"ok": False, "status": "rejected", "reason": "missing upload"}
        data = p.read_bytes()
        try:
            p.unlink()
        except OSError:
            pass
        return self.put_result(shard_id, data, expected_sha256, worker=worker)

    def put_result(
        self,
        shard_id: str,
        data: bytes,
        expected_sha256: str,
        *,
        worker: str = "",
    ) -> dict[str, object]:
        ok, reason = verify_archive_bytes(data, expected_sha256)
        if not ok:
            self._log_audit(
                "reject",
                shard_id=shard_id,
                worker=worker,
                expected=expected_sha256,
                reason=reason,
            )
            return {"ok": False, "status": "rejected", "reason": reason}

        bp = self.blob_path(expected_sha256)
        if not bp.is_file():
            tmp = bp.with_suffix(".tmp")
            tmp.write_bytes(data)
            os.replace(tmp, bp)

        meta_path = self.shards / f"{hashlib.sha256(shard_id.encode('utf-8')).hexdigest()[:24]}.json"
        if meta_path.is_file():
            meta = json.loads(meta_path.read_text(encoding="utf-8"))
        else:
            meta = {"shard_id": shard_id, "shas": [], "status": "ok", "sources": []}

        shas: list[str] = list(meta.get("shas", []))
        sources: list[dict[str, object]] = list(meta.get("sources", []))
        sources.append({"worker": worker, "sha256": expected_sha256, "at": time.time()})

        if not shas:
            shas.append(expected_sha256)
            status = "stored"
            meta["status"] = "ok"
        elif expected_sha256 in shas and len(shas) == 1:
            status = "deduplicated"
        else:
            if expected_sha256 not in shas:
                shas.append(expected_sha256)
            status = "determinism_failed"
            meta["status"] = "determinism_failed"

        meta["shas"] = shas
        meta["sources"] = sources
        tmp_m = meta_path.with_suffix(".tmp")
        tmp_m.write_text(json.dumps(meta, ensure_ascii=False, sort_keys=True), encoding="utf-8")
        os.replace(tmp_m, meta_path)
        self._log_audit(status, shard_id=shard_id, worker=worker, sha256=expected_sha256)
        return {
            "ok": status != "determinism_failed",
            "status": status,
            "sha256": expected_sha256,
            "shas": shas,
        }

    def shard_record(self, shard_id: str) -> dict[str, object] | None:
        meta_path = self.shards / f"{hashlib.sha256(shard_id.encode('utf-8')).hexdigest()[:24]}.json"
        if not meta_path.is_file():
            return None
        return json.loads(meta_path.read_text(encoding="utf-8"))


class ResultBuffer:
    """원격 워커 로컬 버퍼: 코디네이터가 해시를 확인한 뒤에야 로컬 결과를 삭제한다."""

    def __init__(self, root: str | Path):
        self.root = Path(root)
        self.root.mkdir(parents=True, exist_ok=True)

    def enqueue(self, job_id: str, shard_id: str, pin: dict[str, str], data: bytes, sha256: str) -> Path:
        key = hashlib.sha256(f"{job_id}:{shard_id}:{sha256}".encode("utf-8")).hexdigest()[:24]
        blob = self.root / f"{key}.tar.gz"
        meta = self.root / f"{key}.json"
        blob.write_bytes(data)
        tmp = meta.with_suffix(".tmp")
        tmp.write_text(
            json.dumps(
                {
                    "job_id": job_id,
                    "shard_id": shard_id,
                    "pin": pin,
                    "sha256": sha256,
                    "blob": blob.name,
                    "created_at": time.time(),
                },
                ensure_ascii=False,
                sort_keys=True,
            ),
            encoding="utf-8",
        )
        os.replace(tmp, meta)
        return meta

    def pending(self) -> list[dict[str, object]]:
        out: list[dict[str, object]] = []
        for p in sorted(self.root.glob("*.json")):
            try:
                rec = json.loads(p.read_text(encoding="utf-8"))
                rec["_meta_path"] = str(p)
                rec["_blob_path"] = str(self.root / rec["blob"])
                out.append(rec)
            except (OSError, ValueError, KeyError):
                continue
        return out

    def count(self) -> int:
        return len(self.pending())

    def flush(
        self,
        upload_fn: Callable[[dict[str, object], bytes], dict[str, object]],
    ) -> tuple[int, int]:
        """버퍼에 쌓인 결과를 올리고, 해시가 확인된 항목만 삭제한다. 반환: (성공 수, 남은 수)."""
        sent = 0
        for rec in self.pending():
            bp = Path(str(rec["_blob_path"]))
            mp = Path(str(rec["_meta_path"]))
            if not bp.is_file():
                try:
                    mp.unlink()
                except OSError:
                    pass
                continue
            try:
                resp = upload_fn(rec, bp.read_bytes())
            except Exception:
                break
            if resp.get("sha256") == rec["sha256"] and resp.get("status") in (
                "stored",
                "deduplicated",
                "determinism_failed",
            ):
                try:
                    bp.unlink()
                except OSError:
                    pass
                try:
                    mp.unlink()
                except OSError:
                    pass
                sent += 1
        return sent, self.count()

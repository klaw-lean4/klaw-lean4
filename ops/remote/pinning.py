#!/usr/bin/env python3
"""입력 고정 · 버전 검증 · 스냅샷 동기화 (#279).

원격 워커가 만든 조각 결과가 본 서버와 결정적으로 같도록
(조각 ID, 저장소 커밋, 스냅샷 매니페스트 해시, 툴체인 해시)를 고정·검증한다.
"""
from __future__ import annotations

import dataclasses
import hashlib
import json
import os
import shutil
import subprocess
import sys
from pathlib import Path
from typing import Iterable


SYNCING_MARKER = ".syncing"


def _sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        while True:
            chunk = f.read(1 << 16)
            if not chunk:
                break
            h.update(chunk)
    return h.hexdigest()


def snapshot_manifest(snap_dir: str | Path) -> tuple[dict[str, dict[str, object]], str]:
    """스냅샷 디렉터리의 결정적 파일 매니페스트와 단일 해시를 계산한다.

    `.syncing` 표시 파일은 제외한다.
    """
    root = Path(snap_dir)
    entries: dict[str, dict[str, object]] = {}
    if root.is_dir():
        for dirpath, dirnames, filenames in os.walk(root):
            dirnames.sort()
            filenames.sort()
            for fn in filenames:
                if fn == SYNCING_MARKER:
                    continue
                p = Path(dirpath) / fn
                if not p.is_file():
                    continue
                rel = p.relative_to(root).as_posix()
                entries[rel] = {"size": p.stat().st_size, "sha256": _sha256_file(p)}
    h = hashlib.sha256()
    for rel in sorted(entries):
        rec = entries[rel]
        h.update(f"{rel}\0{rec['size']}\0{rec['sha256']}\n".encode("utf-8"))
    return entries, h.hexdigest()


def toolchain_hash(
    repo_root: str | Path | None = None,
    *,
    extra_packages: Iterable[str] = (),
) -> str:
    """파이썬·주요 패키지 버전, 핵심 소스/Lean 툴체인 해시를 묶은 결정적 해시."""
    parts: list[str] = [f"python={sys.version_info.major}.{sys.version_info.minor}.{sys.version_info.micro}"]
    try:
        from importlib import metadata as il_meta
    except ImportError:
        il_meta = None
    pkg_names = sorted(set(["kiwipiepy", *extra_packages]))
    for pkg in pkg_names:
        ver = "missing"
        if il_meta is not None:
            try:
                ver = il_meta.version(pkg)
            except il_meta.PackageNotFoundError:
                ver = "missing"
        parts.append(f"pkg:{pkg}={ver}")

    if repo_root is not None:
        rr = Path(repo_root)
        for rel in (
            "lean/lean-toolchain",
            "rust/Cargo.toml",
            "ksem/ksem.py",
            "ksem/klawc.py",
            "ksem/ksemcheck.py",
        ):
            p = rr / rel
            if p.is_file():
                parts.append(f"file:{rel}={_sha256_file(p)}")

    return hashlib.sha256("\n".join(parts).encode("utf-8")).hexdigest()


def git_head_commit(repo_root: str | Path) -> str:
    try:
        out = subprocess.check_output(
            ["git", "-C", str(repo_root), "rev-parse", "HEAD"],
            stderr=subprocess.DEVNULL,
            text=True,
        )
        return out.strip()
    except (OSError, subprocess.CalledProcessError):
        return ""


@dataclasses.dataclass(frozen=True)
class InputPin:
    """작업·워커의 입력 고정값."""
    commit: str
    snapshot_hash: str
    toolchain_hash: str
    shard_id: str = ""

    def to_dict(self) -> dict[str, str]:
        return {
            "shard_id": self.shard_id,
            "commit": self.commit,
            "snapshot_hash": self.snapshot_hash,
            "toolchain_hash": self.toolchain_hash,
        }

    @classmethod
    def from_dict(cls, d: dict[str, object]) -> "InputPin":
        return cls(
            shard_id=str(d.get("shard_id", "")),
            commit=str(d.get("commit", "")),
            snapshot_hash=str(d.get("snapshot_hash", "")),
            toolchain_hash=str(d.get("toolchain_hash", "")),
        )


def verify_pin(worker_pin: InputPin, job_pin: InputPin) -> tuple[bool, list[str]]:
    """워커 고정값이 작업 고정값과 일치하는지 검증한다. 하나라도 다르면 사유 목록을 반환한다."""
    diffs: list[str] = []
    if not worker_pin.commit or worker_pin.commit != job_pin.commit:
        diffs.append("commit")
    if not worker_pin.snapshot_hash or worker_pin.snapshot_hash != job_pin.snapshot_hash:
        diffs.append("snapshot_hash")
    if not worker_pin.toolchain_hash or worker_pin.toolchain_hash != job_pin.toolchain_hash:
        diffs.append("toolchain_hash")
    if job_pin.shard_id and worker_pin.shard_id and worker_pin.shard_id != job_pin.shard_id:
        diffs.append("shard_id")
    return (len(diffs) == 0), diffs


def is_syncing(snap_dir: str | Path) -> bool:
    return (Path(snap_dir) / SYNCING_MARKER).exists()


def sync_snapshot(
    src_dir: str | Path,
    dst_dir: str | Path,
    *,
    use_rsync: bool = True,
) -> tuple[bool, str, str]:
    """원본 스냅샷에서 바뀐 부분만 대상으로 맞춘 뒤 양쪽 매니페스트 해시를 대조한다.

    동기화 중에는 `dst_dir/.syncing` 표시를 남겨 워커가 일을 요청하지 않게 막는다.
    반환: (일치 여부, src_hash, dst_hash)
    """
    src = Path(src_dir)
    dst = Path(dst_dir)
    dst.mkdir(parents=True, exist_ok=True)
    marker = dst / SYNCING_MARKER
    marker.write_text("syncing\n", encoding="utf-8")

    try:
        rsync = shutil.which("rsync") if use_rsync else None
        if rsync:
            subprocess.check_call(
                [
                    rsync,
                    "-az",
                    "--delete",
                    f"--exclude={SYNCING_MARKER}",
                    f"{src}/",
                    f"{dst}/",
                ],
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
            )
        else:
            src_manifest, _ = snapshot_manifest(src)
            dst_manifest, _ = snapshot_manifest(dst)
            for rel, meta in src_manifest.items():
                if dst_manifest.get(rel) != meta:
                    sp = src / rel
                    dp = dst / rel
                    dp.parent.mkdir(parents=True, exist_ok=True)
                    shutil.copy2(sp, dp)
            for rel in set(dst_manifest) - set(src_manifest):
                try:
                    (dst / rel).unlink()
                except OSError:
                    pass

        _, src_hash = snapshot_manifest(src)
        _, dst_hash = snapshot_manifest(dst)
        if src_hash == dst_hash:
            try:
                marker.unlink()
            except OSError:
                pass
            return True, src_hash, dst_hash
        return False, src_hash, dst_hash
    except Exception:
        return False, "", ""


def write_manifest_file(snap_dir: str | Path, out_path: str | Path) -> str:
    entries, digest = snapshot_manifest(snap_dir)
    payload = {"manifest_hash": digest, "files": entries}
    tmp = Path(str(out_path) + ".tmp")
    tmp.write_text(json.dumps(payload, ensure_ascii=False, sort_keys=True), encoding="utf-8")
    os.replace(tmp, out_path)
    return digest

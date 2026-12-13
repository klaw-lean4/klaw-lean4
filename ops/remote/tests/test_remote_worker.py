#!/usr/bin/env python3
"""원격 빌드 워커 전체 장애 시나리오 시험 (#281: #276, #277, #278, #279, #280)."""
from __future__ import annotations

import importlib.machinery
import importlib.util
import json
import os
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT))
sys.path.insert(0, str(ROOT / "ksem"))

import kbuild
from ops.remote.cas import ContentStore, ResultBuffer, pack_result_dir, unpack_result_bytes
from ops.remote.coordinator import Coordinator
from ops.remote.pinning import (
    InputPin,
    SYNCING_MARKER,
    is_syncing,
    snapshot_manifest,
    sync_snapshot,
    toolchain_hash,
    verify_pin,
)
from ops.remote.worker import AdmissionPolicy, RemoteWorker


def _load_board():
    p = ROOT / "ops/server/bin/klaw-queue-board"
    spec = importlib.util.spec_from_loader("kqb", importlib.machinery.SourceFileLoader("kqb", str(p)))
    m = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(m)
    return m


def test_279_pinning_and_sync():
    """#279: 커밋·스냅샷·툴체인 고정값 불일치 거부 및 스냅샷 증분 동기화."""
    with tempfile.TemporaryDirectory() as td:
        src = Path(td) / "src_snap"
        dst = Path(td) / "dst_snap"
        (src / "law").mkdir(parents=True)
        (src / "law" / "a.xml").write_text("<law>A</law>", encoding="utf-8")
        (src / "law" / "b.xml").write_text("<law>B</law>", encoding="utf-8")

        ok, sh, dh = sync_snapshot(src, dst, use_rsync=False)
        assert ok and sh == dh and not is_syncing(dst)

        tc = toolchain_hash(ROOT)
        job_pin = InputPin(shard_id="p00", commit="abc111", snapshot_hash=sh, toolchain_hash=tc)

        # 1. 커밋 뒤처짐 → 거부, 갱신 뒤 통과
        ok_c, diffs_c = verify_pin(InputPin(commit="old000", snapshot_hash=dh, toolchain_hash=tc), job_pin)
        assert not ok_c and diffs_c == ["commit"]
        ok_c2, _ = verify_pin(InputPin(commit="abc111", snapshot_hash=dh, toolchain_hash=tc), job_pin)
        assert ok_c2

        # 2. 스냅샷 동기화 중단(.syncing 남음 + 파일 누락) → 불일치 거부, 재동기화 후 일치
        (src / "law" / "c.xml").write_text("<law>C</law>", encoding="utf-8")
        (dst / SYNCING_MARKER).write_text("syncing", encoding="utf-8")
        assert is_syncing(dst)
        _, sh2 = snapshot_manifest(src)
        _, dh_old = snapshot_manifest(dst)
        assert sh2 != dh_old
        ok_s, dh2_s, dh2_d = sync_snapshot(src, dst, use_rsync=False)
        assert ok_s and dh2_s == dh2_d == sh2 and not is_syncing(dst)

        # 3. 툴체인 버전 차이 → 거부
        ok_t, diffs_t = verify_pin(InputPin(commit="abc111", snapshot_hash=sh, toolchain_hash="diff_tc"), job_pin)
        assert not ok_t and diffs_t == ["toolchain_hash"]


def test_276_lease_heartbeat_requeue_and_restart():
    """#276: 임대·하트비트·5분 만료 재큐, 코디네이터 재시작 복원, 디스크 부족 입장 차단."""
    with tempfile.TemporaryDirectory() as td:
        pin = InputPin(shard_id="p00", commit="c1", snapshot_hash="s1", toolchain_hash="t1")
        coord = Coordinator(Path(td) / "coord", lease_ttl=300.0)
        coord.enqueue_job("j1", "p00", pin, req_cpu=2, req_mem_mb=2048, now=1000.0)

        # 1. 워커1이 임대 받음 → 1분 뒤 하트비트 성공 → 5분 무응답 뒤 재큐 → 워커2가 수령
        r1 = coord.request_lease("worker-a", pin, cpu=4, mem_mb=4096, now=1000.0)
        assert r1["ok"]
        tok = r1["lease"]["token"]
        hb = coord.heartbeat("j1", tok, now=1060.0)
        assert hb["ok"] and hb["expires_at"] == 1360.0

        # 2. 코디네이터 재시작 (새 인스턴스가 같은 디스크 상태를 읽음) → 임대 유지 + 하트비트 재연결
        coord2 = Coordinator(Path(td) / "coord", lease_ttl=300.0)
        hb2 = coord2.heartbeat("j1", tok, now=1120.0)
        assert hb2["ok"] and hb2["expires_at"] == 1420.0

        # 하트비트 끊김 → 5분(300초) 경과(1421.0) → 재큐 → worker-b가 받아감
        r2 = coord2.request_lease("worker-b", pin, cpu=4, mem_mb=4096, now=1421.0)
        assert r2["ok"] and r2["lease"]["worker"] == "worker-b"
        assert coord2.get_job("j1")["attempts"] == 2

        # 3. 워커 디스크 부족 → 입장 차단(일 요청 안 함)
        snap_d = Path(td) / "snap"
        snap_d.mkdir()
        w = RemoteWorker(
            "worker-lowdisk",
            cpu=4,
            mem_mb=4096,
            snap_dir=snap_d,
            buffer_dir=Path(td) / "buf",
            pin=pin,
            policy=AdmissionPolicy(min_disk_gb=20.0),
        )
        res = w.step(coord2, lambda j, d: None, Path(td) / "work", free_disk_gb=5.0, now=1425.0)
        assert res["status"] == "idle" and "디스크" in res["reason"]


def test_277_cas_resume_buffer_and_determinism():
    """#277: 이어 올리기, 오프라인 로컬 버퍼, 중복 합치기 vs 결정성 깨짐, 손상 압축 거부."""
    with tempfile.TemporaryDirectory() as td:
        store = ContentStore(Path(td) / "cas")
        out_a = Path(td) / "out_a"
        out_a.mkdir()
        (out_a / "sem.jsonl").write_text('{"ok": true}\n', encoding="utf-8")
        data_a, sha_a = pack_result_dir(out_a)

        # 1. 업로드 중단 → 이어 올리기 완료
        mid = len(data_a) // 2
        assert store.append_chunk("up1", 0, data_a[:mid]) == mid
        assert store.upload_offset("up1") == mid
        assert store.append_chunk("up1", mid, data_a[mid:]) == len(data_a)
        fin = store.finalize_upload("up1", "p00", sha_a, worker="worker-a")
        assert fin["ok"] and fin["status"] == "stored" and store.has_blob(sha_a)

        # 2. 같은 조각, 같은 해시 재도착 → 중복 합치기
        dup = store.put_result("p00", data_a, sha_a, worker="worker-b")
        assert dup["ok"] and dup["status"] == "deduplicated" and len(dup["shas"]) == 1

        # 3. 같은 조각, 다른 해시 도착 → 둘 다 보관 + determinism_failed
        out_b = Path(td) / "out_b"
        out_b.mkdir()
        (out_b / "sem.jsonl").write_text('{"ok": false}\n', encoding="utf-8")
        data_b, sha_b = pack_result_dir(out_b)
        bad = store.put_result("p00", data_b, sha_b, worker="worker-c")
        assert not bad["ok"] and bad["status"] == "determinism_failed"
        assert store.has_blob(sha_a) and store.has_blob(sha_b)
        assert store.shard_record("p00")["status"] == "determinism_failed"

        # 4. 손상된 압축 파일 거부 + 감사 로그 기록
        corrupt = b"not-a-valid-gzip-tar"
        import hashlib
        corrupt_sha = hashlib.sha256(corrupt).hexdigest()
        rej = store.put_result("p01", corrupt, corrupt_sha, worker="worker-d")
        assert not rej["ok"] and rej["status"] == "rejected"
        assert "corrupt archive" in rej["reason"]
        assert store.audit.is_file() and "reject" in store.audit.read_text(encoding="utf-8")

        # 5. 코디네이터 오프라인 → 로컬 버퍼 누적 → 복귀 후 전부 업로드·삭제
        buf = ResultBuffer(Path(td) / "buf")
        pin = InputPin(shard_id="p02", commit="c1", snapshot_hash="s1", toolchain_hash="t1")
        coord = Coordinator(Path(td) / "coord")
        coord.enqueue_job("j2", "p02", pin)
        buf.enqueue("j2", "p02", pin.to_dict(), data_a, sha_a)
        assert buf.count() == 1
        # 오프라인(예외 발생) 시 로컬 파일 유지
        sent0, rem0 = buf.flush(lambda rec, b: (_ for _ in ()).throw(ConnectionError("offline")))
        assert sent0 == 0 and rem0 == 1
        # 복귀 후 업로드 및 삭제
        sent1, rem1 = buf.flush(
            lambda rec, b: coord.submit_result(
                str(rec["job_id"]), "worker-a", InputPin.from_dict(rec["pin"]), b, str(rec["sha256"])
            )
        )
        assert sent1 == 1 and rem1 == 0
        assert coord.get_job("j2")["state"] == "done"


def test_278_kbuild_shard_dispatch_and_deadline():
    """#278: 조각 원격 실행·합치기 시한 뒤 본 서버 직접 실행·늦은 결과 해시 대조."""
    with tempfile.TemporaryDirectory() as td:
        shards = [{"shard_id": "p00", "val": "A"}, {"shard_id": "p01", "val": "B"}]

        def run_local(sh):
            d = Path(td) / "local" / sh["shard_id"]
            d.mkdir(parents=True, exist_ok=True)
            (d / "sem.jsonl").write_text(f'{{"shard":"{sh["shard_id"]}","v":"{sh["val"]}"}}\n', encoding="utf-8")
            _, sha = pack_result_dir(d)
            return sha

        # 기준: 워커 없음 (전부 본 서버)
        base = kbuild.dispatch_sem_shards(shards, run_local, remote_fetch_fn=None)
        assert base["p00"]["source"] == "local" and base["p01"]["source"] == "local"

        # 시나리오 1: p00만 원격 도착, p01은 시한 초과 → p01은 본 서버가 직접 실행해 같은 결과
        t_now = [0.0]
        def fake_clock():
            return t_now[0]
        def fake_sleep(dt):
            t_now[0] += dt

        remote_ready = {"p00": (b"ok", base["p00"]["sha256"])}
        got = kbuild.dispatch_sem_shards(
            shards,
            run_local,
            remote_fetch_fn=lambda sid: remote_ready.get(sid),
            expected_sec=1.0,
            deadline_factor=2.0,
            poll_sec=0.5,
            clock=fake_clock,
            sleep_fn=fake_sleep,
        )
        assert got["p00"]["source"] == "remote" and got["p00"]["sha256"] == base["p00"]["sha256"]
        assert got["p01"]["source"] == "local_fallback" and got["p01"]["sha256"] == base["p01"]["sha256"]

        # 시나리오 3: 늦게 도착한 원격 결과가 본 서버와 같으면 유지, 다르면 determinism_failed
        r_same = kbuild.reconcile_late_shard_result(got, "p01", base["p01"]["sha256"])
        assert r_same["status"] == "ok" and r_same["reconciled"] == "matched"
        r_diff = kbuild.reconcile_late_shard_result(got, "p01", "0" * 64)
        assert r_diff["status"] == "determinism_failed" and r_diff["reconciled"] == "mismatch"


def test_280_resource_matching_and_board():
    """#280: 자원 매칭, 본 서버 전용 작업 격리, 워커 오프라인 전환, 현황판 표시."""
    with tempfile.TemporaryDirectory() as td:
        pin = InputPin(shard_id="p00", commit="c1", snapshot_hash="s1", toolchain_hash="t1")
        coord = Coordinator(Path(td) / "coord", lease_ttl=300.0, offline_sec=300.0)
        coord.enqueue_job("big", "p00", pin, req_cpu=4, req_mem_mb=16384, now=1000.0)
        coord.enqueue_job("lean", "p00", pin, req_cpu=2, req_mem_mb=4096, coordinator_only=True, now=1000.0)

        # 메모리 부족 워커 → 큰 작업·본 서버 전용 작업 모두 미할당
        r_small = coord.request_lease("worker-small", pin, cpu=4, mem_mb=8192, now=1000.0)
        assert not r_small["ok"]
        reasons = {x["job_id"]: x["reason"] for x in r_small["rejections"]}
        assert reasons["big"] == "insufficient_resources"
        assert reasons["lean"] == "coordinator_only"

        # 충분한 워커 → big 할당, lean은 여전히 미할당
        r_big = coord.request_lease("worker-big", pin, cpu=8, mem_mb=32768, now=1000.0)
        assert r_big["ok"] and r_big["job"]["job_id"] == "big"

        # 온라인 상태 확인 → 5분(300초) 뒤 오프라인 전환 및 임대 재큐
        sum_on = {w["alias"]: w for w in coord.worker_summary(now=1060.0)}
        assert sum_on["worker-big"]["online"] is True and sum_on["worker-big"]["leases"] == 1
        sum_off = {w["alias"]: w for w in coord.worker_summary(now=1301.0)}
        assert sum_off["worker-big"]["online"] is False and sum_off["worker-big"]["leases"] == 0
        assert coord.get_job("big")["state"] == "queued"

        # 현황판(klaw-queue-board) 워커 렌더링 및 손상 파일 내성
        board = _load_board()
        rows = board.read_remote_workers(str(coord.workers_summary_path))
        assert len(rows) == 2
        txt = board.workers_part({"workers": rows})
        assert "worker-big" in txt and "오프라인" in txt
        # 손상된 파일이어도 예외 없이 빈 목록 반환
        bad_f = Path(td) / "corrupt.json"
        bad_f.write_text("{broken", encoding="utf-8")
        assert board.read_remote_workers(str(bad_f)) == []


if __name__ == "__main__":
    test_279_pinning_and_sync()
    test_276_lease_heartbeat_requeue_and_restart()
    test_277_cas_resume_buffer_and_determinism()
    test_278_kbuild_shard_dispatch_and_deadline()
    test_280_resource_matching_and_board()
    print("remote worker tests ok")

#!/usr/bin/env python3
"""scripts/remote_build_worker.py 테스트 (INV-10 양성/음성 대조 쌍).

실행: python3 scripts/test_remote_build_worker.py

양성: 정상 할당→heartbeat→제출→검증→주입이 되고, gpu 무관 단계는
gpu off/auto 가 같은 작업으로 정규화된다.
음성: 해시 변조·부분 전송·빈 산출물·예상 외 파일·만료 워커의 늦은
결과·gpu 의존 단계의 gpu=any 정규화 시도는 모두 거부되고, 거부된
작업은 재배정 가능 상태로 돌아간다.
"""

import hashlib
import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import remote_build_worker as rbw  # noqa: E402

SCRIPT = Path(__file__).resolve().parent / "remote_build_worker.py"
INPUT_HASH = hashlib.sha256(b"input-bytes").hexdigest()


def make_spec(stage="tables", shard="p04", gpu="off", **overrides):
    spec = {
        "stage": stage,
        "shard": shard,
        "gpu": gpu,
        "slice_fields": {
            "date": "20261228",
            "eff_date": "20261228",
            "out": "out-token-1",
            "store": "store-token-1",
            "gpu": gpu,
        },
        "input_hashes": {"inputs/shard.jsonl": INPUT_HASH},
        "expected_outputs": ["shard/out.jsonl", "shard/meta.json"],
    }
    spec.update(overrides)
    return spec


class RemoteBuildWorkerTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.base = Path(self.tmp.name)
        self.coord = rbw.Coordinator(self.base / "coord")
        self.now = 1_700_000_000.0

    def tearDown(self):
        self.tmp.cleanup()

    # -- 도우미 ------------------------------------------------------------

    def add_and_assign(self, spec=None, worker="worker-a", ttl=100):
        record = self.coord.add_job(spec or make_spec(), now=self.now)
        lease = self.coord.assign(
            record["spec"]["job_id"], worker, ttl_seconds=ttl, now=self.now
        )
        return record["spec"], lease

    def make_output(self, name="output", files=None):
        out = self.base / name
        files = files or {
            "shard/out.jsonl": b'{"a":1}\n',
            "shard/meta.json": b'{"laws":3}\n',
        }
        for rel, data in files.items():
            p = out / rel
            p.parent.mkdir(parents=True, exist_ok=True)
            p.write_bytes(data)
        return out

    def submit(self, spec, lease, output=None, staging_name="staging"):
        return rbw.submit_result(
            spec,
            lease["worker"],
            lease["token"],
            lease["epoch"],
            output or self.make_output(),
            self.base / staging_name,
        )

    # -- gpu 정규화 (양성/음성) ---------------------------------------------

    def test_gpu_independent_stage_normalizes_off_and_auto(self):
        off = rbw.normalize_job_spec(make_spec(stage="tables", gpu="off"))
        auto = rbw.normalize_job_spec(make_spec(stage="tables", gpu="auto"))
        self.assertEqual(off["normalized_slice_key"], auto["normalized_slice_key"])
        self.assertEqual(off["job_id"], auto["job_id"])
        self.assertEqual(off["normalized_slice_fields"]["gpu"], "any")
        self.assertFalse(off["gpu_dependent"])

    def test_gpu_dependent_stage_keeps_gpu_in_key(self):
        off = rbw.normalize_job_spec(make_spec(stage="sem", gpu="off"))
        auto = rbw.normalize_job_spec(make_spec(stage="sem", gpu="auto"))
        self.assertNotEqual(off["normalized_slice_key"], auto["normalized_slice_key"])
        self.assertNotEqual(off["job_id"], auto["job_id"])
        self.assertEqual(off["normalized_slice_fields"]["gpu"], "off")
        self.assertTrue(off["gpu_dependent"])

    def test_gpu_dependent_stage_cannot_claim_independent(self):
        with self.assertRaises(rbw.ValidationError):
            rbw.normalize_job_spec(
                make_spec(stage="sem", gpu="off", gpu_dependent=False)
            )
        with self.assertRaises(rbw.ValidationError):
            rbw.normalize_job_spec(make_spec(stage="sem", gpu="any"))

    def test_unknown_stage_cannot_claim_independent(self):
        with self.assertRaises(rbw.ValidationError):
            rbw.normalize_job_spec(make_spec(stage="mystery", gpu_dependent=False))
        with self.assertRaises(rbw.ValidationError):
            rbw.normalize_job_spec(make_spec(stage="mystery"))
        # 명시적으로 gpu 의존이라고 선언하면 허용된다 (보수적 방향).
        spec = rbw.normalize_job_spec(make_spec(stage="mystery", gpu_dependent=True))
        self.assertTrue(spec["gpu_dependent"])

    def test_slice_fields_reject_paths(self):
        spec = make_spec()
        spec["slice_fields"]["out"] = "/some/internal/path"
        with self.assertRaises(rbw.ValidationError):
            rbw.normalize_job_spec(spec)

    # -- 명세 검증 (INV-03) --------------------------------------------------

    def test_empty_inputs_and_outputs_rejected(self):
        with self.assertRaises(rbw.ValidationError):
            rbw.normalize_job_spec(make_spec(input_hashes={}))
        with self.assertRaises(rbw.ValidationError):
            rbw.normalize_job_spec(make_spec(expected_outputs=[]))

    def test_traversal_and_duplicate_outputs_rejected(self):
        with self.assertRaises(rbw.ValidationError):
            rbw.normalize_job_spec(make_spec(expected_outputs=["../escape"]))
        with self.assertRaises(rbw.ValidationError):
            rbw.normalize_job_spec(make_spec(expected_outputs=["/abs/path"]))
        with self.assertRaises(rbw.ValidationError):
            rbw.normalize_job_spec(
                make_spec(expected_outputs=["a.json", "a.json"])
            )

    def test_duplicate_job_id_with_different_spec_rejected(self):
        self.coord.add_job(make_spec(job_id="fixed-job"), now=self.now)
        # 같은 명세 재등록은 멱등하다.
        self.coord.add_job(make_spec(job_id="fixed-job"), now=self.now)
        with self.assertRaises(rbw.ValidationError):
            self.coord.add_job(
                make_spec(job_id="fixed-job", shard="p05"), now=self.now
            )

    # -- 정상 경로 (양성) ------------------------------------------------------

    def test_happy_path_assign_submit_accept(self):
        spec, lease = self.add_and_assign()
        self.submit(spec, lease)
        dest = self.base / "dest"
        result = self.coord.accept(
            spec["job_id"], self.base / "staging", dest, now=self.now + 10
        )
        self.assertEqual(result["status"], "done")
        self.assertFalse(result["already_done"])
        self.assertEqual((dest / "shard/out.jsonl").read_bytes(), b'{"a":1}\n')
        self.assertEqual(self.coord.get_job(spec["job_id"])["status"], "done")
        # 완료 후 재수락은 멱등하다 (주입 직후 중단 후 재개 상황).
        again = self.coord.accept(
            spec["job_id"], self.base / "staging", dest, now=self.now + 20
        )
        self.assertTrue(again["already_done"])

    def test_known_output_hash_binding(self):
        good = hashlib.sha256(b'{"a":1}\n').hexdigest()
        spec, lease = self.add_and_assign(
            make_spec(expected_output_hashes={"shard/out.jsonl": good})
        )
        self.submit(spec, lease)
        result = self.coord.accept(
            spec["job_id"], self.base / "staging", self.base / "dest",
            now=self.now + 1,
        )
        self.assertEqual(result["status"], "done")

    # -- 할당·lease (양성/음성) ------------------------------------------------

    def test_double_assign_rejected_while_lease_active(self):
        spec, _ = self.add_and_assign()
        with self.assertRaises(rbw.LeaseError):
            self.coord.assign(
                spec["job_id"], "worker-b", ttl_seconds=100, now=self.now + 1
            )

    def test_heartbeat_extends_lease(self):
        spec, lease = self.add_and_assign(ttl=100)
        self.coord.heartbeat(
            spec["job_id"], "worker-a", lease["token"], now=self.now + 90
        )
        # 원래 만료 시각을 지나도 재배정되지 않는다.
        with self.assertRaises(rbw.LeaseError):
            self.coord.assign(
                spec["job_id"], "worker-b", ttl_seconds=100, now=self.now + 150
            )
        # 연장된 만료(190)를 지나면 재배정된다.
        lease_b = self.coord.assign(
            spec["job_id"], "worker-b", ttl_seconds=100, now=self.now + 191
        )
        self.assertEqual(lease_b["epoch"], lease["epoch"] + 1)

    def test_wrong_token_heartbeat_rejected(self):
        spec, _ = self.add_and_assign()
        with self.assertRaises(rbw.LeaseError):
            self.coord.heartbeat(
                spec["job_id"], "worker-a", "0" * 32, now=self.now + 1
            )

    def test_worker_death_expiry_and_reassign(self):
        spec, lease_a = self.add_and_assign(ttl=100)
        # 워커 사망: heartbeat 중단. 만료 전에는 회수되지 않는다.
        self.assertEqual(self.coord.expire(now=self.now + 50)["expired"], [])
        expired = self.coord.expire(now=self.now + 101)
        self.assertEqual(expired["expired"], [spec["job_id"]])
        self.assertEqual(self.coord.get_job(spec["job_id"])["status"], "pending")
        # 만료된 lease 는 heartbeat 로 되살릴 수 없다.
        with self.assertRaises(rbw.LeaseError):
            self.coord.heartbeat(
                spec["job_id"], "worker-a", lease_a["token"], now=self.now + 102
            )
        lease_b = self.coord.assign(
            spec["job_id"], "worker-b", ttl_seconds=100, now=self.now + 102
        )
        self.submit(spec, lease_b, staging_name="staging-b")
        result = self.coord.accept(
            spec["job_id"], self.base / "staging-b", self.base / "dest",
            now=self.now + 110,
        )
        self.assertEqual(result["status"], "done")

    def test_late_result_from_expired_worker_rejected_fencing(self):
        spec, lease_a = self.add_and_assign(ttl=100)
        # 워커 A 가 늦게 제출물을 만들었지만, 그 사이 lease 가 만료돼
        # 워커 B 에게 재배정됐다.
        self.submit(spec, lease_a, staging_name="staging-a")
        lease_b = self.coord.assign(
            spec["job_id"], "worker-b", ttl_seconds=100, now=self.now + 101
        )
        dest = self.base / "dest"
        with self.assertRaises(rbw.LeaseError):
            self.coord.accept(
                spec["job_id"], self.base / "staging-a", dest, now=self.now + 102
            )
        self.assertFalse(dest.exists())
        # 현재 lease(B)는 건드려지지 않아 정상 완료할 수 있다.
        self.submit(spec, lease_b, output=self.make_output("output-b"),
                    staging_name="staging-b")
        result = self.coord.accept(
            spec["job_id"], self.base / "staging-b", dest, now=self.now + 103
        )
        self.assertEqual(result["status"], "done")

    def test_max_jobs_per_worker(self):
        record1 = self.coord.add_job(make_spec(shard="p04"), now=self.now)
        record2 = self.coord.add_job(make_spec(shard="p05"), now=self.now)
        self.coord.assign(record1["spec"]["job_id"], "worker-a",
                          ttl_seconds=100, max_jobs_per_worker=1, now=self.now)
        with self.assertRaises(rbw.LeaseError):
            self.coord.assign(record2["spec"]["job_id"], "worker-a",
                              ttl_seconds=100, max_jobs_per_worker=1, now=self.now)

    # -- 결과 검증 (음성) ------------------------------------------------------

    def assert_rejected_and_requeued(self, spec, staging_name="staging"):
        dest = self.base / "dest"
        with self.assertRaises(rbw.RejectError):
            self.coord.accept(
                spec["job_id"], self.base / staging_name, dest, now=self.now + 10
            )
        self.assertFalse(dest.exists())
        record = self.coord.get_job(spec["job_id"])
        self.assertEqual(record["status"], "pending")
        self.assertEqual(record["attempts"], 1)
        # 재배정 가능해야 한다.
        lease = self.coord.assign(
            spec["job_id"], "worker-b", ttl_seconds=100, now=self.now + 11
        )
        self.assertEqual(lease["worker"], "worker-b")

    def test_tampered_file_rejected(self):
        spec, lease = self.add_and_assign()
        self.submit(spec, lease)
        victim = self.base / "staging/result/shard/out.jsonl"
        victim.write_bytes(b'{"a":2}\n')  # 같은 크기 변조: 해시 검사만 잡을 수 있다
        self.assert_rejected_and_requeued(spec)

    def test_partial_transfer_rejected(self):
        spec, lease = self.add_and_assign()
        self.submit(spec, lease)
        os.unlink(self.base / "staging/result/shard/meta.json")
        self.assert_rejected_and_requeued(spec)

    def test_extra_file_rejected(self):
        spec, lease = self.add_and_assign()
        self.submit(spec, lease)
        (self.base / "staging/result/shard/extra.json").write_bytes(b"{}\n")
        self.assert_rejected_and_requeued(spec)

    def test_empty_output_file_rejected(self):
        spec, lease = self.add_and_assign()
        output = self.make_output(
            files={"shard/out.jsonl": b"", "shard/meta.json": b'{"laws":3}\n'}
        )
        with self.assertRaises(rbw.RejectError):
            self.submit(spec, lease, output=output)

    def test_wrong_known_output_hash_rejected(self):
        wrong = hashlib.sha256(b"different").hexdigest()
        spec, lease = self.add_and_assign(
            make_spec(expected_output_hashes={"shard/out.jsonl": wrong})
        )
        with self.assertRaises(rbw.RejectError):
            self.submit(spec, lease)

    def test_manifest_binding_mismatch_rejected(self):
        spec, lease = self.add_and_assign()
        self.submit(spec, lease)
        manifest_path = self.base / "staging/result-manifest.json"
        manifest = json.loads(manifest_path.read_text())
        manifest["input_digest"] = hashlib.sha256(b"other-input").hexdigest()
        manifest_path.write_text(json.dumps(manifest))
        self.assert_rejected_and_requeued(spec)

    def test_symlink_output_rejected(self):
        spec, lease = self.add_and_assign()
        output = self.make_output()
        target = self.base / "outside.json"
        target.write_bytes(b'{"laws":3}\n')
        os.unlink(output / "shard/meta.json")
        os.symlink(target, output / "shard/meta.json")
        with self.assertRaises(rbw.RejectError):
            self.submit(spec, lease, output=output)

    def test_dest_with_different_content_not_overwritten(self):
        spec, lease = self.add_and_assign()
        self.submit(spec, lease)
        dest = self.base / "dest"
        (dest / "shard").mkdir(parents=True)
        (dest / "shard/out.jsonl").write_bytes(b'{"preexisting":true}\n')
        (dest / "shard/meta.json").write_bytes(b'{"laws":3}\n')
        with self.assertRaises(rbw.RejectError):
            self.coord.accept(
                spec["job_id"], self.base / "staging", dest, now=self.now + 10
            )
        self.assertEqual(
            (dest / "shard/out.jsonl").read_bytes(), b'{"preexisting":true}\n'
        )
        self.assertEqual(self.coord.get_job(spec["job_id"])["status"], "pending")

    def test_dest_with_identical_content_is_idempotent(self):
        # 주입 rename 직후 코디네이터가 중단돼 done 기록이 없는 상황.
        spec, lease = self.add_and_assign()
        output = self.make_output()
        self.submit(spec, lease, output=output)
        dest = self.base / "dest"
        dest.mkdir()
        for rel in spec["expected_outputs"]:
            p = dest / rel
            p.parent.mkdir(parents=True, exist_ok=True)
            p.write_bytes((output / rel).read_bytes())
        result = self.coord.accept(
            spec["job_id"], self.base / "staging", dest, now=self.now + 10
        )
        self.assertEqual(result["status"], "done")
        self.assertTrue(result["already_done"])

    # -- 워커 실행 모드 ---------------------------------------------------------

    def test_run_job_with_operator_command(self):
        spec, lease = self.add_and_assign()
        workdir = self.base / "work"
        workdir.mkdir()
        code = (
            "import os, pathlib;"
            "out = pathlib.Path(os.environ['KLAW_OUTPUT_DIR']);"
            "(out / 'shard').mkdir(parents=True, exist_ok=True);"
            "(out / 'shard/out.jsonl').write_bytes(b'{\"a\":1}\\n');"
            "(out / 'shard/meta.json').write_bytes(b'{\"laws\":3}\\n')"
        )
        rbw.run_job(
            spec, lease["worker"], lease["token"], lease["epoch"],
            workdir, self.base / "run-output", self.base / "staging",
            command=[sys.executable, "-c", code],
        )
        result = self.coord.accept(
            spec["job_id"], self.base / "staging", self.base / "dest",
            now=self.now + 10,
        )
        self.assertEqual(result["status"], "done")

    def test_run_job_command_from_spec_requires_allow_flag(self):
        spec, lease = self.add_and_assign(
            make_spec(command=[sys.executable, "-c", "pass"])
        )
        with self.assertRaises(rbw.WorkerError):
            rbw.run_job(
                spec, lease["worker"], lease["token"], lease["epoch"],
                self.base, self.base / "run-output", self.base / "staging",
            )

    def test_run_job_failure_does_not_submit(self):
        spec, lease = self.add_and_assign()
        with self.assertRaises(rbw.WorkerError):
            rbw.run_job(
                spec, lease["worker"], lease["token"], lease["epoch"],
                self.base, self.base / "run-output", self.base / "staging",
                command=[sys.executable, "-c", "raise SystemExit(3)"],
            )
        self.assertFalse((self.base / "staging").exists())

    # -- CLI 스모크 --------------------------------------------------------------

    def run_cli(self, *argv):
        return subprocess.run(
            [sys.executable, str(SCRIPT), *argv],
            capture_output=True, text=True, timeout=60,
        )

    def test_cli_end_to_end(self):
        root = self.base / "cli-coord"
        spec_path = self.base / "spec.json"
        spec_path.write_text(json.dumps(make_spec()))
        r = self.run_cli("add-job", "--root", str(root), "--spec", str(spec_path))
        self.assertEqual(r.returncode, 0, r.stderr)
        job_id = json.loads(r.stdout)["job_id"]

        lease_path = self.base / "lease.json"
        r = self.run_cli(
            "assign", "--root", str(root), "--job", job_id,
            "--worker", "worker-a", "--lease-out", str(lease_path),
        )
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertNotIn("token", r.stdout)  # 토큰은 stdout 에 찍지 않는다

        r = self.run_cli("show-job", "--root", str(root), "--job", job_id)
        self.assertEqual(r.returncode, 0, r.stderr)
        worker_spec_path = self.base / "worker-spec.json"
        worker_spec_path.write_text(r.stdout)

        output = self.make_output("cli-output")
        staging = self.base / "cli-staging"
        r = self.run_cli(
            "submit", "--spec", str(worker_spec_path), "--lease", str(lease_path),
            "--output-dir", str(output), "--staging", str(staging),
        )
        self.assertEqual(r.returncode, 0, r.stderr)

        dest = self.base / "cli-dest"
        r = self.run_cli(
            "accept", "--root", str(root), "--job", job_id,
            "--staging", str(staging), "--dest", str(dest),
        )
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertTrue((dest / "shard/out.jsonl").is_file())

        r = self.run_cli("status", "--root", str(root))
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertEqual(json.loads(r.stdout)["jobs"][0]["status"], "done")

    def test_cli_rejects_tampered_result(self):
        root = self.base / "cli-coord2"
        spec_path = self.base / "spec2.json"
        spec_path.write_text(json.dumps(make_spec()))
        r = self.run_cli("add-job", "--root", str(root), "--spec", str(spec_path))
        job_id = json.loads(r.stdout)["job_id"]
        lease_path = self.base / "lease2.json"
        self.run_cli("assign", "--root", str(root), "--job", job_id,
                     "--worker", "worker-a", "--lease-out", str(lease_path))
        output = self.make_output("cli-output2")
        staging = self.base / "cli-staging2"
        r = self.run_cli("submit", "--spec", str(spec_path),
                         "--lease", str(lease_path),
                         "--output-dir", str(output), "--staging", str(staging))
        self.assertEqual(r.returncode, 0, r.stderr)
        (staging / "result/shard/meta.json").write_bytes(b'{"laws":9}\n')  # 같은 크기 변조
        r = self.run_cli("accept", "--root", str(root), "--job", job_id,
                         "--staging", str(staging),
                         "--dest", str(self.base / "cli-dest2"))
        self.assertNotEqual(r.returncode, 0)
        self.assertFalse((self.base / "cli-dest2").exists())


if __name__ == "__main__":
    unittest.main(verbosity=2)

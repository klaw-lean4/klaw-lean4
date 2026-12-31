#!/usr/bin/env python3
"""scripts/repos_bump.py 테스트 (INV-08, INV-10 양성/음성 대조 쌍).

실행: python3 tests/test_repos_bump.py
"""
import errno
import json
import os
import stat
import subprocess
import sys
import tempfile
import unittest
from unittest import mock
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "scripts"))

import repos_bump  # noqa: E402

COMMIT = "60a434d33b8c0e200b733f36f38eb2e534e3bfdd"
TAG_OBJECT = "dc1854db50571c3cd4ec6063b5a6ca8965f4635c"
OTHER = "a" * 40
OTHER2 = "b" * 40


def no_verify(name, info, tag, rev):
    """실측 검증은 CommitObjectVerifyTest 가 실제 git 으로 담당한다."""
    return None


def line(rev, tag):
    return f"{rev}\trefs/tags/{tag}"


def lock_with(tag="v0.1.3", rev=COMMIT):
    return {
        "schema": 1,
        "repos": {
            "klaw-verify": {
                "url": "https://example.invalid/klaw-verify.git",
                "tag": tag,
                "rev": rev,
                "bins": [],
            }
        },
    }


class ParseAndSelectTest(unittest.TestCase):
    def test_annotated_peeled_after_lightweight(self):
        out = "\n".join([line(TAG_OBJECT, "v0.1.3"), line(COMMIT, "v0.1.3^{}")])
        self.assertEqual(
            repos_bump.select_latest(repos_bump.parse_ls_remote(out)),
            ("v0.1.3", COMMIT),
        )

    def test_annotated_peeled_before_lightweight(self):
        # 역순이어도 peeled 가 lightweight 를 덮는다.
        out = "\n".join([line(COMMIT, "v0.1.3^{}"), line(TAG_OBJECT, "v0.1.3")])
        self.assertEqual(
            repos_bump.select_latest(repos_bump.parse_ls_remote(out)),
            ("v0.1.3", COMMIT),
        )

    def test_lightweight_only(self):
        out = line(COMMIT, "v0.1.3")
        self.assertEqual(
            repos_bump.select_latest(repos_bump.parse_ls_remote(out)),
            ("v0.1.3", COMMIT),
        )

    def test_version_tuple_not_lexicographic(self):
        out = "\n".join([line(OTHER, "v0.1.10"), line(OTHER2, "v0.1.9")])
        self.assertEqual(
            repos_bump.select_latest(repos_bump.parse_ls_remote(out)),
            ("v0.1.10", OTHER),
        )
        out_rev = "\n".join([line(OTHER2, "v0.1.9"), line(OTHER, "v0.1.10")])
        self.assertEqual(
            repos_bump.select_latest(repos_bump.parse_ls_remote(out_rev)),
            ("v0.1.10", OTHER),
        )

    def test_non_release_tags_excluded(self):
        # 프리릴리스·날짜형·선행 0·대문자 V·계층형은 더 커 보여도 제외.
        out = "\n".join(
            [
                line(OTHER, "v9.9.9-rc.1"),
                line(OTHER, "2026-12-28"),
                line(OTHER, "v2026-12-28"),
                line(OTHER, "v09.9.9"),
                line(OTHER, "v9.09.9"),
                line(OTHER, "V9.9.9"),
                line(OTHER, "experimental/v9.9.9"),
                line(OTHER, "experimental/v9.9.9^{}"),
                line(COMMIT, "v0.1.3"),
            ]
        )
        self.assertEqual(
            repos_bump.select_latest(repos_bump.parse_ls_remote(out)),
            ("v0.1.3", COMMIT),
        )

    def test_zero_candidates(self):
        out = "\n".join([line(OTHER, "v9.9.9-rc.1"), line(OTHER, "nightly")])
        self.assertEqual(repos_bump.parse_ls_remote(out), {})
        self.assertIsNone(repos_bump.select_latest({}))
        self.assertEqual(repos_bump.parse_ls_remote(""), {})

    def test_v0_0_0_is_release(self):
        self.assertEqual(repos_bump.version_key("v0.0.0"), (0, 0, 0))
        self.assertIsNone(repos_bump.version_key("v0.0"))
        self.assertIsNone(repos_bump.version_key("v0.0.0.0"))

    def test_non_ascii_digits_excluded(self):
        # NB-1: \\d 는 비ASCII 숫자를 받아 v1\u0663.0.0 == (13, 0, 0) 이
        # 되어 v12.0.0 보다 최신으로 선택됐다. ASCII 숫자만 인정한다.
        for tag in ["v1\u0663.0.0", "v\u0661.0.0", "v\uff11.0.0", "v1.0.\u0660"]:
            with self.subTest(tag=tag):
                self.assertIsNone(repos_bump.version_key(tag))
        out = "\n".join([line(OTHER, "v12.0.0"), line(OTHER2, "v1\u0663.0.0")])
        self.assertEqual(
            repos_bump.select_latest(repos_bump.parse_ls_remote(out)),
            ("v12.0.0", OTHER),
        )
        self.assertEqual(repos_bump.version_key("v13.0.0"), (13, 0, 0))


class PlanAndRunTest(unittest.TestCase):
    def run_lock(self, lock, outputs):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        path = Path(tmp.name) / "repos.lock.json"
        path.write_text(json.dumps(lock, indent=2) + "\n", encoding="utf-8")
        changed = repos_bump.run(
            path, fetch=lambda name, info: outputs[name], verify=no_verify
        )
        return path, changed

    def test_zero_candidates_keeps_pin(self):
        lock = lock_with()
        path, changed = self.run_lock(
            lock, {"klaw-verify": line(OTHER, "v9.9.9-rc.1")}
        )
        self.assertFalse(changed)
        self.assertEqual(json.loads(path.read_text(encoding="utf-8")), lock)

    def test_empty_output_keeps_pin(self):
        lock = lock_with()
        path, changed = self.run_lock(lock, {"klaw-verify": ""})
        self.assertFalse(changed)
        self.assertEqual(json.loads(path.read_text(encoding="utf-8")), lock)

    def test_update_writes_single_trailing_newline(self):
        lock = lock_with(tag="v0.1.2", rev=OTHER2)
        out = "\n".join([line(TAG_OBJECT, "v0.1.3"), line(COMMIT, "v0.1.3^{}")])
        path, changed = self.run_lock(lock, {"klaw-verify": out})
        self.assertTrue(changed)
        text = path.read_text(encoding="utf-8")
        expected = lock_with()
        self.assertEqual(text, json.dumps(expected, indent=2) + "\n")
        self.assertFalse(text.endswith("\n\n"))

    def test_no_change_does_not_rewrite(self):
        lock = lock_with()
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        path = Path(tmp.name) / "repos.lock.json"
        compact = json.dumps(lock)
        path.write_text(compact, encoding="utf-8")
        changed = repos_bump.run(
            path,
            fetch=lambda name, info: line(COMMIT, "v0.1.3"),
            verify=no_verify,
        )
        self.assertFalse(changed)
        self.assertEqual(path.read_text(encoding="utf-8"), compact)

    def test_verify_called_for_unchanged_pin(self):
        # validNB-2: 변경 없는 핀도 커밋 오브젝트 검증을 거친다.
        # verify 를 변경 시에만 호출하는 뮤턴트를 검출한다.
        calls = []
        lock = lock_with()
        self.assertEqual(
            repos_bump.plan_updates(
                lock,
                {"klaw-verify": line(COMMIT, "v0.1.3")},
                verify=lambda *args: calls.append(args),
            ),
            {},
        )
        self.assertEqual(len(calls), 1)
        self.assertEqual(calls[0][0], "klaw-verify")
        self.assertEqual(calls[0][2:], ("v0.1.3", COMMIT))

    def test_invalid_rev_fails_without_touching_lock(self):
        for bad_rev in ["abc123", "g" * 40, "a" * 41, "A" * 40, ""]:
            with self.subTest(bad_rev=bad_rev):
                lock = lock_with(tag="v0.1.2", rev=OTHER2)
                tmp = tempfile.TemporaryDirectory()
                self.addCleanup(tmp.cleanup)
                path = Path(tmp.name) / "repos.lock.json"
                original = json.dumps(lock, indent=2) + "\n"
                path.write_text(original, encoding="utf-8")
                with self.assertRaises(ValueError):
                    repos_bump.run(
                        path,
                        fetch=lambda name, info, r=bad_rev: line(r, "v0.1.3"),
                        verify=no_verify,
                    )
                self.assertEqual(path.read_text(encoding="utf-8"), original)

    def test_invalid_rev_blocks_other_repo_update(self):
        # 한 repo 의 rev 검증 실패 시 다른 repo 갱신도 기록되지 않는다.
        lock = lock_with(tag="v0.1.2", rev=OTHER2)
        lock["repos"]["klaw-store"] = {
            "url": "https://example.invalid/klaw-store.git",
            "tag": "v0.1.0",
            "rev": OTHER2,
            "bins": [],
        }
        outputs = {
            "klaw-verify": line(COMMIT, "v0.1.3"),
            "klaw-store": line("not-a-sha", "v0.1.1"),
        }
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        path = Path(tmp.name) / "repos.lock.json"
        original = json.dumps(lock, indent=2) + "\n"
        path.write_text(original, encoding="utf-8")
        with self.assertRaises(ValueError):
            repos_bump.run(
                path, fetch=lambda name, info: outputs[name], verify=no_verify
            )
        self.assertEqual(path.read_text(encoding="utf-8"), original)


class DowngradeGuardTest(unittest.TestCase):
    """NB-3: 다운그레이드 계획은 경고 없이 서지 않고 거부된다."""

    def test_downgrade_refused_and_lock_untouched(self):
        lock = lock_with(tag="v0.2.0", rev=OTHER)
        with self.assertRaises(ValueError):
            repos_bump.plan_updates(
                lock, {"klaw-verify": line(OTHER2, "v0.1.3")}, verify=no_verify
            )
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        path = Path(tmp.name) / "repos.lock.json"
        original = json.dumps(lock, indent=2) + "\n"
        path.write_text(original, encoding="utf-8")
        with self.assertRaises(ValueError):
            repos_bump.run(
                path,
                fetch=lambda name, info: line(OTHER2, "v0.1.3"),
                verify=no_verify,
            )
        self.assertEqual(path.read_text(encoding="utf-8"), original)

    def test_upgrade_and_same_tag_rev_move_allowed(self):
        # 양성 대조: 업그레이드와 같은 태그 rev 이동(force-move)은 허용.
        lock = lock_with(tag="v0.1.3", rev=OTHER)
        self.assertEqual(
            repos_bump.plan_updates(
                lock, {"klaw-verify": line(OTHER2, "v0.2.0")}, verify=no_verify
            ),
            {"klaw-verify": ("v0.2.0", OTHER2)},
        )
        self.assertEqual(
            repos_bump.plan_updates(
                lock, {"klaw-verify": line(OTHER2, "v0.1.3")}, verify=no_verify
            ),
            {"klaw-verify": ("v0.1.3", OTHER2)},
        )
        self.assertEqual(
            repos_bump.plan_updates(
                lock, {"klaw-verify": line(OTHER, "v0.1.3")}, verify=no_verify
            ),
            {},
        )

    def test_non_release_current_pin_refused(self):
        # 비교할 수 없는 수동 핀은 자동 교체하지 않고 크게 실패한다.
        lock = lock_with(tag="nightly", rev=OTHER)
        with self.assertRaises(ValueError):
            repos_bump.plan_updates(
                lock, {"klaw-verify": line(OTHER2, "v0.1.3")}, verify=no_verify
            )


class AtomicWriteTest(unittest.TestCase):
    """NB-4 (INV-07): lock 기록은 임시 파일 + 원자적 rename 이다."""

    def test_write_preserves_mode_and_leaves_no_temp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        path = Path(tmp.name) / "repos.lock.json"
        path.write_text("{}\n", encoding="utf-8")
        os.chmod(path, 0o640)
        repos_bump.write_lock_atomically(path, lock_with())
        self.assertEqual(stat.S_IMODE(path.stat().st_mode), 0o640)
        self.assertEqual(json.loads(path.read_text(encoding="utf-8")), lock_with())
        self.assertEqual([p.name for p in Path(tmp.name).iterdir()], [path.name])

    def test_data_fsync_happens_before_replace(self):
        # validNB-1: rename 전에 데이터 fsync 가 있어야 한다.
        # os.fsync(handle.fileno()) 를 지운 뮤턴트를 검출한다.
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        path = Path(tmp.name) / "repos.lock.json"
        path.write_text("{}\n", encoding="utf-8")
        real_fsync = os.fsync
        real_replace = os.replace
        fsync_calls_at_replace = []
        with mock.patch.object(
            repos_bump.os, "fsync", wraps=real_fsync
        ) as fsync_mock:
            def replace_spy(src, dst):
                fsync_calls_at_replace.append(fsync_mock.call_count)
                return real_replace(src, dst)
            with mock.patch.object(repos_bump.os, "replace", replace_spy):
                repos_bump.write_lock_atomically(path, lock_with())
        self.assertEqual(len(fsync_calls_at_replace), 1)
        self.assertGreaterEqual(fsync_calls_at_replace[0], 1)

    def test_replace_failure_keeps_original_and_cleans_temp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        path = Path(tmp.name) / "repos.lock.json"
        original = json.dumps(lock_with(), indent=2) + "\n"
        path.write_text(original, encoding="utf-8")
        with mock.patch.object(
            repos_bump.os, "replace", side_effect=OSError("injected")
        ):
            with self.assertRaises(OSError):
                repos_bump.write_lock_atomically(
                    path, lock_with(tag="v0.2.0", rev=OTHER)
                )
        self.assertEqual(path.read_text(encoding="utf-8"), original)
        self.assertEqual([p.name for p in Path(tmp.name).iterdir()], [path.name])


    def test_dir_fsync_failure_is_not_swallowed(self):
        # INV-07: 부모 디렉토리 fsync EIO 는 성공으로 보고되지 않는다.
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        path = Path(tmp.name) / "repos.lock.json"
        path.write_text("{}\n", encoding="utf-8")
        real_fsync = os.fsync
        calls = []
        def fsync_spy(fd):
            calls.append(fd)
            if len(calls) == 2:
                raise OSError(errno.EIO, "injected dir fsync failure")
            return real_fsync(fd)
        with mock.patch.object(repos_bump.os, "fsync", fsync_spy):
            with self.assertRaises(OSError):
                repos_bump.write_lock_atomically(path, lock_with())
        self.assertEqual([p.name for p in Path(tmp.name).iterdir()], [path.name])

    def test_dir_fsync_unsupported_is_tolerated(self):
        # 디렉토리 fsync 미지원 파일시스템의 명시적 오류만 허용한다.
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        path = Path(tmp.name) / "repos.lock.json"
        path.write_text("{}\n", encoding="utf-8")
        real_fsync = os.fsync
        calls = []
        def fsync_spy(fd):
            calls.append(fd)
            if len(calls) == 2:
                raise OSError(errno.EINVAL, "injected unsupported")
            return real_fsync(fd)
        with mock.patch.object(repos_bump.os, "fsync", fsync_spy):
            repos_bump.write_lock_atomically(path, lock_with())
        self.assertEqual(json.loads(path.read_text(encoding="utf-8")), lock_with())


def make_git_repo(path):
    """커밋 1개와 annotated/lightweight/blob/tree 태그를 가진 저장소."""
    path.mkdir(parents=True)
    def git(*args):
        return subprocess.check_output(
            ["git", "-C", str(path), *args], text=True
        ).strip()
    subprocess.check_call(["git", "init", "-q", str(path)])
    git("config", "user.email", "probe@example.invalid")
    git("config", "user.name", "probe")
    (path / "f").write_text("x\n", encoding="utf-8")
    git("add", "f")
    git("commit", "-qm", "c1")
    commit = git("rev-parse", "HEAD")
    blob = git("hash-object", "-w", "f")
    tree = git("rev-parse", "HEAD^{tree}")
    git("tag", "-a", "v0.1.0", "-m", "annotated commit")
    git("tag", "v0.2.0")
    git("tag", "-a", "v0.3.0", "-m", "annotated blob", blob)
    git("tag", "v0.4.0", blob)
    git("tag", "-a", "v0.5.0", "-m", "annotated tree", tree)
    return {"commit": commit, "blob": blob, "tree": tree}


class CommitObjectVerifyTest(unittest.TestCase):
    """NB-2: rev 가 커밋 오브젝트인지 실제 git fetch 로 실측 검증한다."""

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.repo = Path(tmp.name) / "r"
        self.objects = make_git_repo(self.repo)
        self.info = {"url": str(self.repo)}

    def test_commit_tags_pass(self):
        for tag in ["v0.1.0", "v0.2.0"]:
            with self.subTest(tag=tag):
                repos_bump.verify_rev_is_commit(
                    "r", self.info, tag, self.objects["commit"]
                )

    def test_blob_and_tree_tags_refused(self):
        cases = [
            ("v0.3.0", self.objects["blob"]),
            ("v0.4.0", self.objects["blob"]),
            ("v0.5.0", self.objects["tree"]),
        ]
        for tag, rev in cases:
            with self.subTest(tag=tag):
                with self.assertRaisesRegex(ValueError, "does not peel"):
                    repos_bump.verify_rev_is_commit("r", self.info, tag, rev)

    def test_missing_tag_fetch_failure_refused(self):
        with self.assertRaisesRegex(ValueError, "failed to fetch"):
            repos_bump.verify_rev_is_commit(
                "r", self.info, "v9.9.9", self.objects["commit"]
            )

    def test_rev_mismatch_refused(self):
        with self.assertRaises(ValueError):
            repos_bump.verify_rev_is_commit("r", self.info, "v0.2.0", OTHER)

    def test_run_with_blob_latest_tag_leaves_lock_untouched(self):
        # 최신 태그가 blob 태그면 기본 fetch+verify 경로가 거부한다.
        lock = {
            "schema": 1,
            "repos": {
                "r": {
                    "url": str(self.repo),
                    "tag": "v0.1.0",
                    "rev": self.objects["commit"],
                    "bins": [],
                }
            },
        }
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        path = Path(tmp.name) / "repos.lock.json"
        original = json.dumps(lock, indent=2) + "\n"
        path.write_text(original, encoding="utf-8")
        with self.assertRaises(ValueError):
            repos_bump.run(path)
        self.assertEqual(path.read_text(encoding="utf-8"), original)

    def test_run_updates_to_lightweight_commit_tag(self):
        # 양성 대조: 커밋 태그만 있는 저장소는 정상 갱신된다.
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        repo = Path(tmp.name) / "ok"
        repo.mkdir()
        def git(*args):
            return subprocess.check_output(
                ["git", "-C", str(repo), *args], text=True
            ).strip()
        subprocess.check_call(["git", "init", "-q", str(repo)])
        git("config", "user.email", "probe@example.invalid")
        git("config", "user.name", "probe")
        (repo / "f").write_text("x\n", encoding="utf-8")
        git("add", "f")
        git("commit", "-qm", "c1")
        first = git("rev-parse", "HEAD")
        git("tag", "-a", "v0.1.0", "-m", "annotated")
        (repo / "f").write_text("y\n", encoding="utf-8")
        git("add", "f")
        git("commit", "-qm", "c2")
        second = git("rev-parse", "HEAD")
        git("tag", "v0.2.0")
        lock = {
            "schema": 1,
            "repos": {
                "r": {"url": str(repo), "tag": "v0.1.0", "rev": first, "bins": []}
            },
        }
        path = Path(tmp.name) / "repos.lock.json"
        path.write_text(json.dumps(lock, indent=2) + "\n", encoding="utf-8")
        self.assertTrue(repos_bump.run(path))
        updated = json.loads(path.read_text(encoding="utf-8"))
        self.assertEqual(updated["repos"]["r"]["tag"], "v0.2.0")
        self.assertEqual(updated["repos"]["r"]["rev"], second)


class WorkflowContractTest(unittest.TestCase):
    def test_workflow_calls_script_and_opens_governed_pr(self):
        workflow = (ROOT / ".github/workflows/repos-bump.yml").read_text(
            encoding="utf-8"
        )
        self.assertIn("python3 scripts/repos_bump.py", workflow)
        self.assertNotIn('python3 - <<', workflow)
        self.assertIn("--body-file", workflow)
        self.assertIn("--label mission:M0-spec", workflow)
        self.assertIn("Refs #1192", workflow)
        self.assertIn("Mission Track: M0", workflow)
        # NB-5: 자동 bump PR 본문이 실제 bump 커밋(head)을 기록한다.
        self.assertIn("Bump commit:", workflow)
        self.assertIn("git rev-parse HEAD", workflow)
        self.assertIn("downgrade", workflow)
        self.assertIn("atomic rename", workflow)
        self.assertIn("commit object", workflow)
        # 검증 실패 시 PR 을 열지 않는다.
        self.assertIn("if: ${{ success() }}", workflow)
        self.assertNotIn("!cancelled()", workflow)
        for section in [
            "## 1. Issue & Mission",
            "## 2. 30s Human Review Brief",
            "## 3. Spec Impact",
            "## 4. Silent-Bug Checklist",
            "## 5. Verification Evidence",
            "## 6. Security / Mention Clean",
        ]:
            self.assertIn(section, workflow)

    def test_check_sh_runs_this_test(self):
        check = (ROOT / "scripts/check.sh").read_text(encoding="utf-8")
        self.assertIn("python3 tests/test_repos_bump.py", check)


if __name__ == "__main__":
    unittest.main()

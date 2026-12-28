#!/usr/bin/env python3
"""scripts/repos_bump.py 테스트 (INV-08, INV-10 양성/음성 대조 쌍).

실행: python3 tests/test_repos_bump.py
"""
import json
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "scripts"))

import repos_bump  # noqa: E402

COMMIT = "60a434d33b8c0e200b733f36f38eb2e534e3bfdd"
TAG_OBJECT = "dc1854db50571c3cd4ec6063b5a6ca8965f4635c"
OTHER = "a" * 40
OTHER2 = "b" * 40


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


class PlanAndRunTest(unittest.TestCase):
    def run_lock(self, lock, outputs):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        path = Path(tmp.name) / "repos.lock.json"
        path.write_text(json.dumps(lock, indent=2) + "\n", encoding="utf-8")
        changed = repos_bump.run(path, fetch=lambda name, info: outputs[name])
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
            path, fetch=lambda name, info: line(COMMIT, "v0.1.3")
        )
        self.assertFalse(changed)
        self.assertEqual(path.read_text(encoding="utf-8"), compact)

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
            repos_bump.run(path, fetch=lambda name, info: outputs[name])
        self.assertEqual(path.read_text(encoding="utf-8"), original)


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

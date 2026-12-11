"""scripts/release_check.py 시험: 빈 git 저장소에서 버전 올림 규칙, CHANGELOG 절, 빌드 커밋 대조를 확인한다 (#155)."""

from __future__ import annotations

import subprocess
import sys
import tempfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "scripts"))
import release_check as rc  # noqa: E402

README = "x\n<!-- AUTO_CORPUS_REPORT_START -->\n입력 스냅샷: **2026-12-09** · 끝\n<!-- AUTO_CORPUS_REPORT_END -->\n"
SNAP = '{"date": "2026-12-09", "sha256": "ab", "bodies": 3}\n'
LOG = "# 변경 기록\n\n## [Unreleased]\n\n### 추가\n- 무엇\n"


def sh(root: Path, *args: str) -> str:
    return subprocess.run(["git", *args], cwd=root, check=True, text=True, capture_output=True).stdout.strip()


def commit(root: Path, files: dict[str, str], msg: str) -> str:
    for name, body in files.items():
        p = root / name
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_text(body, encoding="utf-8")
    sh(root, "add", "-A")
    sh(root, "commit", "-q", "-m", msg)
    return sh(root, "rev-parse", "HEAD")


def repo() -> Path:
    root = Path(tempfile.mkdtemp(prefix="relchk-"))
    sh(root, "init", "-q", "-b", "develop")
    sh(root, "config", "user.name", "t")
    sh(root, "config", "user.email", "t@example.invalid")
    return root


def failures(root: Path, **kw) -> list[str]:
    return [m for ok, m in rc.run_check("HEAD", root=root, **kw) if not ok]


def test_semver_and_bump() -> None:
    assert rc.parse_version("0.1.0") == (0, 1, 0)
    for bad in ("1.0", "v1.0.0", "01.0.0", "1.0.0-rc1"):
        try:
            rc.parse_version(bad)
        except ValueError:
            continue
        raise AssertionError(bad)
    assert rc.required_bump(None, []) == "first"
    assert rc.required_bump((0, 1, 0), []) == "patch"
    assert rc.required_bump((0, 1, 0), ["ksem/ksem.py"]) == "minor"
    assert rc.next_version((0, 1, 3), "minor") == (0, 2, 0)
    assert rc.bump_ok((0, 1, 0), (0, 1, 1), "minor", False)  # 결과 경로가 바뀌면 PATCH 로는 안 됨
    assert rc.bump_ok((0, 1, 0), (0, 2, 0), "minor", False) is None
    assert rc.bump_ok((0, 1, 0), (0, 1, 1), "patch", False) is None
    assert rc.bump_ok((0, 1, 0), (0, 1, 0), "patch", False)  # 같은 버전
    assert rc.bump_ok((0, 9, 0), (1, 0, 0), "minor", False)  # MAJOR 는 명시해야
    assert rc.bump_ok((0, 9, 0), (1, 0, 0), "minor", True) is None


def test_first_release_flow() -> None:
    root = repo()
    build = commit(root, {"ksem/a.py": "1\n", "README.md": README, "CHANGELOG.md": LOG, "VERSION": "0.0.0\n", "data/snapshots/2026-12-09.json": SNAP}, "init")
    # prepare 전: [0.1.0] 절 없음
    assert any("절이 없음" in m for m in failures(root))
    rc.prepare("0.1.0", "2026-12-09", build, "2026-12-12", root=root)
    text = (root / "CHANGELOG.md").read_text(encoding="utf-8")
    assert "## [Unreleased]\n\n## [0.1.0] - 2026-12-12 · 데이터 2026-12-09" in text
    assert f"- 빌드 커밋: `{build}`" in text and "- 비교: 첫 릴리스" in text
    sec = rc.find_section(text, "0.1.0")
    assert sec and sec["build"] == build and "- 무엇" in sec["body"]
    assert rc.find_section(text, "Unreleased")["body"] == ""
    commit(root, {}, "release 0.1.0")
    assert failures(root) == [], failures(root)
    # 빈 [Unreleased] 로는 다음 prepare 를 하지 않음
    try:
        rc.prepare("0.1.1", "2026-12-09", build, "2026-12-13", root=root)
        raise AssertionError("빈 릴리스")
    except ValueError:
        pass


def test_build_commit_must_match_result_paths() -> None:
    root = repo()
    build = commit(root, {"ksem/a.py": "1\n", "README.md": README, "CHANGELOG.md": LOG, "VERSION": "0.0.0\n", "data/snapshots/2026-12-09.json": SNAP}, "init")
    commit(root, {"ksem/a.py": "2\n"}, "result change after build")
    rc.prepare("0.1.0", "2026-12-09", build, "2026-12-12", root=root)
    commit(root, {}, "release")
    bad = failures(root)
    assert len(bad) == 1 and "결과 경로 변경" in bad[0] and "ksem/a.py" in bad[0], bad
    # 문서만 바뀐 것은 괜찮음
    root2 = repo()
    b2 = commit(root2, {"ksem/a.py": "1\n", "README.md": README, "CHANGELOG.md": LOG, "VERSION": "0.0.0\n", "data/snapshots/2026-12-09.json": SNAP}, "init")
    commit(root2, {"docs/x.md": "doc\n"}, "docs")
    rc.prepare("0.1.0", "2026-12-09", b2, "2026-12-12", root=root2)
    commit(root2, {}, "release")
    assert failures(root2) == []


def test_data_date_must_match_readme() -> None:
    root = repo()
    build = commit(root, {"README.md": README, "CHANGELOG.md": LOG, "VERSION": "0.0.0\n", "data/snapshots/2026-12-09.json": SNAP}, "init")
    rc.prepare("0.1.0", "2026-12-16", build, "2026-12-17", root=root)
    commit(root, {}, "release")
    bad = failures(root)
    assert len(bad) == 2 and "입력 스냅샷" in bad[0] and "스냅샷 목록" in bad[1], bad


def test_snapshot_list_required() -> None:
    root = repo()
    build = commit(root, {"README.md": README, "CHANGELOG.md": LOG, "VERSION": "0.0.0\n"}, "init")
    rc.prepare("0.1.0", "2026-12-09", build, "2026-12-12", root=root)
    commit(root, {}, "release")
    bad = failures(root)
    assert len(bad) == 1 and "data/snapshots/2026-12-09.json" in bad[0], bad


def test_second_release_bump_and_tag() -> None:
    root = repo()
    b1 = commit(root, {"ksem/a.py": "1\n", "README.md": README, "CHANGELOG.md": LOG, "VERSION": "0.0.0\n", "data/snapshots/2026-12-09.json": SNAP}, "init")
    rc.prepare("0.1.0", "2026-12-09", b1, "2026-12-12", root=root)
    commit(root, {}, "release 0.1.0")
    sh(root, "tag", "v0.1.0")
    assert any("이미 있음" in m for m in failures(root))
    # 결과 경로가 바뀐 뒤 PATCH 로 올리면 실패, MINOR 면 통과
    log = (root / "CHANGELOG.md").read_text(encoding="utf-8").replace("## [Unreleased]\n", "## [Unreleased]\n\n### 고침\n- 둘\n", 1)
    b2 = commit(root, {"ksem/a.py": "2\n", "CHANGELOG.md": log}, "fix")
    rc.prepare("0.1.1", "2026-12-09", b2, "2026-12-19", root=root)
    commit(root, {}, "release 0.1.1")
    bad = failures(root)
    assert len(bad) == 1 and "MINOR" in bad[0], bad
    assert "`v0.1.0...v0.1.1`" in (root / "CHANGELOG.md").read_text(encoding="utf-8")
    (root / "VERSION").write_text("0.2.0\n", encoding="utf-8")
    t = (root / "CHANGELOG.md").read_text(encoding="utf-8").replace("## [0.1.1]", "## [0.2.0]").replace("v0.1.1`", "v0.2.0`")
    commit(root, {"CHANGELOG.md": t}, "use minor")
    assert failures(root) == [], failures(root)


if __name__ == "__main__":
    for name, fn in list(globals().items()):
        if name.startswith("test_") and callable(fn):
            fn()
    print("PASS: release_check")

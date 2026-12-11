#!/usr/bin/env python3
"""릴리스 기준 검사와 릴리스 준비 (#155).

명령
  check    [--head REV]                    릴리스 기준 1·4(기계로 가를 수 있는 것)를 검사
  bump     [--head REV]                    지난 태그 뒤로 필요한 최소 올림 폭과 다음 버전을 출력
  prepare  X.Y.Z --data D --build-commit S [--date D]
                                           VERSION 을 바꾸고 CHANGELOG [Unreleased] 를 새 절로 옮김
  notes    [X.Y.Z]                         CHANGELOG 의 그 절 본문을 출력(릴리스 노트)

판단은 모두 git 과 저장소 파일에서만 나옵니다. 네트워크를 쓰지 않습니다.
release-blocker 이슈 확인은 GitHub API 가 필요해 워크플로(.github/workflows/release.yml)가 따로 합니다.
"""

from __future__ import annotations

import argparse
import datetime
import json
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent

# 같은 데이터에서 판정 결과(발견, 등급, IR, 생성 Lean)를 바꿀 수 있는 경로.
# 지난 태그 뒤로 이 가운데 하나라도 바뀌면 0.x 에서는 MINOR 이상을 올려야 합니다.
RESULT_PATHS = ("ksem", "compiler", "lean/KLawC", "lean/KLawC.lean", "lean/lakefile.toml",
                "lean/lake-manifest.json", "lean/lean-toolchain", "pilot")

SEMVER = re.compile(r"^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)$")
DATE = re.compile(r"^\d{4}-\d{2}-\d{2}$")
SECTION = re.compile(r"^## \[(?P<ver>[^\]]+)\](?: - (?P<date>\d{4}-\d{2}-\d{2}))?(?: · 데이터 (?P<data>\d{4}-\d{2}-\d{2}))?\s*$")
BUILD_LINE = re.compile(r"^- 빌드 커밋: `(?P<sha>[0-9a-f]{7,40})`")
README_SNAPSHOT = re.compile(r"<!-- AUTO_CORPUS_REPORT_START -->.*?입력 스냅샷: \*\*(\d{4}-\d{2}-\d{2})\*\*", re.S)


def git(*args: str, root: Path = ROOT, check: bool = True) -> subprocess.CompletedProcess[str]:
    return subprocess.run(["git", *args], cwd=root, text=True, capture_output=True, check=check)


def parse_version(text: str) -> tuple[int, int, int]:
    m = SEMVER.match(text.strip())
    if not m:
        raise ValueError(f"버전 형식이 X.Y.Z 가 아님: {text.strip()!r}")
    return int(m[1]), int(m[2]), int(m[3])


def fmt(v: tuple[int, int, int]) -> str:
    return "%d.%d.%d" % v


def read_version(root: Path = ROOT, rev: str | None = None) -> str:
    if rev:
        return git("show", f"{rev}:VERSION", root=root).stdout.strip()
    return (root / "VERSION").read_text(encoding="utf-8").strip()


def release_tags(root: Path = ROOT) -> list[tuple[tuple[int, int, int], str]]:
    """vX.Y.Z 꼴 태그를 버전 순으로."""
    out = []
    for name in git("tag", "-l", "v*", root=root).stdout.split():
        try:
            out.append((parse_version(name[1:]), name))
        except ValueError:
            continue
    return sorted(out)


def previous_tag(head: str, root: Path = ROOT) -> tuple[tuple[int, int, int], str] | None:
    """head 의 조상인 릴리스 태그 가운데 가장 높은 것."""
    best = None
    for ver, name in release_tags(root):
        if git("merge-base", "--is-ancestor", name, head, root=root, check=False).returncode == 0:
            best = (ver, name)
    return best


def result_paths_changed(a: str, b: str, root: Path = ROOT) -> list[str]:
    out = git("diff", "--name-only", a, b, "--", *RESULT_PATHS, root=root).stdout.split()
    return sorted(out)


def required_bump(prev: tuple[int, int, int] | None, changed: list[str]) -> str:
    if prev is None:
        return "first"
    return "minor" if changed else "patch"


def next_version(prev: tuple[int, int, int], level: str) -> tuple[int, int, int]:
    if level == "minor":
        return (prev[0], prev[1] + 1, 0)
    return (prev[0], prev[1], prev[2] + 1)


def bump_ok(prev: tuple[int, int, int], new: tuple[int, int, int], level: str, allow_major: bool) -> str | None:
    """올림 폭이 규칙과 맞으면 None, 아니면 이유."""
    if new <= prev:
        return f"VERSION {fmt(new)} 이 지난 태그 v{fmt(prev)} 보다 크지 않음"
    if new[0] != prev[0] and not allow_major:
        return f"MAJOR 가 바뀜({prev[0]} → {new[0]}): 1.0.0 조건이 정해지기 전에는 --allow-major 가 필요"
    if level == "minor" and new[0] == prev[0] and new[1] == prev[1]:
        return "결과 경로가 바뀌었으므로 MINOR 이상을 올려야 함"
    return None


def changelog_sections(text: str) -> list[dict]:
    """CHANGELOG 의 '## [...]' 절들을 순서대로."""
    sections: list[dict] = []
    for i, line in enumerate(text.splitlines()):
        m = SECTION.match(line)
        if m:
            sections.append({"ver": m["ver"], "date": m["date"], "data": m["data"], "line": i})
    lines = text.splitlines()
    for k, s in enumerate(sections):
        end = sections[k + 1]["line"] if k + 1 < len(sections) else len(lines)
        s["body"] = "\n".join(lines[s["line"] + 1:end]).strip("\n")
        s["build"] = None
        for ln in s["body"].splitlines():
            bm = BUILD_LINE.match(ln)
            if bm:
                s["build"] = bm["sha"]
                break
    return sections


def find_section(text: str, ver: str) -> dict | None:
    for s in changelog_sections(text):
        if s["ver"] == ver:
            return s
    return None


def readme_snapshot(text: str) -> str | None:
    m = README_SNAPSHOT.search(text)
    return m[1] if m else None


def show(rev: str | None, path: str, root: Path = ROOT) -> str:
    if rev:
        return git("show", f"{rev}:{path}", root=root).stdout
    return (root / path).read_text(encoding="utf-8")


def run_check(head: str, root: Path = ROOT, allow_major: bool = False, worktree: bool = False) -> list[tuple[bool, str]]:
    """(통과, 설명) 목록. worktree=True 면 파일을 작업 트리에서 읽음(커밋 전 확인용)."""
    rev = None if worktree else head
    res: list[tuple[bool, str]] = []
    try:
        ver_text = read_version(root, rev)
        new = parse_version(ver_text)
        res.append((True, f"VERSION = {ver_text}"))
    except (ValueError, FileNotFoundError, subprocess.CalledProcessError) as e:
        return [(False, f"VERSION 을 읽지 못함: {e}")]
    tag = f"v{ver_text}"
    exists = tag in {n for _, n in release_tags(root)}
    res.append((not exists, f"태그 {tag} 가 아직 없음" if not exists else f"태그 {tag} 가 이미 있음"))

    prev = previous_tag(head, root)
    if prev is None:
        res.append((True, "지난 릴리스 태그 없음: 첫 릴리스"))
    else:
        changed = result_paths_changed(prev[1], head, root)
        level = required_bump(prev[0], changed)
        why = bump_ok(prev[0], new, level, allow_major)
        res.append((why is None, f"올림 폭: {prev[1]} → v{ver_text}, 결과 경로 변경 {len(changed)}개, 필요 {level}"
                    + ("" if why is None else f" — {why}")))

    try:
        log = show(rev, "CHANGELOG.md", root)
    except (FileNotFoundError, subprocess.CalledProcessError):
        res.append((False, "CHANGELOG.md 없음"))
        return res
    secs = changelog_sections(log)
    res.append((any(s["ver"] == "Unreleased" for s in secs), "CHANGELOG 에 [Unreleased] 절이 있음"))
    sec = find_section(log, ver_text)
    if sec is None:
        res.append((False, f"CHANGELOG 에 [{ver_text}] 절이 없음 (release_check.py prepare 로 만듦)"))
        return res
    res.append((bool(sec["date"] and sec["data"]), f"[{ver_text}] 절 제목에 릴리스 날짜와 데이터 날짜: {sec['date']} · {sec['data']}"))
    res.append((bool(sec["body"].replace(f"- 빌드 커밋: `{sec['build']}`", "").strip()), f"[{ver_text}] 절에 변경 내용이 있음"))

    try:
        readme = show(rev, "README.md", root)
        snap = readme_snapshot(readme)
    except (FileNotFoundError, subprocess.CalledProcessError):
        snap = None
    res.append((snap is not None and snap == sec["data"],
                f"README 코퍼스 보고의 입력 스냅샷({snap})과 CHANGELOG 데이터 날짜({sec['data']})가 같음"))

    snap_rel = f"data/snapshots/{sec['data']}.json"
    try:
        snap_meta = json.loads(show(rev, snap_rel, root))
        res.append((isinstance(snap_meta, dict) and snap_meta.get("date") == sec["data"] and bool(snap_meta.get("sha256")),
                    f"스냅샷 목록 {snap_rel} 이 있고 날짜가 맞음 (본문 {snap_meta.get('bodies') if isinstance(snap_meta, dict) else 0}건)"))
    except (FileNotFoundError, subprocess.CalledProcessError, ValueError, AttributeError):
        res.append((False, f"스냅샷 목록 {snap_rel} 이 없거나 올바르지 않음 (scripts/snapshot_manifest.py build 로 만듦)"))

    sha = sec["build"]
    if not sha:
        res.append((False, f"[{ver_text}] 절에 '- 빌드 커밋: `<sha>`' 줄이 없음"))
        return res
    ok = git("rev-parse", "--verify", "--quiet", f"{sha}^{{commit}}", root=root, check=False).returncode == 0
    if not ok:
        res.append((False, f"빌드 커밋 {sha} 를 저장소에서 찾지 못함 (fetch-depth: 0 인지 확인)"))
        return res
    anc = git("merge-base", "--is-ancestor", sha, head, root=root, check=False).returncode == 0
    res.append((anc, f"빌드 커밋 {sha[:12]} 이 릴리스 머리의 조상"))
    changed = result_paths_changed(sha, head, root)
    res.append((not changed, f"빌드 커밋과 릴리스 머리 사이 결과 경로 변경 없음"
                + ("" if not changed else f" — {len(changed)}개: " + ", ".join(changed[:8]))))
    return res


def prepare(ver: str, data: str, build: str, date: str, root: Path = ROOT) -> None:
    parse_version(ver)
    for d in (data, date):
        if not DATE.match(d):
            raise ValueError(f"날짜 형식이 YYYY-MM-DD 가 아님: {d!r}")
    full = git("rev-parse", "--verify", f"{build}^{{commit}}", root=root).stdout.strip()
    path = root / "CHANGELOG.md"
    text = path.read_text(encoding="utf-8")
    if find_section(text, ver):
        raise ValueError(f"CHANGELOG 에 [{ver}] 절이 이미 있음")
    secs = changelog_sections(text)
    unrel = next((s for s in secs if s["ver"] == "Unreleased"), None)
    if unrel is None:
        raise ValueError("CHANGELOG 에 [Unreleased] 절이 없음")
    if not unrel["body"].strip():
        raise ValueError("[Unreleased] 절이 비어 있음: 빈 릴리스는 만들지 않음")
    prev = previous_tag("HEAD", root)
    compare = f"`{prev[1]}...v{ver}`" if prev else "첫 릴리스"
    lines = text.splitlines()
    nxt = next((s["line"] for s in secs if s["line"] > unrel["line"]), len(lines))
    new_block = ["## [Unreleased]", "",
                 f"## [{ver}] - {date} · 데이터 {data}", "",
                 f"- 빌드 커밋: `{full}`",
                 f"- 비교: {compare}", "",
                 unrel["body"].strip("\n"), ""]
    out = lines[:unrel["line"]] + new_block + lines[nxt:]
    path.write_text("\n".join(out).rstrip("\n") + "\n", encoding="utf-8")
    (root / "VERSION").write_text(ver + "\n", encoding="utf-8")


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = ap.add_subparsers(dest="cmd", required=True)
    c = sub.add_parser("check")
    c.add_argument("--head", default="HEAD")
    c.add_argument("--allow-major", action="store_true")
    c.add_argument("--worktree", action="store_true", help="파일을 커밋이 아니라 작업 트리에서 읽음")
    b = sub.add_parser("bump")
    b.add_argument("--head", default="HEAD")
    p = sub.add_parser("prepare")
    p.add_argument("version")
    p.add_argument("--data", required=True, help="README 코퍼스 통계의 입력 스냅샷 날짜")
    p.add_argument("--build-commit", required=True, help="그 통계를 만든 전체 코퍼스 빌드의 코드 커밋")
    p.add_argument("--date", default=datetime.date.today().isoformat())
    n = sub.add_parser("notes")
    n.add_argument("version", nargs="?")
    a = ap.parse_args(argv)

    if a.cmd == "check":
        res = run_check(a.head, allow_major=a.allow_major, worktree=a.worktree)
        for ok, msg in res:
            print(("ok   " if ok else "FAIL ") + msg)
        bad = sum(1 for ok, _ in res if not ok)
        print("RELEASE CHECK OK" if not bad else f"RELEASE CHECK FAILED ({bad})")
        return 0 if not bad else 1
    if a.cmd == "bump":
        prev = previous_tag(a.head)
        if prev is None:
            print("first 0.1.0")
            return 0
        changed = result_paths_changed(prev[1], a.head)
        level = required_bump(prev[0], changed)
        print(level, fmt(next_version(prev[0], level)))
        return 0
    if a.cmd == "prepare":
        try:
            prepare(a.version, a.data, a.build_commit, a.date)
        except (ValueError, subprocess.CalledProcessError) as e:
            print(f"prepare 실패: {e}", file=sys.stderr)
            return 1
        print(f"VERSION={a.version}, CHANGELOG [{a.version}] 절을 만듦")
        return 0
    if a.cmd == "notes":
        ver = a.version or read_version()
        sec = find_section((ROOT / "CHANGELOG.md").read_text(encoding="utf-8"), ver)
        if sec is None:
            print(f"CHANGELOG 에 [{ver}] 절이 없음", file=sys.stderr)
            return 1
        print(sec["body"])
        return 0
    return 2


if __name__ == "__main__":
    sys.exit(main())

#!/usr/bin/env python3
"""repos.lock.json 핀을 각 repo의 최신 정식 릴리스 태그로 갱신한다.

규칙 (INV-08 공급망 고정):
- 정식 릴리스 태그 ``vX.Y.Z`` 만 후보로 인정한다. 프리릴리스
  (``v0.1.3-rc.1``), 날짜형, 선행 0, 대문자 ``V``, 계층형
  (``experimental/v0.2.0``) 태그는 후보에서 제외한다.
- 최신 태그는 사전순이 아니라 버전 튜플 비교로 고른다
  (``v0.1.10`` > ``v0.1.9``).
- ``rev`` 는 태그 대상 커밋 SHA 여야 한다. annotated tag 에서는
  peeled ``^{}`` 라인의 SHA 를 순서와 무관하게 우선하고, lightweight
  tag 에서는 태그 라인 SHA 가 곧 커밋 SHA 다.
- 후보가 0건인 repo 는 기존 핀을 그대로 유지한다.
- 기록할 ``rev`` 가 40자 소문자 hex 가 아니면 lock 을 바꾸지 않고
  실패한다.
"""
import json
import re
import subprocess
import sys
from pathlib import Path

RELEASE_TAG = re.compile(r"v(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)")
REV = re.compile(r"[0-9a-f]{40}")
TAG_REF_PREFIX = "refs/tags/"
PEELED_SUFFIX = "^{}"


def version_key(tag):
    """정식 릴리스 태그의 버전 튜플. 후보가 아니면 None."""
    match = RELEASE_TAG.fullmatch(tag)
    if match is None:
        return None
    return tuple(int(part) for part in match.groups())


def parse_ls_remote(output):
    """``git ls-remote --tags`` 출력에서 {태그: rev} 후보 맵을 만든다.

    ``refs/tags/`` 접두사만 제거해 전체 태그명을 보존하므로 계층형
    태그는 정식 릴리스 패턴에 걸리지 않는다. peeled 라인은 순서와
    무관하게 lightweight 라인을 덮는다.
    """
    revs = {}
    peeled = set()
    for line in output.splitlines():
        if not line.strip():
            continue
        rev, sep, ref = line.partition("\t")
        if not sep or not ref.startswith(TAG_REF_PREFIX):
            continue
        tag = ref[len(TAG_REF_PREFIX):]
        is_peeled = tag.endswith(PEELED_SUFFIX)
        if is_peeled:
            tag = tag[: -len(PEELED_SUFFIX)]
        if version_key(tag) is None:
            continue
        if is_peeled:
            revs[tag] = rev
            peeled.add(tag)
        elif tag not in peeled:
            revs[tag] = rev
    return revs


def select_latest(revs):
    """후보 맵에서 (태그, rev) 최신 쌍. 후보 0건이면 None."""
    if not revs:
        return None
    tag = max(revs, key=version_key)
    return tag, revs[tag]


def plan_updates(lock, outputs):
    """repo 별 ls-remote 출력으로 갱신 계획을 세운다.

    반환값은 {repo 이름: (태그, rev)} 이며, 실제로 바뀌는 repo 만
    담는다. 후보 0건인 repo 는 기존 핀 유지로 계획에서 빠진다.
    기록할 rev 가 40자 hex 가 아니면 ValueError 를 던지고, 이 경우
    lock 은 아직 전혀 바뀌지 않은 상태다.
    """
    updates = {}
    for name, info in lock.get("repos", {}).items():
        selected = select_latest(parse_ls_remote(outputs.get(name, "")))
        if selected is None:
            continue
        tag, rev = selected
        if REV.fullmatch(rev) is None:
            raise ValueError(
                f"{name}: rev for {tag} is not a 40-char hex commit SHA: {rev!r}"
            )
        if info.get("tag") != tag or info.get("rev") != rev:
            updates[name] = (tag, rev)
    return updates


def apply_updates(lock, updates):
    for name, (tag, rev) in updates.items():
        lock["repos"][name]["tag"] = tag
        lock["repos"][name]["rev"] = rev


def fetch_ls_remote(name, info):
    return subprocess.check_output(
        ["git", "ls-remote", "--tags", info["url"]],
        text=True,
    )


def run(lock_path, fetch=fetch_ls_remote):
    """lock 파일을 갱신하고 변경 여부를 반환한다.

    검증 실패 시 예외가 전파되며 lock 파일은 쓰이지 않는다.
    변경이 있을 때만 단일 쓰기로 기록한다.
    """
    lock_path = Path(lock_path)
    lock = json.loads(lock_path.read_text(encoding="utf-8"))
    outputs = {
        name: fetch(name, info)
        for name, info in lock.get("repos", {}).items()
    }
    updates = plan_updates(lock, outputs)
    if not updates:
        return False
    apply_updates(lock, updates)
    lock_path.write_text(json.dumps(lock, indent=2) + "\n", encoding="utf-8")
    return True


def main(argv=None):
    argv = sys.argv[1:] if argv is None else argv
    lock_path = argv[0] if argv else "repos.lock.json"
    changed = run(lock_path)
    print(f"changed={str(changed).lower()}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

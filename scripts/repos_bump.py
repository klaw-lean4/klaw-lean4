#!/usr/bin/env python3
"""repos.lock.json 핀을 각 repo의 최신 정식 릴리스 태그로 갱신한다.

규칙 (INV-08 공급망 고정):
- 정식 릴리스 태그 ``vX.Y.Z`` 만 후보로 인정한다. 프리릴리스
  (``v0.1.3-rc.1``), 날짜형, 선행 0, 대문자 ``V``, 계층형
  (``experimental/v0.2.0``), 비ASCII 숫자(``v1٣.0.0``) 태그는
  후보에서 제외한다.
- 최신 태그는 사전순이 아니라 버전 튜플 비교로 고른다
  (``v0.1.10`` > ``v0.1.9``).
- ``rev`` 는 태그 대상 커밋 SHA 여야 한다. annotated tag 에서는
  peeled ``^{}`` 라인의 SHA 를 순서와 무관하게 우선하고, lightweight
  tag 에서는 태그 라인 SHA 가 곧 커밋 SHA 다.
- 기록 전에 태그 ref 를 실제로 fetch 해 ``^{commit}`` 으로 peel 한
  결과가 ``rev`` 와 일치하는지 검증한다. blob/tree 를 가리키는
  태그는 커밋으로 peel 되지 않으므로 lock 을 바꾸지 않고 실패한다.
- 후보가 0건인 repo 는 기존 핀을 그대로 유지한다.
- 최신 후보가 현재 핀보다 낮은 버전이면 다운그레이드로 보고
  lock 을 바꾸지 않고 실패한다. 현재 핀 태그가 정식 릴리스
  형식이 아니어도 비교할 수 없으므로 실패한다.
- 기록할 ``rev`` 가 40자 소문자 hex 가 아니면 lock 을 바꾸지 않고
  실패한다.
- lock 기록은 같은 디렉토리의 임시 파일에 쓰고 fsync 한 뒤
  원자적 rename(``os.replace``)으로 교체한다 (INV-07).
"""
import errno
import json
import os
import re
import stat
import subprocess
import sys
import tempfile
from pathlib import Path

RELEASE_TAG = re.compile(r"v(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)")
REV = re.compile(r"[0-9a-f]{40}")
TAG_REF_PREFIX = "refs/tags/"
PEELED_SUFFIX = "^{}"


def version_key(tag):
    """정식 릴리스 태그의 버전 튜플. 후보가 아니면 None."""
    if not isinstance(tag, str):
        return None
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


def verify_rev_is_commit(name, info, tag, rev):
    """태그 ref 를 fetch 해 peel 결과가 rev 인 커밋인지 실측 검증한다.

    ``git ls-remote`` 출력만으로는 peeled SHA 가 커밋인지 blob/tree
    인지 구분할 수 없다. 임시 bare 저장소에 태그 ref 하나만
    depth 1 로 fetch 하고 ``^{commit}`` peel 이 성공하며 그 결과가
    ``rev`` 와 정확히 일치할 때만 통과한다. 태그가 ls-remote 이후
    이동한 경우도 불일치로 실패한다(fail-closed).
    """
    if version_key(tag) is None:
        raise ValueError(f"{name}: tag is not a formal release tag: {tag!r}")
    with tempfile.TemporaryDirectory(prefix="klaw-repos-bump-") as tmp:
        bare = Path(tmp) / "verify.git"
        try:
            subprocess.check_call(
                ["git", "init", "-q", "--bare", str(bare)],
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
            )
            subprocess.check_call(
                [
                    "git", "-C", str(bare), "fetch", "-q", "--no-tags",
                    "--depth=1", "--", info["url"],
                    f"{TAG_REF_PREFIX}{tag}:refs/verify/tag",
                ],
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
            )
        except (subprocess.CalledProcessError, KeyError) as exc:
            raise ValueError(
                f"{name}: failed to fetch tag {tag} for commit verification"
            ) from exc
        try:
            peeled = subprocess.check_output(
                [
                    "git", "-C", str(bare), "rev-parse",
                    "refs/verify/tag^{commit}",
                ],
                text=True,
                stderr=subprocess.DEVNULL,
            ).strip()
        except subprocess.CalledProcessError as exc:
            raise ValueError(
                f"{name}: tag {tag} does not peel to a commit object"
            ) from exc
    if peeled != rev:
        raise ValueError(
            f"{name}: rev for {tag} is not the tagged commit SHA: "
            f"lock candidate {rev!r}, peeled commit {peeled!r}"
        )


def plan_updates(lock, outputs, verify=None):
    """repo 별 ls-remote 출력으로 갱신 계획을 세운다.

    반환값은 {repo 이름: (태그, rev)} 이며, 실제로 바뀌는 repo 만
    담는다. 후보 0건인 repo 는 기존 핀 유지로 계획에서 빠진다.
    기록할 rev 가 40자 hex 가 아니거나, 최신 후보가 현재 핀보다
    낮거나(다운그레이드), 현재 핀 태그가 정식 릴리스 형식이
    아니면 ValueError 를 던지고, 이 경우 lock 은 아직 전혀 바뀌지
    않은 상태다. ``verify`` 가 주어지면 선택된 모든 후보(변경
    없는 핀 포함)에 대해 ``verify(name, info, tag, rev)`` 를
    호출해 커밋 오브젝트 여부를 검증한다.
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
        current_tag = info.get("tag")
        current_key = version_key(current_tag)
        if current_key is None:
            raise ValueError(
                f"{name}: current pin tag is not a formal release tag, "
                f"refusing to replace it automatically: {current_tag!r}"
            )
        if version_key(tag) < current_key:
            raise ValueError(
                f"{name}: latest release {tag} is older than current pin "
                f"{current_tag}, refusing to downgrade"
            )
        if verify is not None:
            verify(name, info, tag, rev)
        if info.get("tag") != tag or info.get("rev") != rev:
            updates[name] = (tag, rev)
    return updates


def apply_updates(lock, updates):
    for name, (tag, rev) in updates.items():
        lock["repos"][name]["tag"] = tag
        lock["repos"][name]["rev"] = rev


def fetch_ls_remote(name, info):
    return subprocess.check_output(
        ["git", "ls-remote", "--tags", "--", info["url"]],
        text=True,
    )


def write_lock_atomically(lock_path, lock):
    """lock 을 임시 파일 + fsync + 원자적 rename 으로 기록한다.

    임시 파일은 대상과 같은 디렉토리에 만들어 rename 이 같은
    파일시스템 안의 원자적 교체가 되게 한다. 기존 파일의 권한
    비트를 보존하고, 실패 시 임시 파일을 정리하며 원본은 그대로
    남는다 (INV-07).
    """
    lock_path = Path(lock_path)
    text = json.dumps(lock, indent=2) + "\n"
    try:
        mode = stat.S_IMODE(lock_path.stat().st_mode)
    except FileNotFoundError:
        mode = 0o644
    fd, tmp_name = tempfile.mkstemp(
        dir=str(lock_path.parent),
        prefix=f".{lock_path.name}.",
        suffix=".tmp",
    )
    tmp_path = Path(tmp_name)
    try:
        with os.fdopen(fd, "w", encoding="utf-8") as handle:
            handle.write(text)
            handle.flush()
            os.fsync(handle.fileno())
        os.chmod(tmp_path, mode)
        os.replace(tmp_path, lock_path)
    except BaseException:
        try:
            tmp_path.unlink()
        except FileNotFoundError:
            pass
        raise
    # rename 자체의 내구성까지 보장하려면 부모 디렉토리도 fsync 한다
    # (INV-07). 디렉토리 fsync 를 지원하지 않는 파일시스템의 명시적
    # 미지원 오류만 허용하고, 그 외 오류(EIO 등)는 성공으로 보고하지
    # 않고 전파한다. 이 시점에는 rename 이 이미 끝났으므로 호출자는
    # 실패를 크게 보고해야 하며, 자동화는 실패한 실행으로 PR 을
    # 열지 않는다 (워크플로 success() 게이트).
    dir_fd = os.open(str(lock_path.parent), os.O_RDONLY)
    try:
        os.fsync(dir_fd)
    except OSError as exc:
        if exc.errno not in (errno.EINVAL, errno.ENOTSUP, errno.EOPNOTSUPP):
            raise
    finally:
        os.close(dir_fd)


def run(lock_path, fetch=fetch_ls_remote, verify=verify_rev_is_commit):
    """lock 파일을 갱신하고 변경 여부를 반환한다.

    검증 실패 시 예외가 전파되며 lock 파일은 쓰이지 않는다.
    변경이 있을 때만 원자적 rename 으로 기록한다.
    """
    lock_path = Path(lock_path)
    lock = json.loads(lock_path.read_text(encoding="utf-8"))
    outputs = {
        name: fetch(name, info)
        for name, info in lock.get("repos", {}).items()
    }
    updates = plan_updates(lock, outputs, verify=verify)
    if not updates:
        return False
    apply_updates(lock, updates)
    write_lock_atomically(lock_path, lock)
    return True


def main(argv=None):
    argv = sys.argv[1:] if argv is None else argv
    lock_path = argv[0] if argv else "repos.lock.json"
    changed = run(lock_path)
    print(f"changed={str(changed).lower()}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

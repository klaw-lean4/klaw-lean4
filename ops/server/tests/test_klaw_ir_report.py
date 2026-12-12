#!/usr/bin/env python3
"""IR 보고서 게시 시험 (#287, #288). 로컬 git 저장소와 가짜 gh 로 돈다.  python3 -I ops/server/tests/test_klaw_ir_report.py"""
import fcntl, json, os, shutil, subprocess, sys, tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
T = Path(tempfile.mkdtemp(prefix="ir-pub-"))
BIN, INBOX, VAULT, STATE, REMOTE, CONF = (T / x for x in ("bin", "inbox", "vault", "state", "remote.git", "conf.env"))
for p in (BIN, INBOX, VAULT):
    p.mkdir()
ENV = {"PATH": f"{BIN}:{os.environ['PATH']}", "HOME": str(T), "KLAW_IR_CONF": str(CONF), "KLAW_IR_STATE": str(STATE),
       "KLAW_SENSITIVE_PATTERNS": str(T / "patterns"), "GIT_CONFIG_NOSYSTEM": "1"}


def git(*a, cwd=None):
    return subprocess.run(["git", *map(str, a)], cwd=cwd, env=ENV, check=True, capture_output=True, text=True).stdout


def gh(ok):
    (BIN / "gh").write_text("#!/bin/sh\n" + ("echo '[]'\n" if ok else "echo 'API rate limit exceeded' >&2; exit 1\n"))
    (BIN / "gh").chmod(0o755)


def conf(**k):
    base = {"INBOX": INBOX, "REPORT_REPO": REMOTE, "VAULT": VAULT, "CODE_DIR": ROOT, "DAILY_HOUR": 0, "QUEUE_HIST": T / "hist"}
    CONF.write_text("".join(f"{a}={b}\n" for a, b in {**base, **k}.items()))


def run(*a):
    return subprocess.run([sys.executable, "-I", str(ROOT / "ops/server/bin/klaw-ir-report"), *a], env=ENV, capture_output=True, text=True)


def item(c, finished):
    m = dict.fromkeys(("laws refs refs_ok roundtrip_checked roundtrip_ok units parsed grade_a grade_b grade_c grade_m conflicts resolved "
                       "quantity_conflicts definition_conflicts audit_declarations audit_runs").split(), 5)
    row = {"schema": 1, "finished": finished, "commit": c * 40, "snapshot": {"date": "2026-12-09", "sha256": None},
           "corpora": {"law": m}, "build": {"seconds": 9, "peak_bytes": None}}
    det = {"levels": {}, "fail_reason": {}, "unknown_tails": {}, "faults": {}, "sources": {}}
    (INBOX / f"{finished[:10]}-{c}.json").write_text(json.dumps({"type": "build", "row": row, "detail": det, "findings_in_build": {}}))


def fail(c):
    (INBOX / f"fail-{c}.json").write_text(json.dumps({"type": "failure", "at": "2100-01-01T00:00:00+09:00", "commit": c * 40, "snapshot": None}))


show = lambda p: git("--git-dir", REMOTE, "show", f"main:{p}")
commits = lambda: int(git("--git-dir", REMOTE, "rev-list", "--count", "main"))
rows = lambda: [json.loads(x) for x in show("data/metrics.jsonl").splitlines()]
vault = lambda: (VAULT / "Reports/latest.md").read_text(encoding="utf-8")
status = lambda: json.loads((STATE / "status.json").read_text())
forget = lambda: (STATE / "status.json").unlink()     # 다시 해 보기까지 기다리는 시간을 건너뜀

# 설정이 없으면 타이머는 조용히 끝난다
r = run("--tick")
assert r.returncode == 0 and not STATE.exists(), r
git("init", "-q", "--bare", "-b", "main", REMOTE)
(T / "patterns").write_text("비밀서버\n")
gh(True)

# 레포가 아직 없을 때: vault 에만 쌓고, 레포를 연결하면 지표가 따라간다
conf(REPORT_REPO="")
(T / "hist").write_text(json.dumps({"name": "actions corpus " + "a" * 12, "rc": 0, "anon": 7 * 2**30}) + "\n")
item("a", "2026-12-10T07:00:00+09:00")
r = run("--tick")
assert r.returncode == 0 and "7.0GiB" in vault() and not list(INBOX.iterdir()) and (STATE / "done/2026-12-10-a.json").is_file(), r
conf()
item("b", "2026-12-11T07:00:00+09:00")
r = run("--tick")
assert r.returncode == 0 and [x["commit"][0] for x in rows()] == ["a", "b"] and show("reports/latest.md") == vault(), r
assert show("index.md") and not git("status", "--porcelain", cwd=STATE / "report").strip()

# 할 일이 없으면 만들지 않고, 날이 바뀌면(빌드가 없어도) 만든다. 지표는 그대로다
k = commits()
assert run("--tick").returncode == 0 and commits() == k
st = status()
(STATE / "status.json").write_text(json.dumps({**st, "daily": "2000-01-01"}))
assert run("--tick").returncode == 0 and status()["made"] != st["made"] and len(rows()) == 2

# 겹쳐 시작하면 하나만 돈다. 들어온 기록은 남아 다음에 쓰인다
item("c", "2026-12-12T07:00:00+09:00")
with open(STATE / "lock", "a") as lk:
    fcntl.flock(lk, fcntl.LOCK_EX)
    r = run("--tick")
    assert r.returncode == 0 and "다른 보고서" in r.stdout and len(rows()) == 2 and len(list(INBOX.iterdir())) == 1
assert run("--tick").returncode == 0 and len(rows()) == 3

# 사람이 쓴 코멘트: vault 만 고치면 vault 의 글, 둘 다 고치면 레포의 글, 레포에서 지우면 지워진 채로
MARK = "사이만 사람이 고칩니다 -->\n"
(VAULT / "Reports/latest.md").write_text(vault().replace(MARK, MARK + "vault 글"))
assert run().returncode == 0 and "vault 글" in show("reports/latest.md") and show("reports/latest.md") == vault()


def edit(fn):
    w = T / "w"
    shutil.rmtree(w, ignore_errors=True)
    git("clone", "-q", REMOTE, w)
    p = w / "reports/latest.md"
    p.write_text(fn(p.read_text()))
    git("-c", "user.name=x", "-c", "user.email=x@users.noreply.github.com", "commit", "-qam", "코멘트", cwd=w)
    git("push", "-q", "origin", "main", cwd=w)


edit(lambda t: t.replace("vault 글", "레포 글"))
(VAULT / "Reports/latest.md").write_text(vault().replace("vault 글", "vault 둘째 글"))
assert run().returncode == 0 and "레포 글" in show("reports/latest.md") and "둘째" not in vault() and "레포 글" in vault()
edit(lambda t: t.replace("레포 글", ""))
assert run().returncode == 0 and "레포 글" not in show("reports/latest.md") and "레포 글" not in vault()

# vault 에 쓰지 못함: 레포에는 올리고 실패를 남긴다. 다음 실행에서 맞춘다
VAULT.rename(T / "vault.off")
item("d", "2026-12-13T07:00:00+09:00")
r = run("--tick")
assert r.returncode == 1 and len(rows()) == 4 and "vault" in status()["errors"][0] and not list(INBOX.iterdir()), r
assert run("--tick").returncode == 1, "다시 해 볼 때까지는 실패로 남아 보인다"
(T / "vault.off").rename(VAULT)
assert show("reports/latest.md") != vault()
assert run().returncode == 0 and show("reports/latest.md") == vault() and status()["errors"] == []

# 푸시 실패: 기록을 잃지 않고, vault 만 앞서가지 않고, 다음에 다시 올린다
hook = REMOTE / "hooks/pre-receive"
hook.write_text("#!/bin/sh\necho 거부 >&2; exit 1\n")
hook.chmod(0o755)
item("e", "2026-12-14T07:00:00+09:00")
k, v = commits(), vault()
r = run("--tick")
assert r.returncode == 1 and commits() == k and vault() == v and len(list(INBOX.iterdir())) == 1 and "올리기" in status()["errors"][0], r
hook.unlink()
assert run().returncode == 0 and len(rows()) == 5 and not list(INBOX.iterdir()) and show("reports/latest.md") == vault()

# 금지 패턴이 들면 레포에도 vault 에도 올리지 않는다
(VAULT / "Reports/latest.md").write_text(vault().replace(MARK, MARK + "비밀서버 에서"))
k = commits()
r = run()
assert r.returncode == 1 and commits() == k and "비밀서버" not in show("reports/latest.md") and "민감" in status()["errors"][0], r
(VAULT / "Reports/latest.md").write_text(vault().replace("비밀서버 에서", ""))
assert run().returncode == 0

# 하루 갱신 때 API 한도를 넘으면 보고서는 그대로. 새 빌드 기록이 있으면 그 자리만 비우고 만든다
gh(False)
(STATE / "status.json").write_text(json.dumps({"daily": "2000-01-01"}))
k, v = commits(), vault()
r = run("--tick")
assert r.returncode == 1 and commits() == k and vault() == v and "GitHub" in status()["errors"][0], r
item("f", "2026-12-15T07:00:00+09:00")
forget()
r = run("--tick")
assert r.returncode == 0 and len(rows()) == 6 and "갱신 실패(" in show("reports/latest.md"), r
gh(True)

# 빌드 실패는 지표 없이 표시만. 깨진 기록 파일은 옆으로 치우고 나머지를 넣는다
fail("9")
(INBOX / "0.json").write_text("{")
r = run("--tick")
assert r.returncode == 1 and len(rows()) == 6 and show("data/failures.jsonl") and (INBOX / "0.bad").is_file(), r
shutil.rmtree(T)
print("PASS: IR 보고서 게시 시험")

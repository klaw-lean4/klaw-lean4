#!/usr/bin/env python3
"""CI 웜 캐시·`gate_cache` 적중률 실측 (docs/ROADMAP-NEXT.md N4).

최근 `check` 워크플로 실행을 GitHub API 로 모아 다음을 한 표로 낸다.

- `check`·`kernel-replay`·`db` job 의 벽시계 시간
- Lean 프로젝트 캐시(`cache lean lake build & gate_cache` 스텝)가 되살아났는지(웜/콜드)
- `scripts/lake_gate.sh` 가 남기는 `GATE_CACHE hit|miss|off` 줄의 개수(게이트 캐시 적중률)
- `scripts/check.sh` 가 남기는 총 실행 시간과 5단계(Lean 커널) 시간

측정만 한다. 저장소를 바꾸지 않고, 워크플로 파일도 건드리지 않는다(`gh api` 읽기 전용).

    python3 scripts/ci_timing.py                      # 최근 PR 실행 10개, Markdown 표
    python3 scripts/ci_timing.py --limit 20 --json out.json
    python3 scripts/ci_timing.py --selftest           # 네트워크 없이 파서만 확인

`gh` 가 인증되어 있어야 하고(작업 환경에서는 이미 로그인되어 있다), 표준 라이브러리만 쓴다.
job 로그는 `--cache-dir`(기본 `target/ci_timing_cache`)에 실행별로 담아 두고 다시 받지 않는다.
"""

from __future__ import annotations

import argparse
import json
import os
import re
import statistics
import subprocess
import sys
import time
from pathlib import Path

ANSI = re.compile(r"\x1b\[[0-9;]*[A-Za-z]")
# `gh run view --job … --log` 는 `job<TAB>step<TAB>[bom]timestamp message` 꼴로 낸다.
LOG_LINE = re.compile(r"^(?P<job>[^\t]*)\t(?P<step>[^\t]*)\t(?P<rest>.*)$")
TIMESTAMP = re.compile(r"^\ufeff?\d{4}-\d{2}-\d{2}T[\d:.]+Z ?")
LEAN_CACHE_STEP = "cache lean lake build & gate_cache"
PILOT_CACHE_STEP = "cache pilot lake build & gate_cache"
RUST_CACHE_STEP = "Run Swatinem/rust-cache@v2"
RUST_HIT = re.compile(r"Cache hit for: (?P<key>\S+)")
RUST_MISS = re.compile(r"No cache found\.|Cache not found")
GATE_HIT = re.compile(r"^GATE_CACHE hit\b")
GATE_MISS = re.compile(r"^GATE_CACHE miss\b")
GATE_OFF = re.compile(r"^GATE_CACHE off\b")
CHECK_TOTAL = re.compile(r"^총 실행 시간: (\d+)s$")
PHASE_DONE = re.compile(r"^DONE: (?P<name>.+?) \((?P<sec>\d+)s\)$")
KEY_LINE = re.compile(r"^\s*key: (?P<key>\S+)$")
RESTORED = re.compile(r"Cache restored from key: (?P<key>\S+)")
NOT_FOUND = re.compile(r"Cache not found for input keys")


def strip_ansi(text: str) -> str:
    return ANSI.sub("", text)


def split_log(text: str):
    """로그 한 줄을 (job, step, 메시지)로 나눈다. 형식이 다르면 step 을 빈 문자열로 둔다."""
    line = strip_ansi(text).rstrip("\n")
    m = LOG_LINE.match(line)
    if not m:
        return "", "", line
    job = m.group("job")
    step = m.group("step")
    msg = TIMESTAMP.sub("", m.group("rest"))
    return job, step, msg


def parse_cache_step(lines) -> dict:
    """`actions/cache` 스텝 출력에서 캐시 복원 결과를 읽는다.

    반환: {"state": "exact"|"prefix"|"miss"|None, "key": 복원 키 또는 None}
    """
    primary = None
    restored = None
    miss = False
    for msg in lines:
        m = KEY_LINE.match(msg)
        if m and primary is None:
            primary = m.group("key")
        m = RESTORED.search(msg)
        if m:
            restored = m.group("key")
        if NOT_FOUND.search(msg):
            miss = True
    if restored is not None:
        if primary is not None and restored == primary:
            return {"state": "exact", "key": restored}
        return {"state": "prefix", "key": restored}
    if miss:
        return {"state": "miss", "key": None}
    return {"state": None, "key": None}


def parse_rust_cache(lines) -> str | None:
    """`Swatinem/rust-cache` 스텝 출력에서 Rust 캐시 적중 여부를 읽는다."""
    hit = False
    miss = False
    for msg in lines:
        if RUST_HIT.search(msg):
            hit = True
        if RUST_MISS.search(msg):
            miss = True
    if hit:
        return "hit"
    if miss:
        return "miss"
    return None


def parse_job_log(text: str) -> dict:
    """check job 로그 하나에서 캐시 상태·게이트 적중/미스·단계 시간을 뽑는다."""
    lean_lines = []
    pilot_lines = []
    rust_lines = []
    gate = {"hit": 0, "miss": 0, "off": 0}
    check_total_s = None
    phases: dict[str, int] = {}
    in_check = False
    for raw in text.splitlines():
        _, step, msg = split_log(raw)
        if step == LEAN_CACHE_STEP:
            lean_lines.append(msg)
        elif step == PILOT_CACHE_STEP:
            pilot_lines.append(msg)
        elif step == RUST_CACHE_STEP:
            rust_lines.append(msg)
        elif step == "scripts/check.sh":
            in_check = True
            if GATE_HIT.match(msg):
                gate["hit"] += 1
            elif GATE_MISS.match(msg):
                gate["miss"] += 1
            elif GATE_OFF.match(msg):
                gate["off"] += 1
            m = CHECK_TOTAL.match(msg)
            if m:
                check_total_s = int(m.group(1))
            m = PHASE_DONE.match(msg)
            if m:
                phases[m.group("name")] = int(m.group("sec"))
        elif step:
            in_check = False
    lean = parse_cache_step(lean_lines)
    pilot = parse_cache_step(pilot_lines)
    rust = parse_rust_cache(rust_lines)
    kernel_phase = next(
        (sec for name, sec in phases.items() if name.startswith("5. ")), None
    )
    return {
        "lean_cache": lean["state"],
        "lean_cache_key": lean["key"],
        "pilot_cache": pilot["state"],
        "rust_cache": rust,
        "gate_hit": gate["hit"],
        "gate_miss": gate["miss"],
        "gate_off": gate["off"],
        "check_total_s": check_total_s,
        "kernel_build_s": kernel_phase,
        "phases": phases,
        "instrumented": bool(gate["hit"] or gate["miss"] or gate["off"]),
    }


def parse_ts(value: str | None):
    if not value:
        return None
    try:
        return time.mktime(time.strptime(value, "%Y-%m-%dT%H:%M:%SZ")) - time.timezone
    except ValueError:
        return None


def duration_s(job: dict):
    started = parse_ts(job.get("started_at"))
    completed = parse_ts(job.get("completed_at"))
    if started is None or completed is None:
        return None
    return int(round(completed - started))


def gh(args, retries: int = 3) -> str:
    last = None
    for attempt in range(retries):
        proc = subprocess.run(
            ["gh", *args], capture_output=True, text=True, encoding="utf-8", errors="replace"
        )
        if proc.returncode == 0:
            return proc.stdout
        last = proc.stderr.strip() or f"gh exited {proc.returncode}"
        if attempt + 1 < retries:
            time.sleep(1.5 * (attempt + 1))
    raise RuntimeError(f"gh {' '.join(args)} 실패: {last}")


def gh_json(path: str):
    return json.loads(gh(["api", path]))


def resolve_repo(repo: str | None) -> str:
    if repo:
        return repo
    return json.loads(gh(["repo", "view", "--json", "nameWithOwner"]))["nameWithOwner"]


def list_runs(repo: str, workflow: str, limit: int, event: str | None):
    query = f"repos/{repo}/actions/workflows/{workflow}/runs?per_page={limit}&status=completed"
    if event:
        query += f"&event={event}"
    data = gh_json(query)
    return data.get("workflow_runs", [])[:limit]


def fetch_job_log(repo: str, job_id: int, cache_dir: Path) -> str | None:
    path = cache_dir / f"job-{job_id}.log"
    if path.is_file() and path.stat().st_size > 0:
        return path.read_text(encoding="utf-8", errors="replace")
    try:
        text = gh(["run", "view", "--job", str(job_id), "--log", "-R", repo])
    except RuntimeError as exc:
        print(f"  ! job {job_id} 로그를 받지 못했습니다: {exc}", file=sys.stderr)
        return None
    cache_dir.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8")
    return text


def collect(repo: str, workflow: str, limit: int, event: str | None, cache_dir: Path):
    rows = []
    for run in list_runs(repo, workflow, limit, event):
        run_id = run["id"]
        jobs = gh_json(f"repos/{repo}/actions/runs/{run_id}/jobs?per_page=100").get("jobs", [])
        row = {
            "run_id": run_id,
            "title": run.get("display_title") or run.get("name") or "",
            "branch": run.get("head_branch") or "",
            "event": run.get("event") or "",
            "created_at": run.get("created_at") or "",
            "url": run.get("html_url") or "",
            "conclusion": run.get("conclusion") or run.get("status") or "",
            "jobs": {},
            "cache": None,
            "rust_cache": None,
            "gate_hit": 0,
            "gate_miss": 0,
            "gate_off": 0,
            "instrumented": False,
            "check_total_s": None,
            "kernel_build_s": None,
        }
        check_job = None
        for job in jobs:
            name = job.get("name") or ""
            row["jobs"][name] = {
                "duration_s": duration_s(job),
                "conclusion": job.get("conclusion"),
                "id": job.get("id"),
            }
            if name == "check":
                check_job = job
        if check_job is not None:
            log = fetch_job_log(repo, check_job["id"], cache_dir)
            if log is not None:
                parsed = parse_job_log(log)
                row["cache"] = parsed["lean_cache"]
                row["pilot_cache"] = parsed["pilot_cache"]
                row["rust_cache"] = parsed["rust_cache"]
                row["gate_hit"] = parsed["gate_hit"]
                row["gate_miss"] = parsed["gate_miss"]
                row["gate_off"] = parsed["gate_off"]
                row["instrumented"] = parsed["instrumented"]
                row["check_total_s"] = parsed["check_total_s"]
                row["kernel_build_s"] = parsed["kernel_build_s"]
        rows.append(row)
        print(
            f"  · 실행 {run_id} ({row['branch'] or row['event']}): "
            f"check={fmt_s(row['jobs'].get('check', {}).get('duration_s'))} "
            f"캐시={row['cache'] or 'n/a'} gate={row['gate_hit']}/{row['gate_miss']}",
            file=sys.stderr,
        )
    return rows


def fmt_s(value):
    if value is None:
        return "-"
    if value < 120:
        return f"{value}s"
    return f"{value // 60}m{value % 60:02d}s"


def gate_rate(row):
    total = row["gate_hit"] + row["gate_miss"]
    if not total:
        return None
    return 100.0 * row["gate_hit"] / total


def summarize(rows):
    warm = [r for r in rows if r["cache"] == "exact"]
    prefix = [r for r in rows if r["cache"] == "prefix"]
    cold = [r for r in rows if r["cache"] == "miss"]
    rust_warm = [r for r in rows if r.get("rust_cache") == "hit"]
    rust_cold = [r for r in rows if r.get("rust_cache") == "miss"]

    def med(items, key):
        vals = [r["jobs"].get(key, {}).get("duration_s") for r in items]
        vals = [v for v in vals if v is not None]
        return statistics.median(vals) if vals else None

    out = {
        "runs": len(rows),
        "warm_runs": len(warm),
        "prefix_runs": len(prefix),
        "cold_runs": len(cold),
        "check_median_warm_s": med(warm, "check"),
        "check_median_cold_s": med(cold, "check"),
        "kernel_replay_median_warm_s": med(warm, "kernel-replay"),
        "kernel_replay_median_cold_s": med(cold, "kernel-replay"),
        "warm_speedup": None,
        "rust_warm_runs": len(rust_warm),
        "rust_cold_runs": len(rust_cold),
        "check_median_rust_warm_s": med(rust_warm, "check"),
        "check_median_rust_cold_s": med(rust_cold, "check"),
        "rust_speedup": None,
        "gate_hit": sum(r["gate_hit"] for r in rows),
        "gate_miss": sum(r["gate_miss"] for r in rows),
        "gate_off": sum(r["gate_off"] for r in rows),
        "gate_rate_pct": None,
        "instrumented_runs": sum(1 for r in rows if r["instrumented"]),
    }
    if out["check_median_warm_s"] and out["check_median_cold_s"]:
        out["warm_speedup"] = round(
            out["check_median_cold_s"] / out["check_median_warm_s"], 2
        )
    if out["check_median_rust_warm_s"] and out["check_median_rust_cold_s"]:
        out["rust_speedup"] = round(
            out["check_median_rust_cold_s"] / out["check_median_rust_warm_s"], 2
        )
    total = out["gate_hit"] + out["gate_miss"]
    if total:
        out["gate_rate_pct"] = round(100.0 * out["gate_hit"] / total, 1)
    return out


CACHE_LABEL = {"exact": "웜", "prefix": "접두", "miss": "콜드", None: "n/a"}


def render_markdown(rows, summary) -> str:
    lines = []
    lines.append("| 실행 | 갈래 | 날짜 | check | kernel-replay | db | Rust 캐시 | Lean 캐시 | gate_cache (hit/miss) |")
    lines.append("|---|---|---|---|---|---|---|---|---|")
    for r in rows:
        jobs = r["jobs"]
        date = (r["created_at"] or "")[:10]
        branch = r["branch"] or r["event"]
        gate = f"{r['gate_hit']}/{r['gate_miss']}"
        if not r["instrumented"]:
            gate += " (계측 전)"
        rust = {"hit": "웜", "miss": "콜드"}.get(r.get("rust_cache"), "n/a")
        lines.append(
            "| [{run}]({url}) | {branch} | {date} | {check} | {kr} | {db} | {rust} | {cache} | {gate} |".format(
                run=r["run_id"],
                url=r["url"],
                branch=branch,
                date=date,
                check=fmt_s(jobs.get("check", {}).get("duration_s")),
                kr=fmt_s(jobs.get("kernel-replay", {}).get("duration_s")),
                db=fmt_s(jobs.get("db", {}).get("duration_s")),
                rust=rust,
                cache=CACHE_LABEL.get(r["cache"]) if r["cache"] else "n/a",
                gate=gate,
            )
        )
    lines.append("")
    lines.append(
        "요약: 실행 {runs}개(웜 {warm}·접두 {prefix}·콜드 {cold})".format(
            runs=summary["runs"],
            warm=summary["warm_runs"],
            prefix=summary["prefix_runs"],
            cold=summary["cold_runs"],
        )
    )
    if summary["check_median_warm_s"] and summary["check_median_cold_s"]:
        lines.append(
            "- `check` 중앙값: Lean 웜 {w} vs 콜드 {c} → 웜이 {x}배 빠름".format(
                w=fmt_s(round(summary["check_median_warm_s"])),
                c=fmt_s(round(summary["check_median_cold_s"])),
                x=summary["warm_speedup"],
            )
        )
    if summary["check_median_rust_warm_s"] and summary["check_median_rust_cold_s"]:
        lines.append(
            "- `check` 중앙값: Rust 웜 {w} vs 콜드 {c} → 웜이 {x}배 빠름".format(
                w=fmt_s(round(summary["check_median_rust_warm_s"])),
                c=fmt_s(round(summary["check_median_rust_cold_s"])),
                x=summary["rust_speedup"],
            )
        )
    if not summary["check_median_warm_s"]:
        lines.append(
            "- `check` 중앙값: Lean 캐시 웜 실행 없음 (콜드 {c})".format(
                c=fmt_s(round(summary["check_median_cold_s"])) if summary["check_median_cold_s"] else "-"
            )
        )
    if summary["gate_rate_pct"] is not None:
        lines.append(
            "- `gate_cache` 적중률: {rate}% (hit {h} · miss {m} · 끔 {off}, 계측된 실행 {n}개)".format(
                rate=summary["gate_rate_pct"],
                h=summary["gate_hit"],
                m=summary["gate_miss"],
                off=summary["gate_off"],
                n=summary["instrumented_runs"],
            )
        )
    else:
        lines.append(
            "- `gate_cache` 적중률: 아직 없음 (계측 전 게이트로 돈 실행만 있음 — 다음 실행부터 나온다)"
        )
    return "\n".join(lines)


SELFTEST_LOG = """check\tcache lean lake build & gate_cache\t\ufeff2026-12-17T01:00:00.0000000Z ##[group]Run actions/cache@v4
check\tcache lean lake build & gate_cache\t2026-12-17T01:00:00.0000001Z   key: Linux-lean-aaaabbbbccccdddd
check\tcache lean lake build & gate_cache\t2026-12-17T01:00:00.0000002Z   restore-keys: Linux-lean-11112222-
check\tcache lean lake build & gate_cache\t2026-12-17T01:00:00.0000003Z Cache restored from key: Linux-lean-aaaabbbbccccdddd
check\tcache pilot lake build & gate_cache\t2026-12-17T01:00:00.0000004Z   key: Linux-pilot-eeff0011
check\tcache pilot lake build & gate_cache\t2026-12-17T01:00:00.0000005Z Cache not found for input keys: Linux-pilot-eeff0011
check\tRun Swatinem/rust-cache@v2\t2026-12-17T01:00:00.0000006Z Cache hit for: v0-rust-check-Linux-x64-abc
check\tscripts/check.sh\t2026-12-17T01:00:01.0000000Z DONE: 5. Lean 커널 빌드 + 공리 감사 (17s)
check\tscripts/check.sh\t2026-12-17T01:00:02.0000000Z GATE_CACHE hit aaaabbbbcccc (/tmp/x/lean)
check\tscripts/check.sh\t2026-12-17T01:00:03.0000000Z GATE_CACHE miss 123456789abc (/tmp/x/sample/lean)
check\tscripts/check.sh\t2026-12-17T01:00:04.0000000Z GATE_CACHE off (/tmp/x/tax/lean)
check\tscripts/check.sh\t2026-12-17T01:00:05.0000000Z 총 실행 시간: 512s
"""

SELFTEST_PREFIX_LOG = """check\tcache lean lake build & gate_cache\t2026-12-17T02:00:00.0000000Z   key: Linux-lean-new
check\tcache lean lake build & gate_cache\t2026-12-17T02:00:00.0000001Z Cache restored from key: Linux-lean-old-
"""

SELFTEST_COLD_LOG = """check\tcache lean lake build & gate_cache\t2026-12-17T03:00:00.0000000Z   key: Linux-lean-x
check\tcache lean lake build & gate_cache\t2026-12-17T03:00:00.0000001Z Cache not found for input keys: Linux-lean-x, Linux-lean-
check\tscripts/check.sh\t2026-12-17T03:00:09.0000000Z 총 실행 시간: 900s
"""


def selftest() -> int:
    failures = []
    parsed = parse_job_log(SELFTEST_LOG)
    checks = {
        "lean_cache": (parsed["lean_cache"], "exact"),
        "pilot_cache": (parsed["pilot_cache"], "miss"),
        "rust_cache": (parsed["rust_cache"], "hit"),
        "gate_hit": (parsed["gate_hit"], 1),
        "gate_miss": (parsed["gate_miss"], 1),
        "gate_off": (parsed["gate_off"], 1),
        "check_total_s": (parsed["check_total_s"], 512),
        "kernel_build_s": (parsed["kernel_build_s"], 17),
        "instrumented": (parsed["instrumented"], True),
    }
    for name, (got, want) in checks.items():
        if got != want:
            failures.append(f"{name}: {got!r} != {want!r}")
    if parse_job_log(SELFTEST_PREFIX_LOG)["lean_cache"] != "prefix":
        failures.append("접두 복원을 prefix 로 구분하지 못함")
    rust_miss_log = (
        "check\tRun Swatinem/rust-cache@v2\t2026-12-17T04:00:00.0000000Z No cache found.\n"
    )
    if parse_job_log(rust_miss_log)["rust_cache"] != "miss":
        failures.append("Rust 캐시 미스를 miss 로 구분하지 못함")
    cold = parse_job_log(SELFTEST_COLD_LOG)
    if cold["lean_cache"] != "miss":
        failures.append("캐시 미스를 miss 로 구분하지 못함")
    if cold["instrumented"]:
        failures.append("계측 전 로그를 계측된 것으로 셈")
    rows = [
        {
            "run_id": 1,
            "title": "",
            "branch": "dev/x",
            "event": "pull_request",
            "created_at": "2026-12-17T01:00:00Z",
            "url": "https://example.invalid/1",
            "conclusion": "success",
            "jobs": {
                "check": {"duration_s": 600, "conclusion": "success", "id": 1},
                "kernel-replay": {"duration_s": 120, "conclusion": "success", "id": 2},
            },
            "cache": "miss",
            "rust_cache": "hit",
            "pilot_cache": "miss",
            "gate_hit": 0,
            "gate_miss": 3,
            "gate_off": 1,
            "instrumented": True,
            "check_total_s": 900,
            "kernel_build_s": 17,
        },
        {
            "run_id": 2,
            "title": "",
            "branch": "dev/x",
            "event": "pull_request",
            "created_at": "2026-12-17T02:00:00Z",
            "url": "https://example.invalid/2",
            "conclusion": "success",
            "jobs": {
                "check": {"duration_s": 300, "conclusion": "success", "id": 3},
                "kernel-replay": {"duration_s": 80, "conclusion": "success", "id": 4},
            },
            "cache": "exact",
            "rust_cache": "miss",
            "pilot_cache": "miss",
            "gate_hit": 3,
            "gate_miss": 1,
            "gate_off": 0,
            "instrumented": True,
            "check_total_s": 480,
            "kernel_build_s": 9,
        },
    ]
    summary = summarize(rows)
    expect = {
        "warm_runs": (summary["warm_runs"], 1),
        "cold_runs": (summary["cold_runs"], 1),
        "warm_speedup": (summary["warm_speedup"], 2.0),
        "gate_rate_pct": (summary["gate_rate_pct"], 42.9),
        "check_median_warm_s": (summary["check_median_warm_s"], 300),
        "rust_warm_runs": (summary["rust_warm_runs"], 1),
        "rust_cold_runs": (summary["rust_cold_runs"], 1),
        "rust_speedup": (summary["rust_speedup"], 0.5),
    }
    for name, (got, want) in expect.items():
        if got != want:
            failures.append(f"요약 {name}: {got!r} != {want!r}")
    table = render_markdown(rows, summary)
    for needle in ("| [1](https://example.invalid/1)", "콜드", "웜", "42.9%"):
        if needle not in table:
            failures.append(f"표에 {needle!r} 가 없음")
    if failures:
        for f in failures:
            print(f"FAIL selftest: {f}")
        return 1
    print(f"selftest ok (파서 {len(checks) + 2} · 요약 {len(expect)} · 표 4)")
    return 0


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--repo", help="owner/name (기본: 현재 저장소)")
    parser.add_argument("--workflow", default="ci.yml", help="워크플로 파일 이름 (기본 ci.yml)")
    parser.add_argument("--limit", type=int, default=10, help="최근 실행 수 (기본 10)")
    parser.add_argument("--event", default="pull_request", help="이벤트 필터 (기본 pull_request, 전부는 any)")
    parser.add_argument(
        "--cache-dir",
        default=str(Path("target") / "ci_timing_cache"),
        help="내려받은 job 로그를 담아 둘 디렉터리",
    )
    parser.add_argument("--json", help="같은 결과를 JSON 으로도 쓸 경로 (또는 - 로 표준 출력)")
    parser.add_argument("--selftest", action="store_true", help="네트워크 없이 파서·요약만 확인")
    args = parser.parse_args(argv)

    if args.selftest:
        return selftest()

    repo = resolve_repo(args.repo)
    event = None if args.event in ("any", "all", "") else args.event
    print(f"저장소 {repo} · 워크플로 {args.workflow} · 최근 {args.limit}회 ({event or '모든 이벤트'})", file=sys.stderr)
    rows = collect(repo, args.workflow, args.limit, event, Path(args.cache_dir))
    summary = summarize(rows)
    table = render_markdown(rows, summary)
    print(table)
    if args.json:
        payload = {
            "repo": repo,
            "workflow": args.workflow,
            "event": event,
            "generated_at": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
            "summary": summary,
            "runs": rows,
        }
        text = json.dumps(payload, ensure_ascii=False, indent=2)
        if args.json == "-":
            print(text)
        else:
            Path(args.json).parent.mkdir(parents=True, exist_ok=True)
            Path(args.json).write_text(text + "\n", encoding="utf-8")
            print(f"JSON: {args.json}", file=sys.stderr)
    return 0


if __name__ == "__main__":
    sys.exit(main())

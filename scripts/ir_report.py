#!/usr/bin/env python3
"""사람이 읽는 현황 보고서(IR 보고서)를 만든다 (#285). LLM 없이, 같은 입력이면 바이트까지 같다.

    python3 scripts/ir_report.py github --out github.json            # 이슈·PR 을 gh api 로 읽기만 한다
    python3 scripts/ir_report.py apply  DIR 파일.json...              # ir_metrics.py 가 만든 빌드 기록을 넣는다
    python3 scripts/ir_report.py render DIR --date 2026-12-12 --github github.json
    python3 scripts/ir_report.py guard  DIR                          # 올리기 전 민감 정보 검사
    python3 scripts/ir_report.py comment 보고서.md                    # 사람이 쓴 코멘트만 꺼낸다

DIR 은 보고서 레포다(klaw-lean4 가 아니다, #289).
    data/metrics.jsonl, build.json, failures.jsonl, findings.jsonl   입력과 표시한 발견 목록
    reports/YYYY-MM-DD.md, reports/latest.md, reports/charts/YYYY-MM-DD/*.svg
사람이 쓴 "이번 기간 코멘트"는 reports/latest.md 에서 읽어 그대로 옮긴다. 틀: docs/ir-report/template.md
"""
from __future__ import annotations

import argparse
import importlib.util
import json
import re
import subprocess
import sys
from datetime import date, datetime, time, timedelta
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "scripts"))
import ir_findings  # noqa: E402
import ir_metrics as M  # noqa: E402

REPO = "klaw-lean4/klaw-lean4"
URL = f"https://github.com/{REPO}"
START, END = "<!-- 코멘트 시작: 이 줄과 끝 줄 사이만 사람이 고칩니다 -->", "<!-- 코멘트 끝 -->"
CORPUS = {"law": "법령·행정규칙", "law_admrul": "법령·행정규칙", "ordin": "자치법규"}
LEVEL = {"0": "헌법", "1": "법률", "2": "대통령령", "3": "총리령·부령", "4": "행정규칙", "5": "조례", "6": "규칙"}
SOURCE = {"law": "법령", "admrul": "행정규칙", "ordin": "자치법규", "detc": "헌재결정례", "decc": "행정심판례",
          "expc": "법령해석례", "licbyl": "별표·서식 목록", "prec": "판례", "trty": "조약"}
REASON = {"unknownPredicate": "모르는 술어", "grammar": "문법에 맞는 읽기가 없음", "tooLong": "문장이 너무 김",
          "itemGrammar": "각 호의 문법"}
KIND = {"danglingArticle": "없는 조 인용", "danglingPara": "없는 항 인용", "danglingItem": "없는 호 인용",
        "danglingMok": "없는 목 인용", "danglingAnnex": "없는 별표·서식 인용", "deletedArticle": "삭제된 조 인용",
        "deletedPara": "삭제된 항 인용", "duplicateArticle": "같은 조 번호가 둘", "addendumDangling": "부칙의 없는 조 인용",
        "delegationUnreceived": "위임 미이행 후보", "junyongCycle": "준용 순환",
        "unconstitutionalInForce": "위헌 결정 조문이 남음", "unconstitutionalAmendedAfter": "위헌 결정 뒤 개정됨"}
BUGS = ("bug", "false-positive")
GRADE = "A 구조 결함(커널 확인), B 모든 상황에서 충돌, C 증인이 있거나 읽기에 따라 충돌, M 기계적 신호"


# ---------- 글자 ----------

def esc(s) -> str:
    """표와 본문에 넣을 남의 글. 마크다운 표·HTML·Liquid(Jekyll) 로 읽히지 않게 한다."""
    s = re.sub(r"\s+", " ", str(s)).strip()
    for a, b in (("&", "&amp;"), ("<", "&lt;"), (">", "&gt;"), ("|", "&#124;"), ("{", "&#123;"), ("}", "&#125;"),
                 ("[", "&#91;"), ("]", "&#93;"), ("*", "&#42;"), ("`", "&#96;"), ("@", "&#64;")):
        s = s.replace(a, b)
    return s


def n(v) -> str:
    return "모름" if v is None else f"{v:,}"


def pct(a, b) -> float | None:
    return None if a is None or not b else 100 * a / b


def p2(v) -> str:
    """100% 가 아닌 값이 반올림으로 100.00% 가 되지 않게 한다."""
    return "모름" if v is None else f"{v if v == 100 else min(v, 99.99):.2f}%"


def diff(new, old, unit="") -> str:
    if new is None or old is None:
        return "비교할 값 없음"
    d = new - old
    if unit == "%p":
        return "변화 없음" if round(d, 2) == 0 else f"{d:+.2f}%p"
    return "변화 없음" if d == 0 else f"{d:+,}"


def table(head: list[str], rows: list[list[str]], right=()) -> str:
    line = lambda r: "| " + " | ".join(r) + " |"
    return "\n".join([line(head), "|" + "|".join("---:" if i in right else "---" for i in range(len(head))) + "|",
                      *map(line, rows)])


def name(c: str) -> str:
    return CORPUS.get(c, SOURCE.get(c, c))


def issue_link(i: int, pr: bool = False) -> str:
    return f"[#{i}]({URL}/{'pull' if pr else 'issues'}/{i})"


def commit_link(sha: str) -> str:
    return f"[`{sha[:7]}`]({URL}/commit/{sha})"


# ---------- GitHub (읽기만) ----------

def fetch_github(repo: str, now: datetime) -> dict:
    """이슈와 PR 을 함께 읽는다. 하나라도 실패하면 items 없이 error 만 남긴다."""
    at, items, page = now.astimezone(M.KST).replace(microsecond=0).isoformat(), [], 1
    while True:
        try:
            r = subprocess.run(["gh", "api", f"repos/{repo}/issues?state=all&per_page=100&page={page}"],
                               capture_output=True, text=True, timeout=120)
            got = json.loads(r.stdout) if r.returncode == 0 else None
        except (OSError, ValueError, subprocess.TimeoutExpired):
            got = None
        if not isinstance(got, list):
            return {"at": at, "error": "GitHub API 를 읽지 못함"}
        for x in got:
            items.append({"number": x["number"], "title": x["title"], "created": x["created_at"], "closed": x["closed_at"],
                          "pr": "pull_request" in x, "merged": (x.get("pull_request") or {}).get("merged_at"),
                          "labels": sorted(lb["name"] for lb in x["labels"]),
                          "milestone": (x.get("milestone") or {}).get("title")})
        if len(got) < 100:
            return {"at": at, "items": sorted(items, key=lambda x: x["number"])}
        page += 1


# ---------- 그림 ----------

INK, MUTED, GRID = "#191919", "#666666", "#e4e4e4"
SERIES = ("#257de0", "#f47230", "#00b894", "#f2a600")


def chart(title: str, points: dict[str, list], labels: list[str], fmt) -> str:
    """꺾은선 하나(값 축 하나). points 는 {계열: [값 또는 None]}."""
    w, h, left, right, top, bottom = 720, 280, 72, 130, 64, 40
    vals = [v for vs in points.values() for v in vs if v is not None]
    lo, hi = min(vals), max(vals)
    pad = (hi - lo) * 0.15 or abs(hi) * 0.01 or 1
    lo, hi = max(0, lo - pad), hi + pad
    k = max(1, len(labels) - 1)
    x = lambda i: left + (w - left - right) * (i / k if len(labels) > 1 else 0.5)
    y = lambda v: h - bottom - (h - top - bottom) * (v - lo) / (hi - lo)
    t = lambda px, py, s, c=MUTED, size=12, a="start", b="": (
        f'<text x="{px:.1f}" y="{py:.1f}" fill="{c}" font-size="{size}" text-anchor="{a}"{b}>{esc(s)}</text>')
    o = [f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {w} {h}" width="{w}" height="{h}" role="img" '
         f'aria-label="{esc(title)}" font-family="system-ui, sans-serif">',
         f'<rect width="{w}" height="{h}" fill="#ffffff"/>', t(16, 24, title, INK, 15, b=' font-weight="600"')]
    for i in range(4):
        v = lo + (hi - lo) * i / 3
        o += [f'<line x1="{left}" x2="{w - right}" y1="{y(v):.1f}" y2="{y(v):.1f}" stroke="{GRID}"/>',
              t(left - 8, y(v) + 4, fmt(v), a="end")]
    step = -(-len(labels) // 6)
    for i, s in enumerate(labels):
        if (len(labels) - 1 - i) % step == 0:
            o.append(t(x(i), h - 14, s, a="middle"))
    ends, lx = [], 16
    for j, (s, vs) in enumerate(points.items()):
        c = SERIES[j % len(SERIES)]
        if len(points) > 1:
            o += [f'<rect x="{lx}" y="36" width="10" height="10" rx="2" fill="{c}"/>', t(lx + 16, 45, s)]
            lx += 40 + 13 * len(s)
        run = []
        for i, v in [*enumerate(vs), (None, None)]:     # 값이 없는 빌드에서는 선을 끊는다
            if v is not None:
                run.append(f"{x(i):.1f},{y(v):.1f}")
            else:
                if len(run) > 1:
                    o.append(f'<polyline points="{" ".join(run)}" fill="none" stroke="{c}" stroke-width="2"/>')
                run = []
        known = [(i, v) for i, v in enumerate(vs) if v is not None]
        o += [f'<circle cx="{x(i):.1f}" cy="{y(v):.1f}" r="4" fill="{c}" stroke="#ffffff" stroke-width="2"/>' for i, v in known]
        if known:
            ends.append([y(known[-1][1]) + 4, x(known[-1][0]) + 10, fmt(known[-1][1])])
    prev = None
    for e in sorted(ends):      # 끝 값 글자가 겹치면 아래로 민다
        e[0] = e[0] if prev is None else max(e[0], prev + 15)
        prev = e[0]
        o.append(t(e[1], e[0], e[2], INK, 13))
    return "\n".join([*o, "</svg>"]) + "\n"


# ---------- 섹션 ----------

class Report:
    def __init__(self, d: Path, day: date, github: dict | None, days: int):
        self.dir, self.day, self.days = d, day, days
        self.end = datetime.combine(day + timedelta(days=1), time(), M.KST)
        self.start = self.end - timedelta(days=days)
        data = d / "data"
        self.rows = [r for r in M.read_rows(data / "metrics.jsonl") if datetime.fromisoformat(r["finished"]) < self.end]
        self.build = M.load(data / "build.json") or {}
        self.failures = M.records(data / "failures.jsonl") or []
        self.findings = M.records(data / "findings.jsonl") or []
        self.gh = github or {"at": None, "error": "읽지 않음"}
        self.charts = {}
        self.used = set()

    def ref(self, *keys) -> str:
        self.used.update(keys)
        return "".join(f"[^{k}]" for k in keys)

    # 이슈의 과거 상태는 만든·닫힌 시각으로 다시 센다. 라벨은 지금 붙은 것이다
    def open_at(self, when: datetime, pred) -> list[dict]:
        ts = datetime.fromisoformat
        return [x for x in self.gh["items"] if not x["pr"] and pred(x) and ts(x["created"]) < when
                and not (x["closed"] and ts(x["closed"]) < when)]

    def within(self, key: str, pr: bool) -> list[dict]:
        return [x for x in self.gh["items"] if x["pr"] == pr and x[key]
                and self.start <= datetime.fromisoformat(x[key]) < self.end]

    def gh_failed(self) -> str:
        at = self.gh.get("at")
        return f"갱신 실패({at[:16].replace('T', ' ') if at else '읽지 않음'})"

    def confirmed(self, before: str | None = None) -> list[dict]:
        return [f for f in self.findings if f["verdict"] == "확인" and f.get("in_build")
                and (before is None or f["checked"] < before)]

    @staticmethod
    def rate(row, a, b):
        """코퍼스를 합친 비율. 어느 코퍼스든 모르면 모름."""
        xs = [(m.get(a), m.get(b)) for m in row["corpora"].values()]
        if any(v is None for x in xs for v in x):
            return None
        return pct(sum(x[0] for x in xs), sum(x[1] for x in xs))

    @staticmethod
    def total(row, k):
        xs = [m.get(k) for m in row["corpora"].values()]
        return None if None in xs else sum(xs)

    def build_line(self) -> str:
        if not self.rows:
            return "아직 기록된 전체 빌드가 없습니다."
        r = self.rows[-1]
        return (f"빌드 지표는 {r['finished'][:10]}에 끝난 전체 빌드(커밋 {commit_link(r['commit'])}, 법령 스냅샷 "
                f"{r['snapshot'].get('date') or '날짜 모름'})의 값입니다.{self.ref('m')}")

    def summary(self) -> str:
        r, prev = (self.rows[-1] if self.rows else None), (self.rows[-2] if len(self.rows) > 1 else None)
        since = f"앞 빌드({prev['finished'][:10]})" if prev else ""
        out = []

        def metric(label, fn, show, unit=""):
            v = fn(r) if r else None
            change = "첫 보고" if not prev else f"{diff(v, fn(prev), unit)} · {since}"
            out.append([label, show(v), change, self.ref("m")])
        metric("유효 인용률", lambda x: self.rate(x, "refs_ok", "refs"), p2, "%p")
        metric("IR 파싱률", lambda x: self.rate(x, "parsed", "units"), p2, "%p")
        now, then = len(self.confirmed()), len(self.confirmed(self.start.date().isoformat()))
        begin = f"기간 시작({self.start.date()})"
        out.append(["원문 대조가 끝난 발견", n(now), f"{diff(now, then)} · {begin}", self.ref("f")])
        metric("공리 감사를 통과한 Lean 선언", lambda x: self.total(x, "audit_declarations"), n)
        if "items" in self.gh:
            bug = lambda x: bool(set(BUGS) & set(x["labels"]))
            a, b = len(self.open_at(self.end, bug)), len(self.open_at(self.start, bug))
            out.append(["열린 버그 이슈", n(a), f"{diff(a, b)} · {begin}", self.ref("g")])
        else:
            out.append(["열린 버그 이슈", self.gh_failed(), "", self.ref("g")])
        return table(["지표", "값", "증감 · 비교한 때", "출처"], out, (1,)) + (
            "\n\n유효 인용률은 인용한 조·항·호가 실제로 있는 비율이고, IR 파싱률은 문장을 규범 형식으로 읽은 비율입니다. "
            "공리 감사 선언 수는 빌드 실행마다 센 수의 합이라 고유한 선언의 수보다 큽니다.")

    def series(self) -> str:
        if not self.rows:
            return "기록된 전체 빌드가 없습니다."
        rows, out = self.rows[-12:], []
        corpora = list(dict.fromkeys(c for r in rows for c in r["corpora"]))
        labels = [r["finished"][5:10] for r in rows]
        col = lambda f: {name(c): [f(r["corpora"][c]) if c in r["corpora"] else None for r in rows] for c in corpora}
        dec = lambda v: f"{v:.2f}%"
        for slug, title, pts, fmt in (
                ("refs", "유효 인용률 (%)", col(lambda m: pct(m["refs_ok"], m["refs"])), dec),
                ("parse", "IR 파싱률 (%)", col(lambda m: pct(m["parsed"], m["units"])), dec),
                ("audit", "공리 감사를 통과한 Lean 선언 수", col(lambda m: m["audit_declarations"]), lambda v: f"{v:,.0f}")):
            if any(v is not None for vs in pts.values() for v in vs):
                self.charts[f"{slug}.svg"] = chart(title, pts, labels, fmt)
                out.append(f"![빌드별 {title}](charts/{self.day}/{slug}.svg)")
        body = []
        for r in reversed(rows):
            for c, m in r["corpora"].items():
                body.append([r["finished"][:10], commit_link(r["commit"]), name(c), n(m["laws"]), p2(pct(m["refs_ok"], m["refs"])),
                             p2(pct(m["roundtrip_ok"], m["roundtrip_checked"])), p2(pct(m["parsed"], m["units"])),
                             *(n(m[f"grade_{g}"]) for g in "abcm"), n(m["conflicts"]), n(m["resolved"]), n(m["audit_declarations"])])
        out.append(table(["빌드", "커밋", "코퍼스", "법령 수", "유효 인용률", "원문 왕복률", "IR 파싱률", "A", "B", "C", "M",
                          "충돌 후보", "해소 쌍", "공리 감사 선언"], body, range(3, 14)))
        cost = [[r["finished"][:10], commit_link(r["commit"]),
                 "모름" if r["build"].get("seconds") is None else f"{r['build']['seconds'] / 3600:.1f}시간",
                 "모름" if r["build"].get("peak_bytes") is None else f"{r['build']['peak_bytes'] / 2**30:.1f}GiB"] for r in reversed(rows)]
        out.append(table(["빌드", "커밋", "빌드 시간", "최고 메모리"], cost, (2, 3)))
        out.append(f"등급: {GRADE}. A와 M은 후보를 센 수이고 링커·파서의 오탐이 들어 있습니다(5절). "
                   f"원문과 대조한 것은 4절에만 싣습니다.{self.ref('m')}")
        return "\n\n".join(out)

    def fields(self) -> str:
        b = self.build
        if not b:
            return "빌드의 세부 기록이 없습니다."
        out, body = [], []
        for c, lv in b.get("levels", {}).items():
            for k, v in sorted(lv.items()):
                body.append([name(c), LEVEL.get(k, k), n(v["ok"] + v["fail"]), p2(pct(v["ok"], v["ok"] + v["fail"]))])
        out += ["### 법령 위계별 파싱", table(["코퍼스", "위계", "문장 단위", "IR 파싱률"], body, (2, 3))]
        cs = list(b.get("faults", {}))
        kinds = sorted({k for c in cs for k in b["faults"][c]}, key=lambda k: (k[0], -sum(b["faults"][c].get(k, 0) for c in cs), k))
        out += ["### 구조 검사별 신호 수", table(["등급", "검사", *map(name, cs)],
                [[k.split("/")[0], KIND.get(k.split("/")[1], k.split("/")[1]), *(n(b["faults"][c].get(k, 0)) for c in cs)] for k in kinds],
                range(2, 2 + len(cs)))]
        if b.get("sources"):
            src = [[SOURCE.get(k, k), n(v["catalog"]), n(v["valid"]), n(v["files"])] for k, v in sorted(b["sources"].items())]
            out += ["### 원문 유형별 입력", table(["유형", "목록의 항목", "읽은 본문 XML", "본문 XML"], src, (1, 2, 3))]
        out.append(f"신호 수는 대조하지 않은 후보입니다.{self.ref('b')}")
        return "\n\n".join(out)

    def finding_section(self) -> str:
        fs, out = self.confirmed(), []
        if not fs:
            out.append(f"대조 끝난 발견 없음{self.ref('f')}")
        for f in sorted(fs, key=lambda f: ("ABCM".index(f["grade"]), f["id"])):
            out.append(f"### {f['grade']} · {KIND.get(f['kind'], f['kind'])} · {esc(f['places'][0]['law'])}")
            out.append(esc(f["fact"]))
            out.append("\n>\n".join(f"> **{esc(p['law'])} {esc(p['art'])}**: {esc(p['quote'])}" for p in f["places"]))
            iss = f" · {issue_link(f['issue'])}" if f.get("issue") else ""
            out.append(f"대조 {f['checked']}, {esc(f['checked_by'])}, 스냅샷 {f['snapshot']}{iss}{self.ref('f')}")
        yes = sum(f["verdict"] == "확인" for f in self.findings)
        no = sum(f["verdict"] == "거짓" for f in self.findings)
        gone = sum(f["verdict"] == "확인" and f.get("in_build") is False for f in self.findings)
        wait = sum(f["verdict"] == "확인" and f.get("in_build") is None for f in self.findings)
        if yes + no:
            out.append(f"목록에는 확인 {yes}건, 거짓 {no}건이 있습니다(거짓 {100 * no / (yes + no):.0f}%). "
                       f"무작위로 뽑은 표본이 아니라서 전체 오탐률로 읽을 수 없습니다.{self.ref('f')}")
        if gone or wait:
            out.append(f"확인된 것 가운데 마지막 빌드에 없는 {gone}건과 아직 빌드와 맞춰 보지 않은 {wait}건은 싣지 않았습니다.{self.ref('f')}")
        return "\n\n".join(out)

    def limits(self) -> str:
        out, b = ["### 형식화하지 못한 문장"], self.build
        body = []
        for c, rs in b.get("fail_reason", {}).items():
            tot = sum(rs.values())
            tails = ", ".join(f"{esc(t)}({k:,})" for t, k in b.get("unknown_tails", {}).get(c, []))
            for k, v in sorted(rs.items(), key=lambda x: (-x[1], x[0])):
                body.append([name(c), REASON.get(k, k), n(v), p2(pct(v, tot)), tails if k == "unknownPredicate" else ""])
        out.append(table(["코퍼스", "원인", "문장 단위", "비중", "많이 나온 끝말"], body, (2, 3)) + f"\n\n출처{self.ref('b')}"
                   if body else "빌드의 세부 기록이 없습니다.")
        out.append("### 열린 버그")
        if "items" in self.gh:
            xs = self.open_at(self.end, lambda x: bool(set(BUGS) & set(x["labels"])))
            xs.sort(key=lambda x: ("release-blocker" not in x["labels"], x["milestone"] is None, x["milestone"] or "", x["number"]))
            out.append(table(["이슈", "제목", "마일스톤", "라벨"], [[issue_link(x["number"]), esc(x["title"]), esc(x["milestone"] or "없음"),
                       esc(", ".join(x["labels"]))] for x in xs[:10]]) if xs else "열린 버그 이슈가 없습니다.")
            out.append(f"전체 {len(xs)}건 가운데 앞의 {min(10, len(xs))}건입니다. 릴리스를 막는 것, 마일스톤이 있는 것 순서입니다.{self.ref('g')}")
        else:
            out.append(self.gh_failed() + self.ref("g"))
        out += ["### 알려진 한계", "klaw-lean4 README의 글입니다." + self.ref("l"), known_limits((ROOT / "README.md").read_text(encoding="utf-8"))]
        return "\n\n".join(out)

    def progress(self) -> str:
        out = []
        last = datetime.fromisoformat(self.rows[-1]["finished"]) if self.rows else None
        bad = [f for f in self.failures if datetime.fromisoformat(f["at"]) < self.end
               and (last is None or datetime.fromisoformat(f["at"]) > last)]
        if bad:
            out.append("\n".join(f"- **전체 빌드 실패**: {f['at'][:16].replace('T', ' ')}, 커밋 {commit_link(f['commit'])}. "
                                 f"지표는 앞 빌드의 값입니다.{self.ref('x')}" for f in bad))
        if "items" not in self.gh:
            return "\n\n".join([*out, self.gh_failed() + self.ref("g")])
        ms = {}
        for x in self.gh["items"]:
            if x["milestone"] and not x["pr"] and datetime.fromisoformat(x["created"]) < self.end:
                done = bool(x["closed"] and datetime.fromisoformat(x["closed"]) < self.end)
                ms.setdefault(x["milestone"], [0, 0])[done] += 1
        out += ["### 마일스톤", table(["마일스톤", "닫힌 이슈", "열린 이슈", "진척"],
                [[esc(k), n(v[1]), n(v[0]), f"{100 * v[1] / sum(v):.0f}%"] for k, v in sorted(ms.items())], (1, 2, 3))
                if ms else "마일스톤이 붙은 이슈가 없습니다."]
        for title, key, pr, none in (("머지된 PR", "merged", True, "이 기간에 머지된 PR이 없습니다."),
                                     ("닫힌 이슈", "closed", False, "이 기간에 닫힌 이슈가 없습니다.")):
            xs = sorted(self.within(key, pr), key=lambda x: (x[key], x["number"]), reverse=True)
            out.append(f"### {title} {len(xs)}건" if xs else f"### {title}")
            out.append("\n".join(f"- {issue_link(x['number'], pr)} {esc(x['title'])}" for x in xs[:20]) or none)
            if len(xs) > 20:
                out.append(f"나머지 {len(xs) - 20}건은 [GitHub]({URL}/{'pulls' if pr else 'issues'}?q=is%3Aclosed)에 있습니다.")
        out.append(f"이 절의 수는 GitHub 기록에서 셌습니다.{self.ref('g')}")
        return "\n\n".join(out)

    def sources(self) -> str:
        sha = self.rows[-1]["commit"] if self.rows else None
        text = {
            "m": "이 보고서 레포의 `data/metrics.jsonl`" + (f", 마지막 줄의 커밋 {commit_link(sha)}" if sha else ""),
            "b": "이 보고서 레포의 `data/build.json`" + (f", 커밋 {commit_link(self.build['commit'])}" if self.build.get("commit") else ""),
            "f": f"klaw-lean4의 [`docs/ir-report/findings.jsonl`]({URL}/blob/develop/docs/ir-report/findings.jsonl). "
                 "마지막 빌드와 맞춰 본 결과는 이 보고서 레포의 `data/findings.jsonl`",
            "g": f"[{REPO}]({URL}) 의 이슈와 PR, 읽은 때 {(self.gh.get('at') or '없음')[:16].replace('T', ' ')}",
            "l": f"klaw-lean4의 [`README.md`]({URL}/blob/develop/README.md) \"한계\" 절과 코퍼스 표 아래 주의",
            "x": "이 보고서 레포의 `data/failures.jsonl`"}
        return "\n".join(f"[^{k}]: {v}" for k, v in text.items() if k in self.used)

    def render(self, comment: str) -> str:
        parts = {"date": str(self.day), "period": f"{self.start.date()}부터 {self.day}까지 {self.days}일",
                 "build_line": self.build_line(), "summary": self.summary(), "series": self.series(), "fields": self.fields(),
                 "findings": self.finding_section(), "limits": self.limits(), "progress": self.progress(),
                 "comment": f"{START}\n{comment}\n{END}"}
        parts["sources"] = self.sources()
        tpl = (ROOT / "docs/ir-report/template.md").read_text(encoding="utf-8")
        missing = set(parts) ^ set(re.findall(r"\{\{(\w+)\}\}", tpl))
        if missing:
            raise ValueError(f"틀의 칸이 맞지 않음: {', '.join(sorted(missing))}")
        return re.sub(r"\{\{(\w+)\}\}", lambda m: parts[m[1]], tpl)


def known_limits(readme: str) -> str:
    """README 의 "한계" 절과, 코퍼스 표 바로 아래의 주의 상자. 글은 문서의 것을 그대로 쓴다."""
    out = []
    m = re.search(r"^### 한계\n(.*?)(?=^#)", readme, re.M | re.S)
    if m:
        out.append(m[1].strip())
    m = re.search(r"<!-- AUTO_CORPUS_REPORT_END -->\s*> \[!WARNING\]\n((?:>.*\n)+)", readme)
    if m:
        out.append("\n".join(ln[1:].removeprefix(" ") for ln in m[1].splitlines()).strip())
    text = "\n\n".join(out) or "문서에서 한계 절을 찾지 못했습니다."
    text = re.sub(r"\]\(#[^)]*\)", f"]({URL}/blob/develop/README.md)", text)
    text = re.sub(r"\]\((?!https?:|mailto:|#)([^)\s]+)\)", rf"]({URL}/blob/develop/\1)", text)
    text = re.sub(r"(?<![\w\[/&])#(\d+)", lambda m: issue_link(int(m[1])), text)
    text = text.replace("{{", "&#123;&#123;").replace("{%", "&#123;%")
    return "\n".join(f"> {ln}".rstrip() for ln in text.splitlines())


def read_comment(path: Path) -> str | None:
    """사람이 쓴 코멘트. 파일이 없으면 None, 표시 줄이 망가졌으면 지우지 않고 멈춘다."""
    if not path.is_file():
        return None
    text = path.read_text(encoding="utf-8")
    if text.count(START) != 1 or text.count(END) != 1 or text.index(START) > text.index(END):
        raise ValueError(f"{path.name}: 코멘트의 시작·끝 줄이 없거나 여러 번 나옴. 사람이 쓴 글을 잃지 않게 멈춤")
    return text.split(START, 1)[1].split(END, 1)[0].strip("\n")


def mark_findings(data: Path, items: list[dict]) -> None:
    """목록 사본에 마지막 빌드와 맞춰 본 결과를 적는다. in_build: true, false(현재 빌드에 없음), null(아직 안 봄)."""
    errs = ir_findings.check(items)
    if errs:
        raise ValueError("발견 목록 검사 실패: " + "; ".join(errs))
    known = (M.load(data / "build.json") or {}).get("findings_in_build") or {}
    M.write(data / "findings.jsonl", "".join(M.dumps({**f, "in_build": known.get(f["id"])}) + "\n" for f in items))


def apply(d: Path, items: list[dict]) -> None:
    """빌드 기록을 넣는다. 같은 것을 다시 넣어도 결과가 같다."""
    data = d / "data"
    for it in items:
        if it.get("type") == "build":
            M.upsert(data / "metrics.jsonl", it["row"])
            if M.key(M.read_rows(data / "metrics.jsonl")[-1]) == M.key(it["row"]):     # 늦게 온 옛 빌드가 덮지 않게
                M.write(data / "build.json", json.dumps({"commit": it["row"]["commit"], **it["detail"],
                        "findings_in_build": it["findings_in_build"]}, ensure_ascii=False, sort_keys=True, indent=1) + "\n")
        elif it.get("type") == "failure" and M.SHA.fullmatch(str(it.get("commit"))):
            old = M.records(data / "failures.jsonl") or []
            f = {k: it.get(k) for k in ("at", "commit", "snapshot")}
            datetime.fromisoformat(f["at"])
            if f not in old:
                M.write(data / "failures.jsonl", "".join(M.dumps(x) + "\n" for x in sorted([*old, f], key=lambda x: x["at"])))
        else:
            raise ValueError("빌드 기록의 꼴이 아님")


def render(d: Path, day: date, github: dict | None, findings: list[dict], days: int = 7, comment: str | None = None) -> str:
    """보고서를 만들어 reports/ 에 쓴다. comment 를 주지 않으면 앞 보고서의 것을 옮긴다."""
    reports = d / "reports"
    if comment is None:
        comment = read_comment(reports / "latest.md") or ""
    mark_findings(d / "data", findings)
    r = Report(d, day, github, days)
    text = r.render(comment)
    for f, svg in r.charts.items():
        M.write(reports / "charts" / str(day) / f, svg)
    M.write(reports / f"{day}.md", text)
    M.write(reports / "latest.md", text)
    past = sorted((p.stem for p in reports.glob("20??-??-??.md")), reverse=True)
    M.write(d / "index.md", "# klaw-lean4 보고서\n\n[가장 최근 보고서](reports/latest.md)\n\n"
            + "\n".join(f"- [{p}](reports/{p}.md)" for p in past) + "\n\n이 레포의 글과 그림은 "
            f"[klaw-lean4]({URL})의 `scripts/ir_report.py`가 만듭니다. 사람은 `reports/latest.md`의 코멘트 칸만 고칩니다.\n")
    if not (d / "_config.yml").exists():
        M.write(d / "_config.yml", "title: klaw-lean4 보고서\nlang: ko\ntheme: jekyll-theme-primer\n")
    return text


def guard(d: Path) -> list[str]:
    """올릴 파일에 든 민감 정보. 패턴은 GitHub 글쓰기 훅과 같은 것을 쓴다."""
    spec = importlib.util.spec_from_file_location("sensitive_guard", ROOT / ".claude/hooks/sensitive_guard.py")
    g = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(g)
    pats, hits = g.compiled(), []
    for p in sorted(d.rglob("*")):
        if p.is_file() and ".git" not in p.relative_to(d).parts:
            text = p.read_text(encoding="utf-8", errors="replace")
            hits += [f"{p.relative_to(d)}: {label}" for label, rx in pats if rx.search(text)]
    return hits


def main(argv=None) -> int:
    ap = argparse.ArgumentParser(description="사람이 읽는 현황 보고서 (#285)")
    sub = ap.add_subparsers(dest="cmd", required=True)
    g = sub.add_parser("github")
    g.add_argument("--repo", default=REPO)
    g.add_argument("--out", type=Path, required=True)
    a_ = sub.add_parser("apply")
    a_.add_argument("dir", type=Path)
    a_.add_argument("items", nargs="+", type=Path)
    r = sub.add_parser("render")
    r.add_argument("dir", type=Path)
    r.add_argument("--date", type=date.fromisoformat, default=datetime.now(M.KST).date())
    r.add_argument("--days", type=int, default=7)
    r.add_argument("--github", type=Path)
    r.add_argument("--findings", type=Path, default=ir_findings.LIST)
    r.add_argument("--comment-file", type=Path, help="앞 보고서 대신 이 파일의 글을 코멘트로 쓴다")
    sub.add_parser("guard").add_argument("dir", type=Path)
    sub.add_parser("comment").add_argument("file", type=Path)
    a = ap.parse_args(argv)
    try:
        if a.cmd == "github":
            got = fetch_github(a.repo, datetime.now(M.KST))
            M.write(a.out, json.dumps(got, ensure_ascii=False, indent=1) + "\n")
            if "error" in got:
                print(got["error"], file=sys.stderr)
                return 1
        elif a.cmd == "apply":
            apply(a.dir, [json.loads(p.read_text(encoding="utf-8")) for p in a.items])
        elif a.cmd == "render":
            gh = json.loads(a.github.read_text(encoding="utf-8")) if a.github else None
            render(a.dir, a.date, gh, ir_findings.load(a.findings), a.days,
                   a.comment_file.read_text(encoding="utf-8").strip("\n") if a.comment_file else None)
            print(f"reports/{a.date}.md")
        elif a.cmd == "comment":
            print(read_comment(a.file) or "")
        else:
            hits = guard(a.dir)
            if hits:
                print("민감 정보로 보이는 것이 있음:\n" + "\n".join(hits), file=sys.stderr)
                return 2
            print("민감 정보 검사 통과")
    except (ValueError, KeyError, OSError) as e:
        print(f"ir_report: {e}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())

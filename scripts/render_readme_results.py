#!/usr/bin/env python3
"""Render the klaw-results section of README.md from a metrics JSON file.

Deterministic and idempotent: same JSON + same README -> same output.
Only the region between the klaw-results markers is replaced.
"""
import json
import re
import sys
from pathlib import Path

START = "<!-- klaw-results:start -->"
END = "<!-- klaw-results:end -->"

SENSITIVE = [
    re.compile(
        r"\b(?:10(?:\.\d+){3}|172\.(?:1[6-9]|2\d|3[01])(?:\.\d+){2}"
        r"|192\.168(?:\.\d+){2})\b"
    ),
    re.compile(r"\.ts\.net\b"),
    re.compile(r"\bgh[pousr]_[A-Za-z0-9_]{20,}\b"),
    re.compile(r"\bgithub_pat_[A-Za-z0-9_]{20,}\b"),
    re.compile(r"/(?:home|data|opt|srv|var)/[A-Za-z0-9_.-]+/"),
    re.compile(r"[\w.+-]+@[\w-]+\.[\w.]+"),
]


def fmt_int(n):
    # bool is an int subclass; True/False are not counts.
    return f"{n:,}" if isinstance(n, int) and not isinstance(n, bool) else "—"


def esc(value):
    """Escape a value for a Markdown table cell / inline context.

    Backslashes are escaped first so pre-escaped inputs such as ``a\\|b``
    or trailing ``\\`` cannot leave an even backslash run before ``|`` and
    split the cell; pipes, newlines, and literal klaw-results markers are
    then neutralized.
    """
    text = str(value)
    text = text.replace("\\", "\\\\")
    text = text.replace("\r\n", " ").replace("\n", " ").replace("\r", " ")
    text = text.replace("<!--", "&lt;!--")
    text = text.replace("|", "\\|")
    return text


def render(metrics):
    lines = []
    lines.append("## 빌드·분석 결과 (자동 갱신)")
    lines.append("")
    snap = metrics.get("snapshot_date")
    status = metrics.get("build_status", "unknown")
    updated = metrics.get("updated_at", "")
    status_ko = {
        "running": "코퍼스 빌드 진행 중",
        "completed": "코퍼스 빌드 완료",
        "unknown": "빌드 상태 미확인",
    }.get(status, status)
    meta = []
    if snap:
        meta.append(f"입력 스냅샷 기준일: **{esc(snap)}**")
    meta.append(f"상태: **{esc(status_ko)}**")
    if updated:
        meta.append(f"지표 갱신: {esc(updated)}")
    lines.append(" · ".join(meta))
    lines.append("")
    if status == "running":
        lines.append(
            "> 빌드 진행 중이므로 아래 수치는 1차 확정치 기준이며, "
            "빌드 완료 후 최종 수치로 갱신됩니다."
        )
        lines.append("")

    docs = metrics.get("documents") or []
    if docs:
        lines.append("### 문서 종류별 건수")
        lines.append("")
        lines.append("| 종류 | 건수 | coverage | 비고 |")
        lines.append("|---|---:|---:|---|")
        for d in docs:
            cov = d.get("coverage")
            cov_s = f"{cov:.4f}" if isinstance(cov, (int, float)) and not isinstance(cov, bool) else "—"
            note = d.get("note")
            note_s = "" if note is None else note
            lines.append(
                f"| {esc(d['label'])} | {esc(fmt_int(d.get('count')))} | {cov_s} | {esc(note_s)} |"
            )
        lines.append("")

    problems = metrics.get("problems_by_type") or []
    lines.append("### 탐지된 문제 통계")
    lines.append("")
    if problems:
        lines.append("| 문제 유형 | 건수 |")
        lines.append("|---|---:|")
        for p in problems:
            lines.append(f"| {esc(p['label'])} | {esc(fmt_int(p.get('count')))} |")
    else:
        if status == "running":
            lines.append("현재 빌드·분석이 진행 중이라 유형별 확정 통계는 아직 없습니다.")
        else:
            lines.append("유형별 통계가 없습니다.")
    lines.append("")

    cases = metrics.get("confirmed_cases") or []
    lines.append("### 원문 대조로 확인된 대표 사례")
    lines.append("")
    if cases:
        lines.append("| 대상 법령 | 조문 | 확인된 사실 |")
        lines.append("|---|---|---|")
        for c in cases:
            lines.append(
                f"| {esc(c['law'])} | `{esc(c['article'])}` | {esc(c['finding'])} |"
            )
    else:
        lines.append("확정 사례는 분석 완료 후 자동 반영됩니다.")
    lines.append("")
    src = metrics.get("source_note")
    if src:
        lines.append(f"> 출처: {esc(src)}")
        lines.append("")
    return "\n".join(lines).rstrip() + "\n"


def apply_to_readme(readme_text, section):
    if START not in readme_text or END not in readme_text:
        raise SystemExit("klaw-results markers not found in README")
    pattern = re.compile(
        re.escape(START) + r".*?" + re.escape(END), re.DOTALL
    )
    replacement = f"{START}\n{section}{END}"
    new_text, n = pattern.subn(lambda _m: replacement, readme_text, count=1)
    if n != 1:
        raise SystemExit("failed to replace klaw-results section")
    return new_text


def scan_sensitive(text):
    hits = []
    for pat in SENSITIVE:
        for m in pat.finditer(text):
            hits.append(m.group(0))
    return hits


def main(argv):
    if len(argv) != 3:
        print("usage: render_readme_results.py <metrics.json> <README.md>", file=sys.stderr)
        return 2
    metrics = json.loads(Path(argv[1]).read_text(encoding="utf-8"))
    readme_path = Path(argv[2])
    section = render(metrics)
    hits = scan_sensitive(section)
    if hits:
        print(f"sensitive patterns in rendered section: {hits}", file=sys.stderr)
        return 1
    old = readme_path.read_text(encoding="utf-8")
    new = apply_to_readme(old, section)
    if new != old:
        readme_path.write_text(new, encoding="utf-8")
        print("README klaw-results section updated")
    else:
        print("README klaw-results section unchanged")
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv))

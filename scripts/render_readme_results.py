#!/usr/bin/env python3
"""Render the klaw-results section of README.md from a metrics JSON file.

Deterministic and idempotent: same JSON + same README -> same output.
Only the region between the klaw-results markers is replaced.
"""
import datetime
import json
import re
import sys
from pathlib import Path

START = "<!-- klaw-results:start -->"
END = "<!-- klaw-results:end -->"
LAW_DOC_LABEL = "법령·행정규칙 (law)"
ORDIN_DOC_LABEL = "자치법규 (ordin)"
KST = datetime.timezone(datetime.timedelta(hours=9))

KPI_BLOCK = re.compile(
    r"<!-- AUTO_KPI_START -->(.*?)<!-- AUTO_KPI_END -->", re.DOTALL
)
KPI_SNAP = re.compile(r"입력 스냅샷 기준일:\s*\*\*([^*]+)\*\*")
KPI_LAWS = re.compile(
    r"<h3>[\d,]+건</h3>\s*<strong>규범 분석 완료 법령</strong><br />\s*"
    r"<sub>법령·행정규칙 ([\d,]+) \+ 자치법규 ([\d,]+)</sub>"
)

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

    fs = metrics.get("findings_summary") or {}
    if fs:
        summary = (
            f"전체 탐지 **{esc(fmt_int(fs.get('total')))}건**, "
            f"문제 탐지 법령 **{esc(fmt_int(fs.get('laws_with_findings')))}개**, "
            f"인용 단절 {esc(fmt_int(fs.get('dangling_total')))}건, "
            f"삭제 조항 인용 {esc(fmt_int(fs.get('deleted_total')))}건.")
        by_grade = fs.get("by_grade") or {}
        if isinstance(by_grade, dict) and by_grade:
            grades = ", ".join(
                f"grade {esc(k)} {esc(fmt_int(by_grade[k]))}건"
                for k in sorted(by_grade, key=str))
            summary = summary[:-1] + f" ({grades})."
        if isinstance(fs.get("citation_edges"), int) and not isinstance(fs.get("citation_edges"), bool):
            summary = summary[:-1] + f", 인용 간선 {esc(fmt_int(fs['citation_edges']))}건."
        lines.append(summary)
        lines.append("")
        if fs.get("caveat"):
            lines.append(f"> {esc(fs['caveat'])}")
            lines.append("")

    top_laws = metrics.get("top_laws") or []
    if top_laws:
        lines.append("### 법령별 문제 건수 상위")
        lines.append("")
        lines.append("| 순위 | 법령 | 건수 |")
        lines.append("|---:|---|---:|")
        for i, law in enumerate(top_laws, 1):
            lines.append(
                f"| {i} | {esc(law['law'])} | {esc(fmt_int(law.get('count')))} |")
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
    starts = readme_text.count(START)
    ends = readme_text.count(END)
    if starts != 1 or ends != 1:
        raise SystemExit(
            f"klaw-results markers must be exactly one pair "
            f"(start={starts}, end={ends})"
        )
    if readme_text.index(START) >= readme_text.index(END):
        raise SystemExit("klaw-results start marker must come before end marker")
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


def _iso_date(value):
    """YYYY-MM-DD 달력 날짜만 통과시킨다."""
    if not isinstance(value, str) or not re.fullmatch(r"[0-9]{4}-[0-9]{2}-[0-9]{2}", value):
        return None
    try:
        datetime.date.fromisoformat(value)
    except ValueError:
        return None
    return value


def _doc_count(metrics, label):
    """정확히 같은 라벨의 행이 정확히 하나일 때 그 건수(0 이상 정수)를 돌려준다.

    render()가 셀에 기록하는 esc() 정규화 결과(내부 CR/LF→공백 치환 후 양끝 공백 제거)로
    비교하여, 라벨 내부 개행('법령·행정규칙\\n(law)' 등)으로 중복 행 검사를 우회하는
    경로를 차단하고 Rust parse_klaw_results 표 파서와 계약을 일치시킨다.
    """
    docs = metrics.get("documents") or []
    rows = [
        d
        for d in docs
        if isinstance(d, dict) and esc(d.get("label", "")).strip() == label
    ]
    if len(rows) != 1:
        raise ValueError(
            f"documents 에 '{label}' 행이 {len(rows)}개임(정확히 1개여야 함)"
        )
    n = rows[0].get("count")
    if not isinstance(n, int) or isinstance(n, bool) or n < 0:
        raise ValueError(f"'{label}' 건수가 0 이상 정수가 아님: {n!r}")
    return n


def check_consistency_with_readme(readme_text, metrics):
    """klaw-results 렌더 전에 README AUTO_KPI 와의 스냅샷·수치 정합성을 본다(P0-1/P0-3).

    AUTO_KPI 블록이 없는 README(단위 픽스처 등)에서는 대조할 대상이 없어 빈 목록을 돌려준다.
    AUTO_KPI 가 있으면 completed 는 스냅샷 날짜가 AUTO_KPI 보다 오래되면 거부하고,
    같은 스냅샷이면 law/ordin 수가 완전 같아야 하며, 더 새로운 스냅샷은 각 구간이
    기준일을 명시하므로 허용한다(AUTO_KPI 의 다른 수치는 그 스냅샷 기준 그대로 둔다).
    running 은 스냅샷 날짜가 AUTO_KPI 보다 오래되지 않아야 하며, 두 상태 모두 오늘(KST)보다
    미래인 스냅샷 날짜는 거부한다.
    문서 행은 정확 라벨(법령·행정규칙 (law)·자치법규 (ordin))이 정확히 하나씩 있어야 하고,
    updated_at 은 정상 README 에 쓰기 전에 항상 달력 날짜여야 한다.
    """
    errors = []
    updated = metrics.get("updated_at")
    if _iso_date(updated) is None:
        errors.append(f"metrics updated_at 이 달력 날짜가 아님: {updated!r}")
    m = KPI_BLOCK.search(readme_text)
    if not m:
        return errors
    kpi = m.group(1)
    snap_m = KPI_SNAP.search(kpi)
    if not snap_m:
        errors.append("AUTO_KPI 블록에서 입력 스냅샷 기준일을 읽지 못함")
        return errors
    kpi_snap = snap_m.group(1).strip()
    status = metrics.get("build_status")
    if status not in ("completed", "running"):
        errors.append(f"build_status 가 completed/running 이 아님: {status!r}")
        return errors
    snap = metrics.get("snapshot_date")
    if _iso_date(snap) is None:
        errors.append(f"metrics snapshot_date 가 달력 날짜가 아님: {snap!r}")
        return errors
    if _iso_date(kpi_snap) is None:
        errors.append(f"AUTO_KPI 입력 스냅샷 기준일이 달력 날짜가 아님: {kpi_snap!r}")
        return errors
    counts = {}
    for label in (LAW_DOC_LABEL, ORDIN_DOC_LABEL):
        try:
            counts[label] = _doc_count(metrics, label)
        except ValueError as e:
            errors.append(str(e))
    today_kst = datetime.datetime.now(KST).date().isoformat()
    if snap > today_kst:
        errors.append(
            f"{status} 인데 klaw-results 스냅샷({snap})이 오늘({today_kst}, KST)보다 미래임"
        )
    if status == "completed":
        if snap < kpi_snap:
            errors.append(
                f"completed 인데 klaw-results 스냅샷({snap})이 AUTO_KPI 스냅샷({kpi_snap})보다 오래됨"
            )
        law_m = KPI_LAWS.search(kpi)
        if not law_m:
            errors.append("AUTO_KPI 에서 규범 분석 법령 수(법령·행정규칙·자치법규)를 읽지 못함")
        elif snap == kpi_snap and LAW_DOC_LABEL in counts and ORDIN_DOC_LABEL in counts:
            kpi_law = int(law_m.group(1).replace(",", ""))
            kpi_ordin = int(law_m.group(2).replace(",", ""))
            law = counts[LAW_DOC_LABEL]
            ordin = counts[ORDIN_DOC_LABEL]
            if law != kpi_law or ordin != kpi_ordin:
                errors.append(
                    f"completed 인데 klaw-results 수치(law {law}, ordin {ordin}, 스냅샷 {snap})가 "
                    f"AUTO_KPI(law {kpi_law}, ordin {kpi_ordin}, 스냅샷 {kpi_snap})와 불일치"
                )
    else:  # running
        if snap < kpi_snap:
            errors.append(
                f"running 인데 klaw-results 스냅샷({snap})이 AUTO_KPI 스냅샷({kpi_snap})보다 오래됨"
            )
    return errors


def main(argv):
    if len(argv) != 3:
        print("usage: render_readme_results.py <metrics.json> <README.md>", file=sys.stderr)
        return 2
    metrics = json.loads(Path(argv[1]).read_text(encoding="utf-8"))
    readme_path = Path(argv[2])
    old = readme_path.read_text(encoding="utf-8")
    errors = check_consistency_with_readme(old, metrics)
    if errors:
        for e in errors:
            print(f"consistency error: {e}", file=sys.stderr)
        return 1
    section = render(metrics)
    if metrics.get("build_status") == "running":
        for phrase in ("코퍼스 빌드 진행 중", "1차 확정치"):
            if phrase not in section:
                print(f"running qualifier missing from rendered section: {phrase}", file=sys.stderr)
                return 1
    hits = scan_sensitive(section)
    if hits:
        print(f"sensitive patterns in rendered section: {hits}", file=sys.stderr)
        return 1
    new = apply_to_readme(old, section)
    if new != old:
        readme_path.write_text(new, encoding="utf-8")
        print("README klaw-results section updated")
    else:
        print("README klaw-results section unchanged")
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv))

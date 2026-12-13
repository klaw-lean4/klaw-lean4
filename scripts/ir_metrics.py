#!/usr/bin/env python3
"""IR 보고서의 빌드별 지표 (#284). 빌드 출력에서 숫자만 뽑아 시계열 한 줄로 만든다.

    python3 scripts/ir_metrics.py pack OUT --commit SHA --to 폴더 [--snap 스냅샷] [--peak-bytes N] [--findings 목록]
    python3 scripts/ir_metrics.py fail --commit SHA --to 폴더 [--snap-date YYYY-MM-DD]
    python3 scripts/ir_metrics.py check metrics.jsonl

pack 과 fail 은 파일 하나를 폴더에 쓴다. 보고서 레포에 넣는 일은 ir_report.py apply 가 한다.
파일에는 숫자, 커밋, 날짜만 들어간다. 원문과 경로는 넣지 않는다. 열의 뜻: docs/ir-report/README.md
읽지 못한 값은 0 이 아니라 null 이다("0건"과 "모름"을 가른다).
"""
from __future__ import annotations

import argparse
import hashlib
import json
import os
import re
import sys
from collections import Counter
from datetime import datetime, timedelta, timezone
from pathlib import Path

SCHEMA = 1
KST = timezone(timedelta(hours=9))
CORPUS_KEYS = ("laws", "refs", "refs_ok", "roundtrip_checked", "roundtrip_ok", "units", "parsed",
               "grade_a", "grade_b", "grade_c", "grade_m", "conflicts", "resolved",
               "quantity_conflicts", "definition_conflicts", "audit_declarations", "audit_runs")
# 조각 빌드는 조각마다 전체 문맥을 다시 읽으므로 이 값들은 더하지 않고 첫 조각의 값을 쓴다
NOT_ADDITIVE = ("laws", "roundtrip_checked", "roundtrip_ok")
AUDIT = re.compile(r"axiom audit ok:\s*(\d+)\s*declarations")
DATE = re.compile(r"(\d{4})-?(\d{2})-?(\d{2})")
SHA = re.compile(r"[0-9a-f]{40}")


def load(path: Path) -> dict | None:
    try:
        v = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return None
    return v if isinstance(v, dict) else None


def records(path: Path):
    """줄 단위 JSON. 파일이 없거나 깨졌으면 None."""
    try:
        return [json.loads(ln) for ln in path.read_text(encoding="utf-8").splitlines() if ln.strip()]
    except (OSError, ValueError):
        return None


def parts(out: Path) -> dict[str, list[Path]]:
    """{코퍼스 이름: [결과 폴더]}. 나눈 빌드면 조각(pNN) 폴더들."""
    found = {}
    for d in sorted(p for p in out.iterdir() if p.is_dir()):
        shards = sorted(p for p in d.glob("p[0-9][0-9]") if p.is_dir())
        if (d / "summary.json").is_file() or (d / "coverage.json").is_file():
            found[d.name] = [d]
        elif shards and not d.name.endswith("-stage"):
            found[d.name] = shards
    return found


def audit_count(d: Path) -> int | None:
    for p in (d / "lake.log", d / "lean/lake.log", d / "lean/.lake/check.log"):
        if p.is_file():
            hits = AUDIT.findall(p.read_text(encoding="utf-8", errors="replace"))
            if hits:
                return int(hits[-1])
    return None


def one(d: Path) -> dict:
    """결과 폴더 하나의 지표. 파일이 없으면 그 파일에서 오는 열만 None."""
    m = dict.fromkeys(CORPUS_KEYS)
    s, c = load(d / "summary.json"), load(d / "coverage.json")
    for src, keys in ((s, ("laws", "refs", "refs_ok", "roundtrip_checked", "roundtrip_ok")), (c, ("units", "parsed"))):
        for k in keys:
            if src and isinstance(src.get(k), int):
                m[k] = src[k]
    recs = {k: records(d / f"{k}.jsonl") for k in ("conflicts", "quantity_conflicts", "definition_conflicts", "resolved")}
    for k, v in recs.items():
        m[k] = None if v is None else len(v)
    graded = [recs[k] for k in ("conflicts", "quantity_conflicts", "definition_conflicts")]
    if s and isinstance(s.get("faults"), dict) and None not in graded:
        g = Counter(r.get("grade") for v in graded for r in v)
        for k, n in s["faults"].items():
            g[k.split("/", 1)[0]] += n
        for x in "ABCM":
            m[f"grade_{x.lower()}"] = g[x]
    m["audit_declarations"] = audit_count(d)
    m["audit_runs"] = None if m["audit_declarations"] is None else 1
    return m


def merge(rows: list[dict]) -> dict:
    """조각의 합. 하나라도 모르는 열은 모름으로 둔다(일부만 더한 수를 전체처럼 적지 않는다)."""
    out = {}
    for k in CORPUS_KEYS:
        vals = [r[k] for r in rows]
        out[k] = None if None in vals else vals[0] if k in NOT_ADDITIVE else sum(vals)
    return out


def add_counts(dst: dict, src: dict) -> None:
    for k, v in src.items():
        dst[k] = dst.get(k, 0) + v


def detail(corpora: dict[str, list[Path]], out: Path) -> dict:
    """마지막 빌드에서만 쓰는 나눈 값. 시계열에는 넣지 않는다."""
    d = {"levels": {}, "fail_reason": {}, "unknown_tails": {}, "faults": {}, "sources": {}}
    for name, dirs in corpora.items():
        levels, reasons, tails, faults = {}, {}, {}, {}
        for p in dirs:
            c, s = load(p / "coverage.json") or {}, load(p / "summary.json") or {}
            for lv, v in (c.get("by_level") or {}).items():
                add_counts(levels.setdefault(lv, {"ok": 0, "fail": 0}), {"ok": v["ok"], "fail": v["fail"]})
            add_counts(reasons, c.get("fail_reason") or {})
            add_counts(tails, dict((c.get("next_grammar_work") or {}).get("unknown_predicate_tails") or []))
            add_counts(faults, s.get("faults") or {})
        top = sorted(((k, n) for k, n in tails.items() if re.search("[가-힣]", k)), key=lambda x: (-x[1], x[0]))[:5]
        d["levels"][name], d["fail_reason"][name] = levels, reasons
        d["unknown_tails"][name], d["faults"][name] = [list(x) for x in top], faults
    for code, e in ((load(out / "source_audit.json") or {}).get("categories") or {}).items():
        body = e.get("body") or {}
        d["sources"][code] = {"catalog": e.get("catalog_records"), "files": body.get("files"), "valid": body.get("xml_valid")}
    return d


def iso_date(text: str) -> str | None:
    m = DATE.search(str(text or ""))
    return "-".join(m.groups()) if m else None


def snapshot_hash(snap: Path | None) -> str | None:
    """유형마다 있는 manifest.jsonl(파일별 sha256)의 해시. 원문을 다시 읽지 않는다."""
    if not snap:
        return None
    files = sorted(snap.glob("*/manifest.jsonl"))
    if not files:
        return None
    h = hashlib.sha256()
    for f in files:
        # 줄 순서는 받은 순서라 다시 받으면 바뀐다. 정렬해서 내용만 본다
        rows = sorted((str(r.get("serial")), str(r.get("sha256"))) for r in records(f) or [])
        h.update(json.dumps([f.parent.name, rows]).encode())
    return h.hexdigest()


def collect(out: Path, commit: str, snap: Path | None = None, peak: int | None = None) -> tuple[dict, dict]:
    """(시계열 한 줄, 세부 값)"""
    st = load(out / "build_status.json") or {}
    if st.get("result") not in (None, "ok"):
        raise SystemExit(f"성공한 빌드가 아님: {st.get('result')}")
    corpora = parts(out)
    if not corpora:
        raise SystemExit("빌드 출력에 코퍼스 결과가 없음")
    want = len(st.get("ordin_shards") or [])
    metrics = {}
    for name, dirs in corpora.items():
        metrics[name] = merge([one(d) for d in dirs])
        if name == "ordin" and want > len(dirs):    # 빠진 조각이 있으면 합계가 아니다
            metrics[name] = dict.fromkeys(CORPUS_KEYS)
    fin = st.get("finished")
    when = datetime.strptime(fin, "%Y-%m-%dT%H:%M:%S%z").astimezone(KST) if fin else None
    if when is None:
        # 끝난 시각이 없으면 결과 파일의 시각을 쓴다. 지금 시각을 쓰면 같은 입력의 결과가 달라진다
        newest = max(f.stat().st_mtime for ds in corpora.values() for d in ds for f in d.glob("*.json"))
        when = datetime.fromtimestamp(int(newest), KST)
    steps = [s["seconds"] for s in st.get("steps", []) if isinstance(s.get("seconds"), (int, float))]
    if "ordin" in corpora and not any(str(s.get("name", "")).startswith("ordin") for s in st.get("steps", [])):
        steps = []      # 자치법규를 따로 돌린 빌드. 기록에 있는 단계만 더하면 전체 시간이 아니다
    row = {"schema": SCHEMA, "finished": when.isoformat(), "commit": commit,
           "snapshot": {"date": iso_date(st.get("date") or (snap and snap.name)), "sha256": snapshot_hash(snap)},
           "corpora": metrics, "build": {"seconds": round(sum(steps)) if steps else None, "peak_bytes": peak}}
    errs = check_row(row)
    if errs:
        raise SystemExit("지표 줄이 스키마와 다름: " + "; ".join(errs))
    return row, detail(corpora, out)


def check_row(r) -> list[str]:
    """스키마 검사. 모르는 열은 막지 않는다(나중 스키마의 줄도 읽는다)."""
    if not isinstance(r, dict):
        return ["객체가 아님"]
    e = []
    if not isinstance(r.get("schema"), int):
        e.append("schema 가 정수가 아님")
    if not SHA.fullmatch(str(r.get("commit", ""))):
        e.append("commit 이 40자 해시가 아님")
    try:
        if datetime.fromisoformat(r["finished"]).tzinfo is None:
            e.append("finished 에 시간대가 없음")
    except (KeyError, TypeError, ValueError):
        e.append("finished 가 시각이 아님")
    if not isinstance(r.get("snapshot"), dict):
        e.append("snapshot 이 객체가 아님")
    if not isinstance(r.get("corpora"), dict) or not r["corpora"]:
        e.append("corpora 가 비어 있음")
    else:
        for n, m in r["corpora"].items():
            bad = [k for k in CORPUS_KEYS if not (m.get(k) is None or type(m[k]) is int and m[k] >= 0)]
            if bad:
                e.append(f"{n}: 0 이상의 정수나 null 이어야 함: {', '.join(bad)}")
    return e


def key(r: dict) -> tuple:
    # 해시는 넣지 않는다. 날짜가 같은데 해시만 나중에 채워진 줄이 둘로 남지 않게 한다
    return r["commit"], r["snapshot"].get("date")


def read_rows(path: Path) -> list[dict]:
    """끝난 시각 순서의 줄들. 옛 줄에 없는 열은 None 으로 채워 읽는다(파일은 바꾸지 않는다)."""
    if not path.is_file():
        return []
    rows = []
    for i, ln in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
        if not ln.strip():
            continue
        try:
            r = json.loads(ln)
        except ValueError:
            raise ValueError(f"{path.name}:{i}: JSON 이 아님")
        errs = check_row(r)
        if errs:
            raise ValueError(f"{path.name}:{i}: {'; '.join(errs)}")
        for m in r["corpora"].values():
            for k in CORPUS_KEYS:
                m.setdefault(k, None)
        r.setdefault("build", {})
        rows.append(r)
    return sorted(rows, key=lambda r: datetime.fromisoformat(r["finished"]))


def upsert(path: Path, row: dict) -> None:
    """같은 커밋·스냅샷의 줄은 바꾸고, 아니면 더한다. 다른 줄은 글자 그대로 둔다."""
    read_rows(path)     # 깨진 파일 위에 쓰지 않는다
    old = path.read_text(encoding="utf-8").splitlines() if path.is_file() else []
    keep = [ln for ln in old if ln.strip() and key(json.loads(ln)) != key(row)]
    write(path, "\n".join([*keep, dumps(row)]) + "\n")


def dumps(x) -> str:
    return json.dumps(x, ensure_ascii=False, sort_keys=True)


def write(path: Path, text: str) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp = path.with_name(f".{path.name}.{os.getpid()}.tmp")
    tmp.write_text(text, encoding="utf-8")
    tmp.replace(path)


def main(argv=None) -> int:
    ap = argparse.ArgumentParser(description="IR 보고서의 빌드별 지표 (#284)")
    sub = ap.add_subparsers(dest="cmd", required=True)
    p = sub.add_parser("pack")
    p.add_argument("out", type=Path)
    p.add_argument("--snap", type=Path)
    p.add_argument("--peak-bytes", type=int)
    p.add_argument("--findings", type=Path, default=Path(__file__).resolve().parent.parent / "docs/ir-report/findings.jsonl")
    f = sub.add_parser("fail")
    f.add_argument("--snap-date", default="")
    for x in (p, f):
        x.add_argument("--commit", required=True)
        x.add_argument("--to", type=Path, required=True)
    c = sub.add_parser("check")
    c.add_argument("file", type=Path)
    a = ap.parse_args(argv)
    if a.cmd == "check":
        try:
            print(f"{len(read_rows(a.file))}줄, 스키마 검사 통과")
        except ValueError as e:
            print(e, file=sys.stderr)
            return 1
        return 0
    if not SHA.fullmatch(a.commit):
        ap.error("--commit 은 줄이지 않은 40자 커밋 해시")
    if a.cmd == "pack":
        import ir_findings
        row, det = collect(a.out, a.commit, a.snap, a.peak_bytes)
        item = {"type": "build", "row": row, "detail": det,
                "findings_in_build": ir_findings.in_build(ir_findings.load(a.findings), a.out)}
        when = row["finished"]
    else:
        when = datetime.now(KST).replace(microsecond=0).isoformat()
        item = {"type": "failure", "at": when, "commit": a.commit, "snapshot": iso_date(a.snap_date)}
    dest = a.to / f"{re.sub(r'[^0-9]', '', when)[:14]}-{item['type']}-{a.commit[:12]}.json"
    write(dest, json.dumps(item, ensure_ascii=False, sort_keys=True, indent=1) + "\n")
    print(dest.name)
    return 0


if __name__ == "__main__":
    sys.path.insert(0, str(Path(__file__).resolve().parent))
    sys.exit(main())

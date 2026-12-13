#!/usr/bin/env python3
"""원문 대조가 끝난 발견 목록 docs/ir-report/findings.jsonl 의 검사와 빌드 대조 (#286).

    python3 scripts/ir_findings.py check                  # 형식 검사
    python3 scripts/ir_findings.py verify --snap 스냅샷    # 인용이 원문 XML 에 글자 그대로 있는지
    python3 scripts/ir_findings.py status OUT             # 빌드 출력에 같은 발견이 있는지

목록은 사람이 PR 로 고친다. 항목의 뜻은 docs/ir-report/README.md 에 있다.
verify 는 klaw 파서를 쓰지 않고 XML 글자만 본다. 파서가 잘못 읽은 조문을 같이 잘못 읽지 않기 위해서다.
"""
from __future__ import annotations

import argparse
import json
import re
import sys
import unicodedata
import xml.etree.ElementTree as ET
from datetime import date
from pathlib import Path

LIST = Path(__file__).resolve().parent.parent / "docs/ir-report/findings.jsonl"
GRADES, VERDICTS = ("A", "B", "C", "M"), ("확인", "거짓", "보류")
NEED = ("id", "kind", "grade", "places", "fact", "verdict", "checked_by", "checked", "snapshot")
ART = re.compile(r"제(\d+)조(?:의(\d+))?")
FILES = ("conflicts", "quantity_conflicts", "definition_conflicts")


def squash(s: str) -> str:
    """공백과 글자꼴 차이를 뺀 비교용 글자."""
    s = unicodedata.normalize("NFC", str(s or ""))
    s = s.translate(str.maketrans({"ㆍ": "·", "・": "·", "“": '"', "”": '"', "‘": "'", "’": "'"}))
    return re.sub(r"\s+", "", s)


def art_code(label) -> int | None:
    """'제5조의2 제1항' -> 5002. 정수면 그대로."""
    if isinstance(label, int):
        return label
    m = ART.search(str(label or "").replace(" ", ""))
    return int(m[1]) * 1000 + int(m[2] or 0) if m else None


def make_id(f: dict) -> str:
    p = f["places"][0]
    m = ART.search(p["art"].replace(" ", ""))
    return f"{squash(f['kind'])}:{p['law_id']}:{m[0]}" + (f":{squash(f['term'])}" if f.get("term") else "")


def load(path: Path = LIST) -> list[dict]:
    out = []
    for i, ln in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
        if ln.strip():
            try:
                out.append(json.loads(ln))
            except ValueError:
                raise ValueError(f"{path.name}:{i}: JSON 이 아님")
    return out


def check(items: list[dict]) -> list[str]:
    errs, seen = [], set()
    for i, f in enumerate(items, 1):
        who = f"{i}번째({f.get('id', '?')})"
        miss = [k for k in NEED if not f.get(k)]
        if miss:
            errs.append(f"{who}: 빈 칸: {', '.join(miss)}")
            continue
        if f["id"] in seen:
            errs.append(f"{who}: 발견 ID 가 두 번 있음")
        seen.add(f["id"])
        if f["grade"] not in GRADES:
            errs.append(f"{who}: 등급은 {'/'.join(GRADES)}")
        if f["verdict"] not in VERDICTS:
            errs.append(f"{who}: 대조 결과는 {'/'.join(VERDICTS)}")
        for k in ("checked", "snapshot"):
            try:
                date.fromisoformat(f[k])
            except ValueError:
                errs.append(f"{who}: {k} 는 YYYY-MM-DD")
        bad = [p for p in f["places"] if not (p.get("law") and p.get("law_id") and art_code(p.get("art")))]
        if bad:
            errs.append(f"{who}: 조문에는 law, law_id, art(제N조…)가 있어야 함")
            continue
        if f["id"] != make_id(f):
            errs.append(f"{who}: ID 는 {make_id(f)} 이어야 함")
        if f["verdict"] == "확인" and not all(p.get("quote", "").strip() for p in f["places"]):
            errs.append(f"{who}: '확인' 인데 원문 인용이 비어 있음")
        if f["verdict"] == "거짓" and not (f.get("regression") or f.get("issue")):
            errs.append(f"{who}: '거짓' 은 회귀 시험 번호(regression), 고치기 전이면 이슈 번호(issue)가 있어야 함")
    return errs


def signatures(out: Path) -> set[tuple]:
    """빌드에 있는 발견들의 (종류, 법령 ID 또는 이름, 조 코드, 용어)."""
    import ir_metrics
    sig = set()
    for dirs in ir_metrics.parts(out).values():
        for d in dirs:
            for r in ir_metrics.records(d / "faults.jsonl") or []:
                for law in (str(r.get("law")), squash(r.get("law_name"))):
                    sig.add((squash(r["kind"]), law, r.get("art"), ""))
            for name in FILES:
                for r in ir_metrics.records(d / f"{name}.jsonl") or []:
                    sides = r.get("variants") or [r.get("a") or {}, r.get("b") or {}]
                    for s in sides:
                        for law in {str(s.get("law")), squash(s.get("law")), squash(s.get("law_name"))}:
                            sig.add((squash(r["kind"]), law, art_code(s.get("art")), squash(r.get("term"))))
    return sig


def in_build(items: list[dict], out: Path) -> dict[str, bool]:
    """{발견 ID: 이 빌드에 있는가}. 충돌·정의 불일치는 적어 둔 조문이 모두 나와야 있는 것으로 본다."""
    sig, res = signatures(out), {}
    for f in items:
        def hit(p):
            return any((squash(f["kind"]), law, art_code(p["art"]), squash(f.get("term"))) in sig
                       for law in (p["law_id"], squash(p["law"])))
        # 인용 결함은 첫 조문이 인용한 쪽이고, 나머지는 인용된 쪽이라 빌드 기록의 자리가 아니다
        need = f["places"] if re.search("[가-힣]", f["kind"]) else f["places"][:1]
        res[f["id"]] = all(hit(p) for p in need)
    return res


def verify(items: list[dict], snap: Path) -> list[str]:
    """인용이 그 법령의 원문 XML 에 없는 자리."""
    want = {p["law_id"] for f in items for p in f["places"]}
    files = {}
    for cat in sorted(snap.glob("*/catalog.jsonl")):
        for ln in cat.read_text(encoding="utf-8").splitlines():
            r = json.loads(ln) if ln.strip() else {}
            if str(r.get("law_id")) in want:
                files.setdefault(str(r["law_id"]), []).append(cat.parent / "body" / f"{r['serial']}.xml")
    texts = {k: [squash("".join(ET.parse(p).getroot().itertext())) for p in v if p.is_file()] for k, v in files.items()}
    bad = []
    for f in items:
        for p in f["places"]:
            q = squash(p.get("quote"))
            if q and not any(q in t for t in texts.get(p["law_id"], [])):
                bad.append(f"{f['id']}: {p['law']} {p['art']} 의 인용이 원문에 없음")
    return bad


def main(argv=None) -> int:
    ap = argparse.ArgumentParser(description="원문 대조가 끝난 발견 목록 (#286)")
    ap.add_argument("cmd", choices=("check", "verify", "status"))
    ap.add_argument("out", nargs="?", type=Path)
    ap.add_argument("--file", type=Path, default=LIST)
    ap.add_argument("--snap", type=Path)
    a = ap.parse_args(argv)
    items = load(a.file)
    errs = check(items)
    if not errs and a.cmd == "verify":
        if not a.snap:
            ap.error("verify 에는 --snap 이 필요함")
        errs = verify(items, a.snap)
    if errs:
        print("\n".join(errs), file=sys.stderr)
        return 1
    if a.cmd == "status":
        if not a.out:
            ap.error("status 에는 빌드 출력 폴더가 필요함")
        for k, v in in_build(items, a.out).items():
            print("있음  " if v else "없음  ", k)
    else:
        print(f"발견 {len(items)}건, {'원문 인용 확인' if a.cmd == 'verify' else '형식 검사'} 통과")
    return 0


if __name__ == "__main__":
    sys.path.insert(0, str(Path(__file__).resolve().parent))
    sys.exit(main())

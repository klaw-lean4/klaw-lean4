"""전체 코퍼스 빌드 출력의 요약. corpus-build 워크플로가 쓴다 (#256).

실행:
    python3 -I scripts/corpus_summary.py OUT                 # 단계별 시간과 건수를 마크다운으로
    python3 -I scripts/corpus_summary.py OUT --export DIR    # 요약 JSON 만 DIR 로 복사. 절대 경로는 이름만 남긴다
자치법규는 조각(ordin/pNN, #247)이면 조각을 합쳐 적는다. 법령 수는 문맥을 포함하므로 더하지 않는다.
"""
import argparse, json, re
from collections import Counter
from pathlib import Path

DOCS = ("detc", "prec", "expc", "decc", "trty", "licbyl")  # 법령 아닌 원문의 유형별 빌드 (#258). ksem/kdocs.py KINDS
_ABS = re.compile(r"/[^\s,\"']+")


def load(p):
    return json.loads(Path(p).read_text(encoding="utf-8"))


def summaries(out, part):
    """part(law, ordin)의 summary.json 들. 나눈 빌드면 조각마다 하나."""
    top = Path(out) / part / "summary.json"
    return [top] if top.is_file() else sorted((Path(out) / part).glob("p[0-9][0-9]/summary.json"))


def scrub(x):
    """문자열 속 절대 경로를 마지막 이름만 남긴다. 공개 기록에 서버 경로가 남지 않게."""
    if isinstance(x, dict):
        return {k: scrub(v) for k, v in x.items()}
    if isinstance(x, list):
        return [scrub(v) for v in x]
    if isinstance(x, str):
        return _ABS.sub(lambda m: m.group().rstrip("/").rsplit("/", 1)[-1], x)
    return x


def report(out):
    lines = []
    st = Path(out) / "build_status.json"
    if st.is_file():
        s = load(st)
        lines.append(f"- 결과: {scrub(s.get('result', '?'))}")
        if s.get("driver"):
            db = s.get("driver_build") or {}
            extra_drv = f" (build {db['git_commit'][:12]})" if isinstance(db.get("git_commit"), str) else ""
            lines.append(f"- 구동기: {s['driver']}{extra_drv}")
        for x in s.get("steps", []):
            lines.append(f"  - {x['name']}: {x['seconds'] / 60:.0f}분" + (f", 종료 코드 {x['rc']}" if x["rc"] else ""))
    shards = len(s.get("ordin_shards", [])) if st.is_file() else 0
    for part in ("law", "ordin", *DOCS):
        rows = [load(f) for f in summaries(out, part)]
        if not rows and part in DOCS:
            continue                     # 유형별 빌드를 끈 실행이나 예전 산출물
        if not rows:
            lines.append(f"- {part}: 결과 없음")
            continue
        faults = Counter()
        for r in rows:
            faults.update(r["faults"])
        note = ""
        if part == "ordin" and shards:
            note = f" (조각 {len(rows)}/{shards}개" + (", 일부만" if len(rows) < shards else "") + ", 법령 수는 문맥 포함)"
        lines.append(f"- {part}{note}: 법령 {rows[0]['laws']}, 인용 {sum(r['refs'] for r in rows)}, 진단 "
                     + ", ".join(f"{k} {v}" for k, v in sorted(faults.items())))
    return "\n".join(lines)


def export(out, dest):
    out, dest = Path(out), Path(dest)
    for f in [out / "build_status.json", *(f for part in ("law", "ordin", *DOCS) for f in summaries(out, part))]:
        if f.is_file():
            t = dest / f.relative_to(out)
            t.parent.mkdir(parents=True, exist_ok=True)
            t.write_text(json.dumps(scrub(load(f)), ensure_ascii=False, indent=1), encoding="utf-8")


def main(argv=None):
    ap = argparse.ArgumentParser(description="전체 코퍼스 빌드 요약 (#256)")
    ap.add_argument("out")
    ap.add_argument("--export", default="")
    a = ap.parse_args(argv)
    if a.export:
        export(a.out, a.export)
    else:
        print(report(a.out))


if __name__ == "__main__":
    main()

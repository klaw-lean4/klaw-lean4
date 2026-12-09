"""합친 컴파일러 리포트.

맥북 프런트엔드·링커(compiler/build.py, backend.py)와 문장층·검사기(ksem/klawc.py)는 같은 원문을 서로 다른
방식으로 읽는다. 두 구현을 N-버전 프로그래밍처럼 다룬다:
  * 인용 진단: 두 링커가 모두 '없는 조문'이라고 한 것 = 일치(A, 높은 신뢰), 한쪽만 = 불일치(사람 대신 규칙 개선 대상)
  * 골격·링크 커버리지는 실데이터로 다듬어진 맥북 프런트엔드 수치를 쓴다
  * 문장 안쪽 의미·모순·수량·정의·법률유보·Lean 증명은 ksem 결과를 쓴다

사용: python3 merge_report.py --fe build_fe --sem build_sem --out REPORT.md
"""
import argparse, collections, json, os, re
try:
    import orjson as _orjson
    _loads = _orjson.loads
except ImportError:
    _loads = json.loads


def jl(p):
    if not os.path.exists(p):
        return []
    out = []
    with open(p, "rb") as fh:
        for line in fh:
            line = line.strip()
            if line:
                try:
                    out.append(_loads(line))
                except Exception:
                    pass
    return out


def num(s):
    """'15-2' / '15의2' → (15, 2)"""
    if s is None or s == "":
        return None
    m = re.match(r"(\d+)(?:[-의](\d+))?", str(s))
    return (int(m.group(1)), int(m.group(2) or 0)) if m else None


def fe_key(d):
    t = d.get("target") or {}
    src = d["at"].split(":")[0]
    a, p, i = num(t.get("조")), t.get("항"), num(t.get("호"))
    return (src, d.get("target_law"), a, int(p) if p not in (None, "", "0") and str(p).isdigit() else None, i)


def sem_key(f):
    a = divmod(f["dst_art"], 1000) if f.get("dst_art") else None
    i = divmod(f["dst_item"], 1000) if f.get("dst_item") else None
    return (f["law"], f.get("dst"), a, f.get("dst_para") or None, i)


LINK_KINDS = {"danglingArticle", "danglingPara", "danglingItem", "deletedArticle", "deletedPara"}


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--fe", required=True)
    ap.add_argument("--sem", required=True)
    ap.add_argument("--out", required=True)
    ap.add_argument("--lean-log", default="")
    a = ap.parse_args()
    L = []
    w = L.append

    fe_cov = open(os.path.join(a.fe, "coverage.md"), encoding="utf-8").read() if os.path.exists(os.path.join(a.fe, "coverage.md")) else ""
    fe_back = open(os.path.join(a.fe, "backend.md"), encoding="utf-8").read() if os.path.exists(os.path.join(a.fe, "backend.md")) else ""
    diags = jl(os.path.join(a.fe, "diagnostics.jsonl"))
    summ = json.load(open(os.path.join(a.sem, "summary.json"), encoding="utf-8"))
    cov = json.load(open(os.path.join(a.sem, "coverage.json"), encoding="utf-8")) if os.path.exists(os.path.join(a.sem, "coverage.json")) else {}
    faults = jl(os.path.join(a.sem, "faults.jsonl"))
    conf = jl(os.path.join(a.sem, "conflicts.jsonl"))
    resolved = jl(os.path.join(a.sem, "resolved.jsonl"))
    qc = jl(os.path.join(a.sem, "quantity_conflicts.jsonl"))
    dc = jl(os.path.join(a.sem, "definition_conflicts.jsonl"))
    ty = jl(os.path.join(a.sem, "typing.jsonl"))

    w("# 한국 법령 컴파일러 — 합친 실행 리포트\n")
    w(f"- 법령 {summ.get('laws', 0):,}건 (같은 스냅샷을 두 구현이 각각 읽음)\n")

    # 1. 프런트엔드
    w("## 1. 프런트엔드·링커 (맥북 컴파일러)\n")
    m = re.search(r"\*\*전체 ([\d,]+)/([\d,]+) = ([\d.]+)%\*\*", fe_cov)
    if m:
        w(f"- 골격 파싱: {m.group(1)}/{m.group(2)} 단위 = **{m.group(3)}%**")
    m = re.search(r"의미 커버리지\(본문 문장\): \*\*([\d.]+)%\*\*", fe_cov)
    if m:
        w(f"- 양상 판정(문장 끝 어미 기준): **{m.group(1)}%**")
    m = re.search(r"조문 참조 ([\d,]+)개: OK ([\d,]+) \(([\d.]+)%\)", fe_cov)
    if m:
        w(f"- 조문 참조 {m.group(1)}개 중 해석 OK {m.group(2)} ({m.group(3)}%)")
    w(f"- 진단: " + ", ".join(f"{k} {v:,}" for k, v in collections.Counter(d["code"] for d in diags).most_common()) + "\n")

    # 2. 두 링커 교차 검증
    w("## 2. 인용 오류: 두 링커 교차 검증\n")
    fe_link = {fe_key(d): d for d in diags if d["code"] in ("LINK_DANGLING", "LINK_DELETED")}
    sem_link = {sem_key(f): f for f in faults if f.get("kind") in LINK_KINDS}
    both = set(fe_link) & set(sem_link)
    w(f"| 구분 | 건수 |\n|---|---:|")
    w(f"| 두 링커 모두 지적 (A, 일치) | {len(both):,} |")
    w(f"| 맥북 링커만 | {len(set(fe_link) - set(sem_link)):,} |")
    w(f"| ksem 링커만 | {len(set(sem_link) - set(fe_link)):,} |\n")
    w("한쪽만 지적한 건은 어느 링커의 규칙이 틀렸는지 표본으로 가려 규칙을 고친다. 사람이 판정하지 않고, 불일치 자체를 회귀 테스트로 만든다.\n")
    if both:
        w("일치 예시:\n")
        for k in sorted(both, key=str)[:15]:
            f = sem_link[k]
            w(f"- 「{f.get('law_name','')}」 {f.get('quote','')[:60]} → {f.get('msg','')}")
        w("")

    # 2b~2d. 나머지 세 가지 교차 검증: 법령별 조문 수, 위임 미이행 후보, 정의어 충돌 후보
    units = jl(os.path.join(a.fe, "units.jsonl"))
    fe_arts = collections.Counter(u["law"] for u in units if u.get("level") == "조")
    sem_arts = summ.get("law_articles") or {}
    both_laws = set(fe_arts) & set(sem_arts)
    diff_laws = sorted(k for k in both_laws if fe_arts[k] != sem_arts[k])
    w("## 2b. 법령별 조문 수 대조\n")
    w("| 구분 | 건수 |\n|---|---:|")
    w(f"| 두 구현이 모두 읽은 법령 | {len(both_laws):,} |")
    w(f"| 조문 수가 같음 | {len(both_laws) - len(diff_laws):,} |")
    w(f"| 조문 수가 다름 | {len(diff_laws):,} |\n")
    for k in diff_laws[:10]:
        w(f"- 법령 {k}: 맥북 {fe_arts[k]}개, ksem {sem_arts[k]}개")
    if diff_laws:
        w("")

    fe_deleg = {(d["at"].split(":")[0], num(d["at"].split(":")[1] if ":" in d["at"] else None)) for d in diags if d["code"] == "DELEG_UNIMPLEMENTED"}
    sem_deleg = {(f["law"], divmod(f["art"], 1000)) for f in faults if f.get("kind") == "delegationUnreceived"}
    w("## 2c. 위임 미이행 후보 대조\n")
    w("| 구분 | 건수 |\n|---|---:|")
    w(f"| 두 구현 모두 지적 | {len(fe_deleg & sem_deleg):,} |")
    w(f"| 맥북만 | {len(fe_deleg - sem_deleg):,} |")
    w(f"| ksem만 | {len(sem_deleg - fe_deleg):,} |\n")

    fe_terms = {re.sub(r"\s+", "", d.get("term", "")) for d in diags if d["code"] == "DEF_CONFLICT"}
    sem_terms = {re.sub(r"\s+", "", d.get("term", "")) for d in dc}
    w("## 2d. 정의어 충돌 후보 대조\n")
    w("| 구분 | 건수 |\n|---|---:|")
    w(f"| 두 구현 모두 지적 | {len(fe_terms & sem_terms):,} |")
    w(f"| 맥북만 | {len(fe_terms - sem_terms):,} |")
    w(f"| ksem만 | {len(sem_terms - fe_terms):,} |\n")

    # 3. 문장층
    w("## 3. 문장 안쪽 의미 (ksem 문법 파서)\n")
    if cov:
        w(f"- 문법 버전 {cov.get('grammar_version','')}: 단위 {cov.get('units',0):,}개 중 {cov.get('parsed',0):,}개 파싱 = **{100*cov.get('coverage',0):.2f}%**")
        for k, v in (cov.get("by_unit") or {}).items():
            w(f"  - {k}: {v['ok']:,} / {v['ok']+v['fail']:,} ({100*v['rate']:.2f}%)")
        bl = cov.get("by_level") or {}
        if bl:
            w("- 위계별: " + ", ".join(f"L{k} {100*v['rate']:.1f}%" for k, v in sorted(bl.items())))
        fr = cov.get("fail_reason") or {}
        if fr:
            w("- 형식화 실패 원인: " + ", ".join(f"{k} {v:,}" for k, v in sorted(fr.items(), key=lambda kv: -kv[1])))
        w(f"- 둘 이상으로 읽히는 문장(모호성 매개변수로 보존): {cov.get('ambiguous', 0):,}")
        bm = cov.get("by_mod") or {}
        if bm:
            w("- 규범 종류: " + ", ".join(f"{k} {v:,}" for k, v in list(bm.items())[:14]))
    w("")

    # 4. 모순·충돌
    w("## 4. 규범 충돌·모순\n")
    g = collections.Counter((c.get("grade"), c.get("kind"), c.get("scope")) for c in conf)
    w("| 등급 | 종류 | 범위 | 건수 |\n|---|---|---|---:|")
    for (gr, k, s), n in g.most_common():
        w(f"| {gr} | {k} | {s} | {n:,} |")
    w(f"\n- 일관성 증명서로 해소된 쌍: {len(resolved):,}")
    w(f"- 수량 충돌(같은 대상의 기간·금액·인원이 다름): {len(qc):,}")
    w(f"- 정의어 충돌: {len(dc):,}")
    w(f"- 법률유보 후보(위임 근거 없이 하위법이 의무·금지 부과): {len(ty):,}")
    fb = re.search(r"## 판정.*?(?=\n총|\Z)", fe_back, re.S)
    if fb:
        w("\n맥북 z3 백엔드(문장 전체를 원자로 본 거친 검사):\n")
        w(fb.group(0).replace("## 판정", "").strip())
    w("")
    for c in conf[:10]:
        A, B = c.get("a", {}), c.get("b", {})
        w(f"- [{c.get('grade')}] {c.get('kind')}: 「{A.get('law')}」 {A.get('art')} ↔ 「{B.get('law')}」 {B.get('art')} — {A.get('text','')[:50]} / {B.get('text','')[:50]}")
    w("")

    # 5. 그 밖의 진단
    w("## 5. ksem 구조 진단 전체\n")
    for k, v in sorted((summ.get("faults") or {}).items()):
        w(f"- {k}: {v:,}")
    if a.lean_log and os.path.exists(a.lean_log):
        w("\n## 6. Lean 빌드\n\n```\n" + open(a.lean_log, encoding="utf-8").read()[-3000:] + "\n```")
    open(a.out, "w", encoding="utf-8").write("\n".join(L) + "\n")
    print("\n".join(L[:60]))


if __name__ == "__main__":
    main()

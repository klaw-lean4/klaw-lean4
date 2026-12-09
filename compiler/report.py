"""5단계 — 층별 커버리지와 진단 요약 (Markdown)."""
import collections


def pct(a, b):
    return f"{(100.0 * a / b):.2f}%" if b else "-"


def coverage(laws, units, irs, diags, st, timing=(0, 0)):
    L = []
    w = L.append
    kinds = collections.Counter(l["법종"] for l in laws.values())
    w("# 컴파일러 커버리지 리포트\n")
    w(f"- 법령 {len(laws):,}건 ({', '.join(f'{k} {v}' for k, v in kinds.most_common(6))} 등)")
    w(f"- 소스 단위 {len(units):,}개 (조/항/호/목)")
    w(f"- 시간: 파싱 {timing[0]:.1f}s, 링크 {timing[1]:.1f}s\n")

    # L1/L2: 렉싱·파싱
    by_level = collections.defaultdict(collections.Counter)
    fails = collections.Counter()
    fail_ex = collections.defaultdict(list)
    for r in irs:
        by_level[r["level"]][r["status"]] += 1
        if r["status"] == "fail":
            fails[r["code"]] += 1
            if len(fail_ex[r["code"]]) < 5:
                fail_ex[r["code"]].append((r["id"], r.get("detail", ""), r.get("text", "")[:110]))
    tot = sum(c["ok"] + c["fail"] for c in by_level.values())
    ok = sum(c["ok"] for c in by_level.values())
    w("## 1. 골격 파싱 커버리지 (렉싱 + 문장 골격 → IR)\n")
    w(f"**전체 {ok:,}/{tot:,} = {pct(ok, tot)}** (삭제 조문 포함, 머리글만 있는 조 제외)\n")
    w("| 층 | 성공 | 실패 | 성공률 |\n|---|---:|---:|---:|")
    for lv in ("조", "항", "호", "목"):
        c = by_level.get(lv, collections.Counter())
        w(f"| {lv} | {c['ok']:,} | {c['fail']:,} | {pct(c['ok'], c['ok'] + c['fail'])} |")
    w("")
    if fails:
        w("### 실패 유형\n")
        w("| 코드 | 건수 | 예시 |\n|---|---:|---|")
        for k, v in fails.most_common():
            ex = "; ".join(f"`{d or t}`" for _, d, t in fail_ex[k][:2])
            w(f"| {k} | {v:,} | {ex} |")
        w("")

    # 양상 분포 (의미 층)
    mods = collections.Counter()
    sent_n = 0
    prov = 0
    for r in irs:
        if r["status"] != "ok" or r.get("kind") not in ("CLAUSE",):
            continue
        for s in r["sentences"]:
            sent_n += 1
            mods[s["main"]["modality"] or "ITEM"] += 1
            for p in s["provisos"]:
                prov += 1
                mods["단서:" + (p["modality"] or "?")] += 1
    w("## 2. 양상(규범 종류) 분포 — 의미 층\n")
    w("양상 = 문장 끝 어미(닫힌 집합, parser.MODALITY) + 서술형 동사 부류(lexicon.py)로 정한 규범 종류. "
      "DECL은 어느 의미 규칙에도 걸리지 않은 서술형 문장이다. **의미 커버리지 = 1 − DECL 비율.** "
      "(분류의 정밀도는 아직 측정 전: 판례·해석례 회귀 테스트로 검증할 대상)\n")
    w("| 양상 | 문장 수 | 비율 |\n|---|---:|---:|")
    main_total = sum(v for k, v in mods.items() if not k.startswith("단서:"))
    for k, v in mods.most_common():
        if not k.startswith("단서:"):
            w(f"| {k} | {v:,} | {pct(v, main_total)} |")
    decl = mods.get("DECL", 0)
    w(f"\n- 의미 커버리지(본문 문장): **{pct(main_total - decl, main_total)}**")
    w(f"- 단서 {prov:,}개: " + ", ".join(f"{k[3:]} {v:,}" for k, v in mods.most_common() if k.startswith("단서:")))
    w("")

    # L3: 링크
    rr = st.ref_results
    refs = sum(v for k, v in rr.items() if not k.startswith(("LAW_", "FORM_")))
    w("## 3. 이름 해석·링크 커버리지\n")
    w(f"- 조문 참조 {refs:,}개: " + ", ".join(f"{k} {v:,} ({pct(v, refs)})" for k, v in rr.most_common() if not k.startswith(("LAW_", "FORM_"))))
    forms = {k: v for k, v in rr.items() if k.startswith("FORM_")}
    if forms:
        w("- 별표·서식 참조: " + ", ".join(f"{k[5:]} {v:,}" for k, v in sorted(forms.items())) +
          " (SKIP = 대상 법령의 별표 목록이 비었거나 형식 미인식)")
    lawrefs = rr.get("LAW_OK", 0) + rr.get("LAW_PENDING", 0)
    w(f"- 「법령명」 참조 {lawrefs:,}개: 스냅샷 안에서 찾음 {rr.get('LAW_OK', 0):,} ({pct(rr.get('LAW_OK', 0), lawrefs)}), "
      f"아직 없음 {rr.get('LAW_PENDING', 0):,} — 수집이 끝나면 '없음'은 폐지·오기 후보가 된다")
    special = rr.get("ANNEX", 0) + rr.get("ADDENDA", 0) + rr.get("ADDENDA_OK", 0) + rr.get("ADDENDA_OTHER", 0)
    resolvable = refs - rr.get("PENDING", 0) - special
    decided = rr.get("OK", 0) + rr.get("OK_AMBIG", 0) + rr.get("DANGLING", 0) + rr.get("DELETED", 0)
    w("- OK_AMBIG = 법령 범위가 모호한 참조를 '해석되는 읽기'로 확정한 것 (GLR식 모호성 해소, 따로 집계)")
    w(f"- **스냅샷 안 본칙 참조 중 판정 완료(OK+OK_AMBIG+DANGLING+DELETED): {pct(decided, resolvable)}** "
      f"(별표·부칙 참조 {special:,}개는 조회하지 않으므로 분모·분자 모두 제외)")
    w(f"- 판정된 참조 중 대상이 실제로 존재(OK+OK_AMBIG): {pct(rr.get('OK', 0) + rr.get('OK_AMBIG', 0), decided)}")
    s = st.stats
    w(f"- 위임(법률→대통령령/부령) {s['위임']:,}건: 구현 확인 {s['위임_구현확인']:,}, 구현 조항 못 찾음 {s['위임_구현없음']:,}, "
      f"대상 시행령·규칙 미수집 {s['위임_대상법령_미수집']:,}")
    w(f"- '…에도 불구하고' 특별규정 간선 {len(st.override_edges):,}개")
    w("")

    # 진단
    dc = collections.Counter(d["code"] for d in diags)
    w("## 4. 진단(컴파일 에러/경고) 요약\n")
    w("| 코드 | 의미 | 건수 |\n|---|---|---:|")
    desc = {"LINK_DANGLING": "존재하지 않는 조·항·호를 가리킴", "LINK_DELETED": "삭제된 조문을 가리킴",
            "DELEG_UNIMPLEMENTED": "위임했는데 하위법령에 그 조를 가리키는 조항이 없음",
            "DEF_CONFLICT": "같은 법 안에서 같은 용어를 다르게 정의",
            "LINK_ANNEX_MISSING": "없는 별표·서식 번호를 가리킴",
            "HIER_NO_DELEGATION": "하위법령이 위임 근거 표시 없이 국민에게 의무·금지를 부과(법률유보 위반 후보)"}
    for k, v in dc.most_common():
        w(f"| {k} | {desc.get(k, '')} | {v:,} |")
    w("\n진단은 '후보'다. 링커 규칙의 오탐을 먼저 걸러야 하며, 예시는 diagnostics.jsonl 에 있다.")
    return "\n".join(L) + "\n"

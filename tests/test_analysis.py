"""ksem/analysis.py 기법별 시험. 실행: python3 -I tests/test_analysis.py"""
import os, sys
sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "ksem"))
import analysis as an, ksem

# FIRST/FOLLOW, nullable, 쓸모없는 기호
g = [("S", ("A", "b")), ("A", ()), ("A", ("a", "A")), ("U", ("U", "x")), ("D", ("a",))]
r = an.grammar_lint(g, {"a", "b", "x"}, ["S"])
assert r["nullable"] == {"A"} and r["first"]["S"] == {"a", "b"} and r["follow"]["A"] == {"b"}
assert r["unproductive"] == ["U"] and r["unreachable"] == ["D", "U"] and r["undefined"] == []
# 실제 문장 문법: 생산 불가·미정의 기호 없음 (도달 불가는 시작 기호 S, ITEM 기준)
terms = {s for _, rhs, _ in ksem.GRAMMAR for s in rhs if s not in ksem.NONTERM}
real = an.grammar_lint(ksem.GRAMMAR, terms, ["S", "ITEM"])
assert real["unproductive"] == [] and real["undefined"] == [] and real["unreachable"] == [], real

# 정규 정의 겹침: 최장 일치가 '제3조의2' 를 '조의가지' 로 자른다
ov = an.lexer_overlaps([("조", r"제\d+조"), ("조의가지", r"제\d+조의\d+")], ["제3조의2"])
assert ov == [("제3조의2", 0, "조의가지", "조")]

# SCC (역위상 순서), 위상 정렬과 순환
comps = an.sccs({1: [2], 2: [3], 3: [1, 4], 4: []})
assert [sorted(c) for c in comps] == [[4], [1, 2, 3]]
assert an.topo_order({"a": ["b"], "b": ["c"]}) == (["a", "b", "c"], [])
assert an.topo_order({"a": ["b"], "b": ["a"], "c": []})[0] is None
# 깊은 사슬에서도 재귀 한계에 안 걸린다
assert len(an.sccs({i: [i + 1] for i in range(50000)})) == 50001

# 지배자: 법률 L → 시행령 D1, D2 → 규칙 R. R 로 가는 모든 길은 L 을 지난다
idom = an.dominators({"L": ["D1", "D2"], "D1": ["R"], "D2": ["R"]}, "L")
assert idom["R"] == "L" and an.dominated_by(idom, "R") == ["R", "L"]

# 기억 집합: c 가 바뀌면 c 를 인용한 b, b 를 인용한 a 까지 다시 검사
dirty = an.remembered_set([("a", "b"), ("b", "c"), ("x", "y")])
assert dirty({"c"}) == {"a", "b", "c"}

# union-find, hash-consing
uf = an.UnionFind(); uf.union("같은 법", "국토계획법"); uf.union("국토계획법", "국토의 계획 및 이용에 관한 법률")
assert uf.same("같은 법", "국토의 계획 및 이용에 관한 법률") and not uf.same("같은 법", "민법")
it = an.Interner(); A, B, C = it.atom("A"), it.atom("B"), it.atom("C")
assert it.op("및", A, B) == it.op("및", B, A)
assert it.op("또는", it.op("및", A, B), C) != it.op("및", A, it.op("또는", B, C))

# 도달 정의: n1 이 '사업자' 정의, n2 와 n3 가 갈래에서 각각 다시 정의 → n4 에 둘이 도달 = 정의 충돌
nodes = ["n0", "n1", "n2", "n3", "n4"]
edges = [("n0", "n1"), ("n1", "n2"), ("n1", "n3"), ("n2", "n4"), ("n3", "n4")]
IN = an.reaching_definitions(nodes, edges, {"n2": {("d2", "사업자")}, "n3": {("d3", "사업자")}}, "n0")
assert IN["n4"] == {("d2", "사업자"), ("d3", "사업자")} and IN["n1"] == {("?", "사업자")}

# 활성 변수: n1 이 위임 X 를 만들고 아무도 안 쓰면 OUT[n1] 에 X 가 없다
live = an.live_names(["n1", "n2"], [("n1", "n2")], {"n2": {"Y"}}, {"n1": {"X", "Y"}})
assert "X" not in live["n1"] and "Y" in live["n1"]

# 상수 전파 격자
assert an.const_meet(an.UNDEF, 5) == 5 and an.const_meet(5, 5) == 5 and an.const_meet(5, 6) == an.NAC

# Datalog: 이행 폐쇄 + 계층화 부정, 계층화 위반 거부
db = an.datalog({"cite": {("a", "b"), ("b", "c")}, "law": {("a",), ("b",), ("c",), ("d",)}},
                [(("reach", ("X", "Y")), [("cite", ("X", "Y"))]),
                 (("reach", ("X", "Z")), [("reach", ("X", "Y")), ("cite", ("Y", "Z"))]),
                 (("isolated", ("X",)), [("law", ("X",)), ("not", "cited", ("X",)), ("not", "citing", ("X",))]),
                 (("cited", ("Y",)), [("cite", ("X", "Y"))]),
                 (("citing", ("X",)), [("cite", ("X", "Y"))])])
assert db["reach"] == {("a", "b"), ("b", "c"), ("a", "c")} and db["isolated"] == {("d",)}
for bad in ([(("p", ("X",)), [("q", ("X",)), ("not", "p", ("X",))])],      # 부정 순환
            [(("p", ("X", "Y")), [("q", ("X",))])]):                        # 안전하지 않음
    try:
        an.datalog({"q": {("a",)}}, bad); assert False
    except ValueError:
        pass

# Fourier–Motzkin + Farkas: x ≤ 3, y ≤ x - 5 (y - x ≤ -5), y ≥ 0 (-y ≤ 0) → 해 없음
cons = [([1, 0], 3), ([-1, 1], -5), ([0, -1], 0)]
lam = an.fourier_motzkin(cons, 2)
assert lam and an.farkas_ok(cons, lam), lam
assert an.fourier_motzkin([([1, 0], 3), ([-1, 0], 0)], 2) is None
# 차이 제약 음의 순환: 통지(t1)는 시행(t0) 10일 전까지, 시행은 통지 뒤 5일 이내 → 모순
edges = [(0, 1, -10), (1, 0, 5)]  # t1 - t0 ≤ -10, t0 - t1 ≤ 5
cyc = an.negative_cycle(2, edges)
assert sorted(cyc) == [0, 1]
lin = an.diff_to_lin(2, edges)
assert an.farkas_ok(lin, [1 if k in cyc else 0 for k in range(len(edges))])
assert an.negative_cycle(2, [(0, 1, 10), (1, 0, -5)]) is None
assert "check_sound" in an.lean_farkas("t", cons, lam)

# 조문 번호 사전식 순서와 범위
assert an.art_key("제3조의2") > an.art_key("제3조") and an.art_key("제10조") > an.art_key("제9조의9")
assert an.art_range("제2조", "제4조", ["제1조", "제2조", "제3조", "제3조의2", "제4조", "제5조"]) == \
    ["제2조", "제3조", "제3조의2", "제4조"]
print("analysis ok")

# 명사구 층 (Kiwi 가 있을 때만)
try:
    import knp
    knp.kiwi()
except Exception as e:  # Kiwi 미설치 환경에서는 건너뛴다
    print("knp skipped:", e)
else:
    r = knp.analyze("사업자 및 근로자의 대표자")
    assert sorted(map(tuple, r["heads"])) == [("대표자",), ("사업자", "대표자")], r["heads"]   # 범위 모호성: 두 읽기
    assert knp.analyze("국토교통부장관, 시·도지사 또는 시장·군수")["heads"] == [["국토교통부장관", "시·도지사", "시장·군수"]]
    assert knp.analyze("⟦R12⟧에 따른 자")["heads"] == [["자"]]
    assert knp.analyze("그 사실")["heads"] == [["사실"]]                 # 문맥 없는 조각의 품사 보정
    assert knp.analyze("허가를 받지 아니하고 영업을 한 자")["heads"] == [["자"]]
    rc = knp.analyze("건축허가를 받은 자의 대리인")
    assert all(h == ["대리인"] for h in rc["heads"]) and len(rc["readings"]) == 2   # '의' 부착 두 갈래
    assert not knp.analyze("변경하였")["ok"]
    print("knp ok")

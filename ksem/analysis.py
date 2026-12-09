"""컴파일러 분석 기법 모음. docs/RIGOR.md 11절 표의 기법을 실제 코드로 옮긴 것.

각 함수의 첫 줄에 기법 이름을 적는다. 법령 자료에 묶이지 않은 일반 알고리즘이라
tests/test_analysis.py 에서 작은 입력으로 따로 시험한다. 파이프라인 연결 여부는
RIGOR.md 표의 '상태' 열에 적는다.
"""
from collections import defaultdict, deque
from fractions import Fraction
from math import lcm
import re


# ---------------------------------------------------------------- 문법 린트
def grammar_lint(grammar, terminals, starts):
    """FIRST/FOLLOW, nullable, 쓸모없는 기호 제거.

    grammar: [(lhs, rhs 튜플, ...)]. 반환 dict: nullable, first, follow,
    unproductive(어떤 단말 열도 못 만드는 비단말), unreachable(시작 기호에서 못 가는 비단말),
    undefined(규칙도 없고 단말도 아닌 기호)."""
    rules = [(g[0], tuple(g[1])) for g in grammar]
    nts = {l for l, _ in rules}
    undefined = sorted({s for _, r in rules for s in r if s not in nts and s not in terminals})
    nullable, changed = set(), True
    while changed:
        changed = False
        for l, r in rules:
            if l not in nullable and all(s in nullable for s in r):
                nullable.add(l); changed = True
    productive, changed = set(), True
    while changed:
        changed = False
        for l, r in rules:
            if l not in productive and all(s in terminals or s in productive for s in r):
                productive.add(l); changed = True
    reach, todo = set(starts), list(starts)
    while todo:
        x = todo.pop()
        for l, r in rules:
            if l == x:
                for s in r:
                    if s in nts and s not in reach:
                        reach.add(s); todo.append(s)
    first = {a: set() for a in nts}
    changed = True
    while changed:
        changed = False
        for l, r in rules:
            for s in r:
                add = {s} if s in terminals else first.get(s, set())
                if not add <= first[l]:
                    first[l] |= add; changed = True
                if s not in nullable:
                    break
    follow = {a: set() for a in nts}
    for s in starts:
        follow[s].add("$")
    changed = True
    while changed:
        changed = False
        for l, r in rules:
            for i, s in enumerate(r):
                if s not in nts:
                    continue
                add, rest_nullable = set(), True
                for t in r[i + 1:]:
                    add |= {t} if t in terminals else first.get(t, set())
                    if t not in nullable:
                        rest_nullable = False; break
                if rest_nullable:
                    add |= follow[l]
                if not add <= follow[s]:
                    follow[s] |= add; changed = True
    return {"nullable": nullable, "first": first, "follow": follow,
            "unproductive": sorted(nts - productive), "unreachable": sorted(nts - reach),
            "undefined": undefined}


def lexer_overlaps(patterns, samples):
    """정규 정의의 겹침 검사 (최장 일치 + 먼저 적힌 규칙 우선).

    patterns: [(이름, 정규식)]. samples 의 각 문자열에서 같은 위치에 두 패턴이 서로 다른
    길이로 맞으면 (위치, 이긴 이름, 진 이름) 을 낸다. 최장 일치가 고른 쪽이 '이긴 이름'이다.
    길이까지 같으면 먼저 적힌 규칙이 이긴다. 이런 겹침은 렉서 표를 고칠 후보다."""
    comp = [(n, re.compile(p)) for n, p in patterns]
    out = []
    for s in samples:
        for i in range(len(s)):
            hits = [(m.end() - i, -k, n) for k, (n, rx) in enumerate(comp)
                    if (m := rx.match(s, i)) and m.end() > i]
            if len(hits) > 1:
                hits.sort(reverse=True)
                win = hits[0][2]
                for _, _, n in hits[1:]:
                    out.append((s, i, win, n))
    return out


# ---------------------------------------------------------------- 그래프
def sccs(g):
    """강연결 요소 (Tarjan, 반복형). 반환 목록은 역위상 순서(싱크 쪽 SCC 먼저)."""
    index, low, on, st, out, n = {}, {}, set(), [], [], 0
    nodes = list(g) + [w for vs in g.values() for w in vs]
    for root in dict.fromkeys(nodes):
        if root in index:
            continue
        work = [(root, iter(g.get(root, ())))]
        index[root] = low[root] = n; n += 1; st.append(root); on.add(root)
        while work:
            v, it = work[-1]
            for w in it:
                if w not in index:
                    index[w] = low[w] = n; n += 1; st.append(w); on.add(w)
                    work.append((w, iter(g.get(w, ())))); break
                if w in on:
                    low[v] = min(low[v], index[w])
            else:
                work.pop()
                if work:
                    low[work[-1][0]] = min(low[work[-1][0]], low[v])
                if low[v] == index[v]:
                    comp = []
                    while True:
                        w = st.pop(); on.discard(w); comp.append(w)
                        if w == v:
                            break
                    out.append(comp)
    return out


def topo_order(g):
    """의존 그래프 + 위상 정렬 (Kahn). 순환이 있으면 (None, 순환에 걸린 노드들)."""
    nodes = set(g) | {w for vs in g.values() for w in vs}
    indeg = {v: 0 for v in nodes}
    for v in g:
        for w in g[v]:
            indeg[w] += 1
    q = deque(sorted(v for v in nodes if indeg[v] == 0))
    out = []
    while q:
        v = q.popleft(); out.append(v)
        for w in sorted(g.get(v, ())):
            indeg[w] -= 1
            if indeg[w] == 0:
                q.append(w)
    if len(out) < len(nodes):
        return None, sorted(nodes - set(out))
    return out, []


def dominators(g, entry):
    """지배자 트리 (반복 자료 흐름 해, Cooper-Harvey-Kennedy). 반환 idom: 노드 → 직접 지배자."""
    order, seen = [], set()
    def dfs(v):
        stack = [(v, iter(g.get(v, ())))]
        seen.add(v)
        while stack:
            u, it = stack[-1]
            for w in it:
                if w not in seen:
                    seen.add(w); stack.append((w, iter(g.get(w, ())))); break
            else:
                stack.pop(); order.append(u)
    dfs(entry)
    rpo = order[::-1]
    num = {v: i for i, v in enumerate(rpo)}
    preds = defaultdict(list)
    for v in rpo:
        for w in g.get(v, ()):
            if w in num:
                preds[w].append(v)
    idom = {entry: entry}
    def meet(a, b):
        while a != b:
            while num[a] > num[b]:
                a = idom[a]
            while num[b] > num[a]:
                b = idom[b]
        return a
    changed = True
    while changed:
        changed = False
        for v in rpo[1:]:
            ps = [p for p in preds[v] if p in idom]
            new = ps[0]
            for p in ps[1:]:
                new = meet(p, new)
            if idom.get(v) != new:
                idom[v] = new; changed = True
    return idom


def dominated_by(idom, v):
    """v 의 지배자 사슬 (v 자신 포함, 입구까지)."""
    out = [v]
    while idom[v] != v:
        v = idom[v]; out.append(v)
    return out


def remembered_set(edges):
    """기억 집합 (역참조 색인). edges: [(인용하는 쪽, 인용되는 쪽)].
    반환 함수 dirty(changed): 바뀐 노드에서 역방향으로 닿는 모든 노드 = 다시 검사할 범위."""
    rev = defaultdict(set)
    for a, b in edges:
        rev[b].add(a)
    def dirty(changed):
        seen, todo = set(changed), list(changed)
        while todo:
            x = todo.pop()
            for y in rev[x]:
                if y not in seen:
                    seen.add(y); todo.append(y)
        return seen
    return dirty


# ---------------------------------------------------------------- 동치·정규화
class UnionFind:
    """단일화용 union-find (경로 압축 + 크기 기준 합치기)."""
    def __init__(self):
        self.p, self.sz = {}, {}
    def find(self, x):
        self.p.setdefault(x, x); self.sz.setdefault(x, 1)
        root = x
        while self.p[root] != root:
            root = self.p[root]
        while self.p[x] != root:
            self.p[x], x = root, self.p[x]
        return root
    def union(self, a, b):
        ra, rb = self.find(a), self.find(b)
        if ra == rb:
            return ra
        if self.sz[ra] < self.sz[rb]:
            ra, rb = rb, ra
        self.p[rb] = ra; self.sz[ra] += self.sz[rb]
        return ra
    def same(self, a, b):
        return self.find(a) == self.find(b)


class Interner:
    """값 번호 매기기 (hash-consing). 교환 연산자(및/또는)의 피연산자는 정렬해 같은 번호를 준다.
    묶음 구조는 그대로 둔다: (A 및 B) 또는 C 와 A 및 (B 또는 C) 는 다른 번호다."""
    COMM = {"및", "또는"}
    def __init__(self):
        self.table, self.nodes = {}, []
    def atom(self, s):
        return self._key(("atom", s))
    def op(self, name, *args):
        if name in self.COMM:
            args = tuple(sorted(set(args)))
        return self._key((name,) + tuple(args))
    def _key(self, k):
        if k not in self.table:
            self.table[k] = len(self.nodes); self.nodes.append(k)
        return self.table[k]


# ---------------------------------------------------------------- 단조 프레임워크
def mfp(nodes, edges, transfer, meet, top, entry_val, entry, forward=True):
    """단조 프레임워크의 최대 고정점 (MFP, 작업 목록). 반격자 meet, 단조 transfer 를 받는다.
    forward=False 면 간선을 뒤집어 역방향 분석(예: 활성 변수)을 한다. 반환 (IN, OUT)."""
    succ, pred = defaultdict(list), defaultdict(list)
    for a, b in edges:
        if forward:
            succ[a].append(b); pred[b].append(a)
        else:
            succ[b].append(a); pred[a].append(b)
    IN = {n: top for n in nodes}
    OUT = {n: top for n in nodes}
    ordered = list(nodes) if forward else list(reversed(list(nodes)))
    work = deque(ordered)
    in_work = set(ordered)
    while work:
        n = work.popleft()
        in_work.discard(n)
        if n == entry:
            new_in = entry_val
        else:
            vals = [OUT[p] for p in pred[n]]
            new_in = top
            for v in vals:
                new_in = meet(new_in, v)
        IN[n] = new_in
        new_out = transfer(n, new_in)
        if new_out != OUT[n]:
            OUT[n] = new_out
            for s in succ[n]:
                if s not in in_work:
                    work.append(s)
                    in_work.add(s)
    return IN, OUT


def reaching_definitions(nodes, edges, gen, entry):
    """도달 정의 (합집합 만남), 입구에 용어마다 가짜 정의 ('?', 용어) 를 둔다.
    gen: 노드 → {(정의 id, 용어)}. 한 노드가 어떤 용어를 정의하면 같은 용어의 다른 정의는 죽는다.
    반환 IN: 노드 → 도달하는 정의 집합. 같은 용어로 둘 이상 도달하면 정의 충돌,
    가짜 정의만 도달하면 정의 없이 쓰인 용어다."""
    terms = {t for n in nodes for _, t in gen.get(n, ())}
    fake = frozenset(("?", t) for t in terms)
    def transfer(n, s):
        g = gen.get(n, set())
        killed = {t for _, t in g}
        return frozenset({d for d in s if d[1] not in killed} | set(g))
    IN, _ = mfp(nodes, edges, transfer, lambda a, b: a | b, frozenset(), fake, entry)
    return IN


def live_names(nodes, edges, use, define):
    """활성 변수 (역방향, 합집합 만남). 반환 OUT: 노드 → 그 뒤에서 아직 쓰일 이름들.
    정의했는데 OUT 에 없으면 아무도 쓰지 않는 정의·위임이다."""
    def transfer(n, s):
        return frozenset((s - define.get(n, set())) | use.get(n, set()))
    # 역방향: transfer 가 OUT→IN 이 된다. mfp 의 IN/OUT 이름이 뒤바뀐다.
    after, before = mfp(nodes, edges, transfer, lambda a, b: a | b, frozenset(), frozenset(),
                        entry=None, forward=False)
    return after


# 상수 전파 격자: UNDEF(미정, top) ⊒ 상수 ⊒ NAC(불명, bottom)
UNDEF, NAC = ("undef",), ("nac",)
def const_meet(a, b):
    """상수 전파 격자의 만남. 미정 ∧ x = x, c ∧ c = c, c ∧ d = 불명."""
    if a == UNDEF:
        return b
    if b == UNDEF:
        return a
    if a == b:
        return a
    return NAC


# ---------------------------------------------------------------- Datalog
def datalog(facts, rules):
    """Datalog: 반순진(semi-naive) 평가 + 계층화 부정.

    facts: {술어: {튜플}}. rules: [(머리, [몸 원자])]; 원자 = (술어, 인자 튜플) 또는
    ('not', 술어, 인자). 대문자로 시작하는 인자는 변수. 안전성(머리·부정의 변수가 긍정 원자에
    나와야 함)과 계층화(부정이 순환 안에 있으면 안 됨)를 어기면 ValueError."""
    isvar = lambda a: isinstance(a, str) and a[:1].isupper()
    for head, body in rules:
        pos_vars = {a for at in body if at[0] != "not" for a in at[1] if isvar(a)}
        need = {a for a in head[1] if isvar(a)} | {a for at in body if at[0] == "not" for a in at[2] if isvar(a)}
        if not need <= pos_vars:
            raise ValueError(f"안전하지 않은 규칙: {head} :- {body}")
    preds = set(facts) | {h[0] for h, _ in rules} | {(at[1] if at[0] == "not" else at[0]) for _, b in rules for at in b}
    g = defaultdict(set)
    neg_edges = set()
    for head, body in rules:
        for at in body:
            p = at[1] if at[0] == "not" else at[0]
            g[p].add(head[0])
            if at[0] == "not":
                neg_edges.add((p, head[0]))
    comp_of = {}
    comps = sccs({p: g.get(p, set()) for p in preds})
    for i, c in enumerate(comps):
        for p in c:
            comp_of[p] = i
    for a, b in neg_edges:
        if comp_of[a] == comp_of[b]:
            raise ValueError(f"계층화되지 않은 부정: {a} → {b}")
    db = defaultdict(set)
    for p, ts in facts.items():
        db[p] |= set(ts)

    def match(body, i, env, delta_idx, delta):
        if i == len(body):
            yield env; return
        at = body[i]
        if at[0] == "not":
            t = tuple(env[a] if isvar(a) else a for a in at[2])
            if t not in db[at[1]]:
                yield from match(body, i + 1, env, delta_idx, delta)
            return
        src = delta[at[0]] if i == delta_idx else db[at[0]]
        for t in list(src):
            e = dict(env); ok = True
            for a, v in zip(at[1], t):
                if isvar(a):
                    if e.setdefault(a, v) != v:
                        ok = False; break
                elif a != v:
                    ok = False; break
            if ok and len(at[1]) == len(t):
                yield from match(body, i + 1, e, delta_idx, delta)

    # 안전성 검사 통과 규칙에서 부정 리터럴이 긍정 바인딩보다 앞에 와도 KeyError 가 나지 않도록 긍정 리터럴을 먼저 평가한다
    ordered_rules = [(h, [x for x in b if x[0] != "not"] + [x for x in b if x[0] == "not"]) for h, b in rules]

    # 계층 순서(역위상 순서를 뒤집음)대로 평가
    for comp in reversed(comps):
        crules = [r for r in ordered_rules if r[0][0] in comp]
        if not crules:
            continue
        delta = defaultdict(set)
        for head, body in crules:  # 첫 바퀴: 순진 평가
            for env in match(body, 0, {}, -1, None):
                t = tuple(env[a] if isvar(a) else a for a in head[1])
                if t not in db[head[0]]:
                    delta[head[0]].add(t)
        for p, ts in delta.items():
            db[p] |= ts
        while any(delta.values()):
            new = defaultdict(set)
            for head, body in crules:
                for j, at in enumerate(body):
                    if at[0] == "not" or at[0] not in comp or not delta[at[0]]:
                        continue
                    for env in match(body, 0, {}, j, delta):
                        t = tuple(env[a] if isvar(a) else a for a in head[1])
                        if t not in db[head[0]]:
                            new[head[0]].add(t)
            for p, ts in new.items():
                db[p] |= ts
            delta = new
    return db


# ---------------------------------------------------------------- 수치 제약과 인증서
def fourier_motzkin(cons, nvars):
    """Fourier–Motzkin 소거 + Farkas 인증서.

    cons: [(계수 목록 a, 상한 b)] = a·x ≤ b (정수). 해가 없으면 음이 아닌 정수 승수 λ
    (Σλ_i a_i = 0, Σλ_i b_i < 0) 를 돌려준다. 해가 있으면 None. λ 는 Lean
    KLawC.Farkas.check 로 다시 확인한다. 변수가 적은 제약(기한·금액 몇 개)용이다."""
    m = len(cons)
    nv = max([nvars] + [len(a) for a, _ in cons])
    rows = []
    for i, (a, b) in enumerate(cons):
        lam = [Fraction(0)] * m; lam[i] = Fraction(1)
        rows.append(([Fraction(x) for x in a] + [Fraction(0)] * (nv - len(a)), Fraction(b), lam))
    for v in range(nv):
        pos = [r for r in rows if r[0][v] > 0]
        neg = [r for r in rows if r[0][v] < 0]
        rest = [r for r in rows if r[0][v] == 0]
        for ap, bp, lp in pos:
            for an, bn, ln in neg:
                cp, cn = -an[v], ap[v]
                a = [cp * x + cn * y for x, y in zip(ap, an)]
                rest.append((a, cp * bp + cn * bn, [cp * x + cn * y for x, y in zip(lp, ln)]))
        rows = rest
    for a, b, lam in rows:
        if all(x == 0 for x in a) and b < 0:
            den = lcm(*[x.denominator for x in lam]) if lam else 1
            return [int(x * den) for x in lam]
    return None


def negative_cycle(n, edges):
    """차이 제약 + 음의 순환 (Bellman–Ford). edges: [(u, v, w)] = x_v - x_u ≤ w.
    음의 순환이 있으면 그 간선 번호 목록(= 승수 1 인 Farkas 인증서), 없으면 None."""
    dist = [0] * n
    parent = [None] * n
    x = None
    for _ in range(n):
        x = None
        for k, (u, v, w) in enumerate(edges):
            if dist[u] + w < dist[v]:
                dist[v] = dist[u] + w; parent[v] = k; x = v
        if x is None:
            return None
    for _ in range(n):
        x = edges[parent[x]][0]
    cyc, v = [], x
    while True:
        k = parent[v]; cyc.append(k); v = edges[k][0]
        if v == x:
            break
    return cyc[::-1]


def diff_to_lin(n, edges):
    """차이 제약을 fourier_motzkin/Farkas 꼴 (a, b) 로 바꾼다."""
    out = []
    for u, v, w in edges:
        a = [0] * n; a[v] += 1; a[u] -= 1
        out.append((a, w))
    return out


def farkas_ok(cons, lam):
    """Farkas 인증서를 파이썬에서 다시 확인 (Lean 과 같은 조건)."""
    if len(lam) != len(cons) or any(x < 0 for x in lam):
        return False
    n = max((len(a) for a, _ in cons), default=0)
    comb = [sum(l * (a[j] if j < len(a) else 0) for l, (a, _) in zip(lam, cons)) for j in range(n)]
    return all(c == 0 for c in comb) and sum(l * b for l, (_, b) in zip(lam, cons)) < 0


def lean_farkas(name, cons, lam, doc=""):
    """Lean 정리 하나를 만든다: 이 제약들을 모두 만족하는 정수 배정은 없다."""
    cs = ", ".join("⟨[" + ", ".join(str(x) for x in a) + f"], {b}⟩" for a, b in cons)
    ls = ", ".join(str(x) for x in lam)
    return (f"/-- {doc} -/\n" if doc else "") + (
        f"theorem {name} : ∀ x : Nat → Int, ¬ ∀ c ∈ ([{cs}] : List KLawC.Farkas.Lin), KLawC.Farkas.sat x c :=\n"
        f"  fun x => KLawC.Farkas.check_sound [{ls}] _ x (by decide)\n")


# ---------------------------------------------------------------- 조문 번호
_NUM = re.compile(r"제(\d+)조(?:의(\d+))?")
def art_key(s):
    """사전식 순서 (계층 시간): '제3조의2' → (3, 2). 비교는 튜플 비교."""
    m = _NUM.fullmatch(s.strip())
    if not m:
        raise ValueError(s)
    return (int(m.group(1)), int(m.group(2) or 0))


def art_range(lo, hi, existing):
    """'제lo부터 제hi까지' 범위 확장. existing 은 그 법에 실제 있는 조문 라벨들.
    범위 안의 가지 조문(제3조의2 등)도 포함한다. lo > hi 면 ValueError."""
    a, b = art_key(lo), art_key(hi)
    if a > b:
        raise ValueError(f"거꾸로 된 범위: {lo}~{hi}")
    return sorted((s for s in existing if a <= art_key(s) <= b), key=art_key)

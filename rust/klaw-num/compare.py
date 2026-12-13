#!/usr/bin/env python3
"""klaw-num 대조기: 파이썬 karith·kfine·kcap 과 Rust klaw-num 을 같은 입력에 돌려 값과 JSON 바이트를 견준다.

  python3 rust/klaw-num/compare.py unit                      손으로 고른 단위 사례(ksem 의 __main__ 시험·tests/ 의 호출 + 경계)
  python3 rust/klaw-num/compare.py samples                   tests/samples/* 디렉터리마다: 본문 단위 호출 + check_fines + kcap.run
  python3 rust/klaw-num/compare.py files --list L [--ctx C]  XML 목록(L, 문맥 전용 C)을 klawc.Build 의 prepare·parse 로 읽어 같은 대조
  공통: [--jobs N] [--bin 경로] [--work 디렉터리] [--no-units] [--no-whole]

함수 호출 하나, check_fines 레코드 하나, caps.jsonl 한 줄, Caps.lean, 실패 사유 집계를 각각 한 사례로 센다.
cases=N mismatches=M 을 찍고, 불일치가 있으면 첫 차이 자리(JSON 경로)를 보이고 종료 코드 1.
"""
import argparse, contextlib, signal, glob, io, json, os, re, shutil, subprocess, sys, tempfile, time
from fractions import Fraction

def _ws_bin(name, crate_dir=None):
    exe = name + (".exe" if os.name == "nt" else "")
    ws = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "target", "release", exe)
    if os.path.isfile(ws):
        return ws
    cd = crate_dir or os.path.dirname(os.path.abspath(__file__))
    cr = os.path.join(cd, "target", "release", exe)
    return cr if os.path.isfile(cr) else ws


HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.abspath(os.path.join(HERE, "..", ".."))
sys.path.insert(0, os.path.join(ROOT, "ksem"))
import karith, kfine, kcap, ktax, ksem, klawc  # noqa: E402
import ksemcheck  # noqa: E402

BIN = _ws_bin("klaw-num")


def frac(q):
    return [q.numerator, q.denominator]


def paras(p):
    return None if p is None else sorted(p)


PY = {
    "karith.number": karith.number,
    "karith.tokens": lambda s: None if (t := karith.tokens(s)) is None else [[k, v] for k, v in t],
    "karith.parse_expr": lambda s, ex=(), wrap=True: list(karith.parse_expr(s, [tuple(x) for x in ex], wrap)),
    "karith.sane": karith.sane,
    "karith.unwrap": karith.unwrap,
    "karith.is_arith": karith.is_arith,
    "karith.box_lines": karith.box_lines,
    "karith.formulas": karith.formulas,
    "karith.has_table": karith.has_table,
    "karith.phrases": lambda s, ex=(): karith.phrases(s, [tuple(x) for x in ex]),
    "karith.show": karith.show,
    "karith.krw": ktax.krw,
    "ksem.arith_of": ksem.arith_of,
    "kfine.won": kfine.won,
    "kfine.amounts": lambda t: [list(x) for x in kfine.amounts(t)],
    "kfine.law_caps": kfine.law_caps,
    "kfine.fine_caps": kfine.fine_caps,
    "kfine.table_fines": kfine.table_fines,
    "kfine.table_fine_hits": lambda t: [list(x) for x in kfine.table_fine_hits(t)],
    "kfine.table_context": lambda t, s, e: list(kfine.table_context(t, s, e)),
    "kfine.row_span": lambda t, p: list(kfine.row_span(t, p)),
    "kfine.row_text": kfine.row_text,
    "kfine.label": kfine.label,
    "kfine.paras_at": lambda t, p: paras(kfine._paras_at(t, p)),
    "kfine.parent_cites": lambda t, codes=(), wp=False: (
        [[c, paras(p)] for c, p in kfine.parent_cites(t, codes, True)] if wp else kfine.parent_cites(t, codes)),
    "kfine.sentence_fines": kfine.sentence_fines,
    "kfine.fine_clauses": kfine.fine_clauses,
    "kfine.local_fines": lambda t, title="": [list(x) for x in kfine.local_fines(t, title)],
    "kcap.value": lambda s: None if (v := kcap.value(s)) is None else [v[0], frac(v[1])],
    "kcap.caps_for": lambda t, w: [[k, [[u, st, frac(q)] for u, st, q in b], txt, pre] for k, b, txt, pre in kcap.caps_for(t, w)],
    "kcap.values": lambda s, pre, kids: (lambda r: [None, r[1]] if r[0] is None else [[k, frac(q), t] for k, q, t in r])(
        kcap.values(s, pre, kids)),
    "kcap.definitions": lambda t: [[w, list(l) if l else None, v, b] for w, l, v, b in kcap.definitions(t)],
    "kcap.loc": lambda s: list(kcap.loc(s)),
    "kcap.locstr": kcap.locstr,
    "kcap.fmt": lambda k, q: kcap.fmt(k, Fraction(*q)),
    "level_of": ksemcheck.level_of,
}


PY_TIMEOUT = int(os.environ.get("KN_PY_TIMEOUT", "5"))


class PyTimeout(Exception):
    pass


def _alarm(*_):
    raise PyTimeout()


signal.signal(signal.SIGALRM, _alarm)


def with_timeout(fn, *a):
    """파이썬 re 가 지수 역추적에 빠지는 입력(예: 개정 날짜 목록에 kfine.MONEY)은 PY_TIMEOUT 초에서 끊는다."""
    signal.alarm(PY_TIMEOUT)
    try:
        return fn(*a)
    finally:
        signal.alarm(0)


def dumps(x):
    return json.dumps(x, ensure_ascii=False)


def first_diff(a, b, path="$"):
    if type(a) is not type(b):
        return f"{path}: 형 {type(a).__name__} != {type(b).__name__} ({dumps(a)[:200]} / {dumps(b)[:200]})"
    if isinstance(a, dict):
        ka, kb = list(a), list(b)
        if ka != kb:
            return f"{path}: 키 {ka} != {kb}"
        for k in ka:
            d = first_diff(a[k], b[k], f"{path}.{k}")
            if d:
                return d
        return None
    if isinstance(a, list):
        for i, (x, y) in enumerate(zip(a, b)):
            d = first_diff(x, y, f"{path}[{i}]")
            if d:
                return d
        if len(a) != len(b):
            return f"{path}: 길이 {len(a)} != {len(b)}"
        return None
    if a != b:
        return f"{path}: {dumps(a)[:300]} != {dumps(b)[:300]}"
    return None


class Tally:
    def __init__(self):
        self.cases = self.bad = self.both_err = 0
        self.timeouts = {}
        self.shown = 0
        self.by_fn = {}

    def check(self, label, py, rs):
        """py, rs: ("ok", 값) 또는 ("err", 문구). 양쪽 다 오류면 일치."""
        self.cases += 1
        st = self.by_fn.setdefault(label.split(" ", 1)[0], [0, 0])
        st[0] += 1
        if py[0] == "err" and rs[0] == "err":
            self.both_err += 1
            return
        same = py[0] == rs[0] and dumps(py[1]) == dumps(rs[1])
        if same:
            return
        self.bad += 1
        st[1] += 1
        if self.shown < 8:
            self.shown += 1
            print(f"불일치 [{label[:160]}]")
            if py[0] != rs[0]:
                print(f"  파이썬 {py[0]}: {str(py[1])[:300]}\n  Rust   {rs[0]}: {str(rs[1])[:300]}")
            else:
                print("  " + (first_diff(py[1], rs[1]) or "JSON 바이트(키 순서) 차이"))


def run_calls(calls, tally, jobs, bin_, batch=50000):
    """calls 를 batch 개씩 나눠 견준다 (메모리)."""
    tp = tr = 0.0
    for i in range(0, len(calls), batch):
        a, b = _run_calls(calls[i:i + batch], tally, jobs, bin_)
        tp += a
        tr += b
    return tp, tr


def _run_calls(calls, tally, jobs, bin_):
    """calls: [(fn, args)]. 파이썬은 이 프로세스에서, Rust 는 call 서브명령 한 번에."""
    if not calls:
        return 0.0, 0.0
    payload = "".join(dumps({"fn": f, "args": a}) + "\n" for f, a in calls)
    t0 = time.time()
    p = subprocess.run([bin_, "call", "--jobs", str(jobs)], input=payload.encode(), capture_output=True, check=True)
    t_rs = time.time() - t0
    outs = p.stdout.decode().splitlines()
    assert len(outs) == len(calls), (len(outs), len(calls), p.stderr.decode()[:500])
    t0 = time.time()
    pys = []
    for f, a in calls:
        try:
            pys.append(("ok", json.loads(dumps(with_timeout(PY[f], *a)))))
        except PyTimeout:
            pys.append(("timeout", None))
        except Exception as e:  # noqa: BLE001 — 파이썬 예외는 "오류" 결과다
            pys.append(("err", f"{type(e).__name__}: {e}"))
    t_py = time.time() - t0
    for (f, a), py, line in zip(calls, pys, outs):
        if py[0] == "timeout":
            tally.timeouts.setdefault(f, 0)
            tally.timeouts[f] += 1
            continue
        r = json.loads(line)
        rs = ("ok", r["ok"]) if "ok" in r else ("err", r["err"])
        tally.check(f + " " + dumps(a), py, rs)
    return t_py, t_rs


# ------------------------------------------------------------ 단위 사례
def unit_calls():
    C = []
    add = lambda f, *a: C.append((f, list(a)))
    # karith __main__
    for s in ["(A － B + C) × D - E", "총급여액 - 3천 300만원", "사업연도 월수 ÷ 12", "5천760만원을 초과하는 초과배당금액 × 100분의 24",
              "1- 25 × 경과된 과세기간의 수", "A×B", "A + (B", "A", "A × B × 1 12", "A B-C-D", "{[A-(A×B)-(A×C)]-D} × E",
              "[{A － (B ＋ C)} × 100분의 10]", "[(A + B - C) × D] - E", "제1조제2항제4호바목의 세액 - 같은 호 마│ │목의 세액",
              "이익 × 지배주주등의 │ │주식보유비율", "A × 0분의 1", "(A + B]", "[A + (B × C)]", "A x B", "A X 3", "- A + 1",
              "A × 1.5", "A × 1,000원", "A ÷ 12.5%", "A × 1.2.3원", "A × ٣", "A × 1.5원", "A = B", "A ＝ B + C", "A × 5", "x",
              "A−B", "A - B\n", "A\x1c+\x1cB", "A × B.", "※ A + B", "A × 1조 2천억원", "A × 100 분 의 3", "A × 3천분의 1.5"]:
        add("karith.parse_expr", s)
        add("karith.parse_expr", s, [], False)
        add("karith.tokens", s)
    add("karith.parse_expr", "⟦E0⟧ × D", [[["add", ["var", "B"], ["var", "C"]], None]])
    add("karith.parse_expr", "(한도금액⟦E0⟧ × C)", [[["add", ["var", "A"], ["var", "B"]], None]])
    add("karith.parse_expr", "⟦E1⟧ × D", [[["add", ["var", "B"], ["var", "C"]], None]])
    add("karith.parse_expr", "⟦E0⟧ × D", [[None, "token"]])
    add("karith.parse_expr", "총급여 │ │ 7천만원 - 2천100만원", [], False)
    for s in ["0분의 1", "100분의 24", "3천만원", "12", "1.5", "24퍼센트", "24%", "1,000분의 1.5", "1천분의 1", "1.5원", "1.2.3원",
              "٣", "١٢원", "1억7,406만원", "71만5천원", "3억2천5백만원", "1 천 500 만원", "12.", ".5", "1_000", "1e3", "0원", "조원"]:
        add("karith.number", s)
        add("karith.krw", s.replace("원", ""))
    for s in ["B ＋ C", "총급여액 - 3천 300만원", "제1조는 제외한다", "2024. 1. 1.", "이하 \"법\"이라 한다", "A - B 이다\n", "A × B 한다 \n"]:
        add("karith.is_arith", s)
    for s in ["┌─┐ │세액 = A × B │ │ ───── │ │ C │ └─┘", "┌──┐\n│세액 = A × B │\n│A: 수량 │\n└──┘", "┌──┐ │세액 = A × B │ └──┘",
              "┌────┐\n│한도금액 = (A － B + C) × D - E │\n│ │\n│A: 상속재산의 가액 │\n│B: 수유자가 받은 재산의 가액 │\n"
              "│C: 재산가액 │\n│D: 법정상속분(공동상속인 중 상속을 포기한 사람이 │\n│있는 경우를 말한다) │\n│E: 증여세 과세표준 │\n└────┘",
              "┌─┐ │세액 = A × B ÷ C │ │A: 대상세액 │ ├─┤ │비고: B는 다음 계산식에 따른다. │ │B = D × (E - F) │ │D: 소득 │ └─┘",
              "┌─┐ │A = B × C │ │ ┌─┐ │ │ │x│ └─┘", "┌──┬──┐\n│과세표준│세율│\n└──┴──┘",
              "┌──────┐\n│ X = A × B │\n│ Y = A + B │\n│ A: 갑 │\n│ A: 을 │\n│ 계속 │\n└──────┘", "┌─┐│A = B│C: x│└─┘"]:
        add("karith.formulas", s)
        add("karith.has_table", s)
        add("karith.box_lines", s)
    for s, ex in [("그 대가로 받은 금액에 110분의 100을 곱한 금액을 공급가액으로 한다", []),
                  ("공제액을 합친 금액과 5억원 중 큰 금액으로 공제받을 수 있다", []),
                  ("순금융재산의 가액의 100분의 20 또는 2천만원 중 큰 금액", []),
                  ("제1호의 금액을 12로 나눈 금액에 근속연수를 곱한 금액", []),
                  ("발행주식총수의 100분의 10을 초과하여 보유", []), ("금액에 0분의 1을 곱한 금액", []),
                  ("한도금액⟦E0⟧에 100분의 20을 곱한 금액", [[["add", ["var", "A"], ["var", "B"]], None]]),
                  ("⟦E0⟧에 100분의 20을 곱한 금액", [[["add", ["var", "A"], ["var", "B"]], None]]),
                  ("⟦E3⟧에 100분의 20을 곱한 금액", []),
                  ("A에 2를 곱한 금액과 B에 3을 곱한 금액, 다시 A에 2를 곱한 금액", []),
                  ("소득의 24% 를 뺀 수와 3천만원 중 적은 금액, 소득에서 1.5원을 뺀 금액", [])]:
        add("karith.phrases", s, ex)
    for e in [["num", 6, 25, "rate"], ["num", 1, 3, "rate"], ["num", 2, 3, "rate"], ["num", 1234565, 100, "rate"],
              ["num", 1, 7000000, "rate"], ["num", 33000000, 1, "won"], ["num", 3, 2, ""], ["max", ["var", "A"], ["num", 5, 1, ""]],
              ["sub", ["var", "A"], ["num", 1, 10**8, "rate"]], None]:
        add("karith.show", e)
    add("ksem.arith_of", "┌─┐ │세액 = A × B │ └─┘", "A에 2를 곱한 금액", ["A + B", "⟦E0⟧ × 2", "C"])
    # kfine __main__ 과 tests/
    for s in ["1천만", "500만", "1억 5천만", "1억 2천 5백만", "1천500만", "9007199254740993", "500,000", "2만5천", "10", "0.5", "1.5", "2.5",
              "0.5만", "억", "만", "1억억", " ", "٣만", "1.25천", "123456789012345678901234567890"]:
        add("kfine.won", s)
    for t in ["50만원 이하의 과태료, 1차 위반 10만원", "50만원 이하의 과태료를 부과한다. 벌금 100만원 과태료 3만원",
              "매출액 50억원 이상인 자에게 과태료 1천만원을 부과한다", "① 다음 각 호의 자에게는 1천만원의 과태료를 부과한다.",
              "① 500만원 이하의 과태료를 부과한다.", "1,000원의 과태료 0원 이하의 과태료"]:
        for f in ("kfine.amounts", "kfine.sentence_fines", "kfine.fine_caps", "kfine.law_caps", "kfine.fine_clauses"):
            add(f, t)
        add("kfine.local_fines", t, "")
    for t, c in [("법 제99조 및 제100조에 따른 과태료", []), ("법 제64조제1항 및 제2항에 따른", []),
                 ("법 제10조, 제12조제1항 또는 제13조의2", []), ("법 제20조부터 제23조까지", [20000, 21000, 21002, 22000, 23000]),
                 ("「민법」 제3조 및 제4조", []), ("법 제10조부터 제12조까지 및 제15조", [10000, 11000, 12000, 15000]),
                 ("법 제1항 내지 제3항", []), ("법 제5조제1항~제3항", []), ("법 제5조제1항ㆍ제3항", []), ("법 제5조제1항·제3항", []),
                 ("법 제5조제1항제2호ㆍ제3호 및 같은 조 제2항부터 제7항까지", [])]:
        add("kfine.parent_cites", t, c, False)
        add("kfine.parent_cites", t, c, True)
    for t in ["제1항 내지 제3항", "제1항부터 제3항까지", "제1항~제3항", "제1항·제3항", "제1항ㆍ제3항", "제1항제2호ㆍ제3호 및 같은 조 제2항부터 제7항까지",
              "제3항, 제3항 및 제1항"]:
        add("kfine.paras_at", t, 0)
    tabs = ["비고\n   마. 조사권의 대상인 경우: 100억원 이하\n", "│   │   │가. 수입금액이 1,000억원  │\n\n│   │   │초과인 경우: 2,000만원    │",
            "┃ │ (20억원 초     │ (5억원 이하)   ┃\n┃ │과)             │                ┃", "    가. 상시근로자 50명(10억원) 이상 100명(40억원) 미만: 100분의 90",
            "│법 제47조 │10만원 이상 100만원 이하 │", "│주차를 한 │9만원(10만원) │", "│ │과태료 금액 │\n│ │50만원 │",
            "│ │50만원 이상 │\n│ │100만원 이하 │", "│2) 준수사항을 위반한 경우 │ │500만원 이하 │", "┃ │ (100억원 초과,   ┃\n┃ │ 1,000억원 이하 ) ┃",
            "│가. 위반 │법 제98조의 │\n│ │2제1호 │ 300만원 │\n├───┼───┤\n│나. 위반 │법 제99조 │ 1500만원 │",
            "(단위: 만원)\n│ 가. 위반 │ 300 │ 400 │ 500 ┃\n│ 나. │ 1,000 │", "│1000만  │\n\n│원      │", "│1,000   │\n│만원    │",
            "│매출액 1,000   │\n│만원    │", "│ 거. 신고 │ 10만원 │\n│ 허) 신고 │ 20만원 │\n│ 및. 신고 │ 30만원 │", "자산 총액\n100억원 이하"]
    for t in tabs:
        add("kfine.table_fines", t)
        add("kfine.table_fine_hits", t)
        for m in kfine.MONEY.finditer(t):
            add("kfine.table_context", t, m.start(), m.end())
        for _, p in kfine.table_fine_hits(t):
            add("kfine.row_text", t, p)
            add("kfine.row_span", t, p)
    for v in [10**8, 3 * 10**8, 10**4, 15 * 10**4, 1234, 123456789, 0, 9007199254740993 * 10**4]:
        add("kfine.label", v)
    for t, ti in [("징수를 면한 금액의 5배 이내의 과태료를, 공공시설을 부정사용한 자에게는 50만원 이하의 과태료를 부과한다.", ""),
                  ("포상금 5,000원의 과태료", ""), ("100만원 이하의 과태료", "포상금"), ("공공시설을 부정기적으로 사용하면 50만원 이하의 과태료와 10만원 및 과태료", "")]:
        add("kfine.local_fines", t, ti)
        add("kfine.fine_clauses", t)
    # kcap __main__
    for s in ["100분의 10", "1,000분의 1.5", "50퍼센트", "50%", "30억원", "다음 각 호의 구분에 따른 비율", "0분의 10", " 1.5억원 ", "1.2.3원",
              "3 천 분 의 2", "1조원"]:
        add("kcap.value", s)
    for t, w in [("자산의 100분의 30의 범위에서 대통령령으로 정하는 비율 이상을 보유하여야 한다.", "비율"),
                 ("100분의 5 이상의 범위에서 대통령령으로 정하는 비율", "비율"), ("100분의 50을 초과하는 범위에서 대통령령으로 정하는 비율", "비율"),
                 ("1천만원 이상 5천만원 이하의 범위에서 대통령령으로 정하는 금액", "금액"), ("100분의 10 이상으로서 대통령령이 정하는 비율", "비율"),
                 ("100분의 30의 범위에서 대통령령으로 정하는 기준과 대통령령으로 정하는 비율", "비율"),
                 ("100분의 30의 범위에서 대통령령으로 정하는 비율등", "비율"), ("10퍼센트 미만의 범위에서 대통령령으로 정하는 상 한 액\n", "상한액"),
                 ("5억원을 넘지 아니하는 범위에서 대통령령으로 정하는 금액(", "금액"), ("100분의 30의 범위에서 대통령령으로 정하는 a.b", "a.b")]:
        add("kcap.caps_for", t, w)
    for s, pre, kids in [("연 100분의 20", "", []), ("자기자본의 100분의 25", "은행의자기자본의", []), ("자기자본의 100분의 25", "총자산의", []),
                         ("다음 각 호의 구분에 따른 비율", "", ["1. 국가산업단지: 100분의 50 ", "2. 농공단지: 100분의 60"]),
                         ("다음 각 호의 구분에 따른 비율", "", ["1. 가: 100분의 50", "2. 나: 조례로 정하는 비율"]),
                         ("다음 각 호의 구분에 따른 비율", "", []), ("기준의 0분의 1", "기준의", []), ("각각 30억원", "", []),
                         ("다음 각 호의 구분에 따른 금액", "", ["1. <b>가</b>: 1억원", "2. 나 2억원"])]:
        add("kcap.values", s, pre, kids)
    for t in ['① 법 제5조제4항에서 "대통령령으로 정하는 금액"이란 1억원을 말하며, 같은 조 제5항에서 "대통령령으로 정하는 비율"이란 1천분의 1을 말한다.',
              '법 제12조제1항에 따른 "대통령령으로 정하는 비율"은 100분의 31로 한다.', '「보상준용법」 제32조에서 "대통령령으로 정하는 금액"이란 1억원을 말한다.',
              '법 제3조에서 "대통령령으로 정하는 기관"이란 다음 각 호의 기관을 말한다.', '"대통령령으로 정하는 금액"이란 1억원을 말한다.',
              '법 제3조에서 "대통령령으로 정하는 금액"이란 1억원을 말하고, 같은 항 제2호에서 "대통령령으로 정하는 비율"이란 100분의 1을 말한다.',
              '법 제3조제2항에서 "대통령령으로 정하는 금액"이란 1억원을 말하고, 같은 호에서 "대통령령이 정하는 비율"은 100분의 1로 한다. 영 제2조 "대통령령으로 정하는 수"']:
        add("kcap.definitions", t)
    add("kcap.loc", "제12조의2제4항제1호")
    add("kcap.loc", "제 12 조")
    add("kcap.locstr", 12002, 4, 1000)
    add("kcap.locstr", 5000, 0, 0)
    for k, q in [("rate", [3, 10]), ("rate", [1, 3]), ("rate", [3, 2000]), ("won", [123456789, 1]), ("won", [7, 2]), ("rate", [1, 10**9])]:
        add("kcap.fmt", k, q)
    for k, n in [("C0001", "x"), ("C0002", "x"), ("법률", ""), ("헌법재판소규칙", ""), ("국토교통부령", ""), (None, "가시행령"),
                 (None, "가시행규칙"), (None, "가조례"), ("", "가"), ("훈령고시", "")]:
        add("level_of", k, n)
    return C


# ------------------------------------------------------------ 말뭉치 본문 → 호출
DIG = re.compile(r"\d")


def text_calls(laws, sink=None, batch=50000):
    """법령마다 본문 단위·별표 본문에서 호출을 만든다 (숫자나 '과태료'가 든 글만).
    sink 를 주면 batch 개 모일 때마다 sink(호출들) 로 넘기고 비운다 (메모리)."""
    C = []
    add = lambda f, *a: C.append((f, list(a)))
    byname = {re.sub(r"\s+", "", l["name"]): l for l in laws}
    whats = set()
    texts = []
    for l in laws:
        if l.get("context"):
            continue
        nm = re.sub(r"\s+", "", l["name"])
        par = byname.get(re.sub(r"(?:시행규칙|시행령)$", "", nm))
        codes = sorted({a["code"] for a in par["articles"]}) if par and par is not l else []
        titles = {a["code"]: a.get("title", "") for a in l["articles"]}
        for code, _p, _i, t in klawc.units(l):
            texts.append((t, codes, titles.get(code, ""), False))
        for ax in l.get("annexes", []):
            if ax.get("text"):
                texts.append((ax["text"], codes, ax.get("title", ""), True))
    for t, _c, _ti, _an in texts:
        for q in kcap.QUOTE.finditer(t):
            whats.add(q.group(1))
    whats = sorted(whats)[:400]
    skipped = 0
    size = [0]
    for t, codes, title, annex in texts:
        if not (DIG.search(t) or "과태료" in t):
            continue
        n0 = len(C)
        skipped += _text_calls_one(add, t, codes, title, annex, whats)
        size[0] += len(t) * (len(C) - n0)
        if sink is not None and (len(C) >= batch or size[0] > 40_000_000):
            size[0] = 0
            sink(C)
            C = []
            add = lambda f, *a: C.append((f, list(a)))
    if sink is not None and C:
        sink(C)
        C = []
    if skipped:
        print(f"  파이썬 re 가 {PY_TIMEOUT}초를 넘겨 금액 위치 호출(won·table_context·row_text)을 만들지 못한 본문 {skipped}개", flush=True)
    return C


def _text_calls_one(add, t, codes, title, annex, whats):
    if True:
        # karith: ksem 이 절마다 부르는 꼴 그대로 (lex_refs 가 괄호 식을 떼어 준다)
        arith = []
        lexed, _refs, _al, _ex, _inc, other = ksem.lex_refs(t, arith)
        add("ksem.arith_of", t, lexed, arith)
        for b in arith + other:
            add("karith.is_arith", b)
        for b in arith:
            add("karith.tokens", b)
        add("karith.phrases", t, [])
        if "┌" in t:
            add("karith.formulas", t)
        # kfine
        for f in ("kfine.amounts", "kfine.sentence_fines", "kfine.fine_caps", "kfine.law_caps", "kfine.fine_clauses"):
            add(f, t)
        add("kfine.local_fines", t, title)
        if "법" in t:
            add("kfine.parent_cites", t, codes, True)
        for m in list(re.finditer(r"조", t))[:100]:
            add("kfine.paras_at", t, m.end())
        tab = annex or kfine._BORDER_RX.search(t)
        if tab:
            add("kfine.table_fine_hits", t)
        try:
            ms = with_timeout(lambda: [(m.group(1), m.start(), m.end()) for m in kfine.MONEY.finditer(t)])
            hits = with_timeout(kfine.table_fine_hits, t) if tab else []
        except PyTimeout:
            ms, hits, slow = [], [], 1
        else:
            slow = 0
        for g, st, en in ms:
            add("kfine.won", g)
        if tab:
            for _g, st, en in ms[:50]:
                add("kfine.table_context", t, st, en)
            for _, p in hits[:50]:
                add("kfine.row_text", t, p)
                add("kfine.row_span", t, p)
        # kcap
        if "대통령령" in t:
            add("kcap.definitions", t)
            for w, _l, v, _b in kcap.definitions(t):
                if v is not None:
                    add("kcap.values", v, "", [])
            for w in [w for w in whats if w.replace(" ", "")[:1] in t][:60]:
                add("kcap.caps_for", t, w)
        for m in re.finditer(f"(?:{kcap.VAL})", t):
            add("kcap.value", m.group(0))
        return slow


# ------------------------------------------------------------ 법령 전체 함수
def whole(laws, tally, work, jobs, bin_, tag):
    os.makedirs(work, exist_ok=True)
    lp = os.path.join(work, f"laws-{tag}.jsonl")
    with open(lp, "w", encoding="utf-8") as fo:
        for l in laws:
            fo.write(dumps(l) + "\n")
    laws = [json.loads(x) for x in open(lp, encoding="utf-8")]  # 튜플 → 리스트 (Rust 가 받는 것과 같은 값)
    # check_fines
    t0 = time.time()
    try:
        py = ("ok", [json.loads(dumps(r)) for r in kfine.check_fines(laws, ksemcheck.level_of, klawc.units)])
    except Exception as e:  # noqa: BLE001
        py = ("err", f"{type(e).__name__}: {e}")
    t_py = time.time() - t0
    t0 = time.time()
    p = subprocess.run([bin_, "fines", "--laws", lp, "--jobs", str(jobs)], capture_output=True)
    t_rs = time.time() - t0
    rs = ("ok", [json.loads(x) for x in p.stdout.decode().splitlines()]) if p.returncode == 0 else ("err", p.stderr.decode()[-300:])
    if py[0] == "ok" and rs[0] == "ok":
        tally.cases += 0
        n = max(len(py[1]), len(rs[1]))
        for i in range(n):
            a = py[1][i] if i < len(py[1]) else None
            b = rs[1][i] if i < len(rs[1]) else None
            tally.check(f"check_fines {tag}[{i}]", ("ok", a), ("ok", b))
        nf = len(py[1])
    else:
        tally.check(f"check_fines {tag}", py, rs)
        nf = 0
    print(f"  [{tag}] check_fines 레코드 {nf}  파이썬 {t_py:.1f}s  Rust {t_rs:.1f}s")
    # kcap.run
    dpy, drs = os.path.join(work, f"cap-py-{tag}"), os.path.join(work, f"cap-rs-{tag}")
    for d in (dpy, drs):
        shutil.rmtree(d, ignore_errors=True)
        os.makedirs(d)
    t0 = time.time()
    try:
        with contextlib.redirect_stdout(io.StringIO()):
            pairs, why, mods = kcap.run(laws, dpy, klawc.write_if_changed)
        py = ("ok", {"pairs": len(pairs), "violations": sum(not c["ok"] for c in pairs), "why": dict(why), "mods": mods})
    except Exception as e:  # noqa: BLE001
        py = ("err", f"{type(e).__name__}: {e}")
    t_py = time.time() - t0
    t0 = time.time()
    p = subprocess.run([bin_, "caps", "--laws", lp, "--out", drs, "--jobs", str(jobs)], capture_output=True)
    t_rs = time.time() - t0
    rs = ("ok", json.loads(p.stdout.decode())) if p.returncode == 0 else ("err", p.stderr.decode()[-300:])
    tally.check(f"kcap.run-summary {tag}", py, rs)
    if py[0] == "ok" and rs[0] == "ok":
        a = open(os.path.join(dpy, "caps.jsonl"), encoding="utf-8").read().splitlines()
        b = open(os.path.join(drs, "caps.jsonl"), encoding="utf-8").read().splitlines()
        for i in range(max(len(a), len(b))):
            x = a[i] if i < len(a) else None
            y = b[i] if i < len(b) else None
            tally.check(f"caps.jsonl {tag}[{i}]", ("ok", x), ("ok", y))
        la, lb = os.path.join(dpy, "lean", "KLawC", "Caps.lean"), os.path.join(drs, "lean", "KLawC", "Caps.lean")
        ta = open(la, encoding="utf-8").read() if os.path.exists(la) else None
        tb = open(lb, encoding="utf-8").read() if os.path.exists(lb) else None
        tally.check(f"Caps.lean {tag}", ("ok", ta), ("ok", tb))
        print(f"  [{tag}] kcap 짝 {py[1]['pairs']} (위반 {py[1]['violations']}), 사유 {py[1]['why']}  파이썬 {t_py:.1f}s  Rust {t_rs:.1f}s")


def build_laws(files, ctx_files, work, jobs):
    raw = files[0] if files else ctx_files[0]
    a = klawc.make_parser().parse_args(["all", "--raw", os.path.dirname(raw), "--out", os.path.join(work, "build"),
                                        "--no-lean", "--jobs", str(jobs)])
    b = klawc.Build(a, files=files, ctx_files=ctx_files)
    with contextlib.redirect_stdout(io.StringIO()) as s:
        klawc.run_build(b, [st for st in klawc.STAGES if st[0] in ("prepare", "parse")])
    print("  " + [x for x in s.getvalue().splitlines() if "[1 parse]" in x][-1].strip())
    return b.laws


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("mode", choices=["unit", "samples", "files"])
    ap.add_argument("--list")
    ap.add_argument("--ctx")
    ap.add_argument("--jobs", type=int, default=2)
    ap.add_argument("--bin", default=BIN)
    ap.add_argument("--work")
    ap.add_argument("--no-units", action="store_true")
    ap.add_argument("--no-whole", action="store_true")
    ap.add_argument("--tag", default="files")
    a = ap.parse_args()
    if os.environ.get("KN_TB"):
        import faulthandler
        faulthandler.dump_traceback_later(int(os.environ["KN_TB"]), repeat=True)
    work = a.work or tempfile.mkdtemp(prefix="klaw-num-")
    tally = Tally()
    if a.mode == "unit":
        run_calls(unit_calls(), tally, a.jobs, a.bin)
    elif a.mode == "samples":
        for d in sorted(glob.glob(os.path.join(ROOT, "tests", "samples", "*"))):
            files = sorted(glob.glob(os.path.join(d, "*.xml")))
            if not files:
                continue
            laws = build_laws(files, [], os.path.join(work, os.path.basename(d)), a.jobs)
            if not a.no_units:
                run_calls(text_calls(laws), tally, a.jobs, a.bin)
            if not a.no_whole:
                whole(laws, tally, work, a.jobs, a.bin, os.path.basename(d))
    else:
        files = [x for x in open(a.list).read().splitlines() if x]
        ctx = [x for x in open(a.ctx).read().splitlines() if x] if a.ctx else []
        laws = build_laws(files, ctx, work, a.jobs)
        if not a.no_units:
            print(f"  법령 {len(laws)}개 읽음, 호출을 만들며 견주는 중", flush=True)
            acc = [0, 0.0, 0.0]

            def sink(cs):
                tp, trs = _run_calls(cs, tally, a.jobs, a.bin)
                acc[0] += len(cs); acc[1] += tp; acc[2] += trs

            text_calls(laws, sink)
            print(f"  단위 호출 {acc[0]}개  파이썬 {acc[1]:.1f}s  Rust {acc[2]:.1f}s  (불일치 {tally.bad})", flush=True)
        if not a.no_whole:
            whole(laws, tally, work, a.jobs, a.bin, a.tag)
    print("  함수별 (사례, 불일치): " + ", ".join(f"{k} {v[0]}/{v[1]}" for k, v in sorted(tally.by_fn.items())))
    print(f"  양쪽 모두 오류(일치로 셈): {tally.both_err}")
    if tally.timeouts:
        print(f"  파이썬이 {PY_TIMEOUT}초 안에 끝내지 못해 견주지 못한 호출(사례에서 뺌): {tally.timeouts}")
    print(f"cases={tally.cases} mismatches={tally.bad}")
    if not a.work:
        shutil.rmtree(work, ignore_errors=True)
    sys.exit(1 if tally.bad else 0)


if __name__ == "__main__":
    main()

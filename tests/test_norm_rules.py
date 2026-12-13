"""표기 규칙 표와 갱신안 게이트 (#273). 실행: python3 -I tests/test_norm_rules.py

LLM 은 쓰지 않는다(가짜 서버). 확인하는 것:
- 뜻을 바꾸는 규칙은 표에 들어가지 못한다
- 표는 읽지 못한 문장에만 닿는다: 이미 읽히는 문장의 결과는 글자 하나 다르지 않다
- 게이트: 증거 없는 안, 새로 읽히는 문장이 없는 안을 떨어뜨린다. 잘린 답은 '안 없음' 이 아니라 실패다
"""
import contextlib, http.server, io, json, os, sys, tempfile, threading, urllib.parse
ROOT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..")
sys.path[:0] = [os.path.join(ROOT, "ksem"), os.path.join(ROOT, "scripts")]
import knorm, ksem
import propose_norm_rules as P

# --- 받을 수 있는 규칙
for f, t in (("신고하여야한다", "신고하여야 한다"), ("허가하 여", "허가하여"), ("발간요령", "발간 요령"), ("．", ". "), ("，", ","), ("산정한다 기술료", "산정한다. 기술료")):
    assert knorm.why_not(f, t) is None, (f, t, knorm.why_not(f, t))
for f, t in (("할 수 없다", "할 수 있다"), ("아니한다", "한다"), ("정정하며", "정정 하며"), ("투자자들을", "투자자 들을"), ("제1조의 2", "제1조의2"), ("갑, 을에게", "갑 을에게"),
             ("(갑을)", "갑을"), ("갑·을에게", "갑 을에게"), (" 갑을", "갑을"), ("．", ""), ("．", "."), ("갑", "갑 "), ("가나", "가나"), ("⟦갑을⟧", "갑을"), ("파일. 이 경우", "파일 이 경우"), ("재작성", "재작성."), ("신고한다", "신고한다.")):
    assert knorm.why_not(f, t), (f, t)
# 띄어쓰기 규칙은 어문 규범의 조항으로 설명돼야 한다
for f, t, b in (("신고하여야한다", "신고하여야 한다", "맞춤법 제47항"), ("하지아니한다", "하지 아니한다", "맞춤법 제47항"), ("할수 있다", "할 수 있다", "맞춤법 제42항"),
                ("신청한자는", "신청한 자는", "맞춤법 제42항"), ("법인또는", "법인 또는", "맞춤법 제45항"), ("사업자 는", "사업자는", "맞춤법 제41항"), ("법 은", "법은", "맞춤법 제41항"),
                ("기간내에", "기간 내에", "정비기준 중·내·외·전·후"), ("물품이외에는", "물품 이외에는", "정비기준 중·내·외·전·후"), ("아니된다", "아니 된다", "정비기준 아니 된다"), ("아니 하다", "아니하다", "정비기준 아니하다"),
                ("허가하 여", "허가하여", "맞춤법 제2항 한 낱말")):
    assert knorm.basis(f, t) == [b] and knorm.why_not(f, t) is None, (f, t, knorm.basis(f, t), knorm.why_not(f, t))
for f, t in (("할 수 있다", "할수 있다"), ("서류 등을", "서류등을"), ("남녀평등을", "남녀평 등을"), ("권한자", "권한 자"), ("개정안을", "개정 안을"), ("국내에", "국 내에"),
             ("시행전후", "시행전 후"), ("검토한바", "검토한 바"), ("되는지", "되는 지"), ("사업자는", "사업자 는"), ("법률대로", "법률 대로"),
             ("소유자등", "소유자 등"), ("개인전을", "개인 전을"), ("용기별로", "용기 별로"), ("근로시간보다", "근로시간 보다"), ("해지하면", "해지 하면"), ("물품이외에는", "물품이 외에는"), ("경정청구하여야", "경정 청구하여야"), ("선임받아야", "선임 받아야")):
    assert knorm.basis(f, t) == [] and knorm.why_not(f, t), (f, t, knorm.basis(f, t))
for w, ok in (("역할", True), ("상호", True), ("있는", False), ("필요한 경우", False), ("신고하여", False), ("기관에서", False), ("외부로부터", False), ("공무원으로", False), ("있어서", False), ("할", False), ("제1항", False)):
    assert (knorm.why_not_noun(w) is None) == ok, w
knorm.load()  # 저장소의 표도 같은 조건을 지킨다

# --- 재시도
RULES = [{"find": "하여야한다", "to": "하여야 한다"}, {"find": "．", "to": ". "}, {"find": "하 여", "to": "하여"}]
NOUNS = [{"noun": "분할"}, {"noun": "상호"}]
OLD = knorm.TABLE
BOTH = ["사업자는 신고하여야 한다.", "위원은 상호 협력하여야 한다.", "분할 신고한 자는 세금을 납부한다. 다만, 법인은 그러하지 아니하다.", "주식의 분할을 한다."]
ITEMS = ["신고서의 제출", "법인이 주식을 분할 하는 경우"]
before = [ksem.analyze_text(t) for t in BOTH], [ksem.analyze_item(t) for t in ITEMS]
bad = ["주식의 분할 또는 병합", "상호 또는 대표자의 변경"]
assert not any(ksem.analyze_item(t)[0] for t in bad)
knorm.TABLE = knorm.Table(RULES, NOUNS)
assert all(r["ok"] for rs in before[0] for r in rs)
assert ([ksem.analyze_text(t) for t in BOTH], [ksem.analyze_item(t) for t in ITEMS]) == before
for t in bad:
    ok, r = ksem.analyze_item(t)
    assert ok and r["norm"] and r["norm"][0].startswith("N:"), r
assert ksem.analyze_item("상호 또는 대표자의 변경")[1]["readings"] == 2   # 갈리는 읽기를 고르지 않는다
rs = ksem.analyze_text("수익자에게 대항할 수 있다．다만, 수탁자는 신고하여야 한다．")
assert [(r["ok"], r["role"], r["mod"]) for r in rs] == [(True, "main", "PERM"), (True, "proviso", "OBL")], rs
assert len({(r["sent"], r["clause"]) for r in rs}) == len(rs)
assert knorm.TABLE.apply("허가하 여러 가지")[1] == [] and knorm.TABLE.apply("3．5배")[1] == []
knorm.TABLE = OLD

# --- 게이트와 가짜 LLM
class Fake(http.server.BaseHTTPRequestHandler):
    answers, seen = [], []

    def do_GET(self):   # 가짜 우리말샘
        w = urllib.parse.parse_qs(urllib.parse.urlsplit(self.path).query)["q"][0]
        hit = {"분할": ("분할", "명사"), "즉시": ("즉시", "부사"), "각각": ("각각", "명사·부사"), "요령": ("요령", "명사"), "과태료": ("과태-료", "명사"), "영업정지": ("영업^정지", ""), "정지": ("정지", "명사")}.get(w)
        ch = {"total": 1, "item": [{"word": hit[0], "sense": {"pos": hit[1], "type": "일반어"}}]} if hit else {"total": 0}
        body = json.dumps({"channel": ch}).encode()
        self.send_response(200); self.send_header("Content-Length", str(len(body))); self.end_headers(); self.wfile.write(body)

    def do_POST(self):
        self.seen.append(json.loads(self.rfile.read(int(self.headers["Content-Length"]))))
        content = self.answers.pop(0)
        body = json.dumps({"choices": [{"message": {"content": content}, "finish_reason": "stop"}]}).encode()
        self.send_response(200); self.send_header("Content-Length", str(len(body))); self.end_headers(); self.wfile.write(body)

    def log_message(self, *a):
        pass


srv = http.server.HTTPServer(("127.0.0.1", 0), Fake)
threading.Thread(target=srv.serve_forever, daemon=True).start()
os.environ.update(NO_PROXY="127.0.0.1,localhost", no_proxy="127.0.0.1,localhost", OPENDICT_URL=f"http://127.0.0.1:{srv.server_port}/d", OPENDICT_API_KEY="x", OPENAI_BASE_URL=f"http://127.0.0.1:{srv.server_port}/v1", OPENAI_API_KEY="시험용-아님".encode("ascii", "ignore").decode() or "x")


def run(*args):
    with contextlib.redirect_stdout(io.StringIO()) as s:
        rc = P.main([*args, "--jobs", "1"])
    return rc, s.getvalue()


with tempfile.TemporaryDirectory() as td:
    build, work = os.path.join(td, "b"), os.path.join(td, "w")
    os.makedirs(os.path.join(build, "sem"))
    row = lambda t, ok, unit="para": json.dumps({"text": t, "ok": ok, "unit": unit, "law": "1", "art": 1000, **({} if ok else {"reason": "grammar"})}, ensure_ascii=False, separators=(",", ":"))
    with open(os.path.join(build, "sem", "1.jsonl"), "w", encoding="utf-8") as f:
        f.write("\n".join([row("법인은 분할을 신고하여야 한다", True)] * 30 + [row("위원은 즉시 신고한다", True)] * 30
                          + [row("주식의 분할 또는 병합", False, "item"), row("회사의 분할 또는 합병", False, "item"),
                             row("회사의 즉시 또는 합병", False, "item"), row("회사의 즉시 또는 병합", False, "item")]) + "\n")
    a = ("--build", build, "--work", work)
    # OPENAI_BASE_URL 누락 시 KeyError 대신 SystemExit 으로 명확히 종료
    saved_url = os.environ.pop("OPENAI_BASE_URL", None)
    try:
        try:
            run("propose", *a, "--batch", "8", "--parallel", "1")
            assert False, "expected SystemExit when OPENAI_BASE_URL is missing"
        except SystemExit as e:
            assert "OPENAI_BASE_URL" in str(e), e
    finally:
        if saved_url is not None:
            os.environ["OPENAI_BASE_URL"] = saved_url
    Fake.answers[:] = ['{"nouns": ["분할", "지어낸말"], "rules": [{"find": "분할 또는", "to": "분할없는"', ""]
    rc, out = run("propose", *a, "--batch", "8", "--parallel", "1")
    assert rc == 1 and "답을 못 받은 묶음 1" in out and not os.listdir(os.path.join(work, "answers")), out   # 잘린 답
    Fake.answers[:] = [json.dumps({"nouns": ["분할", "즉시", "지어낸말"], "rules": [{"find": "분할 또는", "to": "분할 없는"}]}, ensure_ascii=False)]
    rc, out = run("propose", *a, "--batch", "8", "--parallel", "1")
    assert rc == 0, out
    props = [json.loads(x) for x in open(os.path.join(work, "proposals.jsonl"), encoding="utf-8")]
    assert {P.name(p) for p in props} == {"N:분할", "분할 또는"}, props      # 물은 문장에 없는 말은 버린다
    assert "회사의 즉시" not in json.dumps(Fake.seen, ensure_ascii=False)          # 명사 증거가 없는 낱말은 묻지도 않는다
    with open(os.path.join(work, "proposals.jsonl"), "a", encoding="utf-8") as f:   # 물었더라도 게이트가 막는다
        f.write(json.dumps({"noun": "즉시", "by": "hand", "src": {"law": "1", "art": 1000, "text": "회사의 즉시 또는 합병"}}, ensure_ascii=False) + "\n")
    path, knorm.PATH = knorm.PATH, os.path.join(td, "rules.json")
    defaults, knorm.load.__defaults__ = knorm.load.__defaults__, (knorm.PATH,)
    open(knorm.PATH, "w").write('{"rules": [], "nouns": []}')
    rc, out = run("gate", *a, "--accept")
    v = {x["rule"]: x["why"] for x in map(json.loads, open(os.path.join(work, "verdict.jsonl"), encoding="utf-8"))}
    assert v["N:분할"] is None and "증거" in v["N:즉시"] and v["분할 또는"] == "글자가 바뀜", v
    rules, nouns = knorm.load()
    assert rules == [] and [n["noun"] for n in nouns] == ["분할"] and nouns[0]["src"]["text"] == "주식의 분할 또는 병합", nouns
    knorm.PATH, knorm.load.__defaults__ = path, defaults
with tempfile.TemporaryDirectory() as td:
    d = P.Dict(td)
    sp = lambda f, t: d.why_not({"find": f, "to": t})
    assert d.why_not({"noun": "분할"}) is None and d.why_not({"noun": "각각"}) == "사전에 부사로도 있음" and d.why_not({"noun": "즉시"}) == "사전에 명사로 없음"
    assert sp("발간요령을", "발간 요령을") is None and sp("영업정지", "영업 정지") is None and sp("과태료", "과태 료") == "사전에 한 낱말로 있음"
    assert sp("발간가나", "발간 가나") == "나눈 말이 사전에 없음" and sp("신고하여야한다", "신고하여야 한다") is None
    assert P._needs_dict({"noun": "각각"}) and P._needs_dict({"find": "발간요령을", "to": "발간 요령을"})
    assert not P._needs_dict({"find": "사항외에", "to": "사항 외에"}) and not P._needs_dict({"find": "신고하여야한다", "to": "신고하여야 한다"})
srv.shutdown()
print("test_norm_rules ok")

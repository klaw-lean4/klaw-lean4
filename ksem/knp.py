"""명사구 층: 형태소 단위 명사구 문법.

문장 층(ksem.py)이 주체·대상으로 내놓은 명사구 문자열을 형태소로 나누고(Kiwi, 버전 고정),
작은 문맥자유문법으로 구조를 세운다. 범위가 갈리는 곳("A 및 B의 대표자")은 모든 파스를
읽기로 남긴다. 결과는 핵심 명사(head), 관형절, '의' 수식, 접속 구조를 가진 트리다.

문법 (머리 끝 언어라 수식어가 앞에 온다):
    NP  → N | DET NP | RC NP | NP 의 NP | NP CJ NP
    RC  → VETM | ARGS VETM            (관형절: "건축허가를 받은", "대통령령으로 정하는")
    ARGS→ ARG | ARGS ARG
    ARG → NP CASE | ADV | ARGS CV      (CV: 연결형 용언 "따라", "아니하고". 논항 없는 CV 는 받지 않는다)
단말은 형태소를 묶은 단위다: N(명사 연속), 의, CJ(및·또는·과·나·쉼표), CASE(격조사), VETM(용언+관형형 어미),
ADV(부사, 연결형 용언), DET(관형사). 이진화한 규칙 위에서 CYK로 모든 파스를 센다.

실행 중에 LLM을 쓰지 않는다. Kiwi는 사전·규칙 기반 분석기이고 버전이 같으면 결과가 같다.
"""
import hashlib, inspect, json, os, re, sqlite3, sys, warnings
from collections import OrderedDict
from functools import lru_cache

KIWI_VERSION = "0.25.1"
MAX_READINGS = 8

_kiwi = None
def kiwi():
    global _kiwi
    if _kiwi is None:
        import kiwipiepy
        from kiwipiepy import Kiwi
        if kiwipiepy.__version__ != KIWI_VERSION:
            raise RuntimeError(f"kiwipiepy {KIWI_VERSION} 이 필요합니다 (지금 {kiwipiepy.__version__})")
        with warnings.catch_warnings():
            warnings.filterwarnings("ignore", category=DeprecationWarning)
            _kiwi = Kiwi(num_workers=0)
    return _kiwi


_avail = None
def available():
    """Kiwi 가 고정 버전으로 설치되어 있는가. 없으면 이 층은 건너뛴다 (결과에 np_layer 로 기록)."""
    global _avail
    if _avail is None:
        try:
            import kiwipiepy, kiwipiepy_model  # noqa: F401
            _avail = (kiwipiepy.__version__ == KIWI_VERSION)
        except Exception:
            _avail = False
    return _avail


def np_key(x):
    """명사구 IR 의 표준 문자열. 접속 항목은 정렬해 순서와 무관하게 같은 열쇠가 된다."""
    if isinstance(x, str):
        return x
    if isinstance(x, list):
        return "[" + ",".join(np_key(i) for i in x) + "]"
    if isinstance(x, dict):
        return "{" + ",".join(f"{k}=" + (",".join(sorted(np_key(i) for i in v)) if k == "items" else np_key(v))
                              for k, v in sorted(x.items())) + "}"
    return str(x)


NOUN = {"NNG", "NNP", "NNB", "NR", "NP", "SN", "SL", "SH", "XPN", "XSN", "XR", "W_SERIAL"}
CASE = {"JKS", "JKC", "JKO", "JKB", "JKV", "JKQ", "JX"}
VERB = {"VV", "VA", "VX", "VCP", "VCN", "XSV", "XSA", "EP"}
CONJ_WORDS = {"및", "또는", "혹은", "내지"}
REF_RX = re.compile(r"⟦R\d+⟧|다음\s*각\s*(?:호|목)|각\s*(?:호|목)")  # 인용 자리표시와 열거 지시어는 명사 하나


CONTEXT = "에 관한 규정"


def _tag_of(n, pfx="Qref"):
    return pfx + "".join(chr(97 + int(d)) for d in str(n))


def _template_of(text):
    """인용 자리표시 ⟦Rn⟧ 등을 순서대로 Qrefa, Qrefb... 템플릿으로 정규화하여 (body, refs_tuple, pfx) 반환."""
    s = text.strip()
    pfx = "Qref"
    while pfx in s:
        pfx += "z"
    if "⟦" not in s and "호" not in s and "목" not in s:
        return s, (), pfx
    refs = []
    ref_idx = {}
    def repl(m):
        tok = m.group(0)
        idx = ref_idx.get(tok)
        if idx is None:
            idx = len(refs)
            refs.append(tok)
            ref_idx[tok] = idx
        return f" {_tag_of(idx, pfx)} "
    body = REF_RX.sub(repl, s)
    return body, tuple(refs), pfx


def _units_from_body(body, refs, pfx="Qref"):
    raw = [(t.form, t.tag.split("-")[0]) for t in kiwi().tokenize(body + CONTEXT) if t.start < len(body)]
    toks, k = [], 0
    n_raw = len(raw)
    plen = len(pfx)
    n_refs = len(refs)
    while k < n_raw:
        form, tag = raw[k]
        if tag == "SL" and n_refs and len(form) > plen and form.startswith(pfx):
            tail = form[plen:]
            if all("a" <= ch <= "j" for ch in tail):
                ridx = int("".join(str(ord(c) - 97) for c in tail))
                if 0 <= ridx < n_refs:
                    toks.append((refs[ridx], "NNP")); k += 1; continue
        if form == "그" and tag == "MM" and k + 2 < n_raw and raw[k + 1][0] == "밖" and raw[k + 2][1] in ("JKG", "JKB"):
            toks.append(("그 밖의", "CJ") if raw[k + 2][1] == "JKG" else ("그 밖에", "MAG")); k += 3; continue
        if tag == "IC" and form in ("자", "것", "곳", "때"):
            tag = "NNB"   # "따른 자" 의 '자' 를 감탄사로 읽는 경우를 바로잡는다
        toks.append((form, tag)); k += 1
    out = []
    n_toks = len(toks)
    for i, (form, tag) in enumerate(toks):
        prev = out[-1] if out else None
        if tag in NOUN:
            if prev and prev[0] == "N":
                out[-1] = ("N", prev[1] + form)    # 복합명사: "건축" "허가" → "건축허가"
            else:
                out.append(("N", form))
        elif form in ("·", "ㆍ") and prev and prev[0] == "N" and i + 1 < n_toks and toks[i + 1][1] in NOUN:
            out[-1] = ("N", prev[1] + form)
        elif tag == "JKG":
            out.append(("GEN", form))
        elif tag in ("JC", "CJ") or (tag == "MAG" and form in CONJ_WORDS) or (tag == "SP" and form == ","):
            out.append(("CJ", form))
        elif tag in ("XSV", "XSA", "VCP") and prev and prev[0] == "N":
            out[-1] = ("V", prev[1] + form)       # 명사 + 하다/이다: "신고한", "실질적인"
        elif tag == "VX" and prev and prev[0] == "CV":
            out[-1] = ("V", prev[1] + form)       # 보조 용언: "받지 아니하", "하여야 하"
        elif tag in VERB:
            if prev and prev[0] == "V":
                out[-1] = ("V", prev[1] + form)
            else:
                out.append(("V", form))
        elif tag in ("ETM", "EC", "ETN") and prev and prev[0] == "V":
            out[-1] = ({"ETM": "VETM", "EC": "CV", "ETN": "N"}[tag], prev[1])
        elif tag in CASE:
            out.append(("CASE", form))
        elif tag in ("MAG", "MAJ"):
            out.append(("ADV", form))
        elif tag == "MM":
            out.append(("DET", form))
        elif tag[:2] in ("SS", "SP", "SO", "SE", "SF", "SW"):
            continue                               # 괄호·문장부호
        else:
            return None
    if any(u[0] == "V" for u in out):
        return None  # 관형형이나 연결형으로 끝나지 않은 용언: 명사구가 아니다
    return out


def units(text):
    """형태소 → 문법 단말 단위 목록 [(종류, 표기)]. 읽을 수 없는 형태소가 있으면 None."""
    body, refs, pfx = _template_of(text)
    return _units_from_body(body, refs, pfx)


# 이진화한 규칙: (왼쪽, 오른쪽) → 결과
BIN = [
    ("DET", "NP", "NP", "det"),
    ("RC", "NP", "NP", "rel"),
    ("G", "NP", "NP", "gen"),       # G = NP 의
    ("NP", "GEN", "G", "g"),
    ("C", "NP", "NP", "conj"),      # C = NP CJ
    ("NP", "CJ", "C", "c"),
    ("ARGS", "VETM", "RC", "rc"),
    ("NP", "CASE", "ARG", "arg"),
    ("ARGS", "ARG", "ARGS", "args"),
    ("ARGS", "CV", "ARG", "advcl"),    # 연결형 절: "⟦R0⟧에 따라", "허가를 받지 아니하고"
]
UNARY = {"N": [("NP", "n")], "VETM": [("RC", "rc0")], "ADV": [("ARG", "adv")], "ARG": [("ARGS", "a1")]}


def _close(cell):
    changed = True
    while changed:
        changed = False
        for sym in list(cell):
            for res, tag in UNARY.get(sym, ()):
                for t in cell[sym]:
                    nt = (tag, t)
                    lst = cell.setdefault(res, [])
                    if nt not in lst and len(lst) < MAX_READINGS:
                        lst.append(nt); changed = True


def parse(us):
    """CYK. 반환: 전체를 덮는 NP 트리 목록(최대 MAX_READINGS)과 잘렸는지 여부."""
    n = len(us)
    if n == 0:
        return [], False
    ch = {}
    for i, (k, s) in enumerate(us):
        cell = {k: [("leaf", s)]}
        _close(cell)
        ch[(i, i + 1)] = cell
    truncated = False
    for span in range(2, n + 1):
        for i in range(0, n - span + 1):
            j = i + span
            cell = {}
            for m in range(i + 1, j):
                L, R = ch[(i, m)], ch[(m, j)]
                for a, b, res, tag in BIN:
                    if a in L and b in R:
                        lst = cell.setdefault(res, [])
                        for x in L[a]:
                            for y in R[b]:
                                if len(lst) >= MAX_READINGS:
                                    truncated = True; break
                                t = (tag, x, y)
                                if t not in lst:
                                    lst.append(t)
            _close(cell)
            ch[(i, j)] = cell
    return ch[(0, n)].get("NP", []), truncated


def to_ir(t):
    """파스 트리 → 명사구 IR {head, conj, gen, rel, det}."""
    tag = t[0]
    if tag == "leaf":
        return t[1]
    if tag == "n":
        return {"head": to_ir(t[1])}
    if tag in ("det", "rel", "gen"):
        mod, np = t[1], t[2]
        ir = dict(to_ir(np))
        key = {"det": "det", "rel": "rel", "gen": "gen"}[tag]
        val = to_ir(mod) if tag != "gen" else to_ir(mod[1])  # G = (g, NP, 의)
        ir[key] = ir.get(key, []) + [val]
        return ir
    if tag == "conj":
        left = to_ir(t[1][1])  # C = (c, NP, CJ)
        op = t[1][2][1]
        right = to_ir(t[2])
        return {"conj": op, "items": [left, right]}
    if tag in ("rc", "rc0"):
        if tag == "rc0":
            return {"verb": to_ir(t[1]), "args": []}
        return {"verb": to_ir(t[2]), "args": to_ir(t[1])}
    if tag in ("args",):
        return to_ir(t[1]) + [to_ir(t[2])]
    if tag == "a1":
        return [to_ir(t[1])]
    if tag == "arg":
        return {"np": to_ir(t[1]), "case": t[2][1]}
    if tag == "advcl":
        return {"adv": to_ir(t[2]), "args": to_ir(t[1])}
    if tag == "adv":
        return {"adv": to_ir(t[1])}
    if tag in ("g", "c"):
        return to_ir(t[1])
    raise ValueError(tag)


def flat(ir):
    """접속 구조를 평평하게: (A, B) 또는 C 와 A, (B 또는 C) 는 같은 IR. 접속어가 섞이면 마지막 접속어를 쓴다
    (한국어 법령의 "A, B 또는 C" 관행). 수식어가 어디에 걸리는지의 차이는 그대로 남는다."""
    if isinstance(ir, list):
        return [flat(x) for x in ir]
    if not isinstance(ir, dict):
        return ir
    ir = {k: flat(v) for k, v in ir.items()}
    if "conj" in ir:
        items, ops = [], []
        for x in ir["items"]:
            if isinstance(x, dict) and "conj" in x and not (set(x) - {"conj", "items"}):
                items.extend(x["items"]); ops.append(x["conj"])
            else:
                items.append(x)
        ops.append(ir["conj"])
        real = [o for o in ops if o != ","]
        ir = {"conj": real[-1] if real else ",", "items": items}
    return ir


def heads(ir):
    """핵심 명사 목록. 접속 구조면 각 항목의 핵심을 모은다."""
    if isinstance(ir, dict) and "conj" in ir:
        return [h for x in ir["items"] for h in heads(x)]
    return [ir["head"]] if isinstance(ir, dict) and "head" in ir else []


_PH_RX = re.compile(r"\x01(\d+)\x01")


def _sub_refs(obj, refs):
    if isinstance(obj, str):
        return _PH_RX.sub(lambda m: refs[int(m.group(1))], obj) if "\x01" in obj else obj
    if isinstance(obj, list):
        return [_sub_refs(x, refs) for x in obj]
    if isinstance(obj, dict):
        return {k: _sub_refs(v, refs) for k, v in obj.items()}
    return obj


def _gram(us):
    """문법 층: 단위 열 → 읽기. 단위 열이 같으면 결과가 같다."""
    trees, trunc = parse(us)
    if not trees:
        return {"ok": False, "why": "grammar", "readings": [], "heads": [], "truncated": False}
    irs = []
    for t in trees:
        x = flat(to_ir(t))
        if x not in irs:
            irs.append(x)
    return {"ok": True, "readings": irs, "heads": [heads(x) for x in irs], "truncated": trunc}


# 캐시 (#244). 출력 디렉터리 밖의 내용 주소 저장소(SQLite) 하나를 모든 빌드·조각·작업자가 함께 쓴다.
# 두 층으로 나눈다.
#   형태소 층: 템플릿 (body, 인용 수, 접두어) → 단위 열. 이름공간은 Kiwi·모델 버전과 단위 변환 코드.
#   문법 층: 단위 열 → 읽기. 이름공간은 문법 표와 파서 코드.
# 문법만 바뀌면 Kiwi 결과는 그대로 쓰고 문법 층만 다시 계산한다. 이름공간은 결과에 영향을 주는 코드의 소스로만
# 정해서, 이 파일의 주석이나 다른 함수를 고쳐도 캐시가 깨지지 않는다. 값은 JSON 이라 저장소를 읽어도 코드가 돌지 않는다.
# 작업자는 저장소를 직접 읽고 법령 하나마다 한 트랜잭션으로 쓴다. 주 프로세스는 캐시를 쥐지 않고,
# 프로세스 안에는 크기를 정한 LRU 만 둔다.
def _src_hash(*parts):
    h = hashlib.sha256()
    for x in parts:
        h.update((x if isinstance(x, str) else inspect.getsource(x)).encode())
        h.update(b"\0")
    return h.hexdigest()[:16]


_NS = None
def _namespaces():
    global _NS
    if _NS is None:
        try:
            import kiwipiepy_model
            model = kiwipiepy_model.__version__
        except Exception:
            model = "?"
        morph = _src_hash("morph", KIWI_VERSION, model, CONTEXT, repr(sorted(NOUN)), repr(sorted(CASE)), repr(sorted(VERB)),
                          repr(sorted(CONJ_WORDS)), _units_from_body)
        gram = _src_hash("gram", repr(BIN), repr(sorted(UNARY.items())), str(MAX_READINGS), _close, parse, to_ir, flat, heads, _gram)
        _NS = ("m" + morph, "g" + gram)
    return _NS


def default_store_path():
    """공유 캐시 경로. KLAW_KNP_CACHE 가 있으면 그것(off 면 끔), 없으면 사용자 캐시 디렉터리."""
    p = os.environ.get("KLAW_KNP_CACHE")
    if p is not None:
        return None if p.strip().lower() in ("", "off", "0", "none") else p
    base = os.environ.get("XDG_CACHE_HOME") or os.path.join(os.path.expanduser("~"), ".cache")
    return os.path.join(base, "klaw", "knp.sqlite")


class _Store:
    """명사구 캐시 저장소. fork 된 작업자는 자기 연결을 새로 연다(부모 연결은 쓰지도 닫지도 않는다)."""

    def __init__(self, path):
        self.path = path
        self.pid = None
        self.db = None
        self.pending = []
        self.inherited = []  # fork 로 물려받은 연결: 닫으면 부모의 잠금을 건드릴 수 있어 쥐고만 있는다

    def _conn(self):
        if self.pid != os.getpid():
            if self.db is not None:
                self.inherited.append(self.db)
            d = os.path.dirname(self.path)
            if d:
                os.makedirs(d, exist_ok=True)
            db = sqlite3.connect(self.path, timeout=300, isolation_level=None, check_same_thread=False)
            db.execute("PRAGMA journal_mode=WAL")
            db.execute("PRAGMA synchronous=NORMAL")
            db.execute("CREATE TABLE IF NOT EXISTS kv (ns TEXT NOT NULL, k TEXT NOT NULL, v TEXT NOT NULL, PRIMARY KEY (ns, k)) WITHOUT ROWID")
            self.db, self.pid, self.pending = db, os.getpid(), []
        return self.db

    def get(self, ns, k):
        r = self._conn().execute("SELECT v FROM kv WHERE ns=? AND k=?", (ns, k)).fetchone()
        return None if r is None else json.loads(r[0])

    def put(self, ns, k, v):
        if self.pid != os.getpid():
            self._conn()
        self.pending.append((ns, k, json.dumps(v, ensure_ascii=False, separators=(",", ":"))))

    def flush(self):
        if not self.pending or self.pid != os.getpid():
            return 0
        db, rows = self.db, self.pending
        self.pending = []
        db.execute("BEGIN IMMEDIATE")
        try:
            db.executemany("INSERT OR IGNORE INTO kv (ns, k, v) VALUES (?, ?, ?)", rows)
            db.execute("COMMIT")
        except BaseException:
            db.execute("ROLLBACK")
            raise
        return len(rows)


_STORE = None
STATS = {"lru": 0, "store_morph": 0, "store_gram": 0, "kiwi": 0, "gram": 0}


def open_store(path=None):
    """공유 캐시를 연다. path 가 없으면 default_store_path(). 열 수 없으면 경고하고 캐시 없이 계산한다(결과는 같다).
    fork 전에 불러도 된다: 연결은 처음 쓸 때 프로세스마다 연다."""
    global _STORE
    path = path or default_store_path()
    if not path:
        _STORE = None
        return None
    st = _Store(path)
    try:
        st._conn()
    except Exception as e:
        print(f"[주의] 명사구 캐시를 열 수 없어 캐시 없이 계산합니다: {type(e).__name__}: {e}", file=sys.stderr)
        _STORE = None
        return None
    _STORE = st
    return path


def close_store():
    global _STORE
    if _STORE is not None:
        _STORE.flush()
    _STORE = None


def flush():
    """작업자가 법령 하나를 끝낼 때 부른다: 새로 계산한 명사구를 한 트랜잭션으로 저장소에 쓴다."""
    return _STORE.flush() if _STORE is not None else 0


def _morph(body, n_refs, pfx):
    st = _STORE
    if st is not None:
        ns, k = _namespaces()[0], json.dumps([body, n_refs, pfx], ensure_ascii=False)
        hit = st.get(ns, k)
        if hit is not None:
            STATS["store_morph"] += 1
            u = hit["u"]
            return None if u is None else [tuple(x) for x in u]
    STATS["kiwi"] += 1
    us = _units_from_body(body, tuple(f"\x01{i}\x01" for i in range(n_refs)), pfx)
    if st is not None:
        st.put(ns, k, {"u": us})
    return us


def _gram_cached(us):
    st = _STORE
    if st is not None:
        ns, k = _namespaces()[1], json.dumps(us, ensure_ascii=False)
        hit = st.get(ns, k)
        if hit is not None:
            STATS["store_gram"] += 1
            return hit
    STATS["gram"] += 1
    res = _gram(us)
    if st is not None:
        st.put(ns, k, res)
    return res


_TEMPLATE_CACHE = OrderedDict()
_TEMPLATE_CACHE_MAX = 50000


def _analyze_body(body, n_refs, pfx="Qref"):
    key = (body, n_refs) if pfx == "Qref" else (body, n_refs, pfx)
    hit = _TEMPLATE_CACHE.get(key)
    if hit is not None:
        _TEMPLATE_CACHE.move_to_end(key)
        STATS["lru"] += 1
        return hit
    us = _morph(body, n_refs, pfx)
    if us is None:
        res = {"ok": False, "why": "morph", "readings": [], "heads": [], "truncated": False}
    else:
        res = _gram_cached(us)
    _TEMPLATE_CACHE[key] = res
    if len(_TEMPLATE_CACHE) > _TEMPLATE_CACHE_MAX:
        _TEMPLATE_CACHE.popitem(last=False)
    return res


@lru_cache(maxsize=20000)
def analyze(text):
    """명사구 문자열 → {'ok', 'readings': [IR], 'heads': [[...]], 'truncated'}"""
    body, refs, pfx = _template_of(text)
    res = _analyze_body(body, len(refs), pfx)
    if not refs or not res["ok"]:
        return res
    return {
        "ok": True,
        "readings": _sub_refs(res["readings"], refs),
        "heads": _sub_refs(res["heads"], refs),
        "truncated": res["truncated"],
    }

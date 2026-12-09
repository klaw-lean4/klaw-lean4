"""3단계 — 파서: 토큰열 → 공통 IR.

문장 골격 문법 (CFG, 괄호 중첩 때문에 정규 문법으로는 부족):

  Provision := Sentence+
  Sentence  := Clause ( DANSEO Clause )? END?
  Clause    := Prefix* Core Ending
  Prefix    := Override | Condition | Scope
  Override  := Tok* (…에도) '불구하고'                 → 명시적 특별규정(우선) 관계
  Condition := Tok* ('경우' | '때') (에는|에도|에만)?   → 요건
  Scope     := Tok* (…에 관하여는 | …에 대하여는)
  Core      := Tok*            (주체 = 최상위 첫 '-은/-는' 어절)
  Group     := LP Tok* RP      (괄호: 별칭정의·제외·포함·주석으로 분류, 앞 토큰에 붙임)
  Ending    := 닫힌 집합의 양상 어미 (MODALITY 표)

호·목:
  Item      := Clause | Phrase   (나열 항목은 명사구·요건구일 수 있음)

이 단계에서 행위·대상 같은 문장 안쪽 구는 '불투명 원자'(opaque)로 남긴다.
안쪽 구의 분해(GLR)는 다음 단계. 그래도 IR은 완결된 논리 형태다:
  (조건 ∧ ¬예외) → 양상(주체, 원자)
"""
from functools import lru_cache
import re
from lexer import lex, stray_refs, Tok
import lexicon

# (이름, 정규식) — 위에서부터 먼저 맞는 것을 쓴다
MODALITY = [
    ("NEG_PROVISO", r"그러하지\s?아니하다$"),
    ("PROHIBIT", r"(?:서는|어서는|아서는|여서는)\s?(?:아니|안)\s?된다$|지\s?못한다$|지\s?아니하여야\s?한다$"),
    ("OBLIGE", r"(?:야|여야)\s?한다$"),
    ("CANNOT", r"수\s?없다$"),
    ("PERMIT", r"수\s?있다$"),
    ("DELEGATE", r"(?:령|규칙|조례|고시|훈령|예규|정관|규정|회칙|규약|지침)(?:으로|로)\s?(?:따로\s?)?정한다$|정하는\s?바에\s?(?:따른다|의한다)$"),
    ("DEFINE", r"(?:말한다|본다|간주한다|(?:이)?라\s?한다|추정한다)$"),
    ("DISAPPLY", r"적용하지\s?아니한다$|적용되지\s?아니한다$"),
    ("APPLY_MUTATIS", r"준용한다$"),
    ("APPLY", r"적용한다$|적용된다$"),
    ("FOLLOW", r"(?:따른다|의한다)$"),
    ("EFFECT", r"효력(?:을|이)\s?(?:잃는다|있다|없다|발생한다|상실한다)$"),
    ("DELEGATE_PERSON", r"(?:이|가|은|는)\s?(?:따로\s?)?정한다$"),
    ("ESTABLISH", r"둔다$|설치한다$"),
    ("DECL", r"다$"),
]
MOD_RE = [(k, re.compile(p)) for k, p in MODALITY]

COND_END = re.compile(r"^(?:경우|때)(?:에는|에도|에만|에|에는\s?)?$|(?:경우|때)(?:에는|에도|에만)$")
SCOPE_END = re.compile(r"(?:관하여는|대하여는|관해서는|관하여도|대하여도)$")
SUBJ = re.compile(r"(?:은|는)$")
NOT_SUBJ = re.compile(r"(?:에는|에서는|으로는|로는|와는|과는|하여는|에게는|까지는|부터는|외에는|이외에는|다음은|경우는|때는|하고는|에도는)$")
EMBED_DELEG = re.compile(r"([가-힣ㆍ]*(?:대통령령|총리령|부령|령|규칙|조례|고시|훈령|예규|정관))(?:으로|로)\s?(?:따로\s?)?정하(?:는|여|고|며|되|ㄴ|도록)")
ENUM = re.compile(r"다음\s?각\s?(?:호|목)|각\s?호의|각\s?목의|다음과\s?같다|다음의\s?(?:어느|각)")
_GROUP_BELOW_RX = re.compile(r"이하\s?")
_GROUP_ALIAS_RX = re.compile(r"(?:이)?라\s?한다|라고\s?한다|라\s?하되|이라\s?하고|라\s?하고")
_GROUP_EXCL_RX = re.compile(r"제외한다$|제외하며|제외하고")
_GROUP_INCL_RX = re.compile(r"포함한다$|포함하며|포함하고")
_GROUP_GLOSS_RX = re.compile(r"말한다$")
_DELEG_AUTH_RX = re.compile(r"([가-힣ㆍ]+?)(?:으로|로)\s?(?:따로\s?)?정한다$|([가-힣ㆍ]+?)(?:으로|로)\s?정하는\s?바에")
_THIS_CASE_RX = re.compile(r"^이\s?경우")


def surface(toks):
    return " ".join(t.text + t.josa if t.josa else t.text for t in toks)


class ParseError(Exception):
    def __init__(self, code, detail=""):
        super().__init__(code); self.code = code; self.detail = detail


def group_parens(toks):
    """괄호를 짝지어 트리로. 반환: 최상위 토큰열(괄호는 'GROUP' 토큰으로 접힘)."""
    stack = [[]]
    for t in toks:
        if t.kind == "LP":
            stack.append([])
        elif t.kind == "RP":
            if len(stack) == 1:
                raise ParseError("PAREN_UNBALANCED", "닫는 괄호 과다")
            inner = stack.pop()
            stack[-1].append(Tok("GROUP", "(…)", v=inner, josa=t.josa, pos=t.pos))
        else:
            stack[-1].append(t)
    if len(stack) != 1:
        raise ParseError("PAREN_UNBALANCED", "여는 괄호 과다")
    return stack[0]


def classify_group(inner):
    s = surface([t for t in inner if t.kind != "GROUP"])
    q = [t for t in inner if t.kind == "Q"]
    if q and _GROUP_BELOW_RX.search(s) and _GROUP_ALIAS_RX.search(s):
        return {"kind": "ALIAS", "terms": [t.v for t in q]}
    if _GROUP_EXCL_RX.search(s):
        return {"kind": "EXCLUDE", "text": s}
    if _GROUP_INCL_RX.search(s):
        return {"kind": "INCLUDE", "text": s}
    if _GROUP_GLOSS_RX.search(s):
        return {"kind": "GLOSS", "text": s}
    return {"kind": "NOTE", "text": s}


def refs_in(toks, role, out, ctx_tail=None):
    prev = None
    for i, t in enumerate(toks):
        if t.kind == "GROUP":
            refs_in(t.v, f"{role}/paren{t.pos}", out)  # 괄호마다 고유 id (위치)
        elif t.kind in ("REF", "LAW", "SELF", "SAME", "STRUCT", "FORM", "LAWNO"):
            pk = None
            if prev is not None:
                pk = {"kind": prev.kind, "text": prev.text, "josa": prev.josa}
            out.append({"kind": t.kind, "text": t.text, "v": t.v, "josa": t.josa, "role": role, "pos": t.pos, "prev": pk})
        if t.kind not in ("GROUP",):
            prev = t


@lru_cache(maxsize=65536)
def _classify_ending_tail(tail):
    last_w = tail.rsplit(" ", 1)[-1] if tail else ""
    for k, rx in MOD_RE:
        if rx.search(tail):
            return k, last_w
    return None, last_w


def classify_ending(toks):
    s = " ".join(t.text + t.josa if t.josa else t.text for t in toks if t.kind != "GROUP").rstrip(". ")
    if not s:
        return None, ""
    parts = s.rsplit(" ", 4)
    tail = " ".join(parts[-4:]) if len(parts) > 4 else s
    return _classify_ending_tail(tail)


_SCOPE_KINDS = frozenset(("WORD", "REF", "LAW", "SELF", "SAME", "GROUP"))
_SUBJ_KINDS = frozenset(("WORD", "LAW", "REF", "SELF", "SAME", "Q", "GROUP"))


def parse_clause(toks, want_ending=True):
    """Clause := Prefix* Core Ending."""
    top = toks
    n_top = len(top)
    prefixes, cur = [], []
    # 접두 요건/특별규정 분리 (최상위에서만)
    for idx, t in enumerate(top):
        cur.append(t)
        w = t.text + t.josa if t.josa else t.text
        tk = t.kind
        if tk == "WORD":
            if w == "불구하고" and idx > 0:
                prefixes.append({"kind": "OVERRIDE", "toks": cur[:-1]}); cur = []
                continue
            if idx < n_top - 1 and w and w[-1] in "우때에는도만 " and COND_END.search(w):
                prefixes.append({"kind": "COND", "toks": cur}); cur = []
                continue
        if idx < n_top - 1 and tk in _SCOPE_KINDS and w and w[-1] in "는도" and SCOPE_END.search(w):
            prefixes.append({"kind": "SCOPE", "toks": cur}); cur = []
    core = cur
    modality, last = classify_ending(core) if core else (None, "")
    if want_ending and not modality:
        raise ParseError("ENDING_UNKNOWN", last)
    # 주체: 마지막 접두부 뒤, 핵심부의 첫 '-은/-는' 어절
    subject = None
    for t in core:
        if t.kind in _SUBJ_KINDS:
            w = t.text + t.josa if t.josa else t.text
            if w and w[-1] in ("은", "는") and not NOT_SUBJ.search(w):
                subject = w
                break
    refs = []
    for p in prefixes:
        refs_in(p["toks"], p["kind"].lower(), refs)
    refs_in(core, "core", refs)
    groups = []

    def collect_groups(ts):
        prev = None
        for t in ts:
            if t.kind == "GROUP":
                g = classify_group(t.v)
                g["attach"] = None if prev is None else {"kind": prev.kind, "text": prev.text, "v": prev.v if prev.kind in ("LAW", "REF", "SELF") else None}
                groups.append(g); collect_groups(t.v)
            else:
                prev = t
    collect_groups(toks)
    text = surface(core)
    full_surf = text if not prefixes else surface(toks)
    if modality == "DECL":
        decl_class = lexicon.refine(text)
        if decl_class:
            modality = decl_class
    node = {
        "modality": modality,
        "verb": last,
        "subject": subject,
        "prefixes": [{"kind": p["kind"], "text": surface(p["toks"])} for p in prefixes],
        "core": text,
        "refs": refs,
        "groups": groups,
        "enum": bool(("다음" in full_surf or "각" in full_surf) and ENUM.search(full_surf)),
    }
    if modality == "DEFINE":
        for t in core:
            if t.kind == "Q":
                node["term"] = t.v
                break
    elif modality == "DELEGATE":
        m = _DELEG_AUTH_RX.search(text)
        node["authority"] = (m.group(1) or m.group(2)) if m else None
    elif modality == "DELEGATE_PERSON":
        node["authority"] = subject
    node["embedded_delegations"] = [m.group(1) for m in EMBED_DELEG.finditer(full_surf)] if "정하" in full_surf else []
    return node


def split_sentences(top):
    """최상위 END 기준 문장 분리, 각 문장 안 DANSEO 기준 본문/단서 분리."""
    sents, cur = [], []
    for t in top:
        if t.kind == "END":
            if cur:
                sents.append(cur); cur = []
        else:
            cur.append(t)
    if cur:
        sents.append(cur)
    return sents


def parse_unit(u):
    """반환: {"id","level","status","kind",...}. status: ok | fail | skip"""
    res = {"id": u["id"], "law": u["law"], "level": u["level"]}
    text = u["text"]
    if u.get("deleted"):
        res.update(status="ok", kind="DELETED"); return res
    if not text:
        res.update(status="skip", kind="HEADER"); return res
    try:
        toks = lex(text)
        bad = stray_refs(toks)
        if bad:
            raise ParseError("LEX_STRAY_REF", " ".join(bad[:3]))
        top = group_parens(toks)
        sents = split_sentences(top)
        merged = []
        for s in sents:
            if merged and s and s[0].kind == "DANSEO":
                merged[-1] = merged[-1] + s
            else:
                merged.append(s)
        sents = merged
        out = []
        for si, s in enumerate(sents):
            parts, cur = [], []
            for t in s:
                if t.kind == "DANSEO":
                    parts.append(cur); cur = []
                else:
                    cur.append(t)
            parts.append(cur)
            is_item = u["level"] in ("호", "목")
            main = parse_clause(parts[0], want_ending=not is_item)
            rel = "MAIN"
            first = surface(parts[0][:2])
            if si > 0 and _THIS_CASE_RX.match(first):
                rel = "THIS_CASE"
            elif si > 0:
                rel = "NEXT"
            sent = {"rel": rel, "main": main, "provisos": []}
            for p in parts[1:]:
                if not p:
                    raise ParseError("PROVISO_EMPTY")
                try:
                    sent["provisos"].append(parse_clause(p, want_ending=True))
                except ParseError as e:
                    raise ParseError("PROVISO_" + e.code, e.detail)
            out.append(sent)
        if not out:
            raise ParseError("EMPTY")
        kind = "CLAUSE"
        if u["level"] in ("호", "목") and not out[0]["main"]["modality"]:
            kind = "ITEM"
        res.update(status="ok", kind=kind, sentences=out)
    except ParseError as e:
        res.update(status="fail", code=e.code, detail=e.detail, text=text[:200])
    return res

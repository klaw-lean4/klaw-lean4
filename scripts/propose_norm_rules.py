#!/usr/bin/env python3
"""읽지 못한 문장에서 표기 규칙 갱신안을 받아 게이트로 거른다 (#273). 빌드가 부르지 않는 개발 도구다.

    python3 scripts/propose_norm_rules.py propose --build OUT/law --work DIR [--limit N]   # LLM 에 물어 DIR/proposals.jsonl
    python3 scripts/propose_norm_rules.py propose ... --no-llm                             # 빈도표만으로 낸 안(비교 기준)
    python3 scripts/propose_norm_rules.py gate    --build OUT/law --work DIR [--accept]    # 게이트. --accept 면 ksem/norm_rules.json 에 쓴다

LLM 은 OpenAI 호환 서버다. 주소와 토큰은 환경변수 OPENAI_BASE_URL, OPENAI_API_KEY 로만 받고 어디에도 남기지 않는다.
LLM 은 안을 낼 뿐이다. 받아들이는 것은 아래 게이트이고, 빌드는 받아들인 표(데이터)만 읽는다.

게이트:
  1. knorm.why_not: 띄어쓰기·마침표·따옴표 말고는 글자가 같다(낱말·숫자·괄호를 바꾸는 안은 떨어진다)
     명사는 활용형·조건 꼴이 아니다
  2. 읽히는 문장의 증거: 명사는 '낱말+조사'('역할을')가 --min-noun 번 이상 나온다.
     표기 규칙의 find 는 새로 읽히는 문장보다 흔하면 안 된다(흔한 표기를 '틀린 표기' 로 보는 안을 막는다)
  3. 그 규칙 하나로 새로 읽히는 문장이 --min-gain 개 이상이다
  4. 양상이 원문과 맞는다: 새로 읽힌 IR 의 양상이 허용인데 원문에 부정이 있는 것 등은 세어 떨어뜨린다
물을 문장은 읽히는 문장의 어절 빈도표로 먼저 추린다(suspects): 명사 품사가 없는데 조사를 달고 쓰이는 낱말, 나누거나 붙이면 흔한 어절이 되는 곳.
이미 읽히던 문장의 IR 은 바뀔 수 없다: 문장층은 읽지 못한 문장에만 표를 적용한다(ksem._retry, 시험 tests/test_norm_rules.py).
"""
import argparse, glob, hashlib, json, os, re, sys, unicodedata, urllib.parse, urllib.request
from collections import Counter, defaultdict
from concurrent.futures import ThreadPoolExecutor
from multiprocessing import Pool

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, os.path.join(ROOT, "ksem"))
import knorm, ksem

MIN_WORD = 50  # 띄거나 붙여서 생긴 말이 읽히는 문장에 이만큼은 나와야 한다
JOSA = ("을", "를")  # 명사 뒤에만 붙는 조사. '의'·'에는' 은 부사와 조사 뒤에도 붙는다('각각의', '기관에서의')
SCHEMA = {"type": "object", "required": ["rules", "nouns"], "properties": {"nouns": {"type": "array", "maxItems": 12, "items": {"type": "string"}}, "rules": {"type": "array", "maxItems": 12, "items": {
    "type": "object", "required": ["find", "to"], "properties": {"find": {"type": "string"}, "to": {"type": "string"}}}}}}
PROMPT = """다음은 대한민국 법령 문장 가운데 파서가 읽지 못한 것입니다. 두 가지만 찾으세요.

[nouns] 문장에서 명사로 쓰였는데 관형어·부사·동사 활용형처럼 보이는 어절. 문장에 조사 없이 그대로 있는 어절이어야 합니다.
예: "주식의 분할 또는 병합"의 "분할", "대학 간 역할 및 기능"의 "역할", "상호 또는 대표자의 변경"의 "상호"

[rules] 띄어쓰기나 마침표·따옴표가 표준 표기와 다른 곳.
- find: 문장에 있는 그대로의 짧은 글(한 어절에서 세 어절, 한글 두 자 이상). to: 바로잡은 글.
- 글자를 바꾸거나 더하거나 빼지 마세요. 띄어쓰기와 마침표·따옴표만 바꿀 수 있습니다.
- 숫자, 괄호, 쉼표는 건드리지 마세요. 고칠 곳이 없으면 빈 목록을 주세요.
- 근거는 「한글 맞춤법」과 법제처 「알기 쉬운 법령 정비기준」입니다.
  1) 조사는 앞말에 붙인다(제41항): "사업자 는" → "사업자는"
  2) 의존 명사는 띈다(제42항): "할수 있다" → "할 수 있다", "신청한자는" → "신청한 자는", "필요한때" → "필요한 때"
  3) 및·또는·겸·내지는 띈다(제45항): "법인또는" → "법인 또는". '소유자등'의 '등'은 약칭일 수 있으니 고치지 마세요.
  4) 보조 용언은 띈다(제47항): "신고하여야한다" → "신고하여야 한다", "하지아니한다" → "하지 아니한다"
  5) 중·내·외·전·후·이상·이하·미만·이내는 띈다: "기간내에" → "기간 내에"
  6) '아니 된다'는 띄고 '아니하다'는 붙인다. 한 낱말이 끊긴 것은 붙인다: "허가하 여" → "허가하여"
  7) 명사끼리 이어진 전문용어(영업정지, 건축허가)는 붙여 써도 되니 고치지 마세요.
찾은 것이 없으면 빈 목록을 주세요.

문장:
"""


_OK_RX, _FAIL_RX = re.compile(r'"ok": ?true'), re.compile(r'"ok": ?false')  # sem/ 은 공백 없는 JSON 이다


def rows(build, want_ok):
    for f in sorted(glob.glob(os.path.join(build, "sem", "*.jsonl"))):
        with open(f, encoding="utf-8") as fh:
            for line in fh:
                if bool(_FAIL_RX.search(line)) == want_ok:
                    continue
                r = json.loads(line)
                if bool(r.get("ok")) == want_ok and r.get("text"):
                    yield r


def failures(build, work):
    """읽지 못한 문장(되풀이는 한 번, 몇 번 나왔는지 셈). 한 번 모으면 work 에 둔다."""
    p = os.path.join(work, "failures.jsonl")
    if not os.path.exists(p):
        n, first = Counter(), {}
        for r in rows(build, False):
            n[r["text"]] += 1
            first.setdefault(r["text"], r)
        with open(p + ".tmp", "w", encoding="utf-8") as f:
            for t, k in sorted(n.items(), key=lambda x: (-x[1], x[0])):
                r = first[t]
                f.write(json.dumps({"text": t, "count": k, "reason": r.get("reason"), "law": r.get("law"), "art": r.get("art"),
                                    "unit": r.get("unit")}, ensure_ascii=False) + "\n")
        os.replace(p + ".tmp", p)
    return [json.loads(x) for x in open(p, encoding="utf-8")]


def holds(rule, text):
    """규칙이 이 문장에 걸리는가."""
    if "noun" in rule:
        return rule["noun"] in text.replace(",", " ").split()
    return isinstance(rule.get("find"), str) and bool(rule["find"]) and rule["find"] in text


def name(rule):
    return "N:" + rule["noun"] if "noun" in rule else rule["find"]


def bad_form(rule):
    return knorm.why_not_noun(rule["noun"]) if "noun" in rule else knorm.why_not(rule["find"], rule["to"])


class BadAnswer(Exception):
    pass


def ask(texts, model, cache):
    """문장 묶음 → 규칙 안. 답은 cache 에 남겨 같은 묶음을 다시 묻지 않는다."""
    body = PROMPT + "\n".join(f"{i + 1}. {t}" for i, t in enumerate(texts))
    key = hashlib.sha256((model + body).encode()).hexdigest()[:24]
    p = os.path.join(cache, key + ".json")
    if os.path.exists(p):
        return json.load(open(p, encoding="utf-8"))
    base_url = os.environ.get("OPENAI_BASE_URL", "").strip()
    if not base_url:
        raise SystemExit("[propose] OPENAI_BASE_URL 환경변수가 설정되지 않았습니다")
    req = urllib.request.Request(base_url.rstrip("/") + "/chat/completions", data=json.dumps({
        "model": model, "temperature": 0, "seed": 42, "max_tokens": 4000, "messages": [{"role": "user", "content": body}],
        "response_format": {"type": "json_schema", "json_schema": {"name": "rules", "schema": SCHEMA, "strict": True}},
    }).encode(), headers={"Content-Type": "application/json", "Authorization": "Bearer " + os.environ.get("OPENAI_API_KEY", "")})
    with urllib.request.urlopen(req, timeout=300) as res:
        text = json.load(res)["choices"][0]["message"].get("content") or ""
    try:
        ans = json.loads(text)
        got = [{"find": r["find"], "to": r["to"]} for r in ans["rules"]] + [{"noun": w} for w in ans["nouns"] if isinstance(w, str)]
    except (ValueError, KeyError, TypeError):
        raise BadAnswer  # 길이에서 잘린 답 등. '안이 없음' 과 섞이지 않게 실패로 세고 남기지 않는다
    with open(p + ".tmp", "w", encoding="utf-8") as f:
        json.dump(got, f, ensure_ascii=False)
    os.replace(p + ".tmp", p)
    return got


def _words(files):
    c = Counter()
    for f in files:
        with open(f, encoding="utf-8") as fh:
            for line in fh:
                if _OK_RX.search(line):
                    c.update((json.loads(line).get("text") or "").split())
    return c


def vocab(build, work, jobs):
    """읽히는 문장의 어절 빈도. 한 번 세면 work 에 둔다."""
    p = os.path.join(work, "vocab.json")
    if not os.path.exists(p):
        files, c = sorted(glob.glob(os.path.join(build, "sem", "*.jsonl"))), Counter()
        with Pool(jobs) as pool:
            for x in pool.imap_unordered(_words, [files[i:i + 200] for i in range(0, len(files), 200)]):
                c.update(x)
        with open(p + ".tmp", "w", encoding="utf-8") as f:
            json.dump(c, f, ensure_ascii=False)
        os.replace(p + ".tmp", p)
    return Counter(json.load(open(p, encoding="utf-8")))


def noun_uses(v, w):
    return sum(v[w + j] for j in JOSA)


def suspects(text, v, min_noun):
    """이 문장에서 표기나 품사를 잘못 읽었을 만한 곳 → 규칙 모양. 빈도표만 본다."""
    out, ws = [], text.replace(",", " ").split()
    for w in ws:
        if not knorm.why_not_noun(w) and all(t != "N" for t, _ in ksem._tags_cached(w)[0]) and noun_uses(v, w) >= min_noun:
            out.append({"noun": w})
    for w in ws:  # 어문 규범의 조항이 정한 자리(의존 명사, 등·및, 보조 용언, 중·내·전·후). 붙은 표기가 흔해도 찾는다
        if len(w) >= 3 and re.fullmatch(r"[가-힣]+", w):
            for i in range(1, len(w)):
                x = {"find": w, "to": w[:i] + " " + w[i:]}
                b = knorm.basis(x["find"], x["to"])
                if b and b != ["맞춤법 제2항"] and not bad_form(x) and all(v[y] >= MIN_WORD for y in knorm.need_words(x["find"], x["to"])):
                    out.append(x)
                    break
    for w in ws:  # 붙은 어절: 말뭉치에 거의 없고, 나누면 둘 다 흔하다
        if len(w) >= 4 and v[w] < 3 and re.fullmatch(r"[가-힣]+", w):
            cut = max(range(2, len(w) - 1), key=lambda i: min(v[w[:i]], v[w[i:]]))
            if min(v[w[:cut]], v[w[cut:]]) >= 300:
                x = {"find": w, "to": w[:cut] + " " + w[cut:]}
                if not bad_form(x):
                    out.append(x)
    for x, y in zip(ws, ws[1:]):  # 끊긴 어절: 붙이면 흔하고, 한쪽은 홀로 거의 쓰이지 않는다
        if re.fullmatch(r"[가-힣]+", x + y) and v[x + y] >= 100 and min(v[x], v[y]) < 5 and x + " " + y in text:
            if not bad_form({"find": x + " " + y, "to": x + y}):
                out.append({"find": x + " " + y, "to": x + y})
    for ch in sorted(set(re.findall(r"(?<=[가-힣])[\uff01-\uff5e]", text))):
        out.append({"find": ch, "to": ". " if ch == "．" else unicodedata.normalize("NFKC", ch)})
    return out


def propose(a):
    cache = os.path.join(a.work, "answers")
    os.makedirs(cache, exist_ok=True)
    fs = [f for f in failures(a.build, a.work) if 8 <= len(f["text"]) <= 300 and not re.search(r"[─-╿]|\[수식\]", f["text"])]
    v, picked, hints = vocab(a.build, a.work, a.jobs), [], {}
    for f in fs:  # 같은 낱말·표기는 문장 둘까지만 묻는다
        new = [x for x in suspects(f["text"], v, a.min_noun) if len(hints.get(name(x), ())) < 2]
        for x in new:
            hints.setdefault(name(x), []).append((x, f))
        if new:
            picked.append(f)
    print(f"[propose] 읽지 못한 글 {len(fs)}개에서 의심되는 곳 {len(hints)}가지, 물을 문장 {len(picked)}개", flush=True)
    if a.no_llm:
        with open(os.path.join(a.work, "proposals.jsonl"), "w", encoding="utf-8") as f:
            for k in sorted(hints):
                x, src = hints[k][0]
                f.write(json.dumps({**x, "by": "vocab", "src": {q: src[q] for q in ("law", "art", "text")}}, ensure_ascii=False) + "\n")
        return 0
    if not os.environ.get("OPENAI_BASE_URL", "").strip():
        raise SystemExit("[propose] OPENAI_BASE_URL 환경변수가 설정되지 않았습니다")
    ask_from = fs if a.all else picked
    fs = ask_from[: a.limit] if a.limit else ask_from
    batches = [fs[i:i + a.batch] for i in range(0, len(fs), a.batch)]
    found, errors, done = defaultdict(list), 0, 0

    def one(b):
        try:
            return b, ask([f["text"] for f in b], a.model, cache), None
        except (OSError, BadAnswer) as e:
            return b, [], type(e).__name__  # 주소가 든 메시지는 남기지 않는다
    with ThreadPoolExecutor(a.parallel) as ex:
        for b, got, err in ex.map(one, batches):
            done += 1
            errors += bool(err)
            for r in got:
                src = next((f for f in b if holds(r, f["text"])), None)
                if src:  # 문장에 없는 글을 지어낸 안은 버린다
                    found[json.dumps(r, ensure_ascii=False)].append(src)
            if done % 50 == 0:
                print(f"[propose] 묶음 {done}/{len(batches)}, 안 {len(found)}개, 실패 {errors}", flush=True)
    with open(os.path.join(a.work, "proposals.jsonl"), "w", encoding="utf-8") as f:
        for r, src in sorted(found.items(), key=lambda x: (-len(x[1]), x[0])):
            f.write(json.dumps({**json.loads(r), "by": a.model, "src": {k: src[0][k] for k in ("law", "art", "text")}}, ensure_ascii=False) + "\n")
    print(f"[propose] 문장 {len(fs)}, 묶음 {len(batches)}, 답을 못 받은 묶음 {errors}, 서로 다른 안 {len(found)}")
    return 1 if errors else 0


NEG_RX = re.compile(r"없|아니|않|못|금지")


def _try(task):
    """규칙 하나를 실패 문장들에 적용. 새로 읽힌 (문장, 건수, 양상들)."""
    rule, texts = task
    knorm.TABLE = knorm.Table([], [rule]) if "noun" in rule else knorm.Table([rule])
    out = []
    for text, unit, count in texts:
        if unit in ("item", "mok"):
            ok_i, r_i = ksem.analyze_item(text)
            res = [r_i] if ok_i else []
        else:
            res = ksem.analyze_text(text)
        if res and all(r.get("ok", True) for r in res) and any(r.get("norm") for r in res):
            out.append((text, count, sorted({i.get("mod") for r in res for i in r.get("ir", [])})))
    return name(rule), out


def _prep_match(rules):
    """규칙 목록을 문장 매칭용 색인(명사 집합, 1글자 find, 2글자 접두사 버킷)으로 묶는다."""
    nouns = {p["noun"] for p in rules if "noun" in p}
    finds_1 = [p["find"] for p in rules if isinstance(p.get("find"), str) and len(p["find"]) == 1]
    by_pre = defaultdict(list)
    for p in rules:
        f = p.get("find")
        if isinstance(f, str) and len(f) >= 2:
            by_pre[f[:2]].append(f)
    return nouns, finds_1, by_pre


def _matched_names(text, nouns, finds_1, by_pre):
    """holds(rule, text) 가 참인 규칙 이름 집합."""
    hit = set()
    if nouns:
        for w in text.replace(",", " ").split():
            if w in nouns:
                hit.add("N:" + w)
    for c in finds_1:
        if c in text:
            hit.add(c)
    if by_pre:
        for i in range(len(text) - 1):
            cand = by_pre.get(text[i:i + 2])
            if cand:
                for c in cand:
                    if c in text:
                        hit.add(c)
    return hit


def judge(props, fails, seen_ok, vocab_, min_gain, min_noun, jobs):
    """안마다 (받음?, 까닭, 새로 읽힌 문장). 순서가 정해져 있어 같은 입력이면 같은 결과."""
    verdict, kept, seen = [], [], {}
    for p in props:
        why = bad_form(p)
        if not why and name(p) in seen:
            why = "같은 규칙이 이미 있음"
        if not why and "noun" in p and seen_ok[name(p)] < min_noun:
            why = "읽히는 문장에서 명사로 쓰인 증거가 모자람"
        if not why and "find" in p:
            rare = [w for w in knorm.need_words(p["find"], p["to"]) if vocab_[w] < MIN_WORD]
            if rare:
                why = "읽히는 문장에서 낱말로 흔히 쓰이지 않는 말이 생김"
        if why:
            verdict.append((p, why, []))
            continue
        seen[name(p)] = p
        kept.append(p)
    by_rule = defaultdict(list)
    if kept:
        nouns, finds_1, by_pre = _prep_match(kept)
        for f in fails:
            rec = (f["text"], f["unit"], f["count"])
            for k in _matched_names(f["text"], nouns, finds_1, by_pre):
                by_rule[k].append(rec)
    todo = [(p, by_rule[name(p)]) for p in kept]
    with Pool(jobs) as pool:
        got = dict(pool.imap_unordered(_try, todo, chunksize=4))
    for p, _ in todo:
        new = got[name(p)]
        gain, why = sum(n for _, n, _ in new), None
        bad = [t for t, _, mods in new if "PERM" in mods and len(mods) == 1 and NEG_RX.search(t[-12:])]
        if gain < min_gain:
            why = f"새로 읽히는 문장이 {gain}개"
        elif bad:
            why = "부정이 있는 문장이 허용으로 읽힘"
        elif "find" in p and len(p["find"]) > 1 and {"맞춤법 제2항", "맞춤법 제2항 한 낱말"} & set(knorm.basis(p["find"], p["to"])) and seen_ok[name(p)] > gain:
            why = f"이미 읽히는 문장에 더 흔한 표기({seen_ok[name(p)]}회)"
        verdict.append((p, why, new))
    return verdict


class Dict:
    """우리말샘(국립국어원) 찾기. 환경변수 OPENDICT_API_KEY 가 있을 때만 쓴다(https://opendict.korean.go.kr/service/openApiInfo). 답은 work/dict.json 에 두어 같은 낱말을 다시 묻지 않는다.
    품사와 낱말 경계만 본다. 뜻풀이는 남기지 않는다(CC BY-SA 2.0 KR)."""
    URL = "https://opendict.korean.go.kr/api/search"

    def __init__(self, work):
        self.key, self.path = os.environ.get("OPENDICT_API_KEY"), os.path.join(work, "dict.json")
        self.got = json.load(open(self.path, encoding="utf-8")) if os.path.exists(self.path) else {}

    def look(self, w):
        """[(표제어 표기, 품사)]. 표기의 '-' 는 한 낱말 안의 경계, '^' 는 붙여 써도 되는 구, 빈칸은 띄어 쓰는 구."""
        if w not in self.got:
            q = urllib.parse.urlencode({"key": self.key, "q": w, "req_type": "json", "part": "word", "advanced": "y", "method": "exact", "num": 100})
            try:
                with urllib.request.urlopen(f"{os.environ.get('OPENDICT_URL', self.URL)}?{q}", timeout=30) as res:
                    d = json.load(res)
            except (OSError, ValueError) as e:
                raise SystemExit(f"[gate] 우리말샘 찾기 실패: {type(e).__name__}") from None   # 주소에 키가 있어 원래 오류를 찍지 않는다
            if "channel" not in d:   # 020 등록되지 않은 키, 021 일시 중지 등. '사전에 없음' 과 섞이지 않게 멈춘다
                raise SystemExit(f"[gate] 우리말샘 오류: {json.dumps(d, ensure_ascii=False)[:200].replace(self.key, '<key>')}")
            ch = d["channel"]
            as_list = lambda x: x if isinstance(x, list) else [x]
            self.got[w] = sorted({(i["word"], s.get("pos") or "") for i in as_list(ch.get("item", [])) for s in as_list(i["sense"]) if s.get("type") != "방언"})
            with open(self.path, "w", encoding="utf-8") as f:
                json.dump(self.got, f, ensure_ascii=False, indent=0, sort_keys=True)
        return [tuple(x) for x in self.got[w]]

    def why_not(self, p):
        if "noun" in p:
            pos = {x for _, s in self.look(p["noun"]) for x in s.split("·")}
            # '각각 별표 12에 의한 사항을' 의 '각각' 은 부사다. 명사로 읽으면 뒤의 명사구에 묶여 목적어의 범위가 틀어진다
            return "사전에 명사로 없음" if "명사" not in pos else "사전에 부사로도 있음" if "부사" in pos else None
        for kind, x, y in knorm.edits(p["find"], p["to"]):
            if kind != "띔" or knorm._article(kind, x, y)[0] != "맞춤법 제2항" or x == "수":
                continue
            stems = [y] + [y[:-len(m.group())] for m in [re.search(r"(?:에서|에게|으로|[을를은는이가의에로와과도만])$", y)] if m and len(y) - len(m.group()) > 1]
            if any(not re.search(r"[ ^]", w) for s in stems for w, _ in self.look(x + s)):
                return "사전에 한 낱말로 있음"
            if not any(self.look(s) for s in stems):
                return "나눈 말이 사전에 없음"
        return None


def still_failing(f):
    """지금 문법(표 없이)으로도 읽지 못하는가. 기준 빌드가 옛 문법이면 이미 고쳐진 문장이 섞여 있다."""
    knorm.TABLE = knorm.Table([])
    if f["unit"] in ("item", "mok"):
        return not ksem.analyze_item(f["text"])[0]
    return any(not r["ok"] for r in ksem.analyze_text(f["text"]))


def evidence(build, props, v):
    """읽히는 문장에서: 명사는 '낱말+조사' 어절 수(빈도표), 표기 규칙은 find 가 나온 문장 수."""
    n = Counter({name(p): noun_uses(v, p["noun"]) for p in props if "noun" in p})
    finds = [p["find"] for p in props if "find" in p]
    one = [f for f in finds if " " not in f]      # 한 어절은 빈도표로 된다
    n.update({f: v[f] for f in one})
    # 여러 어절: 가장 드문 어절의 빈도가 위 한계다. 그것이 작으면 말뭉치를 다시 훑지 않는다
    cap = {f: min(v[w] for w in f.split()) for f in finds if " " in f}
    n.update({f: k for f, k in cap.items() if k < 5})
    many = [f for f, k in cap.items() if k >= 5]
    if many:
        rx = re.compile("|".join(re.escape(f) for f in sorted(many, key=lambda x: (-len(x), x))))
        for r in rows(build, True):
            n.update(set(rx.findall(r["text"])))
    return n


def _needs_dict(p):
    """우리말샘(품사·낱말 경계) 확인이 필요한 규칙인가."""
    if "noun" in p:
        return True
    return any(kind == "띔" and knorm._article(kind, x, y)[0] == "맞춤법 제2항" and x != "수"
               for kind, x, y in knorm.edits(p["find"], p["to"]))


def gate(a):
    have, have_n = knorm.load()
    known = {name(r) for r in have + have_n}
    props = [json.loads(x) for x in open(a.proposals or os.path.join(a.work, "proposals.jsonl"), encoding="utf-8")]
    props = [p for p in props if name(p) not in known]
    valid = [p for p in props if not bad_form(p)]
    nouns, finds_1, by_pre = _prep_match(valid)
    fails = failures(a.build, a.work)
    fails = [f for f in fails if _matched_names(f["text"], nouns, finds_1, by_pre)]
    with Pool(a.jobs) as pool:
        fails = [f for f, bad in zip(fails, pool.map(still_failing, fails, chunksize=200)) if bad]
    v = vocab(a.build, a.work, a.jobs)
    verdict = judge(props, fails, evidence(a.build, valid, v), v, a.min_gain, a.min_noun, a.jobs)
    d = Dict(a.work)
    if d.key:
        verdict = [(p, why or d.why_not(p), new) for p, why, new in verdict]
    else:
        print("[gate] OPENDICT_API_KEY 가 없어 우리말샘 확인이 필요한 안(명사·맞춤법 제2항 띄어쓰기)은 보류함")
        verdict = [(p, why or ("우리말샘 확인 필요(OPENDICT_API_KEY 미설정)" if _needs_dict(p) else None), new)
                   for p, why, new in verdict]
    good = [p for p, why, _ in verdict if not why]
    with open(os.path.join(a.work, "verdict.jsonl"), "w", encoding="utf-8") as f:
        for p, why, new in verdict:
            f.write(json.dumps({"rule": name(p), "to": p.get("to"), "ok": not why, "why": why, "gain": sum(n for _, n, _ in new),
                                "examples": [t for t, _, _ in new[:3]]}, ensure_ascii=False) + "\n")
    texts = {t: n for _, why, new in verdict if not why for t, n, _ in new}
    print(f"[gate] 안 {len(props)}개, 받음 {len(good)}개, 새로 읽히는 문장 {sum(texts.values())}건(서로 다른 글 {len(texts)}). 떨어진 까닭:",
          dict(Counter(re.sub(r"[\d]+", "N", w) for _, w, _ in verdict if w)))
    if a.accept and good:
        for p in good:
            if d.key and _needs_dict(p):
                p["dict"] = "우리말샘"
            if len(p.get("find", "")) > 1:
                p["basis"] = knorm.basis(p["find"], p["to"])
        row = lambda p: {k: p[k] for k in ("find", "to", "basis", "noun", "dict", "by", "src") if k in p}
        rules = sorted(have + [row(p) for p in good if "find" in p], key=lambda r: r["find"])
        nouns = sorted(have_n + [row(p) for p in good if "noun" in p], key=lambda r: r["noun"])
        dump = lambda xs: "".join("\n" + json.dumps(x, ensure_ascii=False) + ("," if i + 1 < len(xs) else "") for i, x in enumerate(xs))
        with open(knorm.PATH, "w", encoding="utf-8") as f:
            f.write('{"rules": [' + dump(rules) + '\n], "nouns": [' + dump(nouns) + "\n]}\n")
        knorm.load()
        print(f"[gate] {os.path.relpath(knorm.PATH, ROOT)} 에 {len(good)}개를 더함. scripts/check.sh 와 전체 빌드로 확인하세요")
    return 0


def main(argv=None):
    ap = argparse.ArgumentParser(description="읽지 못한 문장 → 표기 규칙 갱신안 → 게이트 (#273)")
    sub = ap.add_subparsers(dest="cmd", required=True)
    for name in ("propose", "gate"):
        p = sub.add_parser(name)
        p.add_argument("--build", required=True, help="klawc 빌드 출력(sem/ 이 있는 폴더)")
        p.add_argument("--work", required=True, help="중간 결과 폴더(저장소 밖)")
        p.add_argument("--jobs", type=int, default=2)
        p.add_argument("--min-noun", type=int, default=20, help="읽히는 문장에서 '낱말+조사' 가 나와야 하는 수")
        if name == "propose":
            p.add_argument("--all", action="store_true", help="빈도표로 추리지 않고 읽지 못한 문장을 자주 나온 것부터 묻는다")
            p.add_argument("--no-llm", action="store_true", help="LLM 없이 빈도표의 의심 목록을 그대로 안으로 낸다")
            p.add_argument("--model", default="gemma-e4b")
            p.add_argument("--limit", type=int, default=0, help="물어볼 문장 수, 자주 나온 것부터 (0 이면 전부)")
            p.add_argument("--batch", type=int, default=8)
            p.add_argument("--parallel", type=int, default=4)
        else:
            p.add_argument("--proposals", default="", help="proposals.jsonl 대신 쓸 파일(사람이 쓴 안도 같은 형식)")
            p.add_argument("--min-gain", type=int, default=2, help="새로 읽혀야 하는 문장 수")
            p.add_argument("--accept", action="store_true")
    a = ap.parse_args(argv)
    os.makedirs(a.work, exist_ok=True)
    return (propose if a.cmd == "propose" else gate)(a)


if __name__ == "__main__":
    sys.exit(main())

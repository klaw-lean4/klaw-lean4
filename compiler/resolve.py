"""4단계 — 이름 해석과 링커.

- 심볼 테이블: 법령명/약칭 → 법령ID, 법령별 조·항·호·목 id 집합
- 별칭: (이하 "법"이라 한다) 같은 정의를 법령 단위로 모은다 (스코프: 정의 이후 = 근사적으로 법령 전체)
- 참조 해석: 각 REF를 대상 단위 id로 풀고, 결과를 분류
    OK            대상 존재
    DELETED       대상이 '삭제'된 조문            → 진단(LINK_DELETED)
    DANGLING      대상 법령은 있는데 조문이 없음   → 진단(LINK_DANGLING)
    PENDING       대상 법령이 아직 스냅샷에 없음(수집 중이거나 폐지 법령)
    UNRESOLVED    해석 규칙이 없는 형태
- 위임 링크: 법률의 '대통령령으로 정하는/정한다' ↔ 시행령에서 '법 제N조'를 가리키는 조항
    (부령/총리령 → 시행규칙). 구현 조항이 하나도 없으면 진단(DELEG_UNIMPLEMENTED)
- '…에도 불구하고' 특별규정 간선, 정의어 표
"""
import collections
import re


# 가운뎃점 네 가지(U+00B7, U+318D, U+30FB, U+2027)를 한 글자로. 이름 찾기의 두 번째 단계에서만 쓴다 (#179, ksem/klawc.py name_key 와 같음)
_DOTS_FOLD = str.maketrans({"·": "ㆍ", "・": "ㆍ", "‧": "ㆍ"})
_BASE_LAW_SUF_RX = re.compile(r"\s?(?:시행령|시행규칙)$")
_PAREN_ROLE_RX = re.compile(r"/paren\d+.*$")
_LAWNO_RX = re.compile(r"제\s?([\d\-]+)\s?호")
_CONN_JOSA_RX = re.compile(r"^(?:및|또는|부터|까지|와|과|ㆍ|,|내지|이나|나)$")
_LAW_KIND_END_RX = re.compile(r"(?:법|법률|령|규칙|규정|조례)$")
_LAW_STRICT_END_RX = re.compile(r"[가-힣]{1,}(?:법|법률)$")
_CTX_JOSA_RX = re.compile(r"^(?:및|또는|부터|까지|와|과|ㆍ|,|내지)?$")
_BYEOLPYO_RX = re.compile(r"(별표|부표)(?:제)?(\d+)((?:의\d+)*)")
_BYEOLJI_RX = re.compile(r"별지(?:제)?(\d+)호((?:의\d+)*)서식")
_BYEOLPYO_HO_RX = re.compile(r"(?:별표|부표)제\d+호")
_DEF_SCOPE_RX = re.compile(r"이\s?(장|절|관|조|항|편)에서")
_THIS_LAW_END_RX = re.compile(r"이\s?(?:법|영|규칙|조례)에서\s?$")
_PROV_JO_RX = re.compile(r"제\s?\d+\s?조")
_ENDS_ESEO_RX = re.compile(r"에서\s?$")
_DEF_VERB_RX = re.compile(r"(?:란|이란|라\s?함은|이라\s?함은|이란\s?|말한다)")


def norm(name):
    if not name:
        return ""
    return "".join(name.split())


def name_key(name):
    return norm(name).translate(_DOTS_FOLD)


class Linker:
    def __init__(self, laws, units, irs):
        self.laws = laws
        self.irs = irs
        self.by_name = {}
        for lid, l in laws.items():
            for k in (l["이름"], l["약칭"]):
                if k:
                    self.by_name[norm(k)] = lid
        # 정확한 이름이 없을 때만 쓰는 가운뎃점 키. 키 하나에 문서가 둘 이상이면 넣지 않는다 (#179)
        groups = collections.defaultdict(set)
        for k, lid in self.by_name.items():
            groups[name_key(k)].add(lid)
        self.by_fold = {k: next(iter(v)) for k, v in groups.items() if len(v) == 1}
        self.aliases = collections.defaultdict(dict)  # law -> alias -> law id or None
        self.stats = collections.Counter()
        self.ref_results = collections.Counter()
        self.ref_by_kind = collections.Counter()
        self.diags = []
        self.override_edges = []
        self.deleg = []
        self.impl = collections.defaultdict(set)  # (부모 법령ID, 조) -> {하위 법령ID}
        self.definitions = collections.defaultdict(list)
        self.articles = collections.defaultdict(list)  # 법령 → 조 키 (원문 순서)
        self.prev_art_map = {}
        self._form_cache = {}
        self._addenda_nos = {}
        if units and isinstance(units[0], tuple):
            self.unit_meta = {u[0]: (u[2], u[3]) for u in units}
            for uid, ulaw, ulevel, _ in units:
                if ulevel == "조" and "~" not in uid:
                    jo = uid.split(":")[1]
                    arts = self.articles[ulaw]
                    if arts:
                        self.prev_art_map[(ulaw, jo)] = arts[-1]
                    arts.append(jo)
        else:
            self.unit_meta = {u["id"]: (u["level"], bool(u.get("deleted"))) for u in units}
            for u in units:
                if u["level"] == "조" and "~" not in u["id"]:
                    uid, ulaw = u["id"], u["law"]
                    jo = uid.split(":")[1]
                    arts = self.articles[ulaw]
                    if arts:
                        self.prev_art_map[(ulaw, jo)] = arts[-1]
                    arts.append(jo)

    # ---------- 별칭 ----------
    def collect_aliases(self):
        for r in self.irs:
            if r.get("status") != "ok":
                continue
            for s in r.get("sentences", []):
                for c in [s["main"]] + s["provisos"]:
                    for g in c.get("groups", []):
                        if g["kind"] == "ALIAS":
                            att = g.get("attach") or {}
                            tgt = None
                            if att.get("kind") == "LAW":
                                tgt = (self.law_id(att.get("v")) or "PENDING:" + (att.get("v") or ""))
                            elif att.get("kind") == "SELF":
                                tgt = r["law"]
                            for t in g["terms"]:
                                if tgt and t not in self.aliases[r["law"]]:
                                    self.aliases[r["law"]][t] = tgt

    def law_id(self, name):
        """정확한 이름이 먼저, 없으면 가운뎃점을 맞춘 키(겹치지 않을 때만) (#179)."""
        if not name:
            return None
        lid = self.by_name.get(norm(name))
        return lid if lid is not None else self.by_fold.get(name_key(name))

    def default_alias(self, law_id, word):
        """시행령·시행규칙의 관용 별칭 (정의가 없을 때의 기본값). '법' → 모법, '영' → 시행령."""
        name = self.laws.get(law_id, {}).get("이름", "")
        base = _BASE_LAW_SUF_RX.sub("", name)
        if word == "법" and base != name:
            return (self.law_id(base) or "PENDING:" + base)
        if word == "영":
            return (self.law_id(base + " 시행령") or "PENDING:" + base + " 시행령")
        return None

    # ---------- 참조 해석 ----------
    def resolve_clause(self, r, c, u_level):
        cur_law = r["law"]
        parts = [x.split("~")[0] for x in r["id"].split(":")]
        cur_jo = parts[1] if len(parts) > 1 else None
        cur_hang = parts[2] if len(parts) > 2 and u_level != "조" else None
        cur_ho = parts[3] if len(parts) > 3 and u_level in ("호", "목") else None
        law_ctx, jo_ctx, last_jo, last_ext, last_ref, hang_ctx, last_hang, annex_next = None, None, None, None, None, None, None, False
        paren_head = None
        last_lawno = None
        cur_paren, saved = None, None
        for ref in c.get("refs", []):
            k = ref["kind"]
            role_s = ref.get("role", "")
            m_p = _PAREN_ROLE_RX.search(role_s) if "/paren" in role_s else None
            pid = m_p.group() if m_p else None
            rp = pid is not None
            if pid != cur_paren:
                if cur_paren is not None:  # 이전 괄호에서 나옴: 괄호 밖 맥락 전체 복원
                    (law_ctx, jo_ctx, last_jo, last_ext, last_ref, hang_ctx, last_hang, annex_next, paren_head) = saved
                if pid is not None:  # 새 괄호로 들어감
                    saved = (law_ctx, jo_ctx, last_jo, last_ext, last_ref, hang_ctx, last_hang, annex_next, None)
                    paren_head = last_ref
                cur_paren = pid
            if k == "LAW":
                tgt = self.law_id(ref["v"])
                law_ctx = tgt or ("PENDING:" + ref["v"])
                last_ext = law_ctx
                self.ref_by_kind["LAW"] += 1
                self.ref_results["LAW_" + ("OK" if tgt else "PENDING")] += 1
                continue
            if k == "LAWNO":
                m_no = _LAWNO_RX.search(ref["text"])
                last_lawno = m_no.group(1).lstrip("0") if m_no else None
                continue
            if k == "FORM":
                pv = ref.get("prev") or {}
                fl = law_ctx if pv.get("kind") in ("LAW", "SELF", "SAME") and law_ctx else cur_law
                if (pv.get("kind") in ("COMMA", "REF") or (pv.get("kind") == "WORD" and pv["text"] in ("및", "또는", "ㆍ"))) \
                        and last_ref and last_ref["law"] != cur_law:
                    fl = last_ref["law"]  # 나열 안에서 직전 다른 법령의 별표
                if pv.get("kind") == "FORM" or (ref["text"].startswith("부표") and pv.get("kind") == "FORM"):
                    self.ref_results["FORM_SKIP"] += 1; continue  # '별지 제N호서식 부표 2' = 서식 안의 부표
                if pv.get("kind") == "WORD":
                    al = self.aliases[cur_law].get(pv["text"]) or self.default_alias(cur_law, pv["text"])
                    if not al and pv["text"] in ("법", "영", "규칙", "시행령", "시행규칙"):
                        al = "PENDING:별칭"
                    if al:
                        fl = al
                self.check_form(r, ref, fl, c, alt=last_ext if last_ext and last_ext != fl else None)
                continue  # 법령 맥락 유지
            if k == "STRUCT":
                continue
            if k == "SELF":
                law_ctx = cur_law; continue
            if k == "SAME":
                v = {"동조": "같은조", "동항": "같은항", "동호": "같은호", "동법": "같은법", "동령": "같은영", "동규칙": "같은규칙"}.get(ref["v"], ref["v"])
                if v in ("같은법", "같은영", "같은규칙"):
                    law_ctx = last_ext
                elif v in ("같은조",):
                    jo_ctx = last_jo
                    if last_ref: law_ctx = last_ref["law"]
                elif v in ("같은항",):
                    jo_ctx = last_jo; hang_ctx = last_hang
                    if last_ref: law_ctx = last_ref["law"]
                elif v in ("이조", "본조"):
                    jo_ctx = cur_jo; law_ctx = cur_law
                elif v in ("같은표",):
                    annex_next = True
                elif v in ("전조",):
                    jo_ctx = self.prev_article(cur_law, cur_jo) or "PREV"; law_ctx = cur_law
                elif v in ("전항",):
                    jo_ctx = cur_jo; law_ctx = cur_law
                    if cur_hang and cur_hang.isdigit() and int(cur_hang) > 1:
                        hang_ctx = int(cur_hang) - 1
                continue
            # REF
            self.ref_by_kind["REF"] += 1
            prev = ref.get("prev") or {}
            pt = prev.get("text", "")
            # 나열 연결 여부: 바로 앞 토큰이 참조이거나, 나열 접속어이거나, 앞 참조의 조사가 연결 조사
            if rp and prev.get("kind") is None and paren_head:
                last_ref = dict(paren_head, josa="및")  # 괄호 첫 참조: 괄호가 붙은 참조에서 상위 단계 상속
            connected = bool(last_ref) and (
                prev.get("kind") in ("REF", "COMMA")
                or (prev.get("kind") == "WORD" and pt in ("및", "또는", "내지", "ㆍ", "그리고", "이나", "중"))
                or _CONN_JOSA_RX.match(last_ref.get("josa") or "") is not None)
            explicit = prev.get("kind") in ("LAW", "SELF", "SAME")
            law = law_ctx
            # 부칙·별표 안의 참조는 본칙 심볼 테이블 밖 (별도 처리 대상)
            special = None
            if prev.get("kind") == "FORM" or (prev.get("kind") == "WORD" and "부칙" in pt):
                special = "ANNEX" if prev.get("kind") == "FORM" else "ADDENDA"
            elif annex_next:
                special = "ANNEX"
            elif connected and last_ref and last_ref.get("special"):
                special = last_ref["special"]
            if prev.get("kind") == "WORD" and not special:
                al = self.aliases[cur_law].get(pt) or self.default_alias(cur_law, pt)
                if not al and len(pt) >= 2 and _LAW_KIND_END_RX.search(pt) and pt not in ("이법",):
                    al = self.law_id(pt) or ("PENDING:" + pt if _LAW_STRICT_END_RX.search(pt) else None)
                if not al and pt in ("법", "영", "규칙", "시행령", "시행규칙"):
                    if pt in ("시행령", "시행규칙") and (law_ctx or last_ext):
                        basel = law_ctx or last_ext
                        bname = self.laws.get(basel, {}).get("이름") or str(basel).replace("PENDING:", "")
                        al = self.law_id(bname + " " + pt) or ("PENDING:" + bname + " " + pt)
                    else:
                        al = "PENDING:별칭(" + pt + ")"  # 정의를 찾지 못한 별칭: 자기 법령으로 풀지 않는다
                if al:
                    law = al; connected = False; explicit = True
                elif law_ctx and pt not in ("및", "또는", "부터", "내지", "ㆍ", "같은", "이", "중", "각각"):
                    law = None  # 법령 맥락이 끊김
            if law is None and connected and prev.get("kind") == "COMMA" and last_ref and last_ref["law"] != cur_law:
                law = last_ref["law"]
            v = dict(ref["v"] or {})
            # 부분 참조는 직전 참조에서 상위 단계를 물려받는다 (제1항제2호 및 제3호 → 제1항제3호)
            if connected and not v.get("조") and law is None:
                law = last_ref["law"]
            if law is None:
                law = cur_law
            inherited = False
            if connected and last_ref["law"] == law and not v.get("조"):
                order = ["조", "항", "호", "목"]
                top = next((i for i, k2 in enumerate(order) if v.get(k2)), None)
                if top is not None:
                    for k2 in order[:top]:
                        if last_ref.get(k2) is not None:
                            v[k2] = last_ref[k2]; inherited = True
            jo = v.get("조")
            if jo:
                last_jo = jo
            else:
                jo = jo_ctx if jo_ctx and jo_ctx != "PREV" else (cur_jo if law == cur_law else last_jo)
            if hang_ctx and not v.get("항") and not inherited:
                v["항"] = hang_ctx
            if (not (ref["v"] or {}).get("조") and not inherited and law == cur_law and not v.get("항")
                    and v.get("호") and cur_hang and not hang_ctx):
                v["항"] = cur_hang
            if (v.get("목") and not v.get("호") and not (ref["v"] or {}).get("조") and not inherited
                    and law == cur_law):
                if cur_ho:
                    v["호"] = cur_ho
                    if cur_hang and not v.get("항"):
                        v["항"] = cur_hang
            hang = v.get("항")
            ho = v.get("호")
            mok = v.get("목")
            josa = ref.get("josa") or ""
            if law != cur_law:
                last_ext = law
            law_ctx = law if _CTX_JOSA_RX.match(josa) and law != cur_law else None
            jo_ctx = None; hang_ctx = None; annex_next = False
            last_ref = {"law": law, "조": jo, "항": hang, "호": ho, "목": mok, "josa": josa, "special": special}
            last_hang = hang
            res = self.lookup(law, jo, hang, ho, mok) if not special else special
            if special == "ADDENDA":
                tl = law if law in self.laws else cur_law
                nos = self._addenda_nos.get(tl)
                if nos is None:
                    nos = {a["공포번호"] for a in self.laws.get(tl, {}).get("부칙", [])}
                    self._addenda_nos[tl] = nos
                if last_lawno and nos:
                    res = "ADDENDA_OK" if last_lawno in nos else "ADDENDA_OTHER"  # 다른 법령(개정법률)의 부칙일 수 있음
            if res == "DANGLING" and not explicit:
                # 법령 범위 모호성: 다른 읽기(자기 법령 ↔ 직전에 언급된 다른 법령)가 해석되면 그 읽기를 택한다
                alts = []
                if law != cur_law:
                    alts.append((cur_law, v.get("조") if (ref["v"] or {}).get("조") else cur_jo))
                else:
                    if not (ref["v"] or {}).get("조") and last_jo and last_jo != jo:
                        alts.append((cur_law, last_jo))
                    if last_ext and last_ext != cur_law:
                        alts.append((last_ext, jo))
                for al_law, al_jo in alts:
                    r2 = self.lookup(al_law, al_jo, hang, ho, mok)
                    if r2 == "OK":
                        res = "OK_AMBIG"; law = al_law; jo = al_jo
                        last_ref.update({"law": law, "조": jo})
                        break
            self.ref_results[res] += 1
            if res in ("DANGLING", "DELETED"):
                self.diags.append({"code": "LINK_" + res, "severity": "error" if res == "DANGLING" else "warning",
                                   "at": r["id"], "ref": ref["text"], "target_law": law,
                                   "target": {"조": jo, "항": hang, "호": ho, "목": mok},
                                   "text": c.get("core", "")[:160]})
            # 위임 구현 표 (시행령/시행규칙이 모법 조문을 가리킴)
            if res in ("OK", "OK_AMBIG", "DELETED") and law != cur_law and jo:
                self.impl[(law, jo)].add(cur_law)
            if ref["role"] == "override" and res in ("OK", "OK_AMBIG"):
                self.override_edges.append((r["id"], law, jo, hang))

    def _have_forms(self, law, kind):
        ck = (law, kind)
        have = self._form_cache.get(ck)
        if have is None:
            ann = self.laws[law].get("별표") or []
            have = {a["no"] for a in ann if (a["kind"] == kind or (kind == "별표" and a["kind"] not in ("서식",)))}
            self._form_cache[ck] = have
        return have

    def check_form(self, r, ref, law, c, alt=None):
        """'별표 N' / '별지 제N호서식' 존재 검사 (대상 법령의 별표 목록이 있을 때만)."""
        if str(law).startswith("PENDING") or law not in self.laws:
            self.ref_results["FORM_PENDING"] += 1; return
        ann = self.laws[law].get("별표") or []
        t = "".join(ref["text"].split())
        m = _BYEOLPYO_RX.match(t) or _BYEOLJI_RX.match(t)
        if _BYEOLPYO_HO_RX.match(t):  # '별표 제N호' = 별표 안의 N호 (별표 번호 아님)
            self.ref_results["FORM_SKIP"] += 1; return
        if not m or not ann:
            self.ref_results["FORM_SKIP"] += 1; return
        if t.startswith("별지"):
            kind, no, br = "서식", m.group(1), m.group(2)
        else:
            kind, no, br = "별표", m.group(2), m.group(3)
        key = no + (br.replace("의", "-") if br else "")
        have = self._have_forms(law, kind)
        if not have or have == {"0"}:  # 목록에 해당 종류가 없거나 번호 없는 단일 별표 → 목록으로 판정 불가
            self.ref_results["FORM_SKIP"] += 1; return
        if key in have:
            self.ref_results["FORM_OK"] += 1
        elif alt and alt in self.laws and key in self._have_forms(alt, kind):
            self.ref_results["FORM_OK_AMBIG"] += 1  # 직전에 언급된 다른 법령의 별표·서식으로 읽으면 해석됨
        elif alt and str(alt).startswith("PENDING"):
            self.ref_results["FORM_PENDING"] += 1  # 다른 읽기의 대상 법령이 아직 미수집 → 판정 보류
        else:
            self.ref_results["FORM_MISSING"] += 1
            self.diags.append({"code": "LINK_ANNEX_MISSING", "severity": "warning", "at": r["id"], "ref": ref["text"],
                               "target_law": law, "have": sorted(have)[:30], "text": c.get("core", "")[:160]})

    def prev_article(self, law, jo):
        return self.prev_art_map.get((law, jo))

    def lookup(self, law, jo, hang, ho, mok):
        if law is None or str(law).startswith("PENDING"):
            return "PENDING"
        if law not in self.laws:
            return "PENDING"
        if not jo or jo == "PREV":
            return "UNRESOLVED"
        jid = f"{law}:{jo}"
        um = self.unit_meta.get(jid)
        if um is None:
            return "DANGLING"
        if um[1]:
            return "DELETED"
        if mok and not ho:
            return "UNRESOLVED"  # 어느 호의 목인지 알 수 없음
        if hang in ("0", 0):
            hang = None
        if hang:
            hid = f"{jid}:{hang}"
            um = self.unit_meta.get(hid)
            if um is None:
                return "DANGLING"
            if um[1]:
                return "DELETED"
            base = hid
        else:
            base = jid
        if ho:
            hoid = f"{base}:{ho}" if hang else f"{jid}:0:{ho}"
            um = self.unit_meta.get(hoid)
            if um is None:
                return "DANGLING"
            if um[1]:
                return "DELETED"
            if mok:
                um = self.unit_meta.get(f"{hoid}:{mok}")
                if um is None:
                    return "DANGLING"
                if um[1]:
                    return "DELETED"
        return "OK"

    # ---------- 위임 ----------
    def check_delegations(self):
        for r in self.irs:
            if r.get("status") != "ok":
                continue
            law = self.laws.get(r["law"], {})
            if law.get("법종") != "법률":
                continue
            auths = set()
            for s in r.get("sentences", []):
                for c in [s["main"]] + s["provisos"]:
                    for a in c.get("embedded_delegations", []):
                        auths.add(a)
                    if c.get("modality") == "DELEGATE" and c.get("authority"):
                        auths.add(c["authority"])
            if not auths:
                continue
            jo = r["id"].split(":")[1]
            for a in auths:
                if a.endswith("대통령령"):
                    tname = law["이름"] + " 시행령"
                elif a.endswith("부령") or a.endswith("총리령"):
                    tname = law["이름"] + " 시행규칙"
                else:
                    continue
                tid = self.law_id(tname)
                self.stats["위임"] += 1
                if not tid:
                    self.stats["위임_대상법령_미수집"] += 1
                    continue
                ok = tid in self.impl.get((r["law"], jo), ())
                if ok:
                    self.stats["위임_구현확인"] += 1
                else:
                    self.stats["위임_구현없음"] += 1
                    self.diags.append({"code": "DELEG_UNIMPLEMENTED", "severity": "warning", "at": r["id"],
                                       "authority": a, "expected_in": tname,
                                       "text": (r["sentences"][0]["main"]["core"] if r.get("sentences") else "")[:160]})

    # ---------- 정의어 ----------
    def check_definitions(self):
        for r in self.irs:
            if r.get("status") != "ok":
                continue
            for s in r.get("sentences", []):
                c = s["main"]
                if c.get("modality") == "DEFINE" and c.get("term"):
                    scope = "law"
                    core_s = c["core"]
                    m = _DEF_SCOPE_RX.search(core_s)
                    if m:
                        scope = m.group(1)
                    # '법 제N조…에서 "X"란' = 그 조문 안에서만 쓰는 정의 (조문 범위)
                    qpos = min([i for i in (core_s.find('"'), core_s.find("“")) if i >= 0] or [len(core_s)])
                    head = core_s[:qpos].strip()
                    if scope == "law" and not _THIS_LAW_END_RX.search(head) and (
                            _PROV_JO_RX.search(head) or _ENDS_ESEO_RX.search(head)):
                        scope = "provision:" + head
                    if not _DEF_VERB_RX.search(core_s):
                        scope = "non-definition"
                    self.definitions[(r["law"], c["term"])].append((r["id"], scope, core_s))
        for (law, term), defs in self.definitions.items():
            wide = [d for d in defs if d[1] == "law"]
            texts = {"".join(d[2].split()) for d in wide}
            if len(wide) > 1 and len(texts) > 1:
                self.diags.append({"code": "DEF_CONFLICT", "severity": "warning", "law": law, "term": term,
                                   "at": [d[0] for d in wide], "texts": [d[2][:120] for d in wide]})

    def run(self):
        self.collect_aliases()
        um = self.unit_meta
        for r in self.irs:
            if r.get("status") != "ok":
                continue
            u_meta = um.get(r["id"])
            if u_meta is None:
                continue
            u_level = u_meta[0]
            for s in r.get("sentences", []):
                for c in [s["main"]] + s["provisos"]:
                    self.resolve_clause(r, c, u_level)
        self.check_delegations()
        self.check_definitions()
        return self.diags

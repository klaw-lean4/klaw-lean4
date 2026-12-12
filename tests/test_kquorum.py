"""특칙·원칙 비율 요건 대조(kquorum) 시험. 합성 문장과 tests/samples/sample_quorum 만 쓴다."""
import glob
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.join(HERE, "..", "ksem"))
import klawc  # noqa: E402
import kquorum as q  # noqa: E402


def rel(g, s):
    return q.relation(q.atoms(g)[0], q.atoms(s)[0])


def unread(t):
    try:
        q.atoms(t)
    except q.Unread as e:
        return str(e)
    return None


# 비율 읽기: 과반수는 엄격, 이상은 그대로, 기준은 바로 앞 명사구
b, h = q.atoms("총회는 재적위원 과반수의 출석과 출석위원 3분의 2 이상의 찬성으로 의결한다.")
assert h == {"위원"}
assert b == [[q._atom(q.A, q.M, 1, 2, "gt"), q._atom(q.Y, q.A, 2, 3, "ge")]], b
b, _ = q.atoms("총회의 결의는 출석한 주주의 의결권의 과반수와 발행주식총수의 4분의 1 이상의 수로써 하여야 한다.")
assert b == [[q._atom(q.Y, q.A, 1, 2, "gt"), q._atom(q.Y, q.T, 1, 4, "ge")]], b
b, _ = q.atoms("존속하는 회사가 소멸하는 회사의 발행주식총수 중 의결권 있는 주식의 100분의 80 이상을 보유하는 경우")
assert b == [[q._atom(q.HV, q.V, 4, 5, "ge")]], b
b, _ = q.atoms("발행하는 신주 및 이전하는 자기주식의 총수가 그 회사의 발행주식총수의 100분의 10을 초과하지 아니하는 경우")
assert b == [[q._atom({q.N: 1, q.Z: 1}, q.T, 1, 10, "le")]], b
# 갈래: 총주주의 동의가 있거나 …
b, _ = q.atoms("소멸하는 회사의 총주주의 동의가 있거나 그 회사의 발행주식총수의 100분의 90 이상을 존속하는 회사가 소유하고 있는 때")
assert b == [[q._atom(q.C, q.S, 1, 1, "ge")], [q._atom(q.H, q.T, 9, 10, "ge")]], b
# 총주주 갈래 뒤 남은 요건에 '또는'이 있으면 논리곱으로 읽지 않는다 (#237, #226 리뷰)
assert unread("총주주의 동의가 있거나 출석한 주주의 의결권의 과반수 또는 발행주식총수의 3분의 1 이상의 수로써 하여야 한다.") == "or"
assert unread("총주주의 동의가 있거나 발행주식총수의 3분의 1 이상의 수로써 하거나 출석한 주주의 의결권의 과반수로써 하여야 한다.") == "or"

# 비율 없는 '전원의 출석' 도 요건이다. 빠뜨리면 아래 관계가 거꾸로(narrower) 나온다.
b, _ = q.atoms("소위원회의 회의는 구성위원 전원의 출석으로 개의하고, 출석위원 과반수의 찬성으로 의결한다.")
assert q._atom(q.A, q.M, 1, 1, "ge") in b[0], b
r, c = rel("소위원회의 회의는 구성위원 전원의 출석으로 개의하고, 출석위원 과반수의 찬성으로 의결한다.",
           "제1항에도 불구하고 재적위원 과반수의 출석으로 개의하고, 출석위원 과반수의 찬성으로 의결한다.")
assert r == "wider", r
# 읽지 못한 출석 요건(인원 수)이 있으면 그 단위를 읽지 않는다
assert unread("위원 3명 이상의 출석과 출석위원 과반수의 찬성으로 의결한다.") == "unaccounted"
# 갈래가 '또는' 이면 읽지 않는다
assert unread("조합원 과반수의 출석 또는 투표와 출석 조합원 과반수의 찬성으로 의결한다.") == "or"
# 비율이 괄호 안에 있으면 읽지 않는다
assert unread("조합원 5분의 1 이상(임원 해임은 10분의 1 이상)의 요구로 소집한다.") == "paren"

# 관계 네 가지
r, c = rel("재적위원 과반수의 출석과 출석위원 과반수의 찬성으로 의결한다.",
           "재적위원 과반수의 출석과 출석위원 3분의 2 이상의 찬성으로 의결한다.")
assert r == "narrower" and c["s_to_g"] and c["wit_g_not_s"], (r, c)
x = c["wit_g_not_s"]
assert q.holds(x, q.W) and x[q.Y] * 2 > x[q.A] and x[q.Y] * 3 < 2 * x[q.A], x
r, c = rel("재적위원 과반수의 출석과 출석위원 과반수의 찬성으로 의결한다.",
           "재적위원 과반수의 출석과 출석위원 과반수의 찬성으로 의결한다.")
assert r == "same" and c["wit_g_not_s"] is None and c["wit_s_not_g"] is None
r, c = rel("출석한 주주의 의결권의 과반수와 발행주식총수의 4분의 1 이상의 수로써 하여야 한다.",
           "제1항에도 불구하고 출석한 주주의 의결권의 과반수로써 감사의 선임을 결의할 수 있다.")
assert r == "wider" and c["wit_s_not_g"][q.Y] * 4 < c["wit_s_not_g"][q.T], c
# 숫자는 같은 90 이어도 기준(의결권 있는 주식 / 발행주식총수)과 갈래가 달라 비교할 수 없다
r, c = rel("총주주의 동의가 있거나 그 회사의 발행주식총수의 100분의 90 이상을 존속하는 회사가 소유하고 있는 때",
           "소멸하는 회사의 발행주식총수 중 의결권 있는 주식의 100분의 90 이상을 보유하는 경우")
assert r == "apart", r
x = c["wit_s_not_g"]
assert x[q.HV] * 10 >= 9 * x[q.V] and x[q.H] * 10 < 9 * x[q.T] and x[q.C] < x[q.S], x
# 재적 1 이상(W)이 없으면 성립하지 않는 함의: 재적 3분의 2 이상 찬성 → 출석 과반수 찬성
r, _ = rel("재적위원 과반수의 출석과 출석위원 과반수의 찬성으로 의결한다.", "재적위원 3분의 2 이상의 찬성으로 의결한다.")
assert r == "narrower", r

# 견본 법령: 같은 법 안 짝 4개와 다른 법(「견본회사법」) 짝 1개, 세율 비율은 범위 밖
laws = [klawc.parse_law_xml(f) for f in sorted(glob.glob(os.path.join(HERE, "samples", "sample_quorum", "*.xml")))]
pairs, why = q.scan(laws)
got = [(p["law_name"], p["art"], p["para"], p["gen_art"], p["gen_para"], p["relation"]) for p in pairs]
assert got == [("견본회사법", 1000, 2, 1000, 1, "narrower"), ("견본회사법", 1000, 3, 1000, 1, "same"),
               ("견본회사법", 2000, 2, 2000, 1, "wider"), ("견본회사법", 3000, 2, 3000, 1, "wider"),
               ("견본회사특례법", 1000, 0, 4000, 0, "apart")], got
assert dict(why) == {"outOfScope": 1}, why
text = q.lean_pair(4, pairs[4])
assert "theorem p4_g_not_s" in text and "theorem p4_s_not_g" in text and "covers_sound" not in text, text
text = q.lean_pair(0, pairs[0])
assert "theorem p0_s_to_g" in text and "theorem p0_g_not_s" in text, text
print("kquorum test ok")

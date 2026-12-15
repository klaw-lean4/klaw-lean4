#!/usr/bin/env python3
"""어휘 분석기의 작은 시험. 실행: python3 pilot/lexer/test_lexer.py"""
import sys
from pathlib import Path
sys.path.insert(0, str(Path(__file__).resolve().parent))
from lexer import lattice, n_paths, violations

def paths(L):
    """그래프의 모든 길. '이/N 를/JO' 꼴의 글로"""
    out = {}
    for t in L['tokens']: out.setdefault(t['from'], []).append(t)
    def go(v):
        if v == L['n_vertex']-1: return [[]]
        return [[f"{t['base']}/{t['kind']}"]+r for t in out[v] for r in go(t['to'])]
    return {' '.join(p) for p in go(0)}

# (글, 나와야 하는 길, 나오면 안 되는 길)
CASES = [
    ('이를',        ['이/N 를/JO', '이르/V ㄹ/ET'],      ['이/DT 를/JO', '이를/N ㄹ/ET']),
    ('신고한 자',   ['신고/N 하/XV ㄴ/ET 자/N'],         []),
    ('해당하는',    ['해당/N 하/XV 는/ET'],              []),
    ('점거나 훼손', ['점거/N 나/JC 훼손/N'],             ['점/N 거나/EC 훼손/N']),  # 어미는 명사 뒤에 못 온다
    ('500만원',     ['500/NUM 만/N 원/N'],               []),                     # 사전의 "만원"이 만+원을 가리지 않는다
    ('설치된',      ['설치/N 되/XV ㄴ/ET'],              ['서/V ㄹ/ET 치/N 되/XV ㄴ/ET']),
    ('각호의',      ['각/DT 호/N 의/JG'],                []),
    ('시설은',      ['시설/N 는/JX'],                    ['시설/N 은/N', '시설/N 은/ET']),  # 은·는은 기본형 "는" 하나
    ('지방자치단체', ['지방/N 자치/N 단체/N'],           []),                     # 이어 쓴 명사도 나눈다
    ('제3조제1항에', ['제3조제1항/REF 에/JB'],           []),
]

# 손으로 그린 표. 한글과 선 문자는 2칸, 영문·숫자·공백은 1칸이다
TABLE = '''다음 표와 같다.
┌────┬──────┐
│구분    │내용        │
├────┼──────┤
│신고    │시장에게 신 │
│        │고하여야 한 │
│        │다.         │
└────┴──────┘'''
FORMULA = '''┌──────────┐
│  매출액 × 0.1      │
│  ────────    │
│     12             │
└──────────┘'''

def main():
    bad = []
    def check(name, ok):
        if not ok: bad.append(name)
    for s, want, never in CASES:
        L = lattice(s); P = paths(L)
        for w in want: check(f'{s}: 길 "{w}"이 없음', w in P)
        for w in never: check(f'{s}: 길 "{w}"이 나옴', w not in P)
        check(f'{s}: 검사를 어김 {violations(s, L)}', not violations(s, L))
        check(f'{s}: 못 읽은 조각이 있음', not L['unread'])
    s = '이를 신고한 자'; L = lattice(s)                       # README 맨 위의 그림
    check('README 그림의 수와 다름', (L['n_vertex'], len(L['tokens']), n_paths(L), len(paths(L))) == (9, 12, 10, 10))
    s = '소속하에 둔다.'; L = lattice(s)                       # 못 나눈 조각은 버리지 않고 적는다
    check('못 읽은 조각을 적지 않음', [(u['at'], u['why']) for u in L['unread']] == [([0, 4], 'no_morph')] and not violations(s, L))
    # 선 문자로 그린 표: 칸마다 TC로 시작하고, 칸 안에서 바뀐 줄은 붙여 읽은 길과 띄어 읽은 길을 모두 둔다
    s = TABLE; L = lattice(s); P = paths(L)
    check('표: 검사를 어김', not violations(s, L) and not L['unread'])
    check('표: 칸의 행·열이 다름', [(t['kind'], t['base']) for t in L['tokens'] if t['kind'] in ('TO', 'TC', 'TE')]
          == [('TO', '2,2'), ('TC', '0,0,1,1'), ('TC', '0,1,1,1'), ('TC', '1,0,1,1'), ('TC', '1,1,1,1'), ('TE', '')])
    check('표: 줄을 건너 붙여 읽은 길이 없음', any('1,1,1,1/TC 시/N 장/N 에게/JB 신고/N 하/XV 어야/EC 하/V ㄴ다/EF ./PE /TE' in p for p in P))
    check('표: 줄을 건넌 토큰에 pieces가 없음', [t.get('pieces') for t in L['tokens'] if t['base'] == '신고'] == [None, [[71, 72], [85, 86]]])
    s = FORMULA; L = lattice(s)                                # 분수 막대가 있는 칸은 읽지 않고 적는다
    check('수식 칸을 적지 않음', [u['why'] for u in L['unread']] == ['formula'] and not violations(s, L))
    for b in bad: print('실패', b)
    print('LEXER FAIL' if bad else f'LEXER OK (글 {len(CASES)+4}개)')
    return 1 if bad else 0

if __name__ == '__main__': sys.exit(main())

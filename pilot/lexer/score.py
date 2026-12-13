#!/usr/bin/env python3
"""검증 데이터(gold.tsv)로 렉서를 채점한다. 실행: python3 pilot/lexer/score.py

정답 길이 후보 그래프에 들어 있는지를 본다. 이어진 명사를 어디서 나눴는지만 다른 것은 맞은 것으로 센다(명세 8.2절).
후보를 마구 늘려도 이 값은 올라가므로, 후보가 몇 가지인지도 함께 낸다. 빠진 것이 있으면 종료 코드 1.
"""
import math, sys
from pathlib import Path
sys.path.insert(0, str(Path(__file__).resolve().parent))
import lexer as X

def rows():
    for line in (Path(__file__).with_name('gold.tsv')).read_text(encoding='utf-8').splitlines():
        if line and not line.startswith('#'):
            id, law, left, seg, right, answer, checked = line.split('\t')
            yield id, left, seg, right, tuple((p.rsplit('/', 1)[1], X.norm(*p.rsplit('/', 1)[::-1])) for p in answer.split()), checked

def merge(path):
    """이어진 명사와 접두사를 하나로"""
    out = []
    for k, f in path:
        k = 'N' if k == 'XP' else k
        if k == 'N' and out and out[-1][0] == 'N': out[-1] = ('N', out[-1][1]+f)
        else: out.append((k, f))
    return tuple(out)

def candidates(left, seg, right):
    """앞뒤 글을 붙여 렉서를 돌렸을 때 이 조각의 모든 길"""
    text = left+seg+right; parts = X.split(text, 'article'); at = ('SEG', len(left), len(left)+len(seg))
    g = X.lex(seg, *X.ctx(text, parts, parts.index(at)))
    def go(v): return [()] if v == len(g)-1 else [((tk[0], tk[1]),)+r for tk, c in g[v] for r in go(c)]
    return set(go(0)) if g else set()

def interval(k, n, z=1.96):
    """95% 구간(윌슨)"""
    p = k/n; d = 1+z*z/n; c = (p+z*z/2/n)/d; h = z*math.sqrt(p*(1-p)/n+z*z/4/n/n)/d
    return f'{100*(c-h):.1f}~{min(100, 100*(c+h)):.1f}%'

def main():
    R = [(id, seg, ans, {merge(p) for p in candidates(left, seg, right)}, checked) for id, left, seg, right, ans, checked in rows()]
    miss = [r for r in R if merge(r[2]) not in r[3]]
    for part, name in (('A', '무작위'), ('B', '드문 조각')):
        r = [x for x in R if x[0][0] == part]; ok = sum(x not in miss for x in r)
        print(f'{part} {name}: {len(r)}개 가운데 {ok}개의 정답이 후보에 있음 (95% 구간 {interval(ok, len(r))}), 후보는 평균 {sum(len(x[3]) for x in r)/len(r):.2f}가지')
    for id, seg, ans, cand, _ in miss: print('빠짐', id, seg, '정답', ' '.join(f'{f}/{k}' for k, f in ans), '후보', [' '.join(f'{f}/{k}' for k, f in p) for p in sorted(cand)][:5])
    print(f'사람이 확인한 정답: {sum(bool(x[4]) for x in R)}/{len(R)}')
    return 1 if miss else 0

if __name__ == '__main__': sys.exit(main())

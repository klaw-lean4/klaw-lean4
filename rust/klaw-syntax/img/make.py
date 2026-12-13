#!/usr/bin/env python3
"""README의 PNG 그림을 만든다. 구조는 klaw-syntax 를 불러서 얻고, 여기서는 배치만 정한다.

    python3 rust/klaw-syntax/img/make.py        # google-chrome 과 Noto Sans CJK KR 글꼴, 빌드한 klaw-syntax 가 필요
"""
import json, subprocess, sys, tempfile
from itertools import product
from pathlib import Path

sys.dont_write_bytecode = True
HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent/'tests'))
from make_cases import X

TEXT = '시장은 제1항에 따른 신고 및 등록을 거부할 수 없다.'
# 그림에 나타낼 기호 → (이름, 색)
SHOW = {'ST': ('문장', 'st'), 'TOPIC': ('주제', 'arg'), 'OBJ': ('목적어', 'arg'), 'RC': ('꾸미는 절', 'rc'), 'LA': ('및 목록', 'list'), 'ML': ('꾸민 이름', 'np'), 'NX': ('이름', 'np'), 'VS': ('서술어', 'verb')}
COLOR = {'st': ('#f3f4f6', '#6b7280'), 'arg': ('#fce7f3', '#db2777'), 'rc': ('#fef3c7', '#d97706'), 'list': ('#ede9fe', '#7c3aed'), 'np': ('#dbeafe', '#2563eb'), 'verb': ('#dcfce7', '#16a34a')}
INK, SUB = '#111827', '#4b5563'
CH, H, GAP, LEFT = 34, 40, 10, 40

def text(x, y, s, size=20, fill=INK, weight=400, anchor='middle'):
    return f'<text x="{x}" y="{y}" font-size="{size}" fill="{fill}" font-weight="{weight}" text-anchor="{anchor}">{s}</text>'

def trees():
    """포리스트를 펴서 트리마다 {(시작 글자, 끝 글자, 기호): 깊이}. 낱말을 나누는 방법만 다른 것은 하나로 합친다."""
    L = X.lattice(TEXT); u = dict(text=TEXT, lattice=dict(n_vertex=L['n_vertex'], tokens=L['tokens']))
    out = subprocess.run([str(HERE.parents[1]/'target/release/klaw-syntax'), 'forest'], input=json.dumps(u)+'\n', capture_output=True, text=True, check=True).stdout
    r = json.loads(out); N = r['forest']['nodes']; T = {t['id']: t for t in L['tokens']}
    def go(i):
        res = set()
        for a in N[i]['alts']:
            kids = [go(k['node']) if 'node' in k else {(tuple(T[k['token']]['at']), ())} for k in a['kids']]
            for c in product(*kids):
                at = (min(x[0][0] for x in c), max(x[0][1] for x in c)); sub = tuple(y for x in c for y in x[1])
                # 같은 구간을 다시 덮는 하나짜리 규칙은 바깥 이름 하나만 보인다
                if N[i]['sym'] in SHOW and N[i]['sym'] != 'NN':
                    if len(sub) == 1 and sub[0][0] == at: sub = sub[0][2]
                    sub = ((at, N[i]['sym'], sub),)
                res.add((at, sub))
        return res
    return r, sorted({s for _, s in go(0)}, key=str)

def depth(n): return 1+max((depth(k) for k in n[2]), default=0)

def draw():
    r, ts = trees(); assert int(r['n_reads']) == len(ts) == 2, (r['n_reads'], len(ts))
    def spans(n): return {(n[0], n[1])} | {x for k in n[2] for x in spans(k)}
    sets = [set().union(*(spans(n) for n in t)) for t in ts]; same = sets[0] & sets[1]
    w = LEFT*2+CH*len(TEXT); y = 30; o = []
    for i, t in enumerate(ts):
        D = max(depth(n) for n in t)
        o.append(text(LEFT, y+8, f'읽기 {i+1}', 22, INK, 700, 'start')); y += 24
        def put(n, d):
            (a, b), sym, kids = n; name, c = SHOW[sym]; f, s = COLOR[c]; yy = y+d*(H+GAP); new = (n[0], n[1]) not in same
            o.append(f'<rect x="{LEFT+a*CH+2}" y="{yy}" width="{(b-a)*CH-4}" height="{H}" rx="7" fill="{f}" stroke="{s}" stroke-width="{5 if new else 2}"/>')
            o.append(text(LEFT+(a+b)/2*CH, yy+27, name, 18 if (b-a)*CH > 64 else 15, INK, 700 if new else 400))
            for k in kids: put(k, d+1)
        for n in t: put(n, 0)
        y += D*(H+GAP)+6
        for j, c in enumerate(TEXT): o.append(text(LEFT+(j+.5)*CH, y+26, c, 28, INK, 700))
        y += 78
    o.append(text(LEFT, y-12, '굵은 테두리가 두 읽기에서 다른 곳입니다. 나머지 상자는 포리스트에 한 번만 저장됩니다.', 17, SUB, 400, 'start'))
    return w, y+10, o

if __name__ == '__main__':
    w, h, o = draw()
    svg = f'<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}" font-family="Noto Sans CJK KR">'+''.join(o)+'</svg>'
    with tempfile.TemporaryDirectory() as d:
        p = Path(d)/'a.html'; p.write_text(f'<meta charset="utf-8"><body style="margin:0;background:#fff">{svg}', encoding='utf-8')
        subprocess.run(['google-chrome', '--headless', '--no-sandbox', '--disable-gpu', '--hide-scrollbars', '--force-device-scale-factor=2', f'--window-size={w},{h}', f'--user-data-dir={d}/u', f'--screenshot={HERE}/forest.png', p.as_uri()], check=True, capture_output=True)
    print('img/forest.png', w, h)

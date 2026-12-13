#!/usr/bin/env python3
"""README의 PNG 그림을 만든다. 값은 렉서를 불러서 얻고, 여기서는 배치만 정한다.

    python3 pilot/lexer/img/make.py        # google-chrome 과 Noto Sans CJK KR 글꼴이 필요
"""
import os, subprocess, sys, tempfile
from collections import defaultdict
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
import lexer as X

COLOR = {'noun': ('#dbeafe', '#2563eb'), 'verb': ('#dcfce7', '#16a34a'), 'end': ('#fef3c7', '#d97706'), 'josa': ('#fce7f3', '#db2777'),
         'off': ('#f3f4f6', '#9ca3af'), 'ref': ('#ede9fe', '#7c3aed')}
KIND = {'N': ('명사', 'noun'), 'XP': ('접두사', 'noun'), 'V': ('동사', 'verb'), 'XV': ('접미사', 'verb'), 'CP': ('이다', 'verb'), 'DT': ('관형사', 'off'), 'AD': ('부사', 'off'),
        **{k: ('어미', 'end') for k in ('EP', 'EF', 'EC', 'ET', 'EN')}, **{k: ('조사', 'josa') for k in ('JS', 'JO', 'JG', 'JB', 'JC', 'JX', 'JQ')}}
W = 1000
INK, SUB = '#111827', '#4b5563'

def text(x, y, s, size=20, fill=INK, weight=400, anchor='middle'):
    return f'<text x="{x}" y="{y}" font-size="{size}" fill="{fill}" font-weight="{weight}" text-anchor="{anchor}">{s}</text>'
def box(x, y, w, h, c, dash=False):
    f, s = COLOR[c]
    return f'<rect x="{x}" y="{y}" width="{w}" height="{h}" rx="8" fill="{f}" stroke="{s}" stroke-width="2"{" stroke-dasharray=\'6 4\'" if dash else ""}/>'
def line(x1, y1, x2, y2, c='#6b7280', w=2):
    if y1 == y2: return f'<line x1="{x1}" y1="{y1}" x2="{x2}" y2="{y2}" stroke="{c}" stroke-width="{w}"/>'
    m = (x1+x2)/2
    return f'<path d="M{x1} {y1} C{m} {y1} {m} {y2} {x2} {y2}" fill="none" stroke="{c}" stroke-width="{w}"/>'
def arrow(x, y1, y2):
    return f'<line x1="{x}" y1="{y1}" x2="{x}" y2="{y2-9}" stroke="#6b7280" stroke-width="3"/><path d="M{x-8} {y2-11} L{x+8} {y2-11} L{x} {y2} Z" fill="#6b7280"/>'
def dot(x, y, n):
    return f'<circle cx="{x}" cy="{y}" r="14" fill="#374151"/>' + text(x, y+6, n, 17, '#fff', 700)

def graph_png():
    """완성된 그래프. 상자의 가로 자리가 원문의 글자와 맞는다."""
    s = '이를 신고한 자'
    L = X.lattice(s)
    # 꼭짓점의 (가로, 세로). 한 글자를 두 형태소가 나눠 쓰는 자리(1, 6)는 글자 안쪽에 둔다
    V = {0: (40, 285), 1: (270, 215), 2: (195, 355), 3: (350, 285), 4: (505, 215), 5: (660, 355), 6: (746, 355), 7: (815, 285), 8: (960, 285)}
    ROW = {(0, 'V'): 215, (1, 'N'): 355, (2, 'ET'): 215, (3, 'JO'): 355, (4, 'N'): 165, (5, 'XP'): 245, (6, 'N'): 355, (7, 'N'): 285, (8, 'N'): 215, (9, 'XV'): 355, (10, 'ET'): 355, (11, 'N'): 285}
    assert {(t['id'], t['kind']) for t in L['tokens']} == set(ROW) and L['n_vertex'] == len(V)
    o = [text(40, 36, '원문', 18, SUB, 400, 'start')]
    for ch, a, b in (('이', 40, 195), ('를', 195, 350), ('신', 350, 505), ('고', 505, 660), ('한', 660, 815), ('자', 815, 960)):
        o += [f'<rect x="{a+3}" y="48" width="{b-a-6}" height="56" rx="6" fill="#f9fafb" stroke="#d1d5db" stroke-width="2"/>', text((a+b)/2, 87, ch, 32, INK, 700)]
    for x in (40, 195, 350, 505, 660, 815, 960):
        o.append(f'<line x1="{x}" y1="108" x2="{x}" y2="410" stroke="#e5e7eb" stroke-width="2" stroke-dasharray="3 5"/>')
    nodes = []
    for t in L['tokens']:
        (x1, y1), (x2, y2) = V[t['from']], V[t['to']]; y = ROW[t['id'], t['kind']]
        name, c = KIND[t['kind']]; narrow = x2-x1 < 100; g = 16 if narrow else 30
        a, b = x1+g, x2-g
        o += [line(x1, y1, a, y), line(b, y, x2, y2)]
        nodes += [box(a, y-31, b-a, 62, c), text((a+b)/2, y-3, t['base'], 24, INK, 700), text((a+b)/2, y+20, name, 14 if narrow else 17, SUB)]
    nodes += [dot(x, y, v) for v, (x, y) in V.items()]
    lx = 40
    for c, n in (('noun', '명사·접두사'), ('verb', '동사·접미사'), ('end', '어미'), ('josa', '조사')):
        nodes += [box(lx, 432, 26, 20, c), text(lx+36, 448, n, 17, SUB, 400, 'start')]; lx += 60+17*len(n)
    nodes += [f'<circle cx="{lx+10}" cy="442" r="9" fill="#374151"/>', text(lx+28, 448, f'꼭짓점 (0에서 8까지 가는 길 {X.n_paths(L)}개)', 17, SUB, 400, 'start')]
    return 470, o+nodes

def fate(seg):
    """조각의 Kiwi 후보가 하나씩 어떻게 되는지. {까닭: [(글자, 종류 이름, 색)]}"""
    n, edges, _ = X.KIWI.morph_graph(seg)
    kept = {(k, b) for a in X.lex(seg, '시작', 'mid') for (k, b, *_), _ in a}
    out = defaultdict(list)
    for a, b, _, ms in edges:
        ks = [X.kindof(f, t) for f, t in ms]; fs = [X.base(f) for f, _ in ms]
        if None in ks: out['unused'].append((seg[:1], '', 'off')); continue
        k, f = ks[0], fs[0]; tok = (f, *KIND[k])
        if len(ms) == 1 and (k, X.norm(k, f)) in kept: out['keep'].append(tok)
        elif a == 0 and '시작' not in X.AFTER[k]: out['front'].append(tok)
        elif (k in X.CLOSED or len(f) == 1) and (k, X.norm(k, f)) not in X.TABLE: out['table'].append(tok)
        else: out['dead'].append(tok)
    return len(edges), out, len({(k, b) for k, b in kept})

def steps_png():
    """글 하나가 네 단계를 지나는 모습"""
    s = '제3조에 따라 이를 신고한 자'
    parts = [(k, s[a:b]) for k, a, b in X.split(s)]
    total, F, left = fate('이를'); L = X.lattice(s)
    o = []; y = 20
    def stage(no, name, what, h):
        nonlocal y
        o.append(f'<rect x="20" y="{y}" width="{W-40}" height="{h}" rx="12" fill="#fff" stroke="#d1d5db" stroke-width="2"/>')
        o.append(text(44, y+36, f'{no} {name}'.strip(), 22, INK, 700, 'start')); o.append(text(44, y+64, what, 17, SUB, 400, 'start'))
        top = y; y += h
        return top
    def gap():
        nonlocal y
        o.append(arrow(W/2, y+4, y+32)); y += 36
    t = stage('', '입력', '조문 글 하나', 84); o.append(text(640, t+53, s, 28, INK, 700)); gap()
    t = stage('1.', 'split', '모양이 정해진 것을 먼저 자름', 110); x = 400
    for k, p in parts:
        w = 26+26*len(p); ref = k != 'SEG'
        o += [box(x, t+20, w, 44, 'ref' if ref else 'off'), text(x+w/2, t+51, p, 24, INK, 700), text(x+w/2, t+90, '확정' if ref else '', 17, COLOR['ref'][1], 700)]; x += w+10
    o.append(text(x-10, t+90, '회색 조각만 2번으로', 17, SUB, 400, 'end')); gap()
    def dots(t, n, hi):
        for i in range(n):
            o.append(f'<rect x="{400+(i%17)*32}" y="{t+22+(i//17)*34}" width="24" height="24" rx="5" fill="{"#16a34a" if i < hi else "#d1d5db"}"/>')
    t = stage('2.', 'graph', 'Kiwi 사전의 후보를 모두 받음', 130); known = total-len(F['unused']); dots(t, total, known); o.append(text(400, t+112, f'"이를"의 후보 {total}개. 쓰지 않는 종류 {total-known}개는 버림', 18, SUB, 400, 'start')); gap()
    t = stage('3.', 'check', '이음 규칙에 안 맞는 것을 뺌', 130); dots(t, known, len(F['keep'])); o.append(text(400, t+112, f'{known}개 가운데 {len(F["keep"])}개 남음', 18, SUB, 400, 'start')); gap()
    t = stage('4.', 'build', '같은 것끼리 합쳐 그래프로', 130); x = 400
    for a, b in ((('이', 'noun', '명사'), ('를', 'josa', '조사')), (('이르', 'verb', '동사'), ('ㄹ', 'end', '어미'))):
        for i, (f, c, n) in enumerate((a, b)):
            o += [box(x, t+18, 108, 62, c), text(x+54, t+46, f, 24, INK, 700), text(x+54, t+69, n, 16, SUB)]
            if i == 0: o.append(line(x+108, t+49, x+128, t+49))
            x += 128
        x += 20
    assert left == 4
    o.append(text(400, t+112, f'{len(F["keep"])}개를 합치면 형태소 {left}개, 나누는 방법 2가지', 18, SUB, 400, 'start')); gap()
    t = stage('', '출력', '조각들을 글 순서대로 이은 그래프', 84); o.append(text(640, t+52, f'꼭짓점 {L["n_vertex"]}개, 형태소 {len(L["tokens"])}개, 길 {X.n_paths(L)}개', 24, INK, 700))
    return y+20, o

def save(name, made):
    h, parts = made
    svg = f'<svg xmlns="http://www.w3.org/2000/svg" width="{W}" height="{h}" font-family="Noto Sans CJK KR"><rect width="100%" height="100%" fill="#fff"/>{"".join(parts)}</svg>'
    with tempfile.TemporaryDirectory() as d:
        (Path(d)/'a.html').write_text(f'<meta charset="utf-8"><style>body{{margin:0}}svg{{display:block}}</style>{svg}', encoding='utf-8')
        subprocess.run([os.environ.get('CHROME', 'google-chrome'), '--headless=new', '--no-sandbox', '--disable-gpu', '--hide-scrollbars', '--force-device-scale-factor=2',
                        f'--window-size={W},{h}', f'--screenshot={HERE/name}', f'file://{d}/a.html'], check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)

if __name__ == '__main__':
    save('graph.png', graph_png()); save('steps.png', steps_png())

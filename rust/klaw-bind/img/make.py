#!/usr/bin/env python3
"""README의 PNG 그림을 만든다. 이름·인용·뼈대는 klaw-bind 를 불러서 얻고, 여기서는 배치만 정한다.

    python3 rust/klaw-bind/img/make.py        # google-chrome 과 Noto Sans CJK KR 글꼴, 빌드한 klaw-bind 가 필요
"""
import json, subprocess, tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
BIN = HERE.parents[1]/'target/release/klaw-bind'
CH, X0 = 27, 40
INK, SUB = '#111827', '#4b5563'
C = dict(alias=('#fce7f3', '#db2777'), ref=('#dbeafe', '#2563eb'), verb=('#dcfce7', '#16a34a'), plain=('#f3f4f6', '#6b7280'))

def text(x, y, s, size=20, fill=INK, weight=400, anchor='middle'):
    return f'<text x="{x}" y="{y}" font-size="{size}" fill="{fill}" font-weight="{weight}" text-anchor="{anchor}">{s}</text>'

def box(x, y, w, h, c, sw=2): return f'<rect x="{x}" y="{y}" width="{w}" height="{h}" rx="7" fill="{C[c][0]}" stroke="{C[c][1]}" stroke-width="{sw}"/>'

def wide(s): return sum(.5 if c in ' ().,"' else 1 for c in s)
def pos(s, i): return X0+CH*wide(s[:i])

def line(s, y, marks):
    """글 한 줄과 색칠한 자리. marks: (시작, 끝, 색)"""
    o = [box(pos(s, a)-2, y-27, pos(s, b)-pos(s, a)+4, 36, c) for a, b, c in marks]
    return o+[text(pos(s, i)+CH*wide(c)/2, y, c, 25, INK, 600) for i, c in enumerate(s) if c != ' ']

def arrow(x1, y1, x2, y2, c):
    m = (y1+y2)/2
    return f'<path d="M{x1} {y1} C{x1} {m} {x2} {m} {x2} {y2}" fill="none" stroke="{C[c][1]}" stroke-width="3" marker-end="url(#{c})"/>'

def draw():
    law = (HERE.parent/'tests'/'cases.jsonl').read_text(encoding='utf-8').splitlines()[0]; L = json.loads(law)
    arts = {}
    for u in L['units']:
        p = arts.setdefault(u['art'], {}); p.setdefault(u['para'], []) if u['para'] else None
    index = dict(id=L['id'], name=L['name'], arts={str(a): [[p, []] for p in ps] for a, ps in arts.items()})
    with tempfile.TemporaryDirectory() as d:
        (Path(d)/'i').write_text(json.dumps(index)+'\n'); (Path(d)/'l').write_text(law+'\n')
        B = json.loads(subprocess.run([str(BIN), 'bind', '--index', f'{d}/i', f'{d}/l'], capture_output=True, text=True, check=True).stdout)
    up, u = [next(x for x in B['units'] if (x['art'], x['para']) == (3000, p)) for p in (1, 2)]
    ref, use, frame = u['refs'][0], u['uses'][0], u['sentences'][0]['frame']
    sym = B['symbols'][use['syms'][0]]; phrase = sym['target']['phrase'][0]
    assert ref['status'] == 'ok' and (ref['art'], ref['para']) == (3000, 1) and (sym['art'], sym['para']) == (3000, 1)
    a, b = up['text'], u['text']; W = int(pos(a, len(a))+X0); ya, yb = 88, 250; v = b.index('거부'), len(b)-1
    o = [text(X0, 38, f"{L['name']} 제3조 (지어낸 예문)", 19, SUB, 400, 'start')]
    o += [f'<rect x="{X0-10}" y="{ya-36}" width="{pos(a, len(a))-X0+20}" height="54" rx="9" fill="none" stroke="{C["ref"][1]}" stroke-width="2.5"/>']
    o += line(a, ya, [(*phrase, 'alias')])+line(b, yb, [(*use['at'], 'alias'), (*ref['at'], 'ref'), (*v, 'verb')])
    mid = lambda s, at: (pos(s, at[0])+pos(s, at[1]))/2
    x, r, t = mid(b, use['at']), mid(b, ref['at']), mid(a, phrase)
    o += [arrow(x, yb-30, t, ya+15, 'alias'), arrow(r, yb-30, r+420, ya+23, 'ref')]
    o += [text(x-8, yb-48, '약칭', 18, C['alias'][1], 700, 'end'), text(r+400, ya+70, '인용: 제3조제1항, 실제로 있음', 18, C['ref'][1], 700, 'start')]
    y = yb+46; names = dict(topic='주제', subject='주어', object='목적어', verb='서술어', mode='양상', neg='부정'); w = (W-2*X0-5*10)/6
    o.append(text(X0, y+8, '문장의 뼈대', 19, SUB, 700, 'start'))
    for i, (k, name) in enumerate(names.items()):
        val = [('아니' if z else '없음') if k == 'neg' else (z or '없음')+('다' if k == 'verb' else '') for z in frame[k]]; xx = X0+i*(w+10)
        c = 'verb' if k in ('verb', 'mode') else 'alias' if k == 'topic' else 'plain'
        o += [box(xx, y+24, w, 72, c), text(xx+w/2, y+48, name, 16, SUB), text(xx+w/2, y+80, ', '.join(val), 22, INK, 700)]
    return W, y+120, o

if __name__ == '__main__':
    w, h, o = draw()
    defs = ''.join(f'<marker id="{k}" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="5" markerHeight="5" orient="auto"><path d="M0 0L10 5L0 10z" fill="{v[1]}"/></marker>' for k, v in C.items())
    svg = f'<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}" font-family="Noto Sans CJK KR"><defs>{defs}</defs>'+''.join(o)+'</svg>'
    with tempfile.TemporaryDirectory() as d:
        p = Path(d)/'a.html'; p.write_text(f'<meta charset="utf-8"><body style="margin:0;background:#fff">{svg}', encoding='utf-8')
        subprocess.run(['google-chrome', '--headless', '--no-sandbox', '--disable-gpu', '--hide-scrollbars', '--force-device-scale-factor=2', f'--window-size={w},{h}', f'--user-data-dir={d}/u', f'--screenshot={HERE}/bound.png', p.as_uri()], check=True, capture_output=True)
    print('img/bound.png', w, h)

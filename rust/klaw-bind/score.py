#!/usr/bin/env python3
"""정답표(gold.tsv)로 문장의 뼈대를 채점한다. 실행: python3 rust/klaw-bind/score.py [--no-rules]

칸마다 (1) 정답이 후보에 있는가, (2) 값이 하나로 정해졌고 맞는가를 센다. 1단계(pilot/lexer, kiwipiepy)와 빌드한 klaw-bind 가 필요하다.
"""
import json, re, subprocess, sys, tempfile
from pathlib import Path
sys.dont_write_bytecode = True
HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parents[1]/'pilot'/'lexer'))
import lexer as X

SLOTS = dict(verb='서술어', mode='양상', neg='부정', topic='주제', subject='주어', object='목적어')

def norm(x):
    if isinstance(x, bool): return '아니' if x else '+'
    return '-' if x is None else re.sub(r'\s+', '', re.sub(r'\s(?:,|ㆍ|및|또는|그밖에|부터)\s', '/', x))

def main():
    rows = []
    for l in (HERE/'gold.tsv').read_text(encoding='utf-8').splitlines():
        c = l.split('\t')
        if l[0] == '>': rows[-1][1].append(c[1:])
        elif l[0] != '#': rows.append((c, []))
    with tempfile.TemporaryDirectory() as d:
        laws, index = Path(d)/'laws.jsonl', Path(d)/'index.jsonl'; index.write_text('')
        with laws.open('w', encoding='utf-8') as out:
            for c, _ in rows:
                L = X.lattice(c[4]); kind = 'para' if c[3] != '0' else 'article'
                unit = dict(art=int(c[2]), para=int(c[3]), kind=kind, text=c[4], lattice=dict(n_vertex=L['n_vertex'], tokens=L['tokens']))
                out.write(json.dumps(dict(id=c[0], name=c[0], units=[unit]))+'\n')
        run = subprocess.run([str(HERE.parent/'target/release/klaw-bind'), 'bind', *sys.argv[1:], '--index', str(index), str(laws)], capture_output=True, text=True)
    if run.returncode: sys.exit(run.stderr)
    n = every = one = wrong = 0; has = dict.fromkeys(SLOTS, 0); sure = dict.fromkeys(SLOTS, 0); bad = []
    for (c, gold), l in zip(rows, run.stdout.splitlines(), strict=True):
        got = [s for s in json.loads(l)['units'][0]['sentences'] if s.get('frame') or s['reads'] is None]
        assert len(got) == len(gold), f'{c[0]}: 문장 수가 다름'
        for s, g in zip(got, gold):
            n += 1; a = b = 0
            for k, want in zip(SLOTS, g):
                v = [norm(x) for x in (s.get('frame') or {}).get(k, [])]; ok = any(w in v for w in want.split('|'))
                has[k] += ok; sure[k] += ok and len(v) == 1; a += ok; b += ok and len(v) == 1; wrong += not ok and len(v) == 1
                if not ok: bad.append((c[0], SLOTS[k], want, v[:5]))
            every += a == len(SLOTS); one += b == len(SLOTS)
    print(f'문장 {n}: 여섯 칸의 정답이 모두 후보에 있음 {every}, 여섯 칸이 모두 하나로 정해져 맞음 {one}, 하나로 정했는데 틀린 칸 {wrong}')
    for k, name in SLOTS.items(): print(f'  {name}: 후보에 있음 {has[k]}, 하나로 정해져 맞음 {sure[k]}')
    for b in bad: print('빠짐', *b)

if __name__ == '__main__': main()

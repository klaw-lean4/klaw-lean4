#!/usr/bin/env python3
"""cases.txt → cases.jsonl. 1단계 출력을 함께 적어 두어, Rust 시험이 Kiwi 없이 돈다."""
import json, sys
from pathlib import Path
sys.dont_write_bytecode = True
HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parents[2]/'pilot'/'lexer'))
import lexer as X

laws = []
for line in (HERE/'cases.txt').read_text(encoding='utf-8').splitlines():
    if not line or line[0] == '#': continue
    if line.startswith('== '):
        _, id, name = line.split(' ', 2); laws.append(dict(id=id, name=name, units=[], want=[]))
    elif line.startswith('> '): laws[-1]['want'][-1].append(line[2:])
    else:
        at, text = line.split(' ', 1); art, para, item, mok = (int(x) for x in at.split('.')); L = X.lattice(text)
        kind = 'mok' if mok else 'item' if item else 'para' if para else 'article'
        laws[-1]['want'].append([])
        laws[-1]['units'].append(dict(art=art*1000, para=para, item=item*1000, mok=mok, kind=kind, text=text, lattice=dict(n_vertex=L['n_vertex'], tokens=L['tokens'])))
with open(HERE/'cases.jsonl', 'w', encoding='utf-8') as out:
    for x in laws: out.write(json.dumps(x, ensure_ascii=False)+'\n')

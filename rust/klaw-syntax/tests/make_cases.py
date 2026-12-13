#!/usr/bin/env python3
"""cases.txt → cases.jsonl. 1단계 출력을 함께 적어 두어, Rust 시험이 Kiwi 없이 돈다."""
import json, sys
from pathlib import Path
sys.dont_write_bytecode = True
HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parents[2]/'pilot'/'lexer'))
import lexer as X

def unbrace(s):
    """중괄호 친 글 → (글, [(시작, 끝)])"""
    text, stack, spans = '', [], []
    for c in s:
        if c == '{': stack.append(len(text))
        elif c == '}': spans.append((stack.pop(), len(text)))
        else: text += c
    assert not stack, s
    return text, spans

if __name__ == '__main__':
    with open(HERE/'cases.jsonl', 'w', encoding='utf-8') as out:
        for line in (HERE/'cases.txt').read_text(encoding='utf-8').splitlines():
            if not line or line[0] == '#': continue
            want, text = line.split(' ', 1); text, spans = unbrace(text); L = X.lattice(text)
            out.write(json.dumps(dict(want=want, text=text, spans=spans, lattice=dict(n_vertex=L['n_vertex'], tokens=L['tokens'])), ensure_ascii=False)+'\n')

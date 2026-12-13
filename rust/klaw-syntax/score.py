#!/usr/bin/env python3
"""정답표(gold.tsv)로 문법을 채점한다. 실행: python3 rust/klaw-syntax/score.py [--grammar F | --bind]

문장마다, 정답의 덩이가 모두 함께 든 트리가 포리스트에 있는지를 본다.
읽기를 마구 늘려도 이 값은 올라가므로 읽기 수도 함께 낸다. `--bind` 는 3단계의 빼기 규칙을 쓴 뒤를 채점한다. 1단계(pilot/lexer, kiwipiepy)와 빌드한 klaw-syntax 가 필요하다.
"""
import json, math, subprocess, sys
from pathlib import Path
sys.dont_write_bytecode = True
HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE/'tests'))
from make_cases import X, unbrace

def interval(k, n, z=1.96):
    """95% 구간(윌슨)"""
    p = k/n; d = 1+z*z/n; c = (p+z*z/2/n)/d; h = z*math.sqrt(p*(1-p)/n+z*z/4/n/n)/d
    return f'{100*(c-h):.0f}~{min(100, 100*(c+h)):.0f}%'

def main():
    ids, inp = [], []
    for line in (HERE/'gold.tsv').read_text(encoding='utf-8').splitlines():
        if line[0] == '#': continue
        id, _, s = line.split('\t'); text, spans = unbrace(s); L = X.lattice(text)
        ids.append((id, len(spans))); inp.append(json.dumps(dict(text=text, spans=spans, lattice=dict(n_vertex=L['n_vertex'], tokens=L['tokens']))))
    bind = '--bind' in sys.argv
    run = subprocess.run([str(HERE.parent/'target/release'/('klaw-bind' if bind else 'klaw-syntax')), 'gold', *[a for a in sys.argv[1:] if a != '--bind']], input='\n'.join(inp)+'\n', capture_output=True, text=True)
    if run.returncode: sys.exit(run.stderr)
    R = [json.loads(l) for l in run.stdout.splitlines()]; assert len(R) == len(ids), '문장이 둘로 잘렸음'
    for part in 'CD':
        r = [(n, x) for (id, n), x in zip(ids, R) if id[0] == part]; ok = sum(not x['miss'] for _, x in r); span = sum(n for n, _ in r)
        reads = sorted(float(x['n_reads'] or 'inf') for _, x in r)
        print(f"{part}: {len(r)}문장 가운데 {ok}문장에 정답 구조가 있음 (95% 구간 {interval(ok, len(r))}), 덩이 {span-sum(len(x['miss']) for _, x in r)}/{span}, 읽기 수 중앙 {reads[len(reads)//2]:g}")
    for (id, _), x in zip(ids, R):
        if x['miss']: print('빠짐', id, '' if x['ok'] else '(못 읽음)', x['miss'][:3])

if __name__ == '__main__': main()

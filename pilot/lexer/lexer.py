#!/usr/bin/env python3
"""어휘 분석기 시범판: 조문 글 하나 → 형태소 후보 그래프(Lattice).

명세는 docs/proposals/compiler-phases-io.md 4절, 쓰는 법은 README.md.
후보를 고르지 않는다. 사전과 이음 규칙이 허용한 길을 모두 남긴다.
"""
import argparse, functools, json, re, sys, warnings
from collections import defaultdict
from pathlib import Path

import kiwipiepy
from kiwipiepy import Kiwi

KIWI_VERSION = '0.25.1'
if kiwipiepy.__version__ != KIWI_VERSION:
    raise RuntimeError(f'kiwipiepy {KIWI_VERSION} 이 필요합니다 (지금 {kiwipiepy.__version__})')
with warnings.catch_warnings():
    warnings.filterwarnings('ignore', category=DeprecationWarning)
    # 위키 표제어 사전은 끈다("하나에", "등의"가 고유명사로 들어 있다)
    KIWI = Kiwi(num_workers=0, load_default_dict=False, load_multi_dict=False)
sys.setrecursionlimit(20000)

TABLE = {tuple(l.split('\t')) for l in (Path(__file__).with_name('table.tsv')).read_text(encoding='utf-8').splitlines()
         if l and not l.startswith('#')}

# ---------------------------------------------------------------- 모양이 정해진 것
REG=[
('NOTE',r'<[^<>]{1,80}>|\[[^\[\]]{0,20}(?:개정|신설|삭제|시행|이동)[^\[\]]{0,60}\]|\([\u4e00-\u9fff\u3400-\u4dbf\uf900-\ufaffㆍ·,\s]+\)'),
('REF',r'「[^「」]{1,120}」|(?<![가-힣])[가나다라마바사아자차카타파하거너더러머버서어저처커터퍼허]목(?![가-힣])|(?<![가-힣])[가나다라마바사아자차카타파하거너더러머버서어저처커터퍼허]목(?=(?:부터|까지|에|의|을|은|과|와|이|또는|및|중|외|본문|단서|\d))|제\d+(?:편|장|절|관|조|항|호)(?:의\d+)?(?:제\d+(?:항|호|조)(?:의\d+)?)*(?:(?<=호)[가나다라마바사아자차카타파하거너더러머버서어저처커터퍼허]목|(?<=\d)[가나다라마바사아자차카타파하거너더러머버서어저처커터퍼허]목)?'),
('DATE',r'\d{4}\s?[.년]\s?\d{1,2}\s?[.월]\s?\d{1,2}\s?[.일]'),
('NUM',r'\d[\d,]*(?:\.\d+)?'),
('N',r'[A-Za-zα-ωΑ-ΩⅠ-Ⅻ℃㎡㎥㎞㎏㎎㎝㎜ℓ％%㏈\u4e00-\u9fff\uf900-\ufaff]+')]
MARK=re.compile(r'\s*(?:[①-⑳㉑-㉟㊱-㊿]|\d+(?:의\d+)?\.|[가-힣]\.|\d+\)|[가-힣]\))')
RX=re.compile('|'.join(f'(?P<{k}{i}>{r})' for i,(k,r) in enumerate(REG)))
SYM={'(':'PO',')':'PC','（':'PO','）':'PC','"':'Q','“':'QO','”':'QC','：':'CM',"'":'Q','‘':'QO','’':'QC','.':'PE',',':'CM','、':'CM','ㆍ':'DOT','·':'DOT','・':'DOT','‧':'DOT',':':'CM',';':'CM','[':'PO',']':'PC','{':'PO','}':'PC','<':'PO','>':'PC','〈':'PO','〉':'PC','『':'QO','』':'QC','~':'OP','∼':'OP','～':'OP','-':'OP','－':'OP','―':'OP','/':'OP','×':'OP','÷':'OP','+':'OP','=':'OP','*':'OP','「':'QO','」':'QC','○':'OP','●':'OP','※':'OP','…':'OP','?':'PE'}
HAN=re.compile(r'[가-힣ㄱ-ㅎㅏ-ㅣ]+')
def split(text, kind=''):
    """모양이 정해진 것을 먼저 자른다. 나머지 한글 조각은 'SEG'."""
    out=[]; i=0
    m=MARK.match(text)
    if m and kind!='article': out.append(('MARK',*m.span())); i=m.end()
    q=0
    while i<len(text):
        if text[i].isspace(): i+=1; continue
        m=RX.match(text,i)
        if m: out.append((m.lastgroup.rstrip('0123456789'),i,m.end())); i=m.end(); continue
        m=HAN.match(text,i)
        if m: out.append(('SEG',i,m.end())); i=m.end(); continue
        k=SYM.get(text[i],'UNK')
        if k=='Q': k='QO' if q%2==0 else 'QC'; q+=1
        out.append((k,i,i+1)); i+=1
    return out

# ---------------------------------------------------------------- 종류와 이음 규칙
KIND={'NNG':'N','NNP':'N','NNB':'N','NP':'N','NR':'N','XR':'N','XSN':'N','XPN':'XP','XSV':'XV','XSA':'XV','XSM':'AD','VV':'V','VA':'V','VX':'V','VCP':'CP','VCN':'V',
'JKS':'JS','JKC':'JS','JKO':'JO','JKG':'JG','JKB':'JB','JKQ':'JQ','JC':'JC','JX':'JX','EP':'EP','EF':'EF','EC':'EC','ETM':'ET','ETN':'EN','MAG':'AD','MAJ':'AD','MM':'DT'}
CJM={'및','또는'}
J2=str.maketrans({'ᆫ':'ㄴ','ᆯ':'ㄹ','ᆷ':'ㅁ','ᆸ':'ㅂ','ᆻ':'ㅆ','ᆼ':'ㅇ','ᆺ':'ㅅ'})
ALJ={('JX','은'):'는',('JO','을'):'를',('JS','이'):'가',('JB','과'):'와',('JC','과'):'와',('JB','으로'):'로',('JB','으로서'):'로서',('JB','으로써'):'로써',('JC','이나'):'나',('JX','이나'):'나',('JC','이며'):'며',('JX','이라도'):'라도',('JX','이든'):'든',('JQ','이라고'):'라고'}
COND={('JX','은'):1,('JX','는'):0,('JO','을'):1,('JO','를'):0,('JS','이'):1,('JS','가'):0,('JB','과'):1,('JC','과'):1,('JB','와'):0,('JC','와'):0,('JC','이나'):1,('JC','나'):0,('JX','이나'):1,('JX','나'):0,('JB','으로'):2,('JB','로'):3,('JB','으로서'):2,('JB','로서'):3,('JB','으로써'):2,('JB','로써'):3}
CLS={'N':'체언','NUM':'체언','REF':'체언','DATE':'체언','NOTE':'체언','V':'어간','XV':'어간','CP':'이다','EP':'어간','EF':'종결','EC':'연결','ET':'관형','EN':'체언','XP':'접두',
'JS':'격','JO':'격','JG':'관형격','JB':'조사','JC':'시작','JX':'조사','JQ':'조사','AD':'부사','DT':'관형','CJ':'시작'}
E_={'어간','이다'}
AFTER={'N':{'시작','체언','접두','관형','부사'},'XP':{'시작','체언'},'DT':{'시작'},'AD':{'시작','체언'},'CJ':{'시작','체언'},'V':{'시작','체언','부사','이음'},
'XV':{'체언','부사'},'CP':{'체언','조사'},'EP':E_,'EF':E_,'EC':E_,'ET':E_,'EN':E_,
'JS':{'체언','조사','지'},'JO':{'체언','조사','지'},'JG':{'체언','조사'},'JB':{'체언','조사','지'},'JC':{'체언','조사'},'JX':{'체언','조사','연결','이음','지','부사'},'JQ':{'종결','체언'}}
SOLO=set('의을은하한로라이그저나다는에')     # 조사·어미와 글자가 같아 다른 명사에 붙지 않는 한 음절 명사
CANON={'하','되','받','시키','당하'}             # 체언 바로 뒤에서는 늘 XV
END={'격','체언','종결','연결','이음','지','관형','조사','관형격','부사','시작'}   # 조각이 끝날 수 있는 부류
CLOSED={'JS','JO','JG','JB','JC','JX','JQ','EF','EC','ET','EN','EP','DT','XV','XP'}   # 표에 있는 것만 받는 종류
NOCP={('ET','는'),('EF','ㄴ다'),('EF','는다'),('EC','고자'),('EC','려고'),('EC','려면'),('ET','려는'),('EC','도록'),('ET','ㄴ다는'),('EC','ㄴ다고')}   # "이다" 뒤에 못 오는 어미

def cls(k,f):
    """형태소의 부류. 다음 형태소가 올 수 있는지를 정한다."""
    if k=='EC':
        if f=='어': return '이음'
        if f.endswith('지'): return '지'
    return CLS[k]
def jong(c):
    """받침 번호(0이면 없음). 한글 음절이 아니면 None"""
    o=ord(c)-0xAC00
    return o%28 if 0<=o<11172 else None
def coda_ok(k,f,prev):
    """은/는, 을/를, 이/가, 과/와, 으로/로가 앞 글자의 받침과 맞는가"""
    c=COND.get((k,f)); j=jong(prev) if prev else None
    if c is None or j is None: return True
    return (j>0)==(c==1) if c in(0,1) else (j>0 and j!=8) if c==2 else j in(0,8)
def base(f): return f.translate(J2)
def norm(k,f):
    """소리만 다른 형태를 기본형 하나로"""
    f=base(f)
    if k in('EF','EC','EP','ET','EN') and f not in('으','아니'):
        for a,b in (('여','어'),('아','어'),('으','')):
            if f.startswith(a): f=b+f[1:]; break
    return ALJ.get((k,f),f)
def kindof(form,tag):
    """Kiwi 꼬리표 → 종류. 법령에 쓰지 않는 것은 None"""
    t=tag.split('-')[0]
    if t not in KIND: return None
    f=base(form); k=KIND[t]
    if f in CJM and t in('MAJ','MAG'): k='CJ'
    if k=='JG' and f!='의' or k=='JO' and f not in('을','를') or k=='JX' and f=='ㄴ' or k=='ET' and f=='ㅁ': return None
    if k in('EF','EC') and f in('ㄴ','ㅁ','서','소','사','시','이'): return None
    if k=='EC' and f in('다','ㄴ다','는다'): k='EF'
    return k

# ---------------------------------------------------------------- 조각 하나
@functools.lru_cache(maxsize=None)
def graph(seg):
    """Kiwi가 점수를 매기기 전에 만든 형태소 그래프. 돌려주는 값: 끝 상태, {상태: [(다음, 형태소들, 시작, 끝)]}"""
    n,edges,pos=KIWI.morph_graph(seg); E=defaultdict(list)
    for a,b,_,m in edges:
        ks=[kindof(f,t) for f,t in m]
        if None not in ks: E[a].append((b,tuple((k,base(f)) for k,(f,_) in zip(ks,m)),pos[a][0],pos[b][1]))
    return n-1,E
def spans(seg,ms,s,e):
    """한 화살표에 형태소가 여럿일 때(하여야 = 하+어야) 글자 구간을 나눈다"""
    if len(ms)==1: return [(s,e)]
    out=[]; a=s
    for i,(k,f) in enumerate(ms):
        if i==len(ms)-1: out.append((a,e)); break
        p=0
        while p<len(f) and a+p<e and seg[a+p]==f[p]: p+=1
        if p==0 and k=='CP': out.append((a,a)); continue
        out.append((a,min(e,a+p+(p<len(f))))); a=min(a+p,e-1)
    return out
def check(seg,E,end,left,right,wide,b,ms,s,e,c,prev,v0,alln):
    """화살표 하나가 이음 규칙에 맞으면 토큰들 [(종류,기본형,시작,끝)], 아니면 None.

    c: 앞 형태소의 부류, prev: 앞 형태소, v0: 앞 화살표가 떠난 상태, alln: 여기까지 모두 명사인가, wide: 표를 느슨하게 보는가"""
    sig=[]; pv=seg[s-1] if s>0 else None; sp=spans(seg,ms,s,e)
    for i,(k,f) in enumerate(ms):
        nf=norm(k,f); last=b==end and i==len(ms)-1; q=ms[i-1] if i else prev
        # 앞 형태소의 부류
        if c not in AFTER[k] and not(i>0 and k=='V' and c=='연결'): return None
        if k=='AD' and c=='체언' and f!='없이': return None
        # 표: 닫힌 종류와 한 음절 낱말
        if (k in CLOSED or len(f)==1 and not(wide and k in('N','V'))) and (k,nf) not in TABLE: return None
        # 받침
        if i==0:
            if not coda_ok(k,f,pv): return None
            if (k,f)==('CP','이') and len(ms)>1 and e-s<len(''.join(x[1] for x in ms)) and pv and jong(pv): return None
        # 문장 끝 어미의 자리
        if k=='EF' and not f.endswith('다'):
            if not last and not any(x[0]=='JQ' for y in E.get(b,()) for x in y[1]): return None
            if last and right not in('end','close'): return None
        if k=='EC' and last and right=='end': return None
        # 명사
        if k=='N' and len(f)==1 and f in SOLO and c in('체언','접두','관형','부사'): return None
        if k=='N' and q and q[0]=='N' and len(q[1])==1 and q[1] in SOLO and s>1: return None
        if k in('N','XP') and c=='관형' and not wide and ((('DT|N',q[1]+'+'+f) if q[0]=='DT' else ('ET|N',f)) not in TABLE): return None
        if k=='N' and q and q[0]=='DT' and (q[1]+f in('별표','별지') or any(y[0]==b and y[1][0][0] in('N','AD','DT') for y in E.get(v0,()))): return None
        # 용언
        if k=='XV' and c=='체언' and left=='시작' and alln and any(y[1][0]==('V',seg[:s]+f) for y in E.get(0,())): return None
        if c=='이다' and (k,nf) in NOCP: return None
        if k=='V' and c=='체언' and (f in CANON or ('N|V',f) not in TABLE): return None
        if k=='V' and c in('이음','연결') and (i>0 or ('V|V',f) not in TABLE): return None
        # 사전에 통째로 있는 부사("다만")는 다시 쪼개지 않는다
        if k in('JX','N','V') and q and q[0]=='AD' and any(y[0]==b and len(y[1])==1 and y[1][0][0]=='AD' for y in E.get(v0,())): return None
        # "하"가 통째로 준 말은 ㄱ·ㄷ·ㅂ·ㅅ 받침 뒤에서만 (생각건대 ○, 한하다→한다 ×)
        if i==1 and k in('EF','EC','EN') and ms[0][1].endswith('하') and e-s==len(ms[0][1])-1+len(f) and seg[s:e].endswith(f):
            if (jong(seg[e-len(f)-1]) if e-len(f)-1>=0 else 0) not in(1,2,3,7,17,18,19): return None
        sig.append((k,seg[s:e] if k in('N','XP') else nf,*sp[i])); c=cls(k,nf)
    return sig
def build(seg,left,right,wide=False):
    """조각 하나 → 가장 작은 그래프. 꼭짓점 = 뒤에 이어질 수 있는 것의 집합. 길을 늘어놓지 않는다."""
    end,E=graph(seg)
    ids={}; arcs=[]                      # arcs[j]: ((토큰, 다음 꼭짓점), …)
    def intern(d):
        key=tuple(sorted(d.items(),key=lambda x:(x[0][2],x[0][3],x[0][0],x[0][1])))
        if key not in ids: ids[key]=len(arcs); arcs.append(key)
        return ids[key]
    END_=intern({}); mm={}
    def merge(a,b):
        if a==b: return a
        k=(min(a,b),max(a,b))
        if k not in mm:
            assert END_ not in k         # put이 끝으로 가는 화살표를 따로 둔다
            d=dict(arcs[k[0]])
            for tk,c in arcs[k[1]]: put(d,tk,c)
            mm[k]=intern(d)
        return mm[k]
    def put(d,tk,c):
        # 같은 형태소가 한쪽은 끝, 한쪽은 길이 0인 형태소로 이어지면 화살표를 둘로 둔다
        if c==END_: d[tk[:4]+('끝',)]=c
        else: d[tk]=merge(d[tk],c) if tk in d else c
    @functools.lru_cache(maxsize=None)
    def go(v,c,prev0,v0,alln):
        if v==end: return END_ if c in END else None
        d={}
        for b,ms,s,e in E.get(v,()):
            sig=check(seg,E,end,left,right,wide,b,ms,s,e,c,prev0,v0,alln)
            if not sig: continue
            cc=cls(sig[-1][0],sig[-1][1])
            x=go(b,cc,ms[-1],v,alln and all(k in('N','XP') for k,_ in ms))
            if x is None: continue
            for tk in reversed(sig[1:]): x=intern({tk[:4]+('끝',) if x==END_ else tk:x})
            put(d,sig[0],x)
        return intern(d) if d else None
    r=go(0,left,None,0,True)
    if r is None: return None
    ren={}; order=[]                     # 뿌리에서 닿는 것만, 위상 순서로
    def top(j):
        if j in ren: return
        ren[j]=-1
        for _,c in arcs[j]: top(c)
        order.append(j)
    top(r); order.reverse(); num={j:i for i,j in enumerate(order)}
    return [[(tk,num[c]) for tk,c in arcs[j]] for j in order]

# ---------------------------------------------------------------- 글 하나
LEFT={'REF':'체언','DATE':'체언','NUM':'체언','N':'체언','NOTE':'체언','PC':'체언','QC':'체언'}
def ctx(text,parts,i):
    """조각의 왼쪽 부류와 오른쪽 자리. 조각의 결과는 (글자, 이 둘)만으로 정해진다."""
    k,s,e=parts[i]
    l='시작'
    if i and parts[i-1][2]==s: l=LEFT.get(parts[i-1][0],'시작')
    r='mid'
    if i+1==len(parts): r='end'
    else:
        nk,ns,_=parts[i+1]
        if nk=='PE' or (nk=='NOTE' and text[ns] in '<['): r='end'
        elif nk in('PC','QC') and ns==e: r='close'
        elif nk=='CM' and ns==e: r='mid'
    return l,r

@functools.lru_cache(maxsize=None)
def lex(seg,left,right):
    """조각 하나. 길이 없으면 한 번만 느슨하게 다시 찾는다. 그래도 없으면 None"""
    return build(seg,left,right) or build(seg,left,right,wide=True)

def lattice(text, kind=''):
    """글 하나 → {n_vertex, tokens, unread}. kind가 'article'이면 맨 앞 번호를 MARK로 보지 않는다."""
    arcs=[]; unread=[]; cur=0; parts=split(text,kind)
    for i,(k,s,e) in enumerate(parts):
        if k=='SEG':
            g=lex(text[s:e],*ctx(text,parts,i))
            if g:
                for j,a in enumerate(g):
                    for tk,c in a: arcs.append((cur+j,cur+c,tk[0],tk[1],s+tk[2],s+tk[3]))
                cur+=len(g)-1; continue
            unread.append(dict(stage=1,at=[s,e],why='no_morph')); k='UNK'
        elif k=='UNK': unread.append(dict(stage=1,at=[s,e],why='unknown_char'))
        arcs.append((cur,cur+1,k,text[s:e],s,e)); cur+=1
    return dict(n_vertex=cur+1,
                tokens=[{'id':i,'kind':a[2],'base':a[3],'at':[a[4],a[5]],'from':a[0],'to':a[1]} for i,a in enumerate(sorted(arcs))],
                unread=unread)

def n_paths(L):
    """길의 수. 늘어놓지 않고 센다."""
    n=[0]*L['n_vertex']; n[-1]=1; out=defaultdict(list)
    for t in L['tokens']: out[t['from']].append(t['to'])
    for v in range(L['n_vertex']-2,-1,-1): n[v]=sum(n[w] for w in out[v])
    return n[0]

def violations(text, L):
    """명세 4.5절의 검사. 어긴 것의 이름을 돌려준다."""
    T=L['tokens']; st=defaultdict(list); en=defaultdict(list); bad=[]
    for t in T: st[t['from']].append(t); en[t['to']].append(t)
    cov={i for t in T for i in range(*t['at'])}
    if any(not c.isspace() and i not in cov for i,c in enumerate(text)): bad.append('L1')
    if any(t['from']>=t['to'] for t in T): bad.append('L2')
    if any(a['at'][1]-b['at'][0]>1 for v in st for a in en.get(v,()) for b in st[v]): bad.append('L3')
    if set(st)!=set(range(L['n_vertex']-1)) or set(en)!=set(range(1,L['n_vertex'])): bad.append('L4')
    return bad

def main():
    ap=argparse.ArgumentParser(description='조문 글 → 형태소 후보 그래프')
    ap.add_argument('text',nargs='?',help='글 하나')
    ap.add_argument('--json',action='store_true',help='Lattice를 JSON으로')
    ap.add_argument('--check',metavar='FILE',help='한 줄에 글 하나인 파일을 모두 돌려 검사 L1~L4와 크기를 센다')
    a=ap.parse_args()
    if a.check:
        bad=defaultdict(int); n=tok=un=0
        for line in open(a.check,encoding='utf-8'):
            x=line.rstrip('\n')
            if not x.strip(): continue
            L=lattice(x); n+=1; tok+=len(L['tokens']); un+=bool(L['unread'])
            for b in violations(x,L): bad[b]+=1
        print(f'글 {n}, 토큰 {tok}, unread가 있는 글 {un}, 어긴 글',{k:bad[k] for k in('L1','L2','L3','L4')})
        sys.exit(1 if any(bad.values()) else 0)
    if not a.text: ap.error('글이나 --check가 필요합니다')
    L=lattice(a.text)
    if a.json: print(json.dumps(L,ensure_ascii=False)); return
    for t in L['tokens']: print(f"{t['id']}\t{t['kind']}\t{t['base']}\t[{t['at'][0]}, {t['at'][1]})\t{t['from']}→{t['to']}")
    print(f"꼭짓점 {L['n_vertex']}, 토큰 {len(L['tokens'])}, 길 {n_paths(L)}, 못 읽음 {L['unread'] or '없음'}")

if __name__=='__main__': main()

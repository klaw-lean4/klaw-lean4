"""README 배너와 로고(SVG)를 만든다.

글자는 Inter(SIL OFL) 윤곽선으로 바꿔 넣으므로 보는 쪽 글꼴에 의존하지 않는다.
필요: pip install fonttools, Inter 글꼴(FD 경로).
사용: python3 scripts/make_brand.py assets
상징: 저울(법) + 기둥 자리의 §(조문). 수치는 넣지 않는다.
"""
import sys
from fontTools.ttLib import TTFont
from fontTools.pens.svgPathPen import SVGPathPen
from fontTools.pens.transformPen import TransformPen
FD='/usr/share/fonts/opentype/inter/'
_f={}
def font(n):
    if n not in _f: _f[n]=TTFont(FD+n)
    return _f[n]
def text_path(s, fname, size, x, y, anchor='start', track=0):
    f=font(fname); gs=f.getGlyphSet(); cmap=f.getBestCmap(); upm=f['head'].unitsPerEm
    sc=size/upm; hm=f['hmtx']
    names=[cmap[ord(c)] for c in s]
    w=sum(hm[n][0] for n in names)*sc+track*(len(s)-1)
    if anchor=='middle': x-=w/2
    pen=SVGPathPen(gs); cx=x
    for n in names:
        tp=TransformPen(pen,(sc,0,0,-sc,cx,y)); gs[n].draw(tp); cx+=hm[n][0]*sc+track
    return pen.getCommands(), w
def mark(ink, line, accent):
    # 100x100 좌표계. 저울 + § 기둥
    sect,_=text_path('§','Inter-SemiBold.otf',46,50,74,'middle')
    return f'''<rect width="100" height="100" rx="22" fill="{ink}"/>
<g fill="none" stroke="{line}" stroke-width="3.2" stroke-linecap="round" stroke-linejoin="round">
<path d="M20 30 H80"/>
<path d="M20 30 L11 55 M20 30 L29 55 M80 30 L71 55 M80 30 L89 55"/>
<path d="M50 24 V37"/>
<path d="M38 84 H62"/>
</g>
<g fill="{accent}"><path d="M9 55 H31 A11 9 0 0 1 9 55 Z M69 55 H91 A11 9 0 0 1 69 55 Z"/><circle cx="50" cy="22" r="3.6"/></g>
<path d="{sect}" fill="{line}"/>'''
def logo():
    return f'''<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100" width="256" height="256" role="img" aria-label="klaw-lean4 logo">
<title>klaw-lean4</title>
{mark('#1B2536','#FFFFFF','#C9A227')}
</svg>
'''
def banner(dark):
    W,H=1280,260
    bg='#0D1117' if dark else '#FFFFFF'
    border='#30363D' if dark else '#D0D7DE'
    fg='#E6EDF3' if dark else '#1B2536'
    sub='#9198A1' if dark else '#59636E'
    acc='#C9A227'
    t1,w1=text_path('klaw-lean4','InterDisplay-SemiBold.otf',76,0,0)
    t2,w2=text_path('Korean Law Compiler & Lean 4 Formal Verifier','Inter-Regular.otf',27,0,0)
    tile=150; gap=44
    tw=max(w1,w2); total=tile+gap+tw; x0=(W-total)/2; ty=(H-tile)/2
    tx=x0+tile+gap
    t1,_=text_path('klaw-lean4','InterDisplay-SemiBold.otf',76,tx,H/2+12)
    t2,_=text_path('Korean Law Compiler & Lean 4 Formal Verifier','Inter-Regular.otf',27,tx,H/2+62)
    inktile='#1B2536' if not dark else '#1F2A3C'
    return f'''<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {W} {H}" width="{W}" height="{H}" role="img" aria-label="klaw-lean4 — Korean Law Compiler &amp; Lean 4 Formal Verifier">
<title>klaw-lean4 — Korean Law Compiler &amp; Lean 4 Formal Verifier</title>
<rect x="0.5" y="0.5" width="{W-1}" height="{H-1}" rx="16" fill="{bg}" stroke="{border}"/>
<g transform="translate({x0:.2f} {ty:.2f}) scale({tile/100})">
{mark(inktile,'#FFFFFF',acc)}
</g>
<rect x="{tx:.2f}" y="{H/2-74}" width="40" height="4" rx="2" fill="{acc}"/>
<path d="{t1}" fill="{fg}"/>
<path d="{t2}" fill="{sub}"/>
</svg>
'''
out=sys.argv[1]
open(out+'/logo.svg','w').write(logo())
open(out+'/banner-light.svg','w').write(banner(False))
open(out+'/banner-dark.svg','w').write(banner(True))

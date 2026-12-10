#!/usr/bin/env python3
"""해설 문서(docs/guide)를 언어별 PDF 한 권으로 묶는다.

  python3 scripts/guide_build.py               ko·en 두 권을 docs/guide/pdf/ 에 만든다
  python3 scripts/guide_build.py --lang ko     한 권만
  python3 scripts/guide_build.py --md-only     PDF 대신 합친 마크다운만 (pandoc 없이 확인용)

필요한 것: pandoc 3.x, XeLaTeX (TeX Live·MiKTeX·TinyTeX 기본 묶음; fontspec, fancyvrb, xcolor, etoolbox 만 씀).
글꼴은 운영체제별 기본값을 쓰고, --main-font / --bold-font / --mono-font / --hanmono-font / --sym-font
(또는 GUIDE_MAIN_FONT 같은 환경변수)로 바꾼다. xelatex 이 PATH 에 없으면 흔한 TinyTeX 위치를 찾아 본다.

하는 일
  1. 장 파일을 order 순으로 읽고 머리말을 떼어 낸다 (머리말은 scripts/guide_check.py 가 검사한다)
  2. 장 제목 아래에 "갱신일 · 기준 커밋 · 설명하는 소스" 줄을 넣는다
  3. 장 사이 링크(NN-이름.md)는 PDF 안의 장 앵커로, 저장소 파일 링크는 GitHub 주소로 바꾼다
  4. CHANGELOG.md 를 부록으로 붙이고 pandoc + XeLaTeX 로 PDF 를 만든다
  5. pdf/manifest.json 에 원문 해시를 남겨, 원문이 바뀌었는데 PDF 가 그대로면 guide_check 가 알린다
"""
import argparse
import datetime
import json
import os
import platform
import re
import shutil
import subprocess
import sys
import tempfile

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import guide_check as gc  # noqa: E402

ROOT, GUIDE, LANGS = gc.ROOT, gc.GUIDE, gc.LANGS
REPO_URL = "https://github.com/klaw-lean4/klaw-lean4/blob/develop/"

TEXT = {
    "ko": {
        "title": "klaw-lean4 해설서",
        "subtitle": "법·논리·Lean을 처음 보는 사람을 위한 대한민국 법령 컴파일러 안내",
        "toc": "차례",
        "updated": "갱신",
        "basis": "기준 커밋",
        "sources": "설명하는 소스",
        "appendix": "부록: 문서 갱신 기록",
        "chap": ("제", "장"),  # 제3장
        "built": "만든 날",
    },
    "en": {
        "title": "The klaw-lean4 Guide",
        "subtitle": "A deterministic compiler for Korean statutes, explained for readers new to law, logic, and Lean",
        "toc": "Contents",
        "updated": "Updated",
        "basis": "Basis commit",
        "sources": "Sources described",
        "appendix": "Appendix: Document Change Log",
        "chap": ("Chapter ", ""),
        "built": "Built",
    },
}


def default_fonts():
    """main: 본문, bold: 굵은 본문, mono: 코드(라틴), hanmono: 코드 속 한글(고정폭), sym: 주 글꼴에 없는 기호."""
    if platform.system() == "Windows":
        return {"main": "Malgun Gothic", "bold": "Malgun Gothic Bold", "mono": "Consolas",
                "hanmono": "GulimChe", "hanscale": "0.968", "sym": "Segoe UI Symbol"}
    if platform.system() == "Darwin":
        return {"main": "Apple SD Gothic Neo", "bold": "Apple SD Gothic Neo Bold", "mono": "Menlo",
                "hanmono": "Apple SD Gothic Neo", "sym": "Apple Symbols"}
    return {"main": "Noto Sans CJK KR", "bold": "Noto Sans CJK KR Bold", "mono": "DejaVu Sans Mono",
            "hanmono": "Noto Sans Mono CJK KR", "sym": "DejaVu Sans"}


def find_pandoc():
    """pandoc 이 PATH 에 없으면 흔한 Windows 설치 위치를 PATH 에 더한다."""
    if shutil.which("pandoc"):
        return True
    for c in (os.path.join(os.environ.get("LOCALAPPDATA", ""), "Pandoc"),
              os.path.join(os.environ.get("ProgramFiles", ""), "Pandoc")):
        if os.path.exists(os.path.join(c, "pandoc.exe" if os.name == "nt" else "pandoc")):
            os.environ["PATH"] = c + os.pathsep + os.environ.get("PATH", "")
            return True
    return False


def find_tex():
    """xelatex 이 PATH 에 없으면 흔한 TinyTeX 위치를 PATH 에 더한다."""
    if shutil.which("xelatex"):
        return True
    cands = [os.path.join(os.environ.get("APPDATA", ""), "TinyTeX", "bin", "windows"),
             os.path.expanduser("~/.TinyTeX/bin/x86_64-linux"),
             os.path.expanduser("~/Library/TinyTeX/bin/universal-darwin")]
    for c in cands:
        if os.path.exists(os.path.join(c, "xelatex.exe" if os.name == "nt" else "xelatex")):
            os.environ["PATH"] = c + os.pathsep + os.environ.get("PATH", "")
            return True
    return False


def rewrite_links(body, ids, lang):
    """장 링크 → 장 앵커, 저장소 상대 경로 → GitHub 주소."""
    def repl(m):
        text, target = m.group(1), m.group(2)
        if re.match(r"^[a-z]+://|^#|^mailto:", target):
            return m.group(0)
        path, _, frag = target.partition("#")
        fm = gc.FILE_RX.match(os.path.basename(path))
        if fm and fm.group(2) in ids and (path.count("/") == 0 or path.startswith("../")):
            return f"[{text}](#chap-{fm.group(2)})"
        norm = os.path.normpath(os.path.join(f"docs/guide/{lang}", path)).replace("\\", "/")
        if norm.startswith(".."):
            return m.group(0)
        return f"[{text}]({REPO_URL}{norm}{('#' + frag) if frag else ''})"
    return re.sub(r"(?<!!)\[([^\]]+)\]\(([^)\s]+)\)", repl, body)


def chapter_md(c, lang, ids):
    t = TEXT[lang]
    body = rewrite_links(c["body"], ids, lang)
    lines = body.splitlines()
    for i, ln in enumerate(lines):
        if ln.startswith("# "):
            unnum = " .unnumbered" if c["order"] == 0 or c["order"] >= 90 else ""
            lines[i] = f"{ln} {{#chap-{c['id']}{unnum}}}"
            srcs = ", ".join(f"`{s}`" for s in c["sources"])
            stamp = (f"> {t['updated']} {c['updated']} · {t['basis']} `{c['basis_commit']}`  \n"
                     f"> {t['sources']}: {srcs}")
            lines[i + 1:i + 1] = ["", stamp, ""]
            break
    # 장 안의 '# ' 은 첫 줄 하나뿐이어야 한다. 나머지 제목은 그대로 둔다.
    return "\n".join(lines)


def changelog_md(lang):
    p = os.path.join(GUIDE, "CHANGELOG.md")
    if not os.path.exists(p):
        return ""
    text = open(p, encoding="utf-8").read()
    out = []
    for ln in text.splitlines():
        if ln.startswith("# "):
            continue
        if ln.startswith("#"):
            ln = "#" + ln  # 한 단계 내린다
        out.append(ln)
    return f"# {TEXT[lang]['appendix']} {{#chap-changelog .unnumbered}}\n\n" + "\n".join(out).strip() + "\n"


def assemble(lang, chapters):
    ids = {c["id"] for c in chapters}
    parts = [chapter_md(c, lang, ids) for c in sorted(chapters, key=lambda c: c["order"])]
    parts.append(changelog_md(lang))
    return "\n\n".join(parts)


def metadata(lang, fonts, basis, built):
    t = TEXT[lang]
    pre, suf = t["chap"]
    head = "\n".join([
        f"\\newcommand{{\\guidemain}}{{{fonts['main']}}}",
        f"\\newcommand{{\\guidebold}}{{{fonts['bold']}}}",
        f"\\newcommand{{\\guidemono}}{{{fonts['mono']}}}",
        f"\\newcommand{{\\guidehanmonofont}}{{{fonts['hanmono']}}}",
        f"\\newcommand{{\\guidehanscale}}{{{fonts.get('hanscale', '0.88')}}}",
        f"\\newcommand{{\\guidesym}}{{{fonts['sym']}}}",
        f"\\newcommand{{\\guidechapprefix}}{{{pre}}}",
        f"\\newcommand{{\\guidechapsuffix}}{{{suf}}}",
        # 한국어는 어절(띄어쓰기) 단위로만 줄을 나눈다: 영어 하이픈 규칙이 한글 낱말을 자르지 않게 끈다
        "\\newcommand{\\guidehyphenation}{" + ("\\lefthyphenmin=62\\relax\\sloppy" if lang == "ko" else "\\relax") + "}",
    ])
    return {
        "title": t["title"],
        "subtitle": t["subtitle"],
        "date": f"{t['built']} {built} · {t['basis']} {basis}",
        "toc-title": t["toc"],
        "documentclass": "report",
        "papersize": "a4",
        "fontsize": "10.5pt",
        "geometry": ["margin=22mm", "headheight=14pt"],
        "colorlinks": True,
        "linkcolor": "blue!50!black",
        "urlcolor": "blue!50!black",
        "header-includes-pre": head,
    }


def write_stubs(td):
    """pandoc 기본 템플릿이 부르지만 이 문서에는 필요 없는 패키지가 TeX 배포판에 없으면 빈 대역을 둔다.
    (예: caption 은 표 제목용인데 해설서 표에는 제목이 없다.) 쓴 대역 이름 목록을 돌려준다."""
    stubs = {
        "caption": "\\ProvidesPackage{caption}[2000/01/01 guide stub]\n\\newcommand{\\captionsetup}[2][]{}\n",
    }
    out = []
    kpse = shutil.which("kpsewhich")
    for name, body in stubs.items():
        found = False
        if kpse:
            r = subprocess.run([kpse, name + ".sty"], capture_output=True, text=True)
            found = bool(r.stdout.strip())
        if not found:
            with open(os.path.join(td, name + ".sty"), "w", encoding="utf-8") as f:
                f.write(body)
            out.append(name)
    return out


def build(lang, fonts, out_dir, md_only):
    chapters, errors = gc.load_chapters()
    errors = [e for e in errors if e.startswith(f"docs/guide/{lang}/") or e.startswith(f"{lang}/")]
    if errors:
        for e in errors:
            print("FAIL:", e, file=sys.stderr)
        return 1
    chs = chapters[lang]
    basis = gc.git("rev-parse", "--short=12", "HEAD") or "unknown"
    built = datetime.date.today().isoformat()
    md = assemble(lang, chs)
    os.makedirs(out_dir, exist_ok=True)
    if md_only:
        p = os.path.join(out_dir, f"klaw-guide-{lang}.md")
        open(p, "w", encoding="utf-8", newline="\n").write(md)
        print("wrote", p)
        return 0
    if not find_pandoc():
        print("pandoc 을 찾을 수 없습니다.", file=sys.stderr)
        return 1
    if not find_tex():
        print("xelatex 을 찾을 수 없습니다 (TeX Live, MiKTeX 또는 TinyTeX 필요).", file=sys.stderr)
        return 1
    meta = metadata(lang, fonts, basis, built)
    with tempfile.TemporaryDirectory() as td:
        src = os.path.join(td, "book.md")
        with open(src, "w", encoding="utf-8", newline="\n") as f:
            f.write(md)
        pre = os.path.join(td, "pre.tex")
        with open(pre, "w", encoding="utf-8", newline="\n") as f:
            f.write(meta.pop("header-includes-pre") + "\n")
        metafile = os.path.join(td, "meta.json")
        with open(metafile, "w", encoding="utf-8") as f:
            json.dump(meta, f, ensure_ascii=False)
        pdf = os.path.join(out_dir, f"klaw-guide-{lang}.pdf")
        env = dict(os.environ)
        stubs = write_stubs(td)
        if stubs:
            env["TEXINPUTS"] = td + os.pathsep + env.get("TEXINPUTS", "")
            print("대신 쓰는 최소 패키지:", ", ".join(stubs))
        cmd = ["pandoc", src, "-o", pdf,
               "-f", "markdown-tex_math_dollars-raw_tex-implicit_figures-smart",
               "--metadata-file", metafile,
               "--pdf-engine=xelatex",
               "--toc", "--toc-depth=2", "--number-sections", "--top-level-division=chapter",
               "-V", "secnumdepth=0",  # 장만 번호를 매긴다 (절 제목에는 원문에 번호가 있다)
               "-H", pre, "-H", os.path.join(GUIDE, "tools", "header.tex"),
               "--lua-filter", os.path.join(GUIDE, "tools", "codeblock.lua")]
        print("pandoc →", os.path.relpath(pdf, ROOT))
        r = subprocess.run(cmd, cwd=td, env=env)
        if r.returncode != 0:
            return r.returncode
    man_path = os.path.join(out_dir, "manifest.json")
    if os.path.exists(man_path):
        with open(man_path, encoding="utf-8") as f:
            man = json.load(f)
    else:
        man = {}
    man[lang] = {"pdf": f"klaw-guide-{lang}.pdf", "source_sha256": gc.source_hash(lang),
                 "chapters": len(chs), "built": built, "head": basis}
    with open(man_path, "w", encoding="utf-8", newline="\n") as f:
        json.dump(dict(sorted(man.items())), f, ensure_ascii=False, indent=1)
        f.write("\n")
    return 0


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--lang", choices=LANGS, action="append")
    ap.add_argument("--out", default=os.path.join(GUIDE, "pdf"))
    ap.add_argument("--md-only", action="store_true")
    d = default_fonts()
    ap.add_argument("--main-font", default=os.environ.get("GUIDE_MAIN_FONT", d["main"]), help="본문 (한글·라틴 모두 있는 글꼴)")
    ap.add_argument("--bold-font", default=os.environ.get("GUIDE_BOLD_FONT", d["bold"]))
    ap.add_argument("--mono-font", default=os.environ.get("GUIDE_MONO_FONT", d["mono"]), help="코드 (라틴 고정폭)")
    ap.add_argument("--hanmono-font", default=os.environ.get("GUIDE_HANMONO_FONT", d["hanmono"]), help="코드 속 한글 (고정폭)")
    ap.add_argument("--sym-font", default=os.environ.get("GUIDE_SYM_FONT", d["sym"]), help="⟨⟩⟦⟧∀∃ 같은 기호")
    a = ap.parse_args()
    fonts = {"main": a.main_font, "bold": a.bold_font, "mono": a.mono_font, "hanmono": a.hanmono_font, "sym": a.sym_font,
             "hanscale": os.environ.get("GUIDE_HANMONO_SCALE", d.get("hanscale", "0.88"))}
    rc = 0
    for lang in a.lang or LANGS:
        rc |= build(lang, fonts, a.out, a.md_only)
    return rc


if __name__ == "__main__":
    sys.exit(main())

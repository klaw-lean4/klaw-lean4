#!/usr/bin/env python3
"""해설 문서(docs/guide) 형식·색인·신선도 검사. 표준 라이브러리와 git 만 쓴다.

장(章) 문서마다 머리말(front matter)에 갱신일, 기준 커밋, 설명하는 소스 파일을 적는다.
이 스크립트는 머리말을 하나뿐인 원본으로 보고 다음을 한다.

  python3 scripts/guide_check.py             검사만 (형식·색인·목차 불일치는 실패, 신선도·PDF는 경고)
  python3 scripts/guide_check.py --write     docs/guide/index.json 과 README 목차를 머리말에서 다시 만든다
  python3 scripts/guide_check.py --check-pdf PDF manifest.json 누락·해시 불일치를 실패로 (신선도는 경고 유지, CI용)
  python3 scripts/guide_check.py --strict    신선도 경고와 PDF 미갱신도 실패로 친다
  python3 scripts/guide_check.py --affected [기준]   기준(기본 origin/develop) 이후 바뀐 소스가
                                                     설명된 장을 알려 준다 (에이전트용)

검사 항목
  1. 머리말 형식: 필수 칸, 날짜 형식, 언어, 순서 번호, 파일 이름과 id·order 일치
  2. 짝: ko/ 와 en/ 에 같은 id·order·sources 의 장이 함께 있다
  3. 소스 경로: sources 의 파일·디렉터리가 저장소에 있다
  4. 색인·목차: index.json 과 README 목차가 머리말에서 만든 것과 같다 (--write 로 고침)
  5. 신선도: basis_commit 이후 sources 가 바뀌었으면 그 장은 "다시 볼 것" (경고)
  6. PDF: pdf/manifest.json 의 원문 해시가 지금 원문과 같다 (다르면 경고)
"""
import argparse
import hashlib
import json
import os
import re
import subprocess
import sys

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), ".."))
GUIDE = os.path.join(ROOT, "docs", "guide")
LANGS = ("ko", "en")
REQUIRED = ("id", "order", "lang", "title", "summary", "updated", "basis_commit", "sources", "keywords")
LIST_KEYS = ("sources", "keywords")
DATE_RX = re.compile(r"^\d{4}-\d{2}-\d{2}$")
FILE_RX = re.compile(r"^(\d{2})-([a-z0-9-]+)\.md$")
TOC_START, TOC_END = "<!-- guide-toc:start -->", "<!-- guide-toc:end -->"


def git(*args):
    try:
        r = subprocess.run(["git", *args], cwd=ROOT, capture_output=True, text=True, encoding="utf-8")
    except OSError:
        return None
    return r.stdout.strip() if r.returncode == 0 else None


def parse_front_matter(text):
    """제한된 YAML 부분집합: `키: 값` 과 `키:` 아래 `  - 항목` 목록만 읽는다. (머리말, 본문) 을 돌려준다."""
    if not text.startswith("---"):
        return None, text
    lines = text.splitlines()
    end = next((i for i in range(1, len(lines)) if lines[i].strip() == "---"), None)
    if end is None:
        return None, text
    meta, key = {}, None
    for ln in lines[1:end]:
        if not ln.strip() or ln.lstrip().startswith("#"):
            continue
        m = re.match(r"^\s+-\s+(.*)$", ln)
        if m and key is not None:
            meta.setdefault(key, []).append(_scalar(m.group(1)))
            continue
        m = re.match(r"^([A-Za-z_][A-Za-z0-9_]*):\s*(.*)$", ln)
        if not m:
            raise ValueError(f"머리말을 읽을 수 없는 줄: {ln!r}")
        key, val = m.group(1), m.group(2)
        meta[key] = _scalar(val) if val != "" else []
    return meta, "\n".join(lines[end + 1:]).lstrip("\n")


def _scalar(v):
    v = v.strip()
    if len(v) >= 2 and v[0] == v[-1] and v[0] in "\"'":
        return v[1:-1]
    if re.fullmatch(r"\d+", v):
        return int(v)
    return v


def load_chapters():
    """{lang: [chapter dict]} 와 오류 목록."""
    chapters, errors = {}, []
    for lang in LANGS:
        d = os.path.join(GUIDE, lang)
        chapters[lang] = []
        if not os.path.isdir(d):
            errors.append(f"{lang}/ 디렉터리가 없음")
            continue
        for fn in sorted(os.listdir(d)):
            if not fn.endswith(".md"):
                continue
            rel = f"docs/guide/{lang}/{fn}"
            m = FILE_RX.match(fn)
            if not m:
                errors.append(f"{rel}: 파일 이름은 'NN-이름.md' 꼴이어야 함")
                continue
            text = open(os.path.join(d, fn), encoding="utf-8").read()
            try:
                meta, body = parse_front_matter(text)
            except ValueError as e:
                errors.append(f"{rel}: {e}")
                continue
            if meta is None:
                errors.append(f"{rel}: 머리말(--- … ---)이 없음")
                continue
            missing = [k for k in REQUIRED if k not in meta]
            if missing:
                errors.append(f"{rel}: 머리말 필수 칸 없음 {missing}")
                continue
            for k in LIST_KEYS:
                if not isinstance(meta[k], list) or not meta[k]:
                    errors.append(f"{rel}: '{k}' 는 비어 있지 않은 목록이어야 함")
            if meta["lang"] != lang:
                errors.append(f"{rel}: lang 이 '{lang}' 가 아님")
            if not DATE_RX.match(str(meta["updated"])):
                errors.append(f"{rel}: updated 는 YYYY-MM-DD")
            if meta["order"] != int(m.group(1)):
                errors.append(f"{rel}: order({meta['order']})가 파일 번호({m.group(1)})와 다름")
            if meta["id"] != m.group(2):
                errors.append(f"{rel}: id({meta['id']})가 파일 이름({m.group(2)})과 다름")
            if not re.search(r"^# \S", body, re.M):
                errors.append(f"{rel}: 본문에 '# 제목' 이 없음")
            meta["file"] = rel
            meta["body"] = body
            chapters[lang].append(meta)
    return chapters, errors


def check_pairs(chapters):
    errors = []
    by = {lang: {c["id"]: c for c in chapters[lang]} for lang in LANGS}
    ids = set().union(*[set(v) for v in by.values()])
    for i in sorted(ids):
        have = [lang for lang in LANGS if i in by[lang]]
        if len(have) != len(LANGS):
            errors.append(f"장 '{i}': {', '.join(have)} 에만 있음 (ko·en 짝이 필요)")
            continue
        ko, en = by["ko"][i], by["en"][i]
        if ko["order"] != en["order"]:
            errors.append(f"장 '{i}': ko·en order 가 다름")
        if sorted(ko["sources"]) != sorted(en["sources"]):
            errors.append(f"장 '{i}': ko·en sources 가 다름")
    return errors


def check_sources(chapters):
    errors = []
    for lang in LANGS:
        for c in chapters[lang]:
            for s in c["sources"]:
                if not os.path.exists(os.path.join(ROOT, s)):
                    errors.append(f"{c['file']}: sources 경로가 없음: {s}")
    return errors


def build_index(chapters):
    by = {lang: {c["id"]: c for c in chapters[lang]} for lang in LANGS}
    out, rev = [], {}
    for c in sorted(chapters["ko"], key=lambda c: c["order"]):
        i = c["id"]
        pair = {lang: by[lang].get(i) for lang in LANGS}
        if any(v is None for v in pair.values()):
            continue
        out.append({
            "id": i,
            "order": c["order"],
            "title": {lang: pair[lang]["title"] for lang in LANGS},
            "summary": {lang: pair[lang]["summary"] for lang in LANGS},
            "files": {lang: pair[lang]["file"] for lang in LANGS},
            "updated": {lang: str(pair[lang]["updated"]) for lang in LANGS},
            "basis_commit": {lang: str(pair[lang]["basis_commit"]) for lang in LANGS},
            "sources": sorted(c["sources"]),
            "keywords": {lang: pair[lang]["keywords"] for lang in LANGS},
        })
        for s in c["sources"]:
            rev.setdefault(s, []).append(i)
    return {
        "schema": 1,
        "about": "docs/guide 장(章) 색인. scripts/guide_check.py --write 가 각 장의 머리말에서 만든다. 손으로 고치지 말 것.",
        "how_to_use": [
            "소스 파일을 바꿨으면 source_to_chapters 에서 그 파일을 찾아 해당 장을 다시 읽고 고친다.",
            "장을 고쳤으면 머리말의 updated·basis_commit 을 고치고 CHANGELOG.md 에 한 줄 남긴다.",
            "그다음 python3 scripts/guide_check.py --write 를 돌린다. PDF 는 CI(guide-pdf)가 산출물로 만든다.",
        ],
        "pdf_artifact": "GitHub Actions (guide-pdf)",
        "pdf_build_cmd": "python3 scripts/guide_build.py",
        "chapters": out,
        "source_to_chapters": {k: sorted(v) for k, v in sorted(rev.items())},
    }


def build_toc(index):
    rows = ["| # | 장 (한국어) | Chapter (English) | 갱신 / Updated |", "|---|---|---|---|"]
    for c in index["chapters"]:
        ko, en = c["files"]["ko"], c["files"]["en"]
        rows.append(f"| {c['order']:02d} | [{c['title']['ko']}]({ko[len('docs/guide/'):]}) | "
                    f"[{c['title']['en']}]({en[len('docs/guide/'):]}) | {c['updated']['ko']} |")
    return "\n".join(rows)


def replace_toc(readme_text, toc):
    pat = re.compile(re.escape(TOC_START) + r".*?" + re.escape(TOC_END), re.S)
    return pat.sub(TOC_START + "\n" + toc + "\n" + TOC_END, readme_text)


def source_hash(lang):
    """PDF 한 권의 원문 해시: 그 언어의 장 파일들과 CHANGELOG, 빌드 스크립트."""
    h = hashlib.sha256()
    files = sorted(os.listdir(os.path.join(GUIDE, lang)))
    for fn in files:
        if fn.endswith(".md"):
            h.update(fn.encode())
            with open(os.path.join(GUIDE, lang, fn), "rb") as f:
                h.update(f.read().replace(b"\r\n", b"\n"))
    for extra in ("CHANGELOG.md",):
        p = os.path.join(GUIDE, extra)
        if os.path.exists(p):
            with open(p, "rb") as f:
                h.update(f.read().replace(b"\r\n", b"\n"))
    return h.hexdigest()


def staleness(chapters):
    """[(file, basis, [커밋])] — 기준 커밋 뒤에 sources 를 바꾼 커밋. 기준 커밋을 모르면 커밋 자리에 None.
    같은 커밋이 그 장 파일 자체도 함께 고쳤으면(문서와 소스를 한 커밋에서 함께 갱신) 낡음으로 치지 않는다."""
    touched_cache = {}

    def touched(full_h):
        if full_h not in touched_cache:
            out_files = git("show", "--pretty=format:", "--name-only", full_h)
            touched_cache[full_h] = {x for x in (out_files or "").splitlines() if x}
        return touched_cache[full_h]

    out = []
    for lang in LANGS:
        for c in chapters[lang]:
            basis = str(c["basis_commit"])
            if git("cat-file", "-e", basis + "^{commit}") is None:
                out.append((c["file"], basis, None))
                continue
            if git("merge-base", "--is-ancestor", basis, "HEAD") is None:
                out.append((c["file"], basis, "not-ancestor"))
                continue
            log = git("log", "--format=%H\t%h %s", f"{basis}..HEAD", "--", *c["sources"])
            commits = []
            for ln in (log or "").splitlines():
                if not ln.strip():
                    continue
                full_h, _, label = ln.partition("\t")
                if c["file"] in touched(full_h):
                    continue
                commits.append(label)
            if commits:
                out.append((c["file"], basis, commits))
    return out


def affected(chapters, base):
    changed = git("diff", "--name-only", f"{base}...HEAD")
    if changed is None:
        changed = git("diff", "--name-only", base)
    if changed is None:
        print(f"기준 '{base}' 와 비교할 수 없습니다.", file=sys.stderr)
        return 2
    files = [f for f in changed.splitlines() if f and not f.startswith("docs/guide/")]
    hits = {}
    for c in chapters["ko"]:
        for s in c["sources"]:
            for f in files:
                if f == s or f.startswith(s.rstrip("/") + "/"):
                    hits.setdefault(c["id"], set()).add(f)
    if not hits:
        print("바뀐 소스가 설명된 장이 없습니다.")
        return 0
    print("다시 읽고 고칠 장 (ko·en 둘 다):")
    by = {c["id"]: c for c in chapters["ko"]}
    for i in sorted(hits, key=lambda i: by[i]["order"]):
        print(f"  {by[i]['order']:02d}-{i}: {', '.join(sorted(hits[i]))}")
    return 0


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--write", action="store_true", help="index.json 과 README 목차를 다시 만든다")
    ap.add_argument("--check-pdf", action="store_true",
                    help="PDF manifest.json 누락·해시 불일치를 실패로 (신선도는 경고 유지, CI용)")
    ap.add_argument("--strict", action="store_true", help="신선도·PDF 경고도 실패로")
    ap.add_argument("--affected", nargs="?", const="origin/develop", metavar="BASE",
                    help="BASE 이후 바뀐 소스가 설명된 장을 알려 준다")
    a = ap.parse_args()

    chapters, errors = load_chapters()
    if a.affected:
        if errors:
            print("\n".join("FAIL: " + e for e in errors))
        return affected(chapters, a.affected)
    errors += check_pairs(chapters)
    errors += check_sources(chapters)

    index = build_index(chapters)
    index_text = json.dumps(index, ensure_ascii=False, indent=1) + "\n"
    index_path = os.path.join(GUIDE, "index.json")
    readme_path = os.path.join(GUIDE, "README.md")
    readme = open(readme_path, encoding="utf-8").read() if os.path.exists(readme_path) else ""
    if TOC_START not in readme or TOC_END not in readme:
        errors.append("docs/guide/README.md 에 목차 표지(guide-toc:start/end)가 없음")
    new_readme = replace_toc(readme, build_toc(index))
    if a.write and not errors:
        with open(index_path, "w", encoding="utf-8", newline="\n") as f:
            f.write(index_text)
        with open(readme_path, "w", encoding="utf-8", newline="\n") as f:
            f.write(new_readme)
        print("index.json 과 README 목차를 다시 만들었습니다.")
    else:
        cur = open(index_path, encoding="utf-8").read() if os.path.exists(index_path) else ""
        if cur.replace("\r\n", "\n") != index_text:
            errors.append("docs/guide/index.json 이 머리말과 다름 (python3 scripts/guide_check.py --write)")
        if readme.replace("\r\n", "\n") != new_readme.replace("\r\n", "\n"):
            errors.append("docs/guide/README.md 목차가 머리말과 다름 (python3 scripts/guide_check.py --write)")

    warnings = []
    for f, basis, commits in staleness(chapters):
        if commits is None:
            warnings.append(f"{f}: 기준 커밋 {basis} 을 이 클론에서 찾을 수 없어 신선도를 판정하지 못함")
        elif commits == "not-ancestor":
            warnings.append(f"{f}: 기준 커밋 {basis} 이 현재 브랜치(HEAD)의 조상이 아님 (develop 커밋으로 적어야 함)")
        else:
            warnings.append(f"{f}: 기준 커밋 {basis} 뒤에 설명 대상 소스가 바뀜 ({len(commits)}건, 최근: {commits[0]})")
    pdf_issues = []
    man_path = os.path.join(GUIDE, "pdf", "manifest.json")
    if os.path.exists(man_path):
        man = json.load(open(man_path, encoding="utf-8"))
        for lang in LANGS:
            ent = man.get(lang)
            if not ent:
                pdf_issues.append(f"pdf/klaw-guide-{lang}.pdf 가 아직 만들어지지 않음 (python3 scripts/guide_build.py)")
            elif ent.get("source_sha256") != source_hash(lang):
                pdf_issues.append(f"pdf/klaw-guide-{lang}.pdf 가 지금 원문보다 오래됨 (python3 scripts/guide_build.py)")
    elif a.check_pdf:
        pdf_issues.append("docs/guide/pdf/manifest.json 이 없음 (python3 scripts/guide_build.py)")
    if a.check_pdf:
        errors.extend(pdf_issues)
    else:
        warnings.extend(pdf_issues)

    for e in errors:
        print("FAIL:", e)
    for w in warnings:
        print("WARN:", w)
    n = sum(len(v) for v in chapters.values())
    if errors or (a.strict and warnings):
        print(f"guide check FAILED ({n}개 장, 오류 {len(errors)}, 경고 {len(warnings)})")
        return 1
    print(f"guide check ok ({n}개 장, 경고 {len(warnings)})")
    return 0


if __name__ == "__main__":
    sys.exit(main())

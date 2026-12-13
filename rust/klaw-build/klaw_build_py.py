"""klaw-build(Rust 구동기)가 부르는 작은 파이썬 조각 (#180).

구동기는 법령 전체를 한 프로세스에 올리지 않는다. 아직 파이썬에만 있는 부분만 여기서 돌리고,
입력은 그 부분이 쓰는 것만 파일로 받는다. Rust 판이 생기면 구동기의 호출 한 줄만 바꾼다.

  probe                      판 번호·명사구 층·orjson 여부(JSON 한 줄)
  parse-err [--ctx] [--part N/K] --list F   klaw-xml 이 오류를 낸 파일을 파이썬 parse_law_xml 로 다시(JSONL)
  knp --laws F --out OUT --chains F --todo F --sem-bin B --rec-bin B --texts F --tmp D --jobs N -- 공통인자…
                             ksemcheck.sem_caches_rust 를 법령을 한 줄씩 읽게 고친 것 → 명사구 표 경로(없으면 빈 줄).
                             libkiwi 를 못 쓸 때만(kiwipiepy). 레코드 캐시는 읽지도 쓰지도 않는다(klaw-sem --rec-ver 가 씀)
  knp-save --out OUT --templates F   klaw-sem --knp-templates 의 줄을 _knp_cache.pkl 에 더함(ksemcheck.knp_cache_add).
                             구동기는 쓰지 않음(src/knpcache.rs 가 흘려 덧붙임). 견주기용으로 남김
"""
import json, os, sys


def _setup(ksem):
    sys.path.insert(0, ksem)


def _arg(argv, name, default=None):
    if name in argv:
        return argv[argv.index(name) + 1]
    return default


def probe(argv):
    import klawc, knp, ksemcheck as S
    kiwi_args, why = S.rust_knp() if knp.available() else (None, None)
    print(json.dumps({"rec_ver": S.rec_ver_json(), "kiwi_args": kiwi_args, "kiwi_why": why, "kiwi_lib_version": S.KIWI_LIB_VERSION,
                      "pipeline_ver": klawc._PIPELINE_VER, "parse_cache_ver": klawc._PARSE_CACHE_VER,
                      "np_avail": bool(knp.available()), "kiwi_version": knp.KIWI_VERSION, "knp_hash": knp._KNP_HASH, "sem_version": S.VERSION,
                      "orjson": S._orjson is not None, "group_schema": S.GROUP_SCHEMA,
                      "lean_src": klawc.LEAN_SRC}, ensure_ascii=False))


def parse_err(argv):
    import klawc
    is_ctx = "--ctx" in argv
    part = _arg(argv, "--part")
    part = tuple(int(x) for x in part.split("/")) if part else None
    with open(_arg(argv, "--list"), encoding="utf-8") as fh:
        files = [x.rstrip("\n") for x in fh if x.strip()]
    for f in files:
        f2, l, err = klawc._parse_xml_task((f, is_ctx, part, None))
        sys.stdout.write(json.dumps({"file": f2, "law": l, "err": err}, ensure_ascii=False) + "\n")


def check_extra(argv):
    """조약(ktrty)과 판례·해석례·심판례(kcase) 인용 대조 (#188). --trty / --cases 가 있을 때만 부른다."""
    laws_p, refs_p, out = _arg(argv, "--laws"), _arg(argv, "--refs"), _arg(argv, "--out")
    trty = [d for d in (_arg(argv, "--trty", "") or "").split(",") if d]
    cases = [d for d in (_arg(argv, "--cases", "") or "").split(",") if d]
    trty_norms = "--trty-norms" in argv
    with open(laws_p, encoding="utf-8") as fh:
        laws = [json.loads(x) for x in fh if x.strip()]
    extra_faults = []
    logs = []
    trty_stats = None
    if trty:
        import ktrty
        with open(refs_p, encoding="utf-8") as fh:
            refs = [json.loads(x) for x in fh if x.strip()]
        treaties = ktrty.load_treaties(trty)
        trows, tfs, trty_stats = ktrty.treaty_check(treaties, refs, laws)
        extra_faults += tfs
        os.makedirs(out, exist_ok=True)
        with open(os.path.join(out, "treaty_cites.jsonl"), "w", encoding="utf-8", newline="\n") as fo:
            for r in trows:
                fo.write(json.dumps(r, ensure_ascii=False) + "\n")
        logs.append(f"[3e trty] 조약 {trty_stats.get('treaties', 0)}건(조 구조 {trty_stats.get('treaties_with_articles', 0)}), "
                    f"조약 인용 {trty_stats.get('cites', 0)}, 조까지 이음 {trty_stats.get('live', 0)}, 신호 {len(tfs)}")
        if trty_norms:
            nrows, trty_stats["norms"] = ktrty.treaty_norms(treaties)
            with open(os.path.join(out, "treaty_norms.jsonl"), "w", encoding="utf-8", newline="\n") as fo:
                for r in nrows:
                    fo.write(json.dumps(r, ensure_ascii=False, default=list) + "\n")
            ns = trty_stats["norms"]
            logs.append(f"[3e trty] 조약 {ns['treaties']}건의 문장·항목 {ns['units']}개 중 {ns['parsed']}개를 IR 로 "
                        f"({ns['coverage'] * 100:.2f}%), 검사는 하지 않음(#190)")
    case_stats = None
    if cases:
        import kcase
        crows, cfs, case_stats = kcase.case_check(cases, laws)
        extra_faults += cfs
        os.makedirs(out, exist_ok=True)
        with open(os.path.join(out, "case_cites.jsonl"), "w", encoding="utf-8", newline="\n") as fo:
            for r in crows:
                fo.write(json.dumps(r, ensure_ascii=False) + "\n")
        name = {"prec": "판례", "expc": "법령해석례", "decc": "행정심판례"}
        logs.append("[3d cases] " + ", ".join(
            f"{name[k]} {v.get('docs', 0)}건(인용 {v.get('cites', 0)}, 이음 {v.get('linked', 0)}, 신호 {v.get('signal', 0)})"
            for k, v in case_stats.items()))
    print(json.dumps({"faults": extra_faults, "logs": logs, "treaties": trty_stats, "cases": case_stats}, ensure_ascii=False))


def knp(argv):
    """ksemcheck.sem_caches_rust 와 같은 일. 다른 점: 법령 목록을 메모리에 들지 않고 laws.jsonl 을 한 줄씩 읽으며,
    다시 분석할 법령(todo)과 기준일에 따라 바뀌는 법령(vol)은 받은 줄을 그대로 옮겨 쓴다."""
    import subprocess
    from multiprocessing import Pool
    import ksemcheck as S
    _knp = S._knp
    i = argv.index("--")
    base_args, argv = argv[i + 1:], argv[:i]
    laws_p, out, chains_path = _arg(argv, "--laws"), _arg(argv, "--out"), _arg(argv, "--chains")
    sem_bin, rec_bin, tmp = _arg(argv, "--sem-bin"), _arg(argv, "--rec-bin"), _arg(argv, "--tmp")
    jobs = int(_arg(argv, "--jobs", "0")) or None
    with open(_arg(argv, "--texts"), encoding="utf-8") as fh:
        all_texts = [json.loads(x) for x in fh]

    def run(cmd):
        r = subprocess.run(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        if r.returncode != 0:
            raise RuntimeError(f"{os.path.basename(cmd[0])} 실패 (rc {r.returncode}): {r.stderr[-3000:]}")

    def dump(path, rows):
        with open(path, "w", encoding="utf-8") as fo:
            for l in rows:
                fo.write(json.dumps(l, ensure_ascii=False) + "\n")
        return path
    os.makedirs(tmp, exist_ok=True)
    sem_dir = os.path.join(out, "sem")
    knp_cache_path = os.path.join(sem_dir, "_knp_cache.pkl")
    np_avail = _knp.available()
    if not np_avail:
        print("")
        return
    _knp.load_disk_cache(knp_cache_path)
    with open(_arg(argv, "--todo"), encoding="utf-8") as fh:
        todo_ids = set(json.load(fh))
    todo_p, vol_p = os.path.join(tmp, "todo.jsonl"), os.path.join(tmp, "vol.jsonl")
    n_todo, n_vol = 0, 0
    with open(laws_p, encoding="utf-8") as fh, open(todo_p, "w", encoding="utf-8") as ft, open(vol_p, "w", encoding="utf-8") as fv:
        for ln in fh:
            l = json.loads(ln)
            if l.get("context") or str(l["id"]) not in todo_ids:
                continue
            if any(x.get("future") for x in l["articles"]):
                fv.write(ln); n_vol += 1
            else:
                ft.write(ln); n_todo += 1
            del l
    rec_base = [rec_bin, "records", "--sem-dir", sem_dir, "--chains", chains_path, "--sem-version", S.VERSION,
                "--jobs", str(jobs or os.cpu_count() or 1)]
    s1 = set()
    if n_todo:
        cp = os.path.join(tmp, "s1.jsonl")
        run(rec_base + ["--laws", todo_p, "--knp-collect", cp, "--out", os.devnull])
        with open(cp, encoding="utf-8") as fh:
            s1.update(json.loads(x) for x in fh)
    if n_vol:
        vd = os.path.join(tmp, "vol")
        os.makedirs(vd, exist_ok=True)
        if not os.path.exists(os.path.join(vd, "sem")):
            src_sem, dst_sem = os.path.abspath(sem_dir), os.path.join(vd, "sem")
            try:
                os.symlink(src_sem, dst_sem)
            except OSError:
                import shutil
                shutil.copytree(src_sem, dst_sem)
        cp = os.path.join(tmp, "s1v.jsonl")
        run([sem_bin, "run", "--laws", vol_p, "--out", vd, "--chains", chains_path, "--knp-collect", cp] + base_args)
        with open(cp, encoding="utf-8") as fh:
            s1.update(json.loads(x) for x in fh)
    kp = os.path.join(tmp, "knp.jsonl")
    new_knp_all = {}
    rest = sorted(set(all_texts) - s1)
    rows_all = []
    for texts, keep in ((sorted(s1), True), (rest, False)):
        chunks = [texts[i: i + 64] for i in range(0, len(texts), 64)]
        if not chunks:
            continue
        if len(chunks) > 1 and jobs != 1:
            _knp.kiwi()
            with Pool(min(jobs or (os.cpu_count() or 4), len(chunks))) as pool:
                outs = list(pool.imap(S._knp_rows, chunks))
        else:
            n0 = set(_knp._TEMPLATE_CACHE)
            outs = [S._knp_rows(c) for c in chunks]
            if not keep:
                for k in set(_knp._TEMPLATE_CACHE) - n0:
                    del _knp._TEMPLATE_CACHE[k]
        for rows, nt in outs:
            rows_all += rows
            if keep and nt:
                new_knp_all.update(nt)
    dump(kp, rows_all)
    if new_knp_all:
        _knp.save_disk_cache(knp_cache_path, new_knp_all)
    print(kp)


def knp_save(argv):
    import ksemcheck as S
    S.knp_cache_add(_arg(argv, "--out"), _arg(argv, "--templates"))


if __name__ == "__main__":
    _setup(_arg(sys.argv, "--ksem", os.path.join(os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__)))), "ksem")))
    cmd, rest = sys.argv[1], [x for x in sys.argv[2:]]
    {"probe": probe, "parse-err": parse_err, "check-extra": check_extra, "knp": knp, "knp-save": knp_save}[cmd](rest)

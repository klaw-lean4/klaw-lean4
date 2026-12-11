"""KLAW_RUST(Rust 단계: parse, resolve, emit, norm_checks, shards)로 만든 빌드가 순수 파이썬 빌드와 같은지 견본으로 본다 (#180).
실행: python3 tests/test_rust_pipeline.py (kiwipiepy 가 사용자 site 에 있으므로 -I 없이).
rust/ 의 릴리스 빌드(klaw-xml, klaw-resolve, klaw-emit, klaw-norm) 가운데 하나라도 없으면 건너뛴다."""
import contextlib, io, os, subprocess, sys, tempfile, shutil
HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)
sys.path.insert(0, os.path.join(ROOT, "scripts"))
sys.path.insert(0, os.path.join(ROOT, "ksem"))
import compare_build
from klawc import RUST_STAGES

BINS = sorted({os.path.join(ROOT, "rust", c, "target", "release", e) for v in RUST_STAGES.values() for c, e in v})
missing = [p for p in BINS if not os.access(p, os.X_OK)]
if missing:
    print("skip: 빌드되지 않은 실행 파일 " + ", ".join(os.path.relpath(p, ROOT) for p in missing))
    sys.exit(0)

S = os.path.join(HERE, "samples")
CASES = [(s, ["--raw", os.path.join(S, s)]) for s in ("sample", "sample_ext", "sample_checks", "sample_tax", "equiv", "sample_admrul")]
CASES.append(("sample_detc", ["--raw", os.path.join(S, "sample"), "--detc", os.path.join(S, "sample_detc"), "--date", "20261209"]))
OFF = {"KLAW_RUST": "", "KLAW_RUST_XML": ""}

def build(out, args, env):
    r = subprocess.run([sys.executable, os.path.join(ROOT, "ksem", "klawc.py"), "all", *args, "--out", out, "--jobs", "2"],
                       env={**os.environ, **env}, capture_output=True, text=True)
    assert r.returncode == 0, r.stderr[-3000:]
    return r.stdout

tmp = tempfile.mkdtemp(prefix="krpipe-")
try:
    for name, args in CASES:
        for extra in ([], ["--no-lean"]):
            tag = name + ("-nolean" if extra else "")
            py = os.path.join(tmp, "py-" + tag)
            rs = os.path.join(tmp, "rs-" + tag)
            log_py = build(py, args + extra, OFF)
            log_rs = build(rs, args + extra, {**OFF, "KLAW_RUST": "all"})
            assert "Rust" not in log_py, log_py[-500:]
            for mark in ("Rust 파서(klaw-xml)", "Rust 링커(klaw-resolve)"):
                assert mark in log_rs, (tag, mark, log_rs[-800:])
            # Rust 줄을 빼면 로그가 같다(시간 '(n초)' 와 출력 경로만 다를 수 있다)
            strip = lambda s, o: [ln.replace(o, "OUT") for ln in s.splitlines() if "Rust" not in ln and "초)" not in ln]
            assert strip(log_py, py) == strip(log_rs, rs), (tag, log_py, log_rs)
            with contextlib.redirect_stdout(io.StringIO()) as log:
                rc = compare_build.main(py, rs)
            assert rc == 0, (tag, log.getvalue())
            assert not [f for f in os.listdir(rs) if f.startswith(".rust-")], "임시 디렉터리가 남음"
            print(f"{tag}: SAME")
    # 한 단계만 켜기, 옛 이름 KLAW_RUST_XML
    for env in ({"KLAW_RUST": "norm_checks"}, {"KLAW_RUST": "resolve,emit"}, {"KLAW_RUST_XML": "1"}):
        rs = os.path.join(tmp, "one")
        shutil.rmtree(rs, ignore_errors=True)
        build(rs, CASES[1][1], {**OFF, **env})
        with contextlib.redirect_stdout(io.StringIO()) as log:
            rc = compare_build.main(os.path.join(tmp, "py-sample_ext"), rs)
        assert rc == 0, (env, log.getvalue())
    # 모르는 단계 이름, 없는 실행 파일은 파이썬으로 몰래 돌아가지 않고 멈춘다
    for env, msg in (({"KLAW_RUST": "parse,nope"}, "모르는 단계"), ({"KLAW_RUST_XML": os.path.join(tmp, "nope")}, "실행 파일이 없습니다")):
        r = subprocess.run([sys.executable, os.path.join(ROOT, "ksem", "klawc.py"), "all", "--raw", os.path.join(S, "sample"),
                            "--out", os.path.join(tmp, "bad")], env={**os.environ, **OFF, **env}, capture_output=True, text=True)
        assert r.returncode != 0 and msg in r.stderr, (env, r.returncode, r.stderr[-500:])
finally:
    shutil.rmtree(tmp)
print("ok")

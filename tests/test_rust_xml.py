"""KLAW_RUST_XML(Rust 파서 klaw-xml)로 만든 빌드가 파이썬 파서로 만든 빌드와 같은지 견본으로 본다 (#180).
실행: python3 tests/test_rust_xml.py. rust/klaw-xml 릴리스 빌드가 없으면 건너뛴다."""
import contextlib, io, os, subprocess, sys, tempfile, shutil
HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)
BIN = next((p for p in (
    os.path.join(ROOT, "rust", "target", "release", "klaw-xml"),
    os.path.join(ROOT, "rust", "klaw-xml", "target", "release", "klaw-xml"),
) if os.access(p, os.X_OK)), "")
sys.path.insert(0, os.path.join(ROOT, "scripts"))
import compare_build

if not BIN:
    print("skip: rust/klaw-xml 이 빌드되지 않음")
    sys.exit(0)
tmp = tempfile.mkdtemp(prefix="krxml-")
try:
    for s in ("sample", "sample_ext"):
        src = os.path.join(HERE, "samples", s)
        outs = {}
        for tag, env in (("py", {"KLAW_RUST": "", "KLAW_RUST_XML": ""}), ("rs", {"KLAW_RUST": "", "KLAW_RUST_XML": "1"})):
            outs[tag] = os.path.join(tmp, f"{tag}-{s}")
            r = subprocess.run([sys.executable, os.path.join(ROOT, "ksem", "klawc.py"), "all", "--raw", src, "--out", outs[tag], "--jobs", "2"],
                               env={**os.environ, **env}, capture_output=True, text=True)
            assert r.returncode == 0, r.stderr[-2000:]
            assert (tag == "rs") == ("Rust 파서" in r.stdout), r.stdout[-500:]
        with contextlib.redirect_stdout(io.StringIO()) as log:
            rc = compare_build.main(outs["py"], outs["rs"])
        assert rc == 0, log.getvalue()
    # 켰는데 실행 파일이 없으면 파이썬으로 몰래 돌아가지 않고 멈춘다
    r = subprocess.run([sys.executable, os.path.join(ROOT, "ksem", "klawc.py"), "all", "--raw", os.path.join(HERE, "samples", "sample"),
                        "--out", os.path.join(tmp, "missing")], env={**os.environ, "KLAW_RUST_XML": os.path.join(tmp, "nope")},
                       capture_output=True, text=True)
    assert r.returncode != 0 and "실행 파일이 없습니다" in r.stderr, (r.returncode, r.stderr[-500:])
finally:
    shutil.rmtree(tmp)
print("ok")

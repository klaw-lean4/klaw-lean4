"""scripts/snapshot_manifest.py 시험: 손으로 만든 가짜 스냅샷으로 build·verify 를 확인한다 (#155)."""

from __future__ import annotations

import gzip
import json
import sys
import tempfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "scripts"))
import snapshot_manifest as sm  # noqa: E402


def make() -> Path:
    snap = Path(tempfile.mkdtemp(prefix="snapm-"))
    for t, items in {"law": {"1": "<Law>갑</Law>", "2": "<Law>을</Law>"}, "admrul": {"9": "<A>병</A>"}}.items():
        (snap / t / "body").mkdir(parents=True)
        for serial, body in items.items():
            (snap / t / "body" / f"{serial}.xml").write_text(body, encoding="utf-8")
        (snap / t / "catalog.jsonl").write_text("".join(json.dumps({"serial": s}) + "\n" for s in items), encoding="utf-8")
    return snap


def build(snap: Path) -> tuple[dict, Path, Path]:
    out = snap.parent / (snap.name + ".json")
    files = snap.parent / (snap.name + ".jsonl.gz")
    assert sm.main(["build", str(snap), "--date", "2026-12-09", "--out", str(out), "--files", str(files)]) == 0
    return json.loads(out.read_text(encoding="utf-8")), out, files


def test_build() -> None:
    s, out, files = build(make())
    assert s["schema"] == 1 and s["date"] == "2026-12-09" and s["bodies"] == 3
    assert s["targets"]["law"]["bodies"] == 2 and s["targets"]["law"]["catalog"] == 2
    assert s["targets"]["admrul"]["bodies"] == 1
    with gzip.open(files, "rt", encoding="utf-8") as f:
        lines = [json.loads(x) for x in f]
    assert [(r["target"], r["serial"]) for r in lines] == [("admrul", "9"), ("law", "1"), ("law", "2")]


def test_deterministic() -> None:
    # 다른 곳에서 같은 파일로 만들면 요약과 파일 목록이 바이트까지 같다
    s1, o1, f1 = build(make())
    s2, o2, f2 = build(make())
    assert o1.read_bytes() == o2.read_bytes() and f1.read_bytes() == f2.read_bytes()


def test_verify() -> None:
    snap = make()
    _, out, files = build(snap)
    assert sm.main(["verify", str(snap), str(out), "--files", str(files)]) == 0
    (snap / "law" / "body" / "2.xml").write_text("<Law>바뀜</Law>", encoding="utf-8")
    (snap / "law" / "body" / "3.xml").write_text("<Law>새</Law>", encoding="utf-8")
    (snap / "admrul" / "body" / "9.xml").unlink()
    summary = json.loads(out.read_text(encoding="utf-8"))
    d = sm.verify(snap, summary, sm.scan(snap), sm.read_files(files))
    text = "\n".join(d)
    assert "law: 다름" in text and "admrul: 다름" in text, d
    assert "파일 없음 1건: admrul/9" in text and "파일 더 있음 1건: law/3" in text and "파일 내용 다름 1건: law/2" in text, d
    assert sm.main(["verify", str(snap), str(out)]) == 1


if __name__ == "__main__":
    for name, fn in list(globals().items()):
        if name.startswith("test_") and callable(fn):
            fn()
    print("PASS: snapshot_manifest")

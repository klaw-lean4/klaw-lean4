#!/usr/bin/env python3
"""스냅샷의 각 원문 유형에서 XML 입력 범위와 구조를 기록한다."""

from __future__ import annotations

import argparse
from collections import Counter
from concurrent.futures import ProcessPoolExecutor
import contextlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import xml.etree.ElementTree as ET


def _scan_xml(path: str) -> tuple[str, int, int, str]:
    root_tag = ""
    elements = 0
    text_characters = 0
    # 'end' 이벤트 때는 그 요소의 tail(닫는 태그 뒤 글자)이 아직 채워지지 않았을 수 있다(읽기 단위 경계).
    # 그래서 tail 은 부모의 'end'에서 자식마다 센다. 그때는 자식들의 tail 이 모두 채워져 있다.
    # 센 자식은 부모에서 떼어 메모리를 돌려준다. 뿌리 요소의 tail 은 공백뿐이라 세지 않는다.
    try:
        for event, element in ET.iterparse(path, events=("start", "end")):
            if event == "start":
                if not root_tag:
                    root_tag = str(element.tag)
                continue
            elements += 1
            if element.text and element.text.strip():
                text_characters += len(element.text)
            for child in element:
                if child.tail and child.tail.strip():
                    text_characters += len(child.tail)
            del element[:]
    except (OSError, ET.ParseError) as exc:
        return root_tag, elements, text_characters, str(exc)
    return root_tag, elements, text_characters, ""


def _scan_files(paths: list[Path], executor: ProcessPoolExecutor | None) -> dict:
    roots: Counter[str] = Counter()
    valid = invalid = elements = text_characters = 0
    errors = []
    if executor is None:
        results = map(_scan_xml, (str(path) for path in paths))
    else:
        results = executor.map(_scan_xml, (str(path) for path in paths), chunksize=32)
    for path, (root_tag, element_count, char_count, error) in zip(paths, results):
        elements += element_count
        text_characters += char_count
        if error:
            invalid += 1
            if len(errors) < 20:
                errors.append({"file": path.name, "error": error})
        else:
            valid += 1
            roots[root_tag] += 1
    return {
        "files": len(paths),
        "xml_valid": valid,
        "xml_invalid": invalid,
        "root_tags": dict(sorted(roots.items())),
        "elements": elements,
        "text_characters": text_characters,
        "error_examples": errors,
    }


def _xml_files(directory: Path) -> list[Path]:
    return sorted(path for path in directory.rglob("*.xml") if path.is_file())


def _line_count(path: Path) -> int:
    if not path.is_file():
        return 0
    with path.open(encoding="utf-8", errors="replace") as file:
        return sum(1 for _ in file)


def scan_sources(
    snapshot: Path,
    jobs: int,
    semantic_scope: list[str] | None = None,
) -> dict:
    """모든 카탈로그 유형의 body/list XML을 검사하고 입력 범위를 집계한다."""
    snapshot = snapshot.resolve()
    if not snapshot.is_dir():
        raise FileNotFoundError(f"스냅샷 디렉터리가 없습니다: {snapshot}")
    if jobs < 1:
        raise ValueError("jobs는 1 이상이어야 합니다")

    categories = sorted(
        (
            path
            for path in snapshot.iterdir()
            if path.is_dir()
            and (
                (path / "catalog.jsonl").is_file()
                or (path / "body").is_dir()
                or (path / "list").is_dir()
            )
        ),
        key=lambda path: path.name,
    )
    max_workers = min(jobs, os.cpu_count() or 1)
    cat_paths = [
        (category, _xml_files(category / "body"), _xml_files(category / "list"))
        for category in categories
    ]
    total_xmls = sum(len(body_files) + len(list_files) for _, body_files, list_files in cat_paths)
    pool_ctx = (
        ProcessPoolExecutor(max_workers=max_workers)
        if max_workers > 1 and total_xmls >= 64
        else contextlib.nullcontext(None)
    )
    with pool_ctx as executor:
        results = {}
        for category, body_files, list_files in cat_paths:
            body = _scan_files(body_files, executor)
            listing = _scan_files(list_files, executor)
            catalog_records = _line_count(category / "catalog.jsonl")
            unavailable_records = _line_count(category / "unavailable.jsonl")
            body_missing = (
                None
                if category.name == "licbyl"
                else max(0, catalog_records - body["files"] - unavailable_records)
            )
            results[category.name] = {
                "catalog_records": catalog_records,
                "manifest_records": _line_count(category / "manifest.jsonl"),
                "unavailable_records": unavailable_records,
                "body": body,
                "list": listing,
                "body_missing_records": body_missing,
                "mode": (
                    "body"
                    if body["files"]
                    else "list-only"
                    if list_files
                    else "no-xml"
                ),
            }

    invalid_files = sum(
        metrics[collection]["xml_invalid"]
        for metrics in results.values()
        for collection in ("body", "list")
    )
    return {
        "snapshot": str(snapshot),
        "jobs": max_workers,
        "semantic_scope": semantic_scope or [],
        "category_count": len(results),
        "invalid_xml_files": invalid_files,
        "categories": results,
    }


def _find_rust_bin() -> str:
    env_bin = os.environ.get("KLAW_RUST_BIN", "").strip()
    if env_bin:
        if os.path.isfile(env_bin):
            return env_bin
        raise RuntimeError(f"KLAW_RUST_BIN 경로에 실행 파일이 없습니다: {env_bin}")
    root = Path(__file__).resolve().parent.parent
    exe = "klaw-pipeline.exe" if os.name == "nt" else "klaw-pipeline"
    for sub in ("release", "debug"):
        cand = root / "rust" / "target" / sub / exe
        if cand.is_file():
            return str(cand)
    found = shutil.which("klaw-pipeline")
    if found:
        return found
    raise RuntimeError("KLAW_RUST=1 이지만 klaw-pipeline 바이너리를 찾을 수 없습니다")


def main(argv: list[str] | None = None) -> int:
    if os.environ.get("KLAW_RUST", "").strip() == "1":
        args_list = list(sys.argv[1:] if argv is None else argv)
        bin_path = _find_rust_bin()
        return subprocess.run([bin_path, "source-audit", *args_list], check=False).returncode
    parser = argparse.ArgumentParser(description="모든 원문 유형의 XML 입력 범위를 검사합니다.")
    parser.add_argument("--snap", required=True, type=Path)
    parser.add_argument("--out", required=True, type=Path)
    parser.add_argument("--jobs", type=int, default=os.cpu_count() or 1)
    parser.add_argument("--semantic-scope", action="append", default=[])
    args = parser.parse_args(argv)

    result = scan_sources(args.snap, args.jobs, args.semantic_scope)
    args.out.mkdir(parents=True, exist_ok=True)
    output = args.out / "source_audit.json"
    temporary = output.with_suffix(".json.tmp")
    temporary.write_text(
        json.dumps(result, ensure_ascii=False, indent=2) + "\n",
        encoding="utf-8",
    )
    os.replace(temporary, output)
    for name, metrics in result["categories"].items():
        body = metrics["body"]
        listing = metrics["list"]
        print(
            f"[source-audit] {name}: catalog={metrics['catalog_records']}, "
            f"body XML={body['xml_valid']}/{body['files']}, "
            f"list XML={listing['xml_valid']}/{listing['files']}, "
            f"invalid={body['xml_invalid'] + listing['xml_invalid']}",
            flush=True,
        )
        for collection in (body, listing):
            for error in collection["error_examples"]:
                print(
                    f"[source-audit] XML 오류 {name}/{error['file']}: {error['error']}",
                    flush=True,
                )
    print(
        f"[source-audit] 유형 {result['category_count']}개, "
        f"유효하지 않은 XML {result['invalid_xml_files']}개",
        flush=True,
    )
    return 1 if result["invalid_xml_files"] else 0


if __name__ == "__main__":
    raise SystemExit(main())

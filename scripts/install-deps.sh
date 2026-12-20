#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
LOCK="$ROOT/repos.lock.json"
BIN_DIR="${KLAW_BIN_DIR:-$ROOT/.klaw-bin}"
mkdir -p "$BIN_DIR/bin"

if [ ! -f "$LOCK" ]; then
  echo "ERROR: $LOCK not found" >&2
  exit 1
fi

python3 - "$LOCK" "$BIN_DIR" << "PY"
import json, os, shutil, subprocess, sys, tempfile
from pathlib import Path

lock_path, bin_dir = sys.argv[1], Path(sys.argv[2])
out_bin = bin_dir / "bin"
out_bin.mkdir(parents=True, exist_ok=True)
data = json.load(open(lock_path, encoding="utf-8"))

with tempfile.TemporaryDirectory(prefix="klaw-deps-") as tmp:
    tmp_path = Path(tmp)
    for name, info in data.get("repos", {}).items():
        bins = info.get("bins") or []
        if not bins:
            continue
        url = info["url"]
        tag = info["tag"]
        expected_rev = info.get("rev", "")
        print(f"[install-deps] {name}@{tag} -> {out_bin}")
        repo_dir = tmp_path / name
        subprocess.check_call(["git", "clone", "--depth", "1", "--branch", tag, url, str(repo_dir)])
        actual_rev = subprocess.check_output(["git", "-C", str(repo_dir), "rev-parse", "HEAD"], text=True).strip()
        if expected_rev and actual_rev != expected_rev:
            raise SystemExit(f"ERROR: {name}@{tag} rev mismatch: expected {expected_rev}, got {actual_rev}")
        subprocess.check_call(["cargo", "build", "--locked", "--release"], cwd=str(repo_dir))
        for b in bins:
            src = repo_dir / "target" / "release" / b
            if not src.is_file():
                raise SystemExit(f"ERROR: expected binary not found: {src}")
            shutil.copy2(src, out_bin / b)

print(f"INSTALL_DEPS_OK: {out_bin}")
PY

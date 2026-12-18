#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
LOCK="$ROOT/repos.lock.json"
BIN_DIR="${KLAW_BIN_DIR:-$ROOT/.klaw-bin}"
mkdir -p "$BIN_DIR"

if [ ! -f "$LOCK" ]; then
  echo "ERROR: $LOCK not found" >&2
  exit 1
fi

python3 - "$LOCK" "$BIN_DIR" << "PY"
import json, os, subprocess, sys

lock_path, bin_dir = sys.argv[1], sys.argv[2]
data = json.load(open(lock_path, encoding="utf-8"))
for name, info in data.get("repos", {}).items():
    bins = info.get("bins") or []
    if not bins:
        continue
    url = info["url"]
    tag = info["tag"]
    print(f"[install-deps] {name}@{tag} -> {bin_dir}")
    cmd = [
        "cargo", "install", "--locked",
        "--git", url, "--tag", tag,
        "--root", bin_dir,
    ]
    for b in bins:
        cmd.extend(["--bin", b])
    subprocess.check_call(cmd)
print(f"INSTALL_DEPS_OK: {bin_dir}/bin")
PY

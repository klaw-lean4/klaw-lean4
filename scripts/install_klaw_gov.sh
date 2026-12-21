#!/usr/bin/env bash
set -euo pipefail

readonly GOV_REPOSITORY='https://github.com/klaw-lean4/klaw-spec.git'
readonly GOV_TAG='v0.1.1'
readonly EXPECTED_VERSION="klaw-gov ${GOV_TAG#v}"

if command -v klaw-gov >/dev/null 2>&1; then
  if installed_version="$(klaw-gov --version 2>/dev/null)" && [[ "$installed_version" == "$EXPECTED_VERSION" ]]; then
    echo "klaw-gov already matches pinned ${GOV_TAG}; skipping install"
    exit 0
  fi
fi

# An absent, unqueryable, or mismatched binary is never trusted. --force replaces it;
# --locked and the explicit tag pin keep installation reproducible.
cargo install --locked --git "$GOV_REPOSITORY" --tag "$GOV_TAG" --bin klaw-gov --force

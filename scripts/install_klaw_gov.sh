#!/usr/bin/env bash
set -euo pipefail

readonly GOV_REPOSITORY='https://github.com/klaw-lean4/klaw-spec.git'
readonly GOV_TAG='v0.1.1'

# Always force-install the pinned tag; never trust a pre-existing binary.
# klaw-spec v0.1.1's klaw-gov does not implement --version (unknown
# subcommand, exit 2) and its workspace version is 0.1.0, so there is no
# version response a genuine pinned binary could give. A skip branch keyed
# on such a response would be dead code for the genuine binary and would
# only reward an impostor claiming the expected string. Until klaw-spec
# ships a real version query aligned with its tag, unconditional forced
# replacement is the only sound option. --locked and the explicit tag pin
# keep installation reproducible.
cargo install --locked --git "$GOV_REPOSITORY" --tag "$GOV_TAG" --bin klaw-gov --force

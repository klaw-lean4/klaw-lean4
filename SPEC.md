# KLaw Main Specification

`klaw-lean4/klaw-lean4` is the main orchestrator and Lean 4 formalization repository for the KLaw ecosystem.

## Scope

- **Lean 4 Kernel (`lean/KLawC`)**: Formal legal norm structures and machine-checked verification modules (`leanprover/lean4:v4.35.0`).
- **Pilot (`pilot/KLaw`)**: Pilot Lean 4 formalization aligned to `leanprover/lean4:v4.35.0`.
- **Orchestrator & Emitter (`crates/klaw-build`, `crates/klaw-emit`, `crates/klaw-tools`)**: Coordinates the end-to-end build pipeline across feature binaries pinned in `repos.lock.json`.
- **Canonical Governance (`AGENTS.md`, `docs/agents/`)**: Single source of truth for commit, PR, issue, review, and spec-change protocols.

## Invariants

1. Zero `sorry`, `admit`, `axiom`, `opaque`, or `implemented_by` in `lean/KLawC`.
2. All cross-repo Rust dependencies are pinned to release tags (`v0.1.0`) and locked in `Cargo.lock` and `repos.lock.json`.
3. `bash scripts/check.sh` must pass before any PR merge or release tag.

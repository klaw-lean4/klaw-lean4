# Migration Record

- Imported from `klaw-lean4/klaw-lean4@607125d8552e86190ad545dce7369da3eb3c2ee7`
- Split into the main `klaw-lean4/klaw-lean4` orchestrator & Lean kernel repository (`v0.1.0`), with feature crates extracted into dedicated repositories pinned in `repos.lock.json`:
  - `klaw-spec` (`v0.1.0`)
  - `klaw-ingest` (`v0.1.0`)
  - `klaw-parser` (`v0.1.0`)
  - `klaw-verify` (`v0.1.0`)
  - `klaw-store` (`v0.1.0`)
  - `klaw-web` (`v0.1.0`)
- Retained in `klaw`:
  - `crates/klaw-build`, `crates/klaw-emit`, `crates/klaw-tools`
  - `lean/` (`KLawC`) and `pilot/` (`KLaw`, unified to `leanprover/lean4:v4.35.0`)
  - Canonical governance docs (`AGENTS.md`, `docs/agents/*.md`)
  - Obsolete Python-era docs archived under `docs/history/`

---
id: pipeline
order: 6
lang: en
title: A Tour of the Pipeline
summary: The Rust driver klaw-build's 12-stage pipeline from raw XML to Lean theorems, full snapshot builds (90 non-statute kinds), and targeted slices.
updated: 2026-12-20
basis_commit: 57fc81ad41af
sources:
  - crates/klaw-build/src/main.rs
  - crates/klaw-build/src/slice.rs
  - crates/klaw-emit/src/lib.rs
  - crates/klaw-emit/src/checks.rs
  - crates/klaw-build/README.md
  - repos.lock.json
keywords:
  - pipeline
  - stages
  - outputs
  - cache
  - incremental
---

# A Tour of the Pipeline

klaw's main command is the hub's Rust driver `klaw-build`; there is no Python front-end.

```bash
klaw-build all --raw <XML_DIR> --out <OUT_DIR>
cd <OUT_DIR>/lean && lake build
```

The first line reads, checks, and emits Lean code through Rust stages; the second has Lean re-check every generated theorem. `klaw-build` also has `full` for whole snapshots and `slice` for a targeted partial build. A run is split into 12 stages. The `[1 parse]`, `[2 resolve]` numbers in the console log are legacy labels; the table below is the actual order. Per-stage time, memory, and the currently running stage are recorded in `build_stages.json` in the output directory.

## Overview

```text
prepare ─► fast_unchanged ─► parse ─► resolve ─► incremental ─► check
                                                                    │
                              ┌─────────────────────────────────────┤
                              ▼              ▼                      ▼
                            emit           tables                  sem     (conditionally parallel)
                              └──────────────┴──────────────────────┘
                                             │
                                      norm_checks ─► shards ─► state
                                             │
                              lake build (kernel check + per-shard axiom audit)
```

| Stage | Binary (repository) | Job |
|---|---|---|
| `prepare` | `klaw-build` (hub) | Prepare the output directory, check prior outputs are intact, warn if the noun-phrase layer is unavailable |
| `fast_unchanged` | `klaw-build` | On an incremental run with unchanged inputs, keep prior results and stop |
| `parse` | `klaw-xml` (`klaw-ingest`) | XML to article tree, roundtrip check |
| `resolve` | `klaw-resolve` (`klaw-verify`) | The linker: citations to absolute addresses |
| `incremental` | `klaw-build` | Changed statutes plus statutes citing them |
| `check` | `klaw-check` (`klaw-verify`) | Structural checks, Constitutional Court cross-check, treaty citations |
| `emit` | `klaw-emit` (hub) | Structural Lean emission (`Laws/`, `Refs/`) |
| `tables` | `klaw-tables`, `klaw-num` (`klaw-verify`) | Progressive tables, delegation caps, delegation basis, and other table analyses |
| `sem` | `klaw-sem`, `klaw-knp` (`klaw-verify`, `klaw-parser`) | Every sentence to IR, coverage, check-record shards |
| `norm_checks` | `klaw-norm`, `klaw-num`, `klaw-emit` | Norm/numeric/definition/deadline/reservation/fine checks and check Lean emission |
| `shards` | `klaw-emit` | Bundle Lean modules into shards with axiom-audit points |
| `state` | `klaw-build` (+ `klaw-store`) | Write incremental `state.json`; with `--store`, ingest into the store |

`emit`, `tables`, and `sem` have disjoint inputs and outputs, so they run in parallel when job count and memory headroom allow; otherwise they run in table order. Either way the results are the same. Functional binaries are taken at the tag and rev pinned in `repos.lock.json` (Chapter 1). Stages communicate only through files (JSONL), and the driver does not run Python. Legacy flags such as `--python` and `--ksem` are still accepted for argument compatibility but play no part in execution.

## Stage by Stage

1. **`prepare` / `fast_unchanged`**: `prepare` creates the output directory and checks whether prior outputs are complete. On an `--incremental` run, `fast_unchanged` stops early—keeping prior results—when the argument signature and every source sha256 match and prior outputs are intact.
2. **`parse` XML → Article Tree** (`klaw-xml` in `klaw-ingest`): Builds an Article/Paragraph/Subparagraph/Item tree, encodes branch articles (`3002`), reads annexes, filters by `--date` if given, records sha256, and verifies the **text-layer roundtrip** (concatenating parsed units matches the raw body text modulo whitespace; 206,511 / 206,511, 100.000%, for statutes and administrative rules in the 2026-12-09 input snapshot re-analyzed 2026-12-12, `README.md`). Outputs `ast/*.json`.
3. **`resolve` Linker** (`klaw-resolve` in `klaw-verify`; this is the only linker): Maps citations ("「민법」 제3조", "the same Act", "this Decree", "Arts. 1–3", aliases) to absolute addresses using nested scopes (`corpus → statute → alias → article → paragraph`, most-closely nested rule). Outcomes are `ok`, `ambiguous`, or `external`. Also collects delegation and *junyong* phrases. Unquoted administrative-rule names use a narrow match: the exact corpus title must end in a recognized suffix and be followed by the article number with whitespace only. Aliases take precedence, and duplicate titles or titles with an attached postposition are not guessed. There used to be an independently built second linker for cross-checking; there is now a single linker, so citation accuracy is measured by regression tests and sampled source comparison, and `README.md` warns that Grade A structural signals can include linker/parser false positives. What the kernel confirms is "the target is absent from the article table as read" (Chapter 15).
4. **`incremental`**: Compares against the prior run's `state.json` to compute changed statutes and statutes citing them (reverse-reference index), recorded in `incremental.json`. If the state cannot be read, everything is re-examined.
5. **`check` Structural Checks** (`klaw-check` in `klaw-verify`): Detects missing/deleted citations (Grade A), duplicate articles (A), unreceived delegations (M), *junyong* cycles (M), addenda clashes, treaty citations, and—when `--detc` is given—Constitutional Court decision matches (provisions held unconstitutional or nonconforming still in the text, legislative-improvement deadlines). Writes `faults.jsonl` and `summary.json`.
6. **`emit` Structural Lean** (hub `klaw-emit`): Emits 128 MD5-hash buckets `Laws/B000..B127.lean` and `Refs/R000..R127.lean` (omitting empty buckets, splitting buckets over 2 MiB into `_{part:02}` submodules, and importing only referenced `Laws` submodules), writes `lake-manifest.json`, and copies the kernel (`kernel_tree`).

   The `emit` stage follows a strict input-boundary rule (#823, #769): a citation line that is not an object or has no `status`, a law `kind` that is not a string, a string instead of a boolean in `context` or `deleted`, and a fault `kind` spelled differently from the canonical name stop with a message on stderr and exit code 1 (only a non-`ok` `status` is skipped). Two records with the same `(id, kind)` but different content report which one was kept, and two laws that would share one Lean definition name (`lean_ident`: a sanitized id plus `_h` and 16 hex digits of SHA-256, with ids that literally look like that also escaped) stop before either is hidden. `Dates.lean` normalizes dates to numbers before removing duplicates and rejects a date that is on the calendar. All inputs are validated before anything is written, so a late error never leaves a mixed old/new tree. Empty law input, a non-string law `id`, an unknown citation `status` or grade-A fault `kind`, an empty fault `dst`, a non-string name or effective date, a short `sha256`, an input inside the output tree, and ambiguous citation/fault attribution across a same-id kind split are errors. Law ids that would share one `numeric` value are split deterministically and, like over-cap chunks, reported as a warning. Stale cleanup covers the kernel-copy locations as well as `Laws/` and `Refs/` while preserving root modules owned by sibling stages (`penalty`, `klaw-num`, `klaw-tables`), and stops on failure. The penalty stage likewise rejects an unknown modality or empty `target_mods` instead of folding them to `none`. Generated files go to a unique temporary name, are `fsync`ed, keep the old file's permissions and are renamed over it; `--mods` does not follow symlinks and refuses a path equal to an input, and `--jobs 0`, an absorbed option value, or a non-UTF-8 argument is a usage error (exit code 2).
7. **`tables` Table Analyses** (`klaw-tables` and `klaw-num` in `klaw-verify`; runs even with `--no-sem`): One streaming `klaw-tables all` pass covers progressive bracket checks (`[4b tax]` → `brackets.jsonl`, `Brackets/`), rate-table equivalence and National Tax Service correspondence, surcharges, limits, amendments, quorum, and hours; `klaw-num caps` (`[4c cap]` → `caps.jsonl`, `Caps.lean`) pairs delegation caps with Decree values and runs in parallel with the tables pass when memory allows. Delegation-basis checks (`[4c deleg]` → `deleg.jsonl`, `Delegs.lean`) verify whether a phrase that a Decree or Rule quotes with its location, such as `Act Art. X(Y) "prescribed by Presidential Decree W"`, actually appears in that upper provision. Verdicts are exact, misplaced, drift, and noDeleg; for each finding the kernel re-checks the verdict over the provision text (`Core/Deleg.lean`, #205).

   The `klaw-tables` stages (`[4b tax]`, `[4c equiv]`, `[4d mirror]`) do not cross their input boundary silently: a broken law dict or schema violation, a string or number in a boolean cell such as `context`, a missing, absorbed, or duplicated option value, and an invalid `--date` or `--files-list` stop with a message on stderr and exit code 2, while wrapper `err` lines, near-miss unknown keys, and duplicate law names are reported as warnings and counted in the `run.input` block (`lines`, `laws`, `err`, `dup_name`, `empty`, `unknown_keys`, `code_problems`, `empty_law`). `all` and `run` collect this run's artifacts in a staging directory inside `out` and move them into place only after every stage has succeeded, so a later stage's failure leaves the previous outputs untouched. A `--no-lean` re-run reports how many Lean modules were left unrefreshed as `lean_stale`, and failing to delete a stale module stops with exit code 2 (#765, #822).

   In progressive rate tables a reversed range (`100만원 초과 50만원 이하`, over 1,000,000 up to 500,000) is not taken as a range, and a table whose first row does not start at 0 or whose last row still has an upper bound is reported as a `bracketOpen` (grade A) fault with a `Table.ok … = false` theorem. Single-row tables are kept rather than dropped. Amount notation with an empty value, stacked units, or misplaced commas is rejected with an error, and a very large fraction is never turned into `inf` (#822).
8. **`sem` Sentence Layer** (`klaw-sem` in `klaw-verify`): Cleans editorial tags, splits provisos and clauses, lexes citations (`⟦Rk⟧`) and predicates (`PRED_RULES`), lattice-tags words, runs Earley + SPPF, and evaluates semantics keeping distinct IR readings. Unparsed sentences are logged with failure reasons; every sentence unit becomes IR or a recorded formalization failure, with the denominator and numerator in `coverage.json`. Also runs the noun-phrase layer (`klaw-knp` in `klaw-parser`, libkiwi 0.25.0; without libkiwi or its model it runs without that layer and records `np_layer=false` in `coverage.json`), anaphora resolution, item folding, and *junyong* substitution. Results are cached per statute under `sem/`, keyed by source sha256 and the sentence-layer version (driver version constants, knowledge-base rule table, noun-phrase layer on/off). With `--cache-dir`, the parse cache, `sem/` cache, and Lean build cache live in a persistent cache outside the output directory. The stage also emits the check-record shards (`shards/*.jsonl`, hash-partitioned by `(family, subj, act)` so memory stays bounded), reservation candidates (`typing.jsonl`), and penalty targets.
9. **`norm_checks` Semantic Checks**: `klaw-norm` (in `klaw-verify`) runs norm-conflict, numeric, definition, deadline (Farkas), and reservation checks shard by shard; `klaw-num fines` cross-checks fine amounts, in parallel when the budget allows. Conflict candidates are first filtered by resolution grounds (proviso, override marker, fit, delegation scope, *lex specialis*, restrictors, intervals); resolved pairs land in `resolved.jsonl` with their grounds, and pairs involving an unparsed sentence are counted as neither conflicts nor resolutions—they are recorded as **Abstained** in `abstained.jsonl`. Outputs include `conflicts.jsonl`, `conflict_groups.jsonl`, `resolved.jsonl`, `abstained.jsonl`, `quantity_conflicts.jsonl`, `definition_conflicts.jsonl`, `typing.jsonl`, `fines.jsonl`, `farkas_conflicts.jsonl`, and `coverage.json`. At the end of the stage, the hub's `klaw-emit checks` writes `Checks/{C,K,F,R,I,S,V,Q,T,P,W,Z}*.lean` and `check_symbols.json`, while `klaw-emit penalty` writes the penalty-target module; the two run concurrently.
10. **`shards` / `state`**: `shards` bundles the Lean modules into 400-module shards (`Shards/S*.lean`) with an axiom audit per shard, recording the shard count in `coverage.json` so the next incremental run can verify output integrity. `state` writes `state.json` (skipped if there were statute parse errors, so the next run re-examines). With `--store`, this stage ingests a store generation via the `klaw-store` binary and records `laws_manifest.jsonl`; if the binary is not found it only warns and skips ingestion, so check the `[store]` log line when store reflection matters. Running `lake build` on the generated project re-verifies every theorem in the Lean kernel and runs `#audit_axioms` per shard.

## Incremental Runs and Common Flags

- Incremental behavior is the `fast_unchanged` and `incremental` stages above. Lean files are rewritten only when their content changes, so `lake build` rebuilds only modified modules.
- Common `all` flags: `--raw`, `--out`, `--context` (parent statutes for ordinances), `--doc KIND` (one of the 90 non-statute kinds, e.g. `detc`, `prec`, `expc`, `decc`, `trty`, `licbyl`, with statutes given via `--context`), `--no-sem`, `--no-lean`, `--jobs`, `--part K/N` (`0 <= K < N`, family-hash shard), `--detc`, `--trty`, `--date`, `--incremental`, `--cache-dir DIR` (`KLAW_CACHE_DIR` persistent stage cache), `--store DIR` (store generation ingestion and `laws_manifest.jsonl`; warns and skips if the binary is missing), and `--gpu off|local|cuda|rocm|wgpu|remote|auto` (`KLAW_GPU` / `KLAW_GPU_BACKEND`, default `off`, capping host staging buffers at 512 MiB and reclaiming them before `lake` tasks).

## Full Snapshot Builds and Slices

`klaw-build full` runs one snapshot as a task graph (DAG): statutes and administrative rules (`law`) and ordinances (`ordin`, sharded and merged when large) come first, and non-statute document tasks that need statute context attach after the `law` task. With `--lake`, a Lean verification task attaches to each generated project; independent tasks run in parallel up to `--max-parallel`. Task state is recorded in `build_status.json` in the output directory.

Older full builds began with an XML audit of every source type writing `source_audit.json`; the current `full` has no such pre-audit stage. Broken XML surfaces in each task's `parse` stage, and catalog/body-availability accounting belongs to collection (`klaw-audit` in `klaw-ingest`).

Non-statute sources span 90 document kinds (`kdocs`, #258). Each kind fixes which sections are read as norms and its defaults: some kinds skip the sentence layer or Lean emission by default, and some read statutes as context. Representative kinds:

| Type | Sections read as norms | Compared with |
|---|---|---|
| Constitutional Court decisions `detc` | holding summary, disposition | norms of the cited statutes; dispositions only within the document |
| Court precedents `prec` | holding summary, disposition | same |
| Legal interpretations `expc` | answer | same |
| Administrative appeal decisions `decc` | holding summary, disposition | same |
| Treaties `trty` | articles of the main text | only within that treaty (treaty rank: #190) |
| Annexes and forms `licbyl` | annex text inside the statute XML; table lines and non-sentences are only counted | norms of the parent statute's family |

- Reasons and full texts mix in party arguments and findings of fact, so they are not read as norms.
- A summary or disposition concerns one case, so each norm carries the condition "사안: case number". Because of it, a contradiction involving these documents never reaches B (all situations), only C (with a witness).
- Statute context does not come from a norms-file option: there is no `--norms-from`. `full` passes the statute task's parse cache and `state.json` to document tasks, which read statutes via `--context`. Statute-to-statute pairs were already checked in the statute build and are not counted again.
- The Constitutional Court cross-check is enabled with `full --detc`. Precedent body collection is complete, and precedents are also served from the store (`kind=prec`) and the portal's precedent-review screen (Chapter 1, checked 2026-12-19).
- Results land in `<out>/<type>/` with the same files as a statute build. Large non-statute corpora are automatically sharded with corpus-specific ceilings (`eflaw_history` up to 10,000, long-body corpora `ttSpecialDecc` / `ordinbyl` / `nlrc` / `prec` up to 15,000, and other bulk corpora `max(--ordin-shard-max, 25,000)`, while honoring any smaller `--ordin-shard-max`; the `--ordin-shard-max` default is 45,000) and merged into `summary.json`.
- `--law-only` builds only statutes/administrative rules, `--no-docs` skips non-statute documents, `--docs K1,K2` builds only the named kinds, and `--no-bulk` skips bulk kinds. `full` also accepts `--lake`, `--max-parallel`, `--store`, `--cache-dir`, and `--gpu`.

```bash
klaw-build full --snap <snapshot> --out <out> [--lake] [--detc]
klaw-build slice --base <out>/law --target "<statute name or ID>" --out <slice-out> --dry-run
```

`slice` selects the target and its upward closure through cited same-or-higher-tier documents, named parent statutes, and the Constitution. Documents cited by the slice but outside it are context only. `--down` also adds documents that directly cite the target; `--dry-run` prints the plan without building.

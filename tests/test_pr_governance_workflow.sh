#!/usr/bin/env bash
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
ci="$root/.github/workflows/ci.yml"
gov="$root/.github/workflows/governance.yml"
installer="$root/scripts/install_klaw_gov.sh"

fail() { echo "FAIL: $*" >&2; exit 1; }

# CI must not receive metadata-only PR events, and it must not contain a job that
# skips its required check on those events. Governance keeps the stable CI context.
grep -Fq 'name: CI' "$ci" || fail 'CI workflow name changed'
! grep -Eq 'edited|labeled|unlabeled|^  governance:' "$ci" || fail 'metadata events/governance job remain in code CI'
grep -Eq '^  check:$' "$ci" || fail 'required check job missing from code CI'
grep -Eq '^  kernel-replay:$' "$ci" || fail 'kernel-replay job missing from code CI'

grep -Fq 'name: CI' "$gov" || fail 'governance workflow must preserve the CI check context'
grep -Eq '^  push:$' "$gov" || fail 'governance workflow must still run on push'
grep -Fq 'types: [opened, synchronize, reopened, edited, labeled, unlabeled]' "$gov" || fail 'governance workflow does not cover PR open/sync/reopen/edit/label events'
grep -Eq '^  governance:$' "$gov" || fail 'governance job missing'
grep -Fq "if: github.event_name == 'pull_request'" "$gov" || fail 'PR contract step must not run on push'
! grep -Eq '^  (check|kernel-replay):' "$gov" || fail 'governance-only workflow must not create code-check jobs'
! grep -Fq 'actions/cache@' "$gov" || fail 'governance workflow must not cache installed binaries'
! grep -Fq '~/.cargo/bin/' "$gov" || fail 'governance workflow must not cache ~/.cargo/bin'
grep -Fq 'run: bash scripts/install_klaw_gov.sh' "$gov" || fail 'governance workflow does not use the tested installer'

# The reviewed source comment was already clean at the merged head; prevent replacement characters.
if LC_ALL=C grep -n $'\xef\xbf\xbd' "$root/crates/klaw-tools/src/pr_check.rs"; then
  fail 'replacement character found in pr_check.rs'
fi

# Exercise the installer with deterministic matching/mismatching/absent-version controls.
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
mkdir -p "$tmp/match" "$tmp/mismatch" "$tmp/missing"
for dir in "$tmp/match" "$tmp/mismatch" "$tmp/missing"; do
  cat > "$dir/cargo" <<'CARGO'
#!/usr/bin/env bash
printf '%s\n' "$@" >> "$CARGO_LOG"
CARGO
  chmod +x "$dir/cargo"
done
cat > "$tmp/match/klaw-gov" <<'GOV'
#!/usr/bin/env bash
printf '%s\n' 'klaw-gov 0.1.1'
GOV
cat > "$tmp/mismatch/klaw-gov" <<'GOV'
#!/usr/bin/env bash
printf '%s\n' 'klaw-gov 9.9.9'
GOV
chmod +x "$tmp/match/klaw-gov" "$tmp/mismatch/klaw-gov"

export CARGO_LOG="$tmp/cargo.log"
PATH="$tmp/match:$PATH" bash "$installer"
[ ! -s "$CARGO_LOG" ] || fail 'exact pinned version should skip cargo install'

PATH="$tmp/mismatch:$PATH" bash "$installer"
grep -Fxq -- '--force' "$CARGO_LOG" || fail 'mismatched version was not replaced with --force'
grep -Fxq -- '--locked' "$CARGO_LOG" || fail 'install lost --locked'
grep -Fxq -- 'v0.1.1' "$CARGO_LOG" || fail 'install lost the v0.1.1 tag pin'

: > "$CARGO_LOG"
PATH="$tmp/missing:/usr/bin:/bin" bash "$installer"
grep -Fxq -- '--force' "$CARGO_LOG" || fail 'missing binary did not use forced pinned install'
grep -Fxq -- '--locked' "$CARGO_LOG" || fail 'missing-binary install lost --locked'
grep -Fxq -- 'v0.1.1' "$CARGO_LOG" || fail 'missing-binary install lost the v0.1.1 pin'

echo 'PR governance workflow and installer INV-10 tests OK (metadata split, valid/invalid versions)'

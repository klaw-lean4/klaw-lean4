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
# A job-level if: (4-space indent) is the original BLK1 shape: it reports the
# required check as skipped instead of running it. Step-level if: (8-space
# indent, e.g. the PR contract step in governance.yml) stays allowed.
! grep -Eq '^    if:' "$ci" || fail 'job-level if: skip reintroduced in code CI'
! grep -Eq '^    if:' "$gov" || fail 'job-level if: skip reintroduced in governance workflow'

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

# Exercise the installer against every pre-existing-binary state. klaw-spec
# v0.1.1's klaw-gov has no --version (exit 2) and workspace version 0.1.0, so
# no genuine pinned binary can claim 'klaw-gov 0.1.1'; the installer must
# force-install unconditionally and grant no state a skip.
tmp=$(mktemp -d) || fail 'mktemp 실패'
[ -n "$tmp" ] || fail 'mktemp 가 빈 경로를 냄'
[ -d "$tmp" ] || fail "mktemp 경로가 디렉터리가 아님: $tmp"
trap 'rm -rf "$tmp"' EXIT
mkdir -p "$tmp/claim" "$tmp/mismatch" "$tmp/unqueryable" "$tmp/missing"
for dir in "$tmp/claim" "$tmp/mismatch" "$tmp/unqueryable" "$tmp/missing"; do
  cat > "$dir/cargo" <<'CARGO'
#!/usr/bin/env bash
printf '%s\n' "$@" >> "$CARGO_LOG"
CARGO
  chmod +x "$dir/cargo"
done
# Impostor claiming exactly the pinned version string: must not be trusted.
cat > "$tmp/claim/klaw-gov" <<'GOV'
#!/usr/bin/env bash
printf '%s\n' 'klaw-gov 0.1.1'
GOV
cat > "$tmp/mismatch/klaw-gov" <<'GOV'
#!/usr/bin/env bash
printf '%s\n' 'klaw-gov 9.9.9'
GOV
# Genuine v0.1.1 behaviour: --version is an unknown subcommand (exit 2).
cat > "$tmp/unqueryable/klaw-gov" <<'GOV'
#!/usr/bin/env bash
echo 'unknown subcommand: --version' >&2
exit 2
GOV
chmod +x "$tmp/claim/klaw-gov" "$tmp/mismatch/klaw-gov" "$tmp/unqueryable/klaw-gov"

export CARGO_LOG="$tmp/cargo.log"
assert_forced_pinned_install() {
  grep -Fxq -- '--force' "$CARGO_LOG" || fail "$1 was not replaced with --force"
  grep -Fxq -- '--locked' "$CARGO_LOG" || fail "$1 install lost --locked"
  grep -Fxq -- 'v0.1.1' "$CARGO_LOG" || fail "$1 install lost the v0.1.1 tag pin"
}

: > "$CARGO_LOG"
PATH="$tmp/claim:$PATH" bash "$installer"
assert_forced_pinned_install 'version-claiming binary'

: > "$CARGO_LOG"
PATH="$tmp/mismatch:$PATH" bash "$installer"
assert_forced_pinned_install 'mismatched binary'

: > "$CARGO_LOG"
PATH="$tmp/unqueryable:$PATH" bash "$installer"
assert_forced_pinned_install 'unqueryable binary'

: > "$CARGO_LOG"
PATH="$tmp/missing:/usr/bin:/bin" bash "$installer"
assert_forced_pinned_install 'missing binary'

# Negative controls (INV-10): the mktemp guards above must fail closed, with a
# distinct diagnostic per failure mode. Re-invoke this script with a stub
# mktemp first in PATH; a child-only argument stops the child from recursing.
# An environment variable must not double as the guard: if the calling
# environment happened to set it, the controls would be silently skipped
# and the script would still pass (INV-03 vacuous pass). Without these
# controls, deleting the mktemp checks would fail no test.
if [ "${1:-}" != "--mktemp-negative-control-child" ]; then
  : > "$tmp/not-a-dir"
  for mode in fail empty nondir; do
    stub="$tmp/mktemp-stub-$mode"
    mkdir -p "$stub"
    case "$mode" in
      fail) printf '%s\n' '#!/usr/bin/env bash' 'exit 1' > "$stub/mktemp" ;;
      empty) printf '%s\n' '#!/usr/bin/env bash' 'exit 0' > "$stub/mktemp" ;;
      nondir) printf '%s\n' '#!/usr/bin/env bash' 'printf "%s\n" "$MKTEMP_STUB_NONDIR"' > "$stub/mktemp" ;;
    esac
    chmod +x "$stub/mktemp"
    if out=$(MKTEMP_STUB_NONDIR="$tmp/not-a-dir" PATH="$stub:$PATH" bash "$root/tests/test_pr_governance_workflow.sh" --mktemp-negative-control-child 2>&1); then
      fail "mktemp $mode negative control unexpectedly passed"
    fi
    case "$mode" in
      fail) want='FAIL: mktemp 실패' ;;
      empty) want='FAIL: mktemp 가 빈 경로를 냄' ;;
      nondir) want="FAIL: mktemp 경로가 디렉터리가 아님: $tmp/not-a-dir" ;;
    esac
    grep -Fq "$want" <<<"$out" || fail "mktemp $mode negative control missing diagnostic '$want': $out"
  done
fi

echo 'PR governance workflow and installer INV-10 tests OK (metadata split, no job-level skip, unconditional forced install, mktemp fail-closed negative controls)'

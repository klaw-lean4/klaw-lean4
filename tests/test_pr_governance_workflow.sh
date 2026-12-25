#!/usr/bin/env bash
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
ci="$root/.github/workflows/ci.yml"
gov="$root/.github/workflows/governance.yml"
installer="$root/scripts/install_klaw_gov.sh"

fail() { echo "FAIL: $*" >&2; exit 1; }

tmp=$(mktemp -d) || fail 'mktemp 실패'
[ -n "$tmp" ] || fail 'mktemp 가 빈 경로를 냄'
[ -d "$tmp" ] || fail "mktemp 경로가 디렉터리가 아님: $tmp"
trap 'rm -rf "$tmp"' EXIT

# Strip YAML comments before every workflow assertion so a commented-out line
# can neither satisfy a required trigger (comment spoofing) nor trip a
# forbidden-pattern check (INV-03). '#' starts a comment only at line start or
# after whitespace outside single/double quotes.
gov_code() {
  awk '
    {
      line = $0; out = ""; sq = 0; dq = 0; n = length(line)
      for (i = 1; i <= n; i++) {
        c = substr(line, i, 1)
        if (dq) {
          out = out c
          if (c == "\\" && i < n) { i++; out = out substr(line, i, 1) }
          else if (c == "\"") dq = 0
        } else if (sq) {
          out = out c
          if (c == "\047") sq = 0
        } else if (c == "\"") { dq = 1; out = out c }
        else if (c == "\047") { sq = 1; out = out c }
        else if (c == "#" && (i == 1 || substr(line, i - 1, 1) ~ /[ \t]/)) break
        else out = out c
      }
      sub(/[ \t\r]+$/, "", out)
      print out
    }
  ' "$1"
}

# Print the body of one 2-space trigger mapping key under `on:` (e.g. push,
# pull_request) from comment-stripped YAML on stdin, stopping at the next
# sibling `on:` trigger key or top-level YAML key.
gov_block() {
  awk -v key="$1" '
    $0 == "on:" { in_on = 1; next }
    in_on && /^[^ ]/ { in_on = 0 }
    inblock && /^([^ ]| [^ ]|  [^ ])/ { exit }
    in_on && $0 == ("  " key ":") { inblock = 1; next }
    inblock { print }
  '
}

# Assert the governance/CI trigger contract against an explicit workflow pair.
# The INV-10 control pair below runs these same assertions on a mutated copy
# where the real glob is replaced by a YAML comment carrying the same text.
check_workflows() {
  local ci_src gov_src pr_block push_block
  ci_src=$(gov_code "$1")
  gov_src=$(gov_code "$2")

  # CI must not receive metadata-only PR events, and it must not contain a job that
  # skips its required check on those events. Governance keeps the stable CI context.
  printf '%s\n' "$ci_src" | grep -Fq 'name: CI' || fail 'CI workflow name changed'
  if printf '%s\n' "$ci_src" | grep -Eq 'edited|labeled|unlabeled|^  governance:'; then
    fail 'metadata events/governance job remain in code CI'
  fi
  printf '%s\n' "$ci_src" | grep -Eq '^  check:$' || fail 'required check job missing from code CI'
  printf '%s\n' "$ci_src" | grep -Eq '^  kernel-replay:$' || fail 'kernel-replay job missing from code CI'
  # A job-level if: (4-space indent) is the original BLK1 shape: it reports the
  # required check as skipped instead of running it. Step-level if: (8-space
  # indent, e.g. the PR contract step in governance.yml) stays allowed.
  if printf '%s\n' "$ci_src" | grep -Eq '^    if:'; then
    fail 'job-level if: skip reintroduced in code CI'
  fi
  if printf '%s\n' "$gov_src" | grep -Eq '^    if:'; then
    fail 'job-level if: skip reintroduced in governance workflow'
  fi

  printf '%s\n' "$gov_src" | grep -Fq 'name: CI' || fail 'governance workflow must preserve the CI check context'
  printf '%s\n' "$gov_src" | grep -Eq '^  push:$' || fail 'governance workflow must still run on push'
  printf '%s\n' "$gov_src" | grep -Eq '^  pull_request:$' || fail 'governance workflow must run on pull_request'
  printf '%s\n' "$gov_src" | grep -Eq '^  governance:$' || fail 'governance job missing'

  # Trigger assertions are bound to their top-level YAML blocks, and comments
  # were stripped above, so commented-out text cannot satisfy them (INV-03).
  pr_block=$(printf '%s\n' "$gov_src" | gov_block pull_request)
  push_block=$(printf '%s\n' "$gov_src" | gov_block push)
  printf '%s\n' "$pr_block" | grep -Fq 'types: [opened, synchronize, reopened, edited, labeled, unlabeled]' || fail 'governance workflow does not cover PR open/sync/reopen/edit/label events'
  # Stack PRs target dev/** bases; without the glob the required governance
  # check never attaches to them (INV-03). Push stays develop/main only.
  printf '%s\n' "$pr_block" | grep -Fxq '    branches: [develop, main, "dev/**"]' || fail 'governance workflow does not attach to dev/** stack PR bases'
  printf '%s\n' "$push_block" | grep -Fxq '    branches: [develop, main]' || fail 'governance push trigger widened beyond develop/main'

  printf '%s\n' "$gov_src" | grep -Fq "if: github.event_name == 'pull_request'" || fail 'PR contract step must not run on push'
  if printf '%s\n' "$gov_src" | grep -Eq '^  (check|kernel-replay):'; then
    fail 'governance-only workflow must not create code-check jobs'
  fi
  if printf '%s\n' "$gov_src" | grep -Fq 'actions/cache@'; then
    fail 'governance workflow must not cache installed binaries'
  fi
  if printf '%s\n' "$gov_src" | grep -Fq '~/.cargo/bin/'; then
    fail 'governance workflow must not cache ~/.cargo/bin'
  fi
  printf '%s\n' "$gov_src" | grep -Fq 'run: bash scripts/install_klaw_gov.sh' || fail 'governance workflow does not use the tested installer'
}

check_workflows "$ci" "$gov"

# INV-10 control pair for the dev/** trigger guard: the reviewed workflow pair
# passes (positive, above), while the same check rejects a copy whose real
# pull_request glob is removed and only a YAML comment carries the exact line
# (negative).
spoof="$tmp/governance-comment-spoof.yml"
awk '
  $0 == "    branches: [develop, main, \"dev/**\"]" && !done {
    print "    branches: [develop, main]"; done = 1; next
  }
  { print }
' "$gov" > "$spoof"
[ "$(grep -Fxc '    branches: [develop, main]' "$spoof")" -ge 1 ] || fail 'INV-10 spoof fixture did not remove the real glob'
printf '\n# spoofed trigger line: branches: [develop, main, "dev/**"]\n' >> "$spoof"
if spoof_out=$(
  check_workflows "$ci" "$spoof" 2>&1
); then
  fail 'INV-10 negative: YAML comment satisfied the pull_request dev/** assertion'
fi
printf '%s\n' "$spoof_out" | grep -Fq 'does not attach to dev/** stack PR bases' || fail "INV-10 negative failed for the wrong reason: $spoof_out"

# INV-10 negative controls for `on:` sibling block isolation (NB-1): a sibling
# 2-space trigger (`merge_group`, `workflow_dispatch`) must never bleed into
# `pull_request` or `push` block assertions.
bleed_pr="$tmp/governance-bleed-pr.yml"
awk '
  $0 == "    branches: [develop, main, \"dev/**\"]" && !done {
    print "    branches: [develop, main]"
    done = 1
    next
  }
  $0 == "permissions:" {
    print "  merge_group:"
    print "    branches: [develop, main, \"dev/**\"]"
  }
  { print }
' "$gov" > "$bleed_pr"
if bleed_pr_out=$(check_workflows "$ci" "$bleed_pr" 2>&1); then
  fail 'INV-10 negative: sibling merge_group block bled into pull_request dev/** assertion'
fi
printf '%s\n' "$bleed_pr_out" | grep -Fq 'does not attach to dev/** stack PR bases' || fail "INV-10 bleed_pr failed for the wrong reason: $bleed_pr_out"

bleed_push="$tmp/governance-bleed-push.yml"
awk '
  $0 == "    branches: [develop, main]" && !done {
    print "    branches: [develop, main, \"dev/**\"]"
    print "  workflow_dispatch:"
    print "    branches: [develop, main]"
    done = 1
    next
  }
  { print }
' "$gov" > "$bleed_push"
if bleed_push_out=$(check_workflows "$ci" "$bleed_push" 2>&1); then
  fail 'INV-10 negative: sibling workflow_dispatch block masked widened push branches'
fi
printf '%s\n' "$bleed_push_out" | grep -Fq 'governance push trigger widened beyond develop/main' || fail "INV-10 bleed_push failed for the wrong reason: $bleed_push_out"

# INV-10 non-vacuous negative controls for `gov_code` comment stripping (NB-3):
# substring (`-Fq`) assertions inside `pull_request` (`types:`) and job steps
# (`if:`) must reject commented-out/inline-commented duplicates so removing
# `gov_code` deterministically fails this test suite.
spoof_types="$tmp/governance-inblock-types-spoof.yml"
awk '
  /types: \[opened, synchronize, reopened, edited, labeled, unlabeled\]/ && !done {
    print "    types: [opened, synchronize] # types: [opened, synchronize, reopened, edited, labeled, unlabeled]"
    done = 1
    next
  }
  { print }
' "$gov" > "$spoof_types"
if spoof_types_out=$(check_workflows "$ci" "$spoof_types" 2>&1); then
  fail 'INV-10 negative: in-block YAML comment satisfied pull_request types assertion'
fi
printf '%s\n' "$spoof_types_out" | grep -Fq 'does not cover PR open/sync/reopen/edit/label events' || fail "INV-10 spoof_types failed for the wrong reason: $spoof_types_out"

spoof_if="$tmp/governance-step-if-spoof.yml"
awk '
  /if: github\.event_name == \047pull_request\047/ && !done {
    sub(/if:/, "# if:")
    print
    done = 1
    next
  }
  { print }
' "$gov" > "$spoof_if"
if spoof_if_out=$(check_workflows "$ci" "$spoof_if" 2>&1); then
  fail 'INV-10 negative: commented-out step if: satisfied PR contract step guard'
fi
printf '%s\n' "$spoof_if_out" | grep -Fq 'PR contract step must not run on push' || fail "INV-10 spoof_if failed for the wrong reason: $spoof_if_out"

# INV-10 positive control for inline YAML comments (NB-2): valid trailing
# comments after whitespace on mapping keys, branch arrays, and step guards
# must not leave trailing spaces that trip `$` or `-Fxq` assertions.
inline_ok="$tmp/governance-inline-comments.yml"
awk '
  $0 == "on:" { print $0 " # workflow triggers"; next }
  $0 == "  push:" { print $0 "   # protected branches"; next }
  $0 == "  pull_request:" { print $0 "\t# stack and base PRs"; next }
  $0 == "    branches: [develop, main, \"dev/**\"]" { print $0 "  # stack PR bases"; next }
  $0 == "    branches: [develop, main]" { print $0 " # push branches"; next }
  /if: github\.event_name == \047pull_request\047/ { print $0 " # PR-only gate"; next }
  { print }
' "$gov" > "$inline_ok"
check_workflows "$ci" "$inline_ok"

# The reviewed source comment was already clean at the merged head; prevent replacement characters.
if LC_ALL=C grep -n $'\xef\xbf\xbd' "$root/crates/klaw-tools/src/pr_check.rs"; then
  fail 'replacement character found in pr_check.rs'
fi

# Exercise the installer against every pre-existing-binary state. klaw-spec
# v0.1.2's klaw-gov has no --version (exit 2) and workspace version 0.1.0, so
# no genuine pinned binary can claim 'klaw-gov 0.1.2'; the installer must
# force-install unconditionally and grant no state a skip.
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
printf '%s\n' 'klaw-gov 0.1.2'
GOV
cat > "$tmp/mismatch/klaw-gov" <<'GOV'
#!/usr/bin/env bash
printf '%s\n' 'klaw-gov 9.9.9'
GOV
# Genuine v0.1.2 behaviour: --version is an unknown subcommand (exit 2).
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
  grep -Fxq -- 'v0.1.2' "$CARGO_LOG" || fail "$1 install lost the v0.1.2 tag pin"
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

# Cross-pin consistency (INV-03, non-vacuous): the four governance pin sites
# must agree with one another, not just with an isolated assertion.
#  - repos.lock.json klaw-spec.tag == install_klaw_gov.sh GOV_TAG ==
#    governance.yml install step label (klaw-spec@<tag>) == the v0.1.2 literal
#    asserted by assert_forced_pinned_install above.
#  - repos.lock.json klaw-spec.rev == the reviewed immutable v0.1.2 commit SHA.
# Offline CI cannot resolve a tag to a commit SHA, so the expected rev is a
# fixed literal. A drift in any pin site fails closed.
lock="$root/repos.lock.json"
# Parse repos.lock.json with a real JSON parser and fail closed on any
# duplicate object key at any nesting level. JSON decodes string escapes
# before keys are compared, so "\u0074ag" (tag), "\u0072ev" (rev) and
# "\u006blaw-spec" (klaw-spec) collide with the plain keys that the
# line-based awk gate below cannot see (validNB-1). It also cross-checks the
# decoded klaw-spec pin values against the awk-extracted ones so the gate and
# JSON consumers (install-deps.sh, serde) agree on the same value.
check_lock_json() {
  local lock_file=$1 want_tag=$2 want_rev=$3 err
  command -v python3 >/dev/null 2>&1 || fail 'python3 is required to parse repos.lock.json'
  if ! err=$(python3 - "$lock_file" "$want_tag" "$want_rev" 2>&1 <<'PY'
import json, sys

lock_path, want_tag, want_rev = sys.argv[1], sys.argv[2], sys.argv[3]

class Pairs(list):
    pass

def convert(node, path, dups):
    if isinstance(node, Pairs):
        obj = {}
        seen = set()
        for k, v in node:
            child = f"{path}.{k}" if path else k
            if k in seen:
                dups.append(child)
                continue
            seen.add(k)
            obj[k] = convert(v, child, dups)
        return obj
    if isinstance(node, list):
        return [convert(v, f"{path}[{i}]", dups) for i, v in enumerate(node)]
    return node

try:
    with open(lock_path, encoding="utf-8") as f:
        raw = json.load(f, object_pairs_hook=Pairs)
except (OSError, ValueError) as e:
    sys.stderr.write(f"repos.lock.json is not valid JSON: {e}\n")
    sys.exit(1)

dups = []
data = convert(raw, "", dups)
if dups:
    sys.stderr.write("repos.lock.json contains duplicate JSON object key(s): " + ", ".join(dups) + "\n")
    sys.exit(1)
repos = data.get("repos") if isinstance(data, dict) else None
spec = repos.get("klaw-spec") if isinstance(repos, dict) else None
if not isinstance(spec, dict):
    sys.stderr.write("repos.lock.json has no klaw-spec JSON object\n")
    sys.exit(1)
if spec.get("tag") != want_tag:
    sys.stderr.write(f"repos.lock.json klaw-spec tag JSON value {spec.get('tag')!r} != awk-extracted {want_tag!r}\n")
    sys.exit(1)
if spec.get("rev") != want_rev:
    sys.stderr.write(f"repos.lock.json klaw-spec rev JSON value {spec.get('rev')!r} != awk-extracted {want_rev!r}\n")
    sys.exit(1)
PY
  ); then
    fail "$err"
  fi
}

# Parse the klaw-spec pin and fail closed unless the klaw-spec block and both
# the tag and rev keys each occur exactly once. A last-wins read would accept
# duplicate tag/rev keys or a duplicate klaw-spec block whenever the unpinned
# value comes first and the pinned value last (validNB-1).
check_lock_pins() {
  local lock_file=$1 report blocks key_hits tag_hits rev_hits closed unclosed
  report=$(awk '
    {
      rest = $0
      while (match(rest, /"klaw-spec"[[:space:]]*:[[:space:]]*\{/)) {
        blocks++; rest = substr(rest, RSTART + RLENGTH)
      }
      rest = $0
      while (match(rest, /"klaw-spec"[[:space:]]*:/)) {
        key_hits++; rest = substr(rest, RSTART + RLENGTH)
      }
      line = $0
      if (!inside && match(line, /"klaw-spec"[[:space:]]*:[[:space:]]*\{/)) {
        line = substr(line, RSTART + RLENGTH)
        inside = 1
      }
      if (inside) {
        rest = line
        while (match(rest, /"tag"[[:space:]]*:/)) { tag_hits++; rest = substr(rest, RSTART + RLENGTH) }
        rest = line
        while (match(rest, /"rev"[[:space:]]*:/)) { rev_hits++; rest = substr(rest, RSTART + RLENGTH) }
        if (match(line, /"tag"[[:space:]]*:[[:space:]]*"[^"]*"/)) {
          v = substr(line, RSTART, RLENGTH); sub(/^[^:]*:[[:space:]]*"/, "", v); sub(/"$/, "", v); tag = v
        }
        if (match(line, /"rev"[[:space:]]*:[[:space:]]*"[^"]*"/)) {
          v = substr(line, RSTART, RLENGTH); sub(/^[^:]*:[[:space:]]*"/, "", v); sub(/"$/, "", v); rev = v
        }
        if (line ~ /^[[:space:]]*\},?[[:space:]]*$/) { inside = 0; closed++ }
      }
    }
    END {
      print blocks + 0
      print key_hits + 0
      print tag_hits + 0
      print rev_hits + 0
      print closed + 0
      print (inside ? 1 : 0)
      print tag
      print rev
    }
  ' "$lock_file")
  blocks=$(printf '%s\n' "$report" | sed -n '1p')
  key_hits=$(printf '%s\n' "$report" | sed -n '2p')
  tag_hits=$(printf '%s\n' "$report" | sed -n '3p')
  rev_hits=$(printf '%s\n' "$report" | sed -n '4p')
  closed=$(printf '%s\n' "$report" | sed -n '5p')
  unclosed=$(printf '%s\n' "$report" | sed -n '6p')
  [ "$blocks" -eq 1 ] || fail "repos.lock.json must contain exactly one klaw-spec block (found $blocks)"
  [ "$key_hits" -eq 1 ] || fail "repos.lock.json must contain exactly one klaw-spec key (found $key_hits)"
  if [ "$closed" -ne 1 ] || [ "$unclosed" -ne 0 ]; then
    fail "repos.lock.json klaw-spec block is malformed or unterminated (closed=$closed unclosed=$unclosed)"
  fi
  [ "$tag_hits" -eq 1 ] || fail "repos.lock.json klaw-spec block must contain exactly one tag key (found $tag_hits)"
  [ "$rev_hits" -eq 1 ] || fail "repos.lock.json klaw-spec block must contain exactly one rev key (found $rev_hits)"
  lock_tag=$(printf '%s\n' "$report" | sed -n '7p')
  lock_rev=$(printf '%s\n' "$report" | sed -n '8p')
  [ -n "$lock_tag" ] || fail 'repos.lock.json is missing the klaw-spec tag pin'
  [ -n "$lock_rev" ] || fail 'repos.lock.json is missing the klaw-spec rev pin'
  check_lock_json "$lock_file" "$lock_tag" "$lock_rev"
}
check_lock_pins "$lock"

gov_tag=$(sed -n "s/^readonly GOV_TAG='\([^']*\)'\$/\1/p" "$installer")
[ -n "$gov_tag" ] || fail 'scripts/install_klaw_gov.sh is missing the GOV_TAG pin'
[ "$(printf '%s\n' "$gov_tag" | grep -c .)" -eq 1 ] || fail 'scripts/install_klaw_gov.sh declares more than one GOV_TAG pin'

label_tags=$(gov_code "$gov" | sed -n 's/^[[:space:]]*- name: Install klaw-gov from klaw-spec@\([^[:space:]]*\).*$/\1/p')
[ -n "$label_tags" ] || fail 'governance.yml is missing the klaw-spec@<tag> install step label'
[ "$(printf '%s\n' "$label_tags" | grep -c .)" -eq 1 ] || fail 'governance.yml has more than one klaw-spec@<tag> install step label'
label_tag=$(printf '%s\n' "$label_tags" | sed -n '1p')

[ "$lock_tag" = "$gov_tag" ] || fail "pin drift: repos.lock.json klaw-spec tag '$lock_tag' != GOV_TAG '$gov_tag'"
[ "$label_tag" = "$gov_tag" ] || fail "pin drift: governance.yml install step label 'klaw-spec@$label_tag' != GOV_TAG '$gov_tag'"
[ "$gov_tag" = 'v0.1.2' ] || fail "pin drift: GOV_TAG '$gov_tag' != reviewed v0.1.2"
[ "$lock_rev" = 'b82ff1edfcaba23eefd9629c0c438e42a83b6963' ] || fail "pin drift: repos.lock.json klaw-spec rev '$lock_rev' != reviewed v0.1.2 rev b82ff1edfcaba23eefd9629c0c438e42a83b6963"

# INV-10 negative controls for the unique-key gate (validNB-1): each mutant
# copy of repos.lock.json must be rejected by check_lock_pins, including the
# evil-first duplicates that a last-wins reader accepted.
dup_tag_evil="$tmp/lock-dup-tag-evil-first.json"
awk '
  /"klaw-spec"[[:space:]]*:[[:space:]]*\{/ { inblock = 1 }
  inblock && /^[[:space:]]*"tag"[[:space:]]*:[[:space:]]*"v0\.1\.2",?[[:space:]]*$/ && !done {
    print "      \"tag\": \"v0.1.1\","
    print
    done = 1
    inblock = 0
    next
  }
  { print }
' "$lock" > "$dup_tag_evil"
cmp -s "$lock" "$dup_tag_evil" && fail 'INV-10 dup_tag_evil fixture was not mutated'
if dup_tag_evil_out=$(check_lock_pins "$dup_tag_evil" 2>&1); then
  fail 'INV-10 negative: evil-first duplicate tag key satisfied the pin check'
fi
printf '%s\n' "$dup_tag_evil_out" | grep -Fq 'must contain exactly one tag key' || fail "INV-10 dup_tag_evil failed for the wrong reason: $dup_tag_evil_out"

dup_tag_good="$tmp/lock-dup-tag-good-first.json"
awk '
  /"klaw-spec"[[:space:]]*:[[:space:]]*\{/ { inblock = 1 }
  inblock && /^[[:space:]]*"tag"[[:space:]]*:[[:space:]]*"v0\.1\.2",?[[:space:]]*$/ && !done {
    print
    print "      \"tag\": \"v0.1.1\","
    done = 1
    inblock = 0
    next
  }
  { print }
' "$lock" > "$dup_tag_good"
cmp -s "$lock" "$dup_tag_good" && fail 'INV-10 dup_tag_good fixture was not mutated'
if dup_tag_good_out=$(check_lock_pins "$dup_tag_good" 2>&1); then
  fail 'INV-10 negative: good-first duplicate tag key satisfied the pin check'
fi
printf '%s\n' "$dup_tag_good_out" | grep -Fq 'must contain exactly one tag key' || fail "INV-10 dup_tag_good failed for the wrong reason: $dup_tag_good_out"

dup_rev="$tmp/lock-dup-rev.json"
awk '
  /"klaw-spec"[[:space:]]*:[[:space:]]*\{/ { inblock = 1 }
  inblock && /^[[:space:]]*"rev"[[:space:]]*:[[:space:]]*"[^"]*",?[[:space:]]*$/ && !done {
    print "      \"rev\": \"0000000000000000000000000000000000000000\","
    print
    done = 1
    inblock = 0
    next
  }
  { print }
' "$lock" > "$dup_rev"
cmp -s "$lock" "$dup_rev" && fail 'INV-10 dup_rev fixture was not mutated'
if dup_rev_out=$(check_lock_pins "$dup_rev" 2>&1); then
  fail 'INV-10 negative: duplicate rev key satisfied the pin check'
fi
printf '%s\n' "$dup_rev_out" | grep -Fq 'must contain exactly one rev key' || fail "INV-10 dup_rev failed for the wrong reason: $dup_rev_out"

dup_block="$tmp/lock-dup-block.json"
awk '
  /"klaw-spec"[[:space:]]*:[[:space:]]*\{/ { inblock = 1 }
  inblock && /^[[:space:]]*\},?[[:space:]]*$/ && !done {
    print
    print "    \"klaw-spec\": {"
    print "      \"url\": \"https://github.com/klaw-lean4/klaw-spec.git\","
    print "      \"tag\": \"v0.1.1\","
    print "      \"rev\": \"a7d80a264507d6d41f9cc3a501ed2f58f3a134d3\","
    print "      \"bins\": ["
    print "        \"klaw-gov\""
    print "      ]"
    print "    },"
    done = 1
    inblock = 0
    next
  }
  { print }
' "$lock" > "$dup_block"
cmp -s "$lock" "$dup_block" && fail 'INV-10 dup_block fixture was not mutated'
if dup_block_out=$(check_lock_pins "$dup_block" 2>&1); then
  fail 'INV-10 negative: duplicate klaw-spec block satisfied the pin check'
fi
printf '%s\n' "$dup_block_out" | grep -Fq 'must contain exactly one klaw-spec block' || fail "INV-10 dup_block failed for the wrong reason: $dup_block_out"

# INV-10 negative controls for unicode-escaped duplicate keys (validNB-1):
# JSON decodes "\u0074ag"/"\u0072ev"/"\u006blaw-spec" to tag/rev/klaw-spec
# before object keys are compared, so the line-based awk gate above sees one
# key while json.loads consumers resolve last-wins. Each escaped duplicate
# must be rejected by the JSON layer instead of passing the pin check.
esc_dup_tag="$tmp/lock-esc-dup-tag.json"
awk '
  /"klaw-spec"[[:space:]]*:[[:space:]]*\{/ { inblock = 1 }
  inblock && /^[[:space:]]*"tag"[[:space:]]*:[[:space:]]*"v0\.1\.2",?[[:space:]]*$/ && !done {
    print
    print "      \"\\u0074ag\": \"v0.1.1\","
    done = 1
    inblock = 0
    next
  }
  { print }
' "$lock" > "$esc_dup_tag"
cmp -s "$lock" "$esc_dup_tag" && fail 'INV-10 esc_dup_tag fixture was not mutated'
if esc_dup_tag_out=$(check_lock_pins "$esc_dup_tag" 2>&1); then
  fail 'INV-10 negative: unicode-escaped duplicate tag key satisfied the pin check'
fi
printf '%s\n' "$esc_dup_tag_out" | grep -Fq 'duplicate JSON object key(s): repos.klaw-spec.tag' || fail "INV-10 esc_dup_tag failed for the wrong reason: $esc_dup_tag_out"

esc_dup_rev="$tmp/lock-esc-dup-rev.json"
awk '
  /"klaw-spec"[[:space:]]*:[[:space:]]*\{/ { inblock = 1 }
  inblock && /^[[:space:]]*"rev"[[:space:]]*:[[:space:]]*"[^"]*",?[[:space:]]*$/ && !done {
    print
    print "      \"\\u0072ev\": \"0000000000000000000000000000000000000000\","
    done = 1
    inblock = 0
    next
  }
  { print }
' "$lock" > "$esc_dup_rev"
cmp -s "$lock" "$esc_dup_rev" && fail 'INV-10 esc_dup_rev fixture was not mutated'
if esc_dup_rev_out=$(check_lock_pins "$esc_dup_rev" 2>&1); then
  fail 'INV-10 negative: unicode-escaped duplicate rev key satisfied the pin check'
fi
printf '%s\n' "$esc_dup_rev_out" | grep -Fq 'duplicate JSON object key(s): repos.klaw-spec.rev' || fail "INV-10 esc_dup_rev failed for the wrong reason: $esc_dup_rev_out"

esc_dup_block="$tmp/lock-esc-dup-block.json"
awk '
  /"klaw-spec"[[:space:]]*:[[:space:]]*\{/ { inblock = 1 }
  inblock && /^[[:space:]]*\},?[[:space:]]*$/ && !done {
    print
    print "    \"\\u006blaw-spec\": {"
    print "      \"url\": \"https://github.com/klaw-lean4/klaw-spec.git\","
    print "      \"tag\": \"v0.1.1\","
    print "      \"rev\": \"a7d80a264507d6d41f9cc3a501ed2f58f3a134d3\","
    print "      \"bins\": ["
    print "        \"klaw-gov\""
    print "      ]"
    print "    },"
    done = 1
    inblock = 0
    next
  }
  { print }
' "$lock" > "$esc_dup_block"
cmp -s "$lock" "$esc_dup_block" && fail 'INV-10 esc_dup_block fixture was not mutated'
if esc_dup_block_out=$(check_lock_pins "$esc_dup_block" 2>&1); then
  fail 'INV-10 negative: unicode-escaped duplicate klaw-spec block satisfied the pin check'
fi
printf '%s\n' "$esc_dup_block_out" | grep -Fq 'duplicate JSON object key(s): repos.klaw-spec' || fail "INV-10 esc_dup_block failed for the wrong reason: $esc_dup_block_out"

# INV-10 negative controls for awk/JSON pin-value disagreement (validNB-1):
# the line-based awk gate reads the raw text while json.loads decodes string
# escapes, so "\u0076..." in the tag value or "\u0062..." in the rev value
# reaches check_lock_json as two different strings (no duplicate keys). Each
# mismatch must be rejected by the decoded-vs-awk cross-check, not slip past
# on the strength of one layer alone.
esc_val_tag="$tmp/lock-esc-val-tag.json"
awk '
  /"klaw-spec"[[:space:]]*:[[:space:]]*\{/ { inblock = 1 }
  inblock && /^[[:space:]]*"tag"[[:space:]]*:[[:space:]]*"v0\.1\.2",?[[:space:]]*$/ && !done {
    print "      \"tag\": \"\\u00760.1.2\","
    done = 1
    inblock = 0
    next
  }
  { print }
' "$lock" > "$esc_val_tag"
cmp -s "$lock" "$esc_val_tag" && fail 'INV-10 esc_val_tag fixture was not mutated'
if esc_val_tag_out=$(check_lock_pins "$esc_val_tag" 2>&1); then
  fail 'INV-10 negative: awk/JSON tag value mismatch satisfied the pin check'
fi
printf '%s\n' "$esc_val_tag_out" | grep -Fq "klaw-spec tag JSON value 'v0.1.2' != awk-extracted" || fail "INV-10 esc_val_tag failed for the wrong reason: $esc_val_tag_out"

esc_val_rev="$tmp/lock-esc-val-rev.json"
awk '
  /"klaw-spec"[[:space:]]*:[[:space:]]*\{/ { inblock = 1 }
  inblock && /^[[:space:]]*"rev"[[:space:]]*:[[:space:]]*"[^"]*",?[[:space:]]*$/ && !done {
    print "      \"rev\": \"\\u006282ff1edfcaba23eefd9629c0c438e42a83b6963\","
    done = 1
    inblock = 0
    next
  }
  { print }
' "$lock" > "$esc_val_rev"
cmp -s "$lock" "$esc_val_rev" && fail 'INV-10 esc_val_rev fixture was not mutated'
if esc_val_rev_out=$(check_lock_pins "$esc_val_rev" 2>&1); then
  fail 'INV-10 negative: awk/JSON rev value mismatch satisfied the pin check'
fi
printf '%s\n' "$esc_val_rev_out" | grep -Fq "klaw-spec rev JSON value 'b82ff1edfcaba23eefd9629c0c438e42a83b6963' != awk-extracted" || fail "INV-10 esc_val_rev failed for the wrong reason: $esc_val_rev_out"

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

# Negative control (INV-10): without python3 on PATH the JSON layer must fail
# closed at the presence guard with its distinct diagnostic instead of
# silently skipping the cross-check (validNB-1). Re-run this script with a
# PATH that symlinks every tool it needs except python3; a child-only
# argument stops the child from recursing into this control.
if [ "${1:-}" != "--python3-absent-negative-control-child" ]; then
  nopy_bin="$tmp/no-python3-bin"
  mkdir -p "$nopy_bin"
  for tool in bash dirname mktemp rm awk grep sed cmp mkdir chmod cat; do
    tool_path=$(command -v "$tool") || fail "python3-absent negative control could not locate $tool"
    ln -sf "$tool_path" "$nopy_bin/$tool"
  done
  if nopy_out=$(PATH="$nopy_bin" bash "$root/tests/test_pr_governance_workflow.sh" --python3-absent-negative-control-child 2>&1); then
    fail 'python3-absent negative control unexpectedly passed the pin check'
  fi
  printf '%s\n' "$nopy_out" | grep -Fq 'python3 is required to parse repos.lock.json' || fail "python3-absent negative control missing guard diagnostic: $nopy_out"
fi

echo 'PR governance workflow and installer INV-10 tests OK (metadata split, no job-level skip, unconditional forced install, mktemp and python3-absent fail-closed negative controls)'

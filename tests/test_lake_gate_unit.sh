#!/usr/bin/env bash
# scripts/lake_gate.sh 의 인자 파싱·샤드 경로 대조·replay 모듈 전달을 확인한다.
#
#   tests/test_lake_gate_unit.sh
#
# 이 시험은 `lake` 를 가짜로 만들어(HOME/.elan/bin 만 이 시험 전용 디렉터리로 바꾼다) 게이트가 넘긴 인자와
# 종료 코드만 본다. Lean 툴체인·Rust 빌드가 없어도 돌릴 수 있어, 실제 프로젝트로 돌리는 변이 시험
# (tests/test_check_gate.sh, check.sh 6d단계)과 역할이 다르다. 여기서는 게이트의 셸 로직만 본다.
set -uo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
gate=$root/scripts/lake_gate.sh
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
fail=0

# 고치기 전 게이트를 함께 돌려, 시험하는 결함이 실제로 있던 것인지 보인다.
# 작업 트리가 HEAD 와 다를 때만(고치는 중) 비교하고, 이미 머지된 상태에서는 건너뛴다.
# 다른 게이트와 견주려면 `OLD_GATE=<경로> bash tests/test_lake_gate_unit.sh` 로 준다.
old_gate=${OLD_GATE:-}
if [ -z "$old_gate" ]; then
  old_gate=$tmp/old_lake_gate.sh
  if git -C "$root" show HEAD:scripts/lake_gate.sh > "$old_gate" 2>/dev/null && ! cmp -s "$old_gate" "$gate"; then
    :
  else
    old_gate=
  fi
  [ -n "$old_gate" ] || echo "note: 고치기 전 게이트 비교는 건너뜁니다 (HEAD 와 scripts/lake_gate.sh 가 같음)"
fi

# 가짜 툴체인. 게이트는 `export PATH="$HOME/.elan/bin:$PATH"` 로 elan 을 먼저 보므로,
# HOME 을 바꾸면 진짜 lake 대신 이 파일이 잡힌다.
mkdir -p "$tmp/home/.elan/bin"
cat > "$tmp/home/.elan/bin/lake" <<'FAKE'
#!/usr/bin/env bash
# 시험용 가짜 lake. 넘어온 인자를 .invocations 에 남기고, 프로젝트 파일에 적힌 표식대로 로그·종료 코드를 낸다.
set -uo pipefail
{ printf 'lake'; printf ' %s' "$@"; echo; } >> .invocations
cmd=${1:-}; shift || true
if [ "$cmd" = build ]; then
  echo "✔ [1/1] Built Mini"
  # MUT_log_override 가 있으면 그 파일을 빌드 로그로 그대로 낸다(경로 표기·가림 시험용)
  if [ -f MUT_log_override ]; then cat MUT_log_override; exit 0; fi
  while IFS= read -r f; do
    grep -q 'MUT_build_error' "$f" && { echo "error: ${f#./}:1:0: mutant"; exit 1; }
  done < <(find . -name '*.lean')
  # 진짜 `#audit_axioms` 처럼 `<경로>:<줄>:<열>: axiom audit ok: N declarations` 를 남긴다.
  while IFS= read -r f; do
    grep -q '#audit_axioms' "$f" && echo "${f#./}:1:0: axiom audit ok: 3 declarations"
  done < <(find . -name '*.lean' | LC_ALL=C sort)
  echo "Build completed successfully."
  exit 0
fi
if [ "$cmd" = env ] && [ "${1:-}" = leanchecker ]; then
  shift
  fresh=0; mods=()
  for a in "$@"; do
    case $a in
      --fresh) fresh=1 ;;
      -*) : ;;
      *) mods+=("$a") ;;
    esac
  done
  # 툴체인 LeanChecker.lean 과 같은 제약: `--fresh` 는 모듈 하나만 받는다.
  if [ "$fresh" = 1 ] && [ "${#mods[@]}" -ne 1 ]; then
    echo "leanchecker: --fresh flag is only valid when specifying a single module" >&2
    exit 1
  fi
  rc=0
  for m in "${mods[@]}"; do
    rel=${m//.//}.lean
    if [ ! -f "$rel" ]; then
      echo "object file for $m does not exist" >&2; rc=1; continue
    fi
    grep -q 'MUT_skip_kernel' "$rel" && { echo "leanchecker found a problem in $m" >&2; rc=1; }
  done
  exit "$rc"
fi
echo "fake lake: unsupported command: $cmd" >&2
exit 1
FAKE
chmod +x "$tmp/home/.elan/bin/lake"

# $1=이름 $2=게이트 경로 $3=기대 종료 코드 $4=프로젝트 디렉터리 $5..=게이트 인자. CASE_FRESH=1 이면 LAKE_GATE_FRESH=1
expect() {
  local name=$1 g=$2 want=$3 d=$4; shift 4
  local out="$tmp/$name.out" log="$tmp/$name.log" got
  : > "$d/.invocations"
  if [ "${CASE_FRESH:-0}" = 1 ]; then
    HOME="$tmp/home" LAKE_GATE_FRESH=1 bash "$g" "$d" "$log" "$@" > "$out" 2>&1
    got=$?
  else
    HOME="$tmp/home" bash "$g" "$d" "$log" "$@" > "$out" 2>&1
    got=$?
  fi
  if [ "$got" -eq "$want" ]; then
    echo "ok   $name (exit $got) $(grep -m1 -oE 'FAIL\([^)]*\): .*|알 수 없는 인자: .*|사용법: .*' "$out" | head -1)"
    return 0
  fi
  echo "FAIL $name: 기대 $want, 실제 $got"; sed 's/^/     /' "$out"; fail=1
  return 1
}

# 같은 사례를 고친 게이트(new)와 고치기 전 게이트(old)에 돌려, 고치기 전에는 침묵 통과했음을 함께 남긴다.
both() {
  local name=$1 proj=$2 want_new=$3 want_old=$4; shift 4
  expect "$name" "$gate" "$want_new" "$proj" "$@" || fail=1
  [ -n "${old_gate:-}" ] || return 0
  expect "old:$name" "$old_gate" "$want_old" "$proj" "$@" || fail=1
}

new_proj() {
  local d="$tmp/$1"; mkdir -p "$d"; echo "$d"
}

# ── 1. 하위 버킷 샤드 감사 (#655-1)
p=$(new_proj nested_missing)
mkdir -p "$p/Shards/b00"
printf 'import KLawC.Core\n#audit_axioms\n' > "$p/Shards/Top.lean"
printf 'import KLawC.Core\n' > "$p/Shards/b00/S0.lean"
both nested_shard_missing "$p" 1 0 Shards

p=$(new_proj nested_ok)
mkdir -p "$p/Shards/b00"
printf 'import KLawC.Core\n#audit_axioms\n' > "$p/Shards/Top.lean"
printf 'import KLawC.Core\n#audit_axioms\n' > "$p/Shards/b00/S0.lean"
both nested_shard_ok "$p" 0 0 Shards

# 버킷이 다른 동명 샤드(b00/S0.lean 은 감사 없음, b01/S0.lean 은 있음)가 서로를 가리면 안 된다 (#544)
p=$(new_proj nested_same_name)
mkdir -p "$p/Shards/b00" "$p/Shards/b01"
printf 'import KLawC.Core\n#audit_axioms\n' > "$p/Shards/Top.lean"
printf 'import KLawC.Core\n' > "$p/Shards/b00/S0.lean"
printf 'import KLawC.Core\n#audit_axioms\n' > "$p/Shards/b01/S0.lean"
both nested_shard_same_name "$p" 1 0 Shards

# 샤드 디렉터리를 `./Shards/` 처럼 줘도 로그의 상대 경로와 맞아야 한다
p=$(new_proj shard_dot_slash)
mkdir -p "$p/Shards"
printf 'import KLawC.Core\n#audit_axioms\n' > "$p/Shards/S0.lean"
both shard_dot_slash "$p" 0 0 ./Shards/

# 샤드 디렉터리가 없으면 여전히 실패해야 한다
p=$(new_proj shards_missing_dir)
printf 'import KLawC.Core\n#audit_axioms\n' > "$p/Top.lean"
both shard_dir_absent "$p" 1 1 ShardsNope

# Windows 로그처럼 역슬래시 경로로 찍혀도 같은 샤드로 본다
p=$(new_proj shard_windows_path)
mkdir -p "$p/Shards"
printf 'import KLawC.Core\n#audit_axioms\n' > "$p/Shards/S0.lean"
printf 'Build completed successfully.\ninfo: Shards\\S0.lean:1:0: axiom audit ok: 3 declarations\n' > "$p/MUT_log_override"
both shard_windows_path "$p" 0 0 Shards

# 다른 디렉터리의 동명 파일(Checks/S0.lean)의 감사 ok 가 Shards/S0.lean 의 감사를 대신하면 안 된다
p=$(new_proj shard_other_dir_spoof)
mkdir -p "$p/Shards" "$p/Checks"
printf 'import KLawC.Core\n' > "$p/Shards/S0.lean"
printf 'import KLawC.Core\n#audit_axioms\n' > "$p/Checks/S0.lean"
printf 'Build completed successfully.\ninfo: KLawC/Checks/S0.lean:1:0: axiom audit ok: 3 declarations\n' > "$p/MUT_log_override"
both shard_other_dir_spoof "$p" 1 1 Shards

# ── 2. --replay 인자 파싱 (#655-2)
mk_replay_proj() {
  local d; d=$(new_proj "$1")
  mkdir -p "$d/Mini"
  printf 'import Mini.Used\n#audit_axioms\n' > "$d/Mini.lean"
  if [ "${2:-}" = skip ]; then
    printf 'import Lean\n-- MUT_skip_kernel\n#audit_axioms\n' > "$d/Mini/Used.lean"
  else
    printf 'import Lean\n#audit_axioms\n' > "$d/Mini/Used.lean"
  fi
  echo "$d"
}
p=$(mk_replay_proj replay_eq skip)
both replay_eq_catches "$p" 1 0 "" --replay=Mini
both replay_space_catches "$p" 1 1 "" --replay Mini
p=$(mk_replay_proj replay_clean)
both replay_eq_clean "$p" 0 0 "" --replay=Mini

p=$(mk_replay_proj replay_bad_flag)
both unknown_flag_rejected "$p" 2 0 "" --bogus --replay Mini
both extra_positional_rejected "$p" 2 0 "" 9999
both replay_without_module_rejected "$p" 2 1 "" --replay
both replay_empty_arg_rejected "$p" 2 1 "" --replay ""
both replay_flag_as_value_rejected "$p" 2 1 "" --replay --bogus
both replay_eq_empty_rejected "$p" 2 0 "" --replay=
both replay_twice_rejected "$p" 2 0 "" --replay Mini --replay Mini
# 인자가 모자라면(디렉터리만) 조용히 넘어가지 않고 사용법을 찍고 2 로 끝난다
for few in 0 1; do
  got=$(HOME="$tmp/home" bash "$gate" $( [ "$few" -eq 1 ] && echo "$p" ) > "$tmp/fewargs.out" 2>&1; echo $?)
  if [ "$got" -eq 2 ] && grep -q '사용법:' "$tmp/fewargs.out"; then
    echo "ok   too_few_args_$few (exit 2) 사용법"
  else
    echo "FAIL too_few_args_$few: 기대 2, 실제 $got"; cat "$tmp/fewargs.out"; fail=1
  fi
done

# ── 3. LAKE_GATE_FRESH=1 에서 루트가 import 하지 않는 모듈 (#655-3)
mk_fresh_proj() {
  local d; d=$(new_proj "$1")
  mkdir -p "$d/Mini"
  printf 'import Mini.Used\n#audit_axioms\n' > "$d/Mini.lean"
  printf 'import Lean\n#audit_axioms\n' > "$d/Mini/Used.lean"
  if [ "${2:-}" = skip ]; then
    printf 'import Lean\n-- MUT_skip_kernel\n#audit_axioms\n' > "$d/Mini/Unimported.lean"
  else
    printf 'import Lean\n#audit_axioms\n' > "$d/Mini/Unimported.lean"
  fi
  echo "$d"
}
p=$(mk_fresh_proj fresh_unimported skip)
CASE_FRESH=1 expect fresh_catches_unimported "$gate" 1 "$p" "" --replay Mini
# 미임포트 모듈이 실제로 leanchecker 목록에 들어갔는지 인자 기록으로 확인한다(고친 게이트 실행 직후에 본다)
if grep -q 'leanchecker Mini Mini.Unimported Mini.Used' "$p/.invocations"; then
  echo "ok   fresh_passes_unimported_module (leanchecker 모듈 목록에 Mini.Unimported 포함)"
else
  echo "FAIL fresh_passes_unimported_module: leanchecker 인자 기록에 Mini.Unimported 없음"; cat "$p/.invocations"; fail=1
fi
[ -n "$old_gate" ] && { CASE_FRESH=1 expect old:fresh_catches_unimported "$old_gate" 0 "$p" "" --replay Mini || fail=1; }
p=$(mk_fresh_proj fresh_clean)
# --fresh 가 모듈 하나만 받았는지도 이 사례로 확인된다(여러 개면 가짜 leanchecker 가 실패한다)
CASE_FRESH=1 both fresh_clean "$p" 0 0 "" --replay Mini
unset CASE_FRESH

if [ "$fail" -ne 0 ]; then echo "LAKE GATE UNIT FAILED"; exit 1; fi
echo "lake gate unit ok"

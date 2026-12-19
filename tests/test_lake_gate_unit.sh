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
tmp=$(mktemp -d) || { echo "FAIL mktemp 실패"; exit 1; }
[ -n "$tmp" ] && [ -d "$tmp" ] || { echo "FAIL mktemp 가 빈 경로를 냄"; exit 1; }
trap 'rm -rf "$tmp"' EXIT
fail=0

# 고치기 전 게이트를 함께 돌려, 시험하는 결함이 실제로 있던 것인지 보인다.
# 작업 트리가 HEAD 와 다를 때만(고치는 중) 비교하고, 이미 머지된 상태에서는 건너뛴다.
# 다른 게이트와 견주려면 `OLD_GATE=<경로> bash tests/test_lake_gate_unit.sh` 로 준다.
# 비교를 건너뛰는 이유를 구분한다 (#776): HEAD 와 같아서 건너뛰는 것과, 읽지 못해 건너뛰는 것은 다르다.
# git 체크아웃인데 HEAD 파일을 못 읽거나 OLD_GATE 를 줬는데 없으면 침묵 성공으로 끝내지 않는다.
old_gate=${OLD_GATE:-}
if [ -n "$old_gate" ]; then
  [ -r "$old_gate" ] || { echo "FAIL OLD_GATE 를 읽을 수 없음: $old_gate"; exit 1; }
else
  old_gate=$tmp/old_lake_gate.sh
  if git -C "$root" rev-parse --git-dir > /dev/null 2>&1; then
    if ! git -C "$root" show HEAD:scripts/lake_gate.sh > "$old_gate" 2>/dev/null; then
      echo "FAIL HEAD:scripts/lake_gate.sh 를 읽을 수 없어 고치기 전 비교를 할 수 없음 (얕은 체크아웃?)"
      exit 1
    fi
    if cmp -s "$old_gate" "$gate"; then
      old_gate=
      echo "note: 고치기 전 게이트 비교는 건너뜁니다 (HEAD 와 scripts/lake_gate.sh 가 같음)"
    fi
  else
    old_gate=
    echo "note: 고치기 전 게이트 비교는 건너뜁니다 (git 체크아웃이 아님)"
  fi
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
  # 주석·문자열 속 언급(`-- #audit_axioms`)은 감사 명령이 아니므로 ok 를 찍지 않는다 (#776).
  while IFS= read -r f; do
    grep -Eq '^[[:space:]]*#audit_axioms[[:space:]]*$' "$f" && echo "${f#./}:1:0: axiom audit ok: 3 declarations"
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
      # 모르는 플래그는 진짜 툴체인처럼 거부한다 (#776: 예전에는 전부 건너뛰어
      # 게이트가 잘못된 플래그를 넘겨도 시험이 통과했다)
      -*) echo "leanchecker: unknown flag: $a" >&2; exit 2 ;;
      *) mods+=("$a") ;;
    esac
  done
  # 툴체인 LeanChecker.lean 과 같은 제약: `--fresh` 는 모듈 하나만 받는다.
  if [ "$fresh" = 1 ] && [ "${#mods[@]}" -ne 1 ]; then
    echo "leanchecker: --fresh flag is only valid when specifying a single module" >&2
    exit 1
  fi
  # 프로젝트에 MUT_fresh_only_fail 표식이 있으면 `--fresh` 실행만 실패한다 (#873).
  # 비-fresh `leanchecker <모듈들>` 는 통과하므로, 게이트가 `--fresh` 종료 코드를 버리면
  # 이 변이가 침묵 통과한다.
  if [ "$fresh" = 1 ] && [ -f MUT_fresh_only_fail ]; then
    echo "leanchecker --fresh mutant failure in ${1:-}" >&2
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
# 실패를 기대하는 사례는 CASE_REASON 에 사유 부분 문자열을 적는다: 종료 코드만 맞고 엉뚱한 이유로
# 실패한 경우를 통과로 세지 않기 위해서다 (#776). CASE_REASON 은 both/expect 호출 전에 사례마다 정한다.
CASE_REASON=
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
  if [ "$got" -ne "$want" ]; then
    echo "FAIL $name: 기대 $want, 실제 $got"; sed 's/^/     /' "$out"; fail=1
    return 1
  fi
  if [ "$want" -ne 0 ] && [ -n "$CASE_REASON" ] && ! grep -qF "$CASE_REASON" "$out"; then
    echo "FAIL $name: 종료 코드는 $want 이나 사유에 '$CASE_REASON' 없음"; sed 's/^/     /' "$out"; fail=1
    return 1
  fi
  echo "ok   $name (exit $got) $(grep -m1 -oE 'FAIL\([^)]*\): .*|알 수 없는 인자: .*|사용법: .*' "$out" | head -1)"
  return 0
}

# 같은 사례를 고친 게이트(new)와 고치기 전 게이트(old)에 돌려, 고치기 전에는 침묵 통과했음을 함께 남긴다.
# want_old 는 머지된 HEAD 게이트의 동작이다 (#776: #655 시절 값으로 남아 있어 게이트를 고칠 때마다
# 옛 사례가 거짓으로 실패했다). 게이트 동작을 의도적으로 바꾸는 PR 은 want_new 만 바꾸고,
# 머지 뒤에는 want_old 를 새 동작으로 맞춘다.
both() {
  local name=$1 proj=$2 want_new=$3 want_old=$4; shift 4
  expect "$name" "$gate" "$want_new" "$proj" "$@" || fail=1
  [ -n "${old_gate:-}" ] || return 0
  # 사유 대조는 새 게이트에만 한다. 옛 게이트는 대조군이라 종료 코드만 본다.
  local saved_reason=$CASE_REASON
  CASE_REASON=
  expect "old:$name" "$old_gate" "$want_old" "$proj" "$@" || fail=1
  CASE_REASON=$saved_reason
}

new_proj() {
  local d="$tmp/$1"; mkdir -p "$d"; echo "$d"
}

# ── 1. 하위 버킷 샤드 감사 (#655-1)
p=$(new_proj nested_missing)
mkdir -p "$p/Shards/b00"
printf 'import KLawC.Core\n#audit_axioms\n' > "$p/Shards/Top.lean"
printf 'import KLawC.Core\n' > "$p/Shards/b00/S0.lean"
CASE_REASON='감사 ok 없음'
both nested_shard_missing "$p" 1 1 Shards

p=$(new_proj nested_ok)
mkdir -p "$p/Shards/b00"
printf 'import KLawC.Core\n#audit_axioms\n' > "$p/Shards/Top.lean"
printf 'import KLawC.Core\n#audit_axioms\n' > "$p/Shards/b00/S0.lean"
CASE_REASON=
both nested_shard_ok "$p" 0 0 Shards

# 버킷이 다른 동명 샤드(b00/S0.lean 은 감사 없음, b01/S0.lean 은 있음)가 서로를 가리면 안 된다 (#544)
p=$(new_proj nested_same_name)
mkdir -p "$p/Shards/b00" "$p/Shards/b01"
printf 'import KLawC.Core\n#audit_axioms\n' > "$p/Shards/Top.lean"
printf 'import KLawC.Core\n' > "$p/Shards/b00/S0.lean"
printf 'import KLawC.Core\n#audit_axioms\n' > "$p/Shards/b01/S0.lean"
CASE_REASON='감사 ok 없음'
both nested_shard_same_name "$p" 1 1 Shards

# 샤드 디렉터리를 `./Shards/` 처럼 줘도 로그의 상대 경로와 맞아야 한다
p=$(new_proj shard_dot_slash)
mkdir -p "$p/Shards"
printf 'import KLawC.Core\n#audit_axioms\n' > "$p/Shards/S0.lean"
CASE_REASON=
both shard_dot_slash "$p" 0 0 ./Shards/

# 샤드 디렉터리가 없으면 여전히 실패해야 한다
p=$(new_proj shards_missing_dir)
printf 'import KLawC.Core\n#audit_axioms\n' > "$p/Top.lean"
CASE_REASON='샤드 파일이 없음'
both shard_dir_absent "$p" 1 1 ShardsNope

# Windows 로그처럼 역슬래시 경로로 찍혀도 같은 샤드로 본다
p=$(new_proj shard_windows_path)
mkdir -p "$p/Shards"
printf 'import KLawC.Core\n#audit_axioms\n' > "$p/Shards/S0.lean"
printf 'Build completed successfully.\ninfo: Shards\\S0.lean:1:0: axiom audit ok: 3 declarations\n' > "$p/MUT_log_override"
CASE_REASON=
both shard_windows_path "$p" 0 0 Shards

# 다른 디렉터리의 동명 파일(Checks/S0.lean)의 감사 ok 가 Shards/S0.lean 의 감사를 대신하면 안 된다
p=$(new_proj shard_other_dir_spoof)
mkdir -p "$p/Shards" "$p/Checks"
printf 'import KLawC.Core\n' > "$p/Shards/S0.lean"
printf 'import KLawC.Core\n#audit_axioms\n' > "$p/Checks/S0.lean"
printf 'Build completed successfully.\ninfo: KLawC/Checks/S0.lean:1:0: axiom audit ok: 3 declarations\n' > "$p/MUT_log_override"
CASE_REASON='감사 ok 없음'
both shard_other_dir_spoof "$p" 1 1 Shards

# 샤드에 주석 속 `#audit_axioms` 언급만 있으면 감사 명령이 없는 것이므로 실패해야 한다 (#776).
# 가짜 lake 가 언급만으로 감사 ok 를 찍으면 이 사례가 침묵 통과한다.
p=$(new_proj shard_audit_comment_only)
mkdir -p "$p/Shards"
printf 'import KLawC.Core\n-- #audit_axioms\n' > "$p/Shards/S0.lean"
printf 'import KLawC.Core\n#audit_axioms\n' > "$p/Top.lean"
CASE_REASON='감사 ok 없음'
both shard_audit_comment_only "$p" 1 1 Shards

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
CASE_REASON='leanchecker 모듈'
both replay_eq_catches "$p" 1 1 "" --replay=Mini
CASE_REASON='leanchecker 모듈'
both replay_space_catches "$p" 1 1 "" --replay Mini
p=$(mk_replay_proj replay_clean)
CASE_REASON=
both replay_eq_clean "$p" 0 0 "" --replay=Mini

p=$(mk_replay_proj replay_bad_flag)
CASE_REASON='알 수 없는 인자'
both unknown_flag_rejected "$p" 2 2 "" --bogus --replay Mini
CASE_REASON='위치 인자가 너무 많음'
both extra_positional_rejected "$p" 2 2 "" 9999
CASE_REASON='루트 모듈 이름이 없음'
both replay_without_module_rejected "$p" 2 2 "" --replay
CASE_REASON='루트 모듈 이름이 없음'
both replay_empty_arg_rejected "$p" 2 2 "" --replay ""
CASE_REASON='루트 모듈 이름이 없음'
both replay_flag_as_value_rejected "$p" 2 2 "" --replay --bogus
CASE_REASON='루트 모듈 이름이 없음'
both replay_eq_empty_rejected "$p" 2 2 "" --replay=
CASE_REASON='두 번 주어짐'
both replay_twice_rejected "$p" 2 2 "" --replay Mini --replay Mini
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
CASE_REASON='leanchecker 모듈'
CASE_FRESH=1 expect fresh_catches_unimported "$gate" 1 "$p" "" --replay Mini
# 미임포트 모듈이 실제로 leanchecker 목록에 들어갔는지 인자 기록으로 확인한다(고친 게이트 실행 직후에 본다)
if grep -q 'leanchecker Mini Mini.Unimported Mini.Used' "$p/.invocations"; then
  echo "ok   fresh_passes_unimported_module (leanchecker 모듈 목록에 Mini.Unimported 포함)"
else
  echo "FAIL fresh_passes_unimported_module: leanchecker 인자 기록에 Mini.Unimported 없음"; cat "$p/.invocations"; fail=1
fi
# --fresh 실행 자체가 있었는지도 인자 기록으로 단언한다 (#776: 예전에는 게이트에서
# --fresh 실행을 통째로 빼도 이 시험이 통과했다)
if grep -qx 'lake env leanchecker --fresh Mini' "$p/.invocations"; then
  echo "ok   fresh_invokes_fresh_flag (leanchecker --fresh Mini 호출 기록 있음)"
else
  echo "FAIL fresh_invokes_fresh_flag: leanchecker --fresh Mini 호출 기록 없음"; cat "$p/.invocations"; fail=1
fi
CASE_REASON=
[ -n "$old_gate" ] && { CASE_FRESH=1 expect old:fresh_catches_unimported "$old_gate" 1 "$p" "" --replay Mini || fail=1; }
p=$(mk_fresh_proj fresh_clean)
# --fresh 가 모듈 하나만 받았는지도 이 사례로 확인된다(여러 개면 가짜 leanchecker 가 실패한다)
CASE_FRESH=1 expect fresh_clean "$gate" 0 "$p" "" --replay Mini || fail=1
if grep -qx 'lake env leanchecker --fresh Mini' "$p/.invocations"; then
  echo "ok   fresh_clean_invokes_fresh_flag (leanchecker --fresh Mini 호출 기록 있음)"
else
  echo "FAIL fresh_clean_invokes_fresh_flag: leanchecker --fresh Mini 호출 기록 없음"; cat "$p/.invocations"; fail=1
fi
[ -n "$old_gate" ] && { CASE_FRESH=1 expect old:fresh_clean "$old_gate" 0 "$p" "" --replay Mini || fail=1; }

# `--fresh` 실행만 실패하는 사례에서 그 종료 코드가 게이트 실패로 전파되는지 본다 (#873).
# 같은 프로젝트의 비-fresh 실행은 통과하므로(아래 기본 모드 사례), 게이트가 `--fresh` 종료 코드를
# 버리면 이 사례가 침묵 통과한다.
p=$(mk_fresh_proj fresh_only_fail)
: > "$p/MUT_fresh_only_fail"
CASE_REASON='leanchecker --fresh Mini 종료 코드 1'
CASE_FRESH=1 expect fresh_only_fail "$gate" 1 "$p" "" --replay Mini
unset CASE_FRESH
if [ -n "$old_gate" ]; then
  # 고치기 전 게이트도 --fresh 종료 코드를 전파했으므로 같은 실패를 기대한다(대조군).
  CASE_REASON=
  CASE_FRESH=1 expect old:fresh_only_fail "$old_gate" 1 "$p" "" --replay Mini || fail=1
  unset CASE_FRESH
fi
CASE_REASON=
# 반대 방향 단언: 기본 모드(LAKE_GATE_FRESH 미설정)에서는 통과하고 `--fresh` 를 호출하지 않는다 (#873).
expect default_mode_skips_fresh "$gate" 0 "$p" "" --replay Mini || fail=1
if grep -q -- '--fresh' "$p/.invocations"; then
  echo "FAIL default_mode_skips_fresh: 기본 모드에서 --fresh 가 호출됨"; cat "$p/.invocations"; fail=1
else
  echo "ok   default_mode_skips_fresh (기본 모드에서 --fresh 미호출)"
fi

# ── 4. 열거 중 실패는 부분 목록으로 통과하지 않는다 (#912)
p=$(new_proj partial_shard_enum)
mkdir -p "$p/Shards/locked"
printf 'import KLawC.Core\n#audit_axioms\n' > "$p/Shards/Top.lean"
printf 'import KLawC.Core\n#audit_axioms\n' > "$p/Shards/locked/H.lean"
chmod 000 "$p/Shards/locked"
CASE_REASON='완전히 열거하지 못함'
both partial_shard_enum_fails "$p" 1 0 Shards
chmod 755 "$p/Shards/locked"

p=$(mk_replay_proj replay_partial_enum)
mkdir -p "$p/Mini/locked"
printf 'import Lean\n#audit_axioms\n' > "$p/Mini/locked/H.lean"
chmod 000 "$p/Mini/locked"
CASE_REASON='완전히 열거하지 못함'
both partial_replay_enum_fails "$p" 1 0 "" --replay Mini
chmod 755 "$p/Mini/locked"

if [ "$fail" -ne 0 ]; then echo "LAKE GATE UNIT FAILED"; exit 1; fi
echo "lake gate unit ok"

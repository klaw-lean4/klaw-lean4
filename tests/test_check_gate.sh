#!/usr/bin/env bash
# 변이 시험: scripts/lake_gate.sh 가 실제 결함을 FAIL 로 잡는지 확인한다.
#
#   tests/test_check_gate.sh <빌드된 커널 디렉터리(lean)> <빌드된 생성 프로젝트(…/lean)>
#
# 두 디렉터리는 이미 빌드된 상태여야 한다(check.sh 5·6단계 뒤). 원본은 건드리지 않고 사본(.lake 포함)에 결함을 넣는다.
# 각 변이마다 게이트가 0 이 아닌 값으로 끝나야 통과다. 변이 없는 사본은 0 으로 끝나야 한다.
set -uo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
gate="$root/scripts/lake_gate.sh"
# 인자는 정확히 둘이다 (#776: 여분 인자를 침묵 무시하면 잘못 준 경로로 시험이 도는 줄 모른다)
if [ "$#" -ne 2 ]; then
  echo "사용법: tests/test_check_gate.sh <빌드된 커널 디렉터리(lean)> <빌드된 생성 프로젝트(…/lean)>" >&2
  exit 2
fi
kernel=$1; gen=$2
for d in "$kernel" "$gen"; do
  [ -d "$d" ] || { echo "FAIL 입력 디렉터리가 없음: $d" >&2; exit 1; }
done
tmp=$(mktemp -d) || { echo "FAIL mktemp 실패" >&2; exit 1; }
[ -n "$tmp" ] && [ -d "$tmp" ] || { echo "FAIL mktemp 가 빈 경로를 냄" >&2; exit 1; }
trap 'rm -rf "$tmp"' EXIT
fail=0

# 사본의 소스 파일(.lake 제외) 내용 해시. 변이가 실제로 적용됐는지 대조하는 데 쓴다 (#776).
# sed 패턴이 어긋나 아무것도 바꾸지 않으면 해시가 같아, 게이트가 다른 이유로 실패해도
# 변이 사례가 통과로 기록되는 일을 막는다.
tree_hash() {
  (cd "$1" && find . -path ./.lake -prune -o -type f -print0 | LC_ALL=C sort -z \
    | xargs -0 sha256sum 2>/dev/null | sha256sum | cut -d' ' -f1)
}

# $1=이름 $2=원본 디렉터리 $3=기대(pass|fail) $4..=게이트 추가 인자, 변이는 stdin 의 셸 코드로(사본 디렉터리에서 실행)
# fail 사례는 호출 전에 CASE_REASON 에 기대 사유 문자열을 적어야 한다 (#873). 종료 코드와 `^FAIL(` 만 보면
# 엉뚱한 이유(예: import 오류)의 실패도 변이 검출로 세진다. 빌드 성공 뒤 판정 실패를 기대하는 사례는
# CASE_FORBID 에 그 실패에 함께 찍히면 안 되는 사유(예: `lake build 종료 코드`)를 적는다.
# 두 변수는 호출 하나마다 소비되어 초기화되므로, fail 사례마다 새로 정하지 않으면 시험이 실패한다.
CASE_REASON=
CASE_FORBID=
run() {
  local name=$1 src=$2 want=$3; shift 3
  local d="$tmp/$name" mut before after got reason=${CASE_REASON:-} forbid=${CASE_FORBID:-}
  CASE_REASON=
  CASE_FORBID=
  mut=$(cat)
  if ! cp -a "$src" "$d"; then
    echo "FAIL $name: 사본 복사 실패 ($src)"; fail=1; rm -rf "$d"; return
  fi
  before=$(tree_hash "$d")
  # 변이 스크립트는 한 줄이 실패해도 뒤 줄이 실행되지 않도록 `set -euo pipefail` 로 돌린다 (#873).
  # 예전 `bash -s` 는 여러 줄 변이의 앞 명령이 실패해도 마지막 줄이 성공하면 변이 검출로 세졌다.
  if ! (cd "$d" && bash -euo pipefail -s <<< "$mut"); then
    echo "FAIL $name: 변이 스크립트 실행 실패"; fail=1; rm -rf "$d"; return
  fi
  after=$(tree_hash "$d")
  # ':' 같은 무변이 대조군만 해시가 같아야 하고, 그 밖의 변이는 실제로 파일을 바꿔야 한다.
  if [ "$(printf '%s' "$mut" | tr -d '[:space:]')" = ":" ]; then
    if [ "$before" != "$after" ]; then
      echo "FAIL $name: 무변이 대조군인데 사본이 바뀜"; fail=1; rm -rf "$d"; return
    fi
  elif [ "$before" = "$after" ]; then
    echo "FAIL $name: 변이가 적용되지 않음 (패턴 어긋남?)"; fail=1; rm -rf "$d"; return
  fi
  if bash "$gate" "$d" "$d.log" "$@" > "$d.out" 2>&1; then got=pass; else got=fail; fi
  if [ "$got" != "$want" ]; then
    echo "FAIL $name: 기대 $want, 실제 $got"; cat "$d.out"; fail=1
  elif [ "$want" = fail ] && [ -z "$reason" ]; then
    echo "FAIL $name: fail 사례에 CASE_REASON 이 없음"; cat "$d.out"; fail=1
  elif [ "$want" = fail ]; then
    # `grep | grep -q` 는 `pipefail` 에서 왼쪽 grep 의 SIGPIPE 를 실패로 볼 수 있어 FAIL 줄을 변수에 받아 대조한다.
    fail_lines=$(grep '^FAIL(' "$d.out" || true)
    if [ -z "$fail_lines" ]; then
      # 게이트가 사유(FAIL(...)) 없이 죽은 경우를 변이 검출로 세지 않는다.
      echo "FAIL $name: 게이트가 FAIL 사유 없이 실패함"; cat "$d.out"; fail=1
    elif ! grep -qF -- "$reason" <<< "$fail_lines"; then
      echo "FAIL $name: 게이트가 기대 사유 '$reason' 없이 실패함"; cat "$d.out"; fail=1
    elif [ -n "$forbid" ] && grep -qF -- "$forbid" <<< "$fail_lines"; then
      echo "FAIL $name: 기대하지 않은 사유 '$forbid' 가 함께 찍힘"; cat "$d.out"; fail=1
    else
      echo "ok   $name ($got) $(grep -m1 -o 'FAIL([^)]*): .*' "$d.out" | sed 's/^FAIL([^)]*): //')"
    fi
  else
    echo "ok   $name ($got) $(grep -m1 -o 'FAIL([^)]*): .*' "$d.out" | sed 's/^FAIL([^)]*): //')"
  fi
  rm -rf "$d"
}

leaf=KLawC/Theories/GraphCheck.lean
[ -f "$kernel/$leaf" ] || { echo "FAIL 커널에 $leaf 가 없음" >&2; exit 1; }
shard=$(cd "$gen" && ls KLawC/Shards/*.lean 2>/dev/null | head -1)
if [ -z "$shard" ] || [ ! -f "$gen/$shard" ]; then
  echo "FAIL 생성 프로젝트에 KLawC/Shards/*.lean 샤드가 없음: $gen" >&2
  exit 1
fi

# 커널
run kernel_clean "$kernel" pass <<< ':'
CASE_REASON='sorry 사용'
run kernel_sorry "$kernel" fail <<< "printf '\ntheorem gate_mut_sorry : False := sorry\n' >> $leaf"
# Lean 4.35 백틱(`sorry`) 경고 검출 및 AuditCmd 의 '_' 접두 선언 사각지대 회귀 시험 (#491)
CASE_REASON='공리 감사 FAILED'
run kernel_underscore_axiom "$kernel" fail <<< "printf '\naxiom _gate_mut_ax : False\ntheorem _gate_mut_use : False := _gate_mut_ax\n' >> $leaf"
CASE_REASON='sorry 사용'
run kernel_underscore_sorry "$kernel" fail <<< "printf '\ntheorem _gate_mut_sorry : False := sorry\n' >> $leaf"
# 공리 감사 없이 sorry 만 남았을 때도 lake_gate.sh 의 백틱/따옴표 sorry 로그 패턴이 단독으로 차단하는지 검증
(
  d="$tmp/sorry_log_only"
  cp -a "$kernel" "$d" || { echo "FAIL sorry_log_only: 사본 복사 실패"; exit 1; }
  grep -q '^#audit_axioms' "$d/KLawC/Audit.lean" \
    || { echo "FAIL sorry_log_only: Audit.lean 에 #audit_axioms 줄이 없어 변이가 적용되지 않음"; exit 1; }
  sed -i '/^#audit_axioms/s/^/-- /' "$d/KLawC/Audit.lean"
  printf '\ntheorem _gate_only_sorry : False := sorry\n#eval IO.println "axiom audit ok: 1 declarations"\n' >> "$d/KLawC/Audit.lean"
  if bash "$gate" "$d" "$d.log" > "$d.out" 2>&1; then
    echo "FAIL sorry_log_only: 기대 fail, 실제 pass"; cat "$d.out"; exit 1
  elif ! grep -q "sorry 사용" "$d.out"; then
    echo "FAIL sorry_log_only: 'sorry 사용' 사유가 찍히지 않음"; cat "$d.out"; exit 1
  else
    echo "ok   sorry_log_only (fail) sorry 사용"
  fi
) || fail=1
CASE_REASON='lake build 종료 코드'
run kernel_type_error "$kernel" fail <<< "printf '\ntheorem gate_mut_type : (1 : Nat) = 2 := rfl\n' >> $leaf"
CASE_REASON='공리 감사 FAILED'
run kernel_new_axiom "$kernel" fail <<< "printf '\naxiom gate_mut_ax : False\ntheorem gate_mut_use : False := gate_mut_ax\n' >> $leaf"
# AuditCmd 안의 컴파일러 태그 이름 선언·툴체인 루트 이름 사칭·#audit_axioms 뒤 선언도 모두 차단되어야 함 (#607)
CASE_REASON='공리 감사 FAILED'
run kernel_auditcmd_compiler_tag_axiom "$kernel" fail <<< "printf '\naxiom _closed_evil : False\n' >> KLawC/AuditCmd.lean"
CASE_REASON='공리 감사 FAILED'
run kernel_after_audit_decl "$kernel" fail <<< "printf '\naxiom gate_after_audit : False\n' >> KLawC/Audit.lean"
# 사칭 모듈이 실제로 빌드되고 import 돼야 `#audit_axioms` 의 Std 접두 경로 검사가 잡는다 (#607).
# 현재 lakefile.toml 에는 roots 줄이 없으므로([[lean_lib]] name = "KLawC"), 사칭 모듈을 lean_lib 의
# roots 에 넣는다 (#873: 예전 sed 는 없는 줄을 찾아 lakefile 을 바꾸지 않았고, 변이가 import 오류로만
# 실패해도 `^FAIL(` 만 보는 시험이 통과로 셌다).
# 감사 실패는 Audit.lean 정교화 오류라 lake build 종료 코드 실패를 동반한다.
# 그래서 CASE_FORBID 는 두지 않고, import 오류와 구분되는 '공리 감사 FAILED' 사유로만 판정한다.
CASE_REASON='공리 감사 FAILED'
run kernel_spoofed_std_root "$kernel" fail <<'MUT'
mkdir -p Std
printf 'axiom std_spoof_evil : False\n' > Std/GateSpoofEvil.lean
# Lean 4.35 의 LEAN_PATH 탐색은 첫 번째 Std/ 디렉터리만 보므로, 로컬 Std.GateSpoofEvil 이
# 있으면 Std.Data.HashSet.Basic 등 툴체인 Std 모듈 조회가 깨져 감사 전에 import 오류로 끝난다.
# 툴체인 Std 오린을 심볼릭 링크로 연결해 사칭 모듈이 실제로 감사(#audit_axioms)에 도달하게 한다.
syslib="$(lake env lean --print-prefix)/lib/lean"
mkdir -p .lake/build/lib/lean/Std
for e in "$syslib"/Std/*; do ln -sf "$e" ".lake/build/lib/lean/Std/$(basename "$e")"; done
for e in "$syslib"/Std.olean*; do ln -sf "$e" ".lake/build/lib/lean/$(basename "$e")"; done
grep -Fqx '[[lean_lib]]' lakefile.toml
# roots 는 [[lean_lib]] 테이블 안에 있어야 한다. 파일 끝에 붙이면 뒤에 다른 테이블이
# 생겼을 때 그 테이블 소속이 되어 사칭 모듈이 빌드되지 않은 채 감사만 통과할 수 있다.
grep -Fqx 'name = "KLawC"' lakefile.toml
sed -i '/^name = "KLawC"$/a roots = ["KLawC", "Std.GateSpoofEvil"]' lakefile.toml
grep -Fqx 'roots = ["KLawC", "Std.GateSpoofEvil"]' lakefile.toml
sed -i '1i import Std.GateSpoofEvil' KLawC/Audit.lean
MUT
# 커널을 건너뛰고 거짓 정리를 넣음: 빌드와 공리 감사는 통과하고, --replay(--fresh 없는 leanchecker)만 잡는다 (#96)
run kernel_replay_clean "$kernel" pass "" --replay KLawC <<< ':'
CASE_REASON='leanchecker 모듈'
run kernel_skip_tc "$kernel" fail "" --replay KLawC <<'MUT'
cat >> KLawC/AuditCmd.lean <<'LEAN'

open Lean in
run_meta do
  let ty := mkApp3 (mkConst ``Eq [1]) (mkConst ``Nat) (mkNatLit 1) (mkNatLit 2)
  let val := mkApp2 (mkConst ``Eq.refl [1]) (mkConst ``Nat) (mkNatLit 1)
  withOptions (fun o => o.setBool (`debug ++ `skipKernelTC) true) <|
    addDecl (.thmDecl { name := `gate_mut_skip, levelParams := [], type := ty, value := val })
LEAN
MUT
# 같은 변이에 --replay 를 주지 않으면 게이트가 통과한다: replay 가 하는 일이 있다는 대조군
run kernel_skip_tc_no_replay "$kernel" pass <<'MUT'
cat >> KLawC/AuditCmd.lean <<'LEAN'

open Lean in
run_meta do
  let ty := mkApp3 (mkConst ``Eq [1]) (mkConst ``Nat) (mkNatLit 1) (mkNatLit 2)
  let val := mkApp2 (mkConst ``Eq.refl [1]) (mkConst ``Nat) (mkNatLit 1)
  withOptions (fun o => o.setBool (`debug ++ `skipKernelTC) true) <|
    addDecl (.thmDecl { name := `gate_mut_skip, levelParams := [], type := ty, value := val })
LEAN
MUT
# `--replay=<모듈>` 표기도 `--replay <모듈>` 과 같이 replay 를 걸어야 한다 (#655: 예전에는 침묵 무시했다)
CASE_REASON='leanchecker 모듈'
run kernel_skip_tc_replay_eq "$kernel" fail "" --replay=KLawC <<'MUT'
cat >> KLawC/AuditCmd.lean <<'LEAN'

open Lean in
run_meta do
  let ty := mkApp3 (mkConst ``Eq [1]) (mkConst ``Nat) (mkNatLit 1) (mkNatLit 2)
  let val := mkApp2 (mkConst ``Eq.refl [1]) (mkConst ``Nat) (mkNatLit 1)
  withOptions (fun o => o.setBool (`debug ++ `skipKernelTC) true) <|
    addDecl (.thmDecl { name := `gate_mut_skip, levelParams := [], type := ty, value := val })
LEAN
MUT

# 잘못된 인자는 빌드를 돌리기 전에 exit 2 로 거부해야 한다(예전에는 여분 인자를 침묵 무시했다, #655)
argerr() {
  local name=$1 want=$2; shift 2
  local d="$tmp/argerr-no-such-dir"
  bash "$gate" "$d" "$d.log" "$@" > "$d.out" 2>&1
  local rc=$?
  if [ "$rc" -ne 2 ]; then
    echo "FAIL $name: 기대 exit 2, 실제 exit $rc"; sed 's/^/     /' "$d.out"; fail=1
  elif ! grep -q "$want" "$d.out"; then
    echo "FAIL $name: 사유에 '$want' 없음"; sed 's/^/     /' "$d.out"; fail=1
  else
    echo "ok   $name (exit 2) $want"
  fi
  rm -f "$d.log" "$d.out"
}
argerr argerr_unknown_flag "알 수 없는 인자" "" --replay KLawC --unknown-flag
argerr argerr_missing_replay_value "루트 모듈 이름이 없음" "" --replay
argerr argerr_empty_replay_value "루트 모듈 이름이 없음" "" --replay ""
argerr argerr_extra_positional "위치 인자가 너무 많음" "" extra

# LAKE_GATE_FRESH=1 에서도 루트 모듈이 import 하지 않는 모듈을 커널에 넣어야 한다 (#655-3)
# 예전에는 `leanchecker --fresh KLawC` 만 돌려, 미임포트 모듈의 skipKernelTC 를 놓쳤다.
fresh_case() {
  local name=$1 want=$2 d="$tmp/$1"; shift 2
  local mut before after reason=${CASE_REASON:-} forbid=${CASE_FORBID:-}
  CASE_REASON=
  CASE_FORBID=
  mut=$(cat)
  if ! cp -a "$kernel" "$d"; then
    echo "FAIL $name: 사본 복사 실패"; fail=1; rm -rf "$d"; return
  fi
  before=$(tree_hash "$d")
  if ! (cd "$d" && bash -euo pipefail -s <<< "$mut"); then
    echo "FAIL $name: 변이 스크립트 실행 실패"; fail=1; rm -rf "$d"; return
  fi
  after=$(tree_hash "$d")
  if [ "$(printf '%s' "$mut" | tr -d '[:space:]')" = ":" ]; then
    [ "$before" = "$after" ] || { echo "FAIL $name: 무변이 대조군인데 사본이 바뀜"; fail=1; rm -rf "$d"; return; }
  elif [ "$before" = "$after" ]; then
    echo "FAIL $name: 변이가 적용되지 않음 (패턴 어긋남?)"; fail=1; rm -rf "$d"; return
  fi
  # 루트가 import 하지 않는 모듈은 `lake build` 가 짓지 않는다. 올레인이 있는 "빌됐지만 미임포트" 상태를
  # 만들어 둔여야 게이트가 그 모듈을 커널에 넣는지(올레인이 없어서가 아니라)를 시험할 수 있다.
  if [ -f "$d/KLawC/GateMutFresh.lean" ]; then
    if ! (cd "$d" && PATH="$HOME/.elan/bin:$PATH" lake build KLawC.GateMutFresh) > "$d.prebuild" 2>&1; then
      echo "FAIL $name: 미임포트 모듈 빌드 실패"; tail -20 "$d.prebuild"; fail=1; rm -rf "$d"; return
    fi
  fi
  if LAKE_GATE_FRESH=1 bash "$gate" "$d" "$d.log" "" --replay KLawC > "$d.out" 2>&1; then got=pass; else got=fail; fi
  if [ "$got" != "$want" ]; then
    echo "FAIL $name: 기대 $want, 실제 $got"; cat "$d.out"; fail=1
  elif [ "$want" = fail ] && [ -z "$reason" ]; then
    echo "FAIL $name: fail 사례에 CASE_REASON 이 없음"; cat "$d.out"; fail=1
  elif [ "$want" = fail ]; then
    fail_lines=$(grep '^FAIL(' "$d.out" || true)
    if [ -z "$fail_lines" ]; then
      echo "FAIL $name: 게이트가 FAIL 사유 없이 실패함"; cat "$d.out"; fail=1
    elif ! grep -qF -- "$reason" <<< "$fail_lines"; then
      echo "FAIL $name: 게이트가 기대 사유 '$reason' 없이 실패함"; cat "$d.out"; fail=1
    elif [ -n "$forbid" ] && grep -qF -- "$forbid" <<< "$fail_lines"; then
      echo "FAIL $name: 기대하지 않은 사유 '$forbid' 가 함께 찍힘"; cat "$d.out"; fail=1
    else
      echo "ok   $name ($got) $(grep -m1 -o 'FAIL([^)]*): .*' "$d.out" | sed 's/^FAIL([^)]*): //')"
    fi
  else
    echo "ok   $name ($got) $(grep -m1 -o 'FAIL([^)]*): .*' "$d.out" | sed 's/^FAIL([^)]*): //')"
  fi
  rm -rf "$d"
}
# 대조군: 결함이 없으면 --fresh 실행도 통과해야 한다(`--fresh` 는 모듈 하나만 받으므로,
# 게이트가 모듈 목록을 --fresh 쪽에 넘기면 leanchecker 가 거부해 여기서 fail 로 드러난다)
fresh_case fresh_clean pass <<< ':'
CASE_REASON='leanchecker 모듈'
fresh_case fresh_skip_unimported fail <<'MUT'
cat > KLawC/GateMutFresh.lean <<'LEAN'
import Lean

open Lean in
run_meta do
  let ty := mkApp3 (mkConst ``Eq [1]) (mkConst ``Nat) (mkNatLit 1) (mkNatLit 2)
  let val := mkApp2 (mkConst ``Eq.refl [1]) (mkConst ``Nat) (mkNatLit 1)
  withOptions (fun o => o.setBool (`debug ++ `skipKernelTC) true) <|
    addDecl (.thmDecl { name := `gate_mut_fresh_skip, levelParams := [], type := ty, value := val })
LEAN
MUT

# 생성 프로젝트(샤드별 감사)
run gen_clean "$gen" pass KLawC/Shards <<< ':'
# 샤드에 타입 오류: 빌드는 실패하지만 파일 끝 #audit_axioms 는 ok 를 찍는다(예전 6단계는 이것을 통과시켰다)
CASE_REASON='lake build 종료 코드'
run gen_shard_type_error "$gen" fail KLawC/Shards <<< "sed -i 's/^#audit_axioms/example : (1 : Nat) = 2 := rfl\n#audit_axioms/' $shard"
# 샤드에서 감사 줄을 지움: 빌드는 성공하지만 그 샤드는 감사를 받지 않는다
CASE_REASON='감사 ok 없음'
CASE_FORBID='lake build 종료 코드'
run gen_shard_no_audit "$gen" fail KLawC/Shards <<< "sed -i '/^#audit_axioms/d' $shard"
# 감사 줄 없는 빈 샤드를 하나 더 둠: 다른 샤드의 ok 로 가려지면 안 된다
CASE_REASON='감사 ok 없음'
CASE_FORBID='lake build 종료 코드'
run gen_extra_shard "$gen" fail KLawC/Shards <<< "printf 'import KLawC.Core\n' > KLawC/Shards/S999.lean; sed -i '\$a import KLawC.Shards.S999' KLawC.lean"
# 하위 버킷 디렉터리(b00/)의 샤드가 감사를 받지 않으면, 상위 Shards/*.lean 의 ok 로 가려지면 안 된다 (#655)
# 루트가 import 하지 않는 모듈은 `lake build` 가 짓지 않으므로, "감사 줄이 없음"과 "짓지 않음"을 구분하려면
# 루트가 그 모듈을 import 하게 해 빌드되게 둔다(생성기는 모든 샤드를 KLawC.lean 에서 import 한다).
CASE_REASON='감사 ok 없음'
CASE_FORBID='lake build 종료 코드'
run gen_shard_nested_no_audit "$gen" fail KLawC/Shards <<'MUT'
mkdir -p KLawC/Shards/b00
printf 'import KLawC.AuditCmd\n' > KLawC/Shards/b00/S0.lean
sed -i '$a import KLawC.Shards.b00.S0' KLawC.lean
MUT
# 대조군: 하위 버킷 샤드도 #audit_axioms 를 찍으면 통과한다
run gen_shard_nested_clean "$gen" pass KLawC/Shards <<'MUT'
mkdir -p KLawC/Shards/b00
printf 'import KLawC.AuditCmd\n#audit_axioms\n' > KLawC/Shards/b00/S0.lean
sed -i '$a import KLawC.Shards.b00.S0' KLawC.lean
MUT
# 접두 문자가 붙은 다른 샤드(XS000.lean)의 감사 ok 가 감사 없는 S000.lean 의 ok 로 부분일치 우회되면 안 된다 (#544)
CASE_REASON='감사 ok 없음'
CASE_FORBID='lake build 종료 코드'
run gen_shard_partial_match_bypass "$gen" fail KLawC/Shards <<'MUT'
cp KLawC/Shards/S000.lean KLawC/Shards/XS000.lean
sed -i '/^#audit_axioms/d' KLawC/Shards/S000.lean
sed -i '$a import KLawC.Shards.XS000' KLawC.lean
MUT

# 병렬 replay (LAKE_GATE_JOBS=4) 및 .olean 매니페스트 캐시 히트/무효화 검증
LAKE_GATE_JOBS=4 run kernel_replay_parallel "$kernel" pass "" --replay KLawC <<< ':'
d_cache="$tmp/kernel_cache_test"
cp -a "$kernel" "$d_cache"
if bash "$gate" "$d_cache" "$d_cache.1.log" "" --replay KLawC > "$d_cache.out1" 2>&1 \
  && ls "$d_cache/.lake/gate_cache"/*.ok >/dev/null 2>&1 \
  && grep -q "^GATE_CACHE miss " "$d_cache.out1" \
  && bash "$gate" "$d_cache" "$d_cache.2.log" "" --replay KLawC > "$d_cache.out2" 2>&1 \
  && grep -q "^GATE_CACHE hit " "$d_cache.out2" \
  && grep -q "axiom audit ok" "$d_cache.2.log"; then
  printf '\ntheorem gate_mut_cache_sorry : False := sorry\n' >> "$d_cache/$leaf"
  if bash "$gate" "$d_cache" "$d_cache.3.log" "" --replay KLawC > "$d_cache.out3" 2>&1; then
    echo "FAIL kernel_cache_invalidation: 캐시 무효화 실패"
    fail=1
  elif ! grep -q "^GATE_CACHE miss " "$d_cache.out3"; then
    echo "FAIL kernel_cache_invalidation: 무효화된 실행이 GATE_CACHE miss 를 남기지 않음"
    fail=1
  else
    echo "ok   kernel_cache_report (miss->hit->miss) 와 무효화"
  fi
else
  echo "FAIL kernel_cache_hit: 캐시 생성·히트 또는 GATE_CACHE hit/miss 줄 기록 실패"
  cat "$d_cache.out1" "$d_cache.out2" 2>/dev/null || true
  fail=1
fi
rm -rf "$d_cache" "$d_cache".*.log "$d_cache".out*

rm -rf "$tmp"
if [ "$fail" -ne 0 ]; then echo "GATE MUTATION FAILED"; exit 1; fi
echo "gate mutations ok"

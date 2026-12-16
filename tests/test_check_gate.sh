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
kernel=$1; gen=$2
tmp=$(mktemp -d)
fail=0

# $1=이름 $2=원본 디렉터리 $3=기대(pass|fail) $4..=게이트 추가 인자, 변이는 stdin 의 셸 코드로(사본 디렉터리에서 실행)
run() {
  local name=$1 src=$2 want=$3; shift 3
  local d="$tmp/$name"
  cp -a "$src" "$d"
  (cd "$d" && bash -s)
  if bash "$gate" "$d" "$d.log" "$@" > "$d.out" 2>&1; then got=pass; else got=fail; fi
  if [ "$got" = "$want" ]; then
    echo "ok   $name ($got) $(grep -m1 -o 'FAIL([^)]*): .*' "$d.out" | sed 's/^FAIL([^)]*): //')"
  else
    echo "FAIL $name: 기대 $want, 실제 $got"; cat "$d.out"; fail=1
  fi
  rm -rf "$d"
}

leaf=KLawC/Theories/GraphCheck.lean
shard=$(cd "$gen" && ls KLawC/Shards/*.lean | head -1)

# 커널
run kernel_clean "$kernel" pass <<< ':'
run kernel_sorry "$kernel" fail <<< "printf '\ntheorem gate_mut_sorry : False := sorry\n' >> $leaf"
# Lean 4.35 백틱(`sorry`) 경고 검출 및 AuditCmd 의 '_' 접두 선언 사각지대 회귀 시험 (#491)
run kernel_underscore_axiom "$kernel" fail <<< "printf '\naxiom _gate_mut_ax : False\ntheorem _gate_mut_use : False := _gate_mut_ax\n' >> $leaf"
run kernel_underscore_sorry "$kernel" fail <<< "printf '\ntheorem _gate_mut_sorry : False := sorry\n' >> $leaf"
# 공리 감사 없이 sorry 만 남았을 때도 lake_gate.sh 의 백틱/따옴표 sorry 로그 패턴이 단독으로 차단하는지 검증
(
  d="$tmp/sorry_log_only"
  cp -a "$kernel" "$d"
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
run kernel_type_error "$kernel" fail <<< "printf '\ntheorem gate_mut_type : (1 : Nat) = 2 := rfl\n' >> $leaf"
run kernel_new_axiom "$kernel" fail <<< "printf '\naxiom gate_mut_ax : False\ntheorem gate_mut_use : False := gate_mut_ax\n' >> $leaf"
# AuditCmd 안의 컴파일러 태그 이름 선언·툴체인 루트 이름 사칭·#audit_axioms 뒤 선언도 모두 차단되어야 함 (#607)
run kernel_auditcmd_compiler_tag_axiom "$kernel" fail <<< "printf '\naxiom _closed_evil : False\n' >> KLawC/AuditCmd.lean"
run kernel_after_audit_decl "$kernel" fail <<< "printf '\naxiom gate_after_audit : False\n' >> KLawC/Audit.lean"
run kernel_spoofed_std_root "$kernel" fail <<'MUT'
mkdir -p Std
printf 'axiom std_spoof_evil : False\n' > Std/GateSpoofEvil.lean
sed -i 's/roots = \["KLawC"\]/roots = ["KLawC", "Std.GateSpoofEvil"]/' lakefile.toml
sed -i '1i import Std.GateSpoofEvil' KLawC/Audit.lean
MUT
# 커널을 건너뛰고 거짓 정리를 넣음: 빌드와 공리 감사는 통과하고, --replay(--fresh 없는 leanchecker)만 잡는다 (#96)
run kernel_replay_clean "$kernel" pass "" --replay KLawC <<< ':'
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

# 생성 프로젝트(샤드별 감사)
run gen_clean "$gen" pass KLawC/Shards <<< ':'
# 샤드에 타입 오류: 빌드는 실패하지만 파일 끝 #audit_axioms 는 ok 를 찍는다(예전 6단계는 이것을 통과시켰다)
run gen_shard_type_error "$gen" fail KLawC/Shards <<< "sed -i 's/^#audit_axioms/example : (1 : Nat) = 2 := rfl\n#audit_axioms/' $shard"
# 샤드에서 감사 줄을 지움: 빌드는 성공하지만 그 샤드는 감사를 받지 않는다
run gen_shard_no_audit "$gen" fail KLawC/Shards <<< "sed -i '/^#audit_axioms/d' $shard"
# 감사 줄 없는 빈 샤드를 하나 더 둠: 다른 샤드의 ok 로 가려지면 안 된다
run gen_extra_shard "$gen" fail KLawC/Shards <<< "printf 'import KLawC.Core\n' > KLawC/Shards/S999.lean; sed -i '\$a import KLawC.Shards.S999' KLawC.lean"
# 접두 문자가 붙은 다른 샤드(XS000.lean)의 감사 ok 가 감사 없는 S000.lean 의 ok 로 부분일치 우회되면 안 된다 (#544)
run gen_shard_partial_match_bypass "$gen" fail KLawC/Shards <<'MUT'
cp KLawC/Shards/S000.lean KLawC/Shards/XS000.lean
sed -i '/^#audit_axioms/d' KLawC/Shards/S000.lean
sed -i '$a import KLawC.Shards.XS000' KLawC.lean
MUT

rm -rf "$tmp"
if [ "$fail" -ne 0 ]; then echo "GATE MUTATION FAILED"; exit 1; fi
echo "gate mutations ok"

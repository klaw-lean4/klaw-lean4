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
run kernel_type_error "$kernel" fail <<< "printf '\ntheorem gate_mut_type : (1 : Nat) = 2 := rfl\n' >> $leaf"
run kernel_new_axiom "$kernel" fail <<< "printf '\naxiom gate_mut_ax : False\ntheorem gate_mut_use : False := gate_mut_ax\n' >> $leaf"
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

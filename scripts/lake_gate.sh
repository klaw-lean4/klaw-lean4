#!/usr/bin/env bash
# Lean 프로젝트 하나를 빌드하고 결과를 엄격하게 판정한다. check.sh 와 tests/test_check_gate.sh 가 함께 쓴다.
#
#   scripts/lake_gate.sh <프로젝트 디렉터리> <로그 파일> [감사 샤드 디렉터리] [--replay 루트모듈]
#
# 통과 조건(모두 채워야 0 으로 끝남):
#   1. `lake build` 종료 코드 0, 로그에 "Build completed successfully"
#   2. 로그에 `error:` 줄과 "declaration uses 'sorry'" 가 없음
#   3. 로그에 "axiom audit FAILED" 가 없고 "axiom audit ok" 가 하나 이상
#   4. 샤드 디렉터리를 주면, 그 안의 샤드 파일마다 "axiom audit ok" 가 따로 찍혀야 함
#      (샤드 하나가 실패해도 다른 샤드의 ok 때문에 통과하던 구멍을 막는다)
#   5. --replay 를 주면 `lake env leanchecker --fresh <루트모듈>` 로 모든 선언을 Init 부터 커널에 다시 넣는다
# 실패 사유는 표준 출력에 "FAIL(...)" 로 적는다.
set -uo pipefail
dir=$1; log=$2; shards=${3:-}; replay=
if [ "${4:-}" = "--replay" ]; then replay=${5:?루트 모듈 이름}; fi
export PATH="$HOME/.elan/bin:$PATH"
bad=0
say() { echo "FAIL($dir): $*"; bad=1; }

(cd "$dir" && lake build 2>&1) > "$log"
rc=$?
[ "$rc" -eq 0 ] || say "lake build 종료 코드 $rc"
grep -q "Build completed successfully" "$log" || say "빌드 완료 줄 없음"
if grep -nE "^error|: error:" "$log" | head -5 | grep .; then say "오류 줄"; fi
grep -q "declaration uses 'sorry'" "$log" && say "sorry 사용"
grep -q "axiom audit FAILED" "$log" && say "공리 감사 FAILED"
grep -q "axiom audit ok" "$log" || say "공리 감사 ok 없음"

if [ -n "$shards" ]; then
  n=0
  for f in "$dir/$shards"/*.lean; do
    [ -e "$f" ] || continue
    n=$((n + 1))
    s=$(basename "$f")
    grep -E "$s:[0-9]+:[0-9]+: axiom audit ok" "$log" > /dev/null || say "샤드 $s 의 감사 ok 없음"
  done
  [ "$n" -gt 0 ] || say "샤드 파일이 없음 ($shards)"
fi

if [ -n "$replay" ]; then
  (cd "$dir" && lake env leanchecker --fresh "$replay" 2>&1) > "$log.replay"
  rc=$?
  [ "$rc" -eq 0 ] || { tail -5 "$log.replay"; say "leanchecker --fresh $replay 종료 코드 $rc"; }
fi

if [ "$bad" -ne 0 ]; then
  grep -E "^error|: error:|warning" -A4 "$log" | head -40
  exit 1
fi
exit 0

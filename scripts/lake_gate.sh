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
#   5. --replay 를 주면 `lake env leanchecker <루트모듈> <그 아래 모든 모듈>` 로 이 프로젝트의 선언을 커널에 다시 넣는다.
#      `--fresh` 는 쓰지 않는다(#96): `AuditCmd.lean` 이 `import Lean` 을 해서 `--fresh` 는 Lean 라이브러리 전체를
#      Init 부터 다시 넣고 약 100초가 걸린다. 우리 모듈만 넣으면 수 초다. 툴체인의 Init·Lean `.olean` 은
#      CI `kernel-replay` 작업이 PR 마다 `--fresh` 로 다시 확인한다. LAKE_GATE_FRESH=1 이면 여기서도 `--fresh` 를 쓴다.
#      커널을 건너뛰고 들어간 선언(debug.skipKernelTC)은 빌드·공리 감사를 통과하지만 이 단계에서 거부된다(시험 kernel_skip_tc).
# 실패 사유는 표준 출력에 "FAIL(...)" 로 적는다.
# 게이트 캐시 상태는 표준 출력에 `GATE_CACHE hit|miss|off <해시12자> (<프로젝트>)` 한 줄로 남긴다.
# CI 로그에서 이 줄을 세면 적중률이 나온다(`scripts/ci_timing.py`, 로드맵 N4).
set -uo pipefail
dir=$1; log=$2; shards=${3:-}; replay=
if [ "${4:-}" = "--replay" ]; then replay=${5:?루트 모듈 이름}; fi
export PATH="$HOME/.elan/bin:$PATH"
bad=0
say() { echo "FAIL($dir): $*"; bad=1; }

jobs=${LAKE_GATE_JOBS:-${CHECK_JOBS:-1}}
case "$jobs" in
  ''|*[!0-9]*) jobs=1 ;;
esac
[ "$jobs" -ge 1 ] || jobs=1
export LEAN_NUM_THREADS="$jobs"

compute_gate_manifest() {
  local d=$1
  {
    printf 'mode|shards=%s|replay=%s|fresh=%s\n' "$shards" "$replay" "${LAKE_GATE_FRESH:-0}"
    for cfg in lakefile.toml lakefile.lean lake-manifest.json lean-toolchain; do
      if [ -f "$d/$cfg" ]; then
        sha256sum "$d/$cfg"
      fi
    done
    (
      cd "$d" || exit 1
      find . -path './.lake' -prune -o -type f -name '*.lean' -print | LC_ALL=C sort | xargs -r sha256sum
      if [ -d .lake/build ]; then
        find .lake/build -type f -name '*.olean' -print | LC_ALL=C sort | xargs -r sha256sum
      fi
    )
  } | sha256sum | awk '{print $1}'
}

cache_enabled=${LAKE_GATE_CACHE:-1}
cache_dir="$dir/.lake/gate_cache"
cache_max_mb=${LAKE_GATE_CACHE_MAX_MB:-512}
cache_ttl_days=${LAKE_GATE_CACHE_TTL_DAYS:-14}
case "$cache_max_mb" in
  ''|*[!0-9]*) cache_max_mb=512 ;;
esac
case "$cache_ttl_days" in
  ''|*[!0-9]*) cache_ttl_days=14 ;;
esac

prune_gate_cache() {
  local cdir=$1
  local keep_hash=${2:-}
  [ -d "$cdir" ] || return 0

  # 1. TTL 기반 만료 엔트리 정리
  if [ "$cache_ttl_days" -gt 0 ]; then
    find "$cdir" -maxdepth 1 -type f -name '*.ok' -mtime "+$cache_ttl_days" 2>/dev/null | while IFS= read -r old_ok; do
      [ -n "$old_ok" ] || continue
      local stem=${old_ok%.ok}
      if [ -n "$keep_hash" ] && [ "$(basename "$stem")" = "$keep_hash" ]; then
        continue
      fi
      rm -f "$stem.ok" "$stem.log" "$stem.replay"
    done
  fi

  # 2. 프로젝트당 최근 4개 엔트리 유지
  ls -1t "$cdir"/*.ok 2>/dev/null | tail -n +5 | while IFS= read -r old_ok; do
    [ -n "$old_ok" ] || continue
    local stem=${old_ok%.ok}
    if [ -n "$keep_hash" ] && [ "$(basename "$stem")" = "$keep_hash" ]; then
      continue
    fi
    rm -f "$stem.ok" "$stem.log" "$stem.replay"
  done

  # 3. 용량 상한(LAKE_GATE_CACHE_MAX_MB) 초과 시 가장 오래된 엔트리부터 정리
  if [ "$cache_max_mb" -gt 0 ]; then
    local max_kb=$((cache_max_mb * 1024))
    local cur_kb
    cur_kb=$(du -sk "$cdir" 2>/dev/null | awk '{print $1}')
    case "$cur_kb" in
      ''|*[!0-9]*) cur_kb=0 ;;
    esac
    if [ "$cur_kb" -gt "$max_kb" ]; then
      ls -1tr "$cdir"/*.ok 2>/dev/null | while IFS= read -r old_ok; do
        [ -n "$old_ok" ] || continue
        local stem=${old_ok%.ok}
        if [ -n "$keep_hash" ] && [ "$(basename "$stem")" = "$keep_hash" ]; then
          continue
        fi
        rm -f "$stem.ok" "$stem.log" "$stem.replay"
        cur_kb=$(du -sk "$cdir" 2>/dev/null | awk '{print $1}')
        case "$cur_kb" in
          ''|*[!0-9]*) cur_kb=0 ;;
        esac
        [ "$cur_kb" -le "$max_kb" ] && break
      done
    fi
  fi
}
# 게이트 캐시 적중/미스를 표준 출력에 한 줄로 남긴다. CI 로그에서 이 줄을 세면 적중률이 나온다
# (`scripts/ci_timing.py` 가 읽는다). 해시 앞 12자는 어느 매니페스트였는지 가리는 데 쓴다.
gate_cache_note() {
  local state=$1 hash=${2:-}
  if [ -n "$hash" ]; then
    echo "GATE_CACHE $state ${hash:0:12} ($dir)"
  else
    echo "GATE_CACHE $state ($dir)"
  fi
}

if [ "$cache_enabled" = "1" ] && [ -d "$dir/.lake/build" ]; then
  pre_hash=$(compute_gate_manifest "$dir")
  if [ -n "$pre_hash" ] && [ -f "$cache_dir/$pre_hash.ok" ] && [ -f "$cache_dir/$pre_hash.log" ]; then
    cp "$cache_dir/$pre_hash.log" "$log"
    if [ -f "$cache_dir/$pre_hash.replay" ]; then
      cp "$cache_dir/$pre_hash.replay" "$log.replay"
    fi
    gate_cache_note hit "$pre_hash"
    exit 0
  fi
  gate_cache_note miss "$pre_hash"
else
  # 캐시를 끈 실행(LAKE_GATE_CACHE=0)과 빌드 산출물이 없는 첫 빌드는 적중률 분모에서 뺀다.
  gate_cache_note off
fi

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
  if [ "${LAKE_GATE_FRESH:-0}" = 1 ]; then
    replay_args=(--fresh "$replay")
    (cd "$dir" && lake env leanchecker "${replay_args[@]}" 2>&1) > "$log.replay"
    rc=$?
    [ "$rc" -eq 0 ] || { tail -5 "$log.replay"; say "leanchecker ${replay_args[0]} … 종료 코드 $rc (모듈 ${#replay_args[@]}개)"; }
  else
    # 루트 모듈과, 루트 이름 디렉터리 아래 모든 .lean 모듈(KLawC/Core/Arith.lean → KLawC.Core.Arith)
    mapfile -t replay_mods < <(cd "$dir" && find "${replay//.//}" -name '*.lean' | sed 's/\.lean$//; s#/#.#g' | sort)
    replay_args=("$replay" "${replay_mods[@]}")
    [ "${#replay_mods[@]}" -gt 0 ] || say "replay 할 모듈이 없음 (${replay//.//}/)"
    if [ "$jobs" -gt 1 ] && [ "${#replay_args[@]}" -gt "$jobs" ] && \
       lc_env=$(cd "$dir" && lake env sh -c 'printf "LC_BIN:%s\nLC_PATH:%s\nLC_LD:%s\nLC_DYLD:%s\n" "$(command -v leanchecker)" "$LEAN_PATH" "$LD_LIBRARY_PATH" "$DYLD_LIBRARY_PATH"' 2>/dev/null); then
      lc_bin=$(printf '%s\n' "$lc_env" | sed -n 's/^LC_BIN://p' | head -n 1)
      lc_path=$(printf '%s\n' "$lc_env" | sed -n 's/^LC_PATH://p' | head -n 1)
      lc_ld=$(printf '%s\n' "$lc_env" | sed -n 's/^LC_LD://p' | head -n 1)
      lc_dyld=$(printf '%s\n' "$lc_env" | sed -n 's/^LC_DYLD://p' | head -n 1)
      if [ -n "$lc_bin" ] && [ -x "$lc_bin" ] && [ -n "$lc_path" ]; then
        total=${#replay_args[@]}
        batch_sz=$(( (total + jobs - 1) / jobs ))
        : > "$log.replay"
        pids=()
        b_logs=()
        idx=0
        b_idx=0
        while [ "$idx" -lt "$total" ]; do
          b_log="$log.replay.b$b_idx"
          b_logs+=("$b_log")
          (
            cd "$dir" && LEAN_PATH="$lc_path" LD_LIBRARY_PATH="$lc_ld" DYLD_LIBRARY_PATH="$lc_dyld" "$lc_bin" "${replay_args[@]:$idx:$batch_sz}" 2>&1
          ) > "$b_log" &
          pids+=($!)
          idx=$((idx + batch_sz))
          b_idx=$((b_idx + 1))
        done
        rc=0
        for i in "${!pids[@]}"; do
          if ! wait "${pids[$i]}"; then
            rc=1
          fi
          cat "${b_logs[$i]}" >> "$log.replay"
          rm -f "${b_logs[$i]}"
        done
        [ "$rc" -eq 0 ] || { tail -5 "$log.replay"; say "leanchecker ${replay_args[0]} … 종료 코드 $rc (모듈 ${#replay_args[@]}개, ${b_idx}배치)"; }
      else
        (cd "$dir" && lake env leanchecker "${replay_args[@]}" 2>&1) > "$log.replay"
        rc=$?
        [ "$rc" -eq 0 ] || { tail -5 "$log.replay"; say "leanchecker ${replay_args[0]} … 종료 코드 $rc (모듈 ${#replay_args[@]}개)"; }
      fi
    else
      (cd "$dir" && lake env leanchecker "${replay_args[@]}" 2>&1) > "$log.replay"
      rc=$?
      [ "$rc" -eq 0 ] || { tail -5 "$log.replay"; say "leanchecker ${replay_args[0]} … 종료 코드 $rc (모듈 ${#replay_args[@]}개)"; }
    fi
  fi
fi

if [ "$bad" -ne 0 ]; then
  grep -E "^error|: error:|warning" -A4 "$log" | head -40
  exit 1
fi

if [ "$cache_enabled" = "1" ] && [ -d "$dir/.lake/build" ]; then
  post_hash=$(compute_gate_manifest "$dir")
  if [ -n "$post_hash" ]; then
    mkdir -p "$cache_dir"
    cp "$log" "$cache_dir/$post_hash.log"
    if [ -f "$log.replay" ]; then
      cp "$log.replay" "$cache_dir/$post_hash.replay"
    fi
    printf 'ok\n' > "$cache_dir/$post_hash.ok"
    prune_gate_cache "$cache_dir" "$post_hash"
  fi
fi
exit 0

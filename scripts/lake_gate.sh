#!/usr/bin/env bash
# Lean 프로젝트 하나를 빌드하고 결과를 엄격하게 판정한다. check.sh 와 tests/test_check_gate.sh 가 함께 쓴다.
#
#   scripts/lake_gate.sh <프로젝트 디렉터리> <로그 파일> [감사 샤드 디렉터리] [--replay <루트모듈>]
#
# 통과 조건(모두 채워야 0 으로 끝남):
#   1. `lake build` 종료 코드 0, 로그에 "Build completed successfully"
#   2. 로그에 `error:` 줄과 `declaration uses `sorry`` / `declaration uses 'sorry'` 가 없음
#   3. 로그에 "axiom audit FAILED" 가 없고 "axiom audit ok" 가 하나 이상
#   4. 샤드 디렉터리를 주면, 그 안의 샤드 파일마다(하위 버킷 디렉터리 포함) "axiom audit ok" 가 따로 찍혀야 함
#      (샤드 하나가 실패해도 다른 샤드의 ok 때문에 통과하던 구멍을 막는다)
#   5. --replay 를 주면 `lake env leanchecker <루트모듈> <그 아래 모든 모듈>` 로 이 프로젝트의 선언을 커널에 다시 넣는다.
#      `--fresh` 는 쓰지 않는다(#96): `AuditCmd.lean` 이 `import Lean` 을 해서 `--fresh` 는 Lean 라이브러리 전체를
#      Init 부터 다시 넣고 약 100초가 걸린다. 우리 모듈만 넣으면 수 초다. 툴체인의 Init·Lean `.olean` 은
#      CI `kernel-replay` 작업이 PR 마다 `--fresh` 로 다시 확인한다. LAKE_GATE_FRESH=1 이면 여기서도 `--fresh` 를 쓴다.
#      커널을 건너뛰고 들어간 선언(debug.skipKernelTC)은 빌드·공리 감사를 통과하지만 이 단계에서 거부된다(시험 kernel_skip_tc).
#
# 인자는 이름이 붙은 것(`--replay`, `--replay=<모듈>`)과 위치 인자(디렉터리·로그·샤드)를 가리지 않고 받는다.
# 모르는 플래그, 값 없는 `--replay`, 네 번째 위치 인자는 침묵 무시하지 않고 즉시 exit 2 로 거부한다.
# 실패 사유는 표준 출력에 "FAIL(...)" 로 적는다.
# 게이트 캐시 상태는 표준 출력에 `GATE_CACHE hit|miss|off <해시12자> (<프로젝트>)` 한 줄로 남긴다.
# CI 로그에서 이 줄을 세면 적중률이 나온다(`scripts/ci_timing.py`, 로드맵 N4).
set -uo pipefail

usage() {
  echo "사용법: scripts/lake_gate.sh <프로젝트 디렉터리> <로그 파일> [감사 샤드 디렉터리] [--replay <루트모듈>]" >&2
}
die() { echo "$*" >&2; usage; exit 2; }

dir=; log=; shards=; replay=; pos=()
while [ "$#" -gt 0 ]; do
  case $1 in
    --replay)
      [ "$#" -ge 2 ] || die "--replay 에 루트 모듈 이름이 없음"
      [ -z "$replay" ] || die "--replay 가 두 번 주어짐"
      replay=$2
      [ -n "$replay" ] || die "--replay 에 루트 모듈 이름이 없음"
      [[ "$replay" != -* ]] || die "--replay 에 루트 모듈 이름이 없음: $replay"
      shift 2 ;;
    --replay=*)
      [ -z "$replay" ] || die "--replay 가 두 번 주어짐"
      replay=${1#--replay=}
      [ -n "$replay" ] || die "--replay= 에 루트 모듈 이름이 없음"
      [[ "$replay" != -* ]] || die "--replay= 에 루트 모듈 이름이 없음: $replay"
      shift ;;
    --)
      shift
      while [ "$#" -gt 0 ]; do pos+=("$1"); shift; done ;;
    -*)
      die "알 수 없는 인자: $1" ;;
    *)
      pos+=("$1"); shift ;;
  esac
done
[ "${#pos[@]}" -ge 2 ] || die "인자가 모자람 (프로젝트 디렉터리, 로그 파일)"
[ "${#pos[@]}" -le 3 ] || die "위치 인자가 너무 많음: ${pos[*]:3} (샤드 디렉터리 뒤에는 --replay 만 온다)"
dir=${pos[0]}; log=${pos[1]}; shards=${pos[2]:-}

export PATH="$HOME/.elan/bin:$PATH"
bad=0
say() { echo "FAIL($dir): $*"; bad=1; }

# 정규식 메타문자를 이스케이프하고, 경로 구분자 `/` 를 `/`·`\` 둘 다 받아들이게 만든다(Windows 로그 대비).
path_re() { printf '%s' "$1" | sed 's/[][\\.^$*+?(){}|]/\\&/g; s#/#[/\\\\]#g'; }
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
grep -Eq "declaration uses [\`']sorry[\`']" "$log" && say "sorry 사용"
grep -q "axiom audit FAILED" "$log" && say "공리 감사 FAILED"
grep -q "axiom audit ok" "$log" || say "공리 감사 ok 없음"

if [ -n "$shards" ]; then
  n=0
  # `./KLawC/Shards` 나 `KLawC/Shards/` 로 줘도 로그의 상대 경로와 맞추어야 한다.
  while [ "${shards#./}" != "$shards" ]; do shards=${shards#./}; done
  while [ "$shards" != "${shards%/}" ] && [ -n "${shards%/}" ]; do shards=${shards%/}; done
  # 깊이 1 글롭(`dir/shards/*.lean`)은 하위 버킷 디렉터리를 통째로 건너뛴다. find 로 모든 샤드를 대조한다.
  # 프로세스 치환은 find 의 종료 코드·stderr 를 버려 부분 열거 실패를 못 잡으므로 파일로 받는다 (#912).
  shard_list="$log.shards.list"
  shard_err="$log.shards.err"
  if ! (cd "$dir" && find "$shards" -type f -name '*.lean' | LC_ALL=C sort) > "$shard_list" 2> "$shard_err"; then
    reason=$(head -n 1 "$shard_err" 2>/dev/null | tr '\n' ' ')
    say "샤드 목록을 완전히 열거하지 못함 ($shards)${reason:+: $reason}"
  fi
  while IFS= read -r f; do
    [ -n "$f" ] || continue
    n=$((n + 1))
    # 로그에는 디렉터리 기준 상대 경로(`KLawC/Shards/b00/S0.lean`)가 찍힌다.
    # 파일 이름만 대조하면 버킷이 다른 동명 샤드가 서로의 감사를 가린다(#544).
    f_re=$(path_re "$f")
    grep -E "(^|[[:space:]:])${f_re}:[0-9]+:[0-9]+: axiom audit ok(:|[[:space:]]|$)" "$log" > /dev/null \
      || say "샤드 $f 의 감사 ok 없음"
  done < "$shard_list"
  rm -f "$shard_list" "$shard_err"
  [ "$n" -gt 0 ] || say "샤드 파일이 없음 ($shards)"
fi

if [ -n "$replay" ]; then
  # 루트 모듈과, 루트 이름 디렉터리 아래 모든 .lean 모듈(KLawC/Core/Arith.lean → KLawC.Core.Arith)
  replay_list="$log.replay.list"
  replay_err="$log.replay.err"
  if ! (cd "$dir" && find "${replay//.//}" -name '*.lean' | sed 's/\.lean$//; s#/#.#g' | LC_ALL=C sort) > "$replay_list" 2> "$replay_err"; then
    reason=$(head -n 1 "$replay_err" 2>/dev/null | tr '\n' ' ')
    say "replay 모듈 목록을 완전히 열거하지 못함 (${replay//.//})${reason:+: $reason}"
  fi
  mapfile -t replay_mods < "$replay_list"
  rm -f "$replay_list" "$replay_err"
  [ "${#replay_mods[@]}" -gt 0 ] || say "replay 할 모듈이 없음 (${replay//.//}/)"
  # 루트가 import 하지 않는 모듈(같은 이름 디렉터리에 있고 defaultTargets 로 함께 빌드되는 모듈)도
  # 커널에 넣는다. `--fresh` 는 모듈 하나만 받으므로(툴체인 LeanChecker.lean 의 checkOlean 제약) 이 목록으로는
  # `--fresh` 를 쓸 수 없다. 그래서 (a) 모든 모듈을 `leanchecker <모듈들>` 로 넣고, FRESH 모드에서만
  # (b) 루트 모듈을 `--fresh` 로 툴체인까지 다시 넣는 두 번의 실행을 한다.
  if [ "${#replay_mods[@]}" -gt 0 ]; then
    replay_all=("$replay" "${replay_mods[@]}")
    (cd "$dir" && lake env leanchecker "${replay_all[@]}" 2>&1) > "$log.replay"
    rc=$?
    [ "$rc" -eq 0 ] || { tail -5 "$log.replay"; say "leanchecker 모듈 ${#replay_all[@]}개 종료 코드 $rc"; }
  fi
  if [ "${LAKE_GATE_FRESH:-0}" = 1 ]; then
    replay_args=(--fresh "$replay")
    (cd "$dir" && lake env leanchecker "${replay_args[@]}" 2>&1) > "$log.replay.fresh"
    rc=$?
    [ "$rc" -eq 0 ] || { tail -5 "$log.replay.fresh"; say "leanchecker --fresh $replay 종료 코드 $rc"; }
  fi
  # 루트 모듈과, 루트 이름 디렉터리 아래 모든 .lean 모듈(KLawC/Core/Arith.lean → KLawC.Core.Arith)
  mapfile -t replay_mods < <(cd "$dir" && find "${replay//.//}" -name '*.lean' 2>/dev/null | sed 's/\.lean$//; s#/#.#g' | LC_ALL=C sort)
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

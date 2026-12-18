#!/bin/bash
# 코퍼스 빌드 산출물을 store 동기화가 읽는 폴더에 원자적으로 게시한다 (#936).
#
# corpus-build 워크플로는 runner 환경변수 KLAW_OUT_ROOT 아래
# corpus-<스냅샷> 으로 산출물을 내고, store 동기화는 별도 빌드 폴더의
# 최신 corpus-* 를 읽는다. 이 스크립트가 둘을 잇는다.
#
# - 완료 판정: build_status.json 의 "result" 가 "ok" 인 빌드만 게시한다.
#   빌드 중에는 최종 폴더가 부분 상태일 수 있어 직접 읽으면 안 된다.
# - 원자성: 목적지 폴더 안 스테이징(.corpus-<스냅샷>.tmp.<pid>)에 복사한 뒤
#   rename 으로 교체한다. 부분 복사는 corpus-* 이름으로 보이지 않는다.
# - 멱등: 목적지의 build_status.json 해시가 원본과 같으면 건너뛴다.
# - 복사 도중 원본이 바뀌면(새 빌드 시작) 게시를 포기하고 다음 실행에 맡긴다.
#
# 환경변수 (서버 경로는 저장소에 적지 않고 실행 쪽에서 준다):
#   KLAW_CORPUS_SRC_ROOT   corpus-build 출력 폴더 (필수)
#   KLAW_CORPUS_DEST_ROOT  동기화가 읽는 빌드 폴더 (필수)
#   KLAW_SYNC_LOCK         동기화 잠금 파일 (선택). 교체 순간에만 잡아
#                          동기화가 교체 중간 상태를 읽지 않게 한다.
set -u

SRC_ROOT=${KLAW_CORPUS_SRC_ROOT:-}
DEST_ROOT=${KLAW_CORPUS_DEST_ROOT:-}
SYNC_LOCK=${KLAW_SYNC_LOCK:-}
[ -n "$SRC_ROOT" ] && [ -n "$DEST_ROOT" ] || {
  echo "KLAW_CORPUS_SRC_ROOT 와 KLAW_CORPUS_DEST_ROOT 가 필요함" >&2; exit 1; }
[ -d "$SRC_ROOT" ] || { echo "원본 폴더가 없음" >&2; exit 1; }
mkdir -p "$DEST_ROOT" || exit 1

exec 9>"$DEST_ROOT/.corpus-publish.lock"
flock -n 9 || { echo "publish already running"; exit 0; }

# 지난 실행이 남긴 스테이징·교체 잔재 정리 (잠금을 잡았으므로 안전하다)
rm -rf "$DEST_ROOT"/.corpus-*.tmp.* "$DEST_ROOT"/.corpus-*.old.* 2>/dev/null

status_result() { # $1=build_status.json 경로
  python3 - "$1" <<'PY' 2>/dev/null
import json, sys
try:
    print(json.load(open(sys.argv[1])).get("result", ""))
except Exception:
    print("")
PY
}
status_hash() { md5sum "$1" 2>/dev/null | cut -d' ' -f1; }

# 스냅샷 날짜 내림차순으로, 완료된 가장 최근 빌드를 고른다.
# 최신 빌드가 아직 도는 중이면 그 앞의 완료 빌드라도 게시한다.
SRC=""
for d in $(ls -d "$SRC_ROOT"/corpus-[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9] 2>/dev/null | sort -r); do
  if [ "$(status_result "$d/build_status.json")" = "ok" ]; then SRC=$d; break; fi
  echo "skip (not ok): $(basename "$d") result=$(status_result "$d/build_status.json")"
done
[ -n "$SRC" ] || { echo "no completed corpus build to publish"; exit 0; }

SNAP=$(basename "$SRC" | sed 's/^corpus-//')
DEST="$DEST_ROOT/corpus-$SNAP"
SRC_HASH=$(status_hash "$SRC/build_status.json")
if [ -f "$DEST/build_status.json" ] && [ "$(status_hash "$DEST/build_status.json")" = "$SRC_HASH" ]; then
  echo "already published: corpus-$SNAP"
  exit 0
fi

STAGE="$DEST_ROOT/.corpus-$SNAP.tmp.$$"
OLD="$DEST_ROOT/.corpus-$SNAP.old.$$"
echo "publishing corpus-$SNAP $(date -Is)"
mkdir -p "$STAGE" || exit 1
if ! cp -a "$SRC/." "$STAGE/"; then
  echo "copy failed; not publishing" >&2
  rm -rf "$STAGE"; exit 1
fi
# 복사 도중 원본이 바뀌었으면(새 빌드가 최종 폴더를 다시 쓰기 시작)
# 섞인 복사본을 게시하지 않는다.
if [ "$(status_hash "$SRC/build_status.json")" != "$SRC_HASH" ] \
   || [ "$(status_hash "$STAGE/build_status.json")" != "$SRC_HASH" ] \
   || [ "$(status_result "$STAGE/build_status.json")" != "ok" ]; then
  echo "source changed during copy; not publishing" >&2
  rm -rf "$STAGE"; exit 1
fi

# 교체: 동기화 잠금을 짧게 잡고 rename 두 번으로 바꾼다.
swap() {
  if [ -e "$DEST" ]; then mv "$DEST" "$OLD" || return 1; fi
  if ! mv "$STAGE" "$DEST"; then
    [ -e "$OLD" ] && mv "$OLD" "$DEST"
    return 1
  fi
}
if [ -n "$SYNC_LOCK" ]; then
  exec 8>"$SYNC_LOCK"
  flock -w 10 8 || echo "sync lock busy; swapping anyway (rename window is ms)"
  swap; rc=$?
  flock -u 8; exec 8>&-
else
  swap; rc=$?
fi
[ $rc -eq 0 ] || { echo "swap failed" >&2; rm -rf "$STAGE"; exit 1; }
printf '%s %s\n' "$SRC_HASH" "$(date -Is)" > "$DEST_ROOT/.corpus-published-$SNAP"
rm -rf "$OLD"
echo "published corpus-$SNAP"

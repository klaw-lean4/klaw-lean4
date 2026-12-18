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
# - 멱등: 목적지의 build_status.json 해시와 산출물 목록·크기·mtime 지문이
#   원본과 모두 같을 때만 건너뛴다. 목적지가 손상·누락됐거나 원본
#   산출물만 바뀌었으면 다시 게시한다. 지문에 mtime(%T@)을 넣어 같은
#   크기로 덮어쓴 변경도 잡지만, 크기와 mtime까지 같은 내용 교체는
#   잡지 못한다(전체 내용 해시는 매 실행 코퍼스 전체를 여러 번 읽어야 해
#   비용이 크므로 쓰지 않는다).
# - 교체 롤백까지 실패하면 옛 게시본(.old 잔재)을 지우지 않고 남기며,
#   다음 실행이 그것을 corpus-<스냅샷> 자리로 복원한다. 정상 교체는
#   디렉터리만 옮기므로, 디렉터리가 아닌 .old 잔재(일반 파일·심볼릭
#   링크)는 경고하고 지운다.
# - 동기화 잠금을 못 잡으면 잠금 없이 교체하지 않고 다음 실행으로 미룬다.
# - 복사 도중 원본이 바뀌면(새 빌드 시작) 게시를 포기하고 다음 실행에 맡긴다.
#
# 환경변수 (서버 경로는 저장소에 적지 않고 실행 쪽에서 준다):
#   KLAW_CORPUS_SRC_ROOT   corpus-build 출력 폴더 (필수)
#   KLAW_CORPUS_DEST_ROOT  동기화가 읽는 빌드 폴더 (필수)
#   KLAW_SYNC_LOCK         동기화 잠금 파일 (선택). 교체 순간에만 잡아
#                          동기화가 교체 중간 상태를 읽지 않게 한다.
#   KLAW_SYNC_LOCK_WAIT    동기화 잠금 대기 초 (선택, 기본 10). 못 잡으면
#                          이번 게시를 다음 실행으로 미룬다.
set -u

SRC_ROOT=${KLAW_CORPUS_SRC_ROOT:-}
DEST_ROOT=${KLAW_CORPUS_DEST_ROOT:-}
SYNC_LOCK=${KLAW_SYNC_LOCK:-}
SYNC_LOCK_WAIT=${KLAW_SYNC_LOCK_WAIT:-10}
case $SYNC_LOCK_WAIT in ''|*[!0-9]*)
  echo "KLAW_SYNC_LOCK_WAIT 는 0 이상의 정수여야 함" >&2; exit 1 ;;
esac
[ -n "$SRC_ROOT" ] && [ -n "$DEST_ROOT" ] || {
  echo "KLAW_CORPUS_SRC_ROOT 와 KLAW_CORPUS_DEST_ROOT 가 필요함" >&2; exit 1; }
[ -d "$SRC_ROOT" ] || { echo "원본 폴더가 없음" >&2; exit 1; }
mkdir -p "$DEST_ROOT" || exit 1

exec 9>"$DEST_ROOT/.corpus-publish.lock"
flock -n 9 || { echo "publish already running"; exit 0; }

# 지난 실행이 남긴 스테이징 정리 (잠금을 잡았으므로 안전하다)
shopt -s nullglob
rm -rf "$DEST_ROOT"/.corpus-*.tmp.* 2>/dev/null
# 교체 잔재(.old)는 목적지가 있을 때만 지운다. 목적지가 없으면 교체
# 롤백까지 실패해 남은 유일한 게시본이므로 corpus-<스냅샷> 으로 복원한다.
# 디렉터리가 아닌 .old(일반 파일, 깨진 링크, 디렉터리를 가리키는 링크)는
# 교체가 옮기는 롤백본이 될 수 없으므로 목적지와 무관하게 경고하고 지운다.
for old in "$DEST_ROOT"/.corpus-*.old.*; do
  base=$(basename "$old")
  snap=${base#.corpus-}; snap=${snap%%.old.*}
  if [ ! -d "$old" ] || [ -L "$old" ]; then
    echo "warning: removing non-directory swap residue: $base" >&2
    rm -rf -- "$old"
  elif [ -e "$DEST_ROOT/corpus-$snap" ]; then
    rm -rf "$old"
  else
    echo "restoring corpus-$snap from interrupted swap" >&2
    mv "$old" "$DEST_ROOT/corpus-$snap" \
      || echo "restore failed; preserved for manual recovery: $old" >&2
  fi
done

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
# 산출물 목록·크기·링크 대상·mtime 의 가벼운 지문. 파일 내용은 읽지
# 않으므로 크기와 mtime 까지 같은 내용 교체는 잡지 못하지만, 누락·추가·
# 크기 변경과 같은 크기로 덮어쓴 변경(mtime 변경), 복사 도중의 원본
# 변경은 잡는다. cp -a 가 mtime 을 보존하므로 게시본과 원본 지문은
# 그대로 같고, 메타데이터만 읽어 코퍼스 크기와 무관하게 싸다.
fingerprint() { # $1=폴더
  (cd "$1" 2>/dev/null && find . \( -type f -o -type l \) \
     -printf '%y %p %s %l %T@\n' | LC_ALL=C sort | md5sum | cut -d' ' -f1)
}

# 스냅샷 날짜 내림차순으로, 완료된 가장 최근 빌드를 고른다.
# 최신 빌드가 아직 도는 중이면 그 앞의 완료 빌드라도 게시한다.
SRC=""
# glob 을 배열로 받아 역순으로 본다. ls 출력을 단어 분할하면 원본 경로에
# 공백·glob 문자가 있을 때 깨진다. 같은 접두어라 glob 정렬(오름차순)의
# 역순이 곧 스냅샷 날짜 내림차순이다.
candidates=("$SRC_ROOT"/corpus-[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9])
for ((i=${#candidates[@]}-1; i>=0; i--)); do
  d=${candidates[i]}
  [ -d "$d" ] || continue
  if [ "$(status_result "$d/build_status.json")" = "ok" ]; then SRC=$d; break; fi
  echo "skip (not ok): $(basename "$d") result=$(status_result "$d/build_status.json")"
done
[ -n "$SRC" ] || { echo "no completed corpus build to publish"; exit 0; }

SNAP=$(basename "$SRC" | sed 's/^corpus-//')
DEST="$DEST_ROOT/corpus-$SNAP"
SRC_HASH=$(status_hash "$SRC/build_status.json")
SRC_FP=$(fingerprint "$SRC")
if [ -f "$DEST/build_status.json" ] \
   && [ "$(status_hash "$DEST/build_status.json")" = "$SRC_HASH" ] \
   && [ "$(fingerprint "$DEST")" = "$SRC_FP" ]; then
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
   || [ "$(status_result "$STAGE/build_status.json")" != "ok" ] \
   || [ "$(fingerprint "$SRC")" != "$SRC_FP" ] \
   || [ "$(fingerprint "$STAGE")" != "$SRC_FP" ]; then
  echo "source changed during copy; not publishing" >&2
  rm -rf "$STAGE"; exit 1
fi

# 교체: 동기화 잠금을 짧게 잡고 rename 두 번으로 바꾼다.
swap() {
  if [ -e "$DEST" ]; then mv "$DEST" "$OLD" || return 1; fi
  if ! mv "$STAGE" "$DEST"; then
    if [ -e "$OLD" ] && ! mv "$OLD" "$DEST"; then
      echo "swap and rollback failed; previous publish preserved at $OLD (next run restores it)" >&2
    fi
    return 1
  fi
}
if [ -n "$SYNC_LOCK" ]; then
  exec 8>"$SYNC_LOCK"
  if ! flock -w "$SYNC_LOCK_WAIT" 8; then
    # 잠금 없이 교체하면 동기화가 구/신 빌드를 섞어 읽을 수 있다.
    # 게시를 포기하고 다음 타이머 실행에 맡긴다.
    echo "sync lock busy; deferring publish to next run"
    exec 8>&-
    rm -rf "$STAGE"; exit 0
  fi
  swap; rc=$?
  flock -u 8; exec 8>&-
else
  swap; rc=$?
fi
[ $rc -eq 0 ] || { echo "swap failed" >&2; rm -rf "$STAGE"; exit 1; }
printf '%s %s\n' "$SRC_HASH" "$(date -Is)" > "$DEST_ROOT/.corpus-published-$SNAP"
rm -rf "$OLD"
echo "published corpus-$SNAP"

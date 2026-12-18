#!/bin/bash
# corpus-publish.sh 시험 (#936). 임시 폴더만 쓴다.
set -u
SCRIPT="$(cd "$(dirname "$0")/.." && pwd)/corpus-publish.sh"
TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT
SRC=$TMP/src; DEST=$TMP/dest
mkdir -p "$SRC" "$DEST"
fail=0
check() { # $1=설명 $2=기대(0/1) $3..=명령
  local desc=$1 want=$2; shift 2
  "$@" >/dev/null 2>&1; local rc=$?
  if { [ "$want" = 0 ] && [ $rc -eq 0 ]; } || { [ "$want" = 1 ] && [ $rc -ne 0 ]; }; then
    echo "ok: $desc"
  else
    echo "FAIL: $desc (rc=$rc)"; fail=1
  fi
}
publish() {
  KLAW_CORPUS_SRC_ROOT=$SRC KLAW_CORPUS_DEST_ROOT=$DEST bash "$SCRIPT"
}
mkbuild() { # $1=스냅샷 $2=result $3=표식
  mkdir -p "$SRC/corpus-$1/law"
  printf '{"result": "%s", "git_head": "%s"}\n' "$2" "$3" > "$SRC/corpus-$1/build_status.json"
  echo "$3" > "$SRC/corpus-$1/law/marker"
}

# 1. 도는 중인 빌드는 게시하지 않는다
mkbuild 2026-01-02 running aaa
publish >/dev/null
check "running 빌드 미게시" 1 test -e "$DEST/corpus-2026-01-02"

# 2. 완료 빌드는 게시되고 내용이 같다
mkbuild 2026-01-01 ok bbb
publish >/dev/null
check "완료 빌드 게시" 0 test -f "$DEST/corpus-2026-01-01/law/marker"
check "게시 내용 일치" 0 grep -qx bbb "$DEST/corpus-2026-01-01/law/marker"
check "스테이징 잔재 없음" 1 ls -d "$DEST"/.corpus-*.tmp.*

# 3. 같은 빌드는 다시 복사하지 않는다 (표식 파일 mtime 유지)
before=$(stat -c %Y "$DEST/corpus-2026-01-01/law/marker")
sleep 1; publish >/dev/null
after=$(stat -c %Y "$DEST/corpus-2026-01-01/law/marker")
check "같은 빌드 건너뜀" 0 test "$before" = "$after"

# 4. 같은 스냅샷의 새 빌드는 교체된다
mkbuild 2026-01-01 ok ccc
publish >/dev/null
check "같은 스냅샷 교체" 0 grep -qx ccc "$DEST/corpus-2026-01-01/law/marker"
check "교체 잔재 없음" 1 ls -d "$DEST"/.corpus-*.old.*

# 5. 더 새 스냅샷이 완료되면 그것이 게시된다
mkbuild 2026-01-02 ok ddd
publish >/dev/null
check "새 스냅샷 게시" 0 grep -qx ddd "$DEST/corpus-2026-01-02/law/marker"

# 6. 환경변수가 없으면 실패한다
check "환경변수 필수" 1 env -u KLAW_CORPUS_SRC_ROOT -u KLAW_CORPUS_DEST_ROOT bash "$SCRIPT"

[ $fail -eq 0 ] && echo "ALL OK" || echo "SOME FAILED"
exit $fail

#!/bin/bash
# corpus-publish.sh 시험 (#936, #957). 임시 폴더만 쓴다.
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

# 3. 같은 빌드는 다시 복사하지 않는다 (표식 파일 inode 유지)
# 교체 게시하면 스테이징 사본으로 바뀌어 inode 가 달라지므로,
# mtime 해상도와 무관하게 재복사를 탐지할 수 있다.
before=$(stat -c %i "$DEST/corpus-2026-01-01/law/marker")
publish >/dev/null
after=$(stat -c %i "$DEST/corpus-2026-01-01/law/marker")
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

# 7. 공백 있는 원본·목적지 경로에서도 게시된다
SRC2="$TMP/src root"; DEST2="$TMP/dest root"
mkdir -p "$SRC2/corpus-2026-02-01/law" "$DEST2"
printf '{"result": "ok", "git_head": "eee"}\n' > "$SRC2/corpus-2026-02-01/build_status.json"
echo eee > "$SRC2/corpus-2026-02-01/law/marker"
KLAW_CORPUS_SRC_ROOT=$SRC2 KLAW_CORPUS_DEST_ROOT=$DEST2 bash "$SCRIPT" >/dev/null
check "공백 경로 게시" 0 grep -qx eee "$DEST2/corpus-2026-02-01/law/marker"

# 8. result 가 ok 가 아닌 최신 빌드는 게시하지 않는다
mkbuild 2026-03-01 failed fff
publish >/dev/null
check "failed 빌드 미게시" 1 test -e "$DEST/corpus-2026-03-01"

# 9. 목적지 산출물이 누락되면 상태 해시가 같아도 다시 게시한다
rm "$DEST/corpus-2026-01-02/law/marker"
publish >/dev/null
check "누락 산출물 재게시" 0 grep -qx ddd "$DEST/corpus-2026-01-02/law/marker"

# 10. 원본 산출물만 바뀌면(상태 파일 그대로) 다시 게시한다
echo ddd-longer > "$SRC/corpus-2026-01-02/law/marker"
publish >/dev/null
check "산출물 변경 재게시" 0 grep -qx ddd-longer "$DEST/corpus-2026-01-02/law/marker"

# 11. 복사 도중 원본이 바뀌면 게시를 포기하고 기존 게시본을 유지한다
mkdir -p "$TMP/shim"
cat > "$TMP/shim/cp" <<'SHIM'
#!/bin/bash
/bin/cp "$@" || exit $?
printf '{"result": "ok", "git_head": "changed"}\n' \
  > "$KLAW_CORPUS_SRC_ROOT/corpus-2026-01-02/build_status.json"
SHIM
chmod +x "$TMP/shim/cp"
mkbuild 2026-01-02 ok ggg
check "복사 중 변경 시 실패" 1 env PATH="$TMP/shim:$PATH" \
  KLAW_CORPUS_SRC_ROOT=$SRC KLAW_CORPUS_DEST_ROOT=$DEST bash "$SCRIPT"
check "복사 중 변경 시 기존 게시 유지" 0 grep -qx ddd-longer "$DEST/corpus-2026-01-02/law/marker"

# 12. 동기화 잠금을 못 잡으면 교체하지 않고 다음 실행으로 미룬다
mkbuild 2026-01-02 ok ggg
publish >/dev/null
mkbuild 2026-01-02 ok hhh
LOCK=$TMP/sync.lock
flock "$LOCK" sleep 3 & lockpid=$!
sleep 1
KLAW_CORPUS_SRC_ROOT=$SRC KLAW_CORPUS_DEST_ROOT=$DEST \
  KLAW_SYNC_LOCK=$LOCK KLAW_SYNC_LOCK_WAIT=1 bash "$SCRIPT" >/dev/null
check "잠금 경합 시 기존 게시 유지" 0 grep -qx ggg "$DEST/corpus-2026-01-02/law/marker"
wait $lockpid
KLAW_CORPUS_SRC_ROOT=$SRC KLAW_CORPUS_DEST_ROOT=$DEST \
  KLAW_SYNC_LOCK=$LOCK KLAW_SYNC_LOCK_WAIT=1 bash "$SCRIPT" >/dev/null
check "잠금 해제 뒤 게시" 0 grep -qx hhh "$DEST/corpus-2026-01-02/law/marker"

# 13. 중단된 교체의 .old 잔재는 지워지지 않고 복원된다
mv "$DEST/corpus-2026-01-02" "$DEST/.corpus-2026-01-02.old.999"
publish >/dev/null
check "중단된 교체 잔재 복원" 0 grep -qx hhh "$DEST/corpus-2026-01-02/law/marker"
check "복원 뒤 잔재 없음" 1 ls -d "$DEST"/.corpus-*.old.*

# 14. 같은 크기로 내용만 바뀐 산출물(상태 파일 그대로)도 mtime 지문으로 다시 게시한다
printf 'iii\n' > "$SRC/corpus-2026-01-02/law/marker"  # hhh 와 같은 4바이트
# mtime 해상도가 거친 파일시스템에서도 지문이 달라지도록 명시적으로 옮긴다.
touch -d '2030-01-02 03:04:05' "$SRC/corpus-2026-01-02/law/marker"
publish >/dev/null
check "같은 크기 내용 변경 재게시" 0 grep -qx iii "$DEST/corpus-2026-01-02/law/marker"

# 15. 복사 도중 원본 산출물이 같은 크기로 바뀌면(상태 파일 그대로) 게시를 포기한다
mkbuild 2026-01-02 ok jjj
mkdir -p "$TMP/shim2"
cat > "$TMP/shim2/cp" <<'SHIM'
#!/bin/bash
/bin/cp "$@" || exit $?
printf 'kkk\n' > "$KLAW_CORPUS_SRC_ROOT/corpus-2026-01-02/law/marker"
SHIM
chmod +x "$TMP/shim2/cp"
check "복사 중 같은 크기 변경 시 실패" 1 env PATH="$TMP/shim2:$PATH" \
  KLAW_CORPUS_SRC_ROOT=$SRC KLAW_CORPUS_DEST_ROOT=$DEST bash "$SCRIPT"
check "복사 중 같은 크기 변경 시 기존 게시 유지" 0 grep -qx iii "$DEST/corpus-2026-01-02/law/marker"

# 16. 디렉터리가 아닌 .old 잔재(일반 파일)는 목적지가 없어도 경고하고 지운다
printf 'junk\n' > "$DEST/.corpus-2026-04-01.old.123"
err=$(publish 2>&1 >/dev/null)
check "일반 파일 .old 잔재 정리" 1 test -e "$DEST/.corpus-2026-04-01.old.123"
if printf '%s\n' "$err" | grep -q 'warning: removing non-directory swap residue: .corpus-2026-04-01.old.123'; then
  echo "ok: 비디렉터리 .old 경고"
else
  echo "FAIL: 비디렉터리 .old 경고 (stderr=$err)"; fail=1
fi

# 17. 깨진 심볼릭 링크 .old 잔재도 목적지가 없어도 경고하고 지운다
ln -s /nonexistent/unused "$DEST/.corpus-2026-04-02.old.124"
err=$(publish 2>&1 >/dev/null)
check "깨진 링크 .old 잔재 정리" 1 test -L "$DEST/.corpus-2026-04-02.old.124"
if printf '%s\n' "$err" | grep -q 'warning: removing non-directory swap residue: .corpus-2026-04-02.old.124'; then
  echo "ok: 깨진 링크 .old 경고"
else
  echo "FAIL: 깨진 링크 .old 경고 (stderr=$err)"; fail=1
fi

# 18. 디렉터리를 가리키는 심볼릭 링크 .old 는 복원하지 않고 링크만 지운다
mkdir -p "$TMP/decoy"
ln -s "$TMP/decoy" "$DEST/.corpus-2026-04-03.old.125"
publish >/dev/null
check "디렉터리 링크 .old 잔재 정리" 1 test -L "$DEST/.corpus-2026-04-03.old.125"
check "링크 대상 보존" 0 test -d "$TMP/decoy"
check "링크 대상 복원 안 함" 1 test -e "$DEST/corpus-2026-04-03"

[ $fail -eq 0 ] && echo "ALL OK" || echo "SOME FAILED"
exit $fail

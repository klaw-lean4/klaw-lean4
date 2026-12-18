#!/bin/bash
# klaw-rc-start·apply_oom_server.sh·harden_runner.sh 경계 시험 (#883). 임시 폴더만 쓰고 root·systemd 를 건드리지 않는다.
set -u
HERE=$(cd "$(dirname "$0")/.." && pwd)
RC="$HERE/bin/klaw-rc-start"
OOM="$HERE/root/apply_oom_server.sh"
HARDEN="$HERE/root/harden_runner.sh"
TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT
fail=0
expect_rc() { # $1=설명 $2=기대 종료 코드 $3..=명령
  local desc=$1 want=$2; shift 2
  "$@" >"$TMP/out" 2>&1; local rc=$?
  if [ "$rc" = "$want" ]; then echo "ok: $desc"; else echo "FAIL: $desc (rc=$rc, 기대 $want)"; cat "$TMP/out"; fail=1; fi
}
expect_grep() { # $1=설명 $2=패턴 $3=파일
  if grep -qF -- "$2" "$3"; then echo "ok: $1"; else echo "FAIL: $1 ($2 없음: $3)"; fail=1; fi
}

# klaw-rc-start 인자·설정 경계
expect_rc "rc-start 도움말" 0 bash "$RC" --help
expect_rc "rc-start 알 수 없는 인자" 2 bash "$RC" --bogus
expect_rc "rc-start 도움말+알 수 없는 인자" 2 bash "$RC" --help --bogus
expect_rc "rc-start HOME·설정 없음" 1 env -u HOME -u KLAW_RC_ENV bash "$RC"
mkdir -p "$TMP/confdir" "$TMP/rcdir"
expect_rc "rc-start 설정이 폴더" 1 env KLAW_RC_ENV="$TMP/confdir" bash "$RC"
printf 'RC_DIR=%s\nRC_TMUX=a:b.c\n' "$TMP/rcdir" > "$TMP/bad.env"
expect_rc "rc-start RC_TMUX 콜론·점 거부" 1 env KLAW_RC_ENV="$TMP/bad.env" bash "$RC"

# 가짜 tmux(세션 없음)로 dry-run 명령을 본다: 종료 코드 캡처와 정확 일치 대상
mkdir -p "$TMP/bin"
printf '#!/bin/sh\nexit 1\n' > "$TMP/bin/tmux"; chmod +x "$TMP/bin/tmux"
printf 'RC_DIR=%s\nRC_TMUX=klaw-rc\n' "$TMP/rcdir" > "$TMP/ok.env"
PATH="$TMP/bin:$PATH" KLAW_RC_ENV="$TMP/ok.env" bash "$RC" --dry-run >"$TMP/out" 2>&1; rc=$?
if [ "$rc" = 10 ]; then echo "ok: rc-start dry-run 종료 코드 10"; else echo "FAIL: rc-start dry-run rc=$rc"; cat "$TMP/out"; fail=1; fi
expect_grep "재시작 루프가 종료 코드를 먼저 캡처" 'rc=$?' "$TMP/out"
expect_grep "재시작 루프가 캡처한 코드 출력" '($rc)' "$TMP/out"

# env 접두어가 붙은 실행도 떠 있는 것으로 본다
printf 'RC_DIR=%s\n' "$TMP/rcdir" > "$TMP/env.env"
(cd "$TMP/rcdir" && bash -c 'exec -a "env FOO=1 claude remote-control" sleep 5') &
fake_pid=$!
sleep 0.3
expect_rc "env 접두어 실행 감지" 0 env KLAW_RC_ENV="$TMP/env.env" bash "$RC"
kill "$fake_pid" 2>/dev/null; wait "$fake_pid" 2>/dev/null

# tmux 정확 일치·전체 창 조회는 정적으로 확인한다(실제 tmux 세션을 만들지 않음)
expect_grep "has-session 정확 일치" 'has-session -t "=$RC_TMUX"' "$RC"
expect_grep "list-panes 세션 전체 창" 'list-panes -s -t "=$RC_TMUX"' "$RC"

# apply_oom_server.sh 인자 경계: dry-run·도움말은 root 없이, 알 수 없는 인자는 적용하지 않는다
expect_rc "apply-oom 도움말" 0 bash "$OOM" --help
expect_rc "apply-oom dry-run" 0 bash "$OOM" --dry-run
expect_grep "apply-oom dry-run 계획 출력" '(dry-run) 적용할 내용' "$TMP/out"
expect_rc "apply-oom 알 수 없는 인자" 2 bash "$OOM" --bogus
expect_rc "apply-oom dry-run+알 수 없는 인자" 2 bash "$OOM" --dry-run --bogus
expect_rc "apply-oom 도움말+알 수 없는 인자" 2 bash "$OOM" --help --bogus
expect_grep "oomctl 부재 처리" 'oomctl 이 없어' "$OOM"
expect_grep "check.sh 상대 경로 빌드 판정" 'check\.sh' "$OOM"

# harden_runner.sh 인자 경계
expect_rc "harden 도움말" 0 bash "$HARDEN" --help
expect_rc "harden --mem 값 없음" 2 bash "$HARDEN" --mem
expect_rc "harden --mem 형식 오류" 2 bash "$HARDEN" --mem abc --dry-run
expect_rc "harden --mem 선행 0 거부" 2 bash "$HARDEN" --mem 08G --dry-run
expect_rc "harden --mem 0 거부" 2 bash "$HARDEN" --mem 0 --dry-run
expect_rc "harden --mem 0G 거부" 2 bash "$HARDEN" --mem 0G --dry-run
expect_rc "harden 알 수 없는 인자" 2 bash "$HARDEN" --bogus
expect_rc "harden 도움말+알 수 없는 인자" 2 bash "$HARDEN" --help --bogus
expect_grep "ProtectControlGroups=no 포함" 'ProtectControlGroups=no' "$HARDEN"
expect_grep "root 계정 경고" 'runner 계정이 root' "$HARDEN"
expect_grep "pgrep 부재 시 재시작 안 함" 'pgrep 이 없어 작업 중인지' "$HARDEN"
expect_grep "꺼진 유닛 재시작 안 함" '떠 있지 않아 다시 띄우지' "$HARDEN"

# write_conf 는 중간 단계가 실패하면 임시 파일을 남기지 않는다(chmod 를 가짜로 실패시킨다)
printf '#!/bin/sh\nexit 1\n' > "$TMP/bin/chmod"; chmod +x "$TMP/bin/chmod"
for src in "$OOM" "$HARDEN"; do
  name=$(basename "$src")
  mkdir -p "$TMP/wc-$name"
  sed -n '/^write_conf() {/,/^}/p' "$src" > "$TMP/wc-$name/fn.sh"
  if [ ! -s "$TMP/wc-$name/fn.sh" ]; then
    echo "FAIL: $name write_conf 추출 결과가 비어 있음"; fail=1; continue
  fi
  PATH="$TMP/bin:$PATH" bash -c '. "$1"; printf "x\n" | write_conf "$2"' _ "$TMP/wc-$name/fn.sh" "$TMP/wc-$name/out.conf"; rc=$?
  if [ "$rc" = 0 ]; then
    echo "FAIL: $name write_conf 실패가 성공으로 끝남"; fail=1
  elif [ "$rc" != 1 ]; then
    echo "FAIL: $name write_conf 종료 코드 $rc (기대 1)"; fail=1
  elif [ -e "$TMP/wc-$name/out.conf" ] || compgen -G "$TMP/wc-$name/*.tmp.*" >/dev/null; then
    echo "FAIL: $name write_conf 실패 뒤 파일 잔류"; ls -a "$TMP/wc-$name"; fail=1
  else
    echo "ok: $name write_conf 실패 시 임시 파일 정리"
  fi
done

if [ "$fail" = 0 ]; then echo "root scripts tests ok"; else echo "root scripts tests FAILED"; fi
exit "$fail"

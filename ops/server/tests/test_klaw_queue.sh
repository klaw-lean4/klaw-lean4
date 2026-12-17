#!/usr/bin/env bash
# klaw-queue 시험: 옵션·환경(#176), 끊김(#183), 겹쳐 돌리기와 옛 klaw-queue 와의 공존(#241).
# 실제 무거운 일은 돌리지 않는다: systemd-run 을 가짜로 바꾸고 sleep 만 돌린다.
set -u
HERE="$(cd "$(dirname "$0")" && pwd)"
if [ -n "${KLAW_QUEUE:-}" ]; then
  Q="$KLAW_QUEUE"
elif [ -x "$HERE/../klaw-queue-rs/target/release/klaw-queue" ]; then
  Q="$HERE/../klaw-queue-rs/target/release/klaw-queue"
elif [ -x "$HERE/../klaw-queue-rs/target/debug/klaw-queue" ]; then
  Q="$HERE/../klaw-queue-rs/target/debug/klaw-queue"
else
  Q="$HERE/../bin/klaw-queue"
fi
T="$(mktemp -d)"; trap 'rm -rf "$T"' EXIT
mkdir -p "$T/bin"
cat > "$T/bin/systemd-run" <<'SH2'
#!/usr/bin/env bash
echo "XDG=$XDG_RUNTIME_DIR BUS=$DBUS_SESSION_BUS_ADDRESS ARGS=$*" > "$FAKE_OUT"
while [ "$1" != "--" ]; do shift; done; shift; exec "$@"
SH2
printf '#!/bin/sh\nexit 0\n' > "$T/bin/systemctl"
chmod +x "$T/bin/"*
export PATH="$T/bin:$PATH" QUEUE_LOCK="$T/lock" KLAW_QUEUE_ENV=/dev/null FAKE_OUT="$T/env.txt"
export QUEUE_BUDGET_MEM=1G QUEUE_MEM=1G QUEUE_CPUS=8
fail=0
bad() { echo "FAIL $*"; fail=1; }
reset() { rm -rf "$T"/lock* "$T"/ev; : > "$T/ev"; }
job() { echo "echo s$1 >> $T/ev; sleep $2; echo e$1 >> $T/ev"; }
events() { tr '\n' ' ' < "$T/ev"; }

"$Q" --help 2>/dev/null || bad "--help 종료 코드"
[ ! -e "$T/lock.wait" ] || bad "--help 가 줄에 섬"
"$Q" --bogus true 2>/dev/null; [ $? -eq 2 ] || bad "모르는 옵션"
"$Q" --mem 많이 -- true 2>/dev/null; [ $? -eq 2 ] || bad "잘못된 크기"
env -u XDG_RUNTIME_DIR -u DBUS_SESSION_BUS_ADDRESS "$Q" --name t -- true 2>/dev/null || bad "실행"
grep -q "XDG=/run/user/$(id -u) BUS=unix:path=/run/user/$(id -u)/bus" "$T/env.txt" || bad "환경: $(cat "$T/env.txt")"
XDG_RUNTIME_DIR=/x DBUS_SESSION_BUS_ADDRESS=unix:path=/y "$Q" --mem 64M -- true 2>/dev/null
grep -q "XDG=/x BUS=unix:path=/y" "$T/env.txt" || bad "기존 환경 유지"
grep -q "MemoryMax=67108864 -p MemorySwapMax=0" "$T/env.txt" || bad "메모리 상한"
"$Q" -- sh -c 'exit 7' 2>/dev/null; [ $? -eq 7 ] || bad "종료 코드 전달"
[ "$("$Q" --status)" = "비어 있음" ] || bad "끝난 뒤 상태: $("$Q" --status)"

# 자리가 있으면 겹친다
reset
"$Q" --mem 64M --cpu 1 --name a -- sh -c "$(job a 4)" & "$Q" --mem 64M --cpu 1 --name b -- sh -c "$(job b 4)" 2>/dev/null & wait
case "$(events)" in "sa sb "*|"sb sa "*) ;; *) bad "겹치지 않음: $(events)" ;; esac
# 합이 예산을 넘거나(메모리), 무거운 일끼리거나, 벤치(독점)면 겹치지 않는다
for o in "--mem 600M --name a|--mem 600M --name b" "--mem 64M --name 코퍼스1|--mem 64M --name 코퍼스2" "--mem 64M --name 벤치|--mem 64M --name b" "--mem 64M --name 측정1|--mem 64M --name 측정2"; do
  reset
  # shellcheck disable=SC2086
  "$Q" --cpu 1 ${o%|*} -- sh -c "$(job a 2)" 2>/dev/null & sleep 1
  # shellcheck disable=SC2086
  "$Q" --no-wait --cpu 1 ${o#*|} -- true 2>/dev/null; [ $? -eq 75 ] || bad "--no-wait 가 75 가 아님: $o"
  # shellcheck disable=SC2086
  "$Q" --cpu 1 ${o#*|} -- sh -c "$(job b 0)" 2>/dev/null; wait
  [ "$(events)" = "sa ea sb eb " ] || bad "겹침($o): $(events)"
done
# 감싼 프로세스가 죽어도 일이 끝날 때까지 자리를 차지한다
reset
"$Q" --mem 600M --name a -- sh -c "$(job a 4)" 2>/dev/null & P=$!; sleep 1.5; kill -9 $P; wait 2>/dev/null
"$Q" --mem 600M --name b -- sh -c "$(job b 0)" 2>/dev/null
[ "$(events)" = "sa ea sb eb " ] || bad "주인이 죽은 일과 겹침: $(events)"
# 기다리다 끊기면 일을 돌리지 않고 표를 지운다 (#183)
reset
"$Q" --mem 600M --name a -- sh -c "$(job a 4)" 2>/dev/null & sleep 1
"$Q" --mem 600M --name b -- sh -c "$(job b 0)" 2>/dev/null & P=$!; sleep 1; kill $P; wait $P; [ $? -eq 143 ] || bad "끊김 종료 코드"
[ -z "$(ls "$T/lock.wait")" ] || bad "끊긴 일의 표가 남음"
wait; [ "$(events)" = "sa ea " ] || bad "끊긴 일을 돌림: $(events)"
# 멈춤 표시
echo 시험 > "$T/lock.pause"; "$Q" --no-wait -- true 2>/dev/null; [ $? -eq 75 ] || bad "멈춤 표시를 무시함"; rm "$T/lock.pause"
# 배타 잠금을 쓰는 도구(옛 klaw-queue, 자동 빌드)와 겹치지 않는다
reset
flock "$T/lock" sh -c "$(job x 3)" & sleep 1
"$Q" --mem 64M --name b -- sh -c "$(job b 2)" 2>/dev/null & sleep 4
flock "$T/lock" sh -c "$(job y 0)"; wait
[ "$(events)" = "sx ex sb eb sy ey " ] || bad "배타 잠금과 겹침: $(events)"
# 대기표가 사라져도 기다리는 프로세스가 다시 쓴다, 표 없는 klaw-queue 프로세스는 --status 에 보인다 (#250)
reset
"$Q" --mem 600M --name a -- sh -c "$(job a 6)" 2>/dev/null & sleep 1
"$Q" --mem 600M --name b -- sh -c "$(job b 0)" 2>/dev/null & sleep 1
rm -f "$T"/lock.wait/*; sleep 4
[ -n "$(ls "$T/lock.wait")" ] || bad "사라진 대기표를 다시 쓰지 않음"
"$Q" --status | grep -q "기다림 p5: .* b" || bad "다시 쓴 표가 상태에 없음: $("$Q" --status)"
bash -c 'exec 9<>"$1"; exec -a klaw-queue sleep 5' _ "$T/lock" & S=$!; sleep 0.5
"$Q" --status | grep -q "줄에 없음: pid $S" || bad "표 없는 프로세스를 보여 주지 않음: $("$Q" --status)"
kill $S 2>/dev/null; wait
[ "$(events)" = "sa ea sb eb " ] || bad "다시 쓴 표의 일: $(events)"
# 탄력 일: 비어 있으면 몫이 최대까지 오르고, 작은 일이 오면 줄여 자리를 내주고, 끝나면 다시 오른다 (#259)
reset
export QUEUE_RAISE_SEC=2
"$Q" --elastic 64M --exclusive -- true 2>/dev/null; [ $? -eq 2 ] || bad "--elastic 과 --exclusive 를 함께 받음"
"$Q" --elastic 2G --mem 1G -- true 2>/dev/null; [ $? -eq 2 ] || bad "최소가 최대보다 큼"
"$Q" --elastic 256M --mem 1G --name 코퍼스 -- sh -c 'echo "$KLAW_GRANT" > '"$T/gp"'; echo se >> '"$T/ev"'; sleep 32; echo ee >> '"$T/ev" 2>/dev/null &
mem() { python3 -I -c 'import json,sys; print(int(json.load(open(sys.argv[1]))["mem"]) >> 20)' "$(cat "$T/gp")"; }
until_mem() { for _ in $(seq 60); do [ "$(mem)" = "$1" ] && return; sleep 0.25; done; bad "$2: 몫 $(mem)M, 기대 $1M"; }
sleep 1; until_mem 1024 "빈 줄에서 최대로 오르지 않음"
"$Q" --mem 512M --cpu 1 --name b -- sh -c "$(job b 4)" 2>/dev/null & B=$!
until_mem 512 "작은 일이 왔는데 줄지 않음"
wait $B; [ "$(events)" = "se sb eb " ] || bad "탄력 일 옆에서 돌지 않음: $(events)"
until_mem 1024 "작은 일이 끝난 뒤 다시 오르지 않음"
wait; [ ! -e "$(cat "$T/gp")" ] || bad "끝난 일의 몫 파일이 남음"
"$Q" --name t -- sh -c '[ -z "${KLAW_GRANT:-}" ]' 2>/dev/null || bad "탄력 아닌 일에 몫을 줌"
unset QUEUE_RAISE_SEC
# 슬롯: 자원이 남아도 정한 수까지만 돌고, auto 로 되돌리면 다시 겹친다 (#262)
reset
"$Q" --slots 0 2>/dev/null; [ $? -eq 2 ] || bad "--slots 0 을 받음"
"$Q" --slots 1 > /dev/null
"$Q" --mem 64M --cpu 1 --name a -- sh -c "$(job a 4)" 2>/dev/null & sleep 1
"$Q" --status | grep -q "동시에 1개까지(고정), 지금 1개" || bad "슬롯이 상태에 없음: $("$Q" --status)"
"$Q" --no-wait --mem 64M --cpu 1 --name b -- true 2>/dev/null; [ $? -eq 75 ] || bad "슬롯을 넘겨 돌림"
"$Q" --slots auto > /dev/null
"$Q" --no-wait --mem 64M --cpu 1 --name b -- true 2>/dev/null || bad "auto 로 되돌린 뒤에도 막힘"
wait
# --serial-on-heavy: heavy 가 없으면 병렬, 있으면 순차(최대 1개) (#322)
reset
"$Q" --mem 64M --cpu 1 --serial-on-heavy --name "actions check 1" -- sh -c "$(job a 4)" 2>/dev/null &
"$Q" --mem 64M --cpu 1 --serial-on-heavy --name "actions check 2" -- sh -c "$(job b 4)" 2>/dev/null &
wait
case "$(events)" in "sa sb "*|"sb sa "*) ;; *) bad "--serial-on-heavy 가 heavy 없는데 겹치지 않음: $(events)" ;; esac
reset
"$Q" --mem 64M --cpu 1 --name 코퍼스 -- sh -c "$(job c 6)" 2>/dev/null & sleep 1
"$Q" --mem 64M --cpu 1 --serial-on-heavy --name "actions check 1" -- sh -c "$(job a 3)" 2>/dev/null & sleep 1
"$Q" --no-wait --mem 64M --cpu 1 --serial-on-heavy --name "actions check 2" -- true 2>/dev/null
[ $? -eq 75 ] || bad "heavy 중 --serial-on-heavy 두 번째가 75 가 아님"
"$Q" --mem 64M --cpu 1 --serial-on-heavy --name "actions check 2" -- sh -c "$(job b 0)" 2>/dev/null
wait
case "$(events)" in *"sa "*"ea "*"sb "*"eb "*) ;; *) bad "heavy 중 --serial-on-heavy 가 순차로 돌지 않음: $(events)" ;; esac
# Rust OS-Wide 기능: --bypass (일시정지·예산 초과 무시 즉시 실행), --lane, --status --json, --rebalance, --pause/--resume (#334)
if "$Q" --help 2>&1 | grep -q -- --bypass; then
  reset
  "$Q" --pause "긴급 테스트" >/dev/null
  "$Q" --no-wait -- true 2>/dev/null; [ $? -eq 75 ] || bad "--pause 후 일반 작업이 75 가 아님"
  "$Q" --bypass --mem 64M --name "긴급 핫픽스" -- sh -c "$(job bp 0)" 2>/dev/null || bad "--bypass 가 --pause 에서 실패"
  [ "$(events)" = "sbp ebp " ] || bad "--bypass 실행 이벤트 이상: $(events)"
  "$Q" --resume >/dev/null
  # 예산 가득 찬 상태에서도 --bypass 는 즉시 실행된다
  reset
  "$Q" --mem 900M --cpu 1 --lane background --name "백그라운드" -- sh -c "$(job bg 4)" 2>/dev/null & sleep 1
  "$Q" --bypass --mem 512M --cpu 1 --name "긴급복구" -- sh -c "$(job em 0)" 2>/dev/null || bad "예산 가득 시 --bypass 실패"
  wait
  case "$(events)" in "sbg sem eem ebg "*) ;; *) bad "--bypass 가 대기 없이 먼저 실행되지 않음: $(events)" ;; esac
  # --status --json 및 --rebalance
  reset
  "$Q" --status --json | python3 -I -c 'import json,sys; d=json.load(sys.stdin); assert d["engine"]=="klaw-queue-rs" and "psi" in d and "load" in d and "slots" in d' || bad "--status --json 형식 오류"
  "$Q" --rebalance >/dev/null || bad "--rebalance 실패"
  # #243: --key 중복 합치기 + 결과 캐시 + --wait (inotify) + --notify
  reset
  "$Q" --mem 64M --cpu 1 --key "check@abc123" --name "check1" -- sh -c "echo run >> $T/ev; sleep 2; exit 3" 2>/dev/null &
  P1=$!
  sleep 0.4
  "$Q" --mem 64M --cpu 1 --no-wait --key "check@abc123" --name "check-nw" -- sh -c "echo nw >> $T/ev" 2>/dev/null
  [ $? -eq 75 ] || bad "--key 진행 중 --no-wait 가 75 가 아님"
  "$Q" --mem 64M --cpu 1 --key "check@abc123" --name "check2" -- sh -c "echo dup >> $T/ev; exit 0" 2>/dev/null &
  P2=$!
  "$Q" --wait "check@abc123" > "$T/wait_out.json" 2>/dev/null &
  PW=$!
  wait $P1; RC1=$?
  wait $P2; RC2=$?
  wait $PW; RCW=$?
  [ "$RC1" -eq 3 ] && [ "$RC2" -eq 3 ] && [ "$RCW" -eq 3 ] || bad "--key/--wait 종료 코드 불일치: $RC1 $RC2 $RCW"
  [ "$(events)" = "run " ] || bad "--key 가 중복 실행을 막지 못함: $(events)"
  python3 -I -c 'import json,sys; d=json.load(open(sys.argv[1])); assert d["key"]=="check@abc123" and d["rc"]==3' "$T/wait_out.json" || bad "--wait JSON 출력 이상"
  # 캐시 히트: 같은 키 재호출 시 실행하지 않고 저장된 rc 반환
  "$Q" --mem 64M --cpu 1 --key "check@abc123" --name "check3" -- sh -c "echo rerun >> $T/ev; exit 0" 2>/dev/null
  [ $? -eq 3 ] || bad "--key 캐시 히트 종료 코드 이상"
  [ "$(events)" = "run " ] || bad "--key 캐시 히트인데 명령을 다시 돌림: $(events)"
  # --notify: QUEUE_NOTIFY_CMD 로 종료 알림 전달
  reset
  QUEUE_NOTIFY_CMD="printf '%s|%s|%s' \"\$KLAW_NOTIFY_NAME\" \"\$KLAW_NOTIFY_RC\" \"\$KLAW_NOTIFY_KEY\" > $T/notify.txt" \
    "$Q" --mem 64M --cpu 1 --key "notify@1" --name "알림시험" --notify -- sh -c "exit 5" 2>/dev/null
  [ $? -eq 5 ] || bad "--notify 가 작업 종료 코드를 바꿈"
  [ "$(cat "$T/notify.txt")" = "알림시험|5|notify@1" ] || bad "--notify 내용 이상: $(cat "$T/notify.txt" 2>/dev/null)"
  # #509: 실행 중 빌드 로그 캡처(log_tail), stdout/stderr 분리, 비밀 마스킹, 실패 last_log, --no-log-capture, --log 폴백
  reset
  "$Q" --mem 64M --cpu 1 --name "live-log-test" -- sh -c '
    printf "\033[32m[1 parse]\033[0m step one\n"
    printf "token %s%s\n" "ghp_" "0123456789abcdef0123456789" >&2
    printf "[2 check] running\n"
    sleep 3
    printf "stdout-final\n"
    printf "stderr-final\n" >&2
  ' >"$T/cap.out" 2>"$T/cap.err" &
  PL=$!
  sleep 1.6
  "$Q" --status --json > "$T/live.json"
  python3 -I -c '
import json, sys
d = json.load(open(sys.argv[1]))
assert len(d["running"]) == 1, d["running"]
tail = d["running"][0].get("log_tail", [])
joined = "\n".join(tail)
assert "[1 parse] step one" in joined, tail
assert "[2 check] running" in joined, tail
assert "\x1b" not in joined, tail
assert "0123456789abcdef" not in joined and "ghp_[REDACTED]" in joined, tail
' "$T/live.json" || bad "실행 중 log_tail 검증 실패: $(cat "$T/live.json")"
  "$Q" --status | grep -q "최근 로그:" || bad "텍스트 --status 에 최근 로그 없음: $("$Q" --status)"
  wait $PL || bad "live-log-test 종료 코드 이상"
  grep -q "stdout-final" "$T/cap.out" && ! grep -q "stderr-final" "$T/cap.out" || bad "stdout 분리 손상: $(cat "$T/cap.out")"
  grep -q "stderr-final" "$T/cap.err" && ! grep -q "stdout-final" "$T/cap.err" || bad "stderr 분리 손상: $(cat "$T/cap.err")"
  [ -z "$(ls "$T/lock.run"/*.log 2>/dev/null)" ] || bad "종료 뒤 .log 파일이 남음"
  # 실패 작업은 done.last_log 에 마지막 줄을 남긴다
  "$Q" --mem 64M --cpu 1 --name "fail-log-test" -- sh -c 'echo "fatal: compile error at line 7" >&2; exit 42' 2>/dev/null
  [ $? -eq 42 ] || bad "fail-log-test 종료 코드 이상"
  "$Q" --status --json | python3 -I -c '
import json, sys
d = json.load(sys.stdin)
f = [x for x in d["done"] if x["name"] == "fail-log-test"]
assert f and f[0]["rc"] == 42 and "fatal: compile error at line 7" in f[0].get("last_log", ""), f
' || bad "실패 작업 last_log 누락"
  # --no-log-capture + --log 파일 폴백
  reset
  "$Q" --mem 64M --cpu 1 --no-log-capture --log "$T/ext.log" --name "fallback-log-test" -- sh -c '
    printf "[file-step] written to log file\n" > "'"$T/ext.log"'"
    sleep 2.5
  ' 2>/dev/null &
  PF=$!
  sleep 1.2
  "$Q" --status --json | python3 -I -c '
import json, sys
d = json.load(sys.stdin)
assert len(d["running"]) == 1, d["running"]
tail = d["running"][0].get("log_tail", [])
assert any("[file-step] written to log file" in x for x in tail), tail
' || bad "--log 폴백 log_tail 검증 실패"
  wait $PF || bad "fallback-log-test 종료 코드 이상"
  # 부모 파이프 조기 종료(BrokenPipe) 시에도 자식 작업이 64KiB 파이프 버퍼에서 멈추거나 SIGPIPE로 죽지 않고 완주
  reset
  "$Q" --mem 64M --cpu 1 --name "broken-pipe-test" -- python3 -I -c '
import sys, pathlib
for i in range(2500):
    sys.stdout.write(f"line-{i:04d}-" + ("x" * 70) + "\n")
sys.stdout.flush()
pathlib.Path(sys.argv[1]).write_text("completed\n", encoding="utf-8")
' "$T/bp_done" 2>/dev/null | head -n 1 > "$T/bp_head"
  [ "$(cat "$T/bp_done" 2>/dev/null)" = "completed" ] || bad "부모 BrokenPipe 시 자식 작업이 끝까지 돌지 못함"
  [ -z "$(ls "$T/lock.run"/*.log 2>/dev/null)" ] || bad "BrokenPipe 시험 뒤 .log 파일이 남음"
fi
# user systemd bus 없음(linger 꺼짐 등): systemd-run 없이 직접 실행 폴백하고 종료 코드·정리 유지
reset
mkdir -p "$T/nobus"
printf '#!/bin/sh\necho "Failed to connect to bus: No such file or directory" >&2\nexit 1\n' > "$T/nobus/systemctl"
printf '#!/bin/sh\necho "SHOULD_NOT_CALL_SYSTEMD_RUN" >&2\nexit 99\n' > "$T/nobus/systemd-run"
chmod +x "$T/nobus/"*
PATH="$T/nobus:$PATH" "$Q" --mem 64M --name "nobus-test" -- sh -c "exit 9" 2>"$T/nobus.err"
[ $? -eq 9 ] || bad "user bus 없음 폴백 종료 코드 이상"
grep -q "cgroup scope 없이 직접 실행" "$T/nobus.err" || bad "user bus 없음 경고 누락: $(cat "$T/nobus.err")"
[ "$("$Q" --status)" = "비어 있음" ] || bad "user bus 없음 폴백 뒤 상태: $("$Q" --status)"
[ $fail -eq 0 ] && echo "klaw-queue 시험 ok"
exit $fail

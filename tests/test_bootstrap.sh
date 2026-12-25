#!/usr/bin/env bash
# bootstrap.sh 단위 테스트: 가짜 repo 루트와 가짜 도구로 분기를 검증한다.
set -u
SRC="$(cd "$(dirname "$0")/.." && pwd)/scripts/bootstrap.sh"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT
mkdir -p "$TMP/repo/scripts" "$TMP/repo/lean" "$TMP/bin"
cp "$SRC" "$TMP/repo/scripts/bootstrap.sh"
printf '[toolchain]\nchannel = "1.100.1"\n' > "$TMP/repo/rust-toolchain.toml"
printf 'leanprover/lean4:v4.35.0\n' > "$TMP/repo/lean/lean-toolchain"

# 가짜 도구: 버전 출력과 호출 기록만 남긴다.
for t in git gcc jq curl python3 cargo rustc lake; do
  cat > "$TMP/bin/$t" <<EOF
#!/usr/bin/env bash
echo "$t \$*" >> "$TMP/calls.log"
if [ "\$1" = "--version" ]; then echo "$t 1.100.1"; fi
exit 0
EOF
  chmod +x "$TMP/bin/$t"
done
# rustc --version 형식 맞추기
cat > "$TMP/bin/rustc" <<EOF
#!/usr/bin/env bash
echo "rustc 1.100.1 (fake)"
EOF
chmod +x "$TMP/bin/rustc"

pass=0; fail=0
check() { # $1=이름 $2=기대 종료코드 $3=실제 종료코드
  if [ "$2" = "$3" ]; then pass=$((pass+1)); echo "ok - $1";
  else fail=$((fail+1)); echo "FAIL - $1 (기대 $2, 실제 $3)"; fi
}

run() { PATH="$TMP/bin:/usr/bin:/bin" bash "$TMP/repo/scripts/bootstrap.sh" "$@" >"$TMP/out.log" 2>&1; echo $?; }

check "check-only 통과" 0 "$(run --check-only)"
check "기본 모드 통과" 0 "$(run)"
grep -q "cargo build --locked --workspace" "$TMP/calls.log" && check "빌드 호출" 0 0 || check "빌드 호출" 0 1
grep -q "cargo test --locked --workspace" "$TMP/calls.log" && check "테스트 호출" 0 0 || check "테스트 호출" 0 1
check "알 수 없는 인자 거부" 2 "$(run --bogus)"
check "help" 0 "$(run --help)"
# --help 는 사용법만 출력해야 한다: 빈 출력·내부 코드(set -euo 등) 노출 금지.
grep -q "bash scripts/bootstrap.sh --full" "$TMP/out.log" && check "help 사용법 출력" 0 0 || check "help 사용법 출력" 0 1
grep -q "bash scripts/bootstrap.sh --check-only" "$TMP/out.log" && check "help check-only 안내" 0 0 || check "help check-only 안내" 0 1
grep -q "하나만 지정" "$TMP/out.log" && check "help 모드 플래그 안내" 0 0 || check "help 모드 플래그 안내" 0 1
if grep -q "set -euo" "$TMP/out.log"; then check "help 내부 코드 비노출" 0 1; else check "help 내부 코드 비노출" 0 0; fi

# 모드 플래그 충돌은 조용한 last-wins 가 아니라 종료 코드 2로 거부한다.
check "모드 플래그 충돌 거부" 2 "$(run --deps --check-only)"
grep -q "하나만 지정" "$TMP/out.log" && check "충돌 거부 안내" 0 0 || check "충돌 거부 안내" 0 1
check "모드 플래그 충돌 거부(full/deps)" 2 "$(run --full --deps)"
check "같은 모드 플래그 반복 허용" 0 "$(run --check-only --check-only)"

# 최소 PATH (시스템 도구·rustup 가리기) 준비
mkdir -p "$TMP/minbin"
for t in bash uname sed head awk dirname pwd cat ls; do ln -sf "$(command -v $t)" "$TMP/minbin/$t" 2>/dev/null; done
run_min() { PATH="$TMP/bin:$TMP/minbin" bash "$TMP/repo/scripts/bootstrap.sh" "$@" >"$TMP/out.log" 2>&1; echo $?; }

# python3 누락 시 설치 안내에 python3 가 포함돼야 한다.
rm "$TMP/bin/python3"
check "python3 누락 시 실패" 1 "$(run_min --check-only)"
grep -q "없음 python3" "$TMP/out.log" && check "python3 누락 안내" 0 0 || check "python3 누락 안내" 0 1
case "$(uname -s)" in
  Linux) grep -q "apt install git gcc jq curl python3" "$TMP/out.log" && check "python3 설치 명령 안내" 0 0 || check "python3 설치 명령 안내" 0 1 ;;
  Darwin) grep -q "brew install git jq curl python3" "$TMP/out.log" && check "python3 설치 명령 안내" 0 0 || check "python3 설치 명령 안내" 0 1 ;;
esac
cat > "$TMP/bin/python3" <<EOF
#!/usr/bin/env bash
echo "python3 \$*" >> "$TMP/calls.log"
if [ "\$1" = "--version" ]; then echo "python3 1.100.1"; fi
exit 0
EOF
chmod +x "$TMP/bin/python3"

# rustc 판 불일치(rustup 없음): 안내와 함께 실패해야 한다.
cat > "$TMP/bin/rustc" <<'EOS'
#!/usr/bin/env bash
echo "rustc 1.80.0 (fake)"
EOS
chmod +x "$TMP/bin/rustc"
check "rustc 판 불일치 시 실패" 1 "$(run_min --check-only)"
grep -q "다릅니다" "$TMP/out.log" && check "rustc 불일치 안내" 0 0 || check "rustc 불일치 안내" 0 1

# rustc --version 자체가 실패해도 pipefail 무음 종료가 아니라 안내가 나와야 한다.
cat > "$TMP/bin/rustc" <<'EOS'
#!/usr/bin/env bash
exit 1
EOS
chmod +x "$TMP/bin/rustc"
check "rustc --version 실패 시 실패" 1 "$(run_min --check-only)"
grep -q "확인할 수 없습니다" "$TMP/out.log" && check "rustc 실패 안내 출력" 0 0 || check "rustc 실패 안내 출력" 0 1
cat > "$TMP/bin/rustc" <<'EOS'
#!/usr/bin/env bash
echo "rustc 1.100.1 (fake)"
EOS
chmod +x "$TMP/bin/rustc"

# --deps 분기: install-deps.sh 를 실제로 호출해야 한다.
cat > "$TMP/repo/scripts/install-deps.sh" <<EOF
#!/usr/bin/env bash
echo "install-deps-called" >> "$TMP/calls.log"
EOF
check "deps 모드 통과" 0 "$(run --deps)"
grep -q "install-deps-called" "$TMP/calls.log" && check "deps 설치 호출" 0 0 || check "deps 설치 호출" 0 1

# --full 분기: lake 빌드와 check.sh 전체 게이트를 실제로 호출해야 한다.
mkdir -p "$TMP/repo/pilot"
cat > "$TMP/repo/scripts/check.sh" <<EOF
#!/usr/bin/env bash
echo "check-called" >> "$TMP/calls.log"
EOF
check "full 모드 통과" 0 "$(run --full)"
grep -q "lake build" "$TMP/calls.log" && check "full lake 빌드 호출" 0 0 || check "full lake 빌드 호출" 0 1
grep -q "check-called" "$TMP/calls.log" && check "full check.sh 호출" 0 0 || check "full check.sh 호출" 0 1

# 이 테스트 자체가 scripts/check.sh 에 배선돼 있어야 한다 (CI 미배선 방지).
REAL_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
grep -qx "bash tests/test_bootstrap.sh" "$REAL_ROOT/scripts/check.sh" && check "check.sh 배선" 0 0 || check "check.sh 배선" 0 1

# 도구 누락: jq 제거 시 안내와 함께 실패해야 한다 (침묵 통과 금지).
rm "$TMP/bin/jq"
# 시스템 jq가 있으면 PATH에서 가려야 하므로 최소 PATH로 실행
mkdir -p "$TMP/minbin"
for t in bash uname sed head awk printf dirname pwd cat ls; do ln -sf "$(command -v $t)" "$TMP/minbin/$t" 2>/dev/null; done
PATH="$TMP/bin:$TMP/minbin" bash "$TMP/repo/scripts/bootstrap.sh" --check-only >"$TMP/out.log" 2>&1
check "도구 누락 시 실패" 1 "$?"
grep -q "jq" "$TMP/out.log" && check "누락 안내 출력" 0 0 || check "누락 안내 출력" 0 1

echo "pass=$pass fail=$fail"
[ "$fail" -eq 0 ]

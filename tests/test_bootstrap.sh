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

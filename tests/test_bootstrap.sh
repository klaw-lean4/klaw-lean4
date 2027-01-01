#!/usr/bin/env bash
# bootstrap.sh 단위 테스트: 가짜 repo 루트와 가짜 도구로 분기를 검증한다.
set -u
SRC="$(cd "$(dirname "$0")/.." && pwd)/scripts/bootstrap.sh"
# mktemp 실패·빈 경로·비디렉터리를 검사하지 않으면 TMP 가 비거나 잘못돼 "$TMP/repo/..." 가 /repo/... 절대경로나 비디렉터리 대상이 된다 (#917).
TMP="$(mktemp -d)" || { echo "FAIL: mktemp 실패" >&2; exit 1; }
[ -n "$TMP" ] || { echo "FAIL: mktemp 가 빈 경로를 냄" >&2; exit 1; }
[ -d "$TMP" ] || { echo "FAIL: mktemp 경로가 디렉터리가 아님: $TMP" >&2; exit 1; }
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

# --help 는 헤더 주석 블록만 출력해야 한다: 줄 번호에 결합하면 주석이 늘 때 사용법이
# 잘리고 줄 때 내부 코드(set -euo pipefail)가 새어 나온다.
cp "$TMP/repo/scripts/bootstrap.sh" "$TMP/bootstrap.sh.orig"
{ sed -n '1p' "$TMP/bootstrap.sh.orig"; echo '# 추가 헤더 주석'; sed -n '2,$p' "$TMP/bootstrap.sh.orig"; } > "$TMP/repo/scripts/bootstrap.sh"
check "help 헤더 증가 시 통과" 0 "$(run --help)"
grep -q "빌드 범위 밖" "$TMP/out.log" && check "help 헤더 증가 시 사용법 끝까지" 0 0 || check "help 헤더 증가 시 사용법 끝까지" 0 1
if grep -q "set -euo" "$TMP/out.log"; then check "help 헤더 증가 시 내부 코드 비노출" 0 1; else check "help 헤더 증가 시 내부 코드 비노출" 0 0; fi
sed '9d' "$TMP/bootstrap.sh.orig" > "$TMP/repo/scripts/bootstrap.sh"
check "help 헤더 감소 시 통과" 0 "$(run --help)"
grep -q "빌드 범위 밖" "$TMP/out.log" && check "help 헤더 감소 시 사용법 끝까지" 0 0 || check "help 헤더 감소 시 사용법 끝까지" 0 1
if grep -q "set -euo" "$TMP/out.log"; then check "help 헤더 감소 시 내부 코드 비노출" 0 1; else check "help 헤더 감소 시 내부 코드 비노출" 0 0; fi
cp "$TMP/bootstrap.sh.orig" "$TMP/repo/scripts/bootstrap.sh"

# 루트 외 디렉터리에서 상대 경로로 --help/-h 를 호출해도 cd "$ROOT" 뒤에 자기 파일을 열어 출력해야 한다.
(cd "$TMP/repo/scripts" && PATH="$TMP/bin:/usr/bin:/bin" bash bootstrap.sh --help >"$TMP/out.log" 2>&1)
check "help scripts 디렉터리 상대경로 통과" 0 "$?"
grep -q "bash scripts/bootstrap.sh --full" "$TMP/out.log" && check "help scripts 상대경로 사용법 출력" 0 0 || check "help scripts 상대경로 사용법 출력" 0 1
(cd "$TMP" && PATH="$TMP/bin:/usr/bin:/bin" bash repo/scripts/bootstrap.sh -h >"$TMP/out.log" 2>&1)
check "help 상위 디렉터리 상대경로 통과" 0 "$?"
if grep -q "set -euo" "$TMP/out.log"; then check "help 상대경로 내부 코드 비노출" 0 1; else check "help 상대경로 내부 코드 비노출" 0 0; fi

# 모드 플래그 충돌은 조용한 last-wins 가 아니라 종료 코드 2로 거부한다.
check "모드 플래그 충돌 거부" 2 "$(run --deps --check-only)"
grep -q "하나만 지정" "$TMP/out.log" && check "충돌 거부 안내" 0 0 || check "충돌 거부 안내" 0 1
check "모드 플래그 충돌 거부(full/deps)" 2 "$(run --full --deps)"
check "같은 모드 플래그 반복 허용" 0 "$(run --check-only --check-only)"

# 최소 PATH (시스템 도구·rustup 가리기) 준비
mkdir -p "$TMP/minbin"
for t in bash uname sed head awk dirname pwd cat ls; do p="$(command -v "$t")"; case "$p" in /*) ln -sf "$p" "$TMP/minbin/$t" 2>/dev/null ;; esac; done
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

# rust-toolchain.toml 을 읽지 못하면 채널 비교를 건너뛰고 통과해서는 안 된다 (INV-03).
mv "$TMP/repo/rust-toolchain.toml" "$TMP/repo/rust-toolchain.toml.bak"
cat > "$TMP/bin/rustc" <<'EOS'
#!/usr/bin/env bash
exit 1
EOS
chmod +x "$TMP/bin/rustc"
check "rust-toolchain.toml 부재 시 실패" 1 "$(run_min --check-only)"
grep -q "rust-toolchain.toml" "$TMP/out.log" && check "toolchain 부재 안내" 0 0 || check "toolchain 부재 안내" 0 1
printf '[toolchain]\n' > "$TMP/repo/rust-toolchain.toml"
check "toolchain channel 누락 시 실패" 1 "$(run_min --check-only)"
grep -q "rust-toolchain.toml" "$TMP/out.log" && check "channel 누락 안내" 0 0 || check "channel 누락 안내" 0 1
mv "$TMP/repo/rust-toolchain.toml.bak" "$TMP/repo/rust-toolchain.toml"

# rustup 이 있어도 설치 후 rustc 가 채널을 보고하지 못하면 통과하면 안 된다.
cat > "$TMP/bin/rustup" <<EOF
#!/usr/bin/env bash
echo "rustup \$*" >> "$TMP/calls.log"
exit 0
EOF
chmod +x "$TMP/bin/rustup"
check "rustup 설치 후 rustc 미확인 시 실패" 1 "$(run_min --check-only)"
grep -q "rustup toolchain install 1.100.1" "$TMP/calls.log" && check "rustup 설치 호출" 0 0 || check "rustup 설치 호출" 0 1
grep -q "rustup 설치 후에도" "$TMP/out.log" && check "rustup 설치 후 미확인 안내" 0 0 || check "rustup 설치 후 미확인 안내" 0 1

cat > "$TMP/bin/rustup" <<EOF
#!/usr/bin/env bash
echo "rustup \$*" >> "$TMP/calls.log"
printf '#!/usr/bin/env bash\necho "rustc 1.100.1 (fake)"\n' > "$TMP/bin/rustc"
chmod +x "$TMP/bin/rustc"
exit 0
EOF
chmod +x "$TMP/bin/rustup"
check "rustup 자동 설치 후 통과" 0 "$(run_min --check-only)"
rm -f "$TMP/bin/rustup"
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

# README Docker 절은 이미지에서 scripts/check.sh 를 돌리고, check.sh 9단계의
# tests/test_pr_governance_workflow.sh 는 python3 를 요구한다. apt 목록에서
# python3 가 빠지면 Docker 빠른 시작이 실패한다. 버전 고정 형태(python3=버전, #921)도 설치로 인정한다.
docker_apt=$(awk '/^RUN apt-get update/{f=1} f{gsub(/\\$/, " "); printf "%s ", $0} f && /rm -rf \/var\/lib\/apt\/lists/{exit}' "$REAL_ROOT/Dockerfile")
case " $docker_apt " in
  *" python3 "*|*" python3="*) check "Dockerfile python3 설치" 0 0 ;;
  *) check "Dockerfile python3 설치" 0 1 ;;
esac

# 도구 누락: jq 제거 시 안내와 함께 실패해야 한다 (침묵 통과 금지).
rm "$TMP/bin/jq"
# 시스템 jq가 있으면 PATH에서 가려야 하므로 최소 PATH로 실행
mkdir -p "$TMP/minbin"
for t in bash uname sed head awk printf dirname pwd cat ls; do p="$(command -v "$t")"; case "$p" in /*) ln -sf "$p" "$TMP/minbin/$t" 2>/dev/null ;; esac; done
PATH="$TMP/bin:$TMP/minbin" bash "$TMP/repo/scripts/bootstrap.sh" --check-only >"$TMP/out.log" 2>&1
check "도구 누락 시 실패" 1 "$?"
grep -q "jq" "$TMP/out.log" && check "누락 안내 출력" 0 0 || check "누락 안내 출력" 0 1

# jq 복구 후 macOS gcc=clang 'Configured with:' 접두 라인 필터 및 minbin 순환 심링크 방지 검증
printf '#!/usr/bin/env bash
[ "$1" = "--version" ] && echo "jq-1.7"
exit 0
' > "$TMP/bin/jq"
chmod +x "$TMP/bin/jq"
cat > "$TMP/bin/gcc" <<'EOF'
#!/usr/bin/env bash
if [ "$1" = "--version" ]; then
  echo "Configured with: --prefix=/Library/Developer/CommandLineTools/usr"
  echo "Apple clang version 16.0.0 (clang-1600.0.26.3)"
fi
exit 0
EOF
chmod +x "$TMP/bin/gcc"
check "macOS gcc Configured with 필터 통과" 0 "$(run_min --check-only)"
grep -q "ok   gcc (Apple clang version 16.0.0" "$TMP/out.log" && check "macOS gcc 실제 버전 줄 출력" 0 0 || check "macOS gcc 실제 버전 줄 출력" 0 1
grep -q "Configured with" "$TMP/out.log" && check "macOS gcc Configured with 제외" 0 1 || check "macOS gcc Configured with 제외" 0 0

bad_link=0
for b in printf pwd; do
  if [ -L "$TMP/minbin/$b" ]; then
    target="$(readlink "$TMP/minbin/$b")"
    case "$target" in /*) ;; *) bad_link=1 ;; esac
  fi
done
check "minbin 빌트인 순환 심링크 방지" 0 "$bad_link"

# mktemp 가드 음성 대조(INV-10): PATH 앞에 가짜 mktemp 를 두고 이 스크립트를
# 자식 모드로 다시 불러 mktemp 실패·빈 경로·비디렉터리에서 가드가 각각의 진단으로
# 산출물을 만들기 전에 fail-closed 하고 기존 파일을 훼손하지 않는지 확인한다.
# 이 대조가 없으면 가드를 지우거나 약화해도 어떤 시험도 실패하지 않는다. 자식 인자는 재귀를 막는다.
if [ "${1:-}" != "--mktemp-negative-control-child" ]; then
  : > "$TMP/not-a-dir"
  for mode in fail empty nondir; do
    stub="$TMP/mktemp-stub-$mode"
    mkdir -p "$stub"
    case "$mode" in
      fail) printf '%s\n' '#!/usr/bin/env bash' 'exit 1' > "$stub/mktemp" ;;
      empty) printf '%s\n' '#!/usr/bin/env bash' 'exit 0' > "$stub/mktemp" ;;
      nondir) printf '%s\n' '#!/usr/bin/env bash' 'printf "%s\n" "$MKTEMP_STUB_NONDIR"' > "$stub/mktemp" ;;
    esac
    chmod +x "$stub/mktemp"
    out=$(MKTEMP_STUB_NONDIR="$TMP/not-a-dir" PATH="$stub:$PATH" bash "${BASH_SOURCE[0]}" --mktemp-negative-control-child 2>&1)
    rc=$?
    check "mktemp $mode 음성 대조 거부" 1 "$rc"
    case "$mode" in
      fail) want='FAIL: mktemp 실패' ;;
      empty) want='FAIL: mktemp 가 빈 경로를 냄' ;;
      nondir) want="FAIL: mktemp 경로가 디렉터리가 아님: $TMP/not-a-dir" ;;
    esac
    grep -Fq -- "$want" <<<"$out" && check "mktemp $mode 가드 진단" 0 0 || check "mktemp $mode 가드 진단" 0 1
  done
  [ -f "$TMP/not-a-dir" ] && check "mktemp nondir 기존 파일 보존" 0 0 || check "mktemp nondir 기존 파일 보존" 0 1
fi

echo "pass=$pass fail=$fail"
[ "$fail" -eq 0 ]

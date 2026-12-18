---
title: 설치와 빠른 시작
description: >-
  klaw-lean4를 리눅스에서 설치하는 법. 컨테이너 이미지 또는 install.sh로 Rust와 Lean 4 툴체인을 준비하고,
  견본으로 끝에서 끝까지 돌린 뒤 법령 원문 스냅샷으로 전체 빌드를 돌립니다.
permalink: /install/
---

# 설치와 빠른 시작

지금은 리눅스(x86_64)만 지원합니다. Lean 판은 `lean/lean-toolchain`과 `lean/lake-manifest.json`이 정하고, Rust는 `scripts/install.sh`가 rustup으로 준비합니다.

## 1. 컨테이너로

설치 없이 바로 돌려 볼 수 있습니다. 이미지 안에서 `scripts/check.sh`가 돌고 마지막 줄에 `CHECK OK`가 나오면 됩니다.

```bash
docker pull ghcr.io/klaw-lean4/klaw-lean4:<버전>
docker run --rm ghcr.io/klaw-lean4/klaw-lean4:<버전>
```

## 2. 원본 묶음이나 클론으로

필요한 것은 gcc(C 표준 라이브러리 헤더 포함), jq, git, tar이고, rustup·elan이 없으면 받을 curl(CA 인증서 포함)도 필요합니다. Debian·Ubuntu라면 `gcc libc6-dev jq git curl ca-certificates tar` 패키지입니다.

```bash
git clone https://github.com/klaw-lean4/klaw-lean4.git
cd klaw-lean4
bash scripts/install.sh --check
export PATH="$HOME/.cargo/bin:$HOME/.elan/bin:$PATH"
```

`install.sh`는 시스템 패키지와 셸 설정 파일을 건드리지 않고 사용자 폴더의 rustup(`~/.rustup`, `~/.cargo`)과 elan(`~/.elan`)에만 설치한 뒤 Rust 워크스페이스와 Lean 커널을 빌드합니다. 이후 현재 셸에서 `lake` 등을 바로 쓰려면 위처럼 `PATH`를 잡아 둡니다. `--check`를 주면 끝에 전체 검사를 돌립니다.

## 3. 견본으로 끝에서 끝까지

저장소에는 시험용으로 손으로 쓴 가짜 법령 XML만 들어 있습니다(`tests/samples/`). 이것으로 원문 → Lean 전 과정을 돌려 볼 수 있습니다.

```bash
rust/target/release/klaw-build all --raw tests/samples/sample --out /tmp/kx
(cd /tmp/kx/lean && lake build)
```

발견을 검토 카드로 보거나 두 실행을 비교하려면 다음을 씁니다.

```bash
rust/target/release/klaw-tools render-review --build /tmp/kx --out /tmp/kx/REVIEW_CARDS.md
rust/target/release/klaw-tools render-review --diff /tmp/old /tmp/kx --out /tmp/diff.md
```

## 4. 실제 법령으로

법령 원문은 저장소와 릴리스에 들어 있지 않습니다. law.go.kr Open API 인증키(OC)를 직접 받아 수집기로 스냅샷을 내려받습니다. 방법은 [scripts/fetch/README.md]({{ site.repo_url }}/blob/main/scripts/fetch/README.md)에 있습니다. 인증키는 환경변수나 명령행 인자로만 넘기고 파일로 남기지 않습니다.

```bash
rust/target/release/klaw-build full --snap <스냅샷 폴더> --out <출력 폴더> --jobs 4 --lake --detc

# 컨테이너에서
docker run --rm -v <스냅샷>:/snap:ro -v <출력>:/out ghcr.io/klaw-lean4/klaw-lean4:<버전> \
  rust/target/release/klaw-build full --snap /snap --out /out --jobs 4 --lake --detc
```

전체 빌드는 메모리를 많이 씁니다. 자치법규 의미 단계 기준으로 작업 하나에 약 6GB가 들어서, `--jobs`는 남은 메모리에 맞춰 정합니다. 여러 사람이 쓰는 서버라면 메모리 상한을 걸고, 다른 전체 빌드와 동시에 돌리지 않습니다.

## 문제가 생기면

- `CHECK OK`가 나오지 않으면 `CHECK_JOBS=1 CHECK_KEEP_TMP=1 bash scripts/check.sh`로 하나씩 돌리고 남은 임시 로그를 봅니다.
- 설치나 결과가 문서와 다르면 [이슈]({{ site.repo_url }}/issues)에 명령과 마지막 줄을 붙여 알려 주세요. 로그에 있는 로컬 경로와 인증키는 지우고 붙입니다.

<section class="en-summary" lang="en">
<h2>English summary</h2>
<p>Linux x86_64 only for now. Either run the container image (<code>docker run --rm ghcr.io/klaw-lean4/klaw-lean4:&lt;version&gt;</code> runs the full check and should end with <code>CHECK OK</code>), or clone the repository and run <code>bash scripts/install.sh --check</code>, which installs only into the user rustup (<code>~/.rustup</code>, <code>~/.cargo</code>) and elan (<code>~/.elan</code>) folders without touching shell rc files (add <code>~/.cargo/bin</code> and <code>~/.elan/bin</code> to <code>PATH</code> afterwards) and builds the Rust workspace and Lean kernel. Try the hand-written sample statutes end to end with <code>rust/target/release/klaw-build all</code>, then fetch a real snapshot with your own law.go.kr Open API key (<code>scripts/fetch/</code>) and run <code>rust/target/release/klaw-build full</code>. A full build needs about 6 GB of memory per job.</p>
</section>

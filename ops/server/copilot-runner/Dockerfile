# Copilot cloud agent 전용 self-hosted runner 이미지 (#292). 작업마다 이 이미지로 새 컨테이너를 띄운다.
# 빌드: ops/server/copilot-runner/runner.sh build — 러너 버전과 Lean 툴체인을 반드시 인자로 받는다 (#698).
FROM ubuntu:24.04

# 러너 최신판을 이미지 안에서 정하지 않는다: runner.sh build 가 저장소의 lean-toolchain 두 개와 함께 넘긴다.
ARG RUNNER_VERSION
# 선택: 러너 tarball 의 sha256 을 알면 검증한다(릴리스에 .sha256 자산이 없어 비워 두면 건너뛴다).
ARG RUNNER_SHA256
ARG LEAN_TOOLCHAINS
ARG RUNNER_UID=10001

ENV DEBIAN_FRONTEND=noninteractive

RUN apt-get update && apt-get install -y --no-install-recommends \
      ca-certificates curl git jq python3 python3-pip python3-venv build-essential unzip libicu74 \
    && rm -rf /var/lib/apt/lists/*

RUN userdel -r ubuntu 2>/dev/null; useradd -m -u "$RUNNER_UID" runner
USER runner
WORKDIR /home/runner

RUN set -eu; \
    [ -n "${RUNNER_VERSION:-}" ] || { echo "RUNNER_VERSION 이 비어 있습니다: runner.sh build 로 빌드하세요" >&2; exit 1; }; \
    case "$RUNNER_VERSION" in *[!0-9A-Za-z._-]*) echo "RUNNER_VERSION 형식이 이상합니다: $RUNNER_VERSION" >&2; exit 1 ;; esac; \
    url="https://github.com/actions/runner/releases/download/v${RUNNER_VERSION}/actions-runner-linux-x64-${RUNNER_VERSION}.tar.gz"; \
    curl -fsSL --retry 3 -o /home/runner/runner.tar.gz "$url"; \
    if [ -n "${RUNNER_SHA256:-}" ]; then echo "${RUNNER_SHA256}  /home/runner/runner.tar.gz" | sha256sum -c -; fi; \
    tar -xzf /home/runner/runner.tar.gz -C /home/runner; \
    rm -f /home/runner/runner.tar.gz

# Lean 툴체인을 미리 받아 둔다(작업마다 받지 않게). LEAN_TOOLCHAINS 는 runner.sh build 가 저장소의
# lean-toolchain 두 개에서 읽어 넘긴다. 값이 없으면 이미지가 저장소와 어긋나므로 빌드를 멈춘다 (#698).
RUN set -eu; \
    [ -n "${LEAN_TOOLCHAINS:-}" ] || { echo "LEAN_TOOLCHAINS 가 비어 있습니다: runner.sh build 로 빌드하세요" >&2; exit 1; }; \
    curl -fsSL https://raw.githubusercontent.com/leanprover/elan/master/elan-init.sh | sh -s -- -y --default-toolchain none; \
    for t in $LEAN_TOOLCHAINS; do /home/runner/.elan/bin/elan toolchain install "leanprover/lean4:$t"; done

ENV PATH=/home/runner/.elan/bin:$PATH
COPY --chown=runner entrypoint.sh /home/runner/
ENTRYPOINT ["/home/runner/entrypoint.sh"]

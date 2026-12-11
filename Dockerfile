# klaw-lean4 실행 이미지 (리눅스 x86_64, #155)
# 빌드:   docker build -t klaw-lean4 .
# 검사:   docker run --rm klaw-lean4 bash scripts/check.sh
# 실데이터: docker run --rm -v <스냅샷 디렉터리>:/snap:ro -v <출력 디렉터리>:/out klaw-lean4 \
#             python3 ksem/kbuild.py full --snap /snap --out /out --jobs 4 --lake --detc
# 툴체인과 Python 판은 저장소의 lean-toolchain, requirements.lock 이 정합니다.
FROM ubuntu:24.04

ENV DEBIAN_FRONTEND=noninteractive \
    LANG=C.UTF-8 \
    LC_ALL=C.UTF-8 \
    PYTHONDONTWRITEBYTECODE=1 \
    ELAN_HOME=/opt/elan \
    PATH=/opt/klaw/.venv/bin:/opt/elan/bin:$PATH

RUN apt-get update \
 && apt-get install -y --no-install-recommends \
      ca-certificates curl git gcc libc6-dev python3 python3-dev python3-venv \
 && rm -rf /var/lib/apt/lists/*

WORKDIR /opt/klaw

# 툴체인과 의존성을 먼저 깔아 소스만 바뀔 때 층을 다시 쓰게 함
COPY lean/lean-toolchain lean/lean-toolchain
COPY pilot/lean-toolchain pilot/lean-toolchain
COPY requirements.lock requirements.txt ./
COPY scripts/install.sh scripts/install.sh
RUN bash scripts/install.sh --deps-only

COPY . .
RUN bash scripts/install.sh --no-deps \
 && chmod -R a+rX /opt/klaw /opt/elan

CMD ["bash", "scripts/check.sh"]

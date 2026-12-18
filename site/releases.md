---
title: 릴리스
description: >-
  klaw-lean4 릴리스와 변경 기록. 결과는 코드 버전과 법령 데이터 스냅샷 날짜 두 가지로 정해지며,
  릴리스마다 원본 묶음, 컨테이너 이미지, 스냅샷 목록이 함께 나옵니다.
permalink: /releases/
---
{%- assign g = site.data.generated.meta -%}

# 릴리스

결과는 **코드 버전**과 **법령 데이터 스냅샷 날짜** 두 가지로 정해집니다. 그래서 릴리스 제목에 둘을 함께 적습니다(예: `v0.1.0 · 데이터 2026-12-09`). 지금 이 사이트를 만든 코드는 `v{{ g.version }}`이고, 결과 표의 입력 스냅샷은 `{{ g.snapshot }}`입니다.

<div class="cta">
  <a class="btn primary" href="{{ site.repo_url }}/releases">GitHub 릴리스 목록</a>
  <a class="btn" href="{{ site.repo_url }}/blob/main/docs/RELEASING.md">릴리스 절차</a>
</div>

## 릴리스에 들어가는 것

<div class="table-wrap" markdown="1">

| 들어감 | 들어가지 않음 |
|---|---|
| 코드 원본 묶음(`klaw-lean4-X.Y.Z.tar.gz`)과 `SHA256SUMS` | 법령 원문 XML(스냅샷 전체 약 26GB) |
| 컨테이너 이미지 `ghcr.io/klaw-lean4/klaw-lean4:X.Y.Z` | law.go.kr Open API 인증키. 쓰는 사람이 직접 받습니다 |
| 스냅샷 목록: 유형별 건수·바이트·합산 해시, 파일별 sha256 | 빌드 산출물 전체 |
| 법령 원문 수집기 `scripts/fetch/` | |

</div>

같은 결과를 다시 내려면 수집기로 같은 날짜의 스냅샷을 받고, `rust/target/release/klaw-tools snapshot-manifest verify`로 입력이 같은지 확인한 뒤 같은 버전의 코드로 전체 빌드를 돌립니다. law.go.kr는 지난 시점의 목록을 그대로 다시 주지 않아서, 나중에 받은 스냅샷은 보통 조금 다릅니다. `verify`가 어느 유형, 어느 파일이 다른지 알려 줍니다.

## 버전 규칙

- 버전은 SemVer `MAJOR.MINOR.PATCH`이고, `1.0.0` 전까지는 0.x입니다.
- 판정 결과에 닿는 경로(`rust/`, `lean/KLawC/`, `lean/KLawC.lean`, `lean/lakefile.toml`, `lean/lake-manifest.json`, `lean/lean-toolchain`, `pilot/`)가 바뀌면 MINOR, 그대로면 PATCH를 올립니다. 이 판단은 `rust/target/release/klaw-tools release-check bump`가 `git diff`로 내립니다.
- 데이터만 새로 받으면 태그를 따로 만들지 않고 다음 릴리스의 데이터 날짜가 바뀝니다.

## 변경 기록

<div class="changelog" markdown="1">
{% include generated/changelog.md %}
</div>

<section class="en-summary" lang="en">
<h2>English summary</h2>
<p>A result is fixed by two things: the code version (SemVer, 0.x before 1.0.0) and the date of the statute data snapshot. Each release ships a source tarball with checksums, a container image on ghcr.io and a snapshot manifest (per-type counts, sizes and hashes, plus per-file sha256). Statute XML and API keys are not included; fetch the data with <code>scripts/fetch/</code> and check it with <code>rust/target/release/klaw-tools snapshot-manifest verify</code>. The changelog above is copied from <code>CHANGELOG.md</code> at build time.</p>
</section>

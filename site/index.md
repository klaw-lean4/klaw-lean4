---
title: 대한민국 법령 컴파일러 · Lean 4 형식 검증기
description: >-
  klaw-lean4는 법제처 법령 원문 XML을 결정적 컴파일러로 읽어 Lean 4 정리로 옮기고,
  인용 구조·규범 충돌·수치 모순·위임 범위를 Lean 커널로 검사합니다. 실행 중에는 LLM을 쓰지 않습니다.
permalink: /
alternate: /en/
---
{%- assign g = site.data.generated.meta -%}
{%- assign t = g.totals_fmt -%}

<p class="kicker">klaw-lean4 · Korean Law Compiler &amp; Lean 4 Verifier</p>

# 법령을 컴파일하고, 모순은 Lean으로 증명합니다

<p class="lead">klaw-lean4는 법제처(<code>law.go.kr</code>) 법령 원문 XML을 읽어 조문 구조와 인용을 풀고, 문장을 규범으로 옮긴 뒤 Lean 4 커널로 검사합니다. 원문 → 파서 → 규범 IR → Lean 전 과정이 결정적 코드라서, 같은 원문을 넣으면 언제나 같은 결과가 나옵니다.</p>

<div class="cta">
  <a class="btn primary" href="{{ '/results/' | relative_url }}">검증 결과 보기</a>
  <a class="btn" href="{{ '/install/' | relative_url }}">설치하기</a>
  <a class="btn" href="{{ site.repo_url }}">GitHub 저장소</a>
</div>

<div class="stats" role="group" aria-label="최신 전체 코퍼스 빌드 요약">
  <div class="stat"><b>{{ t.laws }}</b><span>검사한 법령·행정규칙·자치법규</span></div>
  <div class="stat"><b>{{ t.valid_refs }}</b><span>대상을 찾은 인용</span></div>
  <div class="stat"><b>{{ t.audited }}</b><span>공리 감사를 통과한 Lean 선언(실행 합계)</span></div>
  <div class="stat"><b>0</b><span>실행 중 LLM 호출, <code>sorry</code>, <code>native_decide</code></span></div>
</div>

<p class="kicker">입력 스냅샷 {{ g.snapshot }} · 코퍼스 재분석 {{ g.reanalyzed }}. 숫자는 저장소 README의 자동 빌드 보고에서 그대로 가져옵니다.</p>

## 무엇을 하나

대한민국 법령은 헌법 → 법률 → 시행령 → 시행규칙 → 행정규칙 → 조례·규칙으로 위계가 이어집니다. klaw-lean4는 이 위계 전체를 대상으로 다음을 봅니다.

- **인용 구조**: "「민법」 제3조", "같은 법 제2항제3호"가 실제로 있는 조문을 가리키는지, 삭제된 조문을 가리키지는 않는지.
- **규범 충돌**: 같은 행위에 한 조문은 "하여야 한다", 다른 조문은 "하여서는 아니 된다"를 주는 상황이 있는지.
- **수치 모순**: 하위 법령의 금액·기간이 상위법이 정한 구간 밖에 있는지.
- **위임 범위**: "대통령령으로 정한다"는 위임이 이행되었는지, 조례가 법률 근거 없이 의무를 정하지는 않는지.

## 어떻게 믿을 수 있나

- **실행 중 LLM 없음.** 판정, 등급, 증명 어디에도 언어 모델의 출력이 들어가지 않습니다.
- **해석이 갈리면 고르지 않습니다.** 문법상 가능한 읽기를 모두 남기고 "모든 읽기에서" 또는 "어떤 읽기에서"로 증명합니다. 읽지 못한 문장은 억지로 채우지 않고 "형식화 실패"로 따로 셉니다.
- **증명은 Lean 커널이 확인합니다.** `sorry`, `native_decide`, 새 `axiom`을 쓰지 않고, 빌드할 때 모든 선언이 표준 공리만 쓰는지 감사합니다.
- **사실만 적습니다.** "부당하다", "허점" 같은 평가 대신 "인용 대상 조문이 없다", "상황 W에서 두 규범이 같은 행위에 반대 양상을 준다"처럼 씁니다. 발견은 등급(A·B·C·M)이 붙은 후보이고, 법적 결론이 아닙니다.

자세한 단계는 [작동 원리]({{ '/how-it-works/' | relative_url }})에, 원문과 직접 대조한 예는 [사례]({{ '/cases/' | relative_url }})에 있습니다.

## 문서

- [해설서]({{ site.repo_url }}/blob/main/docs/guide/README.md): 법·논리·Lean을 몰라도 읽을 수 있게 쓴 안내서(한국어·English)
- [엄밀성 설계]({{ site.repo_url }}/blob/main/docs/RIGOR.md): 컴파일러 이론 대응표, 불변식, 신뢰 경계
- [기여 안내]({{ site.repo_url }}/blob/main/CONTRIBUTING.md): Lean을 몰라도 발견을 원문과 대조해 "예/아니오"로 검토할 수 있습니다

<section class="en-summary" lang="en">
<h2>English summary</h2>
<p>klaw-lean4 is a deterministic compiler and formal verifier for South Korean law. It reads statute XML from the Korean Ministry of Government Legislation (law.go.kr), resolves cross-references, turns sentences into a norm IR, and checks citation structure, normative conflicts, numeric ranges and delegation scope with the Lean 4 kernel. No LLM runs at verification time, ambiguous readings are all kept, and findings are graded candidates, not legal conclusions. <a href="{{ '/en/' | relative_url }}">Read the English overview</a>.</p>
</section>

---
title: 작동 원리
description: >-
  klaw-lean4가 법령 원문 XML을 조문 트리, 인용 링크, 규범 IR, Lean 4 정리로 차례로 옮기는 과정과
  발견 등급(A·B·C·M), 해석이 갈릴 때 읽기를 보존하는 방식, 신뢰 경계를 설명합니다.
permalink: /how-it-works/
mermaid: true
---

# 작동 원리

klaw-lean4는 컴파일러처럼 일합니다. 원문을 읽어 구조를 세우고, 이름(인용)을 풀고, 문장을 중간 표현으로 바꾼 다음, 검사는 Lean 4 커널에 맡깁니다. 단계마다 결정적 코드만 돌아서 같은 입력에서는 같은 결과가 나옵니다.

<figure role="img" aria-label="파이프라인 도식: 법령 원문 XML에서 파싱과 문장 문법을 거쳐 구조 검사, 규범 IR 검사, Lean 4 생성과 커널 검사로 이어집니다. 아래 단계 목록이 같은 내용을 글로 설명합니다.">
<pre class="mermaid" aria-hidden="true">
flowchart LR
    XML["법령 원문 XML<br/>(law.go.kr)"] --> P["1. 파싱<br/>조·항·호·목 트리"]
    P --> R["2. 링커<br/>인용 풀기"]
    R --> C["3. 구조 검사"]
    P --> LX["4. 문장 문법<br/>Earley + SPPF"]
    LX --> IR["5. 규범 IR 검사"]
    C --> L["6. Lean 4 생성<br/>커널 검사 · 공리 감사"]
    IR --> L
</pre>
</figure>

## 단계

<ol class="steps">
<li><strong>파싱.</strong> 법령·행정규칙·자치법규 XML과 별표를 조·항·호·목 트리로 읽습니다. 다시 원문으로 써 보아 글자가 그대로 돌아오는지(원문 왕복)도 확인합니다.</li>
<li><strong>링커.</strong> "「민법」 제3조", "같은 법", "이 영", "제1조부터 제3조까지" 같은 인용을 실제 조문에 잇습니다. 대상 법이 하나로 정해지지 않으면 후보를 모두 남깁니다.</li>
<li><strong>구조 검사.</strong> 없는 조·항·호·목·별표를 가리키는 인용, 삭제된 조문 인용, 준용 순환, 위임 사슬을 봅니다. 헌법재판소 결정례와 대조해 위헌·헌법불합치 결정이 난 조문이 아직 원문에 있는지도 셉니다.</li>
<li><strong>문장 문법.</strong> 문장을 토큰으로 나누고 문맥자유문법과 Earley 파서로 읽습니다. 해석이 여럿이면 하나를 고르지 않고 공유 파스 숲(SPPF)에 모두 남겨 <em>읽기</em>로 꺼냅니다.</li>
<li><strong>규범 IR 검사.</strong> 각 읽기를 주체·양상(의무·금지·허용)·행위·조건·예외로 옮기고, 규범 충돌, 수치 구간, 정의 불일치, 과태료 상한, 법률유보를 봅니다.</li>
<li><strong>Lean 4.</strong> 검사 결과를 Lean 정리로 만들어 커널이 다시 확인하게 합니다. 생성 코드는 미리 증명해 둔 일반 정리를 적용만 하고, 빌드할 때 모든 선언이 표준 공리만 쓰는지 감사합니다.</li>
</ol>

## 해석이 갈릴 때

법 문장은 여러 가지로 읽힐 때가 많습니다. 예를 들어 "A 또는 B를 한 자로서 C인 자"에서 "C인"이 어디까지 걸리는지는 문법만으로 정해지지 않습니다. klaw-lean4는 이런 갈림을 매개변수로 남깁니다.

- **모든 읽기에서** 충돌한다면 해석과 상관없는 사실입니다.
- **어떤 읽기에서** 충돌한다면 그 읽기를 함께 적습니다.
- 문법이 아예 읽지 못한 문장은 채우지 않고 "형식화 실패"로 셉니다. 실패도 결과입니다.

약사법 제21조의2제2항이 실제 예입니다. 조건 원자를 서로 독립으로 보면 두 읽기 모두에 충돌 증인이 있습니다. 그런데 "이 법에 적합"이라는 조건이 같은 법의 금지 조건과 함께 성립할 수 없다는 제약을 넣으면, 문법이 내는 모든 읽기와 모든 상황에서 충돌이 없다는 것을 일반 정리 `fit_resolves_all` 하나로 증명합니다([Yaksa.lean]({{ site.repo_url }}/blob/main/lean/KLawC/Examples/Yaksa.lean)).

## 발견 등급

<div class="table-wrap" markdown="1">

| 등급 | 뜻 |
|---|---|
| **A** | 구조 결함. 원문에서 뽑은 법령 표에 인용 대상이 없거나 삭제로 표시되어 있음을 Lean 커널이 계산으로 확인합니다. |
| **B** | 모든 상황에서 두 규범이 같은 행위에 반대 양상을 줍니다. |
| **C** | 증인 상황이 있거나, 읽기에 따라 충돌합니다. |
| **M** | 기계적 신호입니다. 결함이라고 단정하지 않습니다. |

</div>

증명되지 않은 것은 "오류"라고 부르지 않습니다. 상위법·특별법·신법 우선, 단서, "이 법에 적합" 조건 같은 해소 규칙도 Lean에서 일반 정리로 증명한 것만 씁니다.

## 신뢰 경계

Lean 커널이 확인하는 것은 "생성된 표와 규범에서 이 결론이 따라 나온다"는 부분입니다. 원문을 표와 규범으로 옮기는 Rust 앞단(`rust/` 워크스페이스)이 충실한지는 증명하지 않고 측정합니다.

- 회귀 테스트와 손으로 쓴 견본, 결함 종류별 합성 벤치마크
- 원문 왕복, 규범 레코드와 원문 절의 대조(양상·부정·주체·수치)

근거로는 법령 원문, 판례, 헌재결정례, 법령해석례만 씁니다. 학설과 논문은 쓰지 않습니다. 기법 하나하나의 코드와 시험 위치는 [RIGOR.md]({{ site.repo_url }}/blob/main/docs/RIGOR.md)에 있습니다.

<section class="en-summary" lang="en">
<h2>English summary</h2>
<p>The pipeline works like a compiler: parse statute XML into an article tree, link citations, run structural checks, parse sentences with a context-free grammar and an Earley parser that keeps every reading in a shared packed parse forest, check the resulting norm IR, and emit Lean 4 theorems that the kernel re-checks under an axiom audit. Ambiguity is never resolved by guessing: claims are stated for all readings or for some reading. Grades: A (structural defect checked by the kernel), B (conflict in every situation), C (conflict with a witness or under some reading), M (mechanical signal). The Rust front end is measured with regression tests, benchmarks and round-trip checks, not proved.</p>
</section>

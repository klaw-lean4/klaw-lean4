---
title: 원문 대조 사례
description: >-
  klaw-lean4가 낸 후보 가운데 법령 원문 XML과 직접 대조한 사례 카드. 없는 조항 인용(A), 정의 불일치(M), 충돌 후보(C),
  Lean 4로 증명한 약사법·헌법 정족수 예시를 조문 번호와 함께 보여 줍니다.
permalink: /cases/
---
{%- assign d = site.data.cases -%}

# 원문 대조 사례

아래 카드는 최신 완료 전체 빌드의 입력 스냅샷(**{{ d.snapshot }}**) 원문 XML과 klaw-lean4가 낸 후보를 사람이 직접 맞대어 본 것입니다. 카드에는 조문 문구로 확인한 사실만 적습니다. **A**는 인용 대상이 원문에 없는 구조 결함 신호, **M**은 기계적 신호, **C**는 Lean이 증인 상황을 찾은 충돌 후보이며 모두 법적 결론이 아닙니다.

{% for grp in d.groups %}
## {{ grp.title }}

<div class="cards">
{%- for c in grp.cases %}
  <article class="card">
    <span class="grade {{ c.grade }}">{{ c.grade }} · {{ c.kind }}</span>
    <h3>{% if c.url %}<a href="{{ c.url }}">{{ c.law }}</a>{% else %}{{ c.law }}{% endif %}</h3>
    <p class="where">{{ c.where }}</p>
    <p>{{ c.fact }}</p>
  </article>
{%- endfor %}
</div>
{% endfor %}

## Lean으로 증명한 예

<div class="cards">
{%- for c in d.proofs %}
  <article class="card">
    <span class="grade A">Lean 4</span>
    <h3>{{ c.title }}</h3>
    <p class="where"><a href="{{ site.repo_url }}/blob/main/{{ c.where }}"><code>{{ c.where }}</code></a></p>
    <p>{{ c.fact }}</p>
  </article>
{%- endfor %}
</div>

## 검토에 참여하기

Lean을 몰라도 됩니다. 후보 하나를 골라 원문과 맞대어 보고 "예/아니오"로 답하면 됩니다. 원문과 다르게 나온 후보(오탐)는 회귀 테스트로 남겨 다시 나오지 않게 합니다. 절차는 [REVIEW.md]({{ site.repo_url }}/blob/main/docs/REVIEW.md)에 있습니다.

<section class="en-summary" lang="en">
<h2>English summary</h2>
<p>Case cards for candidates that a person compared against the statute XML of the {{ d.snapshot }} snapshot. Each card states only what the article text says: grade A cards cite a paragraph or item that does not exist in the cited text, grade M cards are definition mismatches (the same defined term is defined differently in two places), and the grade C card is a conflict candidate where Lean found a witness situation. None of them is a legal conclusion. The last two cards are Lean proofs: the Pharmaceutical Affairs Act example, where a general theorem shows no conflict under every reading, and the Constitution quorum pilot checked against five real impeachment votes.</p>
</section>

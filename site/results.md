---
title: 검증 결과
description: >-
  klaw-lean4 최신 전체 코퍼스 빌드 결과. 법령·행정규칙과 자치법규의 원문 왕복, 유효 인용, 규범 IR 파싱 비율,
  구조 신호(A), 충돌 후보, 수치·정의 충돌, 위임 미이행·법률유보 후보, Lean 공리 감사 수.
permalink: /results/
---
{%- assign g = site.data.generated.meta -%}
{%- assign c = site.data.generated.corpus -%}

# 검증 결과

최신 전체 코퍼스 빌드의 결과입니다. 입력은 **{{ g.snapshot }}** 법령 스냅샷이고, 코퍼스를 다시 분석한 날은 **{{ g.reanalyzed }}**입니다. 이 표는 저장소 README의 자동 빌드 보고 블록을 사이트를 빌드할 때 그대로 옮긴 것이라, 자동 빌드가 README를 고치면 다음 배포에 함께 바뀝니다.

<div class="table-wrap">
<table class="metrics">
  <thead><tr>
  {%- for r in c.rows %}{% if forloop.first %}<th scope="col">{{ c.header[0] }}</th>{% endif %}<th scope="col">{{ r[0] }}</th>{% endfor %}
  </tr></thead>
  <tbody>
  {%- for h in c.header offset: 1 %}
  {%- assign i = forloop.index %}
  <tr><th scope="row">{{ h }}</th>{% for r in c.rows %}<td>{{ r[i] }}</td>{% endfor %}</tr>
  {%- endfor %}
  </tbody>
</table>
</div>

{% include generated/corpus-note.md %}

## 표 읽는 법

- **법령**: 빌드에 들어간 법령·행정규칙(또는 자치법규) 수입니다.
- **유효 인용 / 전체**: 인용 가운데 링커가 실제 조문에 이은 수입니다. 나머지는 대상이 코퍼스 밖에 있거나, 대상을 찾지 못한 인용입니다.
- **원문 왕복**: 파싱한 트리를 다시 원문으로 썼을 때 글자가 그대로 돌아온 조문 수입니다.
- **IR 파싱**: 문장·항목 가운데 문법이 규범 IR로 읽어 낸 수입니다. 읽지 못한 것은 "형식화 실패"로 남습니다.
- **구조 신호(A)**: 없는 조·항·호·목·별표나 삭제된 조문을 가리키는 인용 등입니다.
- **충돌 후보**와 **해소 쌍**: 반대 양상을 받는 규범 쌍 가운데 해소 규칙(특별법, 단서, 적합 조건 등)의 일반 정리로 풀리지 않은 것과 풀린 것입니다.
- **위임 미이행 후보(M)**, **법률유보 후보**: 인용 번호와 문장 꼴로 낸 기계적 신호입니다. 법령상 결함으로 단정하지 않습니다.
- **Lean 감사 선언**: 빌드한 Lean 프로젝트에서 공리 감사를 통과한 선언 수를 실행마다 더한 값입니다.

`scripts/check.sh` 전체 검사는 코퍼스를 다시 분석하지 않습니다. 마지막으로 돌린 날은 **{{ g.check_date }}**이고, 위 표의 날짜와 따로 관리합니다.

원문과 직접 대조해 본 후보는 [사례]({{ '/cases/' | relative_url }})에 모았습니다. 같은 결과를 다시 내는 방법은 [설치]({{ '/install/' | relative_url }})와 [릴리스]({{ '/releases/' | relative_url }})에 있습니다.

<section class="en-summary" lang="en">
<h2>English summary</h2>
<p>Results of the latest full corpus build (input snapshot {{ g.snapshot }}). The table is copied at site build time from the auto-generated report block in the repository README, so it changes when the auto build updates the README. Columns: number of laws, valid citations, round-trip fidelity, sentence IR coverage, structural signals (grade A), unresolved and resolved conflict pairs, numeric and definition conflicts, delegation and statutory-reservation candidates (mechanical signals), and Lean declarations that passed the axiom audit. See the <a href="{{ '/en/' | relative_url }}">English overview</a> for the table with English headers.</p>
</section>

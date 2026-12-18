---
title: Korean Law Compiler and Lean 4 Formal Verifier
description: >-
  klaw-lean4 compiles South Korean statutes, decrees, administrative rules and local ordinances from law.go.kr XML
  into Lean 4 and checks citation structure, normative conflicts, numeric contradictions and delegation scope
  with the Lean kernel. Deterministic, with no LLM at runtime.
permalink: /en/
lang: en
alternate: /
---
{%- assign g = site.data.generated.meta -%}
{%- assign t = g.totals_fmt -%}
{%- assign c = site.data.generated.corpus -%}
{%- assign en = site.data.en -%}

<p class="kicker">klaw-lean4 · 대한민국 법령 컴파일러 · Lean 4 형식 검증기</p>

# A compiler for Korean law, with conflicts proved in Lean 4

<p class="lead">klaw-lean4 reads statute XML published by the Korean Ministry of Government Legislation (<code>law.go.kr</code>), builds the article tree, resolves cross-references, turns sentences into norms and checks them with the Lean 4 kernel. Every step from source text to Lean is deterministic code, so the same input always gives the same output.</p>

<div class="cta">
  <a class="btn primary" href="#results">Latest results</a>
  <a class="btn" href="{{ '/install/' | relative_url }}">Install (Korean, with English summary)</a>
  <a class="btn" href="{{ site.repo_url }}">GitHub</a>
</div>

<div class="stats" role="group" aria-label="Latest full corpus build">
  <div class="stat"><b>{{ t.laws }}</b><span>statutes, rules and ordinances checked</span></div>
  <div class="stat"><b>{{ t.valid_refs }}</b><span>citations resolved to an existing article</span></div>
  <div class="stat"><b>{{ t.audited }}</b><span>Lean declarations passing the axiom audit (sum over runs)</span></div>
  <div class="stat"><b>0</b><span>LLM calls at runtime, <code>sorry</code>, <code>native_decide</code></span></div>
</div>

## What it checks

Korean law forms a hierarchy: Constitution → Acts → Presidential Decrees → Ministerial Decrees → administrative rules → local ordinances and rules. klaw-lean4 covers the whole hierarchy and looks for

- **citation structure**: does "Article 3 of the Civil Act" or "item 3, paragraph 2 of the same Act" point to an article that exists and has not been deleted;
- **normative conflicts**: is there a situation where one provision says "shall" and another says "shall not" for the same act;
- **numeric contradictions**: is an amount or period in a lower regulation outside the range set by the higher law;
- **delegation scope**: has a delegation such as "as prescribed by Presidential Decree" been carried out, and does an ordinance impose duties without a statutory basis.

## Why the results can be trusted

- **No LLM at runtime.** No language model output enters any verdict, grade or proof.
- **Ambiguity is kept, not guessed.** When the grammar allows several readings, all of them are kept as parameters and claims are proved "for all readings" or "for some reading". Sentences the grammar cannot read are counted as formalization failures, not filled in.
- **The Lean kernel checks the proofs.** No `sorry`, `native_decide` or new `axiom`; every declaration is audited to use only the standard axioms.
- **Facts, not judgements.** Findings say "the cited article does not exist" or "in situation W two norms give opposite modalities to the same act". They are graded candidates (A, B, C, M), not legal conclusions.

Grades: **A** structural defect checked by the kernel · **B** conflict in every situation · **C** conflict with a witness situation or under some reading · **M** mechanical signal.

## Latest results {#results}

Input snapshot **{{ g.snapshot }}**, corpus re-analysed on **{{ g.reanalyzed }}**. The numbers come from the auto-generated report in the repository README at site build time.

<div class="table-wrap">
<table class="metrics">
  <thead><tr>
  {%- assign h0 = c.header[0] -%}
  {%- for r in c.rows %}{%- assign corp = r[0] -%}{% if forloop.first %}<th scope="col">{{ en.headers[h0] | default: h0 }}</th>{% endif %}<th scope="col">{{ en.corpora[corp] | default: corp }}</th>{% endfor %}
  </tr></thead>
  <tbody>
  {%- for h in c.header offset: 1 %}
  {%- assign i = forloop.index %}
  <tr><th scope="row">{{ en.headers[h] | default: h }}</th>{% for r in c.rows %}<td>{{ r[i] }}</td>{% endfor %}</tr>
  {%- endfor %}
  </tbody>
</table>
</div>

Delegation and statutory-reservation counts are mechanical candidates, not defects. Lean audit counts add up the checks of each build run; local ordinances are built in shards, so the sum is not a count of unique declarations.

## Read more

- [How it works]({{ '/how-it-works/' | relative_url }}), [case cards]({{ '/cases/' | relative_url }}) and [releases]({{ '/releases/' | relative_url }}) are in Korean, each with an English summary at the end.
- The [reader's guide]({{ site.repo_url }}/blob/main/docs/guide/README.md) explains the law, logic and Lean background in Korean and English.
- [README.en.md]({{ site.repo_url }}/blob/main/README.en.md) is the English repository README.
- Licensed under the [Apache License 2.0]({{ site.repo_url }}/blob/main/LICENSE).

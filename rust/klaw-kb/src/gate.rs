//! 결정적 검증 게이트 (`klaw-kb gate`) (#368).
//!
//! 1. 형식·의미 안전 검사:
//!    - 명사(`nouns`): 한글 2~15자, 활용형·조건·조사 결합 배제, 폐쇄류 품사 및 동음이의어(`Y`) 배제.
//!    - 치환(`substitutions`): 오직 `trmRltCd == "140301"`(동의어)만 허용, 동음이의어 배제,
//!      1:N 복수 매핑(모호성) 배제, 숫자·조문 인용·괄호·따옴표·부정/양상 표현 포함 구간 배제.
//! 2. 실효성 검사: `ksem_front`를 직접 호출해 적용 전 실패 → 적용 후 성공 문장이 `min_gain`건 이상.
//! 3. 양상 충실도 검사: 원문 부정/의무 표지와 새로 생성된 IR 양상이 모순되면 탈락.
//! 4. 결정성: 모든 규칙·판정은 `BTreeMap`/`BTreeSet` 정렬 순으로 기록한다.
use crate::model::{
    FailureRecord, GateVerdict, LegalTerm, NounRule, RuleSource, RuleTable, SubRule, TermRelation,
    REL_SYNONYM,
};
use ksem_front::kterm::TermTable;
use ksem_front::{analyze_item_with_table, analyze_text_with_table, V};
use std::collections::{BTreeMap, BTreeSet};

fn is_han(c: char) -> bool {
    ('가'..='힣').contains(&c)
}

fn is_hangul_or_space(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| is_han(c) || c == ' ')
}

fn has_modality_or_negation(s: &str) -> bool {
    const TOKENS: &[&str] = &[
        "아니",
        "없",
        "못",
        "할 수",
        "하여야",
        "해야",
        "금지",
        "불가",
        "그러하지",
        "말아야",
        "마라",
        "않",
    ];
    TOKENS.iter().any(|t| s.contains(t))
}

fn has_article_ref_or_digit(s: &str) -> bool {
    s.chars().any(|c| c.is_ascii_digit() || ('0'..='9').contains(&c) || matches!(c, '①'..='㊿'))
        || (s.contains('제') && s.contains('조'))
        || s.chars().any(|c| matches!(c, '(' | ')' | '[' | ']' | '「' | '」' | '"' | '\'' | ',' | '.'))
}

fn is_closed_class(w: &str) -> bool {
    const CLOSED: &[&str] = &[
        "및", "또는", "그리고", "혹은", "내지", "또한", "다만",
        "그", "이", "각", "해당", "모든", "어느", "다음", "당해", "동", "본", "매", "전", "위", "아래", "같은", "다른", "기타",
        "높은", "많은", "적은", "작은", "큰",
        "따라", "의하여", "관하여", "대하여", "위하여", "통하여", "거쳐", "없이", "외에", "내에", "후에", "전에",
        "한", "할", "된", "될", "인", "하는", "되는", "받은", "있는", "없는",
    ];
    CLOSED.contains(&w)
}

/// 법령용어 명사 보강(`nouns`) 후보의 정적 안전성을 검사한다.
pub fn validate_noun(noun: &str, homonym: bool) -> Option<&'static str> {
    if homonym {
        return Some("동음이의어 제외");
    }
    let len = noun.chars().count();
    if !(2..=15).contains(&len) || !noun.chars().all(is_han) {
        return Some("한글 2~15자 어절이 아님");
    }
    if is_closed_class(noun) {
        return Some("폐쇄류 품사 어절");
    }
    const BAD_ENDINGS: &[&str] = &[
        "하는", "되는", "있는", "없는", "않는", "받는", "아니한", "않은", "하여", "되어",
        "하면", "되면", "경우", "때",
    ];
    if BAD_ENDINGS.iter().any(|e| noun.ends_with(e)) {
        return Some("활용형이나 조건 꼴");
    }
    const JOSA_ENDINGS: &[&str] = &[
        "에게", "에서", "부터", "까지", "으로", "로서", "로써", "마다", "에도", "아서", "어서", "에",
    ];
    if JOSA_ENDINGS.iter().any(|e| noun.ends_with(e)) {
        return Some("조사가 이미 붙음");
    }
    None
}

/// 일상용어→법령용어 치환(`substitutions`) 후보의 정적 안전성을 검사한다.
pub fn validate_sub(
    find: &str,
    to: &str,
    rel_cd: &str,
    homonym: bool,
    distinct_targets: usize,
) -> Option<&'static str> {
    if rel_cd != REL_SYNONYM {
        return Some("동의어(140301)가 아님");
    }
    if homonym {
        return Some("동음이의어 제외");
    }
    if distinct_targets > 1 {
        return Some("1:N 모호한 복수 매핑");
    }
    if find == to {
        return Some("원문과 치환 대상이 동일");
    }
    let flen = find.chars().count();
    let tlen = to.chars().count();
    if !(2..=20).contains(&flen) || !(2..=20).contains(&tlen) {
        return Some("길이 범위(2~20자) 벗어남");
    }
    if !is_hangul_or_space(find) || !is_hangul_or_space(to) {
        return Some("한글·공백 외 문자 포함");
    }
    if has_article_ref_or_digit(find) || has_article_ref_or_digit(to) {
        return Some("숫자·조문인용·부호 포함");
    }
    if has_modality_or_negation(find) || has_modality_or_negation(to) {
        return Some("부정·양상 표현 포함");
    }
    if is_closed_class(find) || is_closed_class(to) {
        return Some("폐쇄류 품사 어절");
    }
    None
}

fn check_baseline_ok(rec: &FailureRecord, empty: &TermTable) -> bool {
    if matches!(rec.unit.as_str(), "item" | "mok") {
        analyze_item_with_table(&rec.text, empty).0
    } else {
        let out = analyze_text_with_table(&rec.text, false, empty);
        !out.is_empty() && out.iter().all(|v| matches!(v.get("ok"), Some(V::Bool(true))))
    }
}

fn parse_with_table(rec: &FailureRecord, table: &TermTable) -> (bool, Vec<String>) {
    if matches!(rec.unit.as_str(), "item" | "mok") {
        let (ok, v) = analyze_item_with_table(&rec.text, table);
        if !ok {
            return (false, Vec::new());
        }
        let mut mods = Vec::new();
        if let Some(V::Str(m)) = v.get("mod") {
            mods.push(m.clone());
        }
        (true, mods)
    } else {
        let out = analyze_text_with_table(&rec.text, false, table);
        if out.is_empty() || !out.iter().all(|v| matches!(v.get("ok"), Some(V::Bool(true)))) {
            return (false, Vec::new());
        }
        let mut mods = Vec::new();
        for v in out {
            if let Some(V::Str(m)) = v.get("mod") {
                mods.push(m.clone());
            }
        }
        (true, mods)
    }
}

/// 원문 부정/의무 표지와 새로 파싱된 양상 사이의 충실도 검사.
fn modality_ok(text: &str, mods: &[String]) -> bool {
    let has_neg = ["아니한다", "아니하다", "없다", "없으며", "못한다", "금지한다"]
        .iter()
        .any(|t| text.contains(t));
    if has_neg && mods.iter().any(|m| m == "PERM") {
        return false;
    }
    let has_obl = text.contains("하여야 한다") || text.contains("해야 한다");
    if has_obl && mods.iter().any(|m| m == "PERM") {
        return false;
    }
    true
}

fn first_match_src(failures: &[FailureRecord], needle: &str) -> Option<RuleSource> {
    failures.iter().find(|r| r.text.contains(needle)).map(|r| RuleSource {
        law: r.law.clone(),
        art: r.art,
        text: r.text.clone(),
    })
}

/// 캐시된 법령용어/연계 관계와 실패 문장을 바탕으로 게이트를 실행한다.
pub fn run_gate(
    legal_terms: &[LegalTerm],
    relations: &[TermRelation],
    failures: &[FailureRecord],
    min_gain: u64,
) -> (RuleTable, Vec<GateVerdict>) {
    let empty = TermTable::empty();
    let mut table = RuleTable::default();
    let mut verdicts = Vec::new();

    // 실패 문장 중 현재 파서에서도 실제로 실패하는 항목만 병렬로 추린다.
    let fail_workers = 4usize.min(failures.len().max(1));
    let fail_chunk = (failures.len() + fail_workers - 1) / fail_workers;
    let active_fails: Vec<&FailureRecord> = if failures.is_empty() {
        Vec::new()
    } else {
        std::thread::scope(|s| {
            let mut handles = Vec::new();
            for chunk in failures.chunks(fail_chunk) {
                let empty_ref = &empty;
                handles.push(s.spawn(move || {
                    chunk
                        .iter()
                        .filter(|r| !check_baseline_ok(r, empty_ref))
                        .collect::<Vec<&FailureRecord>>()
                }));
            }
            handles
                .into_iter()
                .flat_map(|h| h.join().unwrap())
                .collect()
        })
    };

    // 어절 -> 실패 문장 인덱스 역색인 (O(N*M) 전체 스캔 방지)
    let mut word_to_fails: std::collections::HashMap<String, Vec<usize>> =
        std::collections::HashMap::new();
    for (idx, rec) in active_fails.iter().enumerate() {
        let mut seen = BTreeSet::new();
        for w in rec.text.replace(',', " ").split_whitespace() {
            if seen.insert(w.to_string()) {
                word_to_fails.entry(w.to_string()).or_default().push(idx);
            }
        }
    }

    // 1. 법령용어 명사(`lstrmAI`) 후보 병렬 평가 (결과는 사전순 병합으로 결정적)
    let mut noun_cands_map: BTreeMap<String, &LegalTerm> = BTreeMap::new();
    for t in legal_terms {
        if word_to_fails.contains_key(&t.name) {
            noun_cands_map.entry(t.name.clone()).or_insert(t);
        }
    }
    let noun_cands: Vec<(String, &LegalTerm)> = noun_cands_map.into_iter().collect();
    let noun_workers = 4usize.min(noun_cands.len().max(1));
    let noun_chunk = (noun_cands.len() + noun_workers - 1) / noun_workers;

    let noun_parts: Vec<(Vec<NounRule>, Vec<GateVerdict>)> = if noun_cands.is_empty() {
        Vec::new()
    } else {
        std::thread::scope(|s| {
            let mut handles = Vec::new();
            for chunk in noun_cands.chunks(noun_chunk) {
                let active_ref = &active_fails;
                let idx_ref = &word_to_fails;
                handles.push(s.spawn(move || {
                    let mut rules = Vec::new();
                    let mut vs = Vec::new();
                    for (name, term) in chunk {
                        let label = format!("N:{name}");
                        if let Some(why) = validate_noun(name, term.homonym) {
                            vs.push(GateVerdict {
                                rule: label,
                                to: None,
                                ok: false,
                                why: Some(why.to_string()),
                                gain: 0,
                                examples: Vec::new(),
                            });
                            continue;
                        }
                        let cand_table = TermTable::from_entries(vec![name.clone()], vec![]);
                        let mut gain = 0u64;
                        let mut bad_mod = false;
                        let mut examples = Vec::new();
                        if let Some(idxs) = idx_ref.get(name.as_str()) {
                            for &i in idxs {
                                let rec = active_ref[i];
                                let (ok, mods) = parse_with_table(rec, &cand_table);
                                if ok {
                                    if !modality_ok(&rec.text, &mods) {
                                        bad_mod = true;
                                        break;
                                    }
                                    gain += rec.count;
                                    if examples.len() < 3 {
                                        examples.push(rec.text.clone());
                                    }
                                }
                            }
                        }
                        let (ok, why) = if bad_mod {
                            (false, Some("양상 충실도 불일치".to_string()))
                        } else if gain < min_gain {
                            (false, Some(format!("새로 읽힌 문장 부족 ({gain} < {min_gain})")))
                        } else {
                            (true, None)
                        };
                        if ok {
                            let src = first_match_src(failures, name).unwrap_or(RuleSource {
                                law: String::new(),
                                art: 0,
                                text: String::new(),
                            });
                            rules.push(NounRule {
                                noun: name.clone(),
                                term_id: term.term_id.clone(),
                                source: "lstrmAI".to_string(),
                                src,
                            });
                        }
                        vs.push(GateVerdict {
                            rule: label,
                            to: None,
                            ok,
                            why,
                            gain,
                            examples,
                        });
                    }
                    (rules, vs)
                }));
            }
            handles.into_iter().map(|h| h.join().unwrap()).collect()
        })
    };
    for (rs, vs) in noun_parts {
        table.nouns.extend(rs);
        verdicts.extend(vs);
    }

    // 명사 보강만으로 이미 파싱되는 문장은 불필요한 동의어 치환을 막기 위해 2단계에서 제외한다.
    let after_nouns = TermTable::from_entries(
        table.nouns.iter().map(|n| n.noun.clone()).collect(),
        vec![],
    );
    let sub_fails: Vec<&FailureRecord> = if after_nouns.is_empty() {
        active_fails.clone()
    } else {
        active_fails
            .iter()
            .copied()
            .filter(|r| !parse_with_table(r, &after_nouns).0)
            .collect()
    };

    // 2. 동의어(`140301`) 치환 후보 병렬 평가: find 별 distinct 동의어 대상 수를 먼저 집계 (1:N 거부용)
    let mut syn_targets_by_find: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for rel in relations {
        if rel.rel_cd == REL_SYNONYM && rel.daily_term != rel.legal_term {
            syn_targets_by_find
                .entry(rel.daily_term.clone())
                .or_default()
                .insert(rel.legal_term.clone());
        }
    }

    // 동일 (find, to) 중복 제거 (결정적 BTreeMap)
    let mut sub_cands_map: BTreeMap<(String, String), &TermRelation> = BTreeMap::new();
    for rel in relations {
        if sub_fails.iter().any(|r| r.text.contains(&rel.daily_term)) {
            sub_cands_map
                .entry((rel.daily_term.clone(), rel.legal_term.clone()))
                .or_insert(rel);
        }
    }
    let sub_cands: Vec<((String, String), &TermRelation)> = sub_cands_map.into_iter().collect();
    let sub_workers = 4usize.min(sub_cands.len().max(1));
    let sub_chunk = (sub_cands.len() + sub_workers - 1) / sub_workers;

    let sub_parts: Vec<(Vec<SubRule>, Vec<GateVerdict>)> = if sub_cands.is_empty() {
        Vec::new()
    } else {
        std::thread::scope(|s| {
            let mut handles = Vec::new();
            for chunk in sub_cands.chunks(sub_chunk) {
                let sub_fails_ref = &sub_fails;
                let syn_ref = &syn_targets_by_find;
                handles.push(s.spawn(move || {
                    let mut rules = Vec::new();
                    let mut vs = Vec::new();
                    for ((find, to), rel) in chunk {
                        let label = format!("S:{find}->{to}");
                        let distinct_targets = syn_ref.get(find).map_or(0, |st| st.len());
                        if let Some(why) =
                            validate_sub(find, to, &rel.rel_cd, rel.homonym, distinct_targets)
                        {
                            vs.push(GateVerdict {
                                rule: label,
                                to: Some(to.clone()),
                                ok: false,
                                why: Some(why.to_string()),
                                gain: 0,
                                examples: Vec::new(),
                            });
                            continue;
                        }
                        let extra_noun = legal_terms
                            .iter()
                            .find(|t| {
                                t.name == *to && !t.homonym && validate_noun(&t.name, false).is_none()
                            })
                            .map(|t| vec![t.name.clone()])
                            .unwrap_or_default();
                        let cand_table =
                            TermTable::from_entries(extra_noun, vec![(find.clone(), to.clone())]);
                        let mut gain = 0u64;
                        let mut bad_mod = false;
                        let mut examples = Vec::new();
                        for rec in sub_fails_ref {
                            if !rec.text.contains(find.as_str()) {
                                continue;
                            }
                            let (ok, mods) = parse_with_table(rec, &cand_table);
                            if ok {
                                if !modality_ok(&rec.text, &mods) {
                                    bad_mod = true;
                                    break;
                                }
                                gain += rec.count;
                                if examples.len() < 3 {
                                    examples.push(rec.text.clone());
                                }
                            }
                        }
                        let (ok, why) = if bad_mod {
                            (false, Some("양상 충실도 불일치".to_string()))
                        } else if gain < min_gain {
                            (false, Some(format!("새로 읽힌 문장 부족 ({gain} < {min_gain})")))
                        } else {
                            (true, None)
                        };
                        if ok {
                            let src = first_match_src(failures, find).unwrap_or(RuleSource {
                                law: String::new(),
                                art: 0,
                                text: String::new(),
                            });
                            rules.push(SubRule {
                                find: find.clone(),
                                to: to.clone(),
                                term_id: rel.rel_id.clone(),
                                rel_cd: rel.rel_cd.clone(),
                                source: rel.source.clone(),
                                src,
                            });
                        }
                        vs.push(GateVerdict {
                            rule: label,
                            to: Some(rel.legal_term.clone()),
                            ok,
                            why,
                            gain,
                            examples,
                        });
                    }
                    (rules, vs)
                }));
            }
            handles.into_iter().map(|h| h.join().unwrap()).collect()
        })
    };
    for (rs, vs) in sub_parts {
        table.substitutions.extend(rs);
        verdicts.extend(vs);
    }

    table.nouns.sort_by(|a, b| a.noun.cmp(&b.noun));
    table.substitutions.sort_by(|a, b| a.find.cmp(&b.find));
    (table, verdicts)
}

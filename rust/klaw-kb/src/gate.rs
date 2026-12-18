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
use ksem_front::grammar::compute_tags;
use ksem_front::kterm::TermTable;
use ksem_front::{analyze_item_with_table, analyze_text_with_table, V};
use std::collections::{BTreeMap, BTreeSet};

fn is_han(c: char) -> bool {
    ('가'..='힣').contains(&c)
}

/// 비고가 동음이의어를 뜻하는지. `동음이의어 아님`·`비동음` 은 거짓이다 (#756).
fn note_marks_homonym(note: &str) -> bool {
    let n = note.trim();
    if !n.contains("동음이의") {
        return false;
    }
    !(n.contains("아님")
        || n.contains("아니")
        || n.contains("없음")
        || n.contains("없다")
        || n.contains("비동음"))
}

/// 후보 명사를 실패 문장 어절과 맞추기 위한 토큰 키.
///
/// 어절 앞뒤의 문장부호를 떼고, 가운뎃점처럼 어절을 가르는 문자로 나누고,
/// 흔한 조사 꼬리를 뗀 형태도 함께 넣는다. `(주식분할)`, `주식분할.`, `주식분할의`,
/// `주식분할·병합` 이 모두 `주식분할` 로 잡힌다 (#756).
fn token_keys(text: &str) -> Vec<String> {
    const DELIMS: &[char] = &[
        ',', '.', ';', ':', '(', ')', '[', ']', '{', '}', '"', '\'', '「', '」', '『', '』', '<',
        '>', '?', '!', '~', '·', 'ㆍ', '/', '-', '_', '…', '`', '“', '”', '‘', '’', '∙', '•',
    ];
    const JOSA: &[&str] = &[
        "에게서",
        "에게는",
        "에게도",
        "에서는",
        "에서도",
        "에서만",
        "으로서",
        "으로써",
        "으로는",
        "으로도",
        "으로부터",
        "부터는",
        "까지는",
        "까지도",
        "이라는",
        "이라고",
        "에게",
        "에서",
        "으로",
        "부터",
        "까지",
        "이나",
        "에는",
        "에도",
        "로서",
        "로써",
        "보다",
        "처럼",
        "마다",
        "의",
        "은",
        "는",
        "이",
        "가",
        "을",
        "를",
        "에",
        "로",
        "와",
        "과",
        "도",
        "만",
        "나",
    ];
    let mut out: BTreeSet<String> = BTreeSet::new();
    for raw in text.split(|c: char| c.is_whitespace() || DELIMS.contains(&c)) {
        let t = raw.trim_matches(|c: char| !is_han(c));
        if t.is_empty() {
            continue;
        }
        out.insert(t.to_string());
        for j in JOSA {
            if let Some(stem) = t.strip_suffix(j) {
                if stem.chars().count() >= 2 {
                    out.insert(stem.to_string());
                }
            }
        }
    }
    out.into_iter().collect()
}

fn is_hangul_or_space(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| is_han(c) || c == ' ')
}

/// 한글이 아닌 문자를 경계로 하는 낱말 검사. `못자리`의 `못`, `금지행위`의 `금지` 처럼
/// 더 큰 단어의 일부인 글자는 표지로 보지 않는다 (#756).
fn contains_token(s: &str, token: &str) -> bool {
    let mut start = 0usize;
    while let Some(pos) = s[start..].find(token) {
        let i = start + pos;
        let before = s[..i].chars().next_back();
        let after = s[i + token.len()..].chars().next();
        if before.map_or(true, |c| !is_han(c)) && after.map_or(true, |c| !is_han(c)) {
            return true;
        }
        start = i + token.len();
    }
    false
}

/// 부정·금지 표지. 짧은 표지는 낱말 경계에서만 본다.
fn has_negation(s: &str) -> bool {
    const PLAIN: &[&str] = &[
        "아니",
        "없",
        "않",
        "못한다",
        "못하다",
        "못하여",
        "못할",
        "못하게",
        "못함",
        "할 수",
        "할수",
        "불가",
        "그러하지",
        "말아야",
    ];
    const BOUNDED: &[&str] = &["금지", "못", "마라"];
    PLAIN.iter().any(|t| s.contains(t)) || BOUNDED.iter().any(|t| contains_token(s, t))
}

/// 의무 표지. 공백 없는 `하여야한다`, `의무가 있다` 도 본다 (#756).
fn has_obligation(s: &str) -> bool {
    const OBL: &[&str] = &[
        "하여야 한다",
        "하여야한다",
        "해야 한다",
        "해야한다",
        "의무가 있다",
        "의무가있다",
        "의무를 진다",
        "의무를진다",
        "의무가 발생",
    ];
    OBL.iter().any(|t| s.contains(t))
}

fn has_modality_or_negation(s: &str) -> bool {
    has_negation(s) || has_obligation(s)
}

fn has_korean_numeral_article_ref(s: &str) -> bool {
    const NUMS: &[char] = &[
        '일', '이', '삼', '사', '오', '육', '칠', '팔', '구', '십', '백', '천',
    ];
    const UNITS: &[char] = &['조', '항', '호', '목', '편', '장', '절'];
    let cs: Vec<char> = s.chars().collect();
    let n = cs.len();
    for i in 0..n {
        if cs[i] != '제' {
            continue;
        }
        // '규제사항'·'공제사항'·'국제사절' 등 어절 내부의 한자어 '제'를 배제한다.
        if i > 0 && cs[i - 1] != ' ' && !UNITS.contains(&cs[i - 1]) && !NUMS.contains(&cs[i - 1]) {
            continue;
        }
        let mut j = i + 1;
        while j < n && cs[j] == ' ' {
            j += 1;
        }
        let num_start = j;
        while j < n && NUMS.contains(&cs[j]) {
            j += 1;
        }
        if j > num_start {
            while j < n && cs[j] == ' ' {
                j += 1;
            }
            if j < n && UNITS.contains(&cs[j]) {
                // '제사장'(祭祀長) 단일 일반명사 예외
                let matched: String = cs[i..=j].iter().collect();
                if matched == "제사장" {
                    continue;
                }
                let k = j + 1;
                let after_ok = if k == n || cs[k] == ' ' || cs[k] == '제' {
                    true
                } else {
                    let tail: String = cs[k..].iter().collect();
                    const ALLOWED_AFTER: &[&str] = &[
                        "의", "에서", "에게", "으로", "부터", "까지", "이나", "에는", "에도", "에",
                        "은", "는", "이", "가", "을", "를", "와", "과", "로", "및", "도", "만",
                        "나",
                    ];
                    ALLOWED_AFTER.iter().any(|p| tail.starts_with(p))
                };
                if after_ok {
                    return true;
                }
            }
        }
    }
    false
}

fn has_article_ref_or_digit(s: &str) -> bool {
    s.chars()
        .any(|c| c.is_ascii_digit() || ('0'..='9').contains(&c) || matches!(c, '①'..='㊿'))
        || has_korean_numeral_article_ref(s)
        || s.chars().any(|c| {
            matches!(
                c,
                '(' | ')' | '[' | ']' | '「' | '」' | '"' | '\'' | ',' | '.'
            )
        })
}

fn is_closed_class(w: &str) -> bool {
    const CLOSED: &[&str] = &[
        "및",
        "또는",
        "그리고",
        "혹은",
        "내지",
        "또한",
        "다만",
        "그",
        "이",
        "각",
        "해당",
        "모든",
        "어느",
        "다음",
        "당해",
        "동",
        "본",
        "매",
        "전",
        "위",
        "아래",
        "같은",
        "다른",
        "기타",
        "높은",
        "많은",
        "적은",
        "작은",
        "큰",
        "따라",
        "의하여",
        "관하여",
        "대하여",
        "위하여",
        "통하여",
        "거쳐",
        "없이",
        "외에",
        "내에",
        "후에",
        "전에",
        "한",
        "할",
        "된",
        "될",
        "인",
        "하는",
        "되는",
        "받은",
        "있는",
        "없는",
        // 시간·정도·양태 부사와 부사성 어절 (#835): 명사 후보로 들어가면 격자에
        // `N` 태그가 강제 추가돼 명사로 읽히는 경로가 열린다.
        // (`상호`·`지체`·`적극`·`월할`·`일할`처럼 명사·부사 겸용인 어휘는 제외)
        "각각",
        "계속",
        "계속하여",
        "다시",
        "매년",
        "매월",
        "매일",
        "모두",
        "미리",
        "즉시",
        "지체없이",
        "최대한",
        "서로",
        "함께",
        "더불어",
        "아울러",
        "나란히",
        "달리",
        "별도로",
        "따로",
        "같이",
        "반드시",
        "성실히",
        "공정하게",
        "신속히",
        "신속하게",
        "이미",
        "특히",
        "항상",
        "수시로",
        "정기적으로",
        "적극적으로",
        "언제나",
        "그러나",
        "그러므로",
        "누구에게나",
        "어디서나",
        "어디에나",
        "어디까지나",
        "어느때나",
        "얼마나",
        "너무나",
        "더구나",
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
        "하는",
        "되는",
        "있는",
        "없는",
        "않는",
        "받는",
        "아니한",
        "않은",
        "하여",
        "되어",
        "하면",
        "되면",
        "경우",
        "때",
    ];
    if BAD_ENDINGS.iter().any(|e| noun.ends_with(e)) {
        return Some("활용형이나 조건 꼴");
    }
    const JOSA_ENDINGS: &[&str] = &[
        "에게", "에서", "부터", "까지", "으로", "로서", "로써", "마다", "에도", "아서", "어서",
        "에",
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
    if find != find.trim() || to != to.trim() {
        return Some("앞뒤 공백 포함");
    }
    if find.contains("  ") || to.contains("  ") {
        return Some("연속 공백 포함");
    }
    if !find.chars().any(is_han) || !to.chars().any(is_han) {
        return Some("한글 어절 아님");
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
    // 관형사·형용사 활용형(`새로운`·`…스러운`·`…다운`, 또는 격자에서 `ADNW` 전용인 어절)을
    // 명사로 바꾸면 품사가 달라져 서술·부사 위치에서 문법이 깨진 채 치환된다 (#835).
    if is_adnominal_to_noun_sub(find, to) {
        return Some("관형사·형용사 활용형 치환");
    }
    // 현행 법령의 표준 용어는 동의어 관계만으로 다른 용어로 바꾸지 않는다 (#835).
    const STANDARD_TERMS: &[&str] = &["징계", "지급"];
    if STANDARD_TERMS.contains(&find) {
        return Some("표준 법령 용어 치환");
    }
    None
}

/// 관형사·형용사 관형형(`새로운`·`자연스러운`·`사람다운`, 또는 격자에서 `ADNW`로만 태깅되는 어절)을
/// 비관형형 명사로 치환하는지 판정한다 (#835).
///
/// `다운` 단독이나 `카운트다운`·`셧다운` 같은 외래어 복합명사는 관형형이 아니므로 허용한다.
fn is_adnominal_to_noun_sub(find: &str, to: &str) -> bool {
    const LOANWORD_DAUN_STEMS: &[&str] = &[
        "카운트", "셧", "록", "락", "브레이크", "멜트", "터치", "드롭", "마크", "스텝", "쿨", "쇼",
        "런", "턴", "톱", "탑",
    ];
    if !find.contains(' ') && !to.contains(' ') {
        let f_tags = compute_tags(find);
        let t_tags = compute_tags(to);
        if !f_tags.is_empty()
            && f_tags.iter().all(|(tag, _)| *tag == "ADNW")
            && !t_tags.iter().any(|(tag, _)| *tag == "ADNW")
        {
            return true;
        }
    }
    if find
        .strip_suffix("스러운")
        .or_else(|| find.strip_suffix("로운"))
        .is_some_and(|stem| !stem.is_empty())
    {
        return true;
    }
    if let Some(stem) = find.strip_suffix("다운") {
        if !stem.is_empty() && !LOANWORD_DAUN_STEMS.contains(&stem) {
            return true;
        }
    }
    false
}

/// 출처 문장이 두 어절 이상이고 `ksem-front`의 `TermTable::match_nouns`가 후보 명사를
/// 조사 없는 독립 어절로 실제 적중하는지 확인한다 (#835).
///
/// `신고서로` 안의 `서로`, `적극행정` 안의 `적극`, `적격물적분할에` 안의 `적격물적분할`처럼
/// `match_nouns`(조사 없는 어절 정확 일치)가 적중하지 않는 문장이나 한 단어뿐인 단편은 제외한다.
fn source_shows_noun(text: &str, noun: &str) -> bool {
    TermTable::source_hits_noun(text, noun)
}

fn check_baseline_ok(rec: &FailureRecord, empty: &TermTable) -> bool {
    if matches!(rec.unit.as_str(), "item" | "mok") {
        analyze_item_with_table(&rec.text, empty).0
    } else {
        let out = analyze_text_with_table(&rec.text, false, empty);
        !out.is_empty()
            && out
                .iter()
                .all(|v| matches!(v.get("ok"), Some(V::Bool(true))))
    }
}

fn parse_with_table(rec: &FailureRecord, table: &TermTable) -> (bool, Vec<(String, String)>) {
    if matches!(rec.unit.as_str(), "item" | "mok") {
        let (ok, v) = analyze_item_with_table(&rec.text, table);
        if !ok {
            return (false, Vec::new());
        }
        let mut mods = Vec::new();
        if let Some(V::Str(m)) = v.get("mod") {
            let clause = match v.get("text") {
                Some(V::Str(s)) => s.clone(),
                _ => rec.text.clone(),
            };
            mods.push((clause, m.clone()));
        }
        (true, mods)
    } else {
        let out = analyze_text_with_table(&rec.text, false, table);
        if out.is_empty()
            || !out
                .iter()
                .all(|v| matches!(v.get("ok"), Some(V::Bool(true))))
        {
            return (false, Vec::new());
        }
        let mut mods = Vec::new();
        for v in out {
            if let Some(V::Str(m)) = v.get("mod") {
                let clause = match v.get("text") {
                    Some(V::Str(s)) => s.clone(),
                    _ => rec.text.clone(),
                };
                mods.push((clause, m.clone()));
            }
        }
        (true, mods)
    }
}

/// 원문 부정/의무 표지와 새로 파싱된 양상 사이의 충실도 검사.
///
/// 표지는 **같은 절** 안에서만 대조한다. 한 문장의 `PERM` 과 다른 문장의 의무 표지를
/// 섞어 거부하지 않는다 (#756).
fn modality_ok(mods: &[(String, String)]) -> bool {
    for (clause, m) in mods {
        if m != "PERM" {
            continue;
        }
        if has_negation(clause) || has_obligation(clause) {
            return false;
        }
    }
    true
}

fn pick_better_rescued_src(
    cur: &mut Option<(bool, u64, RuleSource)>,
    rec: &FailureRecord,
    noun: Option<&str>,
) {
    // 명사 규칙의 출처는 후보가 독립 어절로 나타나는 문장만 고른다 (#835).
    if let Some(noun) = noun {
        if !source_shows_noun(&rec.text, noun) {
            return;
        }
    }
    let has_law = !rec.law.is_empty();
    let cand_src = RuleSource {
        law: rec.law.clone(),
        art: rec.art,
        text: rec.text.clone(),
    };
    let replace = match cur {
        None => true,
        Some((cur_has_law, cur_cnt, cur_src)) => {
            (has_law, rec.count) > (*cur_has_law, *cur_cnt)
                || ((has_law, rec.count) == (*cur_has_law, *cur_cnt)
                    && (&cand_src.law, cand_src.art, &cand_src.text)
                        < (&cur_src.law, cur_src.art, &cur_src.text))
        }
    };
    if replace {
        *cur = Some((has_law, rec.count, cand_src));
    }
}

#[derive(Clone)]
struct AggNounCand {
    name: String,
    term_id: String,
    homonym: bool,
}

#[derive(Clone)]
struct AggSubCand {
    find: String,
    to: String,
    rel_id: String,
    rel_cd: String,
    source: String,
    homonym: bool,
}

fn effective_rel_cd(rel: &TermRelation) -> String {
    let name = rel.rel_name.trim();
    if rel.rel_cd == REL_SYNONYM && !name.is_empty() && name != "동의어" {
        return format!("CONFLICT:{name}");
    }
    rel.rel_cd.clone()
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
        for w in token_keys(&rec.text) {
            let e = word_to_fails.entry(w).or_default();
            if e.last() != Some(&idx) {
                e.push(idx);
            }
        }
    }

    // 동음이의어 집합을 입력 순서와 무관하게 먼저 구축한다 (#612).
    let mut homonym_legal_names: BTreeSet<String> = BTreeSet::new();
    for t in legal_terms {
        if t.homonym || note_marks_homonym(&t.note) {
            homonym_legal_names.insert(t.name.clone());
        }
    }

    // 1. 법령용어 명사(`lstrmAI`) 후보 병렬 평가 (결과는 사전순·순서 무관 병합으로 결정적)
    let mut noun_cands_map: BTreeMap<String, AggNounCand> = BTreeMap::new();
    for t in legal_terms {
        if !word_to_fails.contains_key(&t.name) {
            continue;
        }
        let is_hom = homonym_legal_names.contains(&t.name);
        noun_cands_map
            .entry(t.name.clone())
            .and_modify(|e| {
                e.homonym |= is_hom;
                if !t.term_id.is_empty() && (e.term_id.is_empty() || t.term_id < e.term_id) {
                    e.term_id = t.term_id.clone();
                }
            })
            .or_insert_with(|| AggNounCand {
                name: t.name.clone(),
                term_id: t.term_id.clone(),
                homonym: is_hom,
            });
    }
    let noun_cands: Vec<AggNounCand> = noun_cands_map.into_values().collect();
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
                    for term in chunk {
                        let name = &term.name;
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
                        let mut rescued_src: Option<(bool, u64, RuleSource)> = None;
                        if let Some(idxs) = idx_ref.get(name.as_str()) {
                            for &i in idxs {
                                let rec = active_ref[i];
                                let (ok, mods) = parse_with_table(rec, &cand_table);
                                if ok {
                                    if !modality_ok(&mods) {
                                        bad_mod = true;
                                        break;
                                    }
                                    if source_shows_noun(&rec.text, name) {
                                        gain = gain.saturating_add(rec.count);
                                        pick_better_rescued_src(&mut rescued_src, rec, Some(name));
                                        if examples.len() < 3 && !examples.contains(&rec.text) {
                                            examples.push(rec.text.clone());
                                        }
                                    }
                                }
                            }
                        }
                        let (ok, why) = if bad_mod {
                            (false, Some("양상 충실도 불일치".to_string()))
                        } else if gain < min_gain {
                            (
                                false,
                                Some(format!("새로 읽힌 문장 부족 ({gain} < {min_gain})")),
                            )
                        } else if rescued_src.is_none() {
                            // 이득이 0이거나 구제된 문장이 없으면 빈 출처 규칙을 내보내지 않는다.
                            (false, Some("구제된 문장 출처 없음".to_string()))
                        } else {
                            (true, None)
                        };
                        if ok {
                            let src = rescued_src.map(|(_, _, s)| s).unwrap_or(RuleSource {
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
    let after_noun_names: Vec<String> = table.nouns.iter().map(|n| n.noun.clone()).collect();
    let after_nouns = TermTable::from_entries(after_noun_names.clone(), vec![]);
    let sub_fails: Vec<&FailureRecord> = if after_nouns.is_empty() {
        active_fails.clone()
    } else {
        active_fails
            .iter()
            .copied()
            .filter(|r| !parse_with_table(r, &after_nouns).0)
            .collect()
    };

    // 2. 동의어(`140301`) 치환 후보 병렬 평가: find 별 distinct 동의어 대상 수 및 동음이의어 여부를 순서 무관하게 집계 (#612)
    // 같은 일상용어가 다른 법령용어로 매핑되면 관계 종류와 무관하게 모호하다 (#756).
    let mut targets_by_find: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut homonym_daily_names: BTreeSet<String> = BTreeSet::new();
    for rel in relations {
        if rel.homonym || note_marks_homonym(&rel.note) {
            homonym_daily_names.insert(rel.daily_term.clone());
        }
        if rel.daily_term != rel.legal_term {
            targets_by_find
                .entry(rel.daily_term.clone())
                .or_default()
                .insert(rel.legal_term.clone());
        }
    }

    // 동일 (find, to) 중복 제거 — 동음이의어·비동의어 충돌을 순서와 무관하게 보수적으로 병합
    let mut sub_cands_map: BTreeMap<(String, String), AggSubCand> = BTreeMap::new();
    for rel in relations {
        if !sub_fails.iter().any(|r| r.text.contains(&rel.daily_term)) {
            continue;
        }
        let rel_cd = effective_rel_cd(rel);
        let is_hom = rel.homonym
            || note_marks_homonym(&rel.note)
            || homonym_daily_names.contains(&rel.daily_term)
            || homonym_legal_names.contains(&rel.legal_term);
        sub_cands_map
            .entry((rel.daily_term.clone(), rel.legal_term.clone()))
            .and_modify(|e| {
                e.homonym |= is_hom;
                if rel_cd != REL_SYNONYM && (e.rel_cd == REL_SYNONYM || rel_cd < e.rel_cd) {
                    e.rel_cd = rel_cd.clone();
                }
                if !rel.rel_id.is_empty() && (e.rel_id.is_empty() || rel.rel_id < e.rel_id) {
                    e.rel_id = rel.rel_id.clone();
                }
                if !rel.source.is_empty() && (e.source.is_empty() || rel.source < e.source) {
                    e.source = rel.source.clone();
                }
            })
            .or_insert_with(|| AggSubCand {
                find: rel.daily_term.clone(),
                to: rel.legal_term.clone(),
                rel_id: rel.rel_id.clone(),
                rel_cd,
                source: rel.source.clone(),
                homonym: is_hom,
            });
    }
    let legal_term_names: BTreeSet<&str> = legal_terms.iter().map(|t| t.name.as_str()).collect();
    let sub_cands: Vec<AggSubCand> = sub_cands_map.into_values().collect();
    let sub_workers = 4usize.min(sub_cands.len().max(1));
    let sub_chunk = (sub_cands.len() + sub_workers - 1) / sub_workers;

    let sub_parts: Vec<(Vec<SubRule>, Vec<GateVerdict>)> = if sub_cands.is_empty() {
        Vec::new()
    } else {
        std::thread::scope(|s| {
            let mut handles = Vec::new();
            for chunk in sub_cands.chunks(sub_chunk) {
                let sub_fails_ref = &sub_fails;
                let syn_ref = &targets_by_find;
                let noun_names_ref = &after_noun_names;
                let legal_names_ref = &legal_term_names;
                handles.push(s.spawn(move || {
                    let mut rules = Vec::new();
                    let mut vs = Vec::new();
                    for rel in chunk {
                        let find = &rel.find;
                        let to = &rel.to;
                        let label = format!("S:{find}->{to}");
                        let distinct_targets = syn_ref.get(find).map_or(0, |st| st.len());
                        let reject_why =
                            validate_sub(find, to, &rel.rel_cd, rel.homonym, distinct_targets)
                                .or_else(|| {
                                    // 이미 법령용어(`lstrmAI`)로 등록된 표준 용어는 다른 어휘로 역치환하지 않는다 (#835).
                                    legal_names_ref
                                        .contains(find.as_str())
                                        .then_some("표준 법령 용어 치환")
                                });
                        if let Some(why) = reject_why {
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
                        // 평가 표는 실제로 내보낼 표(채택된 명사 + 이 치환)와 같아야 한다.
                        // 임시 명사를 넣어 이득을 재고 채택 표에서 빼면 게이트와 실제 표가
                        // 어긋난다 (#756).
                        let sub_only_table =
                            TermTable::from_entries(vec![], vec![(find.clone(), to.clone())]);
                        let cand_table = TermTable::from_entries(
                            noun_names_ref.clone(),
                            vec![(find.clone(), to.clone())],
                        );
                        let mut gain = 0u64;
                        let mut bad_mod = false;
                        let mut examples = Vec::new();
                        let mut rescued_src: Option<(bool, u64, RuleSource)> = None;
                        for rec in sub_fails_ref {
                            if sub_only_table.apply(&rec.text).1.is_empty() {
                                continue;
                            }
                            let (ok, mods) = parse_with_table(rec, &cand_table);
                            if ok {
                                if !modality_ok(&mods) {
                                    bad_mod = true;
                                    break;
                                }
                                gain = gain.saturating_add(rec.count);
                                pick_better_rescued_src(&mut rescued_src, rec, None);
                                if examples.len() < 3 && !examples.contains(&rec.text) {
                                    examples.push(rec.text.clone());
                                }
                            }
                        }
                        let (ok, why) = if bad_mod {
                            (false, Some("양상 충실도 불일치".to_string()))
                        } else if gain < min_gain {
                            (
                                false,
                                Some(format!("새로 읽힌 문장 부족 ({gain} < {min_gain})")),
                            )
                        } else if rescued_src.is_none() {
                            // 이득이 0이거나 구제된 문장이 없으면 빈 출처 규칙을 내보내지 않는다.
                            (false, Some("구제된 문장 출처 없음".to_string()))
                        } else {
                            (true, None)
                        };
                        if ok {
                            let src = rescued_src.map(|(_, _, s)| s).unwrap_or(RuleSource {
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
                            to: Some(to.clone()),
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

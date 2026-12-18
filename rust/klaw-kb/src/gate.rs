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
use ksem_front::grammar::{batchim, compute_tags};
use ksem_front::kterm::TermTable;
use ksem_front::{analyze_item_with_table, analyze_text_with_table, V};
use std::collections::{BTreeMap, BTreeSet};

fn is_han(c: char) -> bool {
    ('가'..='힣').contains(&c)
}

/// 비고가 동음이의어를 뜻하는지. `동음이의어 아님`·`비동음` 은 거짓이다 (#756, #885).
///
/// 공백을 없애 `동음 이의어` 도 잡고, 이중 부정(`없음이 아님`)이나 미확인 표현
/// (`아님을 확인할 수 없음`)은 보수적으로 동음이의어로 본다. `해당하지 않음`·`무관`은
/// 동음이의어가 아니다.
pub(crate) fn note_marks_homonym(note: &str) -> bool {
    let mut n = String::with_capacity(note.len());
    let mut orig_pos: Vec<usize> = Vec::new();
    for (idx, c) in note.char_indices() {
        if !c.is_whitespace() && !matches!(c, '·' | 'ㆍ' | '∙' | '•' | '-') {
            let start_b = n.len();
            n.push(c);
            for _ in start_b..n.len() {
                orig_pos.push(idx);
            }
        }
    }
    if !n.contains("동음이의") {
        return false;
    }
    // 출현 위치마다 바로 뒤 술어만 본다. 뒷절·괄호 안의 무관한 부정
    // (`있음(특이사항 없음)`)이 전체를 뒤집지 않고, 상충하는 비고는 보수적으로
    // 동음이의어로 본다 (#893).
    let mut start = 0usize;
    while let Some(pos) = n[start..].find("동음이의") {
        let i = start + pos;
        let j = i + "동음이의".len();
        // `비동음이의어`는 부정 출현으로 건너뛰되, 원문에서 앞 한글과 붙어 있는
        // `소비`·`경비`·`설비` 같은 일반 명사 끝 `비`는 접두어 `비-`로 오판하지 않는다.
        let is_prefix_bi = n[..i].ends_with('비') && {
            let bi_in_n = i - '비'.len_utf8();
            let bi_in_orig = orig_pos[bi_in_n];
            note[..bi_in_orig]
                .chars()
                .next_back()
                .map_or(true, |c| !is_han(c))
        };
        if !is_prefix_bi {
            let tail = n[j..].strip_prefix('어').unwrap_or(&n[j..]);
            if homonym_tail_marks(tail) {
                return true;
            }
        }
        start = j;
    }
    false
}

/// `동음이의어` 바로 뒤 술어만으로 판정한다 (#893).
fn homonym_tail_marks(tail: &str) -> bool {
    let mut t = tail;
    if let Some(r) = t.strip_prefix("여부") {
        t = r;
    }
    for josa in ["에는", "에도", "와는", "과는", "가", "은", "는", "도", "에", "와", "과"] {
        if let Some(r) = t.strip_prefix(josa) {
            t = r;
            break;
        }
    }
    t = t.trim_start_matches(|c| matches!(c, ':' | '=' | '/'));
    // `동음이의어(아님)`·`동음이의어(비동음)`처럼 바로 뒤 괄호로 부정한 경우만 풀고,
    // `동음이의어(특이사항 없음)`처럼 무관한 부수 괄호는 열지 않는다.
    let paren_inner = t
        .strip_prefix('(')
        .and_then(|r| r.split_once(')').map(|(inner, _)| inner));
    let check = |s: &str| -> Option<bool> {
        // 이중 부정·미확인: 부정 명제를 확인할 수 없거나 뒤집은 경우.
        const DOUBLE_OR_UNKNOWN: &[&str] = &[
            "없음이아", "없음은아", "없음을아니", "아님은아", "아님이아", "아닌것은아", "아닌게아",
            "아닌것이아", "아닌건아", "아닌지", "없는것은아", "없는게아", "없지않", "아니지않",
            "해당하지않는것은아", "해당되지않는것은아", "무관하지않", "무관하다고할수없",
            "아니라고할수없", "아니라고볼수없", "아니라고보기어렵", "아니라고보기어려",
            "아니라고단정할수없", "아님으로볼수없", "아님으로단정할수없", "없다고볼수없",
            "없다고할수없", "없다고보기어렵", "없다고보기어려", "없다고단정할수없",
            "있지않다고할수없", "해당없다고할수없", "아님을확인할수없", "아님여부를확인할수없",
            "아님을알수없", "인지알수없", "인지확인할수없", "인지판단할수없", "인지미확인",
            "여부판단할수없", "여부확인할수없", "여부알수없", "여부미확인", "판단할수없",
            "확인할수없", "알수없", "단정할수없", "라고단정할수없", "이라고단정할수없",
            "임을확인할수없", "미확인", "로볼수없다고", "라고볼수없다고", "로볼수없는것은아",
            "라고볼수없는것은아", "로보기어려운것은아", "로보기어렵다고할수없",
        ];
        if DOUBLE_OR_UNKNOWN.iter().any(|p| s.starts_with(p)) {
            return Some(true);
        }
        // 긍정 명제에 붙은 `볼 수 없음`·`보기 어려움`은 부정 판정이다. `라고 할 수 없음`은
        // 미확정으로 보고 아래 기본값(보수적 참)을 유지한다.
        const NOT_AS: &[&str] = &[
            "로볼수없", "으로볼수없", "로는볼수없", "으로는볼수없", "라고볼수없", "이라고볼수없",
            "로보기어렵", "로보기어려", "으로보기어렵", "으로보기어려", "라고보기어렵",
            "라고보기어려", "이라고보기어렵", "이라고보기어려",
        ];
        if NOT_AS.iter().any(|p| s.starts_with(p)) {
            return Some(false);
        }
        // 단일 부정 술어. `해당없음`이 긍정 `해당`보다 먼저 걸리도록 앵커로 본다.
        const NEGATIVE: &[&str] = &[
            "아님", "아니", "아닌", "없음", "없다", "없는", "없어", "없을", "있지않", "해당없",
            "해당사항없", "해당사항이없", "해당하지않", "해당되지않", "해당안", "무관",
            "임이아님", "임은아님", "이다는아님", "관련없", "관련이없", "비동음",
        ];
        if NEGATIVE.iter().any(|p| s.starts_with(p)) {
            return Some(false);
        }
        None
    };
    if let Some(res) = check(t) {
        return res;
    }
    if let Some(inner) = paren_inner {
        if let Some(res) = check(inner) {
            return res;
        }
    }
    // 명시 긍정(`있음`·`임`·`해당`·`이나`)과 판정 없는 언급은 보수적으로 동음이의어로 본다.
    true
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

/// 활용·조건 꼴의 어절 끝(명사 후보·치환 양쪽의 품사 검사에 쓴다).
/// `월할`·`일할`처럼 명사로도 쓰는 `할` 꼬리와, `어린이`·`세미나`처럼 명사로 굳은
/// `이`·`나` 꼬리는 넣지 않는다 (#885).
const VERB_CONDITION_ENDINGS: &[&str] = &[
    // 하다 활용 (축약형 포함)
    "하십시오", "하였습니다", "하였다", "하였고", "하였으며", "하였으나", "하였지만", "하여야",
    "하여서", "하도록", "하거나", "하므로", "하면서", "하겠", "하되", "하라", "합니다",
    "합니까", "한다면", "한다고", "한다는", "한다", "하다", "하고", "하며", "하면", "하여", "해야",
    "하지", "하게", "하던", "하는", "하기에", "하기로", "하기",
    "했습니다", "했다", "했고", "했으며", "했으나", "했지만", "해요", "했음", "했음을",
    // 되다 활용 (축약형 포함)
    "되었습니다", "되었다", "되었고", "되었으며", "되었으나", "되었지만", "됩니다", "됩니까",
    "된다면", "된다는", "된다", "되고", "되며", "되면", "되어야", "되어서", "되어", "되도록",
    "되거나", "되지", "되게", "되던", "되는", "되기",
    "됐습니다", "됐다", "됐고", "됐으며", "됐으나", "됐지만", "돼야", "돼서", "돼요", "됐음",
    "됐음을",
    // 있다/없다/않다
    "있습니다", "있었다", "있었습니다", "있다면", "있다는", "있다", "있도록", "있거나",
    "있으면", "있으며", "있고", "있어야", "있어서", "있어", "있지", "있기", "있게", "있던",
    "있는", "있음을", "있음", "있을", "있었",
    "없습니다", "없었다", "없었습니다", "없다면", "없다는", "없다", "없도록", "없거나",
    "없으면", "없으며", "없고", "없어야", "없어서", "없어", "없지", "없기", "없게", "없던",
    "없는", "없음을", "없음", "없을", "없었",
    "않습니다", "않았다", "않았습니다", "않는다면", "않는다는", "않는다", "않도록", "않거나",
    "않으면", "않으며", "않고", "않아야", "않아서", "않아", "않지", "않기", "않게", "않는",
    "않은", "않음", "않다",
    // 받다 활용
    "받습니다", "받았습니다", "받았다", "받았고", "받았으며", "받았으나", "받았지만", "받는다",
    "받도록", "받거나", "받으면", "받으며", "받고", "받아야", "받아서", "받아", "받지",
    "받기", "받게", "받던", "받는", "받은", "받을", "받았",
    // 조건·일반 활용 어미·서술격 의문형
    "아니한다", "아니하고", "아니하며", "아니하여", "아니하는", "아니한", "아니면", "아니다",
    "아니함", "아니라", "으려면", "하려면", "되려면", "려면", "으면서", "면서", "으므로",
    "므로", "은데", "는데", "지만", "습니다", "입니까", "는다면", "는다고", "는다는", "는다",
    "으면",
];

/// 종결·서술형 활용(동사→명사, 명사→동사로 품사가 어긋나는 치환 검사용).
/// `-거나`·`-어`·`-해` 같은 연결형은 일상용어 동의어 표에 실제로 쓰이므로 막지 않는다.
/// `하자`(瑕疵)처럼 명사와 겹치는 꼴은 넣지 않는다.
const FINITE_PREDICATE_ENDINGS: &[&str] = &[
    "한다", "된다", "받는다", "는다", "있는다", "없는다", "않는다", "이다", "있다", "없다", "않다",
    "합니다", "됩니다", "받습니다", "습니다", "있습니다", "없습니다", "않습니다", "입니다",
    "합니까", "됩니까", "입니까", "하였다", "되었다", "받았다", "했다", "됐다", "있었다", "없었다",
    "않았다", "하였습니다", "되었습니다", "받았습니다", "했습니다", "됐습니다", "있었습니다",
    "없었습니다", "않았습니다", "하십시오",
];

fn has_finite_predicate_ending(s: &str) -> bool {
    FINITE_PREDICATE_ENDINGS.iter().any(|e| s.ends_with(e))
}

/// 표지 `token`이 속한 어절 안에서만 활용형을 본다. 뒤 어절의 어미로 판정하지
/// 않으므로 `금지하는 규정`은 표지, `못자리를 설치한다`·`금지행위에 해당한다`는
/// 표지가 아니다 (#885, #893).
fn contains_marker_or_verb(s: &str, token: &str) -> bool {
    if token.is_empty() {
        return false;
    }
    let mut start = 0usize;
    while let Some(pos) = s[start..].find(token) {
        let i = start + pos;
        let j = i + token.len();
        // token을 포함하는 한글 연속 구간(어절)의 경계
        let word_start = s[..i]
            .char_indices()
            .rev()
            .take_while(|(_, c)| is_han(*c))
            .last()
            .map_or(i, |(p, _)| p);
        let word_end = s[j..]
            .char_indices()
            .take_while(|(_, c)| is_han(*c))
            .last()
            .map_or(j, |(p, c)| j + p + c.len_utf8());
        if marker_tail_ok(token, &s[word_start..i], &s[j..word_end]) {
            return true;
        }
        start = j;
    }
    false
}

fn marker_tail_ok(token: &str, prefix: &str, rest: &str) -> bool {
    // 어절 끝의 표지: 단독형(`금지`)과 서술성 복합형(`사용불가`·`출입금지`·`하지마라`).
    // `연못`처럼 `못`이 명사 일부인 경우와 `플라스마라`처럼 `-지` 없이 끝나는 명사+조사는 제외한다.
    if rest.is_empty() {
        return prefix.is_empty()
            || matches!(token, "금지" | "불가")
            || (token == "마라" && prefix.ends_with('지'));
    }
    // 접두 복합형은 `금지`·`불가`만 허용한다(`사용불가한`·`출입금지를`).
    if !prefix.is_empty() && !matches!(token, "금지" | "불가") {
        return false;
    }
    // 관형형·명사형·과거형 꼬리. 앵커 일치라 `금지한계`·`불가결한`은 걸리지 않는다.
    // `한`·`된`을 `VERB_CONDITION_ENDINGS`에 전역으로 넣으면 `기한`·`권한` 같은
    // 명사가 오탐되므로 표지 뒤 꼬리로만 본다.
    const TAILS: &[&str] = &[
        "한", "할", "함", "해", "했", "했다", "했음", "해요", "된", "될", "됨", "돼", "됐다",
        "됐음", "돼요", "요",
    ];
    if TAILS.contains(&rest) || VERB_CONDITION_ENDINGS.contains(&rest) {
        return true;
    }
    // `금지`·`불가`·`못` 뒤에 `하`/`되`로 시작하는 명사 복합어는 없고 하다/되다
    // 활용형뿐이다(`금지행위`의 `행`, `불가항력`의 `항`은 `하`와 다른 글자다).
    if rest.starts_with('하') || rest.starts_with('되') {
        return true;
    }
    // 조사 결합 명사형(`금지를`·`사용불가로`). `못`은 못(釘)과 겹쳐 제외한다.
    matches!(token, "금지" | "불가")
        && matches!(
            rest,
            "를" | "을" | "가" | "이" | "는" | "은" | "의" | "에" | "로" | "으로" | "도" | "만"
                | "와" | "과" | "에서" | "에게" | "부터" | "까지" | "이나" | "라도" | "조차"
                | "마저"
        )
}

/// 어절 앞 경계에서 시작하는 `안 된다`/`안된다` 부정 활용형인지 판정한다.
/// `방안 된다`·`초안 된다`처럼 앞 한글과 붙은 명사 끝 `안`은 배제한다 (#885).
fn has_an_doeda_negation(s: &str) -> bool {
    const FORMS: &[&str] = &[
        "안된다",
        "안됩니다",
        "안되고",
        "안되며",
        "안되어",
        "안될",
        "안되면",
        "안되는",
        "안돼",
        "안 된다",
        "안 됩니다",
        "안 되고",
        "안 되며",
        "안 되어",
        "안 될",
        "안 되면",
        "안 되는",
        "안 돼",
    ];
    let mut start = 0usize;
    while let Some(pos) = s[start..].find('안') {
        let i = start + pos;
        let before_ok = s[..i].chars().next_back().map_or(true, |c| !is_han(c));
        if before_ok && FORMS.iter().any(|f| s[i..].starts_with(f)) {
            return true;
        }
        start = i + '안'.len_utf8();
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
        "불가능",
        "그러하지",
        "말아야",
    ];
    const BOUNDED: &[&str] = &["금지", "못", "마라", "불가"];
    PLAIN.iter().any(|t| s.contains(t))
        || has_an_doeda_negation(s)
        || BOUNDED
            .iter()
            .any(|t| contains_marker_or_verb(s, t))
}

/// 의무 표지. 공백 없는 `하여야한다`, `의무가 있다`, `하여야함`·`해야함`·`의무이다` 도 본다 (#756, #885).
fn has_obligation(s: &str) -> bool {
    const OBL: &[&str] = &[
        "하여야 한다",
        "하여야한다",
        "하여야 합니다",
        "하여야합니다",
        "하여야 함",
        "하여야함",
        "해야 한다",
        "해야한다",
        "해야 합니다",
        "해야합니다",
        "해야 함",
        "해야함",
        "의무가 있다",
        "의무가있다",
        "의무를 진다",
        "의무를진다",
        "의무가 발생",
        "의무이다",
        "의무입니다",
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
    const UNITS: &[char] = &['편', '장', '절', '관', '조', '항', '호', '목'];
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
                        "나", "항", "문",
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
        "하지만",
        "따라서",
        "조속히",
        "곧바로",
    ];
    CLOSED.contains(&w)
}

/// 어절(다어절이면 마지막 어절) 끝이 이미 조사·어미로 굳었는지 판정한다 (#885).
///
/// 두 글자 이상의 조사는 형태를 가리지 않고 거부하되, 한 글자 조사(`를`·`가`·`도`·`의`·`만` 등)는
/// 어간 2자 이상(길이 상한 없음)과 받침 호응을 따지고 `국무회의`·`건축허가`·`심의결과`·`회계연도`·
/// `원자로`·`무역항만`처럼 한자어·고유어 명사로 굳은 꼬리는 예외로 둔다.
/// `세미나`·`어린이`처럼 명사인 `나`·`이` 꼬리는 목록에 넣지 않는다.
fn has_josa_ending(phrase: &str) -> bool {
    let Some(w) = phrase.split_whitespace().next_back() else {
        return false;
    };
    let cs: Vec<char> = w.chars().collect();
    if cs.len() < 2 {
        return false;
    }
    const MULTI: &[&str] = &[
        "에게서", "에게는", "에게도", "에서는", "에서도", "에서만", "으로서", "으로써", "으로는",
        "으로도", "으로부터", "으로부터는", "으로부터도", "로부터는", "로부터도", "부터는",
        "부터도", "까지는", "까지도", "까지만", "이라는", "이라고", "이지만", "이므로",
        "이든지", "이라도", "이나마", "에게", "에서", "으로", "부터", "까지", "에는",
        "에도", "에만", "로서", "로써", "로는", "로도", "보다는", "보다도", "보다", "처럼",
        "마다", "조차", "마저", "밖에", "이나", "이며", "이고", "이다", "입니다", "이면",
        "이든", "든지", "든가", "까지의", "부터의", "에서의", "으로의", "로의", "과의",
        "와의", "에까지", "에서부터", "아서", "어서",
    ];
    // 3음절 이상 명사 머리(`활주로`·`치과의`·`회로도`·`농어가`·`자치도`·`산누에` 등)와
    // 2음절 단독 `-에` 명사(`누에`·`멍에`·`지게`·`가게`)는 두 글자 조사보다 먼저 본다.
    // 생산적 2음절 한자어 머리(`회의`·`제도`·`허가`·`결과`·`항만` 등)는 2음절 단독 단어는
    // 아래 `cs.len() < 3`에서 이미 허용되므로, 3음절 `명사(2자)+조사(1자)`(`신고의`·`토지가`·
    // `규정의`·`제도로`)나 `사업자가`·`신청인도`·`위원회의`와 충돌하지 않게 4음절 이상 복합어에서만
    // 예외로 인정한다 (#885, #893).
    const EXACT_E2_NOUNS: &[&str] = &["누에", "멍에", "지게", "가게"];
    const NOUN_HEADS_3PLUS: &[&str] = &[
        "인허가", "투자가", "정치가", "외교가", "농어가", "부인과", "활주로", "배수로", "유도로",
        "원자로", "가열로", "전기로", "교차로", "지방도", "상수도", "하수도", "지하도", "경기도",
        "강원도", "충청도", "전라도", "경상도", "제주도", "정밀도", "정확도", "신뢰도", "기여도",
        "위험도", "중요도", "완성도", "만족도", "투명도", "의존도", "집중도", "성실도", "활용도",
        "적합도", "유사도", "인지도", "해상도", "전도도", "포화도", "신선도", "청정도", "오염도",
        "건조도", "경사도", "평탄도", "노후도", "진척도", "달성도", "충족도", "난이도", "복잡도",
        "민감도", "취약도", "심각도", "긴급도", "우선도", "충실도", "공헌도", "참여도", "숙련도",
        "자립도", "설계도", "배치도", "구조도", "지적도", "임야도", "조감도", "단면도", "평면도",
        "계통도", "공정도", "조직도", "분포도", "흐름도", "무인도", "자치도", "회로도", "재심의",
        "전문의", "주치의", "치과의", "구명의", "방화의", "내과의", "외과의", "산누에",
    ];
    const PRODUCTIVE_HEADS_2: &[&str] = &[
        // -가 (앞 음절 무받침)
        "허가", "휴가", "시가", "지가", "대가", "호가", "유가", "국가", "추가",
        // -과 (앞 음절 받침)
        "결과", "경과", "통과", "성과", "전과", "일과", "학과", "분과",
        // -로 (앞 음절 무받침·ㄹ받침)
        "수로", "도로", "회로", "진로", "근로",
        // -도
        "제도", "용도", "정도", "한도", "태도", "강도", "각도", "농도", "온도", "밀도", "빈도",
        "속도", "고도", "연도", "년도", "지도", "철도", "국도", "수도", "궤도", "차도", "보도",
        "양도", "매도", "명도", "위도", "경도", "진도", "심도", "점도", "순도", "습도", "조도",
        "휘도", "채도", "감도", "반도", "군도", "열도",
        // -의
        "회의", "심의", "합의", "동의", "협의", "결의", "발의", "질의", "건의", "토의", "논의",
        "이의", "주의", "명의", "혐의", "정의", "전의", "수의", "한의",
        // `법의`는 명사 머리로 굳은 꼴이 드물어 넣지 않는다. `건축법의`처럼
        // 법령명+조사 `의`가 통과하는 누수를 막는다 (#893).
        // -만
        "항만", "불만", "태만", "미만",
    ];
    const STEM_JOSA_COLLISIONS: &[&str] = &[
        "위원회의", "위원회로", "위원회로도", "심의회의", "심의회로", "심의회로도", "이사회의",
        "이사회로", "이사회로도", "협의회의", "협의회로", "협의회로도", "읍면동의", "행정동의",
        "법정동의",
        // `사업주`·`연합회`에 조사 `의`가 붙은 꼴이 `주의`·`회의` 명사 머리로
        // 통과하지 않게 한다 (#893). `죄형법정주의`·`국무회의`는 그대로 허용한다.
        "사업주의", "연합회의",
    ];
    fn is_exempt_noun_head(w: &str, cs_len: usize) -> bool {
        if EXACT_E2_NOUNS.contains(&w) {
            return true;
        }
        if STEM_JOSA_COLLISIONS.iter().any(|s| w.ends_with(s)) {
            return false;
        }
        if NOUN_HEADS_3PLUS.iter().any(|h| w.ends_with(h)) {
            return true;
        }
        if cs_len >= 4 && PRODUCTIVE_HEADS_2.iter().any(|h| w.ends_with(h)) {
            // `금융제도로`·`설계도로`처럼 `-도` 복합명사에 조사 `로`가 붙은 꼴은 `도로`(道路)가 아니다.
            if let Some(stem) = w.strip_suffix('로') {
                if w.ends_with("도로") && is_exempt_noun_head(stem, cs_len - 1) {
                    return false;
                }
            }
            return true;
        }
        false
    }
    if is_exempt_noun_head(w, cs.len()) {
        return false;
    }
    // 어절 전체가 조사·어미인 경우(`에서`·`처럼`)는 거부하되, 명사 `이면`(裏面)은
    // 어간 없는 `MULTI` 일치만으로 거부하지 않는다. 어간이 있는 `경우이면`은 거부한다.
    if MULTI.contains(&w) && w != "이면" {
        return true;
    }
    if MULTI.iter().any(|e| w.len() > e.len() && w.ends_with(e)) {
        return true;
    }
    if w.ends_with('에') {
        return true;
    }
    if cs.len() < 3 {
        return false;
    }
    let b = batchim(cs[cs.len() - 2]);
    if b < 0 {
        return false;
    }
    match cs[cs.len() - 1] {
        '를' => b == 0,
        '을' => b > 0,
        '는' => b == 0,
        '은' => b > 0,
        '가' => b == 0,
        '와' => b == 0 && !w.ends_with("기와"),
        '과' => b > 0,
        '로' => b == 0 || b == 8,
        '도' | '의' | '만' => true,
        _ => false,
    }
}

/// 부사 꼬리(`-히`, `-적으로`, `-하게`)나 폐쇄류 부사·접속으로만 보이는 어절인지 (#885).
/// `적극`·`지체`·`상호`처럼 명사·부사 겸용인 어휘는 부사로 보지 않는다.
fn is_adverb_only_word(w: &str) -> bool {
    let Some(last) = w.split_whitespace().next_back() else {
        return false;
    };
    last.ends_with("히")
        || last.ends_with("적으로")
        || last.ends_with("스럽게")
        || last.ends_with("롭게")
        || (last.chars().count() >= 3 && last.ends_with("하게"))
        || matches!(last, "곧바로" | "하지만" | "따라서")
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
    if is_adverb_only_word(noun) {
        return Some("부사·접속 어절");
    }
    if VERB_CONDITION_ENDINGS.iter().any(|e| noun.ends_with(e))
        || noun.ends_with("경우")
        || noun.ends_with("때")
    {
        return Some("활용형이나 조건 꼴");
    }
    if has_josa_ending(noun) {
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
    if has_josa_ending(find) || has_josa_ending(to) {
        return Some("조사가 이미 붙음");
    }
    // 종결·서술형 활용(`신고한다`, `통지한다`)과 부사가 한쪽에만 있으면 품사가 어긋난다 (#885).
    // `쪼개거나`·`만들어`·`배합해` 같은 연결형 일상용어는 동의어 표에 쓰이므로 막지 않는다.
    if has_finite_predicate_ending(find) != has_finite_predicate_ending(to) {
        return Some("품사가 어긋난 치환");
    }
    if is_adverb_only_word(find) != is_adverb_only_word(to) {
        return Some("품사가 어긋난 치환");
    }
    // 관형사·형용사 활용형(`새로운`·`…스러운`·`…다운`, 또는 격자에서 `ADNW` 전용인 어절)을
    // 명사로 바꾸면 품사가 달라져 서술·부사 위치에서 문법이 깨진 채 치환된다 (#835, #885).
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

/// 어절 하나가 관형사·형용사 관형형인지 (#835, #885).
/// `다운` 단독이나 `카운트다운`·`업다운`·`슬로다운` 같은 외래어 복합명사는 관형형이 아니다.
fn is_adnominal_word(word: &str) -> bool {
    const LOANWORD_DAUN_STEMS: &[&str] = &[
        "카운트", "셧", "록", "락", "브레이크", "멜트", "터치", "드롭", "마크", "스텝", "쿨", "쇼",
        "런", "턴", "톱", "탑", "업", "슬로",
    ];
    const ADNOMINALS: &[&str] = &["어떤", "무슨", "어느", "이런", "그런", "저런", "어떠한"];
    const ADJ_FORMS: &[&str] = &[
        "즐거운", "차가운", "가벼운", "무거운", "쉬운", "어려운", "기쁜", "슬픈", "아픈", "높은",
        "낮은", "좋은", "나쁜", "옳은", "그른",
    ];
    if word.is_empty() {
        return false;
    }
    let tags = compute_tags(word);
    if !tags.is_empty() && tags.iter().all(|(tag, _)| *tag == "ADNW") {
        return true;
    }
    if ADNOMINALS.contains(&word) || ADJ_FORMS.contains(&word) {
        return true;
    }
    if word
        .strip_suffix("스러운")
        .or_else(|| word.strip_suffix("로운"))
        .is_some_and(|stem| !stem.is_empty())
    {
        return true;
    }
    if let Some(stem) = word.strip_suffix("다운") {
        if !stem.is_empty() && !LOANWORD_DAUN_STEMS.contains(&stem) {
            return true;
        }
    }
    false
}

/// 관형사·형용사 관형형을 비관형형 어절로 바꾸거나 그 반대로 품사를 바꾸는 치환인지 판정한다.
/// 다어절 find·to 도 어절별 관형형 유무와 머리(마지막 어절) 관형형 여부를 함께 맞추고,
/// 양쪽 다 관형형이면 허용한다 (#835, #885).
fn is_adnominal_to_noun_sub(find: &str, to: &str) -> bool {
    let f_any = find.split_whitespace().any(is_adnominal_word);
    let t_any = to.split_whitespace().any(is_adnominal_word);
    let f_last = find
        .split_whitespace()
        .next_back()
        .is_some_and(is_adnominal_word);
    let t_last = to
        .split_whitespace()
        .next_back()
        .is_some_and(is_adnominal_word);
    f_any != t_any || f_last != t_last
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
            homonym_legal_names.insert(t.name.trim().to_string());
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
                                if rec.count == 0 {
                                    continue;
                                }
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
                        } else if gain == 0 {
                            (false, Some("새로 읽힌 문장 없음".to_string()))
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
        let daily = rel.daily_term.trim();
        let legal = rel.legal_term.trim();
        if rel.homonym || note_marks_homonym(&rel.note) {
            homonym_daily_names.insert(daily.to_string());
        }
        // 같은 용어로의 관계(`지체 -> 지체`)도 대상 집합에 넣어야 그 용어의 다른 매핑이
        // 함께 있을 때 1:N 모호성으로 드러난다 (#885).
        if !daily.is_empty() && !legal.is_empty() {
            targets_by_find
                .entry(daily.to_string())
                .or_default()
                .insert(legal.to_string());
        }
    }

    // 동일 (find, to) 중복 제거 — 동음이의어·비동의어 충돌을 순서와 무관하게 보수적으로 병합
    let mut sub_cands_map: BTreeMap<(String, String), AggSubCand> = BTreeMap::new();
    for rel in relations {
        // `targets_by_find`와 같은 trim 기준으로 사전 필터·병합 키를 맞춘다.
        // 공백 포함 비동의어 레코드가 동의어 후보와 병합되지 않아 충돌이
        // 누락되는 것을 막는다 (#893).
        let daily = rel.daily_term.trim();
        let legal = rel.legal_term.trim();
        if daily.is_empty() || legal.is_empty() {
            continue;
        }
        if !sub_fails.iter().any(|r| r.text.contains(daily)) {
            continue;
        }
        let rel_cd = effective_rel_cd(rel);
        let is_hom = rel.homonym
            || note_marks_homonym(&rel.note)
            || homonym_daily_names.contains(daily)
            || homonym_legal_names.contains(legal);
        sub_cands_map
            .entry((daily.to_string(), legal.to_string()))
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
                find: daily.to_string(),
                to: legal.to_string(),
                rel_id: rel.rel_id.clone(),
                rel_cd,
                source: rel.source.clone(),
                homonym: is_hom,
            });
    }
    // 관계 데이터의 법령용어도 표준 용어 집합에 포함한다: `lstrmAI` 목록이 비어 있어도
    // 관계의 `legal_term` 쪽 용어는 등록 법령용어이므로 역치환을 막아야 한다 (#885).
    let legal_term_names: BTreeSet<&str> = legal_terms
        .iter()
        .map(|t| t.name.trim())
        .chain(relations.iter().map(|r| r.legal_term.trim()))
        .filter(|s| !s.is_empty())
        .collect();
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
                        let distinct_targets = syn_ref.get(find.trim()).map_or(0, |st| st.len());
                        let reject_why =
                            validate_sub(find, to, &rel.rel_cd, rel.homonym, distinct_targets)
                                .or_else(|| {
                                    // 이미 법령용어(`lstrmAI`)로 등록된 표준 용어는 다른 어휘로 역치환하지 않는다 (#835).
                                    legal_names_ref
                                        .contains(find.trim())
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
                            if rec.count == 0 {
                                continue;
                            }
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
                        } else if gain == 0 {
                            (false, Some("새로 읽힌 문장 없음".to_string()))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn homonym_note_handles_double_negation_uncertainty_and_spacing() {
        for note in [
            "동음이의어",
            "동음 이의어",
            "동음이의어 없음이 아님",
            "동음이의어 아님을 확인할 수 없음",
            "동음이의어 아님 여부를 확인할 수 없다",
            // 조사 낀 명시 긍정과 뒷절·괄호 안 무관한 부정은 뒤집지 않는다 (#893).
            "동음이의어가 있음(특이사항 없음)",
            "동음이의어에 해당함, 예외 없음",
            "동음이의어이나 특이사항 없음",
            "동음이의어가 없는 것은 아님",
            "동음이의어와 무관하지 않음",
            "동음이의어라고 단정할 수 없음",
            "동음이의어 여부 미확인",
            // `소비`·`경비`·`설비`처럼 `비`로 끝나는 일반 명사 뒤 `동음이의어`는 `비-` 접두가 아니다 (#893).
            "소비 동음이의어",
            "경비·동음이의어",
            "설비 - 동음이의어 있음",
            "동음이의어(특이사항 없음)",
            "동음이의어가 아닌지 알 수 없음",
            "동음이의어가 아니라고 볼 수 없음",
        ] {
            assert!(note_marks_homonym(note), "동음이의어로 보아야 함: {note}");
        }
        for note in [
            "동음이의어 아님",
            "비동음",
            "동음이의어에 해당하지 않음",
            "동음이의어와 무관",
            // 긍정 명제에 붙은 단일 부정과 해당 없음은 동음이의어가 아니다 (#893).
            "동음이의어로 볼 수 없음",
            "동음이의어로 보기 어려움",
            "동음이의어 해당 없음",
            "동음이의어 해당사항 없음",
            "동음이의어임이 아님",
            "동음이의어 아님(특이사항 있음)",
            "비동음이의어",
            "해당 용어는 비동음이의어임",
            "동음이의어: 아님",
            "동음이의어 여부: 비동음",
            "동음이의어(아님)",
            "동음이의어가 아닌 일반 용어",
            "동음이의어가 있지 않음",
        ] {
            assert!(!note_marks_homonym(note), "동음이의어가 아님: {note}");
        }
    }

    #[test]
    fn modality_markers_cover_conjugated_forms_without_noun_false_positives() {
        for s in [
            "금지한다",
            "금지하고",
            "금지된다",
            "못하고",
            "못하며",
            "안된다",
            // 어절 단위 판정: 뒤 어절이 있어도 표지 어절 자체로 잡는다 (#893).
            "금지하는 규정",
            "못하는 사유",
            "사용불가",
            "사용불가한",
            "불가한",
            "금지한",
            "금지된",
            "금지했다",
            "출입금지",
            "하지마라",
            "못한",
            "이용해서는 안 된다",
            "신고하면 안 됩니다",
        ] {
            assert!(has_negation(s), "부정 표지 누락: {s}");
        }
        for s in [
            "불가분",
            "불가결",
            "못자리",
            "금지행위",
            // 뒤 어절의 어미로 앞 명사를 표지로 오판하지 않는다 (#893).
            "못자리를 설치한다",
            "금지행위에 해당한다",
            "불가피한",
            "불가항력",
            "금지한계",
            "연못",
            "못을 박는다",
            "방안 된다",
            "플라스마라",
        ] {
            assert!(!has_negation(s), "명사를 부정 표지로 오판: {s}");
        }
        for s in ["하여야함", "해야함", "해야 함", "하여야 합니다", "의무이다"] {
            assert!(has_obligation(s), "의무 표지 누락: {s}");
        }
    }
}

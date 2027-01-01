//! 원문 대조가 끝난 발견 목록 docs/ir-report/findings.jsonl 검사·대조 (`scripts/ir_findings.py` Rust 포팅, #286, #366).
//!
//! 사용:
//!   klaw-tools ir-findings check [--file PATH]
//!   klaw-tools ir-findings verify --snap SNAP [--file PATH]
//!   klaw-tools ir-findings status OUT [--file PATH]

use regex::Regex;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use time::Date;

use crate::{datetime, ir_metrics};

const GRADES: &[&str] = &["A", "B", "C", "M"];
const VERDICTS: &[&str] = &["확인", "거짓", "보류"];
const NEED: &[&str] = &[
    "id",
    "kind",
    "grade",
    "places",
    "fact",
    "verdict",
    "checked_by",
    "checked",
    "snapshot",
];
const CONFLICT_FILES: &[&str] = &[
    "conflicts",
    "quantity_conflicts",
    "definition_conflicts",
    "farkas_conflicts",
];

/// `findings.jsonl` 의 등록된 정규 `kind` 39종별 등급·조문 수·`term` 계약 (#808, #870).
/// 이 저장소의 `klaw-build`·`klaw-pack` 및 상위 검증 산출물과 1:1로 정렬된다.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct KindContract {
    grades: &'static [&'static str],
    min_places: usize,
    max_places: usize,
    requires_term: bool,
}

const KIND_A_CITE: KindContract = KindContract {
    grades: &["A"],
    min_places: 1,
    max_places: 2,
    requires_term: false,
};
const KIND_BC_PAIR: KindContract = KindContract {
    grades: &["B", "C"],
    min_places: 2,
    max_places: 2,
    requires_term: false,
};
const KIND_C_MULTI: KindContract = KindContract {
    grades: &["C"],
    min_places: 2,
    max_places: usize::MAX,
    requires_term: false,
};
const KIND_M_DEF: KindContract = KindContract {
    grades: &["M"],
    min_places: 2,
    max_places: usize::MAX,
    requires_term: true,
};
const KIND_M_SINGLE: KindContract = KindContract {
    grades: &["M"],
    min_places: 1,
    max_places: 1,
    requires_term: false,
};
const KIND_M_ONE_OR_TWO: KindContract = KindContract {
    grades: &["M"],
    min_places: 1,
    max_places: 2,
    requires_term: false,
};
const KIND_M_CYCLE: KindContract = KindContract {
    grades: &["M"],
    min_places: 1,
    max_places: usize::MAX,
    requires_term: false,
};

/// 등록된 정규 `kind` 39종 단일 원천 표 (`A` 11종, `B`/`C` 4종, `C` 1종, `M` 23종).
const CANONICAL_FINDING_KIND_CONTRACTS: &[(&str, KindContract); 39] = &[
    // A: 구조·인용 결함 11종 (1~2 places)
    ("danglingArticle", KIND_A_CITE),
    ("danglingPara", KIND_A_CITE),
    ("danglingItem", KIND_A_CITE),
    ("danglingMok", KIND_A_CITE),
    ("danglingAnnex", KIND_A_CITE),
    ("deletedArticle", KIND_A_CITE),
    ("deletedPara", KIND_A_CITE),
    ("deletedItem", KIND_A_CITE),
    ("deletedMok", KIND_A_CITE),
    ("duplicateArticle", KIND_A_CITE),
    ("addendumDangling", KIND_A_CITE),
    // B/C: 이항 규범·수치 충돌 4종 (정확히 2 places)
    ("의무-금지", KIND_BC_PAIR),
    ("허용-금지", KIND_BC_PAIR),
    ("권한 충돌", KIND_BC_PAIR),
    ("수치 불일치", KIND_BC_PAIR),
    // C: 다제약 기한 모순 1종 (2+ places)
    ("기한 모순", KIND_C_MULTI),
    // M: 정의 불일치 1종 (2+ places, term 필수)
    ("정의 불일치", KIND_M_DEF),
    // M: 위임·벌칙·분할 신호 3종 (1~2 places)
    ("delegationUnreceived", KIND_M_ONE_OR_TWO),
    ("penaltyTargetNoDuty", KIND_M_ONE_OR_TWO),
    ("copySplit", KIND_M_ONE_OR_TWO),
    // M: 준용 순환 1종 (1+ places)
    ("junyongCycle", KIND_M_CYCLE),
    // M: 단일 조문 기계적 대조·검토 신호 18종 (정확히 1 place)
    ("unconstitutionalInForce", KIND_M_SINGLE),
    ("unconstitutionalAmendedAfter", KIND_M_SINGLE),
    ("ultraViresInForce", KIND_M_SINGLE),
    ("ultraViresAmendedAfter", KIND_M_SINGLE),
    ("expcConflictInForce", KIND_M_SINGLE),
    ("expcConflictAmendedAfter", KIND_M_SINGLE),
    ("expcConflictDateUnknown", KIND_M_SINGLE),
    ("addendumDateClash", KIND_M_SINGLE),
    ("effectiveDate", KIND_M_SINGLE),
    ("validityExpired", KIND_M_SINGLE),
    ("provisionExpired", KIND_M_SINGLE),
    ("itemJump", KIND_M_SINGLE),
    ("paraJump", KIND_M_SINGLE),
    ("citeOrder", KIND_M_SINGLE),
    ("invalidDate", KIND_M_SINGLE),
    ("repeatedWord", KIND_M_SINGLE),
    ("법률유보", KIND_M_SINGLE),
    ("typing", KIND_M_SINGLE),
];

fn kind_contract(kind: &str) -> Option<KindContract> {
    CANONICAL_FINDING_KIND_CONTRACTS
        .iter()
        .find_map(|&(k, spec)| (k == kind).then_some(spec))
}

pub fn squash(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if c.is_whitespace() {
            continue;
        }
        let mapped = match c {
            'ㆍ' | '・' => '·',
            '“' | '”' => '"',
            '‘' | '’' => '\'',
            _ => c,
        };
        out.push(mapped);
    }
    out
}

pub fn art_code(v: &Value) -> Option<i64> {
    if let Some(n) = v.as_i64() {
        return Some(n);
    }
    let s = v.as_str()?.replace(' ', "");
    static RX: OnceLock<Regex> = OnceLock::new();
    let rx = RX.get_or_init(|| Regex::new(r"제(\d+)조(?:의(\d+))?").unwrap());
    let caps = rx.captures(&s)?;
    let main: i64 = caps[1].parse().ok()?;
    let sub: i64 = caps
        .get(2)
        .and_then(|m| m.as_str().parse().ok())
        .unwrap_or(0);
    Some(main * 1000 + sub)
}

fn art_match_str(s: &str) -> Option<String> {
    static RX: OnceLock<Regex> = OnceLock::new();
    let rx = RX.get_or_init(|| Regex::new(r"제(\d+)조(?:의(\d+))?").unwrap());
    let compact = s.replace(' ', "");
    rx.find(&compact).map(|m| m.as_str().to_string())
}

pub fn make_id(f: &Value) -> Option<String> {
    make_id_inner(f, false)
}

/// `law_id` 를 정규형으로 바꾼 발견 ID. 자릿수만 다른 중복 탐지에 쓴다 (#870).
fn make_id_canon(f: &Value) -> Option<String> {
    make_id_inner(f, true)
}

fn make_id_inner(f: &Value, canon: bool) -> Option<String> {
    let raw_kind = f.get("kind")?.as_str()?;
    let spec = kind_contract(raw_kind)?;
    let p = f.get("places")?.as_array()?.first()?;
    let art = art_match_str(p.get("art")?.as_str()?)?;
    let kind = squash(raw_kind);
    let raw_law_id = p.get("law_id")?.as_str()?;
    let law_id = if canon {
        canon_law_id(raw_law_id)
    } else {
        raw_law_id.to_string()
    };
    let mut id = format!("{kind}:{law_id}:{art}");
    if spec.requires_term {
        let term = f.get("term")?.as_str()?;
        let sq = squash(term);
        if sq.is_empty() {
            return None;
        }
        id.push(':');
        id.push_str(&sq);
    }
    Some(id)
}

/// 법령 ID 대조용 정규형. 숫자 ID 는 최소 6자리로 0 을 채운다.
///
/// 목록에는 5자리(`54332`)와 0 채운 6자리(`054332`)가 섞여 있어, 문자열 그대로
/// 대조하면 같은 법령이 다른 ID 로 취급돼 원문 대조(`verify`)가 거짓으로
/// 실패하고 빌드 존재 판정(`status`)에서 확인된 발견이 조용히 빠진다 (#870).
/// 7자리 이상과 숫자가 아닌 ID 는 그대로 둬 서로 다른 ID 를 합치지 않는다.
pub fn canon_law_id(s: &str) -> String {
    if !s.is_empty() && s.len() < 6 && s.bytes().all(|b| b.is_ascii_digit()) {
        format!("{s:0>6}")
    } else {
        s.to_string()
    }
}

pub fn load(path: &Path) -> Result<Vec<Value>, String> {
    let text = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut out = Vec::new();
    for (i, ln) in text.lines().enumerate() {
        if ln.trim().is_empty() {
            continue;
        }
        let v: Value = serde_json::from_str(ln)
            .map_err(|_| format!("{}:{}: JSON 이 아님", path.display(), i + 1))?;
        out.push(v);
    }
    Ok(out)
}

fn is_truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0) != 0.0,
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(m)) => !m.is_empty(),
    }
}

const OPENING_WRAPPERS: &[char] = &[
    '(', '[', '{', '<', '（', '［', '｛', '"', '\'', '“', '‘', '「', '『', '〈', '《',
];

const CLOSING_WRAPPERS: &[char] = &[
    ')', ']', '}', '>', '）', '］', '｝', '"', '\'', '”', '’', '」', '』', '〉', '》',
];

fn strip_opening_wrappers(mut s: &str) -> &str {
    loop {
        let trimmed = s.trim_start();
        if let Some(first) = trimmed.chars().next() {
            if OPENING_WRAPPERS.contains(&first) {
                s = &trimmed[first.len_utf8()..];
                continue;
            }
        }
        return trimmed;
    }
}

fn strip_closing_wrappers(mut s: &str) -> &str {
    loop {
        let trimmed = s.trim_end();
        if let Some(last) = trimmed.chars().next_back() {
            if CLOSING_WRAPPERS.contains(&last) {
                s = &trimmed[..trimmed.len() - last.len_utf8()];
                continue;
            }
        }
        return trimmed;
    }
}

/// 발췌 표지(`…`·`...`)가 붙은 인용 본문의 최소 글자·숫자 수 (#870, #1220 NB-2).
/// `다…`, `500…`, `1…`, `가나다라…` 같은 1~4자 조각이 공허하게 통과하는 것을 막는다.
const MIN_EXCERPT_ALNUM_CHARS: usize = 5;

/// 인용 끝의 단일 정규 발췌 표지(`…` 1개 또는 정확히 3점 `...`)를 벗기고 표지 존재 여부를 돌려준다 (#870, #1220).
/// - `....`(4점 이상), `……`(중복 말줄임표), `….` / `.…` / `... ...` / `… …`(공백 낀 이중·혼합 표지)는
///   발췌 표지로 인정하지 않는다.
fn strip_excerpt_marker(s: &str) -> (&str, bool) {
    let cur = s.trim_end();
    let Some(rest) = cur.strip_suffix('…').or_else(|| cur.strip_suffix("...")) else {
        return (cur, false);
    };
    let trimmed = rest.trim_end();
    if trimmed.ends_with('…') || trimmed.ends_with('.') {
        return (cur, false);
    }
    (trimmed, true)
}

/// 인용 끝(또는 바깥 닫는 괄호·따옴표 안쪽 끝)의 발췌 표지(`…`·`...`)를 벗긴다 (#870).
/// 표지가 없으면 닫는 괄호·따옴표를 건드리지 않고 원문 그대로 돌려준다.
fn strip_trailing_excerpt(s: &str) -> (&str, bool) {
    let (direct, had_direct) = strip_excerpt_marker(s);
    if had_direct {
        return (direct, true);
    }
    let unwrapped = strip_closing_wrappers(s);
    let (inner, had_inner) = strip_excerpt_marker(unwrapped);
    if had_inner {
        return (inner, true);
    }
    (s.trim_end(), false)
}

/// 마침표 없이 `-다`로 끝나는 한국어 법령 서술어 종결 어미인지 판정한다 (#870, #1220).
/// - `보다`(비교 격조사·부사), `마다`·`다가`(보조사·연결어미), `바다`·`캐나다`·`가나다`·`수다`·`사이다` 등
///   `-다`로 끝나는 명사·조사 중간 절단과, 연결어미 `-다(가)` 절단과 동형인 동사 기본형(`처리하다`·`살다`·`먹다`)을
///   fail-closed(INV-03)로 거부하고 해라체 평서형 종결 어미만 허용한다.
fn has_korean_declarative_da_ending(core: &str) -> bool {
    let raw_last_word = core.split_whitespace().next_back().unwrap_or("");
    let word = strip_opening_wrappers(raw_last_word);
    let Some(stem) = word.strip_suffix('다') else {
        return false;
    };
    let Some(prev) = stem.chars().next_back() else {
        return false;
    };
    if !('가'..='힣').contains(&prev) {
        return false;
    }
    let jong = (prev as u32 - 0xAC00) % 28;
    if jong == 4 || jong == 20 {
        return true;
    }
    if word == "아니다" {
        return true;
    }
    // 한자어·고유어·외래어 명사 끝 음절과 겹치지 않는 -이다 동사 어간 및 복합동사 접미(#870, #1224 NB-1).
    // `붙이다`→`덧붙이다`·`이어붙이다`, `-들이다`→`받아들이다`, `-보이다`→`돋보이다` 등 복합어를 어간/접미로 잡되,
    // 단음절 어간이 `의사이다`·`개인정보이다`·`대규모이다`·`소속이다`·`위원들이다`·`간접이다` 등 `명사+이다`와
    // 동형인 기본형(`줄이다`·`늘이다`·`들이다`·`모이다`·`보이다`·`속이다`·`접이다` 등)은 단어 일치로 분리한다.
    const NON_TERMINAL_IDA_STEM_SUFFIXES: &[&str] = &[
        "붙이다",
        "높이다",
        "깊이다",
        "섞이다",
        "쌓이다",
        "끓이다",
        "깎이다",
        "꺾이다",
        "묶이다",
        "엮이다",
        "얽이다",
        "덮이다",
        "놓이다",
        "움직이다",
        "기울이다",
        "망설이다",
        "속삭이다",
        "반짝이다",
        "번쩍이다",
        "출렁이다",
        "들썩이다",
        "끄덕이다",
        "받아들이다",
        "끌어들이다",
        "거둬들이다",
        "불러들이다",
        "밀어들이다",
        "돋보이다",
        "얕보이다",
        "엿보이다",
        "내다보이다",
        "들여다보이다",
        "내려다보이다",
        "올려다보이다",
        "돌아보이다",
        "덧쓰이다",
        "되쓰이다",
        "고쳐쓰이다",
        "받아쓰이다",
        "떠먹이다",
        "되먹이다",
        "되줄이다",
        "되늘이다",
        "되녹이다",
        "숨죽이다",
        "기죽이다",
    ];
    const NON_TERMINAL_IDA_WORDS: &[&str] = &[
        "사이다",
        "레이다",
        "줄이다",
        "늘이다",
        "들이다",
        "길들이다",
        "사들이다",
        "세들이다",
        "모이다",
        "쓰이다",
        "보이다",
        "선보이다",
        "내보이다",
        "돌보이다",
        "먹이다",
        "속이다",
        "죽이다",
        "접이다",
        "녹이다",
        "트이다",
        "쪼이다",
        "꼬이다",
        "숙이다",
    ];
    if let Some(before_ida) = word.strip_suffix("이다") {
        return before_ida.chars().any(char::is_alphanumeric)
            && !NON_TERMINAL_IDA_WORDS.contains(&word)
            && !NON_TERMINAL_IDA_STEM_SUFFIXES
                .iter()
                .any(|suf| word.ends_with(suf));
    }
    const EXPLICIT_DA_ENDINGS: &[&str] = &[
        "없다",
        "않다",
        "같다",
        "다르다",
        "좋다",
        "싫다",
        "그렇다",
        "이렇다",
        "저렇다",
        "롭다",
        "스럽다",
        "크다",
        "작다",
        "높다",
        "낮다",
        "많다",
        "적다",
        "넓다",
        "좁다",
        "깊다",
        "얕다",
        "길다",
        "짧다",
        "멀다",
        "가깝다",
        "무겁다",
        "가볍다",
        "옳다",
        "그르다",
        "어렵다",
        "쉽다",
        "가능하다",
        "불가능하다",
        "필요하다",
        "불필요하다",
        "적합하다",
        "부적합하다",
        "유효하다",
        "무효하다",
        "동일하다",
        "유사하다",
        "상이하다",
        "적법하다",
        "위법하다",
        "정당하다",
        "부당하다",
        "타당하다",
        "적절하다",
        "부적절하다",
        "충분하다",
        "불충분하다",
        "부족하다",
        "명백하다",
        "명확하다",
        "불명확하다",
        "분명하다",
        "불분명하다",
        "중대하다",
        "경미하다",
        "곤란하다",
        "현저하다",
        "불가피하다",
        "유리하다",
        "불리하다",
        "공정하다",
        "불공정하다",
        "엄격하다",
        "위험하다",
        "안전하다",
        "중요하다",
        "상당하다",
        "합당하다",
        "마땅하다",
        "합법하다",
        "불법하다",
        "해당하다",
        "합리하다",
        "불합리하다",
        "적정하다",
        "부적정하다",
        "확실하다",
        "불확실하다",
        "정확하다",
        "부정확하다",
        "완전하다",
        "불완전하다",
        "신속하다",
        "긴급하다",
        "시급하다",
        "위급하다",
        "심각하다",
        "미흡하다",
        "미비하다",
        "과도하다",
        "과중하다",
        "유익하다",
        "유해하다",
        "무해하다",
        "성실하다",
        "부실하다",
        "투명하다",
        "불투명하다",
        "평등하다",
        "불평등하다",
        "동등하다",
        "바쁘다",
        "나쁘다",
        "기쁘다",
        "슬프다",
        "아프다",
        "아름답다",
        "덥다",
        "춥다",
        "빠르다",
        "느리다",
        "어둡다",
        "밝다",
        "차갑다",
        "뜨겁다",
        "따뜻하다",
        "깨끗하다",
        "더럽다",
        "두렵다",
        "무섭다",
    ];
    EXPLICIT_DA_ENDINGS.iter().any(|suf| word.ends_with(suf))
}

/// `확인` 판정 인용이 문장 종결 형태(또는 명시적 발췌 표지)로 끝나는지 검사한다 (#870).
///
/// - 발췌 표지(`…` 1개 또는 정확히 3점 `...`)로 끝날 때는 표지를 제외한 본문에
///   실질 글자·숫자가 최소 `MIN_EXCERPT_ALNUM_CHARS`(5자) 이상 있어야 한다 (`다…`, `500…`, `....` 거부).
/// - 문장 종결 부호(`.`·`?`·`!`·`。`, 단 `..`·`....` 등 연속 점 제외) 또는 한국어 서술형 종결 어미 `-다`로
///   끝나야 하며, 부호를 제외한 본문에 실질 문자(글자·숫자)가 최소 하나 있어야 한다.
pub fn quote_is_terminal(quote: &str) -> bool {
    let core = strip_closing_wrappers(quote);
    if core.is_empty() {
        return false;
    }
    let (without_marker, had_marker) = strip_excerpt_marker(core);
    if had_marker {
        return without_marker
            .chars()
            .filter(|c| c.is_alphanumeric())
            .count()
            >= MIN_EXCERPT_ALNUM_CHARS;
    }
    if core.ends_with("..") || core.ends_with('…') {
        return false;
    }
    if let Some(last) = core.chars().next_back() {
        if matches!(last, '.' | '?' | '!' | '。') {
            let body = &core[..core.len() - last.len_utf8()];
            if body.trim_end().ends_with('…') || body.trim_end().ends_with('.') {
                return false;
            }
            return body.chars().any(char::is_alphanumeric);
        }
    }
    has_korean_declarative_da_ending(core)
}

pub fn check(items: &[Value]) -> Vec<String> {
    let mut errs = Vec::new();
    let mut seen = HashSet::new();
    let mut seen_canon: HashMap<String, String> = HashMap::new();
    for (idx, f) in items.iter().enumerate() {
        let id_str = f.get("id").and_then(Value::as_str).unwrap_or("?");
        let who = format!("{}번째({id_str})", idx + 1);
        let miss: Vec<&str> = NEED
            .iter()
            .copied()
            .filter(|k| {
                if *k == "places" {
                    // places: [] 는 필수 칸 누락("빈 칸")이 아니라 아래의 배열 타입·kind 별 조문 수 검사로 보낸다 (#870).
                    matches!(f.get("places"), None | Some(Value::Null))
                } else {
                    !is_truthy(f.get(*k))
                }
            })
            .collect();
        if !miss.is_empty() {
            errs.push(format!("{who}: 빈 칸: {}", miss.join(", ")));
            continue;
        }
        let id_opt = match f.get("id") {
            Some(Value::String(s)) if !s.trim().is_empty() => Some(s.as_str()),
            Some(Value::String(_)) => {
                errs.push(format!("{who}: id 가 공백뿐임"));
                None
            }
            _ => {
                errs.push(format!("{who}: id 는 문자열이어야 함"));
                None
            }
        };
        if let Some(id_s) = id_opt {
            if !seen.insert(id_s.to_string()) {
                errs.push(format!("{who}: 발견 ID 가 두 번 있음"));
            }
        }
        let kind_spec = match f.get("kind") {
            Some(Value::String(s)) if !s.trim().is_empty() => match kind_contract(s) {
                Some(spec) => Some((s.as_str(), spec)),
                None => {
                    errs.push(format!("{who}: 알 수 없는 kind `{s}`"));
                    None
                }
            },
            Some(Value::String(_)) => {
                errs.push(format!("{who}: kind 가 공백뿐임"));
                None
            }
            _ => {
                errs.push(format!("{who}: kind 는 문자열이어야 함"));
                None
            }
        };
        let grade = f.get("grade").and_then(Value::as_str).unwrap_or("");
        if !GRADES.contains(&grade) {
            errs.push(format!("{who}: 등급은 {}", GRADES.join("/")));
        } else if let Some((kind_s, spec)) = kind_spec {
            if !spec.grades.contains(&grade) {
                errs.push(format!(
                    "{who}: kind `{kind_s}` 의 등급은 {} 이어야 함 (현재 `{grade}`)",
                    spec.grades.join("/")
                ));
            }
        }
        if let Some((kind_s, spec)) = kind_spec {
            if spec.requires_term {
                match f.get("term") {
                    None | Some(Value::Null) => {
                        errs.push(format!("{who}: kind `{kind_s}` 에는 term 이 있어야 함"));
                    }
                    Some(Value::String(t)) if squash(t).is_empty() => {
                        errs.push(format!("{who}: kind `{kind_s}` 의 term 이 비어 있음"));
                    }
                    Some(Value::String(t)) if t.trim() != t => {
                        errs.push(format!("{who}: kind `{kind_s}` 의 term 앞뒤에 공백이 있음"));
                    }
                    Some(Value::String(_)) => {}
                    Some(_) => {
                        errs.push(format!("{who}: term 은 문자열이어야 함"));
                    }
                }
            } else {
                match f.get("term") {
                    None | Some(Value::Null) => {}
                    Some(_) => {
                        errs.push(format!("{who}: kind `{kind_s}` 에는 term 을 적을 수 없음"));
                    }
                }
            }
        }
        let verdict = f.get("verdict").and_then(Value::as_str).unwrap_or("");
        if !VERDICTS.contains(&verdict) {
            errs.push(format!("{who}: 대조 결과는 {}", VERDICTS.join("/")));
        }
        let mut parsed_dates: [Option<Date>; 2] = [None, None];
        for (di, k) in ["checked", "snapshot"].iter().enumerate() {
            let s = f.get(k).and_then(Value::as_str).unwrap_or("");
            match datetime::parse_date(s) {
                Some(d) => parsed_dates[di] = Some(d),
                None => errs.push(format!("{who}: {k} 는 YYYY-MM-DD")),
            }
        }
        let (checked_d, snapshot_d) = (parsed_dates[0], parsed_dates[1]);
        if let (Some(c), Some(sn)) = (checked_d, snapshot_d) {
            if sn > c {
                // 스냅샷이 확인일보다 뒤면 그 스냅샷을 보고 확인한 문장이 아니다 (#791).
                errs.push(format!("{who}: snapshot({sn}) 이 checked({c}) 보다 뒤임"));
            }
        }
        if let Some(c) = checked_d {
            let today = datetime::today_kst();
            if c > today {
                errs.push(format!("{who}: checked({c}) 가 미래 날짜임"));
            }
        }
        // issue·regression 은 양의 정수 번호여야 한다. 문자열·0·음수는 보고서에서
        // 조용히 버려지거나 #0 링크가 되므로 여기서 거부한다. null 은 없음과 같다 (#990 리뷰).
        for key in ["issue", "regression"] {
            match f.get(key) {
                None | Some(Value::Null) => {}
                Some(Value::Number(n)) if n.as_i64().map(|x| x > 0).unwrap_or(false) => {}
                Some(_) => errs.push(format!("{who}: {key} 는 양의 정수여야 함")),
            }
        }
        let Some(places) = f.get("places").and_then(Value::as_array) else {
            errs.push(format!("{who}: 조문(places)은 배열이어야 함"));
            continue;
        };
        if let Some((kind_s, spec)) = kind_spec {
            let n_places = places.len();
            if n_places < spec.min_places || n_places > spec.max_places {
                let rule = if spec.min_places == spec.max_places {
                    format!("{}개여야 함", spec.min_places)
                } else if spec.max_places == usize::MAX {
                    format!("{}개 이상이어야 함", spec.min_places)
                } else {
                    format!("{}~{}개여야 함", spec.min_places, spec.max_places)
                };
                errs.push(format!(
                    "{who}: kind `{kind_s}` 의 조문(places)은 {rule} (현재 {n_places}개)"
                ));
            }
        }
        // 조문이 하나도 없는 발견은 공허하게 통과하지 않는다 (#791/#870).
        // 등록된 kind 는 위에서 kind 별 조문 수 오류(현재 0개)를 먼저 내고,
        // 미등록·비정상 kind 는 일반 빈 조문 오류를 낸 뒤 하위 조문·ID 대조를 건너뛴다.
        if places.is_empty() {
            if kind_spec.is_none() {
                errs.push(format!("{who}: 조문(places)이 비어 있음"));
            }
            continue;
        }
        for (pi, p) in places.iter().enumerate() {
            match p.get("law_id") {
                Some(Value::String(s)) if !s.is_empty() && !s.chars().any(char::is_whitespace) => {}
                Some(Value::String(_)) | None => {
                    errs.push(format!("{who}: places[{pi}].law_id 가 비어 있음"));
                }
                // 숫자 law_id 를 문자열 ID 대조에서 조용히 건너뛰지 않는다 (#791).
                Some(_) => errs.push(format!("{who}: places[{pi}].law_id 는 문자열이어야 함")),
            }
        }
        let bad_place = places.iter().any(|p| {
            !(is_truthy(p.get("law"))
                && matches!(p.get("law_id"), Some(Value::String(s)) if !s.is_empty() && !s.chars().any(char::is_whitespace))
                // 숫자 art 는 make_id 가 읽지 못해 ID·중복 검사를 우회하므로 거부한다.
                && matches!(p.get("art"), Some(Value::String(_)))
                && p.get("art").and_then(art_code).is_some())
        });
        if bad_place {
            errs.push(format!(
                "{who}: 조문에는 law, law_id(문자열), art(제N조…)가 있어야 함"
            ));
            continue;
        }
        if let Some(expected) = make_id(f) {
            if id_opt.is_some_and(|id_s| id_s != expected) {
                errs.push(format!("{who}: ID 는 {expected} 이어야 함"));
            }
            // 자릿수만 다른 law_id 로 같은 발견을 두 번 적으면 중복이다 (#870).
            let canon_id = make_id_canon(f).unwrap_or_else(|| expected.clone());
            match seen_canon.get(&canon_id) {
                Some(prev) if id_opt != Some(prev.as_str()) => {
                    errs.push(format!(
                        "{who}: law_id 자릿수만 다른 중복 발견임 (앞선 ID {prev})"
                    ));
                }
                _ => {
                    seen_canon.insert(canon_id, id_opt.unwrap_or(&expected).to_string());
                }
            }
        }
        if verdict == "확인" {
            let mut any_empty = false;
            for (pi, p) in places.iter().enumerate() {
                let q = p.get("quote").and_then(Value::as_str).unwrap_or("").trim();
                if q.is_empty() {
                    any_empty = true;
                } else if !quote_is_terminal(q) {
                    errs.push(format!(
                        "{who}: places[{pi}].quote 가 문장 종결 형태가 아님 (의도적 발췌는 끝에 '…' 표지 명시)"
                    ));
                }
            }
            if any_empty {
                errs.push(format!("{who}: '확인' 인데 원문 인용이 비어 있음"));
            }
        }
        if verdict == "거짓" && !(is_truthy(f.get("regression")) || is_truthy(f.get("issue"))) {
            errs.push(format!(
                "{who}: '거짓' 은 회귀 시험 번호(regression), 고치기 전이면 이슈 번호(issue)가 있어야 함"
            ));
        }
    }
    errs
}

fn val_str(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

fn insert_side_laws(
    sig: &mut HashSet<(String, String, Option<i64>, String)>,
    kind: &str,
    side: &Value,
    art: Option<i64>,
    term: &str,
) {
    for law in [
        val_str(side.get("law")),
        squash(&val_str(side.get("law"))),
        squash(&val_str(side.get("law_id"))),
        squash(&val_str(side.get("law_name"))),
    ] {
        sig.insert((kind.to_string(), canon_law_id(&law), art, term.to_string()));
        sig.insert((kind.to_string(), law, art, term.to_string()));
    }
}

pub fn signatures_checked(
    out: &Path,
) -> Result<HashSet<(String, String, Option<i64>, String)>, String> {
    let mut sig = HashSet::new();
    for dirs in ir_metrics::parts(out).values() {
        for d in dirs {
            if let Some(recs) = ir_metrics::records_checked(&d.join("faults.jsonl"))? {
                for r in recs {
                    let kind = squash(&val_str(r.get("kind")));
                    let art = r.get("art").and_then(art_code);
                    insert_side_laws(&mut sig, &kind, &r, art, "");
                }
            }
            for name in CONFLICT_FILES {
                if let Some(recs) = ir_metrics::records_checked(&d.join(format!("{name}.jsonl")))? {
                    for r in recs {
                        let kind = squash(&val_str(r.get("kind")));
                        let term = squash(&val_str(r.get("term")));
                        let sides: Vec<&Value> = if let Some(arr) =
                            r.get("variants").and_then(Value::as_array)
                        {
                            arr.iter().collect()
                        } else if let Some(arr) = r.get("constraints").and_then(Value::as_array) {
                            arr.iter().collect()
                        } else {
                            vec![
                                r.get("a").unwrap_or(&Value::Null),
                                r.get("b").unwrap_or(&Value::Null),
                            ]
                        };
                        for s in sides {
                            let art = s.get("art").and_then(art_code);
                            insert_side_laws(&mut sig, &kind, s, art, &term);
                        }
                    }
                }
            }
            // 기한 모순(Farkas) 기록은 제약 목록(constraints)에 법령 이름과 조 라벨을 담는다.
            if let Some(recs) = ir_metrics::records(&d.join("farkas_conflicts.jsonl")) {
                for r in recs {
                    let kind = squash(&val_str(r.get("kind")));
                    let term = squash(&val_str(r.get("term")));
                    let mut any = false;
                    if let Some(arr) = r.get("constraints").and_then(Value::as_array) {
                        for c in arr {
                            let art = c.get("art").and_then(art_code);
                            insert_side_laws(&mut sig, &kind, c, art, &term);
                            any = true;
                        }
                    }
                    if !any {
                        let fam = squash(&val_str(r.get("fam")));
                        if !fam.is_empty() {
                            sig.insert((kind, fam, None, term));
                        }
                    }
                }
            }
            // 벌칙 대상 기록은 벌칙 조문(art)과 인용 대상 조문(target_art)을 모두 가진다.
            if let Some(recs) = ir_metrics::records(&d.join("penalty_targets.jsonl")) {
                for r in recs {
                    let mut kind = squash(&val_str(r.get("kind")));
                    if kind.is_empty() {
                        kind = "penaltyTargetNoDuty".to_string();
                    }
                    let term = squash(&val_str(r.get("term")));
                    for key in ["art", "target_art"] {
                        if let Some(art) = r.get(key).and_then(art_code) {
                            insert_side_laws(&mut sig, &kind, &r, Some(art), &term);
                        }
                    }
                }
            }
            // 법률유보 후보(typing) 기록에는 kind 필드가 없어 발견 목록의 이름을 함께 등록한다.
            if let Some(recs) = ir_metrics::records(&d.join("typing.jsonl")) {
                for r in recs {
                    let term = squash(&val_str(r.get("term")));
                    let art = r.get("art").and_then(art_code);
                    let own = squash(&val_str(r.get("kind")));
                    let kinds: Vec<String> = if own.is_empty() {
                        vec!["법률유보".to_string(), "typing".to_string()]
                    } else {
                        vec![own]
                    };
                    for kind in kinds {
                        insert_side_laws(&mut sig, &kind, &r, art, &term);
                    }
                }
            }
        }
    }
    Ok(sig)
}

fn has_hangul(s: &str) -> bool {
    s.chars().any(|c| ('가'..='힣').contains(&c))
}

pub fn in_build_checked(items: &[Value], out: &Path) -> Result<BTreeMap<String, bool>, String> {
    let sig = signatures_checked(out)?;
    let mut res = BTreeMap::new();
    for f in items {
        let id = val_str(f.get("id"));
        let kind_raw = val_str(f.get("kind"));
        let kind = squash(&kind_raw);
        let term = squash(&val_str(f.get("term")));
        let places = f
            .get("places")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let need: &[Value] = if has_hangul(&kind_raw) {
            &places
        } else {
            &places[..places.len().min(1)]
        };
        let all_hit = need.iter().all(|p| {
            let art = p.get("art").and_then(art_code);
            let law_id = canon_law_id(&val_str(p.get("law_id")));
            let law_name = squash(&val_str(p.get("law")));
            sig.contains(&(kind.clone(), law_id, art, term.clone()))
                || sig.contains(&(kind.clone(), law_name, art, term.clone()))
        });
        res.insert(id, all_hit);
    }
    Ok(res)
}

fn decode_xml_entities(s: &str) -> String {
    static RX_ENT: OnceLock<Regex> = OnceLock::new();
    let rx = RX_ENT.get_or_init(|| {
        Regex::new(r"&(?:#(\d+)|#[xX]([0-9A-Fa-f]+)|(quot|apos|lt|gt|amp));").unwrap()
    });
    rx.replace_all(s, |caps: &regex::Captures| {
        if let Some(d) = caps.get(1) {
            return d
                .as_str()
                .parse::<u32>()
                .ok()
                .and_then(char::from_u32)
                .map(|c| c.to_string())
                .unwrap_or_else(|| caps[0].to_string());
        }
        if let Some(h) = caps.get(2) {
            return u32::from_str_radix(h.as_str(), 16)
                .ok()
                .and_then(char::from_u32)
                .map(|c| c.to_string())
                .unwrap_or_else(|| caps[0].to_string());
        }
        match caps.get(3).map(|m| m.as_str()) {
            Some("quot") => "\"".to_string(),
            Some("apos") => "'".to_string(),
            Some("lt") => "<".to_string(),
            Some("gt") => ">".to_string(),
            Some("amp") => "&".to_string(),
            _ => caps[0].to_string(),
        }
    })
    .into_owned()
}

fn xml_text_stripped(xml: &str) -> String {
    // ASCII 태그만 지운다. 법령 원문의 한글 태그(`<조문내용>`)는 남아도 인용 부분 문자열은 그대로 찾을 수 있고,
    // 본문 속 한글 꺾쇠 인용(`<별표 1>`)은 태그로 오인해 지우지 않는다.
    static RX_TAG: OnceLock<Regex> = OnceLock::new();
    let rx = RX_TAG.get_or_init(|| Regex::new(r"</?[A-Za-z!?][^>]*>").unwrap());
    let no_cdata = xml.replace("<![CDATA[", "").replace("]]>", "");
    let stripped = rx.replace_all(&no_cdata, "");
    squash(&decode_xml_entities(&stripped))
}

pub fn verify(items: &[Value], snap: &Path) -> Vec<String> {
    let mut want = HashSet::new();
    for f in items {
        if let Some(arr) = f.get("places").and_then(Value::as_array) {
            for p in arr {
                want.insert(canon_law_id(&val_str(p.get("law_id"))));
            }
        }
    }
    let mut files: HashMap<String, Vec<PathBuf>> = HashMap::new();
    if let Ok(rd) = fs::read_dir(snap) {
        for ent in rd.flatten() {
            let cat = ent.path().join("catalog.jsonl");
            if !cat.is_file() {
                continue;
            }
            if let Ok(txt) = fs::read_to_string(&cat) {
                for ln in txt.lines() {
                    if ln.trim().is_empty() {
                        continue;
                    }
                    if let Ok(r) = serde_json::from_str::<Value>(ln) {
                        let lid = canon_law_id(&val_str(r.get("law_id")));
                        if want.contains(&lid) {
                            let serial = val_str(r.get("serial"));
                            files
                                .entry(lid)
                                .or_default()
                                .push(ent.path().join("body").join(format!("{serial}.xml")));
                        }
                    }
                }
            }
        }
    }
    let mut texts: HashMap<String, Vec<String>> = HashMap::new();
    for (k, v) in files {
        let mut ts = Vec::new();
        for p in v {
            if let Ok(raw) = fs::read_to_string(&p) {
                ts.push(xml_text_stripped(&raw));
            }
        }
        texts.insert(k, ts);
    }
    let mut bad = Vec::new();
    for f in items {
        let id = val_str(f.get("id"));
        if let Some(arr) = f.get("places").and_then(Value::as_array) {
            for p in arr {
                let raw_q = val_str(p.get("quote"));
                if raw_q.trim().is_empty() {
                    continue;
                }
                let (stripped_q, had_marker) = strip_trailing_excerpt(&raw_q);
                let q = squash(stripped_q);
                let alnum_count = q.chars().filter(|c| c.is_alphanumeric()).count();
                if alnum_count == 0 || (had_marker && alnum_count < MIN_EXCERPT_ALNUM_CHARS) {
                    bad.push(format!(
                        "{id}: {} {} 의 인용 본문이 비어 있거나 너무 짧음",
                        val_str(p.get("law")),
                        val_str(p.get("art"))
                    ));
                    continue;
                }
                let lid = canon_law_id(&val_str(p.get("law_id")));
                let ok = texts
                    .get(&lid)
                    .map(|ts| ts.iter().any(|t| t.contains(&q)))
                    .unwrap_or(false);
                if !ok {
                    bad.push(format!(
                        "{id}: {} {} 의 인용이 원문에 없음",
                        val_str(p.get("law")),
                        val_str(p.get("art"))
                    ));
                }
            }
        }
    }
    bad
}

pub fn run(args: &[String]) -> i32 {
    if args.is_empty() || args[0] == "-h" || args[0] == "--help" {
        eprintln!(
            "usage: klaw-tools ir-findings <check|verify|status> [OUT] [--file PATH] [--snap DIR]"
        );
        return if args.is_empty() { 2 } else { 0 };
    }
    let cmd = args[0].as_str();
    if !matches!(cmd, "check" | "verify" | "status") {
        eprintln!("ir-findings: 알 수 없는 하위 명령: {cmd} (check|verify|status)");
        return 2;
    }
    let mut out_dir: Option<PathBuf> = None;
    let mut file = PathBuf::from("docs/ir-report/findings.jsonl");
    let mut snap: Option<PathBuf> = None;
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--file" if i + 1 < args.len() => {
                file = PathBuf::from(&args[i + 1]);
                i += 2;
            }
            "--snap" if i + 1 < args.len() => {
                snap = Some(PathBuf::from(&args[i + 1]));
                i += 2;
            }
            arg if !arg.starts_with('-') && out_dir.is_none() => {
                out_dir = Some(PathBuf::from(arg));
                i += 1;
            }
            other => {
                eprintln!("ir-findings: 알 수 없는 인자: {other}");
                return 2;
            }
        }
    }
    let items = match load(&file) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    if items.is_empty() {
        eprintln!("{}: 발견이 0건임", file.display());
        return 1;
    }
    let mut errs = check(&items);
    if errs.is_empty() && cmd == "verify" {
        let Some(s) = snap else {
            eprintln!("verify 에는 --snap 이 필요함");
            return 2;
        };
        if !s.is_dir() {
            eprintln!("스냅샷 폴더가 없음: {}", s.display());
            return 1;
        }
        errs = verify(&items, &s);
    }
    if !errs.is_empty() {
        for e in errs {
            eprintln!("{e}");
        }
        return 1;
    }
    if cmd == "status" {
        let Some(od) = out_dir else {
            eprintln!("status 에는 빌드 출력 폴더가 필요함");
            return 2;
        };
        if !od.is_dir() {
            eprintln!("빌드 출력 폴더가 없음: {}", od.display());
            return 1;
        }
        let map = match in_build_checked(&items, &od) {
            Ok(v) => v,
            Err(e) => {
                eprintln!("{e}");
                return 1;
            }
        };
        for (k, v) in map {
            println!("{} {k}", if v { "있음  " } else { "없음  " });
        }
    } else {
        println!(
            "발견 {}건, {} 통과",
            items.len(),
            if cmd == "verify" {
                "원문 인용 확인"
            } else {
                "형식 검사"
            }
        );
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn validates_finding_item() {
        let item = json!({
            "id": "danglingArticle:001234:제5조의2",
            "kind": "danglingArticle",
            "grade": "A",
            "places": [{"law": "시험법", "law_id": "001234", "art": "제5조의2 제1항", "quote": "제9조에 따른다."}],
            "fact": "없는 조 인용",
            "verdict": "확인",
            "checked_by": "tester",
            "checked": "2026-12-10",
            "snapshot": "2026-12-09"
        });
        assert!(check(&[item]).is_empty());
    }

    fn sample_item(quote: &str) -> Value {
        json!({
            "id": "danglingArticle:001234:제5조",
            "kind": "danglingArticle",
            "grade": "A",
            "places": [{"law": "시험법", "law_id": "001234", "art": "제5조", "quote": quote}],
            "fact": "없는 조 인용",
            "verdict": "확인",
            "checked_by": "tester",
            "checked": "2026-12-10",
            "snapshot": "2026-12-09"
        })
    }

    #[test]
    fn rejects_unknown_subcommand_empty_file_and_missing_dirs() {
        let base = std::env::temp_dir().join(format!("klaw_if_cli_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let file = base.join("findings.jsonl");
        fs::write(&file, format!("{}\n", sample_item("인용 문장이다."))).unwrap();
        let fpath = file.display().to_string();

        assert_eq!(run(&["verfy".into(), "--file".into(), fpath.clone()]), 2);

        let empty = base.join("empty.jsonl");
        fs::write(&empty, "").unwrap();
        assert_ne!(
            run(&["check".into(), "--file".into(), empty.display().to_string()]),
            0,
            "빈 발견 목록은 통과하면 안 된다"
        );

        let missing = base.join("no_such_dir");
        assert_ne!(
            run(&[
                "status".into(),
                missing.display().to_string(),
                "--file".into(),
                fpath.clone(),
            ]),
            0,
            "없는 빌드 폴더는 통과하면 안 된다"
        );
        assert_ne!(
            run(&[
                "verify".into(),
                "--file".into(),
                fpath,
                "--snap".into(),
                missing.display().to_string(),
            ]),
            0,
            "없는 스냅숏 폴더는 통과하면 안 된다"
        );
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn xml_text_decodes_entities_and_keeps_hangul_angle_brackets() {
        let decoded =
            xml_text_stripped("<조문내용>&quot;용어&quot; 및 &lt;별표 1&gt; 기준</조문내용>");
        assert!(
            decoded.contains("\"용어\"및<별표1>기준"),
            "엔티티가 복원되고 한글 꺾쇠가 남아야 함: {decoded}"
        );
        let raw = xml_text_stripped("<조문내용>\"용어\" 및 <별표 1> 기준</조문내용>");
        assert!(raw.contains("\"용어\"및<별표1>기준"), "{raw}");
        assert_eq!(xml_text_stripped("<a>x &amp; y &#39;z&#x27;</a>"), "x&y'z'");
    }

    #[test]
    fn verify_passes_with_xml_entities_and_hangul_brackets() {
        let base = std::env::temp_dir().join(format!("klaw_if_verify_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let snap = base.join("snap");
        fs::create_dir_all(snap.join("law/body")).unwrap();
        fs::write(
            snap.join("law/catalog.jsonl"),
            r#"{"law_id":"001234","serial":"1"}"#,
        )
        .unwrap();
        fs::write(
            snap.join("law/body/1.xml"),
            "<조문내용>&quot;용어&quot; 및 &lt;별표 1&gt; 기준에 따른다.</조문내용>",
        )
        .unwrap();
        let file = base.join("findings.jsonl");
        fs::write(
            &file,
            format!("{}\n", sample_item("\"용어\" 및 <별표 1> 기준에 따른다.")),
        )
        .unwrap();
        let rc = run(&[
            "verify".into(),
            "--file".into(),
            file.display().to_string(),
            "--snap".into(),
            snap.display().to_string(),
        ]);
        assert_eq!(rc, 0, "엔티티가 든 정상 인용은 verify 를 통과해야 한다");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn signatures_include_farkas_typing_and_penalty_outputs() {
        let base = std::env::temp_dir().join(format!("klaw_if_sig_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let lawdir = base.join("law");
        fs::create_dir_all(&lawdir).unwrap();
        fs::write(lawdir.join("summary.json"), r#"{"laws":1}"#).unwrap();
        fs::write(
            lawdir.join("farkas_conflicts.jsonl"),
            r#"{"grade":"C","kind":"기한 모순","fam":"시험법","constraints":[{"law":"시험법","art":"제5조","text":"30일 이내"}]}"#,
        )
        .unwrap();
        fs::write(
            lawdir.join("typing.jsonl"),
            r#"{"law":"001234","law_name":"시험법","art":5000,"mod":"OBL","subj":"갑","act":"신고"}"#,
        )
        .unwrap();
        fs::write(
            lawdir.join("penalty_targets.jsonl"),
            r#"{"grade":"M","kind":"penaltyTargetNoDuty","law":"001234","law_name":"시험법","art":6000,"target_art":5000,"quote":"벌칙","msg":"양상 없음"}"#,
        )
        .unwrap();
        let sig = signatures_checked(&base).unwrap();
        assert!(sig.contains(&(
            "기한모순".into(),
            "시험법".into(),
            Some(5000),
            String::new()
        )));
        assert!(sig.contains(&(
            "법률유보".into(),
            "001234".into(),
            Some(5000),
            String::new()
        )));
        assert!(sig.contains(&(
            "penaltyTargetNoDuty".into(),
            "001234".into(),
            Some(6000),
            String::new()
        )));
        assert!(sig.contains(&(
            "penaltyTargetNoDuty".into(),
            "001234".into(),
            Some(5000),
            String::new()
        )));
        let _ = fs::remove_dir_all(&base);
    }
    #[test]
    fn rejects_empty_places_numeric_law_id_date_order_future_and_negative_issue_870() {
        // places 누락·null 은 빈 칸 오류, 빈 배열 [] 은 kind 별 조문 개수(arity) 오류, 비배열은 배열 타입 오류
        let mut missing_places = sample_item("인용 문장이다.");
        missing_places.as_object_mut().unwrap().remove("places");
        let e_missing = check(&[missing_places]);
        assert!(
            e_missing
                .iter()
                .any(|e| e.contains("빈 칸") && e.contains("places")),
            "places 키 누락은 빈 칸 오류로 거부된다: {e_missing:?}"
        );
        let mut null_places = sample_item("인용 문장이다.");
        null_places["places"] = Value::Null;
        let e_null = check(&[null_places]);
        assert!(
            e_null
                .iter()
                .any(|e| e.contains("빈 칸") && e.contains("places")),
            "places: null 은 빈 칸 오류로 거부된다: {e_null:?}"
        );

        let mut empty = sample_item("인용 문장이다.");
        empty["places"] = json!([]);
        let e_empty = check(&[empty]);
        assert!(
            e_empty
                .iter()
                .any(|e| e
                    .contains("kind `danglingArticle` 의 조문(places)은 1~2개여야 함 (현재 0개)")),
            "등록된 kind 의 빈 places([]) 는 kind 별 arity 메시지를 내야 한다: {e_empty:?}"
        );
        assert!(
            !e_empty.iter().any(|e| e.contains("빈 칸")),
            "빈 places([]) 가 빈 칸: places 로 삼켜지면 안 된다: {e_empty:?}"
        );

        for bad_places in [json!(123), json!(false), json!(""), json!({})] {
            let mut non_array = sample_item("인용 문장이다.");
            non_array["places"] = bad_places.clone();
            let e_non_array = check(&[non_array]);
            assert!(
                e_non_array
                    .iter()
                    .any(|e| e.contains("조문(places)은 배열이어야 함")),
                "비배열 places({bad_places}) 는 배열 타입 오류로 거부돼야 한다: {e_non_array:?}"
            );
        }

        // 숫자 law_id
        let mut num = sample_item("인용 문장이다.");
        num["places"][0]["law_id"] = json!(1234);
        let errs = check(&[num]);
        assert!(
            errs.iter().any(|e| e.contains("law_id 는 문자열이어야 함")),
            "{errs:?}"
        );
        assert!(
            errs.iter().any(|e| e.contains("law_id(문자열)")),
            "{errs:?}"
        );

        // snapshot 이 checked 보다 뒤
        let mut order = sample_item("인용 문장이다.");
        order["snapshot"] = json!("2026-12-11");
        assert!(
            check(&[order]).iter().any(|e| e.contains("뒤임")),
            "{:?}",
            check(&[sample_item("인용 문장이다.")])
        );

        // 미래 checked
        let mut fut = sample_item("인용 문장이다.");
        fut["checked"] = json!("2999-01-01");
        assert!(
            check(&[fut]).iter().any(|e| e.contains("미래 날짜")),
            "{:?}",
            check(&[sample_item("인용 문장이다.")])
        );

        // 음수 issue
        let mut neg = sample_item("인용 문장이다.");
        neg["issue"] = json!(-5);
        assert!(
            check(&[neg])
                .iter()
                .any(|e| e.contains("issue 는 양의 정수")),
            "{:?}",
            check(&[sample_item("인용 문장이다.")])
        );

        // 양성: 정상 항목은 통과한다.
        assert!(check(&[sample_item("인용 문장이다.")]).is_empty());
    }

    fn item_with_law_id(law_id: &str) -> Value {
        json!({
            "id": format!("danglingArticle:{law_id}:제5조"),
            "kind": "danglingArticle",
            "grade": "A",
            "places": [{"law": "시험법", "law_id": law_id, "art": "제5조", "quote": "인용 문장이다."}],
            "fact": "없는 조 인용",
            "verdict": "확인",
            "checked_by": "tester",
            "checked": "2026-12-10",
            "snapshot": "2026-12-09"
        })
    }

    #[test]
    fn law_id_padding_variants_match_in_verify_and_status_870() {
        // 양성: 목록은 5자리(54332), 카탈로그·빌드는 0 채운 6자리(054332)여도 같은 법령이다.
        let base = std::env::temp_dir().join(format!("klaw_if_pad_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let snap = base.join("snap");
        fs::create_dir_all(snap.join("law/body")).unwrap();
        fs::write(
            snap.join("law/catalog.jsonl"),
            r#"{"law_id":"054332","serial":"1"}"#,
        )
        .unwrap();
        fs::write(
            snap.join("law/body/1.xml"),
            "<조문내용>인용 문장이다.</조문내용>",
        )
        .unwrap();
        assert!(
            verify(&[item_with_law_id("54332")], &snap).is_empty(),
            "자릿수만 다른 law_id 는 원문 대조에서 같은 법령이어야 한다"
        );
        // 음성: 실제로 다른 법령 ID 는 여전히 인용 없음으로 걸린다.
        assert!(
            !verify(&[item_with_law_id("54333")], &snap).is_empty(),
            "다른 law_id 가 패딩 정규화로 통과하면 안 된다"
        );

        let out = base.join("out");
        fs::create_dir_all(out.join("law")).unwrap();
        fs::write(out.join("law/summary.json"), r#"{"laws":1}"#).unwrap();
        fs::write(
            out.join("law/faults.jsonl"),
            r#"{"kind":"danglingArticle","law_id":"054332","law":"시험법","art":5000}"#,
        )
        .unwrap();
        // 이름으로도 맞으므로, 음성 대조는 이름까지 다른 법령으로 둔다.
        let mut other = item_with_law_id("54333");
        other["places"][0]["law"] = json!("다른법");
        let map = in_build_checked(&[item_with_law_id("54332"), other], &out).unwrap();
        assert_eq!(map["danglingArticle:54332:제5조"], true, "{map:?}");
        assert_eq!(map["danglingArticle:54333:제5조"], false, "{map:?}");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn check_rejects_padding_only_duplicate_finding_870() {
        // 음성: 자릿수만 다른 같은 발견이 두 줄이면 중복이다.
        let errs = check(&[item_with_law_id("54332"), item_with_law_id("054332")]);
        assert!(
            errs.iter().any(|e| e.contains("자릿수만 다른 중복")),
            "{errs:?}"
        );
        // 양성: 서로 다른 법령의 발견 두 줄은 통과한다.
        assert!(check(&[item_with_law_id("54332"), item_with_law_id("54333")]).is_empty());
        // 양성: 7자리 ID 는 6자리로 줄이지 않는다.
        assert!(check(&[item_with_law_id("2000984")]).is_empty());
        // 정규폭 6자리와 7자리 비합침을 직접 고정한다 (폭 7·절단·값 기준 정규화 뮤턴트 사살).
        assert_eq!(canon_law_id("54332"), "054332");
        assert_eq!(canon_law_id("054332"), "054332");
        assert_ne!(canon_law_id("054332"), canon_law_id("0054332"));
        assert_ne!(canon_law_id("0123456"), canon_law_id("123456"));
        assert_ne!(canon_law_id("2000984"), canon_law_id("000984"));
        // 빈 문자열·비숫자 ID 가드 단언 (#1212 NB): 빈 문자열이 "000000"으로 채워지거나
        // 영문·한글·공백이 섞인 비숫자 ID 가 0 패딩으로 변형되면 안 된다.
        assert_eq!(canon_law_id(""), "");
        assert_ne!(canon_law_id(""), canon_law_id("0"));
        assert_eq!(canon_law_id("L1"), "L1");
        assert_eq!(canon_law_id("12a34"), "12a34");
        assert_eq!(canon_law_id("가12"), "가12");
        assert_eq!(canon_law_id(" 123 "), " 123 ");
        assert!(check(&[item_with_law_id("2000984"), item_with_law_id("000984")]).is_empty());
        assert!(check(&[item_with_law_id("0123456"), item_with_law_id("123456")]).is_empty());
        // 숫자 art 는 ID·중복 검사를 우회하므로 거부한다.
        let mut numeric_art = item_with_law_id("54332");
        numeric_art["places"][0]["art"] = json!(5000);
        assert!(
            check(&[numeric_art])
                .iter()
                .any(|e| e.contains("law, law_id(문자열), art(제N조…)")),
            "숫자 art 는 거부돼야 한다"
        );
    }

    #[test]
    fn real_findings_file_passes_check_870() {
        let p = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/ir-report/findings.jsonl");
        let items = load(&p).unwrap();
        let errs = check(&items);
        assert!(errs.is_empty(), "{errs:?}");
    }

    #[test]
    fn quote_truncation_and_excerpt_marker_controls_870() {
        // 음성: 확인 판정에서 문장 중간 절단 인용(NB-1 `-다`로 끝나는 비교 격조사·명사·연결어미 절단 포함)은
        // places[i] 단위로 거부된다.
        for bad_q in [
            "주민 의견 수렴을 통해 선정된",
            "⑤ 이미 납부하였거나 납부하여야 할 가산세는",
            "제9조에 따라",
            "\"용어\" 및 <별표 1>",
            "교도소, 유치장 또는 군교도소",
            "선정된..",
            "제9조에 따른다....",
            "주민 의견 수렴을 통해 선정된....",
            "주민 의견 수렴을 통해 선정된……",
            "주민 의견 수렴을 통해 선정된….",
            "가, 나, 다",
            "(다)",
            "다",
            "기준보다",
            "보다",
            "바다",
            "캐나다",
            "가나다",
            "회계연도마다",
            "수다",
            "처리하다가",
            "주민 의견 수렴을 통해 선정된.…",
            "주민 의견 수렴을 통해 선정된… …",
            "주민 의견 수렴을 통해 선정된 ... ...",
            "주민 의견 수렴을 통해 선정된 … ...",
            "주민 의견 수렴을 통해 선정된... …",
            "선정된 자. …",
            "선정된 자. ...",
            "이다",
            "\"이다\"",
            "사이다",
            "탄산음료인 사이다",
            "\"사이다\"",
            "(사이다)",
            "레이다",
            "다이아니다",
            "이를 처리하다",
            "서류를 제출하다",
            "벽에 붙이다",
            "단서를 덧붙이다",
            "(단서를 덧붙이다)",
            "서류를 이어붙이다",
            "기준을 드높이다",
            "재료를 뒤섞이다",
            "의견을 받아들이다",
            "자금을 끌어들이다",
            "특성이 돋보이다",
            "내부를 들여다보이다",
            "문구를 덧쓰이다",
            "예산을 줄이다",
            "\"예산을 줄이다\"",
            "면적을 늘이다",
            "비용을 들이다",
            "사람이 모이다",
            "글을 쓰이다",
            "모습을 보이다",
            "밥을 먹이다",
            "사람을 속이다",
            "사람을 죽이다",
            "종이를 접이다",
            "불을 끓이다",
            "얼음을 녹이다",
            "사람이 살다",
            "밥을 먹다",
        ] {
            let errs = check(&[sample_item(bad_q)]);
            assert!(
                errs.iter()
                    .any(|e| e.contains("places[0].quote") && e.contains("종결 형태가 아님")),
                "절단 인용 `{bad_q}` 는 거부돼야 한다: {errs:?}"
            );
        }

        // 음성: 발췌 표지·문장부호만 있거나 본문이 5자 미만인 초단편 발췌(NB-2: `다…`, `500…`, `1…`)는 check 에서 거부된다.
        for empty_or_short in [
            "…",
            "...",
            "……",
            "......",
            "(…)",
            "\"...\"",
            "<…>",
            ".",
            "?",
            "!",
            "다…",
            "500…",
            "1…",
            "0…",
            "선정된…",
            "다...",
            "\"1…\"",
            "가나다라…",
            "가나다라...",
            "1234…",
            "1234...",
            "\"가나다라…\"",
            "(가나다라...)",
        ] {
            let errs = check(&[sample_item(empty_or_short)]);
            assert!(
                errs.iter().any(|e| e.contains("places[0].quote")),
                "표지 단독·초단편 발췌 `{empty_or_short}` 는 거부돼야 한다: {errs:?}"
            );
        }

        // 음성: 두 번째 조문만 절단된 경우 places[1].quote 를 정확히 지목한다.
        let mut two_places = json!({
            "id": "정의불일치:001234:제2조:용어",
            "kind": "정의 불일치",
            "grade": "M",
            "places": [
                {"law": "시험법", "law_id": "001234", "art": "제2조 제1항", "quote": "\"용어\"란 기준을 말한다."},
                {"law": "시험법", "law_id": "001234", "art": "제2조 제2항", "quote": "\"용어\"란 위원회가 선정한"}
            ],
            "fact": "정의 불일치",
            "verdict": "확인",
            "checked_by": "tester",
            "checked": "2026-12-10",
            "snapshot": "2026-12-09",
            "term": "용어"
        });
        let two_errs = check(&[two_places.clone()]);
        assert_eq!(two_errs.len(), 1, "{two_errs:?}");
        assert!(two_errs[0].contains("places[1].quote"), "{two_errs:?}");
        two_places["places"][1]["quote"] = json!("\"용어\"란 위원회가 선정한…");
        assert!(check(&[two_places]).is_empty());

        // 양성: 문장부호 종결, 어미 -다 종결, 닫는 괄호·따옴표, 명시적 발췌 표지(…/...)는 통과한다.
        for good_q in [
            "제9조에 따른다.",
            "공개하겠는가?",
            "즉시 중지하라!",
            "효력을 잃는다。",
            "문서 또는 정보를 말한다",
            "위원회의 의결을 거쳐야 한다",
            "할 수 있다",
            "요청할 수 없다",
            "낙농관련단체의 요건은 다음과 같다",
            "유효한 처분이다",
            "담당 의사이다",
            "적법한 급수공사이다",
            "해당하는 경우이다",
            "이 음료는 사이다이다",
            "대상이 아니다",
            "대상이 \"아니다\"",
            "기준과 다르다",
            "규정이 새롭다",
            "공익에 부합하여 자연스럽다",
            "결과가 좋다",
            "타당하지 않다",
            "범위가 넓다",
            "내용이 동일하다",
            "사유가 정당하다",
            "수집한 개인정보이다",
            "사업이 대규모이다",
            "국토교통부 소속이다",
            "심의 대상 위원들이다",
            "영향이 간접이다",
            "신설된 조이다",
            "공동주택 아파트이다",
            "이유가 상당하다",
            "처분이 합당하다",
            "조치가 마땅하다",
            "행위가 불법하다",
            "적용 대상에 해당하다",
            "「적용 대상에 해당하다」",
            "업무가 바쁘다",
            "마음이 기쁘다",
            "사정이 슬프다",
            "경관이 아름답다",
            "날씨가 덥다",
            "겨울이 춥다",
            "가나다라마…",
            "가나다라마...",
            "12345…",
            "12345...",
            "\"가나다라마…\"",
            "(가나다라마...)",
            "(\"공직자\"를 말한다.)",
            "\"위원장을 말한다\"",
            "제96조를 준용한다. <개정 2024. 2. 6.>",
            "주민 의견 수렴을 통해 선정된…",
            "이미 납부하여야 할 가산세는...",
            "\"주민 의견 수렴을 통해 선정된…\"",
        ] {
            let errs = check(&[sample_item(good_q)]);
            assert!(
                errs.is_empty(),
                "종결·표지 발췌 인용 `{good_q}` 는 통과해야 한다: {errs:?}"
            );
        }

        // 양성(범위 경계): 거짓·보류 판정은 기존 비종결 인용을 허용한다.
        let mut false_item = sample_item("구상법 제267조제1항 또는 동법 제268조제1항의 규정이나");
        false_item["verdict"] = json!("거짓");
        false_item["issue"] = json!(220);
        assert!(check(&[false_item]).is_empty());

        // verify() 및 CLI run("verify") 대조 검증
        let base = std::env::temp_dir().join(format!("klaw_if_trunc_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let snap = base.join("snap");
        fs::create_dir_all(snap.join("law/body")).unwrap();
        fs::write(
            snap.join("law/catalog.jsonl"),
            r#"{"law_id":"001234","serial":"1"}"#,
        )
        .unwrap();
        fs::write(
            snap.join("law/body/1.xml"),
            "<조문내용>\"주민 의견 수렴을 통해 선정된 자\"를 대표자로 임명할 수 있다.</조문내용>",
        )
        .unwrap();

        // 양성: … / ... 발췌 표지(따옴표로 감싼 형태 포함)는 벗긴 뒤 원문 부분 문자열 대조를 통과한다.
        let excerpt_u = sample_item("주민 의견 수렴을 통해 선정된…");
        let excerpt_a = sample_item("주민 의견 수렴을 통해 선정된...");
        let excerpt_wrapped = sample_item("\"주민 의견 수렴을 통해 선정된…\"");
        assert!(verify(&[excerpt_u.clone()], &snap).is_empty());
        assert!(verify(&[excerpt_a], &snap).is_empty());
        assert!(verify(&[excerpt_wrapped], &snap).is_empty());
        assert!(verify(&[sample_item("주민 의견 수…")], &snap).is_empty());
        assert!(verify(&[sample_item("주민 의견 수...")], &snap).is_empty());

        let ok_file = base.join("ok.jsonl");
        fs::write(&ok_file, format!("{excerpt_u}\n")).unwrap();
        assert_eq!(
            run(&[
                "verify".into(),
                "--file".into(),
                ok_file.display().to_string(),
                "--snap".into(),
                snap.display().to_string(),
            ]),
            0
        );

        // 음성: 원문에 없는 발췌 인용은 표지를 붙여도 verify 에서 거부된다.
        let wrong_excerpt = sample_item("원문에 없는 구절을 통해 선정된…");
        assert!(!verify(&[wrong_excerpt], &snap).is_empty());

        // 음성: 발췌 표지만 있거나 본문이 5자 미만인 초단편 발췌(`다…`, `1…`), 또는 4점(`....`) 꼬리는
        // verify 직접 호출에서도 통과하지 않는다 (INV-03, #1220 NB-2).
        for bad_verify_q in [
            "…",
            "...",
            "(…)",
            "\"...\"",
            "다…",
            "1…",
            "선정된…",
            "주민 의견…",
            "주민 의견...",
            "주민 의견 수렴을 통해 선정된....",
            "주민 의견 수렴을 통해 선정된 ... ...",
            "주민 의견 수렴을 통해 선정된… …",
            "임명할 수 있다....",
        ] {
            let v_errs = verify(&[sample_item(bad_verify_q)], &snap);
            assert!(
                !v_errs.is_empty(),
                "verify 에서 `{bad_verify_q}` 는 거부돼야 한다"
            );
        }

        // 음성: 표지 없는 절단 인용은 원문에 부분 문자열로 존재하더라도 CLI verify 를 통과하지 못한다.
        let trunc_file = base.join("trunc.jsonl");
        fs::write(
            &trunc_file,
            format!("{}\n", sample_item("주민 의견 수렴을 통해 선정된")),
        )
        .unwrap();
        assert_ne!(
            run(&[
                "verify".into(),
                "--file".into(),
                trunc_file.display().to_string(),
                "--snap".into(),
                snap.display().to_string(),
            ]),
            0,
            "무표지 절단 인용은 CLI verify 를 통과하면 안 된다"
        );

        // 음성(#1224 NB-1): 원문 XML에 부분 문자열로 존재하는 `-이다` 동사 기본형(단일어·복합어)도
        // 발췌 표지 없이는 CLI verify 를 통과하지 못한다.
        fs::write(
            snap.join("law/body/1.xml"),
            "<조문내용>단서를 덧붙이다 보면 예산을 줄이다 모습을 보이다 불을 끓이다 얼음을 녹이다.</조문내용>",
        )
        .unwrap();
        for ida_verb_cut in [
            "단서를 덧붙이다",
            "예산을 줄이다",
            "모습을 보이다",
            "불을 끓이다",
            "얼음을 녹이다",
        ] {
            let ida_file = base.join("ida_verb.jsonl");
            fs::write(&ida_file, format!("{}\n", sample_item(ida_verb_cut))).unwrap();
            assert_ne!(
                run(&[
                    "verify".into(),
                    "--file".into(),
                    ida_file.display().to_string(),
                    "--snap".into(),
                    snap.display().to_string(),
                ]),
                0,
                "`{ida_verb_cut}` 동사 기본형 절단은 CLI verify 를 통과하면 안 된다"
            );
        }

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn kind_grade_places_term_contract_enforced_870() {
        let place = |law_id: &str, art: &str, quote: &str| {
            json!({
                "law": "시험법",
                "law_id": law_id,
                "art": art,
                "quote": quote,
            })
        };
        let p1 = place("001234", "제2조 제1항", "\"공직자\"란 직원을 말한다.");
        let p2 = place("001234", "제2조 제2항", "\"공직자\"란 위원을 말한다.");
        let p3 = place("001234", "제2조 제3항", "\"공직자\"란 대표를 말한다.");

        // 0) 정규 kind 등록 수(39종) 및 분류군 분할 불변식 고정 (#870, PR #1250 후속).
        assert_eq!(CANONICAL_FINDING_KIND_CONTRACTS.len(), 39);
        let unique_kinds: HashSet<&str> = CANONICAL_FINDING_KIND_CONTRACTS
            .iter()
            .map(|&(k, _)| k)
            .collect();
        assert_eq!(
            unique_kinds.len(),
            39,
            "정규 kind 39종에 중복이 없어야 한다"
        );
        let count_spec = |target: KindContract| {
            CANONICAL_FINDING_KIND_CONTRACTS
                .iter()
                .filter(|&&(_, spec)| spec == target)
                .count()
        };
        assert_eq!(count_spec(KIND_A_CITE), 11);
        assert_eq!(count_spec(KIND_BC_PAIR), 4);
        assert_eq!(count_spec(KIND_C_MULTI), 1);
        assert_eq!(count_spec(KIND_M_DEF), 1);
        assert_eq!(count_spec(KIND_M_ONE_OR_TWO), 3);
        assert_eq!(count_spec(KIND_M_CYCLE), 1);
        assert_eq!(count_spec(KIND_M_SINGLE), 18);

        // 1) 양성(INV-10): 등록된 39종 전체가 각 분류군(A 인용 11종 1~2개, B/C 이항 충돌 4종 2개,
        //    C 기한 모순 1종 2~3개, M 정의 불일치 1종 2~3개+term, M 단일 조문 신호 18종 1개,
        //    M 1~2개 3종/순환 1종) 계약을 만족할 때 통과한다.
        let mut covered_kinds: HashSet<&str> = HashSet::new();
        for a_kind in [
            "danglingArticle",
            "danglingPara",
            "danglingItem",
            "danglingMok",
            "danglingAnnex",
            "deletedArticle",
            "deletedPara",
            "deletedItem",
            "deletedMok",
            "duplicateArticle",
            "addendumDangling",
        ] {
            covered_kinds.insert(a_kind);
            for n_places in [1usize, 2] {
                let ps: Vec<Value> = vec![p1.clone(), p2.clone()]
                    .into_iter()
                    .take(n_places)
                    .collect();
                let cite = json!({
                    "id": format!("{a_kind}:001234:제2조"),
                    "kind": a_kind,
                    "grade": "A",
                    "places": ps,
                    "fact": "없는 조·항·호·목·별표 인용",
                    "verdict": "확인",
                    "checked_by": "tester",
                    "checked": "2026-12-10",
                    "snapshot": "2026-12-09"
                });
                assert!(
                    check(&[cite]).is_empty(),
                    "`{a_kind}` grade A {n_places}조문은 통과해야 한다"
                );
            }
        }

        for (kind, id_prefix) in [
            ("권한 충돌", "권한충돌"),
            ("의무-금지", "의무-금지"),
            ("허용-금지", "허용-금지"),
            ("수치 불일치", "수치불일치"),
        ] {
            covered_kinds.insert(kind);
            for gr in ["B", "C"] {
                let conflict = json!({
                    "id": format!("{id_prefix}:001234:제2조"),
                    "kind": kind,
                    "grade": gr,
                    "places": [p1.clone(), p2.clone()],
                    "fact": "두 조문 양상 충돌",
                    "verdict": "확인",
                    "checked_by": "tester",
                    "checked": "2026-12-10",
                    "snapshot": "2026-12-09",
                    "term": Value::Null
                });
                assert!(
                    check(&[conflict]).is_empty(),
                    "`{kind}` grade `{gr}` 2조문은 통과해야 한다"
                );
            }
        }

        covered_kinds.insert("기한 모순");
        covered_kinds.insert("정의 불일치");
        for n_places in [2usize, 3] {
            let ps: Vec<Value> = vec![p1.clone(), p2.clone(), p3.clone()]
                .into_iter()
                .take(n_places)
                .collect();
            let farkas = json!({
                "id": "기한모순:001234:제2조",
                "kind": "기한 모순",
                "grade": "C",
                "places": ps.clone(),
                "fact": "선형 기한 제약 불능",
                "verdict": "확인",
                "checked_by": "tester",
                "checked": "2026-12-10",
                "snapshot": "2026-12-09"
            });
            assert!(check(&[farkas]).is_empty());

            for (term_raw, term_id) in [("공직자", "공직자"), ("마을 대표자", "마을대표자")]
            {
                let def_ok = json!({
                    "id": format!("정의불일치:001234:제2조:{term_id}"),
                    "kind": "정의 불일치",
                    "grade": "M",
                    "places": ps.clone(),
                    "fact": "같은 용어 상이 정의",
                    "verdict": "확인",
                    "checked_by": "tester",
                    "checked": "2026-12-10",
                    "snapshot": "2026-12-09",
                    "term": term_raw
                });
                assert!(
                    check(&[def_ok]).is_empty(),
                    "정의 불일치 {n_places}조문 term=`{term_raw}` 는 통과해야 한다"
                );
            }
        }

        for single_m_kind in [
            "unconstitutionalInForce",
            "unconstitutionalAmendedAfter",
            "ultraViresInForce",
            "ultraViresAmendedAfter",
            "expcConflictInForce",
            "expcConflictAmendedAfter",
            "expcConflictDateUnknown",
            "addendumDateClash",
            "effectiveDate",
            "validityExpired",
            "provisionExpired",
            "itemJump",
            "paraJump",
            "citeOrder",
            "invalidDate",
            "repeatedWord",
            "법률유보",
            "typing",
        ] {
            covered_kinds.insert(single_m_kind);
            let m_item = json!({
                "id": format!("{}:001234:제2조", squash(single_m_kind)),
                "kind": single_m_kind,
                "grade": "M",
                "places": [p1.clone()],
                "fact": "단일 조문 기계적 신호",
                "verdict": "확인",
                "checked_by": "tester",
                "checked": "2026-12-10",
                "snapshot": "2026-12-09"
            });
            assert!(
                check(&[m_item]).is_empty(),
                "`{single_m_kind}` M 1조문은 통과해야 한다"
            );
        }

        for pair_m_kind in ["delegationUnreceived", "penaltyTargetNoDuty", "copySplit"] {
            covered_kinds.insert(pair_m_kind);
            for n_places in [1usize, 2] {
                let ps: Vec<Value> = vec![p1.clone(), p2.clone()]
                    .into_iter()
                    .take(n_places)
                    .collect();
                let m_pair = json!({
                    "id": format!("{pair_m_kind}:001234:제2조"),
                    "kind": pair_m_kind,
                    "grade": "M",
                    "places": ps,
                    "fact": "위임·벌칙·분할 기계적 신호",
                    "verdict": "확인",
                    "checked_by": "tester",
                    "checked": "2026-12-10",
                    "snapshot": "2026-12-09"
                });
                assert!(check(&[m_pair]).is_empty());
            }
        }
        covered_kinds.insert("junyongCycle");
        for n_places in [1usize, 3] {
            let ps: Vec<Value> = vec![p1.clone(), p2.clone(), p3.clone()]
                .into_iter()
                .take(n_places)
                .collect();
            let cyc = json!({
                "id": "junyongCycle:001234:제2조",
                "kind": "junyongCycle",
                "grade": "M",
                "places": ps,
                "fact": "준용 순환",
                "verdict": "확인",
                "checked_by": "tester",
                "checked": "2026-12-10",
                "snapshot": "2026-12-09"
            });
            assert!(check(&[cyc]).is_empty());
        }
        assert_eq!(
            covered_kinds, unique_kinds,
            "양성 테스트가 등록된 정규 kind 39종을 빠짐없이 피복해야 한다"
        );

        // 2) 음성(INV-03/INV-10): 미등록·오타·공백 변형·비문자열 kind 및 비문자열·공백 id 거부.
        for bad_kind in [
            json!("unknownKind"),
            json!("danglingArtcle"),
            json!("정의불일치"),
            json!("권한충돌"),
            json!(" danglingArticle"),
            json!("danglingArticle "),
            json!("   "),
            json!(123),
            json!(["danglingArticle"]),
        ] {
            let mut bad = sample_item("인용 문장이다.");
            bad["kind"] = bad_kind.clone();
            let errs = check(&[bad]);
            assert!(
                errs.iter().any(|e| e.contains("kind")),
                "비정상 kind {bad_kind} 는 거부돼야 한다: {errs:?}"
            );
        }
        for bad_id in [json!(123), json!(["id"]), json!("   ")] {
            let mut bad = sample_item("인용 문장이다.");
            bad["id"] = bad_id.clone();
            let errs = check(&[bad]);
            assert!(
                errs.iter().any(|e| e.contains("id ")),
                "비정상 id {bad_id} 는 거부돼야 한다: {errs:?}"
            );
        }

        // 3) 음성: kind <-> grade 불일치 거부.
        for wrong_gr in ["B", "C", "M"] {
            let mut bad = sample_item("인용 문장이다.");
            bad["grade"] = json!(wrong_gr);
            let errs = check(&[bad]);
            assert!(
                errs.iter().any(|e| e.contains("등급은 A 이어야 함")),
                "danglingArticle grade `{wrong_gr}` 는 거부돼야 한다: {errs:?}"
            );
        }
        for wrong_gr in ["A", "M"] {
            let bad = json!({
                "id": "권한충돌:001234:제2조",
                "kind": "권한 충돌",
                "grade": wrong_gr,
                "places": [p1.clone(), p2.clone()],
                "fact": "충돌",
                "verdict": "확인",
                "checked_by": "tester",
                "checked": "2026-12-10",
                "snapshot": "2026-12-09"
            });
            let errs = check(&[bad]);
            assert!(
                errs.iter().any(|e| e.contains("등급은 B/C 이어야 함")),
                "권한 충돌 grade `{wrong_gr}` 는 거부돼야 한다: {errs:?}"
            );
        }
        for wrong_gr in ["A", "B", "M"] {
            let bad = json!({
                "id": "기한모순:001234:제2조",
                "kind": "기한 모순",
                "grade": wrong_gr,
                "places": [p1.clone(), p2.clone()],
                "fact": "기한 모순",
                "verdict": "확인",
                "checked_by": "tester",
                "checked": "2026-12-10",
                "snapshot": "2026-12-09"
            });
            let errs = check(&[bad]);
            assert!(
                errs.iter().any(|e| e.contains("등급은 C 이어야 함")),
                "기한 모순 grade `{wrong_gr}` 는 거부돼야 한다: {errs:?}"
            );
        }
        for wrong_gr in ["A", "B", "C"] {
            let bad_def = json!({
                "id": "정의불일치:001234:제2조:공직자",
                "kind": "정의 불일치",
                "grade": wrong_gr,
                "places": [p1.clone(), p2.clone()],
                "fact": "정의 불일치",
                "verdict": "확인",
                "checked_by": "tester",
                "checked": "2026-12-10",
                "snapshot": "2026-12-09",
                "term": "공직자"
            });
            assert!(
                check(&[bad_def])
                    .iter()
                    .any(|e| e.contains("등급은 M 이어야 함")),
                "정의 불일치 grade `{wrong_gr}` 는 거부돼야 한다"
            );

            let bad_unconst = json!({
                "id": "unconstitutionalInForce:001234:제2조",
                "kind": "unconstitutionalInForce",
                "grade": wrong_gr,
                "places": [p1.clone()],
                "fact": "위헌 결정 조문 잔류",
                "verdict": "확인",
                "checked_by": "tester",
                "checked": "2026-12-10",
                "snapshot": "2026-12-09"
            });
            assert!(
                check(&[bad_unconst])
                    .iter()
                    .any(|e| e.contains("등급은 M 이어야 함")),
                "unconstitutionalInForce grade `{wrong_gr}` 는 거부돼야 한다"
            );
        }

        // 4) 음성: kind <-> places 개수 불일치 거부.
        let mut cite_3 = sample_item("인용 문장이다.");
        cite_3["places"] = json!([p1.clone(), p2.clone(), p3.clone()]);
        cite_3["id"] = json!("danglingArticle:001234:제2조");
        assert!(
            check(&[cite_3])
                .iter()
                .any(|e| e.contains("조문(places)은 1~2개여야 함 (현재 3개)")),
            "인용 결함 3조문은 거부돼야 한다"
        );

        for bad_len in [1usize, 3] {
            let ps: Vec<Value> = vec![p1.clone(), p2.clone(), p3.clone()]
                .into_iter()
                .take(bad_len)
                .collect();
            let bad_pair = json!({
                "id": "권한충돌:001234:제2조",
                "kind": "권한 충돌",
                "grade": "C",
                "places": ps,
                "fact": "충돌",
                "verdict": "확인",
                "checked_by": "tester",
                "checked": "2026-12-10",
                "snapshot": "2026-12-09"
            });
            assert!(
                check(&[bad_pair])
                    .iter()
                    .any(|e| e.contains(&format!("조문(places)은 2개여야 함 (현재 {bad_len}개)"))),
                "권한 충돌 {bad_len}조문은 거부돼야 한다"
            );
        }

        let def_1 = json!({
            "id": "정의불일치:001234:제2조:공직자",
            "kind": "정의 불일치",
            "grade": "M",
            "places": [p1.clone()],
            "fact": "정의 불일치",
            "verdict": "확인",
            "checked_by": "tester",
            "checked": "2026-12-10",
            "snapshot": "2026-12-09",
            "term": "공직자"
        });
        assert!(
            check(&[def_1])
                .iter()
                .any(|e| e.contains("조문(places)은 2개 이상이어야 함 (현재 1개)")),
            "정의 불일치 1조문은 거부돼야 한다"
        );

        let farkas_1 = json!({
            "id": "기한모순:001234:제2조",
            "kind": "기한 모순",
            "grade": "C",
            "places": [p1.clone()],
            "fact": "기한 모순",
            "verdict": "확인",
            "checked_by": "tester",
            "checked": "2026-12-10",
            "snapshot": "2026-12-09"
        });
        assert!(
            check(&[farkas_1])
                .iter()
                .any(|e| e.contains("조문(places)은 2개 이상이어야 함 (현재 1개)")),
            "기한 모순 1조문은 거부돼야 한다"
        );

        let unconst_2 = json!({
            "id": "unconstitutionalInForce:001234:제2조",
            "kind": "unconstitutionalInForce",
            "grade": "M",
            "places": [p1.clone(), p2.clone()],
            "fact": "위헌 결정 조문 잔류",
            "verdict": "확인",
            "checked_by": "tester",
            "checked": "2026-12-10",
            "snapshot": "2026-12-09"
        });
        assert!(
            check(&[unconst_2])
                .iter()
                .any(|e| e.contains("조문(places)은 1개여야 함 (현재 2개)")),
            "unconstitutionalInForce 2조문은 거부돼야 한다"
        );

        // 4b) 음성: places: [] (0개) 일 때 "빈 칸: places" 로 삼켜지지 않고
        //     모든 조문 개수 규칙(1개, 1~2개, 1개 이상, 2개, 2개 이상)의 arity 분기에 도달해야 한다 (#870, PR #1250 후속).
        for (kind, grade, term_opt, expected_arity) in [
            (
                "unconstitutionalInForce",
                "M",
                None,
                "kind `unconstitutionalInForce` 의 조문(places)은 1개여야 함 (현재 0개)",
            ),
            (
                "danglingArticle",
                "A",
                None,
                "kind `danglingArticle` 의 조문(places)은 1~2개여야 함 (현재 0개)",
            ),
            (
                "delegationUnreceived",
                "M",
                None,
                "kind `delegationUnreceived` 의 조문(places)은 1~2개여야 함 (현재 0개)",
            ),
            (
                "junyongCycle",
                "M",
                None,
                "kind `junyongCycle` 의 조문(places)은 1개 이상이어야 함 (현재 0개)",
            ),
            (
                "권한 충돌",
                "C",
                None,
                "kind `권한 충돌` 의 조문(places)은 2개여야 함 (현재 0개)",
            ),
            (
                "기한 모순",
                "C",
                None,
                "kind `기한 모순` 의 조문(places)은 2개 이상이어야 함 (현재 0개)",
            ),
            (
                "정의 불일치",
                "M",
                Some("공직자"),
                "kind `정의 불일치` 의 조문(places)은 2개 이상이어야 함 (현재 0개)",
            ),
        ] {
            let mut zero_places = json!({
                "id": format!("{}:001234:제2조", squash(kind)),
                "kind": kind,
                "grade": grade,
                "places": [],
                "fact": "빈 조문 배열 대조",
                "verdict": "확인",
                "checked_by": "tester",
                "checked": "2026-12-10",
                "snapshot": "2026-12-09"
            });
            if let Some(t) = term_opt {
                zero_places["id"] = json!(format!("{}:001234:제2조:{t}", squash(kind)));
                zero_places["term"] = json!(t);
            }
            let errs = check(&[zero_places]);
            assert_eq!(
                errs.len(),
                1,
                "`{kind}` places: [] 는 정확히 arity 오류 1건만 내야 한다: {errs:?}"
            );
            assert!(
                errs[0].contains(expected_arity),
                "`{kind}` places: [] 기대 메시지 `{expected_arity}`, 실제: {errs:?}"
            );
        }

        // 미등록 kind + places: [] 는 알 수 없는 kind 오류와 빈 조문 오류를 함께 내고 공허 통과하지 않는다.
        let unknown_empty = json!({
            "id": "unknownKind:001234:제2조",
            "kind": "unknownKind",
            "grade": "A",
            "places": [],
            "fact": "미등록 kind 빈 조문",
            "verdict": "확인",
            "checked_by": "tester",
            "checked": "2026-12-10",
            "snapshot": "2026-12-09"
        });
        let unknown_errs = check(&[unknown_empty]);
        assert!(
            unknown_errs.iter().any(|e| e.contains("알 수 없는 kind `unknownKind`"))
                && unknown_errs.iter().any(|e| e.contains("조문(places)이 비어 있음")),
            "미등록 kind 의 places: [] 는 kind 오류와 빈 조문 오류를 모두 보고해야 한다: {unknown_errs:?}"
        );

        // 5) 음성: kind <-> term 대응(필수 누락·빈 값·앞뒤 공백·비문자열, 비정의 kind 에 term 존재) 거부.
        let def_no_term = json!({
            "id": "정의불일치:001234:제2조",
            "kind": "정의 불일치",
            "grade": "M",
            "places": [p1.clone(), p2.clone()],
            "fact": "정의 불일치",
            "verdict": "확인",
            "checked_by": "tester",
            "checked": "2026-12-10",
            "snapshot": "2026-12-09"
        });
        assert_eq!(
            make_id(&def_no_term),
            None,
            "term 없는 정의 불일치는 3조각 ID 로 위조되면 안 된다"
        );
        assert!(
            check(&[def_no_term])
                .iter()
                .any(|e| e.contains("term 이 있어야 함")),
            "term 없는 정의 불일치는 거부돼야 한다"
        );

        for bad_term in [
            Value::Null,
            json!(""),
            json!("   "),
            json!(" 공직자"),
            json!("공직자 "),
            json!(123),
            json!(["공직자"]),
        ] {
            let mut def_bad_t = json!({
                "id": "정의불일치:001234:제2조:공직자",
                "kind": "정의 불일치",
                "grade": "M",
                "places": [p1.clone(), p2.clone()],
                "fact": "정의 불일치",
                "verdict": "확인",
                "checked_by": "tester",
                "checked": "2026-12-10",
                "snapshot": "2026-12-09"
            });
            def_bad_t["term"] = bad_term.clone();
            let errs = check(&[def_bad_t]);
            assert!(
                errs.iter().any(|e| e.contains("term")),
                "비정상 term {bad_term} 은 거부돼야 한다: {errs:?}"
            );
        }

        for stray_term in [json!("공직자"), json!(""), json!(123), json!(false)] {
            let mut cite_with_term = sample_item("인용 문장이다.");
            cite_with_term["term"] = stray_term.clone();
            let errs = check(&[cite_with_term]);
            assert!(
                errs.iter().any(|e| e.contains("term 을 적을 수 없음")),
                "비정의 kind 의 term={stray_term} 은 거부돼야 한다: {errs:?}"
            );
        }

        // CLI check 종료 코드 대조(양성 0 vs 음성 1).
        let base = std::env::temp_dir().join(format!("klaw_if_contract_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let fpath = base.join("f.jsonl");
        fs::write(&fpath, format!("{}\n", sample_item("인용 문장이다."))).unwrap();
        assert_eq!(
            run(&["check".into(), "--file".into(), fpath.display().to_string()]),
            0
        );
        let mut wrong_grade_cli = sample_item("인용 문장이다.");
        wrong_grade_cli["grade"] = json!("M");
        fs::write(&fpath, format!("{wrong_grade_cli}\n")).unwrap();
        assert_eq!(
            run(&["check".into(), "--file".into(), fpath.display().to_string()]),
            1
        );
        let _ = fs::remove_dir_all(&base);
    }
}

#[cfg(test)]
mod review990_tests {
    use super::*;
    use serde_json::json;
    fn item() -> Value {
        json!({"id":"danglingArticle:001234:제5조","kind":"danglingArticle","grade":"A",
        "places":[{"law":"시험법","law_id":"001234","art":"제5조","quote":"인용 문장이다."}],
        "fact":"없는 조 인용","verdict":"확인","checked_by":"tester",
        "checked":"2026-12-10","snapshot":"2026-12-09"})
    }
    #[test]
    fn issue_must_be_positive_int_990() {
        for bad in [json!(0), json!("485"), json!(-1), json!(1.5)] {
            let mut v = item();
            v["issue"] = bad.clone();
            assert!(!check(&[v]).is_empty(), "issue={bad} 는 거부돼야 한다");
        }
        for good in [json!(485), Value::Null] {
            let mut v = item();
            v["issue"] = good.clone();
            assert!(check(&[v]).is_empty(), "issue={good} 는 통과해야 한다");
        }
        let mut v = item();
        v["regression"] = json!("12");
        assert!(!check(&[v]).is_empty());
        let mut v = item();
        v["places"][0]["law_id"] = json!(" 001234 ");
        assert!(!check(&[v]).is_empty(), "공백 든 law_id 거부");
    }
}

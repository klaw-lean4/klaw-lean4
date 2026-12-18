//! 국가법령정보센터 법령정보 지식베이스 용어·동의어 표 로더 (#368).
//!
//! 런타임 HTTP 요청을 전혀 수행하지 않고, 오프라인 `klaw-kb` 게이트를 통과한
//! 정적 JSON 표(`data/kb_term_rules.json` 또는 `KLAW_KB_TERMS` 경로)만 읽는다.
//! 이미 파싱에 성공한 문장은 이 표를 거치지 않으며, `knorm` 재시도 후에도 실패한
//! 문장/호·목에만 2차 재시도로 적용한다.
use crate::py::{self, re};
use fancy_regex::Regex;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::{LazyLock, OnceLock};

/// 기본 내장 지식베이스 용어·동의어 규칙 표.
pub const KB_TERM_RULES_JSON: &str = include_str!("../data/kb_term_rules.json");

fn is_han(c: char) -> bool {
    ('가'..='힣').contains(&c)
}

/// 한글·한자·라틴 문자·숫자·밑줄을 한 토큰의 일부로 본다 (#885).
/// `21차`·`XAIY`·`임대A`·`임대1`·`第1차`·`임대甲` 안의 동의어는 치환하지 않고, 문장부호·공백은 경계로 본다.
fn is_word_char(c: char) -> bool {
    is_han(c)
        || c.is_ascii_alphanumeric()
        || c == '_'
        || ('\u{4E00}'..='\u{9FFF}').contains(&c)
        || ('\u{3400}'..='\u{4DBF}').contains(&c)
        || ('\u{F900}'..='\u{FAFF}').contains(&c)
}

/// 동의어 뒤에 붙어도 되는 조사의 닫힌 목록.
///
/// 꼬리 전체가 이 목록(한글로 끝나는 `find`는 아래 활용 어미 목록 포함)의 한 항목과 같고
/// 그 뒤가 토큰 경계(공백·문장부호·끝)일 때만 치환한다.
/// `전대임대인`·`임대인`·`임대료`·`지급한도` 처럼 더 큰 단어의 일부로 보이는 꼬리는
/// 목록에 없어 앞뒤 경계에 막힌다.
const KB_PARTICLE_SUFFIXES: &[&str] = &[
    // 조사
    "은", "는", "이", "가", "을", "를", "의", "에", "에게", "에게서", "에게는", "에게도",
    "에서", "에서도", "에서는", "에서만", "에도", "에는", "에만", "으로", "로", "으로서",
    "로서", "으로써", "로써", "으로는", "로는", "으로도", "로도", "으로부터", "로부터",
    "으로부터는", "로부터는", "으로부터도", "로부터도", "과", "와", "도", "만", "부터",
    "부터는", "부터도", "까지", "까지는", "까지도", "까지만", "보다", "보다는", "보다도",
    "처럼", "같이", "마다", "대로", "조차", "마저", "밖에", "이나", "나", "이란", "란",
    "이라는", "라는", "이며", "이고", "이다", "입니다", "이지만", "이면", "이므로", "이든",
    "이든지", "든지", "든가", "이라도", "라도", "이나마", "이라고", "라고", "까지의", "부터의",
    "에서의", "으로의", "로의", "과의", "와의", "에까지", "에서부터",
    // 합성 꼬리: 조사+조사·어미+조사·축약 과거/명사형 형태 (#885)
    "에게만", "에게까지", "에서까지", "으로만", "로만", "으로까지", "로까지", "만은", "만도",
    "만으로", "만으로는", "만으로도", "과도", "와도", "과는", "와는", "으로부터의", "로부터의",
    "에의", "조차도", "마저도", "께서", "께서는", "께서도", "께만", "께", "한테", "한테서",
    "한테는", "한테도", "한테만", "뿐", "뿐이다", "뿐입니다", "뿐이고", "뿐이며", "뿐만",
    "더라도", "이더라도",
];

/// 동의어 뒤에 붙어도 되는 활용 어미의 닫힌 목록. 비한글로 끝나는 `find` 뒤에는
/// 붙이지 않는다(`1할`·`AI한` 치환 방지, #893).
const KB_ENDING_SUFFIXES: &[&str] = &[
    "하였다", "했다", "했습니다", "하였음", "하였음을", "했음", "했음을", "함을",
    "하기에는", "하기에도", "하기로만", "하기까지는", "해야만", "하여야만", "하고도", "하고는",
    "하면서도", "하면서는", "됐다", "됐습니다", "되었음", "되었음을", "됐음", "됐음을", "됨을",
    "되기에는", "되기에도", "되어야만", "돼야만", "되고도", "되고는", "되면서", "되면서도",
    "받았음", "받았음을", "받기에는", "받기에도", "받아야만", "받고도", "받고는", "받고서",
    "받으면서", "받으면서도",
    // 활용 어미: 하다
    "하", "한", "할", "함", "합", "해", "해서", "해서는", "해야", "해도", "해요", "하여",
    "하여서", "하여야", "하여도", "하고", "하고서", "하지", "하지는", "하면", "하며", "하므로",
    "하되", "하나", "하거나", "하게",
    "하기", "하기에", "하기로", "하도록", "하겠", "하던", "한다", "하는", "한다는", "한다면",
    "한다고", "하라는", "하면서", "하든지", "하든가", "하였", "하였고", "하였으나", "하였으며",
    "하였지만", "하였습니다", "하였는바", "합니다", "합니까", "합시다", "하는바", "하건대",
    "하지요", "하죠", "해선", "함으로", "함으로써", "함에",
    // 활용 어미: 되다
    "되", "된", "될", "됨", "돼", "되어", "되고", "되지", "되면", "되며", "되므로", "되도록",
    "되거나", "된다", "되는", "된다는", "된다면", "되었다", "되었고", "되었으나", "되었으며",
    "되었지만", "되었습니다", "됩니다", "됩니까", "되기", "되게", "되던", "돼야", "돼서", "돼도",
    "되는바",
    // 활용 어미: 받다
    "받", "받은", "받을", "받는", "받고", "받지", "받으면", "받으며", "받아", "받아야",
    "받아서", "받도록", "받거나", "받았", "받았다", "받았고", "받았으며", "받았으나", "받았지만",
    "받았습니다", "받습니다", "받기", "받게", "받던", "받는다",
    // 활용 어미: 있다/없다/않다/같다
    "있", "있는", "있다", "있을", "있고", "있지", "있으면", "있으며", "있도록", "있거나",
    "있었다", "있었고", "있었으며", "있었으나", "있었지만", "있었습니다", "있습니다", "있기",
    "있게", "있던", "있다는", "있다면", "있음", "있음을", "있는바", "있어", "있어야", "있어서",
    "있으므로", "없", "없는", "없다", "없을", "없고", "없지", "없으면", "없으며", "없도록",
    "없거나", "없었다", "없었고", "없었으며", "없었으나", "없었지만", "없었습니다", "없습니다",
    "없기", "없게", "없던", "없다는", "없다면", "없음", "없음을", "없는바", "없어", "없어야",
    "없어서", "없으므로", "없이", "않", "않는", "않는다", "않고", "않고서", "않지", "않으면",
    "않으며", "않도록", "않거나", "않아", "않았다", "않았고", "않았으며", "않았으나", "않았지만",
    "않았습니다", "않습니다", "않기", "않게", "않음", "않아서", "않아야", "않는다는", "않는다면",
    "않으므로", "않는바", "같", "같은", "같고", "같지", "같으면", "같으며", "같아", "같아야",
    "같다는", "같다", "같습니다", "같기", "같게", "같도록", "같거나", "같으므로", "같은바",
    // 흔한 연결·종결 어미
    "는다", "는가", "는지", "는바", "는데", "으니", "니까", "니", "면", "며", "고", "지",
    "게", "게끔", "도록", "거나", "든지", "든가", "지만", "으나", "으므로", "므로", "면서",
    "으면", "어야", "아야", "여야", "야", "어", "아", "여", "어서", "아서", "여서", "어도",
    "아도", "여도", "었", "았", "였", "겠", "던", "다", "요", "죠", "냐", "라", "려면", "려고",
    "으려면", "으려고", "으러", "으려", "려",
];

/// 동의어 뒤에 붙는 조사·어미 허용 꼬리(뒤보기).
/// 합성 꼬리(`하고도`, `에게만`, `하였다`)는 목록에 직접 닫아 두고, 꼬리 전체가 한 항목과
/// 같고 그 뒤가 토큰 경계일 때만 치환한다. 경계 문자는 한글만이 아니라 라틴 문자·숫자·밑줄도
/// 보호한다 (#885).
fn suffix_lookahead(alts: &[&str]) -> String {
    let mut alts: Vec<&str> = alts.to_vec();
    alts.sort_by(|a, b| b.chars().count().cmp(&a.chars().count()).then_with(|| a.cmp(b)));
    let alt = alts
        .iter()
        .map(|s| fancy_regex::escape(s))
        .collect::<Vec<_>>()
        .join("|");
    format!(
        r"(?=$|[^가-힣A-Za-z0-9_\u{{4E00}}-\u{{9FFF}}\u{{3400}}-\u{{4DBF}}\u{{F900}}-\u{{FAFF}}]|(?:{alt})(?![가-힣A-Za-z0-9_\u{{4E00}}-\u{{9FFF}}\u{{3400}}-\u{{4DBF}}\u{{F900}}-\u{{FAFF}}]))"
    )
}

static SUFFIX_LOOKAHEAD: LazyLock<String> = LazyLock::new(|| {
    let all: Vec<&str> = KB_PARTICLE_SUFFIXES
        .iter()
        .chain(KB_ENDING_SUFFIXES.iter())
        .copied()
        .collect();
    suffix_lookahead(&all)
});

/// 비한글로 끝나는 `find` 뒤에는 조사만 허용한다 (#893).
static PARTICLE_LOOKAHEAD: LazyLock<String> =
    LazyLock::new(|| suffix_lookahead(KB_PARTICLE_SUFFIXES));

/// 지식베이스 용어 명사 보강 및 동의어 치환 표.
#[derive(Default)]
pub struct TermTable {
    /// 법령용어 조회(`lstrmAI`) 기반 명사(`N`) 후보 집합.
    pub nouns: HashSet<String>,
    /// 일상용어→법령용어 동의어(`140301`) 치환 맵 (`find -> to`).
    to: HashMap<String, String>,
    /// 치환 출처 라벨 (`find -> "S:<find>-><to>"` 등 결정적 기록용).
    meta: HashMap<String, String>,
    /// 긴 패턴 우선 + 한글 경계 보호 정규식.
    rx: Option<Regex>,
}

impl TermTable {
    /// 빈 표를 만든다.
    pub fn empty() -> Self {
        Self::default()
    }

    /// 명사 또는 치환 규칙이 하나도 없는지 반환한다.
    pub fn is_empty(&self) -> bool {
        self.nouns.is_empty() && self.to.is_empty()
    }

    /// JSON 문자열에서 `TermTable`을 생성한다.
    pub fn from_json(raw: &str) -> Result<Self, String> {
        let raw = raw.strip_prefix('\u{feff}').unwrap_or(raw);
        let v: serde_json::Value =
            serde_json::from_str(raw).map_err(|e| format!("kb_term_rules.json 파싱 실패: {e}"))?;
        let mut nouns = Vec::new();
        if let Some(arr) = v.get("nouns").and_then(|x| x.as_array()) {
            for item in arr {
                if let Some(n) = item.get("noun").and_then(|x| x.as_str()) {
                    if is_valid_noun(n) {
                        nouns.push(n.to_string());
                    }
                }
            }
        }
        let mut subs = Vec::new();
        if let Some(arr) = v.get("substitutions").and_then(|x| x.as_array()) {
            for item in arr {
                if let (Some(f), Some(t)) = (
                    item.get("find").and_then(|x| x.as_str()),
                    item.get("to").and_then(|x| x.as_str()),
                ) {
                    if is_valid_sub(f, t) {
                        subs.push((f.to_string(), t.to_string()));
                    }
                }
            }
        }
        Ok(Self::from_entries(nouns, subs))
    }

    /// 인메모리 엔트리 목록에서 `TermTable`을 생성한다(단위 테스트 및 `klaw-kb` 게이트용).
    pub fn from_entries(nouns: Vec<String>, subs: Vec<(String, String)>) -> Self {
        let noun_set: HashSet<String> = nouns.into_iter().filter(|n| is_valid_noun(n)).collect();
        let mut to = HashMap::new();
        let mut meta = HashMap::new();
        for (f, t) in subs {
            if !is_valid_sub(&f, &t) {
                continue;
            }
            meta.insert(f.clone(), format!("S:{f}->{t}"));
            to.insert(f, t);
        }
        let mut keys: Vec<String> = to.keys().cloned().collect();
        // 긴 패턴 우선, 길이가 같으면 사전순(결정적 컴파일)
        keys.sort_by(|a, b| b.chars().count().cmp(&a.chars().count()).then_with(|| a.cmp(b)));
        let rx = if keys.is_empty() {
            None
        } else {
            let pats: Vec<String> = keys
                .iter()
                .map(|f| {
                    let prefix = if f.chars().next().is_some_and(is_word_char) {
                        r"(?<![가-힣A-Za-z0-9_\u{4E00}-\u{9FFF}\u{3400}-\u{4DBF}\u{F900}-\u{FAFF}])"
                    } else {
                        ""
                    };
                    let suffix = match f.chars().last() {
                        Some(c) if is_han(c) => SUFFIX_LOOKAHEAD.as_str(),
                        Some(c) if is_word_char(c) => PARTICLE_LOOKAHEAD.as_str(),
                        _ => "",
                    };
                    format!("{prefix}{}{suffix}", fancy_regex::escape(f))
                })
                .collect();
            Some(re(&pats.join("|")))
        };
        Self {
            nouns: noun_set,
            to,
            meta,
            rx,
        }
    }

    /// 동의어 치환을 적용하고 `(바꾼 글, 적용된 라벨 목록)`을 돌려준다.
    /// 적용된 라벨 목록은 `BTreeSet`으로 정렬되어 결정적이다.
    pub fn apply(&self, s: &str) -> (String, Vec<String>) {
        let Some(rx) = &self.rx else {
            return (s.to_string(), Vec::new());
        };
        let mut out = String::with_capacity(s.len());
        let mut last = 0usize;
        let mut used: BTreeSet<String> = BTreeSet::new();
        for m in rx.find_iter(s) {
            let m = m.expect("kterm 정규식 실행");
            out.push_str(&s[last..m.start()]);
            let matched = m.as_str();
            let label = self
                .meta
                .get(matched)
                .cloned()
                .unwrap_or_else(|| format!("S:{matched}"));
            used.insert(label);
            out.push_str(&self.to[matched]);
            last = m.end();
        }
        if used.is_empty() {
            return (s.to_string(), Vec::new());
        }
        out.push_str(&s[last..]);
        (py::join_ws(&out), used.into_iter().collect())
    }

    /// 문장에 포함된 `nouns` 후보 어절을 돌려준다.
    ///
    /// `analyze::lattice`가 조사 분리 전의 전체 어절(`w`) 단위로 `nouns.contains(w)`를 검사하므로,
    /// `knorm`과 동일하게 쉼표를 공백으로 바꾼 뒤 정확히 일치하는 어절만 수집한다.
    pub fn match_nouns(&self, s: &str) -> HashSet<String> {
        let mut hit = HashSet::new();
        if self.nouns.is_empty() {
            return hit;
        }
        let replaced = s.replace(',', " ");
        for w in py::split_ws(&replaced) {
            if self.nouns.contains(w) {
                hit.insert(w.to_string());
            }
        }
        hit
    }

    /// 출처 문장이 두 어절 이상이고, `ksem-front` 재시도 경로(`clean`·문장/절 분리·`knorm`)에서
    /// `match_nouns`가 후보 명사를 조사 없는 독립 어절로 실제 적중하는지 확인한다 (#835).
    pub fn source_hits_noun(text: &str, noun: &str) -> bool {
        if noun.is_empty() {
            return false;
        }
        let cleaned = crate::clean(text, false);
        if py::split_ws(&cleaned.replace(',', " ")).len() < 2 {
            return false;
        }
        let single = Self::from_entries(vec![noun.to_string()], Vec::new());
        let (t_item, _) = crate::knorm::TABLE.apply(&cleaned);
        if single.match_nouns(&t_item).contains(noun) {
            return true;
        }
        for sent in crate::lexer::sentences(&cleaned) {
            let mut s = sent.as_str();
            if let Some(m) = crate::lexer::PROVISO.find(s).expect("정규식 실행") {
                s = &s[m.end()..];
            }
            for cl in crate::lexer::clauses(s) {
                let (t_cl, _) = crate::knorm::TABLE.apply(&cl);
                if single.match_nouns(&t_cl).contains(noun) {
                    return true;
                }
            }
        }
        false
    }
}

/// 명사 규칙은 어절 단위 `match_nouns` 가 실제로 적중할 수 있는 형태만 남긴다 (#885).
/// 공백·쉼표를 품은 명사는 어절로 쪼개지므로 영원히 적중하지 않고 활성 규칙으로만 잡힌다.
fn is_valid_noun(n: &str) -> bool {
    !n.trim().is_empty()
        && !py::strip(n).is_empty()
        && !n
            .chars()
            .any(|c| c.is_whitespace() || py::is_space(c) || c == ',')
}

/// 치환 규칙은 빈/앞뒤 공백 포함 find·to 와 같은 말의 치환을 거르지 않으면 오작동한다 (#885).
fn is_valid_sub(f: &str, t: &str) -> bool {
    !f.is_empty()
        && !t.is_empty()
        && f == f.trim()
        && t == t.trim()
        && f == py::strip(f)
        && t == py::strip(t)
        && f != t
}

/// 기본 내장 `data/kb_term_rules.json`에 활성 규칙이 있는지 확인한다.
/// 배열이 비어 있지 않은지가 아니라 실제 표에 남은 유효 규칙이 있는지로 판단한다 (#885).
pub fn has_default_entries() -> bool {
    TermTable::from_json(KB_TERM_RULES_JSON)
        .map(|t| !t.is_empty())
        .unwrap_or(false)
}

/// 환경 변수 `KLAW_KB_TERMS` 를 해석한다.
///
/// `0|off|false` 는 표를 끄고(`EnvRules::Off`), 빈 값은 설정하지 않은 것으로 본다.
/// 파일 경로는 읽기·해석 실패를 숨기지 않고 같은 메시지로 실패한다 — 캐시 버전 해시
/// (`active_rules_bytes`)와 전역 표(`TABLE`)가 서로 다른 판단을 하지 않게 한다 (#638).
/// 비UTF-8 경로나 비UTF-8 JSON 은 손실 변환하지 않고 실패한다 (#885).
enum EnvRules {
    Unset,
    Off,
    Loaded(Vec<u8>, TermTable),
}

/// 끄는 값 철자는 대소문자를 가리지 않는다(#903: 대문자 표기가 경로로 취급됐다).
/// klaw-build `compute_cache_versions` 의 끄기 규칙과 같은 목록이다.
fn is_terms_off_token(trimmed: &str) -> bool {
    matches!(
        trimmed.to_ascii_lowercase().as_str(),
        "0" | "off" | "false" | "no" | "n" | "f" | "disabled" | "disable"
    )
}

fn env_rules() -> EnvRules {
    let Some(os) = std::env::var_os("KLAW_KB_TERMS") else {
        return EnvRules::Unset;
    };
    let val = os
        .into_string()
        .unwrap_or_else(|_| panic!("KLAW_KB_TERMS 값이 UTF-8 이 아닙니다"));
    let trimmed = val.trim();
    if is_terms_off_token(trimmed) {
        return EnvRules::Off;
    }
    if trimmed.is_empty() {
        return EnvRules::Unset;
    }
    let bytes = std::fs::read(trimmed)
        .unwrap_or_else(|e| panic!("KLAW_KB_TERMS 파일 읽기 실패 ({trimmed}): {e}"));
    let text = std::str::from_utf8(&bytes)
        .unwrap_or_else(|e| panic!("KLAW_KB_TERMS 파일이 UTF-8 이 아닙니다 ({trimmed}): {e}"));
    let table = TermTable::from_json(text)
        .unwrap_or_else(|e| panic!("KLAW_KB_TERMS JSON 오류 ({trimmed}): {e}"));
    EnvRules::Loaded(bytes, table)
}

/// 전역 표와 함께 한 번 읽은 원문 바이트. 표와 해시가 같은 스냅샷을 쓰게 한다 (#885).
static TABLE_BYTES: OnceLock<Option<Vec<u8>>> = OnceLock::new();

fn load_rules() -> (Option<Vec<u8>>, TermTable) {
    match env_rules() {
        EnvRules::Off => (None, TermTable::empty()),
        EnvRules::Loaded(bytes, t) => {
            if t.is_empty() {
                (None, t)
            } else {
                (Some(bytes), t)
            }
        }
        EnvRules::Unset => {
            let t = TermTable::from_json(KB_TERM_RULES_JSON)
                .unwrap_or_else(|e| panic!("기본 kb_term_rules.json 로드 실패: {e}"));
            if t.is_empty() {
                (None, t)
            } else {
                (Some(KB_TERM_RULES_JSON.as_bytes().to_vec()), t)
            }
        }
    }
}

/// 현재 활성화된 지식베이스 규칙 표의 원문 바이트를 돌려준다(캐시 버전 해시용).
/// 비어 있으면 `None`을 돌려주어 기존 Python↔Rust 캐시 동치를 유지한다.
/// `TABLE` 과 같은 단일 스냅샷에서 나오므로 중간에 파일이 바뀌거나 지워져도 갈리지 않는다.
pub fn active_rules_bytes() -> Option<Vec<u8>> {
    LazyLock::force(&TABLE);
    TABLE_BYTES.get().cloned().flatten()
}

/// 전역 지식베이스 용어·동의어 표.
/// `KLAW_KB_TERMS=0|off|false`로 끄거나, 파일 경로로 덮어쓸 수 있다.
/// 표와 해시 바이트는 처음 초기화할 때 한 번만 읽은 같은 스냅샷이다 (#885).
pub static TABLE: LazyLock<TermTable> = LazyLock::new(|| {
    let (bytes, table) = load_rules();
    let _ = TABLE_BYTES.set(bytes);
    table
});

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{analyze_item_with_table, analyze_text_with_table};

    fn dump_v(v: &py::V) -> String {
        let mut s = String::new();
        v.dumps(&mut s);
        s
    }

    fn dump_vs(vs: &[py::V]) -> String {
        let parts: Vec<String> = vs.iter().map(dump_v).collect();
        format!("[{}]", parts.join(","))
    }

    #[test]
    fn issue_903_terms_off_token_is_case_insensitive() {
        for t in ["0", "off", "OFF", "False", " FALSE ", "no", "disabled", "disable"] {
            assert!(is_terms_off_token(t.trim()), "{t:?}");
        }
        assert!(!is_terms_off_token("0x"));
        assert!(!is_terms_off_token("rules.json"));
        assert!(!is_terms_off_token(""));
    }

    #[test]
    fn default_table_has_no_adverbs_or_substring_sources() {
        // #835: 부사성 어절·독립 어절 미적중 출처·표준 용어/품사 변경 치환이
        // 기본 표에 다시 들어오지 않게 데이터 자체를 감사한다.
        let v: serde_json::Value = serde_json::from_str(KB_TERM_RULES_JSON).unwrap();
        let adverbs = [
            "각각", "계속", "다시", "매년", "매월", "매일", "모두", "미리", "즉시",
            "지체없이", "최대한", "서로",
        ];
        for item in v["nouns"].as_array().unwrap() {
            let noun = item["noun"].as_str().unwrap();
            assert!(!adverbs.contains(&noun), "부사성 명사 후보: {noun}");
            let text = item["src"]["text"].as_str().unwrap();
            assert!(
                TermTable::source_hits_noun(text, noun),
                "출처에서 match_nouns 가 독립 어절로 적중하지 않음: {noun} <- {text}"
            );
        }
        for item in v["substitutions"].as_array().unwrap() {
            let find = item["find"].as_str().unwrap();
            assert!(
                !["새로운", "징계", "지급"].contains(&find),
                "표준 용어·품사 변경 치환: {find}"
            );
        }
        // 부정 경계: 부분 문자열·조사 결합·단일 어절 출처는 거부해야 한다.
        assert!(!TermTable::source_hits_noun(
            "내용을 읽어준 후 공익신고자와 연명으로 서명 또는 날인하여 신고서로 접수한다",
            "서로"
        ));
        assert!(!TermTable::source_hits_noun(
            "적극행정 보호관은 지원 신청을 받은 즉시 대장에 이를 기록한다",
            "적극"
        ));
        assert!(!TermTable::source_hits_noun(
            "적격분할 또는 적격물적분할에 의하여 신설된 법인",
            "적격물적분할"
        ));
        assert!(!TermTable::source_hits_noun("토지분할", "토지분할"));
        assert!(!TermTable::source_hits_noun("1. 토지분할", "토지분할"));
    }

    #[test]
    fn empty_table_is_noop() {
        let t = TermTable::empty();
        assert!(t.is_empty());
        assert_eq!(t.apply("사업자는 신고하여야 한다."), ("사업자는 신고하여야 한다.".into(), vec![]));
        assert!(t.match_nouns("주식의 분할 또는 병합").is_empty());
    }

    #[test]
    fn hangul_boundary_protects_larger_words() {
        let t = TermTable::from_entries(vec![], vec![("임대".into(), "임차".into())]);
        // 독립 어절은 치환되지만 더 큰 한글 단어 내부 부분 문자열은 건드리지 않는다.
        let (out1, used1) = t.apply("임대 계약");
        assert_eq!(out1, "임차 계약");
        assert_eq!(used1, vec!["S:임대->임차"]);

        let (out2, used2) = t.apply("전대임대인");
        assert_eq!(out2, "전대임대인");
        assert!(used2.is_empty());
    }

    #[test]
    fn already_parsing_sentences_stay_byte_identical() {
        let active = TermTable::from_entries(
            vec!["분할".into(), "상호".into()],
            vec![("신고".into(), "통지".into()), ("사업자".into(), "영업자".into())],
        );
        let empty = TermTable::empty();
        for text in [
            "사업자는 신고하여야 한다.",
            "위원은 상호 협력하여야 한다.",
            "주식의 분할을 한다.",
        ] {
            let a = analyze_text_with_table(text, false, &empty);
            let b = analyze_text_with_table(text, false, &active);
            assert_eq!(dump_vs(&a), dump_vs(&b), "성공 문장 IR이 달라짐: {text}");
        }
    }

    #[test]
    fn failing_items_recover_with_noun_and_substitution() {
        let empty = TermTable::empty();
        let active = TermTable::from_entries(
            vec!["상호".into()],
            vec![("쪼개거나".into(), "상호".into())],
        );

        let item = "상호 또는 대표자의 변경";
        let (ok0, _) = analyze_item_with_table(item, &empty);
        assert!(!ok0, "기본 상태에서 실패해야 함: {item}");
        let (ok1, res1) = analyze_item_with_table(item, &active);
        assert!(ok1, "명사 보강 후 성공해야 함: {item}");
        let s = dump_v(&res1);
        assert!(s.contains("\"kb_term\""), "kb_term 출처 누락: {s}");

        // '쪼개거나'는 '-거나'로 끝나 CONVW로만 태깅되어 기본 상태에서 실패하지만,
        // 동의어 치환('쪼개거나' -> '상호') + 명사 보강('상호') 후 성공해야 한다.
        let syn_item = "회사의 쪼개거나 또는 변경";
        let (ok0, _) = analyze_item_with_table(syn_item, &empty);
        assert!(!ok0, "기본 상태에서 실패해야 함: {syn_item}");
        let (ok1, res1) = analyze_item_with_table(syn_item, &active);
        assert!(ok1, "동의어 치환+명사 보강 후 성공해야 함");
        let s = dump_v(&res1);
        assert!(s.contains("S:쪼개거나->상호"), "치환 출처 누락: {s}");
        assert!(s.contains("N:상호"), "명사 출처 누락: {s}");
    }

    #[test]
    fn repeated_runs_are_deterministic() {
        let active = TermTable::from_entries(
            vec!["분할".into(), "상호".into()],
            vec![("가".into(), "나".into()), ("다".into(), "라".into())],
        );
        let first = dump_v(&analyze_item_with_table("주식의 분할 또는 병합", &active).1);
        for _ in 0..5 {
            let cur = dump_v(&analyze_item_with_table("주식의 분할 또는 병합", &active).1);
            assert_eq!(first, cur);
        }
    }

    #[test]
    fn builtin_rules_match_attached_particles_and_endings() {
        let t = TermTable::from_json(KB_TERM_RULES_JSON).unwrap();
        // #835: 표준 법령 용어(`징계`·`지급`)와 관형형(`새로운`)은 내장 표에서 치환하지 않는다.
        for s in ["지급한다", "지급한 후의 퇴직금", "징계를 한다", "새로운 기준시가"] {
            let (out, used) = t.apply(s);
            assert_eq!(out, s, "표준 용어·관형형이 변형됨: {s}");
            assert!(used.is_empty(), "치환 규칙이 걸리면 안 됨: {s} -> {used:?}");
        }

        // 내장 명사·치환 모두가 자기 출처 문장에서 실제로 걸려야 한다.
        let v: serde_json::Value = serde_json::from_str(KB_TERM_RULES_JSON).unwrap();
        for item in v["nouns"].as_array().unwrap() {
            let n = item["noun"].as_str().unwrap();
            let src = item["src"]["text"].as_str().unwrap();
            assert!(
                TermTable::source_hits_noun(src, n),
                "출처 문장에서 match_nouns 가 걸리지 않음: {n} <- {src}"
            );
        }
        for item in v["substitutions"].as_array().unwrap() {
            let f = item["find"].as_str().unwrap();
            let to = item["to"].as_str().unwrap();
            let src = item["src"]["text"].as_str().unwrap();
            let (out, used) = t.apply(src);
            assert_ne!(out, src, "출처 문장에서 치환되지 않음: {f} -> {to}");
            assert!(out.contains(to), "치환 대상이 없음: {f} -> {to}, out={out}");
            assert_eq!(used, vec![format!("S:{f}->{to}")]);
        }
    }

    #[test]
    fn particle_and_ending_suffixes_are_allowed() {
        let t = TermTable::from_entries(
            vec![],
            vec![("지급".into(), "지불".into()), ("징계".into(), "징벌".into()), ("임대".into(), "임차".into())],
        );
        for (input, expected) in [
            ("지급한", "지불한"),
            ("지급하여", "지불하여"),
            ("지급하는", "지불하는"),
            ("지급한다", "지불한다"),
            ("지급할", "지불할"),
            ("지급되고", "지불되고"),
            ("지급받은", "지불받은"),
            ("지급해야", "지불해야"),
            ("징계는", "징벌는"),
            ("징계를", "징벌를"),
            ("징계의", "징벌의"),
            ("징계가", "징벌가"),
            ("임대하는", "임차하는"),
            ("임대 계약", "임차 계약"),
        ] {
            assert_eq!(t.apply(input).0, expected, "입력: {input}");
        }
    }

    #[test]
    fn larger_words_still_protect_the_term() {
        let t = TermTable::from_entries(
            vec![],
            vec![("지급".into(), "지불".into()), ("징계".into(), "징벌".into()), ("임대".into(), "임차".into())],
        );
        for input in [
            "전대임대인",
            "임대인",
            "임대료",
            "임대차",
            "지급기",
            "지급이자",
            "지급한도",
            "징계위원회",
        ] {
            let (out, used) = t.apply(input);
            assert_eq!(out, input, "보호해야 함: {input}");
            assert!(used.is_empty(), "치환되면 안 됨: {input}");
        }
    }

    #[test]
    fn compound_suffixes_are_allowed_and_token_boundaries_protect_mixed_words() {
        let t = TermTable::from_entries(vec![], vec![("지급".into(), "지불".into())]);
        for (input, expected) in [
            ("지급하였다", "지불하였다"),
            ("지급하기에는", "지불하기에는"),
            ("지급해야만", "지불해야만"),
            ("지급하고도", "지불하고도"),
            ("지급하면서도", "지불하면서도"),
            ("지급하였습니다", "지불하였습니다"),
            ("지급에게만", "지불에게만"),
            ("지급에서까지", "지불에서까지"),
            ("지급으로만", "지불으로만"),
            ("지급만은", "지불만은"),
            ("지급만으로", "지불만으로"),
            ("지급과도", "지불과도"),
            ("지급으로부터의", "지불으로부터의"),
            ("지급에의", "지불에의"),
            ("지급조차도", "지불조차도"),
            ("지급마저도", "지불마저도"),
            ("지급께서", "지불께서"),
            ("지급한테", "지불한테"),
            ("지급뿐이다", "지불뿐이다"),
            ("지급이더라도", "지불이더라도"),
            ("지급하여야만", "지불하여야만"),
            ("지급되어야만", "지불되어야만"),
            ("지급했다", "지불했다"),
            ("지급했습니다", "지불했습니다"),
            ("지급하였음", "지불하였음"),
            ("지급했음을", "지불했음을"),
            ("지급되었음", "지불되었음"),
            ("지급됐음을", "지불됐음을"),
            ("지급되고도", "지불되고도"),
            ("지급받고도", "지불받고도"),
            ("지급되면서도", "지불되면서도"),
            ("지급받으면서도", "지불받으면서도"),
            ("지급되기에는", "지불되기에는"),
            ("지급에게까지", "지불에게까지"),
        ] {
            let (out, used) = t.apply(input);
            assert_eq!(out, expected, "입력: {input}");
            assert_eq!(used, vec!["S:지급->지불".to_string()], "입력: {input}");
        }

        let t = TermTable::from_entries(
            vec![],
            vec![
                ("1차".into(), "일차".into()),
                ("AI".into(), "인공지능".into()),
                ("임대".into(), "임차".into()),
            ],
        );
        for input in ["21차", "XAIY", "AIY", "임대A", "A임대", "임대1", "1차A", "第1차", "임대甲"] {
            let (out, used) = t.apply(input);
            assert_eq!(out, input, "보호해야 함: {input}");
            assert!(used.is_empty(), "치환되면 안 됨: {input}");
        }
        assert_eq!(t.apply("1차").0, "일차");
        assert_eq!(t.apply("AI 기술").0, "인공지능 기술");
        assert_eq!(t.apply("임대 계약").0, "임차 계약");

        // 비한글로 끝나는 find 뒤에는 조사만 허용하고 활용 어미는 막는다 (#893).
        let t = TermTable::from_entries(
            vec![],
            vec![("1".into(), "일".into()), ("AI".into(), "인공지능".into())],
        );
        for input in ["1할", "1한", "AI한", "AI할"] {
            let (out, used) = t.apply(input);
            assert_eq!(out, input, "활용 어미 뒤 치환되면 안 됨: {input}");
            assert!(used.is_empty(), "활용 어미 뒤 치환되면 안 됨: {input}");
        }
        assert_eq!(t.apply("1을").0, "일을");
        assert_eq!(t.apply("AI를").0, "인공지능를");
        assert_eq!(t.apply("AI이면").0, "인공지능이면");
    }

    #[test]
    fn invalid_entries_are_filtered_and_empty_tables_stay_empty() {
        let t = TermTable::from_json(
            r#"{
              "nouns": [{"noun":""},{"noun":" "},{"noun":"토지 분할"},{"noun":"분할,병합"},{"noun":" 분할"},{}],
              "substitutions": [
                {"find":" ","to":"X"},{"find":"분할","to":"   "},{"find":"같다","to":"같다"},
                {"find":" 신고","to":"통지"},{"find":"신고","to":"통지 "},{}
              ]
            }"#,
        )
        .unwrap();
        assert!(t.is_empty(), "유효하지 않은 항목만 있는 표가 비어 있지 않음");
        assert!(t.match_nouns("토지 분할,병합").is_empty());
        let s = "분할 토지 분할";
        assert_eq!(t.apply(s), (s.to_string(), vec![]));

        let t2 = TermTable::from_entries(
            vec!["토지 분할".into(), "세미나".into()],
            vec![(" ".into(), "X".into()), ("세미나".into(), "세미나".into())],
        );
        assert!(t2.apply("회의 세미나").1.is_empty(), "find == to 가 적용됨");
        assert!(t2.match_nouns("토지 분할 세미나") == ["세미나".to_string()].into_iter().collect());
        assert!(has_default_entries(), "기본 표의 유효 규칙이 있는데 비어 있다고 판정");
    }
}

//! 국가법령정보센터 법령정보 지식베이스 용어·동의어 표 로더 (#368).
//!
//! 런타임 HTTP 요청을 전혀 수행하지 않고, 오프라인 `klaw-kb` 게이트를 통과한
//! 정적 JSON 표(`data/kb_term_rules.json` 또는 `KLAW_KB_TERMS` 경로)만 읽는다.
//! 이미 파싱에 성공한 문장은 이 표를 거치지 않으며, `knorm` 재시도 후에도 실패한
//! 문장/호·목에만 2차 재시도로 적용한다.
use crate::py::{self, re};
use fancy_regex::Regex;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::LazyLock;

/// 기본 내장 지식베이스 용어·동의어 규칙 표.
pub const KB_TERM_RULES_JSON: &str = include_str!("../data/kb_term_rules.json");

fn is_han(c: char) -> bool {
    ('가'..='힣').contains(&c)
}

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
        let v: serde_json::Value =
            serde_json::from_str(raw).map_err(|e| format!("kb_term_rules.json 파싱 실패: {e}"))?;
        let mut nouns = Vec::new();
        if let Some(arr) = v.get("nouns").and_then(|x| x.as_array()) {
            for item in arr {
                if let Some(n) = item.get("noun").and_then(|x| x.as_str()) {
                    if !n.is_empty() {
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
                    if !f.is_empty() && !t.is_empty() && f != t {
                        subs.push((f.to_string(), t.to_string()));
                    }
                }
            }
        }
        Ok(Self::from_entries(nouns, subs))
    }

    /// 인메모리 엔트리 목록에서 `TermTable`을 생성한다(단위 테스트 및 `klaw-kb` 게이트용).
    pub fn from_entries(nouns: Vec<String>, subs: Vec<(String, String)>) -> Self {
        let noun_set: HashSet<String> = nouns.into_iter().filter(|n| !n.is_empty()).collect();
        let mut to = HashMap::new();
        let mut meta = HashMap::new();
        for (f, t) in subs {
            if f.is_empty() || t.is_empty() || f == t {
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
                    let prefix = if f.chars().next().is_some_and(is_han) {
                        "(?<![가-힣])"
                    } else {
                        ""
                    };
                    let suffix = if f.chars().last().is_some_and(is_han) {
                        "(?![가-힣])"
                    } else {
                        ""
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
}

/// 기본 내장 `data/kb_term_rules.json`에 활성 규칙이 있는지 확인한다.
pub fn has_default_entries() -> bool {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(KB_TERM_RULES_JSON) else {
        return false;
    };
    let n = v
        .get("nouns")
        .and_then(|x| x.as_array())
        .is_some_and(|a| !a.is_empty());
    let s = v
        .get("substitutions")
        .and_then(|x| x.as_array())
        .is_some_and(|a| !a.is_empty());
    n || s
}

/// 현재 활성화된 지식베이스 규칙 표의 원문 바이트를 돌려준다(캐시 버전 해시용).
/// 비어 있으면 `None`을 돌려주어 기존 Python↔Rust 캐시 동치를 유지한다.
pub fn active_rules_bytes() -> Option<Vec<u8>> {
    if let Ok(val) = std::env::var("KLAW_KB_TERMS") {
        let trimmed = val.trim();
        if matches!(trimmed, "0" | "off" | "false") {
            return None;
        }
        if !trimmed.is_empty() {
            if let Ok(bytes) = std::fs::read(trimmed) {
                if let Ok(t) = TermTable::from_json(&String::from_utf8_lossy(&bytes)) {
                    if !t.is_empty() {
                        return Some(bytes);
                    }
                }
            }
            return None;
        }
    }
    if has_default_entries() {
        Some(KB_TERM_RULES_JSON.as_bytes().to_vec())
    } else {
        None
    }
}

/// 전역 지식베이스 용어·동의어 표.
/// `KLAW_KB_TERMS=0|off|false`로 끄거나, 파일 경로로 덮어쓸 수 있다.
pub static TABLE: LazyLock<TermTable> = LazyLock::new(|| {
    if let Ok(val) = std::env::var("KLAW_KB_TERMS") {
        let trimmed = val.trim();
        if matches!(trimmed, "0" | "off" | "false") {
            return TermTable::empty();
        }
        if !trimmed.is_empty() {
            let raw = std::fs::read_to_string(trimmed)
                .unwrap_or_else(|e| panic!("KLAW_KB_TERMS 파일 읽기 실패 ({trimmed}): {e}"));
            return TermTable::from_json(&raw)
                .unwrap_or_else(|e| panic!("KLAW_KB_TERMS JSON 오류 ({trimmed}): {e}"));
        }
    }
    TermTable::from_json(KB_TERM_RULES_JSON).expect("기본 kb_term_rules.json 로드 실패")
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
            vec!["분할".into(), "상호".into()],
            vec![("쪼개거나".into(), "분할".into())],
        );

        for item in ["주식의 분할 또는 병합", "상호 또는 대표자의 변경"] {
            let (ok0, _) = analyze_item_with_table(item, &empty);
            assert!(!ok0, "기본 상태에서 실패해야 함: {item}");
            let (ok1, res1) = analyze_item_with_table(item, &active);
            assert!(ok1, "명사 보강 후 성공해야 함: {item}");
            let s = dump_v(&res1);
            assert!(s.contains("\"kb_term\""), "kb_term 출처 누락: {s}");
        }

        // '쪼개거나'는 '-거나'로 끝나 CONVW로만 태깅되어 기본 상태에서 실패하지만,
        // 동의어 치환('쪼개거나' -> '분할') + 명사 보강('분할') 후 성공해야 한다.
        let syn_item = "주식의 쪼개거나 또는 병합";
        let (ok0, _) = analyze_item_with_table(syn_item, &empty);
        assert!(!ok0, "기본 상태에서 실패해야 함: {syn_item}");
        let (ok1, res1) = analyze_item_with_table(syn_item, &active);
        assert!(ok1, "동의어 치환+명사 보강 후 성공해야 함");
        let s = dump_v(&res1);
        assert!(s.contains("S:쪼개거나->분할"), "치환 출처 누락: {s}");
        assert!(s.contains("N:분할"), "명사 출처 누락: {s}");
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
}

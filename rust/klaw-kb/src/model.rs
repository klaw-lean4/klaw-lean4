//! 국가법령정보센터 법령정보 지식베이스 모델 정의 (#368).
//!
//! 모든 출력 구조체는 `BTreeMap`/`BTreeSet` 기반 결정적 직렬화를 따른다.
use serde::{Deserialize, Serialize};

/// 용어 관계 코드: 동의어 (유일하게 자동 치환 후보로 허용).
pub const REL_SYNONYM: &str = "140301";
/// 용어 관계 코드: 반의어 (자동 치환 금지).
pub const REL_ANTONYM: &str = "140302";
/// 용어 관계 코드: 상위어 (자동 치환 금지).
pub const REL_HYPERNYM: &str = "140303";
/// 용어 관계 코드: 하위어 (자동 치환 금지).
pub const REL_HYPONYM: &str = "140304";
/// 용어 관계 코드: 연관어 (자동 치환 금지).
pub const REL_RELATED: &str = "140305";

/// 법령용어 조회(`target=lstrmAI`) 결과 레코드.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct LegalTerm {
    pub term_id: String,
    pub name: String,
    #[serde(default)]
    pub homonym: bool,
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub term_rel_link: String,
    #[serde(default)]
    pub article_rel_link: String,
}

/// 일상용어 조회(`target=dlytrm`) 결과 레코드.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct DailyTerm {
    pub name: String,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub term_rel_link: String,
}

/// 일상용어↔법령용어 연계 조회(`target=dlytrmRlt`, `target=lstrmRlt`) 결과 레코드.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct TermRelation {
    /// 조회 출처 API 타깃 (`dlytrmRlt` 또는 `lstrmRlt`).
    pub source: String,
    /// 일상용어명 (치환 원문 후보 `find`).
    pub daily_term: String,
    /// 법령용어명 (치환 대상 후보 `to`).
    pub legal_term: String,
    /// 연계용어 ID.
    #[serde(default)]
    pub rel_id: String,
    /// 용어관계코드 (`140301`=동의어, `140302`=반의어, `140303`=상위어, `140304`=하위어, `140305`=연관어).
    #[serde(default)]
    pub rel_cd: String,
    /// 용어관계명.
    #[serde(default)]
    pub rel_name: String,
    /// 동음이의어 여부/비고.
    #[serde(default)]
    pub homonym: bool,
    #[serde(default)]
    pub note: String,
}

/// 법령용어↔조문 연계 조회(`target=lstrmRltJo`, `target=joRltLstrm`) 결과 레코드.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ArticleRelation {
    pub source: String,
    pub term: String,
    #[serde(default)]
    pub law_name: String,
    #[serde(default)]
    pub law_id: String,
    #[serde(default)]
    pub article_no: String,
    #[serde(default)]
    pub content: String,
}

/// 실패 문장 집계 레코드 (`OUT/sem/*.jsonl` 추출).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FailureRecord {
    pub text: String,
    pub count: u64,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub at: String,
    #[serde(default)]
    pub tail: String,
    #[serde(default)]
    pub law: String,
    #[serde(default)]
    pub art: i64,
    #[serde(default)]
    pub unit: String,
}

/// 규칙 출처 메타데이터.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleSource {
    pub law: String,
    pub art: i64,
    pub text: String,
}

/// 게이트를 통과한 법령용어 명사 보강 규칙.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NounRule {
    pub noun: String,
    pub term_id: String,
    pub source: String,
    pub src: RuleSource,
}

/// 게이트를 통과한 일상용어→법령용어 동의어 치환 규칙.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubRule {
    pub find: String,
    pub to: String,
    pub term_id: String,
    pub rel_cd: String,
    pub source: String,
    pub src: RuleSource,
}

/// `rust/ksem-front/data/kb_term_rules.json` 스키마.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleTable {
    pub version: u32,
    pub nouns: Vec<NounRule>,
    pub substitutions: Vec<SubRule>,
}

impl Default for RuleTable {
    fn default() -> Self {
        Self {
            version: 1,
            nouns: Vec::new(),
            substitutions: Vec::new(),
        }
    }
}

/// 게이트 판정 기록 (`verdict.jsonl`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GateVerdict {
    pub rule: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    pub ok: bool,
    pub why: Option<String>,
    pub gain: u64,
    pub examples: Vec<String>,
}

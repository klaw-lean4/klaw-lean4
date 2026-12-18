//! 이슈 #885 재현 테스트: 게이트 활용형·조사·품사 검사, 표준 용어 출처, 조문 인용 단위.
use klaw_kb::gate::{run_gate, validate_noun, validate_sub};
use klaw_kb::model::{FailureRecord, TermRelation, REL_SYNONYM};

fn rel(daily: &str, legal: &str) -> TermRelation {
    TermRelation {
        source: "dlytrmRlt".into(),
        daily_term: daily.into(),
        legal_term: legal.into(),
        rel_id: format!("{daily}->{legal}"),
        rel_cd: REL_SYNONYM.into(),
        rel_name: "동의어".into(),
        homonym: false,
        note: String::new(),
    }
}

fn fail(text: &str) -> FailureRecord {
    FailureRecord {
        text: text.into(),
        count: 5,
        reason: "itemGrammar".into(),
        at: text.split_whitespace().next().unwrap_or("").into(),
        tail: String::new(),
        law: "000001".into(),
        art: 1000,
        unit: "item".into(),
    }
}

#[test]
fn noun_candidates_reject_conjugations_josa_conditions_and_adverbs() {
    for w in [
        "신고한다",
        "신고하고",
        "신고하며",
        "신고해야",
        "금지한다",
        "신고서를",
        "신고서는",
        "신고서가",
        "신고서의",
        "신고서로",
        "신고서도",
        "아니면",
        "없으면",
        "하지만",
        "따라서",
        "조속히",
        "곧바로",
        "신고하는",
        "신고하여",
        "신고하면",
    ] {
        assert!(validate_noun(w, false).is_some(), "거부되어야 함: {w}");
    }
    // 명사로 굳은 어절은 부수 검사에서 오탐하지 않는다.
    for w in [
        "월할",
        "일할",
        "지체",
        "상호",
        "역할",
        "적극",
        "세미나",
        "어린이",
        "금융제도",
        "활주로",
        "도로",
    ] {
        assert_eq!(validate_noun(w, false), None, "허용되어야 함: {w}");
    }
}

#[test]
fn substitution_rejects_pos_mismatch_josa_negation_and_article_units() {
    // 품사 어긋남: 종결형 활용, 부사, 조사 결합
    for (f, t) in [
        ("신고한다", "통지"),
        ("신고", "통지한다"),
        ("조속히", "신속"),
        ("신고서를", "통지서"),
        ("신고서", "통지서를"),
    ] {
        assert!(
            validate_sub(f, t, REL_SYNONYM, false, 1).is_some(),
            "거부되어야 함: {f} -> {t}"
        );
    }
    // 부정·의무 활용형
    for (f, t) in [
        ("금지한다", "분할"),
        ("못하고", "분할"),
        ("못하며", "분할"),
        ("안된다", "분할"),
        ("신고", "하여야함"),
        ("신고", "의무이다"),
    ] {
        assert!(
            validate_sub(f, t, REL_SYNONYM, false, 1).is_some(),
            "거부되어야 함: {f} -> {t}"
        );
    }
    // 조문 인용: 관 단위와 조 뒤 항·문
    for f in ["제일관", "제일조항", "제일조문", "제일조", "제일조의"] {
        assert!(
            validate_sub(f, "규정", REL_SYNONYM, false, 1).is_some(),
            "조문 인용으로 거부되어야 함: {f}"
        );
    }
    // 명사 `불가분`·`불가결` 은 `불가` 부분 문자열로 막지 않는다.
    for f in ["불가분", "불가결"] {
        assert_eq!(
            validate_sub(f, "분할", REL_SYNONYM, false, 1),
            None,
            "명사를 부정 표지로 오판함: {f}"
        );
    }
}

#[test]
fn adnominal_check_covers_multiple_words_irregular_forms_and_both_directions() {
    for (f, t) in [
        ("새로운 기준", "신규 기준"),
        ("자연스러운 방법", "자연 방법"),
        ("어떤", "특정 기준"),
        ("즐거운", "기쁨"),
        ("차가운", "냉각"),
        ("가벼운", "경량"),
        ("무거운", "중량"),
        ("쉬운", "용이"),
        ("어려운", "곤란"),
    ] {
        assert!(
            validate_sub(f, t, REL_SYNONYM, false, 1).is_some(),
            "관형형→명사 치환은 거부되어야 함: {f} -> {t}"
        );
    }
    // 관형형→관형형과 명사 `…다운` 은 허용한다.
    for (f, t) in [
        ("자연스러운", "새로운"),
        ("사람다운", "인간다운"),
        ("업다운", "급락"),
        ("슬로다운", "완만"),
        ("카운트다운", "초읽기"),
        ("셧다운", "가동중단"),
    ] {
        assert_eq!(
            validate_sub(f, t, REL_SYNONYM, false, 1),
            None,
            "허용되어야 함: {f} -> {t}"
        );
    }
}

#[test]
fn relation_legal_terms_count_as_standard_terms_and_self_mapping_is_ambiguous() {
    // lstrmAI 목록이 비어 있어도 관계의 법령용어(`지체`)는 표준 용어라 역치환을 막는다.
    let relations = vec![rel("갑", "지체"), rel("지체", "분할")];
    let failures = vec![fail("지체 또는 대표자의 변경")];
    let (table, verdicts) = run_gate(&[], &relations, &failures, 1);
    assert!(table.substitutions.is_empty(), "역치환이 채택됨: {table:?}");
    let v = verdicts
        .iter()
        .find(|v| v.rule == "S:지체->분할")
        .expect("치환 판정 누락");
    assert!(!v.ok);
    assert_eq!(v.why.as_deref(), Some("표준 법령 용어 치환"), "{v:?}");

    // `지체 -> 지체` 같은 자기 매핑이 함께 있으면 1:N 모호성으로도 드러난다.
    let relations2 = vec![rel("갑", "지체"), rel("지체", "분할"), rel("지체", "지체")];
    let (table2, verdicts2) = run_gate(&[], &relations2, &failures, 1);
    assert!(
        table2.substitutions.is_empty(),
        "모호한 치환이 채택됨: {table2:?}"
    );
    let v2 = verdicts2
        .iter()
        .find(|v| v.rule == "S:지체->분할")
        .expect("치환 판정 누락");
    assert!(!v2.ok);
    assert_eq!(v2.why.as_deref(), Some("1:N 모호한 복수 매핑"), "{v2:?}");
}

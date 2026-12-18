//! 이슈 #835 재현 테스트: 부사 폐쇄류, 표준 용어·관형형 치환 거부, 명사 출처 독립 어절 정합.
use klaw_kb::gate::{run_gate, validate_noun, validate_sub};
use klaw_kb::model::{FailureRecord, LegalTerm, TermRelation, REL_SYNONYM};

#[test]
fn adverbial_eojeols_are_not_noun_candidates() {
    for w in [
        "각각",
        "계속",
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
        "반드시",
        "이미",
        "함께",
        "수시로",
    ] {
        assert!(validate_noun(w, false).is_some(), "{w}");
    }
    // 명사·부사 양쪽으로 쓰이는 항목은 의도적으로 남긴다.
    for w in ["월할", "일할", "지체", "상호", "역할", "적극"] {
        assert_eq!(validate_noun(w, false), None, "{w}");
    }
}

#[test]
fn standard_term_and_adnominal_substitutions_are_rejected() {
    assert!(validate_sub("징계", "징벌", REL_SYNONYM, false, 1).is_some());
    assert!(validate_sub("지급", "지불", REL_SYNONYM, false, 1).is_some());
    assert!(validate_sub("새로운", "신규", REL_SYNONYM, false, 1).is_some());
    assert!(validate_sub("자연스러운", "자연", REL_SYNONYM, false, 1).is_some());
    assert!(validate_sub("사람다운", "인간", REL_SYNONYM, false, 1).is_some());
    assert!(validate_sub("필요한", "필수", REL_SYNONYM, false, 1).is_some());
    // 외래어 복합명사(`…다운`)와 일반 명사→법령용어 동의어는 그대로 허용한다.
    assert_eq!(validate_sub("카운트다운", "초읽기", REL_SYNONYM, false, 1), None);
    assert_eq!(validate_sub("셧다운", "가동중단", REL_SYNONYM, false, 1), None);
    assert_eq!(validate_sub("못자리", "분할", REL_SYNONYM, false, 1), None);
}

#[test]
fn gate_rejects_registered_legal_term_sub_and_single_word_noun_source() {
    let legal_terms = vec![
        LegalTerm {
            term_id: "1".into(),
            name: "세미나".into(),
            homonym: false,
            note: String::new(),
            term_rel_link: String::new(),
            article_rel_link: String::new(),
        },
        LegalTerm {
            term_id: "2".into(),
            name: "지체".into(),
            homonym: false,
            note: String::new(),
            term_rel_link: String::new(),
            article_rel_link: String::new(),
        },
    ];
    let relations = vec![TermRelation {
        source: "dlytrmRlt".into(),
        daily_term: "지체".into(),
        legal_term: "분할".into(),
        rel_id: "10".into(),
        rel_cd: REL_SYNONYM.into(),
        rel_name: "동의어".into(),
        homonym: false,
        note: String::new(),
    }];
    let failures = vec![
        // 한 어절 단편만 있는 경우 출처·이득으로 채택하면 안 된다.
        FailureRecord {
            text: "세미나".into(),
            count: 10,
            reason: "itemGrammar".into(),
            at: "세미나".into(),
            tail: String::new(),
            law: "000001".into(),
            art: 1000,
            unit: "item".into(),
        },
        // `지체 또는 대표자의 변경`은 기본 파싱에 실패하며, 명사 단계(min_gain=10 > count=5)에서
        // 채택되지 않아 2단계 치환 후보로 내려가더라도 이미 `lstrmAI` 등록 법령용어이므로 역치환이 거부되어야 한다.
        FailureRecord {
            text: "지체 또는 대표자의 변경".into(),
            count: 5,
            reason: "itemGrammar".into(),
            at: "지체".into(),
            tail: String::new(),
            law: "000001".into(),
            art: 2000,
            unit: "item".into(),
        },
    ];
    let (table, verdicts) = run_gate(&legal_terms, &relations, &failures, 10);
    assert!(table.nouns.is_empty(), "한 단어 출처 명사가 채택됨: {table:?}");
    assert!(
        table.substitutions.is_empty(),
        "등록 법령용어 역치환이 채택됨: {table:?}"
    );
    let sub_v = verdicts
        .iter()
        .find(|v| v.rule == "S:지체->분할")
        .expect("치환 판정 누락");
    assert_eq!(sub_v.why.as_deref(), Some("표준 법령 용어 치환"));
}

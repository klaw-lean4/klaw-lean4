//! 이슈 #885 재현 테스트: 게이트 활용형·조사·품사 검사, 표준 용어 출처, 조문 인용 단위.
use klaw_kb::gate::{run_gate, validate_noun, validate_sub};
use klaw_kb::model::{FailureRecord, TermRelation, REL_ANTONYM, REL_SYNONYM};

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
        "변경신고서도",
        "사업자등록증만",
        "아니면",
        "없으면",
        "하지만",
        "따라서",
        "조속히",
        "곧바로",
        "신고하는",
        "신고하여",
        "신고하면",
        // 어절 전체가 조사·어미이거나 어간 있는 조건 꼴 (#893).
        "처럼",
        "마다",
        "입니다",
        "이므로",
        "경우이면",
        "설계도의",
        "학교에",
        // 축약 활용형과 2음절 명사 머리 충돌 조사 결합 (#893).
        "신고했다",
        "신고됐다",
        "신고돼야",
        "옳지않다",
        "사실입니까",
        "신고의",
        "신고도",
        "규정의",
        "토지가",
        "사항만",
        "제도로",
        "금융제도로",
        "설계도로",
        "국무회의의",
        "위원회의",
        "위원회로",
        "위원회로도",
        "사업자가",
        "사업자의",
        // 조사 `의` 누수 (#893): 법령명·`사업주`·`연합회` 뒤 `의`.
        "건축법의",
        "사업주의",
        "연합회의",
        "근로자가",
        "신청인도",
        "법무부의",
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
        "국무회의",
        "재심의",
        "사전동의",
        "사전협의",
        "당사자합의",
        "특별결의",
        "죄형법정주의",
        "전문의",
        "건축허가",
        "인허가",
        "연차휴가",
        "기준시가",
        "공시지가",
        "공급대가",
        "심의결과",
        "기간경과",
        "사업성과",
        "산부인과",
        "정신건강의학과",
        "회계연도",
        "상수도",
        "고속철도",
        "설계도",
        "원자로",
        "가열로",
        "교차로",
        "집적회로",
        "무역항만",
        "직무태만",
        "누에",
        "하자",
        "절차하자",
        // 두 글자 조사와 겹치는 명사 머리와 닫힌 목록 밖 정상 명사 (#893).
        "치과의",
        "내과의",
        "회로도",
        "농어가",
        "제주특별자치도",
        "강원특별자치도",
        "산누에",
        "이면",
        "고속도로",
        "의의",
    ] {
        assert_eq!(validate_noun(w, false), None, "허용되어야 함: {w}");
    }
}

#[test]
fn substitution_rejects_pos_mismatch_josa_negation_and_article_units() {
    // 품사 어긋남: 종결형 활용(합쇼체·과거형·명령형 포함), 부사(`-히`·`-하게`), 조사 결합(장어절·다어절 포함)
    for (f, t) in [
        ("신고한다", "통지"),
        ("신고", "통지한다"),
        ("신고합니다", "통지"),
        ("신고하였다", "통지"),
        ("신고했다", "통지"),
        ("신고하십시오", "통지"),
        ("신고", "통지합니다"),
        ("신고", "통지하였다"),
        ("조속히", "신속"),
        ("정확하게", "정확"),
        ("신고서를", "통지서"),
        ("신고서", "통지서를"),
        ("변경 신고서를", "변경 통지서"),
        ("변경신고서도", "변경통지서"),
        ("사업자등록증만", "사업자등록증"),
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
        // 어절 단위 부정 표지와 복합형 (#893).
        ("금지하는 규정", "분할"),
        ("사용불가", "분할"),
        ("금지한", "분할"),
        // 다어절 마지막 어절이 조사인 경우 (#893).
        ("변경 에서", "변경"),
        ("신고 처럼", "통지"),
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
        ("새로운", "새로운 기준"),
        ("어떤", "어느 기준"),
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

    // 비고 동음이의어 판정: 미확인(`알 수 없음`·`판단할 수 없음`·`아니라고 할 수 없음`),
    // 이중 부정(`아님은 아님`·`없지 않음`), 명시 긍정+부수 부정(`동음이의어 있음(특이사항 없음)`),
    // 가운뎃점 표기(`동음·이의어`)는 모두 동음이의어로 보수 차단되어야 한다.
    for note in [
        "동음·이의어",
        "동음이의어인지 알 수 없음",
        "동음이의어 여부 판단할 수 없음",
        "동음이의어가 아니라고 할 수 없음",
        "동음이의어가 없다고 볼 수 없다",
        "동음이의어가 아님은 아님",
        "동음이의어가 아닌 것은 아님",
        "동음이의어가 없지 않음",
        "동음이의어 있음(특이사항 없음)",
        "동음이의어가 있음(특이사항 없음)",
        "동음이의어에 해당함, 예외 없음",
    ] {
        let mut r = rel("쪼개거나", "분할");
        r.note = note.into();
        let (t3, vs3) = run_gate(&[], &[r], &[fail("주식의 쪼개거나 또는 병합")], 1);
        assert!(t3.substitutions.is_empty(), "동음이의어 비고 우회됨: {note}");
        assert_eq!(vs3[0].why.as_deref(), Some("동음이의어 제외"), "비고: {note}");
    }

    // 단일 부정 비고(`로 볼 수 없음`·`해당 없음`)는 동음이의어로 막지 않는다 (#893).
    for note in ["동음이의어로 볼 수 없음", "동음이의어 해당 없음"] {
        let mut r = rel("쪼개거나", "분할");
        r.note = note.into();
        let (t4, vs4) = run_gate(&[], &[r], &[fail("주식의 쪼개거나 또는 병합")], 1);
        assert!(
            !t4.substitutions.is_empty(),
            "단일 부정 비고가 동음이의어로 오판됨: {note} {vs4:?}"
        );
    }
}

#[test]
fn spaced_non_synonym_record_merges_with_synonym_candidate() {
    // 공백 포함 비동의어 레코드가 동의어 후보와 trim 기준으로 병합되어
    // 충돌이 드러나야 한다 (#893). 순서가 바뀌어도 같다.
    for relations in [
        vec![
            rel("쪼개거나", "분할"),
            {
                let mut r = rel(" 쪼개거나 ", " 분할 ");
                r.rel_cd = REL_ANTONYM.into();
                r.rel_name = "반의어".into();
                r
            },
        ],
        vec![
            {
                let mut r = rel(" 쪼개거나 ", " 분할 ");
                r.rel_cd = REL_ANTONYM.into();
                r.rel_name = "반의어".into();
                r
            },
            rel("쪼개거나", "분할"),
        ],
    ] {
        let (table, verdicts) = run_gate(
            &[],
            &relations,
            &[fail("주식의 쪼개거나 또는 병합")],
            1,
        );
        assert!(
            table.substitutions.is_empty(),
            "공백 비동의어 충돌이 병합되지 않음: {table:?} {verdicts:?}"
        );
        assert_eq!(verdicts.len(), 1, "병합되지 않은 판정: {verdicts:?}");
        assert_eq!(verdicts[0].rule, "S:쪼개거나->분할");
        assert!(!verdicts[0].ok);
    }
}

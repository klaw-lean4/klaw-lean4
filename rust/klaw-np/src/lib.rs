//! 명사구 층: 형태소 단위 CYK 파서와 IR (ksem/knp.py 포팅).

pub mod grammar;
pub mod kiwi;

pub use grammar::{
    analyze_template_with_raw, analyze_with_raw, flat, heads, instantiate_template, keys_of,
    np_key, parse, sub_refs, tag_of, template_of, to_ir, units_from_raw, AnalyzeOut, RawToken,
    Tree, Unit, UnitKind, MAX_READINGS,
};
pub use kiwi::{
    find_kiwi_python, load_precomputed_knp, load_token_table, parse_raw_token_array,
    probe_python, to_knp_jsonl_value, Backend, KnpAnalyzer, PrecomputedEntry, PyKiwi,
    KIWI_VERSION,
};

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn toks(xs: &[(&str, &str, usize)]) -> Vec<RawToken> {
        xs.iter()
            .map(|&(f, t, s)| RawToken {
                form: f.to_string(),
                tag: t.to_string(),
                start: s,
            })
            .collect()
    }

    #[test]
    fn template_and_qref_prefix() {
        let (b0, r0, p0) = template_of("사업자");
        assert_eq!(b0, "사업자");
        assert!(r0.is_empty());
        assert_eq!(p0, "Qref");

        let (b1, r1, p1) = template_of("  ⟦R14⟧에 따른 자 및 ⟦R15⟧위원회  ");
        assert_eq!(p1, "Qref");
        assert_eq!(r1, vec!["⟦R14⟧", "⟦R15⟧"]);
        assert_eq!(b1, " Qrefa 에 따른 자 및  Qrefb 위원회");

        let (b2, r2, p2) = template_of("Qrefa 및 ⟦R0⟧의 장");
        assert_eq!(p2, "Qrefz");
        assert_eq!(r2, vec!["⟦R0⟧"]);
        assert_eq!(b2, "Qrefa 및  Qrefza 의 장");
    }

    #[test]
    fn multi_digit_qref_decoding() {
        let refs: Vec<String> = (0..13).map(|i| format!("⟦R{i}⟧")).collect();
        let raw = toks(&[
            ("Qrefbc", "SL", 0), // 12 -> ⟦R12⟧
            ("에", "JKB", 7),
            ("따르", "VV", 9),
            ("ㄴ", "ETM", 11),
            ("자", "IC", 13),
        ]);
        let res = analyze_template_with_raw(" Qrefbc 에 따른 자", refs.len(), "Qref", &raw);
        let ph_refs: Vec<String> = vec!["⟦R12⟧".into()];
        // Directly verify index 12 placeholder inside AnalyzeOut before/after instantiation
        let r0 = analyze_with_raw(
            "⟦R12⟧에 따른 자",
            &toks(&[
                ("Qrefa", "SL", 1),
                ("에", "JKB", 7),
                ("따르", "VV", 8),
                ("ㄴ", "ETM", 10),
                ("자", "IC", 12),
            ]),
        );
        assert!(r0.ok);
        assert_eq!(r0.heads, vec![vec!["자"]]);
        assert_eq!(r0.readings[0]["rel"][0]["args"][0]["np"]["head"], json!("⟦R12⟧"));

        // Verify units_from_raw multi-digit SL mapping for index 12 ("bc")
        let us = units_from_raw(&raw, 100, &refs, "Qref").unwrap();
        assert_eq!(us[0], (UnitKind::N, "⟦R12⟧".to_string()));
        assert_eq!(us.last().unwrap(), &(UnitKind::N, "자".to_string()));
        let _ = (res, ph_refs);
    }

    #[test]
    fn units_grammar_branches_and_filters() {
        // Tail tokens beyond body_char_len ("에 관한 규정") must be ignored
        let raw_ctx = toks(&[
            ("그", "MM", 0),
            ("밖", "NNG", 2),
            ("의", "JKG", 4), // beyond body_char_len = 3!
        ]);
        let us_short = units_from_raw(&raw_ctx, 3, &[], "Qref").unwrap();
        assert_eq!(us_short, vec![(UnitKind::Det, "그".into()), (UnitKind::N, "밖".into())]);

        // "그 밖의" -> CJ, "그 밖에" -> ADV
        let raw_cj = toks(&[("갑", "NNG", 0), ("그", "MM", 2), ("밖", "NNG", 4), ("의", "JKG", 5), ("을", "NNG", 7)]);
        let r_cj = analyze_with_raw("갑, 그 밖의 을", &raw_cj);
        assert!(r_cj.ok);
        assert_eq!(r_cj.heads, vec![vec!["갑", "을"]]);

        let raw_adv = toks(&[("그", "MM", 0), ("밖", "NNG", 2), ("에", "JKB", 3), ("정하", "VV", 5), ("ㄴ", "ETM", 6), ("자", "NNG", 8)]);
        let r_adv = analyze_with_raw("그 밖에 정한 자", &raw_adv);
        assert!(r_adv.ok);
        assert_eq!(r_adv.heads, vec![vec!["자"]]);

        // Compound noun + middot + XSV/VX + EC/ETM
        let raw_v = toks(&[
            ("허가", "NNG", 0),
            ("를", "JKO", 2),
            ("받", "VV", 4),
            ("지", "EC", 5),
            ("아니하", "VX", 7),
            ("고", "EC", 10),
            ("영업", "NNG", 12),
            ("하", "XSV", 14),
            ("ㄴ", "ETM", 15),
            ("시", "NNG", 17),
            ("·", "SP", 18),
            ("도", "NNG", 19),
            ("지사", "NNG", 20),
        ]);
        let r_v = analyze_with_raw("허가를 받지 아니하고 영업한 시·도지사", &raw_v);
        assert!(r_v.ok);
        assert_eq!(r_v.heads, vec![vec!["시·도지사"]]);

        // Unfinished verb ("변경하였") -> morph failure
        let raw_fail = toks(&[("변경", "NNG", 0), ("하", "XSV", 2), ("였", "EP", 3)]);
        let r_fail = analyze_with_raw("변경하였", &raw_fail);
        assert!(!r_fail.ok);
        assert_eq!(r_fail.why, Some("morph"));
    }

    #[test]
    fn ambiguity_keys_and_truncation() {
        // "사업자 및 근로자의 대표자" -> two readings with same key vs different keys
        let raw = toks(&[
            ("사업자", "NNG", 0),
            ("및", "MAJ", 4),
            ("근로자", "NNG", 6),
            ("의", "JKG", 9),
            ("대표자", "NNG", 11),
        ]);
        let mut raw_cj = raw;
        raw_cj[1].tag = "JC".into();
        let res = analyze_with_raw("사업자 및 근로자의 대표자", &raw_cj);
        assert!(res.ok);
        assert_eq!(res.readings.len(), 2);
        assert_eq!(res.keys.len(), 2);
        assert!(!res.truncated);
    }

    #[test]
    fn token_table_analyzer_roundtrip() {
        let mut tab = std::collections::HashMap::new();
        let (body, _, _) = template_of("⟦R0⟧에 따른 자");
        tab.insert(
            body,
            toks(&[
                ("Qrefa", "SL", 1),
                ("에", "JKB", 7),
                ("따르", "VV", 8),
                ("ㄴ", "ETM", 10),
                ("자", "IC", 12),
            ]),
        );
        let mut an = KnpAnalyzer::from_token_table(tab);
        assert!(an.available());
        let r = an.analyze("⟦R0⟧에 따른 자").unwrap();
        assert!(r.ok);
        assert_eq!(r.heads, vec![vec!["자"]]);
        let row = to_knp_jsonl_value("⟦R0⟧에 따른 자", &r);
        assert_eq!(row["heads"], json!([["자"]]));
    }
}

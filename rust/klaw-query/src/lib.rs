//! Klaw Plane 1 질의·영향분석·검색 라이브러리 (`#388` Part 4).

use klaw_store::graph::KlawGraph;
use klaw_store::key::Provenance12;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// 한국어 법령명·조문 가운뎃점 폴딩 (`dot_fold`): `·` / `ㆍ` / `・` / 공백 정규화.
pub fn dot_fold(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '·' | 'ㆍ' | '・' | '•' | ' ' | '\t' | '\n' | '\r' => {}
            _ => out.push(ch),
        }
    }
    out
}

fn bigrams_folded(folded: &str) -> BTreeSet<String> {
    let chars: Vec<char> = folded.chars().collect();
    let mut out = BTreeSet::new();
    if chars.len() < 2 {
        if !folded.is_empty() {
            out.insert(folded.to_string());
        }
        return out;
    }
    for w in chars.windows(2) {
        let mut bg = String::with_capacity(8);
        bg.push(w[0]);
        bg.push(w[1]);
        out.insert(bg);
    }
    out
}

/// 2-gram 토큰 집합 생성 (`libkiwi` 미설치 환경 폴백).
pub fn bigrams(s: &str) -> BTreeSet<String> {
    bigrams_folded(&dot_fold(s))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchHit {
    pub law_id: String,
    pub name: String,
    pub score: usize,
}

/// `dot_fold` 부분 문자열 일치 + 2-gram 겹침 점수로 법령을 검색한다.
pub fn search_laws(graph: &KlawGraph, query: &str, limit: usize) -> Vec<SearchHit> {
    let q_fold = dot_fold(query);
    if q_fold.is_empty() {
        return Vec::new();
    }
    let q_bg = bigrams_folded(&q_fold);
    let mut hits = Vec::new();
    for l in &graph.laws {
        let n_fold = dot_fold(&l.name);
        let exact_bonus = if n_fold.contains(&q_fold) { 1000 } else { 0 };
        let l_bg = bigrams_folded(&n_fold);
        let overlap = q_bg.intersection(&l_bg).count();
        let score = exact_bonus + overlap;
        if score > 0 {
            hits.push(SearchHit {
                law_id: l.law_id.clone(),
                name: l.name.clone(),
                score,
            });
        }
    }
    hits.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.law_id.cmp(&b.law_id)));
    hits.truncate(limit);
    hits
}

/// 0-FN 파서 영향 분석 모드 (`#388` Part 4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImpactMode {
    Kterm,
    Knorm,
    Tag,
    Pred,
    Cfg,
}

impl ImpactMode {
    pub fn parse(s: &str) -> Result<Self, String> {
        match s {
            "kterm" => Ok(Self::Kterm),
            "knorm" => Ok(Self::Knorm),
            "tag" => Ok(Self::Tag),
            "pred" => Ok(Self::Pred),
            "cfg" => Ok(Self::Cfg),
            other => Err(format!("지원하지 않는 impact 모드: {other}")),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImpactReport {
    pub mode: String,
    pub total_units: usize,
    pub impacted_indices: Vec<usize>,
    pub full_fallback: bool,
}

/// 12B 프로비넌스 배열에서 0-FN 보수적 영향 단위 인덱스를 산출한다.
/// - `req_mask == 0` 이거나 `Cfg` 모드에서는 안전하게 전수 폴백(`full_fallback = true`)한다.
pub fn analyze_impact(prov: &[Provenance12], mode: ImpactMode, req_mask: u32, target_id: Option<u32>) -> ImpactReport {
    let mode_s = format!("{mode:?}").to_lowercase();
    if matches!(mode, ImpactMode::Cfg)
        || (matches!(mode, ImpactMode::Tag) && req_mask == 0)
        || (matches!(mode, ImpactMode::Pred) && target_id.is_none())
    {
        return ImpactReport {
            mode: mode_s,
            total_units: prov.len(),
            impacted_indices: (0..prov.len()).collect(),
            full_fallback: true,
        };
    }
    let mut out = Vec::new();
    for (idx, p) in prov.iter().enumerate() {
        let hit = match mode {
            // kterm/knorm 변경: 미파싱 실패 단위(!ok) 또는 기존 규칙을 쓴 단위는 모두 재검증 (0-FN)
            ImpactMode::Kterm => !p.is_ok() || p.used_kb_term(),
            ImpactMode::Knorm => !p.is_ok() || p.used_norm(),
            // tag 변경: lattice_term_mask 가 req_mask 와 겹치거나 실패 단위
            ImpactMode::Tag => !p.is_ok() || (p.lattice_term_mask & req_mask) != 0,
            // pred 변경: 해당 pred_rule_id 또는 미파싱 실패 단위
            ImpactMode::Pred => !p.is_ok() || target_id.is_none_or(|id| p.pred_rule_id() as u32 == id),
            ImpactMode::Cfg => true,
        };
        if hit {
            out.push(idx);
        }
    }
    ImpactReport {
        mode: mode_s,
        total_units: prov.len(),
        impacted_indices: out,
        full_fallback: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use klaw_store::graph::LawNode;

    #[test]
    fn dot_fold_and_bigram_search_matches_middle_dot_variants() {
        let laws = vec![
            LawNode { law_id: "법률:1".into(), name: "지방세기본법".into(), kind: "법률".into(), mst: "1".into(), effective: "20260101".into() },
            LawNode { law_id: "법률:2".into(), name: "초·중등교육법".into(), kind: "법률".into(), mst: "2".into(), effective: "20260101".into() },
        ];
        let g = KlawGraph::build("2026-12-14", laws, vec![], vec![]);
        let hits = search_laws(&g, "초중등교육법", 10);
        assert_eq!(hits.first().unwrap().law_id, "법률:2");
    }

    #[test]
    fn impact_analysis_is_zero_fn_and_falls_back_on_cfg_or_zero_req() {
        let prov = vec![
            Provenance12::pack(0b001, true, false, false, false, 0, 10, 1, 0),
            Provenance12::pack(0b010, true, false, true, false, 0, 20, 1, 0),
            Provenance12::pack(0b100, false, false, false, false, 2, 0, 0, 99),
        ];
        let r_knorm = analyze_impact(&prov, ImpactMode::Knorm, 0, None);
        assert!(!r_knorm.full_fallback);
        assert_eq!(r_knorm.impacted_indices, vec![1, 2]);

        let r_tag_zero = analyze_impact(&prov, ImpactMode::Tag, 0, None);
        assert!(r_tag_zero.full_fallback);
        assert_eq!(r_tag_zero.impacted_indices, vec![0, 1, 2]);

        let r_cfg = analyze_impact(&prov, ImpactMode::Cfg, 1, None);
        assert!(r_cfg.full_fallback);
        assert_eq!(r_cfg.impacted_indices.len(), 3);
    }
}

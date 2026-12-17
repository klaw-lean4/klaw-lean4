//! `#388` 6절 계약 5: 문장·호목 파싱 결과의 12B 프로비넌스 레코드(`Provenance12`) 결정적 추출기.
//!
//! 레이아웃 (`#[repr(C)]`, 정확히 12바이트):
//! - `lattice_term_mask: u32` — `grammar::TABLES.sym_id` 의 단말(`0..NUM_TERMINALS`) 출현 비트마스크
//! - `flags: u32` — `ok(0) | is_item(1) | used_norm(2) | used_kb_term(3) | fail_reason(4..8) | pred_rule_id(8..20) | mod_id(20..28)`
//! - `tail_id: u32` — 미인식 술어 꼬리(`tail`) 또는 문법 실패 위치 어절(`at`)의 비영(non-zero) FNV-1a 32-bit 해시 (없으면 `0`)

use crate::analyze::{analyze_item_with_table, analyze_text_with_table};
use crate::grammar::{compute_tags, TABLES};
use crate::kterm;
use crate::lexer::{lex_refs, PRED_RX};
use crate::py::{split_ws, V};

pub const NUM_TERMINALS: usize = 21;

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Provenance12 {
    pub lattice_term_mask: u32,
    pub flags: u32,
    pub tail_id: u32,
}

impl Provenance12 {
    pub const FLAG_OK: u32 = 1 << 0;
    pub const FLAG_IS_ITEM: u32 = 1 << 1;
    pub const FLAG_USED_NORM: u32 = 1 << 2;
    pub const FLAG_USED_KB_TERM: u32 = 1 << 3;

    #[allow(clippy::too_many_arguments)]
    pub fn pack(
        lattice_term_mask: u32,
        ok: bool,
        is_item: bool,
        used_norm: bool,
        used_kb_term: bool,
        fail_reason: u8,
        pred_rule_id: u16,
        mod_id: u8,
        tail_id: u32,
    ) -> Self {
        let mut flags = 0u32;
        if ok {
            flags |= Self::FLAG_OK;
        }
        if is_item {
            flags |= Self::FLAG_IS_ITEM;
        }
        if used_norm {
            flags |= Self::FLAG_USED_NORM;
        }
        if used_kb_term {
            flags |= Self::FLAG_USED_KB_TERM;
        }
        flags |= ((fail_reason & 0x0f) as u32) << 4;
        flags |= ((pred_rule_id & 0x0fff) as u32) << 8;
        flags |= (mod_id as u32) << 20;
        Self {
            lattice_term_mask,
            flags,
            tail_id,
        }
    }

    pub fn is_ok(&self) -> bool {
        (self.flags & Self::FLAG_OK) != 0
    }
    pub fn is_item(&self) -> bool {
        (self.flags & Self::FLAG_IS_ITEM) != 0
    }
    pub fn used_norm(&self) -> bool {
        (self.flags & Self::FLAG_USED_NORM) != 0
    }
    pub fn used_kb_term(&self) -> bool {
        (self.flags & Self::FLAG_USED_KB_TERM) != 0
    }
    pub fn fail_reason(&self) -> u8 {
        ((self.flags >> 4) & 0x0f) as u8
    }
    pub fn pred_rule_id(&self) -> u16 {
        ((self.flags >> 8) & 0x0fff) as u16
    }
    pub fn mod_id(&self) -> u8 {
        ((self.flags >> 20) & 0xff) as u8
    }

    pub fn to_le_bytes(&self) -> [u8; 12] {
        let mut out = [0u8; 12];
        out[0..4].copy_from_slice(&self.lattice_term_mask.to_le_bytes());
        out[4..8].copy_from_slice(&self.flags.to_le_bytes());
        out[8..12].copy_from_slice(&self.tail_id.to_le_bytes());
        out
    }

    pub fn from_le_bytes(b: [u8; 12]) -> Self {
        Self {
            lattice_term_mask: u32::from_le_bytes([b[0], b[1], b[2], b[3]]),
            flags: u32::from_le_bytes([b[4], b[5], b[6], b[7]]),
            tail_id: u32::from_le_bytes([b[8], b[9], b[10], b[11]]),
        }
    }

    pub fn to_v(&self) -> V {
        crate::dict! {
            "lattice_term_mask" => V::i(self.lattice_term_mask as i64),
            "flags" => V::i(self.flags as i64),
            "tail_id" => V::i(self.tail_id as i64),
            "ok" => V::Bool(self.is_ok()),
            "is_item" => V::Bool(self.is_item()),
            "used_norm" => V::Bool(self.used_norm()),
            "used_kb_term" => V::Bool(self.used_kb_term()),
            "fail_reason" => V::i(self.fail_reason() as i64),
            "pred_rule_id" => V::i(self.pred_rule_id() as i64),
            "mod_id" => V::i(self.mod_id() as i64)
        }
    }
}

fn fnv1a32_nonzero(s: &str) -> u32 {
    if s.is_empty() {
        return 0;
    }
    let mut h: u32 = 0x811c_9dc5;
    for &b in s.as_bytes() {
        h ^= b as u32;
        h = h.wrapping_mul(0x0100_0193);
    }
    if h == 0 { 1 } else { h }
}

/// 문장·절 또는 호·목 텍스트에서 17개 CFG 단말(`sym_id < 17`) 출현 비트마스크를 결정적으로 계산한다.
pub fn compute_lattice_term_mask(surface: &str) -> u32 {
    if surface.is_empty() {
        return 0;
    }
    let lx = lex_refs(surface.trim_end_matches(['.', ';', ',', ' ']), None);
    let words = split_ws(&lx.s);
    let mut mask = 0u32;
    for (i, w) in words.iter().enumerate() {
        for (tag, _) in compute_tags(w) {
            if let Some(&sid) = TABLES.sym_id.get(tag) {
                if sid < NUM_TERMINALS {
                    mask |= 1u32 << sid;
                }
            }
            // 과/와(CONJN)는 후행 비교·관계·동반어에 따라 COM 으로 전환될 수 있으므로(#442) 보수적으로 함께 세팅한다.
            if tag == "CONJN" {
                if let Some(&sid) = TABLES.sym_id.get("COM") {
                    if sid < NUM_TERMINALS {
                        mask |= 1u32 << sid;
                    }
                }
            }
        }
        // '주거나' 명사+조사(CONJNO) 분기 후보까지 보수적으로 합집합에 넣어 0-FN 을 보장한다.
        if i > 0 && *w == "주거나" {
            if let Some(&sid) = TABLES.sym_id.get("CONJNO") {
                if sid < NUM_TERMINALS {
                    mask |= 1u32 << sid;
                }
            }
        }
    }
    mask
}

pub fn fail_reason_code(reason: &str) -> u8 {
    match reason {
        "" => 0,
        "unknownPredicate" => 1,
        "tooLong" => 2,
        "grammar" => 3,
        "semantics" => 4,
        "itemGrammar" => 5,
        _ => 6,
    }
}

pub fn pred_rule_code(rule: &str) -> u16 {
    if rule.is_empty() {
        return 0;
    }
    for (idx, r) in PRED_RX.iter().enumerate() {
        if r.name == rule {
            return (idx + 1) as u16;
        }
    }
    match rule {
        "item" => 101,
        "refOnly" => 102,
        "empty" => 103,
        "leadin" => 104,
        "item_clause" => 105,
        _ => 127,
    }
}

pub fn mod_code(mode: &str) -> u8 {
    match mode {
        "" => 0,
        "OBL" => 1,
        "PROH" => 2,
        "PERM" => 3,
        "NOPOWER" => 4,
        "DELEG" => 5,
        "DELEG_OBL" => 6,
        "DELEG_PERM" => 7,
        "DEF" => 8,
        "PURPOSE" => 9,
        "ENUM" => 10,
        "EXEMPT" => 11,
        "NOAPPLY" => 12,
        "APPLY" => 13,
        "FOLLOW" => 14,
        "DEEM" => 15,
        "PRESUME" => 16,
        "PENALTY" => 17,
        "SANCTION" => 18,
        "ESTABLISH" => 19,
        "EFFECTIVE" => 20,
        "EFFECT" => 21,
        "NEG" => 22,
        "DECL" => 23,
        "ITEM" => 24,
        "LEADIN" => 25,
        _ => 31,
    }
}

fn get_str<'a>(v: &'a V, k: &str) -> &'a str {
    match v.get(k) {
        Some(V::Str(s)) => s.as_str(),
        _ => "",
    }
}

fn has_nonempty_list(v: &V, k: &str) -> bool {
    matches!(v.get(k), Some(V::List(xs)) if !xs.is_empty())
}

/// 분석 결과 dict(`V`)와 표면 텍스트에서 12B `Provenance12` 레코드를 추출한다.
pub fn provenance_of_result(res: &V, surface_fallback: &str, ok_hint: Option<bool>, is_item: bool) -> Provenance12 {
    let ok = ok_hint.unwrap_or_else(|| matches!(res.get("ok"), Some(V::Bool(true))));
    let surface = {
        let t = get_str(res, "text");
        if t.is_empty() { surface_fallback } else { t }
    };
    let lattice_term_mask = compute_lattice_term_mask(surface);
    let used_norm = has_nonempty_list(res, "norm");
    let used_kb_term = has_nonempty_list(res, "kb_term");
    let reason_s = get_str(res, "reason");
    let fail_reason = if ok {
        0
    } else if reason_s.is_empty() {
        6
    } else {
        fail_reason_code(reason_s)
    };
    let pred_rule_id = pred_rule_code(get_str(res, "rule"));
    let mut mode_s = get_str(res, "mod");
    if mode_s.is_empty() {
        if let Some(V::List(irs)) = res.get("ir") {
            if let Some(first) = irs.first() {
                mode_s = get_str(first, "mod");
            }
        }
    }
    let mod_id = mod_code(mode_s);
    let tail_tok = {
        let t = get_str(res, "tail");
        if !t.is_empty() {
            t
        } else {
            get_str(res, "at")
        }
    };
    let tail_id = if ok { 0 } else { fnv1a32_nonzero(tail_tok) };

    Provenance12::pack(
        lattice_term_mask,
        ok,
        is_item,
        used_norm,
        used_kb_term,
        fail_reason,
        pred_rule_id,
        mod_id,
        tail_id,
    )
}

/// 기존 `analyze_text` 출력(`Vec<V>`)을 1바이트도 바꾸지 않고 절별 12B `Provenance12` 를 함께 반환한다.
pub fn analyze_text_with_prov(text: &str, article: bool) -> Vec<(V, Provenance12)> {
    analyze_text_with_prov_table(text, article, &kterm::TABLE)
}

pub fn analyze_text_with_prov_table(
    text: &str,
    article: bool,
    table: &kterm::TermTable,
) -> Vec<(V, Provenance12)> {
    let rows = analyze_text_with_table(text, article, table);
    rows.into_iter()
        .map(|r| {
            let p = provenance_of_result(&r, "", None, false);
            (r, p)
        })
        .collect()
}

/// 기존 `analyze_item` 출력을 그대로 유지하면서 12B `Provenance12` 를 함께 반환한다.
pub fn analyze_item_with_prov(text: &str) -> (bool, V, Provenance12) {
    analyze_item_with_prov_table(text, &kterm::TABLE)
}

pub fn analyze_item_with_prov_table(text: &str, table: &kterm::TermTable) -> (bool, V, Provenance12) {
    let clean_s = crate::lexer::clean(text, false);
    let (ok, res) = analyze_item_with_table(text, table);
    let p = provenance_of_result(&res, &clean_s, Some(ok), true);
    (ok, res, p)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analyze::{analyze_item, analyze_text};

    #[test]
    fn provenance12_layout_is_12_bytes_and_roundtrips_le_bytes() {
        assert_eq!(std::mem::size_of::<Provenance12>(), 12);
        assert_eq!(
            TABLES.grammar.nonterm.trailing_zeros() as usize,
            NUM_TERMINALS,
            "NUM_TERMINALS must match grammar terminal count"
        );
        let p = Provenance12::pack(0x1_55aa, true, false, true, false, 0, 21, 1, 0);
        let dec = Provenance12::from_le_bytes(p.to_le_bytes());
        assert_eq!(dec, p);
        assert!(dec.is_ok());
        assert!(dec.used_norm());
        assert!(!dec.used_kb_term());
        assert_eq!(dec.pred_rule_id(), 21);
        assert_eq!(dec.mod_id(), 1);
    }

    #[test]
    fn analyze_with_prov_is_zero_diff_and_populates_terminal_mask_and_flags() {
        let art_text = "제1조(의무) 사용자는 제2조에 따른 안전점검 기록을 3년간 보존하여야 한다. 다만, 소규모 사업장은 그러하지 아니하다.";
        let plain = analyze_text(art_text, true);
        let with_p = analyze_text_with_prov(art_text, true);
        assert_eq!(plain.len(), with_p.len());
        for (a, (b, p)) in plain.iter().zip(with_p.iter()) {
            assert_eq!(a, b);
            assert!(p.is_ok());
            assert!(!p.is_item());
            assert_ne!(p.pred_rule_id(), 0);
            assert_ne!(p.mod_id(), 0);
        }
        // 첫 절("사용자는 ... 보존하여야 한다")은 TOP/OBJ/ADNW/N 단말 비트를 포함하고 OBL(1) 양상을 가진다.
        let p0 = with_p[0].1;
        assert_eq!(p0.mod_id(), mod_code("OBL"));
        let top_bit = 1u32 << TABLES.sym_id["TOP"];
        let obj_bit = 1u32 << TABLES.sym_id["OBJ"];
        assert_ne!(p0.lattice_term_mask & top_bit, 0);
        assert_ne!(p0.lattice_term_mask & obj_bit, 0);

        // 미파싱 문장(술어 미인식)은 !ok, fail_reason == 1(unknownPredicate), tail_id != 0 이어야 한다.
        let fail_rows = analyze_text_with_prov("사용자는 안전점검을 기준으로 한", false);
        assert_eq!(fail_rows.len(), 1);
        let pf = fail_rows[0].1;
        assert!(!pf.is_ok());
        assert_eq!(pf.fail_reason(), fail_reason_code("unknownPredicate"));
        assert_ne!(pf.tail_id, 0);
        assert_ne!(pf.lattice_term_mask, 0);

        // 호(item) 분석도 기존 analyze_item 과 0-Diff 이며 is_item 플래그가 세팅된다.
        let (i_ok1, i_v1) = analyze_item("1. 안전점검 기록부");
        let (i_ok2, i_v2, pi) = analyze_item_with_prov("1. 안전점검 기록부");
        assert_eq!(i_ok1, i_ok2);
        assert_eq!(i_v1, i_v2);
        assert!(pi.is_ok());
        assert!(pi.is_item());
        assert_eq!(pi.mod_id(), mod_code("ITEM"));
    }
}

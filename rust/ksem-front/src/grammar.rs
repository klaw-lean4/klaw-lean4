//! ksem.py 5~6단계: 어절 → 품사 격자(`_compute_tags`)와 문맥 자유 문법 표(`GRAMMAR`, 기호 번호, 요구 마스크).
use crate::py::{self, re};
use fancy_regex::Regex;
use ksem_earley::{Grammar, Limits, Rule};
use std::collections::{BTreeSet, HashMap};
use std::sync::LazyLock;

// ================================================================ 5. lex-word
const CONJW: &[&str] = &["및", "또는", "그리고", "혹은", "내지", "및/또는", "또한"];
const NOUN_NA: &[&str] = &["하나", "어느하나", "이와", "가나", "보스니아-헤르체고비나", "보스니아·헤르체고비나"];
const ATOMIC_NOUNS: &[&str] = &["이상", "이하", "초과", "미만", "중과", "결과", "경과", "마을", "가을", "겨울"];
const CONVW: &[&str] = &["따라", "의하여", "관하여", "대하여", "위하여", "통하여", "거쳐", "갈음하여", "포함하여", "따라서", "없이",
    "관계없이", "상관없이", "관련하여는", "관련하여서는", "관련해서", "관련해서는",
    "위하여만", "위하여서만", "위해서", "위해서만", "위해", "위해만",
    "대하여만", "대하여서만", "대해서", "대해서만", "대해", "대해만",
    "관하여만", "관해서만", "통해", "통해서", "있어",
    "이내에", "협의하여", "받아", "얻어", "의거하여", "기초하여", "근거하여", "이외에", "외에", "내에", "후에", "전에",
    "전까지", "이후에", "동안", "동안에", "사이에", "범위에서", "범위에서는", "한하여", "한정하여", "비추어", "불과하고",
    "대해서는", "대하여는", "관하여는", "관해서는", "의하여는", "따라서는", "있어서는", "있어서", "벗어나", "지나"];
const ADVW: &[&str] = &["즉시", "미리", "지체", "함께", "더불어", "아울러", "나란히", "달리", "별도로", "따로", "직접", "다시", "각각", "모두", "같이", "매년", "매월", "매일",
    "지체없이", "지체 없이", "반드시", "우선", "우선적으로", "최대한", "성실히", "공정하게", "신속히", "신속하게", "또한",
    "다만", "다시", "이미", "계속", "계속하여", "특히", "항상", "수시로", "정기적으로", "적극", "적극적으로", "서로", "상호",
    "언제나", "그러나", "그러므로",
    "누구에게나", "어디서나", "어디에나", "어디까지나", "어느때나", "얼마나", "너무나", "더구나"];
const DETW: &[&str] = &["그", "이", "각", "해당", "모든", "어느", "다음", "당해", "동", "본", "매", "전", "위", "아래", "같은", "다른", "기타"];
const ADNW: &[&str] = &["따른", "의한", "관한", "대한", "위한", "해당하는", "규정된", "정하는", "정한", "새로운", "필요한", "일정한", "적합한", "정당한", "상당한", "현저한", "중대한"];
const ADNW_EXACT: &[&str] = &["한", "할", "된", "될", "인", "하는", "되는", "받은", "있는", "없는"];
const ADN_EUN_EXACT: &[&str] = &["적은", "입은", "남은", "작은", "심은", "잡은", "묻은", "검은", "닫은", "믿은", "얹은", "갚은", "업은", "담은", "젖은", "죽은"];
const VERB_END: &str = "하되있없받않같많높낮좋넓좁얻잃맞갖찾넣놓읽붙맡끊쌓앉늦짧얕낡젊늙깊굵붉맑밝옳싫씻닦맺찍밟잦얇묶넘";
pub const PARTICLES: &[(&str, &str)] = &[
    ("으로부터는", "FROM"), ("으로부터도", "FROM"), ("로부터는", "FROM"), ("로부터도", "FROM"),
    ("에서는", "DAT"), ("에게는", "DAT"), ("으로는", "INS"), ("에서도", "DAT"), ("으로부터", "FROM"),
    ("로부터", "FROM"), ("에게서", "DAT"), ("으로서", "INS"), ("으로써", "INS"), ("든지", "TOP"), ("이든지", "TOP"),
    ("까지는", "UNTIL"), ("까지도", "UNTIL"), ("까지만", "UNTIL"), ("부터는", "FROM"), ("부터도", "FROM"),
    ("에게", "DAT"), ("에서", "DAT"), ("까지", "UNTIL"), ("부터", "FROM"), ("에는", "DAT"), ("에도", "DAT"),
    ("에만", "DAT"), ("으로", "INS"), ("로서", "INS"), ("로써", "INS"), ("로는", "INS"), ("이나", "CONJNO"),
    ("이든", "CONJNO"), ("의", "GEN"), ("을", "OBJ"), ("를", "OBJ"), ("은", "TOP"), ("는", "TOP"), ("도", "TOP"),
    ("만", "TOP"), ("이", "NOM"), ("가", "NOM"), ("에", "DAT"), ("로", "INS"), ("와", "CONJN"), ("과", "CONJN"),
    ("나", "CONJNO"),
];
const AMBIG_SUF: &[&str] = &["이", "가", "과", "와", "도", "만", "로", "의"];

static EXCW_RX: LazyLock<Regex> = LazyLock::new(|| re(r"(?:불구하고|제외하고(?:는)?|제외하며|제외한다|외에(?:는|도)?|아니하고는|않고는)$"));
static CONDW_RX: LazyLock<Regex> = LazyLock::new(|| re(r"^(?:\S*?)(?:경우|때)(?:에는|에도|에만|에|는|에서도)?$"));
static CONDW_STRIP_RX: LazyLock<Regex> = LazyLock::new(|| re(r"(?:에는|에도|에만|에|는|에서도)$"));
static TAG_CONDV_RX: LazyLock<Regex> = LazyLock::new(|| re(r"(?:하면|되면|있으면|없으면|으면|이면|거든|려면|아니하면|않으면)$"));
static TAG_CONVW_RX: LazyLock<Regex> = LazyLock::new(|| re(concat!(
    r"(?:하여|되어|하여서|하고서|하며|하면서|되며|도록|하게|되게|함으로써|하지\s*아니하고",
    r"|(?<![선증근퇴제철전검논관구탈과동])거나",
    r"|[가-힣]+으나",
    r"|(?:아니|가능|불가피|필요|적합|상당|충분|유효|명백|타당|달리|그러|정당|동일|유사|불가능|곤란|미흡)하나",
    r"|(?:어긋|나타|드러|만|떠|태어|일어|벗어|살아|되살아|생겨|지|끝)나",
    r"|(?:하|되|이|있|없)든지)$"
)));
static TAG_ADNW_RX: LazyLock<Regex> = LazyLock::new(|| re(r"(?:하려는|되려는|으려는|하는|되는|있는|없는|받는|않는|아니하는|하던|되던|된|될|하였던|아니한|않은)$"));
static TAG_NA_ADNW_RX: LazyLock<Regex> = LazyLock::new(|| re(
    r"^(?:끝|지|어긋|만|나타|드러|일어|벗어|태어|늘어|불어|살아|깨어|피어|솟아|생겨|물러|밀려|끌려|쫓겨|빠져|흘러|새어|배어|묻어|튀어|번져|퍼져|거듭|생각|기억|고장|사고|바닥|조각|빛|소리|냄새)(?:나는|나던)$"
));
static TAG_QUOTE_ADNW_RX: LazyLock<Regex> = LazyLock::new(|| re("[\"\u{201d}\u{2019}'」』⟩〉》»⟧](?:이라는|라는)$"));
static TAG_HAN_RX: LazyLock<Regex> = LazyLock::new(|| re(r"(?:한|인|던)$"));
static TAG_CONV_SHORT_RX: LazyLock<Regex> = LazyLock::new(|| re(r"(?:여|어|아|게|고|며)$"));

pub fn batchim(ch: char) -> i32 {
    let o = ch as i64 - 0xAC00;
    if (0..11172).contains(&o) { (o % 28) as i32 } else { -1 }
}

fn one(tag: &'static str, w: &str) -> Vec<(&'static str, String)> {
    vec![(tag, w.to_string())]
}

/// `ksem._compute_tags(w)`: (품사, 어간) 후보를 (품사, 어간) 순으로 정렬해 돌려준다.
pub fn compute_tags(w: &str) -> Vec<(&'static str, String)> {
    if w == "또한" || w == "그리고" {
        return vec![("ADVW", w.to_string()), ("CONJW", w.to_string())];
    }
    if CONJW.contains(&w) {
        return one("CONJW", w);
    }
    if NOUN_NA.contains(&w) || ATOMIC_NOUNS.contains(&w) {
        return one("N", w);
    }
    let box_stripped = w.trim_matches(['│', '┌', '┐', '└', '┘', '├', '┤', '┬', '┴', '┼', '─']);
    if box_stripped != w && ATOMIC_NOUNS.contains(&box_stripped) {
        return one("N", w);
    }
    if CONVW.contains(&w) {
        return one("CONVW", w);
    }
    if ADVW.contains(&w) {
        return one("ADVW", w);
    }
    if w == "한" || w == "인" {
        return vec![("ADNW", w.to_string()), ("N", w.to_string())];
    }
    if ADNW_EXACT.contains(&w) || ADN_EUN_EXACT.contains(&w) {
        return one("ADNW", w);
    }
    if w == "누구나" {
        return vec![("ADVW", w.to_string()), ("N", w.to_string())];
    }
    if w == "각" {
        return vec![("ADVW", w.to_string()), ("DET", w.to_string())];
    }
    if matches!(w, "전" | "기타" | "아래" | "위" | "이" | "그" | "본" | "다음" | "동") {
        return vec![("DET", w.to_string()), ("N", w.to_string())];
    }
    if matches!(w, "같은" | "다른") {
        return vec![("ADNW", w.to_string()), ("DET", w.to_string())];
    }
    if DETW.contains(&w) {
        return one("DET", w);
    }
    if ADNW.contains(&w) {
        return one("ADNW", w);
    }
    if py::is_match(&EXCW_RX, w) {
        return one("EXCW", w);
    }
    if w == "경우" || w == "때" {
        return vec![("CONDW", w.to_string()), ("CONDW_N", w.to_string())];
    }
    if py::is_match(&CONDW_RX, w) {
        return vec![("CONDW", py::sub(&CONDW_STRIP_RX, w, "", 0))];
    }
    if py::is_match(&TAG_CONDV_RX, w) {
        return one("CONDV", w);
    }
    if py::is_match(&TAG_CONVW_RX, w) {
        return one("CONVW", w);
    }
    if py::is_match(&TAG_ADNW_RX, w) || py::is_match(&TAG_NA_ADNW_RX, w) || py::is_match(&TAG_QUOTE_ADNW_RX, w) {
        return one("ADNW", w);
    }
    let mut out: BTreeSet<(&'static str, String)> = BTreeSet::new();
    let wl = py::clen(w);
    let mut broke = false;
    for &(suf, tag) in PARTICLES {
        if wl > py::clen(suf) && w.ends_with(suf) {
            let stem = &w[..w.len() - suf.len()];
            let stem_last = stem.chars().last().unwrap();
            let stem_b = batchim(stem_last);
            // 받침 없는 한글 어간 뒤에는 조사 '과'가, 받침 있는 한글 어간 뒤에는 조사 '와'가 결합할 수 없다 (#441).
            if (suf == "과" && stem_b == 0) || (suf == "와" && stem_b > 0) {
                continue;
            }
            if (suf == "은" || suf == "는") && VERB_END.contains(stem_last) && !stem.ends_with('⟧') {
                return one("ADNW", w);
            }
            if suf == "은" && batchim(stem_last) == 0 {
                return one("ADNW", w);
            }
            out.insert((tag, stem.to_string()));
            if AMBIG_SUF.contains(&suf) {
                out.insert(("N", w.to_string()));
            }
            broke = true;
            break;
        }
    }
    if !broke {
        let last = w.chars().last().unwrap();
        if wl >= 2 && py::is_match(&TAG_HAN_RX, w) {
            out.insert(("ADNW", w.to_string()));
            out.insert(("N", w.to_string()));
        } else if wl >= 2 && batchim(last) == 8 {
            out.insert(("ADNW", w.to_string()));
            out.insert(("N", w.to_string()));
        } else if wl >= 2 && py::is_match(&TAG_CONV_SHORT_RX, w) {
            out.insert(("CONVW", w.to_string()));
            out.insert(("N", w.to_string()));
        } else {
            out.insert(("N", w.to_string()));
        }
    }
    out.into_iter().collect()
}

// ================================================================ 6. 문법 (CFG)
pub const CASES: &[&str] = &[
    "TOP", "NOM", "OBJ", "DAT", "FROM", "UNTIL", "INS", "GEN", "CONJN", "COM", "CONJNO", "CONDW", "B",
];

pub struct Rl {
    pub lhs: String,
    pub rhs: Vec<String>,
    pub sem: String,
}

fn rules() -> Vec<Rl> {
    let mut g: Vec<Rl> = Vec::new();
    let mut r = |lhs: &str, rhs: &[&str], sem: &str| {
        g.push(Rl { lhs: lhs.into(), rhs: rhs.iter().map(|x| x.to_string()).collect(), sem: sem.into() })
    };
    for c in CASES {
        let w = if *c == "B" { "N" } else { c };
        let np = format!("NP_{c}");
        r(&np, &["Pre", w], "np_head");
        r(&np, &["NP_B", "CONJW", &np], "np_conj");
        if *c != "B" {
            let np_h = format!("NP_{c}_H");
            r(&np_h, &["Pre", w], "np_head");
            r(&np, &[&np_h, "CONJW", &np], "np_conj");
        }
        r(&np, &["NP_CONJN", &np], "np_conj2");
        r(&np, &["NP_CONJNO", &np], "np_conj2o");
        r(&np, &["NP_CONJNO", "CONJW", &np], "np_conj");
    }
    r("NP_GEN", &["NP_DAT_H", "CONJW", "NP_GEN"], "np_conj");
    r("NP_OBJ", &["NP_DAT_H", "CONJW", "NP_OBJ"], "np_conj");
    r("NP_B", &["NP_DAT_H", "CONJW", "NP_B"], "np_conj");
    r("NP_GEN", &["NP_UNTIL_H", "CONJW", "NP_GEN"], "np_until_conj");
    r("NP_OBJ", &["NP_UNTIL_H", "CONJW", "NP_OBJ"], "np_until_conj");
    r("NP_B", &["NP_UNTIL_H", "CONJW", "NP_B"], "np_until_conj");
    r("NP_UNTIL", &["NP_FROM_H", "CONJW", "NP_UNTIL"], "np_from_conj");
    r("Pre", &[], "empty");
    r("Pre", &["Pre", "NP_GEN"], "pre_gen");
    r("Pre", &["Pre", "RelCl"], "pre_rel");
    r("Pre", &["Pre", "ADNW"], "pre_adn");
    r("Pre", &["Pre", "DET"], "pre_adn");
    r("Pre", &["Pre", "N"], "pre_n");
    r("Pre", &["Pre", "CONDW_N"], "pre_condn");
    r("NP_B", &["Pre", "CONDW_N"], "np_head_condn");
    r("RelCl0", &["Args", "ADNW"], "relcl");
    r("RelCl", &["Args", "ADNW"], "relcl");
    r("RelCl", &["RelCl0", "CONJW", "RelCl"], "relcl_conj");
    r("Args", &[], "empty");
    r("Args", &["Args", "Arg"], "cons");
    for c in ["OBJ", "DAT", "FROM", "UNTIL", "INS", "NOM", "B"] {
        r("Arg", &[&format!("NP_{c}")], &format!("arg_{c}"));
    }
    r("Arg", &["Adv"], "id");
    r("Arg", &["ADVW"], "advw");
    r("Arg", &["NP_CONJN"], "arg_COM");
    r("Arg", &["NP_COM"], "arg_COM");
    r("Adv0", &["Args", "CONVW"], "adv");
    r("Adv0", &["RelCl", "CONVW"], "adv_rel");
    r("Adv0", &["ADVW"], "advw");
    r("Adv0", &["NP_COM", "ADVW"], "adv_com");
    r("Adv", &["Args", "CONVW"], "adv");
    r("Adv", &["RelCl", "CONVW"], "adv_rel");
    r("Adv", &["NP_COM", "ADVW"], "adv_com");
    r("Adv", &["Adv0", "CONJW", "Adv"], "adv_conj");
    r("Adv", &["Adv0", "CONJW", "ADVW"], "adv_conj");
    r("Adv", &["Adv0", "CONJW", "RelCl"], "adv_conj");
    r("Adv", &["NP_INS_H", "CONJW", "Adv"], "adv_ins_l");
    r("Adv", &["NP_INS_H", "CONJW", "ADVW"], "adv_ins_l");
    r("Adv", &["NP_DAT_H", "CONJW", "Adv"], "adv_dat_l");
    r("Adv", &["NP_DAT_H", "CONJW", "ADVW"], "adv_dat_l");
    r("Adv", &["NP_DAT_H", "CONJW", "NP_INS"], "adv_dat_ins");
    r("Adv", &["NP_INS_H", "CONJW", "NP_DAT"], "adv_ins_dat");
    r("Adv", &["Adv0", "CONJW", "NP_INS"], "adv_ins_r");
    r("Adv", &["Adv0", "CONJW", "NP_DAT"], "adv_dat_r");
    r("Adv", &["NP_CONJNO", "Adv"], "adv_conj2o");
    r("Adv", &["NP_B", "CONJW", "ADVW"], "adv_np_l");
    r("Adv", &["NP_B", "CONJW", "Adv"], "adv_np_l");
    r("Elems", &[], "empty");
    r("Elems", &["Elems", "Elem"], "cons");
    r("Elem", &["NP_TOP"], "subj");
    r("Elem", &["NP_NOM"], "nom");
    r("Elem", &["NP_OBJ"], "obj");
    r("Elem", &["NP_DAT"], "dat");
    r("Elem", &["NP_FROM"], "from");
    r("Elem", &["NP_UNTIL"], "until");
    r("Elem", &["NP_INS"], "ins");
    r("Elem", &["NP_B"], "bare");
    r("Elem", &["NP_CONJN"], "com");
    r("Elem", &["NP_COM"], "com");
    r("Elem", &["NP_CONJNO"], "conjno_elem");
    r("Elem", &["Cond"], "id_elem");
    r("Elem", &["Exc"], "id_elem");
    r("Elem", &["Adv"], "adv_elem");
    r("Elem", &["ADVW"], "advw_elem");
    r("Elem", &["RelCl"], "relcl_elem");
    r("Cond0", &["NP_CONDW"], "cond");
    r("Cond0", &["Args", "CONDV"], "condv");
    r("Cond", &["NP_CONDW"], "cond");
    r("Cond", &["Args", "CONDV"], "condv");
    r("Cond", &["Cond0", "CONJW", "Cond"], "cond_conj");
    r("Cond", &["Adv0", "CONJW", "Cond"], "cond_conj");
    r("Cond", &["NP_B", "CONJW", "Cond"], "cond_conj");
    r("Cond", &["NP_INS_H", "CONJW", "Cond"], "cond_conj");
    r("Exc", &["Args", "EXCW"], "exc");
    r("Exc", &["RelCl", "EXCW"], "exc_rel");
    r("S", &["Elems"], "sentence");
    r("S", &["CONJW", "Elems"], "sentence_conjw");
    r("ITEM", &["NP_B"], "item_np");
    r("ITEM", &["Cond"], "item_cond");
    r("ITEM", &["Elems"], "item_elems");
    g
}

/// 의미 연산 번호(`_sem_op_and_tag`)와 붙는 꼬리표.
pub const OP_EMPTY: u8 = 0;
pub const OP_ID1: u8 = 1;
pub const OP_TAG1: u8 = 2;
pub const OP_TAG2: u8 = 3;
pub const OP_CONS: u8 = 4;
pub const OP_PRE_TAG: u8 = 5;
pub const OP_NP_HEAD: u8 = 6;
pub const OP_NP_CONJ: u8 = 7;
pub const OP_RELCL: u8 = 8;
pub const OP_ADV: u8 = 9;
pub const OP_CONDV: u8 = 10;
pub const OP_EXC: u8 = 11;
pub const OP_ADV_REL: u8 = 12;
pub const OP_EXC_REL: u8 = 13;
pub const OP_ADV_CONJ: u8 = 14;
pub const OP_ADV_INS_L: u8 = 15;
pub const OP_ADV_INS_R: u8 = 16;
pub const OP_COND_CONJ: u8 = 17;
pub const OP_ADV_NP_L: u8 = 18;
pub const OP_ADV_DAT_L: u8 = 19;
pub const OP_ADV_DAT_R: u8 = 20;
pub const OP_ADV_DAT_INS: u8 = 21;
pub const OP_ADV_INS_DAT: u8 = 22;
pub const OP_ID2: u8 = 23;
pub const OP_ADV_COM: u8 = 24;
pub const OP_NP_JOSA_CONJ: u8 = 25;
pub const OP_RELCL_CONJ: u8 = 26;
pub const OP_ADV_CONJ2O: u8 = 27;

fn sem_op_and_tag(name: &str) -> (u8, Option<String>) {
    match name {
        "empty" => (OP_EMPTY, None),
        "seq" | "id" | "id_elem" | "adv_elem" | "sentence" => (OP_ID1, None),
        "sentence_conjw" => (OP_ID2, None),
        _ if name.starts_with("arg_") => (OP_TAG1, Some(name[4..].to_string())),
        "advw" | "advw_elem" | "relcl_elem" => (OP_TAG1, Some("ADV".into())),
        "conjno_elem" => (OP_TAG1, Some("BARE".into())),
        "subj" | "nom" | "obj" | "dat" | "from" | "until" | "ins" | "bare" | "com" | "cond" => {
            (OP_TAG1, Some(name.to_uppercase()))
        }
        _ if name.starts_with("item_") => (OP_TAG1, Some(name.to_string())),
        "np_conj2" => (OP_TAG2, Some("and".into())),
        "np_conj2o" => (OP_TAG2, Some("or".into())),
        "cons" => (OP_CONS, None),
        "pre_gen" => (OP_PRE_TAG, Some("gen".into())),
        "pre_rel" => (OP_PRE_TAG, Some("rel".into())),
        "pre_adn" | "pre_n" | "pre_condn" => (OP_PRE_TAG, Some("adn".into())),
        "np_head" | "np_head_condn" => (OP_NP_HEAD, None),
        "np_conj" => (OP_NP_CONJ, None),
        "np_until_conj" => (OP_NP_JOSA_CONJ, Some("까지".into())),
        "np_from_conj" => (OP_NP_JOSA_CONJ, Some("부터".into())),
        "relcl" => (OP_RELCL, None),
        "relcl_conj" => (OP_RELCL_CONJ, None),
        "adv" => (OP_ADV, None),
        "condv" => (OP_CONDV, None),
        "exc" => (OP_EXC, None),
        "adv_rel" => (OP_ADV_REL, None),
        "exc_rel" => (OP_EXC_REL, None),
        "adv_conj" => (OP_ADV_CONJ, None),
        "adv_ins_l" => (OP_ADV_INS_L, None),
        "adv_ins_r" => (OP_ADV_INS_R, None),
        "adv_dat_l" => (OP_ADV_DAT_L, None),
        "adv_dat_r" => (OP_ADV_DAT_R, None),
        "adv_conj2o" => (OP_ADV_CONJ2O, None),
        "adv_dat_ins" => (OP_ADV_DAT_INS, None),
        "adv_ins_dat" => (OP_ADV_INS_DAT, None),
        "cond_conj" => (OP_COND_CONJ, None),
        "adv_np_l" => (OP_ADV_NP_L, None),
        "adv_com" => (OP_ADV_COM, None),
        _ => panic!("의미 함수 없음: {name}"),
    }
}

fn rule_cost(sem: &str) -> i32 {
    match sem {
        "bare" | "relcl_elem" | "conjno_elem" | "pre_condn" | "np_head_condn" => 2,
        "advw_elem" | "subj" | "nom" | "obj" | "dat" | "from" | "until" | "ins" | "com" | "adv_elem"
        | "id_elem" | "arg_B" | "cond_conj" | "adv_np_l" | "adv_dat_l" | "adv_dat_r" | "adv_dat_ins"
        | "adv_ins_dat" | "relcl_conj" | "adv_conj2o" => 1,
        _ => 0,
    }
}

pub struct Tables {
    pub grammar: Grammar,
    pub sym_id: HashMap<String, usize>,
    pub cost: Vec<i32>,
    pub op: Vec<u8>,
    pub tag: Vec<Option<String>>,
}

pub const K: usize = 12;

pub static TABLES: LazyLock<Tables> = LazyLock::new(build);

fn build() -> Tables {
    let g = rules();
    let nonterm: BTreeSet<&str> = g.iter().map(|r| r.lhs.as_str()).collect();
    let mut terms: BTreeSet<&str> = g.iter().flat_map(|r| r.rhs.iter().map(|x| x.as_str())).filter(|x| !nonterm.contains(x)).collect();
    terms.extend(PARTICLES.iter().map(|p| p.1));
    terms.extend([
        "CONJW", "N", "CONVW", "ADVW", "ADNW", "DET", "EXCW", "CONDW", "CONDW_N", "CONDV", "FROM", "UNTIL", "COM",
    ]);
    let all: Vec<&str> = terms.iter().chain(nonterm.iter()).copied().collect();
    let sym_id: HashMap<String, usize> = all.iter().enumerate().map(|(i, s)| (s.to_string(), i)).collect();
    // NULLABLE 고정점
    let mut nullable: BTreeSet<&str> = BTreeSet::new();
    loop {
        let mut ch = false;
        for r in &g {
            if !nullable.contains(r.lhs.as_str()) && r.rhs.iter().all(|x| nullable.contains(x.as_str())) {
                nullable.insert(&r.lhs);
                ch = true;
            }
        }
        if !ch {
            break;
        }
    }
    let (mut nt_mask, mut null_mask) = (0u64, 0u64);
    for nt in &nonterm {
        nt_mask |= 1 << sym_id[*nt];
        if nullable.contains(nt) {
            null_mask |= 1 << sym_id[*nt];
        }
    }
    let mk = |req: &dyn Fn(&Rl) -> u64| -> Vec<Rule> {
        g.iter().map(|r| Rule { lhs: sym_id[&r.lhs], rhs: r.rhs.iter().map(|x| sym_id[x]).collect(), req: req(r) }).collect()
    };
    let els = Some(sym_id["Elems"]);
    let args = Some(sym_id["Args"]);
    let limits = Limits { max_len: 128, ..Limits::default() };
    let tmp = Grammar::new(all.len(), nt_mask, null_mask, mk(&|_| 0), els, args, limits).expect("문법");
    let sr = ksem_earley::sym_req(&tmp);
    let grammar = Grammar::new(all.len(), nt_mask, null_mask,
        mk(&|r| r.rhs.iter().fold(0u64, |a, x| a | sr[sym_id[x]])), els, args, limits).expect("문법");
    let mut cost = vec![];
    let mut op = vec![];
    let mut tag = vec![];
    for r in &g {
        cost.push(rule_cost(&r.sem));
        let (o, t) = sem_op_and_tag(&r.sem);
        op.push(o);
        tag.push(t);
    }
    Tables { grammar, sym_id, cost, op, tag }
}

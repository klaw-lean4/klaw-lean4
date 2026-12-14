//! 법령이 아닌 원문(헌재결정례·판례·법령해석례·행정심판례·조약·별표·서식)을
//! `klaw-xml`의 `Law` 레코드 꼴로 바꾼다 (#258, #419).
//!
//! `ksem/kdocs.py`의 결정적 규칙을 Rust로 이식한 것으로, 판정은 하지 않고
//! 유형마다 읽는 칸과 원문 구조만 변환한다.

use crate::{artnum, strip, Art, Int, Item, Law, Para, Sub};
use regex::Regex;
use roxmltree::{Document, Node};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;
use std::sync::OnceLock;

pub const CASE: &[&str] = &["detc", "prec", "expc", "decc"];
pub const KINDS: &[&str] = &["detc", "prec", "expc", "decc", "trty", "licbyl"];
/// 93종 풀 스냅샷에 포함된 확장 비법령 결정·해석·위원회·사전컨설팅 타깃 (`--ext-docs` 및 `--doc <KIND>` 지원).
pub const EXT_KINDS: &[&str] = &[
    // 특별행정심판재결례 4종
    "ttSpecialDecc",
    "kmstSpecialDecc",
    "acrSpecialDecc",
    "adapSpecialDecc",
    // 중앙부처 1차 법령해석 39종
    "moelCgmExpc",
    "molitCgmExpc",
    "mofCgmExpc",
    "moisCgmExpc",
    "meCgmExpc",
    "kcsCgmExpc",
    "moeCgmExpc",
    "msitCgmExpc",
    "mpvaCgmExpc",
    "mndCgmExpc",
    "mafraCgmExpc",
    "mcstCgmExpc",
    "mojCgmExpc",
    "mohwCgmExpc",
    "motieCgmExpc",
    "mogefCgmExpc",
    "mofaCgmExpc",
    "mssCgmExpc",
    "mouCgmExpc",
    "molegCgmExpc",
    "mfdsCgmExpc",
    "mpmCgmExpc",
    "kmaCgmExpc",
    "khsCgmExpc",
    "rdaCgmExpc",
    "npaCgmExpc",
    "dapaCgmExpc",
    "mmaCgmExpc",
    "kfsCgmExpc",
    "nfaCgmExpc",
    "okaCgmExpc",
    "ppsCgmExpc",
    "kdcaCgmExpc",
    "kostatCgmExpc",
    "kipoCgmExpc",
    "kcgCgmExpc",
    "naaccCgmExpc",
    "moefCgmExpc",
    "ntsCgmExpc",
    // 위원회 결정문 12종
    "ppc",
    "eiac",
    "ftc",
    "acr",
    "fsc",
    "nlrc",
    "kcc",
    "iaciac",
    "oclt",
    "ecc",
    "sfc",
    "nhrck",
    // 감사원 사전컨설팅 의견서
    "baiPvcs",
];
pub const CASE_LEVEL: i64 = 9;
pub const SEC: i64 = 100_000_000;

pub fn is_valid_doc(kind: &str) -> bool {
    KINDS.contains(&kind) || EXT_KINDS.contains(&kind)
}

pub fn is_case_doc(kind: &str) -> bool {
    CASE.contains(&kind) || EXT_KINDS.contains(&kind)
}

fn kind_name(kind: &str) -> &'static str {
    match kind {
        "detc" => "헌재결정례",
        "prec" => "판례",
        "expc" => "법령해석례",
        "decc" => "행정심판례",
        "trty" => "조약",
        "licbyl" => "별표·서식",
        "ttSpecialDecc" => "조세심판재결례",
        "kmstSpecialDecc" => "해양안전심판재결례",
        "acrSpecialDecc" => "국민권익위특별행정심판례",
        "adapSpecialDecc" => "인사혁신처소청심사재결례",
        "baiPvcs" => "감사원사전컨설팅의견서",
        "ppc" => "개인정보보호위원회결정문",
        "eiac" => "고용보험심사위원회결정문",
        "ftc" => "공정거래위원회결정문",
        "acr" => "국민권익위원회결정문",
        "fsc" => "금융위원회결정문",
        "nlrc" => "노동위원회결정문",
        "kcc" => "방송통신위원회결정문",
        "iaciac" => "산업재해보상보험재심사위원회결정문",
        "oclt" => "중앙토지수용위원회결정문",
        "ecc" => "중앙환경분쟁조정위원회결정문",
        "sfc" => "증권선물위원회결정문",
        "nhrck" => "국가인권위원회결정문",
        k if k.ends_with("CgmExpc") => "중앙부처법령해석",
        _ => "",
    }
}

fn sec_code(name: &str) -> i64 {
    match name {
        "주문" => 1,
        "판결요지" => 2,
        "결정요지" => 3,
        "재결요지" => 4,
        "회답" => 5,
        "별표" => 6,
        "서식" => 7,
        "부록" => 8,
        _ => 8,
    }
}

struct CaseSpec {
    id_tags: &'static [&'static str],
    no_tags: &'static [&'static str],
    date_tags: &'static [&'static str],
    secs: &'static [(&'static str, &'static str)],
    whole: Option<&'static str>,
    skip: &'static [&'static str],
    extra: &'static [&'static str],
}

fn case_spec(kind: &str) -> Option<CaseSpec> {
    match kind {
        "detc" => Some(CaseSpec {
            id_tags: &["헌재결정례일련번호"],
            no_tags: &["사건번호"],
            date_tags: &["종국일자"],
            secs: &[("결정요지", "결정요지")],
            whole: Some("전문"),
            skip: &["판시사항", "전문", "심판대상조문"],
            extra: &["참조조문", "심판대상조문"],
        }),
        "prec" => Some(CaseSpec {
            id_tags: &["판례정보일련번호", "판례일련번호"],
            no_tags: &["사건번호"],
            date_tags: &["선고일자"],
            secs: &[("판결요지", "판결요지")],
            whole: Some("판례내용"),
            skip: &["판시사항", "판례내용"],
            extra: &["참조조문"],
        }),
        "expc" => Some(CaseSpec {
            id_tags: &["법령해석례일련번호"],
            no_tags: &["안건번호"],
            date_tags: &["해석일자"],
            secs: &[("회답", "회답")],
            whole: None,
            skip: &["질의요지", "이유"],
            extra: &["안건명", "질의요지"],
        }),
        "decc" => Some(CaseSpec {
            id_tags: &["행정심판례일련번호", "행정심판재결례일련번호"],
            no_tags: &["사건번호"],
            date_tags: &["의결일자"],
            secs: &[("재결요지", "재결요지"), ("주문", "주문")],
            whole: None,
            skip: &["청구취지", "이유"],
            extra: &[],
        }),
        k if k.ends_with("SpecialDecc") => Some(CaseSpec {
            id_tags: &["특별행정심판재결례일련번호"],
            no_tags: &["사건번호", "청구번호", "재결번호"],
            date_tags: &["의결일자", "처분일자"],
            secs: &[
                ("재결요지", "재결요지"),
                ("처분요지", "결정요지"),
                ("주문", "주문"),
            ],
            whole: None,
            skip: &["청구취지", "이유", "소청이유"],
            extra: &["사건명", "소청사례명", "관련법령", "관계법령"],
        }),
        k if k.ends_with("CgmExpc") => Some(CaseSpec {
            id_tags: &["법령해석일련번호"],
            no_tags: &["안건번호"],
            date_tags: &["해석일자", "등록일시"],
            secs: &[("회답", "회답")],
            whole: None,
            skip: &["질의요지", "이유"],
            extra: &["안건명", "질의요지", "관련법령"],
        }),
        "baiPvcs" => Some(CaseSpec {
            id_tags: &["감사원사전컨설팅의견서일련번호"],
            no_tags: &["접수번호"],
            date_tags: &["회답일자"],
            secs: &[
                ("요지", "결정요지"),
                ("검토결과", "회답"),
                ("종합의견", "회답"),
            ],
            whole: None,
            skip: &["개요"],
            extra: &["의견서명", "판단기준"],
        }),
        "ppc" | "eiac" | "ftc" | "acr" | "fsc" | "nlrc" | "kcc" | "iaciac" | "oclt" | "ecc"
        | "sfc" | "nhrck" => Some(CaseSpec {
            id_tags: &["결정문일련번호"],
            no_tags: &["사건번호", "안건번호", "의결번호", "의안번호", "결정번호"],
            date_tags: &["의결일자", "결정일자", "의결연월일", "의결일", "등록일"],
            secs: &[
                ("결정요지", "결정요지"),
                ("판정요지", "결정요지"),
                ("판단요지", "결정요지"),
                ("판정사항", "결정요지"),
                ("판단", "결정요지"),
                ("주요내용", "결정요지"),
                ("주문요지", "주문"),
                ("주문", "주문"),
                ("판정결과", "주문"),
                ("조치내용", "주문"),
            ],
            whole: Some("의결문"),
            skip: &["청구취지", "신청취지", "이유", "조치이유", "내용"],
            extra: &["사건명", "안건명", "제목", "사건", "민원표시", "관련규정"],
        }),
        _ => None,
    }
}

struct Rx {
    br: Regex,
    tag: Regex,
    jumun_start: Regex,
    jumun_end: Regex,
    head: Regex,
    old_ver: Regex,
    polite: Regex,
    su_neun: Regex,
    quoted_law: Regex,
    bare_law: Regex,
    table: Regex,
    block: Regex,
    sent: Regex,
    sent_end: Regex,
    word: Regex,
    word_end: Regex,
    word_start: Regex,
    mark: Regex,
    split_branch: Regex,
    trty_art: Regex,
    trty_para: Regex,
    trty_item: Regex,
    trty_sub: Regex,
    fam_tail: Regex,
    fam_space: Regex,
    decc_head_start: Regex,
    decc_result: Regex,
    decc_upper_org: Regex,
    decc_date_end: Regex,
    case_party_head: Regex,
    detc_party_tail: Regex,
    case_addr_line: Regex,
}

fn rx() -> &'static Rx {
    static RX: OnceLock<Rx> = OnceLock::new();
    RX.get_or_init(|| Rx {
        br: Regex::new(r"(?i)<br\s*/?>|</p>").unwrap(),
        tag: Regex::new(r"</?[A-Za-z][^>]*>").unwrap(),
        jumun_start: Regex::new(r"(?m)(?:[【\[]\s*주\s*문\s*[】\]]|^[ \t]*주\s{2,}문[ \t]*$)").unwrap(),
        jumun_end: Regex::new(r"(?m)(?:[【\[]\s*이\s*유\s*[】\]]|^[ \t]*이\s{2,}유[ \t]*$)").unwrap(),
        head: Regex::new(r"(?m)^[ \t]*(?:\[\d{1,2}\]|(?:[가-하]|\d{1,2})\.(?:[ \t]+|$))[ \t]*").unwrap(),
        old_ver: Regex::new(r"(?:^|[^가-힣])구\s*[「｢(]?\s*[가-힣]|(?:개정|폐지|제정)되기\s*(?:이\s*)?전|전의\s*것|종전의?\s").unwrap(),
        polite: Regex::new(r"([가-힣])니다([^가-힣]|$)").unwrap(),
        su_neun: Regex::new(r"수는 (없다|있다)").unwrap(),
        quoted_law: Regex::new(r"[「｢]([^」｣]{2,80})[」｣]").unwrap(),
        bare_law: Regex::new(r"([가-힣][가-힣0-9ㆍ·\s]{1,40}?(?:기본법|특별법|특별조치법|시행령|시행규칙|법률|법|규칙|규정|조례|헌법))(?:\s+제\s*\d+\s*조)").unwrap(),
        table: Regex::new(r"[─-╿]").unwrap(),
        block: Regex::new(r"^\s*(?:\d{1,2}\.(?:[^0-9]|$)|[가-하]\.|\d{1,2}\)|[가-하]\)|\(\d{1,2}\)|\([가-하]\)|[①-⑳※■◦○●□·∙\-*<\[]|비\s*고)").unwrap(),
        sent: Regex::new(r"다\s*(?:\.|$)").unwrap(),
        sent_end: Regex::new(r"다\.\s*$").unwrap(),
        word: Regex::new(r"[가-힣]+").unwrap(),
        word_end: Regex::new(r"[가-힣]+$").unwrap(),
        word_start: Regex::new(r"^[가-힣]+").unwrap(),
        mark: Regex::new(r"^\s*(?:\d{1,2}\.(?:[^0-9]|$)|[가-하]\.|\d{1,2}\)|[가-하]\)|\(\d{1,2}\)|\([가-하]\)|[※■◦○●□·∙*])\s*").unwrap(),
        split_branch: Regex::new(r"(제\s?\d+조의)\s+(\d{1,2}(?:제\d|\s?(?:에|및|와|의|ㆍ|·|,|\))))").unwrap(),
        trty_art: Regex::new(r"(?m)^[ \t]*제\s*(\d{1,3})\s*조(?:의\s*(\d{1,2}))?(?:\s*\[[^\]]*\]|\s*\([^)]*\))?[ \t]*").unwrap(),
        trty_para: Regex::new(r"(?m)^[ \t]*(\d{1,2})\.\s+").unwrap(),
        trty_item: Regex::new(r"(?m)^[ \t]*(?:[가-하]\.|\([a-zA-Z가-하]\)|\(\d{1,2}\)|[a-zA-Z]\))\s+").unwrap(),
        trty_sub: Regex::new(r"(?m)^[ \t]*\((\d{1,2}|[ivxIVX]{1,4})\)\s+").unwrap(),
        fam_tail: Regex::new(r"(?:시행령|시행규칙)$").unwrap(),
        fam_space: Regex::new(r"\s+").unwrap(),
        decc_head_start: Regex::new(r"^(?:사\s*건\s*명|사\s*건\s*번\s*호|사\s*건)\s+").unwrap(),
        decc_result: Regex::new(r"재결결과\s+(?:일부\s*인용|각하[·ㆍ/]기각|기각|인용|각하|취하|기타|각하·인용)(?:\s+|$)").unwrap(),
        decc_upper_org: Regex::new(r"(?:직근상급기관|처분청|피청구인)\s+\S+\s+").unwrap(),
        decc_date_end: Regex::new(r"재결일자\s+\d{4}[-.]\s*\d{1,2}[-.]\s*\d{1,2}\.?(?:\s+|$)").unwrap(),
        case_party_head: Regex::new(r"^(?:청\s*구\s*인|피\s*청\s*구\s*인|대\s*리\s*인|선정대표자|제청법원|제청신청인|참\s*가\s*인|재결일자)(?:\s|:|$)").unwrap(),
        detc_party_tail: Regex::new(r"(?:\.\s+|\n)\s*(?:청\s*구\s*인|제청법원|제청신청인)(?:\s|:)").unwrap(),
        case_addr_line: Regex::new(r"(?:서울특별시|부산광역시|대구광역시|인천광역시|광주광역시|대전광역시|울산광역시|세종특별자치시|경기도|강원도|강원특별자치도|충청북도|충청남도|전라북도|전북특별자치도|전라남도|경상북도|경상남도|제주특별자치도)\s+\S+").unwrap(),
    })
}

fn hex_sha256(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut s = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(s, "{:02x}", b);
    }
    s
}

/// HTML 줄바꿈은 `\n`으로, 나머지 태그는 공백으로 지운다.
pub fn plain(text: &str) -> String {
    let r = rx();
    let s = r.br.replace_all(text, "\n");
    let s = r.tag.replace_all(&s, " ");
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&nbsp;", " ")
        .replace("&quot;", "\"")
        .replace("&amp;", "&")
}

/// 높임말 종결(`…할 수 없습니다`)을 평서형(`…할 수 없다`)으로 바꾼다.
pub fn plain_style(text: &str) -> String {
    let r = rx();
    let base = text.replace("않습니다", "않는다");
    let s = r.polite.replace_all(&base, |caps: &regex::Captures| {
        let ch = caps[1].chars().next().unwrap();
        let tail = &caps[2];
        if ch == '습' {
            return format!("다{tail}");
        }
        let code = ch as u32;
        if !(0xAC00..=0xD7A3).contains(&code) {
            return caps[0].to_string();
        }
        if (code - 0xAC00) % 28 != 17 {
            return caps[0].to_string();
        }
        let replaced = if ch == '입' || ch == '닙' {
            char::from_u32(code - 17).unwrap_or(ch)
        } else {
            char::from_u32(code - 13).unwrap_or(ch)
        };
        format!("{replaced}다{tail}")
    });
    r.su_neun.replace_all(&s, "수 $1").into_owned()
}

/// 문단 머리(`[1]`, `가.`, `1.`)로 나눈 글 덩어리.
pub fn blocks(text: &str) -> Vec<String> {
    let r = rx();
    let mut cuts: Vec<usize> = r.head.find_iter(text).map(|m| m.start()).collect();
    if cuts.is_empty() || cuts[0] > 0 {
        cuts.insert(0, 0);
    }
    let mut out = Vec::new();
    for i in 0..cuts.len() {
        let a = cuts[i];
        let b = if i + 1 < cuts.len() { cuts[i + 1] } else { text.len() };
        let chunk = &text[a..b];
        let stripped = r.head.replace(chunk, "");
        let joined = stripped.split_whitespace().collect::<Vec<_>>().join(" ");
        if !joined.is_empty() {
            out.push(joined);
        }
    }
    out
}

/// 본문에서 주문 구간만 추출한다. 이유 머리가 뒤따를 때만 읽는다.
pub fn jumun(text: &str) -> String {
    let r = rx();
    let Some(start) = r.jumun_start.find(text) else {
        return String::new();
    };
    let rest = &text[start.end()..];
    let Some(end) = r.jumun_end.find(rest) else {
        return String::new();
    };
    rest[..end.start()].trim().to_string()
}

/// 8자리 날짜(`YYYYMMDD`) 추출.
fn doc_date(raw: &str) -> String {
    let digits: String = raw.chars().filter(|c| c.is_ascii_digit()).collect();
    if digits.len() >= 8 {
        digits[..8].to_string()
    } else {
        String::new()
    }
}

/// 법령명 정규화 가족 키 (`ksemcheck.family_key`와 동일).
fn family_key(name: &str) -> String {
    let r = rx();
    let n = r.fam_space.replace_all(name.trim(), "");
    let n = r.fam_tail.replace(&n, "");
    n.into_owned()
}

/// 법령 위계 번호 (`ksemcheck.level_of`와 동일).
fn level_of(kind: &str, name: &str) -> i64 {
    if name == "대한민국헌법" || kind == "헌법" {
        return 0;
    }
    match kind {
        "법률" => 1,
        "대통령령" => 2,
        "총리령" | "부령" => 3,
        "훈령" | "예규" | "고시" | "행정규칙" | "대법원규칙" | "헌법재판소규칙" | "국회규칙" | "중앙선거관리위원회규칙" => 4,
        "조례" => 5,
        "규칙" => 6,
        _ => {
            if name.ends_with("시행령") {
                2
            } else if name.ends_with("시행규칙") {
                3
            } else if name.ends_with("조례") {
                5
            } else if name.ends_with("규칙") {
                6
            } else if name.ends_with("법") || name.ends_with("법률") {
                1
            } else {
                4
            }
        }
    }
}

fn tag_text_joined(root: Node, tag: &str) -> String {
    let mut parts = Vec::new();
    for n in root.descendants() {
        if n.is_element() && n.tag_name().name() == tag {
            if let Some(t) = n.text() {
                if !t.trim().is_empty() {
                    parts.push(t);
                }
            }
        }
    }
    parts.join("\n")
}

fn first_tag_text(root: Node, tag: &str) -> String {
    for n in root.descendants() {
        if n.is_element() && n.tag_name().name() == tag {
            if let Some(t) = n.text() {
                let s = t.trim();
                if !s.is_empty() {
                    return s.to_string();
                }
            }
        }
    }
    String::new()
}

fn child_text(parent: Node, tag: &str) -> String {
    for ch in parent.children() {
        if ch.is_element() && ch.tag_name().name() == tag {
            return ch.text().map(strip).unwrap_or("").to_string();
        }
    }
    String::new()
}

fn cited_names(text: &str) -> BTreeSet<String> {
    let r = rx();
    let mut out = BTreeSet::new();
    for caps in r.quoted_law.captures_iter(text) {
        let nm = caps[1].trim();
        if !nm.is_empty() {
            out.insert(nm.to_string());
        }
    }
    for caps in r.bare_law.captures_iter(text) {
        let nm = caps[1].trim();
        if !nm.is_empty() {
            out.insert(nm.to_string());
        }
    }
    out
}

fn make_section(sec_name: &str, paras: Vec<String>, num: i64, title: String, no_sem: bool) -> Art {
    let code = sec_code(sec_name) * SEC + num;
    let ps = paras
        .into_iter()
        .enumerate()
        .map(|(i, text)| Para {
            no: Int::Small((i + 1) as i64),
            text,
            items: vec![],
            deleted: false,
        })
        .collect();
    let art_text = if no_sem { title.clone() } else { String::new() };
    Art {
        code: Int::Small(code),
        title,
        text: art_text,
        deleted: false,
        paras: ps,
        effective: Some(String::new()),
        note_date: None,
        note_detc: vec![],
        fine_text: None,
        no_sem,
    }
}

fn base_doc_law(path: &str, sha256: String, doc: &str) -> Law {
    let file = Path::new(path)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string());
    Law {
        file,
        sha256,
        id: String::new(),
        name: String::new(),
        kind: String::new(),
        effective: String::new(),
        org: String::new(),
        articles: vec![],
        amendment: String::new(),
        roundtrip_checked: 0,
        roundtrip_ok: 0,
        structure: "doc",
        eff_clause: None,
        addendum: String::new(),
        addendum_date: String::new(),
        base_date: String::new(),
        add_signals: None,
        annex_known: false,
        annexes: vec![],
        expiry: crate::expiry::Expiry::empty(),
        context: false,
        doc: Some(doc.to_string()),
        doc_date: None,
        old_version: None,
        own_name: None,
        level: None,
        case_atom: None,
        fams: None,
        fam: None,
        ratified: None,
        doc_stats: None,
    }
}

fn first_nonempty_joined(root: Node, tags: &[&str]) -> String {
    for &t in tags {
        let v = tag_text_joined(root, t);
        let trimmed = v.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    String::new()
}

/// 판결·결정·재결 블록에서 비규범 사건표/당사자 인적사항 헤더를 제거한다.
fn has_pred_end(s: &str) -> bool {
    let t = s.trim_end_matches([' ', '.', '"', '\'', '”', '’', '」', '』']);
    t.ends_with('다') || t.ends_with('라') || t.ends_with('함') || t.ends_with('됨') || t.ends_with('음') || t.ends_with('임') || t.ends_with("사례")
}

fn clean_case_blocks(kind: &str, raw_blocks: Vec<String>) -> Vec<String> {
    let r = rx();
    let mut out = Vec::with_capacity(raw_blocks.len());
    for blk in raw_blocks {
        let mut s = blk.trim();
        if s.is_empty() {
            continue;
        }
        if kind == "decc" && r.decc_head_start.is_match(s) {
            if let Some(m) = r.decc_result.find(s) {
                s = s[m.end()..].trim();
                if r.decc_head_start.is_match(s) {
                    if let Some(m2) = r.decc_upper_org.find_iter(s).last() {
                        s = s[m2.end()..].trim();
                    }
                }
            } else if let Some(m) = r.decc_date_end.find(s) {
                s = s[m.end()..].trim();
            } else if !has_pred_end(s) {
                continue;
            }
        }
        if s.is_empty() {
            continue;
        }
        if kind == "detc" {
            if let Some(m) = r.detc_party_tail.find(s) {
                let tail = s[m.start() + 1..].trim();
                if !has_pred_end(tail) {
                    s = s[..m.start() + 1].trim();
                }
            }
        }
        if s.is_empty() {
            continue;
        }
        if (kind == "decc" || kind == "detc") && !has_pred_end(s) {
            if r.case_party_head.is_match(s) || (r.case_addr_line.is_match(s) && s.split_whitespace().count() <= 20) {
                continue;
            }
        }
        out.push(s.to_string());
    }
    out
}

fn is_trty_heading(s: &str) -> bool {
    let t = s.trim();
    if t.is_empty() || t.split_whitespace().count() > 12 {
        return false;
    }
    if t.ends_with('.') || t.ends_with('。') || has_pred_end(t) || t.ends_with(" 것") {
        return false;
    }
    true
}

fn parse_trty_items(pchunk: &str, it_matches: &[regex::Captures<'_>], r: &Rx) -> (String, Vec<Item>) {
    let head = pchunk[..it_matches[0].get(0).unwrap().start()]
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let mut its = Vec::new();
    for k in 0..it_matches.len() {
        let im = it_matches[k].get(0).unwrap();
        let i_end = if k + 1 < it_matches.len() {
            it_matches[k + 1].get(0).unwrap().start()
        } else {
            pchunk.len()
        };
        let ichunk = pchunk[im.end()..i_end].trim();
        let sub_matches: Vec<_> = r.trty_sub.captures_iter(ichunk).collect();
        let (itext, subs) = if sub_matches.is_empty() {
            (ichunk.split_whitespace().collect::<Vec<_>>().join(" "), vec![])
        } else {
            let ihead = ichunk[..sub_matches[0].get(0).unwrap().start()]
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            let mut sbs = Vec::new();
            for l in 0..sub_matches.len() {
                let sm = sub_matches[l].get(0).unwrap();
                let s_end = if l + 1 < sub_matches.len() {
                    sub_matches[l + 1].get(0).unwrap().start()
                } else {
                    ichunk.len()
                };
                let stext = ichunk[sm.end()..s_end]
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ");
                sbs.push(Sub { no: Int::Small((l + 1) as i64), text: stext });
            }
            (ihead, sbs)
        };
        its.push(Item {
            no: Int::Small(((k + 1) as i64) * 1000),
            text: itext,
            subs,
        });
    }
    (head, its)
}

fn parse_case(kind: &str, root: Node, path: &str, sha: String) -> Option<Law> {
    let spec = case_spec(kind)?;
    let did = first_nonempty_joined(root, spec.id_tags);
    if did.is_empty() {
        return None;
    }
    let no = first_nonempty_joined(root, spec.no_tags);
    let mut arts = Vec::new();
    let mut st: BTreeMap<String, i64> = BTreeMap::new();
    let mut emitted_sec_codes: BTreeSet<i64> = BTreeSet::new();

    for &(tag, sec_name) in spec.secs {
        let sc = sec_code(sec_name);
        if emitted_sec_codes.contains(&sc) {
            continue;
        }
        let t = plain_style(&plain(&tag_text_joined(root, tag)));
        if !t.trim().is_empty() {
            let blks = clean_case_blocks(kind, blocks(&t));
            if !blks.is_empty() {
                emitted_sec_codes.insert(sc);
                arts.push(make_section(sec_name, blks, 0, String::new(), false));
            }
        }
    }
    if let Some(whole_tag) = spec.whole {
        if !emitted_sec_codes.contains(&sec_code("주문")) {
            let full = plain(&tag_text_joined(root, whole_tag));
            let j = jumun(&full);
            if !j.is_empty() {
                let jblks = clean_case_blocks(kind, blocks(&j));
                if !jblks.is_empty() {
                    arts.push(make_section("주문", jblks, 0, String::new(), false));
                }
            } else if !full.trim().is_empty() {
                *st.entry("noOrder".to_string()).or_insert(0) += 1;
            }
        }
    }
    for &tag in spec.skip {
        let present = if !tag_text_joined(root, tag).trim().is_empty() { 1 } else { 0 };
        *st.entry(format!("skipped:{tag}")).or_insert(0) += present;
    }

    let said = arts
        .iter()
        .flat_map(|a| a.paras.iter().map(|p| p.text.as_str()))
        .collect::<Vec<_>>()
        .join("\n");
    let refs = plain(
        &spec
            .extra
            .iter()
            .map(|t| tag_text_joined(root, t))
            .collect::<Vec<_>>()
            .join("\n"),
    );
    let mut names = cited_names(&said);
    names.extend(cited_names(&refs));
    let fams: Vec<String> = names
        .into_iter()
        .map(|n| family_key(&n))
        .filter(|k| !k.is_empty())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();

    let combined = format!("{said}\n{refs}");
    let old_ver = rx().old_ver.is_match(&combined);
    let dt = doc_date(&first_nonempty_joined(root, spec.date_tags));
    let kname = kind_name(kind);
    let display_no = if no.is_empty() { &did } else { &no };

    let mut law = base_doc_law(path, sha, kind);
    law.id = format!("{}{}", kind.to_uppercase(), did);
    law.name = format!("{kname} {display_no}");
    law.kind = kname.to_string();
    law.articles = arts;
    law.doc_date = Some(dt);
    law.old_version = Some(old_ver);
    law.own_name = Some(String::new());
    law.level = Some(CASE_LEVEL);
    law.case_atom = Some(format!("사안: {kname} {no} ({did})"));
    law.fams = Some(fams);
    law.doc_stats = Some(st);
    Some(law)
}

fn parse_trty_articles(raw_body: &str) -> (Vec<Art>, bool) {
    let r = rx();
    let body = if let Some(start) = raw_body.find("[본문]") {
        let rest = &raw_body[start + "[본문]".len()..];
        if let Some(end) = rest.find("[/본문]") {
            &rest[..end]
        } else {
            rest
        }
    } else {
        raw_body
    };
    let mut heads: Vec<(usize, usize, i64)> = Vec::new();
    for caps in r.trty_art.captures_iter(body) {
        let m = caps.get(0).unwrap();
        let main_n: i64 = caps[1].parse().unwrap_or(0);
        let sub_n: i64 = caps.get(2).and_then(|g| g.as_str().parse().ok()).unwrap_or(0);
        if main_n <= 0 {
            continue;
        }
        let code = main_n * 1000 + sub_n;
        if let Some(&(_, _, prev_code)) = heads.last() {
            if code <= prev_code {
                continue;
            }
        }
        heads.push((m.start(), m.end(), code));
    }
    if heads.is_empty() {
        return (vec![], false);
    }
    let mut arts = Vec::new();
    let mut mains: Vec<i64> = Vec::new();
    for i in 0..heads.len() {
        let (_, start, code) = heads[i];
        if code % 1000 == 0 {
            mains.push(code / 1000);
        }
        let end = if i + 1 < heads.len() { heads[i + 1].0 } else { body.len() };
        let chunk = body[start..end].trim();
        let mut paras = Vec::new();
        let p_matches: Vec<_> = r.trty_para.captures_iter(chunk).collect();
        if p_matches.is_empty() {
            let mut lines = chunk.lines().map(str::trim).filter(|l| !l.is_empty());
            let first = lines.next().unwrap_or("");
            let rest_str = lines.collect::<Vec<_>>().join("\n");
            let (title, body_part) = if !rest_str.is_empty() && is_trty_heading(first) {
                (first.to_string(), rest_str)
            } else if rest_str.is_empty() && is_trty_heading(first) {
                (first.to_string(), String::new())
            } else {
                (String::new(), chunk.to_string())
            };
            let it_matches: Vec<_> = r.trty_item.captures_iter(&body_part).collect();
            let (art_text, art_paras) = if it_matches.is_empty() {
                (body_part.split_whitespace().collect::<Vec<_>>().join(" "), vec![])
            } else {
                let (head, its) = parse_trty_items(&body_part, &it_matches, r);
                (String::new(), vec![Para { no: Int::Small(1), text: head, items: its, deleted: false }])
            };
            arts.push(Art {
                code: Int::Small(code),
                title,
                text: art_text,
                deleted: false,
                paras: art_paras,
                effective: Some(String::new()),
                note_date: None,
                note_detc: vec![],
                fine_text: None,
                no_sem: false,
            });
        } else {
            let lead = chunk[..p_matches[0].get(0).unwrap().start()]
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            let (art_title, art_text) = if is_trty_heading(&lead) {
                (lead, String::new())
            } else {
                (String::new(), lead)
            };
            for j in 0..p_matches.len() {
                let pc = &p_matches[j];
                let pm = pc.get(0).unwrap();
                let pno: i64 = pc[1].parse().unwrap_or((j + 1) as i64);
                let p_end = if j + 1 < p_matches.len() {
                    p_matches[j + 1].get(0).unwrap().start()
                } else {
                    chunk.len()
                };
                let pchunk = chunk[pm.end()..p_end].trim();
                let it_matches: Vec<_> = r.trty_item.captures_iter(pchunk).collect();
                let (ptext, items) = if it_matches.is_empty() {
                    (pchunk.split_whitespace().collect::<Vec<_>>().join(" "), vec![])
                } else {
                    parse_trty_items(pchunk, &it_matches, r)
                };
                paras.push(Para {
                    no: Int::Small(pno),
                    text: ptext,
                    items,
                    deleted: false,
                });
            }
            arts.push(Art {
                code: Int::Small(code),
                title: art_title,
                text: art_text,
                deleted: false,
                paras,
                effective: Some(String::new()),
                note_date: None,
                note_detc: vec![],
                fine_text: None,
                no_sem: false,
            });
        }
    }
    let contiguous = mains.len() >= 3
        && mains.iter().enumerate().all(|(i, &m)| m == (i as i64) + 1);
    (arts, contiguous)
}

fn parse_trty(root: Node, path: &str, sha: String) -> Option<Law> {
    let tid = {
        let a = first_tag_text(root, "조약일련번호");
        if a.is_empty() { first_tag_text(root, "조약ID") } else { a }
    };
    if tid.is_empty() {
        return None;
    }
    let name = first_tag_text(root, "조약명_한글");
    let no = first_tag_text(root, "조약번호");
    let eff = doc_date(&first_tag_text(root, "발효일자"));
    let rat_raw = first_tag_text(root, "국회비준동의여부").to_ascii_uppercase();
    let ratified = if rat_raw == "Y" || rat_raw == "N" { rat_raw } else { String::new() };
    let content = tag_text_joined(root, "조약내용");
    let (parsed_arts, contiguous) = parse_trty_articles(&content);
    let arts = if contiguous { parsed_arts } else { vec![] };

    let mut st: BTreeMap<String, i64> = BTreeMap::new();
    if !contiguous {
        st.insert("noArticles".to_string(), 1);
    }
    let rat_key = if ratified.is_empty() { "unknown" } else { ratified.as_str() };
    st.insert(format!("ratified:{rat_key}"), 1);

    let mut law = base_doc_law(path, sha, "trty");
    law.id = format!("TRTY{tid}");
    law.name = if name.is_empty() { format!("조약 {no}") } else { name };
    law.kind = "조약".to_string();
    law.effective = eff.clone();
    law.articles = arts;
    law.doc_date = Some(eff);
    law.old_version = Some(false);
    law.level = Some(1);
    law.fam = Some(format!("조약{tid}"));
    law.ratified = Some(ratified);
    law.doc_stats = Some(st);
    Some(law)
}

fn vocabulary(texts: &[String]) -> HashMap<String, usize> {
    let r = rx();
    let mut out = HashMap::new();
    for t in texts {
        for line in t.split('\n') {
            let ws: Vec<&str> = r.word.find_iter(line).map(|m| m.as_str()).collect();
            if ws.len() >= 3 {
                for &w in &ws[1..ws.len() - 1] {
                    *out.entry(w.to_string()).or_insert(0) += 1;
                }
            }
        }
    }
    out
}

fn join_wrapped(lines: &[&str], vocab: &HashMap<String, usize>) -> String {
    let r = rx();
    let mut out = lines[0].trim().to_string();
    for &ln in &lines[1..] {
        let ln = ln.trim();
        let glue = match (r.word_end.find(&out), r.word_start.find(ln)) {
            (Some(a), Some(b)) => {
                let mut joined = String::with_capacity(a.as_str().len() + b.as_str().len());
                joined.push_str(a.as_str());
                joined.push_str(b.as_str());
                vocab.contains_key(&joined)
            }
            _ => false,
        };
        if !glue {
            out.push(' ');
        }
        out.push_str(ln);
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn annex_blocks(text: &str, vocab: &HashMap<String, usize>, st: &mut BTreeMap<String, i64>) -> Vec<String> {
    let r = rx();
    let mut cur: Vec<&str> = Vec::new();
    let mut out = Vec::new();
    let flush = |cur: &mut Vec<&str>, out: &mut Vec<String>, st: &mut BTreeMap<String, i64>| {
        if !cur.is_empty() {
            let joined = join_wrapped(cur, vocab);
            let unmark = r.mark.replace(&joined, "");
            let fixed = r.split_branch.replace_all(&unmark, "$1$2");
            if r.sent.is_match(&fixed) {
                out.push(fixed.into_owned());
            } else {
                *st.entry("notSentence".to_string()).or_insert(0) += 1;
            }
            cur.clear();
        }
    };
    for line in text.split('\n') {
        if line.trim().is_empty() {
            continue;
        }
        if r.table.is_match(line) {
            flush(&mut cur, &mut out, st);
            *st.entry("tableLines".to_string()).or_insert(0) += 1;
            continue;
        }
        if r.block.is_match(line) {
            flush(&mut cur, &mut out, st);
        }
        cur.push(line);
        if r.sent_end.is_match(line) {
            flush(&mut cur, &mut out, st);
        }
    }
    flush(&mut cur, &mut out, st);
    out
}

fn parse_licbyl(root: Node, path: &str, sha: String) -> Option<Law> {
    let lid = first_tag_text(root, "법령ID");
    let name = first_tag_text(root, "법령명_한글");
    if lid.is_empty() || name.is_empty() {
        return None;
    }
    let kind = first_tag_text(root, "법종구분");
    let eff = first_tag_text(root, "시행일자");
    let units: Vec<Node> = root
        .descendants()
        .filter(|n| n.is_element() && n.tag_name().name() == "별표단위")
        .collect();
    if units.is_empty() {
        return None;
    }
    let mut texts: Vec<String> = units.iter().map(|&u| child_text(u, "별표내용")).collect();
    let mut vocab_src = texts.clone();
    for tag in ["조문내용", "항내용", "호내용", "목내용"] {
        for n in root.descendants() {
            if n.is_element() && n.tag_name().name() == tag {
                if let Some(t) = n.text() {
                    if !t.is_empty() {
                        vocab_src.push(t.to_string());
                    }
                }
            }
        }
    }
    let vocab = vocabulary(&vocab_src);
    let mut arts = Vec::new();
    let mut st: BTreeMap<String, i64> = BTreeMap::new();
    for (u, t) in units.into_iter().zip(texts.drain(..)) {
        let sec = match child_text(u, "별표구분").as_str() {
            "별표" => "별표",
            "서식" | "별지" => "서식",
            _ => "부록",
        };
        *st.entry(sec.to_string()).or_insert(0) += 1;
        let bs = annex_blocks(&t, &vocab, &mut st);
        let bno = child_text(u, "별표번호");
        let bsub = child_text(u, "별표가지번호");
        let num = artnum(if bno.is_empty() { "0" } else { &bno }, &bsub)
            .ok()
            .and_then(|v| match v {
                Int::Small(x) => Some(x),
                Int::Big(_) => None,
            })
            .unwrap_or(0);
        let title = child_text(u, "별표제목");
        arts.push(make_section(sec, bs, num, title, true));
    }

    let mut law = base_doc_law(path, sha, "licbyl");
    law.id = format!("BYL{lid}");
    law.name = format!("{name} 별표·서식");
    law.kind = kind.clone();
    law.effective = eff.clone();
    law.articles = arts;
    law.doc_date = Some(eff);
    law.old_version = Some(false);
    law.own_name = Some(name.clone());
    law.level = Some(level_of(&kind, &name));
    law.fam = Some(family_key(&name));
    law.doc_stats = Some(st);
    Some(law)
}

/// 비법령 XML 하나를 `Law` 레코드로 바꾼다. 해당 유형 문서가 아니거나 별표가 없으면 `Ok(None)`.
pub fn parse_doc_xml(path: &str, doc: &str) -> Result<Option<Law>, String> {
    if !is_valid_doc(doc) {
        return Err(format!("알 수 없는 문서 유형: {doc}"));
    }
    let raw = std::fs::read(path).map_err(|e| format!("{path}: {e}"))?;
    let sha = hex_sha256(&raw);
    let xml = match std::str::from_utf8(&raw) {
        Ok(s) => s.to_string(),
        Err(_) => {
            let (cow, _, _) = encoding_rs::EUC_KR.decode(&raw);
            cow.into_owned()
        }
    };
    let parsed = Document::parse(&xml).map_err(|e| format!("{path}: XML 오류: {e}"))?;
    let root = parsed.root_element();
    let res = if is_case_doc(doc) {
        parse_case(doc, root, path, sha)
    } else if doc == "trty" {
        parse_trty(root, path, sha)
    } else {
        parse_licbyl(root, path, sha)
    };
    Ok(res)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_plain_style() {
        assert_eq!(plain_style("허가할 수 없습니다."), "허가할 수 없다.");
        assert_eq!(plain_style("그러하지 않습니다."), "그러하지 않는다.");
        assert_eq!(plain_style("해당하는 것입니다."), "해당하는 것이다.");
        assert_eq!(plain_style("포함됩니다."), "포함된다.");
        assert_eq!(plain_style("인정할 수는 없다."), "인정할 수 없다.");
    }

    #[test]
    fn test_blocks_and_jumun() {
        let j = jumun("【주 문】\n1. 상고를 기각한다.\n2. 비용은 원고가 부담한다.\n【이 유】\n본문");
        assert!(j.contains("상고를 기각한다."));
        let bs = blocks(&j);
        assert_eq!(bs, vec!["상고를 기각한다.", "비용은 원고가 부담한다."]);
    }

    #[test]
    fn test_parse_all_six_kinds() {
        let dir = std::env::temp_dir().join(format!("klaw_kdocs_test_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);

        let samples: &[(&str, &str)] = &[
            ("detc", "<DetcService><헌재결정례일련번호>101</헌재결정례일련번호><사건번호>2020헌마1</사건번호><종국일자>20220101</종국일자><결정요지>국가는 기본권을 보장하여야 한다.</결정요지><전문>【주 문】\n심판청구를 기각한다.\n【이 유】\n본문</전문><참조조문>「헌법」 제10조</참조조문></DetcService>"),
            ("prec", "<PrecService><판례정보일련번호>202</판례정보일련번호><사건번호>2021다1234</사건번호><선고일자>20220501</선고일자><판결요지>임대인은 보증금을 반환하여야 합니다.</판결요지><판례내용>【주 문】\n상고를 기각한다.\n【이 유】\n이유</판례내용><참조조문>「민법」 제618조</참조조문></PrecService>"),
            ("expc", "<ExpcService><법령해석례일련번호>303</법령해석례일련번호><안건번호>22-0001</안건번호><해석일자>20220601</해석일자><회답>신청인은 서류를 제출하여야 합니다.</회답><질의요지>「건축법」 제11조 관련</질의요지></ExpcService>"),
            ("decc", "<DeccService><행정심판례일련번호>404</행정심판례일련번호><사건번호>2022-0010</사건번호><의결일자>20220701</의결일자><재결요지>처분청은 처분을 취소하여야 한다.</재결요지><주문>피청구인의 처분을 취소한다.</주문></DeccService>"),
            ("trty", "<TrtyService><조약일련번호>505</조약일련번호><조약명_한글>테스트 조약</조약명_한글><조약번호>제1호</조약번호><발효일자>20200101</발효일자><국회비준동의여부>Y</국회비준동의여부><조약내용>[본문]\n제1조 당사국은 협력하여야 한다.\n제2조 당사국은 정보를 교환하여야 한다.\n제3조 이 조약은 발효한다.\n[/본문]</조약내용></TrtyService>"),
            ("licbyl", "<법령><기본정보><법령ID>606</법령ID><법령명_한글>테스트법 시행규칙</법령명_한글><법종구분>부령</법종구분><시행일자>20230101</시행일자></기본정보><별표><별표단위><별표구분>별표</별표구분><별표번호>0001</별표번호><별표가지번호>00</별표가지번호><별표제목>기준표(제3조 관련)</별표제목><별표내용>1. 사업자는 안전기준을 준수하여야 한다.</별표내용></별표단위></별표></법령>"),
        ];

        for (kind, xml) in samples {
            let p = dir.join(format!("{kind}.xml"));
            std::fs::write(&p, xml).unwrap();
            let law = parse_doc_xml(p.to_str().unwrap(), kind)
                .unwrap()
                .expect("should parse");
            assert_eq!(law.doc.as_deref(), Some(*kind));
            assert!(!law.articles.is_empty(), "{kind} should have articles");
            if *kind == "licbyl" {
                assert!(law.articles[0].no_sem);
                assert_eq!(law.own_name.as_deref(), Some("테스트법 시행규칙"));
            }
            if *kind == "prec" {
                assert!(law.articles[0].paras[0].text.contains("반환하여야 한다."));
            }
        }

        // 확장 93종 스냅샷 비법령 4대 계열(SpecialDecc, CgmExpc, 위원회, 감사원 사전컨설팅) 검증
        let ext_samples: &[(&str, &str)] = &[
            ("ttSpecialDecc", "<SpecialDeccService><특별행정심판재결례일련번호>2040</특별행정심판재결례일련번호><청구번호>조심2024지1</청구번호><의결일자>2025.02.24</의결일자><재결요지>처분청은 과세처분을 취소하여야 합니다.</재결요지><주문>심판청구를 기각한다.</주문><관련법령>「지방세법」 제10조</관련법령></SpecialDeccService>"),
            ("moelCgmExpc", "<CgmExpcService><법령해석일련번호>30970</법령해석일련번호><안건번호>산안-990</안건번호><해석일자>20211022</해석일자><회답>사업주는 안전모를 지급하여야 합니다.</회답><관련법령>「산업안전보건법」 제38조</관련법령></CgmExpcService>"),
            ("nlrc", "<NlrcService><결정문일련번호>39265</결정문일련번호><사건번호>2024부해10</사건번호><등록일>20241101</등록일><판정요지>사용자는 근로자를 복직시켜야 한다.</판정요지><판정결과>구제신청을 인용한다.</판정결과></NlrcService>"),
            ("baiPvcs", "<BaiPvcsService><감사원사전컨설팅의견서일련번호>80</감사원사전컨설팅의견서일련번호><접수번호>23-56</접수번호><회답일자>20240108</회답일자><요지>교육청은 보조금을 지급할 수 있습니다.</요지><검토결과>「평생교육법」 제31조에 따라 지급하여야 한다.</검토결과></BaiPvcsService>"),
        ];
        for (kind, xml) in ext_samples {
            let p = dir.join(format!("{kind}.xml"));
            std::fs::write(&p, xml).unwrap();
            let law = parse_doc_xml(p.to_str().unwrap(), kind)
                .unwrap()
                .expect("ext doc should parse");
            assert_eq!(law.doc.as_deref(), Some(*kind));
            assert!(!law.articles.is_empty(), "{kind} should produce articles");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_clean_case_blocks_and_trty_items() {
        let decc = clean_case_blocks(
            "decc",
            vec![
                "사건명 처분 취소청구 사건번호 2022-001 재결일자 2022. 1. 1. 재결결과 기각 처분청의 처분은 적법하다.".into(),
                "재결일자 2022. 11. 22".into(),
            ],
        );
        assert_eq!(decc, vec!["처분청의 처분은 적법하다."]);

        let detc = clean_case_blocks(
            "detc",
            vec![
                "법률은 헌법에 위반되지 아니한다. 청 구 인 김 ○ 룡 대리인 변호사 김 창 국".into(),
                "청 구 인 박 ○ 오 대리인 변호사 정 미 화".into(),
            ],
        );
        assert_eq!(detc, vec!["법률은 헌법에 위반되지 아니한다."]);

        let trty_body = "[본문]\n제1조\n일반규정\n(a) 당사국의 영역\n(b) 선박의 등록\n제2조\n최종규정\n1. 이 협정은 서명한 날부터 발효한다.\n[/본문]";
        let (arts, _) = parse_trty_articles(trty_body);
        assert_eq!(arts.len(), 2);
        assert_eq!(arts[0].title, "일반규정");
        assert_eq!(arts[0].paras.len(), 1);
        assert_eq!(arts[0].paras[0].items.len(), 2);
        assert_eq!(arts[1].title, "최종규정");
        assert_eq!(arts[1].text, "");
    }
}

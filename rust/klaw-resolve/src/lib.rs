//! `ksem/klawc.py` 2단계 `resolve(laws, jobs)` 와 `annex_refs(laws)` 의 Rust 포팅.
//!
//! 파이썬과 같은 입력에서 `refs`, `deleg`, `junyong` (와 `annex`) 목록의 원소 순서, dict 키 순서, 값, 형이 같다.
//! 위치 계산은 파이썬처럼 글자(코드포인트) 단위로 한다. 정규식의 `\s`, `\d` 는 파이썬 표(klaw-xml `py`)로 바꿔 넣고,
//! 뒤보기·앞보기는 손으로 옮겼다(README "함정").

pub mod relpi;

use klaw_xml::py::{decimal_class, is_space, norm, space_class, strip, Int};
use regex::{Captures, Regex};
use serde::de::{Deserializer, Error as _};
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

// ------------------------------------------------------------ 입력 (parse_law_xml 의 dict 에서 쓰는 칸만)

/// 법령 dict 의 정수. 파이썬 int 는 크기 제한이 없으므로 i64 를 넘으면 10진 문자열을 함께 든다.
/// 판정에는 `v`(넘으면 i64::MAX 로 포화)를 쓰고, 출력과 같음 비교에는 원래 값을 쓴다.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct PInt {
    pub v: i64,
    pub big: Option<Box<str>>,
}

impl PInt {
    pub fn small(v: i64) -> PInt {
        PInt { v, big: None }
    }
    fn write(&self, out: &mut String) {
        match &self.big {
            Some(s) => out.push_str(s),
            None => out.push_str(&self.v.to_string()),
        }
    }
}

impl<'de> Deserialize<'de> for PInt {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        // 숫자 토큰을 그대로 받는다(i64 를 넘는 값도 자릿수 그대로)
        let raw: &serde_json::value::RawValue = Deserialize::deserialize(d)?;
        let s = raw.get();
        if let Ok(v) = s.parse::<i64>() {
            return Ok(PInt::small(v));
        }
        if !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) {
            Ok(PInt { v: i64::MAX, big: Some(s.into()) })
        } else {
            Err(D::Error::custom(format!("정수가 아닌 번호: {}", s)))
        }
    }
}

#[derive(Deserialize)]
pub struct Sub {
    #[serde(default)]
    pub text: String,
}

#[derive(Deserialize)]
pub struct Item {
    pub no: PInt,
    pub text: String,
    #[serde(default)]
    pub subs: Vec<Sub>,
}

#[derive(Deserialize)]
pub struct Para {
    pub no: PInt,
    pub text: String,
    #[serde(default)]
    pub deleted: bool,
    pub items: Vec<Item>,
}

#[derive(Deserialize)]
pub struct Art {
    pub code: PInt,
    pub text: String,
    #[serde(default)]
    pub deleted: bool,
    pub paras: Vec<Para>,
    #[serde(default)]
    pub own_name: Option<String>,
}

#[derive(Deserialize)]
pub struct Law {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub doc: String,
    #[serde(default)]
    pub own_name: Option<String>,
    #[serde(default)]
    pub org: String,
    #[serde(default)]
    pub context: bool,
    #[serde(default)]
    pub annex_known: bool,
    #[serde(default)]
    pub alias_text: String,
    pub articles: Vec<Art>,
}

/// 문맥(1차 읽기)에 필요한 칸만.
#[derive(Deserialize)]
pub struct ArtHead {
    pub code: PInt,
    #[serde(default)]
    pub deleted: bool,
}

#[derive(Deserialize)]
pub struct LawHead {
    pub id: String,
    #[serde(default)]
    pub kind: String,
    pub name: String,
    #[serde(default)]
    pub org: String,
    #[serde(default)]
    pub context: bool,
    pub articles: Vec<ArtHead>,
}

/// klaw-xml parse 의 한 줄 `{"file", "law", "err"}`.
#[derive(Deserialize)]
pub struct Wrapped<L> {
    pub law: Option<L>,
    #[serde(default)]
    pub err: Option<String>,
}

// ------------------------------------------------------------ 문맥 (모든 법령이 함께 읽는다)

/// `resolve` 의 `(byname_id, live_labels, dup_names, fold_index(byname_id))`.
/// `add` 로 모두 넣은 뒤 `finish` 를 불러야 `fold_id` 가 찬다.
#[derive(Default)]
pub struct Ctx {
    /// norm(이름) → id. 비문맥(`!context`) 문서가 있으면 문맥(`context`) 문서가 덮어쓰지 못한다 (#496).
    pub byname_id: HashMap<String, String>,
    /// id → 삭제되지 않은 조의 코드 (오름차순, 중복 없음). i64 를 넘는 코드는 범위 확장에 뽑힐 수 없으므로 뺀다.
    pub live_labels: HashMap<String, Vec<i64>>,
    pub dup_names: HashSet<String>,
    /// `fold_index(byname_id)`: name_key → id. 서로 다른 id 가 같은 키를 쓰면 넣지 않는다 (#179)
    pub fold_id: HashMap<String, String>,
    /// 이름이 같은 문서가 여럿이고 기관/지자체(org)가 있는 경우 (#239)
    pub byname_orgs: HashMap<String, Vec<(String, String)>>,
    byname_all: HashMap<String, Vec<(String, String)>>,
    raw_entries: Vec<(String, String, String, bool)>,
    non_ctx_names: HashSet<String>,
}

impl Ctx {
    pub fn add(&mut self, l: &LawHead) {
        let n = norm(&l.name);
        if !l.context {
            self.non_ctx_names.insert(n.clone());
            self.byname_id.insert(n.clone(), l.id.clone());
        } else if !self.non_ctx_names.contains(&n) {
            self.byname_id.insert(n.clone(), l.id.clone());
        }
        self.raw_entries.push((n, l.id.clone(), l.org.clone(), l.context));
        let mut codes: Vec<i64> = l.articles.iter().filter(|a| !a.deleted && a.code.big.is_none()).map(|a| a.code.v).collect();
        if let Some(existing) = self.live_labels.get_mut(&l.id) {
            existing.extend(codes);
            existing.sort_unstable();
            existing.dedup();
            existing.shrink_to_fit();
        } else {
            codes.sort_unstable();
            codes.dedup();
            codes.shrink_to_fit();
            self.live_labels.insert(l.id.clone(), codes);
        }
    }

    /// `fold_index(byname_id)`. 파이썬은 키마다 id 목록을 모아 `len(set(v)) == 1` 일 때만 남긴다.
    /// 남는 키의 id 는 하나뿐이므로 byname_id 를 도는 순서와 상관없다.
    pub fn finish(&mut self) {
        let mut non_ctx_name_orgs: HashSet<(String, String)> = HashSet::new();
        for (n, _, org, is_ctx) in &self.raw_entries {
            if !*is_ctx {
                non_ctx_name_orgs.insert((n.clone(), org.clone()));
            }
        }
        self.byname_all.clear();
        self.dup_names.clear();
        let mut seen: HashMap<String, u32> = HashMap::new();
        for (n, id, org, is_ctx) in &self.raw_entries {
            // 동일 (법령명, 기관)에 비문맥 대상 문서가 이미 있으면 문맥의 구 현행본은 그림자이므로 제외한다 (#496).
            if *is_ctx && non_ctx_name_orgs.contains(&(n.clone(), org.clone())) {
                continue;
            }
            let c = seen.entry(n.clone()).or_insert(0);
            *c += 1;
            if *c > 1 {
                self.dup_names.insert(n.clone());
            }
            self.byname_all.entry(n.clone()).or_default().push((id.clone(), org.clone()));
        }
        self.byname_orgs = self
            .byname_all
            .iter()
            .filter(|(_, v)| v.len() > 1 && v.iter().any(|(_, o)| !o.is_empty()))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let mut g: HashMap<String, Option<&String>> = HashMap::new();
        for (n, i) in &self.byname_id {
            g.entry(name_key(n))
                .and_modify(|v| {
                    if v.map_or(false, |x| x != i) {
                        *v = None;
                    }
                })
                .or_insert(Some(i));
        }
        self.fold_id = g.into_iter().filter_map(|(k, v)| v.map(|i| (k, i.clone()))).collect();
        for n in self.byname_orgs.keys() {
            self.fold_id.remove(&name_key(n));
        }
    }

    /// `lookup_law(byname_id, fold_id, name, src_org, byname_orgs)`: 정확한 이름이 먼저, 없으면 가운뎃점을 맞춘 키. 빈 이름은 None.
    pub fn lookup_law(&self, name: &str) -> Option<&String> {
        self.lookup_law_for(name, "")
    }

    pub fn lookup_law_for(&self, name: &str, src_org: &str) -> Option<&String> {
        if name.is_empty() {
            return None;
        }
        if let Some(cands) = self.byname_orgs.get(name) {
            let mut found: Option<&String> = None;
            for (i, o) in cands {
                if !src_org.is_empty() && o == src_org {
                    if found.is_some() {
                        return None;
                    }
                    found = Some(i);
                }
            }
            return found;
        }
        self.byname_id.get(name).or_else(|| self.fold_id.get(&name_key(name)))
    }
}

/// `name_key(s)`: `norm(s).translate(_DOTS_FOLD)`. 가운뎃점 · (U+00B7), ・ (U+30FB), ‧ (U+2027) 을 ㆍ (U+318D) 로 (#179)
pub fn name_key(s: &str) -> String {
    norm(s)
        .chars()
        .map(|c| match c {
            '\u{00B7}' | '\u{30FB}' | '\u{2027}' => '\u{318D}',
            c => c,
        })
        .collect()
}

// ------------------------------------------------------------ 정규식

/// 파이썬 패턴의 `\s`, `\d` 를 파이썬 표의 문자 클래스로 바꾼다. 패턴에서 `\s`, `\d` 는 클래스 밖에만 쓴다.
fn pyre(pat: &str) -> Regex {
    static CL: OnceLock<(String, String)> = OnceLock::new();
    let (sp, dc) = CL.get_or_init(|| (format!("[{}]", space_class()), format!("[{}]", decimal_class())));
    let mut out = String::new();
    let mut it = pat.chars();
    while let Some(c) = it.next() {
        if c == '\\' {
            match it.next() {
                Some('s') => out.push_str(sp),
                Some('d') => out.push_str(dc),
                Some(o) => {
                    out.push('\\');
                    out.push(o);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    Regex::new(&out).unwrap_or_else(|e| panic!("{}: {}", pat, e))
}

macro_rules! rx {
    ($name:ident, $pat:expr) => {
        fn $name() -> &'static Regex {
            static R: OnceLock<Regex> = OnceLock::new();
            R.get_or_init(|| pyre($pat))
        }
    };
}

// CITE: 파이썬의 두 뒤보기 `(?<![가-힣])` 는 뺐다. 그 갈래로 맞으면 바로 앞 글자를 보고, 한글이면 한 글자 뒤에서 다시 찾는다(cite_iter).
// 가지번호·조문 제목 괄호·항·호·목은 공백·중첩/전각 괄호·경계 가드 처리를 위해 cite_iter 에서 이어 파싱한다 (#632).
// 복합 상대 하위법령 인용(이 법 시행령·법 시행규칙·같은 영 시행규칙·*부령 등)도 rel 갈래에서 함께 잡는다 (#579).
rx!(cite_rx, r"(?:「(?P<law>[^」]{1,80})」\s*(?:\([^)]{0,80}\)\s*)?(?:중\s*)?|(?P<rel>같은\s?법\s?시행(?:령|규칙)|이\s?법\s?시행(?:령|규칙)|법\s?시행(?:령|규칙)|같은\s?영\s?시행규칙|영\s?시행규칙|같은\s?법|이\s?(?:법|영|규칙|조례)|같은\s?영|같은\s?규칙|[가-힣]+부령|(?:법|영|규칙|조례))\s*(?:중\s*)?)?제\s*(?P<a>\d+)\s*조");
rx!(art_cite_in_paren_rx, r"제\s*\d+\s*조");
rx!(
    deleg_chain_rx,
    r"((?:대통령령|총리령|[가-힣]*부령|조례|규칙|고시|훈령|예규|지침)(?:\s*(?:또는|및|이나|나|와|과|,|ㆍ|·)\s*(?:대통령령|총리령|[가-힣]*부령|조례|규칙|고시|훈령|예규|지침))*)(?:\s*(?:별표\s*\d+(?:\s*의\s*\d+)?|별지\s*제\s*\d+\s*호(?:\s*의\s*\d+)?\s*서식))?(?:으로|로|이|가|에서)\s*정(?:한다|하는|할|하여|하되|하고|하며|하도록)"
);
rx!(deleg_tok_rx, r"대통령령|총리령|[가-힣]*부령|조례|규칙|고시|훈령|예규|지침");
rx!(
    deleg_notice_rx,
    r"(?:장관|처장|청장|위원장|위원회|원장|총장|도지사|시장|군수|구청장)(?:이|가)?\s*정하여\s*고시(?:한다|하는|할|하여|하되|하고|하며|하도록)"
);
rx!(junyong_obj_rx, r"^(?:\s|제\d+조(?:의\d+)?|제\d+항|제\d+호(?:의\d+)?|제\d+목|부터|까지|및|또는|와|과|ㆍ|·|,|각\s*호|의|규정|전단|후단|본문|단서|중|\([^()]*\)|「[^」]*」|같은\s*법|이\s*법)*(?:을|를)?\s*(?:각각\s*)?준용한다");
rx!(sub_rx, r#"["“]([^"”]{1,30})["”](?:은|는)\s*["“]([^"”]{1,30})["”](?:으로|로)"#);
rx!(jun_this_case_rx, r"^준용한다\.?\s*이\s*경우");
rx!(lawname_rx, r"「([^」]{1,80})」");
// `$` 는 search(text, pos, endpos) 의 endpos 에서 맞는다: 창을 잘라 `\z` 로 둔다. 끝이 `\s*` 라 `$` 의 "끝 줄바꿈 앞" 도 같다
rx!(quoted_paren_rx, r"「([^」]{1,80})」\s*[（(]\s*\z");
rx!(paren_arts_rx, r"^\s*제\d+조(?:의\d+)?(?:\s*(?:,|·|ㆍ|및|또는|그리고)\s*제\d+조(?:의\d+)?)*\s*(?:,|·|ㆍ|및|또는|그리고)?\s*\z");
rx!(paren_in_cite_rx, r"」\s*\(([^()]{1,40})\)");
rx!(paren_art_rx, r"제(\d+)조(?:의(\d+))?");
rx!(rel_paren_rx, r"((?:같은\s?법\s?시행(?:령|규칙))|(?:이\s?법\s?시행(?:령|규칙))|(?:법\s?시행(?:령|규칙))|(?:같은\s?영\s?시행규칙)|(?:영\s?시행규칙)|(?:같은\s?법)|(?:이\s?(?:법|영|규칙|조례))|(?:같은\s?영)|(?:같은\s?규칙))\s*[（(]\s*\z");
#[cfg(test)]
rx!(quoted_rx, r#""[^"\n]{1,200}?"|“[^“”]{1,200}?”|‘[^‘’]{1,200}?’"#);
#[cfg(test)]
rx!(amend_note_rx, r"\[[^\]]{0,80}(?:종전|본조신설|이동|전문개정|제목개정)[^\]]{0,80}\]|<[^>]{0,60}(?:개정|신설|이동)[^>]{0,60}>");
rx!(alt_bare_rx, r"([가-힣ㆍ·]{2,}(?:법|법률|령|규칙))\s*제\d+조");
rx!(kor_word_rx, r"[가-힣ㆍ·]+");
// 개정문(타법/본법 개정 지시문)만 가리고, 일반 본문·판례의 '(법률 제...호로 일부개정된 것)' 등은 보존한다 (#557).
rx!(amend_text_rx, r"다음과\s*같이\s*개정한다|(?:을|를)\s*다음과\s*같이\s*(?:한다|신설한다|삭제한다)|(?:일부|전부)개정한다");
rx!(amend_tail_rx, r"일부개정법률\s*\z|개정법률\s*\z");
rx!(ext_law_rx, r"(?:(?:^|[^가-힣])[가-힣ㆍ·]{2,}(?:법|법률|령|규칙|규정|의정서|협약|협정|헌장|정관|세칙|지침|요령)|(?:^|[^가-힣])(?:학칙|강령))\s*\z");
rx!(self_doc_tail_rx, r"(?:^|[^가-힣])(?:이|본)\s*(?:법|영|규칙|조례|요령|지침|규정|세칙|강령|학칙|협약|협정|조약|의정서|규약|헌장|약정)(?:의)?\s*\z");
rx!(alias_paren_tail_rx, r"\s*[\(（]\s*이하[^)）]{0,60}[\)）]\s*(?:중\s*)?\z");
rx!(frag_tok_rx, r"본문|단서|전단|후단|각\s?호\s?외의\s?부분|\s*\([^)]{0,80}\)");
rx!(sent_da_split_rx, r"다\.\s");
rx!(rel_tok_rx, r"(?:같은|이|동)\s?(?:조|항|호)|제\s*\d+\s*(?:항|호)(?:\s*의\s*\d+)?|[가나다라마바사아자차카타파하]\s*목|\s*\([^)]{0,80}\)|\(|전단|후단|본문|단서|각\s?호\s?외의\s?부분|각\s?(?:호|목|항)|의\s?규정");

/// `REL_TOK.sub("", s)`: `(?:같은|이|동)\s?(?:조|항|호)(?![가-힣])` 의 부정 앞보기를 손으로 확인한다 (#193).
fn strip_rel_toks(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut pos = 0;
    while pos < s.len() {
        let Some(m) = rel_tok_rx().find(&s[pos..]) else {
            out.push_str(&s[pos..]);
            break;
        };
        let ms = pos + m.start();
        let me = pos + m.end();
        let txt = &s[ms..me];
        let is_same = (txt.starts_with("같은") || txt.starts_with('이') || txt.starts_with('동'))
            && (txt.ends_with('조') || txt.ends_with('항') || txt.ends_with('호'));
        if is_same && s[me..].chars().next().is_some_and(|c| ('가'..='힣').contains(&c)) {
            let next_c = s[ms..].chars().next().unwrap().len_utf8();
            out.push_str(&s[pos..ms + next_c]);
            pos = ms + next_c;
        } else {
            out.push_str(&s[pos..ms]);
            pos = me;
        }
    }
    out
}

rx!(
    alias_clause_rx,
    r#"[\(（]\s*이하(?:\s*(?:이\s*(?:조|항|장|절|관|편|법|영|규칙|조례))?에서(?:는)?)?\s*(?:["“'‘「『]([^"”'’」』\n]{1,20})["”'’」』]\s*(?:이)?라|([가-힣A-Za-z0-9ㆍ·]{1,20}?)(?:이라|라))\s*(?:한다|함)"#
);
rx!(alias_mid_paren_rx, r"(?:\([^)]{0,40}\)|（[^）]{0,40}）)\s*\z");
rx!(
    addenda_before_rx,
    r"부칙\s*(?:(?:<[^>]{0,120}>|〈[^〉]{0,120}〉|\[[^\]]{0,120}\]|\([^)]{0,120}\)|（[^）]{0,120}）)\s*)*(?:(?:법률|대통령령|총리령|[가-힣]{1,12}부령|부령|조례|규칙)?\s*제\s*\d+\s*호(?:\s*,\s*\d{4}\.\s*\d{1,2}\.\s*\d{1,2}\.?)?\s*)?\z"
);
rx!(list_gap_rx, r"^\s*(?:(?:및|또는|·|ㆍ|,|부터|까지|에서|내지|와|과|이나|나|그리고)\s*){0,6}\z");
rx!(not_rel_before_rx, r"(?:같은\s?표|비고|전조|전항|전호|별표\s*\d+(?:의\d+)?|부칙|별지|별표|서식|법률|령|규칙|고시|훈령|예규|조례|공고|지침|규정|결정|사건|등록|허가|면허|번호)\s*\z");
rx!(broken_name_rx, r"(?:법|법률|령|규칙|규정|조례)\s*[?？」｣』\u{fffd}]+\s*\z");
rx!(treaty_kind_rx, r"협약|협정|조약|의정서|규약|헌장|약정");
rx!(this_treaty_tail_rx, r"(?:이|본)\s?(협약|협정|조약|의정서|규약|헌장|약정)(?:의)?\s*\z");
rx!(other_treaty_tail_rx, r"(?:협약|협정|조약|의정서|규약|헌장|규정|규칙|부속서|결의|선언)(?:\s*[0-9가-힣A-Z]{1,3})?(?:의)?\s*\z");
rx!(old_before_rx, r"(?:종전|개정\s?전)(?:의|에)?\s*\z");
rx!(old_after_rx, r"^[^.()]{0,20}\([^)]{0,80}(?:개정|폐지|삭제)(?:되|하)?기?\s?전");
rx!(garbled_branch_rx, r"의\s?\d+\z");
// ANNEX_A/B 의 앞 `(?<![가-힣])` 도 cite 와 같은 방법으로 옮긴다
rx!(annex_a_rx, r"별표\s*(\d+)(?:\s*의\s*(\d+))?");
rx!(annex_b_rx, r"별지\s*제\s*(\d+)\s*호(?:\s*의\s*(\d+))?\s*서식");
rx!(annex_other_rx, r"(?:법률|법|령|영|규칙|조례|규정|」)\s*\z");
rx!(sub_annex_prefix_rx, r"(대통령령|총리령|[가-힣]*부령|조례|규칙)\s*\z");
rx!(sub_annex_deleg_tail_rx, r"^\s*(?:으로|로|에서)\s*정(?:한다|하는|할|하여|하되|하고|하며|하도록)");
rx!(annex_after_cite_rx, r"(?:법|영|령|규칙|조례)\s*제\d+조(?:의\d+)?(?:\s*제\d+항)?(?:\s*제\d+호)?\s*(?:및|또는|,|·)?\s*\z");

const QUOTED_PAREN_WIN: usize = 80 + 3 + 7;
const REL_PAREN_WIN: usize = 24;

fn is_hangul(c: char) -> bool {
    ('가'..='힣').contains(&c)
}

// ------------------------------------------------------------ 글자 단위 위치

/// 문자열과 글자 → 바이트 자리표. 파이썬의 `s[a:b]`, `m.start()` 는 글자 단위다.
struct T<'a> {
    s: &'a str,
    b: Vec<usize>,
}

impl<'a> T<'a> {
    fn new(s: &'a str) -> T<'a> {
        let mut b: Vec<usize> = s.char_indices().map(|(i, _)| i).collect();
        b.push(s.len());
        T { s, b }
    }
    fn n(&self) -> usize {
        self.b.len() - 1
    }
    /// `s[a:e]` (파이썬처럼 범위를 넘으면 자른다)
    fn sl(&self, a: usize, e: usize) -> &'a str {
        let n = self.n();
        let (a, e) = (a.min(n), e.min(n));
        if a >= e {
            return "";
        }
        &self.s[self.b[a]..self.b[e]]
    }
    fn ci(&self, byte: usize) -> usize {
        self.b.binary_search(&byte).expect("글자 경계")
    }
    fn byte(&self, c: usize) -> usize {
        self.b[c.min(self.n())]
    }
}

fn nchars(s: &str) -> usize {
    s.chars().count()
}

/// 10진 숫자 문자열(파이썬 `\d+`) → int. 아주 큰 값은 포화한다(그런 값은 모두 범위 검사에서 걸러진다).
fn dnum(s: &str) -> i64 {
    let mut v: i64 = 0;
    for c in s.chars() {
        let d = klaw_xml::py::decimal_value(c).unwrap_or(0) as i64;
        v = v.saturating_mul(10).saturating_add(d);
    }
    v
}

/// `artnum(no, branch)` (포화)
fn artnum(no: &str, br: Option<&str>) -> i64 {
    dnum(no).saturating_mul(1000).saturating_add(br.map_or(0, dnum))
}

fn ganada_index(s: &str) -> i64 {
    let c = s.chars().next().unwrap();
    relpi::GANADA.chars().position(|g| g == c).unwrap() as i64
}

// ------------------------------------------------------------ 작은 함수들

/// `AMEND_NOTE` 의 한 갈래가 맞는가: 여는 괄호 뒤 내용 `[^닫음]{0,lim}` + 낱말 + `[^닫음]{0,lim}` (내용에 닫는 괄호는 없다).
fn note_ok(content: &[char], kws: &[&[char]], lim: usize) -> bool {
    for k in 0..=content.len().min(lim) {
        for kw in kws {
            if content.len() >= k + kw.len() && &content[k..k + kw.len()] == *kw && content.len() - k - kw.len() <= lim {
                return true;
            }
        }
    }
    false
}

/// `mask_quotes(text)`.
///
/// 정규식 두 개(AMEND_NOTE, QUOTED)를 손으로 옮겼다. 반복 상한({0,80}, {1,200}?)이 있는 유니코드 부정 클래스는
/// regex 의 DFA 를 크게 만들어 느리다. 두 패턴 모두 내용에 닫는 글자가 올 수 없으므로 여는 글자 다음의 첫 닫는 글자에서
/// 맞춤이 끝난다. 그 길이와 낱말 자리만 보면 파이썬 re.sub 의 결과와 같다(시험 `mask_same_as_regex`).
pub fn mask_quotes(text: &str) -> String {
    let has_note = text.contains('[') || text.contains('<');
    let has_q = text.contains('"') || text.contains('“') || text.contains('‘');
    if !has_note && !has_q {
        return text.to_string();
    }
    let mut c: Vec<char> = text.chars().collect();
    let n = c.len();
    if has_note {
        const K1: &[&[char]] = &[&['종', '전'], &['본', '조', '신', '설'], &['이', '동'], &['전', '문', '개', '정'], &['제', '목', '개', '정']];
        const K2: &[&[char]] = &[&['개', '정'], &['신', '설'], &['이', '동']];
        let mut p = 0;
        while p < n {
            let (close, kws, lim) = match c[p] {
                '[' => (']', K1, 80),
                '<' => ('>', K2, 60),
                _ => {
                    p += 1;
                    continue;
                }
            };
            let lim_scan = (p + 2 + 2 * lim + 4).min(n);
            match c[p + 1..lim_scan].iter().position(|&x| x == close) {
                Some(off) if note_ok(&c[p + 1..p + 1 + off], kws, lim) => {
                    let q = p + 1 + off;
                    for x in &mut c[p..=q] {
                        *x = ' ';
                    }
                    p = q + 1;
                }
                _ => p += 1,
            }
        }
    }
    if has_q {
        let mut p = 0;
        while p < n {
            let (stop1, stop2, close) = match c[p] {
                '"' => ('"', '\n', '"'),
                '“' => ('“', '”', '”'),
                '‘' => ('‘', '’', '’'),
                _ => {
                    p += 1;
                    continue;
                }
            };
            let lim_scan = (p + 202).min(n);
            match c[p + 1..lim_scan].iter().position(|&x| x == stop1 || x == stop2) {
                Some(off) if off >= 1 && c[p + 1 + off] == close => {
                    let q = p + 1 + off;
                    for x in &mut c[p + 1..q] {
                        *x = ' ';
                    }
                    p = q + 1;
                }
                _ => p += 1,
            }
        }
    }
    c.into_iter().collect()
}

#[cfg(test)]
fn mask_quotes_regex(text: &str) -> String {
    let t = amend_note_rx().replace_all(text, |c: &Captures| " ".repeat(nchars(&c[0])));
    quoted_rx()
        .replace_all(&t, |c: &Captures| {
            let g = &c[0];
            let mut s = String::new();
            s.push(g.chars().next().unwrap());
            s.push_str(&" ".repeat(nchars(g) - 2));
            s.push(g.chars().last().unwrap());
            s
        })
        .into_owned()
}

/// `parse_subs(seg)`
fn parse_subs(seg: &str) -> Vec<[String; 2]> {
    let rest = match seg.find("준용한다") {
        Some(i) => &seg[i..],
        None => "",
    };
    if !jun_this_case_rx().is_match(rest) {
        return vec![];
    }
    let Some(k) = rest.find("본다") else { return vec![] };
    let head = &rest[..k + "본다".len()];
    sub_rx()
        .captures_iter(head)
        .map(|c| [strip(&c[1]).to_string(), strip(&c[2]).to_string()])
        .collect()
}

/// `parent_names(name)` (#579: 복합 상대 하위법령 인용과 *부령 매핑 확장)
fn parent_names(name: &str) -> HashMap<&'static str, String> {
    let n = norm(name);
    let mut out = HashMap::new();
    let cut = |k: usize| -> String {
        let v: Vec<char> = n.chars().collect();
        v[..v.len() - k].iter().collect()
    };
    if n.ends_with("시행령") {
        let base = cut(3);
        let rule = base.clone() + "시행규칙";
        out.insert("법", base);
        out.insert("이법시행규칙", rule.clone());
        out.insert("법시행규칙", rule.clone());
        out.insert("영시행규칙", rule.clone());
        out.insert("규칙", rule.clone());
        out.insert("부령", rule);
    }
    if n.ends_with("조례시행규칙") {
        out.insert("조례", cut(4));
    } else if n.ends_with("시행규칙") {
        let base = cut(4);
        let dec = base.clone() + "시행령";
        out.insert("영", dec.clone());
        out.insert("이법시행령", dec.clone());
        out.insert("법시행령", dec);
        out.insert("법", base);
    } else if (n.ends_with("법") || n.ends_with("법률")) && !n.ends_with("헌법") {
        let dec = n.clone() + "시행령";
        let rule = n.clone() + "시행규칙";
        out.insert("이법시행령", dec.clone());
        out.insert("법시행령", dec);
        out.insert("이법시행규칙", rule.clone());
        out.insert("법시행규칙", rule.clone());
        out.insert("부령", rule);
    }
    out
}

/// 비정형 하위법령(`공무원보수규정`, `고시` 등)의 상위 모법을 명시 약칭 또는 제1조 유일 모법에서 추론한다 (#579).
fn infer_nonstandard_parents(
    l: &Law,
    aliases: &HashMap<String, String>,
    ctx: &Ctx,
) -> HashMap<&'static str, String> {
    let mut out = HashMap::new();
    let own = norm(&l.name);
    if own.ends_with("법") || own.ends_with("법률") || own.ends_with("헌법") || own.ends_with("조례") {
        return out;
    }
    let mut base: Option<String> = aliases
        .get("법")
        .filter(|nm| ends_any(nm, LAW_ONLY_SUF))
        .cloned();
    if base.is_none() {
        let mut cands: Vec<String> = Vec::new();
        for a in &l.articles {
            if a.deleted || a.code.v != 1000 {
                continue;
            }
            let mut body = a.text.clone();
            for p in &a.paras {
                if !p.deleted {
                    body.push(' ');
                    body.push_str(&p.text);
                }
            }
            for c in lawname_rx().captures_iter(&body) {
                let nm = norm(&c[1]);
                if ends_any(&nm, LAW_ONLY_SUF) && !nm.ends_with("헌법") && !cands.contains(&nm) {
                    cands.push(nm);
                }
            }
            if cands.is_empty() {
                // 낫표가 없을 때는 ctx에 존재하는 bare 법령명을 제1조 본문에서 찾는다.
                for mm in kor_word_rx().find_iter(&body) {
                    let w = norm(mm.as_str());
                    if w.chars().count() >= 3
                        && ends_any(&w, LAW_ONLY_SUF)
                        && !w.ends_with("헌법")
                        && ctx.lookup_law_for(&w, &l.org).is_some()
                        && !cands.contains(&w)
                    {
                        cands.push(w);
                    }
                }
            }
        }
        // 복수 모법이 걸리면 고르지 않는다 (AGENTS.md 3절).
        if cands.len() == 1 {
            base = cands.into_iter().next();
        }
    }
    if let Some(b) = base {
        let dec = b.clone() + "시행령";
        let rule = b.clone() + "시행규칙";
        out.insert("법", b);
        out.insert("이법시행령", dec.clone());
        out.insert("법시행령", dec.clone());
        out.insert("영", dec);
        out.insert("이법시행규칙", rule.clone());
        out.insert("법시행규칙", rule.clone());
        out.insert("영시행규칙", rule.clone());
        out.insert("규칙", rule.clone());
        out.insert("부령", rule);
    }
    out
}

/// 본문에서 위임 표현(병렬/선택, `에서 정하는`, 별표/별지, 고시/훈령/예규/지침, `정하여 고시`)을 추출한다 (#579).
fn extract_delegs<'a>(
    text0: &'a str,
    t: &T<'_>,
    t0: &std::cell::OnceCell<T<'a>>,
    code: &PInt,
    pno: &PInt,
    out: &mut Vec<Deleg>,
) {
    let t0_ref = t0.get_or_init(|| T::new(text0));
    for dm in deleg_chain_rx().captures_iter(text0) {
        let g0 = dm.get(0).unwrap();
        let chain = dm.get(1).unwrap();
        let (s, e) = (t0_ref.ci(g0.start()), t0_ref.ci(g0.end()));
        let quote = t.sl(s.saturating_sub(40), e + 10).to_string();
        for tok_m in deleg_tok_rx().find_iter(chain.as_str()) {
            let tok = tok_m.as_str();
            let abs_start = chain.start() + tok_m.start();
            // 행정규칙(고시/훈령/예규/지침) 앞이 한글이면 복합어 오탐(`신고시` 등)으로 제외한다.
            if matches!(tok, "고시" | "훈령" | "예규" | "지침") {
                if let Some(prev) = text0[..abs_start].chars().next_back() {
                    if is_hangul(prev) {
                        continue;
                    }
                }
            }
            out.push(Deleg {
                art: code.clone(),
                para: pno.clone(),
                to: tok.to_string(),
                quote: quote.clone(),
            });
        }
    }
    if text0.contains("고시") {
        for dm in deleg_notice_rx().find_iter(text0) {
            let (s, e) = (t0_ref.ci(dm.start()), t0_ref.ci(dm.end()));
            out.push(Deleg {
                art: code.clone(),
                para: pno.clone(),
                to: "고시".to_string(),
                quote: t.sl(s.saturating_sub(40), e + 10).to_string(),
            });
        }
    }
}

fn ends_any(s: &str, sufs: &[&str]) -> bool {
    sufs.iter().any(|x| s.ends_with(x))
}
const LAW_SUF: &[&str] = &["법", "법률", "령", "규칙", "규정", "조례"];
const ADM_SUF: &[&str] = &["지침", "기준", "고시", "요령", "지시", "세칙", "훈령", "예규"];
const LAW_ONLY_SUF: &[&str] = &["법", "법률"];

/// `is_ext_law_before(text, pos)` (#265)
fn is_ext_law_before(t: &T, pos: usize) -> bool {
    let win = t.sl(pos.saturating_sub(60), pos);
    let win = alias_paren_tail_rx().replace(win, "");
    if self_doc_tail_rx().is_match(&win) {
        return false;
    }
    ext_law_rx().is_match(&win)
}

/// `(이하 …라 한다)` 바로 앞에서 대상 법령명을 추출한다 (#580, #632).
fn extract_alias_target(before: &str, ctx: &Ctx) -> Option<String> {
    let mut head = before.trim_end();
    if let Some(m) = alias_mid_paren_rx().find(head) {
        head = head[..m.start()].trim_end();
    }
    // 1) 낫표 법령명: 「법령명」 / ｢법령명｣
    if let Some(close) = head.chars().next_back().filter(|&c| c == '」' || c == '｣') {
        let open = if close == '」' { '「' } else { '｢' };
        let inner = &head[..head.len() - close.len_utf8()];
        if let Some(pos) = inner.rfind(open) {
            let nm = &inner[pos + open.len_utf8()..];
            let c = nm.chars().count();
            if (1..=80).contains(&c) && !nm.contains(close) {
                return Some(norm(nm));
            }
        }
        return None;
    }
    // 2) 무괄호 법령명: 앞 60자 창에서 한글 어절 최장 일치
    let win_start = head
        .char_indices()
        .rev()
        .nth(59)
        .map_or(0, |(i, _)| i);
    let win = &head[win_start..];
    let mut spans: Vec<(usize, usize, &str)> = Vec::new();
    for mm in kor_word_rx().find_iter(win) {
        let w = mm.as_str().trim_matches(|c| c == 'ㆍ' || c == '·');
        if !w.is_empty() {
            spans.push((mm.start(), mm.end(), w));
        }
    }
    let last = *spans.last()?;
    if !strip(&win[last.1..]).is_empty() {
        return None;
    }
    let words: Vec<&str> = spans.iter().map(|s| s.2).collect();
    for k in (1..=words.len().min(8)).rev() {
        let cand: String = words[words.len() - k..].concat();
        let inb = ctx.byname_id.contains_key(&cand) || ctx.fold_id.contains_key(&name_key(&cand));
        if inb && (ends_any(&cand, LAW_SUF) || ends_any(&cand, ADM_SUF)) {
            return Some(cand);
        }
    }
    const FALLBACK_SUF: &[&str] = &[
        "기본법", "특별법", "특별조치법", "시행령", "시행규칙", "법률", "법", "조례", "규칙", "규정", "헌법", "고시", "훈령", "예규", "지침",
    ];
    const STOP_WORDS: &[&str] = &[
        "이", "그", "저", "같은", "당해", "해당", "다른", "타", "관련", "관계", "상위", "하위", "각", "및", "또는", "따라", "따른", "대한", "관한", "위한", "에서", "으로", "에게", "부터", "까지",
    ];
    const GENERIC_BARE: &[&str] = &[
        "법", "법률", "영", "령", "규칙", "조례", "규정", "고시", "훈령", "예규", "지침",
        "이법", "같은법", "이영", "같은영", "이규칙", "같은규칙", "이조례", "같은조례",
    ];
    let last_w = *words.last()?;
    if !ends_any(last_w, FALLBACK_SUF) {
        return None;
    }
    let mut start_idx = words.len() - 1;
    for idx in (words.len().saturating_sub(4)..words.len() - 1).rev() {
        let w = words[idx];
        // 앞 어절과 바로 뒤 어절 사이에 공백 외 문장부호가 있으면 끊는다.
        let gap = &win[spans[idx].1..spans[idx + 1].0];
        if !strip(gap).is_empty() {
            break;
        }
        if STOP_WORDS.contains(&w)
            || w.ends_with(['은', '는', '이', '가', '을', '를', '의', '에', '와', '과', '로'])
        {
            break;
        }
        start_idx = idx;
    }
    let cand: String = words[start_idx..].concat();
    if cand.chars().count() < 2 || GENERIC_BARE.contains(&cand.as_str()) {
        return None;
    }
    Some(cand)
}

/// 본문에서 약칭 정의(`(이하 …라 한다)`)를 모두 수집한다 (#580, #632).
fn collect_aliases(text: &str, ctx: &Ctx, out: &mut HashMap<String, String>) {
    if !text.contains("이하") {
        return;
    }
    for c in alias_clause_rx().captures_iter(text) {
        let Some(m0) = c.get(0) else { continue };
        let alias_raw = if let Some(g1) = c.get(1) {
            g1.as_str()
        } else if let Some(g2) = c.get(2) {
            let s = g2.as_str();
            if matches!(s, "같" | "생략" | "다음" | "이것" | "그것" | "본") {
                continue;
            }
            s
        } else {
            continue;
        };
        let alias_key = norm(alias_raw);
        if alias_key.is_empty() {
            continue;
        }
        if let Some(target) = extract_alias_target(&text[..m0.start()], ctx) {
            out.insert(alias_key, target);
        }
    }
}

/// `bare_law_before(byname, text, pos, alias, dup, fold_id)`
fn bare_law_before(ctx: &Ctx, t: &T, pos: usize, alias: &HashMap<String, String>) -> Option<String> {
    let mut scan_pos = pos;
    let alo = pos.saturating_sub(55);
    let awin = t.sl(alo, pos);
    if let Some(am) = alias_paren_tail_rx().find(awin) {
        scan_pos = t.ci(t.byte(alo) + am.start());
    }
    let lo = scan_pos.saturating_sub(60);
    let win = t.sl(lo, scan_pos);
    let base = t.byte(lo);
    let mut spans: Vec<(usize, usize, &str)> = Vec::new();
    for mm in kor_word_rx().find_iter(win) {
        let w = mm.as_str().trim_matches(|c| c == 'ㆍ' || c == '·');
        if !w.is_empty() {
            spans.push((t.ci(base + mm.start()), t.ci(base + mm.end()), w));
        }
    }
    if spans.last().map_or(false, |s| s.2 == "중") {
        spans.pop();
    }
    let adjacent = match spans.last() {
        Some(s) => strip(t.sl(s.1, scan_pos)).is_empty(),
        None => false,
    };
    let words: Vec<&str> = spans.iter().map(|s| s.2).collect();
    for k in (1..=words.len().min(8)).rev() {
        let cand: String = words[words.len() - k..].concat();
        let inb = ctx.byname_id.contains_key(&cand) || ctx.fold_id.contains_key(&name_key(&cand));
        if inb && ends_any(&cand, LAW_SUF) {
            return Some(cand);
        }
        if let Some(a) = alias.get(&cand) {
            return Some(a.clone());
        }
        if adjacent && inb && ends_any(&cand, ADM_SUF) {
            return if ctx.dup_names.contains(&cand) { None } else { Some(cand) };
        }
    }
    None
}

/// `alt_laws(text, pos, named, own)`
fn alt_laws(t: &T, pos: usize, named: &[(usize, String)], own: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for (p0, nm) in named.iter().rev() {
        if *p0 < pos && nm != own && !out.contains(nm) {
            out.push(nm.clone());
        }
    }
    for c in alt_bare_rx().captures_iter(t.sl(0, pos)) {
        let nm = &c[1];
        if nm != own && !out.iter().any(|x| x == nm) {
            out.push(nm.to_string());
        }
    }
    out.truncate(4);
    out
}

/// 균형 잡힌 괄호 쌍(`open`..`close`)의 닫는 괄호 직후 바이트 오프셋을 반환한다 (#632).
fn balanced_paren_end(s: &str, open: char, close: char) -> Option<usize> {
    if !s.starts_with(open) {
        return None;
    }
    let mut depth = 0usize;
    for (i, c) in s.char_indices() {
        if c == open {
            depth += 1;
        } else if c == close {
            depth -= 1;
            if depth == 0 {
                return Some(i + c.len_utf8());
            }
        }
    }
    None
}

/// 공백이 끼인 `의 N` 뒤가 분수·수량 단위(`2분의 1`, `3년` 등)인지 확인한다 (#632).
fn is_spaced_branch_unit_tail(tail: &str) -> bool {
    let s = tail.trim_start_matches(is_space);
    const UNITS: &[&str] = &[
        "분의", "개월", "시간", "퍼센트", "호실", "세대", "가구", "리터", "배수", "이상", "이하", "초과", "미만", "이내",
        "년", "월", "일", "분", "초", "주", "명", "인", "원", "회", "차", "배", "개", "%", "층", "평", "㎡", "톤",
    ];
    UNITS.iter().any(|u| s.starts_with(u))
}

/// 공백이 끼인 `X 목` 뒤가 복합명사(`목적`, `목록`, `목표` 등)가 아닌 경계·조사인지 확인한다 (#632).
fn is_spaced_mok_boundary_tail(tail: &str) -> bool {
    let Some(first) = tail.chars().next() else {
        return true;
    };
    if !is_hangul(first) {
        return true;
    }
    const PARTICLES: &[&str] = &[
        "에서", "으로", "부터", "까지", "이나", "또는", "에는", "에도", "에만", "과의", "와의",
        "의", "에", "을", "를", "은", "는", "이", "가", "와", "과", "도", "만", "로", "나", "및",
    ];
    for p in PARTICLES {
        if let Some(rest) = tail.strip_prefix(p) {
            if !rest.chars().next().map_or(false, is_hangul) {
                return true;
            }
        }
    }
    false
}

/// 조문 본문 첫머리의 `제N조(의M)(제목)` 머리말을 벗긴다 (#632).
fn strip_art_heading(s: &str) -> &str {
    let mut p = s.trim_start_matches(is_space);
    let Some(rest) = p.strip_prefix('제') else {
        return s;
    };
    p = rest.trim_start_matches(is_space);
    let d_end = p.find(|c: char| !klaw_xml::py::is_decimal(c)).unwrap_or(p.len());
    if d_end == 0 {
        return s;
    }
    p = p[d_end..].trim_start_matches(is_space);
    let Some(rest) = p.strip_prefix('조') else {
        return s;
    };
    p = rest;
    let after_sp = p.trim_start_matches(is_space);
    if let Some(after_ui) = after_sp.strip_prefix('의') {
        let after_ui_sp = after_ui.trim_start_matches(is_space);
        let bd_end = after_ui_sp.find(|c: char| !klaw_xml::py::is_decimal(c)).unwrap_or(after_ui_sp.len());
        if bd_end > 0 {
            let spaced = after_sp.len() != p.len() || after_ui_sp.len() != after_ui.len();
            let tail = &after_ui_sp[bd_end..];
            if !spaced || !is_spaced_branch_unit_tail(tail) {
                p = tail;
            }
        }
    }
    let after_sp = p.trim_start_matches(is_space);
    if let Some((open, close)) = after_sp.chars().next().and_then(|c| match c {
        '(' => Some(('(', ')')),
        '（' => Some(('（', '）')),
        _ => None,
    }) {
        if let Some(end) = balanced_paren_end(after_sp, open, close) {
            p = &after_sp[end..];
        }
    }
    p
}

/// `frag_tok_rx` 에 더해 중첩·장문 반각/전각 괄호 설명도 제거한다 (#632).
fn strip_frag_toks(s: &str) -> String {
    let mut no_parens = String::with_capacity(s.len());
    let mut i = 0usize;
    while i < s.len() {
        let rest = &s[i..];
        if let Some((open, close)) = rest.chars().next().and_then(|c| match c {
            '(' => Some(('(', ')')),
            '（' => Some(('（', '）')),
            _ => None,
        }) {
            if let Some(end) = balanced_paren_end(rest, open, close) {
                if rest[..end].chars().count() <= 200 {
                    i += end;
                    continue;
                }
            }
        }
        let ch = rest.chars().next().unwrap();
        no_parens.push(ch);
        i += ch.len_utf8();
    }
    frag_tok_rx().replace_all(&no_parens, "").into_owned()
}

pub struct CiteMatch<'h> {
    pub start: usize,
    pub end: usize,
    pub law: Option<&'h str>,
    pub rel: Option<&'h str>,
    pub a: &'h str,
    pub ab: Option<&'h str>,
    pub p: Option<&'h str>,
    pub i: Option<&'h str>,
    pub ib: Option<&'h str>,
    pub m: Option<&'h str>,
}

fn take_ws_bytes(s: &str, mut pos: usize) -> usize {
    for (off, c) in s[pos..].char_indices() {
        if !is_space(c) {
            return pos + off;
        }
    }
    pos = s.len();
    pos
}

fn take_dec_bytes(s: &str, pos: usize) -> Option<(usize, usize)> {
    let rest = &s[pos..];
    let len = rest.find(|c: char| !klaw_xml::py::is_decimal(c)).unwrap_or(rest.len());
    if len == 0 { None } else { Some((pos, pos + len)) }
}

/// `pos` 뒤의 `(?:\s*의\s*(\d+))?` 를 파싱한다. 공백이 끼인 경우 분수·수량 단위 가드를 적용한다.
fn parse_branch<'h>(text: &'h str, pos: usize) -> Option<(&'h str, usize)> {
    let p1 = take_ws_bytes(text, pos);
    let after_ui = text[p1..].strip_prefix('의')?;
    let ui_end = p1 + '의'.len_utf8();
    let p2 = take_ws_bytes(text, ui_end);
    let _ = after_ui;
    let (ds, de) = take_dec_bytes(text, p2)?;
    let spaced = p1 > pos || p2 > ui_end;
    if spaced && is_spaced_branch_unit_tail(&text[de..]) {
        return None;
    }
    Some((&text[ds..de], de))
}

/// `pos` 뒤의 선택적 `항`/`호`/`목` 꼬리를 파싱한다.
fn parse_cite_tail<'h>(text: &'h str, mut pos: usize) -> (Option<&'h str>, Option<&'h str>, Option<&'h str>, Option<&'h str>, usize) {
    let mut p_val = None;
    let mut i_val = None;
    let mut ib_val = None;
    let mut m_val = None;

    // (?:\s*제\s*(\d+)\s*항)?
    {
        let p1 = take_ws_bytes(text, pos);
        if text[p1..].starts_with('제') {
            let p2 = take_ws_bytes(text, p1 + '제'.len_utf8());
            if let Some((ds, de)) = take_dec_bytes(text, p2) {
                let p3 = take_ws_bytes(text, de);
                if text[p3..].starts_with('항') {
                    p_val = Some(&text[ds..de]);
                    pos = p3 + '항'.len_utf8();
                }
            }
        }
    }

    // (?:\s*제\s*(\d+)\s*호(?:\s*의\s*(\d+))?)?
    {
        let p1 = take_ws_bytes(text, pos);
        if text[p1..].starts_with('제') {
            let p2 = take_ws_bytes(text, p1 + '제'.len_utf8());
            if let Some((ds, de)) = take_dec_bytes(text, p2) {
                let p3 = take_ws_bytes(text, de);
                if text[p3..].starts_with('호') {
                    i_val = Some(&text[ds..de]);
                    pos = p3 + '호'.len_utf8();
                    if let Some((ib, end_ib)) = parse_branch(text, pos) {
                        ib_val = Some(ib);
                        pos = end_ib;
                    }
                }
            }
        }
    }

    // (?:\s*([가-하])\s*목)?
    {
        let p1 = take_ws_bytes(text, pos);
        if let Some(ch) = text[p1..].chars().next() {
            if relpi::GANADA.contains(ch) {
                let ch_end = p1 + ch.len_utf8();
                let p2 = take_ws_bytes(text, ch_end);
                if text[p2..].starts_with('목') {
                    let mok_end = p2 + '목'.len_utf8();
                    let spaced = p2 > ch_end;
                    if !spaced || is_spaced_mok_boundary_tail(&text[mok_end..]) {
                        m_val = Some(&text[p1..ch_end]);
                        pos = mok_end;
                    }
                }
            }
        }
    }

    (p_val, i_val, ib_val, m_val, pos)
}

/// CITE.finditer(text): 뒤보기·가지번호·장문/중첩 조문 제목 괄호·공백 표기·경계 가드를 처리한다 (#632).
pub fn cite_iter<'h>(text: &'h str) -> Vec<CiteMatch<'h>> {
    let rx = cite_rx();
    let mut out = Vec::new();
    let mut pos = 0;
    while pos <= text.len() {
        let Some(c) = rx.captures_at(text, pos) else { break };
        let m = c.get(0).unwrap();
        if let Some(rel) = c.name("rel") {
            // '같은…' 이 아닌 갈래(이 법·법·영·규칙·조례)는 앞 글자가 한글이면 안 된다
            if !rel.as_str().starts_with('같') {
                if let Some(p) = text[..m.start()].chars().next_back() {
                    if is_hangul(p) {
                        pos = m.start() + text[m.start()..].chars().next().unwrap().len_utf8();
                        continue;
                    }
                }
            }
        }
        let mut end = m.end();
        let ab = if let Some((b, b_end)) = parse_branch(text, end) {
            end = b_end;
            Some(b)
        } else {
            None
        };
        // 선택적 조문 제목 괄호: 반각·전각·중첩·장문(<=200자) 지원, 내부에 타 조문 인용이 있으면 삼키지 않음
        let ws_after = take_ws_bytes(text, end);
        let rest_after = &text[ws_after..];
        if let Some((open, close)) = rest_after.chars().next().and_then(|ch| match ch {
            '(' => Some(('(', ')')),
            '（' => Some(('（', '）')),
            _ => None,
        }) {
            if let Some(p_end) = balanced_paren_end(rest_after, open, close) {
                let inner = &rest_after[open.len_utf8()..p_end - close.len_utf8()];
                let inner_chars = inner.chars().count();
                if (1..=200).contains(&inner_chars) && !inner.contains("다.") {
                    let cand_end = ws_after + p_end;
                    if ws_after == end {
                        let legacy_simple = open == '(' && !inner.contains('(') && inner_chars <= 40;
                        if legacy_simple || !art_cite_in_paren_rx().is_match(inner) {
                            end = cand_end;
                        }
                    } else if !art_cite_in_paren_rx().is_match(inner) {
                        let (tp, ti, _, tm, _) = parse_cite_tail(text, cand_end);
                        if tp.is_some() || ti.is_some() || tm.is_some() {
                            end = cand_end;
                        }
                    }
                }
            }
        }
        let (p, i, ib, m_mok, final_end) = parse_cite_tail(text, end);
        pos = final_end;
        out.push(CiteMatch {
            start: m.start(),
            end: final_end,
            law: c.name("law").map(|x| x.as_str()),
            rel: c.name("rel").map(|x| x.as_str()),
            a: c.name("a").unwrap().as_str(),
            ab,
            p,
            i,
            ib,
            m: m_mok,
        });
    }
    out
}

/// `units(law)`: (조코드, 항번호, 호번호, 텍스트, 조별 기준 법령명)
fn units(l: &Law) -> Vec<(&PInt, &PInt, PIntRef<'_>, String, Option<&str>)> {
    let mut out = Vec::new();
    for a in &l.articles {
        if a.deleted {
            continue;
        }
        let a_own = a.own_name.as_deref().filter(|s| !s.is_empty());
        let h = strip_art_heading(&a.text).to_string();
        out.push((&a.code, &ZERO, PIntRef::Zero, h, a_own));
        for p in &a.paras {
            if p.deleted {
                continue;
            }
            out.push((&a.code, &p.no, PIntRef::Zero, p.text.clone(), a_own));
            for it in &p.items {
                let mut s = it.text.clone();
                s.push(' ');
                for (k, sb) in it.subs.iter().enumerate() {
                    if k > 0 {
                        s.push(' ');
                    }
                    s.push_str(&sb.text);
                }
                out.push((&a.code, &p.no, PIntRef::Some(&it.no), s, a_own));
            }
        }
    }
    out
}

static ZERO: PInt = PInt { v: 0, big: None };

#[derive(Clone, Copy)]
enum PIntRef<'a> {
    Zero,
    Some(&'a PInt),
}
impl<'a> PIntRef<'a> {
    fn get(&self) -> &'a PInt {
        match self {
            PIntRef::Zero => &ZERO,
            PIntRef::Some(p) => p,
        }
    }
}

// ------------------------------------------------------------ 출력 레코드

pub enum Extra {
    Explicit,
    Doubt(&'static str),
    Bare,
    SameLaw,
    Alts(Vec<String>),
    Amb(&'static str),
    Relative,
    Range,
    Subs(Vec<[String; 2]>),
}

pub struct Ref {
    pub src_art: PInt,
    pub src_para: PInt,
    pub src_item: PInt,
    pub dst_name: String,
    pub dst_art: i64,
    pub dst_para: i64,
    pub dst_item: i64,
    pub dst_mok: i64,
    pub quote: String,
    pub dst: Option<String>,
    pub extra: Vec<Extra>,
}

pub struct Deleg {
    pub art: PInt,
    pub para: PInt,
    pub to: String,
    pub quote: String,
}

pub struct Annex {
    pub art: PInt,
    pub para: PInt,
    pub item: PInt,
    pub kind: i64,
    pub annex: Int,
    pub quote: String,
    pub to: Option<String>,
}

/// 법령 하나의 결과. junyong 은 refs 의 자리(파이썬에서는 같은 dict 객체).
pub struct LawOut {
    pub refs: Vec<Ref>,
    pub deleg: Vec<Deleg>,
    pub junyong: Vec<usize>,
}

/// 파이썬 json.dumps(ensure_ascii=False) 의 문자열.
pub fn json_str(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\x08' => out.push_str("\\b"),
            '\x0c' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

fn kv_str(out: &mut String, k: &str, v: &str) {
    out.push_str(", ");
    json_str(out, k);
    out.push_str(": ");
    json_str(out, v);
}
fn kv_int(out: &mut String, k: &str, v: i64) {
    out.push_str(", ");
    json_str(out, k);
    out.push_str(": ");
    out.push_str(&v.to_string());
}
fn kv_pint(out: &mut String, k: &str, v: &PInt) {
    out.push_str(", ");
    json_str(out, k);
    out.push_str(": ");
    v.write(out);
}

/// `{"kind": ...}` 꼬리표 없이 dict 하나를 한 줄로.
pub fn write_ref(out: &mut String, lid: &str, lname: &str, r: &Ref) {
    out.push_str("{\"src\": ");
    json_str(out, lid);
    kv_str(out, "src_name", lname);
    kv_pint(out, "src_art", &r.src_art);
    kv_pint(out, "src_para", &r.src_para);
    kv_pint(out, "src_item", &r.src_item);
    kv_str(out, "dst_name", &r.dst_name);
    kv_int(out, "dst_art", r.dst_art);
    kv_int(out, "dst_para", r.dst_para);
    kv_int(out, "dst_item", r.dst_item);
    kv_int(out, "dst_mok", r.dst_mok);
    kv_str(out, "quote", &r.quote);
    out.push_str(", \"dst\": ");
    match &r.dst {
        Some(d) => json_str(out, d),
        None => out.push_str("null"),
    }
    for e in &r.extra {
        match e {
            Extra::Explicit => out.push_str(", \"explicit\": true"),
            Extra::Doubt(s) => kv_str(out, "doubt", s),
            Extra::Bare => out.push_str(", \"bare\": true"),
            Extra::SameLaw => out.push_str(", \"same_law\": true"),
            Extra::Alts(v) => {
                out.push_str(", \"alts\": [");
                for (k, s) in v.iter().enumerate() {
                    if k > 0 {
                        out.push_str(", ");
                    }
                    json_str(out, s);
                }
                out.push(']');
            }
            Extra::Amb(s) => kv_str(out, "amb", s),
            Extra::Relative => out.push_str(", \"relative\": true"),
            Extra::Range => out.push_str(", \"range\": true"),
            Extra::Subs(v) => {
                out.push_str(", \"subs\": [");
                for (k, [a, b]) in v.iter().enumerate() {
                    if k > 0 {
                        out.push_str(", ");
                    }
                    out.push('[');
                    json_str(out, a);
                    out.push_str(", ");
                    json_str(out, b);
                    out.push(']');
                }
                out.push(']');
            }
        }
    }
    out.push_str("}\n");
}

pub fn write_deleg(out: &mut String, lid: &str, lname: &str, d: &Deleg) {
    out.push_str("{\"law\": ");
    json_str(out, lid);
    kv_str(out, "law_name", lname);
    kv_pint(out, "art", &d.art);
    kv_pint(out, "para", &d.para);
    kv_str(out, "to", &d.to);
    kv_str(out, "quote", &d.quote);
    out.push_str("}\n");
}

pub fn write_annex(out: &mut String, lid: &str, lname: &str, a: &Annex) {
    out.push_str("{\"law\": ");
    json_str(out, lid);
    kv_str(out, "law_name", lname);
    kv_pint(out, "art", &a.art);
    kv_pint(out, "para", &a.para);
    kv_pint(out, "item", &a.item);
    kv_int(out, "kind", a.kind);
    out.push_str(", \"annex\": ");
    a.annex.write(out);
    kv_str(out, "quote", &a.quote);
    if let Some(to) = &a.to {
        kv_str(out, "to", to);
    }
    out.push_str("}\n");
}

// ------------------------------------------------------------ _resolve_one_law

/// spans·anchors 의 한 칸: (시작, 끝, 대상, 조, 항, 단위). 위치는 글자 단위.
#[derive(Clone)]
struct Anchor {
    s: usize,
    e: usize,
    tgt: Option<String>,
    art: i64,
    para: i64,
    unit: u8,
}

fn truthy(s: &Option<String>) -> bool {
    s.as_ref().map_or(false, |x| !x.is_empty())
}

/// 조약 본문에서 `이 협약 제5조`·`본 협정 제3조`의 조약 종류 추출 (`(?<![가-힣])` 수동 검사).
fn this_treaty_before<'a>(t: &'a T<'a>, pos: usize) -> Option<&'a str> {
    let lo = pos.saturating_sub(14);
    let win = t.sl(lo, pos);
    let caps = this_treaty_tail_rx().captures(win)?;
    let m0 = caps.get(0).unwrap();
    let abs_start = t.ci(t.byte(lo) + m0.start());
    if abs_start > 0 && t.sl(abs_start - 1, abs_start).chars().next().is_some_and(is_hangul) {
        return None;
    }
    caps.get(1).map(|m| m.as_str())
}

/// 조약 본문에서 타 조약 인용(`헌장 제3조`, `빈 협약 제5조`) 여부 (`(?<!이 )(?<!이)(?<!본 )(?<!본)` 수동 검사).
fn is_other_treaty_before(t: &T<'_>, pos: usize) -> bool {
    let lo = pos.saturating_sub(32);
    let win = t.sl(lo, pos);
    let Some(m0) = other_treaty_tail_rx().find(win) else {
        return false;
    };
    let abs_start = t.ci(t.byte(lo) + m0.start());
    let prev1 = if abs_start >= 1 { t.sl(abs_start - 1, abs_start) } else { "" };
    if prev1 == "이" || prev1 == "본" {
        return false;
    }
    let prev2 = if abs_start >= 2 { t.sl(abs_start - 2, abs_start) } else { "" };
    if prev2 == "이 " || prev2 == "본 " {
        return false;
    }
    true
}

/// 별표·서식 본문의 인용 하나를 현행 조로 단정할 수 없는 까닭 (`kdocs.annex_doubt`).
fn annex_doubt(t: &T<'_>, text: &str, start: usize, end: usize, has_rel: bool) -> Option<&'static str> {
    if old_before_rx().is_match(t.sl(start.saturating_sub(12), start))
        || old_after_rx().is_match(t.sl(end, end + 110))
    {
        return Some("oldVersion");
    }
    if t.sl(end, end + 1).starts_with('항') && garbled_branch_rx().is_match(t.sl(start, end)) {
        return Some("garbled");
    }
    if has_rel {
        let cite_head = t.sl(start, end).trim_start();
        if cite_head.starts_with("같은") || cite_head.starts_with('동') {
            let prefix = &text[..t.byte(start)];
            if let Some(q) = prefix.rfind('「') {
                let seg = &prefix[q..];
                if seg.matches(')').count() > seg.matches('(').count() {
                    return Some("sameLaw");
                }
            }
        }
    }
    None
}

struct Mk<'a> {
    ctx: &'a Ctx,
    lid: &'a str,
    doc: &'a str,
    own: String,
    own_override: bool,
    src_org: &'a str,
    refs: Vec<Ref>,
}

impl<'a> Mk<'a> {
    #[allow(clippy::too_many_arguments)]
    fn mkref(&mut self, code: &PInt, pno: &PInt, ino: &PInt, t: &T, m0: usize, m1: usize, target: &str, art: i64, para: i64, item: i64, mok: i64) -> Option<usize> {
        if item / 1000 > 300 || para > 100 || art / 1000 > 2000 {
            return None;
        }
        // `own_override` 가 켜진 보조 문서(별표·신구법·삼단비교·연계조문 및 결정례 own_name="")는
        // 자기 자신(`self.lid`)이 아닌 컨텍스트 속 원 법령(빈 이름이면 None)으로 연결한다.
        let dst = if target == self.own && !self.own_override {
            Some(self.lid.to_string())
        } else {
            self.ctx.lookup_law_for(target, self.src_org).cloned()
        };
        // 조약의 '가.'(목 자리)는 항 바로 아래의 호 자리로 옮긴다 (`klawc.py:576`).
        let (dst_item, dst_mok) = if self.doc == "trty" && mok != 0 && item == 0 {
            (mok * 1000, 0)
        } else {
            (item, mok)
        };
        self.refs.push(Ref {
            src_art: code.clone(),
            src_para: pno.clone(),
            src_item: ino.clone(),
            dst_name: target.to_string(),
            dst_art: art,
            dst_para: para,
            dst_item,
            dst_mok,
            quote: t.sl(m0.saturating_sub(30), m1 + 30).to_string(),
            dst,
            extra: Vec::new(),
        });
        Some(self.refs.len() - 1)
    }
}

/// `_resolve_one_law(l)`
pub fn resolve_one(l: &Law, ctx: &Ctx) -> LawOut {
    let doc = l.doc.as_str();
    let is_case = klaw_xml::kdocs::is_case_kind(doc);
    let is_annex = klaw_xml::kdocs::is_annex_kind(doc);
    let doc_override = l.own_name.is_some();
    let doc_own_src = l.own_name.as_deref().unwrap_or(&l.name);
    let doc_own = norm(doc_own_src);
    let mut doc_par = parent_names(doc_own_src);
    let own_treaty: String = if doc == "trty" {
        treaty_kind_rx()
            .find_iter(&l.name)
            .last()
            .map(|m| m.as_str().to_string())
            .unwrap_or_default()
    } else {
        String::new()
    };
    let mut mk = Mk {
        ctx,
        lid: &l.id,
        doc,
        own: doc_own.clone(),
        own_override: doc_override,
        src_org: &l.org,
        refs: Vec::new(),
    };
    let mut deleg = Vec::new();
    let mut junyong: Vec<usize> = Vec::new();

    let law_units = units(l);
    let empty_alias: HashMap<String, String> = HashMap::new();
    let mut aliases_by_own: HashMap<Option<&str>, HashMap<String, String>> = HashMap::new();
    if l.alias_text.contains("이하") {
        let entry = aliases_by_own.entry(None).or_default();
        collect_aliases(&l.alias_text, ctx, entry);
    }
    for u in &law_units {
        if u.3.contains("이하") {
            let entry = aliases_by_own.entry(u.4).or_default();
            collect_aliases(&u.3, ctx, entry);
        }
    }
    if doc_par.is_empty() && !is_case && !is_annex && !doc_override {
        let doc_aliases = aliases_by_own.get(&None).unwrap_or(&empty_alias);
        doc_par = infer_nonstandard_parents(l, doc_aliases, ctx);
    }
    let mut own_items: HashMap<(&PInt, &PInt), bool> = HashMap::new();
    for a in &l.articles {
        for p in &a.paras {
            *own_items.entry((&a.code, &p.no)).or_insert(false) |= !p.items.is_empty();
        }
    }
    let mut last_explicit: Option<String> = None;
    let mut last_code: Option<&PInt> = None;
    let mut last_sub: HashMap<&'static str, String> = HashMap::new();
    let mut cur_art_own_raw: Option<&str> = None;
    let mut cur_own: String = doc_own.clone();
    let mut cur_par: HashMap<&'static str, String> = doc_par.clone();

    for (code, pno, ino, text0, unit_own) in &law_units {
        let (code, pno, ino) = (*code, *pno, ino.get());
        if last_code != Some(code) || *unit_own != cur_art_own_raw {
            last_explicit = None;
            last_code = Some(code);
            last_sub.clear();
            if *unit_own != cur_art_own_raw {
                cur_art_own_raw = *unit_own;
                if let Some(an) = cur_art_own_raw {
                    cur_own = norm(an);
                    cur_par = parent_names(an);
                    mk.own = cur_own.clone();
                    mk.own_override = true;
                } else {
                    cur_own = doc_own.clone();
                    cur_par = doc_par.clone();
                    mk.own = doc_own.clone();
                    mk.own_override = doc_override;
                }
            }
        }
        let own = &cur_own;
        let par = &cur_par;
        let alias = aliases_by_own.get(&cur_art_own_raw).unwrap_or(&empty_alias);
        if text0.is_empty() || text0.chars().all(is_space) {
            continue;
        }
        let mut text_s = mask_quotes(text0);
        if !is_case && amend_text_rx().is_match(&text_s) {
            text_s = " ".repeat(nchars(&text_s));
        }
        let t = T::new(&text_s);
        let t0: std::cell::OnceCell<T> = std::cell::OnceCell::new();
        let text: &str = &text_s;
        let mut spans: Vec<Anchor> = Vec::new();
        let mut bare_spans: HashSet<(usize, usize)> = HashSet::new();
        let mut same_law_spans: HashSet<(usize, usize)> = HashSet::new();
        let mut doubt_spans: HashMap<(usize, usize), &'static str> = HashMap::new();
        let mut prev_end: Option<usize> = None;
        let mut prev_target: Option<String> = None;
        let mut prev_ref: Option<usize> = None;
        let mut qparen_end: Option<usize> = None;
        let named: Vec<(usize, String)> = if text.contains('「') {
            lawname_rx().captures_iter(text).map(|c| (t.ci(c.get(0).unwrap().start()), norm(&c[1]))).collect()
        } else {
            vec![]
        };
        let none_span = |s, e| Anchor { s, e, tgt: None, art: 0, para: 0, unit: 0 };
        for m in cite_iter(text) {
            let mut defaulted = false;
            let mut chained_cite = false;
            let mut chained_range = false;
            let mut paren_amb = false;
            let mut rel_paren_same = false;
            let lawname = m.law;
            let rel = m.rel;
            let (m_start, m_end) = (t.ci(m.start), t.ci(m.end));
            if !named.is_empty() {
                if let Some((_, nm)) = named.iter().filter(|(p0, _)| *p0 < m_start).last() {
                    last_explicit = Some(nm.clone());
                }
            }
            if addenda_before_rx().is_match(t.sl(m_start.saturating_sub(140), m_start)) || amend_tail_rx().is_match(t.sl(m_start.saturating_sub(20), m_start)) {
                spans.push(none_span(m_start, m_end));
                prev_end = Some(m_end);
                prev_target = None;
                prev_ref = None;
                continue;
            }
            let has_lr = lawname.is_some() || rel.is_some();
            let mut bare: Option<String> = if has_lr { None } else { bare_law_before(ctx, &t, m_start, alias) };
            let mut rel_paren: Option<String> = None;
            let in_qparen = qparen_end.map_or(false, |q| m_start < q);
            qparen_end = None;
            if !has_lr {
                let w = t.sl(m_start.saturating_sub(QUOTED_PAREN_WIN), m_start);
                let pm = quoted_paren_rx().captures(w);
                let pm_name = pm.as_ref().map(|c| norm(&c[1]));
                if pm_name.as_ref().map_or(false, |n| ctx.lookup_law_for(n, &l.org).is_some()) {
                    bare = pm_name;
                    qparen_end = text[t.byte(m_end)..].find(')').map(|b| t.ci(t.byte(m_end) + b));
                } else if bare.is_none() {
                    let w = t.sl(m_start.saturating_sub(REL_PAREN_WIN), m_start);
                    if let Some(rm) = rel_paren_rx().captures(w) {
                        let r65 = norm(&rm[1]);
                        if matches!(r65.as_str(), "이법" | "이영" | "이규칙" | "이조례") {
                            rel_paren = Some(own.clone());
                        } else if r65 == "같은영시행규칙" {
                            rel_paren = last_sub
                                .get("영")
                                .and_then(|v| v.strip_suffix("시행령").map(|b| format!("{b}시행규칙")))
                                .or_else(|| {
                                    par.get("영시행규칙")
                                        .filter(|x| ctx.lookup_law_for(x, &l.org).is_some())
                                        .cloned()
                                });
                            rel_paren_same = rel_paren.is_some();
                        } else if r65.starts_with("같은법시행") {
                            rel_paren = last_explicit
                                .as_ref()
                                .map(|le| le.clone() + &r65["같은법".len()..])
                                .or_else(|| {
                                    par.get(&r65["같은".len()..])
                                        .filter(|x| ctx.lookup_law_for(x, &l.org).is_some())
                                        .cloned()
                                });
                            rel_paren_same = rel_paren.is_some();
                        } else if (r65 == "같은영" || r65 == "같은규칙") && last_sub.get(&r65["같은".len()..]).map_or(false, |v| !v.is_empty()) {
                            rel_paren = Some(last_sub[&r65["같은".len()..]].clone());
                            rel_paren_same = true;
                        } else if last_explicit.is_some() && r65.starts_with("같은") {
                            rel_paren = last_explicit.clone();
                            rel_paren_same = true;
                        } else if let Some(x) = par
                            .get(r65.as_str())
                            .filter(|x| ctx.lookup_law_for(x, &l.org).is_some())
                        {
                            rel_paren = Some(x.clone());
                        }
                    }
                }
            }
            let target: Option<String>;
            if let Some(ln) = lawname {
                let tg = norm(ln);
                last_explicit = Some(tg.clone());
                // 건너뛴 괄호가 조문 목록이면 안의 조도 같은 법의 인용으로 (#64)
                let seg = &text[t.byte(m_start)..t.byte(m_end)];
                if let Some(pm64) = paren_in_cite_rx().captures(seg) {
                    let g1 = pm64.get(1).unwrap();
                    if paren_arts_rx().is_match(g1.as_str()) {
                        let g1_start = t.ci(t.byte(m_start) + g1.start());
                        let tg1 = T::new(g1.as_str());
                        for am in paren_art_rx().captures_iter(g1.as_str()) {
                            let a = am.get(0).unwrap();
                            let a0 = g1_start + tg1.ci(a.start());
                            let a1 = g1_start + tg1.ci(a.end());
                            mk.mkref(code, pno, ino, &t, a0, a1, &tg, artnum(&am[1], am.get(2).map(|x| x.as_str())), 0, 0, 0);
                        }
                    }
                }
                target = Some(tg);
            } else if truthy(&bare) {
                target = bare.clone();
                last_explicit = target.clone();
            } else if truthy(&rel_paren) {
                target = rel_paren.clone();
            } else if let Some(rel) = rel {
                let r = norm(rel);
                if matches!(r.as_str(), "이법" | "이영" | "이규칙" | "이조례") {
                    target = Some(own.clone());
                } else if r == "같은영시행규칙" {
                    let tg = last_sub
                        .get("영")
                        .and_then(|v| v.strip_suffix("시행령").map(|b| format!("{b}시행규칙")))
                        .or_else(|| {
                            par.get("영시행규칙")
                                .filter(|x| ctx.lookup_law_for(x, &l.org).is_some())
                                .cloned()
                        });
                    let Some(tg) = tg else {
                        spans.push(none_span(m_start, m_end));
                        prev_end = Some(m_end);
                        prev_target = None;
                        continue;
                    };
                    target = Some(tg);
                } else if r.starts_with("같은법시행") {
                    let tg = last_explicit
                        .as_ref()
                        .map(|le| le.clone() + &r["같은법".len()..])
                        .or_else(|| {
                            par.get(&r["같은".len()..])
                                .filter(|x| ctx.lookup_law_for(x, &l.org).is_some())
                                .cloned()
                        });
                    let Some(tg) = tg else {
                        spans.push(none_span(m_start, m_end));
                        prev_end = None;
                        continue;
                    };
                    target = Some(tg);
                } else if (r == "같은영" || r == "같은규칙") && last_sub.get(&r["같은".len()..]).map_or(false, |v| !v.is_empty()) {
                    target = Some(last_sub[&r["같은".len()..]].clone());
                } else if r == "같은영" || r == "같은규칙" {
                    let tg = par
                        .get(&r["같은".len()..])
                        .filter(|x| ctx.lookup_law_for(x, &l.org).is_some())
                        .cloned()
                        .or_else(|| last_explicit.clone());
                    let Some(tg) = tg else {
                        spans.push(none_span(m_start, m_end));
                        prev_end = None;
                        continue;
                    };
                    target = Some(tg);
                } else if r.starts_with("같은") {
                    let Some(le) = &last_explicit else {
                        spans.push(none_span(m_start, m_end));
                        prev_end = None;
                        continue;
                    };
                    target = Some(le.clone());
                } else {
                    let par_key = if r.ends_with("부령") { "부령" } else { r.as_str() };
                    let mut tg = alias.get(r.as_str()).cloned();
                    if tg.is_none() && r.ends_with("부령") && ctx.lookup_law_for(&r, &l.org).is_some() {
                        tg = Some(r.clone());
                    }
                    if tg.is_none() {
                        tg = par.get(par_key).cloned();
                        if let Some(x) = &tg {
                            if ctx.lookup_law_for(x, &l.org).is_none() || (r == "법" && !ends_any(x, LAW_ONLY_SUF)) {
                                tg = None;
                            }
                        }
                    }
                    if tg.is_none() {
                        prev_end = Some(m_end);
                        prev_target = None;
                        spans.push(none_span(m_start, m_end));
                        continue;
                    }
                    last_explicit = tg.clone();
                    target = tg;
                }
            } else if is_ext_law_before(&t, m_start) {
                spans.push(none_span(m_start, m_end));
                prev_end = Some(m_end);
                prev_target = None;
                continue;
            } else if prev_end.is_some() && list_gap_rx().is_match(&strip_rel_toks(t.sl(prev_end.unwrap(), m_start))) {
                target = prev_target.clone();
                chained_cite = true;
                if in_qparen && target.is_some() && target.as_deref() != Some(own.as_str()) {
                    qparen_end = text[t.byte(m_end)..].find(')').map(|b| t.ci(t.byte(m_end) + b));
                    paren_amb = true;
                }
                let gap_clean = strip_rel_toks(t.sl(prev_end.unwrap(), m_start));
                chained_range = gap_clean.contains("부터") || gap_clean.contains("내지");
                if target.is_none() {
                    spans.push(none_span(m_start, m_end));
                    prev_end = Some(m_end);
                    continue;
                }
            } else if !doc.is_empty() && broken_name_rx().is_match(t.sl(m_start.saturating_sub(12), m_start)) {
                spans.push(none_span(m_start, m_end));
                prev_end = Some(m_end);
                prev_target = None;
                continue;
            } else if doc == "trty" && is_other_treaty_before(&t, m_start) {
                spans.push(none_span(m_start, m_end));
                prev_end = Some(m_end);
                prev_target = None;
                continue;
            } else {
                target = Some(own.clone());
                defaulted = true;
            }
            let target = target.unwrap();
            let art = artnum(m.a, m.ab);
            let para = m.p.map_or(0, dnum);
            let item = m.i.map_or(0, |i| artnum(i, m.ib));
            let mok = m.m.map_or(0, |x| ganada_index(x) + 1);
            let Some(ri) = mk.mkref(code, pno, ino, &t, m_start, m_end, &target, art, para, item, mok) else {
                spans.push(none_span(m_start, m_end));
                prev_end = None;
                continue;
            };
            let has_explicit_target = lawname.is_some() || truthy(&bare) || truthy(&rel_paren) || rel.is_some();
            let prev_is_explicit = prev_ref.is_some_and(|pr| mk.refs[pr].extra.iter().any(|e| matches!(e, Extra::Explicit)));
            if doc == "trty"
                && !own_treaty.is_empty()
                && (this_treaty_before(&t, m_start) == Some(own_treaty.as_str())
                    || (chained_cite && !has_explicit_target && prev_is_explicit))
            {
                mk.refs[ri].extra.push(Extra::Explicit);
            }
            if is_annex {
                let prev_doubt = if chained_cite && !has_explicit_target {
                    prev_ref.and_then(|pr| {
                        mk.refs[pr].extra.iter().find_map(|e| match e {
                            Extra::Doubt(w) if matches!(*w, "oldVersion" | "sameLaw") => Some(*w),
                            _ => None,
                        })
                    })
                } else {
                    None
                };
                if let Some(why) = annex_doubt(&t, text, m_start, m_end, rel.is_some()).or(prev_doubt) {
                    mk.refs[ri].extra.push(Extra::Doubt(why));
                    doubt_spans.insert((m_start, m_end), why);
                }
                let prev_is_bare = prev_ref.is_some_and(|pr| mk.refs[pr].extra.iter().any(|e| matches!(e, Extra::Bare)));
                if pno.v != 0 && (defaulted || (prev_is_bare && !has_explicit_target)) {
                    mk.refs[ri].extra.push(Extra::Bare);
                    bare_spans.insert((m_start, m_end));
                }
            }
            let prev_is_same = prev_ref.is_some_and(|pr| mk.refs[pr].extra.iter().any(|e| matches!(e, Extra::SameLaw)));
            if !doc.is_empty()
                && (rel.is_some_and(|r| norm(r).starts_with("같은"))
                    || rel_paren_same
                    || (chained_cite && !has_explicit_target && prev_is_same))
            {
                mk.refs[ri].extra.push(Extra::SameLaw);
                same_law_spans.insert((m_start, m_end));
            }
            if defaulted {
                let alts = alt_laws(&t, m_start, &named, &own);
                mk.refs[ri].extra.push(Extra::Alts(alts));
            } else if paren_amb {
                mk.refs[ri].extra.push(Extra::Alts(vec![own.clone()]));
                mk.refs[ri].extra.push(Extra::Amb("paren_list"));
            }
            spans.push(Anchor {
                s: m_start,
                e: m_end,
                tgt: Some(target.clone()),
                art: mk.refs[ri].dst_art,
                para: mk.refs[ri].dst_para,
                unit: if m.i.is_some() { b'i' } else if m.p.is_some() { b'p' } else { b'a' },
            });
            let tail_jun = t.sl(m_end, m_end + 300);
            let in_paren = {
                let h = &text[..t.byte(m_start)];
                h.matches('(').count() > h.matches(')').count()
            };
            let is_jun = !is_case && truthy(&mk.refs[ri].dst) && tail_jun.contains("준용") && !in_paren && junyong_obj_rx().is_match(tail_jun);
            let subs = if is_jun { parse_subs(t0.get_or_init(|| T::new(text0)).sl(m_end, m_end + 400)) } else { vec![] };
            if is_jun {
                mk.refs[ri].extra.push(Extra::Subs(subs.clone()));
                junyong.push(ri);
            }
            if chained_range {
                if let Some(pr) = prev_ref {
                    let (p, r) = (&mk.refs[pr], &mk.refs[ri]);
                    if truthy(&r.dst) && p.dst == r.dst && !(p.dst_para != 0 || p.dst_item != 0 || r.dst_para != 0 || r.dst_item != 0) {
                        let (lo, hi) = (p.dst_art, r.dst_art);
                        let empty = Vec::new();
                        let labels = ctx.live_labels.get(r.dst.as_ref().unwrap()).unwrap_or(&empty);
                        // analysis.art_range: lo > hi 면 ValueError → 빈 목록. 조 라벨의 순서는 코드 순서와 같다
                        let mids: Vec<i64> = if lo > hi { vec![] } else { labels.iter().copied().filter(|&c| lo <= c && c <= hi).collect() };
                        let range_flags: Vec<Extra> = mk.refs[ri]
                            .extra
                            .iter()
                            .filter_map(|e| match e {
                                Extra::Explicit => Some(Extra::Explicit),
                                Extra::Doubt(w) if matches!(*w, "oldVersion" | "sameLaw") => Some(Extra::Doubt(w)),
                                Extra::Bare => Some(Extra::Bare),
                                Extra::SameLaw => Some(Extra::SameLaw),
                                _ => None,
                            })
                            .collect();
                        for c in mids {
                            if c == lo || c == hi {
                                continue;
                            }
                            if let Some(r2) = mk.mkref(code, pno, ino, &t, m_start, m_end, &target, c, 0, 0, 0) {
                                for fl in &range_flags {
                                    mk.refs[r2].extra.push(match fl {
                                        Extra::Explicit => Extra::Explicit,
                                        Extra::Doubt(w) => Extra::Doubt(w),
                                        Extra::Bare => Extra::Bare,
                                        Extra::SameLaw => Extra::SameLaw,
                                        _ => unreachable!(),
                                    });
                                }
                                mk.refs[r2].extra.push(Extra::Range);
                                if is_jun {
                                    mk.refs[r2].extra.push(Extra::Subs(subs.clone()));
                                    junyong.push(r2);
                                }
                            }
                        }
                    }
                }
            }
            prev_end = Some(m_end);
            prev_target = Some(target.clone());
            prev_ref = Some(ri);
            if !target.is_empty() && target != *own {
                if target.ends_with("령") {
                    last_sub.insert("영", target.clone());
                } else if target.ends_with("규칙") {
                    last_sub.insert("규칙", target.clone());
                }
            }
        }
        // 인용 자리를 공백으로 가린 본문 (글자 수는 그대로). 파이썬의 masked_parts 이어 붙이기와 같은 덮어쓰기
        let mut mc: Vec<char> = text.chars().collect();
        let mut cur = 0usize;
        for sp in &spans {
            if sp.e > cur {
                for x in &mut mc[sp.s.max(cur)..sp.e] {
                    *x = ' ';
                }
                cur = sp.e;
            }
        }
        let mstr = |a: usize, e: usize| -> String { mc[a.min(mc.len())..e.min(mc.len())].iter().collect() };
        let mut anchors = spans;
        for m in relpi::find_iter(&mc) {
            let (m_start, m_end) = (m.start, m.end);
            if not_rel_before_rx().is_match(&mstr(m_start.saturating_sub(8), m_start)) {
                continue;
            }
            let mut prev: Option<usize> = None;
            for (k, an) in anchors.iter().enumerate() {
                if an.e <= m_start && prev.map_or(true, |p| an.e > anchors[p].e) {
                    prev = Some(k);
                }
            }
            let want_unit = if m.p.is_some() { b'p' } else { b'i' };
            let mut chained = prev.map_or(false, |p| {
                let gap = mstr(anchors[p].e, m_start);
                list_gap_rx().is_match(&gap)
                    || (list_gap_rx().is_match(&strip_frag_toks(&gap)) && anchors[p].unit == want_unit)
            });
            let mut tgt: Option<String> = Some(own.clone());
            let mut art = code.v;
            let mut own_para0 = false;
            let same: String = m.same.map_or(String::new(), |s| mstr(s.0, s.1).replace(' ', ""));
            if same.starts_with('이') {
                chained = false;
            }
            let same0 = same.chars().next();
            let same_gd = matches!(same0, Some('같') | Some('동'));
            let from_prev = (!same.is_empty() && same_gd && prev.is_some()) || chained;
            if from_prev {
                let a = &anchors[prev.unwrap()];
                tgt = a.tgt.clone();
                art = a.art;
            }
            let para: i64;
            let item: i64;
            let num = |s: Option<relpi::Span>| s.map(|s| mstr(s.0, s.1));
            if let Some(p) = num(m.p) {
                para = dnum(&p);
                item = match num(m.i) {
                    Some(i) => artnum(&i, num(m.ib).as_deref()),
                    None => 0,
                };
            } else {
                item = artnum(&num(m.i2).unwrap(), num(m.ib2).as_deref());
                let prev_para = prev.map(|p| anchors[p].para);
                if same.ends_with('항') && same_gd && prev.is_some() {
                    para = prev_para.unwrap();
                } else if same.ends_with('항') {
                    para = pno.v;
                } else if chained || (!same.is_empty() && prev.is_some()) {
                    para = prev_para.unwrap();
                } else if !same.is_empty() {
                    para = pno.v;
                } else {
                    para = if own_items.get(&(code, pno)).copied().unwrap_or(false) { pno.v } else { 0 };
                    own_para0 = *pno == ZERO && own_items.get(&(code, &ZERO)).copied().unwrap_or(false);
                }
                if para == 0 && !own_para0 {
                    anchors.push(Anchor { s: m_start, e: m_end, tgt, art, para: 0, unit: b'i' });
                    continue;
                }
            }
            let Some(tg) = tgt.clone() else {
                anchors.push(Anchor { s: m_start, e: m_end, tgt: None, art: 0, para, unit: 0 });
                continue;
            };
            let mkc = m.m1.or(m.m2);
            let mok = mkc.map_or(0, |k| relpi::GANADA.chars().position(|g| g == mc[k]).unwrap() as i64 + 1);
            if let Some(r) = mk.mkref(code, pno, ino, &t, m_start, m_end, &tg, art, para, item, mok) {
                mk.refs[r].extra.push(Extra::Relative);
                if from_prev {
                    let an = &anchors[prev.unwrap()];
                    let key = (an.s, an.e);
                    if let Some(&why) = doubt_spans.get(&key) {
                        mk.refs[r].extra.push(Extra::Doubt(why));
                        doubt_spans.insert((m_start, m_end), why);
                    }
                    if bare_spans.contains(&key) {
                        mk.refs[r].extra.push(Extra::Bare);
                        bare_spans.insert((m_start, m_end));
                    }
                    if same_law_spans.contains(&key) {
                        mk.refs[r].extra.push(Extra::SameLaw);
                        same_law_spans.insert((m_start, m_end));
                    }
                }
            }
            anchors.push(Anchor {
                s: m_start,
                e: m_end,
                tgt,
                art,
                para,
                unit: if m.p.is_some() && m.i.is_none() { b'p' } else { b'i' },
            });
        }
        // 앞거르기: 결정례(CASE)는 위임 추출 대상이 아니며, '정' 과 대상 법령·행정규칙 표지가 있어야 맞는다 (#579)
        let may_deleg = !is_case
            && text0.contains('정')
            && (text0.contains('령')
                || text0.contains("조례")
                || text0.contains("규칙")
                || text0.contains("고시")
                || text0.contains("훈령")
                || text0.contains("예규")
                || text0.contains("지침"));
        if may_deleg {
            extract_delegs(text0, &t, &t0, code, pno, &mut deleg);
        }
    }
    LawOut { refs: mk.refs, deleg, junyong }
}

// ------------------------------------------------------------ annex_refs

/// `annex_refs([l])` 의 한 법령 몫.
/// ANNEX_A/B.finditer(text): 앞의 `(?<![가-힣])` 를 손으로 본다.
pub fn annex_iter<'h>(rx: &Regex, text: &'h str) -> Vec<Captures<'h>> {
    let mut out = Vec::new();
    let mut pos = 0;
    while pos <= text.len() {
        let Some(c) = rx.captures_at(text, pos) else { break };
        let m = c.get(0).unwrap();
        if let Some(p) = text[..m.start()].chars().next_back() {
            if is_hangul(p) {
                pos = m.start() + text[m.start()..].chars().next().unwrap().len_utf8();
                continue;
            }
        }
        pos = m.end();
        out.push(c);
    }
    out
}

pub fn annex_rx(kind: u8) -> &'static Regex {
    if kind == 1 { annex_a_rx() } else { annex_b_rx() }
}

pub fn annex_one(l: &Law) -> Result<Vec<Annex>, String> {
    let mut out = Vec::new();
    if l.context || !l.annex_known {
        return Ok(out);
    }
    let is_case = klaw_xml::kdocs::is_case_kind(l.doc.as_str());
    for (code, pno, ino, text0, _) in units(l) {
        if !text0.contains("별표") && !text0.contains("별지") {
            continue;
        }
        let text = mask_quotes(&text0);
        if !is_case && amend_text_rx().is_match(&text) {
            continue;
        }
        let t = T::new(&text);
        for (kd, ms) in [(1, annex_iter(annex_a_rx(), &text)), (2, annex_iter(annex_b_rx(), &text))] {
            for c in ms {
                let m = c.get(0).unwrap();
                let (s, e) = (t.ci(m.start()), t.ci(m.end()));
                let window = t.sl(s.saturating_sub(80), s);
                let window = match sent_da_split_rx().find_iter(window).last() {
                    Some(x) => &window[x.end()..],
                    None => window,
                };
                let tw = T::new(window);
                let w12 = tw.sl(tw.n().saturating_sub(12), tw.n());
                let mut sub_to: Option<String> = None;
                if annex_other_rx().is_match(w12) || window.contains('」') || annex_after_cite_rx().is_match(window) {
                    // 하위법령 별표·별지 위임(`대통령령 별표 1에서 정하는 …`)은 타법 오탐으로 버리지 않고
                    // 대상 법종(`to`)을 붙여 보존한다 (#579).
                    if !window.contains('」') && !annex_after_cite_rx().is_match(window) {
                        if let Some(sc) = sub_annex_prefix_rx().captures(window) {
                            if sub_annex_deleg_tail_rx().is_match(t.sl(e, e + 24)) {
                                sub_to = Some(sc[1].to_string());
                            }
                        }
                    }
                    if sub_to.is_none() {
                        continue;
                    }
                }
                let a = klaw_xml::py::py_int(&c[1])?;
                let b = match c.get(2) {
                    Some(x) => klaw_xml::py::py_int(x.as_str())?,
                    None => Int::Small(0),
                };
                out.push(Annex {
                    art: code.clone(),
                    para: pno.clone(),
                    item: ino.get().clone(),
                    kind: kd,
                    annex: klaw_xml::py::mul1000_add(&a, &b),
                    quote: t.sl(s.saturating_sub(30), e + 30).to_string(),
                    to: sub_to,
                });
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 작은 결정적 의사난수(xorshift)
    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
    }

    #[test]
    fn mask_same_as_regex() {
        let pieces = ["[", "]", "<", ">", "\"", "“", "”", "‘", "’", "\n", " ", "종전", "이동", "개정", "신설", "본조신설", "전문개정", "가", "1", "제목개정"];
        let mut r = Rng(0x9e3779b97f4a7c15);
        for _ in 0..20000 {
            let n = (r.next() % 60) as usize;
            let mut s = String::new();
            for _ in 0..n {
                let k = (r.next() % pieces.len() as u64) as usize;
                // 긴 내용(상한 근처)도 나오게
                if r.next() % 23 == 0 {
                    s.push_str(&"가".repeat((r.next() % 210) as usize));
                }
                s.push_str(pieces[k]);
            }
            assert_eq!(mask_quotes(&s), mask_quotes_regex(&s), "{:?}", s);
        }
    }

    #[test]
    fn relpi_backtracking() {
        let t = |s: &str| -> Vec<(usize, usize)> {
            let c: Vec<char> = s.chars().collect();
            relpi::find_iter(&c).iter().map(|m| (m.start, m.end)).collect()
        };
        // 앞보기가 실패하면 더 짧은 후보로 물러난다
        assert_eq!(t("제1항제2호서식"), vec![(0, 3)]);
        assert_eq!(t("제3호의12표"), vec![(0, 5)]);
        assert_eq!(t("제3호의2서식"), vec![]);
        // 뒤보기: 숫자·'항' 바로 뒤의 '제N호' 는 아니다
        assert_eq!(t("같은항제2호"), vec![]);
        assert_eq!(t("같은 항 제2호 가목"), vec![(0, 11)]);
    }

    #[test]
    fn non_context_law_takes_precedence_over_later_context_shadow() {
        let mut ctx = Ctx::default();
        ctx.add(&LawHead {
            id: "EFLAW_UPCOMING_001234_270001".into(),
            kind: "법률".into(),
            name: "시험예정법".into(),
            org: String::new(),
            context: false,
            articles: vec![
                ArtHead { code: PInt::small(1000), deleted: false },
                ArtHead { code: PInt::small(2000), deleted: false },
            ],
        });
        ctx.add(&LawHead {
            id: "001234".into(),
            kind: "법률".into(),
            name: "시험예정법".into(),
            org: String::new(),
            context: true,
            articles: vec![ArtHead { code: PInt::small(1000), deleted: false }],
        });
        ctx.finish();

        // 나중에 적재된 문맥(context: true) 구 현행법이 비문맥(!context) 시행예정법 바인딩을 덮어쓰면 안 되며,
        // dup_names 오염으로 bare 인용이 막혀서도 안 된다 (#496).
        assert_eq!(
            ctx.lookup_law(&norm("시험예정법")).map(String::as_str),
            Some("EFLAW_UPCOMING_001234_270001")
        );
        assert!(!ctx.dup_names.contains(&norm("시험예정법")));

        // 서로 다른 기관의 자치법규 샤드 문맥(org 가 다른 경우)은 기존처럼 byname_orgs 와 dup_names 를 유지해야 한다.
        let mut octx = Ctx::default();
        octx.add(&LawHead {
            id: "ORD_SEOUL".into(),
            kind: "C0001".into(),
            name: "행정기구 설치 조례".into(),
            org: "서울특별시".into(),
            context: false,
            articles: vec![ArtHead { code: PInt::small(1000), deleted: false }],
        });
        octx.add(&LawHead {
            id: "ORD_BUSAN".into(),
            kind: "C0001".into(),
            name: "행정기구 설치 조례".into(),
            org: "부산광역시".into(),
            context: true,
            articles: vec![ArtHead { code: PInt::small(1000), deleted: false }],
        });
        octx.finish();
        assert!(octx.dup_names.contains(&norm("행정기구 설치 조례")));
        assert_eq!(
            octx.lookup_law_for(&norm("행정기구 설치 조례"), "서울특별시").map(String::as_str),
            Some("ORD_SEOUL")
        );
        assert_eq!(
            octx.lookup_law_for(&norm("행정기구 설치 조례"), "부산광역시").map(String::as_str),
            Some("ORD_BUSAN")
        );
        assert_eq!(octx.lookup_law_for(&norm("행정기구 설치 조례"), "대전광역시"), None);
    }

    #[test]
    fn own_name_resolves_to_context_law_instead_of_self() {
        let mut ctx = Ctx::default();
        ctx.add(&LawHead {
            id: "LAW100".into(),
            kind: "법률".into(),
            name: "테스트법".into(),
            org: String::new(),
            context: true,
            articles: vec![ArtHead { code: PInt { v: 3000, big: None }, deleted: false }],
        });
        ctx.add(&LawHead {
            id: "DEC200".into(),
            kind: "대통령령".into(),
            name: "테스트법 시행령".into(),
            org: String::new(),
            context: true,
            articles: vec![ArtHead { code: PInt { v: 5000, big: None }, deleted: false }],
        });
        ctx.finish();

        // 문서 수준 own_name (별표/신구법비교) 및 조 수준 own_name (삼단비교/연계조문)
        let doc = Law {
            id: "THDCMP_1".into(),
            name: "테스트법 삼단비교".into(),
            doc: String::new(),
            own_name: Some("테스트법".into()),
            org: String::new(),
            context: false,
            annex_known: false,
            alias_text: String::new(),
            articles: vec![
                Art {
                    code: PInt { v: 100_000_001, big: None },
                    text: String::new(),
                    deleted: false,
                    paras: vec![Para {
                        no: PInt { v: 1, big: None },
                        text: "제3조에 따른다.".into(),
                        deleted: false,
                        items: vec![],
                    }],
                    own_name: None,
                },
                Art {
                    code: PInt { v: 100_000_002, big: None },
                    text: String::new(),
                    deleted: false,
                    paras: vec![Para {
                        no: PInt { v: 1, big: None },
                        text: "법 제3조에 따르고 제5조를 적용한다.".into(),
                        deleted: false,
                        items: vec![],
                    }],
                    own_name: Some("테스트법 시행령".into()),
                },
                Art {
                    code: PInt { v: 100_000_003, big: None },
                    text: String::new(),
                    deleted: false,
                    paras: vec![Para {
                        no: PInt { v: 1, big: None },
                        text: "제1조에 따른다.".into(),
                        deleted: false,
                        items: vec![],
                    }],
                    own_name: Some("컨텍스트없는법".into()),
                },
            ],
        };
        let out = resolve_one(&doc, &ctx);
        assert_eq!(out.refs.len(), 4);
        assert_eq!(out.refs[0].dst.as_deref(), Some("LAW100"));
        assert_eq!(out.refs[0].dst_art, 3000);
        assert_eq!(out.refs[1].dst.as_deref(), Some("LAW100"));
        assert_eq!(out.refs[1].dst_art, 3000);
        assert_eq!(out.refs[2].dst.as_deref(), Some("DEC200"));
        assert_eq!(out.refs[2].dst_art, 5000);
        // 컨텍스트에 없으면 자기 문서 ID("THDCMP_1")로 잘못 연결하지 않고 None 이어야 한다.
        assert_eq!(out.refs[3].dst, None);

        // 합본 문서에서 앞 조문 법령의 약칭 정의가 다른 own_name 조문의 인용을 오염시키지 않아야 한다.
        let mut ctx2 = Ctx::default();
        ctx2.add(&LawHead {
            id: "LAW_A".into(),
            kind: "법률".into(),
            name: "갑법".into(),
            org: String::new(),
            context: true,
            articles: vec![ArtHead { code: PInt { v: 2000, big: None }, deleted: false }],
        });
        ctx2.add(&LawHead {
            id: "LAW_B".into(),
            kind: "법률".into(),
            name: "을법".into(),
            org: String::new(),
            context: true,
            articles: vec![ArtHead { code: PInt { v: 2000, big: None }, deleted: false }],
        });
        ctx2.finish();
        let composite = Law {
            id: "LSTRM_1".into(),
            name: "연계조문".into(),
            doc: String::new(),
            own_name: None,
            org: String::new(),
            context: false,
            annex_known: false,
            alias_text: String::new(),
            articles: vec![
                Art {
                    code: PInt { v: 100_000_001, big: None },
                    text: String::new(),
                    deleted: false,
                    paras: vec![Para {
                        no: PInt { v: 1, big: None },
                        text: "「갑법」(이하 \"기준법\"이라 한다) 제2조에 따르고 기준법 제2조를 준용한다.".into(),
                        deleted: false,
                        items: vec![],
                    }],
                    own_name: Some("갑법".into()),
                },
                Art {
                    code: PInt { v: 100_000_002, big: None },
                    text: String::new(),
                    deleted: false,
                    paras: vec![Para {
                        no: PInt { v: 1, big: None },
                        text: "기준법 제2조에도 불구하고 제2조를 적용한다.".into(),
                        deleted: false,
                        items: vec![],
                    }],
                    own_name: Some("을법".into()),
                },
            ],
        };
        let out2 = resolve_one(&composite, &ctx2);
        assert_eq!(out2.refs.len(), 3);
        assert_eq!(out2.refs[0].dst.as_deref(), Some("LAW_A"));
        assert_eq!(out2.refs[1].dst.as_deref(), Some("LAW_A"));
        // 을법 조문에서는 갑법의 약칭("기준법")이 누수되어 LAW_A 로 오연결되지 않고, 본문 인용만 을법(LAW_B)으로 해소된다.
        assert_eq!(out2.refs[2].dst.as_deref(), Some("LAW_B"));
    }

    #[test]
    fn kdocs_resolve_rules_cover_trty_explicit_case_isolation_and_annex_bare() {
        let mut ctx = Ctx::default();
        ctx.add(&LawHead {
            id: "LAW1".into(),
            kind: "법률".into(),
            name: "갑법".into(),
            org: String::new(),
            context: true,
            articles: vec![ArtHead { code: PInt::small(1000), deleted: false }],
        });
        ctx.add(&LawHead {
            id: "DEC1".into(),
            kind: "대통령령".into(),
            name: "갑법 시행령".into(),
            org: String::new(),
            context: true,
            articles: vec![ArtHead { code: PInt::small(8000), deleted: false }],
        });
        ctx.finish();

        // 1) 조약(trty): '이 협정 제5조 가목' → explicit:true 및 mok->dst_item(1000) 보정, '빈 협약 제9조' 스킵, 독립절 '제2조'는 explicit 없음
        let trty = Law {
            id: "TRTY1".into(),
            name: "대한민국과 갑국 간의 항공협정".into(),
            doc: "trty".into(),
            own_name: None,
            org: String::new(),
            context: false,
            annex_known: false,
            alias_text: String::new(),
            articles: vec![Art {
                code: PInt::small(1000),
                text: String::new(),
                deleted: false,
                paras: vec![Para {
                    no: PInt::small(1),
                    text: "이 협정 제5조 가목과 이 협약 제90조를 보며, 빈 협약 제9조를 참고하되 제2조를 적용한다.".into(),
                    deleted: false,
                    items: vec![],
                }],
                own_name: None,
            }],
        };
        let tout = resolve_one(&trty, &ctx);
        assert_eq!(tout.refs.len(), 3);
        assert!(tout.refs[0].extra.iter().any(|e| matches!(e, Extra::Explicit)));
        assert_eq!((tout.refs[0].dst_art, tout.refs[0].dst_item, tout.refs[0].dst_mok), (5000, 1000, 0));
        assert!(!tout.refs[1].extra.iter().any(|e| matches!(e, Extra::Explicit)));
        assert!(!tout.refs[2].extra.iter().any(|e| matches!(e, Extra::Explicit)));

        // 2) 결정례(Case): own_name=Some("") 이면 단독 '제3조'·'이 법 제5조'가 자기 문서로 연결되지 않고,
        //    준용·위임도 추출하지 않으며 '같은 법'과 이에 이어진 나열·괄호·상대 인용에도 same_law 부여
        let case_doc = Law {
            id: "PREC99".into(),
            name: "판례 2025다1".into(),
            doc: "prec".into(),
            own_name: Some(String::new()),
            org: String::new(),
            context: false,
            annex_known: false,
            alias_text: String::new(),
            articles: vec![Art {
                code: PInt::small(200_000_000),
                text: String::new(),
                deleted: false,
                paras: vec![Para {
                    no: PInt::small(1),
                    text: "제3조와 이 법 제5조는 불명이고, 「갑법」 제1조 및 같은 법 제2조제1항, 제2항 및 제4조, 같은 법(제7조)을 준용한다. 대통령령으로 정한다.".into(),
                    deleted: false,
                    items: vec![],
                }],
                own_name: None,
            }],
        };
        let cout = resolve_one(&case_doc, &ctx);
        assert_eq!(cout.refs.len(), 7);
        assert_eq!(cout.refs[0].dst, None);
        assert_eq!(cout.refs[1].dst, None);
        assert_eq!(cout.refs[2].dst.as_deref(), Some("LAW1"));
        assert!(!cout.refs[2].extra.iter().any(|e| matches!(e, Extra::SameLaw)));
        // 같은 법 제2조제1항(3), 및 제4조(4), 같은 법(제7조)(5), 상대 인용 제2항(6) 모두 same_law: true
        for idx in [3, 4, 5, 6] {
            assert!(
                cout.refs[idx].extra.iter().any(|e| matches!(e, Extra::SameLaw)),
                "expected SameLaw on case ref #{idx}"
            );
        }
        assert!(cout.junyong.is_empty());
        assert!(cout.deleg.is_empty());

        // 3) 별표(Annex): 제목(pno=0) '(제8조 관련)'은 모법(DEC1) 연결 & bare 아님,
        //    본문(pno=1) '법 제1조'는 parent_names(own_name)으로 LAW1 연결,
        //    단독 '제6조'와 다단계 상대 인용('제2항 및 제3항')은 모두 bare:true, '종전의 법 제32조제1항 및 제2항'은 doubt="oldVersion" 전파
        let annex = Law {
            id: "BYL1".into(),
            name: "갑법 시행령 별표·서식".into(),
            doc: "licbyl".into(),
            own_name: Some("갑법 시행령".into()),
            org: String::new(),
            context: false,
            annex_known: false,
            alias_text: String::new(),
            articles: vec![Art {
                code: PInt::small(600_000_001),
                text: "[별표 1] 기준표(제8조 관련)".into(),
                deleted: false,
                paras: vec![
                    Para {
                        no: PInt::small(1),
                        text: "법 제1조에 따르되 제6조 및 제2항, 제3항을 참고한다.".into(),
                        deleted: false,
                        items: vec![],
                    },
                    Para {
                        no: PInt::small(2),
                        text: "종전의 법 제32조제1항 및 제2항에 따른다.".into(),
                        deleted: false,
                        items: vec![],
                    },
                ],
                own_name: None,
            }],
        };
        let aout = resolve_one(&annex, &ctx);
        assert_eq!(aout.refs[0].dst.as_deref(), Some("DEC1"));
        assert!(!aout.refs[0].extra.iter().any(|e| matches!(e, Extra::Bare)));
        assert_eq!(aout.refs[1].dst.as_deref(), Some("LAW1"));
        assert!(aout.refs[2].extra.iter().any(|e| matches!(e, Extra::Bare)));
        assert!(aout.refs[3].extra.iter().any(|e| matches!(e, Extra::Bare)));
        assert!(aout.refs[4].extra.iter().any(|e| matches!(e, Extra::Bare)));
        assert!(aout.refs[5].extra.iter().any(|e| matches!(e, Extra::Doubt("oldVersion"))));
        assert!(aout.refs[6].extra.iter().any(|e| matches!(e, Extra::Doubt("oldVersion"))));
    }

    #[test]
    fn parent_names_ordinance_rule_does_not_emit_decree_or_act() {
        let p = parent_names("서울특별시 수도 조례 시행규칙");
        assert_eq!(p.get("조례").map(|s| s.as_str()), Some("서울특별시수도조례"));
        assert!(!p.contains_key("영"), "조례시행규칙에서 '영' 키가 중복 생성되면 안 됨 (#543)");
        assert!(!p.contains_key("법"), "조례시행규칙에서 '법' 키가 중복 생성되면 안 됨 (#543)");

        let p2 = parent_names("건축법 시행규칙");
        assert_eq!(p2.get("영").map(|s| s.as_str()), Some("건축법시행령"));
        assert_eq!(p2.get("법").map(|s| s.as_str()), Some("건축법"));
    }

    #[test]
    fn resolve_long_parenthetical_case_amend_and_deleg_subject_particles() {
        let mut ctx = Ctx::default();
        ctx.add(&LawHead {
            id: "L1".into(),
            kind: "법률".into(),
            name: "건축법".into(),
            org: String::new(),
            context: true,
            articles: vec![ArtHead { code: PInt::small(1000), deleted: false }],
        });
        ctx.finish();

        // #557: 40자 초과 괄호 주석 뒤 인용 + 결정례의 "다음과 같이 개정한다" 본문 미탈락
        let case_doc = Law {
            id: "PREC557".into(),
            name: "판례".into(),
            doc: "prec".into(),
            own_name: Some(String::new()),
            org: String::new(),
            context: false,
            annex_known: false,
            alias_text: String::new(),
            articles: vec![Art {
                code: PInt::small(200_000_000),
                text: String::new(),
                deleted: false,
                paras: vec![Para {
                    no: PInt::small(1),
                    text: "「건축법」(2024년 1월 1일 법률 제19999호로 일부개정되어 시행된 후 부칙에 따라 경과조치가 적용되는 것) 제1조를 다음과 같이 개정한다고 판시하였다.".into(),
                    deleted: false,
                    items: vec![],
                }],
                own_name: None,
            }],
        };
        let cout = resolve_one(&case_doc, &ctx);
        assert_eq!(cout.refs.len(), 1, "긴 괄호 주석과 결정례 인용이 탈락하면 안 됨 (#557)");
        assert_eq!(cout.refs[0].dst.as_deref(), Some("L1"));
        assert_eq!(cout.refs[0].dst_art, 1000);

        // #559: 주격 조사(`대통령령이 정하는`, `조례가 정하는`) 위임 추출 + 비개정문 '다음과 같이 한다' 미누락
        let statute = Law {
            id: "S559".into(),
            name: "위임법".into(),
            doc: String::new(),
            own_name: None,
            org: String::new(),
            context: false,
            annex_known: false,
            alias_text: String::new(),
            articles: vec![Art {
                code: PInt::small(1000),
                text: String::new(),
                deleted: false,
                paras: vec![Para {
                    no: PInt::small(1),
                    text: "「건축법」 제1조의 기준은 다음과 같이 한다. 세부사항은 대통령령이 정하는 바에 따르며, 지원범위는 조례가 정하는 바에 따른다.".into(),
                    deleted: false,
                    items: vec![],
                }],
                own_name: None,
            }],
        };
        let sout = resolve_one(&statute, &ctx);
        assert_eq!(sout.refs.len(), 1, "'기준은 다음과 같이 한다' 문장이 개정문으로 오인되어 통째로 비워지면 안 됨 (#557)");
        let deleg_tos: Vec<&str> = sout.deleg.iter().map(|d| d.to.as_str()).collect();
        assert!(deleg_tos.contains(&"대통령령"), "대통령령이 정하는 누락 (#559): {deleg_tos:?}");
        assert!(deleg_tos.contains(&"조례"), "조례가 정하는 누락 (#559): {deleg_tos:?}");
    }

    #[test]
    fn resolve_case_explicit_law_decree_single_quote_and_expc_aliases_580() {
        let mut ctx = Ctx::default();
        ctx.add(&LawHead {
            id: "L_ARCH".into(),
            kind: "법률".into(),
            name: "건축법".into(),
            org: String::new(),
            context: true,
            articles: vec![
                ArtHead { code: PInt::small(11000), deleted: false },
                ArtHead { code: PInt::small(14000), deleted: false },
            ],
        });
        ctx.add(&LawHead {
            id: "D_ARCH".into(),
            kind: "대통령령".into(),
            name: "건축법 시행령".into(),
            org: String::new(),
            context: true,
            articles: vec![
                ArtHead { code: PInt::small(8000), deleted: false },
                ArtHead { code: PInt::small(9000), deleted: false },
            ],
        });
        ctx.finish();

        // 1) (이하 "법"/"영"이라 한다) 후속 인용 해소 (#580)
        let prec = Law {
            id: "PREC580".into(),
            name: "판례 580".into(),
            doc: "prec".into(),
            own_name: Some(String::new()),
            org: String::new(),
            context: false,
            annex_known: false,
            alias_text: String::new(),
            articles: vec![Art {
                code: PInt::small(200_000_000),
                text: String::new(),
                deleted: false,
                paras: vec![
                    Para {
                        no: PInt::small(1),
                        text: "「건축법」(이하 “법”이라 한다) 제11조에 따라 허가를 받고 법 제14조에 따라 신고하여야 한다.".into(),
                        deleted: false,
                        items: vec![],
                    },
                    Para {
                        no: PInt::small(2),
                        text: "「건축법 시행령」(이하 “영”이라 한다) 제8조에 따라 기준을 정하고 영 제9조에 따른다.".into(),
                        deleted: false,
                        items: vec![],
                    },
                    Para {
                        no: PInt::small(3),
                        text: "「건축법」(이하 ‘기준법’이라 한다) 제11조에 따르고 기준법 제14조를 적용한다.".into(),
                        deleted: false,
                        items: vec![],
                    },
                ],
                own_name: None,
            }],
        };
        let out = resolve_one(&prec, &ctx);
        let pairs: Vec<(Option<&str>, i64)> = out.refs.iter().map(|r| (r.dst.as_deref(), r.dst_art)).collect();
        assert_eq!(
            pairs,
            vec![
                (Some("L_ARCH"), 11000),
                (Some("L_ARCH"), 14000),
                (Some("D_ARCH"), 8000),
                (Some("D_ARCH"), 9000),
                (Some("L_ARCH"), 11000),
                (Some("L_ARCH"), 14000),
            ],
            "명시 약칭(법/영/홑따옴표) 후속 인용 누락 (#580)"
        );

        // 2) 해석례(expc) alias_text(질의요지)의 약칭이 회답 해소에 전달 (#580)
        let expc = Law {
            id: "EXPC580".into(),
            name: "해석례 580".into(),
            doc: "expc".into(),
            own_name: Some(String::new()),
            org: String::new(),
            context: false,
            annex_known: false,
            alias_text: "「건축법」(이하 “기준법”이라 한다) 제11조와 관련하여 문의한다.".into(),
            articles: vec![Art {
                code: PInt::small(500_000_000),
                text: String::new(),
                deleted: false,
                paras: vec![Para {
                    no: PInt::small(1),
                    text: "기준법 제14조에 따라 신고하여야 한다.".into(),
                    deleted: false,
                    items: vec![],
                }],
                own_name: None,
            }],
        };
        let eout = resolve_one(&expc, &ctx);
        assert_eq!(eout.refs.len(), 1);
        assert_eq!(eout.refs[0].dst.as_deref(), Some("L_ARCH"));
        assert_eq!(eout.refs[0].dst_art, 14000);
    }

    #[test]
    fn resolve_surface_variants_addenda_long_titles_aliases_and_dup_para_632() {
        let mut ctx = Ctx::default();
        ctx.add(&LawHead {
            id: "L632".into(),
            kind: "법률".into(),
            name: "표기변형시험법".into(),
            org: String::new(),
            context: false,
            articles: vec![
                ArtHead { code: PInt::small(1000), deleted: false },
                ArtHead { code: PInt::small(2000), deleted: false },
                ArtHead { code: PInt::small(10002), deleted: false },
                ArtHead { code: PInt::small(10000), deleted: false },
            ],
        });
        ctx.add(&LawHead {
            id: "L_EXT".into(),
            kind: "법률".into(),
            name: "건축법".into(),
            org: String::new(),
            context: true,
            articles: vec![ArtHead { code: PInt::small(11000), deleted: false }],
        });
        ctx.finish();

        let law = Law {
            id: "L632".into(),
            name: "표기변형시험법".into(),
            doc: String::new(),
            own_name: None,
            org: String::new(),
            context: false,
            annex_known: false,
            alias_text: String::new(),
            articles: vec![
                // 1) 공백·전각·중첩 괄호 조문 머리말 제거 + 부칙 공포번호/병렬 억제
                Art {
                    code: PInt::small(1000),
                    text: "제 1 조 （목적（세부）） 부칙 <법률 제12345호, 2020. 1. 1.> 제1조 및 제2조는 적용하지 아니하고, 부칙 법률 제9999호 제3조 및 제4조도 제외한다.".into(),
                    deleted: false,
                    paras: vec![
                        // 2) 공백 표기 인용 + 오탐 경계 반례(분수/단위/목적·목록)
                        Para {
                            no: PInt::small(1),
                            text: "제 10 조 의 2 제 1 항 제 3 호 의 2 가 목에 따르되, 제10조의 2분의 1과 제10조의 3년 및 제10조 제1호 다 목적과 제10조 제1호 가 목록은 구분한다.".into(),
                            deleted: false,
                            items: vec![],
                        },
                        // 3) 40자 초과/중첩 괄호 조문 제목 뒤 제2항이 제10조에 결합
                        Para {
                            no: PInt::small(2),
                            text: "제10조(장기요양급여의 종류 및 내용(방문요양 및 시설급여를 모두 포함한다)과 그 지급 기준에 관한 특례) 제2항에 따른다.".into(),
                            deleted: false,
                            items: vec![],
                        },
                        // 4) 무괄호 법령명·이하에서·무따옴표 약칭
                        Para {
                            no: PInt::small(3),
                            text: "건축법(이하에서 기준법이라 한다)에 따라 기준법 제11조를 적용한다.".into(),
                            deleted: false,
                            items: vec![],
                        },
                    ],
                    own_name: None,
                },
                // 5) 중복 항번호(para.no == 2 두 개, 앞 항에만 호 존재)에서 상대 호 인용 보존
                Art {
                    code: PInt::small(2000),
                    text: String::new(),
                    deleted: false,
                    paras: vec![
                        Para {
                            no: PInt::small(2),
                            text: "② 제 1 호 의 2 다 목에 따른다.".into(),
                            deleted: false,
                            items: vec![Item { no: PInt::small(1002), text: "1의2. 항목".into(), subs: vec![] }],
                        },
                        Para {
                            no: PInt::small(2),
                            text: "② 호가 없는 중복 항".into(),
                            deleted: false,
                            items: vec![],
                        },
                    ],
                    own_name: None,
                },
            ],
        };
        let out = resolve_one(&law, &ctx);

        // 조 1 머리말(제1조) 및 부칙 공포번호·병렬(제1~4조)은 0건이어야 한다.
        assert!(
            out.refs.iter().all(|r| !(r.src_art.v == 1000 && r.src_para.v == 0)),
            "조문 머리말 또는 부칙 병렬 인용이 누출됨: {:?}",
            out.refs.iter().filter(|r| r.src_art.v == 1000 && r.src_para.v == 0).map(|r| (r.dst_art, &r.quote)).collect::<Vec<_>>()
        );

        // para 1: 제10조의2 제1항 제3호의2 가목 + 오탐 경계 반례 4건
        let p1: Vec<(i64, i64, i64, i64)> = out
            .refs
            .iter()
            .filter(|r| r.src_art.v == 1000 && r.src_para.v == 1)
            .map(|r| (r.dst_art, r.dst_para, r.dst_item, r.dst_mok))
            .collect();
        assert_eq!(
            p1,
            vec![
                (10002, 1, 3002, 1), // 제 10 조 의 2 제 1 항 제 3 호 의 2 가 목
                (10000, 0, 0, 0),    // 제10조의 2분의 1 -> 가지번호 아님
                (10000, 0, 0, 0),    // 제10조의 3년 -> 가지번호 아님
                (10000, 0, 1000, 0), // 제10조 제1호 다 목적 -> 목 아님
                (10000, 0, 1000, 0), // 제10조 제1호 가 목록 -> 목 아님
            ]
        );

        // para 2: 긴/중첩 괄호 조문 제목 뒤 제2항이 제10조에 결합
        let p2: Vec<(i64, i64)> = out
            .refs
            .iter()
            .filter(|r| r.src_art.v == 1000 && r.src_para.v == 2)
            .map(|r| (r.dst_art, r.dst_para))
            .collect();
        assert_eq!(p2, vec![(10000, 2)]);

        // para 3: 무괄호 법령명·이하에서·무따옴표 약칭 -> L_EXT 제11조
        let p3: Vec<(Option<&str>, i64)> = out
            .refs
            .iter()
            .filter(|r| r.src_art.v == 1000 && r.src_para.v == 3)
            .map(|r| (r.dst.as_deref(), r.dst_art))
            .collect();
        assert_eq!(p3, vec![(Some("L_EXT"), 11000)]);

        // art 2000: 중복 항번호에서도 상대 호 인용 제 1 호 의 2 다 목 해소
        let a2: Vec<(i64, i64, i64, i64)> = out
            .refs
            .iter()
            .filter(|r| r.src_art.v == 2000)
            .map(|r| (r.dst_art, r.dst_para, r.dst_item, r.dst_mok))
            .collect();
        assert_eq!(a2, vec![(2000, 2, 1002, 3)]);
    }

    #[test]
    fn resolve_delegation_hierarchy_and_nonstandard_parents_579() {
        let mut ctx = Ctx::default();
        ctx.add(&LawHead {
            id: "L_ENV".into(),
            kind: "법률".into(),
            name: "환경시험법".into(),
            org: String::new(),
            context: false,
            articles: vec![
                ArtHead { code: PInt::small(1000), deleted: false },
                ArtHead { code: PInt::small(5000), deleted: false },
            ],
        });
        ctx.add(&LawHead {
            id: "D_ENV".into(),
            kind: "대통령령".into(),
            name: "환경시험법 시행령".into(),
            org: String::new(),
            context: false,
            articles: vec![ArtHead { code: PInt::small(3000), deleted: false }],
        });
        ctx.add(&LawHead {
            id: "R_ENV".into(),
            kind: "부령".into(),
            name: "환경시험법 시행규칙".into(),
            org: String::new(),
            context: false,
            articles: vec![ArtHead { code: PInt::small(4000), deleted: false }],
        });
        ctx.add(&LawHead {
            id: "L_CIV".into(),
            kind: "법률".into(),
            name: "국가공무원법".into(),
            org: String::new(),
            context: false,
            articles: vec![ArtHead { code: PInt::small(46000), deleted: false }],
        });
        ctx.add(&LawHead {
            id: "L_LOC".into(),
            kind: "법률".into(),
            name: "지방공무원법".into(),
            org: String::new(),
            context: false,
            articles: vec![ArtHead { code: PInt::small(45000), deleted: false }],
        });
        ctx.finish();

        // 1) 병렬/선택 위임, 에서 정하는, 별표 위임, 행정규칙 위임(고시/훈령/예규/지침, 정하여 고시), 복합 상대 인용, *부령
        let law = Law {
            id: "L_ENV".into(),
            name: "환경시험법".into(),
            doc: String::new(),
            own_name: None,
            org: String::new(),
            context: false,
            annex_known: true,
            alias_text: String::new(),
            articles: vec![Art {
                code: PInt::small(5000),
                text: String::new(),
                deleted: false,
                paras: vec![
                    Para {
                        no: PInt::small(1),
                        text: "세부기준은 대통령령 또는 환경부령으로 정하고, 절차는 훈령 및 고시에서 정한다.".into(),
                        deleted: false,
                        items: vec![],
                    },
                    Para {
                        no: PInt::small(2),
                        text: "한도는 대통령령 별표 1에서 정하는 바에 따르고, 「건축법」 별표 2는 제외하며, 환경부장관이 정하여 고시한다. 신고시로 정하는 기간은 제외한다.".into(),
                        deleted: false,
                        items: vec![],
                    },
                    Para {
                        no: PInt::small(3),
                        text: "이 법 시행령 제3조, 법 시행규칙 제4조 및 환경부령 제4조를 적용한다.".into(),
                        deleted: false,
                        items: vec![],
                    },
                ],
                own_name: None,
            }],
        };
        let out = resolve_one(&law, &ctx);
        let deleg_tos: Vec<&str> = out.deleg.iter().map(|d| d.to.as_str()).collect();
        assert_eq!(
            deleg_tos,
            vec!["대통령령", "환경부령", "훈령", "고시", "대통령령", "고시"],
            "병렬/행정규칙/별표/정하여고시 위임 추출 및 복합어 오탐 차단 (#579)"
        );
        let ref_targets: Vec<(Option<&str>, i64)> = out.refs.iter().map(|r| (r.dst.as_deref(), r.dst_art)).collect();
        assert_eq!(
            ref_targets,
            vec![(Some("D_ENV"), 3000), (Some("R_ENV"), 4000), (Some("R_ENV"), 4000)],
            "복합 상대 하위법령 인용 및 *부령 해소 (#579)"
        );

        // 하위법령 별표 위임은 to 를 붙여 보존하고 타법 별표는 계속 제외
        let annexes = annex_one(&law).unwrap();
        assert_eq!(annexes.len(), 1);
        assert_eq!(annexes[0].to.as_deref(), Some("대통령령"));
        assert_eq!(annexes[0].annex, Int::Small(1000));

        // 2) 시행령에서 '영 시행규칙 제4조', '같은 영 시행규칙 제4조' 해소
        let dec = Law {
            id: "D_ENV".into(),
            name: "환경시험법 시행령".into(),
            doc: String::new(),
            own_name: None,
            org: String::new(),
            context: false,
            annex_known: false,
            alias_text: String::new(),
            articles: vec![Art {
                code: PInt::small(3000),
                text: String::new(),
                deleted: false,
                paras: vec![Para {
                    no: PInt::small(1),
                    text: "영 시행규칙 제4조 및 같은 영 시행규칙 제4조에 따른다.".into(),
                    deleted: false,
                    items: vec![],
                }],
                own_name: None,
            }],
        };
        let dout = resolve_one(&dec, &ctx);
        let dtargets: Vec<(Option<&str>, i64)> = dout.refs.iter().map(|r| (r.dst.as_deref(), r.dst_art)).collect();
        assert_eq!(dtargets, vec![(Some("R_ENV"), 4000), (Some("R_ENV"), 4000)]);

        // 3) 비정형 하위법령(공무원보수규정): 제1조 유일 모법이면 '법 제46조' 해소, 복수 모법이면 고르지 않음
        let pay_reg = Law {
            id: "D_PAY".into(),
            name: "공무원보수규정".into(),
            doc: String::new(),
            own_name: None,
            org: String::new(),
            context: false,
            annex_known: false,
            alias_text: String::new(),
            articles: vec![
                Art {
                    code: PInt::small(1000),
                    text: "이 영은 「국가공무원법」에서 위임된 보수에 관한 사항을 규정한다.".into(),
                    deleted: false,
                    paras: vec![],
                    own_name: None,
                },
                Art {
                    code: PInt::small(2000),
                    text: "법 제46조에 따라 보수를 지급한다.".into(),
                    deleted: false,
                    paras: vec![],
                    own_name: None,
                },
            ],
        };
        let pout = resolve_one(&pay_reg, &ctx);
        assert_eq!(pout.refs.len(), 1);
        assert_eq!(pout.refs[0].dst.as_deref(), Some("L_CIV"));
        assert_eq!(pout.refs[0].dst_art, 46000);

        let ambig_reg = Law {
            id: "D_AMB".into(),
            name: "공무원수당등에관한규정".into(),
            doc: String::new(),
            own_name: None,
            org: String::new(),
            context: false,
            annex_known: false,
            alias_text: String::new(),
            articles: vec![
                Art {
                    code: PInt::small(1000),
                    text: "이 영은 「국가공무원법」 및 「지방공무원법」에서 위임된 사항을 정한다.".into(),
                    deleted: false,
                    paras: vec![],
                    own_name: None,
                },
                Art {
                    code: PInt::small(2000),
                    text: "법 제46조에 따른다.".into(),
                    deleted: false,
                    paras: vec![],
                    own_name: None,
                },
            ],
        };
        let aout = resolve_one(&ambig_reg, &ctx);
        assert!(aout.refs.is_empty(), "복수 모법이면 임의로 한쪽을 고르지 않음 (#579)");
    }
}

//! 인용이 가리키는 조항을 찾습니다. `제1항`, `법 제3조`, `같은 조 제2항`, `「민법」 제5조 및 제6조`.

use crate::law::{key, Index, Place, Unit};
use crate::names::{quotes, Names, Target};
use regex::Regex;
use serde::Serialize;
use std::sync::LazyLock;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LawRef {
    /// 말뭉치에 있는 법령(법령 번호)
    Id(String),
    /// 이름은 알지만 말뭉치에 없거나, 같은 이름이 둘 이상
    Name(String),
}

#[derive(Clone, Debug, Serialize)]
pub struct Ref {
    /// 원문의 글자 구간
    pub at: [usize; 2],
    pub law: LawRef,
    #[serde(flatten)]
    pub place: Place,
    /// `ok` 있음, `missing` 그 법령에 그 조항이 없음, `external` 말뭉치 밖,
    /// `doc` 별표·서식의 번호, `unknown` 어느 법령인지 글에서 알 수 없음
    pub status: &'static str,
    /// 법령이나 조를 어디서 알았는가
    pub how: &'static str,
    /// 바로 앞 인용부터 이 인용까지: `제3조부터 제7조까지`
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub range: bool,
    /// 앞 인용의 조를 이어받는 읽기도 되면 그 자리: `제3조제1호에 따른 서류, 제2호에 따른 서류`
    #[serde(skip_serializing_if = "Option::is_none")]
    pub or: Option<(LawRef, Place)>,
}

/// 앞서 나온 인용이나 법령 이름
#[derive(Clone)]
struct Prev {
    end: usize,
    depth: usize,
    law: LawRef,
    place: Place,
    /// 조항까지 적었는가. 아니면 법령 이름만
    placed: bool,
    status: &'static str,
}

const MOK: &str = "가나다라마바사아자차카타파하거너더러머버서어저처커터퍼허";

static PART: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"제(\d+)(편|장|절|관|조|항|호)(?:의(\d+))?|([가-힣])목").unwrap());
static FILL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\([^()]*\)|각\s*(?:호|목|항)\s*외의\s*부분|각\s*(?:호|목|항)|본문|단서|전단|후단|(?:의\s*)?규정|(?:같은|이|동)\s*(?:조|항|호)").unwrap()
});
static JOIN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(?:\s|,|ㆍ|·|및|또는|와|과|이나|나|부터|까지|내지|에서|그리고|의)*$").unwrap());
static RANGE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*(?:부터|내지)\s*$").unwrap());
static SERIES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*(?:에\s*따른|에\s*따라|에\s*의한|에\s*의하여|에서|의)\s[^.]*(?:,|및|또는|ㆍ)\s*$").unwrap());
static SCOPE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"^(?:까지)?에서(?:는)?\s*(?:같다|["“])"#).unwrap());
static AFTER_NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*(?:\([^()]*\)\s*|<[^<>]*>\s*)*(?:중\s*)?(?:\(\s*)?$").unwrap());
static REL_LAW: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?:^|[^가-힣])(같은|동|이)\s?(법률|법|영|규칙|조례|규정)(?:\s?(시행령|시행규칙))?\s*(?:중\s*)?(?:\(\s*)?$").unwrap());
static SHORT_LAW: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?:^|[^가-힣])(법|영|규칙|조례)\s*(?:중\s*)?(?:\(\s*)?$").unwrap());
static REL_PLACE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?:^|[^가-힣])(같은|동|이)\s?(조|항|호)\s*$").unwrap());
static DOC: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?:별지|비고|(?:같은|이|동)\s?표|별표(?:\s*\d+(?:의\d+)?)?|서식|법률|령|부칙|고시|훈령|예규|공고|조약|조례|규칙|지침|지시|결정|번호)\s*$").unwrap());
static BARE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"((?:[가-힣ㆍ·]+\s){0,7}[가-힣ㆍ·]*(?:법|법률|령|규칙|규정|조례))\s*(?:중\s*)?$").unwrap());

/// 인용 토큰의 글을 (조보다 큰 묶음인가, 조, 항, 호, 목)으로
fn parse(base: &str) -> Option<(bool, Place)> {
    let mut p = Place::default();
    let mut big = false;
    for c in PART.captures_iter(base) {
        if let Some(m) = c.get(4) {
            p.mok = MOK.chars().position(|x| m.as_str().starts_with(x))? as u32 + 1;
            continue;
        }
        let n: u32 = c[1].parse().ok()?;
        let b: u32 = c.get(3).map_or(Some(0), |m| m.as_str().parse().ok())?;
        match &c[2] {
            "조" => p.art = n.checked_mul(1000)?.checked_add(b)?,
            "항" => p.para = n,
            "호" => p.item = n.checked_mul(1000)?.checked_add(b)?,
            _ => big = true,
        }
    }
    Some((big, p))
}

/// 앞 인용의 자리에서, 이 인용이 적지 않은 윗자리를 물려받는다
fn inherit(from: Place, p: Place) -> Place {
    if p.art > 0 {
        p
    } else if p.para > 0 {
        Place { art: from.art, ..p }
    } else if p.item > 0 {
        Place { art: from.art, para: from.para, ..p }
    } else {
        Place { art: from.art, para: from.para, item: from.item, ..p }
    }
}

/// 앞 인용과 이 인용이 적은 자리의 높이가 같은가
fn same_level(a: Place, b: Place) -> bool {
    if b.mok > 0 { a.mok > 0 } else if b.item > 0 { a.item > 0 && a.mok == 0 } else { a.para > 0 && a.item == 0 }
}

/// 시행령 → 모법, 시행규칙 → 시행령·모법의 이름
pub fn parent(own: &str, short: &str) -> Option<String> {
    let n = key(own);
    let base = n.strip_suffix("시행령").or_else(|| n.strip_suffix("시행규칙"));
    match (short, base) {
        ("법", Some(b)) => Some(b.to_string()),
        ("영", Some(b)) if n.ends_with("시행규칙") => Some(format!("{b}시행령")),
        _ => None,
    }
}

pub struct Scan<'a> {
    pub index: &'a Index,
    pub own: &'a str,
    pub own_id: &'a str,
    pub names: &'a Names,
}

impl Scan<'_> {
    fn law(&self, name: &str) -> LawRef {
        match self.index.find(name) {
            Some(i) => LawRef::Id(self.index.laws[i].id.clone()),
            None => LawRef::Name(key(name)),
        }
    }

    fn name_of(&self, l: &LawRef) -> String {
        match l {
            LawRef::Id(id) if id == self.own_id => key(self.own),
            LawRef::Id(id) => self.index.by_id(id).map_or(String::new(), |i| key(&self.index.laws[i].name)),
            LawRef::Name(n) => n.clone(),
        }
    }

    /// 글 하나의 인용을 앞에서부터 잇는다. `n` 은 글의 차례
    pub fn unit(&self, n: usize, u: &Unit) -> Vec<Ref> {
        let chars: Vec<char> = u.text.chars().collect();
        let cut = |a: usize, b: usize| chars[a.min(b)..b].iter().collect::<String>();
        let own = LawRef::Id(self.own_id.to_string());
        let quotes = quotes(u);
        // 글자마다 괄호 깊이
        let mut depth = vec![0usize; chars.len() + 1];
        for (i, c) in chars.iter().enumerate() {
            depth[i + 1] = match c {
                '(' | '[' | '{' => depth[i] + 1,
                ')' | ']' | '}' => depth[i].saturating_sub(1),
                _ => depth[i],
            };
        }
        let is_act = !["령", "규칙", "규정", "조례"].iter().any(|x| key(self.own).ends_with(x));
        let mut out: Vec<Ref> = vec![];
        let mut seen: Vec<Prev> = vec![];
        // `같은 법` 이 가리킬 법령, 그리고 `같은 영`·`같은 규칙`
        let mut last: Option<LawRef> = None;
        let (mut last_act, mut last_decree, mut last_rule): (Option<LawRef>, Option<LawRef>, Option<LawRef>) = (None, None, None);
        let note = |law: &LawRef, act: &mut Option<LawRef>, decree: &mut Option<LawRef>, rule: &mut Option<LawRef>| {
            let name = self.name_of(law);
            let slot = if name.ends_with('령') { decree } else if name.ends_with("규칙") { rule } else if name.ends_with('법') || name.ends_with("법률") { act } else { return };
            *slot = Some(law.clone());
        };
        let heading = if u.kind == "article" { u.lattice.tokens.first().filter(|t| t.kind == "REF").map(|t| t.at[1]) } else { None };
        for t in u.lattice.tokens.iter().filter(|t| t.kind == "REF") {
            let [s, e] = t.at;
            // 따옴표 안은 다른 글을 옮긴 것이고, 조 제목의 번호는 자기 번호다
            if heading.is_some_and(|h| e <= h) || quotes.iter().any(|&(a, b)| a <= s && e <= b) {
                continue;
            }
            let d = depth[s];
            if let Some(name) = t.base.strip_prefix('「') {
                let law = self.law(name.trim_end_matches('」'));
                note(&law, &mut last_act, &mut last_decree, &mut last_rule);
                last = Some(law.clone());
                seen.push(Prev { end: e, depth: d, law, place: Place::default(), placed: false, status: "ok" });
                continue;
            }
            let Some((big, p)) = parse(&t.base) else { continue };
            let pre = cut(s.saturating_sub(90), s);
            let next = cut(e, (e + 4).min(chars.len()));
            if big || next.trim_start().starts_with("서식") {
                continue;
            }
            // 괄호 속 인용을 건너뛰어, 같은 깊이의 앞 인용을 본다. 괄호의 첫 인용이면 괄호 앞의 것
            let prev = seen.iter().rev().find(|x| x.depth <= d && depth[x.end..=s].iter().all(|&y| y >= x.depth)).cloned();
            let gap = prev.as_ref().map(|x| cut(x.end, s)).unwrap_or_default();
            let bare_gap = FILL.replace_all(&gap, "").into_owned();
            let chained = prev.as_ref().is_some_and(|x| x.depth == d && JOIN.is_match(&bare_gap) || matches!(bare_gap.trim(), "(" | "[") && p.art == 0);
            if p.art == 0 && (DOC.is_match(&pre) && p.para == 0 && !pre.trim_end().ends_with("부칙") || chained && prev.as_ref().is_some_and(|x| x.status == "doc")) {
                let name = DOC.find(&pre).map_or(String::new(), |m| m.as_str().trim().to_string());
                let law = if chained && name.is_empty() { prev.unwrap().law } else { LawRef::Name(name) };
                seen.push(Prev { end: e, depth: d, law: law.clone(), place: p, placed: true, status: "doc" });
                out.push(Ref { at: [s, e], law, place: p, status: "doc", how: "doc", range: false, or: None });
                continue;
            }
            let unknown = |w: &str| LawRef::Name(w.to_string());
            let mut lost = false;
            let rel = REL_PLACE.captures(&pre).map(|c| (c[1].to_string(), c[2].to_string()));
            let rel_law = REL_LAW.captures(&pre).filter(|c| {
                // 시행령의 `(…)이 법 제3조` 에서 `이` 는 주격 조사다
                &c[1] != "이" || c.get(3).is_none() && match &c[2] {
                    "법" | "법률" => is_act,
                    "영" => !is_act && !key(self.own).ends_with("규칙"),
                    _ => !is_act,
                }
            });
            let (law, from, how): (LawRef, Place, &'static str) = if p.art > 0 {
                let named = prev.as_ref().filter(|x| !x.placed && AFTER_NAME.is_match(&gap)).map(|x| x.law.clone());
                if let Some(l) = named {
                    (l, p, "name")
                } else if let Some(c) = rel_law {
                    let same = &c[1] != "이";
                    let l = match (same, &c[2], c.get(3)) {
                        (false, ..) => Some(own.clone()),
                        (_, _, Some(suffix)) => last_act.as_ref().or(last.as_ref()).map(|l| self.law(&format!("{}{}", self.name_of(l), suffix.as_str()))),
                        (_, "영", _) => last_decree.clone().or(last.clone()),
                        (_, "규칙", _) => last_rule.clone().or(last.clone()),
                        (_, "법" | "법률", _) => last_act.clone().or(last.clone()),
                        _ => last.clone(),
                    };
                    lost = l.is_none();
                    (l.unwrap_or_else(|| unknown(&format!("{} {}", &c[1], &c[2]))), p, if same { "same" } else { "this" })
                } else if let Some(Target::Law(name)) = self.names.law_before(&pre, n, s, u.place) {
                    (self.law(&name), p, "alias")
                } else if let Some(c) = SHORT_LAW.captures(&pre) {
                    let l = parent(self.own, &c[1]).map(|x| self.law(&x));
                    lost = l.is_none();
                    (l.unwrap_or_else(|| unknown(&c[1])), p, "parent")
                } else if let Some(x) = prev.as_ref().filter(|_| chained) {
                    lost = x.status == "unknown";
                    (x.law.clone(), p, "chain")
                } else if let Some(name) = self.bare(&pre) {
                    (self.law(&name), p, "bare")
                } else {
                    (own.clone(), p, "own")
                }
            } else if let Some((w, lv)) = &rel {
                if w == "이" {
                    (own.clone(), inherit(u.place, p), "this")
                } else if let Some(x) = out.iter().rev().find(|x| x.status != "doc") {
                    let mut from = x.place;
                    if lv == "조" {
                        from.para = 0;
                    }
                    lost = x.status == "unknown";
                    (x.law.clone(), inherit(from, p), "same")
                } else {
                    (own.clone(), inherit(u.place, p), "same")
                }
            } else if let Some(x) = prev.as_ref().filter(|x| chained && x.placed) {
                lost = x.status == "unknown";
                (x.law.clone(), inherit(x.place, p), "chain")
            } else {
                (own.clone(), inherit(u.place, p), "own")
            };
            let check = |law: &LawRef, p: Place| match law {
                LawRef::Name(_) => "external",
                LawRef::Id(id) => {
                    if self.index.by_id(id).is_some_and(|i| self.index.has(i, p)) { "ok" } else { "missing" }
                }
            };
            let mut status = if lost { "unknown" } else { check(&law, from) };
            let (mut law, mut from, mut how) = (law, from, how);
            let mut or = None;
            // `「군사법원법」 제139조제1호에 따른 출석서약서, 제2호에 따른 납입약정서`,
            // `「형법」 제287조의 죄, 제297조의 죄`. 자기 법령에 그 조가 없으면 앞 인용의 법령이다
            if how == "own" || how == "chain" && status == "missing" && law == own {
                let before = seen.iter().rev().find(|x| x.placed && x.status != "doc" && x.status != "unknown" && (p.art == 0 || x.law != own));
                if let Some(x) = before.filter(|x| x.depth <= d && (p.art > 0 && status == "missing" || SERIES.is_match(&FILL.replace_all(&cut(x.end, s), "")) && (p.art > 0 || same_level(x.place, p)))) {
                    let y = (x.law.clone(), inherit(x.place, p));
                    if check(&y.0, y.1) == "ok" && y != (law.clone(), from) {
                        if status == "ok" {
                            or = Some(y);
                        } else {
                            (law, from, how, status) = (y.0, y.1, "series", "ok");
                        }
                    }
                }
            }
            // `제352조(제347조 및 제348조의 상습범)`, `제3호부터 제6호까지의 사항(제3호 중 …)`: 괄호 앞 인용의 법령일 수도 있다
            // `(… 이하 이 조 및 제12조의2에서 같다)` 는 쓰이는 범위를 적은 것이라 자기 법령이다
            let scope = SCOPE.is_match(&cut(e, (e + 12).min(chars.len()))) && pre.rfind("이하").is_some_and(|i| !pre[i..].contains(')'));
            if how == "own" && d > 0 && !scope {
                if let Some(x) = prev.as_ref().filter(|x| x.placed && x.depth < d && x.status != "doc" && x.status != "unknown") {
                    let y = (x.law.clone(), inherit(x.place, p));
                    if check(&y.0, y.1) == "ok" && y != (law.clone(), from) {
                        if status == "ok" {
                            or = or.or(Some(y));
                        } else {
                            (law, from, how, status) = (y.0, y.1, "paren", "ok");
                        }
                    }
                }
            }
            // `거목(巨木)`: 그런 목이 없으면 조항 번호가 아니라 낱말이다
            if status == "missing" && how == "own" && p.art + p.para + p.item == 0 && p.mok > 14 {
                continue;
            }
            if how != "own" && how != "this" && status != "unknown" {
                last = Some(law.clone());
            }
            if law != own && status != "unknown" {
                note(&law, &mut last_act, &mut last_decree, &mut last_rule);
            }
            seen.push(Prev { end: e, depth: d, law: law.clone(), place: from, placed: true, status });
            out.push(Ref { at: [s, e], law, place: from, status, how, range: RANGE.is_match(&bare_gap), or });
        }
        out
    }

    /// `「」` 없이 쓴 법령 이름: `민법 제5조`. 색인에 있는 가장 긴 이름. 법령 이름 꼴인데 없으면 그대로(말뭉치 밖)
    fn bare(&self, pre: &str) -> Option<String> {
        let c = BARE.captures(pre)?;
        let words: Vec<&str> = c[1].split_whitespace().collect();
        (0..words.len()).map(|i| words[i..].join(" ")).find(|w| self.index.find(w).is_some()).or_else(|| {
            let w = words.last()?;
            (w.chars().count() > 2 && !w.ends_with("규정") && !w.ends_with("명령")).then(|| w.to_string())
        })
    }
}

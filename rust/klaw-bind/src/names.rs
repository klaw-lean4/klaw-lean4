//! 기호표: 약칭 `(이하 "시설"이라 한다)` 과 정의어 `"시설"이란 … 말한다` 를 모으고, 쓰인 곳을 잇습니다.

use crate::law::{Law, Place, Unit};
use regex::Regex;
use serde::Serialize;
use std::collections::HashMap;
use std::sync::LazyLock;

/// 어디까지 쓰이는가
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Scope {
    /// `법령` `장` `조` `항` `호` `목`. `장`(편·장·절·관)은 경계를 모르므로 선언한 뒤부터 끝까지로 본다
    pub level: &'static str,
    /// `이 조 및 제91조에서` 처럼 더 적은 조
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub also: Vec<u32>,
    /// `제24조의10까지에서`
    #[serde(skip_serializing_if = "Option::is_none")]
    pub until: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Target {
    /// 법령 이름
    Law(String),
    /// 선언한 글 안의 이름 덩이(글자 구간). 어디까지가 덩이인지 갈리면 모두
    Phrase(Vec<[usize; 2]>),
    /// 정의한 글: `…를 말한다`
    Body([usize; 2]),
}

#[derive(Clone, Debug, Serialize)]
pub struct Symbol {
    pub id: usize,
    /// `alias` 약칭, `term` 정의어
    pub kind: &'static str,
    pub name: String,
    pub scope: Scope,
    /// 선언한 글의 차례와 자리, 글자 구간
    pub unit: usize,
    #[serde(flatten)]
    pub place: Place,
    pub at: [usize; 2],
    pub target: Target,
    /// 약칭의 괄호가 열리는 글자. 정의어면 0
    #[serde(skip)]
    pub paren: usize,
}

#[derive(Clone, Debug, Serialize)]
pub struct NameUse {
    pub at: [usize; 2],
    /// 가리키는 기호. 둘 이상이면 후보
    pub syms: Vec<usize>,
    /// 윗법령의 정의어면 그 법령 번호. `syms` 는 그 법령의 기호표를 가리킨다
    #[serde(skip_serializing_if = "Option::is_none")]
    pub law: Option<String>,
    /// 뒤에 명사가 더 이어지는가: 약칭 `시설` 과 `시설 사용`
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub part: bool,
}

static ALIAS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"이하\s*(?:([^()\[\]"“]{1,40}?)에서(?:는)?\s*)?(?:각각\s*)?((?:["“][^"”]{1,60}["”]\s*(?:,|및|또는|ㆍ)?\s*)+)(?:이?라|으?로)?(?:고)?\s*(?:한다|하고|하며|하여)"#).unwrap()
});
static QUOTED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"["“]([^"”]{1,60})["”]"#).unwrap());
static TERM: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"^\s*(?:[①-⑳㉑-㉟㊱-㊿]|\d+(?:의\d+)?\.|[가-힣]\.|\d+\)|[가-힣]\))?\s*((?:["“][^"”]{1,60}["”]\s*(?:\([^()]*\)\s*)?(?:,|및|또는|ㆍ)?\s*)+)(?:이란|란|이라\s*함은|라\s*함은)"#).unwrap()
});
static USED_IN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"이\s*(법|영|규칙|조례|규정|편|장|절|관|조|항)에서\s*(?:사용하는\s*)?(?:용어|["“])"#).unwrap());
static ART: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"제(\d+)조(?:의(\d+))?").unwrap());

/// `①` 은 낱말 글자가 아니다
fn is_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c.is_alphabetic()
}

fn level(w: &str) -> &'static str {
    match w {
        "편" | "장" | "절" | "관" => "장",
        "조" => "조",
        "항" => "항",
        "호" => "호",
        "목" => "목",
        _ => "법령",
    }
}

/// 바이트 자리 → 글자 자리
fn char_at(s: &str, b: usize) -> usize {
    s[..b].chars().count()
}

#[derive(Default)]
pub struct Names {
    pub syms: Vec<Symbol>,
    by_first: HashMap<char, Vec<usize>>,
}

impl Names {
    /// 법령 하나의 선언을 모은다. 약칭이 가리키는 덩이는 `set_phrase` 로 나중에 채운다
    pub fn collect(law: &Law) -> Names {
        let mut out = Names::default();
        let mut article = ("", 0);
        for (n, u) in law.units.iter().enumerate() {
            if u.kind == "article" {
                article = (u.text.as_str(), u.place.art);
            }
            let text = &u.text;
            for c in ALIAS.captures_iter(text) {
                let whole = c.get(0).unwrap();
                let Some(paren) = open_paren(&text[..whole.start()]) else { continue };
                let scope = c.get(1).map_or(Scope { level: "법령", also: vec![], until: None }, |m| scope_of(m.as_str()));
                let before = text[..paren].trim_end();
                for q in QUOTED.captures_iter(&c[2]) {
                    let m = q.get(1).unwrap();
                    let start = c.get(2).unwrap().start() + m.start();
                    let target = match before.strip_suffix('」').and_then(|x| x.rfind('「').map(|i| x[i + '「'.len_utf8()..].to_string())) {
                        Some(name) => Target::Law(name),
                        None => Target::Phrase(vec![]),
                    };
                    let at = [char_at(text, start), char_at(text, start + m.len())];
                    out.push("alias", m.as_str(), scope.clone(), n, u, at, target, char_at(text, paren));
                }
            }
            if let Some(c) = TERM.captures(text) {
                // 조 첫머리의 `이 조에서 사용하는 용어` 가 범위를 정한다
                let head = if article.1 == u.place.art { article.0 } else { "" };
                let para = law.units[..n].iter().rev().find(|x| x.place.art == u.place.art && x.kind == "para" && x.place.para == u.place.para).map_or("", |x| x.text.as_str());
                let lv = USED_IN.captures(para).or_else(|| USED_IN.captures(head)).map_or("법령", |c| level(&c[1]));
                let body = [char_at(text, c.get(0).unwrap().end()), text.chars().count()];
                for q in QUOTED.captures_iter(&c[1]) {
                    let m = q.get(1).unwrap();
                    let start = c.get(1).unwrap().start() + m.start();
                    let at = [char_at(text, start), char_at(text, start + m.len())];
                    out.push("term", m.as_str(), Scope { level: lv, also: vec![], until: None }, n, u, at, Target::Body(body), 0);
                }
            }
        }
        out
    }

    #[allow(clippy::too_many_arguments)]
    fn push(&mut self, kind: &'static str, name: &str, scope: Scope, unit: usize, u: &Unit, at: [usize; 2], target: Target, paren: usize) {
        let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
        let id = self.syms.len();
        if let Some(c) = name.chars().next() {
            self.by_first.entry(c).or_default().push(id);
            self.syms.push(Symbol { id, kind, name, scope, unit, place: u.place, at, target, paren });
        }
    }

    /// 글 `n` 의 글자 `pos` 에서 이 기호를 쓸 수 있는가
    fn visible(&self, s: &Symbol, n: usize, pos: usize, p: Place) -> bool {
        // 약칭은 선언한 뒤부터, 정의어는 앞에서도
        if s.kind == "alias" && (n, pos) <= (s.unit, s.at[1]) {
            return false;
        }
        if n == s.unit && s.at[0] <= pos && pos < s.at[1] {
            return false;
        }
        let q = s.place;
        let inside = match s.scope.level {
            "조" => p.art == q.art,
            "항" => (p.art, p.para) == (q.art, q.para),
            "호" => (p.art, p.para, p.item) == (q.art, q.para, q.item),
            "목" => p == q,
            _ => true,
        };
        let plain = s.scope.also.is_empty() && s.scope.until.is_none() || s.scope.level != "법령";
        (plain && inside) || s.scope.also.contains(&p.art) || s.scope.until.is_some_and(|b| q.art <= p.art && p.art <= b)
    }

    /// 조 번호 바로 앞의 글이 법령의 약칭으로 끝나는가(가장 긴 것, 가장 가까운 선언)
    pub fn law_before(&self, pre: &str, n: usize, pos: usize, p: Place) -> Option<Target> {
        let t = pre.trim_end().trim_end_matches("중").trim_end();
        let hit = |s: &&Symbol| {
            matches!(s.target, Target::Law(_))
                && t.ends_with(&s.name)
                && !t[..t.len() - s.name.len()].chars().last().is_some_and(is_word)
                && self.visible(s, n, pos, p)
        };
        self.syms.iter().filter(hit).max_by_key(|s| (s.name.chars().count(), s.unit, s.at[0])).map(|s| s.target.clone())
    }

    /// 글 하나에서 기호가 쓰인 곳. `above` 는 모법·시행령의 (법령 번호, 기호표)로, 이 법령에 없는 이름만 그 정의어에서 찾는다.
    /// 따옴표 안의 이름은 쓴 것이 아니라 말 자체를 가리킨 것이므로 세지 않는다
    pub fn uses(&self, n: usize, u: &Unit, above: &[(&str, &Names)]) -> Vec<NameUse> {
        let chars: Vec<char> = u.text.chars().collect();
        let size = chars.len() + 1;
        // 명사가 시작하는 글자, 끝나는 글자, 조사나 `이다`·`하다` 가 올 수 있는 글자
        let (mut noun, mut stop, mut tail) = (vec![false; size], vec![false; size], vec![false; size]);
        for t in &u.lattice.tokens {
            if t.kind == "N" {
                noun[t.at[0]] = true;
                stop[t.at[1]] = true;
            }
            if matches!(t.kind.as_str(), "JS" | "JO" | "JG" | "JB" | "JC" | "JX" | "JQ" | "CP" | "XV") {
                tail[t.at[0]] = true;
            }
        }
        let quoted = quotes(u);
        let mut out: Vec<NameUse> = vec![];
        let mut i = 0;
        while i < chars.len() {
            if i > 0 && is_word(chars[i - 1]) && is_word(chars[i]) {
                i += 1;
                continue;
            }
            if let Some(&(_, b)) = quoted.iter().find(|&&(a, b)| a <= i && i < b) {
                i = b;
                continue;
            }
            // 낱말의 끝이어야 한다: 띄어 썼거나, 문장 부호거나, 조사가 올 수 있는 자리
            let ends = |e: usize| e >= chars.len() || !is_word(chars[e]) || stop[e] && tail[e];
            let find = |names: &Names, ok: &dyn Fn(&Symbol) -> bool| -> Option<(usize, Vec<usize>)> {
                let mut hit: Vec<(usize, usize)> = vec![];
                for &id in names.by_first.get(&chars[i]).map_or(&[][..], |v| v) {
                    let s = &names.syms[id];
                    if let Some(e) = matches_at(&chars, i, &s.name).filter(|&e| ends(e) && ok(s)) {
                        hit.push((e, id));
                    }
                }
                let e = hit.iter().map(|x| x.0).max()?;
                let mut syms: Vec<usize> = hit.into_iter().filter(|x| x.0 == e).map(|x| x.1).collect();
                // 좁은 범위의 선언이 있으면 그것을 쓴다. 범위가 같으면 모두 후보
                let rank = |id: usize| ["목", "호", "항", "조", "장", "법령"].iter().position(|&l| l == names.syms[id].scope.level);
                let top = syms.iter().map(|&x| rank(x)).min()?;
                syms.retain(|&x| rank(x) == top);
                Some((e, syms))
            };
            let own = find(self, &|s| self.visible(s, n, i, u.place)).map(|(e, v)| (e, v, None));
            let hit = own.or_else(|| {
                above.iter().find_map(|(id, names)| find(names, &|s| s.kind == "term" && s.scope.level == "법령").map(|(e, v)| (e, v, Some(id.to_string()))))
            });
            let Some((e, syms, law)) = hit else {
                i += 1;
                continue;
            };
            let part = e + 1 < chars.len() && chars[e] == ' ' && noun[e + 1];
            out.push(NameUse { at: [i, e], syms, law, part });
            i = e;
        }
        out
    }
}

/// 따옴표로 묶은 글자 구간
pub fn quotes(u: &Unit) -> Vec<(usize, usize)> {
    let (mut out, mut open) = (vec![], None);
    for t in &u.lattice.tokens {
        match t.kind.as_str() {
            "QO" => open = open.or(Some(t.at[0])),
            "QC" => out.extend(open.take().map(|a| (a, t.at[1]))),
            _ => {}
        }
    }
    out
}

/// `i` 부터 이름이 적혀 있으면 끝 자리. 띄어쓰기는 이름과 원문이 달라도 된다
fn matches_at(chars: &[char], i: usize, name: &str) -> Option<usize> {
    let mut p = i;
    for c in name.chars().filter(|c| !c.is_whitespace()) {
        while p > i && p < chars.len() && chars[p] == ' ' {
            p += 1;
        }
        if chars.get(p) != Some(&c) {
            return None;
        }
        p += 1;
    }
    Some(p)
}

/// 아직 닫히지 않은 마지막 여는 괄호의 바이트 자리
fn open_paren(s: &str) -> Option<usize> {
    let mut depth = 0;
    for (i, c) in s.char_indices().rev() {
        match c {
            ')' | ']' | '}' => depth += 1,
            '(' | '[' | '{' if depth == 0 => return Some(i),
            '(' | '[' | '{' => depth -= 1,
            _ => {}
        }
    }
    None
}

fn scope_of(w: &str) -> Scope {
    let arts: Vec<u32> = ART.captures_iter(w).filter_map(|c| Some(c[1].parse::<u32>().ok()? * 1000 + c.get(2).map_or(0, |m| m.as_str().parse().unwrap_or(0)))).collect();
    let this = ["조", "항", "호", "목", "편", "장", "절", "관"].into_iter().find(|l| w.contains(&format!("이 {l}")) || w.contains(&format!("이{l}")));
    if w.contains("까지") && !arts.is_empty() {
        return Scope { level: "법령", also: vec![], until: arts.last().copied() };
    }
    Scope { level: if this.is_none() && !arts.is_empty() { "법령" } else { this.map_or("법령", level) }, also: arts, until: None }
}

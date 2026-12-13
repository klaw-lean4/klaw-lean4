//! `cases.txt` 의 지어낸 법령을 이어, 글마다 적어 둔 기대값과 똑같은지 봅니다.

use klaw_bind::bound::{above, bind, Frame, Slot, Tools};
use klaw_bind::law::{Entry, Index, Law, Place};
use klaw_bind::names::{Names, Target};
use klaw_bind::refs::LawRef;
use klaw_bind::reject::{Nouns, RULES};
use klaw_syntax::{Grammar, GRAMMAR};
use serde::Deserialize;
use std::collections::HashMap;

#[derive(Deserialize)]
struct Case {
    #[serde(flatten)]
    law: Law,
    want: Vec<Vec<String>>,
}

fn place(p: Place) -> String {
    format!("{}.{}.{}.{}", p.art / 1000, p.para, p.item / 1000, p.mok)
}

fn frame(f: &Frame) -> String {
    let one = |s: &Slot| s.iter().map(|x| x.clone().unwrap_or("-".into())).collect::<Vec<_>>().join("|");
    let neg: Vec<&str> = f.neg.iter().map(|&n| if n { "아니" } else { "+" }).collect();
    format!("뼈대 {} {} {} / {} / {} / {}", one(&f.verb), one(&f.modality), neg.join("|"), one(&f.topic), one(&f.subject), one(&f.object))
}

#[test]
fn cases() {
    let cases: Vec<Case> = include_str!("cases.jsonl").lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    let entry = |l: &Law| {
        let mut arts: HashMap<u32, Vec<(u32, Vec<(u32, Vec<u32>)>)>> = HashMap::new();
        for p in l.units.iter().map(|u| u.place) {
            let paras = arts.entry(p.art).or_default();
            if p.para + p.item > 0 && !paras.iter().any(|x| x.0 == p.para) {
                paras.push((p.para, vec![]));
            }
            if p.item > 0 {
                paras.iter_mut().find(|x| x.0 == p.para).unwrap().1.push((p.item, vec![]));
            }
        }
        Entry { id: l.id.clone(), name: l.name.clone(), arts }
    };
    let index = Index::new(cases.iter().map(|c| entry(&c.law)).collect());
    let names: HashMap<String, Names> = cases.iter().map(|c| (c.law.id.clone(), Names::collect(&c.law))).collect();
    let (grammar, nouns) = (Grammar::parse(GRAMMAR).unwrap(), Nouns::parse(klaw_bind::NOUNS));
    let t = Tools { grammar: &grammar, nouns: &nouns, rules: RULES.iter().map(|r| r.0.to_string()).collect(), cap: 2000 };
    let mut bad = vec![];
    for c in &cases {
        let ids = above(&index, &c.law.name);
        let up: Vec<(&str, &Names)> = ids.iter().map(|id| (id.as_str(), &names[id])).collect();
        let b = bind(&t, &index, &c.law, Names::collect(&c.law), &up);
        for (n, (u, want)) in b.units.iter().zip(&c.want).enumerate() {
            let chars: Vec<char> = u.text.chars().collect();
            let cut = |at: [usize; 2]| chars[at[0]..at[1]].iter().collect::<String>();
            let mut got = vec![];
            for r in &u.refs {
                let law = match &r.law { LawRef::Id(x) | LawRef::Name(x) => x };
                got.push(format!("인용 {} → {law} {} {} {}", cut(r.at), place(r.place), r.status, r.how));
            }
            for x in &u.uses {
                let syms = x.law.as_ref().map_or(&b.symbols, |id| &names[id].syms);
                let to: Vec<String> = x.syms.iter().map(|&i| format!("{} {}", syms[i].kind, place(syms[i].place))).collect();
                got.push(format!("이름 {} → {}{}", cut(x.at), x.law.as_ref().map_or(String::new(), |l| format!("{l} ")), to.join("|")));
            }
            for s in b.symbols.iter().filter(|s| s.unit == n) {
                if let Target::Phrase(p) = &s.target {
                    got.push(format!("덩이 {} = {}", s.name, p.iter().map(|&at| cut(at)).collect::<Vec<_>>().join("|")));
                }
            }
            got.extend(u.sentences.iter().filter_map(|s| s.frame.as_ref()).map(frame));
            if &got != want {
                bad.push(format!("{} {}\n  나온 것 {got:#?}\n  적은 것 {want:#?}", c.law.name, u.text));
            }
        }
    }
    assert!(bad.is_empty(), "\n{}", bad.join("\n"));
}

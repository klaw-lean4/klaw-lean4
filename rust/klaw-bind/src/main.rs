//! klaw-bind — 3단계 의미 분석
//!
//!     klaw-bind bind   --index 색인.jsonl 법령.jsonl > 결과.jsonl
//!     klaw-bind senses [--full] [--no-rules] [--rules 조각낱말,의존명사] < 글.jsonl
//!     klaw-bind gold   < 정답.jsonl      빼기 규칙을 쓴 뒤에도 정답 구조가 남는가(klaw-syntax/score.py --bind)

use klaw_bind::bound::{above, bind, Tools};
use klaw_bind::law::{Index, Law, Unit};
use klaw_bind::names::Names;
use klaw_bind::reject::{Nouns, Rejects, RULES};
use klaw_bind::sense::{Level, Senses};
use klaw_syntax::{analyze, best_match, sentences, Grammar, Lattice, GRAMMAR};
use rayon::prelude::*;
use serde_json::json;
use std::collections::{HashMap, HashSet};
use std::error::Error;
use std::io::{BufRead, BufReader, Write};

type Res<T> = Result<T, Box<dyn Error + Send + Sync>>;

#[derive(serde::Deserialize)]
struct Gold {
    text: String,
    spans: Vec<(usize, usize)>,
    lattice: Lattice,
}

/// 한 번에 읽어 나란히 처리할 줄 수
const CHUNK: usize = 64;

fn each(r: impl BufRead, mut f: impl FnMut(&[String]) -> Res<()>) -> Res<()> {
    let mut buf = vec![];
    for l in r.lines() {
        buf.push(l?);
        if buf.len() == CHUNK {
            f(&buf)?;
            buf.clear();
        }
    }
    f(&buf)
}

fn main() -> Res<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let val = |k: &str| args.iter().position(|a| a == k).and_then(|i| args.get(i + 1)).cloned();
    let has = |k: &str| args.iter().any(|a| a == k);
    let grammar = Grammar::parse(GRAMMAR)?;
    let nouns = Nouns::parse(klaw_bind::NOUNS);
    let rules: HashSet<String> = match (val("--rules"), has("--no-rules")) {
        (_, true) => HashSet::new(),
        (Some(r), _) => r.split(',').map(String::from).collect(),
        _ => RULES.iter().map(|r| r.0.to_string()).collect(),
    };
    let cap = val("--cap").map_or(Ok(2000), |c| c.parse())?;
    let t = Tools { grammar: &grammar, nouns: &nouns, rules, cap };
    let mut w = std::io::BufWriter::new(std::io::stdout().lock());
    match args.first().map(String::as_str) {
        Some("bind") => {
            let index = val("--index").ok_or("--index 가 필요합니다")?;
            let path = args.last().unwrap();
            let open = |p: &str| -> Res<_> { Ok(BufReader::new(std::fs::File::open(p)?)) };
            let index = Index::new(open(&index)?.lines().map(|l| Ok(serde_json::from_str(&l?)?)).collect::<Res<_>>()?);
            // 첫 번째: 모든 법령의 선언을 모은다
            let mut names: HashMap<String, Names> = HashMap::new();
            each(open(path)?, |ls| {
                let v: Vec<(String, Names)> = ls.par_iter().map(|l| { let x: Law = serde_json::from_str(l)?; Ok((x.id.clone(), Names::collect(&x))) }).collect::<Res<_>>()?;
                names.extend(v);
                Ok(())
            })?;
            // 두 번째: 잇는다
            each(open(path)?, |ls| {
                let v: Vec<String> = ls
                    .par_iter()
                    .map(|l| {
                        let x: Law = serde_json::from_str(l)?;
                        let up = above(&index, &x.name);
                        let up: Vec<(&str, &Names)> = up.iter().filter_map(|id| Some((id.as_str(), names.get(id)?))).collect();
                        Ok(serde_json::to_string(&bind(&t, &index, &x, Names::collect(&x), &up))?)
                    })
                    .collect::<Res<_>>()?;
                v.iter().try_for_each(|l| writeln!(w, "{l}").map_err(Into::into))
            })?;
        }
        Some("senses") => {
            let level = if has("--full") { Level::Full } else { Level::Main };
            each(std::io::stdin().lock(), |ls| {
                let v: Vec<String> = ls
                    .par_iter()
                    .map(|l| {
                        let u: Unit = serde_json::from_str(l)?;
                        let chars: Vec<char> = u.text.chars().collect();
                        let mut out = String::new();
                        for s in sentences(&u.lattice, u.kind == "article") {
                            let a = analyze(t.grammar, &s);
                            let Some(f) = a.forest(t.grammar, &s) else { continue };
                            let rej = Rejects::new(&s, t.nouns, &t.rules);
                            let mut m = Senses::new(&f, &s, &chars, level, t.cap, Some(&rej));
                            let mut v = m.of(f.root);
                            let undone = v.is_empty() && !m.over;
                            if undone {
                                m = Senses::new(&f, &s, &chars, level, t.cap, None);
                                v = m.of(f.root);
                            }
                            let shown: Vec<String> = v.iter().take(20).map(|&i| m.show(i)).collect();
                            out += &json!({ "text": m.text(0, s.n_vertex - 1, true), "reads": a.n_reads.map(|x| x.to_string()), "senses": v.len(),
                                "over": m.over, "undone": undone, "rejected": *rej.used.borrow(), "period": s.tokens.last().is_some_and(|t| t.kind == "PE"), "shown": shown }).to_string();
                            out.push('\n');
                        }
                        Ok(out)
                    })
                    .collect::<Res<_>>()?;
                v.iter().try_for_each(|l| write!(w, "{l}").map_err(Into::into))
            })?;
        }
        Some("gold") => {
            for l in std::io::stdin().lock().lines() {
                let x: Gold = serde_json::from_str(&l?)?;
                let chars: Vec<char> = x.text.chars().collect();
                for s in sentences(&x.lattice, false) {
                    let a = analyze(t.grammar, &s);
                    let f = a.forest(t.grammar, &s);
                    let hit = f.as_ref().map_or(vec![], |f| {
                        let rej = Rejects::new(&s, t.nouns, &t.rules);
                        let mut m = Senses::new(f, &s, &chars, Level::Full, 400, Some(&rej));
                        // 모두 빠지면 하나도 빼지 않은 것으로 되돌린다
                        if m.of(f.root).is_empty() { best_match(f, &s, &x.spans) } else { best_match(&m.pruned(), &s, &x.spans) }
                    });
                    let miss: Vec<String> = (0..x.spans.len()).filter(|i| !hit.contains(i)).map(|i| chars[x.spans[i].0..x.spans[i].1].iter().collect()).collect();
                    writeln!(w, "{}", json!({ "ok": a.ok, "n_reads": a.n_reads.map(|x| x.to_string()), "miss": miss }))?;
                }
            }
        }
        _ => return Err("쓰는 법: klaw-bind bind --index 색인.jsonl 법령.jsonl | klaw-bind senses [--full] [--no-rules]".into()),
    }
    Ok(w.flush()?)
}

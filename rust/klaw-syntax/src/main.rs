//! `klaw-syntax forest|stats|why|check|gold [--grammar F] [--jobs N] < lattice.jsonl`
//!
//! 입력은 한 줄에 글 하나: `{"kind": "article|para|item|mok", "text": 글, "lattice": {1단계 출력}}`.
//! `stats` 는 요약만 내고, 나머지는 문장마다 한 줄을 입력과 같은 차례로 냅니다.

use klaw_syntax::{analyze, best_match, sentences, Grammar, Lattice, Outcome, Sentence};
use rayon::prelude::*;
use serde::Deserialize;
use serde_json::{json, Value};
use std::io::{BufRead, Write};

#[derive(Deserialize)]
struct Unit {
    #[serde(default)]
    kind: String,
    #[serde(default)]
    text: String,
    lattice: Lattice,
    /// `gold` 에서만: 한 덩이여야 하는 글자 구간
    #[serde(default)]
    spans: Vec<(usize, usize)>,
}

/// 이보다 긴 문장은 읽지 않고 `too_long` 으로 적습니다(칸이 꼭짓점 수의 제곱으로 늘어남).
const MAX_VERTEX: usize = 1500;

fn one(g: &Grammar, mode: &str, u: &Unit) -> Vec<Value> {
    let chars: Vec<char> = u.text.chars().collect();
    let cut = |a: usize, b: usize| chars.get(a..b).map_or(String::new(), |c| c.iter().collect::<String>());
    let words = |s: &Sentence, i: usize, j: usize| {
        let at = || s.tokens.iter().filter(|t| i <= t.from && t.to <= j).map(|t| t.at);
        cut(at().map(|x| x[0]).min().unwrap_or(0), at().map(|x| x[1]).max().unwrap_or(0))
    };
    let read = |s: &Sentence| {
        if s.n_vertex > MAX_VERTEX {
            return json!({"ok": null, "why": "too_long", "n_vertex": s.n_vertex});
        }
        let start = std::time::Instant::now();
        let o: Outcome = analyze(g, s);
        let ms = start.elapsed().as_secs_f64() * 1e3;
        // 2^53 을 넘는 수가 JSON 에서 깨지지 않게 글자로 적는다
        let big = |x: Option<u128>| x.map(|v| v.to_string());
        let mut r = json!({"kind": u.kind, "ok": o.ok, "n_trees": big(o.n_trees), "n_reads": big(o.n_reads), "n_node": o.nodes, "skipped": o.skipped});
        match mode {
            "forest" => r["forest"] = json!(o.forest(g, s)),
            "check" => r["bad"] = json!(o.forest(g, s).map_or(vec![], |f| f.violations(g, s, &o.skipped, o.n_trees))),
            "gold" => {
                let hit = o.forest(g, s).map_or(vec![], |f| best_match(&f, s, &u.spans));
                r["miss"] = json!((0..u.spans.len()).filter(|i| !hit.contains(i)).map(|i| cut(u.spans[i].0, u.spans[i].1)).collect::<Vec<_>>());
            }
            "why" => {
                r["text"] = json!(words(s, 0, s.n_vertex - 1));
                r["skipped"] = json!(o.skipped.iter().map(|&(i, j)| words(s, i, j)).collect::<Vec<_>>());
                if !o.ok {
                    r["pieces"] = json!(o.pieces(g, s.n_vertex).into_iter().map(|(i, j, n)| (words(s, i, j), n)).collect::<Vec<_>>());
                }
            }
            _ => {
                r["ms"] = json!(ms);
                r["end"] = json!(s.tokens.last().map_or(false, |t| t.kind == "PE"));
                // 본문이 "삭제" 뿐인 조문은 세지 않는다
                r["empty"] = json!(words(s, 0, s.n_vertex - 1).trim_matches([' ', '.', '\n']) == "삭제");
            }
        }
        r
    };
    sentences(&u.lattice, u.kind == "article").iter().map(read).collect()
}

fn summary(all: &[Value]) {
    let at = |v: &mut Vec<f64>, p: f64| {
        v.sort_by(f64::total_cmp);
        v.get(((v.len() as f64 * p) as usize).min(v.len().saturating_sub(1))).copied().unwrap_or(0.0)
    };
    let show = |x: f64| if x.is_infinite() { "2^128 넘음".into() } else if x < 1e5 { format!("{}", (x * 100.0).round() / 100.0) } else { format!("{x:.1e}") };
    for (name, want) in [("전체", None), ("마침표로 끝남", Some(true)), ("마침표 없음", Some(false))] {
        let r: Vec<&Value> = all.iter().filter(|r| r["empty"] != json!(true) && want.map_or(true, |w| r["end"] == json!(w))).collect();
        let ok: Vec<&&Value> = r.iter().filter(|r| r["ok"] == json!(true)).collect();
        let pct = |n: usize| 100.0 * n as f64 / r.len().max(1) as f64;
        let mut n_reads: Vec<f64> = ok.iter().map(|r| r["n_reads"].as_str().map_or(f64::INFINITY, |s| s.parse().unwrap())).collect();
        let mut n_node: Vec<f64> = ok.iter().map(|r| r["n_node"].as_f64().unwrap()).collect();
        let mut ms: Vec<f64> = r.iter().filter_map(|r| r["ms"].as_f64()).collect();
        println!(
            "{name}: 문장 {} | 읽음 {:.1}% | 건너뛴 곳 없이 읽음 {:.1}% | 읽기가 하나 {:.1}%",
            r.len(),
            pct(ok.len()),
            pct(ok.iter().filter(|r| r["skipped"].as_array().unwrap().is_empty()).count()),
            pct(n_reads.iter().filter(|&&x| x == 1.0).count())
        );
        for (what, v) in [("읽기 수", &mut n_reads), ("노드 수", &mut n_node), ("ms", &mut ms)] {
            println!("  {what}: 중앙 {}, 90% {}, 99% {}, 최대 {}", show(at(v, 0.5)), show(at(v, 0.9)), show(at(v, 0.99)), show(at(v, 1.0)));
        }
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let mode = args.next().unwrap_or_default();
    if !["forest", "stats", "why", "check", "gold"].contains(&mode.as_str()) {
        return Err("쓰는 법: klaw-syntax forest|stats|why|check|gold [--grammar F] [--jobs N] < lattice.jsonl".into());
    }
    let mut text = klaw_syntax::GRAMMAR.to_string();
    while let Some(a) = args.next() {
        let v = args.next().ok_or(format!("{a} 뒤에 값이 없습니다"))?;
        match a.as_str() {
            "--grammar" => text = std::fs::read_to_string(v)?,
            "--jobs" => rayon::ThreadPoolBuilder::new().num_threads(v.parse()?).build_global()?,
            _ => return Err(format!("모르는 선택 {a}").into()),
        }
    }
    let g = Grammar::parse(&text)?;
    let stdin = std::io::stdin();
    let mut lines = stdin.lock().lines();
    let mut out = std::io::BufWriter::new(std::io::stdout().lock());
    let (mut all, mut n_bad) = (vec![], 0);
    loop {
        let chunk: Vec<String> = lines.by_ref().take(2048).collect::<Result<_, _>>()?;
        if chunk.is_empty() {
            break;
        }
        let done: Vec<Result<Vec<Value>, String>> =
            chunk.par_iter().map(|l| serde_json::from_str::<Unit>(l).map(|u| one(&g, &mode, &u)).map_err(|e| e.to_string())).collect();
        for r in done {
            for v in r? {
                match mode.as_str() {
                    "stats" => all.push(v),
                    "check" if v["bad"].as_array().map_or(true, Vec::is_empty) => {}
                    _ => {
                        n_bad += 1;
                        writeln!(out, "{v}")?;
                    }
                }
            }
        }
    }
    out.flush()?;
    drop(out);
    match mode.as_str() {
        "stats" => summary(&all),
        "check" => {
            println!("어긴 문장 {n_bad}");
            std::process::exit((n_bad > 0) as i32);
        }
        _ => {}
    }
    Ok(())
}

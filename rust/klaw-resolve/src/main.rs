//! klaw-resolve [--jobs N] [--annex] --out DIR INPUT.jsonl...
//!
//! 입력: 한 줄에 법령 dict 하나(JSONL). 두 가지 꼴을 받는다(첫 줄로 가린다).
//!   - 법령 dict 그대로 (`b.laws` 를 json.dumps 한 것)
//!   - klaw-xml parse 의 `{"file", "law", "err"}` 줄. 문맥 전용은 `klaw-xml parse --ctx` 의 출력을 뒤에 이어 준다
//! 어느 꼴이든 stage_parse 처럼 거른다: 오류·id 없는 법령은 빼고, 같은 id 는 먼저 읽은 것만 쓴다.
//! 입력 파일을 두 번 읽는다. 1차는 문맥(이름 → id, 살아 있는 조, 겹치는 이름)만, 2차는 법령을 창 단위로
//! 병렬로 풀고 바로 내보낸다. 문맥은 모든 스레드가 참조로 함께 읽는다.
//!
//! 출력: DIR/refs.jsonl, DIR/deleg.jsonl, DIR/junyong.jsonl (--annex 면 DIR/annex.jsonl).
//! 각 파일의 줄 순서는 파이썬 resolve 가 돌려주는 목록의 순서와 같다(법령 순서대로 이어 붙임).

use klaw_resolve::{annex_one, resolve_one, write_annex, write_deleg, write_ref, Ctx, Law, LawHead, Wrapped};
use rayon::prelude::*;
use serde::de::DeserializeOwned;
use std::collections::HashMap;
use std::io::{BufRead, BufReader, BufWriter, Write};

const WINDOW: usize = 256;

fn usage() -> ! {
    eprintln!("usage: klaw-resolve [--jobs N] [--annex] --out DIR INPUT.jsonl...");
    std::process::exit(2);
}

fn die(msg: String) -> ! {
    eprintln!("klaw-resolve: {}", msg);
    std::process::exit(1);
}

/// 입력 줄을 창 단위로 읽어 f 에 넘긴다. 빈 줄은 건너뛴다.
fn for_windows(inputs: &[String], mut f: impl FnMut(Vec<String>)) {
    let mut win = Vec::with_capacity(WINDOW);
    for p in inputs {
        let fh = std::fs::File::open(p).unwrap_or_else(|e| die(format!("{}: {}", p, e)));
        for line in BufReader::with_capacity(1 << 20, fh).lines() {
            let line = line.unwrap_or_else(|e| die(format!("{}: {}", p, e)));
            if line.trim().is_empty() {
                continue;
            }
            win.push(line);
            if win.len() == WINDOW {
                f(std::mem::take(&mut win));
            }
        }
    }
    if !win.is_empty() {
        f(win);
    }
}

fn decode<L: DeserializeOwned>(line: &str, wrapped: bool) -> Result<Option<L>, String> {
    if wrapped {
        let w: Wrapped<L> = serde_json::from_str(line).map_err(|e| e.to_string())?;
        if w.err.is_some() {
            return Ok(None);
        }
        Ok(w.law)
    } else {
        serde_json::from_str::<L>(line).map(Some).map_err(|e| e.to_string())
    }
}

/// `klaw-resolve probe`: 한 줄에 JSON 문자열 하나를 받아 손으로 옮긴 정규식(CITE, REL_PI, ANNEX_A/B, mask_quotes)의
/// 맞춤을 낸다(위치는 글자 단위). compare.py --fuzz 가 파이썬 re 와 견준다.
fn probe() {
    use serde_json::{json, Value};
    let stdin = std::io::stdin();
    let mut out = BufWriter::new(std::io::stdout().lock());
    for line in stdin.lock().lines() {
        let s: String = serde_json::from_str(&line.unwrap()).unwrap();
        let ci = |b: usize| s[..b].chars().count();
        let g = |c: &regex::Captures, n: &str| -> Value { c.name(n).map_or(Value::Null, |m| Value::from(m.as_str())) };
        let cite: Vec<Value> = klaw_resolve::cite_iter(&s)
            .iter()
            .map(|c| {
                let m = c.get(0).unwrap();
                json!([ci(m.start()), ci(m.end()), g(c, "law"), g(c, "rel"), g(c, "a"), g(c, "ab"), g(c, "p"), g(c, "i"), g(c, "ib"), g(c, "m")])
            })
            .collect();
        let ch: Vec<char> = s.chars().collect();
        let sp = |x: Option<klaw_resolve::relpi::Span>| -> Value { x.map_or(Value::Null, |x| Value::from(ch[x.0..x.1].iter().collect::<String>())) };
        let pc = |x: Option<usize>| -> Value { x.map_or(Value::Null, |k| Value::from(ch[k].to_string())) };
        let relpi: Vec<Value> = klaw_resolve::relpi::find_iter(&ch)
            .iter()
            .map(|m| json!([m.start, m.end, sp(m.same), sp(m.p), sp(m.i), sp(m.ib), pc(m.m1), sp(m.i2), sp(m.ib2), pc(m.m2)]))
            .collect();
        let annex = |k: u8| -> Vec<Value> {
            klaw_resolve::annex_iter(klaw_resolve::annex_rx(k), &s)
                .iter()
                .map(|c| {
                    let m = c.get(0).unwrap();
                    json!([ci(m.start()), ci(m.end()), c.get(1).map(|x| x.as_str()), c.get(2).map(|x| x.as_str())])
                })
                .collect()
        };
        let v = json!({"cite": cite, "relpi": relpi, "annex_a": annex(1), "annex_b": annex(2), "mask": klaw_resolve::mask_quotes(&s)});
        writeln!(out, "{}", v).unwrap();
    }
}

fn register_head(
    h: Option<&LawHead>,
    line_idx: usize,
    keep: &mut Vec<bool>,
    active: &mut Vec<bool>,
    seen_ids: &mut HashMap<(String, String), (usize, bool)>,
    ctx: &mut Ctx,
) {
    let (ok, is_active) = match h {
        Some(l) if !l.id.is_empty() => {
            let key = (l.id.clone(), l.kind.trim().to_string());
            if let Some(&(prev_idx, prev_ctx)) = seen_ids.get(&key) {
                if prev_ctx && !l.context {
                    keep[prev_idx] = false;
                    active[prev_idx] = false;
                    seen_ids.insert(key, (line_idx, false));
                    (true, true)
                } else {
                    (false, false)
                }
            } else {
                seen_ids.insert(key, (line_idx, l.context));
                (true, !l.context)
            }
        }
        _ => (false, false),
    };
    keep.push(ok);
    active.push(is_active);
    if ok {
        ctx.add(h.unwrap());
    }
}

fn main() {
    if std::env::args().nth(1).as_deref() == Some("probe") {
        probe();
        return;
    }
    let mut args = std::env::args().skip(1);
    let (mut jobs, mut annex, mut out, mut inputs) = (0usize, false, None::<String>, Vec::<String>::new());
    while let Some(a) = args.next() {
        match a.as_str() {
            "--jobs" => jobs = args.next().and_then(|v| v.parse().ok()).unwrap_or_else(|| usage()),
            "--annex" => annex = true,
            "--out" => out = Some(args.next().unwrap_or_else(|| usage())),
            "--" => inputs.extend(args.by_ref()),
            _ if a.starts_with("--") => usage(),
            _ => inputs.push(a),
        }
    }
    let out = out.unwrap_or_else(|| usage());
    if inputs.is_empty() {
        usage();
    }
    std::fs::create_dir_all(&out).unwrap_or_else(|e| die(format!("{}: {}", out, e)));
    let pool = rayon::ThreadPoolBuilder::new().num_threads(jobs).build().unwrap();

    // 꼴 가리기: 첫 줄이 {"law": …, "err": …} 이면 klaw-xml parse 출력
    let mut wrapped = None;
    for_windows(&inputs[..1], |w| {
        if wrapped.is_none() {
            let v: serde_json::Value = serde_json::from_str(&w[0]).unwrap_or_else(|e| die(format!("첫 줄: {}", e)));
            wrapped = Some(v.get("err").is_some() && v.get("law").is_some() && v.get("articles").is_none());
        }
    });
    let wrapped = wrapped.unwrap_or(false);

    let t_start = std::time::Instant::now();
    // 1차: 문맥. keep[k] = k번째 줄을 쓰는가, active[k] = 풀 대상인가(문맥 전용이 아님)
    let mut ctx = Ctx::default();
    let mut keep: Vec<bool> = Vec::new();
    let mut active: Vec<bool> = Vec::new();
    // (id, kind) -> (선행 줄 인덱스, 문맥 전용 여부). 문맥 사본이 먼저 와도 뒤의 비문맥 본본으로 승격한다 (#634).
    let mut seen_ids: std::collections::HashMap<(String, String), (usize, bool)> = std::collections::HashMap::new();
    let mut base = 0usize;
    for_windows(&inputs, |w| {
        let heads: Vec<Result<Option<LawHead>, String>> = pool.install(|| w.par_iter().map(|l| decode::<LawHead>(l, wrapped)).collect());
        for (k, h) in heads.into_iter().enumerate() {
            let h = h.unwrap_or_else(|e| die(format!("{}번째 줄: {}", base + k + 1, e)));
            register_head(h.as_ref(), base + k, &mut keep, &mut active, &mut seen_ids, &mut ctx);
        }
        base += w.len();
    });
    drop(seen_ids);
    ctx.finish();

    let t_ctx = t_start.elapsed().as_secs_f64();
    // 2차: 법령마다 풀기
    let open = |n: &str| BufWriter::with_capacity(1 << 20, std::fs::File::create(format!("{}/{}", out, n)).unwrap_or_else(|e| die(format!("{}: {}", n, e))));
    let (mut fr, mut fd, mut fj) = (open("refs.jsonl"), open("deleg.jsonl"), open("junyong.jsonl"));
    let mut fa = if annex { Some(open("annex.jsonl")) } else { None };
    let (mut nr, mut nd, mut nj, mut na) = (0usize, 0usize, 0usize, 0usize);
    let mut base = 0usize;
    let ctx = &ctx;
    for_windows(&inputs, |w| {
        let res: Vec<Option<(String, String, String, String, [usize; 4])>> = pool.install(|| {
            w.par_iter()
                .enumerate()
                .map(|(k, line)| {
                    if !active[base + k] {
                        return None;
                    }
                    let l: Law = decode::<Law>(line, wrapped).unwrap_or_else(|e| die(format!("{}번째 줄: {}", base + k + 1, e))).unwrap();
                    let o = resolve_one(&l, ctx);
                    let (mut r, mut d, mut j, mut a) = (String::new(), String::new(), String::new(), String::new());
                    for x in &o.refs {
                        write_ref(&mut r, &l.id, &l.name, x);
                    }
                    for x in &o.deleg {
                        write_deleg(&mut d, &l.id, &l.name, x);
                    }
                    for &x in &o.junyong {
                        write_ref(&mut j, &l.id, &l.name, &o.refs[x]);
                    }
                    let mut nan = 0;
                    if annex {
                        let an = annex_one(&l).unwrap_or_else(|e| die(format!("{}번째 줄 annex: {}", base + k + 1, e)));
                        nan = an.len();
                        for x in &an {
                            write_annex(&mut a, &l.id, &l.name, x);
                        }
                    }
                    Some((r, d, j, a, [o.refs.len(), o.deleg.len(), o.junyong.len(), nan]))
                })
                .collect()
        });
        for (r, d, j, a, n) in res.into_iter().flatten() {
            fr.write_all(r.as_bytes()).unwrap();
            fd.write_all(d.as_bytes()).unwrap();
            fj.write_all(j.as_bytes()).unwrap();
            if let Some(fa) = fa.as_mut() {
                fa.write_all(a.as_bytes()).unwrap();
            }
            nr += n[0];
            nd += n[1];
            nj += n[2];
            na += n[3];
        }
        base += w.len();
    });
    for f in [&mut fr, &mut fd, &mut fj] {
        f.flush().unwrap();
    }
    if let Some(fa) = fa.as_mut() {
        fa.flush().unwrap();
    }

    let nlaw = keep.iter().filter(|&&x| x).count();
    let nact = active.iter().filter(|&&x| x).count();
    eprintln!(
        "[klaw-resolve] 법령 {} (풀 대상 {}), 인용 {}, 위임 문구 {}, 준용 {}{} (문맥 {:.2} s, 풀기 {:.2} s)",
        nlaw,
        nact,
        nr,
        nd,
        nj,
        if annex { format!(", 별표 인용 {}", na) } else { String::new() },
        t_ctx,
        t_start.elapsed().as_secs_f64() - t_ctx
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn context_first_does_not_drop_subsequent_non_context_law() {
        let ctx_line = r#"{"id":"001000","kind":"법률","name":"시험법","org":"","context":true,"articles":[{"code":1000,"deleted":false},{"code":99000,"deleted":false}]}"#;
        let full_line = r#"{"id":"001000","kind":"법률","name":"시험법","org":"","context":false,"articles":[{"code":1000,"deleted":false,"text":"제1조(목적) 제2조를 준용한다.","paras":[]},{"code":2000,"deleted":false,"text":"제2조(본문) 본문","paras":[]}]}"#;
        let h_ctx: LawHead = serde_json::from_str(ctx_line).unwrap();
        let h_full: LawHead = serde_json::from_str(full_line).unwrap();

        let mut keep = Vec::new();
        let mut active = Vec::new();
        let mut seen = HashMap::new();
        let mut ctx = Ctx::default();
        register_head(Some(&h_ctx), 0, &mut keep, &mut active, &mut seen, &mut ctx);
        register_head(Some(&h_full), 1, &mut keep, &mut active, &mut seen, &mut ctx);
        ctx.finish();

        assert_eq!(keep, vec![false, true]);
        assert_eq!(active, vec![false, true]);
        assert_eq!(ctx.live_labels.get("001000"), Some(&vec![1000, 2000]));

        let full_law: Law = serde_json::from_str(full_line).unwrap();
        let out = resolve_one(&full_law, &ctx);
        assert_eq!(out.refs.len(), 1);
        assert_eq!(out.junyong.len(), 1);
    }
}

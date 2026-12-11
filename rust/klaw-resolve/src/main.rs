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

use klaw_resolve::{run_resolve, ResolveOpts};
use std::io::{BufRead, BufWriter, Write};

fn usage() -> ! {
    eprintln!("usage: klaw-resolve [--jobs N] [--annex] --out DIR INPUT.jsonl...");
    std::process::exit(2);
}

fn die(msg: String) -> ! {
    eprintln!("klaw-resolve: {}", msg);
    std::process::exit(1);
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

fn main() {
    if std::env::args().nth(1).as_deref() == Some("probe") {
        probe();
        return;
    }
    let mut args = std::env::args().skip(1);
    let (mut jobs, mut annex, mut out, mut junyong_idx_out, mut inputs) = (0usize, false, None::<String>, None::<String>, Vec::<String>::new());
    while let Some(a) = args.next() {
        match a.as_str() {
            "--jobs" => jobs = args.next().and_then(|v| v.parse().ok()).unwrap_or_else(|| usage()),
            "--annex" => annex = true,
            "--out" => out = Some(args.next().unwrap_or_else(|| usage())),
            "--junyong-idx-out" => junyong_idx_out = Some(args.next().unwrap_or_else(|| usage())),
            "--" => inputs.extend(args.by_ref()),
            _ if a.starts_with("--") => usage(),
            _ => inputs.push(a),
        }
    }
    let out_dir = out.unwrap_or_else(|| usage());
    if inputs.is_empty() {
        usage();
    }
    let opts = ResolveOpts {
        inputs,
        out_dir,
        junyong_idx_out,
        annex,
        jobs,
    };
    let st = run_resolve(&opts).unwrap_or_else(|e| die(e));
    eprintln!(
        "[klaw-resolve] 법령 {} (풀 대상 {}), 인용 {}, 위임 문구 {}, 준용 {}{} (문맥 {:.2} s, 풀기 {:.2} s)",
        st.laws,
        st.active,
        st.refs,
        st.deleg,
        st.junyong,
        if opts.annex { format!(", 별표 인용 {}", st.annex) } else { String::new() },
        st.t_ctx_s,
        st.t_resolve_s
    );
}

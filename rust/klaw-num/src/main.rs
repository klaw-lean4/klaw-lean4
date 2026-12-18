//! klaw-num call   [--jobs N]                         표준입력 JSONL {"fn", "args"} → {"ok": 값} 또는 {"err": 문구}
//! klaw-num fines  --laws FILE [--jobs N]             kfine.check_fines: 레코드마다 한 줄 JSONL (표준출력)
//! klaw-num caps   --laws FILE --out DIR [--no-lean] [--jobs N]
//!                                                    kcap.run: DIR/caps.jsonl, DIR/lean/KLawC/Caps.lean, 요약 한 줄
use klaw_num::json::{from_serde, J};
use klaw_num::{calls, kcap, kfine, read_laws};
use rayon::prelude::*;
use std::io::{BufRead, Write};

fn usage() -> ! {
    eprintln!("usage: klaw-num call [--jobs N] | fines --laws FILE [--jobs N] | caps --laws FILE --out DIR [--no-lean] [--jobs N]");
    std::process::exit(2);
}

/// `--jobs` 상한. 이보다 큰 값은 스레드 풀을 만들다 멈추므로 받지 않는다(#754).
const MAX_JOBS: usize = 256;

struct Opts {
    jobs: usize,
    laws: Option<String>,
    out: Option<String>,
    no_lean: bool,
}

/// 명령마다 받는 옵션을 고정한다(#754). 예전에는 `fines --out`, `call --laws`, `caps check --no-lean` 처럼
/// 명령과 무관한 옵션을 조용히 받았고, 마지막 값이 이기고, 값 자리의 다음 옵션을 파일명으로 읽었다.
fn parse_args(cmd: &str, args: Vec<String>) -> Opts {
    let mut o = Opts { jobs: 0, laws: None, out: None, no_lean: false };
    let mut seen: Vec<&'static str> = Vec::new();
    let mut it = args.into_iter();
    while let Some(a) = it.next() {
        let flag: &'static str = match a.as_str() {
            "--jobs" => "--jobs",
            "--laws" => "--laws",
            "--out" => "--out",
            "--no-lean" => "--no-lean",
            _ => usage(),
        };
        let allowed = match cmd {
            "call" => matches!(flag, "--jobs"),
            "fines" => matches!(flag, "--jobs" | "--laws"),
            "caps" => matches!(flag, "--jobs" | "--laws" | "--out" | "--no-lean"),
            _ => false,
        };
        if !allowed || seen.contains(&flag) {
            usage();
        }
        seen.push(flag);
        match flag {
            "--jobs" => {
                let v = it.next().unwrap_or_else(|| usage());
                let n: usize = v.parse().unwrap_or_else(|_| usage());
                if n == 0 || n > MAX_JOBS {
                    usage();
                }
                o.jobs = n;
            }
            "--laws" | "--out" => {
                let v = it.next().unwrap_or_else(|| usage());
                if v.starts_with("--") {
                    usage();
                }
                if flag == "--laws" {
                    o.laws = Some(v);
                } else {
                    o.out = Some(v);
                }
            }
            _ => o.no_lean = true,
        }
    }
    match cmd {
        "fines" if o.laws.is_none() => usage(),
        "caps" if o.laws.is_none() || o.out.is_none() => usage(),
        _ => {}
    }
    o
}

fn err_json(msg: &str) -> String {
    J::obj(vec![("err", J::Str(msg.to_string()))]).dump()
}

fn main() {
    let mut args = std::env::args().skip(1);
    let cmd = args.next().unwrap_or_else(|| usage());
    if !matches!(cmd.as_str(), "call" | "fines" | "caps") {
        usage();
    }
    let o = parse_args(&cmd, args.collect());
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(o.jobs)
        .build()
        .unwrap_or_else(|e| {
            eprintln!("스레드 풀을 만들 수 없다: {}", e);
            std::process::exit(2);
        });
    let stdout = std::io::stdout();
    let mut w = std::io::BufWriter::new(stdout.lock());
    match cmd.as_str() {
        "call" => {
            std::panic::set_hook(Box::new(|_| {}));
            let lines: Vec<String> = std::io::stdin()
                .lock()
                .lines()
                .map(|l| l.unwrap())
                .filter(|l| !l.trim().is_empty())
                .collect();
            for win in lines.chunks(4096) {
                let res: Vec<String> = pool.install(|| {
                    win.par_iter()
                        .map(|line| {
                            // #754: 한 줄의 깨진 JSON·실수 인자가 나머지 줄 결과까지 날리지 않게 줄마다 가둔다.
                            std::panic::catch_unwind(|| call_one(line)).unwrap_or_else(|p| {
                                let m = p
                                    .downcast_ref::<String>()
                                    .cloned()
                                    .or_else(|| p.downcast_ref::<&str>().map(|s| s.to_string()))
                                    .unwrap_or_default();
                                err_json(&format!("panic: {}", m))
                            })
                        })
                        .collect()
                });
                for r in res {
                    writeln!(w, "{}", r).unwrap();
                }
            }
        }
        "fines" => {
            let ls = read_laws(o.laws.as_deref().unwrap());
            let ctx = kfine::Ctx::new(&ls);
            let idx: Vec<usize> = (0..ls.len()).collect();
            for win in idx.chunks(512) {
                let res: Vec<Vec<J>> = pool
                    .install(|| win.par_iter().map_init(kfine::Memo::default, |m, &i| kfine::law_fines(&ctx, m, i)).collect());
                for recs in res {
                    for r in recs {
                        writeln!(w, "{}", r.dump()).unwrap();
                    }
                }
            }
        }
        "caps" => {
            let t0 = std::time::Instant::now();
            let ls = read_laws(o.laws.as_deref().unwrap());
            if std::env::var("KN_TIME").is_ok() {
                eprintln!("load {:.2}s", t0.elapsed().as_secs_f64());
            }
            let dir = std::path::PathBuf::from(o.out.unwrap());
            let (pairs, why) = match kcap::scan(&ls, o.jobs) {
                Ok(x) => x,
                Err(e) => {
                    eprintln!("{}", e);
                    std::process::exit(1);
                }
            };
            if std::env::var("KN_TIME").is_ok() {
                eprintln!("scan {:.2}s", t0.elapsed().as_secs_f64());
            }
            std::fs::create_dir_all(&dir).unwrap();
            // #754: Lean 을 먼저 쓴다. 예전에는 caps.jsonl 을 먼저 잘라 쓰고 Lean 을 썼으므로,
            // Lean 쓰기가 실패하면 새 caps.jsonl 만 남고 요약은 나가지 않았다.
            let mut mods = vec![];
            let cpath = dir.join("lean").join("KLawC").join("Caps.lean");
            // #754: `--no-lean` 이거나 짝이 없으면 낡은 Caps.lean 이 새 결과와 함께 남지 않게 지운다.
            match if o.no_lean { None } else { kcap::lean_text(&pairs) } {
                Some(t) => {
                    kcap::write_if_changed(&cpath, &t).unwrap_or_else(|e| {
                        eprintln!("{}: {}", cpath.display(), e);
                        std::process::exit(1);
                    });
                    mods.push(J::s("KLawC.Caps"));
                }
                None => {
                    if cpath.exists() {
                        std::fs::remove_file(&cpath).unwrap_or_else(|e| {
                            eprintln!("{}: {}", cpath.display(), e);
                            std::process::exit(1);
                        });
                    }
                }
            }
            // caps.jsonl 도 임시 파일에 쓰고 교체한다(#754 재리뷰). 예전에는
            // File::create 로 바로 열어, 쓰기 도중 실패하면 새 Caps.lean 과
            // 불완전한 caps.jsonl 이 함께 남았다.
            let mut caps_text = String::new();
            for p in &pairs {
                caps_text.push_str(&p.j.dump());
                caps_text.push('\n');
            }
            let caps_path = dir.join("caps.jsonl");
            kcap::write_if_changed(&caps_path, &caps_text).unwrap_or_else(|e| {
                eprintln!("{}: {}", caps_path.display(), e);
                std::process::exit(1);
            });
            let summary = J::obj(vec![
                ("pairs", J::i(pairs.len() as i64)),
                ("violations", J::i(pairs.iter().filter(|p| !p.ok).count() as i64)),
                ("why", J::Obj(why.into_iter().map(|(k, v)| (k.to_string(), J::i(v))).collect())),
                ("mods", J::Arr(mods)),
            ]);
            writeln!(w, "{}", summary.dump()).unwrap();
        }
        _ => usage(),
    }
}

/// `call` 한 줄. 형이 맞지 않는 값은 `종료` 대신 `err` 한 줄로 돌려준다(#754).
fn call_one(line: &str) -> String {
    let v: serde_json::Value = match serde_json::from_str(line) {
        Ok(v) => v,
        Err(e) => return err_json(&format!("JSON: {}", e)),
    };
    let name = match v.get("fn").and_then(|x| x.as_str()) {
        Some(s) => s.to_string(),
        None => return err_json("fn 이 문자열이 아니다"),
    };
    let args = match v.get("args") {
        None | Some(serde_json::Value::Null) => vec![],
        Some(serde_json::Value::Array(a)) => match from_serde(&serde_json::Value::Array(a.clone())) {
            Ok(J::Arr(a)) => a,
            Ok(_) => unreachable!(),
            Err(e) => return err_json(&e),
        },
        Some(other) => return err_json(&format!("args 는 배열이어야 한다: {}", other)),
    };
    match calls::call(&name, &args) {
        Ok(j) => J::obj(vec![("ok", j)]).dump(),
        Err(e) => err_json(&e),
    }
}

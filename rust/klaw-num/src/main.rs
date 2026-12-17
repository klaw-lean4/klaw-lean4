//! klaw-num call   [--jobs N]                         표준입력 JSONL {"fn", "args"} → {"ok": 값} 또는 {"err": 문구}
//! klaw-num fines  --laws FILE [--jobs N]             kfine.check_fines: 레코드마다 한 줄 JSONL (표준출력)
//! klaw-num caps   --laws FILE --out DIR [--no-lean] [--jobs N]
//!                                                    kcap.run: DIR/caps.jsonl, DIR/lean/KLawC/Caps.lean, 요약 한 줄
use klaw_num::json::{from_serde, J};
use klaw_num::{calls, kcap, kfine, read_laws};
use rayon::prelude::*;
use std::io::{BufRead, Write};

fn usage() -> ! {
    eprintln!("usage: klaw-num call|fines|caps [--laws FILE] [--out DIR] [--no-lean] [--jobs N]");
    std::process::exit(2);
}

fn main() {
    let mut args = std::env::args().skip(1);
    let cmd = args.next().unwrap_or_else(|| usage());
    let (mut jobs, mut laws, mut out, mut no_lean) = (0usize, None::<String>, None::<String>, false);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--jobs" => jobs = args.next().and_then(|v| v.parse().ok()).unwrap_or_else(|| usage()),
            "--laws" => laws = args.next(),
            "--out" => out = args.next(),
            "--no-lean" => no_lean = true,
            _ => usage(),
        }
    }
    let pool = rayon::ThreadPoolBuilder::new().num_threads(jobs).build().unwrap();
    let stdout = std::io::stdout();
    let mut w = std::io::BufWriter::new(stdout.lock());
    match cmd.as_str() {
        "call" => {
            std::panic::set_hook(Box::new(|_| {}));
            let lines: Vec<String> = std::io::stdin().lock().lines().map(|l| l.unwrap()).collect();
            for win in lines.chunks(4096) {
                let res: Vec<String> = pool.install(|| {
                    win.par_iter()
                        .map(|line| {
                            let v: serde_json::Value = serde_json::from_str(line).expect("JSON");
                            let name = v["fn"].as_str().unwrap_or("").to_string();
                            let a = match from_serde(&v["args"]) {
                                J::Arr(a) => a,
                                _ => vec![],
                            };
                            let r = std::panic::catch_unwind(|| calls::call(&name, &a));
                            let j = match r {
                                Ok(Ok(j)) => J::obj(vec![("ok", j)]),
                                Ok(Err(e)) => J::obj(vec![("err", J::Str(e))]),
                                Err(p) => {
                                    let m = p
                                        .downcast_ref::<String>()
                                        .cloned()
                                        .or_else(|| p.downcast_ref::<&str>().map(|s| s.to_string()))
                                        .unwrap_or_default();
                                    J::obj(vec![("err", J::Str(format!("panic: {}", m)))])
                                }
                            };
                            j.dump()
                        })
                        .collect()
                });
                for r in res {
                    writeln!(w, "{}", r).unwrap();
                }
            }
        }
        "fines" => {
            let ls = read_laws(laws.as_deref().unwrap_or_else(|| usage()));
            let ctx = kfine::Ctx::new(&ls);
            let idx: Vec<usize> = (0..ls.len()).collect();
            for win in idx.chunks(512) {
                let res: Vec<Vec<J>> =
                    pool.install(|| win.par_iter().map_init(kfine::Memo::default, |m, &i| kfine::law_fines(&ctx, m, i)).collect());
                for recs in res {
                    for r in recs {
                        writeln!(w, "{}", r.dump()).unwrap();
                    }
                }
            }
        }
        "caps" => {
            let t0 = std::time::Instant::now();
            let ls = read_laws(laws.as_deref().unwrap_or_else(|| usage()));
            if std::env::var("KN_TIME").is_ok() {
                eprintln!("load {:.2}s", t0.elapsed().as_secs_f64());
            }
            let dir = std::path::PathBuf::from(out.unwrap_or_else(|| usage()));
            let (pairs, why) = match kcap::scan(&ls, jobs) {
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
            let mut f = std::io::BufWriter::new(std::fs::File::create(dir.join("caps.jsonl")).unwrap());
            for p in &pairs {
                writeln!(f, "{}", p.j.dump()).unwrap();
            }
            f.flush().unwrap();
            let mut mods = vec![];
            if !no_lean {
                let cpath = dir.join("lean").join("KLawC").join("Caps.lean");
                if let Some(t) = kcap::lean_text(&pairs) {
                    kcap::write_if_changed(&cpath, &t).unwrap();
                    mods.push(J::s("KLawC.Caps"));
                } else if cpath.exists() {
                    let _ = std::fs::remove_file(&cpath);
                }
            }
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

//! `ksem-front run [--jobs N]`: 표준 입력의 JSONL 요청을 줄마다 처리해 같은 순서로 표준 출력에 쓴다.
use rayon::prelude::*;
use std::io::{BufRead, BufWriter, Write};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mut jobs = 1usize;
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "run" => {}
            "--jobs" => {
                i += 1;
                jobs = args[i].parse().expect("--jobs N");
            }
            a => {
                eprintln!("모르는 인자: {a}\n쓰기: ksem-front run [--jobs N] < 요청.jsonl > 결과.jsonl");
                std::process::exit(2);
            }
        }
        i += 1;
    }
    let pool = rayon::ThreadPoolBuilder::new().num_threads(jobs).build().unwrap();
    let stdin = std::io::stdin();
    let mut out = BufWriter::new(std::io::stdout().lock());
    let mut lines = stdin.lock().lines();
    const WIN: usize = 2048; // 창 단위로 읽고 내보내 전체를 들고 있지 않는다
    loop {
        let mut buf = Vec::with_capacity(WIN);
        for l in lines.by_ref() {
            buf.push(l.expect("입력 읽기"));
            if buf.len() >= WIN {
                break;
            }
        }
        if buf.is_empty() {
            break;
        }
        let res: Vec<String> = pool.install(|| buf.par_iter().map(|l| ksem_front::handle(l)).collect());
        for r in res {
            out.write_all(r.as_bytes()).unwrap();
            out.write_all(b"\n").unwrap();
        }
    }
    out.flush().unwrap();
}

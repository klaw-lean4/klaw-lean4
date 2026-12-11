//! klaw-check CLI. 입력·출력은 모두 JSONL(한 줄에 dict 하나, 파이썬 json.dumps(ensure_ascii=False) 형식).
//!
//! klaw-check check --laws F [--laws-wrapped] --refs F --deleg F (--junyong-idx F | --junyong F) [--annex F]
//!     [--date YYYYMMDD] [--detc DIR,DIR --snapshot YYYYMMDD] --faults-out F [--refs-out F] [--ok-out F]
//!     [--stats-out F] [--jobs N]

use klaw_check::{run_check_files, CheckOpts};

fn die(msg: String) -> ! {
    eprintln!("klaw-check: {msg}");
    std::process::exit(2)
}

fn parse_args() -> CheckOpts {
    let mut it = std::env::args().skip(1);
    if it.next().as_deref() != Some("check") {
        die("사용법: klaw-check check --laws F --refs F --deleg F (--junyong-idx F | --junyong F) [--annex F] [--date D] [--detc DIRS --snapshot D] --faults-out F [--refs-out F] [--ok-out F] [--stats-out F] [--jobs N]".into());
    }
    let mut a = CheckOpts {
        laws: String::new(),
        laws_wrapped: None,
        refs: String::new(),
        deleg: String::new(),
        junyong_idx: None,
        junyong: None,
        annex: None,
        date: String::new(),
        detc: vec![],
        snapshot: String::new(),
        faults_out: String::new(),
        refs_out: None,
        ok_out: None,
        stats_out: None,
        jobs: 0,
    };
    while let Some(k) = it.next() {
        let mut v = || it.next().unwrap_or_else(|| die(format!("{k} 에 값이 없다")));
        match k.as_str() {
            "--laws" => a.laws = v(),
            "--laws-wrapped" => a.laws_wrapped = Some(true),
            "--laws-plain" => a.laws_wrapped = Some(false),
            "--refs" => a.refs = v(),
            "--deleg" => a.deleg = v(),
            "--junyong-idx" => a.junyong_idx = Some(v()),
            "--junyong" => a.junyong = Some(v()),
            "--annex" => a.annex = Some(v()),
            "--date" => a.date = v(),
            "--detc" => a.detc = v().split(',').filter(|x| !x.is_empty()).map(String::from).collect(),
            "--snapshot" => a.snapshot = v(),
            "--faults-out" => a.faults_out = v(),
            "--refs-out" => a.refs_out = Some(v()),
            "--ok-out" => a.ok_out = Some(v()),
            "--stats-out" => a.stats_out = Some(v()),
            "--jobs" => a.jobs = v().parse().unwrap_or_else(|_| die("--jobs 는 정수".into())),
            _ => die(format!("모르는 인자: {k}")),
        }
    }
    a
}

fn main() {
    let opts = parse_args();
    if let Err(e) = run_check_files(&opts) {
        die(e);
    }
}

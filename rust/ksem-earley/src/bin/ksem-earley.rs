//! 표준 입력의 문법·격자를 읽어 공유 포리스트를 표준 출력에 씁니다(`text` 모듈 형식).
use std::io::{Read, Write};

fn main() {
    // 인자를 표준 입력보다 먼저 검증한다. 비UTF-8 인자·오타 플래그는 사용법
    // 오류(종료 코드 2)이고, argv[0] 은 검사 대상이 아니다 (#904).
    let mut cert = false;
    let mut want_help = false;
    for a in std::env::args_os().skip(1) {
        let Ok(a) = a.into_string() else {
            eprintln!("사용: ksem-earley [--cert] (인자가 UTF-8 이 아닙니다)");
            std::process::exit(2);
        };
        match a.as_str() {
            "--cert" if !cert => cert = true,
            "--help" | "-h" => want_help = true,
            other => {
                eprintln!("사용: ksem-earley [--cert] (알 수 없는 인자: {other})");
                std::process::exit(2);
            }
        }
    }
    if want_help {
        println!("사용: ksem-earley [--cert]");
        return;
    }
    let mut s = String::new();
    std::io::stdin().read_to_string(&mut s).expect("표준 입력");
    match ksem_earley::text::run_with(&s, ksem_earley::Limits::default(), cert) {
        Ok(o) => std::io::stdout().write_all(o.as_bytes()).expect("표준 출력"),
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2);
        }
    }
}

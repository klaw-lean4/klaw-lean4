//! 표준 입력의 문법·격자를 읽어 공유 포리스트를 표준 출력에 씁니다(`text` 모듈 형식).
use std::io::{Read, Write};

fn main() {
    let mut s = String::new();
    std::io::stdin().read_to_string(&mut s).expect("표준 입력");
    // 비UTF-8 인자에서 `std::env::args()` 가 패닉하지 않게 `args_os` 로 본다 (#904).
    let cert = std::env::args_os().any(|a| a == "--cert");
    match ksem_earley::text::run_with(&s, ksem_earley::Limits::default(), cert) {
        Ok(o) => std::io::stdout().write_all(o.as_bytes()).expect("표준 출력"),
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2);
        }
    }
}

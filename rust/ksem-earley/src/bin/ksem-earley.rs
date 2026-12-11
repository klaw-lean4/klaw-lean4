//! 표준 입력의 문법·격자를 읽어 공유 포리스트를 표준 출력에 씁니다(`text` 모듈 형식).
use std::io::{Read, Write};

fn main() {
    let mut s = String::new();
    std::io::stdin().read_to_string(&mut s).expect("표준 입력");
    match ksem_earley::text::run(&s, ksem_earley::Limits::default()) {
        Ok(o) => std::io::stdout().write_all(o.as_bytes()).expect("표준 출력"),
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2);
        }
    }
}

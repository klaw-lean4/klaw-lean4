//! klaw-db: PostgreSQL·Elasticsearch 적재·동기화·사전·백업 검증 CLI (`db/*.py` Rust 포팅, #147, #366).

mod backup_verify;
mod es_index;
mod es_sync;
mod es_userdict;
mod loader;
mod pg_client;

use std::process::ExitCode;

/// 숫자 CLI 인자를 엄격히 해석한다. 손상값은 기본값으로 대체하지 않고 사용 오류로 거부한다 (#637).
pub fn parse_positive_usize(flag: &str, raw: &str) -> Result<usize, String> {
    let trimmed = raw.trim();
    let v: usize = trimmed
        .parse()
        .map_err(|_| format!("{flag}: 양의 정수가 아님: {raw:?}"))?;
    if v == 0 {
        return Err(format!("{flag}: 1 이상의 정수 필요"));
    }
    Ok(v)
}

fn usage() {
    eprintln!(
        "usage: klaw-db <command> [args...]\n\
         \n\
         commands:\n\
           load          법령 XML 스냅샷 → PostgreSQL 적재\n\
           es-index      Elasticsearch 색인 생성·별칭 전환\n\
           es-sync       PostgreSQL es_outbox → Elasticsearch 동기화·재색인\n\
           es-userdict   nori 사용자 사전 결정적 생성\n\
           backup-verify PostgreSQL 백업 복원 무결성 검증"
    );
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(cmd) = args.first().map(String::as_str) else {
        usage();
        return ExitCode::from(2);
    };
    let rest = &args[1..];
    let code = match cmd {
        "load" => loader::run(rest),
        "es-index" => es_index::run(rest),
        "es-sync" => es_sync::run(rest),
        "es-userdict" => es_userdict::run(rest),
        "backup-verify" => backup_verify::run(rest),
        "-h" | "--help" => {
            usage();
            0
        }
        other => {
            eprintln!("알 수 없는 명령: {other}");
            usage();
            2
        }
    };
    ExitCode::from(code as u8)
}

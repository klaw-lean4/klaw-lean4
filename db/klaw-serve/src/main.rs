//! `klaw-serve` CLI: `#388` Part 5 읽기 전용 Plane 1 / Plane 2 HTTP 서빙 데몬 (`db/openapi.yaml`).

use klaw_serve::{
    find_default_openapi_path, serve_listener, Plane2Backend, Plane2Snapshot, ServeState,
};
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

fn usage() {
    eprintln!(
        "usage: klaw-serve --store <DIR> [options]\n\
         \n\
         options:\n\
           --store <DIR>              Plane 1 klaw-store 디렉터리\n\
           --bind <HOST:PORT>         바인딩 주소 (기본: 127.0.0.1:8088)\n\
           --plane2-snapshot <FILE>   오프라인 시점 질의용 Plane 2 스냅샷 JSON 파일\n\
           --pg-psql <CMD>            PostgreSQL 17 시점 질의용 psql 실행 명령\n\
           --openapi <FILE>           서빙할 db/openapi.yaml 경로"
    );
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() || args[0] == "-h" || args[0] == "--help" {
        usage();
        return ExitCode::SUCCESS;
    }

    let mut store_dir: Option<PathBuf> = None;
    let mut bind_addr = String::from("127.0.0.1:8088");
    let mut plane2_snap: Option<PathBuf> = None;
    let mut pg_psql: Option<String> = None;
    let mut openapi_path: Option<PathBuf> = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--store" if i + 1 < args.len() => {
                store_dir = Some(PathBuf::from(&args[i + 1]));
                i += 2;
            }
            "--bind" if i + 1 < args.len() => {
                bind_addr = args[i + 1].clone();
                i += 2;
            }
            "--plane2-snapshot" if i + 1 < args.len() => {
                plane2_snap = Some(PathBuf::from(&args[i + 1]));
                i += 2;
            }
            "--pg-psql" if i + 1 < args.len() => {
                pg_psql = Some(args[i + 1].clone());
                i += 2;
            }
            "--openapi" if i + 1 < args.len() => {
                openapi_path = Some(PathBuf::from(&args[i + 1]));
                i += 2;
            }
            "-h" | "--help" => {
                usage();
                return ExitCode::SUCCESS;
            }
            other => {
                eprintln!("klaw-serve: 알 수 없는 인자: {other}");
                usage();
                return ExitCode::from(2);
            }
        }
    }

    let Some(sdir) = store_dir else {
        eprintln!("klaw-serve: --store <DIR> 가 필요합니다");
        usage();
        return ExitCode::from(2);
    };

    if plane2_snap.is_some() && pg_psql.is_some() {
        eprintln!("klaw-serve: --plane2-snapshot 과 --pg-psql 은 동시에 지정할 수 없습니다");
        return ExitCode::from(2);
    }

    let plane2 = if let Some(sp) = plane2_snap {
        match Plane2Snapshot::load_json(&sp) {
            Ok(snap) => Some(Plane2Backend::Snapshot(snap)),
            Err(e) => {
                eprintln!("klaw-serve: Plane 2 스냅샷 로드 실패: {e}");
                return ExitCode::from(1);
            }
        }
    } else {
        pg_psql.map(|psql_cmd| Plane2Backend::Psql { psql_cmd })
    };

    let resolved_openapi = openapi_path.or_else(|| find_default_openapi_path(&sdir));
    let state = match ServeState::load(&sdir, plane2, resolved_openapi.as_deref()) {
        Ok(st) => Arc::new(st),
        Err(e) => {
            eprintln!("klaw-serve: 저장소 초기화 실패: {e}");
            return ExitCode::from(1);
        }
    };

    let listener = match TcpListener::bind(&bind_addr) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("klaw-serve: {bind_addr} 바인딩 실패: {e}");
            return ExitCode::from(1);
        }
    };

    println!(
        "klaw-serve listening on http://{} (generation=v{}, snap_date={}, plane2={})",
        bind_addr,
        state.manifest.version,
        state.manifest.snap_date,
        state.plane2.is_some()
    );

    if let Err(e) = serve_listener(listener, state, None) {
        eprintln!("klaw-serve 오류: {e}");
        return ExitCode::from(1);
    }
    ExitCode::SUCCESS
}

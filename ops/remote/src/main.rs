//! `klaw-remote` CLI: 스냅샷 매니페스트·동기화, 결과 패키징·검증, 코디네이터 워커 요약 출력.

use klaw_remote::cas::{MAX_ARCHIVE_COMPRESSED_BYTES, pack_result_dir, verify_archive_bytes};
use klaw_remote::coordinator::{Coordinator, DEFAULT_LEASE_TTL, DEFAULT_OFFLINE_SEC};
use klaw_remote::pinning::{snapshot_manifest, sync_snapshot, toolchain_hash_checked};
use klaw_remote::serve_client::{parse_worker_connect_args, run_worker_connect};
use std::path::Path;
use std::process::ExitCode;

/// 압축 상한보다 큰 파일은 읽기 전에 거부한다. 전부 메모리에 읽은 뒤 크기를 보면 상한이
/// 메모리 보호로 동작하지 않는다 (#711).
fn verify_file(path: &Path, expected_sha256: &str) -> ExitCode {
    match std::fs::metadata(path) {
        Ok(md) if md.len() > MAX_ARCHIVE_COMPRESSED_BYTES => {
            let reason = format!(
                "compressed archive exceeds size limit: {} > {MAX_ARCHIVE_COMPRESSED_BYTES}",
                md.len()
            );
            println!("{}", serde_json::json!({"ok": false, "reason": reason}));
            ExitCode::FAILURE
        }
        Ok(_) => match std::fs::read(path) {
            Ok(data) => {
                let (ok, reason) = verify_archive_bytes(&data, expected_sha256);
                println!("{}", serde_json::json!({"ok": ok, "reason": reason}));
                if ok { ExitCode::SUCCESS } else { ExitCode::FAILURE }
            }
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::FAILURE
            }
        },
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(|s| s.as_str()) {
        Some("manifest") if args.len() == 2 => match snapshot_manifest(Path::new(&args[1])) {
            Ok((entries, digest)) => {
                println!("{}", serde_json::json!({"manifest_hash": digest, "files": entries.len()}));
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::FAILURE
            }
        },
        // 인자 수가 맞지 않으면 다른 명령처럼 사용법 오류로 끝난다 (#711).
        Some("toolchain") if args.len() <= 2 => {
            let root = args.get(1).map(|s| Path::new(s.as_str()));
            match toolchain_hash_checked(root) {
                Ok(h) => {
                    println!("{h}");
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("error: {e}");
                    ExitCode::FAILURE
                }
            }
        }
        Some("sync") if args.len() == 3 => {
            let (ok, sh, dh) = sync_snapshot(Path::new(&args[1]), Path::new(&args[2]), true);
            println!("{}", serde_json::json!({"ok": ok, "src_hash": sh, "dst_hash": dh}));
            if ok { ExitCode::SUCCESS } else { ExitCode::FAILURE }
        }
        Some("pack") if args.len() == 3 => match pack_result_dir(Path::new(&args[1])) {
            Ok((data, sha)) => {
                if let Err(e) = std::fs::write(&args[2], &data) {
                    eprintln!("error: {e}");
                    return ExitCode::FAILURE;
                }
                println!("{sha}");
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::FAILURE
            }
        },
        Some("verify") if args.len() == 3 => verify_file(Path::new(&args[1]), &args[2]),
        Some("workers") if args.len() == 2 => {
            match Coordinator::new(&args[1], DEFAULT_LEASE_TTL, DEFAULT_OFFLINE_SEC)
                .and_then(|c| c.worker_summary(None))
            {
                Ok(rows) => {
                    println!("{}", serde_json::to_string(&rows).unwrap_or_else(|_| "[]".into()));
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("error: {e}");
                    ExitCode::FAILURE
                }
            }
        }
        Some("worker") if args.get(1).map(|s| s.as_str()) == Some("connect") => {
            match parse_worker_connect_args(&args[2..]).and_then(|(cfg, once)| run_worker_connect(&cfg, once)) {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => {
                    eprintln!("error: {e}");
                    ExitCode::FAILURE
                }
            }
        }
        Some("heartbeat") => {
            match parse_worker_connect_args(&args[1..]).and_then(|(cfg, once)| run_worker_connect(&cfg, once)) {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => {
                    eprintln!("error: {e}");
                    ExitCode::FAILURE
                }
            }
        }
        _ => {
            eprintln!("usage: klaw-remote <manifest DIR | toolchain [REPO] | sync SRC DST | pack DIR OUT.tar.gz | verify FILE SHA256 | workers COORD_DIR | worker connect [--config worker.toml] [--server URL] [--worker-id ID] [--gpu-backend auto|cuda|rocm|vulkan|wgpu|cpu] [--once]>");
            ExitCode::from(2)
        }
    }
}

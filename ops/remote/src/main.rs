//! `klaw-remote` CLI: 스냅샷 매니페스트·동기화, 결과 패키징·검증, 코디네이터 워커 요약 출력.

use klaw_remote::cas::{pack_result_dir, verify_archive_bytes};
use klaw_remote::coordinator::{Coordinator, DEFAULT_LEASE_TTL, DEFAULT_OFFLINE_SEC};
use klaw_remote::pinning::{snapshot_manifest, sync_snapshot, toolchain_hash};
use klaw_remote::serve_client::{parse_worker_connect_args, run_worker_connect};
use std::path::Path;
use std::process::ExitCode;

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
        Some("toolchain") => {
            let root = args.get(1).map(|s| Path::new(s.as_str()));
            println!("{}", toolchain_hash(root));
            ExitCode::SUCCESS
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
        Some("verify") if args.len() == 3 => match std::fs::read(&args[1]) {
            Ok(data) => {
                let (ok, reason) = verify_archive_bytes(&data, &args[2]);
                println!("{}", serde_json::json!({"ok": ok, "reason": reason}));
                if ok { ExitCode::SUCCESS } else { ExitCode::FAILURE }
            }
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::FAILURE
            }
        },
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

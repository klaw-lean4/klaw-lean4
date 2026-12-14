//! `klaw-store` CLI: `klaw-store verify <STORE_DIR>` (#388 Part 2).

use klaw_store::manifest::verify_store;
use std::path::Path;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("verify") if args.len() == 2 => match verify_store(Path::new(&args[1])) {
            Ok((m, _)) => {
                println!(
                    "klaw-store verify OK (v{}, snap={}, laws={}, edges={}, ext={})",
                    m.version, m.snap_date, m.laws_count, m.edges_count, m.ext_sentinels_count
                );
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("klaw-store verify FAIL: {e}");
                ExitCode::from(1)
            }
        },
        _ => {
            eprintln!("usage: klaw-store verify <STORE_DIR>");
            ExitCode::from(2)
        }
    }
}

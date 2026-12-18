//! `klaw-store` CLI (`#388` Part 2):
//! - `klaw-store verify [--store] <STORE_DIR>`
//! - `klaw-store ingest --build-out <OUT_DIR> --store <STORE_DIR> [--snap-date YYYY-MM-DD] [--kind KIND]`

use klaw_store::ingest::{ingest_build_dir_with_options, merge_sub_stores};
use klaw_store::manifest::verify_store;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

fn usage() {
    eprintln!(
        "usage:\n  klaw-store verify [--store] <STORE_DIR>\n  klaw-store ingest --build-out <OUT_DIR> --store <STORE_DIR> [--snap-date YYYY-MM-DD] [--kind KIND] [--abrv CATALOG.jsonl] [--case-meta-dir SNAP_PREC_DIR]\n  klaw-store merge --sub-stores <DIR1,DIR2,...> --store <STORE_DIR> [--snap-date YYYY-MM-DD] [--abrv CATALOG.jsonl]"
    );
}

/// `--abrv` 카탈로그를 스토어의 `_ls_abrv.jsonl`로 복사한다. 실패를 버리면 옛 파일
/// 기준으로 지문이 맞아 적재·병합을 건너뛰므로, 실패는 오류로 드러낸다.
fn copy_abrv_catalog(src: &str, store_dir: &str) -> Result<(), String> {
    std::fs::create_dir_all(store_dir).map_err(|e| format!("스토어 디렉터리 생성 실패: {e}"))?;
    std::fs::copy(src, Path::new(store_dir).join("_ls_abrv.jsonl"))
        .map_err(|e| format!("--abrv 복사 실패: {e}"))?;
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("verify") => {
            let store_opt = if args.len() == 2 && !args[1].starts_with('-') {
                Some(args[1].as_str())
            } else if args.len() == 3 && args[1] == "--store" {
                Some(args[2].as_str())
            } else {
                None
            };
            let Some(sdir) = store_opt else {
                usage();
                return ExitCode::from(2);
            };
            match verify_store(Path::new(sdir)) {
                Ok((m, _)) => {
                    println!(
                        "klaw-store verify OK (v{}, snap={}, laws={}, arts={}, edges={}, ext={}, units_uniq={}, norms={}, conflicts={}, cases={})",
                        m.version,
                        m.snap_date,
                        m.laws_count,
                        m.arts_count,
                        m.edges_count,
                        m.ext_sentinels_count,
                        m.unique_units_count,
                        m.norms_count,
                        m.conflicts_count,
                        m.cases_count
                    );
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("klaw-store verify FAIL: {e}");
                    ExitCode::from(1)
                }
            }
        }
        Some("ingest") => {
            let mut build_out: Option<String> = None;
            let mut store_dir: Option<String> = None;
            let mut snap_date: Option<String> = None;
            let mut kind: Option<String> = None;
            let mut abrv_file: Option<String> = None;
            let mut case_meta_dir: Option<String> = None;
            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "--build-out" if i + 1 < args.len() => {
                        build_out = Some(args[i + 1].clone());
                        i += 2;
                    }
                    "--store" if i + 1 < args.len() => {
                        store_dir = Some(args[i + 1].clone());
                        i += 2;
                    }
                    "--snap-date" if i + 1 < args.len() => {
                        snap_date = Some(args[i + 1].clone());
                        i += 2;
                    }
                    "--kind" if i + 1 < args.len() => {
                        kind = Some(args[i + 1].clone());
                        i += 2;
                    }
                    "--abrv" if i + 1 < args.len() => {
                        abrv_file = Some(args[i + 1].clone());
                        i += 2;
                    }
                    "--case-meta-dir" if i + 1 < args.len() => {
                        case_meta_dir = Some(args[i + 1].clone());
                        i += 2;
                    }
                    other => {
                        eprintln!("알 수 없는 인자: {other}");
                        usage();
                        return ExitCode::from(2);
                    }
                }
            }
            let (Some(bout), Some(sdir)) = (build_out, store_dir) else {
                usage();
                return ExitCode::from(2);
            };
            if let Some(af) = &abrv_file {
                if let Err(e) = copy_abrv_catalog(af, &sdir) {
                    eprintln!("klaw-store: {e}");
                    return ExitCode::from(1);
                }
            }
            match ingest_build_dir_with_options(
                Path::new(&bout),
                Path::new(&sdir),
                snap_date.as_deref(),
                kind.as_deref(),
                case_meta_dir.as_deref().map(Path::new),
            ) {
                Ok(m) => {
                    println!(
                        "klaw-store ingest OK (v{}, laws={}, arts={}, edges={}, units={}/{}, norms={}, conflicts={}, cases={})",
                        m.version,
                        m.laws_count,
                        m.arts_count,
                        m.edges_count,
                        m.unique_units_count,
                        m.total_units_count,
                        m.norms_count,
                        m.conflicts_count,
                        m.cases_count
                    );
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("klaw-store ingest FAIL: {e}");
                    ExitCode::from(1)
                }
            }
        }
        Some("merge") => {
            let mut sub_stores_csv: Option<String> = None;
            let mut store_dir: Option<String> = None;
            let mut snap_date: Option<String> = None;
            let mut abrv_file: Option<String> = None;
            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "--sub-stores" if i + 1 < args.len() => {
                        sub_stores_csv = Some(args[i + 1].clone());
                        i += 2;
                    }
                    "--store" if i + 1 < args.len() => {
                        store_dir = Some(args[i + 1].clone());
                        i += 2;
                    }
                    "--snap-date" if i + 1 < args.len() => {
                        snap_date = Some(args[i + 1].clone());
                        i += 2;
                    }
                    "--abrv" if i + 1 < args.len() => {
                        abrv_file = Some(args[i + 1].clone());
                        i += 2;
                    }
                    other => {
                        eprintln!("알 수 없는 인자: {other}");
                        usage();
                        return ExitCode::from(2);
                    }
                }
            }
            let (Some(subs_raw), Some(sdir)) = (sub_stores_csv, store_dir) else {
                usage();
                return ExitCode::from(2);
            };
            if let Some(af) = &abrv_file {
                if let Err(e) = copy_abrv_catalog(af, &sdir) {
                    eprintln!("klaw-store: {e}");
                    return ExitCode::from(1);
                }
            }
            let subs: Vec<PathBuf> = subs_raw
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)
                .collect();
            match merge_sub_stores(&subs, Path::new(&sdir), snap_date.as_deref()) {
                Ok(m) => {
                    println!(
                        "klaw-store merge OK (v{}, laws={}, arts={}, edges={}, ext={}, units={}/{}, norms={}, conflicts={}, cases={})",
                        m.version,
                        m.laws_count,
                        m.arts_count,
                        m.edges_count,
                        m.ext_sentinels_count,
                        m.unique_units_count,
                        m.total_units_count,
                        m.norms_count,
                        m.conflicts_count,
                        m.cases_count
                    );
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("klaw-store merge FAIL: {e}");
                    ExitCode::from(1)
                }
            }
        }
        _ => {
            usage();
            ExitCode::from(2)
        }
    }
}

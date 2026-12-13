//! klaw-queue (Rust): 운영체제 전반 동적 리소스 큐 & 스케줄러 CLI.

mod json;
mod queue;
mod scheduler;
mod sysfs;

use std::env;
use std::fs;
use std::path::Path;
use std::process::ExitCode;

use crate::json::{obj, Value};
use crate::queue::{
    acquire, acquire_bypass, build_job_spec, execute, load_conf, print_status, run_rebalance,
    AcquireResult, PreemptGuard, Queue,
};
use crate::scheduler::{parse_size, Lane};
use crate::sysfs::{install_signal_handlers, set_umask};

const USAGE: &str = "쓰기: klaw-queue [--mem 36G] [--cpu N] [--name 설명] [--prio N] [--lane bypass|interactive|build|heavy|background] [--bypass] [--deadline 초] [--io-weight N] [--elastic 최소메모리] [--serial-on-heavy] [--exclusive] [--no-wait] -- 명령 [인자...] | --status [--json] | --slots N|auto | --rebalance | --pause [이유] | --resume | --help";

fn run(mut argv: Vec<String>) -> i32 {
    set_umask(0o002);
    if matches!(argv.first().map(String::as_str), Some("-h") | Some("--help")) {
        eprintln!("{}", USAGE);
        return 0;
    }

    let conf = load_conf();

    if matches!(argv.first().map(String::as_str), Some("--status") | Some("status")) {
        let as_json = argv.iter().any(|a| a == "--json");
        let q = match Queue::new(conf) {
            Ok(q) => q,
            Err(e) => {
                eprintln!("{}", e);
                return 1;
            }
        };
        return print_status(&q, as_json);
    }

    if argv.first().map(String::as_str) == Some("--rebalance") {
        let q = match Queue::new(conf) {
            Ok(q) => q,
            Err(e) => {
                eprintln!("{}", e);
                return 1;
            }
        };
        return run_rebalance(&q);
    }

    if argv.first().map(String::as_str) == Some("--pause") {
        let q = match Queue::new(conf) {
            Ok(q) => q,
            Err(e) => {
                eprintln!("{}", e);
                return 1;
            }
        };
        let reason = if argv.len() > 1 {
            argv[1..].join(" ")
        } else {
            "수동 일시정지".into()
        };
        let _ = fs::write(&q.pause, format!("{}\n", reason));
        println!("새 일 받지 않음: {}", reason);
        return 0;
    }

    if argv.first().map(String::as_str) == Some("--resume") {
        let q = match Queue::new(conf) {
            Ok(q) => q,
            Err(e) => {
                eprintln!("{}", e);
                return 1;
            }
        };
        let _ = fs::remove_file(&q.pause);
        println!("큐 재개됨");
        return 0;
    }

    if argv.first().map(String::as_str) == Some("--slots") {
        if argv.len() != 2 {
            eprintln!("klaw-queue: --slots 뒤에는 1 이상의 수나 auto");
            return 2;
        }
        let arg = &argv[1];
        let st = if arg == "auto" {
            obj(vec![])
        } else if let Ok(n) = arg.parse::<usize>() {
            if n == 0 {
                eprintln!("klaw-queue: --slots 뒤에는 1 이상의 수나 auto");
                return 2;
            }
            obj(vec![("fixed", Value::Int(n as i64))])
        } else {
            eprintln!("klaw-queue: --slots 뒤에는 1 이상의 수나 auto");
            return 2;
        };
        let q = match Queue::new(conf) {
            Ok(q) => q,
            Err(e) => {
                eprintln!("{}", e);
                return 1;
            }
        };
        let _g = q.mutex();
        q.put_slots(&st);
        if arg == "auto" {
            println!("동시에 돌릴 일: 자동");
        } else {
            println!("동시에 돌릴 일: {}개", arg);
        }
        return 0;
    }

    let mut opt_mem = conf.get("QUEUE_MEM").cloned().unwrap_or_else(|| "36G".into());
    let mut opt_cpu: Option<String> = None;
    let mut opt_name = String::new();
    let mut opt_prio = conf.get("QUEUE_PRIO").cloned().unwrap_or_else(|| "5".into());
    let mut opt_elastic: Option<String> = None;
    let mut opt_lane: Option<String> = None;
    let mut opt_deadline: Option<String> = None;
    let mut opt_io_weight: Option<String> = None;
    let mut wait = true;
    let mut excl = false;
    let mut serial_on_heavy = false;
    let mut bypass = false;

    while let Some(first) = argv.first() {
        if !first.starts_with('-') {
            break;
        }
        let a = argv.remove(0);
        if a == "--" {
            break;
        }
        match a.as_str() {
            "--mem" if !argv.is_empty() => opt_mem = argv.remove(0),
            "--cpu" if !argv.is_empty() => opt_cpu = Some(argv.remove(0)),
            "--name" if !argv.is_empty() => opt_name = argv.remove(0),
            "--prio" if !argv.is_empty() => opt_prio = argv.remove(0),
            "--elastic" if !argv.is_empty() => opt_elastic = Some(argv.remove(0)),
            "--lane" if !argv.is_empty() => opt_lane = Some(argv.remove(0)),
            "--deadline" if !argv.is_empty() => opt_deadline = Some(argv.remove(0)),
            "--io-weight" if !argv.is_empty() => opt_io_weight = Some(argv.remove(0)),
            "--no-wait" => wait = false,
            "--exclusive" => excl = true,
            "--serial-on-heavy" => serial_on_heavy = true,
            "--bypass" | "--urgent" => bypass = true,
            _ => {
                eprintln!(
                    "klaw-queue: 모르는 옵션이거나 값이 없음: {} (명령은 -- 뒤에 씁니다)\n{}",
                    a, USAGE
                );
                return 2;
            }
        }
    }

    if argv.is_empty() {
        eprintln!("{}", USAGE);
        return 2;
    }

    let mem = match parse_size(&opt_mem) {
        Ok(m) => m,
        Err(e) => {
            eprintln!("klaw-queue: {}", e);
            return 2;
        }
    };
    let cpu = match opt_cpu {
        Some(ref s) => match s.parse::<f64>() {
            Ok(v) if v > 0.0 => Some(v),
            _ => {
                eprintln!("klaw-queue: 잘못된 CPU 값: {}", s);
                return 2;
            }
        },
        None => None,
    };
    let prio = match opt_prio.parse::<i64>() {
        Ok(v) => v,
        Err(_) => {
            eprintln!("klaw-queue: 잘못된 우선순위: {}", opt_prio);
            return 2;
        }
    };
    let min_mem = match opt_elastic {
        Some(ref s) => match parse_size(s) {
            Ok(v) => Some(v),
            Err(e) => {
                eprintln!("klaw-queue: {}", e);
                return 2;
            }
        },
        None => None,
    };
    if min_mem.is_some() && excl {
        eprintln!("klaw-queue: --elastic 과 --exclusive 는 함께 쓸 수 없음");
        return 2;
    }
    if let Some(low) = min_mem {
        if low > mem {
            eprintln!(
                "klaw-queue: --elastic({}) 은 최소 메모리라 --mem({}) 보다 클 수 없음",
                opt_elastic.as_deref().unwrap_or(""),
                opt_mem
            );
            return 2;
        }
    }
    let explicit_lane = match opt_lane {
        Some(ref s) => match Lane::from_str(s) {
            Some(l) => {
                if l == Lane::Bypass {
                    bypass = true;
                }
                Some(l)
            }
            None => {
                eprintln!(
                    "klaw-queue: 알 수 없는 레인: {} (bypass|interactive|build|heavy|background)",
                    s
                );
                return 2;
            }
        },
        None => None,
    };
    let deadline_sec = match opt_deadline {
        Some(ref s) => match s.parse::<f64>() {
            Ok(v) if v > 0.0 => Some(v),
            _ => {
                eprintln!("klaw-queue: 잘못된 --deadline: {}", s);
                return 2;
            }
        },
        None => None,
    };
    let io_weight = match opt_io_weight {
        Some(ref s) => match s.parse::<u32>() {
            Ok(v) if (1..=10000).contains(&v) => Some(v),
            _ => {
                eprintln!("klaw-queue: 잘못된 --io-weight(1~10000): {}", s);
                return 2;
            }
        },
        None => None,
    };

    let q = match Queue::new(conf) {
        Ok(q) => q,
        Err(e) => {
            eprintln!("{}", e);
            return 1;
        }
    };

    let clean_name = opt_name.split_whitespace().collect::<Vec<_>>().join(" ");
    let name = if !clean_name.is_empty() {
        clean_name
    } else {
        Path::new(&argv[0])
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("job")
            .to_string()
    };

    let me = build_job_spec(
        &q,
        name,
        mem,
        cpu,
        prio,
        min_mem,
        excl,
        serial_on_heavy,
        bypass,
        explicit_lane,
        deadline_sec,
        io_weight,
        &argv,
    );

    install_signal_handlers();

    if bypass {
        return match acquire_bypass(&q, &me) {
            Ok((lockf, runf, info, preempt)) => execute(&q, lockf, runf, info, &argv, preempt),
            Err(rc) => rc,
        };
    }

    match acquire(&q, &me, wait) {
        AcquireResult::Acquired(lockf, runf, info) => {
            execute(&q, Some(lockf), runf, info, &argv, PreemptGuard::none())
        }
        AcquireResult::NoRoom => {
            eprintln!("klaw-queue: 지금 돌릴 자리가 없어 그만둠. klaw-queue --status 로 확인");
            75
        }
        AcquireResult::Signaled(sig) => 128 + sig,
    }
}

fn main() -> ExitCode {
    let argv: Vec<String> = env::args().skip(1).collect();
    let code = run(argv);
    ExitCode::from((code & 0xff) as u8)
}

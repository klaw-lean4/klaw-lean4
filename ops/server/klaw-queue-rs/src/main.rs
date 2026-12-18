//! klaw-queue (Rust): 운영체제 전반 동적 리소스 큐 & 스케줄러 CLI.

mod json;
mod logtail;
mod queue;
mod scheduler;
mod sysfs;

use std::env;
use std::fs;
use std::path::Path;
use std::process::ExitCode;

use crate::json::{obj, Value};
use crate::queue::{
    acquire, acquire_bypass, build_job_spec, conf_bool, execute, load_conf, print_status,
    run_rebalance, send_notify, wait_for_target, AcquireResult, BypassResult, PreemptGuard, Queue,
};
use crate::scheduler::{parse_size, Lane, PRIO_MAX, PRIO_MIN};
use crate::sysfs::{install_signal_handlers, set_umask};

const USAGE: &str = "쓰기: klaw-queue [--mem 36G] [--cpu N] [--name 설명] [--prio N] [--key 키] [--key-ttl 초] [--log 경로] [--no-log-capture] [--notify [URL]] [--lane bypass|interactive|build|heavy|background] [--bypass] [--deadline 초] [--io-weight N] [--elastic 최소메모리] [--serial-on-heavy] [--exclusive] [--no-wait] -- 명령 [인자...] | --wait <키|번호> [--wait-timeout 초] | --status [--json] | --slots N|auto | --rebalance | --pause [이유] | --resume | --help";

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

    if argv.first().map(String::as_str) == Some("--wait") {
        if argv.len() < 2 {
            eprintln!("klaw-queue: --wait 뒤에는 키나 작업 번호가 필요함");
            return 2;
        }
        let target = argv[1].clone();
        let mut timeout_sec: Option<f64> = None;
        let mut i = 2;
        while i < argv.len() {
            if argv[i] == "--wait-timeout" && i + 1 < argv.len() {
                match argv[i + 1].parse::<f64>() {
                    Ok(v) if v > 0.0 => timeout_sec = Some(v),
                    _ => {
                        eprintln!("klaw-queue: 잘못된 --wait-timeout: {}", argv[i + 1]);
                        return 2;
                    }
                }
                i += 2;
            } else {
                eprintln!("klaw-queue: --wait 에서 알 수 없는 인자: {}", argv[i]);
                return 2;
            }
        }
        let q = match Queue::new(conf) {
            Ok(q) => q,
            Err(e) => {
                eprintln!("{}", e);
                return 1;
            }
        };
        install_signal_handlers();
        return wait_for_target(&q, &target, timeout_sec, true);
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
    let mut opt_key: Option<String> = None;
    let mut opt_key_ttl: Option<String> = None;
    let mut opt_log: Option<String> = None;
    let mut capture_log = conf_bool(&conf, "QUEUE_LOG_CAPTURE", true);
    let mut notify = false;
    let mut notify_url: Option<String> = None;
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
        if let Some(u) = a.strip_prefix("--notify=") {
            notify = true;
            if !u.is_empty() {
                notify_url = Some(u.to_string());
            }
            continue;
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
            "--key" if !argv.is_empty() => {
                let k = argv.remove(0).trim().to_string();
                if k.is_empty() {
                    eprintln!("klaw-queue: --key 는 비어 있을 수 없음");
                    return 2;
                }
                opt_key = Some(k);
            }
            "--key-ttl" if !argv.is_empty() => opt_key_ttl = Some(argv.remove(0)),
            "--log" if !argv.is_empty() => opt_log = Some(argv.remove(0)),
            "--no-log-capture" => capture_log = false,
            "--notify" => {
                notify = true;
                if let Some(next) = argv.first() {
                    if next.starts_with("http://") || next.starts_with("https://") {
                        notify_url = Some(argv.remove(0));
                    }
                }
            }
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
        Ok(m) if m > 0 => m,
        Ok(_) => {
            eprintln!("klaw-queue: --mem 은 0보다 커야 함: {}", opt_mem);
            return 2;
        }
        Err(e) => {
            eprintln!("klaw-queue: {}", e);
            return 2;
        }
    };
    let cpu = match opt_cpu {
        Some(ref s) => match s.parse::<f64>() {
            Ok(v) if v.is_finite() && v > 0.0 => Some(v),
            _ => {
                eprintln!("klaw-queue: 잘못된 CPU 값: {}", s);
                return 2;
            }
        },
        None => None,
    };
    let prio = match opt_prio.parse::<i64>() {
        Ok(v) if (PRIO_MIN..=PRIO_MAX).contains(&v) => v,
        Ok(_) => {
            eprintln!(
                "klaw-queue: --prio 는 {}..={} 범위여야 함: {}",
                PRIO_MIN, PRIO_MAX, opt_prio
            );
            return 2;
        }
        Err(_) => {
            eprintln!("klaw-queue: 잘못된 우선순위: {}", opt_prio);
            return 2;
        }
    };
    let min_mem = match opt_elastic {
        Some(ref s) => match parse_size(s) {
            Ok(v) if v > 0 => Some(v),
            Ok(_) => {
                eprintln!("klaw-queue: --elastic 은 0보다 커야 함: {}", s);
                return 2;
            }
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

    let key_ttl = match opt_key_ttl {
        Some(ref s) => match s.parse::<f64>() {
            Ok(v) if v >= 0.0 => Some(v),
            _ => {
                eprintln!("klaw-queue: 잘못된 --key-ttl: {}", s);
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
    let eff_key_ttl = key_ttl.unwrap_or(q.key_ttl);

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
        opt_key,
        opt_log,
        &argv,
    );

    install_signal_handlers();

    if bypass {
        return match acquire_bypass(&q, &me, wait, eff_key_ttl) {
            BypassResult::Acquired(lockf, runf, info, preempt) => execute(
                &q,
                lockf,
                runf,
                info,
                &argv,
                preempt,
                notify,
                notify_url.as_deref(),
                capture_log,
            ),
            BypassResult::DedupHit(cached) => {
                report_cached_hit(&q, &cached, notify, notify_url.as_deref())
            }
            BypassResult::DedupJoin(dk) => wait_for_target(&q, &dk, None, false),
            BypassResult::NoRoom => {
                eprintln!("klaw-queue: 지금 돌릴 자리가 없어 그만둠. klaw-queue --status 로 확인");
                75
            }
            BypassResult::Error(rc) => rc,
        };
    }

    match acquire(&q, &me, wait, eff_key_ttl) {
        AcquireResult::Acquired(lockf, runf, info) => execute(
            &q,
            Some(lockf),
            runf,
            info,
            &argv,
            PreemptGuard::none(),
            notify,
            notify_url.as_deref(),
            capture_log,
        ),
        AcquireResult::DedupHit(cached) => {
            report_cached_hit(&q, &cached, notify, notify_url.as_deref())
        }
        AcquireResult::DedupJoin(dk) => wait_for_target(&q, &dk, None, false),
        AcquireResult::NoRoom => {
            eprintln!("klaw-queue: 지금 돌릴 자리가 없어 그만둠. klaw-queue --status 로 확인");
            75
        }
        AcquireResult::Signaled(sig) => 128 + sig,
    }
}

fn report_cached_hit(q: &Queue, cached: &Value, notify: bool, notify_url: Option<&str>) -> i32 {
    let rc = cached.get("rc").and_then(|x| x.as_i64()).unwrap_or(0) as i32;
    let key = cached.get("key").and_then(|x| x.as_str()).unwrap_or("");
    // 이전 실행의 알림이 실패로 남아 있으면 캐시 히트 때 다시 보낸다 (#915).
    // 그대로 두면 웹훅이 복구된 뒤 같은 명령을 재실행해도 TTL 동안 알림이 유실된다.
    if notify && cached.get("notify").and_then(|x| x.as_str()) == Some("failed") {
        let dur = cached.get("dur").and_then(|x| x.as_f64()).unwrap_or(0.0);
        match send_notify(q, cached, rc, dur, notify_url) {
            Ok(true) => {
                q.record_notify_status(cached, "ok");
                eprintln!("klaw-queue: 실패했던 알림을 다시 보냈습니다 (key={})", key);
            }
            Ok(false) => {}
            Err(e) => {
                eprintln!("klaw-queue: 캐시된 결과의 알림 재전송 실패: {e}");
                q.record_notify_status(cached, "failed");
            }
        }
    }
    let log_part = cached
        .get("log")
        .and_then(|x| x.as_str())
        .map(|l| format!(", log={}", l))
        .unwrap_or_default();
    eprintln!(
        "klaw-queue: 캐시된 결과 반환 (key={}, rc={}{})",
        key, rc, log_part
    );
    rc
}

fn main() -> ExitCode {
    // `std::env::args()` 는 비UTF-8 인자에서 패닉한다. 명시 오류(종료 코드 2)로 바꾼다 (#904).
    let argv: Vec<String> = env::args_os()
        .skip(1)
        .map(|a| match a.into_string() {
            Ok(s) => s,
            Err(os) => {
                eprintln!("klaw-queue: 인자가 UTF-8 이 아닙니다: {}", os.to_string_lossy());
                std::process::exit(2);
            }
        })
        .collect();
    let code = run(argv);
    ExitCode::from((code & 0xff) as u8)
}

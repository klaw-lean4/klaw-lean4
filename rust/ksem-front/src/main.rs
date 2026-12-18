//! `ksem-front run [--jobs N]`: 표준 입력의 JSONL 요청을 줄마다 처리해 같은 순서로 표준 출력에 쓴다.
use rayon::prelude::*;
use std::io::{BufRead, BufWriter, Write};

const USAGE: &str = "쓰기: ksem-front run [--jobs N] < 요청.jsonl > 결과.jsonl";
/// 스레드 수 상한. 다른 바이너리(`klaw-xml`·`klaw-knp`)와 같은 값이다(#904).
const MAX_JOBS: usize = 1024;

/// 사용법을 stderr 에 안내하고 종료 코드 2로 거부한다(패닉 금지).
fn usage_error(msg: &str) -> ! {
    eprintln!("{msg}\n{USAGE}");
    std::process::exit(2);
}

/// 표준 입력에 지금 바로 읽을 수 있는 데이터(또는 EOF)가 있는지 논블로킹으로 본다.
/// 대화형 호출자가 한 줄을 보내고 응답을 기다릴 때 다음 줄을 기다리며 멈추지 않게 한다(#904).
#[cfg(unix)]
fn stdin_ready_now() -> bool {
    #[cfg(target_vendor = "apple")]
    type Nfds = u32;
    #[cfg(not(target_vendor = "apple"))]
    type Nfds = std::ffi::c_ulong;
    #[repr(C)]
    struct PollFd {
        fd: i32,
        events: i16,
        revents: i16,
    }
    extern "C" {
        fn poll(fds: *mut PollFd, nfds: Nfds, timeout: i32) -> i32;
    }
    const POLLIN: i16 = 0x001;
    let mut p = PollFd { fd: 0, events: POLLIN, revents: 0 };
    unsafe { poll(&mut p, 1, 0) > 0 }
}

#[cfg(not(unix))]
fn stdin_ready_now() -> bool {
    // 비Unix 에서는 준비 여부를 알 수 없으므로 버퍼가 비었으면 창을 flush 한다.
    // true 상수는 대화형 flush 를 무력화한다 (#904).
    false
}

/// argv 를 UTF-8 로 읽는다. 비UTF-8 인자는 패닉(101)이 아니라 사용법 오류(2)다(#904).
fn args_utf8() -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    for a in std::env::args_os().skip(1) {
        match a.into_string() {
            Ok(s) => out.push(s),
            Err(os) => return Err(format!("인자가 UTF-8 이 아닙니다: {}", os.to_string_lossy())),
        }
    }
    Ok(out)
}

fn main() {
    let args = args_utf8().unwrap_or_else(|msg| usage_error(&msg));
    let mut jobs = 1usize;
    let mut seen_run = false;
    let mut seen_jobs = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "run" => {
                if seen_run {
                    usage_error("run 은 한 번만 씁니다");
                }
                seen_run = true;
            }
            "--jobs" => {
                if seen_jobs {
                    usage_error("--jobs 를 두 번 줬습니다 (앞의 값이 조용히 무시됩니다)");
                }
                seen_jobs = true;
                let Some(v) = args.get(i + 1) else {
                    usage_error("--jobs 뒤에 양의 정수 N이 필요하다");
                };
                jobs = match v.parse::<usize>() {
                    Ok(n) if n > 0 && n <= MAX_JOBS => n,
                    Ok(n) if n > MAX_JOBS => {
                        usage_error(&format!("--jobs 상한({MAX_JOBS})을 넘었습니다: {n}"))
                    }
                    _ => usage_error(&format!("잘못된 --jobs 값: {v} (1..={MAX_JOBS} 정수 N 필요)")),
                };
                i += 1;
            }
            a => usage_error(&format!("모르는 인자: {a}")),
        }
        i += 1;
    }
    if !seen_run {
        usage_error("run 명령이 필요합니다");
    }
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(jobs)
        .build()
        .unwrap_or_else(|e| usage_error(&format!("스레드 풀을 만들 수 없다: {e}")));
    let mut out = BufWriter::new(std::io::stdout().lock());
    #[cfg(unix)]
    let stdin_raw = {
        use std::os::unix::io::FromRawFd;
        std::mem::ManuallyDrop::new(unsafe { std::fs::File::from_raw_fd(0) })
    };
    #[cfg(unix)]
    let mut reader = std::io::BufReader::new(&*stdin_raw);
    #[cfg(not(unix))]
    let stdin = std::io::stdin();
    #[cfg(not(unix))]
    let mut reader = std::io::BufReader::new(stdin.lock());
    const WIN: usize = 2048; // 창 단위로 읽고 내보내 전체를 들고 있지 않는다
    loop {
        let mut buf: Vec<Result<String, String>> = Vec::with_capacity(WIN);
        let mut eof = false;
        // `lines()` 의 `expect` 패닉 대신 줄마다 바이트로 읽는다. 비UTF-8 줄 하나가
        // 같은 창의 정상 요청 출력까지 날리지 않고 `err` 한 줄로 개수 대응을 지킨다(#904).
        while buf.len() < WIN {
            // 최소 한 줄은 기다리되, 사용자 공간 BufReader 버퍼와 커널 fd 0 둘 다에
            // 바로 읽을 다음 데이터가 없을 때만 이 창을 처리·flush 한다(#904).
            if !buf.is_empty() && reader.buffer().is_empty() && !stdin_ready_now() {
                break;
            }
            let mut raw: Vec<u8> = Vec::new();
            match reader.read_until(b'\n', &mut raw) {
                Ok(0) => {
                    eof = true;
                    break;
                }
                Ok(_) => {
                    if raw.last() == Some(&b'\n') {
                        raw.pop();
                        if raw.last() == Some(&b'\r') {
                            raw.pop();
                        }
                    }
                    match String::from_utf8(raw) {
                        Ok(s) => buf.push(Ok(s)),
                        Err(_) => buf.push(Err("입력 줄이 UTF-8 이 아닙니다".to_string())),
                    }
                }
                Err(e) => {
                    eprintln!("ksem-front: 표준입력 읽기 실패: {e}");
                    std::process::exit(1);
                }
            }
        }
        if buf.is_empty() {
            break;
        }
        let res: Vec<String> = pool.install(|| {
            buf.par_iter()
                .map(|l| match l {
                    Ok(s) => ksem_front::handle(s),
                    Err(e) => ksem_front::err_line(e),
                })
                .collect()
        });
        for r in res {
            if let Err(e) = out.write_all(r.as_bytes()).and_then(|_| out.write_all(b"\n")) {
                eprintln!("ksem-front: 표준출력 쓰기 실패: {e}");
                std::process::exit(1);
            }
        }
        // 창마다 flush 한다. 요청 1줄을 보내고 응답을 기다리는 대화형 호출자가
        // EOF 까지 기다리지 않게 한다(#904).
        if let Err(e) = out.flush() {
            eprintln!("ksem-front: 표준출력 flush 실패: {e}");
            std::process::exit(1);
        }
        if eof {
            break;
        }
    }
}

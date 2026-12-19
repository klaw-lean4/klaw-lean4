//! 자식 프로세스를 자기 프로세스 그룹에서 띄워, 종료 신호 때 손자까지 정리한다 (#917).
//!
//! `Command::status()` 는 부모가 SIGTERM·SIGINT·SIGHUP 으로 죽을 때 자식을 고아로 남긴다.
//! 여기서는 신호 핸들러로 플래그만 세우고, 기다리는 루프가 자식 그룹에 SIGTERM(이어
//! SIGKILL)을 보내 손자까지 끊은 뒤 수거한다.

use std::process::{Command, ExitStatus};
use std::sync::atomic::{AtomicI32, Ordering};
use std::time::{Duration, Instant};

static STOP_SIG: AtomicI32 = AtomicI32::new(0);

#[cfg(unix)]
mod shim {
    use std::os::unix::process::CommandExt;
    use std::process::Command;

    extern "C" {
        fn setpgid(pid: i32, pgid: i32) -> i32;
        fn kill(pid: i32, sig: i32) -> i32;
        fn signal(signum: i32, handler: usize) -> usize;
    }

    pub fn signal_raw(signum: i32, handler: usize) -> usize {
        unsafe { signal(signum, handler) }
    }

    pub fn kill_group(pid: i32, sig: i32) {
        if pid > 0 {
            unsafe {
                kill(-pid, sig);
            }
        }
    }

    pub fn set_new_process_group(cmd: &mut Command) {
        unsafe {
            cmd.pre_exec(|| {
                setpgid(0, 0);
                Ok(())
            });
        }
    }
}

#[cfg(unix)]
extern "C" fn handle_stop(sig: i32) {
    STOP_SIG.store(sig, Ordering::SeqCst);
}

/// 현재 프로세스가 종료 신호를 받았으면 그 신호 번호, 아니면 0.
pub fn stop_signal() -> i32 {
    STOP_SIG.load(Ordering::SeqCst)
}

/// SIGINT·SIGTERM·SIGHUP 처리기를 플래그 설정기로 바꿔 두는 가드. drop 하면 이전 처리기를 복원한다.
pub struct StopHandlers {
    #[cfg(unix)]
    prev: [(i32, usize); 3],
}

impl Drop for StopHandlers {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            for (sig, prev) in self.prev {
                shim::signal_raw(sig, prev);
            }
        }
    }
}

/// 자식 실행 동안만 종료 신호를 플래그로 받는다. 이전 처리기는 가드가 버려질 때 복원한다.
pub fn install_stop_handlers() -> StopHandlers {
    STOP_SIG.store(0, Ordering::SeqCst);
    #[cfg(unix)]
    {
        let sigs = [2i32, 15, 1];
        let prev = sigs.map(|sig| {
            (
                sig,
                shim::signal_raw(sig, handle_stop as *const () as usize),
            )
        });
        StopHandlers { prev }
    }
    #[cfg(not(unix))]
    {
        StopHandlers {}
    }
}

/// 종료 신호가 오면 자식 그룹에 SIGTERM 을 보내고, `force_kill_after` 뒤에도 남으면 SIGKILL.
pub fn run(cmd: &mut Command) -> std::io::Result<ExitStatus> {
    run_with(cmd, &stop_signal, Duration::from_secs(3))
}

fn run_with(
    cmd: &mut Command,
    stop: &dyn Fn() -> i32,
    force_kill_after: Duration,
) -> std::io::Result<ExitStatus> {
    #[cfg(unix)]
    {
        shim::set_new_process_group(cmd);
        let mut child = cmd.spawn()?;
        let pid = child.id().min(i32::MAX as u32) as i32;
        let mut term_sent: Option<Instant> = None;
        loop {
            if let Some(st) = child.try_wait()? {
                return Ok(st);
            }
            if stop() != 0 {
                match term_sent {
                    None => {
                        shim::kill_group(pid, 15);
                        term_sent = Some(Instant::now());
                    }
                    Some(t) if t.elapsed() >= force_kill_after => {
                        shim::kill_group(pid, 9);
                        return child.wait();
                    }
                    Some(_) => {}
                }
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (stop, force_kill_after);
        cmd.status()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 좀비(이 컨테이너의 PID 1 이 아직 수거하지 않은 상태)는 죽은 것으로 본다.
    #[cfg(unix)]
    fn process_alive(pid: u32) -> bool {
        if let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) {
            if let Some(state) = stat
                .rsplit(')')
                .next()
                .and_then(|s| s.split_whitespace().next())
            {
                return state != "Z" && state != "X";
            }
        }
        extern "C" {
            fn kill(pid: i32, sig: i32) -> i32;
        }
        let rc = unsafe { kill(pid as i32, 0) };
        rc == 0 || std::io::Error::last_os_error().raw_os_error() == Some(1)
    }

    #[test]
    #[cfg(unix)]
    fn run_returns_child_exit_code_without_stop() {
        let mut cmd = Command::new("sh");
        cmd.arg("-c").arg("exit 3");
        let st = run_with(&mut cmd, &|| 0, Duration::from_secs(1)).unwrap();
        assert_eq!(st.code(), Some(3));
    }

    #[test]
    #[cfg(unix)]
    fn run_kills_process_group_descendants_when_stop_requested() {
        let dir = std::env::temp_dir().join(format!("klaw_child_group_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let pidfile = dir.join("grandchild.pid");
        let mut cmd = Command::new("sh");
        cmd.arg("-c").arg(format!(
            "sleep 30 & echo $! > '{}'; wait",
            pidfile.display()
        ));
        let stop = AtomicI32::new(0);
        let stop = std::sync::Arc::new(stop);
        let stop2 = std::sync::Arc::clone(&stop);
        let t = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(150));
            stop.store(15, Ordering::SeqCst);
        });
        let _ = run_with(
            &mut cmd,
            &|| stop2.load(Ordering::SeqCst),
            Duration::from_millis(500),
        )
        .unwrap();
        t.join().unwrap();
        let pid: u32 = std::fs::read_to_string(&pidfile)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        for _ in 0..80 {
            if !process_alive(pid) {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        assert!(!process_alive(pid), "손자 프로세스가 남아 있음 (pid {pid})");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

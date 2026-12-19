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

    /// 프로세스 그룹에 살아 있는(좀비·종료 상태가 아닌) 구성원이 남았는지 본다.
    /// 리더가 TERM 에 죽어도 TERM 을 무시하는 손자가 남을 수 있으므로, 리더 종료만으로
    /// 정리가 끝났다고 보지 않는다 (#917). `/proc` 가 있으면 좀비를 죽은 것으로
    /// 가려내고, 없으면 그룹 존재 확인(`kill(-pgid, 0)`)으로 폴백한다.
    pub fn group_has_live_member(pgid: i32) -> bool {
        if pgid <= 0 {
            return false;
        }
        if let Ok(rd) = std::fs::read_dir("/proc") {
            let mut saw_any = false;
            for ent in rd.flatten() {
                let name = ent.file_name();
                let Some(name) = name.to_str() else { continue };
                if !name.bytes().all(|b| b.is_ascii_digit()) {
                    continue;
                }
                let Ok(stat) = std::fs::read_to_string(ent.path().join("stat")) else {
                    continue;
                };
                // comm 은 괄호 안에 공백·괄호를 품을 수 있어 마지막 ')' 뒤부터 읽는다:
                // state ppid pgrp ...
                let Some(rest) = stat.rsplit(')').next() else {
                    continue;
                };
                let mut fields = rest.split_whitespace();
                let (Some(state), Some(_ppid), Some(pgrp)) =
                    (fields.next(), fields.next(), fields.next())
                else {
                    continue;
                };
                if pgrp.parse::<i32>() == Ok(pgid) {
                    saw_any = true;
                    if state != "Z" && state != "X" {
                        return true;
                    }
                }
            }
            if saw_any {
                return false;
            }
            // /proc 를 읽었는데 그룹 구성원이 하나도 없으면 그룹은 소멸했다.
            return false;
        }
        let rc = unsafe { kill(-pgid, 0) };
        rc == 0 || std::io::Error::last_os_error().raw_os_error() == Some(1)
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

/// `has_live` 가 거짓이 될 때까지 최대 `timeout` 기다린다. 시간 안에 비면 참,
/// 마감 뒤에도 살아 있는 구성원이 남으면 거짓이다 (#917).
#[cfg(unix)]
fn wait_until_gone(timeout: Duration, mut has_live: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    while has_live() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(25));
    }
    !has_live()
}

/// SIGKILL 마감 뒤에도 그룹이 남으면 침묵 성공으로 덮지 않고 오류로 드러낸다
/// (#917, INV-03). D 상태 등으로 죽지 못한 후손이 남았다는 뜻이다.
#[cfg(unix)]
fn group_survived_error(pid: i32) -> std::io::Error {
    eprintln!("[경고] SIGKILL 후에도 프로세스 그룹(pgid={pid})에 생존 후손이 남아 있습니다");
    std::io::Error::other(format!(
        "SIGKILL 후에도 프로세스 그룹(pgid={pid})에 생존 후손이 남아 있습니다"
    ))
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
        let mut status: Option<ExitStatus> = None;
        loop {
            if status.is_none() {
                status = child.try_wait()?;
            }
            if stop() != 0 && term_sent.is_none() {
                // 리더가 이미 끝났더라도 종료 신호를 받았으면 그룹에 TERM 을 보내
                // 남은 손자까지 정리한다 (#917).
                shim::kill_group(pid, 15);
                term_sent = Some(Instant::now());
            }
            if let Some(st) = status {
                match term_sent {
                    // 종료 신호가 없었던 정상 종료는 그대로 반환한다.
                    None => return Ok(st),
                    // TERM 뒤에는 리더 종료만으로 반환하지 않는다. 그룹이 비어야
                    // 끝나고, 유예가 지나도 TERM 무시 손자가 남으면 SIGKILL 한다.
                    Some(t) => {
                        if !shim::group_has_live_member(pid) {
                            return Ok(st);
                        }
                        if t.elapsed() >= force_kill_after {
                            shim::kill_group(pid, 9);
                            if !wait_until_gone(Duration::from_secs(2), || {
                                shim::group_has_live_member(pid)
                            }) {
                                return Err(group_survived_error(pid));
                            }
                            return Ok(st);
                        }
                    }
                }
            } else if let Some(t) = term_sent {
                if t.elapsed() >= force_kill_after {
                    shim::kill_group(pid, 9);
                    let st = child.wait()?;
                    if !wait_until_gone(Duration::from_secs(2), || shim::group_has_live_member(pid))
                    {
                        return Err(group_survived_error(pid));
                    }
                    return Ok(st);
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

    /// INV-10 대조: 마감 안에 비면 참, 마감 뒤에도 남으면 거짓이라 호출자가
    /// 침묵 성공 대신 오류로 드러낼 수 있어야 한다 (#917).
    #[test]
    #[cfg(unix)]
    fn wait_until_gone_distinguishes_survivor_from_gone() {
        assert!(wait_until_gone(Duration::from_millis(200), || false));
        assert!(!wait_until_gone(Duration::from_millis(60), || true));
        let mut calls = 0;
        assert!(wait_until_gone(Duration::from_secs(2), || {
            calls += 1;
            calls < 3
        }));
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

    #[test]
    #[cfg(unix)]
    fn run_kills_term_ignoring_grandchild_after_leader_dies() {
        // 리더는 TERM 에 죽지만 손자는 TERM 을 무시한다. 리더 종료만 보고 반환하면
        // 손자가 남으므로, 유예 뒤 그룹 SIGKILL 까지 가야 한다 (#917, INV-07·10).
        let dir = std::env::temp_dir().join(format!(
            "klaw_child_group_term_ignore_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let pidfile = dir.join("grandchild.pid");
        let mut cmd = Command::new("sh");
        cmd.arg("-c").arg(format!(
            "(trap '' TERM; exec sleep 30) & echo $! > '{}'; wait",
            pidfile.display()
        ));
        let stop = std::sync::Arc::new(AtomicI32::new(0));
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
        // run() 이 반환한 시점에 이미 죽어 있어야 한다. 잔존하면 정리하고 실패한다.
        let alive = process_alive(pid);
        if alive {
            extern "C" {
                fn kill(pid: i32, sig: i32) -> i32;
            }
            unsafe {
                kill(pid as i32, 9);
            }
        }
        assert!(
            !alive,
            "TERM 무시 손자가 run() 반환 뒤에도 남아 있음 (pid {pid})"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}

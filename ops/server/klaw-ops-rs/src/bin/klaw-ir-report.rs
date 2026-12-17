//! IR 보고서를 만들어 보고서 레포와 vault Reports/ 에 올린다 (#287, #288).
//! Python `ops/server/bin/klaw-ir-report`의 Rust 포팅. `klaw-tools ir-report`를 호출한다.

use klaw_ops::{
    home_dir, kst_date_hms, kst_iso8601, now_unix, now_unix_secs, parse_json, read_env_file,
    run_cmd_timeout, try_flock_exclusive, write_atomic, JVal,
};
use std::collections::BTreeMap;
use std::env;
use std::fs::{self, OpenOptions};
use std::path::{Path, PathBuf};
use std::process;
use std::time::Duration;

const RETRY_SECS: f64 = 3600.0;
/// 자식 프로세스(klaw-tools·git)를 기다리는 상한(초). 네트워크가 끊긴 `git fetch`·`git clone`
/// 하나에 oneshot 유닛이 영원히 `activating` 에 남았다 (#805). `KLAW_IR_REPORT_CMD_TIMEOUT_SEC` 로 바꾼다.
const CMD_TIMEOUT_DEFAULT_SECS: u64 = 600;

fn cmd_timeout() -> Duration {
    let secs = env::var("KLAW_IR_REPORT_CMD_TIMEOUT_SEC")
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .filter(|&v| v > 0)
        .unwrap_or(CMD_TIMEOUT_DEFAULT_SECS);
    Duration::from_secs(secs)
}

struct Publisher {
    cfg: BTreeMap<String, String>,
    state: PathBuf,
    work: PathBuf,
    code: PathBuf,
    errors: Vec<String>,
}

impl Publisher {
    fn new(cfg: BTreeMap<String, String>, state: PathBuf) -> Self {
        let work = state.join("report");
        Self {
            cfg,
            state,
            work,
            code: PathBuf::new(),
            errors: Vec::new(),
        }
    }

    fn run_cmd(&self, prog: &str, args: &[&str], what: &str) -> Result<String, String> {
        self.run_cmd_in(prog, args, None, what)
    }

    fn run_cmd_in(
        &self,
        prog: &str,
        args: &[&str],
        cwd: Option<&Path>,
        what: &str,
    ) -> Result<String, String> {
        let mut extra: Vec<(&str, &str)> = vec![("GIT_TERMINAL_PROMPT", "0")];
        let ssh;
        if let Some(key) = self.cfg.get("SSH_KEY").filter(|s| !s.is_empty()) {
            ssh = format!("ssh -i '{key}' -o IdentitiesOnly=yes -o BatchMode=yes");
            extra.push(("GIT_SSH_COMMAND", ssh.as_str()));
        }
        let out = run_cmd_timeout(prog, args, cmd_timeout(), cwd, &extra)
            .map_err(|e| format!("{what}: {e}"))?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            let msg = if err.trim().is_empty() {
                String::from_utf8_lossy(&out.stdout).trim().to_string()
            } else {
                err.trim().to_string()
            };
            let tail: String = msg.chars().rev().take(400).collect::<String>().chars().rev().collect();
            return Err(format!("{what}: {tail}"));
        }
        Ok(String::from_utf8_lossy(&out.stdout).to_string())
    }

    fn git(&self, args: &[&str], what: &str) -> Result<String, String> {
        let w = self.work.to_string_lossy().to_string();
        let mut full = vec!["-C", &w];
        full.extend_from_slice(args);
        self.run_cmd("git", &full, what)
    }

    fn klaw_tools_bin(&self) -> String {
        if let Some(p) = self.cfg.get("KLAW_TOOLS").filter(|s| !s.is_empty()) {
            return p.clone();
        }
        if let Ok(p) = env::var("KLAW_TOOLS") {
            if !p.is_empty() {
                return p;
            }
        }
        let cand = self.code.join("rust/target/release/klaw-tools");
        if cand.is_file() {
            return cand.to_string_lossy().to_string();
        }
        let local_bin = home_dir().join(".local/bin/klaw-tools");
        if local_bin.is_file() {
            return local_bin.to_string_lossy().to_string();
        }
        "klaw-tools".to_string()
    }

    fn tool(&self, args: &[&str], what: &str) -> Result<String, String> {
        let bin = self.klaw_tools_bin();
        let mut full = vec!["ir-report"];
        full.extend_from_slice(args);
        let cwd = if !self.code.as_os_str().is_empty() && self.code.is_dir() {
            Some(self.code.as_path())
        } else {
            None
        };
        self.run_cmd_in(&bin, &full, cwd, what)
    }

    fn inbox_items(&self) -> Vec<PathBuf> {
        let Some(inbox) = self.cfg.get("INBOX").filter(|s| !s.is_empty()) else {
            return Vec::new();
        };
        let Ok(entries) = fs::read_dir(inbox) else {
            return Vec::new();
        };
        let mut out: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("json"))
            .collect();
        out.sort();
        out
    }

    fn get_code(&self) -> Result<PathBuf, String> {
        if let Some(d) = self.cfg.get("CODE_DIR").filter(|s| !s.is_empty()) {
            return Ok(PathBuf::from(d));
        }
        let d = self.state.join("code");
        let branch = self
            .cfg
            .get("CODE_BRANCH")
            .filter(|s| !s.is_empty())
            .map(String::as_str)
            .unwrap_or("develop");
        let repo = self
            .cfg
            .get("CODE_REPO")
            .filter(|s| !s.is_empty())
            .map(String::as_str)
            .unwrap_or("https://github.com/klaw-lean4/klaw-lean4");
        let ds = d.to_string_lossy().to_string();
        if !d.join(".git").is_dir() {
            self.run_cmd(
                "git",
                &["clone", "-q", "--depth", "1", "--branch", branch, repo, &ds],
                "생성 스크립트 받기",
            )?;
        }
        self.run_cmd("git", &["-C", &ds, "fetch", "-q", "--depth", "1", "origin", branch], "생성 스크립트 받기")?;
        self.run_cmd("git", &["-C", &ds, "reset", "-q", "--hard", "FETCH_HEAD"], "생성 스크립트 받기")?;
        Ok(d)
    }

    fn get_report(&self) -> Result<(), String> {
        let Some(repo) = self.cfg.get("REPORT_REPO").filter(|s| !s.is_empty()) else {
            fs::create_dir_all(&self.work).map_err(|e| e.to_string())?;
            return Ok(());
        };
        let branch = self
            .cfg
            .get("REPORT_BRANCH")
            .filter(|s| !s.is_empty())
            .map(String::as_str)
            .unwrap_or("main");
        if !self.work.join(".git").is_dir() {
            if self.work.is_dir() {
                let _ = fs::rename(&self.work, self.state.join("report.local"));
            }
            let ws = self.work.to_string_lossy().to_string();
            self.run_cmd("git", &["clone", "-q", repo, &ws], "보고서 레포 받기")?;
        }
        self.git(&["remote", "set-url", "origin", repo], "git")?;
        self.git(&["fetch", "-q", "origin"], "보고서 레포 받기")?;
        let head_ref = format!("refs/heads/{branch}");
        self.git(&["symbolic-ref", "HEAD", &head_ref], "git")?;
        if !self
            .git(&["ls-remote", "--heads", "origin", branch], "보고서 레포 보기")?
            .trim()
            .is_empty()
        {
            let orig = format!("origin/{branch}");
            self.git(&["reset", "-q", "--hard", &orig], "git")?;
        }
        self.git(&["clean", "-qfd"], "git")?;
        Ok(())
    }

    fn peak_bytes(&self, item: &mut JVal) {
        let Some(qhist) = self.cfg.get("QUEUE_HIST").filter(|s| !s.is_empty()) else {
            return;
        };
        let commit = item
            .get("row")
            .and_then(|r| r.get("commit"))
            .and_then(JVal::as_str)
            .unwrap_or("")
            .to_string();
        if commit.len() < 12 {
            return;
        }
        let has_peak = item
            .get("row")
            .and_then(|r| r.get("build"))
            .and_then(|b| b.get("peak_bytes"))
            .map(|v| !matches!(v, JVal::Null))
            .unwrap_or(false);
        if has_peak {
            return;
        }
        let Ok(text) = fs::read_to_string(qhist) else { return };
        let prefix = &commit[..12];
        for ln in text.lines().rev() {
            if let Some(h) = parse_json(ln) {
                if h.get("name").and_then(JVal::as_str).map(|n| n.contains(prefix)).unwrap_or(false)
                    && h.get("rc").and_then(JVal::as_i64) == Some(0)
                {
                    if let Some(anon) = h.get("anon").and_then(JVal::as_f64) {
                        if let Some(build) = item
                            .as_obj_mut()
                            .and_then(|o| o.get_mut("row"))
                            .and_then(JVal::as_obj_mut)
                            .and_then(|r| r.get_mut("build"))
                            .and_then(JVal::as_obj_mut)
                        {
                            build.insert("peak_bytes".to_string(), JVal::Num(anon));
                        }
                        return;
                    }
                }
            }
        }
    }

    fn copy_tree(src: &Path, dst: &Path) -> std::io::Result<()> {
        fs::create_dir_all(dst)?;
        for entry in fs::read_dir(src)? {
            let entry = entry?;
            let p = entry.path();
            let target = dst.join(entry.file_name());
            if p.is_dir() {
                Self::copy_tree(&p, &target)?;
            } else {
                fs::copy(&p, &target)?;
            }
        }
        Ok(())
    }

    fn publish(&mut self, files: &[PathBuf]) -> Result<bool, String> {
        self.code = self.get_code()?;
        self.get_report()?;
        let gh = self.state.join("github.json");
        let gh_tmp = self.state.join("github.json.tmp");
        let _ = fs::remove_file(&gh_tmp);
        let ghs = gh.to_string_lossy().to_string();
        let gh_tmps = gh_tmp.to_string_lossy().to_string();
        let gh_res = self
            .tool(&["github", "--out", &gh_tmps], "GitHub 읽기")
            .and_then(|_| {
                if !is_valid_json_obj_file(&gh_tmp) {
                    Err("GitHub 읽기: 출력 JSON이 올바르지 않음".to_string())
                } else {
                    fs::rename(&gh_tmp, &gh).map_err(|e| format!("GitHub 읽기: {e}"))
                }
            });
        if let Err(e) = gh_res {
            let _ = fs::remove_file(&gh_tmp);
            self.errors.push(e.clone());
            if files.is_empty() {
                return Ok(false);
            }
            eprintln!("경고: {e}");
            if !has_valid_github_cache(&gh) {
                let fallback = format!(
                    "{{\"at\":{},\"error\":\"읽지 못함\"}}",
                    klaw_ops::json_escape(&kst_iso8601(now_unix_secs()))
                );
                let _ = write_atomic(&gh, &fallback);
            }
        }

        let tmp = self.state.join("items");
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
        let mut valid_files: Vec<PathBuf> = Vec::new();
        let mut tmp_args: Vec<String> = Vec::new();
        for f in files {
            let content = fs::read_to_string(f).ok();
            let parsed = content.as_deref().and_then(parse_json);
            let Some(mut item) = parsed.filter(|v| v.as_obj().is_some()) else {
                let _ = fs::rename(f, f.with_extension("bad"));
                self.errors.push(format!("빌드 기록을 읽지 못함: {}", f.display()));
                continue;
            };
            self.peak_bytes(&mut item);
            let out_p = tmp.join(f.file_name().unwrap_or_default());
            let _ = fs::write(&out_p, item.to_json());
            tmp_args.push(out_p.to_string_lossy().to_string());
            valid_files.push(f.clone());
        }

        let ws = self.work.to_string_lossy().to_string();
        if !tmp_args.is_empty() {
            let mut apply_args: Vec<&str> = vec!["apply", &ws];
            for a in &tmp_args {
                apply_args.push(a);
            }
            self.tool(&apply_args, "빌드 기록 넣기")?;
        }
        let (y, mo, d, _, _, _) = kst_date_hms(now_unix_secs());
        let date_str = format!("{y:04}-{mo:02}-{d:02}");
        self.tool(&["render", &ws, "--date", &date_str, "--github", &ghs], "보고서 만들기")?;
        self.tool(&["guard", &ws], "민감 정보 검사")?;

        if self.cfg.get("REPORT_REPO").map(|s| !s.is_empty()).unwrap_or(false) {
            self.git(&["add", "-A"], "git")?;
            if !self.git(&["status", "--porcelain"], "git")?.trim().is_empty() {
                let name = self
                    .cfg
                    .get("GIT_NAME")
                    .filter(|s| !s.is_empty())
                    .map(String::as_str)
                    .unwrap_or("klaw-lean4 report");
                let email = self
                    .cfg
                    .get("GIT_EMAIL")
                    .filter(|s| !s.is_empty())
                    .map(String::as_str)
                    .unwrap_or("klaw-lean4-report@users.noreply.github.com");
                let msg = format!(
                    "보고서 {date_str}{}",
                    if valid_files.is_empty() { "" } else { " (새 빌드)" }
                );
                let un = format!("user.name={name}");
                let ue = format!("user.email={email}");
                self.git(&["-c", &un, "-c", &ue, "commit", "-q", "-m", &msg], "git")?;
            }
            let branch = self
                .cfg
                .get("REPORT_BRANCH")
                .filter(|s| !s.is_empty())
                .map(String::as_str)
                .unwrap_or("main");
            let refspec = format!("HEAD:refs/heads/{branch}");
            self.git(&["push", "-q", "origin", &refspec], "보고서 레포에 올리기")?;
        }

        let done = self.state.join("done");
        let _ = fs::create_dir_all(&done);
        for f in &valid_files {
            if let Some(name) = f.file_name() {
                let _ = fs::copy(f, done.join(name));
            }
            let _ = fs::remove_file(f);
        }
        if let Some(vault) = self.cfg.get("VAULT").filter(|s| !s.is_empty()) {
            let src = self.work.join("reports");
            let dst = PathBuf::from(vault).join("Reports");
            if src.is_dir() {
                if let Err(e) = Self::copy_tree(&src, &dst) {
                    self.errors.push(format!("vault 복사: {e}"));
                }
            }
        }
        Ok(true)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum IrReportMode {
    Run { tick: bool },
    Help,
}

const IR_REPORT_USAGE: &str = "사용법: klaw-ir-report [--tick] [--help]";

fn parse_args(args: &[String]) -> Result<IrReportMode, String> {
    // 도움말은 다른 인자와 같이 와도 도움말로 처리한다(#666 리뷰).
    if args.iter().any(|a| a == "-h" || a == "--help") {
        return Ok(IrReportMode::Help);
    }
    match args {
        [] => Ok(IrReportMode::Run { tick: false }),
        [a] => match a.as_str() {
            "--tick" => Ok(IrReportMode::Run { tick: true }),
            "-h" | "--help" => Ok(IrReportMode::Help),
            _ => Err(format!("klaw-ir-report: 알 수 없는 인자: {a}\n{IR_REPORT_USAGE}")),
        },
        _ => Err(format!(
            "klaw-ir-report: 지원하지 않는 인자 조합: {}\n{IR_REPORT_USAGE}",
            args.join(" ")
        )),
    }
}

fn has_valid_github_cache(path: &Path) -> bool {
    fs::read_to_string(path)
        .ok()
        .and_then(|s| parse_json(&s))
        .and_then(|v| v.as_obj().cloned())
        .map(|o| !o.contains_key("error"))
        .unwrap_or(false)
}

fn is_valid_json_obj_file(path: &Path) -> bool {
    fs::read_to_string(path)
        .ok()
        .and_then(|s| parse_json(&s))
        .and_then(|v| v.as_obj().cloned())
        .is_some()
}

fn main() {
    let cli_args: Vec<String> = env::args().skip(1).collect();
    let tick = match parse_args(&cli_args) {
        Ok(IrReportMode::Help) => {
            println!("{IR_REPORT_USAGE}");
            return;
        }
        Ok(IrReportMode::Run { tick }) => tick,
        Err(msg) => {
            eprintln!("{msg}");
            process::exit(2);
        }
    };
    let conf_path = env::var("KLAW_IR_CONF")
        .ok()
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home_dir().join(".config/klaw/ir-report.env"));
    let state_dir_raw = env::var("KLAW_IR_STATE")
        .ok()
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home_dir().join(".local/state/klaw/ir-report"));
    let state_dir = if state_dir_raw.is_relative() {
        match env::current_dir() {
            Ok(d) => d.join(&state_dir_raw),
            Err(_) => state_dir_raw,
        }
    } else {
        state_dir_raw
    };

    let cfg = read_env_file(&conf_path);
    if cfg.is_empty() {
        eprintln!("설정이 없음: ir-report.env");
        process::exit(2);
    }
    let _ = fs::create_dir_all(&state_dir);
    let Ok(lock_file) = OpenOptions::new()
        .create(true)
        .append(true)
        .open(state_dir.join("lock"))
    else {
        eprintln!("잠금 파일 열기 실패");
        process::exit(1);
    };
    if !try_flock_exclusive(&lock_file) {
        println!("다른 보고서 생성이 돌고 있음");
        process::exit(0);
    }

    let status_path = state_dir.join("status.json");
    let mut st: BTreeMap<String, JVal> = fs::read_to_string(&status_path)
        .ok()
        .and_then(|s| parse_json(&s))
        .and_then(|v| v.as_obj().cloned())
        .unwrap_or_default();

    let (y, mo, d, h, _, _) = kst_date_hms(now_unix_secs());
    let today = format!("{y:04}-{mo:02}-{d:02}");
    let daily_hour: u32 = cfg.get("DAILY_HOUR").and_then(|s| s.parse().ok()).unwrap_or(7);
    let mut pub_ = Publisher::new(cfg, state_dir.clone());
    let files = pub_.inbox_items();
    let daily = st.get("daily").and_then(JVal::as_str) != Some(today.as_str()) && h >= daily_hour;
    let prev_errs: Vec<String> = st
        .get("errors")
        .and_then(JVal::as_arr)
        .map(|a| a.iter().filter_map(JVal::as_str).map(String::from).collect())
        .unwrap_or_default();
    let now = now_unix();

    if tick {
        if !prev_errs.is_empty() && now - st.get("at").and_then(JVal::as_f64).unwrap_or(0.0) < RETRY_SECS {
            eprintln!("{}", prev_errs.join("\n"));
            process::exit(1);
        }
        if files.is_empty() && !daily && prev_errs.is_empty() {
            process::exit(0);
        }
    }

    let made = match pub_.publish(&files) {
        Ok(m) => m,
        Err(e) => {
            pub_.errors.push(e);
            false
        }
    };
    st.insert("at".to_string(), JVal::Num(now));
    st.insert(
        "errors".to_string(),
        JVal::Arr(pub_.errors.iter().cloned().map(JVal::Str).collect()),
    );
    if made {
        st.insert("daily".to_string(), JVal::Str(today.clone()));
        st.insert("made".to_string(), JVal::Str(kst_iso8601(now_unix_secs())));
    }
    let _ = write_atomic(&status_path, &JVal::Obj(st).to_json());
    for e in &pub_.errors {
        eprintln!("실패: {e}");
    }
    if made {
        println!("보고서 {today} 을 만듦");
    }
    process::exit(if pub_.errors.is_empty() { 0 } else { 1 });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_args() {
        assert_eq!(parse_args(&[]), Ok(IrReportMode::Run { tick: false }));
        assert_eq!(parse_args(&["--tick".into()]), Ok(IrReportMode::Run { tick: true }));
        assert_eq!(parse_args(&["--help".into()]), Ok(IrReportMode::Help));
        assert_eq!(parse_args(&["-h".into()]), Ok(IrReportMode::Help));
        assert!(parse_args(&["--tik".into()]).is_err());
        assert!(parse_args(&["--tick".into(), "--extra".into()]).is_err());
        assert_eq!(parse_args(&["--tick".into(), "--help".into()]), Ok(IrReportMode::Help));
    }
}

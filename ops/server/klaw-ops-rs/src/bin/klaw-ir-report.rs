//! IR 보고서를 만들어 보고서 레포와 vault Reports/ 에 올린다 (#287, #288).
//! Python `ops/server/bin/klaw-ir-report`의 Rust 포팅. `klaw-tools ir-report`를 호출한다.

use klaw_ops::{
    home_dir, kst_date_hms, kst_iso8601, now_unix, now_unix_secs, parse_json, read_env_file,
    run_limited, tail_chars, try_flock_exclusive, write_atomic, JVal,
};
use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs::{self, OpenOptions};
use std::path::{Path, PathBuf};
use std::process::{self, Command};
use std::time::Duration;

const RETRY_SECS: f64 = 3600.0;
/// 외부 명령(`git`·`klaw-tools`)의 기본 시간 상한(초). 이 상한이 없으면 멈춘 명령이 잠금을 쥔 채
/// 무기한 매달려 이후 실행이 모두 "다른 보고서 생성이 돌고 있음" 으로 끝난다(#735).
const DEFAULT_CMD_TIMEOUT_SECS: f64 = 900.0;

struct Publisher {
    cfg: BTreeMap<String, String>,
    state: PathBuf,
    work: PathBuf,
    code: PathBuf,
    errors: Vec<String>,
    cmd_timeout: Duration,
}

impl Publisher {
    fn new(cfg: BTreeMap<String, String>, state: PathBuf) -> Self {
        let work = state.join("report");
        let cmd_timeout = Duration::from_secs_f64(
            parse_cmd_timeout(cfg.get("CMD_TIMEOUT_SECS").map(String::as_str))
                .unwrap_or(DEFAULT_CMD_TIMEOUT_SECS),
        );
        Self {
            cfg,
            state,
            work,
            code: PathBuf::new(),
            errors: Vec::new(),
            cmd_timeout,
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
        let mut cmd = Command::new(prog);
        cmd.args(args).env("GIT_TERMINAL_PROMPT", "0");
        if let Some(dir) = cwd {
            cmd.current_dir(dir);
        }
        if let Some(key) = self.cfg.get("SSH_KEY").filter(|s| !s.is_empty()) {
            cmd.env(
                "GIT_SSH_COMMAND",
                format!("ssh -i '{key}' -o IdentitiesOnly=yes -o BatchMode=yes"),
            );
        }
        let out = run_limited(cmd, self.cmd_timeout, None).map_err(|e| format!("{what}: {e}"))?;
        if out.timed_out {
            return Err(format!(
                "{what}: {:.0}초 안에 끝나지 않아 중단했습니다",
                self.cmd_timeout.as_secs_f64()
            ));
        }
        let Some(status) = out.status else {
            return Err(format!("{what}: 종료 상태를 알 수 없습니다"));
        };
        if !status.success() {
            let msg = if out.stderr.trim().is_empty() {
                out.stdout.trim().to_string()
            } else {
                out.stderr.trim().to_string()
            };
            return Err(format!("{what}: {}", tail_chars(&msg, 400)));
        }
        Ok(out.stdout)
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

    /// 받은편지함의 `*.json`. 설정이 없으면 빈 목록이지만, 설정했는데 읽지 못하면 오류다(#735).
    fn inbox_items(&self) -> Result<Vec<PathBuf>, String> {
        let Some(inbox) = self.cfg.get("INBOX").filter(|s| !s.trim().is_empty()) else {
            return Ok(Vec::new());
        };
        let entries = fs::read_dir(inbox)
            .map_err(|e| format!("받은편지함을 읽지 못했습니다: {inbox}: {e}"))?;
        let mut out: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("json"))
            .collect();
        out.sort();
        Ok(out)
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
        // 커밋 해시 앞 12글자. 바이트로 자르면 12번째 바이트가 문자 경계가 아닐 때 패닉한다(#735).
        let prefix: String = commit.chars().take(12).collect();
        if prefix.chars().count() < 12 {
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
        for ln in text.lines().rev() {
            if let Some(h) = parse_json(ln) {
                if h.get("name").and_then(JVal::as_str).map(|n| n.contains(&prefix)).unwrap_or(false)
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

    /// `src` 를 `dst` 에 맞춘다. 심볼릭 링크는 따라가지 않고 건너뛰며(순환·밖 경로 복사 방지),
    /// `src` 에서 지워진 파일은 `dst` 에서도 지운다(#735: vault 에 남던 문제).
    fn sync_tree(src: &Path, dst: &Path, errors: &mut Vec<String>) -> std::io::Result<()> {
        if let Ok(dmeta) = fs::symlink_metadata(dst) {
            if dmeta.file_type().is_symlink() || !dmeta.is_dir() {
                fs::remove_file(dst)?;
            }
        }
        fs::create_dir_all(dst)?;
        let mut seen: BTreeSet<std::ffi::OsString> = BTreeSet::new();
        for entry in fs::read_dir(src)? {
            let entry = entry?;
            let p = entry.path();
            let target = dst.join(entry.file_name());
            let meta = fs::symlink_metadata(&p)?;
            if meta.file_type().is_symlink() {
                // `seen` 에 넣지 않는다: 원본이 링크로 바뀐 파일은 대상의 옛 파일까지
                // 거울 삭제돼야 한다(리뷰 지적).
                errors.push(format!(
                    "vault 복사: 심볼릭 링크는 따라가지 않고 건너뜁니다: {}",
                    p.display()
                ));
                continue;
            }
            seen.insert(entry.file_name());
            // 대상이 이미 있는데 유형이 다르면(파일↔디렉터리, 링크) 먼저 지운다.
            // 안 그러면 copy/create_dir_all 실패로 매 실행 같은 자리에서 막힌다(#743 재리뷰).
            if let Ok(tmeta) = fs::symlink_metadata(&target) {
                if tmeta.file_type().is_symlink() || tmeta.is_dir() != meta.is_dir() {
                    if tmeta.is_dir() && !tmeta.file_type().is_symlink() {
                        fs::remove_dir_all(&target)?;
                    } else {
                        fs::remove_file(&target)?;
                    }
                }
            }
            if meta.is_dir() {
                Self::sync_tree(&p, &target, errors)?;
            } else {
                fs::copy(&p, &target)?;
            }
        }
        for entry in fs::read_dir(dst)? {
            let entry = entry?;
            if seen.contains(&entry.file_name()) {
                continue;
            }
            let p = entry.path();
            let meta = fs::symlink_metadata(&p)?;
            if meta.is_dir() {
                fs::remove_dir_all(&p)?;
            } else {
                fs::remove_file(&p)?;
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
        let mut completed: Vec<PathBuf> = Vec::new();
        for f in files {
            // 디렉터리나 링크를 `.bad` 로 옮기면 옆의 진짜 기록을 덮거나 디렉터리를 옮기게 된다(#735).
            match fs::symlink_metadata(f) {
                Ok(m) if m.is_file() => {}
                Ok(_) => {
                    self.errors.push(format!(
                        "빌드 기록이 보통 파일이 아닙니다(디렉터리·링크): {}",
                        f.display()
                    ));
                    continue;
                }
                Err(e) => {
                    self.errors.push(format!("빌드 기록을 읽지 못함: {}: {e}", f.display()));
                    continue;
                }
            }
            let content = fs::read_to_string(f).ok();
            let parsed = content.as_deref().and_then(parse_json);
            let Some(mut item) = parsed.filter(|v| v.as_obj().is_some()) else {
                let bad = unique_bad_path(f);
                if let Err(e) = fs::rename(f, &bad) {
                    self.errors
                        .push(format!("읽지 못한 기록을 옮기지 못함: {}: {e}", f.display()));
                }
                self.errors.push(format!(
                    "빌드 기록을 읽지 못함: {} → {}",
                    f.display(),
                    bad.display()
                ));
                continue;
            };
            self.peak_bytes(&mut item);
            let out_p = tmp.join(f.file_name().unwrap_or_default());
            let _ = fs::write(&out_p, item.to_json());
            tmp_args.push(out_p.to_string_lossy().to_string());
            valid_files.push(f.clone());
            completed.push(PathBuf::from(f.file_name().unwrap_or_default()));
        }

        let ws = self.work.to_string_lossy().to_string();
        let reject_path = self.state.join("apply-rejected.json");
        let reject_s = reject_path.to_string_lossy().to_string();
        if !tmp_args.is_empty() {
            let _ = fs::remove_file(&reject_path);
            let mut apply_args: Vec<&str> = vec!["apply", &ws, "--reject-file", &reject_s];
            for a in &tmp_args {
                apply_args.push(a);
            }
            self.tool(&apply_args, "빌드 기록 넣기")?;
            // 형식 오류로 격리된 항목을 받아 원본 inbox 파일을 .bad 로 옮긴다 (#915).
            let rejected: BTreeMap<String, String> = fs::read_to_string(&reject_path)
                .ok()
                .and_then(|s| parse_json(&s))
                .and_then(|v| {
                    v.get("rejected").and_then(JVal::as_arr).map(|a| {
                        a.iter()
                            .filter_map(|x| {
                                let p = x.get("path").and_then(JVal::as_str)?;
                                let name = Path::new(p).file_name()?.to_string_lossy().into_owned();
                                let why = x.get("reason").and_then(JVal::as_str).unwrap_or("형식 오류").to_string();
                                Some((name, why))
                            })
                            .collect()
                    })
                })
                .unwrap_or_default();
            if !rejected.is_empty() {
                let mut keep_valid = Vec::new();
                let mut keep_completed = Vec::new();
                for (f, name) in valid_files.iter().zip(completed.iter()) {
                    let key = f.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    if let Some(why) = rejected.get(&key) {
                        let bad = unique_bad_path(f);
                        if let Err(e) = fs::rename(f, &bad) {
                            self.errors.push(format!(
                                "형식 오류 기록을 옮기지 못함: {}: {e}",
                                f.display()
                            ));
                        }
                        self.errors.push(format!(
                            "빌드 기록 형식 오류: {} → {} ({why})",
                            f.display(),
                            bad.display()
                        ));
                    } else {
                        keep_valid.push(f.clone());
                        keep_completed.push(name.clone());
                    }
                }
                valid_files = keep_valid;
                completed = keep_completed;
            }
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
        for (f, name) in valid_files.iter().zip(completed.iter()) {
            // 복사가 실패했는데 원본을 지우면 기록이 사라진다. 복사된 경우에만 지운다(#735).
            match fs::copy(f, done.join(name)) {
                Ok(_) => {
                    if let Err(e) = fs::remove_file(f) {
                        self.errors
                            .push(format!("완료 기록을 지우지 못함: {}: {e}", f.display()));
                    }
                }
                Err(e) => self.errors.push(format!(
                    "완료 기록 복사 실패(받은편지함에 남깁니다): {}: {e}",
                    f.display()
                )),
            }
        }
        if let Some(vault) = self.cfg.get("VAULT").filter(|s| !s.is_empty()) {
            let src = self.work.join("reports");
            let dst = PathBuf::from(vault).join("Reports");
            if src.is_dir() {
                if let Err(e) = Self::sync_tree(&src, &dst, &mut self.errors) {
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

/// 읽지 못한 기록을 옮길 이름. 기존 `.bad` 를 덮어쓰지 않고 비어 있는 이름을 고른다(#735).
fn unique_bad_path(f: &Path) -> PathBuf {
    let base = format!("{}.bad", f.display());
    let mut cand = PathBuf::from(&base);
    let mut n = 2;
    while cand.exists() {
        cand = PathBuf::from(format!("{base}.{n}"));
        n += 1;
    }
    cand
}

/// 하루 보고서를 만들 시각(0~23). 숫자가 아니거나 범위 밖이면 설정 오류다(#735).
pub fn parse_daily_hour(raw: Option<&str>) -> Result<u32, String> {
    let Some(raw) = raw.map(str::trim) else {
        return Ok(7);
    };
    if raw.is_empty() {
        return Ok(7);
    }
    match raw.parse::<u32>() {
        Ok(v) if v <= 23 => Ok(v),
        Ok(v) => Err(format!("DAILY_HOUR 는 0~23 이어야 합니다: {v}")),
        Err(_) => Err(format!("DAILY_HOUR 가 숫자가 아닙니다: {raw}")),
    }
}

/// 외부 명령 시간 상한(초). 0 이하·`NaN`·∞ 은 설정 오류다(#735).
pub fn parse_cmd_timeout(raw: Option<&str>) -> Result<f64, String> {
    let Some(raw) = raw.map(str::trim) else {
        return Ok(DEFAULT_CMD_TIMEOUT_SECS);
    };
    if raw.is_empty() {
        return Ok(DEFAULT_CMD_TIMEOUT_SECS);
    }
    match raw.parse::<f64>() {
        Ok(v) if v.is_finite() && v > 0.0 => Ok(v),
        _ => Err(format!("CMD_TIMEOUT_SECS 는 0보다 큰 유한한 수여야 합니다: {raw}")),
    }
}

/// 설정에 관계없는 키(예: `CHANNEL`)만 있으면 빈 보고서를 올리고 성공으로 기록하던 일을 막는다(#735).
pub fn validate_config(cfg: &BTreeMap<String, String>) -> Result<(), String> {
    let relevant = ["INBOX", "REPORT_REPO", "VAULT"]
        .iter()
        .any(|k| cfg.get(*k).map(|s| !s.trim().is_empty()).unwrap_or(false));
    if !relevant {
        return Err("INBOX·REPORT_REPO·VAULT 가 모두 비어 있어 보고서를 둘 곳이 없습니다".to_string());
    }
    parse_daily_hour(cfg.get("DAILY_HOUR").map(String::as_str))?;
    parse_cmd_timeout(cfg.get("CMD_TIMEOUT_SECS").map(String::as_str))?;
    Ok(())
}

/// argv 를 UTF-8 로 읽는다. 비UTF-8 인자는 패닉(101)이 아니라 사용법 오류(2)다 (#904).
fn args_utf8() -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    for a in env::args_os().skip(1) {
        match a.into_string() {
            Ok(s) => out.push(s),
            Err(os) => return Err(format!("klaw-ir-report: 인자가 UTF-8 이 아닙니다: {}", os.to_string_lossy())),
        }
    }
    Ok(out)
}

/// 표준 출력에 쓴다. 닫힌 파이프(EPIPE)로 패닉해 상태 저장·게시를 해치지 않는다(#904).
fn print_lines_safe(lines: &[String]) {
    use std::io::Write;
    let stdout = std::io::stdout();
    let mut w = stdout.lock();
    for l in lines {
        let _ = writeln!(w, "{l}");
    }
    let _ = w.flush();
}

fn main() {
    let cli_args = match args_utf8() {
        Ok(a) => a,
        Err(msg) => {
            eprintln!("{msg}");
            eprintln!("{IR_REPORT_USAGE}");
            process::exit(2);
        }
    };
    let tick = match parse_args(&cli_args) {
        Ok(IrReportMode::Help) => {
            print_lines_safe(&[IR_REPORT_USAGE.to_string()]);
            return;
        }
        Ok(IrReportMode::Run { tick }) => tick,
        Err(msg) => {
            eprintln!("{msg}");
            process::exit(2);
        }
    };
    // 빈 값·공백뿐인 값은 미설정으로 보고 기본 경로를 쓴다(#903).
    let conf_path = env::var("KLAW_IR_CONF")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home_dir().join(".config/klaw/ir-report.env"));
    let state_dir_raw = env::var("KLAW_IR_STATE")
        .ok()
        .filter(|s| !s.trim().is_empty())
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
    if let Err(msg) = validate_config(&cfg) {
        eprintln!("klaw-ir-report: 설정 오류: {msg} — 보고서를 만들지 않습니다");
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
        print_lines_safe(&["다른 보고서 생성이 돌고 있음".to_string()]);
        process::exit(0);
    }

    let status_path = state_dir.join("status.json");
    // 상태 파일이 있는데 읽지 못하거나 손상됐으면 빈 맵으로 초기화하지 않는다.
    // 그러면 `posted`·`daily` 표시가 사라져 같은 보고서를 중복 게시하고, 오류 재시도 간격도 잃는다(#904).
    let mut st: BTreeMap<String, JVal> = match fs::read_to_string(&status_path) {
        Ok(s) => match parse_json(&s).and_then(|v| v.as_obj().cloned()) {
            Some(obj) => obj,
            None => {
                eprintln!("klaw-ir-report: 상태 파일이 손상되었습니다(JSON 객체 아님): {}", status_path.display());
                process::exit(1);
            }
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
        Err(e) => {
            eprintln!("klaw-ir-report: 상태 파일을 읽지 못했습니다: {}: {e}", status_path.display());
            process::exit(1);
        }
    };

    let (y, mo, d, h, _, _) = kst_date_hms(now_unix_secs());
    let today = format!("{y:04}-{mo:02}-{d:02}");
    // 하루 시각은 검증을 거쳤다. 일간 시각 전의 빌드 보고서가 그날의 일간 보고서를 대신하지 않게
    // `posted`(무엇이든 올림)와 `daily`(일간 보고서 올림)를 나눠 적는다(#735).
    let daily_hour = parse_daily_hour(cfg.get("DAILY_HOUR").map(String::as_str)).unwrap_or(7);
    let mut pub_ = Publisher::new(cfg, state_dir.clone());
    let files = match pub_.inbox_items() {
        Ok(v) => v,
        Err(e) => {
            eprintln!("klaw-ir-report: {e}");
            pub_.errors.push(e);
            Vec::new()
        }
    };
    let is_daily = st.get("daily").and_then(JVal::as_str) != Some(today.as_str()) && h >= daily_hour;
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
        if files.is_empty() && !is_daily && prev_errs.is_empty() {
            if pub_.errors.is_empty() {
                process::exit(0);
            }
            // 오류만 있는 틱(INBOX 읽기 실패 등)은 보고서를 만들지 않되, 침묵 성공으로
            // 끝내지 않고 status.json 에 오류를 남긴 뒤 1로 끝낸다(리뷰 차단 지적).
            st.insert("at".to_string(), JVal::Num(now));
            st.insert(
                "errors".to_string(),
                JVal::Arr(pub_.errors.iter().cloned().map(JVal::Str).collect()),
            );
            if let Err(e) = write_atomic(&status_path, &JVal::Obj(st).to_json()) {
                eprintln!("klaw-ir-report: 상태 파일을 쓰지 못했습니다: {e}");
            }
            for e in &pub_.errors {
                eprintln!("실패: {e}");
            }
            process::exit(1);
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
        st.insert("posted".to_string(), JVal::Str(today.clone()));
        if is_daily {
            st.insert("daily".to_string(), JVal::Str(today.clone()));
        }
        st.insert("made".to_string(), JVal::Str(kst_iso8601(now_unix_secs())));
    }
    let mut state_write_failed = false;
    if let Err(e) = write_atomic(&status_path, &JVal::Obj(st).to_json()) {
        // 상태 저장 실패를 종료 코드 0 으로 숨기면 posted/daily 표시가 남지 않아
        // 다음 틱에 같은 보고서를 중복 게시한다(#904).
        eprintln!("klaw-ir-report: 상태 파일을 쓰지 못했습니다: {e}");
        state_write_failed = true;
    }
    for e in &pub_.errors {
        eprintln!("실패: {e}");
    }
    let mut out_lines: Vec<String> = Vec::new();
    if made {
        out_lines.push(format!("보고서 {today} 을 만듦"));
    }
    print_lines_safe(&out_lines);
    process::exit(if pub_.errors.is_empty() && !state_write_failed { 0 } else { 1 });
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

    fn test_state_dir(tag: &str) -> PathBuf {
        let p = env::temp_dir().join(format!("klaw_ir_735_{tag}_{}", process::id()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn test_issue_735_peak_bytes_survives_multibyte_commit_boundary() {
        // 12번째 바이트가 문자 경계가 아니면 `&commit[..12]` 는 패닉한다.
        let state = test_state_dir("peak");
        let hist = state.join("queue.hist");
        fs::write(
            &hist,
            "{\"name\":\"build abcdefghijk가나다\",\"rc\":0,\"anon\":1234}\n",
        )
        .unwrap();
        let mut cfg = BTreeMap::new();
        cfg.insert("QUEUE_HIST".to_string(), hist.display().to_string());
        let p = Publisher::new(cfg, state.clone());
        let mut item =
            parse_json("{\"row\":{\"commit\":\"abcdefghijk가나다\",\"build\":{}}}").expect("item json");
        p.peak_bytes(&mut item);
        let peak = item
            .get("row")
            .and_then(|r| r.get("build"))
            .and_then(|b| b.get("peak_bytes"))
            .and_then(JVal::as_f64);
        assert_eq!(peak, Some(1234.0), "문자 경계가 아닌 커밋 값도 읽어야 한다");
        let _ = fs::remove_dir_all(&state);
    }

    #[test]
    fn test_issue_735_config_validation() {
        let mut cfg = BTreeMap::new();
        cfg.insert("CHANNEL".to_string(), "123".to_string());
        assert!(validate_config(&cfg).is_err(), "관계없는 키만 있으면 설정 오류다");

        let mut ok = BTreeMap::new();
        ok.insert("INBOX".to_string(), "/tmp/inbox".to_string());
        assert_eq!(validate_config(&ok), Ok(()));

        for bad in ["24", "99", "abc", "-1"] {
            let mut c = ok.clone();
            c.insert("DAILY_HOUR".to_string(), bad.to_string());
            assert!(validate_config(&c).is_err(), "DAILY_HOUR={bad} 는 거부해야 한다");
        }
        for good in ["0", "7", "23", ""] {
            let mut c = ok.clone();
            c.insert("DAILY_HOUR".to_string(), good.to_string());
            assert_eq!(validate_config(&c), Ok(()), "DAILY_HOUR={good}");
        }
        assert_eq!(parse_daily_hour(None), Ok(7));
        for bad in ["0", "-5", "NaN", "inf"] {
            assert!(parse_cmd_timeout(Some(bad)).is_err(), "CMD_TIMEOUT_SECS={bad}");
        }
        assert_eq!(parse_cmd_timeout(Some("30")), Ok(30.0));
    }

    #[test]
    fn test_issue_735_bad_names_do_not_clobber_existing_bad_file() {
        let state = test_state_dir("bad");
        let f = state.join("build1.json");
        fs::write(&f, "{not json").unwrap();
        let first = unique_bad_path(&f);
        assert_eq!(first, PathBuf::from(format!("{}.bad", f.display())));
        fs::write(&first, "이전 기록").unwrap();
        let second = unique_bad_path(&f);
        assert_ne!(second, first, "이미 있는 .bad 를 덮어쓰면 안 된다");
        assert_eq!(fs::read_to_string(&first).unwrap(), "이전 기록");
        let _ = fs::remove_dir_all(&state);
    }

    #[test]
    fn test_issue_735_vault_sync_skips_symlinks_and_removes_stale_files() {
        let state = test_state_dir("vault");
        let src = state.join("reports");
        let dst = state.join("vault/Reports");
        let outside = state.join("outside");
        fs::create_dir_all(&src).unwrap();
        fs::create_dir_all(&outside).unwrap();
        fs::create_dir_all(&dst).unwrap();
        fs::write(src.join("today.md"), "today\n").unwrap();
        fs::write(outside.join("secret.txt"), "secret\n").unwrap();
        std::os::unix::fs::symlink(&outside, src.join("link-dir")).unwrap();
        std::os::unix::fs::symlink(outside.join("secret.txt"), src.join("link-file")).unwrap();
        fs::write(dst.join("removed.md"), "old\n").unwrap();
        fs::write(dst.join("link-file"), "stale\n").unwrap();

        let mut errors = Vec::new();
        Publisher::sync_tree(&src, &dst, &mut errors).expect("sync");
        assert_eq!(fs::read_to_string(dst.join("today.md")).unwrap(), "today\n");
        assert!(
            !dst.join("link-dir").exists() && !dst.join("link-file").exists(),
            "심볼릭 링크는 따라가지 않고 건너뛴다"
        );
        assert!(
            !dst.join("removed.md").exists(),
            "보고서에서 지워진 파일은 vault 에도 남기지 않는다"
        );
        assert!(
            !dst.join("link-file").exists(),
            "원본이 심볼릭 링크로 바뀐 파일은 대상의 옛 파일까지 거울 삭제돼야 한다"
        );
        assert!(
            errors.iter().any(|e| e.contains("심볼릭 링크")),
            "건너뛴 이유를 남긴다: {errors:?}"
        );
        // 유형이 바뀐 항목(파일→디렉터리, 디렉터리→파일)도 막히지 않고 맞춰진다(#743 재리뷰).
        fs::remove_file(src.join("today.md")).unwrap();
        fs::create_dir_all(src.join("today.md")).unwrap();
        fs::write(src.join("today.md/inner.md"), "inner\n").unwrap();
        fs::create_dir_all(dst.join("plain.md")).unwrap();
        fs::write(dst.join("plain.md/stale.md"), "stale\n").unwrap();
        fs::write(src.join("plain.md"), "plain\n").unwrap();
        let mut errors2 = Vec::new();
        Publisher::sync_tree(&src, &dst, &mut errors2).expect("유형 불일치 동기화");
        assert_eq!(
            fs::read_to_string(dst.join("today.md/inner.md")).unwrap(),
            "inner\n"
        );
        assert_eq!(fs::read_to_string(dst.join("plain.md")).unwrap(), "plain\n");
        let _ = fs::remove_dir_all(&state);
    }
}

//! 저장소 소스 변경을 감시하고 전체 빌드를 다시 실행 (`scripts/auto_build.py` Rust 포팅, #366).
//!
//! 사용:
//!   klaw-tools auto-build [--once] [--interval 1.0] [--debounce 1.5] [--root DIR] [-- <cmd...>]
//!
//! 스냅샷은 파일마다 종류·크기·내용 해시를 담는다(#737). mtime 만 보면 길이가 같고 mtime 을
//! 되돌린 편집을 놓치므로 내용 해시를 함께 비교한다. 심볼릭 링크는 링크 대상, 비UTF-8 이름은
//! 퍼센트 인코딩으로 기록해 서로 다른 이름이 같은 키로 겹치지 않게 한다. 읽을 수 없는
//! 디렉터리는 빈 디렉터리와 구분되는 항목으로 남긴다.
//!
//! 제외 디렉터리(#737): `.git`·`.lake`·`node_modules` 처럼 소스가 아닌 디렉터리는 어느 깊이에서나
//! 제외하지만, `build`·`dist` 는 최상위에서만, `target` 은 최상위이거나 카고 출력 표식
//! (`.rustc_info.json`, `CACHEDIR.TAG`)이 있을 때만 제외한다. 그래서 소스 트리 안의 `src/build`
//! 같은 폴더 변경은 감시되고, 제외한 디렉터리는 감시 시작 때 한 번 알린다.

use std::collections::{BTreeMap, HashSet};
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus};
use std::thread;
use std::time::{Duration, Instant, UNIX_EPOCH};

const EXCLUDED_ANYWHERE: &[&str] = &[
    ".git",
    ".lake",
    ".venv",
    "__pycache__",
    ".pytest_cache",
    "node_modules",
];
const EXCLUDED_AT_ROOT: &[&str] = &["build", "dist", "target"];
const BUILD_OUTPUT_MARKERS: &[&str] = &[".rustc_info.json", "CACHEDIR.TAG"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    File,
    Dir,
    Symlink,
    /// 읽을 수 없는 일반 파일(권한 등).
    UnreadableFile,
    /// 읽을 수 없는 디렉터리. 빈 디렉터리와 구분한다.
    UnreadableDir,
    /// FIFO·소켓·장치 파일 등.
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub kind: Kind,
    /// 내용 해시(FNV-1a 64). 파일 본문, 심볼릭 링크 대상, 그 밖에는 0.
    /// 길이가 같고 mtime 이 되돌아간 편집도 이 값으로 드러난다.
    pub hash: u64,
    pub len: u64,
    /// 파일 종류별 변경 판단에는 쓰지 않는다(디렉터리·링크는 해시만, 파일은 해시·길이).
    pub mtime: u128,
    /// 파일 권한(유닉스). 실행 비트만 바뀐 변경도 드러나게 한다 (#870).
    pub mode: u32,
}

#[allow(dead_code)]
impl Entry {
    fn file(hash: u64, len: u64, mtime: u128) -> Self {
        Entry {
            kind: Kind::File,
            hash,
            len,
            mtime,
            mode: 0,
        }
    }
    fn dir() -> Self {
        Entry {
            kind: Kind::Dir,
            hash: 0,
            len: 0,
            mtime: 0,
            mode: 0,
        }
    }
    fn symlink(hash: u64, len: u64) -> Self {
        Entry {
            kind: Kind::Symlink,
            hash,
            len,
            mtime: 0,
            mode: 0,
        }
    }
    fn special(kind: Kind) -> Self {
        Entry {
            kind,
            hash: 0,
            len: 0,
            mtime: 0,
            mode: 0,
        }
    }
    /// 내용이 같은지만 본다(mtime 은 무시).
    fn same_content(&self, other: &Entry) -> bool {
        // 실행 비트(mode)만 바뀐 변경도 흡수하지 않는다 (#990 리뷰).
        self.kind == other.kind
            && self.hash == other.hash
            && self.len == other.len
            && self.mode == other.mode
    }
}

pub type Snapshot = BTreeMap<String, Entry>;

/// FNV-1a 64비트. 스냅샷마다 전체 트리를 훑으므로 암호 해시보다 싼 값을 쓴다.
fn content_hash(mut h: u64, bytes: &[u8]) -> u64 {
    const PRIME: u64 = 0x0000_0100_0000_01b3;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(PRIME);
    }
    h
}

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;

fn file_content_hash(path: &Path) -> Option<u64> {
    use std::io::Read;
    let mut f = fs::File::open(path).ok()?;
    let mut h = FNV_OFFSET;
    let mut buf = [0u8; 65536];
    loop {
        let n = f.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        h = content_hash(h, &buf[..n]);
    }
    Some(h)
}

fn hash_bytes(b: &[u8]) -> u64 {
    content_hash(FNV_OFFSET, b)
}

/// 파일 이름 한 조각을 키로 쓸 수 있게 인코딩한다. UTF-8 이름은 `%` 만 `%25` 로 바꿔 그대로 두고,
/// 비UTF-8 이름은 안전한 바이트만 남기고 퍼센트 인코딩한다. 두 경우가 겹치지 않으므로 서로 다른
/// 이름이 같은 키가 되지 않는다.
fn encode_component(name: &OsStr) -> String {
    if let Some(s) = name.to_str() {
        return s.replace('%', "%25");
    }
    let mut out = String::new();
    for &b in name.as_encoded_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// 루트 기준 상대 경로를 `/` 로 이은 키. 유닉스에서 이름 속 `\` 는 그대로 둔다(경로 구분자 오인 방지).
#[allow(dead_code)]
fn rel_key(root: &Path, path: &Path) -> String {
    let rel = path.strip_prefix(root).unwrap_or(path);
    let mut parts: Vec<String> = Vec::new();
    for c in rel.components() {
        match c {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => parts.push("..".to_string()),
            other => parts.push(encode_component(other.as_os_str())),
        }
    }
    parts.join("/")
}

fn is_excluded_dir(name: &str, at_root: bool, path: &Path) -> bool {
    if EXCLUDED_ANYWHERE.contains(&name) {
        return true;
    }
    if EXCLUDED_AT_ROOT.contains(&name) {
        if at_root {
            return true;
        }
        if name == "target" {
            return BUILD_OUTPUT_MARKERS.iter().any(|m| path.join(m).exists());
        }
    }
    false
}

/// 파일 권한 비트(유닉스). 그 밖의 플랫폼은 0.
fn mode_of(meta: &fs::Metadata) -> u32 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o7777
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        0
    }
}

/// 심볼릭 링크가 디렉터리를 가리킬 때 그 안 파일들의 변화를 해시로 접는다 (#870).
/// 이름·길이·mtime만이 아니라 파일 내용·권한·링크 대상까지 해시하고, 깊이 초과와
/// 중첩 링크도 침묵 절단하지 않고 표식으로 남긴다 (#990 리뷰).
fn linked_tree_hash(path: &Path) -> u64 {
    let mut h = FNV_OFFSET;
    let mut seen: std::collections::HashSet<PathBuf> = std::collections::HashSet::new();
    let mut stack: Vec<(PathBuf, usize)> = vec![(path.to_path_buf(), 0)];
    while let Some((d, depth)) = stack.pop() {
        if depth > 8 {
            h = content_hash(h, b"!depth-exceeded:");
            h = content_hash(h, d.as_os_str().as_encoded_bytes());
            continue;
        }
        let canon = fs::canonicalize(&d).unwrap_or_else(|_| d.clone());
        if !seen.insert(canon) {
            h = content_hash(h, b"!cycle:");
            h = content_hash(h, d.as_os_str().as_encoded_bytes());
            continue;
        }
        let Ok(rd) = fs::read_dir(&d) else {
            h = content_hash(h, b"!unreadable");
            continue;
        };
        let mut names: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
        names.sort();
        for p in names {
            let Some(n) = p.file_name() else { continue };
            h = content_hash(h, n.as_encoded_bytes());
            let Ok(md) = fs::symlink_metadata(&p) else {
                h = content_hash(h, b"!no-metadata");
                continue;
            };
                h = content_hash(h, &md.len().to_le_bytes());
            h = content_hash(h, &mode_of(&md).to_le_bytes());
            let ft = md.file_type();
            if ft.is_symlink() {
                h = content_hash(h, b"!symlink:");
                match fs::read_link(&p) {
                    Ok(t) => h = content_hash(h, t.as_os_str().as_encoded_bytes()),
                    Err(_) => h = content_hash(h, b"!unreadable-link"),
                    }
                if fs::metadata(&p).map(|m| m.is_dir()).unwrap_or(false) {
                    stack.push((p, depth + 1));
                } else if let Some(fh) = file_content_hash(&p) {
                    h = content_hash(h, &fh.to_le_bytes());
                }
            } else if ft.is_dir() {
                h = content_hash(h, b"!dir");
                    stack.push((p, depth + 1));
            } else if ft.is_file() {
                match file_content_hash(&p) {
                    Some(fh) => h = content_hash(h, &fh.to_le_bytes()),
                    None => h = content_hash(h, b"!unreadable-file"),
                }
            } else {
                h = content_hash(h, b"!other");
            }
        }
    }
    h
}

/// 스냅샷을 만들면서 제외한 디렉터리와 읽지 못한 항목을 `notes` 에 모은다.
/// 깊은 디렉터리에서 재귀 스택이 넘치지 않게 반복 스택으로 훑는다 (#870).
fn take_snapshot_report(
    root: &Path,
    ignore: &HashSet<String>,
    notes: &mut Vec<String>,
) -> Snapshot {
    let mut out = Snapshot::new();
    let mut stack: Vec<(PathBuf, usize, String)> = vec![(root.to_path_buf(), 0, String::new())];
    while let Some((cur, depth, key_prefix)) = stack.pop() {
        let rd = match fs::read_dir(&cur) {
            Ok(rd) => rd,
            Err(e) => {
                if depth > 0 {
                    let k = format!("{key_prefix}/");
                    out.insert(k.clone(), Entry::special(Kind::UnreadableDir));
                    notes.push(format!("읽을 수 없는 디렉터리: {k} ({e})"));
                } else {
                    notes.push(format!("읽을 수 없는 감시 루트({e})"));
                }
                continue;
            }
        };
        let mut ents: Vec<PathBuf> = Vec::new();
        for e in rd {
            match e {
                Ok(e) => ents.push(e.path()),
                Err(e) => notes.push(format!("디렉터리 항목을 읽지 못함: {key_prefix} ({e})")),
            }
        }
        ents.sort();
        let mut children: Vec<(PathBuf, usize, String)> = Vec::new();
        for p in ents {
            let name_os = match p.file_name() {
                Some(n) => n.to_os_string(),
                None => continue,
            };
            let name = name_os.to_string_lossy().into_owned();
            let key = if key_prefix.is_empty() {
                encode_component(&name_os)
            } else {
                format!("{key_prefix}/{}", encode_component(&name_os))
            };
            let meta = match fs::symlink_metadata(&p) {
                Ok(m) => m,
                Err(e) => {
                    notes.push(format!("메타데이터를 읽지 못함: {key} ({e})"));
                    continue;
                }
            };
            let ft = meta.file_type();
            let mtime = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            if ft.is_symlink() {
                // 링크 대상 문자열과, 디렉터리를 가리키면 그 안 트리의 변화까지 기록한다.
                match fs::read_link(&p) {
                    Ok(t) => {
                        let raw = t.as_os_str().as_encoded_bytes();
                        let mut h = hash_bytes(raw);
                        if fs::metadata(&p).map(|m| m.is_dir()).unwrap_or(false) {
                            h = content_hash(h, &linked_tree_hash(&p).to_le_bytes());
                        }
                        out.insert(key, Entry::symlink(h, raw.len() as u64));
                    }
                    Err(e) => {
                        notes.push(format!("링크 대상을 읽지 못함: {key} ({e})"));
                        out.insert(key, Entry::special(Kind::Other));
                    }
                }
                continue;
            }
            if ft.is_dir() {
                if is_excluded_dir(&name, depth == 0, &p) {
                    notes.push(format!("제외한 디렉터리: {key}/"));
                    continue;
                }
                out.insert(
                    format!("{key}/"),
                    Entry {
                        mode: mode_of(&meta),
                        ..Entry::dir()
                    },
                );
                children.push((p, depth + 1, key));
                continue;
            }
            if ft.is_file() {
                if name.ends_with(".pyc") || name.ends_with(".pyo") {
                    continue;
                }
                if ignore.contains(&key) {
                    continue;
                }
                match file_content_hash(&p) {
                    Some(h) => {
                        out.insert(
                            key,
                            Entry {
                                kind: Kind::File,
                                hash: h,
                                len: meta.len(),
                                mtime,
                                mode: mode_of(&meta),
                            },
                        );
                    }
                    None => {
                        notes.push(format!("읽을 수 없는 파일: {key}"));
                        // 읽을 수 없는 동안에도 크기·수정 시각·권한 변화는 드러나게 한다 (#870).
                        out.insert(
                            key,
                            Entry {
                                kind: Kind::UnreadableFile,
                                hash: 0,
                                len: meta.len(),
                                mtime,
                                mode: mode_of(&meta),
                            },
                        );
                    }
                }
                continue;
            }
            out.insert(key, Entry::special(Kind::Other));
        }
        for c in children.into_iter().rev() {
            stack.push(c);
        }
    }
    out
}

#[allow(dead_code)]
pub fn take_snapshot(root: &Path, ignore: &HashSet<String>) -> Snapshot {
    let mut notes = Vec::new();
    take_snapshot_report(root, ignore, &mut notes)
}

/// 빌드 전 안정 스냅샷(`stable`)과 빌드 완료 직후 스냅샷(`post`)을 비교해 다음 감시 기준 스냅샷을 계산한다.
/// - 빌드 도중 mtime 이 바뀌었더라도 파일 내용이 빌드 전과 동일하면 빌드 명령의 무변경 재기록으로 보고 새 mtime 을 흡수한다(무한 재빌드 방지).
/// - 빌드 도중 실제 내용이 바뀌었거나 추가·삭제된 파일 중 직전 빌드에서도 반복 변경된 자체 수정 산출물(`prev_during_files`)만 개별적으로 `post` 상태로 흡수하고,
///   이번 빌드에서 처음 편집된 별도 파일은 기준선에 삼키지 않고 남겨 재빌드를 보장한다 (#665).
/// - `prev_during_files` 는 **이번 빌드에서 바뀐 파일로 대체한다**. 바뀌지 않은 파일의 옛 기록을
///   남기면 그 파일의 다음 편집이 연속 변경으로 오판돼 흡수된다(#737).
fn next_baseline_after_build(
    stable: &Snapshot,
    post: Snapshot,
    prev_during_files: &mut HashSet<String>,
) -> Snapshot {
    if post == *stable {
        prev_during_files.clear();
        return post;
    }
    let mut next = stable.clone();
    let mut changed_files = HashSet::new();

    for (rel, post_entry) in &post {
        match stable.get(rel) {
            Some(pre) if pre == post_entry => {}
            Some(pre) if pre.same_content(post_entry) => {
                // 내용은 그대로인 재기록(mtime·길이 동일)은 새 mtime 을 흡수한다.
                next.insert(rel.clone(), post_entry.clone());
            }
            _ => {
                changed_files.insert(rel.clone());
            }
        }
    }
    for rel in stable.keys() {
        if !post.contains_key(rel) {
            changed_files.insert(rel.clone());
        }
    }

    if changed_files.is_empty() {
        prev_during_files.clear();
        return next;
    }

    let mut fresh_changes = false;
    for rel in &changed_files {
        if prev_during_files.contains(rel) {
            // 직전 빌드에서도 수정된 파일은 빌드 산출물 루프로 간주해 해당 파일만 흡수한다.
            if let Some(post_entry) = post.get(rel) {
                next.insert(rel.clone(), post_entry.clone());
            } else {
                next.remove(rel);
            }
        } else {
            fresh_changes = true;
        }
    }

    if !fresh_changes {
        eprintln!(
            "== 경고: 빌드 실행 중 동일 감시 파일 변경이 연속 감지되어 자동 재빌드 루프를 멈추고 현재 스냅샷을 기준으로 삼습니다."
        );
        prev_during_files.clear();
        return next;
    }
    *prev_during_files = changed_files;
    next
}

fn status_code(st: &ExitStatus) -> (i32, String) {
    if let Some(c) = st.code() {
        return (c, String::new());
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(sig) = st.signal() {
            return (128 + sig, format!(", 신호 {sig} 로 종료"));
        }
    }
    (1, ", 신호로 종료".to_string())
}

fn run_command(cmd: &[String], cwd: &Path) -> i32 {
    println!("\n== 자동 빌드 시작: {}", cmd.join(" "));
    let started = Instant::now();
    let mut c = Command::new(&cmd[0]);
    c.args(&cmd[1..]).current_dir(cwd);
    if cmd == ["bash", "scripts/check.sh"] && std::env::var_os("CHECK_JOBS").is_none() {
        c.env("CHECK_JOBS", "4");
    }
    // 부모가 종료 신호를 받으면 자기 프로세스 그룹의 손자까지 끊는다 (#917).
    let _stop_handlers = crate::child_group::install_stop_handlers();
    let (code, detail) = match crate::child_group::run(&mut c) {
        Ok(st) => status_code(&st),
        Err(e) => {
            eprintln!("== 오류: 명령 실행 실패 ({}): {e}", cmd[0]);
            (127, String::new())
        }
    };
    let elapsed = started.elapsed().as_secs_f64();
    if code == 0 {
        println!("== 자동 빌드 성공 ({elapsed:.1}s)");
    } else {
        println!("== 자동 빌드 실패: exit {code}{detail} ({elapsed:.1}s)");
    }
    code
}

fn parse_duration(flag: &str, raw: &str) -> Result<Duration, String> {
    let v = raw
        .parse::<f64>()
        .map_err(|_| format!("auto-build: 잘못된 {flag} 값: {raw}"))?;
    if !v.is_finite() || v <= 0.0 {
        return Err(format!(
            "auto-build: {flag} 은 양의 유한 실수여야 합니다: {raw}"
        ));
    }
    // Duration 이 표현할 수 없는 값(1e30 등)은 감시 루프에서 패닉을 일으키므로 여기서 거부한다.
    let d = Duration::try_from_secs_f64(v)
        .map_err(|_| format!("auto-build: {flag} 값이 너무 큽니다: {raw}"))?;
    // 1e-12 초처럼 0 으로 절삭되는 값은 바쁜 루프를 만든다 (#870).
    if d < Duration::from_millis(1) {
        return Err(format!(
            "auto-build: {flag} 값이 너무 작습니다(1ms 이상): {raw}"
        ));
    }
    Ok(d)
}

pub fn run(args: &[String]) -> i32 {
    let mut once = false;
    let mut interval = Duration::from_secs_f64(1.0);
    let mut debounce = Duration::from_secs_f64(1.5);
    let mut root = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let mut cmd: Vec<String> = Vec::new();
    let mut seen: HashSet<&'static str> = HashSet::new();
    let mut i = 0;
    while i < args.len() {
        let flag = args[i].as_str();
        let canonical: Option<&'static str> = match flag {
            "--once" => Some("--once"),
            "--interval" => Some("--interval"),
            "--debounce" => Some("--debounce"),
            "--root" => Some("--root"),
            _ => None,
        };
        if let Some(c) = canonical {
            if !seen.insert(c) {
                eprintln!("auto-build: 옵션이 여러 번 지정되었습니다: {c}");
                return 2;
            }
        }
        match flag {
            "--once" => {
                once = true;
                i += 1;
            }
            "--interval" => {
                let Some(raw) = args.get(i + 1) else {
                    eprintln!("auto-build: --interval 값이 필요합니다");
                    return 2;
                };
                match parse_duration("--interval", raw) {
                    Ok(v) => interval = v,
                    Err(e) => {
                        eprintln!("{e}");
                        return 2;
                    }
                }
                i += 2;
            }
            "--debounce" => {
                let Some(raw) = args.get(i + 1) else {
                    eprintln!("auto-build: --debounce 값이 필요합니다");
                    return 2;
                };
                match parse_duration("--debounce", raw) {
                    Ok(v) => debounce = v,
                    Err(e) => {
                        eprintln!("{e}");
                        return 2;
                    }
                }
                i += 2;
            }
            "--root" => {
                let Some(raw) = args.get(i + 1) else {
                    eprintln!("auto-build: --root 값이 필요합니다");
                    return 2;
                };
                root = PathBuf::from(raw);
                i += 2;
            }
            "--" => {
                cmd = args[i + 1..].to_vec();
                if cmd.is_empty() {
                    eprintln!("auto-build: '--' 뒤에 실행할 명령이 없습니다");
                    return 2;
                }
                break;
            }
            "-h" | "--help" => {
                println!("usage: klaw-tools auto-build [--once] [--interval SEC] [--debounce SEC] [--root DIR] [-- CMD...]");
                // -h 뒤 여분 인자를 성공으로 삼키지 않는다 (#870).
                return if args.len() == 1 { 0 } else { 2 };
            }
            other => {
                eprintln!("auto-build: 알 수 없는 인자: {other}");
                return 2;
            }
        }
    }
    if !root.is_dir() {
        eprintln!("auto-build: --root 디렉터리가 없습니다: {}", root.display());
        return 2;
    }
    if cmd.is_empty() {
        cmd = vec!["bash".into(), "scripts/check.sh".into()];
    }
    if once {
        return run_command(&cmd, &root);
    }
    watch(&root, &cmd, interval, debounce, None, None);
    let sig = crate::child_group::stop_signal();
    if sig != 0 {
        return 128 + sig;
    }
    0
}

fn retry_delay(interval: Duration, debounce: Duration, failures: u32) -> Duration {
    let base = interval.max(debounce);
    let factor = 1u32 << failures.min(6);
    base.saturating_mul(factor).min(Duration::from_secs(60))
}

fn watch(
    root: &Path,
    cmd: &[String],
    interval: Duration,
    debounce: Duration,
    max_builds: Option<usize>,
    deadline: Option<Instant>,
) {
    let ignore = HashSet::new();
    let mut notes = Vec::new();
    let mut prev = take_snapshot_report(root, &ignore, &mut notes);
    let mut shown_once: HashSet<String> = notes.iter().cloned().collect();
    let mut builds = 0usize;
    let mut failures = 0u32;
    let mut prev_during_files: HashSet<String> = HashSet::new();
    println!(
        "== 감시 시작: {} (interval={:.3}s, debounce={:.3}s)",
        root.display(),
        interval.as_secs_f64(),
        debounce.as_secs_f64()
    );
    if !notes.is_empty() {
        let shown: Vec<&String> = notes.iter().take(8).collect();
        println!(
            "== 감시 참고: {}{}",
            shown
                .iter()
                .map(|s| s.as_str())
                .collect::<Vec<_>>()
                .join("; "),
            if notes.len() > shown.len() {
                format!(" 외 {}건", notes.len() - shown.len())
            } else {
                String::new()
            }
        );
    }
    let report_new = |notes: &[String], seen: &mut HashSet<String>| {
        // 감시 시작 뒤 새로 생긴 읽기 실패·제외 디렉터리 알림도 버리지 않고 보여 준다 (#870).
        for n in notes {
            if seen.insert(n.clone()) {
                println!("== 감시 참고: {n}");
            }
        }
    };
    loop {
        if deadline.is_some_and(|d| Instant::now() >= d) {
            return;
        }
        thread::sleep(interval);
        let mut step_notes = Vec::new();
        let cur = take_snapshot_report(root, &ignore, &mut step_notes);
        report_new(&step_notes, &mut shown_once);
        if cur == prev {
            prev_during_files.clear();
            continue;
        }
        let mut stable = cur;
        let mut settle_deadline = Instant::now() + debounce;
        loop {
            thread::sleep(interval);
            if deadline.is_some_and(|d| Instant::now() >= d) {
                return;
            }
            let mut notes2 = Vec::new();
            let cand = take_snapshot_report(root, &ignore, &mut notes2);
            report_new(&notes2, &mut shown_once);
            if cand == stable {
                if Instant::now() >= settle_deadline {
                    break;
                }
            } else {
                stable = cand;
                settle_deadline = Instant::now() + debounce;
            }
        }
        let code = run_command(cmd, root);
        if crate::child_group::stop_signal() != 0 {
            return;
        }
        builds += 1;
        if max_builds.is_some_and(|max| builds >= max) {
            return;
        }
        if code != 0 {
            // 빌드가 실패했으면 기준선을 갱신하지 않는다. 다음 변경까지 기다리지 않고
            // 백오프를 두고 같은 변경으로 다시 시도한다(#737).
            failures += 1;
            let delay = retry_delay(interval, debounce, failures);
            eprintln!(
                "== 경고: 빌드 실패(exit {code})로 기준선을 갱신하지 않고 {:.1}s 뒤 재시도합니다 ({failures}회 연속 실패)",
                delay.as_secs_f64()
            );
            let until = Instant::now() + delay;
            while Instant::now() < until {
                if deadline.is_some_and(|d| Instant::now() >= d) {
                    return;
                }
                thread::sleep(
                    interval
                        .min(until.saturating_duration_since(Instant::now()))
                        .max(Duration::from_millis(1)),
                );
            }
            continue;
        }
        failures = 0;
        let mut post_notes = Vec::new();
        let post = take_snapshot_report(root, &ignore, &mut post_notes);
        report_new(&post_notes, &mut shown_once);
        prev = next_baseline_after_build(&stable, post, &mut prev_during_files);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_detects_file_changes() {
        let dir = std::env::temp_dir().join(format!("klaw_autobuild_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("target")).unwrap();
        fs::write(dir.join("a.rs"), "fn main() {}").unwrap();
        fs::write(dir.join("target/ignored.bin"), "xxx").unwrap();
        let snap = take_snapshot(&dir, &HashSet::new());
        assert!(snap.contains_key("a.rs"));
        assert!(!snap.contains_key("target/ignored.bin"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn watch_rebuilds_when_source_changes_during_build() {
        let dir =
            std::env::temp_dir().join(format!("klaw_autobuild_during_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("src.txt"), "v1\n").unwrap();
        fs::write(
            dir.join("build.sh"),
            "#!/bin/sh\ncount=$(cat count.txt 2>/dev/null || echo 0)\ncount=$((count + 1))\necho $count > count.txt\nif [ $count -eq 1 ]; then echo changed-during-build >> src.txt; fi\n",
        )
        .unwrap();

        let trigger_dir = dir.clone();
        let trigger = thread::spawn(move || {
            thread::sleep(Duration::from_millis(250));
            fs::write(trigger_dir.join("src.txt"), "v1\ntrigger\n").unwrap();
        });
        watch(
            &dir,
            &["sh".into(), "build.sh".into()],
            Duration::from_millis(50),
            Duration::from_millis(50),
            Some(2),
            None,
        );
        trigger.join().unwrap();
        assert_eq!(
            fs::read_to_string(dir.join("count.txt")).unwrap().trim(),
            "2"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn baseline_absorbs_same_content_touch_and_caps_self_modifying_loop() {
        let dir = std::env::temp_dir().join(format!("klaw_autobuild_loop_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let src = dir.join("doc.md");
        fs::write(&src, "same-body\n").unwrap();
        let ignore = HashSet::new();
        let stable = take_snapshot(&dir, &ignore);

        // 1) 같은 내용을 다시 써서 mtime 만 달라진 경우에는 새 mtime 을 흡수해 재빌드를 유발하지 않는다.
        thread::sleep(Duration::from_millis(15));
        fs::write(&src, "same-body\n").unwrap();
        let post_same = take_snapshot(&dir, &ignore);
        let mut prev_during: HashSet<String> = HashSet::new();
        let next = next_baseline_after_build(&stable, post_same.clone(), &mut prev_during);
        assert_eq!(next, post_same);
        assert!(prev_during.is_empty());

        // 2) 실제 내용이 바뀐 첫 번째 빌드 중 변경은 재빌드(stable 유지)를 유발하지만,
        //    그 재빌드에서도 같은 파일만 또 바뀌면 무한 루프를 막기 위해 post 로 수렴한다.
        fs::write(&src, "modified-1\n").unwrap();
        let post_diff1 = take_snapshot(&dir, &ignore);
        let next1 = next_baseline_after_build(&stable, post_diff1.clone(), &mut prev_during);
        assert_eq!(next1, stable);
        assert!(prev_during.contains("doc.md"));

        fs::write(&src, "modified-2\n").unwrap();
        let post_diff2 = take_snapshot(&dir, &ignore);
        let next2 = next_baseline_after_build(&post_diff1, post_diff2.clone(), &mut prev_during);
        assert_eq!(next2, post_diff2);
        assert!(prev_during.is_empty());

        // 3) 2차 빌드 중 동일 산출물(doc.md)이 반복 변경될 때 무관한 별도 파일(b.rs)을 새로 편집하면
        //    doc.md 만 흡수하고 b.rs 는 기준선에 남기지 않아 재빌드가 유지돼야 한다 (#665).
        let other = dir.join("b.rs");
        fs::write(&other, "fn b() { /* v0 */ }\n").unwrap();
        let s1 = take_snapshot(&dir, &ignore);
        fs::write(&src, "gen-1\n").unwrap();
        let p1 = take_snapshot(&dir, &ignore);
        let b1 = next_baseline_after_build(&s1, p1.clone(), &mut prev_during);
        assert_eq!(b1, s1);

        fs::write(&src, "gen-2\n").unwrap();
        fs::write(&other, "fn b() { /* edited by user */ }\n").unwrap();
        let p2 = take_snapshot(&dir, &ignore);
        let b2 = next_baseline_after_build(&p1, p2.clone(), &mut prev_during);
        // doc.md 는 흡수됐으나 b.rs 는 p1 상태로 유지되어 다음 폴링에서 재빌드가 트리거된다.
        assert_eq!(b2.get("doc.md"), p2.get("doc.md"));
        assert_eq!(b2.get("b.rs"), p1.get("b.rs"));
        assert_ne!(b2, p2);

        let _ = fs::remove_dir_all(&dir);
    }

    /// 이슈 737: 빌드1 에서 편집된 파일의 기록이 빌드2 에 편집되지 않았는데도 남아,
    /// 빌드3 의 편집이 "연속 반복 변경"으로 오판돼 기준선에 흡수되면 안 된다.
    #[test]
    fn stale_prev_during_entry_must_not_swallow_a_later_edit() {
        let dir = std::env::temp_dir().join(format!("klaw_autobuild_stale_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let a = dir.join("a.txt");
        let b = dir.join("b.txt");
        fs::write(&a, "a1\n").unwrap();
        fs::write(&b, "b1\n").unwrap();
        let ignore = HashSet::new();
        let mut prev_during: HashSet<String> = HashSet::new();

        // 빌드1: 안정 스냅샷 s0 에서 시작해 빌드 중 A 가 편집됐다.
        let s0 = take_snapshot(&dir, &ignore);
        fs::write(&a, "a2\n").unwrap();
        let p1 = take_snapshot(&dir, &ignore);
        let next1 = next_baseline_after_build(&s0, p1.clone(), &mut prev_during);
        assert_eq!(next1, s0);
        assert!(prev_during.contains("a.txt"));

        // 빌드2: A 는 더 바뀌지 않고 B 만 편집됐다.
        fs::write(&b, "b2\n").unwrap();
        let p2 = take_snapshot(&dir, &ignore);
        let next2 = next_baseline_after_build(&p1, p2.clone(), &mut prev_during);
        assert_eq!(next2.get("b.txt"), p1.get("b.txt"));
        assert!(
            !prev_during.contains("a.txt"),
            "빌드2 에서 바뀌지 않은 A 의 기록이 남았다: {prev_during:?}"
        );

        // 빌드3: A 를 다시 편집했다. 연속 변경이 아니므로 재빌드가 남아야 한다.
        fs::write(&a, "a3\n").unwrap();
        let p3 = take_snapshot(&dir, &ignore);
        let next3 = next_baseline_after_build(&p2, p3.clone(), &mut prev_during);
        assert_eq!(
            next3.get("a.txt"),
            p2.get("a.txt"),
            "A 의 새 편집이 흡수됐다"
        );
        assert_ne!(next3, p3);

        let _ = fs::remove_dir_all(&dir);
    }

    /// 이슈 737: 감시 루프의 `Duration` 이 표현할 수 없는 값은 패닉이 아니라 exit 2 로 거부한다.
    #[test]
    fn oversized_interval_and_debounce_are_rejected_instead_of_panicking() {
        let dir =
            std::env::temp_dir().join(format!("klaw_autobuild_bigint_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let root = dir.to_string_lossy().into_owned();
        for (flag, raw) in [
            ("--interval", "1e30"),
            ("--debounce", "1e30"),
            ("--interval", "1e300"),
        ] {
            let r = root.clone();
            let f = flag.to_string();
            let v = raw.to_string();
            let got = std::panic::catch_unwind(move || {
                run(&[
                    f,
                    v,
                    "--root".into(),
                    r,
                    "--once".into(),
                    "--".into(),
                    "true".into(),
                ])
            });
            assert_eq!(got.ok(), Some(2), "{flag} {raw} 는 exit 2 로 거부해야 한다");
        }
        let _ = fs::remove_dir_all(&dir);
    }

    /// 이슈 737: 심볼릭 링크와 비UTF-8 이름을 스냅샷에서 빠뜨리지 않는다.
    #[cfg(unix)]
    #[test]
    fn snapshot_records_symlinks_and_non_utf8_names() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;
        use std::os::unix::fs::symlink;
        let dir =
            std::env::temp_dir().join(format!("klaw_autobuild_symlink_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("real.txt"), "1").unwrap();
        symlink("real.txt", dir.join("link.txt")).unwrap();
        symlink("missing.txt", dir.join("dangling.txt")).unwrap();
        fs::write(dir.join(OsStr::from_bytes(b"bad\xffname.txt")), "x").unwrap();

        let snap = take_snapshot(&dir, &HashSet::new());
        assert!(
            snap.contains_key("link.txt"),
            "심볼릭 링크가 빠졌다: {:?}",
            snap.keys()
        );
        assert!(
            snap.contains_key("dangling.txt"),
            "끊긴 링크가 빠졌다: {:?}",
            snap.keys()
        );
        assert_eq!(snap.len(), 4, "이름이 겹쳤다: {:?}", snap.keys());

        fs::remove_file(dir.join("link.txt")).unwrap();
        symlink("other.txt", dir.join("link.txt")).unwrap();
        let snap2 = take_snapshot(&dir, &HashSet::new());
        assert_ne!(
            snap.get("link.txt"),
            snap2.get("link.txt"),
            "링크 대상 교체를 보지 못했다"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    /// 이슈 737: 유닉스에서 `a\b` 파일과 `a/b` 파일이 같은 키로 충돌하면 안 된다.
    #[cfg(unix)]
    #[test]
    fn snapshot_keeps_backslash_names_distinct_from_subdirectories() {
        let dir =
            std::env::temp_dir().join(format!("klaw_autobuild_backslash_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("a")).unwrap();
        fs::write(dir.join("a/b.txt"), "sub").unwrap();
        fs::write(dir.join("a\\b.txt"), "flat").unwrap();
        let snap = take_snapshot(&dir, &HashSet::new());
        assert!(snap.contains_key("a/b.txt"), "{:?}", snap.keys());
        assert!(snap.contains_key("a\\b.txt"), "{:?}", snap.keys());
        let _ = fs::remove_dir_all(&dir);
    }

    /// 이슈 737: 길이가 같고 mtime 을 되돌린 편집도 내용 해시로 감지한다.
    #[test]
    fn snapshot_detects_length_preserving_edit_with_restored_mtime() {
        let dir = std::env::temp_dir().join(format!("klaw_autobuild_mtime_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let p = dir.join("x.txt");
        fs::write(&p, "aaaa\n").unwrap();
        let m = fs::metadata(&p).unwrap().modified().unwrap();
        let s1 = take_snapshot(&dir, &HashSet::new());

        fs::write(&p, "bbbb\n").unwrap();
        let f = fs::File::options().write(true).open(&p).unwrap();
        f.set_times(fs::FileTimes::new().set_modified(m)).unwrap();
        let s2 = take_snapshot(&dir, &HashSet::new());
        assert_ne!(s1, s2, "같은 길이·같은 mtime 편집을 보지 못했다");
        let _ = fs::remove_dir_all(&dir);
    }

    /// 이슈 737: 읽을 수 없는 하위 디렉터리를 빈 폴더처럼 취급하지 않는다.
    #[cfg(unix)]
    #[test]
    fn snapshot_records_unreadable_subdirectory_instead_of_treating_it_empty() {
        use std::os::unix::fs::PermissionsExt;
        let dir =
            std::env::temp_dir().join(format!("klaw_autobuild_locked_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("locked")).unwrap();
        fs::write(dir.join("locked/inside.txt"), "x").unwrap();
        let before = take_snapshot(&dir, &HashSet::new());
        assert!(
            before.contains_key("locked/inside.txt"),
            "{:?}",
            before.keys()
        );

        fs::set_permissions(dir.join("locked"), fs::Permissions::from_mode(0o000)).unwrap();
        let after = take_snapshot(&dir, &HashSet::new());
        fs::set_permissions(dir.join("locked"), fs::Permissions::from_mode(0o755)).unwrap();
        assert_ne!(before, after);
        assert!(
            after.get("locked/").map(|e| e.kind) == Some(Kind::UnreadableDir),
            "읽을 수 없는 폴더가 사라진 폴더와 구분되지 않는다: {:?}",
            after.get("locked/")
        );
        let _ = fs::remove_dir_all(&dir);
    }

    /// 이슈 737: 소스 트리 안의 `build` 이름 폴더 변경도 보이고, 최상위 빌드 출력은 제외한다.
    #[test]
    fn snapshot_tracks_source_dirs_named_like_build_outputs() {
        let dir =
            std::env::temp_dir().join(format!("klaw_autobuild_nested_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("src/build")).unwrap();
        fs::create_dir_all(dir.join("build")).unwrap();
        fs::create_dir_all(dir.join("rust/target")).unwrap();
        fs::write(dir.join("src/build/x.txt"), "1").unwrap();
        fs::write(dir.join("build/y.txt"), "1").unwrap();
        fs::write(dir.join("rust/target/.rustc_info.json"), "{}").unwrap();
        fs::write(dir.join("rust/target/z.bin"), "1").unwrap();
        let snap = take_snapshot(&dir, &HashSet::new());
        assert!(snap.contains_key("src/build/x.txt"), "{:?}", snap.keys());
        assert!(
            !snap.contains_key("build/y.txt"),
            "최상위 빌드 출력은 제외해야 한다"
        );
        assert!(
            !snap.contains_key("rust/target/z.bin"),
            "카고 출력은 제외해야 한다"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    /// 이슈 737: 실패한 빌드는 기준선을 갱신하지 않고 백오프 뒤 다시 시도한다.
    #[cfg(unix)]
    #[test]
    fn watch_retries_a_failed_build_without_a_new_change() {
        let dir = std::env::temp_dir().join(format!("klaw_autobuild_retry_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("src.txt"), "v1\n").unwrap();
        fs::write(
            dir.join("build.sh"),
            "#!/bin/sh\ncount=$(cat count.txt 2>/dev/null || echo 0)\ncount=$((count + 1))\necho $count > count.txt\nif [ $count -eq 1 ]; then exit 3; fi\n",
        )
        .unwrap();
        let trigger_dir = dir.clone();
        let trigger = thread::spawn(move || {
            thread::sleep(Duration::from_millis(200));
            fs::write(trigger_dir.join("src.txt"), "v2\n").unwrap();
        });
        watch(
            &dir,
            &["sh".into(), "build.sh".into()],
            Duration::from_millis(30),
            Duration::from_millis(30),
            Some(2),
            Some(Instant::now() + Duration::from_secs(20)),
        );
        trigger.join().unwrap();
        assert_eq!(
            fs::read_to_string(dir.join("count.txt")).unwrap().trim(),
            "2",
            "실패한 빌드를 다시 시도하지 않았다"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn run_rejects_missing_root_and_invalid_duration_args() {
        let missing =
            std::env::temp_dir().join(format!("klaw_autobuild_no_such_{}", std::process::id()));
        let _ = fs::remove_dir_all(&missing);
        assert_eq!(
            run(&[
                "--root".into(),
                missing.to_string_lossy().into_owned(),
                "--once".into()
            ]),
            2
        );
        for bad in ["inf", "NaN", "-1", "0", "abc"] {
            assert_eq!(
                run(&["--interval".into(), bad.into(), "--once".into()]),
                2,
                "interval={bad}"
            );
            assert_eq!(
                run(&["--debounce".into(), bad.into(), "--once".into()]),
                2,
                "debounce={bad}"
            );
        }
    }

    /// 이슈 737: `--` 뒤에 명령이 없으면 기본 검사 명령으로 조용히 대체하지 않는다.
    #[test]
    fn run_rejects_empty_command_after_double_dash() {
        let dir = std::env::temp_dir().join(format!("klaw_autobuild_nocmd_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        assert_eq!(
            run(&[
                "--root".into(),
                dir.to_string_lossy().into_owned(),
                "--once".into(),
                "--".into()
            ]),
            2
        );
        let _ = fs::remove_dir_all(&dir);
    }
    #[test]
    fn tiny_durations_duplicate_options_and_help_extra_args_870() {
        let dir =
            std::env::temp_dir().join(format!("klaw_autobuild_args870_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        for bad in ["1e-12", "0.0001"] {
            assert_eq!(
                run(&[
                    "--interval".into(),
                    bad.into(),
                    "--once".into(),
                    "--root".into(),
                    dir.to_string_lossy().into_owned()
                ]),
                2,
                "{bad}"
            );
        }
        assert_eq!(
            run(&[
                "--root".into(),
                dir.to_string_lossy().into_owned(),
                "--root".into(),
                dir.to_string_lossy().into_owned(),
                "--once".into()
            ]),
            2
        );
        assert_eq!(run(&["--once".into(), "--once".into()]), 2);
        assert_eq!(run(&["-h".into(), "extra".into()]), 2);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn mode_change_symlink_dir_and_unreadable_metadata_capture_870() {
        #[cfg(unix)]
        use std::os::unix::fs::PermissionsExt;
        let dir =
            std::env::temp_dir().join(format!("klaw_autobuild_meta870_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("real")).unwrap();
        fs::write(dir.join("real/a.txt"), "one").unwrap();
        let target = dir.join("target.sh");
        fs::write(&target, "#!/bin/sh\n").unwrap();
        let s0 = take_snapshot(&dir, &HashSet::new());
        #[cfg(unix)]
        {
            // 실행 비트만 바꿔도 스냅샷이 달라진다.
            fs::set_permissions(&target, fs::Permissions::from_mode(0o755)).unwrap();
            let s1 = take_snapshot(&dir, &HashSet::new());
            assert_ne!(s0, s1, "권한 변화를 감지해야 한다");
        }
        // 디렉터리를 가리키는 심볼릭 링크 안 파일이 바뀌어도 달라진다.
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(dir.join("real"), dir.join("link")).unwrap();
            let s2 = take_snapshot(&dir, &HashSet::new());
            fs::write(dir.join("real/a.txt"), "two-changed").unwrap();
            let s3 = take_snapshot(&dir, &HashSet::new());
            assert_ne!(s2, s3, "링크 너머 디렉터리 내용 변화를 감지해야 한다");
        }
        let _ = fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod review990_tests {
    use super::*;
    #[test]
    fn mode_change_and_linked_content_detected_990() {
        let a = Entry {
            kind: Kind::File,
            hash: 1,
            len: 1,
            mtime: 0,
            mode: 0o644,
        };
        let b = Entry {
            mode: 0o755,
            ..a.clone()
        };
        assert!(!a.same_content(&b), "실행 비트 변경은 흡수하지 않는다");
        assert!(a.same_content(&a.clone()));
        #[cfg(unix)]
        {
            let dir = std::env::temp_dir().join(format!("klaw_ab990_{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(dir.join("real")).unwrap();
            fs::write(dir.join("real/f.txt"), "aaaa").unwrap();
            std::os::unix::fs::symlink(dir.join("real"), dir.join("link")).unwrap();
            let h1 = linked_tree_hash(&dir.join("link"));
            // 같은 길이·같은 이름으로 내용만 바꾼다.
            fs::write(dir.join("real/f.txt"), "bbbb").unwrap();
            let h2 = linked_tree_hash(&dir.join("link"));
            assert_ne!(h1, h2, "링크 트리 내용 변경이 해시에 드러나야 한다");
            let _ = fs::remove_dir_all(&dir);
        }
    }
}

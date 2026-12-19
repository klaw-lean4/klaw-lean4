//! build.rs 캐시 서명·감시 경로 계산 (#865, #800 1~3절).
//!
//! `build.rs` 와 단위 시험이 같은 코드를 쓰도록 crate 루트에 둔다.
//! - 디렉터리 감시(`rerun-if-changed=<dir>`)를 함께 내보내 새 파일·삭제도 재실행을 일으킨다.
//! - 해시 스트림은 파일 개수와 경로·내용 길이를 먼저 넣어 경계가 모호하지 않다.
//! - 링크 순환은 방문 기록으로 끊고, 같은 실항목의 별칭은 한 번만 센다.
//! - git 서명은 브랜치 ref·packed-refs·index 를 감시하고 더러운 작업 트리를 값에 싣는다.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use sha2::{Digest, Sha256};

pub struct Collected {
    pub files: Vec<PathBuf>,
    pub dirs: Vec<PathBuf>,
}

fn check_name(name: &str, p: &Path) -> Result<(), String> {
    if name.contains('\n') || name.contains('\r') {
        return Err(format!(
            "파일 이름에 개행이 있어 cargo 지시문으로 안전하게 내보낼 수 없습니다: {}",
            p.display()
        ));
    }
    Ok(())
}

fn ext_matches(name: &str, want: Option<&str>) -> Result<bool, String> {
    let Some(want) = want else { return Ok(true) };
    match Path::new(name).extension() {
        None => Ok(false),
        Some(ext) => {
            let ext = ext
                .to_str()
                .ok_or_else(|| format!("비UTF-8 확장자 파일은 수집 기준을 정할 수 없습니다: {name}"))?;
            Ok(ext.eq_ignore_ascii_case(want))
        }
    }
}

/// `dir` 아래 파일을 모은다. `excluded_dirs` 이름의 폴더는 내려가지 않는다.
pub fn collect_files(dir: &Path, ext: Option<&str>, excluded_dirs: &[&str]) -> Result<Collected, String> {
    let mut out = Collected { files: Vec::new(), dirs: Vec::new() };
    let meta = match fs::symlink_metadata(dir) {
        Ok(m) => m,
        Err(x) if x.kind() == std::io::ErrorKind::NotFound => return Ok(out),
        Err(x) => return Err(format!("수집 기준 경로 {}: {x}", dir.display())),
    };
    if !meta.is_dir() && !meta.file_type().is_symlink() {
        return Ok(out);
    }
    let canon = fs::canonicalize(dir).map_err(|x| format!("수집 기준 경로 {}: {x}", dir.display()))?;
    let mut visited_dirs: HashSet<PathBuf> = HashSet::new();
    let mut seen_files: HashSet<PathBuf> = HashSet::new();
    visited_dirs.insert(canon);
    out.dirs.push(dir.to_path_buf());
    walk(dir, ext, excluded_dirs, &mut out, &mut visited_dirs, &mut seen_files)?;
    Ok(out)
}

fn walk(
    dir: &Path,
    ext: Option<&str>,
    excluded_dirs: &[&str],
    out: &mut Collected,
    visited_dirs: &mut HashSet<PathBuf>,
    seen_files: &mut HashSet<PathBuf>,
) -> Result<(), String> {
    let rd = fs::read_dir(dir).map_err(|x| format!("디렉터리 {} 읽기 실패: {x}", dir.display()))?;
    let mut ents: Vec<(String, PathBuf, fs::FileType)> = Vec::new();
    for ent in rd {
        let ent = ent.map_err(|x| format!("디렉터리 {} 항목 읽기 실패: {x}", dir.display()))?;
        let p = ent.path();
        let ft = ent.file_type().map_err(|x| format!("{}: {x}", p.display()))?;
        let raw_name = ent.file_name();
        let name = raw_name
            .into_string()
            .map_err(|_| format!("비UTF-8 파일 이름은 수집할 수 없습니다: {}", p.display()))?;
        check_name(&name, &p)?;
        ents.push((name, p, ft));
    }
    ents.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    for (name, p, ft) in ents {
        if name.starts_with('.') || name == "target" || name == ".lake" {
            continue;
        }
        let is_link = ft.is_symlink();
        let (target_is_dir, target_is_file) = if is_link {
            match fs::metadata(&p) {
                Ok(m) => (m.is_dir(), m.is_file()),
                Err(x) => return Err(format!("깨진 심볼릭 링크는 수집할 수 없습니다 ({}): {x}", p.display())),
            }
        } else {
            (ft.is_dir(), ft.is_file())
        };
        if target_is_dir {
            if excluded_dirs.iter().any(|x| *x == name) {
                continue;
            }
            let canon = fs::canonicalize(&p).map_err(|x| format!("디렉터리 경로 {}: {x}", p.display()))?;
            if !visited_dirs.insert(canon) {
                // 링크 순환·별칭: 이미 센 디렉터리이므로 내려가지 않는다.
                continue;
            }
            out.dirs.push(p.clone());
            walk(&p, ext, excluded_dirs, out, visited_dirs, seen_files)?;
        } else if target_is_file {
            if !ext_matches(&name, ext)? {
                continue;
            }
            let canon = fs::canonicalize(&p).map_err(|x| format!("파일 경로 {}: {x}", p.display()))?;
            if seen_files.insert(canon) {
                out.files.push(p);
            }
        }
    }
    Ok(())
}

/// `cargo:rerun-if-changed=` 지시문 한 줄. 경로 개행은 거부한다(#800).
pub fn rerun_line(p: &Path) -> Result<String, String> {
    let s = p
        .to_str()
        .ok_or_else(|| format!("비UTF-8 경로는 감시 지시문으로 내보낼 수 없습니다: {}", p.display()))?;
    if s.contains('\n') || s.contains('\r') {
        return Err(format!("경로에 개행이 있어 감시 지시문으로 내보낼 수 없습니다: {s:?}"));
    }
    Ok(format!("cargo:rerun-if-changed={s}"))
}

fn hex8(digest: &[u8]) -> String {
    let mut s = String::with_capacity(16);
    for b in digest.iter().take(8) {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

/// 파일 목록의 길이 접두사 서명(16진 16자). 내용을 읽지 못하면 침묵 생략 대신 오류.
pub fn hash_files(base: &Path, files: &[PathBuf]) -> Result<String, String> {
    let mut fs_sorted: Vec<&PathBuf> = files.iter().collect();
    fs_sorted.sort();
    fs_sorted.dedup();
    let mut h = Sha256::new();
    h.update((fs_sorted.len() as u64).to_le_bytes());
    for p in fs_sorted {
        let rel = p.strip_prefix(base).unwrap_or(p);
        let rel_s = rel
            .to_str()
            .ok_or_else(|| format!("비UTF-8 경로는 해시할 수 없습니다: {}", p.display()))?
            .replace('\\', "/");
        if rel_s.contains('\0') {
            return Err(format!("경로에 NUL 이 있습니다: {}", p.display()));
        }
        let bytes = fs::read(p).map_err(|x| format!("파일 {} 읽기 실패: {x}", p.display()))?;
        h.update((rel_s.len() as u64).to_le_bytes());
        h.update(rel_s.as_bytes());
        h.update((bytes.len() as u64).to_le_bytes());
        h.update(&bytes);
    }
    Ok(hex8(&h.finalize()))
}

/// Lean 파이프라인 입력: 루트 `KLawC.lean`·매니페스트·툴체인과 `KLawC/` 아래 `.lean`
/// (예제 `KLawC/Examples` 는 제외) (#800).
pub fn collect_lean_pipeline(repo_root: &Path) -> Result<Collected, String> {
    let lean = repo_root.join("lean");
    let mut out = Collected { files: Vec::new(), dirs: Vec::new() };
    if !lean.is_dir() {
        return Ok(out);
    }
    out.dirs.push(lean.clone());
    for f in ["KLawC.lean", "lakefile.toml", "lakefile.lean", "lean-toolchain", "lake-manifest.json"] {
        let p = lean.join(f);
        if fs::symlink_metadata(&p).is_ok() {
            if !fs::metadata(&p).map(|m| m.is_file()).unwrap_or(false) {
                return Err(format!("Lean 파이프라인 입력 {} 이 일반 파일이 아닙니다", p.display()));
            }
            out.files.push(p);
        }
    }
    let klawc = lean.join("KLawC");
    let got = collect_files(&klawc, Some("lean"), &["Examples"])?;
    out.dirs.extend(got.dirs);
    out.files.extend(got.files);
    Ok(out)
}

pub struct GitInfo {
    pub head: String,
    pub watch: Vec<PathBuf>,
    pub warnings: Vec<String>,
}

fn run_git(repo_root: &Path, args: &[&str]) -> Result<String, String> {
    let out = Command::new("git")
        .args(args)
        .current_dir(repo_root)
        .output()
        .map_err(|x| format!("git 실행 실패: {x}"))?;
    if !out.status.success() {
        return Err(format!(
            "git {} 실패 (exit {:?}): {}",
            args.join(" "),
            out.status.code(),
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn git_path(repo_root: &Path, name: &str) -> Option<PathBuf> {
    let s = run_git(repo_root, &["rev-parse", "--git-path", name]).ok()?;
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    let p = PathBuf::from(s);
    Some(if p.is_absolute() { p } else { repo_root.join(p) })
}

/// git 서명과 감시 경로. `--show-toplevel` 이 저장소 루트와 다르면 상위 저장소 HEAD 를 쓰지 않는다.
pub fn git_info(repo_root: &Path) -> GitInfo {
    let mut info = GitInfo { head: "unknown".into(), watch: Vec::new(), warnings: Vec::new() };
    let top = match run_git(repo_root, &["rev-parse", "--show-toplevel"]) {
        Ok(s) => s.trim().to_string(),
        Err(x) => {
            info.warnings.push(format!("git 저장소 정보를 읽지 못해 HEAD 를 unknown 으로 둡니다: {x}"));
            return info;
        }
    };
    let same = match (fs::canonicalize(&top), fs::canonicalize(repo_root)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    };
    if !same {
        info.warnings.push(format!(
            "저장소 루트({})와 git 최상위({top})가 달라 상위 저장소 HEAD 를 쓰지 않습니다",
            repo_root.display()
        ));
        return info;
    }
    // dirty 서명은 작업 트리 전체(status/diff)를 해시하므로, 감시 경로 밖 추적
    // 파일만 바뀌어도 build.rs 가 다시 돌아야 한다. 추적 파일을 전부 감시한다.
    // 새 파일은 git add 시 index 가 바뀌어 잡히고, 삭제는 파일 경로 감시가 잡는다.
    match run_git(repo_root, &["ls-files", "-z"]) {
        Ok(list) => {
            for rel in list.split('\0').filter(|x| !x.is_empty()) {
                if rel.contains('\n') || rel.contains('\r') || rel.contains('\u{fffd}') {
                    info.warnings.push(format!(
                        "추적 파일 이름({rel:?})을 cargo 감시 지시문으로 안전하게 내보낼 수 없어 감시에서 뺍니다"
                    ));
                    continue;
                }
                info.watch.push(repo_root.join(rel));
            }
        }
        Err(x) => {
            info.warnings
                .push(format!("추적 파일 목록을 읽지 못해 dirty 서명 감시가 부분적입니다: {x}"));
        }
    }
    for name in ["HEAD", "index", "packed-refs"] {
        if let Some(p) = git_path(repo_root, name) {
            if p.exists() {
                info.watch.push(p);
            }
        }
    }
    if let Ok(r) = run_git(repo_root, &["symbolic-ref", "-q", "HEAD"]) {
        let r = r.trim();
        if !r.is_empty() {
            if let Some(p) = git_path(repo_root, r) {
                if p.exists() {
                    info.watch.push(p);
                }
            }
        }
    }
    let sha = match run_git(repo_root, &["rev-parse", "--short=12", "HEAD"]) {
        Ok(s) if !s.trim().is_empty() => s.trim().to_string(),
        Ok(_) => {
            info.warnings.push("git HEAD 커밋이 없어 HEAD 를 unknown 으로 둡니다".into());
            return info;
        }
        Err(x) => {
            info.warnings.push(format!("git HEAD 를 읽지 못해 unknown 으로 둡니다: {x}"));
            return info;
        }
    };
    let mut sig = sha.clone();
    let status = run_git(repo_root, &["status", "--porcelain", "--untracked-files=no"]);
    let diff = Command::new("git")
        .args(["diff", "HEAD", "--binary"])
        .current_dir(repo_root)
        .output();
    match (status, diff) {
        (Ok(st), Ok(df)) if df.status.success() => {
            if !st.trim().is_empty() || !df.stdout.is_empty() {
                let mut h = Sha256::new();
                h.update(st.as_bytes());
                h.update([0u8]);
                h.update(&df.stdout);
                sig = format!("{sha}-dirty-{}", hex8(&h.finalize()));
            }
        }
        (Ok(_), Ok(df)) => {
            info.warnings.push(format!(
                "git diff HEAD 실패 (exit {:?}): {}",
                df.status.code(),
                String::from_utf8_lossy(&df.stderr).trim()
            ));
        }
        (Err(x), _) => {
            info.warnings.push(format!("작업 트리 상태를 읽지 못해 dirty 표시를 생략합니다: {x}"));
        }
        (_, Err(x)) => {
            info.warnings.push(format!("git diff HEAD 를 실행하지 못해 dirty 표시를 생략합니다: {x}"));
        }
    }
    info.head = sig;
    info
}

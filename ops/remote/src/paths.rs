//! 경계를 넘는 경로 처리 (#711).
//!
//! 같은 트리를 매니페스트 키·tar 항목·대상 경로로 옮겨 적을 때 표현이 겹치면 파일이 조용히
//! 사라지거나 대상 밖을 덮어쓴다. 그래서 (1) 이름은 UTF-8 이고 역슬래시를 쓰지 않는 POSIX
//! 상대 경로로만 적고, (2) 대상에 쓸 때는 성분마다 심볼릭 링크가 아닌 디렉터리인지 확인한다.

use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

/// 경로 성분 하나를 매니페스트·tar 키로 쓸 문자열로 바꾼다. 표현할 수 없으면 거부한다.
fn name_str<'a>(name: &'a std::ffi::OsStr, display: &Path) -> Result<&'a str, String> {
    let Some(s) = name.to_str() else {
        return Err(format!("file name is not valid UTF-8: {}", display.display()));
    };
    if s.is_empty() {
        return Err(format!("empty file name: {}", display.display()));
    }
    if s.contains('\\') {
        return Err(format!(
            "file name contains backslash, which collides with the POSIX separator: {}",
            display.display()
        ));
    }
    Ok(s)
}

/// 상대 경로를 `a/b` 꼴 POSIX 키로 바꾼다. 절대 경로·상위 이동·비UTF-8·역슬래시 이름은 거부한다.
pub fn posix_rel(path: &Path) -> Result<String, String> {
    let mut parts: Vec<&str> = Vec::new();
    for c in path.components() {
        match c {
            Component::Normal(name) => parts.push(name_str(name, path)?),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(format!("unsafe relative path: {}", path.display()));
            }
        }
    }
    if parts.is_empty() {
        return Err(format!("empty relative path: {}", path.display()));
    }
    Ok(parts.join("/"))
}

/// 루트 기준 상대 경로를 POSIX 키로 바꾼다.
pub fn rel_posix(root: &Path, path: &Path) -> Result<String, String> {
    let rel = path
        .strip_prefix(root)
        .map_err(|_| format!("path outside root: {}", path.display()))?;
    posix_rel(rel)
}

/// POSIX 키를 성분 목록으로 나눈다. 키는 [`posix_rel`]이 만든 것만 받는다.
pub fn split_rel(rel: &str) -> Result<Vec<&str>, String> {
    if rel.is_empty() {
        return Err("empty relative path".to_string());
    }
    let mut parts = Vec::new();
    for part in rel.split('/') {
        if part.is_empty() || part == "." || part == ".." || part.contains('\\') {
            return Err(format!("unsafe relative path: {rel}"));
        }
        parts.push(part);
    }
    Ok(parts)
}

/// 대상 루트 아래에서 `rel`이 가리키는 자리를 링크를 따라가지 않고 준비한다.
///
/// - 중간 성분은 디렉터리여야 한다. 없으면 만든다(만든 경로는 `created`에 쌓는다).
/// - 심볼릭 링크 성분을 만나면 `final_is_dir`와 무관하게 거부한다. 마지막 성분이 링크이고
///   `replace_irregular`이면 링크 자체만 지우고 새로 만든다(링크 대상은 건드리지 않는다).
/// - 마지막 성분이 디렉터리인데 파일을 기대했거나 그 반대면 거부한다.
pub fn prepare_target(
    root: &Path,
    rel: &str,
    final_is_dir: bool,
    replace_irregular: bool,
    created: &mut Vec<PathBuf>,
) -> Result<PathBuf, String> {
    let comps = split_rel(rel)?;
    let mut cur = root.to_path_buf();
    for (i, name) in comps.iter().enumerate() {
        cur.push(name);
        let last = i + 1 == comps.len();
        match fs::symlink_metadata(&cur) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                if last && !final_is_dir {
                    return Ok(cur);
                }
                fs::create_dir(&cur).map_err(|e| format!("create directory {}: {e}", cur.display()))?;
                created.push(cur.clone());
            }
            Err(e) => return Err(format!("stat {}: {e}", cur.display())),
            Ok(md) if md.file_type().is_symlink() => {
                if last && !final_is_dir && replace_irregular {
                    fs::remove_file(&cur)
                        .map_err(|e| format!("remove symbolic link {}: {e}", cur.display()))?;
                } else {
                    return Err(format!("refusing to write through symbolic link: {}", cur.display()));
                }
            }
            Ok(md) if md.is_dir() => {
                if last && !final_is_dir {
                    return Err(format!("expected a file but found a directory: {}", cur.display()));
                }
            }
            Ok(_) => {
                if last && !final_is_dir {
                    // 일반 파일: 호출자가 내용·권한을 덮어쓴다.
                } else {
                    return Err(format!(
                        "expected a directory but found another file: {}",
                        cur.display()
                    ));
                }
            }
        }
    }
    Ok(cur)
}

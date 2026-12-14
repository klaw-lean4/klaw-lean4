//! 빌드 시점의 Rust 워크스페이스 소스 트리 SHA-256 과 git 커밋을 바이너리에 박아 넣는다 (#363).
//! `ksem/kbuild.py:rust_tree_sha256()` 과 정확히 같은 파일 목록·형식으로 해시한다.

use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn collect_rs(dir: &Path, rust_root: &Path, out: &mut Vec<(String, PathBuf)>) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    println!("cargo:rerun-if-changed={}", dir.display());
    let mut entries: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
    entries.sort();
    for p in entries {
        if p.is_dir() {
            collect_rs(&p, rust_root, out);
        } else if p.extension().and_then(|x| x.to_str()) == Some("rs") {
            if let Ok(rel) = p.strip_prefix(rust_root) {
                let rel_s = rel.to_string_lossy().replace('\\', "/");
                out.push((rel_s, p));
            }
        }
    }
}

fn rust_workspace_files(rust_root: &Path) -> Vec<(String, PathBuf)> {
    let mut files: Vec<(String, PathBuf)> = Vec::new();
    for top in ["Cargo.toml", "Cargo.lock"] {
        let p = rust_root.join(top);
        if p.is_file() {
            files.push((top.to_string(), p));
        }
    }
    if let Ok(rd) = fs::read_dir(rust_root) {
        let mut dirs: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
        dirs.sort();
        for d in dirs {
            let name = d.file_name().and_then(|x| x.to_str()).unwrap_or("");
            if name.is_empty() || name.starts_with('.') || name == "target" || name == "ksem-fast-py" {
                continue;
            }
            let manifest = d.join("Cargo.toml");
            if !manifest.is_file() {
                continue;
            }
            files.push((format!("{name}/Cargo.toml"), manifest));
            let build_rs = d.join("build.rs");
            if build_rs.is_file() {
                files.push((format!("{name}/build.rs"), build_rs));
            }
            let src_dir = d.join("src");
            if src_dir.is_dir() {
                collect_rs(&src_dir, rust_root, &mut files);
            }
        }
    }
    files.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
    files
}

fn git_commit(repo_root: &Path) -> String {
    Command::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(repo_root)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".into())
}

fn main() {
    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let rust_root = manifest_dir.parent().unwrap_or(&manifest_dir).to_path_buf();
    let repo_root = rust_root.parent().unwrap_or(&rust_root).to_path_buf();

    let files = rust_workspace_files(&rust_root);
    let mut hasher = Sha256::new();
    for (rel, path) in &files {
        println!("cargo:rerun-if-changed={}", path.display());
        if let Ok(bytes) = fs::read(path) {
            hasher.update(rel.as_bytes());
            hasher.update([0u8]);
            hasher.update(&bytes);
            hasher.update([0u8]);
        }
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{b:02x}");
    }
    let commit = git_commit(&repo_root);
    println!("cargo:rustc-env=KLAW_RUST_TREE_SHA256={hex}");
    println!("cargo:rustc-env=KLAW_GIT_COMMIT={commit}");
}

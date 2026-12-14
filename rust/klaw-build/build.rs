use std::fs;
use std::path::Path;
use std::process::Command;

fn fnv1a64(data: &[u8], mut h: u64) -> u64 {
    for &b in data {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

fn collect_rs(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
    if let Ok(rd) = fs::read_dir(dir) {
        let mut ents: Vec<_> = rd.flatten().map(|e| e.path()).collect();
        ents.sort();
        for p in ents {
            if p.is_dir() {
                collect_rs(&p, out);
            } else if p.extension().and_then(|s| s.to_str()) == Some("rs") {
                out.push(p);
            }
        }
    }
}

fn main() {
    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    let root = Path::new(&manifest_dir);
    let mut files = vec![root.join("Cargo.toml")];
    collect_rs(&root.join("src"), &mut files);
    files.sort();
    let mut h: u64 = 0xcbf29ce484222325;
    for f in &files {
        println!("cargo:rerun-if-changed={}", f.display());
        if let Ok(rel) = f.strip_prefix(root) {
            h = fnv1a64(rel.to_string_lossy().as_bytes(), h);
            h = fnv1a64(&[0], h);
        }
        if let Ok(bytes) = fs::read(f) {
            h = fnv1a64(&bytes, h);
            h = fnv1a64(&[0xff], h);
        }
    }
    println!("cargo:rustc-env=KLAW_BUILD_SRC_HASH={h:016x}");
    let git_head = Command::new("git")
        .args(["rev-parse", "--short=12", "HEAD"])
        .current_dir(root)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_else(|| "unknown".into());
    println!("cargo:rustc-env=KLAW_BUILD_GIT_HEAD={git_head}");
}

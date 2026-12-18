//! 법령별 resolve 캐시의 디스크 계약. 실행기와 G1 게이트가 같은 키와 항목을 쓴다.

use crate::ResolveWitness;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);
const RESOLVE_SRC_HASH: &str = env!("KLAW_RESOLVE_SRC_HASH");

#[derive(Serialize, Deserialize)]
pub struct CachedResolveLaw {
    pub witness: ResolveWitness,
    pub r: String,
    pub d: String,
    pub j: String,
    pub a: String,
    pub counts: [usize; 4],
}

pub fn cache_key_hex(wrapped: bool, annex: bool, line: &str) -> String {
    let mut h = Sha256::new();
    h.update([wrapped as u8, annex as u8]);
    h.update(line.as_bytes());
    let d = h.finalize();
    let mut s = String::with_capacity(64);
    for b in d {
        use std::fmt::Write as _;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

pub fn version_dir_name() -> String {
    format!("resolve_v_{RESOLVE_SRC_HASH}")
}

pub fn write_cache_entry(dst: &Path, entry: &CachedResolveLaw) {
    let Some(parent) = dst.parent() else { return };
    if fs::create_dir_all(parent).is_err() {
        return;
    }
    let Ok(bytes) = serde_json::to_vec(entry) else {
        return;
    };
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let mut tmp_os = dst.as_os_str().to_os_string();
    tmp_os.push(format!(".{}.{}.tmp", std::process::id(), seq));
    let tmp = PathBuf::from(tmp_os);
    if fs::write(&tmp, &bytes).is_ok() && fs::rename(&tmp, dst).is_err() {
        let _ = fs::remove_file(&tmp);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_key_matches_pre_move_bytes() {
        assert_eq!(
            cache_key_hex(false, true, "{\"id\":\"000100\"}"),
            "14b103996d16fcceb8395a35c0e6a5c5a679678db2867d27899bb3d79f372c8d"
        );
    }
}

//! klaw-sem: 문장층 단계(`klawc.stage_sem`)의 이음을 Rust 로 옮긴 것 (#180).
//!
//! `ksemcheck.sem_law`(단위를 ksem 에 보내는 순서와 IR 줄 만들기), `_worker` 의 `sem/<id>.jsonl` 캐시,
//! `run_sem.absorb`(통계 합치기·샤드 쓰기), `coverage`, `delegation_chains`, `propagate_junyong`,
//! 그리고 `klawc.penalty_targets`. 문장 분석은 `ksem-front`, 레코드 추출은 `klaw-rec` 를 그대로 쓴다.
pub mod chains;
pub mod junyong;
pub mod penalty;
pub mod pyjson;
pub mod sem;
pub mod total;

use sha2::{Digest, Sha256};

/// `ksemcheck.VERSION`: sha256(ksem.py + _ksem_fast.c(있으면) + SEM_FORMAT) 앞 16자리
pub const SEM_FORMAT: &[u8] = b"sem-format-3";

pub fn version_from_dir(ksem_dir: &std::path::Path) -> std::io::Result<String> {
    let mut h = Sha256::new();
    h.update(std::fs::read(ksem_dir.join("ksem.py"))?);
    if let Ok(b) = std::fs::read(ksem_dir.join("_ksem_fast.c")) {
        h.update(b);
    }
    h.update(SEM_FORMAT);
    // 지식베이스 용어 표가 비어 있으면 해시를 바꾸지 않아 Python↔Rust 캐시 동치를 유지한다(#368).
    if let Some(kb) = ksem_front::kterm::active_rules_bytes() {
        h.update(b":kb-term:");
        h.update(kb);
    }
    let d = h.finalize();
    Ok(d.iter().map(|b| format!("{b:02x}")).collect::<String>()[..16].to_string())
}

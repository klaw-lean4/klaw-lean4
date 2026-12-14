//! Klaw Plane 1 정규 저장소 코어 (`#388` Part 2).
//!
//! - 13-축 정규 주소 키 및 128-bit `NormKey` (`key`)
//! - 12B 프로비넌스 레코드 (`key::Provenance12`)
//! - 2-해상도 `klaw.graph` CSR/CSC 바이너리 + Tarjan SCC + Dominators (`graph`)
//! - 불변 세대 `manifest.v{N}.json` → `fsync` → `CURRENT` 원자 교체 및 `verify` (`manifest`)

pub mod graph;
pub mod key;
pub mod manifest;

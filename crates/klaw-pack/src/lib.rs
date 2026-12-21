//! klaw-build·klaw-tools 공통 캐시 모듈.
//!
//! - `parse_pack`: 256-버킷 2계층(parse_raw_v2 / parse_ctx_v2) AST Pack.
//! - `pickle`: 레거시 `_parse_cache.pkl` 읽기·쓰기.
//! - `conv`·`pyjson`: JSON ↔ 피클 값, 파이썬 호환 JSON 직렬화.
//!
//! 네 모듈은 서로만 참조하므로 klaw-build 내부 모듈에서 이 크레이트로 옮겼다 (#1063).
//! klaw-tools `migrate-cache --ctx-pkl` 가 빌드 없이 레거시 문맥 캐시를 Pack으로 승격할 때 쓴다.

pub mod conv;
pub mod parse_pack;
pub mod pickle;
pub mod pyjson;

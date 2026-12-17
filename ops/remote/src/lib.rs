//! 원격 빌드 워커 시스템 (#276-#281).
//!
//! - [`cas`]: 결정적 tar.gz 패키징, 내용 주소 저장소(CAS), 이어 올리기, 워커 로컬 버퍼 (#277)
//! - [`pinning`]: 스냅샷 매니페스트, 툴체인 해시, 입력 고정 검증, 증분 동기화 (#279)
//! - [`coordinator`]: 파일 잠금 기반 디스크 영속 코디네이터, 임대·하트비트·재큐, 자원 매칭, 현황판 요약 (#276, #280)
//! - [`worker`]: 입장 조건 점검 및 pull 기반 원격 워커 (#276, #277, #279, #280)
//! - [`dispatch`]: 문장층 조각 위임, 합치기 시한 뒤 본 서버 직접 실행, 늦은 결과 해시 대조 (#278)
//! - [`paths`]: 표현이 겹치지 않는 상대 경로와 대상 밖으로 새지 않는 쓰기 경로 (#711)

pub mod cas;
pub mod coordinator;
pub mod dispatch;
pub mod gpu_batch;
pub mod paths;
pub mod pinning;
pub mod serve_client;
pub mod sys;
pub mod worker;

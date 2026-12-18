//! 수집 캐시 저장소 (`--cache <DIR>`, 저장소 외부 전용) (#368).
//!
//! - 이어받기(`queries_done.jsonl`)를 지원해 중단 후 재실행 시 이미 조회한 `(target, query)`는 건너뛴다.
//! - 저장 시 `BTreeSet` 중복 제거·정렬 및 임시 파일 후 원자적 교체를 사용한다.
//! - 덧붙이기 전에 마지막 줄의 개행을 확인해, 개행 없이 절단된 줄에 새 레코드가 붙어 두 레코드가
//!   함께 손상되는 일을 막는다. 쓰기 뒤에는 `sync_data` 로 디스크에 내린다 (#756).
//! - 같은 캐시에 두 수집 과정이 동시에 쓰지 않도록 잠금 파일을 쓴다 (#756).
use crate::model::{ArticleRelation, DailyTerm, LegalTerm, TermRelation};
use serde::de::DeserializeOwned;
use serde::Serialize;
use std::collections::BTreeSet;
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

/// 수집 캐시 파일 이름들(갱신 시 함께 정리한다).
pub const COLLECTED_FILES: &[&str] = &[
    "lstrm_ai.jsonl",
    "dlytrm.jsonl",
    "dlytrm_rlt.jsonl",
    "lstrm_rlt.jsonl",
    "article_rlt.jsonl",
    "queries_done.jsonl",
    "failed.jsonl",
    "manifest.json",
];

#[derive(Debug, Clone)]
pub struct KbStore {
    root: PathBuf,
}

/// 수집 잠금. 떨어질 때 잠금 파일을 지운다.
pub struct KbLock {
    path: PathBuf,
}

impl Drop for KbLock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

impl KbStore {
    pub fn open(root: &Path) -> Result<Self, String> {
        fs::create_dir_all(root).map_err(|e| format!("캐시 디렉터리 생성 실패: {e}"))?;
        Ok(Self {
            root: root.to_path_buf(),
        })
    }

    pub fn open_existing(root: &Path) -> Result<Self, String> {
        if !root.is_dir() {
            return Err(format!(
                "캐시 디렉터리가 존재하지 않습니다: {}",
                root.display()
            ));
        }
        Ok(Self {
            root: root.to_path_buf(),
        })
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// 같은 캐시에 다른 수집 과정이 쓰고 있으면 오류를 돌려준다.
    ///
    /// 잠금 파일에 적힌 pid가 이미 끝난 과정이면, 비정상 종료로 남은 잠금임을
    /// 구분해 알린다. pid 재사용·다른 기계 공유 가능성을 배제할 수 없어 자동으로
    /// 지우지는 않고, 확인 후 직접 지우도록 안내한다 (#770 리뷰).
    pub fn lock(&self) -> Result<KbLock, String> {
        let path = self.path(".klaw-kb.lock");
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut f) => {
                if let Err(e) = writeln!(f, "{}", std::process::id()).and_then(|()| f.sync_data()) {
                    drop(f);
                    let _ = fs::remove_file(&path);
                    return Err(format!("수집 잠금 파일 쓰기 실패: {e}"));
                }
                Ok(KbLock { path })
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                Err(lock_conflict_message(&path))
            }
            Err(e) => Err(format!("수집 잠금 파일 생성 실패: {e}")),
        }
    }

    pub fn load_done(&self) -> BTreeSet<(String, String)> {
        let mut set = BTreeSet::new();
        let p = self.path("queries_done.jsonl");
        let Ok(f) = File::open(&p) else {
            return set;
        };
        let mut rd = BufReader::new(f);
        let mut raw = Vec::new();
        let mut bad = 0usize;
        loop {
            raw.clear();
            match rd.read_until(b'\n', &mut raw) {
                Ok(0) => break,
                Ok(_) => {}
                Err(_) => {
                    bad += 1;
                    break;
                }
            }
            let Ok(line) = std::str::from_utf8(&raw) else {
                bad += 1;
                continue;
            };
            if line.trim().is_empty() {
                continue;
            }
            let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
                bad += 1;
                continue;
            };
            if let (Some(t), Some(q)) = (
                v.get("target").and_then(|x| x.as_str()),
                v.get("query").and_then(|x| x.as_str()),
            ) {
                set.insert((t.to_string(), q.to_string()));
            }
        }
        if bad > 0 {
            eprintln!("[klaw-kb] 경고: queries_done.jsonl 손상 줄 {bad}건 건너뜀");
        }
        set
    }

    /// 이어받기 기록을 모두 지우고, 기존 수집 파일은 `*.prev` 로 옮긴다.
    ///
    /// `--refresh` 는 옛 수집 레코드가 게이트에 다시 들어가지 않게 한다. 원본은 지우지 않고
    /// 마지막 한 세대만 `.prev` 로 남긴다 (#756).
    pub fn reset_collected(&self) -> Result<Vec<String>, String> {
        let mut moved = Vec::new();
        for name in COLLECTED_FILES {
            let src = self.path(name);
            if !src.exists() {
                continue;
            }
            let dst = self.path(&format!("{name}.prev"));
            if dst.exists() {
                fs::remove_file(&dst)
                    .map_err(|e| format!("이전 세대 파일 삭제 실패 ({}): {e}", dst.display()))?;
            }
            fs::rename(&src, &dst).map_err(|e| {
                format!(
                    "기존 수집 파일을 {} 로 옮기지 못했습니다: {e}",
                    dst.display()
                )
            })?;
            moved.push(name.to_string());
        }
        Ok(moved)
    }

    /// 개행으로 끝나지 않은 마지막 줄에 새 레코드가 붙지 않도록 개행을 보충하고 덧붙인다.
    fn append_line(&self, name: &str, line: &str) -> Result<(), String> {
        let p = self.path(name);
        let mut f = OpenOptions::new()
            .create(true)
            .read(true)
            .append(true)
            .open(&p)
            .map_err(|e| format!("{name} 열기 실패: {e}"))?;
        let len = f
            .metadata()
            .map_err(|e| format!("{name} 메타데이터 실패: {e}"))?
            .len();
        if len > 0 {
            f.seek(SeekFrom::End(-1))
                .map_err(|e| format!("{name} 위치 이동 실패: {e}"))?;
            let mut b = [0u8; 1];
            f.read_exact(&mut b)
                .map_err(|e| format!("{name} 마지막 바이트 읽기 실패: {e}"))?;
            if b[0] != b'\n' {
                f.write_all(b"\n")
                    .map_err(|e| format!("{name} 개행 보충 실패: {e}"))?;
            }
        }
        f.write_all(line.as_bytes())
            .map_err(|e| format!("{name} 쓰기 실패: {e}"))?;
        f.write_all(b"\n")
            .map_err(|e| format!("{name} 쓰기 실패: {e}"))?;
        f.sync_data()
            .map_err(|e| format!("{name} 동기화 실패: {e}"))
    }

    pub fn mark_done(&self, target: &str, query: &str, count: usize) -> Result<(), String> {
        let line = serde_json::json!({
            "target": target,
            "query": query,
            "count": count,
        });
        self.append_line("queries_done.jsonl", &line.to_string())
    }

    pub fn append_failed(&self, target: &str, query: &str, err: &str) -> Result<(), String> {
        let line = serde_json::json!({
            "target": target,
            "query": query,
            "error": err,
        });
        self.append_line("failed.jsonl", &line.to_string())
    }

    pub fn append_jsonl<T: Serialize>(&self, name: &str, items: &[T]) -> Result<(), String> {
        if items.is_empty() {
            return Ok(());
        }
        let mut data = String::new();
        for item in items {
            let line =
                serde_json::to_string(item).map_err(|e| format!("{name} 직렬화 실패: {e}"))?;
            data.push_str(&line);
            data.push('\n');
        }
        self.append_line(name, data.trim_end_matches('\n'))
    }

    /// JSONL 을 읽어 정렬된 목록으로 돌려준다.
    ///
    /// 파일이 없으면 빈 목록이지만, 권한 오류·디렉터리처럼 다른 열기 실패는 빈 목록으로
    /// 감추지 않고 오류로 돌려준다 (#756).
    pub fn read_jsonl_sorted<T: DeserializeOwned + Ord>(
        &self,
        name: &str,
    ) -> Result<Vec<T>, String> {
        let p = self.path(name);
        let f = match File::open(&p) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(format!("{name} 열기 실패: {e}")),
        };
        let mut set = BTreeSet::new();
        let mut bad = 0usize;
        let mut rd = BufReader::new(f);
        let mut raw = Vec::new();
        loop {
            raw.clear();
            match rd.read_until(b'\n', &mut raw) {
                Ok(0) => break,
                Ok(_) => {}
                Err(e) => return Err(format!("{name} 읽기 실패: {e}")),
            }
            let Ok(line) = std::str::from_utf8(&raw) else {
                bad += 1;
                continue;
            };
            if line.trim().is_empty() {
                continue;
            }
            match serde_json::from_str::<T>(line) {
                Ok(item) => {
                    set.insert(item);
                }
                Err(_) => bad += 1,
            }
        }
        if bad > 0 {
            eprintln!("[klaw-kb] 경고: {} 손상 JSONL 줄 {}건 건너뜀", name, bad);
        }
        Ok(set.into_iter().collect())
    }

    pub fn read_lstrm_ai(&self) -> Result<Vec<LegalTerm>, String> {
        self.read_jsonl_sorted("lstrm_ai.jsonl")
    }

    pub fn read_dlytrm(&self) -> Result<Vec<DailyTerm>, String> {
        self.read_jsonl_sorted("dlytrm.jsonl")
    }

    pub fn read_dlytrm_rlt(&self) -> Result<Vec<TermRelation>, String> {
        self.read_jsonl_sorted("dlytrm_rlt.jsonl")
    }

    pub fn read_lstrm_rlt(&self) -> Result<Vec<TermRelation>, String> {
        self.read_jsonl_sorted("lstrm_rlt.jsonl")
    }

    pub fn read_article_rlt(&self) -> Result<Vec<ArticleRelation>, String> {
        self.read_jsonl_sorted("article_rlt.jsonl")
    }

    /// JSONL 파일의 비어 있지 않은 줄 수(손상 줄 포함). 파일이 없으면 0.
    pub fn line_count(&self, name: &str) -> u64 {
        let p = self.path(name);
        let Ok(f) = File::open(&p) else {
            return 0;
        };
        let mut rd = BufReader::new(f);
        let mut raw = Vec::new();
        let mut n = 0u64;
        loop {
            raw.clear();
            match rd.read_until(b'\n', &mut raw) {
                Ok(0) => break,
                Ok(_) => {
                    if !raw.iter().all(u8::is_ascii_whitespace) {
                        n += 1;
                    }
                }
                Err(_) => break,
            }
        }
        n
    }

    pub fn write_manifest(&self) -> Result<(), String> {
        let lstrm = self.read_lstrm_ai()?.len();
        let dlytrm = self.read_dlytrm()?.len();
        let dly_rlt = self.read_dlytrm_rlt()?.len();
        let ls_rlt = self.read_lstrm_rlt()?.len();
        let art_rlt = self.read_article_rlt()?.len();
        let manifest = serde_json::json!({
            "version": 2,
            "counts": {
                "lstrm_ai": lstrm,
                "dlytrm": dlytrm,
                "dlytrm_rlt": dly_rlt,
                "lstrm_rlt": ls_rlt,
                "article_rlt": art_rlt,
                "queries_done": self.line_count("queries_done.jsonl"),
                "failed": self.line_count("failed.jsonl"),
            }
        });
        // 동시 실행이 임시 파일 이름을 서로 덮지 않도록 프로세스별 이름을 쓴다.
        let tmp = self.path(&format!("manifest.json.{}.tmp", std::process::id()));
        let dst = self.path("manifest.json");
        let data = serde_json::to_string_pretty(&manifest)
            .map_err(|e| format!("manifest 직렬화 실패: {e}"))?;
        if let Err(e) = fs::write(&tmp, format!("{data}\n")) {
            let _ = fs::remove_file(&tmp);
            return Err(format!("manifest 임시 쓰기 실패: {e}"));
        }
        if let Err(e) = fs::rename(&tmp, &dst) {
            let _ = fs::remove_file(&tmp);
            return Err(format!("manifest 교체 실패: {e}"));
        }
        Ok(())
    }
}

/// 잠금 파일에 적힌 pid. 읽을 수 없거나 숫자가 아니면 `None`.
fn lock_owner_pid(path: &Path) -> Option<u32> {
    fs::read_to_string(path).ok()?.trim().parse().ok()
}

/// pid가 살아 있는지. `/proc`가 없는 플랫폼에서는 확인할 수 없어 `None`이다.
/// macOS 등 `/proc` 없는 Unix에서 살아 있는 과정을 끝난 것으로 안내하면
/// 사용자가 사용 중인 잠금을 지울 수 있어 Linux/Android로 좁힌다.
#[cfg(any(target_os = "linux", target_os = "android"))]
fn pid_alive(pid: u32) -> Option<bool> {
    // procfs가 마운트되지 않았으면 부재를 죽음으로 읽지 않는다.
    if !Path::new("/proc/self").exists() {
        return None;
    }
    Some(Path::new(&format!("/proc/{pid}")).exists())
}

#[cfg(not(any(target_os = "linux", target_os = "android")))]
fn pid_alive(_pid: u32) -> Option<bool> {
    None
}

fn lock_conflict_message(path: &Path) -> String {
    match lock_owner_pid(path) {
        Some(pid) if pid_alive(pid) == Some(false) => format!(
            "이전 수집 과정(pid {pid})이 끝났는데 잠금 파일이 남아 있습니다(잠금 파일: {}). \
             같은 캐시를 쓰는 과정이 없는지 확인한 뒤 잠금 파일을 지우고 다시 실행하세요.",
            path.display()
        ),
        Some(pid) => format!(
            "다른 수집 과정(pid {pid})이 이 캐시를 쓰고 있습니다(잠금 파일: {}). 끝난 뒤 다시 실행하세요.",
            path.display()
        ),
        None => format!(
            "다른 수집 과정이 이 캐시를 쓰고 있습니다(잠금 파일: {}). 끝난 뒤 다시 실행하세요.",
            path.display()
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_store(tag: &str) -> (PathBuf, KbStore) {
        let dir = std::env::temp_dir().join(format!(
            "klaw-kb-store-{tag}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = fs::remove_dir_all(&dir);
        let store = KbStore::open(&dir).expect("임시 저장소 열기");
        (dir, store)
    }

    #[test]
    fn lock_conflict_reports_owner_pid() {
        let (dir, store) = temp_store("conflict");
        let _lock = store.lock().expect("첫 잠금");
        let err = store.lock().err().expect("두 번째 잠금은 실패해야 한다");
        assert!(
            err.contains(&format!("pid {}", std::process::id())),
            "{err}"
        );
        drop(_lock);
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(any(target_os = "linux", target_os = "android"))]
    #[test]
    fn stale_lock_from_dead_pid_is_distinguished() {
        let (dir, store) = temp_store("stale");
        // pid 상한을 넘는 값이라 /proc에 있을 수 없다.
        fs::write(store.path(".klaw-kb.lock"), format!("{}\n", u32::MAX)).expect("잠금 파일 쓰기");
        let err = store.lock().err().expect("남은 잠금은 실패해야 한다");
        assert!(err.contains("남아 있습니다"), "{err}");
        assert!(err.contains("지우고 다시 실행"), "{err}");
        let _ = fs::remove_dir_all(&dir);
    }
}

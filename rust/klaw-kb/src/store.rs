//! 수집 캐시 저장소 (`--cache <DIR>`, 저장소 외부 전용) (#368).
//!
//! - 이어받기(`queries_done.jsonl`)를 지원해 중단 후 재실행 시 이미 조회한 `(target, query)`는 건너뛴다.
//! - 저장 시 `BTreeSet` 중복 제거·정렬 및 임시 파일 후 원자적 교체를 사용한다.
use crate::model::{ArticleRelation, DailyTerm, LegalTerm, TermRelation};
use serde::de::DeserializeOwned;
use serde::Serialize;
use std::collections::BTreeSet;
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct KbStore {
    root: PathBuf,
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
            return Err(format!("캐시 디렉터리가 존재하지 않습니다: {}", root.display()));
        }
        Ok(Self {
            root: root.to_path_buf(),
        })
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.root.join(name)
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

    pub fn mark_done(&self, target: &str, query: &str, count: usize) -> Result<(), String> {
        let p = self.path("queries_done.jsonl");
        let mut f = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&p)
            .map_err(|e| format!("queries_done 기록 실패: {e}"))?;
        let line = serde_json::json!({
            "target": target,
            "query": query,
            "count": count,
        });
        writeln!(f, "{line}").map_err(|e| format!("queries_done 쓰기 실패: {e}"))
    }

    pub fn append_failed(&self, target: &str, query: &str, err: &str) -> Result<(), String> {
        let p = self.path("failed.jsonl");
        let mut f = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&p)
            .map_err(|e| format!("failed.jsonl 기록 실패: {e}"))?;
        let line = serde_json::json!({
            "target": target,
            "query": query,
            "error": err,
        });
        writeln!(f, "{line}").map_err(|e| format!("failed.jsonl 쓰기 실패: {e}"))
    }

    pub fn append_jsonl<T: Serialize>(&self, name: &str, items: &[T]) -> Result<(), String> {
        if items.is_empty() {
            return Ok(());
        }
        let p = self.path(name);
        let f = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&p)
            .map_err(|e| format!("{name} 열기 실패: {e}"))?;
        let mut w = BufWriter::new(f);
        for item in items {
            let line = serde_json::to_string(item).map_err(|e| format!("{name} 직렬화 실패: {e}"))?;
            writeln!(w, "{line}").map_err(|e| format!("{name} 쓰기 실패: {e}"))?;
        }
        w.flush().map_err(|e| format!("{name} 플러시 실패: {e}"))
    }

    pub fn read_jsonl_sorted<T: DeserializeOwned + Ord>(&self, name: &str) -> Vec<T> {
        let p = self.path(name);
        let Ok(f) = File::open(&p) else {
            return Vec::new();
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
        set.into_iter().collect()
    }

    pub fn read_lstrm_ai(&self) -> Vec<LegalTerm> {
        self.read_jsonl_sorted("lstrm_ai.jsonl")
    }

    pub fn read_dlytrm(&self) -> Vec<DailyTerm> {
        self.read_jsonl_sorted("dlytrm.jsonl")
    }

    pub fn read_dlytrm_rlt(&self) -> Vec<TermRelation> {
        self.read_jsonl_sorted("dlytrm_rlt.jsonl")
    }

    pub fn read_lstrm_rlt(&self) -> Vec<TermRelation> {
        self.read_jsonl_sorted("lstrm_rlt.jsonl")
    }

    pub fn read_article_rlt(&self) -> Vec<ArticleRelation> {
        self.read_jsonl_sorted("article_rlt.jsonl")
    }

    pub fn write_manifest(&self) -> Result<(), String> {
        let lstrm = self.read_lstrm_ai().len();
        let dlytrm = self.read_dlytrm().len();
        let dly_rlt = self.read_dlytrm_rlt().len();
        let ls_rlt = self.read_lstrm_rlt().len();
        let art_rlt = self.read_article_rlt().len();
        let manifest = serde_json::json!({
            "version": 1,
            "counts": {
                "lstrm_ai": lstrm,
                "dlytrm": dlytrm,
                "dlytrm_rlt": dly_rlt,
                "lstrm_rlt": ls_rlt,
                "article_rlt": art_rlt,
            }
        });
        let tmp = self.path("manifest.json.tmp");
        let dst = self.path("manifest.json");
        let data = serde_json::to_string_pretty(&manifest)
            .map_err(|e| format!("manifest 직렬화 실패: {e}"))?;
        fs::write(&tmp, format!("{data}\n")).map_err(|e| format!("manifest 임시 쓰기 실패: {e}"))?;
        fs::rename(&tmp, &dst).map_err(|e| format!("manifest 교체 실패: {e}"))
    }
}

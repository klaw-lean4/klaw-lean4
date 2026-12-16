//! 명사구 캐시 공유 저장소 (#244).
//!
//! `ksem/knp.py` 의 `_Store` 와 같은 SQLite 파일·테이블(`kv(ns, k, v) WITHOUT ROWID`)을 쓴다.
//! 두 층으로 나눈다.
//! - 형태소 층(`rm<hash>`): `(body, n_refs, pfx)` → `{"u": [["N", "..."], ...] | null}`
//! - 문법 층(`rg<hash>`): `[["N", "..."], ...]` → `Res` JSON
//! 문법만 바뀌면 형태소 층 캐시는 그대로 쓰고 문법 층만 다시 계산한다.

use crate::kiwi::KIWI_LIB_VERSION;
use crate::np::{K, Res};
use rusqlite::{Connection, OptionalExtension, params};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::time::Duration;

const FLUSH_BATCH: usize = 512;

fn sha16(parts: &[&str]) -> String {
    let mut h = Sha256::new();
    for p in parts {
        h.update(p.as_bytes());
        h.update([0u8]);
    }
    let d = h.finalize();
    let mut s = String::with_capacity(16);
    for b in &d[..8] {
        use std::fmt::Write;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

/// 형태소 층·문법 층 이름공간.
/// 형태소 층(`rm`)은 `// ── CYK` 앞쪽(단위 변환)과 `kiwi.rs`를 해시해 문법만 바뀌면 재사용한다.
/// 문법 층(`rg`)은 앞쪽의 `MAX_READINGS`·`Ir`·`K`·`np_key` 변경도 놓치지 않도록 `np.rs` 전체를 해시한다.
fn namespaces_for_src(model_path: &str, kiwi_src: &str, np_src: &str) -> (String, String) {
    let morph_src = match np_src.split_once("// ── CYK") {
        Some((a, _)) => a,
        None => np_src,
    };
    let morph = sha16(&["rmorph", KIWI_LIB_VERSION, model_path, kiwi_src, morph_src]);
    let gram = sha16(&["rgram", np_src]);
    (format!("rm{morph}"), format!("rg{gram}"))
}

pub fn namespaces(model_path: &str) -> (String, String) {
    namespaces_for_src(model_path, include_str!("kiwi.rs"), include_str!("np.rs"))
}

/// 공유 캐시 경로. `KLAW_KNP_CACHE` 가 있으면 그것(빈값/off/0/none 이면 끔),
/// 없으면 `XDG_CACHE_HOME` 또는 `$HOME/.cache` 아래 `klaw/knp.sqlite`.
pub fn default_store_path() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("KLAW_KNP_CACHE") {
        let trimmed = p.trim();
        let low = trimmed.to_ascii_lowercase();
        if matches!(low.as_str(), "" | "off" | "0" | "none") {
            return None;
        }
        return Some(PathBuf::from(trimmed));
    }
    if let Ok(xdg) = std::env::var("XDG_CACHE_HOME") {
        let trimmed = xdg.trim();
        if !trimmed.is_empty() {
            return Some(PathBuf::from(trimmed).join("klaw").join("knp.sqlite"));
        }
    }
    let home = std::env::var("HOME").ok()?;
    let trimmed = home.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(PathBuf::from(trimmed).join(".cache").join("klaw").join("knp.sqlite"))
}

pub struct Store {
    conn: Connection,
    ns_morph: String,
    ns_gram: String,
    pending: Vec<(String, String, String)>,
}

impl Store {
    pub fn open(path: &Path, model_path: &str) -> Result<Store, String> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
        }
        let conn = Connection::open(path).map_err(|e| e.to_string())?;
        conn.busy_timeout(Duration::from_secs(300)).map_err(|e| e.to_string())?;
        conn.execute_batch(
            "PRAGMA journal_mode=WAL;
             PRAGMA synchronous=NORMAL;
             CREATE TABLE IF NOT EXISTS kv (
                 ns TEXT NOT NULL,
                 k TEXT NOT NULL,
                 v TEXT NOT NULL,
                 PRIMARY KEY (ns, k)
             ) WITHOUT ROWID;",
        )
        .map_err(|e| e.to_string())?;
        let (ns_morph, ns_gram) = namespaces(model_path);
        Ok(Store { conn, ns_morph, ns_gram, pending: Vec::new() })
    }

    pub fn open_default(model_path: &str) -> Option<Store> {
        let path = default_store_path()?;
        match Store::open(&path, model_path) {
            Ok(s) => Some(s),
            Err(e) => {
                eprintln!("[주의] 명사구 캐시를 열 수 없어 캐시 없이 계산합니다: {e}");
                None
            }
        }
    }

    pub fn get_morph(&self, body: &str, n_refs: usize, pfx: &str) -> Option<Option<Vec<(K, String)>>> {
        let k = serde_json::to_string(&(body, n_refs, pfx)).ok()?;
        let v: String = self
            .conn
            .query_row("SELECT v FROM kv WHERE ns = ?1 AND k = ?2", params![&self.ns_morph, &k], |r| r.get(0))
            .optional()
            .ok()??;
        let val: serde_json::Value = serde_json::from_str(&v).ok()?;
        let u = val.get("u")?;
        if u.is_null() {
            return Some(None);
        }
        let arr = u.as_array()?;
        let mut out = Vec::with_capacity(arr.len());
        for item in arr {
            let pair = item.as_array()?;
            if pair.len() != 2 {
                return None;
            }
            let kind = K::from_str(pair[0].as_str()?)?;
            let text = pair[1].as_str()?.to_string();
            out.push((kind, text));
        }
        Some(Some(out))
    }

    pub fn put_morph(&mut self, body: &str, n_refs: usize, pfx: &str, units: &Option<Vec<(K, String)>>) {
        let Ok(k) = serde_json::to_string(&(body, n_refs, pfx)) else { return };
        let val = match units {
            None => serde_json::json!({"u": serde_json::Value::Null}),
            Some(us) => {
                let pairs: Vec<[&str; 2]> = us.iter().map(|(kind, s)| [kind.as_str(), s.as_str()]).collect();
                serde_json::json!({"u": pairs})
            }
        };
        let Ok(v) = serde_json::to_string(&val) else { return };
        self.pending.push((self.ns_morph.clone(), k, v));
        if self.pending.len() >= FLUSH_BATCH {
            let _ = self.flush();
        }
    }

    pub fn get_gram(&self, units: &[(K, String)]) -> Option<Res> {
        let pairs: Vec<[&str; 2]> = units.iter().map(|(kind, s)| [kind.as_str(), s.as_str()]).collect();
        let k = serde_json::to_string(&pairs).ok()?;
        let v: String = self
            .conn
            .query_row("SELECT v FROM kv WHERE ns = ?1 AND k = ?2", params![&self.ns_gram, &k], |r| r.get(0))
            .optional()
            .ok()??;
        let val: serde_json::Value = serde_json::from_str(&v).ok()?;
        Res::from_json(&val)
    }

    pub fn put_gram(&mut self, units: &[(K, String)], res: &Res) {
        let pairs: Vec<[&str; 2]> = units.iter().map(|(kind, s)| [kind.as_str(), s.as_str()]).collect();
        let Ok(k) = serde_json::to_string(&pairs) else { return };
        let Ok(v) = serde_json::to_string(&res.to_json()) else { return };
        self.pending.push((self.ns_gram.clone(), k, v));
        if self.pending.len() >= FLUSH_BATCH {
            let _ = self.flush();
        }
    }

    pub fn flush(&mut self) -> Result<usize, String> {
        if self.pending.is_empty() {
            return Ok(0);
        }
        let n = self.pending.len();
        self.conn.execute_batch("BEGIN IMMEDIATE").map_err(|e| e.to_string())?;
        let res = (|| -> Result<(), rusqlite::Error> {
            let mut stmt = self.conn.prepare_cached("INSERT OR IGNORE INTO kv (ns, k, v) VALUES (?1, ?2, ?3)")?;
            for (ns, k, v) in &self.pending {
                stmt.execute(params![ns, k, v])?;
            }
            Ok(())
        })();
        match res {
            Ok(()) => {
                self.conn.execute_batch("COMMIT").map_err(|e| {
                    let _ = self.conn.execute_batch("ROLLBACK");
                    e.to_string()
                })?;
                self.pending.clear();
                Ok(n)
            }
            Err(e) => {
                let _ = self.conn.execute_batch("ROLLBACK");
                Err(e.to_string())
            }
        }
    }
}

impl Drop for Store {
    fn drop(&mut self) {
        let _ = self.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::np::{Ir, gram_only};

    #[test]
    fn roundtrip_two_layer_sqlite() {
        let dir = std::env::temp_dir().join(format!("klaw_knp_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let db = dir.join("knp.sqlite");
        let units = vec![(K::N, "국세청장".to_string()), (K::Gen, "의".to_string()), (K::N, "승인".to_string())];
        let res = gram_only(&units);
        assert!(res.ok);
        {
            let mut st = Store::open(&db, "test-model").unwrap();
            assert!(st.get_morph("국세청장의 승인", 0, "Qref").is_none());
            st.put_morph("국세청장의 승인", 0, "Qref", &Some(units.clone()));
            st.put_gram(&units, &res);
            assert_eq!(st.flush().unwrap(), 2);
        }
        {
            let st = Store::open(&db, "test-model").unwrap();
            let got_m = st.get_morph("국세청장의 승인", 0, "Qref").unwrap().unwrap();
            assert_eq!(got_m, units);
            let got_g = st.get_gram(&units).unwrap();
            assert_eq!(got_g, res);
            assert_eq!(got_g.readings[0], Ir::D(vec![
                ("head".into(), Ir::S("승인".into())),
                ("gen".into(), Ir::L(vec![Ir::D(vec![("head".into(), Ir::S("국세청장".into()))])])),
            ]));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn namespaces_cover_front_constants_and_keep_morph_on_cyk_change() {
        let np_src = include_str!("np.rs");
        let kiwi_src = include_str!("kiwi.rs");
        assert!(np_src.contains("MAX_READINGS: usize = 8"));
        assert!(np_src.contains("// ── CYK"));

        let (m0, g0) = namespaces_for_src("m", kiwi_src, np_src);
        let np_max_changed = np_src.replacen("MAX_READINGS: usize = 8", "MAX_READINGS: usize = 16", 1);
        let (m1, g1) = namespaces_for_src("m", kiwi_src, &np_max_changed);
        assert_ne!(g0, g1, "MAX_READINGS 변경은 문법 층 이름공간을 바꿔야 함");
        assert_ne!(m0, m1);

        let np_cyk_changed = format!("{np_src}\n// cyk-only change\n");
        let (m2, g2) = namespaces_for_src("m", kiwi_src, &np_cyk_changed);
        assert_eq!(m0, m2, "CYK 뒤쪽 변경은 형태소 층 이름공간을 유지해야 함");
        assert_ne!(g0, g2, "CYK 뒤쪽 변경은 문법 층 이름공간을 바꿔야 함");
    }
}

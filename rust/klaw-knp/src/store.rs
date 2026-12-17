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

fn hash_file_sha16(p: &Path) -> Option<String> {
    use std::io::Read;
    let mut f = std::fs::File::open(p).ok()?;
    let mut h = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    let d = h.finalize();
    let mut s = String::with_capacity(16);
    for b in &d[..8] {
        use std::fmt::Write;
        let _ = write!(&mut s, "{b:02x}");
    }
    Some(s)
}

fn collect_model_entries(
    base: &Path,
    dir: &Path,
    depth: usize,
    out: &mut Vec<(String, u64, u128, String)>,
) {
    if depth > 8 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for ent_res in rd {
        let Ok(e) = ent_res else {
            out.push((format!("__read_err_{depth}"), 0, 0, "err".to_string()));
            continue;
        };
        let p = e.path();
        let rel = p
            .strip_prefix(base)
            .unwrap_or(&p)
            .to_string_lossy()
            .replace('\\', "/");
        match std::fs::metadata(&p) {
            Ok(emd) if emd.is_dir() => {
                // 디렉터리 심볼릭 링크 순환 방지를 위해 심볼릭 링크 디렉터리는 메타데이터만 기록한다.
                let is_symlink = std::fs::symlink_metadata(&p)
                    .map(|m| m.file_type().is_symlink())
                    .unwrap_or(false);
                if is_symlink {
                    out.push((rel, 0, 0, "dir_symlink".to_string()));
                } else {
                    collect_model_entries(base, &p, depth + 1, out);
                }
            }
            Ok(emd) if emd.is_file() => {
                let mtime = emd
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| d.as_nanos())
                    .unwrap_or(0);
                let digest = hash_file_sha16(&p).unwrap_or_else(|| "io_err".to_string());
                out.push((rel, emd.len(), mtime, digest));
            }
            _ => {
                out.push((rel, 0, 0, "broken".to_string()));
            }
        }
    }
}

fn model_fingerprint(model_path: &str) -> String {
    let p = Path::new(model_path);
    let Ok(md) = std::fs::metadata(p) else {
        return model_path.to_string();
    };
    if md.is_file() {
        let mtime = md
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let digest = hash_file_sha16(p).unwrap_or_else(|| "io_err".to_string());
        return format!("{model_path}:f:{}:{mtime}:{digest}", md.len());
    }
    let mut entries = Vec::new();
    collect_model_entries(p, p, 0, &mut entries);
    if entries.is_empty() {
        return model_path.to_string();
    }
    entries.sort();
    let mut fp = format!("{model_path}:d");
    for (n, len, mt, dg) in entries {
        fp.push_str(&format!("|{n}:{len}:{mt}:{dg}"));
    }
    fp
}

pub fn namespaces(model_path: &str) -> (String, String) {
    let fp = model_fingerprint(model_path);
    namespaces_for_src(&fp, include_str!("kiwi.rs"), include_str!("np.rs"))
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

    fn lookup_raw(&self, ns: &str, k: &str) -> Option<String> {
        if let Some((_, _, v)) = self
            .pending
            .iter()
            .rev()
            .find(|(pns, pk, _)| pns == ns && pk == k)
        {
            return Some(v.clone());
        }
        self.conn
            .query_row("SELECT v FROM kv WHERE ns = ?1 AND k = ?2", params![ns, k], |r| r.get(0))
            .optional()
            .ok()?
    }

    pub fn get_morph(&self, body: &str, n_refs: usize, pfx: &str) -> Option<Option<Vec<(K, String)>>> {
        let k = serde_json::to_string(&(body, n_refs, pfx)).ok()?;
        let v = self.lookup_raw(&self.ns_morph, &k)?;
        let val: serde_json::Value = serde_json::from_str(&v).ok()?;
        let u = val.get("u")?;
        if u.is_null() {
            return Some(None);
        }
        let arr = u.as_array()?;
        if arr.is_empty() && !body.trim().is_empty() {
            return None;
        }
        let mut out = Vec::with_capacity(arr.len());
        for item in arr {
            let pair = item.as_array()?;
            if pair.len() != 2 {
                return None;
            }
            let kind = K::from_str(pair[0].as_str()?)?;
            let text = pair[1].as_str()?.to_string();
            if kind == K::V || text.is_empty() {
                return None;
            }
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
        let v = self.lookup_raw(&self.ns_gram, &k)?;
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
            let mut stmt = self.conn.prepare_cached("INSERT OR REPLACE INTO kv (ns, k, v) VALUES (?1, ?2, ?3)")?;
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

    #[test]
    fn word_internal_gakho_impossible_cache_and_cache_replacement_regressions() {
        use crate::np::template_of;
        let (body, refs, _) = template_of("삼각호수에 관한 사항");
        assert!(refs.is_empty(), "단어 내부 각호가 인용으로 오인되면 안 됨: body={body}, refs={refs:?}");
        assert_eq!(body, "삼각호수에 관한 사항");

        let (body_ok, refs_ok, _) = template_of("다음 각 호의 어느 하나에 해당하는 사항");
        assert_eq!(refs_ok, vec!["다음 각 호".to_string()]);
        assert!(body_ok.contains("Qrefa"));

        let impossible = serde_json::json!({
            "ok": true,
            "readings": [],
            "heads": [],
            "truncated": false
        });
        assert!(Res::from_json(&impossible).is_none(), "readings 0건 ok=true 캐시는 거부되어야 함");

        let dir = std::env::temp_dir().join(format!("klaw_knp_614_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let db = dir.join("knp.sqlite");
        let units = vec![(K::N, "위원장".to_string()), (K::Gen, "의".to_string()), (K::N, "지명".to_string())];
        let valid_res = gram_only(&units);
        assert!(valid_res.ok);

        {
            let st = Store::open(&db, "test-model-614").unwrap();
            let k_gram = serde_json::to_string(&vec![["N", "위원장"], ["GEN", "의"], ["N", "지명"]]).unwrap();
            st.conn
                .execute(
                    "INSERT INTO kv (ns, k, v) VALUES (?1, ?2, ?3)",
                    params![&st.ns_gram, &k_gram, &impossible.to_string()],
                )
                .unwrap();
            let k_morph = serde_json::to_string(&("위원장의 지명", 0usize, "Qref")).unwrap();
            st.conn
                .execute(
                    "INSERT INTO kv (ns, k, v) VALUES (?1, ?2, ?3)",
                    params![&st.ns_morph, &k_morph, r#"{"u":[["V","지명하다"]]}"#],
                )
                .unwrap();
        }
        {
            let mut st = Store::open(&db, "test-model-614").unwrap();
            assert!(st.get_gram(&units).is_none(), "불가능한 문법 캐시는 무효 처리되어야 함");
            assert!(st.get_morph("위원장의 지명", 0, "Qref").is_none(), "불가능한 형태소 캐시는 무효 처리되어야 함");
            st.put_gram(&units, &valid_res);
            st.put_morph("위원장의 지명", 0, "Qref", &Some(units.clone()));
            st.flush().unwrap();
        }
        {
            let st = Store::open(&db, "test-model-614").unwrap();
            assert_eq!(st.get_gram(&units), Some(valid_res), "잘못된 문법 캐시가 새 값으로 교체되어야 함");
            assert_eq!(st.get_morph("위원장의 지명", 0, "Qref"), Some(Some(units)), "잘못된 형태소 캐시가 새 값으로 교체되어야 함");
        }

        // 하위 디렉터리 모델 파일 변경 및 동일 크기·동일 mtime 내용 교체 시에도 이름공간이 갱신되어야 함
        let mdir = dir.join("kiwi_model");
        std::fs::create_dir_all(mdir.join("sub")).unwrap();
        let sub_f = mdir.join("sub/dict.bin");
        std::fs::write(&sub_f, b"AAAA").unwrap();
        let fixed_time = std::fs::FileTimes::new().set_modified(std::time::UNIX_EPOCH + Duration::from_secs(1_700_000_000));
        std::fs::File::options().write(true).open(&sub_f).unwrap().set_times(fixed_time).unwrap();
        let (ns_m1, _) = namespaces(mdir.to_str().unwrap());

        std::fs::write(&sub_f, b"BBBB").unwrap(); // 동일 길이(4바이트) + 동일 mtime 복원
        std::fs::File::options().write(true).open(&sub_f).unwrap().set_times(fixed_time).unwrap();
        let (ns_m2, _) = namespaces(mdir.to_str().unwrap());
        assert_ne!(ns_m1, ns_m2, "하위 디렉터리 파일 내용이 동일 크기·동일 mtime 으로 교체되어도 이름공간이 달라져야 함");

        let _ = std::fs::remove_dir_all(&dir);
    }
}

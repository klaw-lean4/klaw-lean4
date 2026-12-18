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
    seen: &mut std::collections::HashSet<PathBuf>,
) {
    // 깊이 상한은 스택을 지키기 위한 안전장치일 뿐이다. 지문은 실제 폴더 깊이만큼 내려간다.
    // 상한에 걸리면 표식을 남겨, 다 보지 못한 지문이 깊은 파일까지 본 지문과 같아지지 않게 한다.
    let rel = dir.strip_prefix(base).unwrap_or(dir).to_string_lossy().replace('\\', "/");
    if depth > 256 {
        out.push((format!("{rel}/__depth_cap"), 0, 0, "depth_cap".to_string()));
        return;
    }
    let rd = match std::fs::read_dir(dir) {
        Ok(r) => r,
        Err(e) => {
            // 읽지 못한 폴더도 지문에 남긴다. 빼면 그 안의 파일이 바뀜을 지문이 놓진다.
            out.push((rel, 0, 0, format!("dir_err:{:?}", e.kind())));
            return;
        }
    };
    let mut n_ent = 0usize;
    for ent_res in rd {
        n_ent += 1;
        let e = match ent_res {
            Ok(e) => e,
            Err(err) => {
                out.push((format!("{rel}/__entry_err_{n_ent}"), 0, 0, format!("entry_err:{:?}", err.kind())));
                continue;
            }
        };
        let p = e.path();
        let erel = e_ref_join(&rel, &p);
        let lm = match std::fs::symlink_metadata(&p) {
            Ok(m) => m,
            Err(err) => {
                out.push((erel, 0, 0, format!("stat_err:{:?}", err.kind())));
                continue;
            }
        };
        let is_link = lm.file_type().is_symlink();
        let md = std::fs::metadata(&p); // 링크는 대상 메타데이터
        if is_link {
            let target = std::fs::read_link(&p)
                .map(|t| t.to_string_lossy().replace('\\', "/"))
                .unwrap_or_else(|_| "?".to_string());
            match &md {
                Ok(emd) if emd.is_dir() => {
                    // 링크 디렉터리 이름만 기록하면 대상을 바꿔도 지문이 같다. 대상을 풀어 안까지 본다.
                    match std::fs::canonicalize(&p) {
                        Ok(c) => {
                            if seen.insert(c) {
                                out.push((erel, 0, 0, format!("dir_link:{target}")));
                                collect_model_entries(base, &p, depth + 1, out, seen);
                            } else {
                                out.push((erel, 0, 0, format!("dir_link_loop:{target}")));
                            }
                        }
                        _ => out.push((erel, 0, 0, format!("dir_link_err:{target}"))),
                    }
                    continue;
                }
                Ok(emd) if emd.is_file() => {
                    let mtime = file_mtime(&emd);
                    let digest = hash_file_sha16(&p).unwrap_or_else(|| "io_err".to_string());
                    out.push((erel.clone(), emd.len(), mtime, digest));
                    out.push((erel, 0, 0, format!("file_link:{target}")));
                    continue;
                }
                _ => {
                    out.push((erel, 0, 0, "broken".to_string()));
                    continue;
                }
            }
        }
        match md {
            Ok(emd) if emd.is_dir() => match std::fs::canonicalize(&p) {
                Ok(c) => {
                    if seen.insert(c) {
                        collect_model_entries(base, &p, depth + 1, out, seen);
                    } else {
                        out.push((erel, 0, 0, "dir_loop".to_string()));
                    }
                }
                _ => collect_model_entries(base, &p, depth + 1, out, seen),
            },
            Ok(emd) if emd.is_file() => {
                let mtime = file_mtime(&emd);
                let digest = hash_file_sha16(&p).unwrap_or_else(|| "io_err".to_string());
                out.push((erel, emd.len(), mtime, digest));
            }
            _ => out.push((erel, 0, 0, "broken".to_string())),
        }
    }
    if n_ent == 0 {
        // 빈 폴더도 지문에 남긴다(예전에는 아무 것도 남지 않았다).
        out.push((format!("{rel}/__empty"), 0, 0, "empty_dir".to_string()));
    }
}

fn e_ref_join(rel_dir: &str, p: &Path) -> String {
    let name = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    if rel_dir.is_empty() {
        name
    } else {
        format!("{rel_dir}/{name}")
    }
}

fn file_mtime(md: &std::fs::Metadata) -> u128 {
    md.modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0)
}

fn model_fingerprint(model_path: &str) -> String {
    let p = Path::new(model_path);
    let Ok(md) = std::fs::metadata(p) else {
        return model_path.to_string();
    };
    if md.is_file() {
        let mtime = file_mtime(&md);
        let digest = hash_file_sha16(p).unwrap_or_else(|| "io_err".to_string());
        return format!("{model_path}:f:{}:{mtime}:{digest}", md.len());
    }
    let mut entries = Vec::new();
    let mut seen = std::collections::HashSet::new();
    if let Ok(c) = std::fs::canonicalize(p) {
        seen.insert(c);
    }
    collect_model_entries(p, p, 0, &mut entries, &mut seen);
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
    default_store_path_for(
        std::env::var("KLAW_KNP_CACHE").ok().as_deref(),
        std::env::var("XDG_CACHE_HOME").ok().as_deref(),
        std::env::var("HOME").ok().as_deref(),
    )
}

/// `default_store_path` 의 환경변수 없는 계산. 상대 `XDG_CACHE_HOME` 은 XDG 규격대로 무시한다.
pub fn default_store_path_for(
    knp_cache: Option<&str>,
    xdg: Option<&str>,
    home: Option<&str>,
) -> Option<PathBuf> {
    if let Some(p) = knp_cache {
        let trimmed = p.trim();
        let low = trimmed.to_ascii_lowercase();
        if matches!(low.as_str(), "" | "off" | "0" | "none") {
            return None;
        }
        return Some(PathBuf::from(trimmed));
    }
    if let Some(xdg) = xdg {
        let trimmed = xdg.trim();
        // XDG 규격: 상대 경로는 무시한다. 그대로 쓰면 작업 디렉터리에 따라 캐시 위치가 달라진다.
        if !trimmed.is_empty() && Path::new(trimmed).is_absolute() {
            return Some(PathBuf::from(trimmed).join("klaw").join("knp.sqlite"));
        }
    }
    let home = home?;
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
    /// 캐시를 더 쓰지 않게 된 까닭(스키마 불일치·쓰기 실패 등). 한 번만 알리고 이후 입출력을 건너뛴다.
    broken: Option<String>,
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
        Ok(Store { conn, ns_morph, ns_gram, pending: Vec::new(), broken: None })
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

    fn degrade(&mut self, why: String) {
        if self.broken.is_none() {
            eprintln!("[주의] 명사구 캐시를 더 쓰지 않습니다: {why}");
            self.broken = Some(why);
        }
        self.pending.clear();
    }

    /// 캐시를 쓰지 않는 상태인가(스키마 불일치·조회·쓰기 실패).
    pub fn degraded(&self) -> bool {
        self.broken.is_some()
    }

    /// 아직 저장하지 않은 건수. 실패한 뒤에 상한을 넘겨 쌓이지 않는지 시험에 쓴다.
    pub fn pending_len(&self) -> usize {
        self.pending.len()
    }

    fn lookup_raw(&mut self, ns: &str, k: &str) -> Option<String> {
        if self.broken.is_some() {
            return None;
        }
        if let Some((_, _, v)) = self
            .pending
            .iter()
            .rev()
            .find(|(pns, pk, _)| pns == ns && pk == k)
        {
            return Some(v.clone());
        }
        // 조회 오류를 `None`(캐시 없음)으로 접으면 스키마가 다른 캐시에서 매번 조용히 다시 계산하고
        // 넣기는 계속 실패한다. 오류를 드러내고 캐시를 끊는다(#755).
        match self
            .conn
            .query_row("SELECT v FROM kv WHERE ns = ?1 AND k = ?2", params![ns, k], |r| r.get(0))
            .optional()
        {
            Ok(v) => v,
            Err(e) => {
                self.degrade(format!("캐시 조회 실패({e})"));
                None
            }
        }
    }

    pub fn get_morph(&mut self, body: &str, n_refs: usize, pfx: &str) -> Option<Option<Vec<(K, String)>>> {
        let k = serde_json::to_string(&(body, n_refs, pfx)).ok()?;
        let v = self.lookup_raw(&self.ns_morph.clone(), &k)?;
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
        // 열쇠는 같은데 내용이 본문과 다른 값(다른 판·다른 도구가 쓴 캐시)은 무효로 본다.
        if !crate::np::units_match_body(&out, body, n_refs, pfx) {
            return None;
        }
        Some(Some(out))
    }

    pub fn put_morph(&mut self, body: &str, n_refs: usize, pfx: &str, units: &Option<Vec<(K, String)>>) {
        if self.broken.is_some() {
            return;
        }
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
            self.flush_or_degrade();
        }
    }

    pub fn get_gram(&mut self, units: &[(K, String)]) -> Option<Res> {
        let pairs: Vec<[&str; 2]> = units.iter().map(|(kind, s)| [kind.as_str(), s.as_str()]).collect();
        let k = serde_json::to_string(&pairs).ok()?;
        let v = self.lookup_raw(&self.ns_gram.clone(), &k)?;
        let val: serde_json::Value = serde_json::from_str(&v).ok()?;
        let res = Res::from_json(&val)?;
        // 단위와 대응하지 않는 결과(다른 단위의 결과·무관한 명사구)는 무효로 본다.
        if res.ok && !crate::np::readings_match_units(units, &res.readings) {
            return None;
        }
        Some(res)
    }

    pub fn put_gram(&mut self, units: &[(K, String)], res: &Res) {
        if self.broken.is_some() {
            return;
        }
        let pairs: Vec<[&str; 2]> = units.iter().map(|(kind, s)| [kind.as_str(), s.as_str()]).collect();
        let Ok(k) = serde_json::to_string(&pairs) else { return };
        let Ok(v) = serde_json::to_string(&res.to_json()) else { return };
        self.pending.push((self.ns_gram.clone(), k, v));
        if self.pending.len() >= FLUSH_BATCH {
            self.flush_or_degrade();
        }
    }

    fn flush_or_degrade(&mut self) -> usize {
        match self.flush() {
            Ok(n) => n,
            Err(e) => {
                self.degrade(format!("캐시 쓰기 실패({e})"));
                0
            }
        }
    }

    /// 아직 저장하지 않은 값을 한 트랜잭션으로 넣는다. 실패하면 pending 을 비워
    /// 상한을 넘겨 쌓이지 않게 한다(예전에는 실패한 값을 그대로 두어 다시 시도하며 무한히 늘었다).
    pub fn flush(&mut self) -> Result<usize, String> {
        if self.pending.is_empty() {
            return Ok(0);
        }
        let n = self.pending.len();
        let r = self.flush_inner();
        if r.is_err() {
            self.pending.clear();
        }
        r.map(|_| n)
    }

    fn flush_inner(&mut self) -> Result<(), String> {
        self.conn.execute_batch("BEGIN IMMEDIATE").map_err(|e| e.to_string())?;
        let res = (|| -> Result<(), rusqlite::Error> {
            let mut stmt = self.conn.prepare_cached("INSERT OR REPLACE INTO kv (ns, k, v) VALUES (?1, ?2, ?3)")?;
            for (ns, k, v) in &self.pending {
                stmt.execute(params![ns, k, v])?;
            }
            Ok(())
        })();
        match res {
            Ok(()) => match self.conn.execute_batch("COMMIT") {
                Ok(()) => Ok(()),
                Err(e) => {
                    let _ = self.conn.execute_batch("ROLLBACK");
                    Err(e.to_string())
                }
            },
            Err(e) => {
                let _ = self.conn.execute_batch("ROLLBACK");
                Err(e.to_string())
            }
        }
    }
}

impl Drop for Store {
    fn drop(&mut self) {
        if self.pending.is_empty() {
            return;
        }
        let n = self.pending.len();
        if let Err(e) = self.flush() {
            eprintln!("[주의] 남은 명사구 캐시 {n}건을 저장하지 못했습니다: {e}");
        }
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
            let mut st = Store::open(&db, "test-model").unwrap();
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
            let mut st = Store::open(&db, "test-model-614").unwrap();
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

#[cfg(test)]
mod fix755_tests {
    use super::*;

    fn tmpdir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("klaw_knp_755_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn make_kv_table(db: &Path) {
        let conn = Connection::open(db).unwrap();
        conn.execute_batch(
            "CREATE TABLE kv (
                 ns TEXT NOT NULL,
                 k TEXT NOT NULL,
                 v TEXT NOT NULL,
                 PRIMARY KEY (ns, k)
             ) WITHOUT ROWID;",
        )
        .unwrap();
    }

    #[test]
    fn cache_values_unrelated_to_body_or_units_are_rejected() {
        let dir = tmpdir("mismatch");
        let db = dir.join("knp.sqlite");
        let model = "test-model-755";
        let (ns_m, ns_g) = namespaces(model);
        make_kv_table(&db);
        {
            let conn = Connection::open(&db).unwrap();
            let k_m = serde_json::to_string(&("국세청장의 승인", 0usize, "Qref")).unwrap();
            conn.execute(
                "INSERT INTO kv (ns, k, v) VALUES (?1, ?2, ?3)",
                params![ns_m, k_m, r#"{"u":[["N","위원장"]]}"#],
            )
            .unwrap();
            let k_g = serde_json::to_string(&vec![["N", "승인"]]).unwrap();
            conn.execute(
                "INSERT INTO kv (ns, k, v) VALUES (?1, ?2, ?3)",
                params![ns_g, k_g, r#"{"ok":true,"readings":[{"head":"위원장"}],"heads":[["위원장"]],"truncated":false}"#],
            )
            .unwrap();
        }
        let mut st = Store::open(&db, model).unwrap();
        assert!(
            st.get_morph("국세청장의 승인", 0, "Qref").is_none(),
            "본문과 무관한 형태소 캐시가 그대로 통과했습니다"
        );
        assert!(
            st.get_gram(&[(K::N, "승인".to_string())]).is_none(),
            "단위와 무관한 문법 캐시가 그대로 통과했습니다"
        );
        assert!(!st.degraded(), "내용 대조 실패는 캐시를 끊는 오류가 아니다");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cache_cap_and_duplicate_readings_are_rejected() {
        let dir = tmpdir("cap");
        let db = dir.join("knp.sqlite");
        make_kv_table(&db);
        let units = vec![(K::N, "승인".to_string())];
        let mut st = Store::open(&db, "test-model-755-cap").unwrap();
        let mut readings = Vec::new();
        for i in 0..(crate::np::MAX_READINGS + 1) {
            let t: Vec<&str> = std::iter::repeat("승인").take(i).collect();
            readings.push(serde_json::json!({"head": "승인", "t": t}));
        }
        let heads = vec![vec!["승인"]; readings.len()];
        let over = serde_json::json!({"ok": true, "readings": readings, "heads": heads, "truncated": false});
        let k = serde_json::to_string(&vec![["N", "승인"]]).unwrap();
        st.conn
            .execute(
                "INSERT OR REPLACE INTO kv (ns, k, v) VALUES (?1, ?2, ?3)",
                params![st.ns_gram.clone(), k, over.to_string()],
            )
            .unwrap();
        assert!(st.get_gram(&units).is_none(), "상한을 넘는 readings 캐시가 통과했습니다");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn wrong_schema_degrades_and_bounds_pending() {
        let dir = tmpdir("schema");
        let db = dir.join("knp.sqlite");
        {
            let conn = Connection::open(&db).unwrap();
            conn.execute_batch("CREATE TABLE kv (a TEXT)").unwrap();
        }
        let mut st = Store::open(&db, "test-model-755-schema").unwrap();
        for i in 0..2000 {
            st.put_morph(&format!("본문{i}"), 0, "Qref", &Some(vec![(K::N, "본문".to_string())]));
        }
        assert!(st.degraded(), "스키마가 다른 캐시에서 실패가 드러나지 않았습니다");
        assert!(
            st.pending_len() <= FLUSH_BATCH,
            "실패한 뒤 pending 이 상한을 넘겨 쌓였습니다: {}",
            st.pending_len()
        );
        assert!(st.get_morph("본문0", 0, "Qref").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn relative_xdg_cache_home_is_ignored() {
        assert_eq!(
            default_store_path_for(None, Some("rel/cache"), Some("/home/u")),
            Some(PathBuf::from("/home/u/.cache/klaw/knp.sqlite"))
        );
        assert_eq!(
            default_store_path_for(None, Some("/abs/cache"), Some("/home/u")),
            Some(PathBuf::from("/abs/cache/klaw/knp.sqlite"))
        );
        assert_eq!(default_store_path_for(Some("off"), Some("/abs/cache"), Some("/home/u")), None);
        assert_eq!(
            default_store_path_for(Some("cache.db"), None, None),
            Some(PathBuf::from("cache.db"))
        );
        assert_eq!(default_store_path_for(None, None, None), None);
    }

    #[test]
    fn model_fingerprint_covers_deep_files() {
        let dir = tmpdir("deep");
        let base = dir.join("model");
        let mut deep = base.clone();
        for i in 0..12 {
            deep = deep.join(format!("d{i}"));
        }
        std::fs::create_dir_all(&deep).unwrap();
        let f = deep.join("dict.bin");
        std::fs::write(&f, b"AAAA").unwrap();
        let fixed = std::fs::FileTimes::new().set_modified(std::time::UNIX_EPOCH + Duration::from_secs(1_700_000_000));
        std::fs::File::options().write(true).open(&f).unwrap().set_times(fixed).unwrap();
        let (m1, _) = namespaces(base.to_str().unwrap());

        std::fs::write(&f, b"BBBB").unwrap();
        std::fs::File::options().write(true).open(&f).unwrap().set_times(fixed).unwrap();
        let (m2, _) = namespaces(base.to_str().unwrap());
        assert_ne!(m1, m2, "깊은 폴더 파일 내용이 지문에 반영되지 않았습니다");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn model_fingerprint_records_empty_dirs() {
        let dir = tmpdir("empty");
        let base = dir.join("model");
        std::fs::create_dir_all(base.join("one")).unwrap();
        std::fs::write(base.join("dict.bin"), b"A").unwrap();
        let (m1, _) = namespaces(base.to_str().unwrap());
        std::fs::rename(base.join("one"), base.join("two")).unwrap();
        let (m2, _) = namespaces(base.to_str().unwrap());
        assert_ne!(m1, m2, "빈 폴더 이름이 지문에 남지 않았습니다");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn model_fingerprint_follows_dir_symlink_targets() {
        let dir = tmpdir("link");
        let target = dir.join("target");
        std::fs::create_dir_all(&target).unwrap();
        let f = target.join("dict.bin");
        std::fs::write(&f, b"AAAA").unwrap();
        let fixed = std::fs::FileTimes::new().set_modified(std::time::UNIX_EPOCH + Duration::from_secs(1_700_000_000));
        std::fs::File::options().write(true).open(&f).unwrap().set_times(fixed).unwrap();

        let base = dir.join("model");
        std::fs::create_dir_all(&base).unwrap();
        std::os::unix::fs::symlink(&target, base.join("link")).unwrap();
        let (m1, _) = namespaces(base.to_str().unwrap());

        std::fs::write(&f, b"BBBB").unwrap();
        std::fs::File::options().write(true).open(&f).unwrap().set_times(fixed).unwrap();
        let (m2, _) = namespaces(base.to_str().unwrap());
        assert_ne!(m1, m2, "링크 디렉터리 대상의 파일 내용이 지문에 반영되지 않았습니다");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn model_fingerprint_survives_dir_symlink_loop() {
        let dir = tmpdir("loop");
        let base = dir.join("model");
        std::fs::create_dir_all(base.join("sub")).unwrap();
        std::fs::write(base.join("sub/dict.bin"), b"A").unwrap();
        std::os::unix::fs::symlink(&base, base.join("sub/back")).unwrap();
        let (m1, _) = namespaces(base.to_str().unwrap());
        let (m2, _) = namespaces(base.to_str().unwrap());
        assert_eq!(m1, m2, "순환 링크에서 지문이 흔들립니다");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

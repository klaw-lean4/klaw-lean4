//! 명사구 캐시 공유 저장소 (#244).
//!
//! `ksem/knp.py` 의 `_Store` 와 같은 SQLite 파일·테이블(`kv(ns, k, v) WITHOUT ROWID`)을 쓴다.
//! 두 층으로 나눈다.
//! - 형태소 층(`rm<hash>`): `(body, n_refs, pfx)` → `{"u": [["N", "..."], ...] | null}`
//! - 문법 층(`rg<hash>`): `[["N", "..."], ...]` → `Res` JSON
//! 문법만 바뀌면 형태소 층 캐시는 그대로 쓰고 문법 층만 다시 계산한다.

use crate::kiwi::KIWI_LIB_VERSION;
use crate::np::{Res, K};
use rusqlite::{params, Connection, OptionalExtension};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::time::Duration;

const FLUSH_BATCH: usize = 512;
/// 공유 캐시 파일의 전체 행 수 상한. 넘으면 옛 이름공간(다른 판·다른 모델)의 행부터 지우고,
/// 그래도 넘으면 이 이름공간에서 열쇠가 작은 행부터 지운다. 캐시는 언제든 버릴 수 있는 값이다(#815).
const MAX_ROWS: i64 = 400_000;

fn sha16(parts: &[&str]) -> String {
    let d = sha_full(parts);
    d[..16].to_string()
}

/// 전체 SHA-256(hex). 파일 내용·값 지문에 쓴다. 앞 8바이트만 쓰면 서로 다른 내용이 같은 지문이
/// 될 수 있어(생일 한계) 캐시 이름공간이 다른 모델을 같은 판으로 보게 된다(#815).
fn sha_full(parts: &[&str]) -> String {
    let mut h = Sha256::new();
    for p in parts {
        h.update(p.as_bytes());
        h.update([0u8]);
    }
    let d = h.finalize();
    let mut s = String::with_capacity(64);
    for b in d {
        use std::fmt::Write;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

/// 캐시 값과 열쇠를 묶는 서명. 값만 보고 판단할 수 없는 것(다른 판·다른 도구가 쓴 값, 손상,
/// 단위 종류나 경계가 어긋난 값)을 배제한다. 이 서명이 맞으면 이 소스(이름공간에 해시됨)가
/// 그 열쇠로 쓴 값이므로, 단위 열과 본문의 대응은 이 판이 만들 때 이미 지켜졌다는 뜻이다.
/// 서명이 없거나 다르면 캐시 없음으로 보고 다시 계산한다(#815).
fn value_sig(ns: &str, k: &str, v: &str) -> String {
    sha_full(&["kv1", ns, k, v])
}

/// 저장된 값의 서명을 검사하고, 맞으면 파싱한 값(`sig` 칸을 뺀 것)을 돌려준다. 값에서 `sig` 칸을
/// 빼고 다시 적은 글자열로 서명을 계산해 견준다. 서명 칸은 언제나 마지막에 붙으므로(serde_json 의
/// 순서 보존) 다시 적은 글자열이 저장할 때의 글자열과 같다. 검사에서 파싱한 값을 함께 돌려줘
/// 적중 경로에서 같은 JSON 을 두 번 파싱하지 않는다.
fn verify_sig(ns: &str, k: &str, raw: &str) -> Option<serde_json::Value> {
    let Ok(serde_json::Value::Object(mut m)) = serde_json::from_str(raw) else {
        return None;
    };
    let Some(serde_json::Value::String(sig)) = m.remove("sig") else {
        return None;
    };
    let unsigned = serde_json::to_string(&serde_json::Value::Object(m.clone())).ok()?;
    if value_sig(ns, k, &unsigned) != sig {
        return None;
    }
    Some(serde_json::Value::Object(m))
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
    let mut s = String::with_capacity(64);
    for b in d {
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
    let rel = path_key(dir.strip_prefix(base).unwrap_or(dir));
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
                out.push((
                    format!("{rel}/__entry_err_{n_ent}"),
                    0,
                    0,
                    format!("entry_err:{:?}", err.kind()),
                ));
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
                .map(|t| path_key(&t))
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
    let name = p.file_name().map(name_key).unwrap_or_default();
    if rel_dir.is_empty() {
        name
    } else {
        format!("{rel_dir}/{name}")
    }
}

/// 이름 하나를 지문에 넣을 수 있는 글자열로 바꾼다. 손실 변환(`to_string_lossy`)은 서로 다른
/// 이름(비UTF-8 바이트, 역슬래시가 든 이름)을 같은 글자열로 만들고, 역슬래시를 `/` 로 바꾸면
/// 이름 속 글자와 폴더 경계가 구분되지 않는다. 그래서 지문이 다른 모델을 같은 판으로 본다(#815).
/// 안전한 ASCII 만 그대로 쓰고 나머지 바이트는 `%XX` 로 적어 경계를 확실히 한다.
fn name_key(s: &std::ffi::OsStr) -> String {
    let mut o = String::with_capacity(s.len());
    for &b in s.as_encoded_bytes() {
        match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'/' => {
                o.push(b as char)
            }
            _ => {
                use std::fmt::Write;
                let _ = write!(&mut o, "%{b:02x}");
            }
        }
    }
    o
}

fn path_key(p: &Path) -> String {
    let parts: Vec<String> = p.components().map(|c| name_key(c.as_os_str())).collect();
    parts.join("/")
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

/// `KLAW_KNP_CACHE` 의 끄는 값인가. 대소문자를 가리지 않는다(#903: `false` 가 상대 경로 `false` 가 됐다).
fn is_cache_off_token(s: &str) -> bool {
    matches!(
        s.to_ascii_lowercase().as_str(),
        "" | "off" | "0" | "none" | "false" | "no" | "n" | "f" | "disabled" | "disable"
    )
}

/// 공유 캐시 경로. `KLAW_KNP_CACHE` 가 있으면 그것(빈값/off/0/none/false 등이면 끔),
/// 없으면 `XDG_CACHE_HOME` 또는 `$HOME/.cache` 아래 `klaw/knp.sqlite`.
/// 환경변수 값은 UTF-8 이 아니어도 그대로 경로로 받는다(없는 것으로 보고 다른 곳에 쓰지 않는다).
pub fn default_store_path() -> Option<PathBuf> {
    if let Some(v) = std::env::var_os("KLAW_KNP_CACHE") {
        if let Some(s) = v.to_str() {
            if is_cache_off_token(s) {
                return None;
            }
            return Some(PathBuf::from(s));
        }
        return Some(PathBuf::from(v));
    }
    let xdg = std::env::var("XDG_CACHE_HOME").ok();
    let home = std::env::var("HOME").ok();
    default_store_path_for(None, xdg.as_deref(), home.as_deref())
}

/// `default_store_path` 의 환경변수 없는 계산.
/// - `KLAW_KNP_CACHE` 는 앞뒤 공백을 조용히 자르지 않는다. 자르면 사용자가 적은 경로와 다른 곳에
///   캐시를 쓰거나 반대로 꺼진 줄 모르게 된다(#815).
/// - 상대 경로 `XDG_CACHE_HOME` 은 XDG 규격대로 무시하고, 상대 경로 `HOME` 도 작업 디렉터리에 따라
///   캐시 위치가 달라지지 않게 받지 않는다(#815).
pub fn default_store_path_for(
    knp_cache: Option<&str>,
    xdg: Option<&str>,
    home: Option<&str>,
) -> Option<PathBuf> {
    if let Some(p) = knp_cache {
        if is_cache_off_token(p) {
            return None;
        }
        return Some(PathBuf::from(p));
    }
    if let Some(xdg) = xdg {
        // XDG 규격: 상대 경로는 무시한다. 그대로 쓰면 작업 디렉터리에 따라 캐시 위치가 달라진다.
        if !xdg.is_empty() && Path::new(xdg).is_absolute() {
            return Some(PathBuf::from(xdg).join("klaw").join("knp.sqlite"));
        }
    }
    let home = home?;
    if home.is_empty() || !Path::new(home).is_absolute() {
        return None;
    }
    Some(
        PathBuf::from(home)
            .join(".cache")
            .join("klaw")
            .join("knp.sqlite"),
    )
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
        conn.busy_timeout(Duration::from_secs(300))
            .map_err(|e| e.to_string())?;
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
        let mut st = Store {
            conn,
            ns_morph,
            ns_gram,
            pending: Vec::new(),
            broken: None,
        };
        // 옛 이름공간(다른 판·다른 모델)의 행이 영구히 남아 캐시 파일이 끝없이 자라고,
        // 지울 길이 없었다. 파일이 상한을 넘으면 이 자리에서 줄인다(#815).
        if let Err(e) = st.trim_rows() {
            st.degrade(format!("캐시 정리 실패({e})"));
        }
        Ok(st)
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
            .query_row(
                "SELECT v FROM kv WHERE ns = ?1 AND k = ?2",
                params![ns, k],
                |r| r.get(0),
            )
            .optional()
        {
            Ok(v) => v,
            Err(e) => {
                self.degrade(format!("캐시 조회 실패({e})"));
                None
            }
        }
    }

    /// 서명이 맞는 값을 파싱한 채로 돌려준다. 서명이 없거나 열쇠와 맞지 않으면(다른 판·다른 도구가
    /// 쓴 값, 손상) 캐시 없음으로 본다. 이 판이 쓴 값만 믿기 위해서다(#815).
    fn get_signed(&mut self, ns: &str, k: &str) -> Option<serde_json::Value> {
        let raw = self.lookup_raw(ns, k)?;
        verify_sig(ns, k, &raw)
    }

    /// 값을 서명과 함께 저장할 JSON 글자열로 만든다. 서명은 값(열쇠 차례를 지킨 글자열)에
    /// 이름공간·열쇠를 이어 붙여 섞은 것이라, 값이나 열쇠가 바뀌면 맞지 않는다.
    fn signed(ns: &str, k: &str, body: serde_json::Value) -> Option<String> {
        let m = match body {
            serde_json::Value::Object(m) => m,
            _ => return None,
        };
        let unsigned = serde_json::to_string(&serde_json::Value::Object(m.clone())).ok()?;
        let sig = value_sig(ns, k, &unsigned);
        let mut m = m;
        m.insert("sig".into(), serde_json::Value::String(sig));
        serde_json::to_string(&serde_json::Value::Object(m)).ok()
    }

    pub fn get_morph(
        &mut self,
        body: &str,
        n_refs: usize,
        pfx: &str,
    ) -> Option<Option<Vec<(K, String)>>> {
        let k = serde_json::to_string(&(body, n_refs, pfx)).ok()?;
        let val = self.get_signed(&self.ns_morph.clone(), &k)?;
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

    pub fn put_morph(
        &mut self,
        body: &str,
        n_refs: usize,
        pfx: &str,
        units: &Option<Vec<(K, String)>>,
    ) {
        if self.broken.is_some() {
            return;
        }
        let Ok(k) = serde_json::to_string(&(body, n_refs, pfx)) else {
            return;
        };
        let body_json = match units {
            None => serde_json::json!({"u": serde_json::Value::Null}),
            Some(us) => {
                let pairs: Vec<[&str; 2]> = us
                    .iter()
                    .map(|(kind, s)| [kind.as_str(), s.as_str()])
                    .collect();
                serde_json::json!({"u": pairs})
            }
        };
        let Some(v) = Self::signed(&self.ns_morph.clone(), &k, body_json) else {
            return;
        };
        self.pending.push((self.ns_morph.clone(), k, v));
        if self.pending.len() >= FLUSH_BATCH {
            self.flush_or_degrade();
        }
    }

    pub fn get_gram(&mut self, units: &[(K, String)]) -> Option<Res> {
        let pairs: Vec<[&str; 2]> = units
            .iter()
            .map(|(kind, s)| [kind.as_str(), s.as_str()])
            .collect();
        let k = serde_json::to_string(&pairs).ok()?;
        let val = self.get_signed(&self.ns_gram.clone(), &k)?;
        let res = Res::from_json(&val)?;
        // 실패 결과는 단위 대조를 할 읽기가 없어 그대로 최종 결과가 된다. 이 층은 실패를 저장하지
        // 않으므로 실패가 캐시에 있다는 것 자체가 다른 판·다른 도구의 값이다. 쓰지 않는다(#815).
        if !res.ok {
            return None;
        }
        // 단위와 대응하지 않는 결과(다른 단위의 결과·무관한 명사구)는 무효로 본다.
        if !crate::np::readings_match_units(units, &res.readings) {
            return None;
        }
        Some(res)
    }

    pub fn put_gram(&mut self, units: &[(K, String)], res: &Res) {
        if self.broken.is_some() {
            return;
        }
        // 실패 결과는 읽기가 없어 단위와 대조할 것이 없고, 다시 계산해도 같은 값이다(같은 단위 → 같은 결과).
        // 넣지 않는다(#815).
        if !res.ok {
            return;
        }
        let pairs: Vec<[&str; 2]> = units
            .iter()
            .map(|(kind, s)| [kind.as_str(), s.as_str()])
            .collect();
        let Ok(k) = serde_json::to_string(&pairs) else {
            return;
        };
        let Some(v) = Self::signed(&self.ns_gram.clone(), &k, res.to_json()) else {
            return;
        };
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
        // 넣을 값을 먼저 떼어 낸다. 성공했는데도 `pending` 을 그대로 두면 상한(FLUSH_BATCH)에 닿은
        // 뒤부터는 넣을 때마다 쌓인 전건을 다시 넣고 목록은 계속 자란다(입력 길이에 비례하는 메모리,
        // 재삽입은 제곱). 실패해도 떼어 낸 값은 버려 상한을 넘겨 쌓이지 않는다(#815).
        let batch = std::mem::take(&mut self.pending);
        let n = batch.len();
        self.flush_inner(&batch)?;
        Ok(n)
    }

    fn flush_inner(&mut self, batch: &[(String, String, String)]) -> Result<(), String> {
        self.conn
            .execute_batch("BEGIN IMMEDIATE")
            .map_err(|e| e.to_string())?;
        let res = (|| -> Result<(), rusqlite::Error> {
            let mut stmt = self
                .conn
                .prepare_cached("INSERT OR REPLACE INTO kv (ns, k, v) VALUES (?1, ?2, ?3)")?;
            for (ns, k, v) in batch {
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

    /// 캐시 파일의 행 수를 상한 아래로 줄인다. 다른 이름공간(옛 판·옛 모델)의 행부터 지우고,
    /// 그래도 넘으면 이 이름공간에서 열쇠가 작은 행부터 지운다. 캐시는 언제든 버릴 수 있는 값이라
    /// 무엇을 지워도 결과는 같고 다음 입력이 다시 채운다(#815).
    fn trim_rows(&mut self) -> Result<(), String> {
        self.trim_rows_to(MAX_ROWS)
    }

    /// 상한을 인자로 받는 `trim_rows`(시험에서 작은 상한으로 돌린다).
    fn trim_rows_to(&mut self, max_rows: i64) -> Result<(), String> {
        let count_all = |conn: &Connection| -> Result<i64, String> {
            conn.query_row("SELECT COUNT(*) FROM kv", [], |r| r.get(0))
                .map_err(|e| e.to_string())
        };
        let total = count_all(&self.conn)?;
        if total <= max_rows {
            return Ok(());
        }
        let stale = self
            .conn
            .execute(
                "DELETE FROM kv WHERE ns NOT IN (?1, ?2)",
                params![self.ns_morph, self.ns_gram],
            )
            .map_err(|e| e.to_string())?;
        if stale > 0 {
            eprintln!(
                "[안내] 명사구 캐시에서 옛 이름공간 {stale}건을 지웠습니다(다른 판·다른 모델의 값)"
            );
        }
        // 두 이름공간에 나뉘어 있어 각각은 상한 아래여도 합이 넘을 수 있다. 많은 쪽에서 열쇠가
        // 작은 행부터 지운다(캐시는 언제든 버릴 수 있는 값이라 무엇을 지워도 결과는 같다).
        loop {
            let total = count_all(&self.conn)?;
            if total <= max_rows {
                break;
            }
            let mut best: Option<(String, i64)> = None;
            for ns in [self.ns_morph.clone(), self.ns_gram.clone()] {
                let n: i64 = self
                    .conn
                    .query_row("SELECT COUNT(*) FROM kv WHERE ns = ?1", params![ns], |r| {
                        r.get(0)
                    })
                    .map_err(|e| e.to_string())?;
                if best.as_ref().map(|(_, b)| n > *b).unwrap_or(true) {
                    best = Some((ns, n));
                }
            }
            let Some((ns, n)) = best else { break };
            if n <= 0 {
                break;
            }
            let del = (total - max_rows).min(n);
            self.conn
                .execute(
                    "DELETE FROM kv WHERE ns = ?1 AND k IN (SELECT k FROM kv WHERE ns = ?1 ORDER BY k LIMIT ?2)",
                    params![ns, del],
                )
                .map_err(|e| e.to_string())?;
        }
        Ok(())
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
    use crate::np::{gram_only, Ir};

    #[test]
    fn roundtrip_two_layer_sqlite() {
        let dir = std::env::temp_dir().join(format!("klaw_knp_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let db = dir.join("knp.sqlite");
        let units = vec![
            (K::N, "국세청장".to_string()),
            (K::Gen, "의".to_string()),
            (K::N, "승인".to_string()),
        ];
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
            assert_eq!(
                got_g.readings[0],
                Ir::D(vec![
                    ("head".into(), Ir::S("승인".into())),
                    (
                        "gen".into(),
                        Ir::L(vec![Ir::D(vec![("head".into(), Ir::S("국세청장".into()))])])
                    ),
                ])
            );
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
        let np_max_changed =
            np_src.replacen("MAX_READINGS: usize = 8", "MAX_READINGS: usize = 16", 1);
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
        assert!(
            refs.is_empty(),
            "단어 내부 각호가 인용으로 오인되면 안 됨: body={body}, refs={refs:?}"
        );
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
        assert!(
            Res::from_json(&impossible).is_none(),
            "readings 0건 ok=true 캐시는 거부되어야 함"
        );

        let dir = std::env::temp_dir().join(format!("klaw_knp_614_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let db = dir.join("knp.sqlite");
        let units = vec![
            (K::N, "위원장".to_string()),
            (K::Gen, "의".to_string()),
            (K::N, "지명".to_string()),
        ];
        let valid_res = gram_only(&units);
        assert!(valid_res.ok);

        {
            let st = Store::open(&db, "test-model-614").unwrap();
            let k_gram =
                serde_json::to_string(&vec![["N", "위원장"], ["GEN", "의"], ["N", "지명"]])
                    .unwrap();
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
            assert!(
                st.get_gram(&units).is_none(),
                "불가능한 문법 캐시는 무효 처리되어야 함"
            );
            assert!(
                st.get_morph("위원장의 지명", 0, "Qref").is_none(),
                "불가능한 형태소 캐시는 무효 처리되어야 함"
            );
            st.put_gram(&units, &valid_res);
            st.put_morph("위원장의 지명", 0, "Qref", &Some(units.clone()));
            st.flush().unwrap();
        }
        {
            let mut st = Store::open(&db, "test-model-614").unwrap();
            assert_eq!(
                st.get_gram(&units),
                Some(valid_res),
                "잘못된 문법 캐시가 새 값으로 교체되어야 함"
            );
            assert_eq!(
                st.get_morph("위원장의 지명", 0, "Qref"),
                Some(Some(units)),
                "잘못된 형태소 캐시가 새 값으로 교체되어야 함"
            );
        }

        // 하위 디렉터리 모델 파일 변경 및 동일 크기·동일 mtime 내용 교체 시에도 이름공간이 갱신되어야 함
        let mdir = dir.join("kiwi_model");
        std::fs::create_dir_all(mdir.join("sub")).unwrap();
        let sub_f = mdir.join("sub/dict.bin");
        std::fs::write(&sub_f, b"AAAA").unwrap();
        let fixed_time = std::fs::FileTimes::new()
            .set_modified(std::time::UNIX_EPOCH + Duration::from_secs(1_700_000_000));
        std::fs::File::options()
            .write(true)
            .open(&sub_f)
            .unwrap()
            .set_times(fixed_time)
            .unwrap();
        let (ns_m1, _) = namespaces(mdir.to_str().unwrap());

        std::fs::write(&sub_f, b"BBBB").unwrap(); // 동일 길이(4바이트) + 동일 mtime 복원
        std::fs::File::options()
            .write(true)
            .open(&sub_f)
            .unwrap()
            .set_times(fixed_time)
            .unwrap();
        let (ns_m2, _) = namespaces(mdir.to_str().unwrap());
        assert_ne!(
            ns_m1, ns_m2,
            "하위 디렉터리 파일 내용이 동일 크기·동일 mtime 으로 교체되어도 이름공간이 달라져야 함"
        );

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
        assert!(
            st.get_gram(&units).is_none(),
            "상한을 넘는 readings 캐시가 통과했습니다"
        );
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
            st.put_morph(
                &format!("본문{i}"),
                0,
                "Qref",
                &Some(vec![(K::N, "본문".to_string())]),
            );
        }
        assert!(
            st.degraded(),
            "스키마가 다른 캐시에서 실패가 드러나지 않았습니다"
        );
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
        // #903: false·no·disabled 도 끄는 값이다(예전에는 상대 경로 `false` 로 취급했다).
        for off in ["false", "FALSE", "no", "disabled", "none", "0"] {
            assert_eq!(
                default_store_path_for(Some(off), Some("/abs/cache"), Some("/home/u")),
                None,
                "KLAW_KNP_CACHE={off} 는 꺼야 한다"
            );
        }
        assert_eq!(
            default_store_path_for(Some("false.db"), None, None),
            Some(PathBuf::from("false.db")),
            "끄는 값과 다른 경로 이름까지 끄면 안 된다"
        );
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
        let fixed = std::fs::FileTimes::new()
            .set_modified(std::time::UNIX_EPOCH + Duration::from_secs(1_700_000_000));
        std::fs::File::options()
            .write(true)
            .open(&f)
            .unwrap()
            .set_times(fixed)
            .unwrap();
        let (m1, _) = namespaces(base.to_str().unwrap());

        std::fs::write(&f, b"BBBB").unwrap();
        std::fs::File::options()
            .write(true)
            .open(&f)
            .unwrap()
            .set_times(fixed)
            .unwrap();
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
        let fixed = std::fs::FileTimes::new()
            .set_modified(std::time::UNIX_EPOCH + Duration::from_secs(1_700_000_000));
        std::fs::File::options()
            .write(true)
            .open(&f)
            .unwrap()
            .set_times(fixed)
            .unwrap();

        let base = dir.join("model");
        std::fs::create_dir_all(&base).unwrap();
        std::os::unix::fs::symlink(&target, base.join("link")).unwrap();
        let (m1, _) = namespaces(base.to_str().unwrap());

        std::fs::write(&f, b"BBBB").unwrap();
        std::fs::File::options()
            .write(true)
            .open(&f)
            .unwrap()
            .set_times(fixed)
            .unwrap();
        let (m2, _) = namespaces(base.to_str().unwrap());
        assert_ne!(
            m1, m2,
            "링크 디렉터리 대상의 파일 내용이 지문에 반영되지 않았습니다"
        );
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

#[cfg(test)]
mod fix815_tests {
    use super::*;

    fn tmpdir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("klaw_knp_815_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn failure_results_are_not_stored() {
        let dir = tmpdir("nofail");
        let db = dir.join("knp.sqlite");
        let mut st = Store::open(&db, "test-model-815").unwrap();
        let fail = Res {
            ok: false,
            why: Some("grammar"),
            readings: vec![],
            heads: vec![],
            truncated: false,
        };
        st.put_gram(&[(K::N, "승인".to_string())], &fail);
        assert_eq!(st.pending_len(), 0, "실패 결과를 캐시에 넣었습니다");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn signed_value_is_bound_to_its_key() {
        let dir = tmpdir("sigkey");
        let db = dir.join("knp.sqlite");
        let units = Some(vec![(K::N, "승인".to_string())]);
        {
            let mut st = Store::open(&db, "test-model-815-sig").unwrap();
            st.put_morph("승인", 0, "Qref", &units);
            st.flush().unwrap();
        }
        // 다른 본문의 값 자리로 옮겨 본다(열쇠만 바뀐 캐시). 서명이 열쇠를 묶으므로 쓰지 않아야 한다.
        {
            let st = Store::open(&db, "test-model-815-sig").unwrap();
            let k_other = serde_json::to_string(&("지명", 0usize, "Qref")).unwrap();
            st.conn
                .execute(
                    "UPDATE kv SET k = ?1 WHERE ns = ?2",
                    params![k_other, st.ns_morph],
                )
                .unwrap();
        }
        let mut st = Store::open(&db, "test-model-815-sig").unwrap();
        assert!(
            st.get_morph("지명", 0, "Qref").is_none(),
            "열쇠를 바꾼 값이 그대로 통과했습니다"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unsigned_values_are_rejected() {
        let dir = tmpdir("nosig");
        let db = dir.join("knp.sqlite");
        let model = "test-model-815-nosig";
        let (ns_m, _) = namespaces(model);
        {
            let st = Store::open(&db, model).unwrap();
            let k = serde_json::to_string(&("승인", 0usize, "Qref")).unwrap();
            st.conn
                .execute(
                    "INSERT INTO kv (ns, k, v) VALUES (?1, ?2, ?3)",
                    params![ns_m, k, r#"{"u":[["N","승인"]]}"#],
                )
                .unwrap();
        }
        let mut st = Store::open(&db, model).unwrap();
        assert!(
            st.get_morph("승인", 0, "Qref").is_none(),
            "서명이 없는 값이 그대로 통과했습니다"
        );
        assert!(!st.degraded(), "서명 불일치는 캐시를 끊는 오류가 아니다");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stale_namespaces_are_trimmed() {
        let dir = tmpdir("trim");
        let db = dir.join("knp.sqlite");
        let model = "test-model-815-trim";
        let (ns_m, ns_g) = namespaces(model);
        {
            let st = Store::open(&db, model).unwrap();
            for i in 0..10 {
                st.conn
                    .execute(
                        "INSERT INTO kv (ns, k, v) VALUES (?1, ?2, ?3)",
                        params![format!("rmold{i}"), format!("k{i}"), "{}"],
                    )
                    .unwrap();
            }
            for i in 0..3 {
                st.conn
                    .execute(
                        "INSERT INTO kv (ns, k, v) VALUES (?1, ?2, ?3)",
                        params![ns_m, format!("k{i}"), "{}"],
                    )
                    .unwrap();
                st.conn
                    .execute(
                        "INSERT INTO kv (ns, k, v) VALUES (?1, ?2, ?3)",
                        params![ns_g, format!("g{i}"), "{}"],
                    )
                    .unwrap();
            }
        }
        let mut st = Store::open(&db, model).unwrap();
        st.trim_rows_to(5).unwrap();
        let count = |st: &Store| -> i64 {
            st.conn
                .query_row("SELECT COUNT(*) FROM kv", [], |r| r.get(0))
                .unwrap()
        };
        let oldest = |st: &Store| -> i64 {
            st.conn
                .query_row(
                    "SELECT COUNT(*) FROM kv WHERE ns NOT IN (?1, ?2)",
                    params![ns_m, ns_g],
                    |r| r.get(0),
                )
                .unwrap()
        };
        assert_eq!(oldest(&st), 0, "옛 이름공간의 행이 남았습니다");
        assert!(
            count(&st) <= 5,
            "상한 아래로 줄이지 못했습니다: {}",
            count(&st)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn model_fingerprint_separates_names_that_lossy_conversion_merges() {
        let dir = tmpdir("names");
        let base = dir.join("model");
        std::fs::create_dir_all(base.join("a")).unwrap();
        std::fs::write(base.join("a").join("b"), b"A").unwrap();
        let (m1, _) = namespaces(base.to_str().unwrap());

        // `a\\b` 라는 이름의 파일은 손실 변환에서 `a/b` 로 적혀 `a/b` 폴더와 같은 지문이 되었다.
        std::fs::remove_dir_all(base.join("a")).unwrap();
        std::fs::write(base.join("a\\b"), b"A").unwrap();
        let (m2, _) = namespaces(base.to_str().unwrap());
        assert_ne!(
            m1, m2,
            "역슬래시가 든 이름과 폴더 경계가 같은 지문이 되었습니다"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cache_path_is_not_silently_trimmed() {
        // 앞뒤 공백을 자르면 사용자가 적은 경로와 다른 곳에 쓴다(#815).
        assert_eq!(
            default_store_path_for(Some(" /abs/cache "), None, None),
            Some(PathBuf::from(" /abs/cache "))
        );
        // 상대 경로 HOME 은 작업 디렉터리에 따라 캐시 위치가 달라진다.
        assert_eq!(default_store_path_for(None, None, Some("rel/home")), None);
        assert_eq!(
            default_store_path_for(None, None, Some("/home/u")),
            Some(PathBuf::from("/home/u/.cache/klaw/knp.sqlite"))
        );
    }

    #[test]
    fn flush_return_counts_only_new_keys() {
        let dir = tmpdir("flushcount");
        let db = dir.join("knp.sqlite");
        let mut st = Store::open(&db, "test-model-815-flush").unwrap();
        st.put_morph("가", 0, "Qref", &Some(vec![(K::N, "가".to_string())]));
        st.put_morph("나", 0, "Qref", &Some(vec![(K::N, "나".to_string())]));
        assert_eq!(st.flush().unwrap(), 2);
        assert_eq!(st.pending_len(), 0);
        assert_eq!(st.flush().unwrap(), 0, "저장한 것을 다시 세었습니다");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

//! 명사구 층 (`ksem/knp.py`) 의 Rust 판 (#180).
//!
//! - [`kiwi`]: Kiwi C API(libkiwi 0.25.0)를 실행 중에 불러오는 얇은 감싸개. kiwipiepy 0.25.1 과 같은 설정.
//! - [`np`]: 형태소 → 단위 → CYK → IR → `np_key`·`heads` (knp.py 의 문법 그대로).
//! - [`Analyzer`]: 모델을 한 번 적재해 여러 스레드가 나눠 쓰고, 템플릿 결과를 메모한다(`_TEMPLATE_CACHE` 와 같은 열쇠).

pub mod kiwi;
pub mod np;
pub mod store;

use np::{Res, TKey};
use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// 명사구 층 세부 구간 누적 타이머 (나노초, `Ordering::Relaxed`).
pub static LIBKIWI_NS: AtomicU64 = AtomicU64::new(0);
pub static NP_CYK_NS: AtomicU64 = AtomicU64::new(0);

const TEMPLATE_CACHE_MAX: usize = 50_000;

#[derive(Default)]
struct BoundedMemo {
    map: HashMap<TKey, Arc<Res>>,
    order: VecDeque<TKey>,
}

impl BoundedMemo {
    fn get(&self, k: &TKey) -> Option<Arc<Res>> {
        self.map.get(k).cloned()
    }
    fn insert(&mut self, k: TKey, v: Arc<Res>) -> Arc<Res> {
        if let Some(existing) = self.map.get(&k) {
            return existing.clone();
        }
        if self.map.len() >= TEMPLATE_CACHE_MAX {
            if let Some(old) = self.order.pop_front() {
                self.map.remove(&old);
            }
        }
        self.order.push_back(k.clone());
        self.map.insert(k, v.clone());
        v
    }
}

pub struct Analyzer {
    pub kiwi: kiwi::Kiwi,
    memo: Mutex<BoundedMemo>,
    store: Option<Mutex<store::Store>>,
}

/// 한 글의 분석: 템플릿 열쇠, 템플릿 결과(`_analyze_body`), 최종 결과(`analyze`)
pub struct Analysis {
    pub key: TKey,
    pub template: Arc<Res>,
    pub res: Res,
}

impl Analyzer {
    pub fn new(kiwi: kiwi::Kiwi) -> Analyzer {
        Analyzer { kiwi, memo: Mutex::new(BoundedMemo::default()), store: None }
    }

    pub fn with_store(kiwi: kiwi::Kiwi, store: Option<store::Store>) -> Analyzer {
        Analyzer { kiwi, memo: Mutex::new(BoundedMemo::default()), store: store.map(Mutex::new) }
    }

    /// 인자나 환경변수(KLAW_KIWI_LIB, KLAW_KIWI_MODEL)로 libkiwi 와 모델을 찾아 적재한다.
    /// 공유 SQLite 캐시(`KLAW_KNP_CACHE` 또는 `~/.cache/klaw/knp.sqlite`)도 함께 연다.
    pub fn load(lib: Option<&str>, model: Option<&str>) -> Result<Analyzer, String> {
        let m = kiwi::model_path(model).ok_or("Kiwi 모델 폴더가 없습니다 (--kiwi-model 또는 KLAW_KIWI_MODEL)")?;
        let l = kiwi::lib_path(lib);
        let st = store::Store::open_default(&m.to_string_lossy());
        Ok(Analyzer::with_store(kiwi::Kiwi::load(Path::new(&l), &m)?, st))
    }

    pub fn flush(&self) -> usize {
        if let Some(st) = &self.store {
            if let Ok(mut g) = st.lock() {
                return g.flush().unwrap_or(0);
            }
        }
        0
    }

    /// `knp.analyze(text)`
    pub fn analyze(&self, text: &str) -> Result<Analysis, String> {
        let (body, refs, pfx) = np::template_of(text);
        let key = TKey { body, n_refs: refs.len(), pfx };
        let hit = self.memo.lock().unwrap().get(&key);
        let template = match hit {
            Some(t) => t,
            None => {
                let res = self.analyze_body_cached(&key.body, key.n_refs, &key.pfx)?;
                let t = Arc::new(res);
                self.memo.lock().unwrap().insert(key.clone(), t)
            }
        };
        let res = np::finish(&template, &refs);
        Ok(Analysis { key, template, res })
    }

    fn analyze_body_cached(&self, body: &str, n_refs: usize, pfx: &str) -> Result<Res, String> {
        let units = if let Some(st) = &self.store {
            let cached = st.lock().unwrap().get_morph(body, n_refs, pfx);
            match cached {
                Some(u) => u,
                None => {
                    let phs: Vec<String> = (0..n_refs).map(|i| format!("\x01{i}\x01")).collect();
                    let t_kw = std::time::Instant::now();
                    let u = np::units_from_body(&self.kiwi, body, &phs, pfx)?;
                    LIBKIWI_NS.fetch_add(t_kw.elapsed().as_nanos() as u64, Ordering::Relaxed);
                    st.lock().unwrap().put_morph(body, n_refs, pfx, &u);
                    u
                }
            }
        } else {
            let phs: Vec<String> = (0..n_refs).map(|i| format!("\x01{i}\x01")).collect();
            let t_kw = std::time::Instant::now();
            let u = np::units_from_body(&self.kiwi, body, &phs, pfx)?;
            LIBKIWI_NS.fetch_add(t_kw.elapsed().as_nanos() as u64, Ordering::Relaxed);
            u
        };
        let Some(us) = units else {
            return Ok(Res { ok: false, why: Some("morph"), readings: vec![], heads: vec![], truncated: false });
        };
        if let Some(st) = &self.store {
            if let Some(hit) = st.lock().unwrap().get_gram(&us) {
                return Ok(hit);
            }
            let t_cyk = std::time::Instant::now();
            let res = np::gram_only(&us);
            NP_CYK_NS.fetch_add(t_cyk.elapsed().as_nanos() as u64, Ordering::Relaxed);
            st.lock().unwrap().put_gram(&us, &res);
            Ok(res)
        } else {
            let t_cyk = std::time::Instant::now();
            let res = np::gram_only(&us);
            NP_CYK_NS.fetch_add(t_cyk.elapsed().as_nanos() as u64, Ordering::Relaxed);
            Ok(res)
        }
    }
}

/// `_knp_rows` 의 한 줄: law_records 가 쓰는 것만 (ok, truncated, heads, keys)
pub struct Row {
    pub ok: bool,
    pub truncated: bool,
    pub heads: Vec<Vec<String>>,
    pub keys: Vec<String>,
}

pub fn row_of(res: &Res) -> Row {
    let keys = if res.ok {
        let mut k: Vec<String> = res.readings.iter().map(np::np_key).collect();
        k.sort();
        k.dedup();
        k
    } else {
        vec![]
    };
    Row { ok: res.ok, truncated: res.truncated, heads: res.heads.clone(), keys }
}

/// 파이썬 `json.dumps(s, ensure_ascii=False)` 의 문자열 부분
pub fn py_json_str(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\x08' => out.push_str("\\b"),
            '\x0c' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

fn py_str_list(out: &mut String, v: &[String]) {
    out.push('[');
    for (i, s) in v.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        py_json_str(out, s);
    }
    out.push(']');
}

/// 표 한 줄을 `json.dumps({"text", "ok", "truncated", "heads", "keys"}, ensure_ascii=False)` 와 같은 바이트로
pub fn row_line(text: &str, r: &Row) -> String {
    let mut o = String::with_capacity(64 + text.len() * 3);
    o.push_str("{\"text\": ");
    py_json_str(&mut o, text);
    o.push_str(if r.ok { ", \"ok\": true" } else { ", \"ok\": false" });
    o.push_str(if r.truncated { ", \"truncated\": true" } else { ", \"truncated\": false" });
    o.push_str(", \"heads\": [");
    for (i, h) in r.heads.iter().enumerate() {
        if i > 0 {
            o.push_str(", ");
        }
        py_str_list(&mut o, h);
    }
    o.push_str("], \"keys\": ");
    py_str_list(&mut o, &r.keys);
    o.push('}');
    o
}

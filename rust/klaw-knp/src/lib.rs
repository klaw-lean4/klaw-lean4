//! 명사구 층 (`ksem/knp.py`) 의 Rust 판 (#180).
//!
//! - [`kiwi`]: Kiwi C API(libkiwi 0.25.0)를 실행 중에 불러오는 얇은 감싸개. kiwipiepy 0.25.1 과 같은 설정.
//! - [`np`]: 형태소 → 단위 → CYK → IR → `np_key`·`heads` (knp.py 의 문법 그대로).
//! - [`Analyzer`]: 모델을 한 번 적재해 여러 스레드가 나눠 쓰고, 템플릿 결과를 메모한다(`_TEMPLATE_CACHE` 와 같은 열쇠).

pub mod kiwi;
pub mod np;
pub mod store;

use np::{Res, TKey};
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// 명사구 층 세부 구간 누적 타이머 (나노초, `Ordering::Relaxed`).
pub static LIBKIWI_NS: AtomicU64 = AtomicU64::new(0);
pub static NP_CYK_NS: AtomicU64 = AtomicU64::new(0);

const TEMPLATE_CACHE_MAX: usize = 50_000;

/// 템플릿 메모의 LRU(가장 오래 안 쓴 것부터 축출). 예전에는 넣은 차례만 보는 FIFO 라 한 번 쓰고
/// 다시 쓰는 뜨거운 템플릿도 먼저 밀려났다(#815). 칸과 값을 한 벌의 이중 연결 목록으로 잡아
/// 맞을 때마다 O(1) 로 꼬리(가장 최근)로 옮긴다.
struct BoundedMemo {
    cap: usize,
    map: HashMap<TKey, usize>,
    nodes: Vec<Option<MemoNode>>,
    head: Option<usize>,
    tail: Option<usize>,
    free: Vec<usize>,
}

struct MemoNode {
    key: TKey,
    val: Arc<Res>,
    prev: Option<usize>,
    next: Option<usize>,
}

impl Default for BoundedMemo {
    fn default() -> BoundedMemo {
        BoundedMemo::with_cap(TEMPLATE_CACHE_MAX)
    }
}

impl BoundedMemo {
    fn with_cap(cap: usize) -> BoundedMemo {
        BoundedMemo {
            cap,
            map: HashMap::new(),
            nodes: Vec::new(),
            head: None,
            tail: None,
            free: Vec::new(),
        }
    }

    fn len(&self) -> usize {
        self.map.len()
    }

    fn node(&self, i: usize) -> &MemoNode {
        self.nodes[i].as_ref().expect("메모 칸")
    }

    /// 목록의 꼬리(가장 최근)로 옮긴다.
    fn touch(&mut self, i: usize) {
        if self.tail == Some(i) {
            return;
        }
        let (prev, next) = (self.node(i).prev, self.node(i).next);
        if let Some(p) = prev {
            self.nodes[p].as_mut().unwrap().next = next;
        } else {
            self.head = next;
        }
        if let Some(n) = next {
            self.nodes[n].as_mut().unwrap().prev = prev;
        }
        let tail = self.tail;
        let n = self.nodes[i].as_mut().unwrap();
        n.prev = tail;
        n.next = None;
        if let Some(t) = tail {
            self.nodes[t].as_mut().unwrap().next = Some(i);
        }
        self.tail = Some(i);
        if self.head.is_none() {
            self.head = Some(i);
        }
    }

    fn unlink_head(&mut self) -> Option<usize> {
        let h = self.head?;
        let next = self.node(h).next;
        self.head = next;
        match next {
            Some(n) => self.nodes[n].as_mut().unwrap().prev = None,
            None => self.tail = None,
        }
        Some(h)
    }

    fn get(&mut self, k: &TKey) -> Option<Arc<Res>> {
        let i = *self.map.get(k)?;
        self.touch(i);
        Some(self.node(i).val.clone())
    }

    fn insert(&mut self, k: TKey, v: Arc<Res>) -> Arc<Res> {
        if self.cap == 0 {
            return v;
        }
        if let Some(&i) = self.map.get(&k) {
            self.touch(i);
            return self.node(i).val.clone();
        }
        while self.len() >= self.cap {
            let Some(h) = self.unlink_head() else { break };
            let key = self.nodes[h].take().map(|n| n.key).expect("메모 칸");
            self.map.remove(&key);
            self.free.push(h);
        }
        let slot = match self.free.pop() {
            Some(i) => {
                self.nodes[i] = Some(MemoNode {
                    key: k.clone(),
                    val: v.clone(),
                    prev: self.tail,
                    next: None,
                });
                i
            }
            None => {
                self.nodes.push(Some(MemoNode {
                    key: k.clone(),
                    val: v.clone(),
                    prev: self.tail,
                    next: None,
                }));
                self.nodes.len() - 1
            }
        };
        if let Some(t) = self.tail {
            self.nodes[t].as_mut().unwrap().next = Some(slot);
        }
        self.tail = Some(slot);
        if self.head.is_none() {
            self.head = Some(slot);
        }
        self.map.insert(k, slot);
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
        Analyzer {
            kiwi,
            memo: Mutex::new(BoundedMemo::default()),
            store: None,
        }
    }

    pub fn with_store(kiwi: kiwi::Kiwi, store: Option<store::Store>) -> Analyzer {
        Analyzer {
            kiwi,
            memo: Mutex::new(BoundedMemo::default()),
            store: store.map(Mutex::new),
        }
    }

    /// 인자나 환경변수(KLAW_KIWI_LIB, KLAW_KIWI_MODEL)로 libkiwi 와 모델을 찾아 적재한다.
    /// 공유 SQLite 캐시(`KLAW_KNP_CACHE` 또는 `~/.cache/klaw/knp.sqlite`)도 함께 연다.
    pub fn load(lib: Option<&str>, model: Option<&str>) -> Result<Analyzer, String> {
        if let Some(a) = lib {
            if a.trim().is_empty() {
                return Err(
                    "--kiwi-lib 값이 비어 있습니다: 지정하지 않으려면 플래그를 빼세요".into(),
                );
            }
        }
        if let Some(a) = model {
            if a.trim().is_empty() {
                return Err(
                    "--kiwi-model 값이 비어 있습니다: 지정하지 않으려면 플래그를 빼세요".into(),
                );
            }
        }
        let m = kiwi::model_path(model)
            .ok_or("Kiwi 모델 폴더가 없습니다 (--kiwi-model 또는 KLAW_KIWI_MODEL)")?;
        let l = kiwi::lib_path(lib);
        let st = store::Store::open_default(&m.to_string_lossy());
        Ok(Analyzer::with_store(
            kiwi::Kiwi::load(Path::new(&l), &m)?,
            st,
        ))
    }

    pub fn flush(&self) -> usize {
        if let Some(st) = &self.store {
            match st.lock() {
                Ok(mut g) => match g.flush() {
                    Ok(n) => n,
                    Err(e) => {
                        eprintln!("[주의] 명사구 캐시를 저장하지 못했습니다: {e}");
                        0
                    }
                },
                Err(_) => {
                    // 잠금이 오염되면 예전에는 아무 일 없이 0 을 돌려줘, 저장한 건수를 0 으로 보고했다.
                    eprintln!("[주의] 명사구 캐시 잠금이 오염되어 남은 값을 저장하지 못했습니다");
                    0
                }
            }
        } else {
            0
        }
    }

    /// 캐시를 잡고 몸을 돌린다. 잠금이 오염(다른 스레드의 패닉)이면 캐시 없이 계산하고 그 사실을 알린다.
    fn store_op<R>(&self, f: impl FnOnce(&mut store::Store) -> R) -> Option<R> {
        let st = self.store.as_ref()?;
        match st.lock() {
            Ok(mut g) => Some(f(&mut g)),
            Err(_) => {
                eprintln!("[주의] 명사구 캐시 잠금이 오염되어 캐시 없이 계산합니다");
                None
            }
        }
    }

    /// 명사구 텍스트 배치를 `klaw-gpu worker` (`OP_CYK_DERIVABLE_BATCH`) 로 사전 필터링해
    /// 유도 불가 항목은 CPU CYK 트리 할당 없이 즉시 메모한다.
    pub fn prewarm_texts_gpu(&self, texts: &[String]) -> usize {
        if texts.is_empty() {
            return 0;
        }
        let Ok(bin) = std::env::var("KLAW_GPU_BIN") else {
            return 0;
        };
        let bin_p = Path::new(bin.trim());
        if !bin_p.is_file() {
            return 0;
        }
        let mut todo: Vec<(TKey, Vec<String>, Vec<(np::K, String)>)> = Vec::new();
        for text in texts {
            let (body, refs, pfx) = np::template_of(text);
            let key = TKey {
                body,
                n_refs: refs.len(),
                pfx,
            };
            if self.memo.lock().unwrap().get(&key).is_some() {
                continue;
            }
            let phs: Vec<String> = (0..key.n_refs).map(|i| format!("\x01{i}\x01")).collect();
            let Ok(Some(us)) = np::units_from_body(&self.kiwi, &key.body, &phs, &key.pfx) else {
                continue;
            };
            if us.len() >= 4 && us.len() <= 64 {
                todo.push((key, phs, us));
            }
        }
        if todo.is_empty() {
            return 0;
        }
        let mut payload = Vec::with_capacity(4 + todo.len() * 16);
        payload.extend_from_slice(&(todo.len() as u32).to_le_bytes());
        for (_, _, us) in &todo {
            payload.extend_from_slice(&(us.len() as u16).to_le_bytes());
            for (k, _) in us {
                let code = match k {
                    np::K::N => 0u8,
                    np::K::Gen => 1,
                    np::K::Cj => 2,
                    np::K::V => 3,
                    np::K::Vetm => 4,
                    np::K::Cv => 5,
                    np::K::Case => 6,
                    np::K::Adv => 7,
                    np::K::Det => 8,
                };
                payload.push(code);
            }
        }
        use std::io::{Read, Write};
        use std::process::{Command, Stdio};
        let Ok(mut child) = Command::new(bin_p)
            .arg("worker")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
        else {
            return 0;
        };
        let mut ok_flags = None;
        if let (Some(mut stdin), Some(mut stdout)) = (child.stdin.take(), child.stdout.take()) {
            let mut hdr = [0u8; 9];
            hdr[0..4].copy_from_slice(b"KGW1");
            hdr[4] = 2; // OP_CYK_DERIVABLE_BATCH
            hdr[5..9].copy_from_slice(&(payload.len() as u32).to_le_bytes());
            if stdin.write_all(&hdr).is_ok()
                && stdin.write_all(&payload).is_ok()
                && stdin.flush().is_ok()
            {
                let mut rhdr = [0u8; 9];
                if stdout.read_exact(&mut rhdr).is_ok() && &rhdr[0..4] == b"KGR1" && rhdr[4] == 0 {
                    let rlen = u32::from_le_bytes([rhdr[5], rhdr[6], rhdr[7], rhdr[8]]) as usize;
                    let mut rbuf = vec![0u8; rlen];
                    if stdout.read_exact(&mut rbuf).is_ok() && rbuf.len() == 5 + todo.len() {
                        ok_flags = Some(rbuf[5..].to_vec());
                    }
                }
            }
            drop(stdin);
        }
        let _ = child.wait();
        let Some(flags) = ok_flags else {
            return 0;
        };
        let mut pruned = 0usize;
        for ((key, _phs, us), flag) in todo.into_iter().zip(flags) {
            let res = if flag == 0 {
                pruned += 1;
                Res {
                    ok: false,
                    why: Some("grammar"),
                    readings: vec![],
                    heads: vec![],
                    truncated: false,
                }
            } else {
                np::gram_only(&us)
            };
            self.memo.lock().unwrap().insert(key, Arc::new(res));
        }
        pruned
    }

    /// `knp.analyze(text)`
    pub fn analyze(&self, text: &str) -> Result<Analysis, String> {
        let (body, refs, pfx) = np::template_of(text);
        let key = TKey {
            body,
            n_refs: refs.len(),
            pfx,
        };
        // 템플릿을 만들 때 고른 자리표시자 표지. 본문에 없는 제어 문자라 본문에 원래 있던
        // `\x01<숫자>\x01` 같은 표기를 인용으로 바꾸지 않는다(#755). 인용이 없으면 자리표시자도
        // 없으므로 표지를 고를 필요가 없다(본문에 제어 문자가 다 들어 있어도 오류가 아니다, #815).
        let marker = if key.n_refs == 0 {
            '\u{1}'
        } else {
            np::marker_for(&key.body)
                .ok_or("본문에 자리표시자로 쓸 수 있는 제어 문자(U+0001–U+0007)가 모두 들어 있음")?
        };
        let hit = self
            .memo
            .lock()
            .map_err(|_| "템플릿 메모 잠금이 오염되었습니다")?
            .get(&key);
        let template = match hit {
            Some(t) => t,
            None => {
                let res = self.analyze_body_cached(&key.body, key.n_refs, &key.pfx)?;
                let t = Arc::new(res);
                self.memo
                    .lock()
                    .map_err(|_| "템플릿 메모 잠금이 오염되었습니다")?
                    .insert(key.clone(), t)
            }
        };
        let res = np::finish(&template, &refs, marker);
        Ok(Analysis { key, template, res })
    }

    fn analyze_body_cached(&self, body: &str, n_refs: usize, pfx: &str) -> Result<Res, String> {
        let units = if self.store.is_some() {
            match self.store_op(|st| st.get_morph(body, n_refs, pfx)) {
                Some(Some(u)) => u,
                _ => {
                    let (_marker, phs) = np::placeholders(body, n_refs)?;
                    let t_kw = std::time::Instant::now();
                    let u = np::units_from_body(&self.kiwi, body, &phs, pfx)?;
                    LIBKIWI_NS.fetch_add(t_kw.elapsed().as_nanos() as u64, Ordering::Relaxed);
                    self.store_op(|st| st.put_morph(body, n_refs, pfx, &u));
                    u
                }
            }
        } else {
            let (_marker, phs) = np::placeholders(body, n_refs)?;
            let t_kw = std::time::Instant::now();
            let u = np::units_from_body(&self.kiwi, body, &phs, pfx)?;
            LIBKIWI_NS.fetch_add(t_kw.elapsed().as_nanos() as u64, Ordering::Relaxed);
            u
        };
        let Some(us) = units else {
            return Ok(Res {
                ok: false,
                why: Some("morph"),
                readings: vec![],
                heads: vec![],
                truncated: false,
            });
        };
        if let Some(hit) = self.store_op(|st| st.get_gram(&us)).flatten() {
            return Ok(hit);
        }
        let t_cyk = std::time::Instant::now();
        let res = np::gram_only(&us);
        NP_CYK_NS.fetch_add(t_cyk.elapsed().as_nanos() as u64, Ordering::Relaxed);
        self.store_op(|st| st.put_gram(&us, &res));
        Ok(res)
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
    Row {
        ok: res.ok,
        truncated: res.truncated,
        heads: res.heads.clone(),
        keys,
    }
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
    o.push_str(if r.ok {
        ", \"ok\": true"
    } else {
        ", \"ok\": false"
    });
    o.push_str(if r.truncated {
        ", \"truncated\": true"
    } else {
        ", \"truncated\": false"
    });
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

#[cfg(test)]
mod fix815_tests {
    use super::*;

    fn key(body: &str) -> TKey {
        TKey {
            body: body.to_string(),
            n_refs: 0,
            pfx: "Qref".to_string(),
        }
    }

    fn val() -> Arc<Res> {
        Arc::new(Res {
            ok: false,
            why: Some("morph"),
            readings: vec![],
            heads: vec![],
            truncated: false,
        })
    }

    #[test]
    fn memo_evicts_least_recently_used() {
        // 예전 축출은 넣은 차례만 보는 FIFO 라, 다시 쓰는 뜨거운 템플릿도 먼저 밀려났다(#815).
        let mut m = BoundedMemo::with_cap(2);
        m.insert(key("가"), val());
        m.insert(key("나"), val());
        assert!(m.get(&key("가")).is_some());
        m.insert(key("다"), val());
        assert!(
            m.get(&key("가")).is_some(),
            "방금 쓴 템플릿이 먼저 밀려났습니다"
        );
        assert!(
            m.get(&key("나")).is_none(),
            "가장 오래 안 쓴 템플릿이 남았습니다"
        );
        assert!(m.get(&key("다")).is_some());
        assert_eq!(m.len(), 2);
    }

    #[test]
    fn memo_returns_existing_value_without_duplicating() {
        let mut m = BoundedMemo::with_cap(4);
        let a = m.insert(key("가"), val());
        let again = m.insert(key("가"), val());
        assert_eq!(m.len(), 1);
        assert!(Arc::ptr_eq(&a, &again), "같은 열쇠의 값을 새로 넣었습니다");
    }

    #[test]
    fn load_rejects_explicit_empty_paths() {
        assert!(
            Analyzer::load(Some(""), Some("/nonexistent")).is_err(),
            "빈 lib 인자는 폴백하면 안 됨"
        );
        assert!(
            Analyzer::load(None, Some("   ")).is_err(),
            "공백뿐인 model 인자는 폴백하면 안 됨"
        );
    }
}

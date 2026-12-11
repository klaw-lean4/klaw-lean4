use crate::grammar::{
    analyze_template_with_raw, instantiate_template, keys_of, template_of, AnalyzeOut, RawToken,
};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::File;
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

pub const KIWI_VERSION: &str = "0.25.1";

const PY_WORKER_SCRIPT: &str = r#"import json, sys, warnings
try:
    import kiwipiepy, kiwipiepy_model
    if kiwipiepy.__version__ != "0.25.1":
        sys.stderr.write(f"kiwipiepy {kiwipiepy.__version__} != 0.25.1\n")
        sys.exit(2)
    with warnings.catch_warnings():
        warnings.filterwarnings("ignore", category=DeprecationWarning)
        kiwi = kiwipiepy.Kiwi(num_workers=0)
except Exception as exc:
    sys.stderr.write(f"kiwi init failed: {exc}\n")
    sys.exit(2)
sys.stdout.write("READY\n")
sys.stdout.flush()
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    bodies = json.loads(line)
    out = []
    for body in bodies:
        n = len(body)
        toks = [[t.form, t.tag.split("-")[0], t.start] for t in kiwi.tokenize(body + "에 관한 규정") if t.start < n]
        out.append(toks)
    sys.stdout.write(json.dumps(out, ensure_ascii=False) + "\n")
    sys.stdout.flush()
"#;

pub fn probe_python(py_exe: &str) -> bool {
    let probe = "import kiwipiepy, kiwipiepy_model; assert kiwipiepy.__version__ == '0.25.1'";
    match Command::new(py_exe)
        .args(["-c", probe])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
    {
        Ok(st) => st.success(),
        Err(_) => false,
    }
}

pub fn find_kiwi_python() -> Option<String> {
    if let Ok(v) = std::env::var("KLAW_KIWI_PY") {
        let trimmed = v.trim();
        if trimmed.is_empty() || matches!(trimmed.to_ascii_lowercase().as_str(), "0" | "off" | "none" | "false") {
            return None;
        }
        return probe_python(trimmed).then(|| trimmed.to_string());
    }
    for cand in ["python3", "python", "py"] {
        if probe_python(cand) {
            return Some(cand.to_string());
        }
    }
    None
}

pub struct PyKiwi {
    child: Child,
    stdin: BufWriter<ChildStdin>,
    stdout: BufReader<ChildStdout>,
}

impl PyKiwi {
    pub fn spawn(py_exe: &str) -> Result<Self, String> {
        let mut child = Command::new(py_exe)
            .args(["-u", "-c", PY_WORKER_SCRIPT])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("failed to spawn {py_exe}: {e}"))?;

        let stdin = BufWriter::new(child.stdin.take().ok_or("missing stdin")?);
        let mut stdout = BufReader::new(child.stdout.take().ok_or("missing stdout")?);
        let mut ready = String::new();
        stdout
            .read_line(&mut ready)
            .map_err(|e| format!("failed reading kiwi ready: {e}"))?;
        if ready.trim() != "READY" {
            let _ = child.kill();
            let out = child.wait_with_output().ok();
            let err_msg = out
                .map(|o| String::from_utf8_lossy(&o.stderr).trim().to_string())
                .unwrap_or_default();
            return Err(if err_msg.is_empty() {
                "kiwi worker exited before READY".to_string()
            } else {
                err_msg
            });
        }
        Ok(Self {
            child,
            stdin,
            stdout,
        })
    }

    pub fn tokenize_batch(&mut self, bodies: &[&str]) -> Result<Vec<Vec<RawToken>>, String> {
        if bodies.is_empty() {
            return Ok(Vec::new());
        }
        let mut all = Vec::with_capacity(bodies.len());
        for chunk in bodies.chunks(512) {
            let line = serde_json::to_string(chunk).map_err(|e| e.to_string())?;
            writeln!(self.stdin, "{line}").map_err(|e| e.to_string())?;
            self.stdin.flush().map_err(|e| e.to_string())?;

            let mut resp = String::new();
            let n = self
                .stdout
                .read_line(&mut resp)
                .map_err(|e| e.to_string())?;
            if n == 0 {
                return Err("kiwi worker closed stdout unexpectedly".to_string());
            }
            let parsed: Vec<Value> = serde_json::from_str(&resp).map_err(|e| e.to_string())?;
            if parsed.len() != chunk.len() {
                return Err(format!(
                    "kiwi worker batch size mismatch: expected {}, got {}",
                    chunk.len(),
                    parsed.len()
                ));
            }
            for item in parsed {
                all.push(parse_raw_token_array(&item)?);
            }
        }
        Ok(all)
    }
}

impl Drop for PyKiwi {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub fn parse_raw_token_array(v: &Value) -> Result<Vec<RawToken>, String> {
    let arr = v.as_array().ok_or("tokens must be an array")?;
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        match item {
            Value::Array(a) if a.len() >= 3 => {
                let form = a[0].as_str().ok_or("token form must be string")?.to_string();
                let tag = a[1].as_str().ok_or("token tag must be string")?.to_string();
                let start = a[2].as_u64().ok_or("token start must be int")? as usize;
                out.push(RawToken { form, tag, start });
            }
            Value::Object(m) => {
                let form = m
                    .get("form")
                    .and_then(|x| x.as_str())
                    .ok_or("token.form missing")?
                    .to_string();
                let tag = m
                    .get("tag")
                    .and_then(|x| x.as_str())
                    .ok_or("token.tag missing")?
                    .to_string();
                let start = m
                    .get("start")
                    .and_then(|x| x.as_u64())
                    .ok_or("token.start missing")? as usize;
                out.push(RawToken { form, tag, start });
            }
            _ => return Err("token item must be [form, tag, start] or {form, tag, start}".into()),
        }
    }
    Ok(out)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrecomputedEntry {
    pub ok: bool,
    pub truncated: bool,
    pub heads: Vec<Vec<String>>,
    pub keys: Vec<String>,
}

pub fn load_token_table(path: &Path) -> Result<HashMap<String, Vec<RawToken>>, String> {
    let f = File::open(path).map_err(|e| e.to_string())?;
    let mut map = HashMap::new();
    for line in BufReader::new(f).lines() {
        let line = line.map_err(|e| e.to_string())?;
        if line.trim().is_empty() {
            continue;
        }
        let v: Value = serde_json::from_str(&line).map_err(|e| e.to_string())?;
        let key = v
            .get("body")
            .or_else(|| v.get("text"))
            .and_then(|x| x.as_str())
            .ok_or("token table line missing body/text")?
            .to_string();
        let toks = parse_raw_token_array(v.get("tokens").ok_or("token table line missing tokens")?)?;
        map.insert(key, toks);
    }
    Ok(map)
}

pub fn load_precomputed_knp(path: &Path) -> Result<HashMap<String, PrecomputedEntry>, String> {
    let f = File::open(path).map_err(|e| e.to_string())?;
    let mut map = HashMap::new();
    for line in BufReader::new(f).lines() {
        let line = line.map_err(|e| e.to_string())?;
        if line.trim().is_empty() {
            continue;
        }
        let v: Value = serde_json::from_str(&line).map_err(|e| e.to_string())?;
        let text = v
            .get("text")
            .and_then(|x| x.as_str())
            .ok_or("knp line missing text")?
            .to_string();
        let ok = v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false);
        let truncated = v.get("truncated").and_then(|x| x.as_bool()).unwrap_or(false);
        let heads = match v.get("heads") {
            Some(Value::Array(a)) => a
                .iter()
                .map(|row| {
                    row.as_array()
                        .ok_or("heads row not array")?
                        .iter()
                        .map(|s| s.as_str().map(str::to_string).ok_or("head not string"))
                        .collect::<Result<Vec<String>, _>>()
                })
                .collect::<Result<Vec<Vec<String>>, _>>()?,
            _ => Vec::new(),
        };
        let keys = match v.get("keys") {
            Some(Value::Array(a)) => a
                .iter()
                .map(|s| s.as_str().map(str::to_string).ok_or("key not string"))
                .collect::<Result<Vec<String>, _>>()?,
            _ => Vec::new(),
        };
        map.insert(
            text,
            PrecomputedEntry {
                ok,
                truncated,
                heads,
                keys,
            },
        );
    }
    Ok(map)
}

pub enum Backend {
    Off,
    PyKiwi(PyKiwi),
    TokenTable(HashMap<String, Vec<RawToken>>),
    Precomputed(HashMap<String, PrecomputedEntry>),
}

type TplKey = (String, usize, String);

pub struct KnpAnalyzer {
    backend: Backend,
    tpl_cache: HashMap<TplKey, AnalyzeOut>,
    text_cache: HashMap<String, AnalyzeOut>,
}

impl KnpAnalyzer {
    pub fn off() -> Self {
        Self {
            backend: Backend::Off,
            tpl_cache: HashMap::new(),
            text_cache: HashMap::new(),
        }
    }

    pub fn auto() -> Self {
        match find_kiwi_python().and_then(|py| PyKiwi::spawn(&py).ok()) {
            Some(w) => Self {
                backend: Backend::PyKiwi(w),
                tpl_cache: HashMap::new(),
                text_cache: HashMap::new(),
            },
            None => Self::off(),
        }
    }

    pub fn from_python(py_exe: &str) -> Result<Self, String> {
        let w = PyKiwi::spawn(py_exe)?;
        Ok(Self {
            backend: Backend::PyKiwi(w),
            tpl_cache: HashMap::new(),
            text_cache: HashMap::new(),
        })
    }

    pub fn from_token_table(table: HashMap<String, Vec<RawToken>>) -> Self {
        Self {
            backend: Backend::TokenTable(table),
            tpl_cache: HashMap::new(),
            text_cache: HashMap::new(),
        }
    }

    pub fn from_precomputed(table: HashMap<String, PrecomputedEntry>) -> Self {
        Self {
            backend: Backend::Precomputed(table),
            tpl_cache: HashMap::new(),
            text_cache: HashMap::new(),
        }
    }

    pub fn available(&self) -> bool {
        !matches!(self.backend, Backend::Off)
    }

    pub fn load_disk_cache(&mut self, path: &Path) {
        let Ok(f) = File::open(path) else {
            return;
        };
        let mut lines = BufReader::new(f).lines();
        let Some(Ok(first)) = lines.next() else {
            return;
        };
        let Ok(meta) = serde_json::from_str::<Value>(&first) else {
            return;
        };
        if meta.get("_ver").and_then(|v| v.as_str()) != Some(KIWI_VERSION) {
            return;
        }
        for line in lines.flatten() {
            if line.trim().is_empty() {
                continue;
            }
            let Ok(v) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            let Some(body) = v.get("body").and_then(|x| x.as_str()) else {
                continue;
            };
            let n_refs = v.get("n_refs").and_then(|x| x.as_u64()).unwrap_or(0) as usize;
            let pfx = v
                .get("pfx")
                .and_then(|x| x.as_str())
                .unwrap_or("Qref")
                .to_string();
            let ok = v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false);
            let why = match v.get("why").and_then(|x| x.as_str()) {
                Some("morph") => Some("morph"),
                Some("grammar") => Some("grammar"),
                _ => None,
            };
            let truncated = v.get("truncated").and_then(|x| x.as_bool()).unwrap_or(false);
            let readings = v
                .get("readings")
                .and_then(|x| x.as_array())
                .cloned()
                .unwrap_or_default();
            let heads = v
                .get("heads")
                .and_then(|x| x.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|r| {
                            r.as_array().map(|xs| {
                                xs.iter()
                                    .filter_map(|s| s.as_str().map(str::to_string))
                                    .collect()
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            let keys = keys_of(&readings);
            self.tpl_cache.insert(
                (body.to_string(), n_refs, pfx),
                AnalyzeOut {
                    ok,
                    why,
                    readings,
                    heads,
                    truncated,
                    keys,
                },
            );
        }
    }

    pub fn save_disk_cache(&self, path: &Path) {
        if self.tpl_cache.is_empty() {
            return;
        }
        if let Some(dir) = path.parent() {
            if !dir.as_os_str().is_empty() {
                let _ = std::fs::create_dir_all(dir);
            }
        }
        let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
        if let Ok(f) = File::create(&tmp) {
            let mut w = BufWriter::new(f);
            let _ = writeln!(w, "{}", json!({"_ver": KIWI_VERSION}));
            let sorted: BTreeMap<_, _> = self.tpl_cache.iter().collect();
            for ((body, n_refs, pfx), out) in sorted {
                let row = json!({
                    "body": body,
                    "n_refs": n_refs,
                    "pfx": pfx,
                    "ok": out.ok,
                    "why": out.why,
                    "truncated": out.truncated,
                    "readings": out.readings,
                    "heads": out.heads,
                });
                if let Ok(line) = serde_json::to_string(&row) {
                    let _ = writeln!(w, "{line}");
                }
            }
            if w.flush().is_ok() {
                let _ = std::fs::rename(&tmp, path);
            }
        }
    }

    pub fn prepare_texts<'a, I>(&mut self, texts: I) -> Result<(), String>
    where
        I: IntoIterator<Item = &'a str>,
    {
        let Backend::PyKiwi(ref mut worker) = self.backend else {
            return Ok(());
        };
        let mut missing: Vec<TplKey> = Vec::new();
        let mut seen: HashSet<TplKey> = HashSet::new();
        for text in texts {
            if self.text_cache.contains_key(text) {
                continue;
            }
            let (body, refs, pfx) = template_of(text);
            let key = (body, refs.len(), pfx);
            if !self.tpl_cache.contains_key(&key) && seen.insert(key.clone()) {
                missing.push(key);
            }
        }
        if missing.is_empty() {
            return Ok(());
        }
        let body_refs: Vec<&str> = missing.iter().map(|(b, _, _)| b.as_str()).collect();
        let toks_batch = worker.tokenize_batch(&body_refs)?;
        for (key, raw_tokens) in missing.into_iter().zip(toks_batch.into_iter()) {
            let out = analyze_template_with_raw(&key.0, key.1, &key.2, &raw_tokens);
            self.tpl_cache.insert(key, out);
        }
        Ok(())
    }

    pub fn analyze(&mut self, text: &str) -> Result<AnalyzeOut, String> {
        if let Some(hit) = self.text_cache.get(text) {
            return Ok(hit.clone());
        }
        if let Backend::Precomputed(ref pre) = self.backend {
            let e = pre
                .get(text)
                .ok_or_else(|| format!("precomputed knp has no entry for {text:?}"))?;
            let out = AnalyzeOut {
                ok: e.ok,
                why: (!e.ok).then_some("precomputed"),
                readings: Vec::new(),
                heads: e.heads.clone(),
                truncated: e.truncated,
                keys: e.keys.clone(),
            };
            self.text_cache.insert(text.to_string(), out.clone());
            return Ok(out);
        }
        if !self.available() {
            return Err("knp analyzer is not available (Kiwi 0.25.1 unavailable)".to_string());
        }
        let (body, refs, pfx) = template_of(text);
        let key = (body, refs.len(), pfx);
        let tpl = if let Some(hit) = self.tpl_cache.get(&key) {
            hit.clone()
        } else {
            let raw_tokens = match &mut self.backend {
                Backend::PyKiwi(w) => {
                    let mut batch = w.tokenize_batch(&[key.0.as_str()])?;
                    batch.pop().unwrap_or_default()
                }
                Backend::TokenTable(tab) => tab
                    .get(&key.0)
                    .or_else(|| tab.get(text))
                    .cloned()
                    .ok_or_else(|| format!("token table has no entry for body={:?}", key.0))?,
                Backend::Off | Backend::Precomputed(_) => unreachable!(),
            };
            let computed = analyze_template_with_raw(&key.0, key.1, &key.2, &raw_tokens);
            self.tpl_cache.insert(key, computed.clone());
            computed
        };
        let out = instantiate_template(&tpl, &refs);
        self.text_cache.insert(text.to_string(), out.clone());
        Ok(out)
    }
}

pub fn to_knp_jsonl_value(text: &str, out: &AnalyzeOut) -> Value {
    json!({
        "text": text,
        "ok": out.ok,
        "truncated": out.truncated,
        "heads": out.heads,
        "keys": out.keys,
    })
}

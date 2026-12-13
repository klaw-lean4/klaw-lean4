use crate::rate::RateLimiter;
use crate::targets::{KeyField, TargetMode, TargetSpec};
use crate::xml_util::{parse_list_page, redact_oc, validate_xml, CatalogItem, XmlVerdict};
use anyhow::{anyhow, Context, Result};
use chrono::Local;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{Mutex, Semaphore};
use tokio::task::JoinSet;
use url::Url;

const DISPLAY: usize = 100;
const MAX_RETRIES: usize = 6;
const MAX_BACKOFF_SECS: f64 = 30.0;

#[derive(Debug, Clone)]
pub struct FetchConfig {
    pub oc: String,
    pub base_url: String,
    pub snapshot: PathBuf,
    pub reuse_from: Option<PathBuf>,
    pub rps: f64,
    pub workers: usize,
    pub limit: usize,
    pub list_only_override: bool,
}

#[derive(Debug, Serialize)]
struct ManifestRecord<'a> {
    serial: &'a str,
    law_id: &'a str,
    name: &'a str,
    kind: &'a str,
    eff: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    source: &'a Option<String>,
    bytes: u64,
    sha256: String,
}

#[derive(Debug, Serialize)]
struct UnavailRecord {
    serial: String,
    name: String,
    reason: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct FailRecord {
    serial: String,
    name: String,
    error: String,
}

pub struct StatusStore {
    path: PathBuf,
    lock: Mutex<()>,
}

impl StatusStore {
    pub fn new(snapshot: &Path) -> Self {
        Self {
            path: snapshot.join("status.json"),
            lock: Mutex::new(()),
        }
    }

    pub async fn update(&self, target: &str, mut info: serde_json::Value) {
        let _g = self.lock.lock().await;
        let mut root: serde_json::Map<String, serde_json::Value> =
            if let Ok(raw) = std::fs::read_to_string(&self.path) {
                serde_json::from_str(&raw).unwrap_or_default()
            } else {
                serde_json::Map::new()
            };
        if let Some(obj) = info.as_object_mut() {
            obj.insert(
                "updated_at".to_string(),
                serde_json::Value::String(Local::now().format("%Y-%m-%d %H:%M:%S").to_string()),
            );
        }
        root.insert(target.to_string(), info);
        if let Ok(data) = serde_json::to_vec_pretty(&root) {
            let _ = atomic_write(&self.path, &data);
        }
    }
}

pub fn atomic_write(path: &Path, data: &[u8]) -> Result<()> {
    let part = path.with_extension(
        path.extension()
            .map(|e| format!("{}.part", e.to_string_lossy()))
            .unwrap_or_else(|| "part".to_string()),
    );
    std::fs::write(&part, data).with_context(|| format!("write temp {}", part.display()))?;
    std::fs::rename(&part, path)
        .with_context(|| format!("rename {} -> {}", part.display(), path.display()))?;
    Ok(())
}

fn hardlink_or_copy(src: &Path, dst: &Path) -> Result<()> {
    let tmp = dst.with_extension("xml.part");
    let _ = std::fs::remove_file(&tmp);
    if std::fs::hard_link(src, &tmp).is_err() {
        std::fs::copy(src, &tmp)
            .with_context(|| format!("copy {} -> {}", src.display(), tmp.display()))?;
    }
    std::fs::rename(&tmp, dst)
        .with_context(|| format!("rename {} -> {}", tmp.display(), dst.display()))?;
    Ok(())
}

fn is_valid_cached_file(path: &Path) -> bool {
    std::fs::metadata(path).map(|m| m.len() >= 40).unwrap_or(false)
}

fn is_valid_cached_xml(path: &Path) -> bool {
    if !is_valid_cached_file(path) {
        return false;
    }
    match std::fs::read(path) {
        Ok(data) => matches!(validate_xml(&data), XmlVerdict::Valid),
        Err(_) => false,
    }
}

fn load_unavailable(path: &Path) -> HashSet<String> {
    let mut out = HashSet::new();
    if let Ok(file) = std::fs::File::open(path) {
        for line in BufReader::new(file).lines().map_while(Result::ok) {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&line) {
                if let Some(s) = v.get("serial").and_then(|x| x.as_str()) {
                    out.insert(s.to_string());
                }
            }
        }
    }
    out
}

fn load_prev_eff_map(reuse_dir: &Path) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let cat_path = reuse_dir.join("catalog.jsonl");
    if let Ok(file) = std::fs::File::open(cat_path) {
        for line in BufReader::new(file).lines().map_while(Result::ok) {
            if let Ok(item) = serde_json::from_str::<CatalogItem>(&line) {
                map.insert(item.serial, item.eff);
            }
        }
    }
    map
}

fn sha256_file(path: &Path) -> Result<(u64, String)> {
    let raw = std::fs::read(path)?;
    let bytes = raw.len() as u64;
    let mut hasher = Sha256::new();
    hasher.update(&raw);
    Ok((bytes, hex::encode(hasher.finalize())))
}

enum FetchError {
    Unavailable(String),
    Fatal(String),
}

async fn fetch_xml_url(
    client: &Client,
    limiter: &RateLimiter,
    url: &str,
    shutdown: &AtomicBool,
) -> std::result::Result<Vec<u8>, FetchError> {
    let safe_url = redact_oc(url);
    let mut last_err = String::new();
    for attempt in 0..MAX_RETRIES {
        if shutdown.load(Ordering::Relaxed) {
            return Err(FetchError::Fatal("shutdown requested".to_string()));
        }
        limiter.acquire().await;
        if shutdown.load(Ordering::Relaxed) {
            return Err(FetchError::Fatal("shutdown requested".to_string()));
        }
        match client.get(url).send().await {
            Ok(resp) => {
                let status = resp.status();
                if !status.is_success() {
                    last_err = format!("HTTP {status}");
                } else {
                    match resp.bytes().await {
                        Ok(b) => {
                            let bytes = b.to_vec();
                            match validate_xml(&bytes) {
                                XmlVerdict::Valid => return Ok(bytes),
                                XmlVerdict::Unavailable(msg) => {
                                    return Err(FetchError::Unavailable(msg));
                                }
                                XmlVerdict::HtmlError(msg) => last_err = msg,
                                XmlVerdict::Invalid(msg) => last_err = msg,
                            }
                        }
                        Err(e) => last_err = redact_oc(&e.to_string()),
                    }
                }
            }
            Err(e) => last_err = redact_oc(&e.to_string()),
        }
        if attempt + 1 < MAX_RETRIES {
            let backoff = (2.0_f64.powi(attempt as i32) * 1.5).min(MAX_BACKOFF_SECS);
            tokio::time::sleep(Duration::from_secs_f64(backoff)).await;
        }
    }
    Err(FetchError::Fatal(format!(
        "failed after {MAX_RETRIES} attempts for {safe_url}: {last_err}"
    )))
}

fn build_list_url(base_url: &str, spec: &TargetSpec, oc: &str, page: usize) -> Result<String> {
    let base = base_url.trim_end_matches('/');
    let mut url = Url::parse(&format!("{base}/lawSearch.do"))?;
    {
        let mut qp = url.query_pairs_mut();
        qp.append_pair("OC", oc);
        qp.append_pair("target", spec.api_target);
        qp.append_pair("type", "XML");
        qp.append_pair("display", &DISPLAY.to_string());
        qp.append_pair("page", &page.to_string());
        for &(k, v) in spec.list_extra_params {
            qp.append_pair(k, v);
        }
    }
    Ok(url.to_string())
}

fn build_body_url(base_url: &str, spec: &TargetSpec, oc: &str, item: &CatalogItem) -> Result<String> {
    let base = base_url.trim_end_matches('/');
    let mut url = Url::parse(&format!("{base}/{}", spec.body_endpoint))?;
    {
        let mut qp = url.query_pairs_mut();
        qp.append_pair("OC", oc);
        qp.append_pair("target", spec.api_target);
        qp.append_pair(spec.body_param, &item.serial);
        qp.append_pair("type", "XML");
        for &(k, v) in spec.body_extra_params {
            qp.append_pair(k, v);
        }
        if spec.body_efyd_from_eff && !item.eff.is_empty() {
            qp.append_pair("efYd", &item.eff);
        }
    }
    Ok(url.to_string())
}

fn page_path(list_dir: &Path, page: usize) -> PathBuf {
    list_dir.join(format!("page_{page:05}.xml"))
}

fn load_or_reuse_page(list_dir: &Path, reuse_list_dir: Option<&Path>, page: usize) -> Option<Vec<u8>> {
    let dst = page_path(list_dir, page);
    if is_valid_cached_xml(&dst) {
        return std::fs::read(&dst).ok();
    }
    if let Some(rl) = reuse_list_dir {
        let src = page_path(rl, page);
        if is_valid_cached_xml(&src) && hardlink_or_copy(&src, &dst).is_ok() {
            return std::fs::read(&dst).ok();
        }
    }
    None
}

async fn fetch_list_pages(
    client: &Client,
    limiter: &Arc<RateLimiter>,
    status: &Arc<StatusStore>,
    cfg: &FetchConfig,
    spec: &'static TargetSpec,
    list_dir: &Path,
    shutdown: &Arc<AtomicBool>,
) -> Result<Vec<CatalogItem>> {
    std::fs::create_dir_all(list_dir)?;
    let reuse_list_dir = spec
        .reuse_list_from
        .map(|rl| cfg.snapshot.join(rl).join("list"));

    // Page 1 first to discover totalCnt
    let p1_bytes = if let Some(b) = load_or_reuse_page(list_dir, reuse_list_dir.as_deref(), 1) {
        b
    } else {
        let url = build_list_url(&cfg.base_url, spec, &cfg.oc, 1)?;
        let data = fetch_xml_url(client, limiter, &url, shutdown)
            .await
            .map_err(|e| match e {
                FetchError::Unavailable(m) => anyhow!("list page 1 unavailable: {m}"),
                FetchError::Fatal(m) => anyhow!("list page 1 fatal: {m}"),
            })?;
        atomic_write(&page_path(list_dir, 1), &data)?;
        data
    };

    let (total_opt, p1_items) = parse_list_page(&p1_bytes, spec)?;
    drop(p1_bytes);

    let total_cnt = total_opt.unwrap_or(p1_items.len());
    let mut pages = ((total_cnt + DISPLAY - 1) / DISPLAY).max(1);
    if cfg.limit > 0 {
        let needed = ((cfg.limit + DISPLAY - 1) / DISPLAY).max(1);
        pages = pages.min(needed);
    }

    println!(
        "[list] target={} totalCnt={} pages={} (display={})",
        spec.dir_name, total_cnt, pages, DISPLAY
    );
    status
        .update(
            spec.dir_name,
            serde_json::json!({
                "phase": "list",
                "total_cnt": total_cnt,
                "pages_done": 1,
                "pages_total": pages,
            }),
        )
        .await;

    let mut page_items_map: HashMap<usize, Vec<CatalogItem>> = HashMap::new();
    page_items_map.insert(1, p1_items);

    let cached_pages = Arc::new(AtomicUsize::new(0));
    let done_pages = Arc::new(AtomicUsize::new(1));

    if pages > 1 {
        let sem = Arc::new(Semaphore::new(cfg.workers.max(1)));
        let mut join_set: JoinSet<Result<(usize, Vec<CatalogItem>, bool)>> = JoinSet::new();

        for pg in 2..=pages {
            if shutdown.load(Ordering::Relaxed) {
                break;
            }
            let permit = sem.clone().acquire_owned().await?;
            let client = client.clone();
            let limiter = limiter.clone();
            let shutdown = shutdown.clone();
            let oc = cfg.oc.clone();
            let base_url = cfg.base_url.clone();
            let list_dir = list_dir.to_path_buf();
            let reuse_list_dir = reuse_list_dir.clone();

            join_set.spawn(async move {
                let _permit = permit;
                if let Some(b) = load_or_reuse_page(&list_dir, reuse_list_dir.as_deref(), pg) {
                    let (_, items) = parse_list_page(&b, spec)?;
                    return Ok((pg, items, true));
                }
                let url = build_list_url(&base_url, spec, &oc, pg)?;
                let data = fetch_xml_url(&client, &limiter, &url, &shutdown)
                    .await
                    .map_err(|e| match e {
                        FetchError::Unavailable(m) => {
                            anyhow!("{} list page {pg} unavailable: {m}", spec.dir_name)
                        }
                        FetchError::Fatal(m) => {
                            anyhow!("{} list page {pg} fatal: {m}", spec.dir_name)
                        }
                    })?;
                atomic_write(&page_path(&list_dir, pg), &data)?;
                let (_, items) = parse_list_page(&data, spec)?;
                Ok((pg, items, false))
            });
        }

        let mut first_err: Option<anyhow::Error> = None;
        while let Some(res) = join_set.join_next().await {
            match res {
                Ok(Ok((pg, items, hit))) => {
                    if hit {
                        cached_pages.fetch_add(1, Ordering::Relaxed);
                    }
                    page_items_map.insert(pg, items);
                    let d = done_pages.fetch_add(1, Ordering::Relaxed) + 1;
                    if d % 50 == 0 || d == pages {
                        let c = cached_pages.load(Ordering::Relaxed);
                        println!(
                            "[list] {}: {}/{} pages (cached={})",
                            spec.dir_name, d, pages, c
                        );
                        status
                            .update(
                                spec.dir_name,
                                serde_json::json!({
                                    "phase": "list",
                                    "total_cnt": total_cnt,
                                    "pages_done": d,
                                    "pages_total": pages,
                                    "cached_pages": c,
                                }),
                            )
                            .await;
                    }
                }
                Ok(Err(e)) => {
                    if first_err.is_none() {
                        first_err = Some(e);
                    }
                }
                Err(e) => {
                    if first_err.is_none() {
                        first_err = Some(anyhow!("list task join error: {e}"));
                    }
                }
            }
        }
        if let Some(e) = first_err {
            return Err(e);
        }
    }

    // Reassemble in deterministic page order and deduplicate by serial
    let mut seen = HashSet::new();
    let mut items = Vec::new();
    for pg in 1..=pages {
        if let Some(pg_items) = page_items_map.remove(&pg) {
            for it in pg_items {
                if seen.insert(it.serial.clone()) {
                    items.push(it);
                }
            }
        }
    }
    println!(
        "[list] {}: unique items={} (reused_pages={})",
        spec.dir_name,
        items.len(),
        cached_pages.load(Ordering::Relaxed)
    );
    Ok(items)
}

fn load_derived_items(
    snapshot: &Path,
    source_dir: &str,
    key_field: KeyField,
    limit: usize,
) -> Result<Vec<CatalogItem>> {
    let cat_path = snapshot.join(source_dir).join("catalog.jsonl");
    let file = std::fs::File::open(&cat_path)
        .with_context(|| format!("missing source catalog {}", cat_path.display()))?;
    let mut seen = HashSet::new();
    let mut items = Vec::new();
    for line in BufReader::new(file).lines().map_while(Result::ok) {
        if line.trim().is_empty() {
            continue;
        }
        let src: CatalogItem = serde_json::from_str(&line)?;
        let key = match key_field {
            KeyField::Serial => src.serial.clone(),
            KeyField::LawId => src.law_id.clone(),
        };
        if key.is_empty() || !seen.insert(key.clone()) {
            continue;
        }
        items.push(CatalogItem {
            serial: key.clone(),
            law_id: src.law_id,
            name: src.name,
            kind: src.kind,
            eff: src.eff,
            source: None,
        });
        if limit > 0 && items.len() >= limit {
            break;
        }
    }
    Ok(items)
}

fn write_catalog(out_dir: &Path, items: &[CatalogItem]) -> Result<()> {
    let cat_path = out_dir.join("catalog.jsonl");
    let part = out_dir.join("catalog.jsonl.part");
    {
        let file = std::fs::File::create(&part)?;
        let mut w = BufWriter::new(file);
        for it in items {
            serde_json::to_writer(&mut w, it)?;
            w.write_all(b"\n")?;
        }
        w.flush()?;
    }
    std::fs::rename(&part, &cat_path)?;
    Ok(())
}

fn write_manifest(out_dir: &Path, body_dir: &Path, items: &[CatalogItem]) -> Result<usize> {
    let manifest_path = out_dir.join("manifest.jsonl");
    let part = out_dir.join("manifest.jsonl.part");
    let mut written = 0usize;
    {
        let file = std::fs::File::create(&part)?;
        let mut w = BufWriter::new(file);
        for it in items {
            let dst = body_dir.join(format!("{}.xml", it.serial));
            if !is_valid_cached_file(&dst) {
                continue;
            }
            let (bytes, sha256) = sha256_file(&dst)?;
            let rec = ManifestRecord {
                serial: &it.serial,
                law_id: &it.law_id,
                name: &it.name,
                kind: &it.kind,
                eff: &it.eff,
                source: &it.source,
                bytes,
                sha256,
            };
            serde_json::to_writer(&mut w, &rec)?;
            w.write_all(b"\n")?;
            written += 1;
        }
        w.flush()?;
    }
    std::fs::rename(&part, &manifest_path)?;
    Ok(written)
}

pub async fn run_target(
    client: &Client,
    limiter: &Arc<RateLimiter>,
    status: &Arc<StatusStore>,
    cfg: &FetchConfig,
    spec: &'static TargetSpec,
    shutdown: &Arc<AtomicBool>,
) -> Result<()> {
    let out_dir = cfg.snapshot.join(spec.dir_name);
    let body_dir = out_dir.join("body");
    std::fs::create_dir_all(&out_dir)?;

    let mut items = match spec.mode {
        TargetMode::ListAndBody | TargetMode::ListOnly => {
            let list_dir = out_dir.join("list");
            fetch_list_pages(client, limiter, status, cfg, spec, &list_dir, shutdown).await?
        }
        TargetMode::DerivedBody {
            source_dir,
            key_field,
        } => {
            let derived = load_derived_items(&cfg.snapshot, source_dir, key_field, cfg.limit)?;
            println!(
                "[derived] target={} source={} unique_keys={}",
                spec.dir_name,
                source_dir,
                derived.len()
            );
            derived
        }
    };

    if cfg.limit > 0 && items.len() > cfg.limit {
        items.truncate(cfg.limit);
    }

    write_catalog(&out_dir, &items)?;

    if matches!(spec.mode, TargetMode::ListOnly) || cfg.list_only_override {
        status
            .update(
                spec.dir_name,
                serde_json::json!({
                    "phase": "done_list_only",
                    "total": items.len(),
                    "cached": items.len(),
                }),
            )
            .await;
        println!(
            "[done] target={} list-only catalog={}",
            spec.dir_name,
            items.len()
        );
        return Ok(());
    }

    std::fs::create_dir_all(&body_dir)?;

    let unavail_path = out_dir.join("unavailable.jsonl");
    let known_unavail = load_unavailable(&unavail_path);

    let prev_target_dir = cfg
        .reuse_from
        .as_ref()
        .map(|r| r.join(spec.dir_name));
    let prev_body_dir = prev_target_dir.as_ref().map(|d| d.join("body"));
    let prev_eff_map = prev_target_dir
        .as_ref()
        .filter(|d| d.join("catalog.jsonl").exists() && d.join("body").is_dir())
        .map(|d| load_prev_eff_map(d))
        .unwrap_or_default();

    let mut to_fetch = Vec::new();
    let mut cached_count = 0usize;
    let mut reused_count = 0usize;
    let mut skipped_source = 0usize;
    let mut skipped_unavail = 0usize;

    for it in &items {
        let dst = body_dir.join(format!("{}.xml", it.serial));
        if is_valid_cached_file(&dst) {
            cached_count += 1;
            continue;
        }
        if !spec.skip_sources.is_empty() {
            if let Some(src) = it.source.as_deref() {
                if spec.skip_sources.contains(&src) {
                    skipped_source += 1;
                    continue;
                }
            }
        }
        if known_unavail.contains(&it.serial) {
            skipped_unavail += 1;
            continue;
        }
        if let Some(pbd) = prev_body_dir.as_ref() {
            if prev_eff_map.get(&it.serial).map(|s| s.as_str()) == Some(it.eff.as_str()) {
                let psrc = pbd.join(format!("{}.xml", it.serial));
                if is_valid_cached_file(&psrc) && hardlink_or_copy(&psrc, &dst).is_ok() {
                    reused_count += 1;
                    continue;
                }
            }
        }
        to_fetch.push(it.clone());
    }

    println!(
        "[body] target={} total={} already_cached={} reused_prev={} skipped_source={} known_unavail={} to_fetch={} rps={} workers={}",
        spec.dir_name,
        items.len(),
        cached_count,
        reused_count,
        skipped_source,
        skipped_unavail,
        to_fetch.len(),
        cfg.rps,
        cfg.workers
    );
    status
        .update(
            spec.dir_name,
            serde_json::json!({
                "phase": "body",
                "total": items.len(),
                "cached": cached_count + reused_count,
                "reused_prev": reused_count,
                "to_fetch": to_fetch.len(),
                "skipped_source": skipped_source,
                "unavailable": skipped_unavail,
                "failed": 0,
            }),
        )
        .await;

    let t0 = Instant::now();
    let fetched = Arc::new(AtomicUsize::new(0));
    let unavail_now = Arc::new(AtomicUsize::new(0));
    let failed_vec: Arc<Mutex<Vec<FailRecord>>> = Arc::new(Mutex::new(Vec::new()));
    let unavail_file = Arc::new(Mutex::new(
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&unavail_path)?,
    ));

    let total_to_fetch = to_fetch.len();
    if total_to_fetch > 0 {
        let sem = Arc::new(Semaphore::new(cfg.workers.max(1)));
        let mut join_set = JoinSet::new();

        for it in to_fetch {
            if shutdown.load(Ordering::Relaxed) {
                break;
            }
            let permit = sem.clone().acquire_owned().await?;
            let client = client.clone();
            let limiter = limiter.clone();
            let status = status.clone();
            let shutdown = shutdown.clone();
            let body_dir = body_dir.clone();
            let oc = cfg.oc.clone();
            let base_url = cfg.base_url.clone();
            let fetched = fetched.clone();
            let unavail_now = unavail_now.clone();
            let failed_vec = failed_vec.clone();
            let unavail_file = unavail_file.clone();
            let total_items = items.len();
            let base_cached = cached_count + reused_count;

            join_set.spawn(async move {
                let _permit = permit;
                if shutdown.load(Ordering::Relaxed) {
                    return;
                }
                let url = match build_body_url(&base_url, spec, &oc, &it) {
                    Ok(u) => u,
                    Err(e) => {
                        let mut f = failed_vec.lock().await;
                        f.push(FailRecord {
                            serial: it.serial,
                            name: it.name,
                            error: redact_oc(&e.to_string()),
                        });
                        return;
                    }
                };
                match fetch_xml_url(&client, &limiter, &url, &shutdown).await {
                    Ok(data) => {
                        let dst = body_dir.join(format!("{}.xml", it.serial));
                        if let Err(e) = atomic_write(&dst, &data) {
                            let mut f = failed_vec.lock().await;
                            f.push(FailRecord {
                                serial: it.serial,
                                name: it.name,
                                error: e.to_string(),
                            });
                            return;
                        }
                        let fnow = fetched.fetch_add(1, Ordering::Relaxed) + 1;
                        let unow = unavail_now.load(Ordering::Relaxed);
                        let fail_cnt = failed_vec.lock().await.len();
                        let done_now = fnow + unow + fail_cnt;
                        if done_now % 200 == 0 || done_now == total_to_fetch {
                            let dt = t0.elapsed().as_secs_f64().max(0.1);
                            let rate = done_now as f64 / dt;
                            let rem = (total_to_fetch.saturating_sub(done_now)) as f64 / rate.max(0.1);
                            println!(
                                "[body] {}: {}/{} (fetched={}, reused={}, unavail={}, failed={}, {:.2} req/s, eta={:.1}m)",
                                spec.dir_name,
                                base_cached + fnow,
                                total_items,
                                fnow,
                                reused_count,
                                unow,
                                fail_cnt,
                                rate,
                                rem / 60.0
                            );
                            status
                                .update(
                                    spec.dir_name,
                                    serde_json::json!({
                                        "phase": "body",
                                        "total": total_items,
                                        "cached": base_cached + fnow,
                                        "reused_prev": reused_count,
                                        "fetched_now": fnow,
                                        "skipped_source": skipped_source,
                                        "unavailable": skipped_unavail + unow,
                                        "failed": fail_cnt,
                                        "rps": (rate * 100.0).round() / 100.0,
                                        "eta_min": ((rem / 60.0) * 10.0).round() / 10.0,
                                    }),
                                )
                                .await;
                        }
                    }
                    Err(FetchError::Unavailable(reason)) => {
                        unavail_now.fetch_add(1, Ordering::Relaxed);
                        let rec = UnavailRecord {
                            serial: it.serial,
                            name: it.name,
                            reason,
                        };
                        if let Ok(line) = serde_json::to_string(&rec) {
                            let mut uf = unavail_file.lock().await;
                            let _ = writeln!(uf, "{line}");
                            let _ = uf.flush();
                        }
                    }
                    Err(FetchError::Fatal(err)) => {
                        if shutdown.load(Ordering::Relaxed) && err == "shutdown requested" {
                            return;
                        }
                        println!(
                            "[body] FAIL {} {} ({}): {}",
                            spec.dir_name, it.serial, it.name, err
                        );
                        let mut f = failed_vec.lock().await;
                        f.push(FailRecord {
                            serial: it.serial,
                            name: it.name,
                            error: err,
                        });
                    }
                }
            });
        }

        while join_set.join_next().await.is_some() {}
    }

    let fetched_final = fetched.load(Ordering::Relaxed);
    let unavail_final = unavail_now.load(Ordering::Relaxed);
    let failed_final = failed_vec.lock().await;
    let failed_count = failed_final.len();

    if failed_count > 0 {
        let fail_path = out_dir.join("failed.jsonl");
        let part = out_dir.join("failed.jsonl.part");
        let mut w = BufWriter::new(std::fs::File::create(&part)?);
        for r in failed_final.iter() {
            serde_json::to_writer(&mut w, r)?;
            w.write_all(b"\n")?;
        }
        w.flush()?;
        std::fs::rename(&part, &fail_path)?;
    }

    let written = write_manifest(&out_dir, &body_dir, &items)?;
    let dt = t0.elapsed().as_secs_f64();

    let phase = if shutdown.load(Ordering::Relaxed) {
        "interrupted"
    } else {
        "done"
    };
    status
        .update(
            spec.dir_name,
            serde_json::json!({
                "phase": phase,
                "total": items.len(),
                "cached": written,
                "reused_prev": reused_count,
                "fetched_now": fetched_final,
                "skipped_source": skipped_source,
                "unavailable": skipped_unavail + unavail_final,
                "failed": failed_count,
                "elapsed_sec": (dt * 10.0).round() / 10.0,
            }),
        )
        .await;
    println!(
        "[done] target={} manifest={}/{} reused={} fetched_now={} unavail={} failed={} elapsed={:.1}s",
        spec.dir_name,
        written,
        items.len(),
        reused_count,
        fetched_final,
        unavail_final,
        failed_count,
        dt
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::targets::find_target;

    #[test]
    fn builds_urls_with_trimmed_base_url() {
        let law = find_target("law").unwrap();
        let list_url = build_list_url("https://www.law.go.kr/DRF/", law, "TESTKEY", 2).unwrap();
        assert!(list_url.starts_with("https://www.law.go.kr/DRF/lawSearch.do?"));
        assert!(!list_url.contains("//lawSearch.do"));
        assert!(list_url.contains("target=law"));
        assert!(list_url.contains("page=2"));

        let item = CatalogItem {
            serial: "253527".to_string(),
            law_id: "010719".to_string(),
            name: "test".to_string(),
            kind: "법률".to_string(),
            eff: "20230808".to_string(),
            source: None,
        };
        let eflaw = find_target("eflaw_current").unwrap();
        let body_url = build_body_url("https://example.test/DRF", eflaw, "TESTKEY", &item).unwrap();
        assert!(body_url.starts_with("https://example.test/DRF/lawService.do?"));
        assert!(body_url.contains("target=eflaw"));
        assert!(body_url.contains("MST=253527"));
        assert!(body_url.contains("efYd=20230808"));
    }
}

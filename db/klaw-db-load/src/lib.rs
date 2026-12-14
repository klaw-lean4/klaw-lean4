//! `#388` Part 5 (Plane 2) / `#366` 트랙 4: `klaw-xml` 직결 PostgreSQL 17+ 스트리밍 `COPY BINARY` & 멱등 SQL 적재기.

pub mod copy_bin;

use copy_bin::{PgCopyBinaryWriter, PgDate};
use klaw_xml::{parse_law_bytes, Art, Law};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

const INFO_TAGS: &[&str] = &["기본정보", "자치법규기본정보", "행정규칙기본정보"];
const PROMUL_DATE_TAGS: &[&str] = &["공포일자", "발령일자"];
const PROMUL_NO_TAGS: &[&str] = &["공포번호", "발령번호"];
const SERIAL_TAGS: &[&str] = &["법령일련번호", "행정규칙일련번호", "자치법규일련번호"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArticleRow {
    pub mst: String,
    pub law_id: String,
    pub part: String,
    pub jo: i32,
    pub jo_br: i32,
    pub ord: i32,
    pub effective: Option<PgDate>,
    pub valid_start: PgDate,
    pub valid_end: Option<PgDate>,
    pub title: String,
    pub body_json: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VersionRecord {
    pub mst: String,
    pub law_id: String,
    pub kind: String,
    pub level: String,
    pub name: String,
    pub promulgated: Option<PgDate>,
    pub promul_no: String,
    pub effective: PgDate,
    pub valid_start: PgDate,
    pub valid_end: Option<PgDate>,
    pub raw_hash: String,
    pub fetched_on: PgDate,
    pub raw_xml: Vec<u8>,
    pub articles: Vec<ArticleRow>,
    pub dup_articles: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CopyBundleSummary {
    pub files_loaded: usize,
    pub laws_loaded: usize,
    pub articles_loaded: usize,
    pub dup_articles: usize,
    pub copy_files: Vec<String>,
    pub sql_script: String,
}

/// 법종구분 문자열을 7단계 위계 이름으로 정규화한다 (`db/loader.py` 동치).
pub fn normalize_level(kind: &str, raw_kind: &str) -> String {
    let rk = raw_kind.trim();
    if kind == "admrul" {
        return "행정규칙".into();
    }
    if kind == "ordin" {
        return if rk.contains("규칙") {
            "규칙".into()
        } else {
            "조례".into()
        };
    }
    if rk.contains("헌법") {
        "헌법".into()
    } else if rk.contains("법률") {
        "법률".into()
    } else if rk.contains("대통령령") || rk.contains("긴급명령") || rk.contains("긴급재정") {
        "대통령령".into()
    } else if rk.contains("총리령") || rk.contains("부령") || rk.contains("규칙") {
        "총리령·부령".into()
    } else if rk.is_empty() {
        "법률".into()
    } else {
        rk.to_string()
    }
}

pub fn format_daterange(start: PgDate, end: Option<PgDate>) -> String {
    match end {
        None => format!("[{},)", start.iso()),
        Some(ub) => format!("[{},{})", start.iso(), ub.iso()),
    }
}

fn article_plain_text(art: &Art) -> String {
    let mut parts = Vec::new();
    let t = art.text.trim();
    if !t.is_empty() {
        parts.push(t.to_string());
    }
    for p in &art.paras {
        let pt = p.text.trim();
        if !pt.is_empty() {
            parts.push(pt.to_string());
        }
        for it in &p.items {
            let it_t = it.text.trim();
            if !it_t.is_empty() {
                parts.push(it_t.to_string());
            }
            for sub in &it.subs {
                let st = sub.text.trim();
                if !st.is_empty() {
                    parts.push(st.to_string());
                }
            }
        }
    }
    parts.join("\n")
}

fn int_to_i64(v: &klaw_xml::py::Int) -> i64 {
    match v {
        klaw_xml::py::Int::Small(x) => *x,
        klaw_xml::py::Int::Big(s) => s.parse::<i64>().unwrap_or(0),
    }
}

fn article_body_json(art: &Art) -> Result<String, String> {
    let mut law_stub = String::new();
    // klaw-xml AST 와 동일한 JSON 구조를 보장하기 위해 serde_json::Value 로 직렬화한다.
    let paras: Vec<Value> = art
        .paras
        .iter()
        .map(|p| {
            let items: Vec<Value> = p
                .items
                .iter()
                .map(|it| {
                    let subs: Vec<Value> = it
                        .subs
                        .iter()
                        .map(|s| {
                            json!({
                                "no": int_to_i64(&s.no),
                                "text": s.text,
                            })
                        })
                        .collect();
                    json!({
                        "no": int_to_i64(&it.no),
                        "text": it.text,
                        "subs": subs,
                    })
                })
                .collect();
            json!({
                "no": int_to_i64(&p.no),
                "text": p.text,
                "deleted": p.deleted,
                "items": items,
            })
        })
        .collect();
    let code_i64 = int_to_i64(&art.code);
    let body = json!({
        "code": code_i64,
        "title": art.title,
        "text": art.text,
        "deleted": art.deleted,
        "paras": paras,
    });
    law_stub.push_str(&serde_json::to_string(&body).map_err(|e| e.to_string())?);
    Ok(law_stub)
}

fn extract_xml_info_fields(raw_xml: &[u8]) -> (String, Option<PgDate>, String) {
    let Ok(xml_str) = std::str::from_utf8(raw_xml) else {
        return (String::new(), None, String::new());
    };
    let Ok(doc) = roxmltree::Document::parse(xml_str) else {
        return (String::new(), None, String::new());
    };
    let root = doc.root_element();
    let info = INFO_TAGS
        .iter()
        .find_map(|tag| root.children().find(|n| n.is_element() && n.tag_name().name() == *tag))
        .unwrap_or(root);
    let first_tag = |tags: &[&str]| -> String {
        for &t in tags {
            if let Some(el) = info.children().find(|n| n.is_element() && n.tag_name().name() == t) {
                if let Some(txt) = el.text() {
                    let trimmed = txt.trim();
                    if !trimmed.is_empty() {
                        return trimmed.to_string();
                    }
                }
            }
        }
        String::new()
    };
    let serial = first_tag(SERIAL_TAGS);
    let prom_date = PgDate::parse_flexible(&first_tag(PROMUL_DATE_TAGS));
    let prom_no = first_tag(PROMUL_NO_TAGS);
    (serial, prom_date, prom_no)
}

fn sha256_hex(bytes: &[u8]) -> String {
    let d = Sha256::digest(bytes);
    let mut s = String::with_capacity(64);
    for b in d {
        use std::fmt::Write;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

/// 원문 XML 바이트를 `klaw-xml` 로 파싱해 Plane 2 `VersionRecord` 로 변환한다.
pub fn extract_version_record_bytes(
    xml_path: &Path,
    raw_xml: Vec<u8>,
    kind: &str,
    fetched_on: PgDate,
) -> Result<VersionRecord, String> {
    let path_str = xml_path.to_string_lossy();
    let parsed: Law = parse_law_bytes(&path_str, &raw_xml, false, None, false)?;
    if parsed.id.trim().is_empty() {
        return Err(format!("법령ID가 비어 있음: {}", xml_path.display()));
    }
    let raw_hash = sha256_hex(&raw_xml);
    let stem = xml_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("unknown");
    let (serial_xml, promulgated, promul_no) = extract_xml_info_fields(&raw_xml);
    let serial = if serial_xml.is_empty() {
        stem.to_string()
    } else {
        serial_xml
    };
    let law_id = format!("{kind}:{}", parsed.id.trim());
    let mst = format!("{kind}:{serial}");
    let effective = PgDate::parse_flexible(&parsed.effective)
        .or(promulgated)
        .unwrap_or(fetched_on);
    let level = normalize_level(kind, &parsed.kind);
    let name = if parsed.name.trim().is_empty() {
        stem.to_string()
    } else {
        parsed.name.trim().to_string()
    };

    let mut seen_counts: HashMap<(String, i32, i32), i32> = HashMap::new();
    let mut articles = Vec::with_capacity(parsed.articles.len());
    let mut dup_articles = 0usize;

    for art in &parsed.articles {
        let code_i64 = int_to_i64(&art.code);
        let jo = code_i64.div_euclid(1000) as i32;
        let jo_br = code_i64.rem_euclid(1000) as i32;
        let part = "본칙".to_string();
        let key = (part.clone(), jo, jo_br);
        let ord = *seen_counts.get(&key).unwrap_or(&0);
        seen_counts.insert(key, ord + 1);
        if ord > 0 {
            dup_articles += 1;
        }
        let art_eff = art.effective.as_deref().and_then(PgDate::parse_flexible);
        let body_json = article_body_json(art)?;
        let text = article_plain_text(art);
        articles.push(ArticleRow {
            mst: mst.clone(),
            law_id: law_id.clone(),
            part,
            jo,
            jo_br,
            ord,
            effective: art_eff,
            valid_start: art_eff.unwrap_or(effective),
            valid_end: None,
            title: art.title.clone(),
            body_json,
            text,
        });
    }

    Ok(VersionRecord {
        mst,
        law_id,
        kind: kind.to_string(),
        level,
        name,
        promulgated,
        promul_no,
        effective,
        valid_start: effective,
        valid_end: None,
        raw_hash,
        fetched_on,
        raw_xml,
        articles,
        dup_articles,
    })
}

pub fn extract_version_record(xml_path: &Path, kind: &str, fetched_on: PgDate) -> Result<VersionRecord, String> {
    let raw_xml = fs::read(xml_path).map_err(|e| format!("{}: {e}", xml_path.display()))?;
    extract_version_record_bytes(xml_path, raw_xml, kind, fetched_on)
}

/// 동일 `law_id` 의 판본들을 시행일 순으로 정렬해 `EXCLUDE USING gist (law_id WITH =, valid WITH &&)` 위반이 없도록
/// `[eff_i, eff_{i+1})` 반열린 구간을 결정적으로 부여한다.
pub fn assign_valid_ranges(records: Vec<VersionRecord>) -> Vec<VersionRecord> {
    let mut by_law: BTreeMap<String, Vec<VersionRecord>> = BTreeMap::new();
    for r in records {
        by_law.entry(r.law_id.clone()).or_default().push(r);
    }

    let min_date = PgDate::new(1900, 1, 1).unwrap();
    let mut out = Vec::new();
    for (_law_id, mut vers) in by_law {
        vers.sort_by(|a, b| {
            a.effective
                .cmp(&b.effective)
                .then_with(|| a.promulgated.unwrap_or(min_date).cmp(&b.promulgated.unwrap_or(min_date)))
                .then_with(|| a.mst.cmp(&b.mst))
        });
        let mut deduped: Vec<VersionRecord> = Vec::with_capacity(vers.len());
        for v in vers {
            if let Some(last) = deduped.last_mut() {
                if last.effective == v.effective {
                    *last = v;
                    continue;
                }
            }
            deduped.push(v);
        }
        let n = deduped.len();
        let next_effs: Vec<Option<PgDate>> = (0..n)
            .map(|i| if i + 1 < n { Some(deduped[i + 1].effective) } else { None })
            .collect();

        for (mut v, next_eff) in deduped.into_iter().zip(next_effs) {
            v.valid_start = v.effective;
            v.valid_end = next_eff;
            for a in &mut v.articles {
                let mut a_start = match a.effective {
                    Some(ae) if ae >= v.effective => ae,
                    _ => v.effective,
                };
                if let Some(ne) = next_eff {
                    if a_start >= ne {
                        a_start = v.effective;
                    }
                }
                a.valid_start = a_start;
                a.valid_end = next_eff;
            }
            out.push(v);
        }
    }
    out
}

pub fn discover_xml_files(raw_dir: &Path, kind: &str) -> Vec<PathBuf> {
    let candidates = [
        raw_dir.join(kind).join("body"),
        raw_dir.join(kind),
        raw_dir.to_path_buf(),
    ];
    for d in candidates {
        if d.is_dir() {
            if let Ok(rd) = fs::read_dir(&d) {
                let mut xmls: Vec<PathBuf> = rd
                    .flatten()
                    .map(|e| e.path())
                    .filter(|p| p.is_file() && p.extension().and_then(|s| s.to_str()) == Some("xml"))
                    .collect();
                xmls.sort();
                if !xmls.is_empty() {
                    return xmls;
                }
            }
        }
    }
    Vec::new()
}

pub fn load_directory(
    raw_dir: &Path,
    kinds: &[String],
    fetched_on: PgDate,
    limit: usize,
) -> Result<Vec<VersionRecord>, String> {
    let mut records = Vec::new();
    for kind in kinds {
        let mut files = discover_xml_files(raw_dir, kind);
        if limit > 0 && files.len() > limit {
            files.truncate(limit);
        }
        for p in files {
            records.push(extract_version_record(&p, kind, fetched_on)?);
        }
    }
    Ok(assign_valid_ranges(records))
}

/// PostgreSQL 17 `COPY ... FROM '...' WITH (FORMAT binary)` 스트리밍 번들을 생성한다 (`#388` Part 5 G3: 192K <3분, RSS <2GB).
pub fn write_copy_binary_bundle(
    out_dir: &Path,
    records: &[VersionRecord],
    fetched_on: PgDate,
    kinds: &[String],
    note: &str,
) -> Result<CopyBundleSummary, String> {
    fs::create_dir_all(out_dir).map_err(|e| e.to_string())?;

    let raw_doc_p = out_dir.join("raw_doc.pgbin");
    let law_p = out_dir.join("law.pgbin");
    let ver_p = out_dir.join("law_version.pgbin");
    let art_p = out_dir.join("article.pgbin");
    let outbox_p = out_dir.join("es_outbox.pgbin");

    // 1. raw_doc.pgbin (hash, kind, fetched_on, xml)
    {
        let mut w = PgCopyBinaryWriter::new(BufWriter::new(File::create(&raw_doc_p).map_err(|e| e.to_string())?))
            .map_err(|e| e.to_string())?;
        let mut seen_hash = BTreeSet::new();
        for r in records {
            if !seen_hash.insert(r.raw_hash.as_str()) {
                continue;
            }
            w.begin_row(4).map_err(|e| e.to_string())?;
            w.write_text(&r.raw_hash).map_err(|e| e.to_string())?;
            w.write_text(&r.kind).map_err(|e| e.to_string())?;
            w.write_date(r.fetched_on).map_err(|e| e.to_string())?;
            w.write_bytes(&r.raw_xml).map_err(|e| e.to_string())?;
        }
        w.finish().map_err(|e| e.to_string())?;
    }

    // 2. law.pgbin (law_id, kind, level)
    let mut seen_laws = BTreeSet::new();
    {
        let mut w = PgCopyBinaryWriter::new(BufWriter::new(File::create(&law_p).map_err(|e| e.to_string())?))
            .map_err(|e| e.to_string())?;
        for r in records {
            if !seen_laws.insert(r.law_id.as_str()) {
                continue;
            }
            w.begin_row(3).map_err(|e| e.to_string())?;
            w.write_text(&r.law_id).map_err(|e| e.to_string())?;
            w.write_text(&r.kind).map_err(|e| e.to_string())?;
            w.write_text(&r.level).map_err(|e| e.to_string())?;
        }
        w.finish().map_err(|e| e.to_string())?;
    }

    // 3. law_version.pgbin (mst, law_id, name, promulgated, promul_no, effective, valid, raw_hash)
    {
        let mut w = PgCopyBinaryWriter::new(BufWriter::new(File::create(&ver_p).map_err(|e| e.to_string())?))
            .map_err(|e| e.to_string())?;
        for r in records {
            w.begin_row(8).map_err(|e| e.to_string())?;
            w.write_text(&r.mst).map_err(|e| e.to_string())?;
            w.write_text(&r.law_id).map_err(|e| e.to_string())?;
            w.write_text(&r.name).map_err(|e| e.to_string())?;
            w.write_opt_date(r.promulgated).map_err(|e| e.to_string())?;
            w.write_text(&r.promul_no).map_err(|e| e.to_string())?;
            w.write_date(r.effective).map_err(|e| e.to_string())?;
            w.write_daterange(r.valid_start, r.valid_end).map_err(|e| e.to_string())?;
            w.write_text(&r.raw_hash).map_err(|e| e.to_string())?;
        }
        w.finish().map_err(|e| e.to_string())?;
    }

    // 4. article.pgbin (mst, law_id, part, jo, jo_br, ord, valid, title, body, text)
    let mut articles_loaded = 0usize;
    let mut dup_articles = 0usize;
    {
        let mut w = PgCopyBinaryWriter::new(BufWriter::new(File::create(&art_p).map_err(|e| e.to_string())?))
            .map_err(|e| e.to_string())?;
        for r in records {
            dup_articles += r.dup_articles;
            for a in &r.articles {
                articles_loaded += 1;
                w.begin_row(10).map_err(|e| e.to_string())?;
                w.write_text(&a.mst).map_err(|e| e.to_string())?;
                w.write_text(&a.law_id).map_err(|e| e.to_string())?;
                w.write_text(&a.part).map_err(|e| e.to_string())?;
                w.write_i32(a.jo).map_err(|e| e.to_string())?;
                w.write_i32(a.jo_br).map_err(|e| e.to_string())?;
                w.write_i32(a.ord).map_err(|e| e.to_string())?;
                w.write_daterange(a.valid_start, a.valid_end).map_err(|e| e.to_string())?;
                w.write_text(&a.title).map_err(|e| e.to_string())?;
                w.write_jsonb_str(&a.body_json).map_err(|e| e.to_string())?;
                w.write_text(&a.text).map_err(|e| e.to_string())?;
            }
        }
        w.finish().map_err(|e| e.to_string())?;
    }

    // 5. es_outbox.pgbin (mst, op)
    {
        let mut w = PgCopyBinaryWriter::new(BufWriter::new(File::create(&outbox_p).map_err(|e| e.to_string())?))
            .map_err(|e| e.to_string())?;
        for r in records {
            w.begin_row(2).map_err(|e| e.to_string())?;
            w.write_text(&r.mst).map_err(|e| e.to_string())?;
            w.write_text("upsert").map_err(|e| e.to_string())?;
        }
        w.finish().map_err(|e| e.to_string())?;
    }

    let laws_loaded = seen_laws.len();
    let files_loaded = records.len();
    let kinds_arr = sql_text_array(kinds);
    let abs_out = fs::canonicalize(out_dir).unwrap_or_else(|_| out_dir.to_path_buf());
    let norm_out = abs_out.to_string_lossy().replace('\\', "/");
    let clean_out = norm_out.strip_prefix("//?/").unwrap_or(&norm_out);
    let cd_escaped = clean_out.replace('\'', "''");
    let sql_path = out_dir.join("load_bundle.sql");
    let script = format!(
        "-- klaw-db-load COPY BINARY 트랜잭션 적재 스크립트\n\
         \\cd '{cd_escaped}'\n\
         BEGIN;\n\
         INSERT INTO load_log (snap_date, kinds, status, note) VALUES ({}::date, {}, 'running', {});\n\
         CREATE TEMP TABLE _stg_raw_doc (LIKE raw_doc) ON COMMIT DROP;\n\
         CREATE TEMP TABLE _stg_law (LIKE law) ON COMMIT DROP;\n\
         CREATE TEMP TABLE _stg_law_version (mst text, law_id text, name text, promulgated date, promul_no text, effective date, valid daterange, raw_hash text) ON COMMIT DROP;\n\
         CREATE TEMP TABLE _stg_article (mst text, law_id text, part text, jo int, jo_br int, ord int, valid daterange, title text, body jsonb, text text) ON COMMIT DROP;\n\
         \\copy _stg_raw_doc (hash, kind, fetched_on, xml) FROM 'raw_doc.pgbin' WITH (FORMAT binary)\n\
         \\copy _stg_law (law_id, kind, level) FROM 'law.pgbin' WITH (FORMAT binary)\n\
         \\copy _stg_law_version (mst, law_id, name, promulgated, promul_no, effective, valid, raw_hash) FROM 'law_version.pgbin' WITH (FORMAT binary)\n\
         \\copy _stg_article (mst, law_id, part, jo, jo_br, ord, valid, title, body, text) FROM 'article.pgbin' WITH (FORMAT binary)\n\
         INSERT INTO raw_doc SELECT * FROM _stg_raw_doc ON CONFLICT (hash) DO NOTHING;\n\
         INSERT INTO law SELECT * FROM _stg_law ON CONFLICT (law_id) DO UPDATE SET level = EXCLUDED.level;\n\
         DELETE FROM law_version lv\n\
           USING _stg_law_version s\n\
           WHERE lv.law_id = s.law_id AND lv.effective = s.effective AND lv.mst <> s.mst;\n\
         DELETE FROM article WHERE mst IN (SELECT mst FROM _stg_law_version);\n\
         UPDATE article a SET valid = daterange(lower(a.valid), ns.next_eff, '[)')\n\
           FROM (\n\
             SELECT a2.mst, a2.part, a2.jo, a2.jo_br, a2.ord, min(s.effective) AS next_eff\n\
             FROM article a2\n\
             JOIN _stg_law_version s ON s.law_id = a2.law_id AND s.effective > lower(a2.valid)\n\
             WHERE a2.mst NOT IN (SELECT mst FROM _stg_law_version)\n\
             GROUP BY a2.mst, a2.part, a2.jo, a2.jo_br, a2.ord\n\
           ) ns\n\
           WHERE a.mst = ns.mst AND a.part = ns.part AND a.jo = ns.jo AND a.jo_br = ns.jo_br AND a.ord = ns.ord\n\
             AND a.valid @> ns.next_eff;\n\
         UPDATE law_version lv SET valid = daterange(lower(lv.valid), ns.next_eff, '[)')\n\
           FROM (\n\
             SELECT lv2.mst, min(s.effective) AS next_eff\n\
             FROM law_version lv2\n\
             JOIN _stg_law_version s ON s.law_id = lv2.law_id AND s.effective > lv2.effective\n\
             WHERE lv2.mst NOT IN (SELECT mst FROM _stg_law_version)\n\
             GROUP BY lv2.mst\n\
           ) ns\n\
           WHERE lv.mst = ns.mst AND lv.valid @> ns.next_eff;\n\
         INSERT INTO law_version (mst, law_id, name, promulgated, promul_no, effective, valid, raw_hash)\n\
           SELECT s.mst, s.law_id, s.name, s.promulgated, s.promul_no, s.effective,\n\
             daterange(\n\
               lower(s.valid),\n\
               LEAST(\n\
                 CASE WHEN upper_inf(s.valid) THEN NULL ELSE upper(s.valid) END,\n\
                 (SELECT min(lv2.effective) FROM law_version lv2\n\
                  WHERE lv2.law_id = s.law_id AND lv2.mst NOT IN (SELECT mst FROM _stg_law_version)\n\
                    AND lv2.effective > s.effective)\n\
               ),\n\
               '[)'\n\
             ),\n\
             s.raw_hash\n\
           FROM _stg_law_version s\n\
           ON CONFLICT (mst) DO UPDATE SET\n\
             name = EXCLUDED.name, promulgated = EXCLUDED.promulgated, promul_no = EXCLUDED.promul_no,\n\
             effective = EXCLUDED.effective, valid = EXCLUDED.valid, raw_hash = EXCLUDED.raw_hash;\n\
         INSERT INTO article (mst, law_id, part, jo, jo_br, ord, valid, title, body, text)\n\
           SELECT s.mst, s.law_id, s.part, s.jo, s.jo_br, s.ord,\n\
             daterange(\n\
               CASE WHEN nb.next_ub IS NOT NULL AND lower(s.valid) >= nb.next_ub THEN sv.effective ELSE lower(s.valid) END,\n\
               nb.next_ub,\n\
               '[)'\n\
             ),\n\
             s.title, s.body, s.text\n\
           FROM _stg_article s\n\
           JOIN _stg_law_version sv ON sv.mst = s.mst\n\
           CROSS JOIN LATERAL (\n\
             SELECT LEAST(\n\
               CASE WHEN upper_inf(s.valid) THEN NULL ELSE upper(s.valid) END,\n\
               (SELECT min(lv2.effective) FROM law_version lv2\n\
                WHERE lv2.law_id = s.law_id AND lv2.mst NOT IN (SELECT mst FROM _stg_law_version)\n\
                  AND lv2.effective > sv.effective)\n\
             ) AS next_ub\n\
           ) nb;\n\
         \\copy es_outbox (mst, op) FROM 'es_outbox.pgbin' WITH (FORMAT binary)\n\
         UPDATE load_log SET finished_at = now(), files_loaded = {files_loaded}, laws_loaded = {laws_loaded},\n\
           articles_loaded = {articles_loaded}, dup_articles = {dup_articles}, status = 'ok'\n\
           WHERE id = (SELECT max(id) FROM load_log);\n\
         COMMIT;\n",
        sql_quote_str(&fetched_on.iso()),
        kinds_arr,
        sql_quote_str(note),
    );
    fs::write(&sql_path, script.as_bytes()).map_err(|e| e.to_string())?;

    Ok(CopyBundleSummary {
        files_loaded,
        laws_loaded,
        articles_loaded,
        dup_articles,
        copy_files: vec![
            "raw_doc.pgbin".into(),
            "law.pgbin".into(),
            "law_version.pgbin".into(),
            "article.pgbin".into(),
            "es_outbox.pgbin".into(),
        ],
        sql_script: "load_bundle.sql".into(),
    })
}

pub fn sql_quote_str(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

pub fn sql_quote_bytea(b: &[u8]) -> String {
    let mut out = String::with_capacity(b.len() * 2 + 5);
    out.push_str("'\\x");
    for byte in b {
        use std::fmt::Write;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out.push('\'');
    out
}

pub fn sql_text_array(items: &[String]) -> String {
    let inner: Vec<String> = items.iter().map(|s| sql_quote_str(s)).collect();
    format!("ARRAY[{}]::text[]", inner.join(","))
}

/// 단일 스트림으로 `psql` 에 바로 파이프 가능한 멱등 트랜잭션 SQL 을 생성한다.
pub fn write_idempotent_sql(
    mut w: impl Write,
    records: &[VersionRecord],
    fetched_on: PgDate,
    kinds: &[String],
    note: &str,
) -> Result<(), String> {
    let e = |er: std::io::Error| er.to_string();
    let total_files = records.len();
    let total_laws: BTreeSet<&str> = records.iter().map(|r| r.law_id.as_str()).collect();
    let total_articles: usize = records.iter().map(|r| r.articles.len()).sum();
    let total_dups: usize = records.iter().map(|r| r.dup_articles).sum();

    writeln!(w, "BEGIN;").map_err(e)?;
    writeln!(
        w,
        "INSERT INTO load_log (snap_date, kinds, status, note) VALUES ({}::date, {}, 'running', {});",
        sql_quote_str(&fetched_on.iso()),
        sql_text_array(kinds),
        sql_quote_str(note),
    )
    .map_err(e)?;

    let mut seen_hashes = BTreeSet::new();
    for r in records {
        if !seen_hashes.insert(r.raw_hash.as_str()) {
            continue;
        }
        writeln!(
            w,
            "INSERT INTO raw_doc (hash, kind, fetched_on, xml) VALUES ({}, {}, {}::date, {}::bytea) ON CONFLICT (hash) DO NOTHING;",
            sql_quote_str(&r.raw_hash),
            sql_quote_str(&r.kind),
            sql_quote_str(&r.fetched_on.iso()),
            sql_quote_bytea(&r.raw_xml),
        )
        .map_err(e)?;
    }

    let mut seen_laws = BTreeSet::new();
    for r in records {
        if !seen_laws.insert(r.law_id.as_str()) {
            continue;
        }
        writeln!(
            w,
            "INSERT INTO law (law_id, kind, level) VALUES ({}, {}, {}) ON CONFLICT (law_id) DO UPDATE SET level = EXCLUDED.level;",
            sql_quote_str(&r.law_id),
            sql_quote_str(&r.kind),
            sql_quote_str(&r.level),
        )
        .map_err(e)?;
    }

    for r in records {
        let eff_sql = format!("{}::date", sql_quote_str(&r.effective.iso()));
        let prom_sql = match r.promulgated {
            Some(d) => format!("{}::date", sql_quote_str(&d.iso())),
            None => "NULL".into(),
        };
        let valid_sql = valid_range_expr(r.valid_start, r.valid_end, r.effective, &r.law_id, &r.mst);
        writeln!(
            w,
            "DELETE FROM law_version WHERE law_id = {} AND effective = {eff_sql} AND mst <> {};",
            sql_quote_str(&r.law_id),
            sql_quote_str(&r.mst),
        )
        .map_err(e)?;
        writeln!(w, "DELETE FROM article WHERE mst = {};", sql_quote_str(&r.mst)).map_err(e)?;
        writeln!(
            w,
            "UPDATE article SET valid = daterange(lower(valid), {eff_sql}, '[)') WHERE law_id = {} AND mst <> {} AND valid @> {eff_sql} AND lower(valid) < {eff_sql};",
            sql_quote_str(&r.law_id),
            sql_quote_str(&r.mst),
        )
        .map_err(e)?;
        writeln!(
            w,
            "UPDATE law_version SET valid = daterange(lower(valid), {eff_sql}, '[)') WHERE law_id = {} AND mst <> {} AND valid @> {eff_sql} AND effective < {eff_sql};",
            sql_quote_str(&r.law_id),
            sql_quote_str(&r.mst),
        )
        .map_err(e)?;
        writeln!(
            w,
            "INSERT INTO law_version (mst, law_id, name, promulgated, promul_no, effective, valid, raw_hash) VALUES ({}, {}, {}, {prom_sql}, {}, {eff_sql}, {valid_sql}, {}) ON CONFLICT (mst) DO UPDATE SET name = EXCLUDED.name, promulgated = EXCLUDED.promulgated, promul_no = EXCLUDED.promul_no, effective = EXCLUDED.effective, valid = EXCLUDED.valid, raw_hash = EXCLUDED.raw_hash;",
            sql_quote_str(&r.mst),
            sql_quote_str(&r.law_id),
            sql_quote_str(&r.name),
            sql_quote_str(&r.promul_no),
            sql_quote_str(&r.raw_hash),
        )
        .map_err(e)?;
        for a in &r.articles {
            let av_sql = valid_range_expr(a.valid_start, a.valid_end, r.effective, &a.law_id, &a.mst);
            writeln!(
                w,
                "INSERT INTO article (mst, law_id, part, jo, jo_br, ord, valid, title, body, text) VALUES ({}, {}, {}, {}, {}, {}, {av_sql}, {}, {}::jsonb, {});",
                sql_quote_str(&a.mst),
                sql_quote_str(&a.law_id),
                sql_quote_str(&a.part),
                a.jo,
                a.jo_br,
                a.ord,
                sql_quote_str(&a.title),
                sql_quote_str(&a.body_json),
                sql_quote_str(&a.text),
            )
            .map_err(e)?;
        }
        writeln!(
            w,
            "INSERT INTO es_outbox (mst, op) VALUES ({}, 'upsert');",
            sql_quote_str(&r.mst)
        )
        .map_err(e)?;
    }

    writeln!(
        w,
        "UPDATE load_log SET finished_at = now(), files_loaded = {}, laws_loaded = {}, articles_loaded = {}, dup_articles = {}, status = 'ok' WHERE id = (SELECT max(id) FROM load_log);",
        total_files,
        total_laws.len(),
        total_articles,
        total_dups,
    )
    .map_err(e)?;
    writeln!(w, "COMMIT;").map_err(e)?;
    Ok(())
}

fn valid_range_expr(start: PgDate, end: Option<PgDate>, ver_eff: PgDate, law_id: &str, mst: &str) -> String {
    let start_sql = format!("{}::date", sql_quote_str(&start.iso()));
    let ver_sql = format!("{}::date", sql_quote_str(&ver_eff.iso()));
    let batch_ub = match end {
        Some(ub) => format!("{}::date", sql_quote_str(&ub.iso())),
        None => "NULL::date".into(),
    };
    let next_db = format!(
        "(SELECT min(effective) FROM law_version WHERE law_id = {} AND mst <> {} AND effective > {ver_sql})",
        sql_quote_str(law_id),
        sql_quote_str(mst),
    );
    let ub_expr = format!("LEAST({batch_ub}, {next_db})");
    if start == ver_eff {
        format!("daterange({start_sql}, {ub_expr}, '[)')")
    } else {
        format!(
            "(SELECT daterange(CASE WHEN ub IS NOT NULL AND {start_sql} >= ub THEN {ver_sql} ELSE {start_sql} END, ub, '[)') FROM (SELECT {ub_expr} AS ub) _u)"
        )
    }
}

/// `es_sync` 증분 동기화기가 시점 불일치 없이 일관된 스냅샷을 읽도록 하는 `REPEATABLE READ` 배치 조회 SQL (`#388` Part 5).
pub fn build_es_repeatable_read_sync_sql(consumer: &str, batch_limit: usize) -> String {
    let lim = batch_limit.max(1);
    let c_q = sql_quote_str(consumer);
    format!(
        "BEGIN TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY;\n\
         WITH cur AS (\n\
           SELECT coalesce((SELECT last_seq FROM sync_state WHERE consumer = {c_q}), 0) AS last_seq\n\
         ),\n\
         batch AS (\n\
           SELECT o.seq, o.mst, o.op\n\
           FROM   es_outbox o, cur\n\
           WHERE  o.seq > cur.last_seq\n\
           ORDER BY o.seq ASC\n\
           LIMIT  {lim}\n\
         )\n\
         SELECT json_build_object(\n\
           'seq', b.seq,\n\
           'mst', b.mst,\n\
           'op', b.op,\n\
           'law_id', lv.law_id,\n\
           'name', lv.name,\n\
           'part', a.part,\n\
           'jo', a.jo,\n\
           'jo_br', a.jo_br,\n\
           'ord', a.ord,\n\
           'valid_lower', lower(a.valid),\n\
           'valid_upper', upper(a.valid),\n\
           'title', a.title,\n\
           'text', a.text\n\
         )\n\
         FROM batch b\n\
         LEFT JOIN law_version lv ON lv.mst = b.mst\n\
         LEFT JOIN article a ON a.mst = b.mst\n\
         ORDER BY b.seq ASC, a.part ASC, a.jo ASC, a.jo_br ASC, a.ord ASC;\n\
         COMMIT;\n"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::copy_bin::PGCOPY_SIGNATURE;

    #[test]
    fn pg_date_epoch_and_copy_binary_protocol_layout() {
        assert_eq!(PgDate::new(2000, 1, 1).unwrap().days_since_pg_epoch(), 0);
        assert_eq!(PgDate::new(1999, 12, 31).unwrap().days_since_pg_epoch(), -1);
        assert_eq!(PgDate::new(2000, 1, 2).unwrap().days_since_pg_epoch(), 1);
        assert_eq!(
            PgDate::parse_flexible("2026-12-14").unwrap(),
            PgDate::new(2026, 12, 14).unwrap()
        );

        let mut buf = Vec::new();
        let mut w = PgCopyBinaryWriter::new(&mut buf).unwrap();
        w.begin_row(3).unwrap();
        w.write_text("law:001").unwrap();
        w.write_daterange(PgDate::new(2000, 1, 1).unwrap(), None).unwrap();
        w.write_jsonb_str("{\"jo\":1}").unwrap();
        w.finish().unwrap();

        assert_eq!(&buf[0..11], PGCOPY_SIGNATURE);
        assert_eq!(&buf[11..19], &[0u8; 8]); // flags + ext_len
        assert_eq!(&buf[19..21], &3i16.to_be_bytes()); // 3 columns
        assert_eq!(&buf[buf.len() - 2..], &(-1i16).to_be_bytes()); // trailer 0xffff
    }

    #[test]
    fn sample_xml_parses_dup_ord_valid_ranges_and_copy_bundle() {
        let xml_old = r#"<법령><기본정보><법령ID>009999</법령ID><법령일련번호>100001</법령일련번호><법령명_한글>시험법</법령명_한글><법종구분>법률</법종구분><공포일자>20241201</공포일자><시행일자>20250101</시행일자></기본정보><조문><조문단위 조문키="0001000"><조문번호>1</조문번호><조문제목>목적</조문제목><조문내용>제1조(목적) 구판 목적이다.</조문내용></조문단위><조문단위 조문키="0001000"><조문번호>1</조문번호><조문제목>중복조문</조문제목><조문내용>제1조(중복조문) 별도 장의 중복 조문이다.</조문내용></조문단위></조문></법령>"#.as_bytes();
        let xml_new = r#"<법령><기본정보><법령ID>009999</법령ID><법령일련번호>200002</법령일련번호><법령명_한글>시험법</법령명_한글><법종구분>법률</법종구분><공포일자>20251201</공포일자><시행일자>20260101</시행일자></기본정보><조문><조문단위 조문키="0001000"><조문번호>1</조문번호><조문제목>목적</조문제목><조문내용>제1조(목적) 신판 목적이다.</조문내용></조문단위></조문></법령>"#.as_bytes();

        let fetched = PgDate::new(2026, 12, 14).unwrap();
        let r1 = extract_version_record_bytes(Path::new("100001.xml"), xml_old.to_vec(), "law", fetched).unwrap();
        let r2 = extract_version_record_bytes(Path::new("200002.xml"), xml_new.to_vec(), "law", fetched).unwrap();
        assert_eq!(r1.dup_articles, 1);
        assert_eq!(r1.articles[0].ord, 0);
        assert_eq!(r1.articles[1].ord, 1);

        let resolved = assign_valid_ranges(vec![r2, r1]);
        assert_eq!(resolved.len(), 2);
        assert_eq!(resolved[0].mst, "law:100001");
        assert_eq!(
            format_daterange(resolved[0].valid_start, resolved[0].valid_end),
            "[2025-01-01,2026-01-01)"
        );
        assert_eq!(
            format_daterange(resolved[1].valid_start, resolved[1].valid_end),
            "[2026-01-01,)"
        );

        let dir = std::env::temp_dir().join(format!("klaw_db_load_ut_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let summary = write_copy_binary_bundle(&dir, &resolved, fetched, &["law".into()], "unit-test").unwrap();
        assert_eq!(summary.files_loaded, 2);
        assert_eq!(summary.laws_loaded, 1);
        assert_eq!(summary.articles_loaded, 3);
        assert_eq!(summary.dup_articles, 1);
        for f in &summary.copy_files {
            let b = fs::read(dir.join(f)).unwrap();
            assert_eq!(&b[0..11], PGCOPY_SIGNATURE);
        }

        let bundle_sql = fs::read_to_string(dir.join(&summary.sql_script)).unwrap();
        assert!(bundle_sql.contains("\\cd '"), "load_bundle.sql must bind working directory via \\cd");
        assert!(bundle_sql.contains("a.valid @> ns.next_eff"), "backfill overlap truncation must use @>");
        assert!(!bundle_sql.contains("AND upper_inf("), "must not assume chronological-only upper_inf");

        let mut idem_buf = Vec::new();
        write_idempotent_sql(&mut idem_buf, &resolved, fetched, &["law".into()], "unit-test").unwrap();
        let idem_sql = String::from_utf8(idem_buf).unwrap();
        assert!(idem_sql.contains("valid @> '2025-01-01'::date"));
        assert!(idem_sql.contains("LEAST('2026-01-01'::date"));

        // 기본 XML 네임스페이스가 포함된 원문도 일련번호·공포일을 정상 추출해야 한다
        let xml_ns = r#"<법령 xmlns="https://law.go.kr/ns"><기본정보><법령ID>008888</법령ID><법령일련번호>300003</법령일련번호><법령명_한글>네임스페이스법</법령명_한글><법종구분>법률</법종구분><공포일자>20260201</공포일자><시행일자>20260301</시행일자></기본정보><조문><조문단위 조문키="0001000"><조문번호>1</조문번호><조문내용>제1조 본문이다.</조문내용></조문단위></조문></법령>"#.as_bytes();
        let r_ns = extract_version_record_bytes(Path::new("fallback.xml"), xml_ns.to_vec(), "law", fetched).unwrap();
        assert_eq!(r_ns.mst, "law:300003");
        assert_eq!(r_ns.promulgated, Some(PgDate::new(2026, 2, 1).unwrap()));

        let sync_sql = build_es_repeatable_read_sync_sql("es_articles", 500);
        assert!(sync_sql.contains("ISOLATION LEVEL REPEATABLE READ READ ONLY"));
        let _ = fs::remove_dir_all(&dir);
    }
}

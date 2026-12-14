//! 오프라인 전체 스냅샷(`snap/<YYYY-MM-DD>`)에서 법령정보 지식베이스(KB) 캐시를 고속 구축한다 (#368, #388).
//!
//! - 네트워크 요청 0건: 로컬에 캐시된 `lstrmAI/list`, `lstrm/body`, `dlytrm/list`,
//!   `lstrmRlt/body`, `dlytrmRlt/body`, `lstrmRltJo/body` XML만 읽는다.
//! - 수집기가 실시간 기록 중인 임시 파일(`.part`, `.tmp`)과 아직 생성되지 않은 디렉터리는 안전하게 건너뛴다.
//! - XML 내부 링크에 포함된 `OC=...` 인증키는 `redact_oc_param`으로 100% `<REDACTED>` 마스킹한다.

use crate::client::{
    parse_article_relations, parse_dlytrm, parse_lstrm_ai, parse_lstrm_dict_body,
    parse_term_relations,
};
use crate::model::{ArticleRelation, DailyTerm, LegalTerm, TermRelation};
use crate::store::KbStore;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapImportReport {
    pub lstrm_ai_pages: usize,
    pub lstrm_body_files: usize,
    pub dlytrm_pages: usize,
    pub lstrm_rlt_files: usize,
    pub dlytrm_rlt_files: usize,
    pub lstrm_rlt_jo_files: usize,
    pub legal_terms: usize,
    pub daily_terms: usize,
    pub lstrm_relations: usize,
    pub dlytrm_relations: usize,
    pub article_relations: usize,
}

fn collect_settled_xmls(dir: &Path, limit: usize) -> Vec<PathBuf> {
    if !dir.is_dir() {
        return Vec::new();
    }
    let Ok(rd) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut entries: Vec<(u64, PathBuf)> = rd
        .flatten()
        .filter_map(|e| {
            let fname = e.file_name();
            let s = fname.to_str()?;
            if s.starts_with('.') || s.ends_with(".part") || s.ends_with(".tmp") || !s.ends_with(".xml") {
                return None;
            }
            let ft = e.file_type().ok()?;
            if !ft.is_file() {
                return None;
            }
            #[cfg(unix)]
            let ino = {
                use std::os::unix::fs::DirEntryExt;
                e.ino()
            };
            #[cfg(not(unix))]
            let ino = 0u64;
            Some((ino, e.path()))
        })
        .collect();
    if limit > 0 {
        // limit 지정 시 파일명 사전순으로 결정적 부분집합을 먼저 선택한 뒤 inode 순으로 읽는다.
        entries.sort_by(|a, b| a.1.cmp(&b.1));
        if entries.len() > limit {
            entries.truncate(limit);
        }
    }
    // HDD 랜덤 seek 병목 방지를 위해 inode(물리 블록 배치) 순으로 디스크를 읽는다 (출력은 BTreeSet 으로 100% 정렬 결정적).
    entries.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    entries.into_iter().map(|(_, p)| p).collect()
}

fn decode_xml_lossless(raw: &[u8]) -> String {
    match std::str::from_utf8(raw) {
        Ok(s) => s.to_string(),
        Err(_) => {
            let (cow, _, _) = encoding_rs::EUC_KR.decode(raw);
            cow.into_owned()
        }
    }
}

fn par_parse_files<T, F>(files: &[PathBuf], jobs: usize, parse_fn: F) -> BTreeSet<T>
where
    T: Ord + Send,
    F: Fn(&Path, &str) -> Vec<T> + Sync,
{
    if files.is_empty() {
        return BTreeSet::new();
    }
    let workers = jobs.max(1).min(files.len());
    let cursor = AtomicUsize::new(0);
    let partials: Vec<BTreeSet<T>> = std::thread::scope(|s| {
        let mut handles = Vec::with_capacity(workers);
        let cursor_ref = &cursor;
        let parse_ref = &parse_fn;
        for _ in 0..workers {
            handles.push(s.spawn(move || {
                let mut local = BTreeSet::new();
                loop {
                    let start = cursor_ref.fetch_add(64, Ordering::Relaxed);
                    if start >= files.len() {
                        break;
                    }
                    let end = (start + 64).min(files.len());
                    for p in &files[start..end] {
                        if let Ok(raw) = fs::read(p) {
                            let xml = decode_xml_lossless(&raw);
                            for item in parse_ref(p, &xml) {
                                local.insert(item);
                            }
                        }
                    }
                }
                local
            }));
        }
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });
    let mut merged = BTreeSet::new();
    for part in partials {
        merged.extend(part);
    }
    merged
}

fn write_sorted_jsonl_atomic<T: Serialize>(dst: &Path, items: &BTreeSet<T>) -> Result<(), String> {
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let tmp = dst.with_extension(format!("jsonl.{}.tmp", std::process::id()));
    {
        let f = File::create(&tmp).map_err(|e| format!("{}: {e}", tmp.display()))?;
        let mut w = BufWriter::with_capacity(256 * 1024, f);
        for item in items {
            serde_json::to_writer(&mut w, item).map_err(|e| e.to_string())?;
            w.write_all(b"\n").map_err(|e| e.to_string())?;
        }
        w.flush().map_err(|e| e.to_string())?;
    }
    fs::rename(&tmp, dst).map_err(|e| format!("{}: {e}", dst.display()))
}

/// 스냅샷 루트(`snap/YYYY-MM-DD`)에서 가용한 모든 KB 타깃을 병렬 파싱해 `KbStore` 포맷으로 원자 저장한다.
pub fn import_snapshot_to_cache(
    snap_dir: &Path,
    cache_dir: &Path,
    jobs: usize,
    limit: usize,
) -> Result<SnapImportReport, String> {
    let store = KbStore::open(cache_dir)?;

    let lstrm_ai_files = collect_settled_xmls(&snap_dir.join("lstrmAI/list"), limit);
    let lstrm_body_files = collect_settled_xmls(&snap_dir.join("lstrm/body"), limit);
    let dlytrm_files = collect_settled_xmls(&snap_dir.join("dlytrm/list"), limit);
    let lstrm_rlt_files = collect_settled_xmls(&snap_dir.join("lstrmRlt/body"), limit);
    let dlytrm_rlt_files = collect_settled_xmls(&snap_dir.join("dlytrmRlt/body"), limit);
    let lstrm_rlt_jo_files = collect_settled_xmls(&snap_dir.join("lstrmRltJo/body"), limit);

    let mut legal_terms: BTreeSet<LegalTerm> = par_parse_files(&lstrm_ai_files, jobs, |_, xml| {
        parse_lstrm_ai(xml).map(|(v, _)| v).unwrap_or_default()
    });
    let dict_terms: BTreeSet<LegalTerm> = par_parse_files(&lstrm_body_files, jobs, |_, xml| {
        parse_lstrm_dict_body(xml).into_iter().collect()
    });
    // lstrmAI 에 이미 동일 용어명이 있으면 유지하고, 없는 사전 용어만 보충한다.
    let existing_names: BTreeSet<String> = legal_terms.iter().map(|t| t.name.clone()).collect();
    for dt in dict_terms {
        if !existing_names.contains(&dt.name) {
            legal_terms.insert(dt);
        }
    }

    let daily_terms: BTreeSet<DailyTerm> = par_parse_files(&dlytrm_files, jobs, |_, xml| {
        parse_dlytrm(xml).map(|(v, _)| v).unwrap_or_default()
    });

    let lstrm_relations: BTreeSet<TermRelation> =
        par_parse_files(&lstrm_rlt_files, jobs, |_, xml| {
            parse_term_relations(xml, "lstrmRlt", "").unwrap_or_default()
        });

    let dlytrm_relations: BTreeSet<TermRelation> =
        par_parse_files(&dlytrm_rlt_files, jobs, |_, xml| {
            parse_term_relations(xml, "dlytrmRlt", "").unwrap_or_default()
        });

    let mut article_relations: BTreeSet<ArticleRelation> =
        par_parse_files(&lstrm_rlt_jo_files, jobs, |_, xml| {
            let mut rels = parse_article_relations(xml, "lstrmRltJo", "").unwrap_or_default();
            for ar in &mut rels {
                if ar.content.chars().count() > 240 {
                    ar.content = ar.content.chars().take(240).collect();
                }
            }
            rels
        });
    if article_relations.is_empty() {
        let _ = &mut article_relations;
    }

    write_sorted_jsonl_atomic(&store.path("lstrm_ai.jsonl"), &legal_terms)?;
    write_sorted_jsonl_atomic(&store.path("dlytrm.jsonl"), &daily_terms)?;
    write_sorted_jsonl_atomic(&store.path("lstrm_rlt.jsonl"), &lstrm_relations)?;
    write_sorted_jsonl_atomic(&store.path("dlytrm_rlt.jsonl"), &dlytrm_relations)?;
    write_sorted_jsonl_atomic(&store.path("article_rlt.jsonl"), &article_relations)?;
    store.write_manifest()?;

    Ok(SnapImportReport {
        lstrm_ai_pages: lstrm_ai_files.len(),
        lstrm_body_files: lstrm_body_files.len(),
        dlytrm_pages: dlytrm_files.len(),
        lstrm_rlt_files: lstrm_rlt_files.len(),
        dlytrm_rlt_files: dlytrm_rlt_files.len(),
        lstrm_rlt_jo_files: lstrm_rlt_jo_files.len(),
        legal_terms: legal_terms.len(),
        daily_terms: daily_terms.len(),
        lstrm_relations: lstrm_relations.len(),
        dlytrm_relations: dlytrm_relations.len(),
        article_relations: article_relations.len(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn offline_import_snap_parses_cdata_nested_relations_and_redacts_oc() {
        let base = std::env::temp_dir().join(format!("klaw_kb_snap93_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let snap = base.join("snap");
        let cache = base.join("cache");
        for sub in [
            "lstrmAI/list",
            "lstrm/body",
            "dlytrm/list",
            "lstrmRlt/body",
            "lstrmRltJo/body",
        ] {
            fs::create_dir_all(snap.join(sub)).unwrap();
        }
        fs::write(
            snap.join("lstrmAI/list/page_00001.xml"),
            r#"<?xml version="1.0" encoding="UTF-8"?><lstrmAISearch><검색결과개수>1</검색결과개수><법령용어 id="1"><법령용어명>침습적시술</법령용어명><동음이의어존재여부>N</동음이의어존재여부><용어간관계링크><![CDATA[/DRF/lawService.do?OC=MY_SECRET_OC&target=lstrmRlt&type=XML&MST=1476375]]></용어간관계링크></법령용어></lstrmAISearch>"#,
        ).unwrap();
        fs::write(
            snap.join("lstrm/body/100.xml"),
            r#"<?xml version="1.0" encoding="UTF-8"?><LsTrmService><법령용어일련번호>100</법령용어일련번호><법령용어명_한글><![CDATA[보충사전용어]]></법령용어명_한글><법령용어코드명>법령용어사전</법령용어코드명></LsTrmService>"#,
        ).unwrap();
        fs::write(
            snap.join("dlytrm/list/page_00001.xml"),
            r#"<?xml version="1.0" encoding="UTF-8"?><dlytrmSearch><일상용어 id="1"><일상용어명><![CDATA[제대혈정보관리센터]]></일상용어명><용어간관계링크><![CDATA[/DRF/lawService.do?OC=MY_SECRET_OC&target=dlytrmRlt&MST=158927]]></용어간관계링크></일상용어></dlytrmSearch>"#,
        ).unwrap();
        fs::write(
            snap.join("lstrmRlt/body/1476375.xml"),
            r#"<?xml version="1.0" encoding="UTF-8"?><lstrmRltService><법령용어 id="1"><법령용어명>침습적시술</법령용어명><연계용어 id="1"><일상용어명><![CDATA[약물투여]]></일상용어명><용어관계코드>140301</용어관계코드><용어관계>동의어</용어관계><용어간관계링크><![CDATA[/DRF/lawService.do?OC=MY_SECRET_OC&MST=999]]></용어간관계링크></연계용어></법령용어></lstrmRltService>"#,
        ).unwrap();
        fs::write(
            snap.join("lstrmRltJo/body/1324227.xml"),
            r#"<?xml version="1.0" encoding="UTF-8"?><lstrmRltJoService><법령용어 id="1"><법령용어명>출자타당성</법령용어명><연계법령 id="1"><법령명><![CDATA[지방공기업법 시행령]]></법령명><조번호>0047</조번호><조가지번호>02</조가지번호><조문내용><![CDATA[제47조의2 본문]]></조문내용></연계법령></법령용어></lstrmRltJoService>"#,
        ).unwrap();
        // 기록 중인 .part 파일은 무시되어야 함
        fs::write(snap.join("lstrmRltJo/body/999999.xml.part"), b"<broken").unwrap();

        let rep = import_snapshot_to_cache(&snap, &cache, 2, 0).unwrap();
        assert_eq!(rep.legal_terms, 2);
        assert_eq!(rep.daily_terms, 1);
        assert_eq!(rep.lstrm_relations, 1);
        assert_eq!(rep.article_relations, 1);

        let st = KbStore::open(&cache).unwrap();
        let rels = st.read_lstrm_rlt();
        assert_eq!(rels[0].legal_term, "침습적시술");
        assert_eq!(rels[0].daily_term, "약물투여");
        let arels = st.read_article_rlt();
        assert_eq!(arels[0].term, "출자타당성");
        assert_eq!(arels[0].law_name, "지방공기업법 시행령");
        assert_eq!(arels[0].article_no, "0047-02");

        for fname in ["lstrm_ai.jsonl", "dlytrm.jsonl", "lstrm_rlt.jsonl", "article_rlt.jsonl"] {
            let txt = fs::read_to_string(cache.join(fname)).unwrap();
            assert!(!txt.contains("MY_SECRET_OC"), "OC leaked in {fname}");
        }
        let _ = fs::remove_dir_all(&base);
    }
}

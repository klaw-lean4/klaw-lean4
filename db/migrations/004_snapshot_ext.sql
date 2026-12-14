-- 004_snapshot_ext.sql — 93종 풀 OpenAPI 스냅샷 확장 메타·약칭·삭제연혁·카탈로그 스키마 (#388 Part 5)
-- PostgreSQL 17+ / 멱등 마이그레이션 (001_core.sql 이후 실행)

-- ============================================================
-- 1. 공식 법령 약칭 (lsAbrv, 예: '10ㆍ27법난법' -> 'law:010719')
-- ============================================================
CREATE TABLE IF NOT EXISTS law_abrv (
  law_id     text PRIMARY KEY,
  mst        text NOT NULL DEFAULT '',
  name       text NOT NULL,
  abrv       text NOT NULL,
  effective  date,
  snap_date  date NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_law_abrv_abrv
  ON law_abrv (abrv);

-- ============================================================
-- 2. 법령·행정규칙·자치법규 삭제 이력 (delHst)
-- ============================================================
CREATE TABLE IF NOT EXISTS del_history (
  serial_key  text PRIMARY KEY,
  item_id     text NOT NULL,
  category    text NOT NULL,
  deleted_on  date,
  snap_date   date NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_del_history_cat_date
  ON del_history (category, deleted_on);

CREATE INDEX IF NOT EXISTS idx_del_history_item
  ON del_history (item_id);

-- ============================================================
-- 3. 93개 스냅샷 타깃별 수집 상태 요약 (status.json)
-- ============================================================
CREATE TABLE IF NOT EXISTS snap_target_status (
  snap_date   date NOT NULL,
  target_dir  text NOT NULL,
  phase       text NOT NULL,
  total_cnt   int  NOT NULL DEFAULT 0,
  cached_cnt  int  NOT NULL DEFAULT 0,
  failed_cnt  int  NOT NULL DEFAULT 0,
  PRIMARY KEY (snap_date, target_dir)
);

-- ============================================================
-- 4. 93개 타깃 통합 카탈로그 색인 (*/catalog.jsonl: 별표·위원회·해석례·용어 등 전수)
-- ============================================================
CREATE TABLE IF NOT EXISTS snap_catalog (
  snap_date   date NOT NULL,
  target_dir  text NOT NULL,
  serial      text NOT NULL,
  item_id     text NOT NULL DEFAULT '',
  name        text NOT NULL DEFAULT '',
  sub_kind    text NOT NULL DEFAULT '',
  eff_raw     text NOT NULL DEFAULT '',
  PRIMARY KEY (snap_date, target_dir, serial)
);

CREATE INDEX IF NOT EXISTS idx_snap_catalog_target_item
  ON snap_catalog (target_dir, item_id);

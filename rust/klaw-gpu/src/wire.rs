//! 트랙 간 고정 이진 프레임 규약 (`KEB1` / `KER1`, `#456` 4.2절: `GPU-B` ↔ `GPU-E` ↔ `GPU-F`).
//!
//! - `BatchEarleyReq`: 리틀 엔디안 헤더(`magic = *b"KEB1"`, `bucket_max_len: 16|32|63`,
//!   `start_sym: u8`, `count: u32`, `grammar_sha256: [u8; 32]`) + 문장별 길이 `u8` + 어절별 품사 마스크 `u64` + 전체 SHA-256.
//! - `BatchEarleyResp`: 리틀 엔디안 헤더(`magic = *b"KER1"`, `count: u32`) + 문장별 파싱 성공 플래그(`u8`),
//!   `best_prefix: u8`, 정규 순서 `Dag`(`sym_nodes`, `item_nodes`) + 전체 SHA-256.

use ksem_earley::{Child, Dag, Grammar, Limits, Rule};
use sha2::{Digest, Sha256};

pub const KEB1_MAGIC: [u8; 4] = *b"KEB1";
/// 문법 본문을 포함한 Earley 요청 프레임 (#899). `KEB1`은 해시만 실어
/// 문법을 미리 아는 수신자 전용으로 유지하고, 원격 워커는 `KEB2`를 받는다.
pub const KEB2_MAGIC: [u8; 4] = *b"KEB2";
pub const KER1_MAGIC: [u8; 4] = *b"KER1";
pub const KER2_MAGIC: [u8; 4] = *b"KER2";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum BucketLen {
    B16 = 16,
    B32 = 32,
    B63 = 63,
}

impl BucketLen {
    /// 길이 버킷 정책 (`6..=16` -> 16, `17..=32` -> 32, `33..=63` -> 63; `n <= 5` 및 `n > 63` 은 CPU 패스트패스 `None`).
    pub fn for_len(n: usize) -> Option<Self> {
        match n {
            6..=16 => Some(Self::B16),
            17..=32 => Some(Self::B32),
            33..=63 => Some(Self::B63),
            _ => None,
        }
    }

    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            16 => Some(Self::B16),
            32 => Some(Self::B32),
            63 => Some(Self::B63),
            _ => None,
        }
    }

    pub fn max_len(self) -> usize {
        self as u8 as usize
    }

    pub fn cells_per_sentence(self) -> usize {
        let m = self.max_len();
        ((m + 1) * (m + 2)) / 2
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WireError {
    TooShort,
    BadMagic,
    BadBucket(u8),
    ChecksumMismatch,
    SentenceExceedsBucket { len: u8, bucket: u8 },
    TruncatedPayload,
    TrailingBytes,
    InvalidFlag(u8),
}

/// 문법 표의 결정적 SHA-256 해시.
pub fn grammar_sha256(g: &Grammar) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update((g.num_syms as u32).to_le_bytes());
    h.update(g.nonterm.to_le_bytes());
    h.update(g.nullable.to_le_bytes());
    h.update((g.elems_sym.map(|x| x as u32).unwrap_or(u32::MAX)).to_le_bytes());
    h.update((g.args_sym.map(|x| x as u32).unwrap_or(u32::MAX)).to_le_bytes());
    h.update((g.rules.len() as u32).to_le_bytes());
    for r in &g.rules {
        h.update((r.lhs as u32).to_le_bytes());
        h.update((r.rhs.len() as u32).to_le_bytes());
        for &s in &r.rhs {
            h.update((s as u32).to_le_bytes());
        }
        h.update(r.req.to_le_bytes());
    }
    h.finalize().into()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BatchEarleyReq {
    pub bucket_max_len: u8,
    pub start_sym: u8,
    pub grammar_sha256: [u8; 32],
    pub sentences: Vec<Vec<u64>>,
}

impl BatchEarleyReq {
    pub fn encode(&self) -> Result<Vec<u8>, WireError> {
        let Some(bucket) = BucketLen::from_u8(self.bucket_max_len) else {
            return Err(WireError::BadBucket(self.bucket_max_len));
        };
        let bmax = bucket.max_len();
        let mut buf = Vec::with_capacity(74 + self.sentences.len() * 128);
        buf.extend_from_slice(&KEB1_MAGIC);
        buf.push(self.bucket_max_len);
        buf.push(self.start_sym);
        buf.extend_from_slice(&(self.sentences.len() as u32).to_le_bytes());
        buf.extend_from_slice(&self.grammar_sha256);
        for s in &self.sentences {
            if s.len() > bmax {
                return Err(WireError::SentenceExceedsBucket {
                    len: s.len().min(255) as u8,
                    bucket: self.bucket_max_len,
                });
            }
            buf.push(s.len() as u8);
            for &m in s {
                buf.extend_from_slice(&m.to_le_bytes());
            }
        }
        let digest: [u8; 32] = Sha256::digest(&buf).into();
        buf.extend_from_slice(&digest);
        Ok(buf)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, WireError> {
        if bytes.len() < 42 + 32 {
            return Err(WireError::TooShort);
        }
        let (body, tail) = bytes.split_at(bytes.len() - 32);
        let expected: [u8; 32] = Sha256::digest(body).into();
        if expected != tail {
            return Err(WireError::ChecksumMismatch);
        }
        if body[0..4] != KEB1_MAGIC {
            return Err(WireError::BadMagic);
        }
        let bucket_max_len = body[4];
        let Some(bucket) = BucketLen::from_u8(bucket_max_len) else {
            return Err(WireError::BadBucket(bucket_max_len));
        };
        let bmax = bucket.max_len();
        let start_sym = body[5];
        let count = u32::from_le_bytes([body[6], body[7], body[8], body[9]]) as usize;
        let mut grammar_sha256 = [0u8; 32];
        grammar_sha256.copy_from_slice(&body[10..42]);

        let mut pos = 42usize;
        let mut sentences = Vec::with_capacity(count.min((body.len() - 42) + 1));
        for _ in 0..count {
            if pos >= body.len() {
                return Err(WireError::TruncatedPayload);
            }
            let len = body[pos] as usize;
            pos += 1;
            if len > bmax {
                return Err(WireError::SentenceExceedsBucket {
                    len: len as u8,
                    bucket: bucket_max_len,
                });
            }
            let need = len * 8;
            if pos + need > body.len() {
                return Err(WireError::TruncatedPayload);
            }
            let mut masks = Vec::with_capacity(len);
            for _ in 0..len {
                let mut b = [0u8; 8];
                b.copy_from_slice(&body[pos..pos + 8]);
                masks.push(u64::from_le_bytes(b));
                pos += 8;
            }
            sentences.push(masks);
        }
        if pos != body.len() {
            return Err(WireError::TrailingBytes);
        }
        Ok(Self {
            bucket_max_len,
            start_sym,
            grammar_sha256,
            sentences,
        })
    }
}

/// 문법 본문 포함 Earley 배치 요청 (`KEB2`, #899).
///
/// 레이아웃(리틀 엔디안): magic, bucket_max_len u8, start_sym u8, count u32,
/// grammar_sha256 32B, num_syms u32, nonterm u64, nullable u64,
/// elems_sym u32(NONE_U32=없음), args_sym u32, max_rules u32, max_rhs u32,
/// max_len u32, rules_len u32, 규칙마다 lhs u32·rhs_len u32·rhs u32…·req u64,
/// 문장마다 len u8 + 마스크 u64…, 전체 SHA-256 32B.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BatchEarleyReq2 {
    pub bucket_max_len: u8,
    pub start_sym: u8,
    pub grammar_sha256: [u8; 32],
    pub num_syms: usize,
    pub nonterm: u64,
    pub nullable: u64,
    pub elems_sym: Option<usize>,
    pub args_sym: Option<usize>,
    pub limits: Limits,
    pub rules: Vec<Rule>,
    pub sentences: Vec<Vec<u64>>,
}

impl BatchEarleyReq2 {
    pub fn from_grammar(
        g: &Grammar,
        bucket_max_len: u8,
        start_sym: u8,
        sentences: Vec<Vec<u64>>,
    ) -> Self {
        Self {
            bucket_max_len,
            start_sym,
            grammar_sha256: grammar_sha256(g),
            num_syms: g.num_syms,
            nonterm: g.nonterm,
            nullable: g.nullable,
            elems_sym: g.elems_sym,
            args_sym: g.args_sym,
            limits: g.limits,
            rules: g.rules.clone(),
            sentences,
        }
    }

    /// 실린 문법 본문으로 `Grammar`를 복원하고 해시를 대조한다.
    pub fn grammar(&self) -> Result<Grammar, String> {
        let g = Grammar::new(
            self.num_syms,
            self.nonterm,
            self.nullable,
            self.rules.clone(),
            self.elems_sym,
            self.args_sym,
            self.limits,
        )
        .map_err(|e| format!("문법 복원 실패: {e:?}"))?;
        if grammar_sha256(&g) != self.grammar_sha256 {
            return Err("grammar_sha256 mismatch".into());
        }
        Ok(g)
    }

    pub fn encode(&self) -> Result<Vec<u8>, WireError> {
        let Some(bucket) = BucketLen::from_u8(self.bucket_max_len) else {
            return Err(WireError::BadBucket(self.bucket_max_len));
        };
        let bmax = bucket.max_len();
        let mut buf = Vec::with_capacity(128 + self.rules.len() * 32);
        buf.extend_from_slice(&KEB2_MAGIC);
        buf.push(self.bucket_max_len);
        buf.push(self.start_sym);
        buf.extend_from_slice(&(self.sentences.len() as u32).to_le_bytes());
        buf.extend_from_slice(&self.grammar_sha256);
        buf.extend_from_slice(&(self.num_syms as u32).to_le_bytes());
        buf.extend_from_slice(&self.nonterm.to_le_bytes());
        buf.extend_from_slice(&self.nullable.to_le_bytes());
        buf.extend_from_slice(
            &(self.elems_sym.map(|x| x as u32).unwrap_or(NONE_U32)).to_le_bytes(),
        );
        buf.extend_from_slice(
            &(self.args_sym.map(|x| x as u32).unwrap_or(NONE_U32)).to_le_bytes(),
        );
        buf.extend_from_slice(&(self.limits.max_rules as u32).to_le_bytes());
        buf.extend_from_slice(&(self.limits.max_rhs as u32).to_le_bytes());
        buf.extend_from_slice(&(self.limits.max_len as u32).to_le_bytes());
        buf.extend_from_slice(&(self.rules.len() as u32).to_le_bytes());
        for r in &self.rules {
            buf.extend_from_slice(&(r.lhs as u32).to_le_bytes());
            buf.extend_from_slice(&(r.rhs.len() as u32).to_le_bytes());
            for &s in &r.rhs {
                buf.extend_from_slice(&(s as u32).to_le_bytes());
            }
            buf.extend_from_slice(&r.req.to_le_bytes());
        }
        for s in &self.sentences {
            if s.len() > bmax {
                return Err(WireError::SentenceExceedsBucket {
                    len: s.len().min(255) as u8,
                    bucket: self.bucket_max_len,
                });
            }
            buf.push(s.len() as u8);
            for &m in s {
                buf.extend_from_slice(&m.to_le_bytes());
            }
        }
        let digest: [u8; 32] = Sha256::digest(&buf).into();
        buf.extend_from_slice(&digest);
        Ok(buf)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, WireError> {
        // 고정 헤더: magic4+bucket1+start1+count4+sha32+num4+nonterm8+nullable8
        // +elems4+args4+limits12+rules_len4 = 86, 뒤에 체크섬 32.
        if bytes.len() < 86 + 32 {
            return Err(WireError::TooShort);
        }
        let (body, tail) = bytes.split_at(bytes.len() - 32);
        let expected: [u8; 32] = Sha256::digest(body).into();
        if expected != tail {
            return Err(WireError::ChecksumMismatch);
        }
        if body[0..4] != KEB2_MAGIC {
            return Err(WireError::BadMagic);
        }
        let bucket_max_len = body[4];
        let Some(bucket) = BucketLen::from_u8(bucket_max_len) else {
            return Err(WireError::BadBucket(bucket_max_len));
        };
        let bmax = bucket.max_len();
        let start_sym = body[5];
        let rd32 = |b: &[u8], p: usize| -> u32 {
            u32::from_le_bytes([b[p], b[p + 1], b[p + 2], b[p + 3]])
        };
        let rd64 = |b: &[u8], p: usize| -> u64 {
            let mut a = [0u8; 8];
            a.copy_from_slice(&b[p..p + 8]);
            u64::from_le_bytes(a)
        };
        let count = rd32(body, 6) as usize;
        let mut grammar_sha256 = [0u8; 32];
        grammar_sha256.copy_from_slice(&body[10..42]);
        let num_syms = rd32(body, 42) as usize;
        let nonterm = rd64(body, 46);
        let nullable = rd64(body, 54);
        let opt = |v: u32| if v == NONE_U32 { None } else { Some(v as usize) };
        let elems_sym = opt(rd32(body, 62));
        let args_sym = opt(rd32(body, 66));
        let limits = Limits {
            max_rules: rd32(body, 70) as usize,
            max_rhs: rd32(body, 74) as usize,
            max_len: rd32(body, 78) as usize,
        };
        let rules_len = rd32(body, 82) as usize;
        if rules_len > limits.max_rules.max(4096) {
            return Err(WireError::TruncatedPayload);
        }
        let mut pos = 86usize;
        let mut rules = Vec::with_capacity(rules_len.min(4096));
        for _ in 0..rules_len {
            if pos + 8 > body.len() {
                return Err(WireError::TruncatedPayload);
            }
            let lhs = rd32(body, pos) as usize;
            let rhs_len = rd32(body, pos + 4) as usize;
            pos += 8;
            if rhs_len > limits.max_rhs.max(64) || pos + rhs_len * 4 + 8 > body.len() {
                return Err(WireError::TruncatedPayload);
            }
            let mut rhs = Vec::with_capacity(rhs_len);
            for _ in 0..rhs_len {
                rhs.push(rd32(body, pos) as usize);
                pos += 4;
            }
            let req = rd64(body, pos);
            pos += 8;
            rules.push(Rule { lhs, rhs, req });
        }
        let mut sentences = Vec::with_capacity(count.min(body.len() + 1));
        for _ in 0..count {
            if pos >= body.len() {
                return Err(WireError::TruncatedPayload);
            }
            let len = body[pos] as usize;
            pos += 1;
            if len > bmax {
                return Err(WireError::SentenceExceedsBucket {
                    len: len as u8,
                    bucket: bucket_max_len,
                });
            }
            if pos + len * 8 > body.len() {
                return Err(WireError::TruncatedPayload);
            }
            let mut masks = Vec::with_capacity(len);
            for _ in 0..len {
                masks.push(rd64(body, pos));
                pos += 8;
            }
            sentences.push(masks);
        }
        if pos != body.len() {
            return Err(WireError::TrailingBytes);
        }
        Ok(Self {
            bucket_max_len,
            start_sym,
            grammar_sha256,
            num_syms,
            nonterm,
            nullable,
            elems_sym,
            args_sym,
            limits,
            rules,
            sentences,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EarleyItemResp {
    pub parsed: bool,
    pub best_prefix: u8,
    pub dag: Dag,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BatchEarleyResp {
    pub items: Vec<EarleyItemResp>,
}

const NONE_U32: u32 = u32::MAX;

impl BatchEarleyResp {
    pub fn encode(&self) -> Vec<u8> {
        let mut buf = Vec::with_capacity(40 + self.items.len() * 64);
        buf.extend_from_slice(&KER1_MAGIC);
        buf.extend_from_slice(&(self.items.len() as u32).to_le_bytes());
        for it in &self.items {
            buf.push(u8::from(it.parsed));
            buf.push(it.best_prefix);
            if !it.parsed {
                continue;
            }
            buf.extend_from_slice(&(it.dag.sym_nodes.len() as u32).to_le_bytes());
            for sn in &it.dag.sym_nodes {
                buf.extend_from_slice(&(sn.len() as u32).to_le_bytes());
                for &(ri, iid) in sn {
                    buf.extend_from_slice(&(ri as u32).to_le_bytes());
                    buf.extend_from_slice(&iid.map(|x| x as u32).unwrap_or(NONE_U32).to_le_bytes());
                }
            }
            buf.extend_from_slice(&(it.dag.item_nodes.len() as u32).to_le_bytes());
            for in_node in &it.dag.item_nodes {
                buf.extend_from_slice(&(in_node.len() as u32).to_le_bytes());
                for &(prev, child) in in_node {
                    buf.extend_from_slice(&prev.map(|x| x as u32).unwrap_or(NONE_U32).to_le_bytes());
                    match child {
                        Child::Term { m, stem } => {
                            buf.push(0u8);
                            buf.extend_from_slice(&(m as u32).to_le_bytes());
                            buf.extend_from_slice(&(stem as u32).to_le_bytes());
                        }
                        Child::Sym(sid) => {
                            buf.push(1u8);
                            buf.extend_from_slice(&(sid as u32).to_le_bytes());
                        }
                    }
                }
            }
        }
        let digest: [u8; 32] = Sha256::digest(&buf).into();
        buf.extend_from_slice(&digest);
        buf
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, WireError> {
        if bytes.len() < 8 + 32 {
            return Err(WireError::TooShort);
        }
        let (body, tail) = bytes.split_at(bytes.len() - 32);
        let expected: [u8; 32] = Sha256::digest(body).into();
        if expected != tail {
            return Err(WireError::ChecksumMismatch);
        }
        if body[0..4] != KER1_MAGIC {
            return Err(WireError::BadMagic);
        }
        let count = read_u32(body, &mut 4)? as usize;
        let mut pos = 8usize;
        let mut items = Vec::with_capacity(count.min((body.len() - 8) / 2 + 1));
        for _ in 0..count {
            let parsed_b = read_u8(body, &mut pos)?;
            let parsed = match parsed_b {
                0 => false,
                1 => true,
                v => return Err(WireError::InvalidFlag(v)),
            };
            let best_prefix = read_u8(body, &mut pos)?;
            if !parsed {
                items.push(EarleyItemResp {
                    parsed: false,
                    best_prefix,
                    dag: Dag::default(),
                });
                continue;
            }
            let n_sym = read_u32(body, &mut pos)? as usize;
            let mut sym_nodes = Vec::with_capacity(n_sym.min(body.len() - pos + 1));
            for _ in 0..n_sym {
                let deg = read_u32(body, &mut pos)? as usize;
                let mut edges = Vec::with_capacity(deg.min((body.len() - pos) / 8 + 1));
                for _ in 0..deg {
                    let ri = read_u32(body, &mut pos)? as usize;
                    let iid_raw = read_u32(body, &mut pos)?;
                    let iid = if iid_raw == NONE_U32 { None } else { Some(iid_raw as usize) };
                    edges.push((ri, iid));
                }
                sym_nodes.push(edges);
            }
            let n_item = read_u32(body, &mut pos)? as usize;
            let mut item_nodes = Vec::with_capacity(n_item.min(body.len() - pos + 1));
            for _ in 0..n_item {
                let deg = read_u32(body, &mut pos)? as usize;
                let mut edges = Vec::with_capacity(deg.min((body.len() - pos) / 9 + 1));
                for _ in 0..deg {
                    let prev_raw = read_u32(body, &mut pos)?;
                    let prev = if prev_raw == NONE_U32 { None } else { Some(prev_raw as usize) };
                    let kind = read_u8(body, &mut pos)?;
                    let child = match kind {
                        0 => {
                            let m = read_u32(body, &mut pos)? as usize;
                            let stem = read_u32(body, &mut pos)? as usize;
                            Child::Term { m, stem }
                        }
                        1 => {
                            let sid = read_u32(body, &mut pos)? as usize;
                            Child::Sym(sid)
                        }
                        v => return Err(WireError::InvalidFlag(v)),
                    };
                    edges.push((prev, child));
                }
                item_nodes.push(edges);
            }
            items.push(EarleyItemResp {
                parsed: true,
                best_prefix,
                dag: Dag {
                    sym_nodes,
                    item_nodes,
                },
            });
        }
        if pos != body.len() {
            return Err(WireError::TrailingBytes);
        }
        Ok(Self { items })
    }
}

fn read_u8(body: &[u8], pos: &mut usize) -> Result<u8, WireError> {
    if *pos >= body.len() {
        return Err(WireError::TruncatedPayload);
    }
    let v = body[*pos];
    *pos += 1;
    Ok(v)
}

fn read_u32(body: &[u8], pos: &mut usize) -> Result<u32, WireError> {
    if *pos + 4 > body.len() {
        return Err(WireError::TruncatedPayload);
    }
    let v = u32::from_le_bytes([body[*pos], body[*pos + 1], body[*pos + 2], body[*pos + 3]]);
    *pos += 4;
    Ok(v)
}

#[inline]
fn write_var_u32(buf: &mut Vec<u8>, mut v: u32) {
    while v >= 0x80 {
        buf.push((v as u8 & 0x7F) | 0x80);
        v >>= 7;
    }
    buf.push(v as u8);
}

#[inline]
fn read_var_u32(body: &[u8], pos: &mut usize) -> Result<u32, WireError> {
    let mut val = 0u32;
    let mut shift = 0u32;
    loop {
        if *pos >= body.len() {
            return Err(WireError::TruncatedPayload);
        }
        let b = body[*pos];
        *pos += 1;
        if shift >= 28 && (b >> 4) != 0 {
            return Err(WireError::InvalidFlag(b));
        }
        val |= ((b & 0x7F) as u32) << shift;
        if b < 0x80 {
            return Ok(val);
        }
        shift += 7;
    }
}

impl BatchEarleyResp {
    /// LEB128 varint 압축 `KER2` 프레임 인코딩 (로컬/SSH 파이프 전송량 4~6배 절감).
    pub fn encode_compact(&self) -> Vec<u8> {
        let mut buf = Vec::with_capacity(16 + self.items.len() * 16);
        buf.extend_from_slice(&KER2_MAGIC);
        write_var_u32(&mut buf, self.items.len() as u32);
        for it in &self.items {
            buf.push(u8::from(it.parsed));
            buf.push(it.best_prefix);
            if !it.parsed {
                continue;
            }
            write_var_u32(&mut buf, it.dag.sym_nodes.len() as u32);
            for sn in &it.dag.sym_nodes {
                write_var_u32(&mut buf, sn.len() as u32);
                for &(ri, iid) in sn {
                    write_var_u32(&mut buf, ri as u32);
                    write_var_u32(&mut buf, iid.map(|x| x as u32 + 1).unwrap_or(0));
                }
            }
            write_var_u32(&mut buf, it.dag.item_nodes.len() as u32);
            for in_node in &it.dag.item_nodes {
                write_var_u32(&mut buf, in_node.len() as u32);
                for &(prev, child) in in_node {
                    write_var_u32(&mut buf, prev.map(|x| x as u32 + 1).unwrap_or(0));
                    match child {
                        Child::Term { m, stem } => {
                            write_var_u32(&mut buf, (m as u32) << 1);
                            write_var_u32(&mut buf, stem as u32);
                        }
                        Child::Sym(sid) => {
                            write_var_u32(&mut buf, ((sid as u32) << 1) | 1);
                        }
                    }
                }
            }
        }
        buf
    }

    /// `KER2` varint 압축 프레임 디코딩.
    pub fn decode_compact(bytes: &[u8]) -> Result<Self, WireError> {
        if bytes.len() < 5 {
            return Err(WireError::TooShort);
        }
        if bytes[0..4] != KER2_MAGIC {
            return Err(WireError::BadMagic);
        }
        let mut pos = 4usize;
        let count = read_var_u32(bytes, &mut pos)? as usize;
        let mut items = Vec::with_capacity(count.min((bytes.len() - pos) / 2 + 1));
        for _ in 0..count {
            let parsed_b = read_u8(bytes, &mut pos)?;
            let parsed = match parsed_b {
                0 => false,
                1 => true,
                v => return Err(WireError::InvalidFlag(v)),
            };
            let best_prefix = read_u8(bytes, &mut pos)?;
            if !parsed {
                items.push(EarleyItemResp {
                    parsed: false,
                    best_prefix,
                    dag: Dag::default(),
                });
                continue;
            }
            let n_sym = read_var_u32(bytes, &mut pos)? as usize;
            let mut sym_nodes = Vec::with_capacity(n_sym.min(bytes.len() - pos + 1));
            for _ in 0..n_sym {
                let deg = read_var_u32(bytes, &mut pos)? as usize;
                let mut edges = Vec::with_capacity(deg.min((bytes.len() - pos) / 2 + 1));
                for _ in 0..deg {
                    let ri = read_var_u32(bytes, &mut pos)? as usize;
                    let iid_p1 = read_var_u32(bytes, &mut pos)?;
                    let iid = if iid_p1 == 0 { None } else { Some((iid_p1 - 1) as usize) };
                    edges.push((ri, iid));
                }
                sym_nodes.push(edges);
            }
            let n_item = read_var_u32(bytes, &mut pos)? as usize;
            let mut item_nodes = Vec::with_capacity(n_item.min(bytes.len() - pos + 1));
            for _ in 0..n_item {
                let deg = read_var_u32(bytes, &mut pos)? as usize;
                let mut edges = Vec::with_capacity(deg.min((bytes.len() - pos) / 2 + 1));
                for _ in 0..deg {
                    let prev_p1 = read_var_u32(bytes, &mut pos)?;
                    let prev = if prev_p1 == 0 { None } else { Some((prev_p1 - 1) as usize) };
                    let tag_val = read_var_u32(bytes, &mut pos)?;
                    let child = if (tag_val & 1) == 0 {
                        let m = (tag_val >> 1) as usize;
                        let stem = read_var_u32(bytes, &mut pos)? as usize;
                        Child::Term { m, stem }
                    } else {
                        Child::Sym((tag_val >> 1) as usize)
                    };
                    edges.push((prev, child));
                }
                item_nodes.push(edges);
            }
            items.push(EarleyItemResp {
                parsed: true,
                best_prefix,
                dag: Dag {
                    sym_nodes,
                    item_nodes,
                },
            });
        }
        if pos != bytes.len() {
            return Err(WireError::TrailingBytes);
        }
        Ok(Self { items })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ker2_compact_roundtrip_matches_ker1() {
        let resp = BatchEarleyResp {
            items: vec![
                EarleyItemResp {
                    parsed: true,
                    best_prefix: 7,
                    dag: Dag {
                        sym_nodes: vec![vec![(12, Some(0)), (45, None)], vec![(170, Some(2))]],
                        item_nodes: vec![
                            vec![(None, Child::Term { m: 3, stem: 19 }), (Some(0), Child::Sym(1))],
                            vec![(Some(1), Child::Term { m: 62, stem: 18 }), (None, Child::Sym(200))],
                        ],
                    },
                },
                EarleyItemResp {
                    parsed: false,
                    best_prefix: 2,
                    dag: Dag::default(),
                },
            ],
        };
        let c = resp.encode_compact();
        let k1 = resp.encode();
        assert!(c.len() < k1.len());
        let decoded = BatchEarleyResp::decode_compact(&c).unwrap();
        assert_eq!(decoded, resp);
    }

    #[test]
    fn keb2_grammar_roundtrip_and_hash_check() {
        // S(0) -> a(1) b(2) | a(1)
        let g = Grammar::new(
            3,
            0b001,
            0,
            vec![
                Rule { lhs: 0, rhs: vec![1, 2], req: 0 },
                Rule { lhs: 0, rhs: vec![1], req: 0 },
            ],
            None,
            None,
            Limits::default(),
        )
        .unwrap();
        let req = BatchEarleyReq2::from_grammar(
            &g,
            16,
            0,
            vec![vec![0b010, 0b100], vec![0b010]],
        );
        let bytes = req.encode().unwrap();
        assert!(bytes.starts_with(&KEB2_MAGIC));
        let decoded = BatchEarleyReq2::decode(&bytes).unwrap();
        assert_eq!(decoded, req);
        let restored = decoded.grammar().unwrap();
        assert_eq!(grammar_sha256(&restored), grammar_sha256(&g));
        // 해시가 어긋난 문법 본문은 명시 실패한다.
        let mut bad = decoded.clone();
        bad.grammar_sha256[0] ^= 1;
        assert!(bad.grammar().is_err());
        // KEB1 프레임은 KEB2로 읽히지 않는다.
        let keb1 = BatchEarleyReq {
            bucket_max_len: 16,
            start_sym: 0,
            grammar_sha256: grammar_sha256(&g),
            sentences: vec![vec![0b010]],
        }
        .encode()
        .unwrap();
        assert!(BatchEarleyReq2::decode(&keb1).is_err());
    }
}

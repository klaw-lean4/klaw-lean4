//! 샤드 파일을 그룹 단위로 읽는다. 한 번 훑어 그룹 열쇠별 줄 자리(오프셋)만 모으고, 그룹마다 그 줄만 다시 읽는다.
//! 메모리는 (줄 수 × 자리) + 가장 큰 그룹 하나다. 그룹 순서는 파이썬 defaultdict 처럼 처음 나온 순서다.
use serde::Deserialize;
use serde_json::value::RawValue;
use serde_json::Value;
use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead, BufReader};

/// 플랫폼 독립 위치 지정 읽기 (Unix `pread`, Windows `OVERLAPPED seek_read`).
#[cfg_attr(not(windows), allow(unused_mut))]
pub fn read_exact_at_file(file: &File, mut buf: &mut [u8], mut off: u64) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileExt;
        file.read_exact_at(buf, off)
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileExt;
        while !buf.is_empty() {
            let n = file.seek_read(buf, off)?;
            if n == 0 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "failed to fill whole buffer",
                ));
            }
            buf = &mut buf[n..];
            off += n as u64;
        }
        Ok(())
    }
    #[cfg(not(any(unix, windows)))]
    {
        use std::io::{Read, Seek, SeekFrom};
        let mut c = file.try_clone()?;
        c.seek(SeekFrom::Start(off))?;
        c.read_exact(buf)
    }
}

pub struct Grouped {
    file: File,
    pub groups: Vec<Vec<(u64, u32)>>,
    len: u64,
    modified: Option<std::time::SystemTime>,
}

#[derive(Deserialize)]
struct K<'a> {
    #[serde(borrow)]
    fam: Option<&'a RawValue>,
    #[serde(borrow)]
    subj: Option<&'a RawValue>,
    #[serde(borrow)]
    act: Option<&'a RawValue>,
    #[serde(borrow)]
    kind: Option<&'a RawValue>,
    #[serde(borrow)]
    term: Option<&'a RawValue>,
    #[serde(borrow)]
    scope_key: Option<&'a RawValue>,
}

#[derive(Clone, Copy)]
pub enum Kind {
    Norm,
    Qty,
    Def,
    Dl,
}

fn need_str<'a>(r: Option<&'a RawValue>, k: &str) -> String {
    let raw = r
        .unwrap_or_else(|| panic!("레코드에 키 {k:?} 가 없다"))
        .get();
    let v: Value =
        serde_json::from_str(raw).unwrap_or_else(|e| panic!("키 {k:?} 값을 읽지 못함: {e}"));
    match v {
        Value::String(s) => crate::py::js(&s),
        x => panic!("키 {k:?} 가 문자열이 아니다: {x}"),
    }
}

/// 그룹 열쇠: 열쇠 값들을 정규화한 구조화 튜플 (#758)
fn key_of(kind: Kind, line: &[u8]) -> String {
    if line.iter().all(|b| b.is_ascii_whitespace()) {
        panic!("샤드 빈 줄");
    }
    let k: K = serde_json::from_slice(line).unwrap_or_else(|e| panic!("샤드 줄을 읽지 못함: {e}"));
    let mut parts: Vec<String> = Vec::new();
    match kind {
        Kind::Norm => {
            parts.push(need_str(k.fam, "fam"));
            parts.push(need_str(k.subj, "subj"));
            parts.push(need_str(k.act, "act"));
        }
        Kind::Qty => {
            parts.push(need_str(k.fam, "fam"));
            parts.push(need_str(k.subj, "subj"));
            parts.push(need_str(k.act, "act"));
            parts.push(need_str(k.kind, "kind"));
        }
        Kind::Def => {
            parts.push(need_str(k.fam, "fam"));
            parts.push(need_str(k.term, "term"));
            // scope_key 누락과 null 은 같은 범위 없음으로 본다. 있으면 문자열이어야 한다.
            match k.scope_key {
                None => parts.push(crate::py::js("")),
                Some(r) => {
                    let v: Value = serde_json::from_str(r.get()).expect("scope_key");
                    match v {
                        Value::Null => parts.push(crate::py::js("")),
                        Value::String(s) => parts.push(crate::py::js(&s)),
                        x => panic!("키 \"scope_key\" 가 문자열이 아니다: {x}"),
                    }
                }
            }
        }
        Kind::Dl => parts.push(need_str(k.fam, "fam")),
    }
    // 각 조각이 JSON 문자열이라 이어 붙여도 경계가 모호하지 않다
    parts.join("\u{0}")
}

impl Grouped {
    pub fn open(path: &str, kind: Kind) -> Grouped {
        let file = File::open(path).unwrap_or_else(|e| panic!("{path}: {e}"));
        let md = file.metadata().unwrap_or_else(|e| panic!("{path}: {e}"));
        if !md.is_file() {
            panic!("{path}: 일반 파일이 아니다");
        }
        let (len0, modified) = (md.len(), md.modified().ok());
        let mut rd = BufReader::with_capacity(1 << 20, file.try_clone().unwrap());
        let mut index: HashMap<String, usize> = HashMap::new();
        let mut groups: Vec<Vec<(u64, u32)>> = Vec::new();
        let mut buf = Vec::new();
        let mut off = 0u64;
        loop {
            buf.clear();
            let n = rd.read_until(b'\n', &mut buf).unwrap();
            if n == 0 {
                break;
            }
            let line = buf.strip_suffix(b"\n").unwrap_or(&buf);
            let key = key_of(kind, line);
            let g = *index.entry(key).or_insert_with(|| {
                groups.push(Vec::new());
                groups.len() - 1
            });
            let line_len = u32::try_from(line.len())
                .unwrap_or_else(|_| panic!("{path}: 한 줄이 4GiB 를 넘는다"));
            groups[g].push((off, line_len));
            off += n as u64;
        }
        Grouped {
            file,
            groups,
            len: len0,
            modified,
        }
    }

    fn check_unchanged(&self) {
        // 스캔 뒤 파일이 바뀌면 오프셋이 어긋난 줄을 읽게 되므로 드러낸다 (#758).
        // 메타데이터를 읽지 못하면 검사를 건너뛰지 않고 명시 오류로 끝낸다.
        // 한계: 길이가 같고 수정 시각 해상도 안에서 바뀐 내용은 이 검사로 잡지 못한다.
        let md = self
            .file
            .metadata()
            .unwrap_or_else(|e| panic!("샤드 메타데이터를 읽지 못해 변경 검사를 할 수 없다: {e}"));
        let modified = match (self.modified, md.modified()) {
            (Some(_), Err(e)) => panic!("샤드 수정 시각을 읽지 못해 변경 검사를 할 수 없다: {e}"),
            (_, m) => m.ok(),
        };
        if md.len() != self.len || (self.modified.is_some() && modified != self.modified) {
            panic!("샤드 파일이 스캔 뒤 바뀌었다");
        }
    }

    /// 그룹의 줄들 (원문 바이트)
    pub fn read_raw(&self, g: usize) -> Vec<Vec<u8>> {
        self.check_unchanged();
        self.groups[g]
            .iter()
            .map(|&(off, len)| {
                let mut buf = vec![0u8; len as usize];
                read_exact_at_file(&self.file, &mut buf, off).unwrap();
                buf
            })
            .collect()
    }

    pub fn read(&self, g: usize) -> Vec<Value> {
        self.check_unchanged();
        let mut buf = Vec::new();
        self.groups[g]
            .iter()
            .map(|&(off, len)| {
                buf.resize(len as usize, 0);
                read_exact_at_file(&self.file, &mut buf, off).unwrap();
                serde_json::from_slice::<Value>(&buf)
                    .unwrap_or_else(|e| panic!("샤드 줄을 읽지 못함: {e}"))
            })
            .collect()
    }
}

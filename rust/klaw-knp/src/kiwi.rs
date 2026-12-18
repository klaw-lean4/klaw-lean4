//! Kiwi C API(`include/kiwi/capi.h`, libkiwi 0.25.0)를 실행 중에 dlopen 으로 불러온다.
//!
//! 링크하지 않고 실행 중에 부르므로 libkiwi 가 없는 곳에서도 이 크레이트(와 klaw-rec·klaw-sem)는 빌드된다.
//! 설정은 `knp.kiwi()` 의 `Kiwi(num_workers=0)` 과 `tokenize(text)` 기본값에 맞춘다:
//! - 빌드 선택 KIWI_BUILD_DEFAULT(이형태 통합, 기본·오타·다어절 사전), 모델 종류 none, 방언 standard, 오타 교정기 없음
//! - match_options = Match.ALL(URL·EMAIL·HASHTAG·MENTION·SERIAL·EMOJI) | Z_CODA | OOV_CHR_MODEL
//! - 전역 설정은 kiwipiepy 의 `KiwiConfig` 데이터클래스 기본값(oov_global_weight=75 등. C++ 기본값 35 와 다름),
//!   데이터클래스에 없는 칸은 C++ `KiwiConfig` 기본값(파이썬도 그 값으로 넘김)
//! - 태그의 "-R"(규칙 활용) 표시는 kiwipiepy 의 getTagStr 규칙으로 다시 붙인다("이르" 등에서 C API 와 다름)
//! - 위치는 kiwipiepy 처럼 UTF-16 위치를 코드 포인트 위치로 바꾼다(시작은 내림, 끝은 올림)

use libloading::Library;
use std::ffi::{c_char, c_float, c_int, c_void, CStr, CString};
use std::path::{Path, PathBuf};

pub const KIWI_LIB_VERSION: &str = "0.25.0";

/// 한 번에 받는 토큰 수 상한. `kiwi_res_word_num` 이 돌려준 수를 그대로 `Vec::with_capacity` 에
/// 넣으면, 큰 값 하나가 할당으로 프로세스를 죽인다. 한 줄이 이만큼의 토큰을 낼 수는 없다(#815).
pub const MAX_TOKENS: c_int = 1 << 20;

#[repr(C)]
#[derive(Clone, Copy)]
struct AnalyzeOption {
    match_options: c_int,
    blocklist: *mut c_void,
    open_ending: c_int,
    allowed_dialects: c_int,
    dialect_cost: c_float,
    typo_transformer: *mut c_void,
    typo_threshold: c_float,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Config {
    integrate_allomorph: u8,
    cut_off_threshold: f32,
    oov_rule_scale: f32,
    oov_rule_bias: f32,
    oov_chr_bias: f32,
    oov_global_weight: f32,
    oov_local_weight: f32,
    oov_global_min_freq: f32,
    space_penalty: f32,
    typo_cost_weight: f32,
    max_unk_form_size: u32,
    max_unk_form_size_followed_by_j_class: u32,
    space_tolerance: u32,
    oov_cut_off_threshold: f32,
    oov_total_smoothness: f32,
}

const MATCH_ALL_PY: c_int = 63; // kiwipiepy.const.Match.ALL
const MATCH_Z_CODA: c_int = 1 << 23;
const MATCH_OOV_CHR_MODEL: c_int = 1 << 8;
const BUILD_DEFAULT: c_int = 15;

type FnVersion = unsafe extern "C" fn() -> *const c_char;
type FnError = unsafe extern "C" fn() -> *const c_char;
type FnInit = unsafe extern "C" fn(*const c_char, c_int, c_int, c_int) -> *mut c_void;
type FnSetConfig = unsafe extern "C" fn(*mut c_void, Config);
type FnAnalyzeW =
    unsafe extern "C" fn(*mut c_void, *const u16, c_int, AnalyzeOption, *mut c_void) -> *mut c_void;
type FnResWordNum = unsafe extern "C" fn(*mut c_void, c_int) -> c_int;
type FnResStr = unsafe extern "C" fn(*mut c_void, c_int, c_int) -> *const c_char;
type FnResInt = unsafe extern "C" fn(*mut c_void, c_int, c_int) -> c_int;
type FnResClose = unsafe extern "C" fn(*mut c_void) -> c_int;
type FnClose = unsafe extern "C" fn(*mut c_void) -> c_int;

/// 형태소 하나: (표기, 태그, 시작, 길이). 시작·길이는 코드 포인트 단위(파이썬 str 의 위치)
#[derive(Clone, Debug, PartialEq)]
pub struct Token {
    pub form: String,
    pub tag: String,
    pub start: usize,
    pub len: usize,
}

pub struct Kiwi {
    _lib: Library,
    handle: *mut c_void,
    analyze_w: FnAnalyzeW,
    res_word_num: FnResWordNum,
    res_form: FnResStr,
    res_tag: FnResStr,
    res_position: FnResInt,
    res_length: FnResInt,
    res_close: FnResClose,
    close: FnClose,
    error: FnError,
}

// Kiwi::analyze 는 const 이고 kiwipiepy 도 GIL 없이 여러 스레드에서 같은 객체로 부른다.
unsafe impl Send for Kiwi {}
unsafe impl Sync for Kiwi {}

/// libkiwi 경로: 인자 → 환경변수 KLAW_KIWI_LIB → 시스템 탐색("libkiwi.so")
/// 빈 인자는 없는 것으로 본다(환경변수도 빈 값을 건너뛰는 것과 같게).
pub fn lib_path(arg: Option<&str>) -> PathBuf {
    if let Some(a) = arg.filter(|a| !a.trim().is_empty()) {
        return PathBuf::from(a);
    }
    // 환경변수 값은 UTF-8 이 아니어도 그대로 경로로 받는다(없는 것으로 보면 시스템 탐색으로
    // 조용히 폴백해 다른 라이브러리를 불러온다).
    if let Some(v) = std::env::var_os("KLAW_KIWI_LIB") {
        if !v.is_empty() {
            return PathBuf::from(v);
        }
    }
    PathBuf::from(if cfg!(target_os = "macos") {
        "libkiwi.dylib"
    } else {
        "libkiwi.so"
    })
}

/// 모델 폴더: 인자 → 환경변수 KLAW_KIWI_MODEL. 빈 인자는 없는 것으로 본다.
pub fn model_path(arg: Option<&str>) -> Option<PathBuf> {
    arg.filter(|a| !a.trim().is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("KLAW_KIWI_MODEL")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
        })
}

unsafe fn sym<T: Copy>(lib: &Library, name: &[u8]) -> Result<T, String> {
    lib.get::<T>(name)
        .map(|s| *s)
        .map_err(|e| format!("libkiwi: {} 없음: {e}", String::from_utf8_lossy(name)))
}

impl Kiwi {
    /// libkiwi 를 불러오고 모델을 적재한다. 판이 0.25.0 이 아니면 실패한다(분석 결과가 판에 따라 다르다).
    pub fn load(lib: &Path, model: &Path) -> Result<Kiwi, String> {
        unsafe {
            let l = Library::new(lib)
                .map_err(|e| format!("libkiwi 를 불러오지 못함 ({}): {e}", lib.display()))?;
            let version: FnVersion = sym(&l, b"kiwi_version\0")?;
            // 반환 포인터를 널 검사 없이 `CStr::from_ptr` 에 넘기면 라이브러리 오류 하나로 프로세스가 죽는다(#815).
            let vp = version();
            if vp.is_null() {
                return Err("libkiwi: kiwi_version() 이 널 포인터를 돌려줬습니다".into());
            }
            let v = CStr::from_ptr(vp).to_string_lossy().into_owned();
            if v != KIWI_LIB_VERSION {
                return Err(format!(
                    "libkiwi {KIWI_LIB_VERSION} 이 필요합니다 (지금 {v})"
                ));
            }
            // 심볼을 모두 먼저 찾는다. `kiwi_init` 뒤에 찾다 실패하면 핸들을 닫지 않은 채 함수를 빠져나가
            // 라이브러리가 적재된 채 남는다(#815).
            let init: FnInit = sym(&l, b"kiwi_init\0")?;
            let set_config: FnSetConfig = sym(&l, b"kiwi_set_global_config\0")?;
            let error: FnError = sym(&l, b"kiwi_error\0")?;
            let analyze_w: FnAnalyzeW = sym(&l, b"kiwi_analyze_w\0")?;
            let res_word_num: FnResWordNum = sym(&l, b"kiwi_res_word_num\0")?;
            let res_form: FnResStr = sym(&l, b"kiwi_res_form\0")?;
            let res_tag: FnResStr = sym(&l, b"kiwi_res_tag\0")?;
            let res_position: FnResInt = sym(&l, b"kiwi_res_position\0")?;
            let res_length: FnResInt = sym(&l, b"kiwi_res_length\0")?;
            let res_close: FnResClose = sym(&l, b"kiwi_res_close\0")?;
            let close: FnClose = sym(&l, b"kiwi_close\0")?;
            #[cfg(unix)]
            let mp_bytes = std::os::unix::ffi::OsStrExt::as_bytes(model.as_os_str());
            #[cfg(not(unix))]
            let mp_lossy = model.to_string_lossy();
            #[cfg(not(unix))]
            let mp_bytes = mp_lossy.as_bytes();
            let mp = CString::new(mp_bytes).map_err(|e| e.to_string())?;
            let h = init(mp.as_ptr(), 0, BUILD_DEFAULT, 0);
            if h.is_null() {
                let e = error();
                let msg = if e.is_null() {
                    String::new()
                } else {
                    CStr::from_ptr(e).to_string_lossy().into_owned()
                };
                return Err(format!("kiwi_init 실패 ({}): {msg}", model.display()));
            }
            // kiwipiepy KiwiConfig 데이터클래스 기본값 + C++ KiwiConfig 기본값(데이터클래스에 없는 칸)
            set_config(
                h,
                Config {
                    integrate_allomorph: 1,
                    cut_off_threshold: 8.0,
                    oov_rule_scale: 4.0,
                    oov_rule_bias: 4.0,
                    oov_chr_bias: 0.0,
                    oov_global_weight: 75.0,
                    oov_local_weight: 3.0,
                    oov_global_min_freq: 4.0,
                    space_penalty: 7.0,
                    typo_cost_weight: 6.0,
                    max_unk_form_size: 6,
                    max_unk_form_size_followed_by_j_class: u32::MAX,
                    space_tolerance: 0,
                    oov_cut_off_threshold: 5.0,
                    oov_total_smoothness: 0.1,
                },
            );
            Ok(Kiwi {
                handle: h,
                analyze_w,
                res_word_num,
                res_form,
                res_tag,
                res_position,
                res_length,
                res_close,
                close,
                error,
                _lib: l,
            })
        }
    }

    /// `kiwi.tokenize(text)` (top 1). 위치는 코드 포인트 단위.
    pub fn tokenize(&self, text: &str) -> Result<Vec<Token>, String> {
        // kiwi_analyze_w 는 길이를 받지 않고 NUL 종단 UTF-16 을 받는다. 본문에 NUL 이 있으면
        // 그 뒤가 조용히 분석에서 빠지므로, 넘기기 전에 거절한다(#755).
        if text.contains('\0') {
            return Err("본문에 NUL(U+0000) 문자가 있어 분석할 수 없습니다".into());
        }
        let mut u16s: Vec<u16> = Vec::with_capacity(text.len() + 1);
        // UTF-16 위치 → 코드 포인트 위치. cp_at[i] = UTF-16 위치 i 앞의 코드 포인트 수 (i 가 서로게이트 쌍 가운데면 그 쌍 앞)
        let mut cp_floor: Vec<usize> = Vec::with_capacity(text.len() + 1);
        let mut cp_ceil: Vec<usize> = Vec::with_capacity(text.len() + 1);
        for (ci, ch) in text.chars().enumerate() {
            let mut b = [0u16; 2];
            let enc = ch.encode_utf16(&mut b);
            for (k, u) in enc.iter().enumerate() {
                u16s.push(*u);
                cp_floor.push(ci);
                cp_ceil.push(if k == 0 { ci } else { ci + 1 });
            }
        }
        let n_cp = text.chars().count();
        cp_floor.push(n_cp);
        cp_ceil.push(n_cp);
        u16s.push(0);
        let opt = AnalyzeOption {
            match_options: MATCH_ALL_PY | MATCH_Z_CODA | MATCH_OOV_CHR_MODEL,
            blocklist: std::ptr::null_mut(),
            open_ending: 0,
            allowed_dialects: 0,
            dialect_cost: 3.0,
            typo_transformer: std::ptr::null_mut(),
            typo_threshold: 2.5,
        };
        unsafe {
            let res = (self.analyze_w)(self.handle, u16s.as_ptr(), 1, opt, std::ptr::null_mut());
            if res.is_null() {
                let e = (self.error)();
                let msg = if e.is_null() {
                    String::new()
                } else {
                    CStr::from_ptr(e).to_string_lossy().into_owned()
                };
                return Err(format!("kiwi_analyze_w 실패: {msg}"));
            }
            let n = (self.res_word_num)(res, 0);
            // 음수는 오류다. 예전에는 빈 토큰 목록으로 성공 처리해 빈 단위 열이 되었다.
            if n < 0 {
                (self.res_close)(res);
                return Err(format!("kiwi_res_word_num 이 음수를 돌려줌: {n}"));
            }
            // 상한을 넘는 수를 그대로 `Vec::with_capacity` 에 넣지 않는다(#815).
            if n > MAX_TOKENS {
                (self.res_close)(res);
                return Err(format!("kiwi 토큰 수가 상한({MAX_TOKENS})을 넘습니다: {n}"));
            }
            let mut out = Vec::with_capacity(n as usize);
            for i in 0..n {
                let f = (self.res_form)(res, 0, i);
                let t = (self.res_tag)(res, 0, i);
                let p = (self.res_position)(res, 0, i);
                let l = (self.res_length)(res, 0, i);
                if f.is_null() || t.is_null() || p < 0 || l < 0 {
                    (self.res_close)(res);
                    return Err("kiwi_res_* 실패".into());
                }
                let (p, l) = (p as usize, l as usize);
                let max = cp_floor.len() - 1;
                // 범위 밖 위치는 오류다. 예전에는 끝으로 clamp 해 길이 0 토큰을 만들었다.
                if p > max || l > max - p {
                    (self.res_close)(res);
                    return Err(format!("kiwi_res_* 위치가 본문 범위 밖: start={p}, len={l}, 본문 UTF-16 길이={max}"));
                }
                // 손실 변환(`to_string_lossy`)은 읽지 못한 표기를 U+FFFD 로 바꿔, 본문과 다른 표기가
                // 조용히 단위가 되게 한다. 읽지 못하면 오류로 알린다(#815).
                let form = match CStr::from_ptr(f).to_str() {
                    Ok(x) => x.to_string(),
                    Err(_) => {
                        (self.res_close)(res);
                        return Err(format!(
                            "kiwi 토큰 표기를 UTF-8 로 읽지 못했습니다(위치 {p})"
                        ));
                    }
                };
                let tag = match CStr::from_ptr(t).to_str() {
                    Ok(x) => py_tag(x.to_string(), &form),
                    Err(_) => {
                        (self.res_close)(res);
                        return Err(format!(
                            "kiwi 토큰 태그를 UTF-8 로 읽지 못했습니다(위치 {p})"
                        ));
                    }
                };
                // 빈 표기는 뒤에서 조용히 버려져 본문 글자 하나가 단위 열에서 사라진다(#815).
                if form.is_empty() {
                    (self.res_close)(res);
                    return Err(format!("kiwi 토큰의 표기가 비었습니다(위치 {p})"));
                }
                let b = cp_floor[p];
                let e = cp_ceil[p + l];
                out.push(Token {
                    form,
                    tag,
                    start: b,
                    len: e - b,
                });
            }
            (self.res_close)(res);
            Ok(out)
        }
    }
}

/// kiwipiepy `getTagStr`: 규칙 활용 표시 "-R" 을 C API(`tagRToString`)와 조금 다르게 붙인다.
/// C 는 끝 글자가 한글 음절이고 받침이 ㄷ·ㅂ·ㅅ 일 때만, kiwipiepy 는 `(끝 UTF-16 단위 - 0xAC00) % 28`(C int 나머지)이
/// 7·17·19 이거나 표기가 "이르" 일 때 붙인다(예: "이른" 의 이르/VA 는 kiwipiepy 에서 VA-R).
fn py_tag(tag: String, form: &str) -> String {
    if !matches!(tag.as_str(), "VV" | "VA" | "VX" | "XSA") {
        return tag;
    }
    let last = form.encode_utf16().last().map(|u| u as i32).unwrap_or(0);
    let r = (last - 0xAC00) % 28;
    if r == 7 || r == 17 || r == 19 || form == "이르" {
        format!("{tag}-R")
    } else {
        tag
    }
}

impl Drop for Kiwi {
    fn drop(&mut self) {
        unsafe {
            (self.close)(self.handle);
        }
    }
}

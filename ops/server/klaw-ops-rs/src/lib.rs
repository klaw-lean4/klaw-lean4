//! klaw-ops 공용 유틸리티 (무의존성 순수 std Rust).
//! env 설정 읽기, 최소 JSON 파서/직렬화, 시그널/flock 래퍼, Discord 알림(curl) 지원.

pub mod actions;

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

pub const GREEN: u32 = 0x2EA043;
pub const BLUE: u32 = 0x2F81F7;
pub const YELLOW: u32 = 0xD29922;
pub const RED: u32 = 0xDA3633;
pub const PURPLE: u32 = 0x8957E5;
pub const GREY: u32 = 0x6E7781;

pub fn home_dir() -> PathBuf {
    env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/root"))
}

pub fn now_unix() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

pub fn now_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// YYYY-MM-DD HH:MM:SS (UTC+9 KST)
pub fn kst_date_hms(unix_secs: i64) -> (i32, u32, u32, u32, u32, u32) {
    let s = unix_secs + 9 * 3600;
    let days = s.div_euclid(86400);
    let rem = s.rem_euclid(86400) as u32;
    let (h, m, sec) = (rem / 3600, (rem % 3600) / 60, rem % 60);
    let (y, mo, d) = civil_from_days(days);
    (y, mo, d, h, m, sec)
}

pub fn utc_iso8601(unix_secs: i64) -> String {
    let days = unix_secs.div_euclid(86400);
    let rem = unix_secs.rem_euclid(86400) as u32;
    let (h, m, sec) = (rem / 3600, (rem % 3600) / 60, rem % 60);
    let (y, mo, d) = civil_from_days(days);
    format!("{y:04}-{mo:02}-{d:02}T{h:02}:{m:02}:{sec:02}Z")
}

pub fn kst_iso8601(unix_secs: i64) -> String {
    let (y, mo, d, h, m, sec) = kst_date_hms(unix_secs);
    format!("{y:04}-{mo:02}-{d:02}T{h:02}:{m:02}:{sec:02}+09:00")
}

fn civil_from_days(z: i64) -> (i32, u32, u32) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y as i32, m as u32, d as u32)
}

/// KEY=VAL 형식 설정 파일 파싱.
pub fn read_env_file(path: &Path) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let Ok(text) = fs::read_to_string(path) else {
        return out;
    };
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            let k = k.trim().to_string();
            let v = v.trim().trim_matches(|c| c == '\'' || c == '"').to_string();
            out.insert(k, v);
        }
    }
    out
}

pub fn run_cmd(prog: &str, args: &[&str]) -> std::io::Result<Output> {
    Command::new(prog).args(args).output()
}

pub fn run_cmd_stdout(prog: &str, args: &[&str]) -> String {
    Command::new(prog)
        .args(args)
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default()
}

pub fn write_atomic(path: &Path, content: &str) -> std::io::Result<()> {
    if let Some(p) = path.parent() {
        fs::create_dir_all(p)?;
    }
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, content)?;
    fs::rename(&tmp, path)
}

/// SIGTERM / SIGINT 수신 플래그 (Linux).
static STOP_FLAG: AtomicBool = AtomicBool::new(false);

extern "C" fn handle_stop(_sig: i32) {
    STOP_FLAG.store(true, Ordering::SeqCst);
}

#[cfg(unix)]
extern "C" {
    fn signal(sig: i32, handler: usize) -> usize;
    fn flock(fd: i32, operation: i32) -> i32;
    fn sysconf(name: i32) -> i64;
}

pub fn install_stop_handlers() {
    STOP_FLAG.store(false, Ordering::SeqCst);
    #[cfg(unix)]
    unsafe {
        const SIGINT: i32 = 2;
        const SIGTERM: i32 = 15;
        signal(SIGINT, handle_stop as *const () as usize);
        signal(SIGTERM, handle_stop as *const () as usize);
    }
}

pub fn stop_requested() -> bool {
    STOP_FLAG.load(Ordering::SeqCst)
}

#[cfg(unix)]
pub fn try_flock_exclusive(file: &fs::File) -> bool {
    use std::os::unix::io::AsRawFd;
    const LOCK_EX: i32 = 2;
    const LOCK_NB: i32 = 4;
    unsafe { flock(file.as_raw_fd(), LOCK_EX | LOCK_NB) == 0 }
}

#[cfg(unix)]
pub fn page_size() -> u64 {
    // _SC_PAGESIZE = 30 on Linux
    let v = unsafe { sysconf(30) };
    if v > 0 { v as u64 } else { 4096 }
}

/// JSON 문자열 이스케이프.
pub fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// 최소 JSON 값 트리 (무의존성 파서/직렬화).
#[derive(Debug, Clone, PartialEq)]
pub enum JVal {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    Arr(Vec<JVal>),
    Obj(BTreeMap<String, JVal>),
}

impl JVal {
    pub fn as_str(&self) -> Option<&str> {
        match self {
            JVal::Str(s) => Some(s),
            _ => None,
        }
    }
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            JVal::Num(n) => Some(*n),
            _ => None,
        }
    }
    pub fn as_i64(&self) -> Option<i64> {
        self.as_f64().map(|n| n as i64)
    }
    pub fn as_u64(&self) -> Option<u64> {
        self.as_f64().map(|n| if n < 0.0 { 0 } else { n as u64 })
    }
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            JVal::Bool(b) => Some(*b),
            _ => None,
        }
    }
    pub fn as_arr(&self) -> Option<&[JVal]> {
        match self {
            JVal::Arr(a) => Some(a),
            _ => None,
        }
    }
    pub fn as_obj(&self) -> Option<&BTreeMap<String, JVal>> {
        match self {
            JVal::Obj(m) => Some(m),
            _ => None,
        }
    }
    pub fn as_obj_mut(&mut self) -> Option<&mut BTreeMap<String, JVal>> {
        match self {
            JVal::Obj(m) => Some(m),
            _ => None,
        }
    }
    pub fn get(&self, key: &str) -> Option<&JVal> {
        self.as_obj().and_then(|m| m.get(key))
    }

    pub fn to_json(&self) -> String {
        match self {
            JVal::Null => "null".to_string(),
            JVal::Bool(b) => if *b { "true" } else { "false" }.to_string(),
            JVal::Num(n) => {
                if n.is_finite() {
                    if n.fract() == 0.0 && n.abs() < 1e15 {
                        format!("{}", *n as i64)
                    } else {
                        format!("{n}")
                    }
                } else {
                    "null".to_string()
                }
            }
            JVal::Str(s) => json_escape(s),
            JVal::Arr(a) => {
                let parts: Vec<String> = a.iter().map(JVal::to_json).collect();
                format!("[{}]", parts.join(","))
            }
            JVal::Obj(m) => {
                let parts: Vec<String> = m
                    .iter()
                    .map(|(k, v)| format!("{}:{}", json_escape(k), v.to_json()))
                    .collect();
                format!("{{{}}}", parts.join(","))
            }
        }
    }
}

pub fn parse_json(input: &str) -> Option<JVal> {
    let mut p = JsonParser {
        bytes: input.as_bytes(),
        pos: 0,
    };
    let val = p.parse_val()?;
    p.skip_ws();
    if p.pos == p.bytes.len() {
        Some(val)
    } else {
        None
    }
}

struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }
    fn peek(&mut self) -> Option<u8> {
        self.skip_ws();
        self.bytes.get(self.pos).copied()
    }
    fn parse_val(&mut self) -> Option<JVal> {
        match self.peek()? {
            b'n' => self.lit(b"null").map(|_| JVal::Null),
            b't' => self.lit(b"true").map(|_| JVal::Bool(true)),
            b'f' => self.lit(b"false").map(|_| JVal::Bool(false)),
            b'"' => self.parse_str().map(JVal::Str),
            b'[' => self.parse_arr(),
            b'{' => self.parse_obj(),
            b'-' | b'0'..=b'9' => self.parse_num(),
            _ => None,
        }
    }
    fn lit(&mut self, expected: &[u8]) -> Option<()> {
        if self.bytes.get(self.pos..self.pos + expected.len()) == Some(expected) {
            self.pos += expected.len();
            Some(())
        } else {
            None
        }
    }
    fn parse_str(&mut self) -> Option<String> {
        if self.bytes.get(self.pos) != Some(&b'"') {
            return None;
        }
        self.pos += 1;
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            self.pos += 1;
            if b == b'"' {
                return Some(out);
            }
            if b == b'\\' {
                let esc = *self.bytes.get(self.pos)?;
                self.pos += 1;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'b' => out.push('\u{0008}'),
                    b'f' => out.push('\u{000C}'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => {
                        let hex = std::str::from_utf8(self.bytes.get(self.pos..self.pos + 4)?).ok()?;
                        self.pos += 4;
                        let code = u32::from_str_radix(hex, 16).ok()?;
                        if (0xD800..=0xDBFF).contains(&code) {
                            // UTF-16 상위 서러게이트: 뒤따르는 \uDC00..\uDFFF 하위 서러게이트와 결합 (#540)
                            if self.bytes.get(self.pos..self.pos + 2) == Some(b"\\u") {
                                if let Some(low_bytes) = self.bytes.get(self.pos + 2..self.pos + 6) {
                                    if let Ok(low_hex) = std::str::from_utf8(low_bytes) {
                                        if let Ok(low) = u32::from_str_radix(low_hex, 16) {
                                            if (0xDC00..=0xDFFF).contains(&low) {
                                                self.pos += 6;
                                                let cp = 0x10000 + ((code - 0xD800) << 10) + (low - 0xDC00);
                                                if let Some(ch) = char::from_u32(cp) {
                                                    out.push(ch);
                                                    continue;
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                            out.push(char::REPLACEMENT_CHARACTER);
                        } else if (0xDC00..=0xDFFF).contains(&code) {
                            out.push(char::REPLACEMENT_CHARACTER);
                        } else if let Some(ch) = char::from_u32(code) {
                            out.push(ch);
                        } else {
                            out.push(char::REPLACEMENT_CHARACTER);
                        }
                    }
                    _ => return None,
                }
            } else {
                let start = self.pos - 1;
                let width = if b < 0x80 {
                    1
                } else if b & 0xE0 == 0xC0 {
                    2
                } else if b & 0xF0 == 0xE0 {
                    3
                } else if b & 0xF8 == 0xF0 {
                    4
                } else {
                    return None;
                };
                let slice = self.bytes.get(start..start + width)?;
                out.push_str(std::str::from_utf8(slice).ok()?);
                self.pos = start + width;
            }
        }
        None
    }
    fn parse_num(&mut self) -> Option<JVal> {
        let start = self.pos;
        if self.bytes.get(self.pos) == Some(&b'-') {
            self.pos += 1;
        }
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
            self.pos += 1;
        }
        if self.bytes.get(self.pos) == Some(&b'.') {
            self.pos += 1;
            while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
                self.pos += 1;
            }
        }
        if matches!(self.bytes.get(self.pos), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.bytes.get(self.pos), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
                self.pos += 1;
            }
        }
        let s = std::str::from_utf8(&self.bytes[start..self.pos]).ok()?;
        s.parse::<f64>().ok().map(JVal::Num)
    }
    fn parse_arr(&mut self) -> Option<JVal> {
        self.pos += 1;
        let mut arr = Vec::new();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Some(JVal::Arr(arr));
        }
        loop {
            arr.push(self.parse_val()?);
            match self.peek()? {
                b',' => self.pos += 1,
                b']' => {
                    self.pos += 1;
                    return Some(JVal::Arr(arr));
                }
                _ => return None,
            }
        }
    }
    fn parse_obj(&mut self) -> Option<JVal> {
        self.pos += 1;
        let mut map = BTreeMap::new();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Some(JVal::Obj(map));
        }
        loop {
            if self.peek()? != b'"' {
                return None;
            }
            let k = self.parse_str()?;
            if self.peek()? != b':' {
                return None;
            }
            self.pos += 1;
            let v = self.parse_val()?;
            map.insert(k, v);
            match self.peek()? {
                b',' => self.pos += 1,
                b'}' => {
                    self.pos += 1;
                    return Some(JVal::Obj(map));
                }
                _ => return None,
            }
        }
    }
}

/// Discord REST 호출 (봇 토큰 + 길드 ID: 환경변수 또는 ~/.config/klaw/discord.env).
pub struct DiscordClient {
    pub token: String,
    pub guild: String,
}

impl DiscordClient {
    pub fn from_cfg(cfg: &BTreeMap<String, String>) -> Option<Self> {
        let mut token = env::var("DISCORD_BOT_TOKEN")
            .ok()
            .or_else(|| cfg.get("DISCORD_BOT_TOKEN").cloned())
            .unwrap_or_default();
        let mut guild = env::var("DISCORD_GUILD_ID")
            .ok()
            .or_else(|| cfg.get("DISCORD_GUILD_ID").cloned())
            .unwrap_or_default();
        if token.is_empty() || guild.is_empty() {
            for p in [
                home_dir().join(".config/klaw/discord.env"),
                home_dir().join(".config/klaw/discord-bot.env"),
                home_dir().join(".config/klaw/dcard.env"),
            ] {
                let m = read_env_file(&p);
                if token.is_empty() {
                    if let Some(t) = m.get("DISCORD_BOT_TOKEN").or_else(|| m.get("BOT_TOKEN")) {
                        token = t.clone();
                    }
                }
                if guild.is_empty() {
                    if let Some(g) = m.get("DISCORD_GUILD_ID").or_else(|| m.get("GUILD")) {
                        guild = g.clone();
                    }
                }
            }
        }
        if token.is_empty() {
            return None;
        }
        Some(Self { token, guild })
    }

    pub fn call(&self, method: &str, path: &str, body: Option<&str>) -> Result<JVal, String> {
        let url = format!("https://discord.com/api/v10{path}");
        let mut cmd = Command::new("curl");
        cmd.args([
            "-sS",
            "-w",
            "\n%{http_code}",
            "-X",
            method,
            "-H",
            &format!("Authorization: Bot {}", self.token),
            "-H",
            "Content-Type: application/json",
            "-H",
            "User-Agent: klaw-ops/1.0",
        ]);
        if let Some(b) = body {
            cmd.args(["-d", b]);
        }
        cmd.arg(&url);
        let out = cmd.output().map_err(|e| format!("curl 실행 실패: {e}"))?;
        let text = String::from_utf8_lossy(&out.stdout);
        let (resp, code_str) = text.rsplit_once('\n').unwrap_or((&text, "0"));
        let code: u16 = code_str.trim().parse().unwrap_or(0);
        if code >= 400 || code == 0 {
            let snip: String = resp.chars().take(200).collect();
            return Err(format!("HTTP {code}: {snip}"));
        }
        if resp.trim().is_empty() {
            return Ok(JVal::Null);
        }
        parse_json(resp).ok_or_else(|| {
            let snip: String = resp.chars().take(120).collect();
            format!("JSON 파싱 실패: {snip}")
        })
    }

    pub fn find_channel_id(&self, chan_name: &str) -> Result<String, String> {
        if chan_name.chars().all(|c| c.is_ascii_digit()) && !chan_name.is_empty() {
            return Ok(chan_name.to_string());
        }
        let chans = self.call("GET", &format!("/guilds/{}/channels", self.guild), None)?;
        if let Some(arr) = chans.as_arr() {
            for c in arr {
                if c.get("type").and_then(JVal::as_i64) == Some(0)
                    && c.get("name").and_then(JVal::as_str) == Some(chan_name)
                {
                    if let Some(id) = c.get("id").and_then(JVal::as_str) {
                        return Ok(id.to_string());
                    }
                }
            }
        }
        Err(format!("채널 '{chan_name}' 을 찾을 수 없음"))
    }

    pub fn send_embed(&self, chan_name: &str, title: &str, color: u32, desc: &str) -> Result<(), String> {
        let cid = self.find_channel_id(chan_name)?;
        let payload = format!(
            "{{\"embeds\":[{{\"title\":{},\"color\":{},\"description\":{}}}],\"allowed_mentions\":{{\"parse\":[]}}}}",
            json_escape(title),
            color,
            json_escape(&desc.chars().take(3500).collect::<String>())
        );
        self.call("POST", &format!("/channels/{cid}/messages"), Some(&payload))?;
        Ok(())
    }
}

pub fn notify_discord(cfg: &BTreeMap<String, String>, title: &str, color: u32, lines: &[String]) -> bool {
    let Some(client) = DiscordClient::from_cfg(cfg) else {
        return false;
    };
    let chan = cfg.get("CHANNEL").map(String::as_str).unwrap_or("builds");
    let desc = lines.join("\n");
    match client.send_embed(chan, title, color, &desc) {
        Ok(()) => true,
        Err(e) => {
            eprintln!("klaw-ops: Discord 보고 실패: {e}");
            false
        }
    }
}

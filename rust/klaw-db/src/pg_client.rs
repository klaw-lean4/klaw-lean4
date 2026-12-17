//! PostgreSQL 연결 추상화 (`db/pg_client.py` Rust 포팅, #147, #366).

use anyhow::{bail, Context, Result};
use serde_json::Value;
use std::io::Write;
use std::process::{Command, Stdio};

pub fn sql_quote_str(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

pub fn sql_quote_bytes(bytes: &[u8]) -> String {
    format!("'\\x{}'::bytea", hex::encode(bytes))
}

pub fn sql_array_text(items: &[String]) -> String {
    let inner: Vec<String> = items.iter().map(|x| sql_quote_str(x)).collect();
    format!("ARRAY[{}]::text[]", inner.join(", "))
}

fn split_shell_words(cmd: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    for c in cmd.chars() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => cur.push(c),
            None if c == '\'' || c == '"' => quote = Some(c),
            None if c.is_whitespace() => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            None => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

pub struct PgClient {
    argv: Vec<String>,
    display_cmd: String,
}

impl PgClient {
    pub fn new(dsn: &str, psql_cmd: &str) -> Self {
        if !psql_cmd.is_empty() {
            let argv = split_shell_words(psql_cmd);
            Self {
                argv,
                display_cmd: psql_cmd.to_string(),
            }
        } else if !dsn.is_empty() {
            // DSN은 셸 단어 분할을 거치지 않고 직접 인자로 전달해 작은따옴표/공백 손상을 막는다 (#536).
            Self {
                argv: vec!["psql".to_string(), dsn.to_string()],
                display_cmd: "psql <dsn>".to_string(),
            }
        } else {
            Self {
                argv: vec!["psql".to_string()],
                display_cmd: "psql".to_string(),
            }
        }
    }

    fn run_psql(&self, sql: &str, tuples_only: bool) -> Result<String> {
        if self.argv.is_empty() {
            bail!("psql 명령이 비어 있습니다");
        }
        let mut cmd = Command::new(&self.argv[0]);
        cmd.args(&self.argv[1..])
            .args(["-v", "ON_ERROR_STOP=1", "-X", "-q"]);
        if tuples_only {
            cmd.args(["-t", "-A"]);
        }
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .with_context(|| format!("psql 실행 실패: {}", self.display_cmd))?;
        if let Some(mut stdin) = child.stdin.take() {
            stdin.write_all(sql.as_bytes())?;
        }
        let out = child.wait_with_output()?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            bail!(
                "psql 실행 실패 (rc={:?}): {}",
                out.status.code(),
                err.trim()
            );
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    pub fn execute_script(&self, sql: &str) -> Result<()> {
        let _ = self.run_psql(sql, false)?;
        Ok(())
    }

    /// 단일 문장을 실행하고 그 출력(예: `INSERT … RETURNING id` 의 값)을 돌려준다.
    /// 서브쿼리로 감싸면 `INSERT` 나 데이터 수정 `WITH` 를 쓸 수 없으므로 문장을 그대로 실행한다.
    pub fn execute_returning(&self, sql: &str) -> Result<String> {
        Ok(self.run_psql(sql, true)?.trim().to_string())
    }

    pub fn query_json(&self, sql: &str) -> Result<Vec<Value>> {
        let trimmed = sql.trim_end().trim_end_matches(';');
        let wrapped = format!(
            "SELECT COALESCE(json_agg(t), '[]'::json)::text FROM ({trimmed}) t;"
        );
        let out = self.run_psql(&wrapped, true)?;
        let s = out.trim();
        if s.is_empty() {
            return Ok(Vec::new());
        }
        let v: Value = serde_json::from_str(s)?;
        Ok(v.as_array().cloned().unwrap_or_default())
    }

    pub fn query_scalar(&self, sql: &str) -> Result<Option<Value>> {
        let rows = self.query_json(sql)?;
        let Some(first) = rows.into_iter().next() else {
            return Ok(None);
        };
        let Some(obj) = first.as_object() else {
            return Ok(Some(first));
        };
        Ok(obj.values().next().cloned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sql_quoting_works() {
        assert_eq!(sql_quote_str("a'b"), "'a''b'");
        assert_eq!(sql_quote_bytes(&[0xde, 0xad]), "'\\xdead'::bytea");
        assert_eq!(
            sql_array_text(&["law".into(), "ordin".into()]),
            "ARRAY['law', 'ordin']::text[]"
        );
    }
}

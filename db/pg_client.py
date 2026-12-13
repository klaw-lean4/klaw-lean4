#!/usr/bin/env python3
"""PostgreSQL 연결 추상화.

psycopg(v3) 또는 psycopg2 가 있으면 직접 연결하고,
없거나 --psql-cmd 가 주어지면 psql CLI(예: `psql ...` 또는 `docker exec -i <ctr> psql ...`)로 실행한다.
"""
from __future__ import annotations

import json
import shlex
import subprocess
from typing import Any, Sequence


def sql_quote(val: Any) -> str:
    """SQL 리터럴 이스케이프(psql CLI 백엔드 및 SQL 스크립트 생성용)."""
    if val is None:
        return "NULL"
    if isinstance(val, bool):
        return "TRUE" if val else "FALSE"
    if isinstance(val, (int, float)):
        return str(val)
    if isinstance(val, (bytes, bytearray)):
        return "'\\x" + val.hex() + "'::bytea"
    s = str(val).replace("'", "''")
    return f"'{s}'"


def sql_array_text(items: Sequence[str]) -> str:
    inner = ", ".join(sql_quote(x) for x in items)
    return f"ARRAY[{inner}]::text[]"


class PgClient:
    """psycopg / psycopg2 / psql CLI 중 사용 가능한 백엔드로 SQL을 실행한다."""

    def __init__(self, dsn: str = "", psql_cmd: str = ""):
        self.dsn = dsn
        self.psql_cmd = psql_cmd
        self._conn = None
        self._driver = ""

        if not psql_cmd:
            try:
                import psycopg  # type: ignore

                self._conn = psycopg.connect(dsn)
                self._driver = "psycopg"
                return
            except ImportError:
                pass
            try:
                import psycopg2  # type: ignore

                self._conn = psycopg2.connect(dsn)
                self._driver = "psycopg2"
                return
            except ImportError:
                pass
            # 드라이버가 없으면 기본 psql CLI로 폴백
            self.psql_cmd = f"psql {shlex.quote(dsn)}" if dsn else "psql"
        self._driver = "psql"

    @property
    def driver(self) -> str:
        return self._driver

    def close(self) -> None:
        if self._conn is not None:
            self._conn.close()
            self._conn = None

    def __enter__(self) -> "PgClient":
        return self

    def __exit__(self, exc_type, exc, tb) -> None:
        self.close()

    def _run_psql(self, sql: str, tuples_only: bool = False) -> str:
        cmd = shlex.split(self.psql_cmd) + ["-v", "ON_ERROR_STOP=1", "-X", "-q"]
        if tuples_only:
            cmd += ["-t", "-A"]
        proc = subprocess.run(
            cmd,
            input=sql,
            text=True,
            capture_output=True,
            check=False,
        )
        if proc.returncode != 0:
            raise RuntimeError(f"psql 실행 실패 (rc={proc.returncode}): {proc.stderr.strip()}")
        return proc.stdout

    def execute_script(self, sql: str) -> None:
        if self._conn is not None:
            with self._conn.cursor() as cur:
                cur.execute(sql)
            self._conn.commit()
            return
        self._run_psql(sql, tuples_only=False)

    def query_json(self, sql: str) -> list[dict[str, Any]]:
        """SELECT 결과를 JSON 객체 목록으로 반환한다."""
        wrapped = (
            "SELECT COALESCE(json_agg(t), '[]'::json)::text "
            f"FROM ({sql.rstrip().rstrip(';')}) t;"
        )
        if self._conn is not None:
            with self._conn.cursor() as cur:
                cur.execute(wrapped)
                row = cur.fetchone()
            self._conn.commit()
            return json.loads(row[0]) if row and row[0] else []
        out = self._run_psql(wrapped, tuples_only=True).strip()
        if not out:
            return []
        return json.loads(out)

    def query_scalar(self, sql: str) -> Any:
        rows = self.query_json(sql)
        if not rows:
            return None
        first = rows[0]
        return next(iter(first.values()))

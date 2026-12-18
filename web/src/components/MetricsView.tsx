import { useEffect, useState } from "react";
import { Activity, Database, Gauge, RefreshCw, Server, Zap } from "lucide-react";
import { getMetricsSummary } from "../api/client";
import type { MetricsSummary } from "../types";
import { HelpHint } from "./HelpHint";

const ENDPOINT_LABELS: Record<string, string> = {
  "/v1/health": "서버 상태 확인",
  "/v1/openapi.yaml": "OpenAPI 명세",
  "/v1/findings": "검증 발견 목록",
  "/v1/laws/{law_id}": "법령 상세 조회",
  "/v1/laws/{law_id}/articles": "조문 원문 조회",
  "/v1/laws/{law_id}/impact": "영향 법령 클로저",
  "/v1/laws/{law_id}/shortest-path": "인용 최단 경로",
  "/metrics": "Prometheus 지표",
  "/v1/metrics/summary": "성능 메트릭 요약",
  "/v1/workers/stream": "워커 실시간 SSE",
  other: "기타 요청",
};

function formatUptime(secs: number): string {
  const s = Math.max(0, Math.floor(secs));
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  const rem = s % 60;
  if (h > 0) return `${h}시간 ${m}분`;
  if (m > 0) return `${m}분 ${rem}초`;
  return `${rem}초`;
}

export function MetricsView() {
  const [data, setData] = useState<MetricsSummary | null>(null);
  const [refreshing, setRefreshing] = useState(false);

  async function refresh() {
    setRefreshing(true);
    try {
      const res = await getMetricsSummary();
      setData(res);
    } finally {
      setRefreshing(false);
    }
  }

  useEffect(() => {
    void refresh();
  }, []);

  if (!data) {
    return (
      <div className="rounded-2xl border border-border bg-card p-8 text-sm text-muted-foreground">
        성능 메트릭 요약을 불러오는 중...
      </div>
    );
  }

  const hitPct = Math.min(100, Math.max(0, data.etag_hit_rate_pct));
  const ringRadius = 46;
  const ringCircumference = 2 * Math.PI * ringRadius;
  const ringDashOffset = ringCircumference * (1 - hitPct / 100);

  const poolTotal = Math.max(1, data.psql_pool.queries);
  const poolReusePct = Math.min(
    100,
    Math.round((data.psql_pool.reuses / poolTotal) * 1000) / 10
  );

  const sortedEndpoints = [...data.endpoints].sort(
    (a, b) => b.avg_latency_us - a.avg_latency_us
  );
  const maxLatencyUs = Math.max(
    100,
    ...sortedEndpoints.map((ep) => ep.avg_latency_us)
  );

  return (
    <div className="space-y-5">
      {/* Recessed OLED Telemetry Stage */}
      <section className="nr-obsidian-stage rounded-[24px] p-5 sm:p-6 space-y-6">
        <div className="flex flex-wrap items-center justify-between gap-3">
          <div className="min-w-0">
            <div className="flex items-center gap-2">
              <Gauge className="w-4 h-4 text-primary shrink-0" />
              <h2 className="font-display text-base sm:text-lg font-normal tracking-tight text-oled-foreground">
                실시간 서빙 · 캐시 · 코프로세스 풀 텔레메트리
              </h2>
              <HelpHint
                inverted
                text="klaw-serve의 ETag 304 조건부 캐시 적중률, Plane 2 PG17 코프로세스 풀 재사용률, 엔드포인트별 평균 지연(µs)을 실시간 집계합니다."
              />
            </div>
            <p className="mt-1 text-xs text-oled-muted tabular-nums">
              가동 시간 {formatUptime(data.uptime_sec)} · 총 요청{" "}
              {data.requests_total.toLocaleString()}건 · 오류{" "}
              {data.errors_total.toLocaleString()}건
            </p>
          </div>
          <button
            type="button"
            onClick={() => void refresh()}
            disabled={refreshing}
            aria-label="성능 메트릭 새로고침"
            className="inline-flex items-center gap-1.5 rounded-full border border-white/15 bg-white/8 px-3.5 py-1.5 text-xs font-medium text-oled-foreground hover:bg-white/14 disabled:opacity-60"
          >
            <RefreshCw className={`w-3.5 h-3.5 ${refreshing ? "animate-spin" : ""}`} />
            새로고침
          </button>
        </div>

        <div className="grid grid-cols-1 md:grid-cols-3 gap-4">
          {/* 1. ETag 304 Cache Hit-Rate SVG Ring Gauge */}
          <div className="rounded-2xl border border-oled-border bg-oled-elevated p-4 flex items-center gap-4">
            <div className="relative w-28 h-28 shrink-0">
              <svg viewBox="0 0 120 120" className="w-full h-full -rotate-90" aria-hidden="true">
                <circle
                  cx="60"
                  cy="60"
                  r={ringRadius}
                  fill="none"
                  stroke="rgba(255,255,255,0.10)"
                  strokeWidth="10"
                />
                <circle
                  cx="60"
                  cy="60"
                  r={ringRadius}
                  fill="none"
                  stroke="var(--primary)"
                  strokeWidth="10"
                  strokeLinecap="round"
                  strokeDasharray={ringCircumference}
                  strokeDashoffset={ringDashOffset}
                  style={{ transition: "stroke-dashoffset 500ms cubic-bezier(0.22, 1, 0.36, 1)" }}
                />
              </svg>
              <div className="absolute inset-0 flex flex-col items-center justify-center">
                <span className="font-mono text-lg font-semibold text-oled-foreground tabular-nums">
                  {hitPct.toFixed(1)}%
                </span>
                <span className="text-[10px] text-oled-muted">304 적중</span>
              </div>
            </div>
            <div className="min-w-0 space-y-1.5">
              <div className="flex items-center gap-1.5 text-xs font-semibold text-oled-foreground">
                <Zap className="w-3.5 h-3.5 text-primary shrink-0" />
                <span className="truncate">ETag 304 캐시 효율</span>
              </div>
              <div className="text-xs text-oled-muted tabular-nums">
                304 절감: <span className="text-oled-foreground font-mono">{data.cache_304_hits.toLocaleString()}건</span>
              </div>
              <div className="text-xs text-oled-muted tabular-nums">
                전체 응답: <span className="text-oled-foreground font-mono">{data.requests_total.toLocaleString()}건</span>
              </div>
              <div className="text-[11px] text-emerald-400">
                동일 세대 매니페스트 본문 전송 생략
              </div>
            </div>
          </div>

          {/* 2. Plane 2 PG17 Pool Reuse Meter */}
          <div className="rounded-2xl border border-oled-border bg-oled-elevated p-4 flex flex-col justify-between space-y-3">
            <div className="flex items-center justify-between gap-2">
              <div className="flex items-center gap-1.5 text-xs font-semibold text-oled-foreground min-w-0">
                <Database className="w-3.5 h-3.5 text-emerald-400 shrink-0" />
                <span className="truncate">Plane 2 PG17 풀 재사용률</span>
              </div>
              <span className="font-mono text-sm font-semibold text-emerald-400 tabular-nums shrink-0">
                {data.psql_pool.queries > 0 ? `${poolReusePct.toFixed(1)}%` : "대기중"}
              </span>
            </div>

            <div className="space-y-1.5">
              <div className="h-2.5 w-full rounded-full bg-white/10 overflow-hidden flex">
                <div
                  className="h-full bg-emerald-400 transition-all duration-500"
                  style={{ width: `${data.psql_pool.queries > 0 ? poolReusePct : 0}%` }}
                />
                <div
                  className="h-full bg-primary transition-all duration-500"
                  style={{
                    width: `${
                      data.psql_pool.queries > 0
                        ? Math.min(100 - poolReusePct, (data.psql_pool.spawns / poolTotal) * 100)
                        : 0
                    }%`,
                  }}
                />
              </div>
              <div className="flex justify-between text-[11px] text-oled-muted font-mono tabular-nums">
                <span>재사용 {data.psql_pool.reuses}</span>
                <span>신규 스폰 {data.psql_pool.spawns}</span>
                <span>재기동 {data.psql_pool.respawns}</span>
              </div>
            </div>

            <div className="flex items-center justify-between pt-2 border-t border-white/10 text-xs">
              <span className="text-oled-muted">누적 시점 질의(psql)</span>
              <span className="font-mono font-semibold text-oled-foreground tabular-nums">
                {data.psql_pool.queries.toLocaleString()}건
              </span>
            </div>
          </div>

          {/* 3. Live Worker & Job Summary */}
          <div className="rounded-2xl border border-oled-border bg-oled-elevated p-4 flex flex-col justify-between space-y-3">
            <div className="flex items-center justify-between gap-2">
              <div className="flex items-center gap-1.5 text-xs font-semibold text-oled-foreground min-w-0">
                <Server className="w-3.5 h-3.5 text-primary shrink-0" />
                <span className="truncate">원격 워커 · 배치 큐 요약</span>
              </div>
              <span className="rounded-full bg-emerald-500/15 px-2 py-0.5 font-mono text-[11px] text-emerald-300 tabular-nums">
                {data.workers.online}/{data.workers.total} 온라인
              </span>
            </div>

            <div className="grid grid-cols-3 gap-2 text-center">
              <div className="rounded-xl bg-white/5 px-2 py-2.5">
                <div className="text-[10px] text-oled-muted">유휴 GPU</div>
                <div className="mt-0.5 font-mono text-base font-semibold text-emerald-400 tabular-nums">
                  {data.workers.gpu_idle}
                </div>
              </div>
              <div className="rounded-xl bg-white/5 px-2 py-2.5">
                <div className="text-[10px] text-oled-muted">대기 작업</div>
                <div className="mt-0.5 font-mono text-base font-semibold text-amber-300 tabular-nums">
                  {data.workers.queued_jobs}
                </div>
              </div>
              <div className="rounded-xl bg-white/5 px-2 py-2.5">
                <div className="text-[10px] text-oled-muted">실행중</div>
                <div className="mt-0.5 font-mono text-base font-semibold text-primary tabular-nums">
                  {data.workers.running_jobs}
                </div>
              </div>
            </div>

            <div className="text-[11px] text-oled-muted">
              SSE 스트림·워커 하트비트·코디네이터 큐와 실시간 동기화됩니다.
            </div>
          </div>
        </div>
      </section>

      {/* Per-endpoint Horizontal SVG Latency Bars */}
      <section className="rounded-2xl border border-border bg-card p-5 space-y-4">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="flex items-center gap-2">
            <Activity className="w-4 h-4 text-primary shrink-0" />
            <h3 className="text-sm font-semibold text-card-foreground">
              엔드포인트별 평균 응답 지연 (가로형 SVG 바)
            </h3>
            <HelpHint text="각 HTTP 경로의 평균 처리 시간(µs)과 누적 요청 수, 304 캐시 적중 및 오류 건수를 비교합니다." />
          </div>
          <span className="font-mono text-[11px] text-muted-foreground">
            단위: µs (마이크로초)
          </span>
        </div>

        <div className="space-y-3">
          {sortedEndpoints.map((ep) => {
            const label = ENDPOINT_LABELS[ep.endpoint] ?? ep.endpoint;
            const ratio = Math.max(0.02, ep.avg_latency_us / maxLatencyUs);
            const barColor =
              ep.avg_latency_us >= 700
                ? "var(--signal-warn)"
                : "var(--primary)";
            return (
              <div
                key={ep.endpoint}
                className="rounded-xl border border-border bg-secondary/45 px-3.5 py-2.5 space-y-1.5"
              >
                <div className="flex flex-wrap items-center justify-between gap-2 text-xs">
                  <div className="flex items-center gap-2 min-w-0">
                    <span className="font-semibold text-card-foreground truncate">
                      {label}
                    </span>
                    <span className="font-mono text-[11px] text-muted-foreground truncate">
                      {ep.endpoint}
                    </span>
                  </div>
                  <div className="flex items-center gap-3 font-mono text-[11px] tabular-nums shrink-0">
                    <span className="text-muted-foreground">
                      요청 {ep.requests.toLocaleString()}
                    </span>
                    {ep.not_modified > 0 && (
                      <span className="text-[var(--signal-ok)]">
                        304 {ep.not_modified.toLocaleString()}
                      </span>
                    )}
                    {ep.errors > 0 && (
                      <span className="text-destructive">오류 {ep.errors}</span>
                    )}
                    <span className="font-semibold text-card-foreground">
                      {ep.avg_latency_us.toFixed(1)} µs
                    </span>
                  </div>
                </div>
                <svg
                  viewBox="0 0 600 10"
                  preserveAspectRatio="none"
                  className="w-full h-2.5 rounded-full overflow-hidden"
                  aria-hidden="true"
                >
                  <rect
                    x="0"
                    y="0"
                    width="600"
                    height="10"
                    rx="5"
                    fill="var(--muted)"
                  />
                  <rect
                    x="0"
                    y="0"
                    width={Math.round(600 * ratio)}
                    height="10"
                    rx="5"
                    fill={barColor}
                  />
                </svg>
              </div>
            );
          })}
        </div>
      </section>
    </div>
  );
}

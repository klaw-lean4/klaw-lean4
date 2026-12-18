import {
  SNAPSHOT_ARTICLES,
  SNAPSHOT_FINDINGS,
  SNAPSHOT_LAWS,
  SNAPSHOT_METRICS,
  SNAPSHOT_PIPELINE,
  SNAPSHOT_REVIEWS,
  SNAPSHOT_WORKERS,
} from "../data/snapshot";
import type {
  ArticleItem,
  CaseDetail,
  CaseListResponse,
  FindingDetail,
  ImpactClosureResponse,
  LawVersion,
  MetricsSummary,
  PipelineStatus,
  RemoteJob,
  ReviewDecision,
  VerifyFinding,
  WorkerConfigInput,
  WorkerConfigResponse,
  WorkerHeartbeatInput,
  WorkerNode,
  WorkersOverview,
} from "../types";

let backendOnline: boolean | null = null;

async function fetchJson<T>(url: string, init?: RequestInit): Promise<T | null> {
  if (backendOnline === false && url !== "/v1/health") return null;
  try {
    const res = await fetch(url, {
      headers: { "Content-Type": "application/json" },
      ...init,
    });
    if (!res.ok) return null;
    return (await res.json()) as T;
  } catch {
    return null;
  }
}

export async function checkBackendHealth(): Promise<boolean> {
  const res = await fetchJson<{ ok: boolean }>("/v1/health");
  backendOnline = Boolean(res?.ok);
  return backendOnline;
}

export async function searchLaws(query: string, kind: string): Promise<LawVersion[]> {
  const params = new URLSearchParams();
  if (query.trim()) params.set("q", query.trim());
  if (kind && kind !== "all") params.set("kind", kind);
  const live = await fetchJson<LawVersion[]>(`/v1/laws?${params.toString()}`);
  if (live) return live;

  const q = query.trim().toLowerCase();
  return SNAPSHOT_LAWS.filter((l) => {
    const kindOk = kind === "all" || l.kind === kind;
    const textOk =
      !q ||
      l.name.toLowerCase().includes(q) ||
      l.law_id.toLowerCase().includes(q) ||
      l.level.toLowerCase().includes(q);
    return kindOk && textOk;
  });
}

export async function getLawArticles(lawId: string, asOf?: string): Promise<ArticleItem[]> {
  const qs = asOf ? `?as_of=${encodeURIComponent(asOf)}` : "";
  const live = await fetchJson<ArticleItem[]>(`/v1/laws/${encodeURIComponent(lawId)}/articles${qs}`);
  if (live) return live;
  return SNAPSHOT_ARTICLES[lawId] ?? [];
}

export async function getLawImpact(lawId: string, asOf?: string): Promise<ImpactClosureResponse> {
  const qs = asOf ? `?as_of=${encodeURIComponent(asOf)}` : "";
  const live = await fetchJson<ImpactClosureResponse>(`/v1/laws/${encodeURIComponent(lawId)}/impact${qs}`);
  if (live) return live;
  return {
    target_law_id: lawId,
    as_of: asOf || null,
    plane: asOf ? "plane2_pg" : "plane1_csr",
    impacted_law_ids: lawId === "law:001872" ? ["admrul:2000984", "law:001245"] : ["ordin:388001"],
  };
}

export async function listFindings(lawId?: string, grade?: string): Promise<VerifyFinding[]> {
  const params = new URLSearchParams();
  if (lawId) params.set("law_id", lawId);
  if (grade && grade !== "ALL") params.set("grade", grade);
  const live = await fetchJson<VerifyFinding[]>(`/v1/findings?${params.toString()}`);
  if (live) return live;
  return SNAPSHOT_FINDINGS.filter((f) => {
    const lawOk = !lawId || f.law_id === lawId;
    const gradeOk = !grade || grade === "ALL" || f.grade === grade;
    return lawOk && gradeOk;
  });
}

/** 발견 상세 조회. 실패 시 예외를 던져 모달이 오류 상태를 표시하게 한다 (#918). */
export async function getFindingDetail(id: string | number): Promise<FindingDetail> {
  const res = await fetch(`/v1/findings/${encodeURIComponent(String(id))}`, {
    headers: { "Content-Type": "application/json" },
  });
  if (!res.ok) {
    throw new Error(`상세 조회 실패 (HTTP ${res.status})`);
  }
  return (await res.json()) as FindingDetail;
}

export async function getPipelineStatus(): Promise<PipelineStatus> {
  const live = await fetchJson<PipelineStatus>("/v1/pipeline/status");
  return live ?? SNAPSHOT_PIPELINE;
}

export async function getWorkersOverview(): Promise<WorkersOverview> {
  const live = await fetchJson<WorkersOverview>("/v1/workers");
  return live ?? SNAPSHOT_WORKERS;
}

export async function getMetricsSummary(): Promise<MetricsSummary> {
  const live = await fetchJson<MetricsSummary>("/v1/metrics/summary");
  return live ?? SNAPSHOT_METRICS;
}

export type WorkersStreamStatus = "live" | "reconnecting" | "polling";

export function subscribeWorkersStream(
  onSnapshot: (overview: WorkersOverview) => void,
  onStatusChange?: (status: WorkersStreamStatus) => void
): () => void {
  let closed = false;
  let es: EventSource | null = null;
  let retryTimer: ReturnType<typeof setTimeout> | null = null;
  let pollTimer: ReturnType<typeof setInterval> | null = null;
  let backoffMs = 1000;

  const stopPolling = () => {
    if (pollTimer !== null) {
      clearInterval(pollTimer);
      pollTimer = null;
    }
  };

  const startPolling = () => {
    if (pollTimer !== null || closed) return;
    onStatusChange?.("polling");
    void getWorkersOverview().then((ov) => {
      if (!closed) onSnapshot(ov);
    });
    pollTimer = setInterval(() => {
      if (closed) return;
      void getWorkersOverview().then((ov) => {
        if (!closed) onSnapshot(ov);
      });
    }, 10000);
  };

  const connect = () => {
    if (closed) return;
    if (typeof EventSource === "undefined" || backendOnline === false) {
      startPolling();
      return;
    }
    try {
      es = new EventSource("/v1/workers/stream");
      es.addEventListener("workers_snapshot", (ev: MessageEvent<string>) => {
        if (closed) return;
        try {
          const parsed = JSON.parse(ev.data) as WorkersOverview;
          backoffMs = 1000;
          stopPolling();
          onStatusChange?.("live");
          onSnapshot(parsed);
        } catch {
          // ignore malformed event payload
        }
      });
      es.onopen = () => {
        if (closed) return;
        backoffMs = 1000;
        stopPolling();
        onStatusChange?.("live");
      };
      es.onerror = () => {
        if (closed) return;
        es?.close();
        es = null;
        if (backendOnline === false) {
          startPolling();
          return;
        }
        onStatusChange?.("reconnecting");
        startPolling();
        const delay = backoffMs;
        backoffMs = Math.min(backoffMs * 2, 30000);
        retryTimer = setTimeout(() => {
          retryTimer = null;
          connect();
        }, delay);
      };
    } catch {
      startPolling();
    }
  };

  connect();

  return () => {
    closed = true;
    if (retryTimer !== null) clearTimeout(retryTimer);
    stopPolling();
    es?.close();
    es = null;
  };
}

export async function enqueueWorkerJob(
  shardId: string,
  batchKind: RemoteJob["batch_kind"],
  reqGpu: boolean,
  reqVramMb: number
): Promise<RemoteJob> {
  const live = await fetchJson<RemoteJob>("/v1/workers/jobs", {
    method: "POST",
    body: JSON.stringify({
      shard_id: shardId,
      batch_kind: batchKind,
      req_gpu: reqGpu,
      req_vram_mb: reqVramMb,
    }),
  });
  if (live) return live;
  return {
    job_id: `job-${Date.now().toString(36)}`,
    shard_id: shardId,
    batch_kind: batchKind,
    req_gpu: reqGpu,
    req_vram_mb: reqVramMb,
    state: "queued",
    worker: null,
    attempts: 0,
    audit_sampled: false,
    updated_at: new Date().toISOString().slice(0, 19).replace("T", " "),
  };
}

export async function cancelWorkerJob(jobId: string): Promise<boolean> {
  // 건강 검사가 끝나기 전(null)이면 먼저 확정한다. 확정 없이 취소하면 서버의
  // 409 거부가 오프라인과 구분되지 않아 성공으로 보인다.
  if (backendOnline === null) await checkBackendHealth();
  const live = await fetchJson<{ ok: boolean }>(`/v1/workers/jobs/${encodeURIComponent(jobId)}/cancel`, {
    method: "POST",
  });
  // 서버에 닿는데 거부(409 끝난 작업 등)된 것을 성공으로 보면 화면만 cancelled 로 바뀐다 (#939).
  // 모의 데이터 모드(서버 꺼짐)일 때만 낙관적으로 성공 처리한다.
  if (backendOnline === true) return Boolean(live?.ok);
  return live ? live.ok : true;
}

export async function sendWorkerHeartbeat(
  input: WorkerHeartbeatInput
): Promise<{ ok: boolean; node: WorkerNode }> {
  const live = await fetchJson<{ ok: boolean; node: WorkerNode }>("/v1/workers/heartbeat", {
    method: "POST",
    body: JSON.stringify(input),
  });
  if (live) return live;
  return {
    ok: true,
    node: {
      worker_id: input.worker_id,
      worker: input.worker_id,
      online: true,
      last_heartbeat_age_sec: 0,
      cpu_pct: input.cpu_pct,
      free_disk_gb: input.free_disk_gb,
      gpu: input.gpu,
      gpu_name: input.gpu_name || null,
      gpu_backend:
        input.gpu_backend && input.gpu_backend !== "auto"
          ? input.gpu_backend
          : input.gpu
            ? "wgpu"
            : "cpu",
      gpu_busy: input.gpu_busy,
      vram_free_mb: input.vram_free_mb,
      active_leases: 0,
      completed_jobs: 0,
      audit_pass_rate: 100.0,
      last_seen: Math.floor(Date.now() / 1000),
    },
  };
}

export async function updateWorkerConfig(
  input: WorkerConfigInput
): Promise<WorkerConfigResponse> {
  const live = await fetchJson<WorkerConfigResponse>("/v1/workers/config", {
    method: "POST",
    body: JSON.stringify(input),
  });
  if (live) return live;
  return {
    ok: true,
    ...input,
  };
}

export async function listReviews(lawId?: string): Promise<ReviewDecision[]> {
  const qs = lawId ? `?law_id=${encodeURIComponent(lawId)}` : "";
  const live = await fetchJson<ReviewDecision[]>(`/v1/reviews${qs}`);
  if (live) return live;
  return lawId ? SNAPSHOT_REVIEWS.filter((r) => r.law_id === lawId) : SNAPSHOT_REVIEWS;
}

export async function submitReview(
  input: Omit<ReviewDecision, "id" | "created_at">
): Promise<ReviewDecision> {
  const live = await fetchJson<ReviewDecision>("/v1/reviews", {
    method: "POST",
    body: JSON.stringify(input),
  });
  if (live) return live;
  return {
    ...input,
    id: `rev-${Date.now().toString(36)}`,
    created_at: new Date().toISOString().slice(0, 19).replace("T", " "),
  };
}

export async function searchCases(
  query: string,
  limit: number,
  offset: number
): Promise<CaseListResponse | null> {
  const params = new URLSearchParams();
  if (query.trim()) params.set("q", query.trim());
  params.set("limit", String(limit));
  params.set("offset", String(offset));
  return fetchJson<CaseListResponse>(`/v1/cases?${params.toString()}`);
}

export async function getCaseDetail(lawId: string): Promise<CaseDetail | null> {
  return fetchJson<CaseDetail>(`/v1/cases/${encodeURIComponent(lawId)}`);
}

export interface DeleteWorkerResult {
  deleted: boolean;
  worker_id: string;
  removed_from_registry: boolean;
  removed_from_state_file: boolean;
  active_leases: number;
  note?: string;
}

/** 워커 등록 기록 실제 삭제. 살아 있는 워커는 다음 heartbeat에서 재등록된다. */
export async function deleteWorkerNode(workerId: string): Promise<DeleteWorkerResult> {
  const res = await fetch(`/v1/workers/${encodeURIComponent(workerId)}`, {
    method: "DELETE",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ confirm: true }),
  });
  if (!res.ok) {
    throw new Error(`워커 삭제 실패 (HTTP ${res.status})`);
  }
  return (await res.json()) as DeleteWorkerResult;
}

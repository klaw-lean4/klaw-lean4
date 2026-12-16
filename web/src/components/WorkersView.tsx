import { useEffect, useState } from "react";
import {
  Activity,
  Cpu,
  HardDrive,
  Play,
  RefreshCw,
  Server,
  ShieldCheck,
  XCircle,
} from "lucide-react";
import {
  cancelWorkerJob,
  enqueueWorkerJob,
  getWorkersOverview,
} from "../api/client";
import type { RemoteJob, WorkersOverview } from "../types";

export function WorkersView() {
  const [data, setData] = useState<WorkersOverview | null>(null);
  const [shardId, setShardId] = useState("law_p01_bucket16");
  const [batchKind, setBatchKind] = useState<RemoteJob["batch_kind"]>("gpu_earley_batch");
  const [reqGpu, setReqGpu] = useState(true);
  const [reqVramMb, setReqVramMb] = useState(1536);
  const [busy, setBusy] = useState(false);

  async function refresh() {
    const res = await getWorkersOverview();
    setData(res);
  }

  useEffect(() => {
    void refresh();
  }, []);

  async function handleEnqueue(e: React.FormEvent) {
    e.preventDefault();
    if (!shardId.trim()) return;
    setBusy(true);
    try {
      const job = await enqueueWorkerJob(shardId.trim(), batchKind, reqGpu, reqVramMb);
      setData((prev) => (prev ? { ...prev, jobs: [job, ...prev.jobs] } : prev));
    } finally {
      setBusy(false);
    }
  }

  async function handleCancel(jobId: string) {
    const ok = await cancelWorkerJob(jobId);
    if (ok) {
      setData((prev) =>
        prev
          ? {
              ...prev,
              jobs: prev.jobs.map((j) => (j.job_id === jobId ? { ...j, state: "cancelled" } : j)),
            }
          : prev
      );
    }
  }

  if (!data) {
    return <div className="text-sm text-slate-400 p-6">원격 워커 상태 불러오는 중...</div>;
  }

  return (
    <div className="space-y-5">
      {/* Summary Strip */}
      <div className="grid grid-cols-2 lg:grid-cols-4 gap-3">
        <div className="rounded-xl border border-slate-800 bg-slate-900/70 p-4">
          <div className="text-xs text-slate-400">온라인 워커</div>
          <div className="mt-1 text-2xl font-bold text-emerald-400">
            {data.nodes.filter((n) => n.online).length} / {data.nodes.length}
          </div>
        </div>
        <div className="rounded-xl border border-slate-800 bg-slate-900/70 p-4">
          <div className="text-xs text-slate-400">가용 GPU 노드</div>
          <div className="mt-1 text-2xl font-bold text-indigo-300">
            {data.nodes.filter((n) => n.online && n.gpu && !n.gpu_busy).length}대 유휴
          </div>
        </div>
        <div className="rounded-xl border border-slate-800 bg-slate-900/70 p-4">
          <div className="text-xs text-slate-400">1% 결정성 표본 감사</div>
          <div className="mt-1 text-2xl font-bold text-cyan-300">
            {data.audit_sample_bps / 100}% · 오류 {data.determinism_failures}건
          </div>
        </div>
        <div className="rounded-xl border border-slate-800 bg-slate-900/70 p-4 flex items-center justify-between">
          <div>
            <div className="text-xs text-slate-400">배치 큐</div>
            <div className="mt-1 text-2xl font-bold text-slate-100">{data.jobs.length}건</div>
          </div>
          <button
            onClick={() => void refresh()}
            className="rounded-lg border border-slate-700 bg-slate-950 p-2 text-slate-300 hover:bg-slate-800"
            title="새로고침"
          >
            <RefreshCw className="w-4 h-4" />
          </button>
        </div>
      </div>

      {/* Worker Nodes */}
      <div className="rounded-xl border border-slate-800 bg-slate-900/70 p-4 space-y-3">
        <h3 className="text-sm font-semibold text-slate-200 flex items-center gap-2">
          <Server className="w-4 h-4 text-indigo-400" />
          원격 워커 노드 및 유휴 VRAM 게이트 (ops/remote)
        </h3>
        <div className="grid grid-cols-1 md:grid-cols-3 gap-3">
          {data.nodes.map((node) => (
            <div
              key={node.worker}
              className="rounded-lg border border-slate-800 bg-slate-950/80 p-4 space-y-2.5"
            >
              <div className="flex items-center justify-between">
                <span className="text-sm font-semibold font-mono text-slate-100">
                  {node.worker}
                </span>
                <span
                  className={`rounded-full px-2 py-0.5 text-[11px] font-medium ${
                    node.online
                      ? "bg-emerald-500/15 text-emerald-300"
                      : "bg-slate-800 text-slate-400"
                  }`}
                >
                  {node.online ? `온라인 (${node.last_heartbeat_age_sec}s)` : "오프라인"}
                </span>
              </div>
              <div className="grid grid-cols-2 gap-2 text-xs text-slate-300">
                <div className="flex items-center gap-1.5">
                  <Cpu className="w-3.5 h-3.5 text-slate-400" />
                  CPU {node.cpu_pct.toFixed(1)}%
                </div>
                <div className="flex items-center gap-1.5">
                  <HardDrive className="w-3.5 h-3.5 text-slate-400" />
                  여유 {node.free_disk_gb.toFixed(1)} GB
                </div>
                <div className="flex items-center gap-1.5">
                  <Activity className="w-3.5 h-3.5 text-cyan-400" />
                  {node.gpu
                    ? node.gpu_busy
                      ? "GPU 점유중"
                      : `VRAM ${node.vram_free_mb} MB`
                    : "CPU 전용"}
                </div>
                <div className="flex items-center gap-1.5">
                  <ShieldCheck className="w-3.5 h-3.5 text-emerald-400" />
                  임대 {node.active_leases} · 완료 {node.completed_jobs}
                </div>
              </div>
            </div>
          ))}
        </div>
      </div>

      {/* Enqueue + Job Queue */}
      <div className="grid grid-cols-1 lg:grid-cols-12 gap-4">
        <form
          onSubmit={handleEnqueue}
          className="lg:col-span-4 rounded-xl border border-slate-800 bg-slate-900/70 p-4 space-y-3"
        >
          <h3 className="text-sm font-semibold text-slate-200 flex items-center gap-2">
            <Play className="w-4 h-4 text-emerald-400" />
            원격 배치 작업 등록
          </h3>
          <div className="space-y-2 text-xs">
            <label className="block text-slate-400">샤드 / 버킷 ID</label>
            <input
              type="text"
              value={shardId}
              onChange={(e) => setShardId(e.target.value)}
              className="w-full rounded-lg border border-slate-700 bg-slate-950 px-3 py-2 text-slate-100 font-mono"
            />
            <label className="block text-slate-400 pt-1">배치 유형</label>
            <select
              value={batchKind}
              onChange={(e) => setBatchKind(e.target.value as RemoteJob["batch_kind"])}
              className="w-full rounded-lg border border-slate-700 bg-slate-950 px-3 py-2 text-slate-100"
            >
              <option value="gpu_earley_batch">gpu_earley_batch (문장 Earley)</option>
              <option value="gpu_cyk_batch">gpu_cyk_batch (명사구 CYK)</option>
              <option value="gpu_norm_sat_batch">gpu_norm_sat_batch (64-원자 SAT)</option>
              <option value="shard_verify">shard_verify (Lean 샤드 검증)</option>
            </select>
            <div className="flex items-center justify-between pt-2">
              <label className="flex items-center gap-2 text-slate-300">
                <input
                  type="checkbox"
                  checked={reqGpu}
                  onChange={(e) => setReqGpu(e.target.checked)}
                />
                GPU 오프로딩 필수 (req_gpu)
              </label>
              <input
                type="number"
                value={reqVramMb}
                onChange={(e) => setReqVramMb(Number(e.target.value))}
                disabled={!reqGpu}
                className="w-24 rounded border border-slate-700 bg-slate-950 px-2 py-1 text-right text-slate-100 font-mono"
              />
            </div>
          </div>
          <button
            type="submit"
            disabled={busy}
            className="w-full rounded-lg bg-indigo-600 hover:bg-indigo-500 py-2 text-xs font-semibold text-white"
          >
            {busy ? "등록 중..." : "코디네이터 큐에 추가"}
          </button>
        </form>

        <div className="lg:col-span-8 rounded-xl border border-slate-800 bg-slate-900/70 p-4 space-y-3">
          <h3 className="text-sm font-semibold text-slate-200">배치 작업 큐 현황</h3>
          <div className="space-y-2">
            {data.jobs.map((job) => (
              <div
                key={job.job_id}
                className="flex flex-wrap items-center justify-between gap-3 rounded-lg border border-slate-800 bg-slate-950/70 px-3.5 py-2.5 text-xs"
              >
                <div>
                  <div className="flex items-center gap-2">
                    <span className="font-mono font-semibold text-indigo-300">{job.job_id}</span>
                    <span className="rounded bg-slate-800 px-1.5 py-0.5 font-mono text-[11px] text-slate-300">
                      {job.batch_kind}
                    </span>
                    {job.audit_sampled && (
                      <span className="rounded bg-cyan-500/15 px-1.5 py-0.5 text-[10px] text-cyan-300">
                        1% 감사 표본
                      </span>
                    )}
                  </div>
                  <div className="mt-1 text-[11px] text-slate-400">
                    샤드 {job.shard_id} · 워커 {job.worker ?? "대기중"} · VRAM {job.req_vram_mb} MB ·{" "}
                    {job.updated_at}
                  </div>
                </div>
                <div className="flex items-center gap-2">
                  <span
                    className={`rounded px-2 py-0.5 text-[11px] font-medium ${
                      job.state === "completed"
                        ? "bg-emerald-500/15 text-emerald-300"
                        : job.state === "leased"
                          ? "bg-amber-500/15 text-amber-300"
                          : job.state === "cancelled"
                            ? "bg-slate-800 text-slate-400"
                            : "bg-indigo-500/15 text-indigo-300"
                    }`}
                  >
                    {job.state}
                  </span>
                  {(job.state === "queued" || job.state === "leased") && (
                    <button
                      onClick={() => void handleCancel(job.job_id)}
                      className="text-rose-400 hover:text-rose-300"
                      title="작업 취소"
                    >
                      <XCircle className="w-4 h-4" />
                    </button>
                  )}
                </div>
              </div>
            ))}
          </div>
        </div>
      </div>
    </div>
  );
}

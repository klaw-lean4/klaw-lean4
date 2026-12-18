import { useEffect, useState } from "react";
import {
  Activity,
  CheckCircle2,
  Copy,
  Cpu,
  Download,
  HardDrive,
  Play,
  Plug,
  Radio,
  RefreshCw,
  Server,
  Settings,
  ShieldCheck,
  Terminal,
  Trash2,
  X,
  XCircle,
} from "lucide-react";
import {
  cancelWorkerJob,
  deleteWorkerNode,
  enqueueWorkerJob,
  getWorkersOverview,
  sendWorkerHeartbeat,
  subscribeWorkersStream,
  updateWorkerConfig,
  type WorkersStreamStatus,
} from "../api/client";
import type { GpuBackendOption, RemoteJob, WorkerNode, WorkersOverview } from "../types";
import { HelpHint } from "./HelpHint";

type JobKind = RemoteJob["batch_kind"];

const ALL_JOB_KINDS: Array<{ id: JobKind; label: string }> = [
  { id: "gpu_earley_batch", label: "gpu_earley_batch" },
  { id: "gpu_cyk_batch", label: "gpu_cyk_batch" },
  { id: "gpu_norm_sat_batch", label: "gpu_norm_sat_batch" },
  { id: "shard_verify", label: "shard_verify" },
];

const GPU_BACKEND_OPTIONS: Array<{ id: GpuBackendOption; label: string }> = [
  { id: "auto", label: "auto (자동: CUDA → ROCm → Vulkan → wgpu)" },
  { id: "cuda", label: "cuda (NVIDIA CUDA)" },
  { id: "rocm", label: "rocm (AMD ROCm / HIP)" },
  { id: "vulkan", label: "vulkan (Vulkan GPU)" },
  { id: "wgpu", label: "wgpu (WebGPU / OS 어댑터)" },
  { id: "cpu", label: "cpu (CPU 전용)" },
];

interface WorkerPreset {
  id: string;
  label: string;
  desc: string;
  workerId: string;
  gpu: boolean;
  gpuBackend: GpuBackendOption;
  gpuName: string;
  gpuBusy: boolean;
  vramFreeMb: number;
  minIdleVramMb: number;
  auditSampleBps: number;
  heartbeatIntervalSec: number;
  allowedKinds: JobKind[];
}

const WORKER_PRESETS: WorkerPreset[] = [
  {
    id: "laptop-idle-gpu",
    label: "로컬 노트북 유휴 GPU (VRAM 게이트 2048MB)",
    desc: "화면 미사용·유휴 VRAM 2048MB 이상일 때만 GPU 배치 수용",
    workerId: "laptop-gpu-node-01",
    gpu: true,
    gpuBackend: "auto",
    gpuName: "NVIDIA RTX 4060 Laptop",
    gpuBusy: false,
    vramFreeMb: 4096,
    minIdleVramMb: 2048,
    auditSampleBps: 100,
    heartbeatIntervalSec: 30,
    allowedKinds: ["gpu_earley_batch", "gpu_cyk_batch"],
  },
  {
    id: "dedicated-gpu",
    label: "전용 GPU 노드 (상시 가동)",
    desc: "고정 워크스테이션·서버용 상시 가동 및 전 배치 유형 허용",
    workerId: "dedicated-gpu-node-01",
    gpu: true,
    gpuBackend: "auto",
    gpuName: "NVIDIA RTX 4090",
    gpuBusy: false,
    vramFreeMb: 16384,
    minIdleVramMb: 4096,
    auditSampleBps: 100,
    heartbeatIntervalSec: 15,
    allowedKinds: ["gpu_earley_batch", "gpu_cyk_batch", "gpu_norm_sat_batch", "shard_verify"],
  },
  {
    id: "cpu-shard-verify",
    label: "CPU 샤드 검증 전용",
    desc: "GPU 없이 Lean 샤드 검증(shard_verify)만 안정적으로 처리",
    workerId: "cpu-verify-node-01",
    gpu: false,
    gpuBackend: "cpu",
    gpuName: "",
    gpuBusy: false,
    vramFreeMb: 0,
    minIdleVramMb: 0,
    auditSampleBps: 100,
    heartbeatIntervalSec: 30,
    allowedKinds: ["shard_verify"],
  },
];

function JobLifecycleIndicator({ state }: { state: RemoteJob["state"] }) {
  const isTerminalCancel = state === "cancelled" || state === "failed";
  const stepIndex =
    state === "queued"
      ? 0
      : state === "leased" || state === "running"
        ? 1
        : state === "completed"
          ? 2
          : 1;

  if (isTerminalCancel) {
    return (
      <span className="inline-flex items-center gap-1 rounded-full border border-border bg-secondary px-2.5 py-0.5 text-[11px] font-medium text-muted-foreground">
        {state === "failed" ? "실패" : "취소됨"}
      </span>
    );
  }

  const steps = ["대기", "실행중", "완료"];
  return (
    <div className="inline-flex items-center gap-1 text-[10px] font-medium">
      {steps.map((label, idx) => {
        const done = idx < stepIndex;
        const active = idx === stepIndex;
        return (
          <div key={label} className="flex items-center gap-1">
            {idx > 0 && (
              <span
                className={`h-0.5 w-3 rounded-full ${
                  done || active ? "bg-primary" : "bg-border"
                }`}
              />
            )}
            <span
              className={`rounded-full px-2 py-0.5 border ${
                active
                  ? state === "completed"
                    ? "border-[var(--signal-ok)]/40 bg-[var(--signal-ok)]/15 text-[var(--signal-ok)]"
                    : "border-primary/50 bg-primary/15 text-primary"
                  : done
                    ? "border-[var(--signal-ok)]/30 bg-[var(--signal-ok)]/10 text-[var(--signal-ok)]"
                    : "border-border bg-secondary/70 text-muted-foreground"
              }`}
            >
              {label}
            </span>
          </div>
        );
      })}
    </div>
  );
}

export function WorkersView() {
  const [data, setData] = useState<WorkersOverview | null>(null);
  const [streamStatus, setStreamStatus] = useState<WorkersStreamStatus>("polling");
  const [shardId, setShardId] = useState("law_p01_bucket16");
  const [batchKind, setBatchKind] = useState<JobKind>("gpu_earley_batch");
  const [reqGpu, setReqGpu] = useState(true);
  const [reqVramMb, setReqVramMb] = useState(1536);
  const [busy, setBusy] = useState(false);

  const [activePreset, setActivePreset] = useState<string>("laptop-idle-gpu");
  const [serverUrl, setServerUrl] = useState<string>(() =>
    typeof window !== "undefined" ? window.location.origin : "http://127.0.0.1:18088"
  );
  const [workerId, setWorkerId] = useState("laptop-gpu-node-01");
  const [gpuEnabled, setGpuEnabled] = useState(true);
  const [gpuBackend, setGpuBackend] = useState<GpuBackendOption>("auto");
  const [gpuName, setGpuName] = useState("NVIDIA RTX 4060 Laptop");
  const [vramFreeMb, setVramFreeMb] = useState(4096);
  const [gpuBusy, setGpuBusy] = useState(false);
  const [cpuPct, setCpuPct] = useState(18.5);
  const [freeDiskGb, setFreeDiskGb] = useState(120.0);

  const [minIdleVramMb, setMinIdleVramMb] = useState(2048);
  const [auditSampleBps, setAuditSampleBps] = useState(100);
  const [heartbeatIntervalSec, setHeartbeatIntervalSec] = useState(30);
  const [allowedKinds, setAllowedKinds] = useState<JobKind[]>([
    "gpu_earley_batch",
    "gpu_cyk_batch",
  ]);

  const [pingBusy, setPingBusy] = useState(false);
  const [connectedNode, setConnectedNode] = useState<WorkerNode | null>(null);
  const [configBusy, setConfigBusy] = useState(false);
  const [configSavedMsg, setConfigSavedMsg] = useState<string | null>(null);
  const [osTab, setOsTab] = useState<"unix" | "windows">("unix");
  const [execMode, setExecMode] = useState<"script" | "binary">("script");
  const [copiedKey, setCopiedKey] = useState<string | null>(null);
  const [deleteTarget, setDeleteTarget] = useState<WorkerNode | null>(null);
  const [deleting, setDeleting] = useState(false);
  const [deleteMsg, setDeleteMsg] = useState<string | null>(null);

  async function handleDeleteWorker() {
    if (!deleteTarget || deleting) return;
    setDeleting(true);
    setDeleteMsg(null);
    try {
      const res = await deleteWorkerNode(deleteTarget.worker_id ?? deleteTarget.worker);
      setData((prev) =>
        prev
          ? { ...prev, nodes: prev.nodes.filter((n) => n.worker !== deleteTarget.worker) }
          : prev,
      );
      setDeleteMsg(
        `삭제됨: ${res.worker_id} (살아 있는 워커는 다음 heartbeat에서 재등록됩니다)`,
      );
      setDeleteTarget(null);
      await refresh();
    } catch (e) {
      setDeleteMsg(e instanceof Error ? e.message : "워커 삭제에 실패했습니다.");
    } finally {
      setDeleting(false);
    }
  }

  function applyOverview(res: WorkersOverview) {
    setData(res);
    if (typeof res.min_idle_vram_mb === "number") {
      setMinIdleVramMb(res.min_idle_vram_mb);
    }
    if (typeof res.heartbeat_interval_sec === "number") {
      setHeartbeatIntervalSec(res.heartbeat_interval_sec);
    }
    if (typeof res.audit_sample_bps === "number") {
      setAuditSampleBps(res.audit_sample_bps);
    }
  }

  async function refresh() {
    const res = await getWorkersOverview();
    applyOverview(res);
  }

  useEffect(() => {
    void refresh();
    const unsubscribe = subscribeWorkersStream(
      (ov) => applyOverview(ov),
      (st) => setStreamStatus(st)
    );
    return unsubscribe;
  }, []);

  function applyPreset(preset: WorkerPreset) {
    setActivePreset(preset.id);
    setWorkerId(preset.workerId);
    setGpuEnabled(preset.gpu);
    setGpuBackend(preset.gpuBackend);
    setGpuName(preset.gpuName);
    setGpuBusy(preset.gpuBusy);
    setVramFreeMb(preset.vramFreeMb);
    setMinIdleVramMb(preset.minIdleVramMb);
    setAuditSampleBps(preset.auditSampleBps);
    setHeartbeatIntervalSec(preset.heartbeatIntervalSec);
    setAllowedKinds(preset.allowedKinds);
    setConfigSavedMsg(null);
  }

  function toggleJobKind(kind: JobKind) {
    setAllowedKinds((prev) =>
      prev.includes(kind)
        ? prev.length > 1
          ? prev.filter((k) => k !== kind)
          : prev
        : [...prev, kind]
    );
  }

  async function handleSavePolicy(e: React.FormEvent) {
    e.preventDefault();
    setConfigBusy(true);
    setConfigSavedMsg(null);
    try {
      const res = await updateWorkerConfig({
        min_idle_vram_mb: minIdleVramMb,
        heartbeat_interval_sec: heartbeatIntervalSec,
        audit_sample_bps: auditSampleBps,
      });
      if (res.ok) {
        setConfigSavedMsg(
          `저장됨 (VRAM ≥ ${res.min_idle_vram_mb}MB · 감사 ${(res.audit_sample_bps / 100).toFixed(2)}% · 주기 ${res.heartbeat_interval_sec}s)`
        );
        await refresh();
      }
    } finally {
      setConfigBusy(false);
    }
  }

  async function handleTestHeartbeat(e: React.FormEvent) {
    e.preventDefault();
    if (!workerId.trim()) return;
    const effectiveGpu = gpuEnabled && gpuBackend !== "cpu";
    const resolvedBackend = !effectiveGpu
      ? "cpu"
      : gpuBackend === "auto"
        ? undefined
        : gpuBackend;
    setPingBusy(true);
    try {
      const res = await sendWorkerHeartbeat({
        worker_id: workerId.trim(),
        gpu: effectiveGpu,
        gpu_name: effectiveGpu && gpuName.trim() ? gpuName.trim() : undefined,
        gpu_backend: resolvedBackend,
        gpu_busy: effectiveGpu ? gpuBusy : false,
        vram_free_mb: effectiveGpu ? vramFreeMb : 0,
        cpu_pct: cpuPct,
        free_disk_gb: freeDiskGb,
      });
      if (res.ok) {
        setConnectedNode(res.node);
        await refresh();
      }
    } finally {
      setPingBusy(false);
    }
  }

  async function copyText(key: string, text: string) {
    function fallbackCopy(): boolean {
      if (typeof document === "undefined") return false;
      const textArea = document.createElement("textarea");
      textArea.value = text;
      textArea.style.position = "fixed";
      textArea.style.opacity = "0";
      document.body.appendChild(textArea);
      textArea.select();
      const ok = document.execCommand("copy");
      document.body.removeChild(textArea);
      return ok;
    }

    let copied = false;
    try {
      if (typeof navigator !== "undefined" && navigator.clipboard?.writeText) {
        await navigator.clipboard.writeText(text);
        copied = true;
      } else {
        copied = fallbackCopy();
      }
    } catch {
      try {
        copied = fallbackCopy();
      } catch {
        copied = false;
      }
    }
    if (copied) {
      setCopiedKey(key);
      setTimeout(() => setCopiedKey((prev) => (prev === key ? null : prev)), 1800);
    }
  }

  function escTomlStr(s: string): string {
    return s.replace(/\\/g, "\\\\").replace(/"/g, '\\"');
  }

  const trimmedServerUrl = (serverUrl.trim() || "http://127.0.0.1:18088").replace(/\/+$/, "");
  const trimmedWorkerId = workerId.trim() || "worker-node-01";
  const effectiveGpuEnabled = gpuEnabled && gpuBackend !== "cpu";
  const selectedBackendForCli: GpuBackendOption = effectiveGpuEnabled ? gpuBackend : "cpu";
  const resolvedHeartbeatBackend = !effectiveGpuEnabled
    ? "cpu"
    : gpuBackend === "auto"
      ? undefined
      : gpuBackend;

  const workerToml = [
    `# Klaw Remote Worker Configuration (ops/remote)`,
    `server_url = "${escTomlStr(trimmedServerUrl)}"`,
    `worker_id = "${escTomlStr(trimmedWorkerId)}"`,
    `heartbeat_interval_sec = ${heartbeatIntervalSec}`,
    `min_idle_vram_mb = ${minIdleVramMb}`,
    `audit_sample_bps = ${auditSampleBps}`,
    `gpu_enabled = ${effectiveGpuEnabled}`,
    `gpu_backend = "${selectedBackendForCli}"`,
    ...(effectiveGpuEnabled && gpuName.trim() ? [`gpu_name = "${escTomlStr(gpuName.trim())}"`] : []),
    `allowed_job_kinds = [${allowedKinds.map((k) => `"${k}"`).join(", ")}]`,
  ].join("\n");

  const workerConnectFlags = [
    `--server "${escTomlStr(trimmedServerUrl)}"`,
    `--worker-id "${escTomlStr(trimmedWorkerId)}"`,
    `--min-idle-vram-mb ${minIdleVramMb}`,
    `--heartbeat-sec ${heartbeatIntervalSec}`,
    `--audit-bps ${auditSampleBps}`,
    `--kinds "${allowedKinds.join(",")}"`,
    `--gpu ${effectiveGpuEnabled}`,
    `--gpu-backend ${selectedBackendForCli}`,
    ...(effectiveGpuEnabled && gpuName.trim() ? [`--gpu-name "${escTomlStr(gpuName.trim())}"`] : []),
    ...(effectiveGpuEnabled ? [`--vram-free-mb ${vramFreeMb}`, `--gpu-busy ${gpuBusy}`] : []),
    `--cpu-pct ${cpuPct}`,
    `--free-disk-gb ${freeDiskGb}`,
  ].join(" ");

  const unixHeartbeatJson = JSON.stringify({
    worker_id: trimmedWorkerId,
    gpu: effectiveGpuEnabled,
    ...(resolvedHeartbeatBackend ? { gpu_backend: resolvedHeartbeatBackend } : {}),
    gpu_busy: effectiveGpuEnabled ? gpuBusy : false,
    vram_free_mb: effectiveGpuEnabled ? vramFreeMb : 0,
    cpu_pct: cpuPct,
    free_disk_gb: freeDiskGb,
  }).replace(/'/g, "'\\''");

  const unixCommand = [
    `curl -sS -X POST "${trimmedServerUrl}/v1/workers/heartbeat" \\`,
    `  -H "Content-Type: application/json" \\`,
    `  -d '${unixHeartbeatJson}' && \\`,
    `klaw-remote worker connect ${workerConnectFlags}`,
  ].join("\n");

  const windowsBackendField = resolvedHeartbeatBackend
    ? ` gpu_backend = "${resolvedHeartbeatBackend}";`
    : "";
  const windowsCommand = [
    `$body = @{ worker_id = "${escTomlStr(trimmedWorkerId)}"; gpu = $${effectiveGpuEnabled};${windowsBackendField} gpu_busy = $${effectiveGpuEnabled ? gpuBusy : false}; vram_free_mb = ${effectiveGpuEnabled ? vramFreeMb : 0}; cpu_pct = ${cpuPct}; free_disk_gb = ${freeDiskGb} } | ConvertTo-Json`,
    `Invoke-RestMethod -Method Post -Uri "${trimmedServerUrl}/v1/workers/heartbeat" -ContentType "application/json" -Body $body`,
    `klaw-remote.exe worker connect ${workerConnectFlags}`,
  ].join("\n");

  const scriptConnectFlags = [
    `--server "${escTomlStr(trimmedServerUrl)}"`,
    `--worker-id "${escTomlStr(trimmedWorkerId)}"`,
    `--gpu-backend ${effectiveGpuEnabled ? gpuBackend : "cpu"}`,
    `--min-idle-vram-mb ${minIdleVramMb}`,
    `--heartbeat-sec ${heartbeatIntervalSec}`,
  ].join(" ");

  const unixScriptCommand = `bash scripts/connect-worker.sh ${scriptConnectFlags}`;
  const windowsScriptCommand = `powershell -ExecutionPolicy Bypass -File scripts\\connect-worker.ps1 ${scriptConnectFlags}`;
  const displayedCommand =
    execMode === "script"
      ? osTab === "unix"
        ? unixScriptCommand
        : windowsScriptCommand
      : osTab === "unix"
        ? unixCommand
        : windowsCommand;

  function downloadWorkerToml() {
    const blob = new Blob([workerToml + "\n"], { type: "text/plain;charset=utf-8" });
    const url = URL.createObjectURL(blob);
    const a = document.createElement("a");
    a.href = url;
    a.download = "worker.toml";
    document.body.appendChild(a);
    a.click();
    document.body.removeChild(a);
    URL.revokeObjectURL(url);
  }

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
    return (
      <div className="rounded-2xl border border-border bg-card p-8 text-sm text-muted-foreground">
        원격 워커 상태 불러오는 중...
      </div>
    );
  }

  const gateVram = data.min_idle_vram_mb ?? minIdleVramMb;

  return (
    <div className="space-y-5">
      {/* Summary Strip */}
      <div className="grid grid-cols-2 lg:grid-cols-4 gap-3">
        <div className="rounded-2xl border border-border bg-card p-4">
          <div className="flex items-center justify-between gap-2 text-xs text-muted-foreground">
            <span>온라인 워커</span>
            <span
              className={`inline-flex items-center gap-1 rounded-full px-2 py-0.5 text-[10px] font-medium border ${
                streamStatus === "live"
                  ? "border-[var(--signal-ok)]/30 bg-[var(--signal-ok)]/10 text-[var(--signal-ok)]"
                  : streamStatus === "reconnecting"
                    ? "border-[var(--signal-warn)]/35 bg-[var(--signal-warn)]/10 text-[var(--signal-warn)]"
                    : "border-border bg-secondary text-muted-foreground"
              }`}
            >
              <Radio className="w-2.5 h-2.5" />
              {streamStatus === "live"
                ? "SSE 실시간"
                : streamStatus === "reconnecting"
                  ? "재연결중"
                  : "폴링 대기"}
            </span>
          </div>
          <div className="mt-1.5 font-mono text-2xl font-semibold text-[var(--signal-ok)] tabular-nums">
            {data.nodes.filter((n) => n.online).length} / {data.nodes.length}
          </div>
        </div>

        <div className="rounded-2xl border border-border bg-card p-4">
          <div className="text-xs text-muted-foreground">가용 GPU 노드</div>
          <div className="mt-1.5 font-mono text-2xl font-semibold text-primary tabular-nums">
            {data.nodes.filter((n) => n.online && n.gpu && !n.gpu_busy).length}대 유휴
          </div>
        </div>

        <div className="rounded-2xl border border-border bg-card p-4">
          <div className="text-xs text-muted-foreground">1% 결정성 표본 감사</div>
          <div className="mt-1.5 font-mono text-2xl font-semibold text-card-foreground tabular-nums">
            {data.audit_sample_bps / 100}% · 오류 {data.determinism_failures}건
          </div>
        </div>

        <div className="rounded-2xl border border-border bg-card p-4 flex items-center justify-between gap-2">
          <div>
            <div className="text-xs text-muted-foreground">배치 큐</div>
            <div className="mt-1.5 font-mono text-2xl font-semibold text-card-foreground tabular-nums">
              {data.jobs.length}건
            </div>
          </div>
          <button
            type="button"
            onClick={() => void refresh()}
            aria-label="워커 및 작업 목록 새로고침"
            className="rounded-xl border border-border bg-secondary p-2 text-foreground hover:bg-accent"
          >
            <RefreshCw className="w-4 h-4" />
          </button>
        </div>
      </div>

      {/* Worker Nodes with Visual GPU VRAM & CPU Gauges */}
      <section className="rounded-2xl border border-border bg-card p-4 sm:p-5 space-y-3">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <h3 className="text-sm font-semibold text-card-foreground flex items-center gap-2">
            <Server className="w-4 h-4 text-primary" />
            원격 워커 노드 및 유휴 VRAM 게이트 (ops/remote)
            <HelpHint text="각 노드의 CPU 사용률과 여유 VRAM 게이지입니다. GPU 노드 여유 VRAM이 게이트 기준 이상이고 미점유 상태일 때만 GPU 배치를 할당합니다." />
          </h3>
          <span className="font-mono text-[11px] text-muted-foreground tabular-nums">
            게이트 기준 ≥ {gateVram.toLocaleString()} MB
          </span>
        </div>

        <div className="grid grid-cols-1 md:grid-cols-3 gap-3">
          {data.nodes.map((node) => {
            const cpuClamped = Math.min(100, Math.max(0, node.cpu_pct));
            const vramScaleMax = Math.max(16384, node.vram_free_mb, gateVram * 2);
            const vramPct = node.gpu
              ? Math.min(100, Math.round((node.vram_free_mb / vramScaleMax) * 100))
              : 0;
            const gatePct = node.gpu
              ? Math.min(100, Math.round((gateVram / vramScaleMax) * 100))
              : 0;
            const vramPass = node.gpu && !node.gpu_busy && node.vram_free_mb >= gateVram;

            return (
              <div
                key={node.worker}
                className="rounded-xl border border-border bg-secondary/45 p-4 space-y-3 min-w-0"
              >
                <div className="flex items-center justify-between gap-2 min-w-0">
                  <span className="text-sm font-semibold font-mono text-card-foreground truncate">
                    {node.worker}
                  </span>
                  <span className="flex items-center gap-1.5 shrink-0">
                    <span
                      className={`rounded-full px-2 py-0.5 text-[11px] font-medium tabular-nums ${
                        node.online
                          ? "bg-[var(--signal-ok)]/15 text-[var(--signal-ok)]"
                          : "bg-muted text-muted-foreground"
                      }`}
                    >
                      {node.online ? `온라인 (${node.last_heartbeat_age_sec}s)` : "오프라인"}
                    </span>
                    <button
                      type="button"
                      onClick={() => setDeleteTarget(node)}
                      aria-label={`${node.worker} 워커 삭제`}
                      title="워커 삭제"
                      className="rounded-lg border border-rose-500/40 bg-rose-500/10 p-1.5 text-rose-500 hover:bg-rose-500/20"
                    >
                      <Trash2 className="w-3.5 h-3.5" />
                    </button>
                  </span>
                </div>

                {/* CPU Gauge */}
                <div className="space-y-1">
                  <div className="flex items-center justify-between text-[11px] tabular-nums">
                    <span className="flex items-center gap-1 text-muted-foreground">
                      <Cpu className="w-3 h-3" />
                      CPU 사용률
                    </span>
                    <span className="font-mono font-medium text-card-foreground">
                      {node.cpu_pct.toFixed(1)}%
                    </span>
                  </div>
                  <div className="h-2 w-full rounded-full bg-muted overflow-hidden">
                    <div
                      className="h-full rounded-full bg-primary transition-all duration-500"
                      style={{ width: `${cpuClamped}%` }}
                    />
                  </div>
                </div>

                {/* GPU VRAM Gauge */}
                <div className="space-y-1">
                  <div className="flex items-center justify-between text-[11px] tabular-nums">
                    <span className="flex items-center gap-1 text-muted-foreground truncate">
                      <Activity className="w-3 h-3 text-primary shrink-0" />
                      <span className="truncate">
                        {node.gpu
                          ? node.gpu_busy
                            ? `GPU 점유중${node.gpu_backend ? ` (${node.gpu_backend.toUpperCase()})` : ""}`
                            : `${node.gpu_backend ? `[${node.gpu_backend.toUpperCase()}] ` : ""}${node.gpu_name ?? "GPU"}`
                          : "CPU 전용"}
                      </span>
                    </span>
                    <span className="font-mono font-medium text-card-foreground shrink-0">
                      {node.gpu ? `${node.vram_free_mb.toLocaleString()} MB` : "—"}
                    </span>
                  </div>
                  {node.gpu ? (
                    <div className="relative h-2 w-full rounded-full bg-muted overflow-hidden">
                      <div
                        className={`h-full rounded-full transition-all duration-500 ${
                          vramPass ? "bg-[var(--signal-ok)]" : "bg-[var(--signal-warn)]"
                        }`}
                        style={{ width: `${vramPct}%` }}
                      />
                      {gatePct > 0 && gatePct < 100 && (
                        <div
                          className="absolute top-0 bottom-0 w-0.5 bg-foreground/60"
                          style={{ left: `${gatePct}%` }}
                        />
                      )}
                    </div>
                  ) : (
                    <div className="h-2 w-full rounded-full bg-muted/60" />
                  )}
                </div>

                <div className="flex items-center justify-between pt-1 border-t border-border text-[11px] text-muted-foreground tabular-nums">
                  <span className="flex items-center gap-1">
                    <HardDrive className="w-3 h-3" />
                    디스크 {node.free_disk_gb.toFixed(1)} GB
                  </span>
                  <span className="flex items-center gap-1">
                    <ShieldCheck className="w-3 h-3 text-[var(--signal-ok)]" />
                    임대 {node.active_leases} · 완료 {node.completed_jobs}
                  </span>
                </div>
              </div>
            );
          })}
        </div>
        {deleteMsg && <p className="text-[11px] text-muted-foreground">{deleteMsg}</p>}
      </section>

      {deleteTarget && (
        <div
          className="fixed inset-0 z-50 flex items-center justify-center bg-black/60 p-4"
          role="dialog"
          aria-modal="true"
          aria-label="워커 삭제 확인"
        >
          <div className="w-full max-w-md rounded-2xl border border-border bg-card p-5 space-y-4">
            <div className="flex items-start justify-between gap-3">
              <h3 className="text-sm font-semibold text-card-foreground flex items-center gap-2">
                <Trash2 className="w-4 h-4 text-rose-500" /> 워커를 삭제할까요?
              </h3>
              <button
                type="button"
                onClick={() => setDeleteTarget(null)}
                aria-label="닫기"
                className="text-muted-foreground hover:text-foreground"
              >
                <X className="w-4 h-4" />
              </button>
            </div>
            <div className="text-xs text-card-foreground space-y-2 leading-relaxed">
              <p className="font-mono font-semibold">{deleteTarget.worker}</p>
              <p className="text-muted-foreground">
                화면에서만 숨기는 게 아닙니다. 서버 워커 레지스트리와 코디네이터 상태
                파일에서 등록 기록을 실제로 지웁니다. 재등록 전까지 목록에서 사라지며,
                살아 있는 워커는 다음 heartbeat에서 다시 등록됩니다. 진행 중 임대
                작업({deleteTarget.active_leases}건) 기록은 건드리지 않습니다.
              </p>
            </div>
            <div className="flex justify-end gap-2">
              <button
                type="button"
                onClick={() => setDeleteTarget(null)}
                className="rounded-xl border border-border bg-secondary/60 px-4 py-2 text-xs font-medium text-muted-foreground hover:text-foreground"
              >
                취소
              </button>
              <button
                type="button"
                disabled={deleting}
                onClick={() => void handleDeleteWorker()}
                className="rounded-xl bg-rose-600 hover:bg-rose-500 disabled:opacity-40 px-4 py-2 text-xs font-semibold text-white"
              >
                {deleting ? "삭제 중..." : "삭제"}
              </button>
            </div>
          </div>
        </div>
      )}

      {/* Enqueue + Job Queue with Lifecycle Indicator */}
      <div className="grid grid-cols-1 lg:grid-cols-12 gap-4">
        <form
          onSubmit={handleEnqueue}
          className="lg:col-span-4 rounded-2xl border border-border bg-card p-4 space-y-3"
        >
          <h3 className="text-sm font-semibold text-card-foreground flex items-center gap-2">
            <Play className="w-4 h-4 text-[var(--signal-ok)]" />
            원격 배치 작업 등록
          </h3>
          <div className="space-y-2 text-xs">
            <label className="block text-muted-foreground">샤드 / 버킷 ID</label>
            <input
              type="text"
              value={shardId}
              onChange={(e) => setShardId(e.target.value)}
              className="w-full rounded-xl border border-input bg-secondary/70 px-3 py-2 text-foreground font-mono"
            />
            <label className="block text-muted-foreground pt-1">배치 유형</label>
            <select
              value={batchKind}
              onChange={(e) => setBatchKind(e.target.value as RemoteJob["batch_kind"])}
              className="w-full rounded-xl border border-input bg-secondary/70 px-3 py-2 text-foreground"
            >
              <option value="gpu_earley_batch">gpu_earley_batch (문장 Earley)</option>
              <option value="gpu_cyk_batch">gpu_cyk_batch (명사구 CYK)</option>
              <option value="gpu_norm_sat_batch">gpu_norm_sat_batch (64-원자 SAT)</option>
              <option value="shard_verify">shard_verify (Lean 샤드 검증)</option>
            </select>
            <div className="flex items-center justify-between pt-2 gap-2">
              <label className="flex items-center gap-2 text-card-foreground cursor-pointer">
                <input
                  type="checkbox"
                  checked={reqGpu}
                  onChange={(e) => setReqGpu(e.target.checked)}
                />
                GPU 오프로딩 필수
              </label>
              <input
                type="number"
                value={reqVramMb}
                onChange={(e) => setReqVramMb(Number(e.target.value))}
                disabled={!reqGpu}
                aria-label="요구 VRAM MB"
                className="w-24 rounded-xl border border-input bg-secondary/70 px-2.5 py-1 text-right text-foreground font-mono tabular-nums"
              />
            </div>
          </div>
          <button
            type="submit"
            disabled={busy}
            className="w-full rounded-xl bg-primary hover:opacity-90 py-2 text-xs font-semibold text-primary-foreground"
          >
            {busy ? "등록 중..." : "코디네이터 큐에 추가"}
          </button>
        </form>

        <div className="lg:col-span-8 rounded-2xl border border-border bg-card p-4 space-y-3 min-w-0">
          <div className="flex items-center justify-between gap-2">
            <h3 className="text-sm font-semibold text-card-foreground">배치 작업 큐 현황</h3>
            <HelpHint text="원격 워커 폐루프(대기 → 실행중 → 완료)의 실시간 진행 상태를 표시합니다. SSE 스트림이 연결되면 즉시 갱신됩니다." />
          </div>
          <div className="space-y-2">
            {data.jobs.map((job) => (
              <div
                key={job.job_id}
                className="flex flex-wrap items-center justify-between gap-3 rounded-xl border border-border bg-secondary/45 px-3.5 py-2.5 text-xs min-w-0"
              >
                <div className="min-w-0">
                  <div className="flex flex-wrap items-center gap-2">
                    <span className="font-mono font-semibold text-primary">{job.job_id}</span>
                    <span className="rounded-md bg-card border border-border px-1.5 py-0.5 font-mono text-[11px] text-card-foreground">
                      {job.batch_kind}
                    </span>
                    {job.audit_sampled && (
                      <span className="rounded-md bg-[var(--signal-ok)]/15 px-1.5 py-0.5 text-[10px] font-medium text-[var(--signal-ok)]">
                        1% 감사 표본
                      </span>
                    )}
                  </div>
                  <div className="mt-1 text-[11px] text-muted-foreground font-mono tabular-nums truncate">
                    샤드 {job.shard_id} · 워커 {job.worker ?? "대기중"} · VRAM {job.req_vram_mb} MB ·{" "}
                    {job.updated_at}
                  </div>
                </div>
                <div className="flex items-center gap-2.5 shrink-0">
                  <JobLifecycleIndicator state={job.state} />
                  {(job.state === "queued" || job.state === "leased" || job.state === "running") && (
                    <button
                      type="button"
                      onClick={() => void handleCancel(job.job_id)}
                      aria-label={`작업 ${job.job_id} 취소`}
                      className="text-destructive hover:opacity-80"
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

      {/* Worker Connection & Configuration Portal */}
      <div className="rounded-2xl border border-border bg-card p-4 sm:p-5 space-y-4">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <h3 className="text-sm font-semibold text-card-foreground flex items-center gap-2">
            <Plug className="w-4 h-4 text-[var(--signal-ok)]" />
            워커 연결 및 설정 (원클릭 프리셋 · 즉시 연결 · CLI/TOML 생성)
          </h3>
          <span className="font-mono text-[11px] text-muted-foreground tabular-nums">
            게이트: VRAM ≥ {data.min_idle_vram_mb ?? minIdleVramMb} MB · 하트비트 주기{" "}
            {data.heartbeat_interval_sec ?? heartbeatIntervalSec}s
          </span>
        </div>

        {/* 1. Hardware / Role Presets */}
        <div className="grid grid-cols-1 md:grid-cols-3 gap-2.5">
          {WORKER_PRESETS.map((preset) => {
            const selected = activePreset === preset.id;
            return (
              <button
                key={preset.id}
                type="button"
                onClick={() => applyPreset(preset)}
                className={`text-left rounded-xl border p-3 transition ${
                  selected
                    ? "border-primary bg-primary/10 text-card-foreground"
                    : "border-border bg-secondary/45 text-muted-foreground hover:border-primary/40"
                }`}
              >
                <div className="text-xs font-semibold flex items-center justify-between gap-2 text-card-foreground">
                  <span className="truncate">{preset.label}</span>
                  {selected && (
                    <span className="rounded-full bg-primary/20 px-2 py-0.5 text-[10px] text-primary shrink-0">
                      선택됨
                    </span>
                  )}
                </div>
                <p className="mt-1 text-[11px] text-muted-foreground">{preset.desc}</p>
              </button>
            );
          })}
        </div>

        {/* 2. Policy Config + Browser Instant Heartbeat Test */}
        <div className="grid grid-cols-1 lg:grid-cols-12 gap-4">
          <form
            onSubmit={handleSavePolicy}
            className="lg:col-span-5 rounded-xl border border-border bg-secondary/45 p-3.5 space-y-3"
          >
            <div className="flex items-center justify-between gap-2">
              <h4 className="text-xs font-semibold text-card-foreground flex items-center gap-1.5">
                <Settings className="w-3.5 h-3.5 text-primary" />
                원격 워커 정책 설정
              </h4>
              {configSavedMsg && (
                <span className="text-[11px] text-[var(--signal-ok)] truncate">
                  {configSavedMsg}
                </span>
              )}
            </div>
            <div className="grid grid-cols-1 sm:grid-cols-3 gap-2.5 text-xs">
              <div>
                <label className="block text-[11px] text-muted-foreground mb-1">
                  유휴 VRAM 게이트 (MB)
                </label>
                <input
                  type="number"
                  min={0}
                  step={256}
                  value={minIdleVramMb}
                  onChange={(e) => setMinIdleVramMb(Number(e.target.value))}
                  className="w-full rounded-lg border border-input bg-card px-2.5 py-1.5 text-foreground font-mono tabular-nums"
                />
              </div>
              <div>
                <label className="block text-[11px] text-muted-foreground mb-1">
                  감사 표본 (bps, 100=1%)
                </label>
                <input
                  type="number"
                  min={0}
                  max={10000}
                  step={10}
                  value={auditSampleBps}
                  onChange={(e) => setAuditSampleBps(Number(e.target.value))}
                  className="w-full rounded-lg border border-input bg-card px-2.5 py-1.5 text-foreground font-mono tabular-nums"
                />
              </div>
              <div>
                <label className="block text-[11px] text-muted-foreground mb-1">
                  하트비트 주기 (sec)
                </label>
                <input
                  type="number"
                  min={5}
                  max={300}
                  value={heartbeatIntervalSec}
                  onChange={(e) => setHeartbeatIntervalSec(Number(e.target.value))}
                  className="w-full rounded-lg border border-input bg-card px-2.5 py-1.5 text-foreground font-mono tabular-nums"
                />
              </div>
            </div>
            <div className="text-xs">
              <div className="text-[11px] text-muted-foreground mb-1.5">
                허용 배치 유형 (allowed_job_kinds)
              </div>
              <div className="flex flex-wrap gap-2">
                {ALL_JOB_KINDS.map((jk) => (
                  <label
                    key={jk.id}
                    className="flex items-center gap-1.5 rounded-lg border border-border bg-card px-2 py-1 text-[11px] text-card-foreground cursor-pointer"
                  >
                    <input
                      type="checkbox"
                      checked={allowedKinds.includes(jk.id)}
                      onChange={() => toggleJobKind(jk.id)}
                    />
                    <span className="font-mono">{jk.label}</span>
                  </label>
                ))}
              </div>
            </div>
            <button
              type="submit"
              disabled={configBusy}
              className="w-full rounded-xl border border-primary/40 bg-primary/15 hover:bg-primary/25 py-2 text-xs font-semibold text-primary"
            >
              {configBusy ? "저장 중..." : "정책 저장"}
            </button>
          </form>

          <form
            onSubmit={handleTestHeartbeat}
            className="lg:col-span-7 rounded-xl border border-border bg-secondary/45 p-3.5 space-y-3"
          >
            <div className="flex flex-wrap items-center justify-between gap-2">
              <h4 className="text-xs font-semibold text-card-foreground flex items-center gap-1.5">
                <Activity className="w-3.5 h-3.5 text-[var(--signal-ok)]" />
                워커 연결 / 하트비트 등록 및 즉시 테스트
              </h4>
              {connectedNode && (
                <span className="inline-flex items-center gap-1 rounded-full bg-[var(--signal-ok)]/15 px-2.5 py-0.5 text-[11px] font-medium text-[var(--signal-ok)]">
                  <CheckCircle2 className="w-3.5 h-3.5" />
                  연결 확인됨 · {connectedNode.worker} (VRAM {connectedNode.vram_free_mb} MB)
                </span>
              )}
            </div>

            <div className="grid grid-cols-2 sm:grid-cols-3 gap-2.5 text-xs">
              <div>
                <label className="block text-[11px] text-muted-foreground mb-1">
                  워커 ID (worker_id)
                </label>
                <input
                  type="text"
                  value={workerId}
                  onChange={(e) => setWorkerId(e.target.value)}
                  className="w-full rounded-lg border border-input bg-card px-2.5 py-1.5 text-foreground font-mono"
                />
              </div>
              <div>
                <label className="block text-[11px] text-muted-foreground mb-1">
                  GPU 백엔드 선택
                </label>
                <select
                  value={gpuBackend}
                  onChange={(e) => {
                    const next = e.target.value as GpuBackendOption;
                    setGpuBackend(next);
                    if (next === "cpu") {
                      setGpuEnabled(false);
                    } else if (!gpuEnabled) {
                      setGpuEnabled(true);
                    }
                  }}
                  className="w-full rounded-lg border border-input bg-card px-2.5 py-1.5 text-foreground font-mono"
                >
                  {GPU_BACKEND_OPTIONS.map((opt) => (
                    <option key={opt.id} value={opt.id}>
                      {opt.label}
                    </option>
                  ))}
                </select>
              </div>
              <div>
                <label className="block text-[11px] text-muted-foreground mb-1">GPU 장치명</label>
                <input
                  type="text"
                  value={gpuName}
                  disabled={!effectiveGpuEnabled}
                  onChange={(e) => setGpuName(e.target.value)}
                  placeholder="예: NVIDIA RTX 4090"
                  className="w-full rounded-lg border border-input bg-card px-2.5 py-1.5 text-foreground disabled:opacity-50"
                />
              </div>
              <div>
                <label className="block text-[11px] text-muted-foreground mb-1">
                  여유 VRAM (MB)
                </label>
                <input
                  type="number"
                  min={0}
                  value={vramFreeMb}
                  disabled={!effectiveGpuEnabled}
                  onChange={(e) => setVramFreeMb(Number(e.target.value))}
                  className="w-full rounded-lg border border-input bg-card px-2.5 py-1.5 text-foreground font-mono tabular-nums disabled:opacity-50"
                />
              </div>
              <div>
                <label className="block text-[11px] text-muted-foreground mb-1">
                  CPU 사용률 (%)
                </label>
                <input
                  type="number"
                  min={0}
                  max={100}
                  step={0.5}
                  value={cpuPct}
                  onChange={(e) => setCpuPct(Number(e.target.value))}
                  className="w-full rounded-lg border border-input bg-card px-2.5 py-1.5 text-foreground font-mono tabular-nums"
                />
              </div>
              <div>
                <label className="block text-[11px] text-muted-foreground mb-1">
                  여유 디스크 (GB)
                </label>
                <input
                  type="number"
                  min={0}
                  step={1}
                  value={freeDiskGb}
                  onChange={(e) => setFreeDiskGb(Number(e.target.value))}
                  className="w-full rounded-lg border border-input bg-card px-2.5 py-1.5 text-foreground font-mono tabular-nums"
                />
              </div>
              <div className="flex flex-wrap items-center gap-4 pb-1 sm:col-span-3">
                <label className="flex items-center gap-2 text-[11px] text-card-foreground cursor-pointer">
                  <input
                    type="checkbox"
                    checked={effectiveGpuEnabled}
                    onChange={(e) => {
                      const checked = e.target.checked;
                      setGpuEnabled(checked);
                      if (checked && gpuBackend === "cpu") {
                        setGpuBackend("auto");
                      } else if (!checked) {
                        setGpuBackend("cpu");
                      }
                    }}
                  />
                  GPU 활성화
                </label>
                <label className="flex items-center gap-2 text-[11px] text-card-foreground cursor-pointer">
                  <input
                    type="checkbox"
                    checked={gpuBusy}
                    disabled={!effectiveGpuEnabled}
                    onChange={(e) => setGpuBusy(e.target.checked)}
                  />
                  GPU 점유중 (gpu_busy)
                </label>
              </div>
            </div>

            <button
              type="submit"
              disabled={pingBusy}
              className="w-full rounded-xl bg-primary hover:opacity-90 py-2 text-xs font-semibold text-primary-foreground"
            >
              {pingBusy ? "하트비트 전송 중..." : "지금 이 브라우저에서 워커 연결 테스트 (하트비트 전송)"}
            </button>
          </form>
        </div>

        {/* 3. One-Click Command & worker.toml Generator (Recessed OLED Stage) */}
        <div className="nr-obsidian-stage rounded-[20px] p-4 grid grid-cols-1 lg:grid-cols-12 gap-4">
          <div className="lg:col-span-5 space-y-2.5 min-w-0">
            <div className="flex items-center justify-between gap-2">
              <h4 className="text-xs font-semibold text-oled-foreground flex items-center gap-1.5">
                <Download className="w-3.5 h-3.5 text-primary" />
                worker.toml 설정 파일
              </h4>
              <div className="flex items-center gap-1.5">
                <button
                  type="button"
                  onClick={() => void copyText("toml", workerToml)}
                  className="inline-flex items-center gap-1 rounded-lg border border-oled-border bg-oled-elevated px-2 py-1 text-[11px] text-oled-foreground hover:bg-white/10"
                >
                  <Copy className="w-3 h-3" />
                  {copiedKey === "toml" ? "복사됨" : "복사"}
                </button>
                <button
                  type="button"
                  onClick={downloadWorkerToml}
                  className="inline-flex items-center gap-1 rounded-lg border border-primary/40 bg-primary/20 px-2 py-1 text-[11px] text-primary hover:bg-primary/30"
                >
                  <Download className="w-3 h-3" />
                  다운로드
                </button>
              </div>
            </div>
            <div className="text-xs">
              <label className="block text-[11px] text-oled-muted mb-1">코디네이터 서버 URL</label>
              <input
                type="text"
                value={serverUrl}
                onChange={(e) => setServerUrl(e.target.value)}
                className="w-full rounded-lg border border-oled-border bg-oled-elevated px-2.5 py-1 text-[11px] text-oled-foreground font-mono"
              />
            </div>
            <pre className="rounded-xl border border-oled-border bg-oled-elevated p-3 text-[11px] font-mono text-oled-foreground/90 overflow-x-auto leading-relaxed">
              {workerToml}
            </pre>
          </div>

          <div className="lg:col-span-7 space-y-2.5 min-w-0">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <h4 className="text-xs font-semibold text-oled-foreground flex items-center gap-1.5">
                <Terminal className="w-3.5 h-3.5 text-emerald-400" />
                원클릭 실행 커맨드
              </h4>
              <div className="flex flex-wrap items-center gap-1.5">
                <div className="flex items-center rounded-lg border border-oled-border bg-oled-elevated p-0.5">
                  <button
                    type="button"
                    onClick={() => setExecMode("script")}
                    className={`rounded-md px-2 py-0.5 text-[11px] font-medium ${
                      execMode === "script"
                        ? "bg-primary text-primary-foreground"
                        : "text-oled-muted hover:text-oled-foreground"
                    }`}
                  >
                    스크립트
                  </button>
                  <button
                    type="button"
                    onClick={() => setExecMode("binary")}
                    className={`rounded-md px-2 py-0.5 text-[11px] font-medium ${
                      execMode === "binary"
                        ? "bg-primary text-primary-foreground"
                        : "text-oled-muted hover:text-oled-foreground"
                    }`}
                  >
                    바이너리
                  </button>
                </div>
                <button
                  type="button"
                  onClick={() => setOsTab("unix")}
                  className={`rounded-lg px-2.5 py-1 text-[11px] font-medium ${
                    osTab === "unix"
                      ? "bg-white/15 text-oled-foreground"
                      : "bg-oled-elevated text-oled-muted hover:text-oled-foreground"
                  }`}
                >
                  Linux / macOS
                </button>
                <button
                  type="button"
                  onClick={() => setOsTab("windows")}
                  className={`rounded-lg px-2.5 py-1 text-[11px] font-medium ${
                    osTab === "windows"
                      ? "bg-white/15 text-oled-foreground"
                      : "bg-oled-elevated text-oled-muted hover:text-oled-foreground"
                  }`}
                >
                  Windows
                </button>
                <button
                  type="button"
                  onClick={() => void copyText("cmd", displayedCommand)}
                  className="inline-flex items-center gap-1 rounded-lg border border-oled-border bg-oled-elevated px-2 py-1 text-[11px] text-oled-foreground hover:bg-white/10"
                >
                  <Copy className="w-3 h-3" />
                  {copiedKey === "cmd" ? "복사됨" : "복사"}
                </button>
              </div>
            </div>
            <pre className="rounded-xl border border-oled-border bg-oled-elevated p-3 text-[11px] font-mono text-emerald-300 overflow-x-auto leading-relaxed whitespace-pre-wrap break-all">
              {displayedCommand}
            </pre>
            <p className="text-[11px] text-oled-muted">
              {execMode === "script"
                ? `소스 체크아웃 루트에서 ${osTab === "unix" ? "scripts/connect-worker.sh" : "scripts\\connect-worker.ps1"} 실행 시 ops/remote 자동 빌드 후 유휴 VRAM 게이트(${minIdleVramMb} MB)로 연결합니다.`
                : `즉시 하트비트 핑을 전송한 뒤 ops/remote 워커 데몬을 VRAM 게이트(${minIdleVramMb} MB), 감사 비율(${auditSampleBps} bps)로 기동합니다.`}
            </p>
          </div>
        </div>
      </div>
    </div>
  );
}

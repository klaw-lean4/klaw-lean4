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
  RefreshCw,
  Server,
  Settings,
  ShieldCheck,
  Terminal,
  XCircle,
} from "lucide-react";
import {
  cancelWorkerJob,
  enqueueWorkerJob,
  getWorkersOverview,
  sendWorkerHeartbeat,
  updateWorkerConfig,
} from "../api/client";
import type { GpuBackendOption, RemoteJob, WorkerNode, WorkersOverview } from "../types";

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

export function WorkersView() {
  const [data, setData] = useState<WorkersOverview | null>(null);
  const [shardId, setShardId] = useState("law_p01_bucket16");
  const [batchKind, setBatchKind] = useState<JobKind>("gpu_earley_batch");
  const [reqGpu, setReqGpu] = useState(true);
  const [reqVramMb, setReqVramMb] = useState(1536);
  const [busy, setBusy] = useState(false);

  // Worker Connection & Configuration state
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

  // Coordinator Policy state
  const [minIdleVramMb, setMinIdleVramMb] = useState(2048);
  const [auditSampleBps, setAuditSampleBps] = useState(100);
  const [heartbeatIntervalSec, setHeartbeatIntervalSec] = useState(30);
  const [allowedKinds, setAllowedKinds] = useState<JobKind[]>([
    "gpu_earley_batch",
    "gpu_cyk_batch",
  ]);

  // Interactive status feedback
  const [pingBusy, setPingBusy] = useState(false);
  const [connectedNode, setConnectedNode] = useState<WorkerNode | null>(null);
  const [configBusy, setConfigBusy] = useState(false);
  const [configSavedMsg, setConfigSavedMsg] = useState<string | null>(null);
  const [osTab, setOsTab] = useState<"unix" | "windows">("unix");
  const [execMode, setExecMode] = useState<"script" | "binary">("script");
  const [copiedKey, setCopiedKey] = useState<string | null>(null);

  async function refresh() {
    const res = await getWorkersOverview();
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

  useEffect(() => {
    void refresh();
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
    const resolvedBackend = !effectiveGpu ? "cpu" : gpuBackend === "auto" ? undefined : gpuBackend;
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

      {/* Worker Connection & Configuration Portal */}
      <div className="rounded-xl border border-slate-800 bg-slate-900/70 p-4 space-y-4">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <h3 className="text-sm font-semibold text-slate-200 flex items-center gap-2">
            <Plug className="w-4 h-4 text-emerald-400" />
            워커 연결 및 설정 (원클릭 프리셋 · 즉시 연결 · CLI/TOML 생성)
          </h3>
          <span className="text-[11px] text-slate-400">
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
                className={`text-left rounded-lg border p-3 transition ${
                  selected
                    ? "border-indigo-500/70 bg-indigo-500/10 text-slate-100"
                    : "border-slate-800 bg-slate-950/70 text-slate-300 hover:border-slate-700"
                }`}
              >
                <div className="text-xs font-semibold flex items-center justify-between gap-2">
                  <span>{preset.label}</span>
                  {selected && (
                    <span className="rounded bg-indigo-500/20 px-1.5 py-0.5 text-[10px] text-indigo-300">
                      선택됨
                    </span>
                  )}
                </div>
                <p className="mt-1 text-[11px] text-slate-400">{preset.desc}</p>
              </button>
            );
          })}
        </div>

        {/* 2. Policy Config + Browser Instant Heartbeat Test */}
        <div className="grid grid-cols-1 lg:grid-cols-12 gap-4">
          {/* Coordinator Policy */}
          <form
            onSubmit={handleSavePolicy}
            className="lg:col-span-5 rounded-lg border border-slate-800 bg-slate-950/70 p-3.5 space-y-3"
          >
            <div className="flex items-center justify-between">
              <h4 className="text-xs font-semibold text-slate-200 flex items-center gap-1.5">
                <Settings className="w-3.5 h-3.5 text-cyan-400" />
                원격 워커 정책 설정
              </h4>
              {configSavedMsg && (
                <span className="text-[11px] text-emerald-400">{configSavedMsg}</span>
              )}
            </div>
            <div className="grid grid-cols-1 sm:grid-cols-3 gap-2.5 text-xs">
              <div>
                <label className="block text-[11px] text-slate-400 mb-1">유휴 VRAM 게이트 (MB)</label>
                <input
                  type="number"
                  min={0}
                  step={256}
                  value={minIdleVramMb}
                  onChange={(e) => setMinIdleVramMb(Number(e.target.value))}
                  className="w-full rounded border border-slate-700 bg-slate-900 px-2.5 py-1.5 text-slate-100 font-mono"
                />
              </div>
              <div>
                <label className="block text-[11px] text-slate-400 mb-1">감사 표본 (bps, 100=1%)</label>
                <input
                  type="number"
                  min={0}
                  max={10000}
                  step={10}
                  value={auditSampleBps}
                  onChange={(e) => setAuditSampleBps(Number(e.target.value))}
                  className="w-full rounded border border-slate-700 bg-slate-900 px-2.5 py-1.5 text-slate-100 font-mono"
                />
              </div>
              <div>
                <label className="block text-[11px] text-slate-400 mb-1">하트비트 주기 (sec)</label>
                <input
                  type="number"
                  min={5}
                  max={300}
                  value={heartbeatIntervalSec}
                  onChange={(e) => setHeartbeatIntervalSec(Number(e.target.value))}
                  className="w-full rounded border border-slate-700 bg-slate-900 px-2.5 py-1.5 text-slate-100 font-mono"
                />
              </div>
            </div>
            <div className="text-xs">
              <div className="text-[11px] text-slate-400 mb-1.5">허용 배치 유형 (allowed_job_kinds)</div>
              <div className="flex flex-wrap gap-2">
                {ALL_JOB_KINDS.map((jk) => (
                  <label
                    key={jk.id}
                    className="flex items-center gap-1.5 rounded border border-slate-800 bg-slate-900 px-2 py-1 text-[11px] text-slate-300 cursor-pointer"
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
              className="w-full rounded-lg border border-cyan-500/40 bg-cyan-500/15 hover:bg-cyan-500/25 py-1.5 text-xs font-semibold text-cyan-200"
            >
              {configBusy ? "저장 중..." : "정책 저장"}
            </button>
          </form>

          {/* Instant Browser Heartbeat Test */}
          <form
            onSubmit={handleTestHeartbeat}
            className="lg:col-span-7 rounded-lg border border-slate-800 bg-slate-950/70 p-3.5 space-y-3"
          >
            <div className="flex flex-wrap items-center justify-between gap-2">
              <h4 className="text-xs font-semibold text-slate-200 flex items-center gap-1.5">
                <Activity className="w-3.5 h-3.5 text-emerald-400" />
                워커 연결 / 하트비트 등록 및 즉시 테스트
              </h4>
              {connectedNode && (
                <span className="inline-flex items-center gap-1 rounded-full bg-emerald-500/15 px-2.5 py-0.5 text-[11px] font-medium text-emerald-300">
                  <CheckCircle2 className="w-3.5 h-3.5" />
                  연결 확인됨 · {connectedNode.worker} (
                  {connectedNode.gpu_backend ? `${connectedNode.gpu_backend.toUpperCase()} · ` : ""}
                  VRAM {connectedNode.vram_free_mb} MB · CPU{" "}
                  {connectedNode.cpu_pct.toFixed(1)}%)
                </span>
              )}
            </div>

            <div className="grid grid-cols-2 sm:grid-cols-3 gap-2.5 text-xs">
              <div>
                <label className="block text-[11px] text-slate-400 mb-1">워커 ID (worker_id)</label>
                <input
                  type="text"
                  value={workerId}
                  onChange={(e) => setWorkerId(e.target.value)}
                  className="w-full rounded border border-slate-700 bg-slate-900 px-2.5 py-1.5 text-slate-100 font-mono"
                />
              </div>
              <div>
                <label className="block text-[11px] text-slate-400 mb-1">GPU 백엔드 선택</label>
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
                  className="w-full rounded border border-slate-700 bg-slate-900 px-2.5 py-1.5 text-slate-100 font-mono"
                >
                  {GPU_BACKEND_OPTIONS.map((opt) => (
                    <option key={opt.id} value={opt.id}>
                      {opt.label}
                    </option>
                  ))}
                </select>
              </div>
              <div>
                <label className="block text-[11px] text-slate-400 mb-1">GPU 장치명</label>
                <input
                  type="text"
                  value={gpuName}
                  disabled={!effectiveGpuEnabled}
                  onChange={(e) => setGpuName(e.target.value)}
                  placeholder="예: NVIDIA RTX 4090"
                  className="w-full rounded border border-slate-700 bg-slate-900 px-2.5 py-1.5 text-slate-100 disabled:opacity-50"
                />
              </div>
              <div>
                <label className="block text-[11px] text-slate-400 mb-1">여유 VRAM (MB)</label>
                <input
                  type="number"
                  min={0}
                  value={vramFreeMb}
                  disabled={!effectiveGpuEnabled}
                  onChange={(e) => setVramFreeMb(Number(e.target.value))}
                  className="w-full rounded border border-slate-700 bg-slate-900 px-2.5 py-1.5 text-slate-100 font-mono disabled:opacity-50"
                />
              </div>
              <div>
                <label className="block text-[11px] text-slate-400 mb-1">CPU 사용률 (%)</label>
                <input
                  type="number"
                  min={0}
                  max={100}
                  step={0.5}
                  value={cpuPct}
                  onChange={(e) => setCpuPct(Number(e.target.value))}
                  className="w-full rounded border border-slate-700 bg-slate-900 px-2.5 py-1.5 text-slate-100 font-mono"
                />
              </div>
              <div>
                <label className="block text-[11px] text-slate-400 mb-1">여유 디스크 (GB)</label>
                <input
                  type="number"
                  min={0}
                  step={1}
                  value={freeDiskGb}
                  onChange={(e) => setFreeDiskGb(Number(e.target.value))}
                  className="w-full rounded border border-slate-700 bg-slate-900 px-2.5 py-1.5 text-slate-100 font-mono"
                />
              </div>
              <div className="flex flex-col justify-end gap-1.5 pb-1 sm:col-span-3">
                <div className="flex flex-wrap items-center gap-4">
                  <label className="flex items-center gap-2 text-[11px] text-slate-300 cursor-pointer">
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
                  <label className="flex items-center gap-2 text-[11px] text-slate-300 cursor-pointer">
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
            </div>

            <button
              type="submit"
              disabled={pingBusy}
              className="w-full rounded-lg bg-emerald-600 hover:bg-emerald-500 py-2 text-xs font-semibold text-white"
            >
              {pingBusy ? "하트비트 전송 중..." : "지금 이 브라우저에서 워커 연결 테스트 (하트비트 전송)"}
            </button>
          </form>
        </div>

        {/* 3. One-Click Command & worker.toml Generator */}
        <div className="grid grid-cols-1 lg:grid-cols-12 gap-4">
          <div className="lg:col-span-5 rounded-lg border border-slate-800 bg-slate-950/70 p-3.5 space-y-2.5">
            <div className="flex items-center justify-between gap-2">
              <h4 className="text-xs font-semibold text-slate-200 flex items-center gap-1.5">
                <Download className="w-3.5 h-3.5 text-indigo-400" />
                worker.toml 설정 파일
              </h4>
              <div className="flex items-center gap-1.5">
                <button
                  type="button"
                  onClick={() => void copyText("toml", workerToml)}
                  className="inline-flex items-center gap-1 rounded border border-slate-700 bg-slate-900 px-2 py-1 text-[11px] text-slate-300 hover:bg-slate-800"
                >
                  <Copy className="w-3 h-3" />
                  {copiedKey === "toml" ? "복사됨" : "복사"}
                </button>
                <button
                  type="button"
                  onClick={downloadWorkerToml}
                  className="inline-flex items-center gap-1 rounded border border-indigo-500/40 bg-indigo-500/15 px-2 py-1 text-[11px] text-indigo-200 hover:bg-indigo-500/25"
                >
                  <Download className="w-3 h-3" />
                  worker.toml 다운로드
                </button>
              </div>
            </div>
            <div className="text-xs">
              <label className="block text-[11px] text-slate-400 mb-1">코디네이터 서버 URL</label>
              <input
                type="text"
                value={serverUrl}
                onChange={(e) => setServerUrl(e.target.value)}
                className="w-full rounded border border-slate-700 bg-slate-900 px-2.5 py-1 text-[11px] text-slate-100 font-mono"
              />
            </div>
            <pre className="rounded border border-slate-800 bg-slate-900/90 p-2.5 text-[11px] font-mono text-slate-300 overflow-x-auto leading-relaxed">
              {workerToml}
            </pre>
          </div>

          <div className="lg:col-span-7 rounded-lg border border-slate-800 bg-slate-950/70 p-3.5 space-y-2.5">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <h4 className="text-xs font-semibold text-slate-200 flex items-center gap-1.5">
                <Terminal className="w-3.5 h-3.5 text-emerald-400" />
                원클릭 실행 커맨드 (터미널 붙여넣기)
              </h4>
              <div className="flex flex-wrap items-center gap-1.5">
                <div className="flex items-center rounded border border-slate-800 bg-slate-900 p-0.5">
                  <button
                    type="button"
                    onClick={() => setExecMode("script")}
                    className={`rounded px-2 py-0.5 text-[11px] font-medium ${
                      execMode === "script"
                        ? "bg-emerald-600 text-white"
                        : "text-slate-400 hover:text-slate-200"
                    }`}
                  >
                    스크립트 (소스)
                  </button>
                  <button
                    type="button"
                    onClick={() => setExecMode("binary")}
                    className={`rounded px-2 py-0.5 text-[11px] font-medium ${
                      execMode === "binary"
                        ? "bg-emerald-600 text-white"
                        : "text-slate-400 hover:text-slate-200"
                    }`}
                  >
                    바이너리
                  </button>
                </div>
                <button
                  type="button"
                  onClick={() => setOsTab("unix")}
                  className={`rounded px-2.5 py-1 text-[11px] font-medium ${
                    osTab === "unix"
                      ? "bg-indigo-600 text-white"
                      : "bg-slate-900 text-slate-400 hover:text-slate-200"
                  }`}
                >
                  Linux / macOS (bash)
                </button>
                <button
                  type="button"
                  onClick={() => setOsTab("windows")}
                  className={`rounded px-2.5 py-1 text-[11px] font-medium ${
                    osTab === "windows"
                      ? "bg-indigo-600 text-white"
                      : "bg-slate-900 text-slate-400 hover:text-slate-200"
                  }`}
                >
                  Windows (PowerShell)
                </button>
                <button
                  type="button"
                  onClick={() => void copyText("cmd", displayedCommand)}
                  className="inline-flex items-center gap-1 rounded border border-slate-700 bg-slate-900 px-2 py-1 text-[11px] text-slate-300 hover:bg-slate-800"
                >
                  <Copy className="w-3 h-3" />
                  {copiedKey === "cmd" ? "복사됨" : "복사"}
                </button>
              </div>
            </div>
            <pre className="rounded border border-slate-800 bg-slate-900/90 p-3 text-[11px] font-mono text-emerald-200/90 overflow-x-auto leading-relaxed whitespace-pre-wrap break-all">
              {displayedCommand}
            </pre>
            <p className="text-[11px] text-slate-400">
              {execMode === "script" ? (
                <>
                  소스 체크아웃 루트에서{" "}
                  <span className="font-mono text-slate-300">
                    {osTab === "unix" ? "scripts/connect-worker.sh" : "scripts\\connect-worker.ps1"}
                  </span>
                  를 실행하면 <span className="font-mono text-slate-300">ops/remote</span>를 자동 빌드한 뒤
                  유휴 VRAM 게이트({minIdleVramMb} MB)로 연결합니다. 내려받은{" "}
                  <span className="font-mono text-slate-300">worker.toml</span>을 쓰려면{" "}
                  <span className="font-mono text-slate-300">--config ./worker.toml</span>을 넘기세요.
                </>
              ) : (
                <>
                  위 명령은 즉시 하트비트 핑을 전송한 뒤{" "}
                  <span className="font-mono text-slate-300">ops/remote</span> 워커 데몬을 설정된 유휴 VRAM
                  게이트({minIdleVramMb} MB)와 감사 비율({auditSampleBps} bps)로 기동합니다.
                </>
              )}
            </p>
          </div>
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
                      ? `GPU 점유중${node.gpu_backend ? ` (${node.gpu_backend.toUpperCase()})` : ""}`
                      : `${node.gpu_backend ? `[${node.gpu_backend.toUpperCase()}] ` : ""}${node.gpu_name ? `${node.gpu_name} · ` : ""}VRAM ${node.vram_free_mb} MB`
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

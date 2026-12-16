import { useEffect, useState } from "react";
import {
  Activity, CheckCircle2, Copy, Cpu, Download, HardDrive,
  Play, Plug, RefreshCw, Server, Settings, ShieldCheck, Terminal, XCircle,
} from "lucide-react";
import {
  cancelWorkerJob, enqueueWorkerJob, getWorkersOverview, sendWorkerHeartbeat, updateWorkerConfig,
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
  id: string; label: string; desc: string; workerId: string; gpu: boolean;
  gpuBackend: GpuBackendOption; gpuName: string; gpuBusy: boolean; vramFreeMb: number;
  minIdleVramMb: number; auditSampleBps: number; heartbeatIntervalSec: number; allowedKinds: JobKind[];
}

const WORKER_PRESETS: WorkerPreset[] = [
  {
    id: "laptop-idle-gpu", label: "로컬 노트북 유휴 GPU (VRAM 2048MB)",
    desc: "화면 미사용·유휴 VRAM 2048MB 이상일 때만 GPU 배치 수용",
    workerId: "laptop-gpu-node-01", gpu: true, gpuBackend: "auto", gpuName: "NVIDIA RTX 4060 Laptop",
    gpuBusy: false, vramFreeMb: 4096, minIdleVramMb: 2048, auditSampleBps: 100, heartbeatIntervalSec: 30,
    allowedKinds: ["gpu_earley_batch", "gpu_cyk_batch"],
  },
  {
    id: "dedicated-gpu", label: "전용 GPU 노드 (상시 가동)",
    desc: "고정 워크스테이션·서버용 상시 가동 및 전 배치 유형 허용",
    workerId: "dedicated-gpu-node-01", gpu: true, gpuBackend: "auto", gpuName: "NVIDIA RTX 4090",
    gpuBusy: false, vramFreeMb: 16384, minIdleVramMb: 4096, auditSampleBps: 100, heartbeatIntervalSec: 15,
    allowedKinds: ["gpu_earley_batch", "gpu_cyk_batch", "gpu_norm_sat_batch", "shard_verify"],
  },
  {
    id: "cpu-shard-verify", label: "CPU 샤드 검증 전용",
    desc: "GPU 없이 Lean 샤드 검증(shard_verify)만 안정적으로 처리",
    workerId: "cpu-verify-node-01", gpu: false, gpuBackend: "cpu", gpuName: "",
    gpuBusy: false, vramFreeMb: 0, minIdleVramMb: 0, auditSampleBps: 100, heartbeatIntervalSec: 30,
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
  const [activePreset, setActivePreset] = useState<string>("laptop-idle-gpu");
  const [serverUrl, setServerUrl] = useState<string>(() => typeof window !== "undefined" ? window.location.origin : "http://127.0.0.1:18088");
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
  const [allowedKinds, setAllowedKinds] = useState<JobKind[]>(["gpu_earley_batch", "gpu_cyk_batch"]);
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
    if (typeof res.min_idle_vram_mb === "number") setMinIdleVramMb(res.min_idle_vram_mb);
    if (typeof res.heartbeat_interval_sec === "number") setHeartbeatIntervalSec(res.heartbeat_interval_sec);
    if (typeof res.audit_sample_bps === "number") setAuditSampleBps(res.audit_sample_bps);
  }
  useEffect(() => { void refresh(); }, []);

  function applyPreset(preset: WorkerPreset) {
    setActivePreset(preset.id); setWorkerId(preset.workerId); setGpuEnabled(preset.gpu);
    setGpuBackend(preset.gpuBackend); setGpuName(preset.gpuName); setGpuBusy(preset.gpuBusy);
    setVramFreeMb(preset.vramFreeMb); setMinIdleVramMb(preset.minIdleVramMb);
    setAuditSampleBps(preset.auditSampleBps); setHeartbeatIntervalSec(preset.heartbeatIntervalSec);
    setAllowedKinds(preset.allowedKinds); setConfigSavedMsg(null);
  }

  function toggleJobKind(kind: JobKind) {
    setAllowedKinds((prev) => prev.includes(kind) ? (prev.length > 1 ? prev.filter((k) => k !== kind) : prev) : [...prev, kind]);
  }

  async function handleSavePolicy(e: React.FormEvent) {
    e.preventDefault(); setConfigBusy(true); setConfigSavedMsg(null);
    try {
      const res = await updateWorkerConfig({ min_idle_vram_mb: minIdleVramMb, heartbeat_interval_sec: heartbeatIntervalSec, audit_sample_bps: auditSampleBps });
      if (res.ok) {
        setConfigSavedMsg("저장됨 (VRAM ≥ " + res.min_idle_vram_mb + "MB · 감사 " + (res.audit_sample_bps / 100).toFixed(2) + "% · 주기 " + res.heartbeat_interval_sec + "s)");
        await refresh();
      }
    } finally { setConfigBusy(false); }
  }

  async function handleTestHeartbeat(e: React.FormEvent) {
    e.preventDefault(); if (!workerId.trim()) return;
    const effectiveGpu = gpuEnabled && gpuBackend !== "cpu";
    const resolvedBackend = !effectiveGpu ? "cpu" : gpuBackend === "auto" ? undefined : gpuBackend;
    setPingBusy(true);
    try {
      const res = await sendWorkerHeartbeat({
        worker_id: workerId.trim(), gpu: effectiveGpu,
        gpu_name: effectiveGpu && gpuName.trim() ? gpuName.trim() : undefined,
        gpu_backend: resolvedBackend, gpu_busy: effectiveGpu ? gpuBusy : false,
        vram_free_mb: effectiveGpu ? vramFreeMb : 0, cpu_pct: cpuPct, free_disk_gb: freeDiskGb,
      });
      if (res.ok) { setConnectedNode(res.node); await refresh(); }
    } finally { setPingBusy(false); }
  }

  async function copyText(key: string, text: string) {
    try { await navigator.clipboard.writeText(text); setCopiedKey(key); setTimeout(() => setCopiedKey((p) => (p === key ? null : p)), 1800); } catch {}
  }

  const trimmedServerUrl = (serverUrl.trim() || "http://127.0.0.1:18088").replace(/\/+$/, "");
  const trimmedWorkerId = workerId.trim() || "worker-node-01";
  const effectiveGpuEnabled = gpuEnabled && gpuBackend !== "cpu";
  const selectedBackendForCli: GpuBackendOption = effectiveGpuEnabled ? gpuBackend : "cpu";
  const resolvedHeartbeatBackend = !effectiveGpuEnabled ? "cpu" : gpuBackend === "auto" ? undefined : gpuBackend;

  const workerToml = [
    "# Klaw Remote Worker Configuration (ops/remote)",
    "server_url = \"" + trimmedServerUrl + "\"",
    "worker_id = \"" + trimmedWorkerId + "\"",
    "heartbeat_interval_sec = " + heartbeatIntervalSec,
    "min_idle_vram_mb = " + minIdleVramMb,
    "audit_sample_bps = " + auditSampleBps,
    "gpu_enabled = " + effectiveGpuEnabled,
    "gpu_backend = \"" + selectedBackendForCli + "\"",
    ...(effectiveGpuEnabled && gpuName.trim() ? ["gpu_name = \"" + gpuName.trim() + "\""] : []),
    "allowed_job_kinds = [" + allowedKinds.map((k) => "\"" + k + "\"").join(", ") + "]",
  ].join("\n");

  const workerConnectFlags = [
    "--server \"" + trimmedServerUrl + "\"", "--worker-id \"" + trimmedWorkerId + "\"",
    "--min-idle-vram-mb " + minIdleVramMb, "--heartbeat-sec " + heartbeatIntervalSec,
    "--audit-bps " + auditSampleBps, "--kinds \"" + allowedKinds.join(",") + "\"",
    "--gpu " + effectiveGpuEnabled, "--gpu-backend " + selectedBackendForCli,
    ...(effectiveGpuEnabled && gpuName.trim() ? ["--gpu-name \"" + gpuName.trim() + "\""] : []),
    ...(effectiveGpuEnabled ? ["--vram-free-mb " + vramFreeMb, "--gpu-busy " + gpuBusy] : []),
    "--cpu-pct " + cpuPct, "--free-disk-gb " + freeDiskGb,
  ].join(" ");

  const unixHeartbeatJson = JSON.stringify({
    worker_id: trimmedWorkerId, gpu: effectiveGpuEnabled,
    ...(resolvedHeartbeatBackend ? { gpu_backend: resolvedHeartbeatBackend } : {}),
    gpu_busy: effectiveGpuEnabled ? gpuBusy : false,
    vram_free_mb: effectiveGpuEnabled ? vramFreeMb : 0, cpu_pct: cpuPct, free_disk_gb: freeDiskGb,
  });
  const unixCommand = ["curl -sS -X POST \"" + trimmedServerUrl + "/v1/workers/heartbeat\" \\", "  -H \"Content-Type: application/json\" \\", "  -d '" + unixHeartbeatJson + "' && \\", "klaw-remote worker connect " + workerConnectFlags].join("\n");
  const windowsBackendField = resolvedHeartbeatBackend ? " gpu_backend = \"" + resolvedHeartbeatBackend + "\";" : "";
  const windowsCommand = ["$body = @{ worker_id = \"" + trimmedWorkerId + "\"; gpu = $" + effectiveGpuEnabled + ";" + windowsBackendField + " gpu_busy = $" + (effectiveGpuEnabled ? gpuBusy : false) + "; vram_free_mb = " + (effectiveGpuEnabled ? vramFreeMb : 0) + "; cpu_pct = " + cpuPct + "; free_disk_gb = " + freeDiskGb + " } | ConvertTo-Json", "Invoke-RestMethod -Method Post -Uri \"" + trimmedServerUrl + "/v1/workers/heartbeat\" -ContentType \"application/json\" -Body $body", "klaw-remote.exe worker connect " + workerConnectFlags].join("\n");
  const scriptConnectFlags = ["--server \"" + trimmedServerUrl + "\"", "--worker-id \"" + trimmedWorkerId + "\"", "--gpu-backend " + (effectiveGpuEnabled ? gpuBackend : "cpu"), "--min-idle-vram-mb " + minIdleVramMb, "--heartbeat-sec " + heartbeatIntervalSec].join(" ");
  const displayedCommand = execMode === "script" ? (osTab === "unix" ? "bash scripts/connect-worker.sh " + scriptConnectFlags : "powershell -ExecutionPolicy Bypass -File scripts\\connect-worker.ps1 " + scriptConnectFlags) : (osTab === "unix" ? unixCommand : windowsCommand);

  function downloadWorkerToml() {
    const blob = new Blob([workerToml + "\n"], { type: "text/plain;charset=utf-8" });
    const url = URL.createObjectURL(blob);
    const a = document.createElement("a"); a.href = url; a.download = "worker.toml";
    document.body.appendChild(a); a.click(); document.body.removeChild(a); URL.revokeObjectURL(url);
  }

  async function handleEnqueue(e: React.FormEvent) {
    e.preventDefault(); if (!shardId.trim()) return; setBusy(true);
    try { const job = await enqueueWorkerJob(shardId.trim(), batchKind, reqGpu, reqVramMb); setData((prev) => (prev ? { ...prev, jobs: [job, ...prev.jobs] } : prev)); } finally { setBusy(false); }
  }
  async function handleCancel(jobId: string) {
    if (await cancelWorkerJob(jobId)) setData((prev) => prev ? { ...prev, jobs: prev.jobs.map((j) => (j.job_id === jobId ? { ...j, state: "cancelled" } : j)) } : prev);
  }

  const onlineCount = data?.nodes.filter((n) => n.online).length ?? 0;
  const totalNodes = data?.nodes.length ?? 0;
  const totalFreeVram = data?.nodes.reduce((acc, n) => acc + (n.online && n.gpu ? n.vram_free_mb : 0), 0) ?? 0;
  const activeJobsCount = data?.jobs.filter((j) => j.state === "queued" || j.state === "leased").length ?? 0;
  return (
    <div className="space-y-5">
      {/* 1. Recessed OLED Telemetry Summary */}
      <section className="nr-obsidian-stage rounded-3xl border border-oled-border p-5 sm:p-6 text-oled-foreground space-y-4">
        <div className="flex flex-wrap items-center justify-between gap-3">
          <div className="flex items-center gap-2.5 min-w-0">
            <Server className="size-4 text-primary shrink-0" />
            <h2 className="font-display text-base sm:text-lg font-semibold text-oled-foreground truncate">
              원격 워커 · GPU 배치 오케스트레이션
            </h2>
            <HelpHint text="원격 GPU/CPU 노드의 유휴 VRAM 게이트, 1% 결정성 감사, 배치 작업 큐를 통합 제어합니다." />
          </div>
          <button
            type="button"
            onClick={() => void refresh()}
            className="inline-flex items-center gap-1.5 rounded-full border border-oled-border bg-oled-elevated px-3 py-1.5 text-xs font-medium text-oled-foreground hover:border-primary/50"
          >
            <RefreshCw className="size-3.5" />
            <span>새로고침</span>
          </button>
        </div>

        <div className="grid grid-cols-2 lg:grid-cols-4 gap-3">
          <div className="rounded-2xl border border-oled-border bg-oled-elevated p-3.5">
            <div className="text-[11px] font-mono text-oled-muted">활성 워커</div>
            <div className="mt-1 text-xl font-mono font-semibold tabular-nums text-oled-foreground">
              {onlineCount} <span className="text-xs font-normal text-oled-muted">/ {totalNodes}</span>
            </div>
          </div>
          <div className="rounded-2xl border border-oled-border bg-oled-elevated p-3.5">
            <div className="text-[11px] font-mono text-oled-muted">가용 GPU VRAM</div>
            <div className="mt-1 text-xl font-mono font-semibold tabular-nums text-emerald-300">
              {totalFreeVram.toLocaleString()} <span className="text-xs font-normal text-oled-muted">MB</span>
            </div>
          </div>
          <div className="rounded-2xl border border-oled-border bg-oled-elevated p-3.5">
            <div className="text-[11px] font-mono text-oled-muted">대기 · 임대 배치</div>
            <div className="mt-1 text-xl font-mono font-semibold tabular-nums text-primary">
              {activeJobsCount} <span className="text-xs font-normal text-oled-muted">건</span>
            </div>
          </div>
          <div className="rounded-2xl border border-oled-border bg-oled-elevated p-3.5">
            <div className="text-[11px] font-mono text-oled-muted">결정성 불일치 · 감사</div>
            <div className="mt-1 text-xl font-mono font-semibold tabular-nums text-oled-foreground">
              {data?.determinism_failures ?? 0}{" "}
              <span className="text-xs font-normal text-oled-muted">
                ({((data?.audit_sample_bps ?? auditSampleBps) / 100).toFixed(2)}%)
              </span>
            </div>
          </div>
        </div>
      </section>

      {/* 2. Presets, Policy, Hardware Config & CLI Generator */}
      <section className="rounded-2xl border border-border bg-card p-5 space-y-5">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <h3 className="text-sm font-semibold text-foreground flex items-center gap-2">
            <Plug className="size-4 text-primary shrink-0" />
            <span>워커 연결 프로파일 · 코디네이터 정책</span>
          </h3>
          {connectedNode && (
            <span className="inline-flex items-center gap-1.5 rounded-full border border-signal-ok/30 bg-signal-ok/10 px-2.5 py-1 text-[11px] font-medium text-signal-ok">
              <CheckCircle2 className="size-3.5" />
              <span>{connectedNode.worker} 하트비트 연결됨</span>
            </span>
          )}
        </div>

        <div className="grid grid-cols-1 md:grid-cols-3 gap-3">
          {WORKER_PRESETS.map((preset) => {
            const selected = activePreset === preset.id;
            return (
              <button
                key={preset.id}
                type="button"
                onClick={() => applyPreset(preset)}
                className={
                  "rounded-xl border p-3.5 text-left transition-colors min-w-0 overflow-hidden " +
                  (selected
                    ? "border-primary bg-primary/10 ring-1 ring-inset ring-primary/30"
                    : "border-border bg-background/70 hover:bg-secondary/70")
                }
              >
                <div className="text-xs font-semibold text-foreground truncate">{preset.label}</div>
                <p className="mt-1 text-[11px] text-muted-foreground leading-relaxed line-clamp-2">
                  {preset.desc}
                </p>
              </button>
            );
          })}
        </div>

        <div className="grid grid-cols-1 lg:grid-cols-12 gap-5">
          <form
            onSubmit={handleSavePolicy}
            className="lg:col-span-5 rounded-xl border border-border bg-background/70 p-4 space-y-3"
          >
            <div className="flex items-center justify-between gap-2">
              <h4 className="text-xs font-semibold text-foreground flex items-center gap-1.5">
                <Settings className="size-3.5 text-primary" />
                <span>코디네이터 정책</span>
              </h4>
              {configSavedMsg && (
                <span className="text-[11px] font-medium text-signal-ok truncate max-w-[200px]">
                  {configSavedMsg}
                </span>
              )}
            </div>

            <div className="grid grid-cols-3 gap-2 text-xs">
              <div>
                <label className="block text-[11px] text-muted-foreground mb-1">유휴 VRAM (MB)</label>
                <input
                  type="number"
                  value={minIdleVramMb}
                  onChange={(e) => setMinIdleVramMb(Number(e.target.value))}
                  className="w-full rounded-lg border border-input bg-card px-2.5 py-1.5 font-mono tabular-nums text-foreground focus:border-primary focus:outline-none"
                />
              </div>
              <div>
                <label className="block text-[11px] text-muted-foreground mb-1">감사 비율 (bps)</label>
                <input
                  type="number"
                  value={auditSampleBps}
                  onChange={(e) => setAuditSampleBps(Number(e.target.value))}
                  className="w-full rounded-lg border border-input bg-card px-2.5 py-1.5 font-mono tabular-nums text-foreground focus:border-primary focus:outline-none"
                />
              </div>
              <div>
                <label className="block text-[11px] text-muted-foreground mb-1">주기 (sec)</label>
                <input
                  type="number"
                  value={heartbeatIntervalSec}
                  onChange={(e) => setHeartbeatIntervalSec(Number(e.target.value))}
                  className="w-full rounded-lg border border-input bg-card px-2.5 py-1.5 font-mono tabular-nums text-foreground focus:border-primary focus:outline-none"
                />
              </div>
            </div>

            <div className="text-xs">
              <div className="text-[11px] text-muted-foreground mb-1.5">허용 배치 유형 (allowed_job_kinds)</div>
              <div className="flex flex-wrap gap-1.5">
                {ALL_JOB_KINDS.map((jk) => (
                  <label
                    key={jk.id}
                    className="flex items-center gap-1.5 rounded-lg border border-border bg-card px-2 py-1 text-[11px] text-foreground cursor-pointer"
                  >
                    <input
                      type="checkbox"
                      checked={allowedKinds.includes(jk.id)}
                      onChange={() => toggleJobKind(jk.id)}
                      className="accent-primary"
                    />
                    <span className="font-mono">{jk.label}</span>
                  </label>
                ))}
              </div>
            </div>

            <button
              type="submit"
              disabled={configBusy}
              className="w-full rounded-full border border-border bg-secondary hover:bg-accent py-2 text-xs font-semibold text-foreground"
            >
              {configBusy ? "저장 중..." : "코디네이터 정책 저장"}
            </button>
          </form>

          <form
            onSubmit={handleTestHeartbeat}
            className="lg:col-span-7 rounded-xl border border-border bg-background/70 p-4 space-y-3"
          >
            <h4 className="text-xs font-semibold text-foreground flex items-center gap-1.5">
              <Cpu className="size-3.5 text-primary" />
              <span>워커 하드웨어 및 백엔드 구성</span>
            </h4>

            <div className="grid grid-cols-1 sm:grid-cols-3 gap-2.5 text-xs">
              <div>
                <label className="block text-[11px] text-muted-foreground mb-1">워커 ID (worker_id)</label>
                <input
                  type="text"
                  value={workerId}
                  onChange={(e) => setWorkerId(e.target.value)}
                  className="w-full rounded-lg border border-input bg-card px-2.5 py-1.5 font-mono text-foreground focus:border-primary focus:outline-none"
                />
              </div>
              <div>
                <label className="block text-[11px] text-muted-foreground mb-1">GPU 백엔드 선택</label>
                <select
                  value={gpuBackend}
                  onChange={(e) => {
                    const next = e.target.value as GpuBackendOption;
                    setGpuBackend(next);
                    if (next === "cpu") setGpuEnabled(false);
                    else if (!gpuEnabled) setGpuEnabled(true);
                  }}
                  className="w-full min-w-0 rounded-lg border border-input bg-card px-2.5 py-1.5 font-mono text-foreground focus:border-primary focus:outline-none truncate"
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
                  className="w-full rounded-lg border border-input bg-card px-2.5 py-1.5 text-foreground disabled:opacity-45 focus:border-primary focus:outline-none"
                />
              </div>
            </div>

            <div className="grid grid-cols-2 sm:grid-cols-4 gap-2.5 text-xs">
              <div>
                <label className="block text-[11px] text-muted-foreground mb-1">여유 VRAM (MB)</label>
                <input
                  type="number"
                  value={vramFreeMb}
                  disabled={!effectiveGpuEnabled}
                  onChange={(e) => setVramFreeMb(Number(e.target.value))}
                  className="w-full rounded-lg border border-input bg-card px-2.5 py-1.5 font-mono tabular-nums text-foreground disabled:opacity-45"
                />
              </div>
              <div>
                <label className="block text-[11px] text-muted-foreground mb-1">CPU (%)</label>
                <input
                  type="number"
                  step="0.1"
                  value={cpuPct}
                  onChange={(e) => setCpuPct(Number(e.target.value))}
                  className="w-full rounded-lg border border-input bg-card px-2.5 py-1.5 font-mono tabular-nums text-foreground"
                />
              </div>
              <div>
                <label className="block text-[11px] text-muted-foreground mb-1">여유 디스크 (GB)</label>
                <input
                  type="number"
                  step="1"
                  value={freeDiskGb}
                  onChange={(e) => setFreeDiskGb(Number(e.target.value))}
                  className="w-full rounded-lg border border-input bg-card px-2.5 py-1.5 font-mono tabular-nums text-foreground"
                />
              </div>
              <div>
                <label className="block text-[11px] text-muted-foreground mb-1">코디네이터 URL</label>
                <input
                  type="text"
                  value={serverUrl}
                  onChange={(e) => setServerUrl(e.target.value)}
                  className="w-full rounded-lg border border-input bg-card px-2.5 py-1.5 font-mono text-foreground"
                />
              </div>
            </div>

            <div className="flex flex-wrap items-center justify-between gap-3 pt-1">
              <div className="flex flex-wrap items-center gap-4 text-xs">
                <label className="flex items-center gap-1.5 text-foreground cursor-pointer">
                  <input
                    type="checkbox"
                    checked={effectiveGpuEnabled}
                    onChange={(e) => {
                      const checked = e.target.checked;
                      setGpuEnabled(checked);
                      if (checked && gpuBackend === "cpu") setGpuBackend("auto");
                      else if (!checked) setGpuBackend("cpu");
                    }}
                    className="accent-primary"
                  />
                  <span>GPU 활성화</span>
                </label>
                <label className="flex items-center gap-1.5 text-foreground cursor-pointer">
                  <input
                    type="checkbox"
                    checked={gpuBusy}
                    disabled={!effectiveGpuEnabled}
                    onChange={(e) => setGpuBusy(e.target.checked)}
                    className="accent-primary"
                  />
                  <span>GPU 점유중 (gpu_busy)</span>
                </label>
              </div>

              <button
                type="submit"
                disabled={pingBusy}
                className="rounded-full bg-primary hover:opacity-90 disabled:opacity-45 px-4 py-1.5 text-xs font-semibold text-primary-foreground"
              >
                {pingBusy ? "하트비트 전송 중..." : "브라우저 워커 연결 테스트"}
              </button>
            </div>
          </form>
        </div>

        <div className="grid grid-cols-1 lg:grid-cols-12 gap-4">
          <div className="lg:col-span-5 rounded-2xl border border-oled-border bg-oled p-4 text-oled-foreground space-y-2.5 min-w-0">
            <div className="flex items-center justify-between gap-2">
              <h4 className="text-xs font-semibold flex items-center gap-1.5">
                <Download className="size-3.5 text-primary" />
                <span>worker.toml 설정 파일</span>
              </h4>
              <div className="flex items-center gap-1.5">
                <button
                  type="button"
                  onClick={() => void copyText("toml", workerToml)}
                  className="inline-flex items-center gap-1 rounded-full border border-oled-border bg-oled-elevated px-2.5 py-1 text-[11px] text-oled-foreground hover:border-primary/50"
                >
                  <Copy className="size-3" />
                  <span>{copiedKey === "toml" ? "복사됨" : "복사"}</span>
                </button>
                <button
                  type="button"
                  onClick={downloadWorkerToml}
                  className="inline-flex items-center gap-1 rounded-full bg-primary px-2.5 py-1 text-[11px] font-medium text-primary-foreground hover:opacity-90"
                >
                  <Download className="size-3" />
                  <span>다운로드</span>
                </button>
              </div>
            </div>
            <pre className="rounded-xl border border-oled-border bg-oled-elevated p-3 text-[11px] font-mono text-oled-foreground overflow-x-auto leading-relaxed">
              {workerToml}
            </pre>
          </div>

          <div className="lg:col-span-7 rounded-2xl border border-oled-border bg-oled p-4 text-oled-foreground space-y-2.5 min-w-0">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <h4 className="text-xs font-semibold flex items-center gap-1.5">
                <Terminal className="size-3.5 text-emerald-400" />
                <span>원클릭 실행 커맨드</span>
              </h4>
              <div className="flex flex-wrap items-center gap-1.5">
                <button
                  type="button"
                  onClick={() => setOsTab("unix")}
                  className={"rounded-full px-2.5 py-1 text-[11px] font-medium border " + (osTab === "unix" ? "border-primary bg-primary text-primary-foreground" : "border-oled-border bg-oled-elevated text-oled-muted")}
                >
                  Linux / macOS
                </button>
                <button
                  type="button"
                  onClick={() => setOsTab("windows")}
                  className={"rounded-full px-2.5 py-1 text-[11px] font-medium border " + (osTab === "windows" ? "border-primary bg-primary text-primary-foreground" : "border-oled-border bg-oled-elevated text-oled-muted")}
                >
                  Windows PS
                </button>
                <button
                  type="button"
                  onClick={() => setExecMode((m) => (m === "script" ? "binary" : "script"))}
                  className="rounded-full border border-oled-border bg-oled-elevated px-2.5 py-1 text-[11px] font-mono text-oled-muted hover:text-oled-foreground"
                >
                  {execMode === "script" ? "스크립트" : "바이너리"}
                </button>
                <button
                  type="button"
                  onClick={() => void copyText("cli", displayedCommand)}
                  className="inline-flex items-center gap-1 rounded-full border border-oled-border bg-oled-elevated px-2.5 py-1 text-[11px] text-oled-foreground hover:border-primary/50"
                >
                  <Copy className="size-3" />
                  <span>{copiedKey === "cli" ? "복사됨" : "복사"}</span>
                </button>
              </div>
            </div>
            <pre className="rounded-xl border border-oled-border bg-oled-elevated p-3 text-[11px] font-mono text-emerald-300 overflow-x-auto leading-relaxed whitespace-pre-wrap break-all">
              {displayedCommand}
            </pre>
          </div>
        </div>
      </section>

      {/* 3. Connected Worker Nodes & Batch Job Queue */}
      <div className="grid grid-cols-1 lg:grid-cols-12 gap-5 items-start">
        <section className="lg:col-span-6 rounded-2xl border border-border bg-card p-5 space-y-3 min-w-0">
          <div className="flex items-center justify-between gap-2">
            <h3 className="text-sm font-semibold text-foreground flex items-center gap-2">
              <Activity className="size-4 text-primary shrink-0" />
              <span>연결된 워커 노드</span>
            </h3>
            <span className="font-mono text-xs tabular-nums text-muted-foreground">
              {totalNodes}대
            </span>
          </div>

          <div className="space-y-2.5">
            {(data?.nodes ?? []).map((node) => (
              <div
                key={node.worker}
                className="rounded-xl border border-border bg-background/70 p-3.5 space-y-2 min-w-0 overflow-hidden"
              >
                <div className="flex items-center justify-between gap-2">
                  <div className="flex items-center gap-2 min-w-0">
                    <span className={"size-2 rounded-full shrink-0 " + (node.online ? "bg-signal-ok" : "bg-muted-foreground")} />
                    <span className="font-mono text-xs font-semibold text-foreground truncate">
                      {node.worker}
                    </span>
                  </div>
                  <span className="font-mono text-[11px] tabular-nums text-muted-foreground shrink-0">
                    {node.last_heartbeat_age_sec}s 전 · 통과율 {node.audit_pass_rate.toFixed(1)}%
                  </span>
                </div>

                <div className="grid grid-cols-2 gap-2 text-[11px] text-muted-foreground">
                  <div className="flex items-center gap-1.5 font-mono tabular-nums">
                    <Cpu className="size-3.5 text-primary shrink-0" />
                    <span>CPU {node.cpu_pct.toFixed(1)}%</span>
                  </div>
                  <div className="flex items-center gap-1.5 font-mono tabular-nums">
                    <HardDrive className="size-3.5 shrink-0" />
                    <span>여유 {node.free_disk_gb.toFixed(1)} GB</span>
                  </div>
                  <div className="flex items-center gap-1.5 min-w-0 truncate">
                    <Activity className="size-3.5 text-signal-ok shrink-0" />
                    <span className="truncate">
                      {node.gpu
                        ? node.gpu_busy
                          ? "GPU 점유중" + (node.gpu_backend ? " (" + node.gpu_backend.toUpperCase() + ")" : "")
                          : (node.gpu_backend ? "[" + node.gpu_backend.toUpperCase() + "] " : "") + (node.gpu_name ? node.gpu_name + " · " : "") + "VRAM " + node.vram_free_mb + " MB"
                        : "CPU 전용"}
                    </span>
                  </div>
                  <div className="flex items-center gap-1.5 font-mono tabular-nums">
                    <ShieldCheck className="size-3.5 text-signal-ok shrink-0" />
                    <span>임대 {node.active_leases} · 완료 {node.completed_jobs}</span>
                  </div>
                </div>
              </div>
            ))}
          </div>
        </section>

        <section className="lg:col-span-6 rounded-2xl border border-border bg-card p-5 space-y-4 min-w-0">
          <div className="flex items-center justify-between gap-2">
            <h3 className="text-sm font-semibold text-foreground flex items-center gap-2">
              <Play className="size-4 text-primary shrink-0" />
              <span>원격 배치 작업 큐</span>
            </h3>
            <span className="font-mono text-xs tabular-nums text-muted-foreground">
              {(data?.jobs ?? []).length}건
            </span>
          </div>

          <form onSubmit={handleEnqueue} className="rounded-xl border border-border bg-background/70 p-3.5 space-y-2.5 text-xs">
            <div className="grid grid-cols-1 sm:grid-cols-2 gap-2">
              <input
                type="text"
                value={shardId}
                onChange={(e) => setShardId(e.target.value)}
                placeholder="샤드 ID (예: law_p01_bucket16)"
                className="rounded-lg border border-input bg-card px-2.5 py-1.5 font-mono text-foreground focus:border-primary focus:outline-none"
              />
              <select
                value={batchKind}
                onChange={(e) => setBatchKind(e.target.value as JobKind)}
                className="rounded-lg border border-input bg-card px-2.5 py-1.5 font-mono text-foreground focus:border-primary focus:outline-none"
              >
                {ALL_JOB_KINDS.map((jk) => (
                  <option key={jk.id} value={jk.id}>
                    {jk.label}
                  </option>
                ))}
              </select>
            </div>

            <div className="flex flex-wrap items-center justify-between gap-2">
              <div className="flex items-center gap-3">
                <label className="flex items-center gap-1.5 cursor-pointer text-foreground">
                  <input
                    type="checkbox"
                    checked={reqGpu}
                    onChange={(e) => setReqGpu(e.target.checked)}
                    className="accent-primary"
                  />
                  <span>GPU 필수</span>
                </label>
                <input
                  type="number"
                  value={reqVramMb}
                  onChange={(e) => setReqVramMb(Number(e.target.value))}
                  className="w-24 rounded-lg border border-input bg-card px-2 py-1 font-mono tabular-nums text-foreground"
                />
                <span className="text-[11px] text-muted-foreground">MB</span>
              </div>

              <button
                type="submit"
                disabled={busy}
                className="rounded-full bg-primary hover:opacity-90 disabled:opacity-45 px-4 py-1.5 text-xs font-semibold text-primary-foreground"
              >
                {busy ? "등록 중..." : "배치 작업 등록"}
              </button>
            </div>
          </form>

          <div className="space-y-2 max-h-[380px] overflow-y-auto">
            {(data?.jobs ?? []).map((job) => (
              <div
                key={job.job_id}
                className="rounded-xl border border-border bg-background/70 p-3 flex items-center justify-between gap-3 min-w-0"
              >
                <div className="min-w-0 flex-1">
                  <div className="flex flex-wrap items-center gap-1.5">
                    <span className="font-mono text-xs font-semibold text-primary truncate">
                      {job.job_id}
                    </span>
                    <span className="rounded-md border border-border bg-secondary px-1.5 py-0.5 font-mono text-[10px] text-secondary-foreground">
                      {job.batch_kind}
                    </span>
                    {job.audit_sampled && (
                      <span className="rounded-md border border-signal-ok/30 bg-signal-ok/10 px-1.5 py-0.5 text-[10px] text-signal-ok">
                        1% 감사 표본
                      </span>
                    )}
                  </div>
                  <div className="mt-1 text-[11px] font-mono tabular-nums text-muted-foreground truncate">
                    샤드 {job.shard_id} · 워커 {job.worker ?? "대기중"} · VRAM {job.req_vram_mb} MB · {job.updated_at}
                  </div>
                </div>

                <div className="flex items-center gap-2 shrink-0">
                  <span
                    className={
                      "rounded-md border px-2 py-0.5 text-[11px] font-mono font-medium " +
                      (job.state === "completed"
                        ? "border-signal-ok/35 bg-signal-ok/10 text-signal-ok"
                        : job.state === "leased"
                          ? "border-signal-warn/35 bg-signal-warn/10 text-signal-warn"
                          : job.state === "cancelled"
                            ? "border-border bg-secondary text-muted-foreground"
                            : "border-primary/35 bg-primary/10 text-primary")
                    }
                  >
                    {job.state}
                  </span>
                  {(job.state === "queued" || job.state === "leased") && (
                    <button
                      type="button"
                      onClick={() => void handleCancel(job.job_id)}
                      aria-label={job.job_id + " 작업 취소"}
                      className="inline-flex items-center justify-center rounded-full p-1 text-muted-foreground hover:text-destructive hover:bg-destructive/10"
                    >
                      <XCircle className="size-4" />
                    </button>
                  )}
                </div>
              </div>
            ))}
          </div>
        </section>
      </div>
    </div>
  );
}
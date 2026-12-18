import { useEffect, useState } from "react";
import { Cpu, Database, Layers, ShieldCheck, Workflow } from "lucide-react";
import { getPipelineStatus } from "../api/client";
import type { PipelineStatus } from "../types";
import { HelpHint } from "./HelpHint";

type StageId = "xml" | "build" | "planes" | "gpu" | "lean" | "serve";

export function PipelineView() {
  const [status, setStatus] = useState<PipelineStatus | null>(null);
  const [activeStage, setActiveStage] = useState<StageId>("planes");
  const [selectedBucket, setSelectedBucket] = useState<number>(0);

  useEffect(() => {
    void getPipelineStatus().then(setStatus);
  }, []);

  if (!status) {
    return (
      <div className="rounded-2xl border border-border bg-card p-8 text-sm text-muted-foreground">
        파이프라인 상태 불러오는 중...
      </div>
    );
  }

  const stages: Array<{
    id: StageId;
    title: string;
    sub: string;
    metric: string;
    detail: string;
  }> = [
    {
      id: "xml",
      title: "Raw XML",
      sub: "법제처 원천",
      metric: `${status.plane1.laws_count.toLocaleString()} 법령`,
      detail: `법령·행정규칙·자치법규 XML 원문 스냅샷(${status.plane1.snap_date})에서 비문맥 기준 법령을 수집합니다.`,
    },
    {
      id: "build",
      title: "klaw-build",
      sub: "증분 컴파일러",
      metric: `${status.plane1.articles_count.toLocaleString()} 조문`,
      detail: `조문 파싱, IR 정규화(${status.plane1.ir_units_count.toLocaleString()}단위), 인용 그래프 추출을 병렬 수행합니다.`,
    },
    {
      id: "planes",
      title: "Plane 1 CSR / Plane 2 PG17",
      sub: "이중 평면 저장소",
      metric: `${status.plane1.csr_edges_count.toLocaleString()} 간선`,
      detail: `기준일 미지정 시 Plane 1 CSR(${status.plane1.packfile_ram_mb}MB)로, 과거 as_of 지정 시 PG17 daterange로 라우팅합니다.`,
    },
    {
      id: "gpu",
      title: "Hybrid GPU",
      sub: "wgpu / CUDA / ROCm",
      metric: `${status.gpu_engine.norm_sat_atom_cap}-원자 SAT`,
      detail: `${status.gpu_engine.wgpu_backend} 백엔드로 Earley(${status.gpu_engine.earley_buckets.join(", ")})·CYK·64-원자 SAT 배치를 가속합니다.`,
    },
    {
      id: "lean",
      title: "Lean 4 64-Bucket",
      sub: "커널 증명서",
      metric: `${status.gpu_engine.check_buckets_ready}/${status.gpu_engine.check_buckets_total} 준비`,
      detail: `${status.gpu_engine.lean_cert_theorem} 정리를 통해 64개 샤드 버킷 단위로 증분 검증합니다.`,
    },
    {
      id: "serve",
      title: "klaw-serve",
      sub: "HTTP / SSE / ETag",
      metric: `gen ${status.plane1.generation}`,
      detail: `ETag 304 캐싱, SSE 워커 스트림, 코디네이터 폐루프 API를 단일 바이너리로 제공합니다.`,
    },
  ];

  const currentStage = stages.find((s) => s.id === activeStage) ?? stages[2];
  const bucketLabel = `T${String(selectedBucket).padStart(2, "0")}`;
  const bucketReady = selectedBucket < status.gpu_engine.check_buckets_ready;

  return (
    <div className="space-y-5">
      {/* Interactive 2-Plane Pipeline Flow Diagram (Recessed OLED Stage) */}
      <section className="nr-obsidian-stage rounded-[24px] p-5 sm:p-6 space-y-4">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="flex items-center gap-2">
            <Workflow className="w-4 h-4 text-primary shrink-0" />
            <h2 className="font-display text-base sm:text-lg font-normal text-oled-foreground">
              2-Plane 검증 파이프라인 흐름도
            </h2>
            <HelpHint
              inverted
              text="원천 XML부터 klaw-build, Plane 1/2 저장소, 하이브리드 GPU, Lean 4 64-버킷, klaw-serve 서빙까지의 데이터 흐름입니다. 각 단계를 클릭해 상세 지표를 확인하세요."
            />
          </div>
          <span className="font-mono text-[11px] text-oled-muted tabular-nums">
            세대 gen {status.plane1.generation} · {status.plane1.snap_date}
          </span>
        </div>

        {/* SVG Flow Diagram */}
        <div className="w-full overflow-x-auto">
          <svg
            viewBox="0 0 960 128"
            className="w-full min-w-[680px] h-auto select-none"
            role="img"
            aria-label="2-Plane 검증 파이프라인 6단계 흐름도"
          >
            <defs>
              <marker
                id="pipe-arrow"
                viewBox="0 0 10 10"
                refX="8"
                refY="5"
                markerWidth="5"
                markerHeight="5"
                orient="auto"
              >
                <path d="M 0 1 L 10 5 L 0 9 z" fill="#ff6b24" />
              </marker>
            </defs>

            {stages.map((st, idx) => {
              const x = 10 + idx * 158;
              const y = 18;
              const w = 138;
              const h = 88;
              const isSelected = st.id === activeStage;
              return (
                <g key={st.id}>
                  {idx < stages.length - 1 && (
                    <line
                      x1={x + w + 2}
                      y1={y + h / 2}
                      x2={x + 156}
                      y2={y + h / 2}
                      stroke="rgba(255,107,36,0.65)"
                      strokeWidth="1.8"
                      markerEnd="url(#pipe-arrow)"
                    />
                  )}
                  <g
                    className="cursor-pointer"
                    onClick={() => setActiveStage(st.id)}
                  >
                    <rect
                      x={x}
                      y={y}
                      width={w}
                      height={h}
                      rx="14"
                      fill={isSelected ? "#1d252b" : "#12171a"}
                      stroke={isSelected ? "#ff6b24" : "rgba(255,255,255,0.13)"}
                      strokeWidth={isSelected ? 2 : 1}
                    />
                    <text
                      x={x + 12}
                      y={y + 24}
                      fill={isSelected ? "#ff8c42" : "#8a969b"}
                      fontSize="10"
                      fontFamily="IBM Plex Mono, monospace"
                    >
                      0{idx + 1} · {st.sub}
                    </text>
                    <text
                      x={x + 12}
                      y={y + 47}
                      fill="#f5f7f6"
                      fontSize="12"
                      fontWeight="600"
                    >
                      {st.title.length > 16 ? `${st.title.slice(0, 15)}…` : st.title}
                    </text>
                    <text
                      x={x + 12}
                      y={y + 71}
                      fill="#34d399"
                      fontSize="11"
                      fontFamily="IBM Plex Mono, monospace"
                    >
                      {st.metric}
                    </text>
                  </g>
                </g>
              );
            })}
          </svg>
        </div>

        {/* Selected Stage Detail Strip */}
        <div className="rounded-2xl border border-oled-border bg-oled-elevated px-4 py-3 flex flex-wrap items-center justify-between gap-2 text-xs">
          <div className="flex items-center gap-2 min-w-0">
            <span className="rounded-md bg-primary/20 px-2 py-0.5 font-mono text-[11px] font-semibold text-primary shrink-0">
              {currentStage.title}
            </span>
            <span className="text-oled-foreground">{currentStage.detail}</span>
          </div>
          <span className="font-mono text-[11px] text-emerald-400 shrink-0 tabular-nums">
            {currentStage.metric}
          </span>
        </div>
      </section>

      {/* 3 Core Plane Cards */}
      <div className="grid grid-cols-1 md:grid-cols-3 gap-4">
        <div className="rounded-2xl border border-border bg-card p-5 space-y-3">
          <div className="flex items-center gap-2 text-sm font-semibold text-card-foreground">
            <Database className="w-4 h-4 text-primary" />
            Plane 1 · 오프라인 정규 저장소 (#388)
          </div>
          <div className="space-y-1.5 text-xs">
            <div className="flex justify-between">
              <span className="text-muted-foreground">세대 / 스냅샷</span>
              <span className="font-mono tabular-nums">
                gen {status.plane1.generation} · {status.plane1.snap_date}
              </span>
            </div>
            <div className="flex justify-between">
              <span className="text-muted-foreground">비문맥 법령</span>
              <span className="font-mono tabular-nums">
                {status.plane1.laws_count.toLocaleString()}건
              </span>
            </div>
            <div className="flex justify-between">
              <span className="text-muted-foreground">조문 / IR 단위</span>
              <span className="font-mono tabular-nums">
                {status.plane1.articles_count.toLocaleString()} /{" "}
                {status.plane1.ir_units_count.toLocaleString()}
              </span>
            </div>
            <div className="flex justify-between">
              <span className="text-muted-foreground">CSR/CSC 간선</span>
              <span className="font-mono tabular-nums">
                {status.plane1.csr_edges_count.toLocaleString()}개
              </span>
            </div>
            <div className="flex justify-between">
              <span className="text-muted-foreground">상주 메모리</span>
              <span className="font-mono font-semibold text-[var(--signal-ok)] tabular-nums">
                {status.plane1.packfile_ram_mb} MB
              </span>
            </div>
          </div>
        </div>

        <div className="rounded-2xl border border-border bg-card p-5 space-y-3">
          <div className="flex items-center gap-2 text-sm font-semibold text-card-foreground">
            <Cpu className="w-4 h-4 text-primary" />
            Plane 1.5 · 하이브리드 GPU 엔진 (#456)
          </div>
          <div className="space-y-1.5 text-xs">
            <div className="flex justify-between gap-2">
              <span className="text-muted-foreground shrink-0">백엔드</span>
              <span className="font-mono text-right truncate">
                {status.gpu_engine.wgpu_backend}
              </span>
            </div>
            <div className="flex justify-between">
              <span className="text-muted-foreground">정적 접미사 DFA 태거</span>
              <span className="font-medium text-[var(--signal-ok)]">
                {status.gpu_engine.dfa_tagger_active ? "활성 (0-Diff)" : "비활성"}
              </span>
            </div>
            <div className="flex justify-between">
              <span className="text-muted-foreground">Earley 길이 버킷</span>
              <span className="font-mono tabular-nums">
                {status.gpu_engine.earley_buckets.join(", ")}
              </span>
            </div>
            <div className="flex justify-between">
              <span className="text-muted-foreground">규범 SAT 원자 상한</span>
              <span className="font-mono font-semibold text-primary tabular-nums">
                {status.gpu_engine.norm_sat_atom_cap} 원자 (u64)
              </span>
            </div>
          </div>
        </div>

        <div className="rounded-2xl border border-border bg-card p-5 space-y-3">
          <div className="flex items-center gap-2 text-sm font-semibold text-card-foreground">
            <ShieldCheck className="w-4 h-4 text-[var(--signal-ok)]" />
            Lean 4 인증서 & Plane 2 서빙
          </div>
          <div className="space-y-1.5 text-xs">
            <div className="flex justify-between gap-2">
              <span className="text-muted-foreground shrink-0">인증서 정리</span>
              <span className="font-mono text-[11px] truncate">
                {status.gpu_engine.lean_cert_theorem}
              </span>
            </div>
            <div className="flex justify-between">
              <span className="text-muted-foreground">64-버킷 (T00..T63)</span>
              <span className="font-mono font-semibold text-[var(--signal-ok)] tabular-nums">
                {status.gpu_engine.check_buckets_ready} /{" "}
                {status.gpu_engine.check_buckets_total} 준비
              </span>
            </div>
            <div className="flex justify-between">
              <span className="text-muted-foreground">PostgreSQL 17 / ES nori</span>
              <span className="font-mono">
                {status.plane2.pg_enabled ? "PG17 ON" : "OFF"} ·{" "}
                {status.plane2.es_nori_enabled ? "ES ON" : "OFF"}
              </span>
            </div>
            <div className="pt-1 text-[11px] text-muted-foreground">
              {status.plane2.temporal_routing}
            </div>
          </div>
        </div>
      </div>

      {/* Interactive T00..T63 Bucket Heatmap + Custom Detail Panel */}
      <section className="rounded-2xl border border-border bg-card p-5 space-y-4">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="flex items-center gap-2">
            <Layers className="w-4 h-4 text-primary shrink-0" />
            <h3 className="text-sm font-semibold text-card-foreground">
              Checks/T00..T63 증분 샤드 버킷 히트맵
            </h3>
            <HelpHint text="법령 ID 해시(mod 64)로 분산된 64개 Lean 4 검증 버킷입니다. 셀을 클릭하거나 올리면 해당 버킷의 증분 빌드 대상 정보를 볼 수 있습니다." />
          </div>
          <span className="text-xs text-muted-foreground">
            1법령 수정 시 해당 버킷만 증분 lake build
          </span>
        </div>

        <div className="grid grid-cols-8 sm:grid-cols-16 gap-1.5">
          {Array.from({ length: status.gpu_engine.check_buckets_total }, (_, i) => {
            const label = `T${String(i).padStart(2, "0")}`;
            const ready = i < status.gpu_engine.check_buckets_ready;
            const isActive = selectedBucket === i;
            return (
              <button
                key={label}
                type="button"
                onMouseEnter={() => setSelectedBucket(i)}
                onClick={() => setSelectedBucket(i)}
                className={`rounded-lg py-1.5 text-center font-mono text-[10px] border transition-colors ${
                  isActive
                    ? "border-primary bg-primary text-primary-foreground font-semibold"
                    : ready
                      ? "border-[var(--signal-ok)]/30 bg-[var(--signal-ok)]/10 text-[var(--signal-ok)] hover:border-primary/60"
                      : "border-border bg-secondary text-muted-foreground hover:border-primary/50"
                }`}
              >
                {label}
              </button>
            );
          })}
        </div>

        {/* Custom Detail Panel (No native title) */}
        <div className="rounded-xl border border-border bg-secondary/55 px-4 py-3 flex flex-wrap items-center justify-between gap-3 text-xs">
          <div className="flex flex-wrap items-center gap-2.5">
            <span className="font-mono font-semibold text-primary">
              Checks/{bucketLabel}
            </span>
            <span
              className={`rounded-full px-2 py-0.5 text-[11px] font-medium ${
                bucketReady
                  ? "bg-[var(--signal-ok)]/15 text-[var(--signal-ok)]"
                  : "bg-muted text-muted-foreground"
              }`}
            >
              {bucketReady ? "증분 빌드 준비 완료" : "초기화 대기"}
            </span>
            <span className="text-muted-foreground font-mono">
              hash(law_id) mod 64 == {selectedBucket}
            </span>
          </div>
          <span className="font-mono text-[11px] text-card-foreground bg-card px-2.5 py-1 rounded-lg border border-border">
            lake build KLawC.Checks.{bucketLabel}
          </span>
        </div>
      </section>
    </div>
  );
}

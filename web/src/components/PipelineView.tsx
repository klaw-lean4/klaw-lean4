import { useEffect, useState } from "react";
import { Cpu, Database, Layers, ShieldCheck } from "lucide-react";
import { getPipelineStatus } from "../api/client";
import type { PipelineStatus } from "../types";
import { HelpHint } from "./HelpHint";

export function PipelineView() {
  const [status, setStatus] = useState<PipelineStatus | null>(null);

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

  const readyPct = Math.round(
    (status.gpu_engine.check_buckets_ready / Math.max(1, status.gpu_engine.check_buckets_total)) * 100
  );

  return (
    <div className="space-y-5">
      <div className="grid grid-cols-1 md:grid-cols-3 gap-4">
        {/* Plane 1 */}
        <div className="rounded-2xl border border-border bg-card p-5 space-y-3">
          <div className="flex items-center justify-between gap-2">
            <h2 className="flex items-center gap-2 text-sm font-semibold text-foreground">
              <Database className="size-4 text-primary shrink-0" />
              <span>Plane 1 · 오프라인 정규 저장소</span>
            </h2>
            <span className="font-mono text-[11px] text-muted-foreground">#388</span>
          </div>
          <div className="space-y-2 text-xs">
            <div className="flex justify-between gap-2">
              <span className="text-muted-foreground">세대 / 스냅샷</span>
              <span className="font-mono tabular-nums text-foreground">
                gen {status.plane1.generation} · {status.plane1.snap_date}
              </span>
            </div>
            <div className="flex justify-between gap-2">
              <span className="text-muted-foreground">비문맥 법령</span>
              <span className="font-mono tabular-nums text-foreground">
                {status.plane1.laws_count.toLocaleString()}건
              </span>
            </div>
            <div className="flex justify-between gap-2">
              <span className="text-muted-foreground">조문 / IR 단위</span>
              <span className="font-mono tabular-nums text-foreground">
                {status.plane1.articles_count.toLocaleString()} /{" "}
                {status.plane1.ir_units_count.toLocaleString()}
              </span>
            </div>
            <div className="flex justify-between gap-2">
              <span className="text-muted-foreground">CSR 인용 간선</span>
              <span className="font-mono tabular-nums text-foreground">
                {status.plane1.csr_edges_count.toLocaleString()}
              </span>
            </div>
            <div className="flex justify-between gap-2">
              <span className="text-muted-foreground">상주 메모리</span>
              <span className="font-mono tabular-nums font-semibold text-signal-ok">
                {status.plane1.packfile_ram_mb} MB
              </span>
            </div>
          </div>
        </div>

        {/* Plane 2 */}
        <div className="rounded-2xl border border-border bg-card p-5 space-y-3">
          <div className="flex items-center justify-between gap-2">
            <h2 className="flex items-center gap-2 text-sm font-semibold text-foreground">
              <ShieldCheck className="size-4 text-signal-ok shrink-0" />
              <span>Plane 2 · 시점 질의 & 검색</span>
            </h2>
            <HelpHint text="as_of 시점 질의와 전문 검색을 담당하는 온라인 스토리지 평면입니다." />
          </div>
          <div className="space-y-2 text-xs">
            <div className="flex justify-between gap-2">
              <span className="text-muted-foreground">PostgreSQL 17</span>
              <span
                className={
                  "font-mono font-semibold " +
                  (status.plane2.pg_enabled ? "text-signal-ok" : "text-muted-foreground")
                }
              >
                {status.plane2.pg_enabled ? "ONLINE" : "OFF"}
              </span>
            </div>
            <div className="flex justify-between gap-2">
              <span className="text-muted-foreground">Elasticsearch Nori</span>
              <span
                className={
                  "font-mono font-semibold " +
                  (status.plane2.es_nori_enabled ? "text-signal-ok" : "text-muted-foreground")
                }
              >
                {status.plane2.es_nori_enabled ? "ONLINE" : "OFF"}
              </span>
            </div>
            <p className="pt-2 border-t border-border text-[11px] leading-relaxed text-muted-foreground">
              {status.plane2.temporal_routing}
            </p>
          </div>
        </div>

        {/* Hybrid GPU Engine */}
        <div className="rounded-2xl border border-border bg-card p-5 space-y-3">
          <div className="flex items-center justify-between gap-2">
            <h2 className="flex items-center gap-2 text-sm font-semibold text-foreground">
              <Cpu className="size-4 text-primary shrink-0" />
              <span>하이브리드 GPU 검증 엔진</span>
            </h2>
            <span className="font-mono text-[11px] uppercase text-primary">
              {status.gpu_engine.wgpu_backend}
            </span>
          </div>
          <div className="space-y-2 text-xs">
            <div className="flex justify-between gap-2">
              <span className="text-muted-foreground">DFA 태거 상태</span>
              <span className="font-mono font-semibold text-signal-ok">
                {status.gpu_engine.dfa_tagger_active ? "ACTIVE" : "IDLE"}
              </span>
            </div>
            <div className="flex justify-between gap-2">
              <span className="text-muted-foreground">Norm-SAT 원자 상한</span>
              <span className="font-mono tabular-nums text-foreground">
                {status.gpu_engine.norm_sat_atom_cap.toLocaleString()}
              </span>
            </div>
            <div className="flex justify-between gap-2">
              <span className="text-muted-foreground">Earley 버킷</span>
              <span className="font-mono text-foreground truncate max-w-[170px]">
                {status.gpu_engine.earley_buckets.join(", ")}
              </span>
            </div>
            <div className="pt-2 border-t border-border flex items-center justify-between gap-2">
              <span className="text-[11px] text-muted-foreground shrink-0">Lean 4 정리</span>
              <span className="font-mono text-[11px] text-signal-ok truncate">
                {status.gpu_engine.lean_cert_theorem}
              </span>
            </div>
          </div>
        </div>
      </div>

      {/* Recessed OLED Stage: T00..T63 64-Bucket Matrix */}
      <div className="nr-obsidian-stage rounded-3xl border border-oled-border p-5 sm:p-6 text-oled-foreground space-y-4">
        <div className="flex flex-wrap items-center justify-between gap-3">
          <div className="flex items-center gap-2">
            <Layers className="size-4 text-primary shrink-0" />
            <h3 className="font-display text-sm sm:text-base font-semibold text-oled-foreground">
              Checks/T00..T63 증분 샤드 버킷 매트릭스
            </h3>
            <HelpHint text="법령 1건 수정 시 전체 재빌드 없이 해당 샤드 버킷만 증분 lake build를 수행합니다." />
          </div>
          <div className="flex items-center gap-3 text-xs font-mono tabular-nums">
            <span className="text-oled-muted">
              준비 완료{" "}
              <strong className="text-oled-foreground">
                {status.gpu_engine.check_buckets_ready}
              </strong>{" "}
              / {status.gpu_engine.check_buckets_total} ({readyPct}%)
            </span>
          </div>
        </div>

        <div className="grid grid-cols-8 sm:grid-cols-16 gap-1.5">
          {Array.from({ length: status.gpu_engine.check_buckets_total }, (_, i) => {
            const label = `T${String(i).padStart(2, "0")}`;
            const ready = i < status.gpu_engine.check_buckets_ready;
            return (
              <div
                key={label}
                className={
                  "rounded-md py-1.5 text-center font-mono text-[10px] tabular-nums border transition-colors " +
                  (ready
                    ? "border-emerald-500/40 bg-emerald-500/15 text-emerald-300"
                    : "border-oled-border bg-oled-elevated text-oled-muted")
                }
              >
                {label}
              </div>
            );
          })}
        </div>

        <div className="flex flex-wrap items-center justify-between gap-2 pt-2 border-t border-oled-border text-[11px] text-oled-muted">
          <span>1법령 수정 시 해당 버킷만 증분 lake build 수행</span>
          <div className="flex items-center gap-4">
            <span className="inline-flex items-center gap-1.5">
              <span className="size-2 rounded-xs bg-emerald-400" />
              증명 완료
            </span>
            <span className="inline-flex items-center gap-1.5">
              <span className="size-2 rounded-xs bg-oled-elevated border border-oled-border" />
              대기 버킷
            </span>
          </div>
        </div>
      </div>
    </div>
  );
}

import { useEffect, useState } from "react";
import { Cpu, Database, Layers, ShieldCheck } from "lucide-react";
import { getPipelineStatus } from "../api/client";
import type { PipelineStatus } from "../types";

export function PipelineView() {
  const [status, setStatus] = useState<PipelineStatus | null>(null);

  useEffect(() => {
    void getPipelineStatus().then(setStatus);
  }, []);

  if (!status) {
    return <div className="text-sm text-slate-400 p-6">파이프라인 상태 불러오는 중...</div>;
  }

  return (
    <div className="space-y-5">
      <div className="grid grid-cols-1 md:grid-cols-3 gap-4">
        {/* Plane 1 */}
        <div className="rounded-xl border border-slate-800 bg-slate-900/70 p-5 space-y-3">
          <div className="flex items-center gap-2 text-sm font-semibold text-indigo-300">
            <Database className="w-4 h-4" />
            Plane 1 · 오프라인 정규 저장소 (#388)
          </div>
          <div className="space-y-1.5 text-xs text-slate-300">
            <div className="flex justify-between">
              <span className="text-slate-400">세대 / 스냅샷</span>
              <span className="font-mono">gen {status.plane1.generation} · {status.plane1.snap_date}</span>
            </div>
            <div className="flex justify-between">
              <span className="text-slate-400">비문맥 법령</span>
              <span className="font-mono">{status.plane1.laws_count.toLocaleString()}건</span>
            </div>
            <div className="flex justify-between">
              <span className="text-slate-400">조문 / IR 단위</span>
              <span className="font-mono">
                {status.plane1.articles_count.toLocaleString()} / {status.plane1.ir_units_count.toLocaleString()}
              </span>
            </div>
            <div className="flex justify-between">
              <span className="text-slate-400">CSR/CSC 간선</span>
              <span className="font-mono">{status.plane1.csr_edges_count.toLocaleString()}개</span>
            </div>
            <div className="flex justify-between">
              <span className="text-slate-400">상주 메모리</span>
              <span className="font-mono text-emerald-300">{status.plane1.packfile_ram_mb} MB</span>
            </div>
          </div>
        </div>

        {/* Plane 1.5 GPU */}
        <div className="rounded-xl border border-slate-800 bg-slate-900/70 p-5 space-y-3">
          <div className="flex items-center gap-2 text-sm font-semibold text-cyan-300">
            <Cpu className="w-4 h-4" />
            Plane 1.5 · 하이브리드 GPU 엔진 (#456)
          </div>
          <div className="space-y-1.5 text-xs text-slate-300">
            <div className="flex justify-between">
              <span className="text-slate-400">백엔드</span>
              <span className="font-mono text-right">{status.gpu_engine.wgpu_backend}</span>
            </div>
            <div className="flex justify-between">
              <span className="text-slate-400">정적 접미사 DFA 태거</span>
              <span className="text-emerald-300">
                {status.gpu_engine.dfa_tagger_active ? "활성 (0-Diff)" : "비활성"}
              </span>
            </div>
            <div className="flex justify-between">
              <span className="text-slate-400">Earley 길이 버킷</span>
              <span className="font-mono">{status.gpu_engine.earley_buckets.join(", ")}</span>
            </div>
            <div className="flex justify-between">
              <span className="text-slate-400">규범 SAT 원자 상한</span>
              <span className="font-mono text-cyan-300">{status.gpu_engine.norm_sat_atom_cap} 원자 (u64)</span>
            </div>
          </div>
        </div>

        {/* Plane 2 & Lean */}
        <div className="rounded-xl border border-slate-800 bg-slate-900/70 p-5 space-y-3">
          <div className="flex items-center gap-2 text-sm font-semibold text-emerald-300">
            <ShieldCheck className="w-4 h-4" />
            Lean 4 인증서 & Plane 2 서빙
          </div>
          <div className="space-y-1.5 text-xs text-slate-300">
            <div className="flex justify-between">
              <span className="text-slate-400">인증서 정리</span>
              <span className="font-mono text-[11px]">{status.gpu_engine.lean_cert_theorem}</span>
            </div>
            <div className="flex justify-between">
              <span className="text-slate-400">64-버킷 (T00..T63)</span>
              <span className="font-mono text-emerald-300">
                {status.gpu_engine.check_buckets_ready} / {status.gpu_engine.check_buckets_total} 준비
              </span>
            </div>
            <div className="flex justify-between">
              <span className="text-slate-400">PostgreSQL 17 / ES nori</span>
              <span className="font-mono">
                {status.plane2.pg_enabled ? "PG17 ON" : "OFF"} · {status.plane2.es_nori_enabled ? "ES ON" : "OFF"}
              </span>
            </div>
            <div className="pt-1 text-[11px] text-slate-400">{status.plane2.temporal_routing}</div>
          </div>
        </div>
      </div>

      {/* T00..T63 Bucket Grid */}
      <div className="rounded-xl border border-slate-800 bg-slate-900/70 p-5 space-y-3">
        <div className="flex items-center justify-between">
          <h3 className="text-sm font-semibold text-slate-200 flex items-center gap-2">
            <Layers className="w-4 h-4 text-indigo-400" />
            Checks/T00..T63 증분 샤드 버킷 현황
          </h3>
          <span className="text-xs text-slate-400">1법령 수정 시 해당 버킷만 증분 lake build</span>
        </div>
        <div className="grid grid-cols-8 sm:grid-cols-16 gap-1.5">
          {Array.from({ length: status.gpu_engine.check_buckets_total }, (_, i) => {
            const label = `T${String(i).padStart(2, "0")}`;
            const ready = i < status.gpu_engine.check_buckets_ready;
            return (
              <div
                key={label}
                className={`rounded py-1 text-center font-mono text-[10px] border ${
                  ready
                    ? "border-emerald-500/30 bg-emerald-500/10 text-emerald-300"
                    : "border-slate-800 bg-slate-950 text-slate-500"
                }`}
              >
                {label}
              </div>
            );
          })}
        </div>
      </div>
    </div>
  );
}

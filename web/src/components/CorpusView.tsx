import { useEffect, useState } from "react";
import { Filter, ShieldAlert } from "lucide-react";
import { listFindings } from "../api/client";
import type { VerifyFinding } from "../types";

const GRADES = ["ALL", "A", "B", "C", "M"] as const;

export function CorpusView() {
  const [grade, setGrade] = useState<string>("ALL");
  const [findings, setFindings] = useState<VerifyFinding[]>([]);

  useEffect(() => {
    void listFindings(undefined, grade).then(setFindings);
  }, [grade]);

  return (
    <div className="space-y-4">
      <div className="flex flex-wrap items-center justify-between gap-3 rounded-xl border border-slate-800 bg-slate-900/70 p-4">
        <div className="flex items-center gap-2 text-sm font-semibold text-slate-200">
          <ShieldAlert className="w-4 h-4 text-amber-400" />
          코퍼스 검증 발견 탐색 (등급 A·B·C·M)
        </div>
        <div className="flex items-center gap-1.5">
          <Filter className="w-3.5 h-3.5 text-slate-400 mr-1" />
          {GRADES.map((g) => (
            <button
              key={g}
              onClick={() => setGrade(g)}
              className={`rounded-lg px-3 py-1 text-xs font-semibold border ${
                grade === g
                  ? "border-indigo-400 bg-indigo-500/20 text-indigo-200"
                  : "border-slate-700 bg-slate-950 text-slate-400 hover:text-slate-200"
              }`}
            >
              {g === "ALL" ? "전체" : `등급 ${g}`}
            </button>
          ))}
        </div>
      </div>

      <div className="grid grid-cols-1 md:grid-cols-2 gap-3">
        {findings.map((f) => (
          <div
            key={String(f.id)}
            className="rounded-xl border border-slate-800 bg-slate-900/70 p-4 space-y-2"
          >
            <div className="flex items-center justify-between gap-2">
              <span className="rounded bg-indigo-500/15 px-2 py-0.5 text-xs font-semibold text-indigo-300">
                등급 {f.grade} · {f.finding_kind}
              </span>
              <span className="text-[11px] font-mono text-slate-400">{f.law_id}</span>
            </div>
            <div className="text-sm font-semibold text-slate-100">{f.law_name ?? f.law_id}</div>
            <p className="text-xs text-slate-300 leading-relaxed">{f.summary}</p>
            <div className="pt-1 text-[11px] font-mono text-slate-500 flex justify-between">
              <span>{f.lean_theorem}</span>
              <span>{f.snap_date}</span>
            </div>
          </div>
        ))}
      </div>
    </div>
  );
}

import { useEffect, useState } from "react";
import { Filter, ShieldAlert } from "lucide-react";
import { listFindings } from "../api/client";
import type { VerifyFinding } from "../types";
import { HelpHint } from "./HelpHint";

const GRADES = ["ALL", "A", "B", "C", "M"] as const;

const GRADE_BADGE: Record<string, string> = {
  A: "border-destructive/35 bg-destructive/10 text-destructive",
  B: "border-signal-ok/35 bg-signal-ok/10 text-signal-ok",
  C: "border-signal-warn/35 bg-signal-warn/10 text-signal-warn",
  M: "border-border bg-secondary text-foreground",
};

export function CorpusView() {
  const [grade, setGrade] = useState<string>("ALL");
  const [findings, setFindings] = useState<VerifyFinding[]>([]);

  useEffect(() => {
    void listFindings(undefined, grade).then(setFindings);
  }, [grade]);

  return (
    <div className="space-y-4">
      <div className="rounded-2xl border border-border bg-card p-4 flex flex-wrap items-center justify-between gap-3">
        <div className="flex items-center gap-2 min-w-0">
          <ShieldAlert className="size-4 text-primary shrink-0" />
          <h2 className="text-sm font-semibold text-foreground truncate">
            코퍼스 검증 발견 탐색
          </h2>
          <HelpHint text="전체 법령 코퍼스에서 추출된 등급 A(중대), B(검증), C(주의), M(메타) 발견 사항입니다." />
          <span className="font-mono text-xs tabular-nums text-muted-foreground ml-1">
            {findings.length}건
          </span>
        </div>

        <div className="flex flex-wrap items-center gap-1.5">
          <Filter className="size-3.5 text-muted-foreground mr-1 shrink-0" />
          {GRADES.map((g) => (
            <button
              key={g}
              type="button"
              onClick={() => setGrade(g)}
              className={
                "rounded-full px-3 py-1 text-xs font-semibold border transition-colors " +
                (grade === g
                  ? "border-primary bg-primary text-primary-foreground"
                  : "border-border bg-background text-muted-foreground hover:text-foreground")
              }
            >
              {g === "ALL" ? "전체" : `등급 ${g}`}
            </button>
          ))}
        </div>
      </div>

      {findings.length === 0 ? (
        <div className="rounded-2xl border border-border bg-card p-8 text-center text-xs text-muted-foreground">
          선택한 등급에 해당하는 발견 사항이 없습니다.
        </div>
      ) : (
        <div className="grid grid-cols-1 md:grid-cols-2 gap-3.5">
          {findings.map((f) => (
            <article
              key={String(f.id)}
              className="rounded-2xl border border-border bg-card p-4 space-y-2.5 min-w-0 overflow-hidden"
            >
              <div className="flex items-center justify-between gap-2 min-w-0">
                <div className="flex items-center gap-2 min-w-0">
                  <span
                    className={
                      "rounded-md border px-2 py-0.5 text-[11px] font-semibold shrink-0 " +
                      (GRADE_BADGE[f.grade] ?? "border-border bg-secondary text-foreground")
                    }
                  >
                    등급 {f.grade}
                  </span>
                  <span className="text-xs font-mono text-muted-foreground truncate">
                    {f.finding_kind}
                  </span>
                </div>
                <span className="text-[11px] font-mono text-primary shrink-0">
                  {f.law_id}
                </span>
              </div>

              <h3 className="text-sm font-semibold text-foreground truncate">
                {f.law_name ?? f.law_id}
              </h3>

              <p className="text-xs text-muted-foreground leading-relaxed max-w-[72ch]">
                {f.summary}
              </p>

              <div className="pt-2 border-t border-border/70 text-[11px] font-mono text-muted-foreground flex items-center justify-between gap-2 min-w-0">
                <span className="truncate text-signal-ok">{f.lean_theorem}</span>
                <span className="tabular-nums shrink-0">{f.snap_date}</span>
              </div>
            </article>
          ))}
        </div>
      )}
    </div>
  );
}

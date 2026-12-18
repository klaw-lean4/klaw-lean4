import { useEffect, useState } from "react";
import { Loader2, ShieldAlert, X } from "lucide-react";
import { getFindingDetail } from "../api/client";
import type { FindingDetail, VerifyFinding } from "../types";

const GRADE_BADGE: Record<string, string> = {
  A: "bg-rose-500/12 text-rose-700 dark:text-rose-300 border-rose-500/30",
  B: "bg-emerald-500/12 text-emerald-700 dark:text-emerald-300 border-emerald-500/30",
  C: "bg-amber-500/12 text-amber-700 dark:text-amber-300 border-amber-500/30",
  M: "bg-sky-500/12 text-sky-700 dark:text-sky-300 border-sky-500/30",
};

/** 발견 카드 클릭 상세 모달 (#918). 카드의 기본 정보는 즉시, 상세는 조회해 채운다. */
export function FindingDetailModal({
  finding,
  onClose,
}: {
  finding: VerifyFinding;
  onClose: () => void;
}) {
  const [detail, setDetail] = useState<FindingDetail | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);

  useEffect(() => {
    let cancelled = false;
    setLoading(true);
    setError(null);
    setDetail(null);
    getFindingDetail(finding.id)
      .then((d) => {
        if (!cancelled) setDetail(d);
      })
      .catch((e: unknown) => {
        if (!cancelled) {
          setError(e instanceof Error ? e.message : "상세 조회에 실패했습니다.");
        }
      })
      .finally(() => {
        if (!cancelled) setLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [finding.id]);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") onClose();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose]);

  const shown = detail ?? finding;

  return (
    <div
      className="fixed inset-0 z-50 flex items-end justify-center bg-black/50 p-0 sm:items-center sm:p-6"
      onClick={onClose}
      role="presentation"
    >
      <div
        role="dialog"
        aria-modal="true"
        aria-label="발견 상세"
        className="max-h-[92dvh] w-full max-w-2xl overflow-y-auto rounded-t-2xl border border-border bg-card p-5 space-y-4 sm:rounded-2xl"
        onClick={(e) => e.stopPropagation()}
      >
        <div className="flex items-start justify-between gap-3">
          <div className="flex items-center gap-2 min-w-0">
            <ShieldAlert className="w-4 h-4 text-primary shrink-0" />
            <span
              className={`rounded-md border px-2 py-0.5 text-xs font-semibold ${
                GRADE_BADGE[shown.grade] ?? "bg-primary/15 text-primary border-primary/30"
              }`}
            >
              등급 {shown.grade} · {shown.finding_kind}
            </span>
            {detail && (
              <span className="text-xs text-muted-foreground">{detail.grade_label}</span>
            )}
          </div>
          <button
            type="button"
            onClick={onClose}
            aria-label="닫기"
            className="rounded-lg border border-border bg-secondary/70 p-1.5 text-muted-foreground hover:text-foreground shrink-0"
          >
            <X className="w-4 h-4" />
          </button>
        </div>

        <div className="space-y-1">
          <div className="text-base font-semibold text-card-foreground">
            {shown.law_name ?? shown.law_id}
          </div>
          <p className="text-sm text-card-foreground leading-relaxed">{shown.summary}</p>
          <div className="text-[11px] font-mono text-muted-foreground flex flex-wrap gap-x-3 gap-y-1">
            <span>{shown.lean_theorem}</span>
            <span>스냅샷 {shown.snap_date}</span>
            <span>발견 #{String(shown.id)}</span>
          </div>
        </div>

        {loading && (
          <div className="flex items-center gap-2 text-sm text-muted-foreground py-4">
            <Loader2 className="w-4 h-4 animate-spin" />
            충돌 쌍 조항과 조문 원문을 불러오는 중…
          </div>
        )}

        {error && !loading && (
          <div className="rounded-xl border border-rose-500/30 bg-rose-500/10 p-3.5 text-sm text-rose-700 dark:text-rose-300">
            {error} 카드 정보만 표시합니다.
            {(shown.art_a || shown.art_b) && (
              <div className="mt-1.5 font-mono text-xs">
                {shown.law_id} {shown.art_a}
                {shown.peer_law_id ? ` ↔ ${shown.peer_law_id} ${shown.art_b ?? ""}` : ""}
              </div>
            )}
          </div>
        )}

        {detail && !loading && (
          <div className="space-y-3">
            <h3 className="text-sm font-semibold text-card-foreground">충돌 쌍</h3>
            {detail.places.map((p, i) => (
              <div
                key={`${p.law}-${p.art}-${i}`}
                className="rounded-xl border border-border bg-secondary/45 p-3.5 space-y-1.5"
              >
                <div className="flex flex-wrap items-baseline justify-between gap-2">
                  <span className="text-sm font-semibold text-card-foreground">
                    {p.law}
                    {p.art && <span className="text-primary"> {p.art}</span>}
                  </span>
                  {p.resolved_law_id && (
                    <span className="text-[11px] font-mono text-muted-foreground">
                      {p.resolved_law_id}
                    </span>
                  )}
                </div>
                {p.quote ? (
                  <p className="text-xs text-card-foreground leading-relaxed whitespace-pre-wrap">
                    {p.quote}
                  </p>
                ) : (
                  <p className="text-xs text-muted-foreground">
                    스토어에서 해당 조문 원문을 찾지 못했습니다.
                  </p>
                )}
              </div>
            ))}
          </div>
        )}
      </div>
    </div>
  );
}

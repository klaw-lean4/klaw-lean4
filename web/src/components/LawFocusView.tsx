import { useEffect, useState } from "react";
import {
  CheckCircle2,
  Clock,
  FileSearch,
  GitFork,
  MessageSquarePlus,
  Search,
  ShieldAlert,
} from "lucide-react";
import {
  getLawArticles,
  getLawImpact,
  listFindings,
  listReviews,
  searchLaws,
  submitReview,
} from "../api/client";
import type {
  ArticleItem,
  ImpactClosureResponse,
  LawVersion,
  ReviewDecision,
  VerifyFinding,
} from "../types";
import { HelpHint } from "./HelpHint";

const GRADE_STYLE: Record<string, string> = {
  A: "border-destructive/35 bg-destructive/10 text-destructive",
  B: "border-signal-ok/35 bg-signal-ok/10 text-signal-ok",
  C: "border-signal-warn/35 bg-signal-warn/10 text-signal-warn",
  M: "border-border bg-secondary text-foreground",
};

const VERDICT_LABEL: Record<ReviewDecision["verdict"], string> = {
  confirmed: "확인됨 (Confirmed)",
  false_positive: "오탐 (False Positive)",
  needs_discussion: "추가 논의 필요",
};

export function LawFocusView() {
  const [query, setQuery] = useState("");
  const [kind, setKind] = useState("all");
  const [asOf, setAsOf] = useState("");
  const [laws, setLaws] = useState<LawVersion[]>([]);
  const [selected, setSelected] = useState<LawVersion | null>(null);
  const [articles, setArticles] = useState<ArticleItem[]>([]);
  const [impact, setImpact] = useState<ImpactClosureResponse | null>(null);
  const [findings, setFindings] = useState<VerifyFinding[]>([]);
  const [reviews, setReviews] = useState<ReviewDecision[]>([]);
  const [verdict, setVerdict] = useState<ReviewDecision["verdict"]>("confirmed");
  const [note, setNote] = useState("");
  const [submitting, setSubmitting] = useState(false);

  useEffect(() => {
    void searchLaws(query, kind).then((rows) => {
      setLaws(rows);
      setSelected((prev) => {
        if (prev && rows.some((r) => r.law_id === prev.law_id)) return prev;
        return rows.length > 0 ? rows[0] : null;
      });
    });
  }, [query, kind]);

  useEffect(() => {
    if (!selected) return;
    const id = selected.law_id;
    void Promise.all([
      getLawArticles(id, asOf || undefined),
      getLawImpact(id, asOf || undefined),
      listFindings(id),
      listReviews(id),
    ]).then(([arts, imp, fnds, revs]) => {
      setArticles(arts);
      setImpact(imp);
      setFindings(fnds);
      setReviews(revs);
    });
  }, [selected, asOf]);

  async function handleReviewSubmit(e: React.FormEvent) {
    e.preventDefault();
    if (!selected || !note.trim()) return;
    setSubmitting(true);
    try {
      const saved = await submitReview({
        law_id: selected.law_id,
        finding_id: findings[0]?.id ? String(findings[0].id) : undefined,
        verdict,
        note: note.trim(),
        reviewer: "local-reviewer",
      });
      setReviews((prev) => [saved, ...prev]);
      setNote("");
    } finally {
      setSubmitting(false);
    }
  }

  return (
    <div className="grid grid-cols-1 lg:grid-cols-12 gap-5 items-start">
      {/* Left: Search & Statute List */}
      <aside className="lg:col-span-4 space-y-3 min-w-0">
        <div className="rounded-2xl border border-border bg-card p-4 space-y-3">
          <div className="flex items-center justify-between gap-2">
            <h2 className="flex items-center gap-2 text-sm font-semibold text-foreground">
              <Search className="size-4 text-primary shrink-0" />
              <span>특정 법률 중점 검색</span>
            </h2>
            <span className="font-mono text-[11px] tabular-nums text-muted-foreground">
              {laws.length}건
            </span>
          </div>

          <input
            type="text"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            placeholder="법령명, law_id (예: law:001872), 위계..."
            className="w-full rounded-lg border border-input bg-background px-3 py-2 text-sm text-foreground placeholder:text-muted-foreground focus:border-primary focus:outline-none"
          />

          <div className="grid grid-cols-1 sm:grid-cols-2 gap-2">
            <select
              value={kind}
              onChange={(e) => setKind(e.target.value)}
              aria-label="법령 위계 필터"
              className="min-w-0 rounded-lg border border-input bg-background px-2.5 py-1.5 text-xs text-foreground focus:border-primary focus:outline-none truncate"
            >
              <option value="all">전체 위계</option>
              <option value="law">법령 (법률·시행령·부령)</option>
              <option value="admrul">행정규칙</option>
              <option value="ordin">자치법규</option>
            </select>

            <div className="flex items-center justify-between gap-1.5 rounded-lg border border-input bg-background px-2.5 py-1.5 min-w-0">
              <div className="flex items-center gap-1.5 min-w-0 flex-1">
                <Clock className="size-3.5 text-muted-foreground shrink-0" />
                <input
                  type="date"
                  value={asOf}
                  onChange={(e) => setAsOf(e.target.value)}
                  aria-label="시점 질의 기준일"
                  className="w-full min-w-0 bg-transparent text-xs font-mono tabular-nums text-foreground focus:outline-none"
                />
              </div>
              <HelpHint text="기준일(as_of)을 지정하면 Plane 2 PG17 시점 질의로 전환됩니다. 비워두면 Plane 1 CSR을 조회합니다." />
            </div>
          </div>
        </div>

        <div className="rounded-2xl border border-border bg-card divide-y divide-border/70 max-h-[580px] overflow-y-auto">
          {laws.length === 0 ? (
            <div className="p-6 text-center text-xs text-muted-foreground">
              검색 조건에 맞는 법령이 없습니다.
            </div>
          ) : (
            laws.map((law) => {
              const active = selected?.law_id === law.law_id;
              return (
                <button
                  key={law.law_id}
                  type="button"
                  onClick={() => setSelected(law)}
                  className={
                    "w-full min-w-0 overflow-hidden text-left p-3.5 transition-colors " +
                    (active
                      ? "bg-primary/10 ring-1 ring-inset ring-primary/35"
                      : "hover:bg-secondary/70")
                  }
                >
                  <div className="flex items-center justify-between gap-2 min-w-0">
                    <span className="text-[11px] font-mono font-medium text-primary truncate">
                      {law.law_id}
                    </span>
                    <span className="shrink-0 max-w-[110px] truncate rounded-md border border-border bg-secondary px-1.5 py-0.5 text-[10px] font-medium text-secondary-foreground">
                      {law.level}
                    </span>
                  </div>
                  <div className="mt-1 text-sm font-medium text-foreground line-clamp-2">
                    {law.name}
                  </div>
                  <div className="mt-1 text-[11px] font-mono tabular-nums text-muted-foreground truncate">
                    시행 {law.effective} · {law.mst}
                  </div>
                </button>
              );
            })
          )}
        </div>
      </aside>

      {/* Right: Statute Deep-Dive & Review */}
      <section className="lg:col-span-8 space-y-4 min-w-0">
        {!selected ? (
          <div className="rounded-2xl border border-border bg-card p-10 text-center text-sm text-muted-foreground">
            좌측 목록에서 법령을 선택하세요.
          </div>
        ) : (
          <>
            {/* Recessed OLED Statute Header & Impact Closure */}
            <div className="nr-obsidian-stage rounded-3xl border border-oled-border p-5 sm:p-6 text-oled-foreground space-y-4">
              <div className="flex flex-wrap items-start justify-between gap-4">
                <div className="space-y-1.5 min-w-0 flex-1">
                  <div className="flex flex-wrap items-center gap-2">
                    <span className="rounded-md border border-primary/40 bg-primary/15 px-2 py-0.5 text-[11px] font-mono font-medium text-primary">
                      {selected.law_id}
                    </span>
                    <span className="rounded-md border border-oled-border bg-oled-elevated px-2 py-0.5 text-[11px] text-oled-muted">
                      {selected.level}
                    </span>
                    <span className="font-mono text-[11px] tabular-nums text-oled-muted">
                      {selected.mst}
                    </span>
                  </div>
                  <h1 className="font-display text-lg sm:text-xl font-semibold tracking-tight text-oled-foreground">
                    {selected.name}
                  </h1>
                  <p className="text-xs font-mono tabular-nums text-oled-muted">
                    시행 {selected.effective} · 유효기간 {selected.valid}
                  </p>
                </div>

                {impact && (
                  <div className="rounded-2xl border border-oled-border bg-oled-elevated px-4 py-2.5 text-right shrink-0">
                    <div className="text-[10px] font-mono uppercase tracking-wider text-oled-muted flex items-center justify-end gap-1.5">
                      <GitFork className="size-3 text-primary" />
                      {impact.plane === "plane1_csr" ? "Plane 1 CSR" : "Plane 2 PG17"}
                    </div>
                    <div className="mt-0.5 text-base font-mono font-semibold tabular-nums text-oled-foreground">
                      피인용 영향 {impact.impacted_law_ids.length}건
                    </div>
                  </div>
                )}
              </div>

              {impact && impact.impacted_law_ids.length > 0 && (
                <div className="flex flex-wrap items-center gap-1.5 pt-3 border-t border-oled-border">
                  <span className="text-[11px] text-oled-muted mr-1">영향 법령:</span>
                  {impact.impacted_law_ids.map((id) => (
                    <span
                      key={id}
                      className="rounded-md border border-oled-border bg-oled-elevated px-2 py-0.5 text-[11px] font-mono text-oled-foreground max-w-full truncate"
                    >
                      {id}
                    </span>
                  ))}
                </div>
              )}
            </div>

            {/* Findings & Lean 4 Proof Status */}
            <div className="rounded-2xl border border-border bg-card p-4 sm:p-5 space-y-3">
              <div className="flex items-center justify-between gap-2">
                <h3 className="text-sm font-semibold text-foreground flex items-center gap-2">
                  <ShieldAlert className="size-4 text-primary shrink-0" />
                  <span>검증 발견 및 Lean 4 증명 상태</span>
                </h3>
                <span className="font-mono text-xs tabular-nums text-muted-foreground">
                  {findings.length}건
                </span>
              </div>

              {findings.length === 0 ? (
                <div className="rounded-xl border border-border bg-secondary/40 p-4 text-xs text-muted-foreground">
                  이 법령에 대한 미해결 검증 발견이 없습니다.
                </div>
              ) : (
                <div className="space-y-2.5">
                  {findings.map((f) => (
                    <div
                      key={String(f.id)}
                      className="rounded-xl border border-border bg-background/70 p-3.5 space-y-2 min-w-0 overflow-hidden"
                    >
                      <div className="flex flex-wrap items-center justify-between gap-2">
                        <div className="flex items-center gap-2 min-w-0">
                          <span
                            className={
                              "rounded-md border px-2 py-0.5 text-[11px] font-semibold shrink-0 " +
                              (GRADE_STYLE[f.grade] ?? "border-border bg-secondary text-foreground")
                            }
                          >
                            등급 {f.grade}
                          </span>
                          <span className="text-xs font-mono text-muted-foreground truncate">
                            {f.finding_kind}
                          </span>
                        </div>
                        <span className="text-[11px] font-mono text-signal-ok truncate max-w-[260px]">
                          {f.lean_theorem}
                        </span>
                      </div>
                      <p className="text-xs text-foreground/90 leading-relaxed max-w-[75ch]">
                        {f.summary}
                      </p>
                    </div>
                  ))}
                </div>
              )}
            </div>

            {/* Articles */}
            <div className="rounded-2xl border border-border bg-card p-4 sm:p-5 space-y-3">
              <div className="flex items-center justify-between gap-2">
                <h3 className="text-sm font-semibold text-foreground flex items-center gap-2">
                  <FileSearch className="size-4 text-primary shrink-0" />
                  <span>조문 원문</span>
                </h3>
                <span className="font-mono text-xs tabular-nums text-muted-foreground">
                  {articles.length}건
                </span>
              </div>

              {articles.length === 0 ? (
                <div className="rounded-xl border border-border bg-secondary/40 p-4 text-xs text-muted-foreground">
                  조문 데이터가 로드되지 않았습니다.
                </div>
              ) : (
                <div className="space-y-2.5">
                  {articles.map((a, idx) => (
                    <div
                      key={a.mst + "-" + a.jo + "-" + a.jo_br + "-" + a.ord + "-" + idx}
                      className="rounded-xl border border-border bg-background/70 p-3.5 space-y-1.5"
                    >
                      <div className="flex items-center justify-between gap-2">
                        <span className="text-xs font-semibold text-foreground tabular-nums">
                          제{a.jo}조{a.jo_br ? "의" + a.jo_br : ""} {a.title}
                        </span>
                        <span className="text-[11px] font-mono text-muted-foreground shrink-0">
                          {a.part}
                        </span>
                      </div>
                      <p className="text-xs text-foreground/85 leading-relaxed whitespace-pre-wrap max-w-[75ch]">
                        {a.text}
                      </p>
                    </div>
                  ))}
                </div>
              )}
            </div>

            {/* Review Submission */}
            <div className="rounded-2xl border border-border bg-card p-4 sm:p-5 space-y-3">
              <h3 className="text-sm font-semibold text-foreground flex items-center gap-2">
                <MessageSquarePlus className="size-4 text-primary shrink-0" />
                <span>검토 의견 기록</span>
              </h3>

              <form onSubmit={handleReviewSubmit} className="space-y-3">
                <div className="flex flex-wrap items-center gap-2">
                  {(["confirmed", "false_positive", "needs_discussion"] as const).map((v) => (
                    <button
                      key={v}
                      type="button"
                      onClick={() => setVerdict(v)}
                      className={
                        "rounded-full px-3 py-1 text-xs font-medium border transition-colors " +
                        (verdict === v
                          ? "border-primary bg-primary text-primary-foreground"
                          : "border-border bg-background text-muted-foreground hover:text-foreground")
                      }
                    >
                      {VERDICT_LABEL[v]}
                    </button>
                  ))}
                </div>

                <textarea
                  rows={2}
                  value={note}
                  onChange={(e) => setNote(e.target.value)}
                  placeholder="검토 근거, 조문 해석 메모, 후속 조치 사항을 입력하세요..."
                  className="w-full rounded-xl border border-input bg-background px-3 py-2 text-xs text-foreground placeholder:text-muted-foreground focus:border-primary focus:outline-none"
                />

                <div className="flex justify-end">
                  <button
                    type="submit"
                    disabled={submitting || !note.trim()}
                    className="rounded-full bg-primary hover:opacity-90 disabled:opacity-40 px-4 py-1.5 text-xs font-semibold text-primary-foreground"
                  >
                    {submitting ? "저장 중..." : "검토 기록 저장"}
                  </button>
                </div>
              </form>

              {reviews.length > 0 && (
                <div className="pt-3 border-t border-border space-y-2">
                  {reviews.map((r) => (
                    <div
                      key={r.id}
                      className="flex items-start gap-2.5 text-xs bg-background/70 rounded-xl p-3 border border-border"
                    >
                      <CheckCircle2 className="size-3.5 text-signal-ok shrink-0 mt-0.5" />
                      <div className="flex-1 min-w-0">
                        <div className="flex items-center justify-between gap-2 text-[11px] text-muted-foreground">
                          <span className="font-semibold text-foreground truncate">
                            {VERDICT_LABEL[r.verdict] ?? r.verdict} · {r.reviewer}
                          </span>
                          <span className="font-mono tabular-nums shrink-0">{r.created_at}</span>
                        </div>
                        <p className="mt-1 text-foreground/85 leading-relaxed">{r.note}</p>
                      </div>
                    </div>
                  ))}
                </div>
              )}
            </div>
          </>
        )}
      </section>
    </div>
  );
}

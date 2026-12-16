import { useEffect, useState } from "react";
import {
  CheckCircle2,
  Clock,
  FileSearch,
  GitFork,
  MessageSquarePlus,
  Scale,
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

const GRADE_STYLE: Record<string, string> = {
  A: "bg-rose-500/15 text-rose-300 border-rose-500/30",
  B: "bg-emerald-500/15 text-emerald-300 border-emerald-500/30",
  C: "bg-amber-500/15 text-amber-300 border-amber-500/30",
  M: "bg-sky-500/15 text-sky-300 border-sky-500/30",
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
  const [selectedFindingId, setSelectedFindingId] = useState<string>("");
  const [verdict, setVerdict] = useState<ReviewDecision["verdict"]>("confirmed");
  const [note, setNote] = useState("");
  const [submitting, setSubmitting] = useState(false);

  useEffect(() => {
    void searchLaws(query, kind).then((rows) => {
      setLaws(rows);
      if (!selected && rows.length > 0) {
        setSelected(rows[0]);
      }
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
      setSelectedFindingId(fnds[0]?.id !== undefined ? String(fnds[0].id) : "");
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
        finding_id: selectedFindingId || undefined,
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
    <div className="grid grid-cols-1 lg:grid-cols-12 gap-5">
      {/* Left: Search & Statute List */}
      <div className="lg:col-span-4 space-y-3">
        <div className="rounded-xl border border-slate-800 bg-slate-900/70 p-4 space-y-3">
          <div className="flex items-center gap-2 text-sm font-semibold text-slate-200">
            <Search className="w-4 h-4 text-indigo-400" />
            특정 법률 중점 검색
          </div>
          <input
            type="text"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            placeholder="법령명, law_id (예: law:001872), 위계..."
            className="w-full rounded-lg border border-slate-700 bg-slate-950 px-3 py-2 text-sm text-slate-100 placeholder-slate-500 focus:border-indigo-500 focus:outline-none"
          />
          <div className="flex gap-2">
            <select
              value={kind}
              onChange={(e) => setKind(e.target.value)}
              className="flex-1 rounded-lg border border-slate-700 bg-slate-950 px-2.5 py-1.5 text-xs text-slate-200"
            >
              <option value="all">전체 위계</option>
              <option value="law">법령 (법률·시행령·부령)</option>
              <option value="admrul">행정규칙</option>
              <option value="ordin">자치법규</option>
            </select>
            <div className="flex items-center gap-1.5 rounded-lg border border-slate-700 bg-slate-950 px-2.5 py-1.5">
              <Clock className="w-3.5 h-3.5 text-slate-400" />
              <input
                type="date"
                value={asOf}
                onChange={(e) => setAsOf(e.target.value)}
                title="시점 질의 기준일 (as_of)"
                className="bg-transparent text-xs text-slate-200 focus:outline-none"
              />
            </div>
          </div>
        </div>

        <div className="rounded-xl border border-slate-800 bg-slate-900/70 divide-y divide-slate-800/80 max-h-[560px] overflow-y-auto">
          {laws.length === 0 ? (
            <div className="p-6 text-center text-xs text-slate-500">
              검색 조건에 맞는 법령이 없습니다.
            </div>
          ) : (
            laws.map((law) => {
              const active = selected?.law_id === law.law_id;
              return (
                <button
                  key={law.law_id}
                  onClick={() => setSelected(law)}
                  className={`w-full text-left p-3.5 transition-colors ${
                    active ? "bg-indigo-500/15 border-l-2 border-indigo-400" : "hover:bg-slate-800/50"
                  }`}
                >
                  <div className="flex items-center justify-between gap-2">
                    <span className="text-[11px] font-mono text-indigo-300">{law.law_id}</span>
                    <span className="rounded bg-slate-800 px-1.5 py-0.5 text-[10px] text-slate-300">
                      {law.level}
                    </span>
                  </div>
                  <div className="mt-1 text-sm font-medium text-slate-100 line-clamp-2">
                    {law.name}
                  </div>
                  <div className="mt-1 text-[11px] text-slate-400">
                    시행 {law.effective} · {law.mst}
                  </div>
                </button>
              );
            })
          )}
        </div>
      </div>

      {/* Right: Statute Deep-Dive & Review */}
      <div className="lg:col-span-8 space-y-4">
        {!selected ? (
          <div className="rounded-xl border border-slate-800 bg-slate-900/70 p-10 text-center text-sm text-slate-400">
            왼쪽 목록에서 검토할 법령을 선택하세요.
          </div>
        ) : (
          <>
            {/* Header Card */}
            <div className="rounded-xl border border-slate-800 bg-slate-900/70 p-5">
              <div className="flex flex-wrap items-start justify-between gap-3">
                <div>
                  <div className="flex items-center gap-2">
                    <Scale className="w-4 h-4 text-indigo-400" />
                    <span className="text-xs font-mono text-indigo-300">{selected.law_id}</span>
                    <span className="rounded-full bg-slate-800 px-2 py-0.5 text-xs text-slate-300">
                      {selected.level}
                    </span>
                  </div>
                  <h2 className="mt-1.5 text-lg font-bold text-slate-50">{selected.name}</h2>
                  <p className="mt-1 text-xs text-slate-400">
                    판본 {selected.mst} · 공포 {selected.promulgated ?? "—"} · 시행 {selected.effective} · 유효구간{" "}
                    <span className="font-mono text-slate-300">{selected.valid}</span>
                  </p>
                </div>
                {impact && (
                  <div className="rounded-lg border border-slate-800 bg-slate-950/80 px-3 py-2 text-right">
                    <div className="text-[11px] text-slate-400 flex items-center justify-end gap-1">
                      <GitFork className="w-3.5 h-3.5 text-cyan-400" />
                      {impact.plane === "plane1_csr" ? "Plane 1 CSR" : "Plane 2 PG17"}
                    </div>
                    <div className="text-sm font-semibold text-cyan-300">
                      피인용 영향 {impact.impacted_law_ids.length}건
                    </div>
                  </div>
                )}
              </div>

              {impact && impact.impacted_law_ids.length > 0 && (
                <div className="mt-3 flex flex-wrap items-center gap-1.5 pt-3 border-t border-slate-800/80">
                  <span className="text-xs text-slate-400 mr-1">역방향 영향 법령:</span>
                  {impact.impacted_law_ids.map((id) => (
                    <span
                      key={id}
                      className="rounded border border-cyan-500/25 bg-cyan-500/10 px-2 py-0.5 text-[11px] font-mono text-cyan-300"
                    >
                      {id}
                    </span>
                  ))}
                </div>
              )}
            </div>

            {/* Findings for this Statute */}
            <div className="rounded-xl border border-slate-800 bg-slate-900/70 p-4 space-y-3">
              <div className="flex items-center justify-between">
                <h3 className="text-sm font-semibold text-slate-200 flex items-center gap-2">
                  <ShieldAlert className="w-4 h-4 text-amber-400" />
                  검증 발견 및 Lean 4 증명 상태 ({findings.length}건)
                </h3>
              </div>
              {findings.length === 0 ? (
                <p className="text-xs text-slate-500">이 법령에 등록된 등급 발견이 없습니다.</p>
              ) : (
                <div className="space-y-2.5">
                  {findings.map((f) => {
                    const fid = String(f.id);
                    const isTarget = selectedFindingId === fid;
                    return (
                      <div
                        key={fid}
                        onClick={() => setSelectedFindingId(fid)}
                        className={`rounded-lg border p-3.5 space-y-1.5 cursor-pointer transition-colors ${
                          isTarget
                            ? "border-indigo-500/60 bg-indigo-950/30"
                            : "border-slate-800 bg-slate-950/70 hover:border-slate-700"
                        }`}
                      >
                        <div className="flex items-center justify-between gap-2">
                          <div className="flex items-center gap-2">
                            <span
                              className={`rounded border px-2 py-0.5 text-[11px] font-semibold ${
                                GRADE_STYLE[f.grade] ?? ""
                              }`}
                            >
                              등급 {f.grade} · {f.finding_kind}
                            </span>
                            {f.verdict && (
                              <span className="text-[11px] text-emerald-400">{f.verdict}</span>
                            )}
                          </div>
                          <span className="text-[11px] font-mono text-slate-400">{f.lean_theorem}</span>
                        </div>
                        <p className="text-xs text-slate-200 leading-relaxed">{f.summary}</p>
                      </div>
                    );
                  })}
                </div>
              )}
            </div>

            {/* Articles */}
            <div className="rounded-xl border border-slate-800 bg-slate-900/70 p-4 space-y-3">
              <h3 className="text-sm font-semibold text-slate-200 flex items-center gap-2">
                <FileSearch className="w-4 h-4 text-indigo-400" />
                조문 원문 ({articles.length}건)
              </h3>
              {articles.length === 0 ? (
                <p className="text-xs text-slate-500">표시할 조문 데이터가 없습니다.</p>
              ) : (
                <div className="space-y-2.5">
                  {articles.map((art) => (
                    <div
                      key={`${art.part}-${art.jo}-${art.jo_br}-${art.ord}`}
                      className="rounded-lg border border-slate-800 bg-slate-950/70 p-3.5"
                    >
                      <div className="flex items-center justify-between text-xs font-semibold text-indigo-300">
                        <span>{art.title}</span>
                        <span className="font-mono text-[11px] text-slate-500">
                          {art.part} · ord={art.ord}
                        </span>
                      </div>
                      <p className="mt-1.5 text-xs text-slate-200 leading-relaxed whitespace-pre-wrap">
                        {art.text}
                      </p>
                    </div>
                  ))}
                </div>
              )}
            </div>

            {/* Review Workflow */}
            <div className="rounded-xl border border-slate-800 bg-slate-900/70 p-4 space-y-3">
              <h3 className="text-sm font-semibold text-slate-200 flex items-center gap-2">
                <MessageSquarePlus className="w-4 h-4 text-emerald-400" />
                원문 대조 검토 의견 남기기
              </h3>
              <form onSubmit={handleReviewSubmit} className="space-y-2.5">
                {findings.length > 0 && (
                  <div className="flex items-center gap-2 text-xs">
                    <label className="text-slate-400 shrink-0">대상 발견:</label>
                    <select
                      value={selectedFindingId}
                      onChange={(e) => setSelectedFindingId(e.target.value)}
                      className="flex-1 rounded-lg border border-slate-700 bg-slate-950 px-2.5 py-1.5 text-xs text-slate-200"
                    >
                      <option value="">법령 전체 (특정 발견 미지정)</option>
                      {findings.map((f) => {
                        const fid = String(f.id);
                        return (
                          <option key={fid} value={fid}>
                            [{f.grade}] {f.finding_kind} — {fid}
                          </option>
                        );
                      })}
                    </select>
                  </div>
                )}
                <div className="flex flex-wrap gap-2">
                  {(
                    [
                      ["confirmed", "확인 (사실 일치)"],
                      ["false_positive", "오탐 (회귀 테스트 후보)"],
                      ["needs_discussion", "보류 (추가 검토)"],
                    ] as const
                  ).map(([val, label]) => (
                    <button
                      type="button"
                      key={val}
                      onClick={() => setVerdict(val)}
                      className={`rounded-lg border px-3 py-1.5 text-xs font-medium transition-colors ${
                        verdict === val
                          ? "border-indigo-400 bg-indigo-500/20 text-indigo-200"
                          : "border-slate-700 bg-slate-950 text-slate-400 hover:text-slate-200"
                      }`}
                    >
                      {label}
                    </button>
                  ))}
                </div>
                <textarea
                  rows={2}
                  value={note}
                  onChange={(e) => setNote(e.target.value)}
                  placeholder="조문 번호와 원문 대조 근거를 적어주세요 (판정이나 가치 판단 대신 사실 기술)..."
                  className="w-full rounded-lg border border-slate-700 bg-slate-950 px-3 py-2 text-xs text-slate-100 placeholder-slate-500 focus:border-indigo-500 focus:outline-none"
                />
                <div className="flex justify-end">
                  <button
                    type="submit"
                    disabled={submitting || !note.trim()}
                    className="rounded-lg bg-indigo-600 hover:bg-indigo-500 disabled:opacity-40 px-4 py-1.5 text-xs font-semibold text-white"
                  >
                    {submitting ? "저장 중..." : "검토 기록 저장"}
                  </button>
                </div>
              </form>

              {reviews.length > 0 && (
                <div className="pt-2 border-t border-slate-800 space-y-2">
                  {reviews.map((r) => (
                    <div
                      key={r.id}
                      className="flex items-start gap-2 text-xs text-slate-300 bg-slate-950/60 rounded-lg p-2.5 border border-slate-800/70"
                    >
                      <CheckCircle2 className="w-3.5 h-3.5 text-emerald-400 shrink-0 mt-0.5" />
                      <div className="flex-1">
                        <div className="flex items-center justify-between text-[11px] text-slate-400">
                          <span className="font-semibold text-slate-200">
                            {r.verdict} · {r.reviewer}
                          </span>
                          <span>{r.created_at}</span>
                        </div>
                        <p className="mt-0.5 text-slate-300">{r.note}</p>
                      </div>
                    </div>
                  ))}
                </div>
              )}
            </div>
          </>
        )}
      </div>
    </div>
  );
}

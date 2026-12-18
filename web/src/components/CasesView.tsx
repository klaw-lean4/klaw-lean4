import { useEffect, useState } from "react";
import { Gavel, Search } from "lucide-react";
import { getCaseDetail, searchCases } from "../api/client";
import type { CaseDetail, CaseSummary } from "../types";
import { HelpHint } from "./HelpHint";

const PAGE_SIZE = 30;

export function CasesView() {
  const [query, setQuery] = useState("");
  const [items, setItems] = useState<CaseSummary[]>([]);
  const [total, setTotal] = useState(0);
  const [offset, setOffset] = useState(0);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [selected, setSelected] = useState<CaseDetail | null>(null);
  const [detailLoading, setDetailLoading] = useState(false);

  useEffect(() => {
    let cancelled = false;
    setLoading(true);
    const timer = setTimeout(() => {
      void searchCases(query, PAGE_SIZE, offset)
        .then((res) => {
          if (cancelled) return;
          if (res) {
            setItems(res.items);
            setTotal(res.total);
            setError(null);
          } else {
            setItems([]);
            setTotal(0);
            setError("판례 검색 API에 연결할 수 없습니다.");
          }
        })
        .finally(() => {
          if (!cancelled) setLoading(false);
        });
    }, 250);
    return () => {
      cancelled = true;
      clearTimeout(timer);
    };
  }, [query, offset]);

  const openDetail = (lawId: string) => {
    setDetailLoading(true);
    void getCaseDetail(lawId)
      .then((detail) => setSelected(detail))
      .finally(() => setDetailLoading(false));
  };

  return (
    <div className="space-y-4">
      <div className="rounded-2xl border border-border bg-card p-4 space-y-3">
        <div className="flex items-center gap-2 text-sm font-semibold text-card-foreground">
          <Gavel className="w-4 h-4 text-primary shrink-0" />
          <span>판례 검토</span>
          <HelpHint text="사건번호, 사건명, 법원, 판시사항 키워드로 판례를 검색합니다. 목록은 선고일 내림차순이며, 카드를 누르면 메타데이터와 판결요지·인용 법령을 보여줍니다." />
          <span className="ml-auto text-[11px] font-mono text-muted-foreground tabular-nums">
            총 {total.toLocaleString()}건
          </span>
        </div>
        <div className="relative">
          <Search className="w-4 h-4 text-muted-foreground absolute left-3 top-1/2 -translate-y-1/2" />
          <input
            value={query}
            onChange={(e) => {
              setQuery(e.target.value);
              setOffset(0);
            }}
            placeholder="사건번호 (예: 2019도1503), 사건명, 법원, 판시사항 키워드..."
            aria-label="판례 검색"
            className="w-full rounded-xl border border-border bg-secondary/60 pl-9 pr-3 py-2 text-sm text-foreground placeholder:text-muted-foreground outline-none focus:border-primary"
          />
        </div>
        {error && <p className="text-xs text-rose-600 dark:text-rose-400">{error}</p>}
        {loading && <p className="text-xs text-muted-foreground">검색 중...</p>}
        {!loading && !error && items.length === 0 && (
          <p className="text-xs text-muted-foreground">검색 결과가 없습니다.</p>
        )}
      </div>

      <div className="grid grid-cols-1 lg:grid-cols-2 gap-4 items-start">
        <div className="space-y-3 min-w-0">
          {items.map((c) => (
            <button
              key={c.law_id}
              type="button"
              onClick={() => openDetail(c.law_id)}
              className={`w-full text-left rounded-2xl border bg-card p-4 space-y-2 min-w-0 transition-colors hover:border-primary/60 ${
                selected?.law_id === c.law_id ? "border-primary" : "border-border"
              }`}
            >
              <div className="flex items-center justify-between gap-2 min-w-0">
                <span className="rounded-md border px-2 py-0.5 text-xs font-semibold bg-primary/15 text-primary border-primary/30 truncate">
                  판례 {c.case_no || c.law_id}
                </span>
                <span className="text-[11px] font-mono text-muted-foreground shrink-0 tabular-nums">
                  {c.decided_on ?? ""}
                </span>
              </div>
              <div className="text-sm font-semibold text-card-foreground truncate">
                {c.case_name || `판례 ${c.case_no}`}
              </div>
              <div className="text-[11px] text-muted-foreground">
                {[c.court, c.case_type, c.judgment_type].filter(Boolean).join(" · ")}
              </div>
              {c.holding_excerpt && (
                <p className="text-xs text-muted-foreground leading-relaxed line-clamp-3">
                  {c.holding_excerpt}
                </p>
              )}
            </button>
          ))}
          {total > PAGE_SIZE && (
            <div className="flex items-center justify-between text-xs text-muted-foreground">
              <button
                type="button"
                disabled={offset === 0}
                onClick={() => setOffset(Math.max(0, offset - PAGE_SIZE))}
                className="rounded-xl border border-border bg-card px-3 py-1.5 disabled:opacity-40"
              >
                이전
              </button>
              <span className="font-mono tabular-nums">
                {offset + 1}–{Math.min(offset + PAGE_SIZE, total)} / {total.toLocaleString()}
              </span>
              <button
                type="button"
                disabled={offset + PAGE_SIZE >= total}
                onClick={() => setOffset(offset + PAGE_SIZE)}
                className="rounded-xl border border-border bg-card px-3 py-1.5 disabled:opacity-40"
              >
                다음
              </button>
            </div>
          )}
        </div>

        <div className="rounded-2xl border border-border bg-card p-4 space-y-4 min-w-0 lg:sticky lg:top-4">
          {detailLoading && <p className="text-xs text-muted-foreground">상세 불러오는 중...</p>}
          {!detailLoading && !selected && (
            <p className="text-xs text-muted-foreground">
              왼쪽 목록에서 판례를 선택하면 메타데이터와 본문이 여기 표시됩니다.
            </p>
          )}
          {selected && (
            <>
              <div className="space-y-1">
                <div className="text-sm font-semibold text-card-foreground">
                  {selected.case_name || `판례 ${selected.case_no}`}
                </div>
                <div className="text-[11px] font-mono text-muted-foreground">
                  {selected.law_id} · {selected.case_no}
                </div>
              </div>
              <dl className="grid grid-cols-[72px_1fr] gap-x-3 gap-y-1.5 text-xs">
                {(
                  [
                    ["법원", selected.court],
                    ["선고일", selected.decided_on ?? ""],
                    ["사건종류", selected.case_type],
                    ["판결유형", selected.judgment_type],
                    ["참조조문", selected.cited_statutes],
                    ["참조판례", selected.cited_cases],
                  ] as const
                )
                  .filter(([, v]) => v)
                  .map(([k, v]) => (
                    <div key={k} className="contents">
                      <dt className="text-muted-foreground">{k}</dt>
                      <dd className="text-card-foreground whitespace-pre-wrap break-words">{v}</dd>
                    </div>
                  ))}
              </dl>
              {selected.holding && (
                <section className="space-y-1.5">
                  <h3 className="text-xs font-semibold text-card-foreground">판시사항</h3>
                  <p className="text-xs text-muted-foreground leading-relaxed whitespace-pre-wrap">
                    {selected.holding}
                  </p>
                </section>
              )}
              {selected.sections.map((sec, i) => (
                <section key={`${sec.title}-${i}`} className="space-y-1.5">
                  <h3 className="text-xs font-semibold text-card-foreground">{sec.title}</h3>
                  <p className="text-xs text-muted-foreground leading-relaxed whitespace-pre-wrap">
                    {sec.text}
                  </p>
                </section>
              ))}
              {selected.cited_laws.length > 0 && (
                <section className="space-y-1.5">
                  <h3 className="text-xs font-semibold text-card-foreground">
                    인용 법령 ({selected.cited_laws.length})
                  </h3>
                  <ul className="space-y-1 text-xs text-muted-foreground">
                    {selected.cited_laws.map((c) => (
                      <li key={c.law_id} className="flex justify-between gap-2 min-w-0">
                        <span className="truncate text-card-foreground">{c.name}</span>
                        <span className="shrink-0">{c.level}</span>
                      </li>
                    ))}
                  </ul>
                </section>
              )}
              {selected.findings.length > 0 && (
                <section className="space-y-1.5">
                  <h3 className="text-xs font-semibold text-card-foreground">
                    검증 발견 ({selected.findings.length})
                  </h3>
                  <ul className="space-y-1 text-xs text-muted-foreground">
                    {selected.findings.map((f) => (
                      <li key={String(f.id)}>
                        등급 {f.grade} · {f.finding_kind} — {f.summary}
                      </li>
                    ))}
                  </ul>
                </section>
              )}
            </>
          )}
        </div>
      </div>
    </div>
  );
}

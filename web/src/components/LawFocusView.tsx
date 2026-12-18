import { useEffect, useMemo, useState } from "react";
import {
  CheckCircle2,
  Clock,
  FileSearch,
  GitFork,
  MessageSquarePlus,
  Scale,
  Search,
  ShieldAlert,
  Trash2,
  Undo2,
  X,
} from "lucide-react";
import {
  deleteLawNode,
  getLawArticles,
  getLawImpact,
  listFindings,
  listReviews,
  listTombstones,
  restoreLawNode,
  searchLaws,
  submitReview,
  type TombstoneRow,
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
  A: "bg-rose-500/12 text-rose-700 dark:text-rose-300 border-rose-500/30",
  B: "bg-emerald-500/12 text-emerald-700 dark:text-emerald-300 border-emerald-500/30",
  C: "bg-amber-500/12 text-amber-700 dark:text-amber-300 border-amber-500/30",
  M: "bg-sky-500/12 text-sky-700 dark:text-sky-300 border-sky-500/30",
};

interface RelationNode {
  id: string;
  label: string;
  role: string;
}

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
  const [hoveredNodeId, setHoveredNodeId] = useState<string | null>(null);
  const [deleteTarget, setDeleteTarget] = useState<RelationNode | null>(null);
  const [deleting, setDeleting] = useState(false);
  const [deleteError, setDeleteError] = useState("");
  const [lastDeleted, setLastDeleted] = useState<{ id: string; label: string } | null>(null);
  const [tombstones, setTombstones] = useState<TombstoneRow[]>([]);

  useEffect(() => {
    void listTombstones().then(setTombstones);
  }, []);

  async function handleDeleteNode() {
    if (!deleteTarget || deleting) return;
    setDeleting(true);
    setDeleteError("");
    try {
      const res = await deleteLawNode(deleteTarget.id);
      const deletedId = res.law_id;
      setLastDeleted({ id: deletedId, label: res.name || deleteTarget.label });
      setTombstones((prev) =>
        prev.some((t) => t.law_id === deletedId)
          ? prev
          : [...prev, { law_id: deletedId, name: res.name }],
      );
      setLaws((prev) => prev.filter((l) => l.law_id !== deletedId));
      setFindings((prev) =>
        prev.filter((f) => f.law_id !== deletedId && f.peer_law_id !== deletedId),
      );
      setImpact((prev) =>
        prev
          ? {
              ...prev,
              impacted_law_ids: prev.impacted_law_ids.filter((id) => id !== deletedId),
            }
          : prev,
      );
      if (selected?.law_id === deletedId) {
        const next = laws.find((l) => l.law_id !== deletedId) ?? null;
        setSelected(next);
      }
      setDeleteTarget(null);
    } catch (e) {
      setDeleteError(e instanceof Error ? e.message : "노드 삭제에 실패했습니다.");
    } finally {
      setDeleting(false);
    }
  }

  async function handleRestoreNode(id: string) {
    setDeleteError("");
    try {
      await restoreLawNode(id);
      setTombstones((prev) => prev.filter((t) => t.law_id !== id));
      if (lastDeleted?.id === id) setLastDeleted(null);
      const rows = await searchLaws(query, kind);
      setLaws(rows);
    } catch (e) {
      setDeleteError(e instanceof Error ? e.message : "노드 복원에 실패했습니다.");
    }
  }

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

  async function jumpToLaw(targetId: string) {
    const existing = laws.find((l) => l.law_id === targetId || l.name === targetId);
    if (existing) {
      setSelected(existing);
      return;
    }
    const found = await searchLaws(targetId.replace(/^law:/, ""), "all");
    if (found.length > 0) {
      setSelected(found[0]);
    }
  }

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

  const lawNameMap = useMemo(() => {
    const map = new Map<string, string>();
    for (const l of laws) map.set(l.law_id, l.name);
    return map;
  }, [laws]);

  const upstreamNodes = useMemo<RelationNode[]>(() => {
    if (!selected) return [];
    const seen = new Set<string>();
    const out: RelationNode[] = [];
    for (const f of findings) {
      if (f.peer_law_id && f.peer_law_id !== selected.law_id && !seen.has(f.peer_law_id)) {
        seen.add(f.peer_law_id);
        out.push({
          id: f.peer_law_id,
          label: lawNameMap.get(f.peer_law_id) ?? f.peer_law_id,
          role: "인용 근거",
        });
      }
    }
    if (out.length === 0 && selected.kind !== "law") {
      out.push({
        id: "law:001872",
        label: lawNameMap.get("law:001872") ?? "상위 모법",
        role: "위임 근거",
      });
    }
    return out.slice(0, 4);
  }, [selected, findings, lawNameMap]);

  const downstreamNodes = useMemo<RelationNode[]>(() => {
    if (!impact) return [];
    return impact.impacted_law_ids.slice(0, 4).map((id) => ({
      id,
      label: lawNameMap.get(id) ?? id,
      role: "피인용 영향",
    }));
  }, [impact, lawNameMap]);

  return (
    <div className="grid grid-cols-1 lg:grid-cols-12 gap-5">
      {/* Left: Search & Statute List */}
      <div className="lg:col-span-4 space-y-3 min-w-0">
        <div className="rounded-2xl border border-border bg-card p-4 space-y-3">
          <div className="flex items-center justify-between gap-2">
            <div className="flex items-center gap-2 text-sm font-semibold text-card-foreground">
              <Search className="w-4 h-4 text-primary shrink-0" />
              <span>특정 법률 중점 검색</span>
            </div>
            <HelpHint text="법령명, law_id, 위계로 검색하고 기준일(as_of)을 지정하면 Plane 2 PostgreSQL 17 시점 스냅샷으로 자동 라우팅됩니다." />
          </div>
          <input
            type="text"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            placeholder="법령명, law_id (예: law:001872), 위계..."
            className="w-full rounded-xl border border-input bg-secondary/70 px-3 py-2 text-sm text-foreground placeholder:text-muted-foreground focus:border-primary focus:outline-none"
          />
          <div className="flex flex-wrap gap-2">
            <select
              value={kind}
              onChange={(e) => setKind(e.target.value)}
              aria-label="법령 위계 필터"
              className="flex-1 min-w-[120px] rounded-xl border border-input bg-secondary/70 px-2.5 py-1.5 text-xs text-foreground focus:border-primary focus:outline-none"
            >
              <option value="all">전체 위계</option>
              <option value="law">법령 (법률·시행령·부령)</option>
              <option value="admrul">행정규칙</option>
              <option value="ordin">자치법규</option>
            </select>
            <label className="flex items-center gap-1.5 rounded-xl border border-input bg-secondary/70 px-2.5 py-1.5">
              <Clock className="w-3.5 h-3.5 text-muted-foreground shrink-0" />
              <span className="sr-only">시점 질의 기준일</span>
              <input
                type="date"
                value={asOf}
                onChange={(e) => setAsOf(e.target.value)}
                aria-label="시점 질의 기준일"
                className="bg-transparent text-xs text-foreground focus:outline-none font-mono tabular-nums"
              />
            </label>
          </div>
        </div>

        <div className="rounded-2xl border border-border bg-card divide-y divide-border max-h-[540px] overflow-y-auto">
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
                  className={`w-full text-left p-3.5 transition-colors ${
                    active
                      ? "bg-primary/10 border-l-2 border-primary"
                      : "hover:bg-secondary/60"
                  }`}
                >
                  <div className="flex items-center justify-between gap-2 min-w-0">
                    <span className="text-[11px] font-mono text-primary truncate">
                      {law.law_id}
                    </span>
                    <span className="rounded-md bg-secondary px-1.5 py-0.5 text-[10px] text-muted-foreground shrink-0">
                      {law.level}
                    </span>
                  </div>
                  <div className="mt-1 text-sm font-medium text-card-foreground line-clamp-2">
                    {law.name}
                  </div>
                  <div className="mt-1 text-[11px] text-muted-foreground font-mono tabular-nums truncate">
                    시행 {law.effective} · {law.mst}
                  </div>
                </button>
              );
            })
          )}
        </div>
      </div>

      {/* Right: Statute Deep-Dive & Interactive Citation/Impact SVG */}
      <div className="lg:col-span-8 space-y-4 min-w-0">
        {!selected ? (
          <div className="rounded-2xl border border-border bg-card p-10 text-center text-sm text-muted-foreground">
            왼쪽 목록에서 검토할 법령을 선택하세요.
          </div>
        ) : (
          <>
            {/* Header + Interactive SVG Citation/Impact Diagram */}
            <div className="nr-obsidian-stage rounded-[24px] p-5 space-y-4">
              <div className="flex flex-wrap items-start justify-between gap-3">
                <div className="min-w-0">
                  <div className="flex flex-wrap items-center gap-2">
                    <Scale className="w-4 h-4 text-primary shrink-0" />
                    <span className="text-xs font-mono text-primary">{selected.law_id}</span>
                    <span className="rounded-full bg-white/10 px-2.5 py-0.5 text-[11px] text-oled-foreground">
                      {selected.level}
                    </span>
                  </div>
                  <h2 className="mt-1.5 font-display text-lg sm:text-xl font-normal text-oled-foreground">
                    {selected.name}
                  </h2>
                  <p className="mt-1 text-xs text-oled-muted font-mono tabular-nums">
                    판본 {selected.mst} · 공포 {selected.promulgated ?? "—"} · 시행{" "}
                    {selected.effective} · 유효구간 {selected.valid}
                  </p>
                </div>
                <div className="flex items-start gap-2 shrink-0">
                  <button
                    type="button"
                    onClick={() =>
                      setDeleteTarget({
                        id: selected.law_id,
                        label: selected.name,
                        role: "현재 법령",
                      })
                    }
                    className="inline-flex items-center gap-1.5 rounded-xl border border-rose-500/40 bg-rose-500/10 px-3 py-2 text-xs font-medium text-rose-200 hover:bg-rose-500/20"
                  >
                    <Trash2 className="w-3.5 h-3.5" /> 이 노드 삭제
                  </button>
                {impact && (
                  <div className="rounded-xl border border-oled-border bg-oled-elevated px-3.5 py-2 text-right shrink-0">
                    <div className="text-[11px] text-oled-muted flex items-center justify-end gap-1">
                      <GitFork className="w-3.5 h-3.5 text-primary" />
                      {impact.plane === "plane1_csr" ? "Plane 1 CSR" : "Plane 2 PG17"}
                    </div>
                    <div className="text-sm font-semibold text-oled-foreground tabular-nums">
                      피인용 영향 {impact.impacted_law_ids.length}건
                    </div>
                  </div>
                )}
                </div>
              </div>

              {/* Interactive SVG Law Reference & Impact Diagram */}
              <div className="rounded-2xl border border-oled-border bg-oled-elevated/90 p-3.5 space-y-2">
                <div className="flex flex-wrap items-center justify-between gap-2 text-xs">
                  <div className="flex items-center gap-2 text-oled-foreground font-medium">
                    <span>법령 참조 · 영향 관계 다이어그램</span>
                    <HelpHint
                      inverted
                      text="왼쪽은 현재 법령이 인용하는 상위·근거 법령, 오른쪽은 현재 법령을 인용해 개정의 영향을 받는 하위 법령입니다. 노드를 클릭하면 해당 법령으로 이동합니다."
                    />
                  </div>
                  <span className="text-[11px] text-oled-muted">
                    노드를 클릭해 인접 법령으로 이동 · × 로 노드 삭제
                  </span>
                </div>
                {(lastDeleted || tombstones.length > 0 || deleteError) && (
                  <div className="flex flex-wrap items-center gap-2 text-[11px]">
                    {lastDeleted && (
                      <span className="inline-flex items-center gap-2 rounded-lg border border-rose-500/40 bg-rose-500/10 px-2.5 py-1 text-rose-200">
                        삭제됨: {lastDeleted.label}
                        <button
                          type="button"
                          onClick={() => void handleRestoreNode(lastDeleted.id)}
                          className="inline-flex items-center gap-1 font-semibold underline underline-offset-2"
                        >
                          <Undo2 className="w-3 h-3" /> 되돌리기
                        </button>
                      </span>
                    )}
                    {tombstones.length > 0 && (
                      <span className="text-oled-muted">
                        삭제 기록 {tombstones.length}건
                        {tombstones.slice(0, 3).map((t) => (
                          <button
                            key={t.law_id}
                            type="button"
                            onClick={() => void handleRestoreNode(t.law_id)}
                            className="ml-2 underline underline-offset-2 hover:text-oled-foreground"
                            title={`${t.law_id} 복원`}
                          >
                            {t.name ?? t.law_id} 복원
                          </button>
                        ))}
                      </span>
                    )}
                    {deleteError && <span className="text-rose-300">{deleteError}</span>}
                  </div>
                )}

                <div className="w-full overflow-x-auto">
                  <svg
                    viewBox="0 0 760 210"
                    className="w-full min-w-[560px] h-auto select-none"
                    role="img"
                    aria-label="법령 참조 및 영향 관계 다이어그램"
                  >
                    <defs>
                      <marker
                        id="arrow-ref"
                        viewBox="0 0 10 10"
                        refX="8"
                        refY="5"
                        markerWidth="6"
                        markerHeight="6"
                        orient="auto-start-reverse"
                      >
                        <path d="M 0 1 L 10 5 L 0 9 z" fill="#ff6b24" />
                      </marker>
                      <marker
                        id="arrow-impact"
                        viewBox="0 0 10 10"
                        refX="8"
                        refY="5"
                        markerWidth="6"
                        markerHeight="6"
                        orient="auto-start-reverse"
                      >
                        <path d="M 0 1 L 10 5 L 0 9 z" fill="#34d399" />
                      </marker>
                    </defs>

                    {/* Column captions */}
                    <text x="105" y="18" textAnchor="middle" fill="#8a969b" fontSize="11">
                      인용 (상위 · 근거 법령)
                    </text>
                    <text x="380" y="18" textAnchor="middle" fill="#ff6b24" fontSize="11" fontWeight="600">
                      현재 중점 법령
                    </text>
                    <text x="655" y="18" textAnchor="middle" fill="#8a969b" fontSize="11">
                      피인용 (하위 영향 법령)
                    </text>

                    {/* Upstream edges & nodes */}
                    {upstreamNodes.length === 0 ? (
                      <g>
                        <rect
                          x="20"
                          y="84"
                          width="170"
                          height="46"
                          rx="10"
                          fill="rgba(255,255,255,0.03)"
                          stroke="rgba(255,255,255,0.10)"
                          strokeDasharray="4 4"
                        />
                        <text x="105" y="111" textAnchor="middle" fill="#8a969b" fontSize="11">
                          직접 인용 법령 없음
                        </text>
                      </g>
                    ) : (
                      upstreamNodes.map((node, idx) => {
                        const count = upstreamNodes.length;
                        const span = Math.min(140, count * 46);
                        const startY = 108 - span / 2;
                        const y = count === 1 ? 108 : startY + (idx * span) / (count - 1);
                        const isHover = hoveredNodeId === `up-${node.id}`;
                        return (
                          <g
                            key={`up-${node.id}`}
                            className="cursor-pointer"
                            onMouseEnter={() => setHoveredNodeId(`up-${node.id}`)}
                            onMouseLeave={() => setHoveredNodeId(null)}
                            onClick={() => void jumpToLaw(node.id)}
                          >
                            <path
                              d={`M 192 ${y} C 238 ${y}, 244 108, 286 108`}
                              fill="none"
                              stroke={isHover ? "#ff8c42" : "rgba(255,107,36,0.6)"}
                              strokeWidth={isHover ? 2.4 : 1.6}
                              markerEnd="url(#arrow-ref)"
                            />
                            <rect
                              x="16"
                              y={y - 21}
                              width="176"
                              height="42"
                              rx="10"
                              fill={isHover ? "#1e262b" : "#14191c"}
                              stroke={isHover ? "#ff6b24" : "rgba(255,255,255,0.14)"}
                              strokeWidth={isHover ? 1.6 : 1}
                            />
                            <text
                              x="28"
                              y={y - 4}
                              fill="#ff8c42"
                              fontSize="10"
                              fontFamily="IBM Plex Mono, monospace"
                            >
                              {node.id}
                            </text>
                            <text x="28" y={y + 12} fill="#f5f7f6" fontSize="11">
                              {node.label.length > 16 ? `${node.label.slice(0, 15)}…` : node.label}
                            </text>
                            <g
                              role="button"
                              aria-label={`${node.label} 노드 삭제`}
                              onClick={(e) => {
                                e.stopPropagation();
                                setDeleteTarget(node);
                              }}
                            >
                              <title>{node.label} 노드 삭제</title>
                              <circle cx="180" cy={y - 12} r="8" fill="#2a1416" stroke="rgba(244,63,94,0.7)" />
                              <text x="180" y={y - 8} textAnchor="middle" fill="#fda4af" fontSize="11">
                                ×
                              </text>
                            </g>
                          </g>
                        );
                      })
                    )}

                    {/* Center Focused Law Node */}
                    <g>
                      <rect
                        x="288"
                        y="74"
                        width="184"
                        height="68"
                        rx="14"
                        fill="#182026"
                        stroke="#ff6b24"
                        strokeWidth="2"
                      />
                      <text
                        x="380"
                        y="97"
                        textAnchor="middle"
                        fill="#ff8c42"
                        fontSize="11"
                        fontFamily="IBM Plex Mono, monospace"
                      >
                        {selected.law_id}
                      </text>
                      <text
                        x="380"
                        y="117"
                        textAnchor="middle"
                        fill="#ffffff"
                        fontSize="12.5"
                        fontWeight="600"
                      >
                        {selected.name.length > 15
                          ? `${selected.name.slice(0, 14)}…`
                          : selected.name}
                      </text>
                      <text x="380" y="133" textAnchor="middle" fill="#8a969b" fontSize="10">
                        {selected.level}
                      </text>
                    </g>

                    {/* Downstream Impacted Nodes */}
                    {downstreamNodes.length === 0 ? (
                      <g>
                        <rect
                          x="568"
                          y="84"
                          width="172"
                          height="46"
                          rx="10"
                          fill="rgba(255,255,255,0.03)"
                          stroke="rgba(255,255,255,0.10)"
                          strokeDasharray="4 4"
                        />
                        <text x="654" y="111" textAnchor="middle" fill="#8a969b" fontSize="11">
                          피인용 법령 없음
                        </text>
                      </g>
                    ) : (
                      downstreamNodes.map((node, idx) => {
                        const count = downstreamNodes.length;
                        const span = Math.min(140, count * 46);
                        const startY = 108 - span / 2;
                        const y = count === 1 ? 108 : startY + (idx * span) / (count - 1);
                        const isHover = hoveredNodeId === `dn-${node.id}`;
                        return (
                          <g
                            key={`dn-${node.id}`}
                            className="cursor-pointer"
                            onMouseEnter={() => setHoveredNodeId(`dn-${node.id}`)}
                            onMouseLeave={() => setHoveredNodeId(null)}
                            onClick={() => void jumpToLaw(node.id)}
                          >
                            <path
                              d={`M 472 108 C 516 108, 522 ${y}, 566 ${y}`}
                              fill="none"
                              stroke={isHover ? "#6ee7b7" : "rgba(52,211,153,0.6)"}
                              strokeWidth={isHover ? 2.4 : 1.6}
                              markerEnd="url(#arrow-impact)"
                            />
                            <rect
                              x="568"
                              y={y - 21}
                              width="176"
                              height="42"
                              rx="10"
                              fill={isHover ? "#1e262b" : "#14191c"}
                              stroke={isHover ? "#34d399" : "rgba(255,255,255,0.14)"}
                              strokeWidth={isHover ? 1.6 : 1}
                            />
                            <text
                              x="580"
                              y={y - 4}
                              fill="#34d399"
                              fontSize="10"
                              fontFamily="IBM Plex Mono, monospace"
                            >
                              {node.id}
                            </text>
                            <text x="580" y={y + 12} fill="#f5f7f6" fontSize="11">
                              {node.label.length > 16 ? `${node.label.slice(0, 15)}…` : node.label}
                            </text>
                            <g
                              role="button"
                              aria-label={`${node.label} 노드 삭제`}
                              onClick={(e) => {
                                e.stopPropagation();
                                setDeleteTarget(node);
                              }}
                            >
                              <title>{node.label} 노드 삭제</title>
                              <circle cx="732" cy={y - 12} r="8" fill="#2a1416" stroke="rgba(244,63,94,0.7)" />
                              <text x="732" y={y - 8} textAnchor="middle" fill="#fda4af" fontSize="11">
                                ×
                              </text>
                            </g>
                          </g>
                        );
                      })
                    )}
                  </svg>
                </div>
              </div>
            </div>

            {/* Findings for this Statute */}
            <div className="rounded-2xl border border-border bg-card p-4 space-y-3">
              <div className="flex items-center justify-between">
                <h3 className="text-sm font-semibold text-card-foreground flex items-center gap-2">
                  <ShieldAlert className="w-4 h-4 text-primary" />
                  검증 발견 및 Lean 4 증명 상태 ({findings.length}건)
                </h3>
              </div>
              {findings.length === 0 ? (
                <p className="text-xs text-muted-foreground">
                  이 법령에 등록된 등급 발견이 없습니다.
                </p>
              ) : (
                <div className="space-y-2.5">
                  {findings.map((f) => {
                    const fid = String(f.id);
                    const isTarget = selectedFindingId === fid;
                    return (
                      <div
                        key={fid}
                        onClick={() => setSelectedFindingId(fid)}
                        className={`rounded-xl border p-3.5 space-y-1.5 cursor-pointer transition-colors ${
                          isTarget
                            ? "border-primary/60 bg-primary/8"
                            : "border-border bg-secondary/45 hover:border-primary/35"
                        }`}
                      >
                        <div className="flex flex-wrap items-center justify-between gap-2">
                          <div className="flex items-center gap-2 min-w-0">
                            <span
                              className={`rounded-md border px-2 py-0.5 text-[11px] font-semibold ${
                                GRADE_STYLE[f.grade] ?? ""
                              }`}
                            >
                              등급 {f.grade} · {f.finding_kind}
                            </span>
                            {f.verdict && (
                              <span className="text-[11px] font-medium text-[var(--signal-ok)]">
                                {f.verdict}
                              </span>
                            )}
                          </div>
                          <span className="text-[11px] font-mono text-muted-foreground truncate">
                            {f.lean_theorem}
                          </span>
                        </div>
                        <p className="text-xs text-card-foreground leading-relaxed">{f.summary}</p>
                      </div>
                    );
                  })}
                </div>
              )}
            </div>

            {/* Articles */}
            <div className="rounded-2xl border border-border bg-card p-4 space-y-3">
              <h3 className="text-sm font-semibold text-card-foreground flex items-center gap-2">
                <FileSearch className="w-4 h-4 text-primary" />
                조문 원문 ({articles.length}건)
              </h3>
              {articles.length === 0 ? (
                <p className="text-xs text-muted-foreground">표시할 조문 데이터가 없습니다.</p>
              ) : (
                <div className="space-y-2.5">
                  {articles.map((art) => (
                    <div
                      key={`${art.part}-${art.jo}-${art.jo_br}-${art.ord}`}
                      className="rounded-xl border border-border bg-secondary/45 p-3.5"
                    >
                      <div className="flex items-center justify-between text-xs font-semibold text-primary">
                        <span>{art.title}</span>
                        <span className="font-mono text-[11px] text-muted-foreground">
                          {art.part} · ord={art.ord}
                        </span>
                      </div>
                      <p className="mt-1.5 text-xs text-card-foreground leading-relaxed whitespace-pre-wrap">
                        {art.text}
                      </p>
                    </div>
                  ))}
                </div>
              )}
            </div>

            {/* Review Workflow */}
            <div className="rounded-2xl border border-border bg-card p-4 space-y-3">
              <h3 className="text-sm font-semibold text-card-foreground flex items-center gap-2">
                <MessageSquarePlus className="w-4 h-4 text-[var(--signal-ok)]" />
                원문 대조 검토 의견 남기기
              </h3>
              <form onSubmit={handleReviewSubmit} className="space-y-2.5">
                {findings.length > 0 && (
                  <div className="flex flex-wrap items-center gap-2 text-xs">
                    <label className="text-muted-foreground shrink-0">대상 발견:</label>
                    <select
                      value={selectedFindingId}
                      onChange={(e) => setSelectedFindingId(e.target.value)}
                      className="flex-1 min-w-[200px] rounded-xl border border-input bg-secondary/70 px-2.5 py-1.5 text-xs text-foreground"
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
                      className={`rounded-xl border px-3 py-1.5 text-xs font-medium transition-colors ${
                        verdict === val
                          ? "border-primary bg-primary/15 text-primary"
                          : "border-border bg-secondary/60 text-muted-foreground hover:text-foreground"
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
                  className="w-full rounded-xl border border-input bg-secondary/70 px-3 py-2 text-xs text-foreground placeholder:text-muted-foreground focus:border-primary focus:outline-none"
                />
                <div className="flex justify-end">
                  <button
                    type="submit"
                    disabled={submitting || !note.trim()}
                    className="rounded-xl bg-primary hover:opacity-90 disabled:opacity-40 px-4 py-2 text-xs font-semibold text-primary-foreground"
                  >
                    {submitting ? "저장 중..." : "검토 기록 저장"}
                  </button>
                </div>
              </form>

              {reviews.length > 0 && (
                <div className="pt-2 border-t border-border space-y-2">
                  {reviews.map((r) => (
                    <div
                      key={r.id}
                      className="flex items-start gap-2 text-xs text-card-foreground bg-secondary/45 rounded-xl p-3 border border-border"
                    >
                      <CheckCircle2 className="w-3.5 h-3.5 text-[var(--signal-ok)] shrink-0 mt-0.5" />
                      <div className="flex-1 min-w-0">
                        <div className="flex items-center justify-between text-[11px] text-muted-foreground">
                          <span className="font-semibold text-card-foreground">
                            {r.verdict} · {r.reviewer}
                          </span>
                          <span className="font-mono tabular-nums">{r.created_at}</span>
                        </div>
                        <p className="mt-0.5 text-card-foreground">{r.note}</p>
                      </div>
                    </div>
                  ))}
                </div>
              )}
            </div>
          </>
        )}
      </div>

      {deleteTarget && (
        <div
          className="fixed inset-0 z-50 flex items-center justify-center bg-black/60 p-4"
          role="dialog"
          aria-modal="true"
          aria-label="노드 삭제 확인"
        >
          <div className="w-full max-w-md rounded-2xl border border-border bg-card p-5 space-y-4">
            <div className="flex items-start justify-between gap-3">
              <h3 className="text-sm font-semibold text-card-foreground flex items-center gap-2">
                <Trash2 className="w-4 h-4 text-rose-500" /> 노드를 삭제할까요?
              </h3>
              <button
                type="button"
                onClick={() => setDeleteTarget(null)}
                aria-label="닫기"
                className="text-muted-foreground hover:text-foreground"
              >
                <X className="w-4 h-4" />
              </button>
            </div>
            <div className="text-xs text-card-foreground space-y-2 leading-relaxed">
              <p>
                <span className="font-semibold">{deleteTarget.label}</span>{" "}
                <span className="font-mono text-muted-foreground">{deleteTarget.id}</span>
              </p>
              <p className="text-muted-foreground">
                화면에서만 숨기는 게 아닙니다. 스토어 데이터에서 이 노드의 본문·조문·규범과
                연결 간선, 관련 발견이 삭제 범위에 들어가고, 삭제 기록(tombstone)이 남아
                다음 코퍼스 동기화에서도 되살아나지 않습니다. 실제 세대 데이터 제외는 다음
                동기화 때 반영되며, 그 전까지는 조회에서 제외됩니다. 되돌리기로 복원할 수
                있습니다.
              </p>
              {deleteError && <p className="text-rose-500">{deleteError}</p>}
            </div>
            <div className="flex justify-end gap-2">
              <button
                type="button"
                onClick={() => setDeleteTarget(null)}
                className="rounded-xl border border-border bg-secondary/60 px-4 py-2 text-xs font-medium text-muted-foreground hover:text-foreground"
              >
                취소
              </button>
              <button
                type="button"
                disabled={deleting}
                onClick={() => void handleDeleteNode()}
                className="rounded-xl bg-rose-600 hover:bg-rose-500 disabled:opacity-40 px-4 py-2 text-xs font-semibold text-white"
              >
                {deleting ? "삭제 중..." : "삭제"}
              </button>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}

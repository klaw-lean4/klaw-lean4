import { useEffect, useState } from "react";
import {
  BarChart3,
  Cpu,
  Database,
  Gavel,
  Moon,
  Scale,
  Server,
  ShieldAlert,
  Sun,
} from "lucide-react";
import { checkBackendHealth } from "./api/client";
import { CasesView } from "./components/CasesView";
import { CorpusView } from "./components/CorpusView";
import { LawFocusView } from "./components/LawFocusView";
import { MetricsView } from "./components/MetricsView";
import { PipelineView } from "./components/PipelineView";
import { WorkersView } from "./components/WorkersView";
import { StudioThemeProvider, useStudioTheme } from "./theme";
import type { TabId } from "./types";

const TABS: Array<{ id: TabId; label: string; shortLabel: string; icon: typeof Scale }> = [
  { id: "law-focus", label: "특정 법률 중점 검토", shortLabel: "법률 검토", icon: Scale },
  { id: "cases", label: "판례 검토", shortLabel: "판례", icon: Gavel },
  { id: "workers", label: "원격 워커 · GPU 배치", shortLabel: "워커·GPU", icon: Server },
  { id: "pipeline", label: "2-Plane · Lean 4 인증서", shortLabel: "파이프라인", icon: Cpu },
  { id: "corpus", label: "코퍼스 · 발견 탐색", shortLabel: "코퍼스", icon: ShieldAlert },
  { id: "metrics", label: "성능 · 메트릭", shortLabel: "메트릭", icon: BarChart3 },
];

function PortalShell() {
  const [tab, setTab] = useState<TabId>("law-focus");
  const [liveApi, setLiveApi] = useState<boolean>(false);
  const { theme, toggleTheme } = useStudioTheme();

  useEffect(() => {
    void checkBackendHealth().then(setLiveApi);
  }, []);

  return (
    <div className="relative min-h-screen bg-background text-foreground">
      <div className="nr-ambient-aura" aria-hidden="true" />

      {/* Borderless Top Header */}
      <header className="relative z-20 h-14 max-w-[1300px] mx-auto px-4 sm:px-6 flex items-center justify-between gap-3">
        <div className="flex items-center gap-2.5 min-w-0">
          <div className="w-8 h-8 rounded-xl bg-primary/15 border border-primary/35 flex items-center justify-center shrink-0">
            <Database className="w-4 h-4 text-primary" />
          </div>
          <div className="min-w-0 flex items-baseline gap-2">
            <span className="font-display text-sm font-normal tracking-tight text-foreground shrink-0">
              klaw-lean4
            </span>
            <span className="hidden md:inline text-xs text-muted-foreground truncate">
              2-Plane 검증 · 원격 GPU 워커 · 법령 검토 포털
            </span>
          </div>
        </div>

        <div className="flex items-center gap-2 shrink-0">
          <span
            className={`inline-flex items-center gap-1.5 rounded-full px-2.5 py-1 text-[11px] font-medium border ${
              liveApi
                ? "border-[var(--signal-ok)]/30 bg-[var(--signal-ok)]/10 text-[var(--signal-ok)]"
                : "border-[var(--signal-warn)]/35 bg-[var(--signal-warn)]/10 text-[var(--signal-warn)]"
            }`}
          >
            <span
              className={`w-1.5 h-1.5 rounded-full ${
                liveApi ? "bg-[var(--signal-ok)]" : "bg-[var(--signal-warn)]"
              }`}
            />
            <span className="hidden sm:inline">
              {liveApi ? "klaw-serve 실시간 연동" : "오프라인 스냅샷 모드 (2026-12-09)"}
            </span>
            <span className="sm:hidden">{liveApi ? "실시간" : "스냅샷"}</span>
          </span>

          <button
            type="button"
            onClick={toggleTheme}
            aria-label={theme === "mist" ? "Obsidian Night 다크 모드로 전환" : "Silver-Mist 라이트 모드로 전환"}
            className="inline-flex items-center gap-1.5 rounded-full border border-border bg-card/85 px-2.5 py-1 text-[11px] font-medium text-foreground hover:bg-card"
          >
            {theme === "mist" ? (
              <>
                <Moon className="w-3.5 h-3.5 text-muted-foreground" />
                <span className="hidden sm:inline">Obsidian</span>
              </>
            ) : (
              <>
                <Sun className="w-3.5 h-3.5 text-primary" />
                <span className="hidden sm:inline">Silver-Mist</span>
              </>
            )}
          </button>
        </div>
      </header>

      {/* Main Content with bottom clearance for Liquid Glass Dock */}
      <main className="relative z-10 max-w-[1300px] mx-auto px-4 sm:px-6 pt-2 pb-28">
        {tab === "law-focus" && <LawFocusView />}
        {tab === "cases" && <CasesView />}
        {tab === "workers" && <WorkersView />}
        {tab === "pipeline" && <PipelineView />}
        {tab === "corpus" && <CorpusView />}
        {tab === "metrics" && <MetricsView />}
      </main>

      {/* Bottom-Center Liquid Glass Floating Dock (5 Tabs) */}
      <nav
        aria-label="주 탐색 도크"
        className="fixed bottom-4 sm:bottom-5 inset-x-0 mx-auto w-fit max-w-[calc(100vw-16px)] z-40 nr-liquid-dock px-1.5 py-1.5 flex items-center gap-1"
      >
        {TABS.map((t) => {
          const Icon = t.icon;
          const active = tab === t.id;
          return (
            <button
              key={t.id}
              type="button"
              onClick={() => setTab(t.id)}
              aria-current={active ? "page" : undefined}
              aria-label={t.label}
              title={t.label}
              className={`flex items-center justify-center gap-1.5 rounded-full p-3 sm:px-3.5 sm:py-2 text-[11px] sm:text-xs font-medium whitespace-nowrap shrink-0 ${
                active
                  ? "nr-liquid-btn-active"
                  : "text-foreground/75 hover:text-foreground hover:bg-black/5 dark:hover:bg-white/8"
              }`}
            >
              <Icon className="w-4 h-4 sm:w-3.5 sm:h-3.5 shrink-0" />
              <span className="hidden sm:inline md:hidden">{t.shortLabel}</span>
              <span className="hidden md:inline">{t.label}</span>
            </button>
          );
        })}
      </nav>
    </div>
  );
}

export function App() {
  return (
    <StudioThemeProvider>
      <PortalShell />
    </StudioThemeProvider>
  );
}

export default App;

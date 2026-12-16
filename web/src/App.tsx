import { useEffect, useLayoutEffect, useState } from "react";
import { Cpu, Moon, Scale, Server, ShieldAlert, Sun } from "lucide-react";
import { checkBackendHealth } from "./api/client";
import { CorpusView } from "./components/CorpusView";
import { LawFocusView } from "./components/LawFocusView";
import { PipelineView } from "./components/PipelineView";
import { WorkersView } from "./components/WorkersView";
import type { TabId } from "./types";

type ThemeId = "mist" | "obsidian";

const TABS: Array<{ id: TabId; label: string; shortLabel: string; icon: typeof Scale }> = [
  { id: "law-focus", label: "특정 법률 중점 검토", shortLabel: "법령 검토", icon: Scale },
  { id: "workers", label: "원격 워커 · GPU 배치", shortLabel: "원격 워커", icon: Server },
  { id: "pipeline", label: "2-Plane · Lean 4", shortLabel: "2-Plane", icon: Cpu },
  { id: "corpus", label: "코퍼스 · 발견 탐색", shortLabel: "코퍼스", icon: ShieldAlert },
];

export function App() {
  const [tab, setTab] = useState<TabId>("law-focus");
  const [liveApi, setLiveApi] = useState<boolean>(false);
  const [theme, setTheme] = useState<ThemeId>(() => {
    try {
      return localStorage.getItem("klaw-theme") === "obsidian" ? "obsidian" : "mist";
    } catch {
      return "mist";
    }
  });

  useEffect(() => {
    void checkBackendHealth().then(setLiveApi);
  }, []);

  useLayoutEffect(() => {
    const root = document.documentElement;
    root.setAttribute("data-theme-switching", "1");
    root.setAttribute("data-theme", theme);
    root.classList.toggle("dark", theme === "obsidian");
    try {
      localStorage.setItem("klaw-theme", theme);
    } catch {
      // ignore storage errors
    }
    void root.offsetWidth;
    const frame = requestAnimationFrame(() => {
      root.removeAttribute("data-theme-switching");
    });
    return () => {
      cancelAnimationFrame(frame);
      root.removeAttribute("data-theme-switching");
    };
  }, [theme]);

  return (
    <div className="relative min-h-screen bg-background text-foreground">
      <div className="nr-ambient-aura" aria-hidden="true" />

      <header className="relative z-20 h-14 border-b border-border/70 bg-background/75 backdrop-blur-md sticky top-0">
        <div className="max-w-[1320px] mx-auto px-4 sm:px-6 h-full flex items-center justify-between gap-3">
          <div className="flex items-center gap-2.5 min-w-0">
            <div className="size-8 shrink-0 rounded-lg bg-oled border border-oled-border flex items-center justify-center shadow-sm">
              <span className="size-2.5 rounded-sm bg-primary" />
            </div>
            <div className="flex items-baseline gap-2.5 min-w-0">
              <span className="font-display font-semibold text-base tracking-tight text-foreground shrink-0">
                klaw-lean4
              </span>
              <span className="hidden md:inline text-xs text-muted-foreground truncate">
                2-Plane 검증 · 원격 GPU 워커 · 법령 검토 포털
              </span>
            </div>
          </div>

          <div className="flex items-center gap-2 shrink-0">
            <span
              className={
                "inline-flex items-center gap-1.5 rounded-full px-2.5 py-1 text-[11px] font-medium border max-w-[230px] overflow-hidden " +
                (liveApi
                  ? "border-signal-ok/30 bg-signal-ok/10 text-signal-ok"
                  : "border-signal-warn/30 bg-signal-warn/10 text-signal-warn")
              }
            >
              <span
                className={
                  "size-1.5 shrink-0 rounded-full " +
                  (liveApi ? "bg-signal-ok" : "bg-signal-warn")
                }
              />
              <span className="truncate">
                {liveApi ? "klaw-serve 실시간 연동" : "오프라인 스냅샷 (2026-12-09)"}
              </span>
            </span>

            <button
              type="button"
              onClick={() => setTheme((prev) => (prev === "mist" ? "obsidian" : "mist"))}
              aria-label={theme === "mist" ? "Obsidian Night 테마로 전환" : "Silver-Mist 테마로 전환"}
              className="inline-flex size-8 items-center justify-center rounded-full border border-border bg-card text-foreground hover:border-primary/40 hover:text-primary"
            >
              {theme === "mist" ? <Moon className="size-3.5" /> : <Sun className="size-3.5" />}
            </button>
          </div>
        </div>
      </header>

      <main className="relative z-10 max-w-[1320px] mx-auto px-4 sm:px-6 pt-5 pb-28">
        {tab === "law-focus" && <LawFocusView />}
        {tab === "workers" && <WorkersView />}
        {tab === "pipeline" && <PipelineView />}
        {tab === "corpus" && <CorpusView />}
      </main>

      <nav
        aria-label="주 작업 공간 전환"
        className="fixed bottom-4 inset-x-0 mx-auto w-fit max-w-[calc(100vw-20px)] z-40 nr-liquid-dock p-1.5 flex items-center gap-1 overflow-x-auto"
      >
        {TABS.map((t) => {
          const Icon = t.icon;
          const active = tab === t.id;
          return (
            <button
              key={t.id}
              type="button"
              data-active={active ? "true" : "false"}
              onClick={() => setTab(t.id)}
              className="nr-liquid-btn flex items-center gap-1.5 px-3 sm:px-4 py-2 text-[11px] sm:text-xs font-medium whitespace-nowrap shrink-0 text-foreground/80"
            >
              <Icon className="size-3.5 shrink-0" />
              <span className="sm:hidden">{t.shortLabel}</span>
              <span className="hidden sm:inline">{t.label}</span>
            </button>
          );
        })}
      </nav>
    </div>
  );
}

export default App;

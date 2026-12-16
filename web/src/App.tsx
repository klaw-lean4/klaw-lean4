import { useEffect, useState } from "react";
import { Cpu, Database, Scale, Server, ShieldAlert } from "lucide-react";
import { checkBackendHealth } from "./api/client";
import { CorpusView } from "./components/CorpusView";
import { LawFocusView } from "./components/LawFocusView";
import { PipelineView } from "./components/PipelineView";
import { WorkersView } from "./components/WorkersView";
import type { TabId } from "./types";

const TABS: Array<{ id: TabId; label: string; icon: typeof Scale }> = [
  { id: "law-focus", label: "특정 법률 중점 검토", icon: Scale },
  { id: "workers", label: "원격 워커 · GPU 배치", icon: Server },
  { id: "pipeline", label: "2-Plane · Lean 4 인증서", icon: Cpu },
  { id: "corpus", label: "코퍼스 · 발견 탐색", icon: ShieldAlert },
];

export function App() {
  const [tab, setTab] = useState<TabId>("law-focus");
  const [liveApi, setLiveApi] = useState<boolean>(false);

  useEffect(() => {
    void checkBackendHealth().then(setLiveApi);
  }, []);

  return (
    <div className="min-h-screen bg-slate-950 text-slate-100">
      <header className="border-b border-slate-800/80 bg-slate-950/90 backdrop-blur sticky top-0 z-20">
        <div className="max-w-7xl mx-auto px-4 sm:px-6 h-14 flex items-center justify-between gap-4">
          <div className="flex items-center gap-2.5">
            <div className="w-8 h-8 rounded-lg bg-indigo-600/20 border border-indigo-500/40 flex items-center justify-center">
              <Database className="w-4 h-4 text-indigo-400" />
            </div>
            <div>
              <span className="font-bold text-sm tracking-tight text-slate-50">klaw-lean4</span>
              <span className="hidden sm:inline ml-2 text-xs text-slate-400">
                2-Plane 검증 · 원격 GPU 워커 · 법령 검토 포털
              </span>
            </div>
          </div>

          <div className="flex items-center gap-2">
            <span
              className={`inline-flex items-center gap-1.5 rounded-full px-2.5 py-1 text-[11px] font-medium border ${
                liveApi
                  ? "border-emerald-500/30 bg-emerald-500/10 text-emerald-300"
                  : "border-amber-500/30 bg-amber-500/10 text-amber-300"
              }`}
            >
              <span
                className={`w-1.5 h-1.5 rounded-full ${
                  liveApi ? "bg-emerald-400" : "bg-amber-400"
                }`}
              />
              {liveApi ? "klaw-serve 실시간 연동" : "오프라인 스냅샷 모드 (2026-12-09)"}
            </span>
          </div>
        </div>

        <nav className="max-w-7xl mx-auto px-4 sm:px-6 flex gap-1 overflow-x-auto">
          {TABS.map((t) => {
            const Icon = t.icon;
            const active = tab === t.id;
            return (
              <button
                key={t.id}
                onClick={() => setTab(t.id)}
                className={`flex items-center gap-2 px-3.5 py-2.5 text-xs font-medium border-b-2 whitespace-nowrap transition-colors ${
                  active
                    ? "border-indigo-400 text-indigo-300"
                    : "border-transparent text-slate-400 hover:text-slate-200"
                }`}
              >
                <Icon className="w-3.5 h-3.5" />
                {t.label}
              </button>
            );
          })}
        </nav>
      </header>

      <main className="max-w-7xl mx-auto px-4 sm:px-6 py-6">
        {tab === "law-focus" && <LawFocusView />}
        {tab === "workers" && <WorkersView />}
        {tab === "pipeline" && <PipelineView />}
        {tab === "corpus" && <CorpusView />}
      </main>
    </div>
  );
}

export default App;

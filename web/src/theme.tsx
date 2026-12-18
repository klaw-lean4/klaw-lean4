import { createContext, useContext, useEffect, useState } from "react";

export type StudioTheme = "mist" | "obsidian";

interface ThemeCtx {
  theme: StudioTheme;
  toggleTheme: () => void;
}

const ThemeContext = createContext<ThemeCtx>({
  theme: "mist",
  toggleTheme: () => {},
});

export function StudioThemeProvider({ children }: { children: React.ReactNode }) {
  const [theme, setTheme] = useState<StudioTheme>(() => {
    if (typeof window === "undefined") return "mist";
    const saved = window.localStorage.getItem("klaw-portal-theme");
    return saved === "obsidian" ? "obsidian" : "mist";
  });

  useEffect(() => {
    const root = document.documentElement;
    root.setAttribute("data-theme-switching", "1");
    root.setAttribute("data-theme", theme);
    void root.offsetHeight;
    const raf = requestAnimationFrame(() => {
      root.removeAttribute("data-theme-switching");
    });
    try {
      window.localStorage.setItem("klaw-portal-theme", theme);
    } catch {
      // ignore storage errors
    }
    return () => cancelAnimationFrame(raf);
  }, [theme]);

  const toggleTheme = () => setTheme((prev) => (prev === "mist" ? "obsidian" : "mist"));

  return (
    <ThemeContext.Provider value={{ theme, toggleTheme }}>
      {children}
    </ThemeContext.Provider>
  );
}

export function useStudioTheme() {
  return useContext(ThemeContext);
}

import { useState } from "react";

interface HelpHintProps {
  text: string;
  align?: "left" | "right" | "center";
  inverted?: boolean;
}

export function HelpHint({ text, align = "center", inverted = false }: HelpHintProps) {
  const [open, setOpen] = useState(false);

  const posClass =
    align === "left"
      ? "left-0"
      : align === "right"
        ? "right-0"
        : "left-1/2 -translate-x-1/2";

  return (
    <span
      className="relative inline-flex items-center align-middle"
      onMouseEnter={() => setOpen(true)}
      onMouseLeave={() => setOpen(false)}
    >
      <span
        role="button"
        tabIndex={0}
        aria-label={text}
        onClick={(e) => {
          e.stopPropagation();
          setOpen((v) => !v);
        }}
        onFocus={() => setOpen(true)}
        onBlur={() => setOpen(false)}
        onKeyDown={(e) => {
          if (e.key === "Enter" || e.key === " ") {
            e.preventDefault();
            e.stopPropagation();
            setOpen((v) => !v);
          } else if (e.key === "Escape") {
            setOpen(false);
          }
        }}
        className={`inline-flex h-4 w-4 items-center justify-center rounded-full border text-[10px] font-mono font-semibold cursor-pointer select-none transition-colors ${
          inverted
            ? "border-white/20 bg-white/10 text-white/75 hover:border-primary/70 hover:text-white"
            : "border-border bg-secondary text-muted-foreground hover:border-primary/60 hover:text-foreground"
        }`}
      >
        ?
      </span>
      {open && (
        <span
          role="tooltip"
          className={`pointer-events-none absolute bottom-full mb-2 z-50 w-60 rounded-xl border px-3 py-2 text-[11px] leading-relaxed shadow-xl ${posClass} ${
            inverted
              ? "border-white/15 bg-[#14191c] text-[#f5f7f6]"
              : "border-border bg-popover text-popover-foreground"
          }`}
        >
          {text}
        </span>
      )}
    </span>
  );
}

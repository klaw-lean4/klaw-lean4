import { useState } from "react";

interface HelpHintProps {
  text: string;
}

export function HelpHint({ text }: HelpHintProps) {
  const [open, setOpen] = useState(false);

  return (
    <span
      className="relative inline-flex items-center"
      onMouseEnter={() => setOpen(true)}
      onMouseLeave={() => setOpen(false)}
    >
      <span
        role="button"
        tabIndex={0}
        aria-label={text}
        onFocus={() => setOpen(true)}
        onBlur={() => setOpen(false)}
        onClick={(e) => {
          e.preventDefault();
          e.stopPropagation();
          setOpen((v) => !v);
        }}
        onPointerDown={(e) => e.stopPropagation()}
        onKeyDown={(e) => {
          if (e.key === "Enter" || e.key === " ") {
            e.preventDefault();
            e.stopPropagation();
            setOpen((v) => !v);
          } else if (e.key === "Escape") {
            setOpen(false);
          }
        }}
        className="inline-flex size-4 shrink-0 items-center justify-center rounded-full border border-muted-foreground/35 bg-muted-foreground/10 font-mono text-[10px] font-semibold leading-none text-muted-foreground hover:border-primary/60 hover:bg-primary/15 hover:text-primary cursor-help select-none align-middle transition-colors"
      >
        ?
      </span>
      {open && (
        <span
          role="tooltip"
          className="pointer-events-none absolute bottom-full left-1/2 -translate-x-1/2 mb-2 z-50 w-56 rounded-lg border border-oled-border bg-oled px-2.5 py-2 text-[11px] leading-relaxed text-oled-foreground shadow-lg"
        >
          {text}
        </span>
      )}
    </span>
  );
}

import type { CSSProperties } from "react";

/** `style` lets the stack size the chip with its other chips; without it the chip keeps its 8px text. */
export function TriggerContextLabel({ label, style }: { label: string; style?: CSSProperties }) {
  return (
    <span
      className="max-w-full truncate rounded bg-slate-950/90 px-1.5 py-0.5 text-[8px] font-semibold text-slate-100 shadow"
      style={style}
      title={label}
    >
      {label}
    </span>
  );
}

export function TriggerContextLabel({ label }: { label: string }) {
  return (
    <span
      className="max-w-full rounded bg-slate-950/90 px-1.5 py-0.5 text-[8px] font-semibold text-slate-100 shadow"
      title={label}
    >
      {label}
    </span>
  );
}

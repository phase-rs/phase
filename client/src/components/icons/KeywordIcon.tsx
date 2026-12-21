import type { Keyword } from "../../adapter/types";
import { keywordIcon, keywordQualifier, keywordVariant } from "./keywordIcons";

/** Decorative: the enclosing marker/detail row supplies the accessible name. */
export function KeywordIcon({ keyword }: { keyword: Keyword }) {
  const spec = keywordIcon(keyword);
  const qualifier = keywordQualifier(keyword);
  return (
    <span aria-hidden="true" data-keyword-icon={keywordVariant(keyword)} className="relative inline-flex h-full w-full items-center justify-center">
      <svg viewBox="0 0 24 24" className="h-full w-full" fill="currentColor">
        <path d={spec.path} fillRule={spec.evenOdd ? "evenodd" : "nonzero"} />
      </svg>
      {(qualifier.path || qualifier.text) && (
        <span className="absolute -bottom-[0.18em] -right-[0.25em] flex h-[0.85em] min-w-[0.85em] items-center justify-center rounded-sm bg-slate-950 text-white ring-1 ring-white/50" style={{ fontSize: "0.65em" }}>
          {qualifier.path ? (
            <svg viewBox="0 0 24 24" className="h-full w-full" fill="none" stroke="currentColor" strokeWidth="2.5" strokeLinecap="round" strokeLinejoin="round"><path d={qualifier.path} /></svg>
          ) : <span className="font-bold leading-none">{qualifier.text}</span>}
        </span>
      )}
    </span>
  );
}

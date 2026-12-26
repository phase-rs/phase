import { Link, useLocation } from "react-router";

const TABS = [
  { to: "/play", label: "Play" },
  { to: "/collection", label: "Card library" },
  { to: "/ranked", label: "Ranked" },
  { to: "/tutorial", label: "New player guide" },
] as const;

/** Quiet in-content section links for the hosted Phase Site pages. */
export function SiteNav({ className = "" }: { className?: string }) {
  const location = useLocation();
  return (
    <nav
      aria-label="Phase Site sections"
      className={`inline-flex max-w-full flex-wrap items-center gap-1 rounded-[10px] border border-hairline bg-black/24 p-1 text-xs backdrop-blur-sm ${className}`}
    >
      {TABS.map((tab) => {
        const active = location.pathname === tab.to;
        return (
          <Link
            key={tab.to}
            to={tab.to}
            aria-current={active ? "page" : undefined}
            className={`inline-flex min-h-9 items-center rounded-[8px] px-3 py-1.5 font-medium transition-colors ${
              active
                ? "bg-ember/[0.14] text-ember-text"
                : "text-fg-muted hover:bg-white/[0.05] hover:text-white"
            }`}
          >
            {tab.label}
          </Link>
        );
      })}
    </nav>
  );
}

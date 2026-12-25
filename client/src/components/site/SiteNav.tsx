import { Link, useLocation } from "react-router";

const TABS = [
  { to: "/play", label: "Play" },
  { to: "/collection", label: "Collection" },
  { to: "/ranked", label: "Ranked" },
  { to: "/tutorial", label: "Tutorial" },
  { to: "/", label: "Classic lobby" },
] as const;

/** Shared top strip for the hosted Phase Site pages. */
export function SiteNav() {
  const location = useLocation();
  return (
    <header className="border-b border-slate-800 bg-slate-950/80">
      <nav aria-label="Phase Site" className="mx-auto flex max-w-6xl flex-wrap items-center gap-1 px-4 py-2.5 text-sm">
        <span className="mr-3 font-semibold tracking-tight text-amber-400">Phase Site</span>
        {TABS.map((tab) => {
          const active = location.pathname === tab.to;
          return (
            <Link
              key={tab.to}
              to={tab.to}
              aria-current={active ? "page" : undefined}
              className={`rounded-md px-2.5 py-1 transition-colors ${
                active ? "bg-amber-400/15 text-amber-200" : "text-slate-300 hover:bg-slate-800 hover:text-white"
              }`}
            >
              {tab.label}
            </Link>
          );
        })}
      </nav>
    </header>
  );
}

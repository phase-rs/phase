import { useEffect, useLayoutEffect, useRef, useState, type CSSProperties } from "react";
import { useTranslation } from "react-i18next";
import { useLocation } from "react-router";

import { activeNavKey, navItemsFor } from "../components/chrome/navItems";
import type { ArcadeStyle } from "./uiStyle";

/** How many pieces each style's cover is cut into; its stylesheet lays them out. */
const PIECES: Record<ArcadeStyle, number> = { versus: 6, empress: 2, dungeon: 40, crimson: 3 };

/** Longest cover in any stylesheet, so an unfinished animation can't leave one behind. */
const TRANSITION_MS = 900;

const NAV = navItemsFor(true);

/**
 * Covers the screen change. The new screen is already mounted when the path
 * changes, so the cover starts closed and opens onto it.
 */
export function RouteTransition({ style }: { style: ArcadeStyle }) {
  const { t } = useTranslation("menu");
  const { pathname } = useLocation();
  const previous = useRef(pathname);
  const [run, setRun] = useState<{ id: number; path: string } | null>(null);

  // Before paint, so the new screen never shows ahead of its cover.
  useLayoutEffect(() => {
    if (previous.current === pathname) return;
    previous.current = pathname;
    // A match opens with its own splash.
    if (pathname.startsWith("/game/")) return;
    setRun((last) => ({ id: (last?.id ?? 0) + 1, path: pathname }));
  }, [pathname]);

  const runId = run?.id;
  useEffect(() => {
    if (runId === undefined) return;
    const timer = setTimeout(() => setRun((last) => (last?.id === runId ? null : last)), TRANSITION_MS);
    return () => clearTimeout(timer);
  }, [runId]);

  if (!run) return null;
  const item = NAV.find(({ key }) => key === activeNavKey(run.path, NAV));
  return (
    <div key={run.id} className="rt" aria-hidden="true" data-testid="route-transition">
      {Array.from({ length: PIECES[style] }, (_, i) => (
        <i key={i} style={{ "--i": i, "--col": i % 8, "--row": Math.floor(i / 8) } as CSSProperties} />
      ))}
      <b>{item ? t(item.labelKey) : "phase.rs"}</b>
    </div>
  );
}

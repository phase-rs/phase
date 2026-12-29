import { useTranslation } from "react-i18next";
import { Link, useLocation, useNavigate } from "react-router";

import { BuildBadge } from "./BuildBadge";
import { activeNavKey, navItemsFor } from "./navItems";
import { SparkleIcon } from "./SparkleIcon";
import { usePreferencesStore } from "../../stores/preferencesStore";

/**
 * Desktop navigation rail (≥820px). Logo → the five primary destinations, and a
 * footer with Settings and the build/version chip. Social badges live in the
 * shell's top-left SocialBar (not the rail). Hidden below 820px, where TabBar +
 * SocialBar take over.
 */
interface RailProps {
  onSettings: (launcher: HTMLButtonElement) => void;
  onWhatsNew: () => void;
  /** When true, an unread dot rides the "What's New" button. */
  hasUnread: boolean;
}

export function Rail({ onSettings, onWhatsNew, hasUnread }: RailProps) {
  const { t } = useTranslation("menu");
  const navigate = useNavigate();
  const experimentalTournamentsEnabled = usePreferencesStore((s) => s.experimentalTournamentsEnabled);
  const navItems = navItemsFor(experimentalTournamentsEnabled);
  const active = activeNavKey(useLocation().pathname, navItems);

  return (
    <nav
      // Structural left column (≥820px): a sticky, full-viewport-height cell that
      // pins as the document scrolls and scrolls INTERNALLY when its own content
      // exceeds the viewport (e.g. landscape phones ~390px tall). At short heights
      // it also compacts (icon-only, tighter spacing) so scrolling is rarely
      // needed; `overflow-y-auto` is the safety net for the very shortest devices.
      className="shell-rail sticky top-0 z-30 hidden h-[100dvh] w-[96px] shrink-0 self-start flex-col items-center gap-2 overflow-y-auto border-r border-white/[0.08] bg-[linear-gradient(180deg,rgba(9,14,27,0.94),rgba(4,7,17,0.90))] px-2 py-[18px] shadow-[8px_0_28px_rgba(0,0,0,0.12)] backdrop-blur-xl min-[820px]:flex [@media(max-height:540px)]:gap-1 [@media(max-height:540px)]:py-2"
      aria-label={t("nav.label")}
    >
      <button
        onClick={() => navigate("/")}
        className="mb-2.5 flex h-14 w-full cursor-pointer items-center justify-center rounded-[10px] border border-white/[0.08] bg-white/[0.025] p-0 transition-colors hover:border-white/[0.14] hover:bg-white/[0.05] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-white/35 [@media(max-height:540px)]:mb-1 [@media(max-height:540px)]:h-10"
        aria-label={t("nav.home")}
      >
        <img
          src="/logo_only.webp"
          alt="phase.rs"
          className="w-10 [@media(max-height:540px)]:w-8"
        />
      </button>

      <div className="flex w-full flex-col gap-1">
        {navItems.map(({ key, path, labelKey, Icon }) => {
          const on = active === key;
          return (
            <Link
              key={key}
              to={path}
              aria-current={on ? "page" : undefined}
              className={`group relative flex flex-col items-center gap-1.5 rounded-[9px] border px-1 py-[11px] transition-colors duration-150 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-white/35 [@media(max-height:540px)]:gap-0.5 [@media(max-height:540px)]:py-1.5 ${
                on
                  ? "border-white/[0.10] bg-white/[0.065] text-fg shadow-[inset_0_1px_rgba(255,255,255,0.05)]"
                  : "border-transparent text-fg-meta hover:border-white/[0.08] hover:bg-white/[0.035] hover:text-slate-300"
              }`}
            >
              <Icon
                className={`h-7 w-7 transition-opacity duration-150 ${
                  on
                    ? "opacity-100"
                    : "opacity-50 group-hover:opacity-100"
                }`}
              />
              <span className="text-[10.5px] font-semibold tracking-[0.02em]">
                {t(labelKey)}
              </span>
            </Link>
          );
        })}
      </div>

      <div className="mt-auto flex w-full flex-col items-center gap-2 border-t border-white/[0.07] pt-2.5 [@media(max-height:540px)]:gap-1 [@media(max-height:540px)]:pt-1.5">
        <button
          onClick={onWhatsNew}
          className="relative flex w-full flex-col items-center gap-1 rounded-[9px] border border-transparent px-1 py-2 text-fg-meta transition-colors hover:border-white/[0.08] hover:bg-white/[0.035] hover:text-slate-300 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-white/35 [@media(max-height:540px)]:py-1"
        >
          <span className="relative">
            <SparkleIcon className="h-6 w-6 opacity-50" />
            {hasUnread && (
              <span className="absolute -right-1 -top-0.5 h-2 w-2 rounded-full bg-amber-400 ring-2 ring-[rgba(6,10,22,0.9)]">
                <span className="sr-only">{t("whatsNew.unread")}</span>
              </span>
            )}
          </span>
          <span className="text-[10.5px] font-semibold tracking-[0.02em]">{t("nav.whatsNew")}</span>
        </button>

        <button
          onClick={(event) => onSettings(event.currentTarget)}
          className="flex w-full flex-col items-center gap-1 rounded-[9px] border border-transparent px-1 py-2 text-fg-meta transition-colors hover:border-white/[0.08] hover:bg-white/[0.035] hover:text-slate-300 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-white/35 [@media(max-height:540px)]:py-1"
        >
          <img src="/icons/sections/settings.png" alt="" aria-hidden="true" draggable={false} className="h-6 w-6 opacity-50" />
          <span className="text-[10.5px] font-semibold tracking-[0.02em]">{t("nav.settings")}</span>
        </button>

        {/* Version/update chip is non-essential during landscape play; hide it at
            short heights to keep the rail fully visible without scrolling. */}
        <div className="[@media(max-height:540px)]:hidden">
          <BuildBadge compact />
        </div>
      </div>
    </nav>
  );
}

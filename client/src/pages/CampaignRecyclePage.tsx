import { useEffect, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { useNavigate, useParams } from "react-router";

import { useAudioContext } from "../audio/useAudioContext";
import { ScreenChrome } from "../components/chrome/ScreenChrome";
import { menuButtonClass } from "../components/menu/buttonStyles";
import { MenuPanel, MenuShell } from "../components/menu/MenuShell";
import { CampaignStatusBar } from "../campaign/CampaignStatusBar";
import { RECYCLE_INPUT_COUNT } from "../campaign/config/campaignConfig";
import { foilKey } from "../campaign/core/cardKey";
import { buildCatalog, ownedCards } from "../campaign/core/collection";
import { copiesInDecks, duplicateSelections } from "../campaign/core/recycle";
import { rarityTier } from "../campaign/core/rarity";
import { boosterEditions } from "../campaign/persistence/limitedPools";
import { useCampaignStore } from "../campaign/store/campaignStore";
import { useLimitedPools } from "../campaign/useLimitedPools";

const TIERS = ["common", "uncommon", "rare"] as const; // mythics cannot be recycled
const FIELD =
  "min-h-11 rounded-[9px] border border-white/12 bg-slate-950/80 px-3 text-white focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-white/30";

/** Recycling: 10 cards of one rarity and edition become 1 random card of the next rarity. */
export function CampaignRecyclePage() {
  const { t } = useTranslation("campaign");
  const { id = "" } = useParams();
  const navigate = useNavigate();
  useAudioContext("menu");

  const status = useCampaignStore((s) => s.status);
  const save = useCampaignStore((s) => s.saves.find((x) => x.id === id));
  const { pools, failed } = useLimitedPools();
  const [edition, setEdition] = useState("");
  const [tier, setTier] = useState<(typeof TIERS)[number]>("common");
  const [picked, setPicked] = useState<Record<string, number>>({});
  const [message, setMessage] = useState<{ tone: "ok" | "error"; text: string } | null>(null);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    if (useCampaignStore.getState().status === "idle") void useCampaignStore.getState().hydrate();
  }, []);

  const editions = useMemo(() => (pools ? boosterEditions(pools) : []), [pools]);
  const catalog = useMemo(() => (pools ? buildCatalog(pools) : null), [pools]);
  const selected = edition || editions[0]?.code || "";

  // Cards of this edition and rarity the player may spend: owned copies minus those in decks.
  const rows = useMemo(() => {
    if (!save || !catalog) return [];
    const locked = copiesInDecks(save);
    return ownedCards(save.inventory, catalog)
      .filter((c) => c.setCode === selected && rarityTier(c.rarity) === tier)
      .map((c) => ({ ...c, available: c.normal + c.foil - (locked.get(c.key) ?? 0) }))
      .filter((c) => c.available > 0);
  }, [save, catalog, selected, tier]);

  const total = Object.values(picked).reduce((t0, n) => t0 + n, 0);
  const duplicates = useMemo(() => (save && catalog ? duplicateSelections(save, catalog) : []), [save, catalog]);

  /** Selection by printing → inventory keys: non-foil copies go first, foil copies after. */
  const toSelection = (counts: Record<string, number>) => {
    const out: Record<string, number> = {};
    for (const [key, n] of Object.entries(counts)) {
      const row = rows.find((r) => r.key === key);
      const normal = Math.min(n, row?.normal ?? n);
      if (normal > 0) out[key] = normal;
      if (n > normal) out[foilKey(key)] = n - normal;
    }
    return out;
  };

  async function run(selection: Record<string, number>) {
    setBusy(true);
    setMessage(null);
    try {
      const result = await useCampaignStore.getState().recycle(id, selection);
      if (result.ok) {
        const name = result.received ? catalog?.[result.received]?.name ?? result.received : "";
        setMessage({ tone: "ok", text: t("recycle.received", { name }) });
        setPicked({});
      } else {
        setMessage({ tone: "error", text: t(`recycle.refusal.${result.reason}`) });
      }
    } catch (cause) {
      console.error("[campaign] recycle failed:", cause);
      setMessage({ tone: "error", text: t("recycle.refusal.failed") });
    } finally {
      setBusy(false);
    }
  }

  const change = (key: string, delta: number, max: number) =>
    setPicked((prev) => {
      const next = Math.min(max, Math.max(0, (prev[key] ?? 0) + delta));
      const copy = { ...prev, [key]: next };
      if (next === 0) delete copy[key];
      return copy;
    });

  return (
    <div className="menu-scene relative flex min-h-screen flex-col overflow-hidden">
      <ScreenChrome onBack={() => navigate(`/campaign/${id}`)} />
      <div className="menu-scene__vignette" />
      <div className="relative z-10 flex flex-1 flex-col pt-16 sm:pt-20">
        <MenuShell eyebrow={save?.name ?? t("title")} title={t("recycle.title")} description={t("recycle.description", { count: RECYCLE_INPUT_COUNT })} layout="stacked" contentWidthClass="max-w-[760px]">
          {status === "ready" && !save ? (
            <MenuPanel>
              <p className="text-sm text-white/70">{t("detail.notFound")}</p>
            </MenuPanel>
          ) : failed ? (
            <MenuPanel>
              <p className="text-sm text-red-200">{t("detail.boosters.loadError")}</p>
            </MenuPanel>
          ) : !save || !catalog ? (
            <MenuPanel>
              <p className="text-sm text-white/55">{t("detail.boosters.loading")}</p>
            </MenuPanel>
          ) : (
            <div className="flex flex-col gap-4">
              <MenuPanel>
                <CampaignStatusBar save={save} />
                {message && (
                  <p role={message.tone === "error" ? "alert" : "status"} className={`mt-3 text-sm ${message.tone === "error" ? "text-red-200" : "text-emerald-300"}`}>
                    {message.text}
                  </p>
                )}
              </MenuPanel>
              <MenuPanel>
                <div className="grid gap-3 sm:grid-cols-2">
                  <label className="flex flex-col gap-1.5 text-sm text-white/70">
                    {t("detail.boosters.edition")}
                    <select value={selected} onChange={(e) => { setEdition(e.target.value); setPicked({}); }} className={FIELD}>
                      {editions.map((e) => (
                        <option key={e.code} value={e.code}>
                          {e.name} ({e.code})
                        </option>
                      ))}
                    </select>
                  </label>
                  <label className="flex flex-col gap-1.5 text-sm text-white/70">
                    {t("collection.rarity")}
                    <select value={tier} onChange={(e) => { setTier(e.target.value as typeof tier); setPicked({}); }} className={FIELD}>
                      {TIERS.map((r) => (
                        <option key={r} value={r}>
                          {t(`rarity.${r}`)}
                        </option>
                      ))}
                    </select>
                  </label>
                </div>
                <div className="mt-3 flex flex-wrap items-center gap-2">
                  <button type="button" disabled={busy || total !== RECYCLE_INPUT_COUNT} onClick={() => void run(toSelection(picked))} className={menuButtonClass({ tone: "purple", size: "sm", disabled: busy || total !== RECYCLE_INPUT_COUNT })}>
                    {t("recycle.do", { count: total, total: RECYCLE_INPUT_COUNT })}
                  </button>
                  <button type="button" disabled={busy || duplicates.length === 0} onClick={() => void run(duplicates[0])} className={menuButtonClass({ tone: "slate", size: "sm", disabled: busy || duplicates.length === 0 })}>
                    {t("recycle.duplicates", { count: duplicates.length })}
                  </button>
                </div>
              </MenuPanel>
              <MenuPanel>
                {rows.length === 0 ? (
                  <p className="text-sm text-white/55">{t("recycle.none")}</p>
                ) : (
                  <ul className="flex flex-col divide-y divide-white/6 text-sm">
                    {rows.map((row) => (
                      <li key={row.key} className="flex items-center gap-2 py-1.5">
                        <span className="min-w-0 flex-1 truncate text-white">{row.name}</span>
                        <span className="w-10 shrink-0 text-right text-xs text-white/60">×{row.available}</span>
                        <button type="button" aria-label={t("recycle.less", { name: row.name })} onClick={() => change(row.key, -1, row.available)} className={menuButtonClass({ tone: "slate", size: "xs" })}>
                          −
                        </button>
                        <span className="w-6 text-center text-white">{picked[row.key] ?? 0}</span>
                        <button type="button" aria-label={t("recycle.more", { name: row.name })} disabled={total >= RECYCLE_INPUT_COUNT} onClick={() => change(row.key, 1, row.available)} className={menuButtonClass({ tone: "slate", size: "xs", disabled: total >= RECYCLE_INPUT_COUNT })}>
                          +
                        </button>
                      </li>
                    ))}
                  </ul>
                )}
              </MenuPanel>
            </div>
          )}
        </MenuShell>
      </div>
    </div>
  );
}

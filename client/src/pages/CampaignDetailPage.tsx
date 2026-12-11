import { useEffect, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { useNavigate, useParams } from "react-router";

import { useAudioContext } from "../audio/useAudioContext";
import { ScreenChrome } from "../components/chrome/ScreenChrome";
import { menuButtonClass } from "../components/menu/buttonStyles";
import { MenuPanel, MenuShell } from "../components/menu/MenuShell";
import { CampaignStatusBar } from "../campaign/CampaignStatusBar";
import type { BoosterCard } from "../campaign/core/boosters";
import { DECK_FORMAT_RULES, DEFAULT_DECK_FORMAT } from "../campaign/config/campaignConfig";
import { baseKey } from "../campaign/core/cardKey";
import type { DeckFormat } from "../campaign/core/deck";
import { totalCards } from "../campaign/core/inventory";
import { tierAvailable, weekStart } from "../campaign/core/tournament";
import { localDay, useCampaignStore, type OpenedBooster } from "../campaign/store/campaignStore";
import { useLimitedPools } from "../campaign/useLimitedPools";

const RARITY_TEXT: Record<BoosterCard["rarity"], string> = {
  common: "text-white/70",
  uncommon: "text-slate-300",
  rare: "text-amber-300",
  mythic: "text-orange-400",
  special: "text-purple-300",
  bonus: "text-purple-300",
};

interface OpenedView extends OpenedBooster {
  /** Keys of cards the player did not own before this booster. */
  fresh: Set<string>;
}

/** One campaign: status, closed boosters, decks and the way to the other screens. */
export function CampaignDetailPage() {
  const { t } = useTranslation("campaign");
  const { id = "" } = useParams();
  const navigate = useNavigate();
  useAudioContext("menu");

  const status = useCampaignStore((s) => s.status);
  const save = useCampaignStore((s) => s.saves.find((x) => x.id === id));
  const { pools } = useLimitedPools();
  const [opening, setOpening] = useState(false);
  const [error, setError] = useState(false);
  const [opened, setOpened] = useState<OpenedView[]>([]);
  const [deckName, setDeckName] = useState("");
  const [deckFormat, setDeckFormat] = useState<DeckFormat>(DEFAULT_DECK_FORMAT);
  const [deckError, setDeckError] = useState(false);

  useEffect(() => {
    if (useCampaignStore.getState().status === "idle") void useCampaignStore.getState().hydrate();
  }, []);

  const shelf = useMemo(() => {
    const groups = new Map<string, string[]>();
    for (const booster of save?.sealedBoosters ?? []) groups.set(booster.setCode, [...(groups.get(booster.setCode) ?? []), booster.id]);
    return [...groups].map(([setCode, ids]) => ({ setCode, ids, name: pools?.[setCode]?.name ?? setCode }));
  }, [save?.sealedBoosters, pools]);

  /** Opens boosters one after another, so each opening builds on the previous save. */
  async function open(ids: string[]) {
    setOpening(true);
    setError(false);
    try {
      const results: OpenedView[] = [];
      for (const boosterId of ids) {
        const before = useCampaignStore.getState().saves.find((s) => s.id === id)?.inventory ?? {};
        const result = await useCampaignStore.getState().openBooster(id, boosterId);
        if (!result) continue;
        const seen = new Set<string>();
        const fresh = new Set<string>();
        for (const card of result.cards) {
          const base = baseKey(card.key);
          if (!(base in before) && !(`${base}:foil` in before) && !seen.has(base)) fresh.add(card.key);
          seen.add(base);
        }
        results.push({ ...result, fresh });
      }
      setOpened((prev) => [...results.reverse(), ...prev]);
    } catch (cause) {
      console.error("[campaign] could not open boosters:", cause);
      setError(true);
    } finally {
      setOpening(false);
    }
  }

  async function createDeck() {
    setDeckError(false);
    const deck = await useCampaignStore.getState().createDeck(id, deckName, deckFormat);
    if (!deck) {
      setDeckError(true);
      return;
    }
    setDeckName("");
    navigate(`/campaign/${id}/decks/${deck.id}`);
  }

  const now = new Date();
  const weeklyOpen = save ? tierAvailable(save.tournamentDays, "weekly", localDay(now), weekStart(now)) : false;
  const missing = status === "ready" && !save;

  return (
    <div className="menu-scene relative flex min-h-screen flex-col overflow-hidden">
      <ScreenChrome onBack={() => navigate("/campaign")} />
      <div className="menu-scene__vignette" />
      <div className="relative z-10 flex flex-1 flex-col pt-16 sm:pt-20">
        <MenuShell
          eyebrow={t("title")}
          title={save?.name ?? t("title")}
          description={save ? t("detail.collection", { count: totalCards(save.inventory) }) : undefined}
          layout="stacked"
          contentWidthClass="max-w-[760px]"
        >
          {missing ? (
            <MenuPanel>
              <p className="text-sm text-white/70">{t("detail.notFound")}</p>
              <button type="button" onClick={() => navigate("/campaign")} className={menuButtonClass({ tone: "slate", size: "sm", className: "mt-3" })}>
                {t("detail.backToList")}
              </button>
            </MenuPanel>
          ) : (
            <div className="flex flex-col gap-5">
              {save && (
                <MenuPanel>
                  <CampaignStatusBar save={save} />
                  <div className="mt-3 flex flex-wrap gap-2">
                    <button type="button" onClick={() => navigate(`/campaign/${id}/quick`)} className={menuButtonClass({ tone: "emerald", size: "sm" })}>
                      {t("quick.open")}
                    </button>
                    <button type="button" onClick={() => navigate(`/campaign/${id}/training`)} className={menuButtonClass({ tone: "slate", size: "sm" })}>
                      {t("training.open")}
                    </button>
                    <button type="button" onClick={() => navigate(`/campaign/${id}/tournament`)} className={menuButtonClass({ tone: "indigo", size: "sm" })}>
                      {t("tournament.open")}
                    </button>
                    <button type="button" onClick={() => navigate(`/campaign/${id}/missions`)} className={menuButtonClass({ tone: "amber", size: "sm" })}>
                      {t("missions.open")}
                    </button>
                    <button type="button" onClick={() => navigate(`/campaign/${id}/stats`)} className={menuButtonClass({ tone: "slate", size: "sm" })}>
                      {t("stats.open")}
                    </button>
                    <button type="button" onClick={() => navigate(`/campaign/${id}/collection`)} className={menuButtonClass({ tone: "blue", size: "sm" })}>
                      {t("collection.open")}
                    </button>
                    <button type="button" onClick={() => navigate(`/campaign/${id}/shop`)} className={menuButtonClass({ tone: "amber", size: "sm" })}>
                      {t("shop.open")}
                    </button>
                    <button type="button" onClick={() => navigate(`/campaign/${id}/recycle`)} className={menuButtonClass({ tone: "purple", size: "sm" })}>
                      {t("recycle.open")}
                    </button>
                  </div>
                  {weeklyOpen && <p className="mt-3 text-sm text-indigo-200">{t("home.weeklyAvailable")}</p>}
                </MenuPanel>
              )}

              <MenuPanel>
                <h2 className="mb-3 text-base font-semibold text-white">{t("shelf.heading")}</h2>
                {shelf.length === 0 ? (
                  <p className="text-sm text-white/55">{t("shelf.empty")}</p>
                ) : (
                  <ul className="flex flex-col divide-y divide-white/6">
                    {shelf.map((group) => (
                      <li key={group.setCode} className="flex flex-wrap items-center gap-2 py-2 text-sm">
                        <span className="min-w-0 flex-1 truncate text-white">
                          {group.name} ({group.setCode}) ×{group.ids.length}
                        </span>
                        <button type="button" disabled={opening} onClick={() => void open(group.ids.slice(0, 1))} className={menuButtonClass({ tone: "emerald", size: "xs", disabled: opening })}>
                          {t("shelf.openOne")}
                        </button>
                        {group.ids.length > 1 && (
                          <button type="button" disabled={opening} onClick={() => void open(group.ids)} className={menuButtonClass({ tone: "emerald", size: "xs", disabled: opening })}>
                            {t("shelf.openAll")}
                          </button>
                        )}
                      </li>
                    ))}
                  </ul>
                )}
                {error && <p role="alert" className="mt-2 text-sm text-red-200">{t("detail.boosters.openError")}</p>}
              </MenuPanel>

              {opened.map((booster, index) => (
                <MenuPanel key={index}>
                  <h3 className="mb-1 text-sm font-semibold text-white">{t("detail.boosters.result", { number: opened.length - index })}</h3>
                  {booster.godPack && <p className="mb-1 text-sm font-semibold text-amber-300">{t("shelf.godPack")}</p>}
                  {booster.wildcard && <p className="mb-1 text-sm text-cyan-200">{t("shelf.wildcardFound", { rarity: t(`rarity.${booster.wildcard}`) })}</p>}
                  {booster.completedEditions.map((code) => (
                    <p key={code} className="mb-1 text-sm text-emerald-300">{t("shelf.editionComplete", { edition: code })}</p>
                  ))}
                  <ul className="grid gap-x-4 gap-y-1 text-sm sm:grid-cols-2">
                    {booster.cards.map((card, i) => (
                      <li key={`${card.key}-${i}`} className="flex items-baseline justify-between gap-2">
                        <span className="truncate text-white">
                          {card.name}
                          {card.foil && <span className="ml-1 text-xs text-cyan-300">({t("detail.boosters.foil")})</span>}
                          {booster.fresh.has(card.key) && <span className="ml-1 text-xs font-semibold text-emerald-300">{t("shelf.new")}</span>}
                        </span>
                        <span className={`shrink-0 text-xs ${RARITY_TEXT[card.rarity]}`}>{t(`rarity.${card.rarity}`)}</span>
                      </li>
                    ))}
                  </ul>
                </MenuPanel>
              ))}

              <MenuPanel>
                <h2 className="mb-3 text-base font-semibold text-white">{t("deck.heading")}</h2>
                {save && save.decks.length === 0 && <p className="mb-3 text-sm text-white/55">{t("deck.none")}</p>}
                <ul className="mb-3 flex flex-col divide-y divide-white/6">
                  {save?.decks.map((deck) => (
                    <li key={deck.id} className="flex items-center gap-2 py-2 text-sm">
                      <span className="min-w-0 flex-1 truncate text-white">
                        {deck.name} <span className="text-xs text-white/55">({t(`deck.formats.${deck.format}`)})</span>
                      </span>
                      <button type="button" onClick={() => navigate(`/campaign/${id}/decks/${deck.id}`)} className={menuButtonClass({ tone: "emerald", size: "xs" })}>
                        {t("actions.open")}
                      </button>
                      <button type="button" onClick={() => void useCampaignStore.getState().removeDeck(id, deck.id)} className={menuButtonClass({ tone: "red", size: "xs" })}>
                        {t("actions.delete")}
                      </button>
                    </li>
                  ))}
                </ul>
                <form
                  className="flex flex-wrap gap-2"
                  onSubmit={(e) => {
                    e.preventDefault();
                    void createDeck();
                  }}
                >
                  <input
                    value={deckName}
                    onChange={(e) => setDeckName(e.target.value)}
                    maxLength={40}
                    aria-label={t("deck.newName")}
                    placeholder={t("deck.newName")}
                    className="min-h-11 min-w-48 flex-1 rounded-[9px] border border-white/12 bg-slate-950/80 px-3 text-white focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-white/30"
                  />
                  <select
                    value={deckFormat}
                    onChange={(e) => setDeckFormat(e.target.value as DeckFormat)}
                    aria-label={t("deck.format")}
                    className="min-h-11 rounded-[9px] border border-white/12 bg-slate-950/80 px-3 text-white focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-white/30"
                  >
                    {(Object.keys(DECK_FORMAT_RULES) as DeckFormat[]).map((format) => (
                      <option key={format} value={format}>
                        {t(`deck.formats.${format}`)} ({t("deck.cardsCount", { count: DECK_FORMAT_RULES[format].deckSize })})
                      </option>
                    ))}
                  </select>
                  <button type="submit" className={menuButtonClass({ tone: "emerald", size: "sm" })}>
                    {t("deck.create")}
                  </button>
                </form>
                {deckError && <p role="alert" className="mt-2 text-sm text-red-200">{t("deck.createError")}</p>}
              </MenuPanel>
            </div>
          )}
        </MenuShell>
      </div>
    </div>
  );
}

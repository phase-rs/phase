import { useEffect, useMemo, useRef, useState } from "react";
import type { TFunction } from "i18next";
import { useTranslation } from "react-i18next";
import { useNavigate, useParams } from "react-router";

import { useAudioContext } from "../audio/useAudioContext";
import { ScreenChrome } from "../components/chrome/ScreenChrome";
import { menuButtonClass } from "../components/menu/buttonStyles";
import { MenuPanel, MenuShell } from "../components/menu/MenuShell";
import { BASIC_LAND_NAMES, DECK_FORMAT_RULES, MAX_DECK_NAME_LENGTH, SIDEBOARD_MAX_SIZE } from "../campaign/config/campaignConfig";
import { buildCatalog, ownedCards } from "../campaign/core/collection";
import {
  addCard,
  basicsCount,
  deckIssues,
  mainSize,
  moveCard,
  ownedCopies,
  removeCard,
  setBasics,
  sideSize,
  suggestBasics,
  type AddRefusal,
  type BasicLandName,
  type CampaignDeck,
  type DeckCardFacts,
  type DeckIssue,
  type DeckZone,
} from "../campaign/core/deck";
import { loadCardFacts, type CardFactsLookup } from "../campaign/persistence/cardFacts";
import { useCampaignStore } from "../campaign/store/campaignStore";
import { useLimitedPools } from "../campaign/useLimitedPools";

const FIELD =
  "min-h-11 rounded-[9px] border border-white/12 bg-slate-950/80 px-3 text-white focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-white/30";

/** Campaign deck editor: cards come only from the campaign's collection; edits stay in a draft until saved. */
export function CampaignDeckPage() {
  const { t } = useTranslation("campaign");
  const { id = "", deckId = "" } = useParams();
  const navigate = useNavigate();
  useAudioContext("menu");

  const status = useCampaignStore((s) => s.status);
  const save = useCampaignStore((s) => s.saves.find((x) => x.id === id));
  const stored = save?.decks.find((d) => d.id === deckId);
  const { pools, failed } = useLimitedPools();
  const [search, setSearch] = useState("");
  const [notice, setNotice] = useState<string | null>(null);
  const [facts, setFacts] = useState<CardFactsLookup | null | undefined>(undefined);
  const [draft, setDraftState] = useState<CampaignDeck | null>(null);
  const [suggestion, setSuggestion] = useState<Record<BasicLandName, number> | null>(null);
  // The latest draft, readable synchronously so quick repeated clicks stack up.
  const draftRef = useRef<CampaignDeck | null>(null);

  const setDraft = (next: CampaignDeck | null) => {
    draftRef.current = next;
    setDraftState(next);
  };

  useEffect(() => {
    if (useCampaignStore.getState().status === "idle") void useCampaignStore.getState().hydrate();
    let cancelled = false;
    void loadCardFacts().then(
      // A function stored in state must be wrapped, or React would call it as an updater.
      (lookup) => !cancelled && setFacts(() => lookup),
      () => !cancelled && setFacts(null),
    );
    return () => {
      cancelled = true;
    };
  }, []);

  // Start the draft from the saved deck once it is available (and when switching decks).
  useEffect(() => {
    if (stored && draftRef.current?.id !== stored.id) setDraft(stored);
  }, [stored]);

  const deck = draft;
  const dirty = deck !== null && stored !== undefined && JSON.stringify(deck) !== JSON.stringify(stored);
  const catalog = useMemo(() => (pools ? buildCatalog(pools) : null), [pools]);
  const owned = useMemo(() => (save && catalog ? ownedCards(save.inventory, catalog) : []), [save, catalog]);
  const issues = useMemo(
    () => (save && deck && catalog ? deckIssues(deck, save.inventory, catalog) : []),
    [save, deck, catalog],
  );

  const edit = (next: CampaignDeck) => {
    setNotice(null);
    setSuggestion(null);
    setDraft(next);
  };
  const withDraft = (change: (deck: CampaignDeck) => CampaignDeck) => {
    if (draftRef.current) edit(change(draftRef.current));
  };
  const add = (zone: DeckZone, key: string) => {
    const current = draftRef.current;
    if (!current || !save || !catalog) return;
    const result = addCard(current, zone, key, save.inventory, catalog);
    if (result.ok) edit(result.deck);
    else setNotice(t(`deck.refusal.${result.reason satisfies AddRefusal}`));
  };
  const suggest = () => {
    const current = draftRef.current;
    if (!current || !catalog || !facts) return;
    const cards: (DeckCardFacts & { copies: number })[] = [];
    for (const [key, copies] of Object.entries(current.main)) {
      const card = catalog[key];
      const info = card ? facts(card.name) : null;
      if (info) cards.push({ ...info, copies });
    }
    setSuggestion(suggestBasics(cards, DECK_FORMAT_RULES[current.format].deckSize));
  };
  const saveDraft = async () => {
    if (!draftRef.current) return;
    const ok = await useCampaignStore.getState().saveDeck(id, draftRef.current);
    setNotice(ok ? null : t("deck.saveError"));
  };

  const back = () => navigate(`/campaign/${id}`);
  const missing = status === "ready" && (!save || !stored);
  const visible = owned.filter((c) => c.name.toLowerCase().includes(search.trim().toLowerCase()));
  const nameOf = (key: string) => catalog?.[key]?.name ?? key;
  const sortedKeys = (zone: Readonly<Record<string, number>>) =>
    Object.keys(zone).sort((a, b) => nameOf(a).localeCompare(nameOf(b)));
  const deckSize = deck ? DECK_FORMAT_RULES[deck.format].deckSize : 0;

  return (
    <div className="menu-scene relative flex min-h-screen flex-col overflow-hidden">
      <ScreenChrome onBack={back} />
      <div className="menu-scene__vignette" />
      <div className="relative z-10 flex flex-1 flex-col pt-16 sm:pt-20">
        <MenuShell
          eyebrow={save?.name ?? t("title")}
          title={deck?.name ?? t("deck.title")}
          layout="stacked"
          contentWidthClass="max-w-[1040px]"
        >
          {missing ? (
            <MenuPanel>
              <p className="text-sm text-white/70">{t("deck.notFound")}</p>
            </MenuPanel>
          ) : failed ? (
            <MenuPanel>
              <p className="text-sm text-red-200">{t("detail.boosters.loadError")}</p>
            </MenuPanel>
          ) : !save || !deck || !catalog ? (
            <MenuPanel>
              <p className="text-sm text-white/55">{t("detail.boosters.loading")}</p>
            </MenuPanel>
          ) : (
            <div className="flex flex-col gap-4">
              <MenuPanel>
                <div className="flex flex-wrap items-end gap-3">
                  <label className="flex min-w-48 flex-1 flex-col gap-1.5 text-sm text-white/70">
                    {t("deck.name")}
                    <input
                      value={deck.name}
                      onChange={(e) => withDraft((d) => ({ ...d, name: e.target.value.slice(0, MAX_DECK_NAME_LENGTH) }))}
                      className={FIELD}
                    />
                  </label>
                  <p className="text-sm text-white/80">
                    {t(`deck.formats.${deck.format}`)} · {t("deck.mainCount", { count: mainSize(deck), size: deckSize })} ·{" "}
                    {t("deck.sideCount", { count: sideSize(deck), max: SIDEBOARD_MAX_SIZE })}
                  </p>
                  <div className="flex gap-2">
                    <button
                      type="button"
                      onClick={() => void saveDraft()}
                      disabled={!dirty || deck.name.trim() === ""}
                      className={menuButtonClass({ tone: "emerald", size: "sm", disabled: !dirty || deck.name.trim() === "" })}
                    >
                      {t("deck.save")}
                    </button>
                    <button
                      type="button"
                      onClick={() => stored && edit(stored)}
                      disabled={!dirty}
                      className={menuButtonClass({ tone: "slate", size: "sm", disabled: !dirty })}
                    >
                      {t("deck.discard")}
                    </button>
                  </div>
                </div>
                {dirty && <p className="mt-2 text-xs text-white/55">{t("deck.unsaved")}</p>}
                {issues.length > 0 && (
                  <ul className="mt-3 list-disc pl-5 text-xs text-amber-200" aria-label={t("deck.issuesLabel")}>
                    {issues.map((issue, i) => (
                      <li key={i}>{describeIssue(issue, nameOf, t)}</li>
                    ))}
                  </ul>
                )}
                {notice && (
                  <p role="alert" className="mt-3 text-sm text-red-200">
                    {notice}
                  </p>
                )}
              </MenuPanel>

              <div className="grid gap-4 lg:grid-cols-2">
                <MenuPanel>
                  <h2 className="mb-3 text-base font-semibold text-white">{t("deck.yourCards")}</h2>
                  <input
                    value={search}
                    onChange={(e) => setSearch(e.target.value)}
                    placeholder={t("collection.searchPlaceholder")}
                    aria-label={t("collection.search")}
                    className={`${FIELD} mb-3 w-full`}
                  />
                  {visible.length === 0 ? (
                    <p className="text-sm text-white/55">{t("deck.noCards")}</p>
                  ) : (
                    <ul className="flex max-h-[60vh] flex-col divide-y divide-white/6 overflow-y-auto text-sm">
                      {visible.map((card) => {
                        const free = ownedCopies(save.inventory, card.key) - (deck.main[card.key] ?? 0) - (deck.side[card.key] ?? 0);
                        return (
                          <li key={card.key} className="flex items-center gap-2 py-1.5">
                            <span className="min-w-0 flex-1 truncate text-white">
                              {card.name} <span className="text-xs text-white/40">{card.key}</span>
                            </span>
                            <span className="w-8 shrink-0 text-right text-xs text-white/60">×{free}</span>
                            <button type="button" onClick={() => add("main", card.key)} className={menuButtonClass({ tone: "emerald", size: "xs" })}>
                              {t("deck.addMain")}
                            </button>
                            <button type="button" onClick={() => add("side", card.key)} className={menuButtonClass({ tone: "slate", size: "xs" })}>
                              {t("deck.addSide")}
                            </button>
                          </li>
                        );
                      })}
                    </ul>
                  )}
                </MenuPanel>

                <div className="flex flex-col gap-4">
                  <DeckZoneList
                    title={t("deck.main")}
                    zone="main"
                    deck={deck}
                    keys={sortedKeys(deck.main)}
                    nameOf={nameOf}
                    onRemove={(key) => withDraft((d) => removeCard(d, "main", key))}
                    onMove={(key) => withDraft((d) => moveCard(d, "main", "side", key))}
                  />
                  <MenuPanel>
                    <div className="mb-3 flex flex-wrap items-center justify-between gap-2">
                      <h2 className="text-base font-semibold text-white">
                        {t("deck.basics", { count: basicsCount(deck) })}
                      </h2>
                      <button
                        type="button"
                        onClick={suggest}
                        disabled={!facts}
                        title={facts === null ? t("deck.suggestUnavailable") : undefined}
                        className={menuButtonClass({ tone: "cyan", size: "xs", disabled: !facts })}
                      >
                        {t("deck.suggest")}
                      </button>
                    </div>
                    {suggestion && (
                      <div className="mb-3 rounded-[9px] border border-cyan-300/20 bg-cyan-950/30 p-3 text-sm text-cyan-50">
                        <p className="mb-1 font-medium">{t("deck.suggestSummary")}</p>
                        <ul className="mb-2 grid gap-x-4 sm:grid-cols-2">
                          {BASIC_LAND_NAMES.map((land) => (
                            <li key={land}>
                              {t(`deck.land.${land}`)}: {deck.basics[land]} → {suggestion[land]}
                            </li>
                          ))}
                        </ul>
                        <div className="flex gap-2">
                          <button type="button" onClick={() => withDraft((d) => setBasics(d, suggestion))} className={menuButtonClass({ tone: "cyan", size: "xs" })}>
                            {t("deck.suggestApply")}
                          </button>
                          <button type="button" onClick={() => setSuggestion(null)} className={menuButtonClass({ tone: "slate", size: "xs" })}>
                            {t("deck.suggestCancel")}
                          </button>
                        </div>
                      </div>
                    )}
                    <ul className="grid gap-2 sm:grid-cols-2">
                      {BASIC_LAND_NAMES.map((land) => (
                        <li key={land} className="flex items-center justify-between gap-2 text-sm text-white">
                          <span>{t(`deck.land.${land}`)}</span>
                          <span className="flex items-center gap-2">
                            <button type="button" aria-label={t("deck.lessOf", { name: t(`deck.land.${land}`) })} onClick={() => withDraft((d) => setBasics(d, { ...d.basics, [land]: Math.max(0, d.basics[land] - 1) }))} className={menuButtonClass({ tone: "slate", size: "xs" })}>
                              −
                            </button>
                            <span className="w-6 text-center">{deck.basics[land]}</span>
                            <button type="button" aria-label={t("deck.moreOf", { name: t(`deck.land.${land}`) })} onClick={() => withDraft((d) => setBasics(d, { ...d.basics, [land]: d.basics[land] + 1 }))} className={menuButtonClass({ tone: "slate", size: "xs" })}>
                              +
                            </button>
                          </span>
                        </li>
                      ))}
                    </ul>
                  </MenuPanel>
                  <DeckZoneList
                    title={t("deck.side")}
                    zone="side"
                    deck={deck}
                    keys={sortedKeys(deck.side)}
                    nameOf={nameOf}
                    onRemove={(key) => withDraft((d) => removeCard(d, "side", key))}
                    onMove={(key) => withDraft((d) => moveCard(d, "side", "main", key))}
                  />
                </div>
              </div>
            </div>
          )}
        </MenuShell>
      </div>
    </div>
  );
}

function DeckZoneList({
  title,
  zone,
  deck,
  keys,
  nameOf,
  onRemove,
  onMove,
}: {
  title: string;
  zone: DeckZone;
  deck: CampaignDeck;
  keys: string[];
  nameOf: (key: string) => string;
  onRemove: (key: string) => void;
  onMove: (key: string) => void;
}) {
  const { t } = useTranslation("campaign");
  return (
    <MenuPanel>
      <h2 className="mb-3 text-base font-semibold text-white">{title}</h2>
      {keys.length === 0 ? (
        <p className="text-sm text-white/55">{t("deck.zoneEmpty")}</p>
      ) : (
        <ul className="flex flex-col divide-y divide-white/6 text-sm">
          {keys.map((key) => (
            <li key={key} className="flex items-center gap-2 py-1.5">
              <span className="w-8 shrink-0 text-xs text-white/60">{deck[zone][key]}×</span>
              <span className="min-w-0 flex-1 truncate text-white">{nameOf(key)}</span>
              <button type="button" onClick={() => onMove(key)} className={menuButtonClass({ tone: "slate", size: "xs" })}>
                {zone === "main" ? t("deck.toSide") : t("deck.toMain")}
              </button>
              <button type="button" aria-label={t("deck.removeOne", { name: nameOf(key) })} onClick={() => onRemove(key)} className={menuButtonClass({ tone: "red", size: "xs" })}>
                −
              </button>
            </li>
          ))}
        </ul>
      )}
    </MenuPanel>
  );
}

function describeIssue(
  issue: DeckIssue,
  nameOf: (key: string) => string,
  t: TFunction<"campaign">,
): string {
  switch (issue.kind) {
    case "unknown-card":
      return t("deck.issue.unknownCard", { name: issue.key });
    case "not-owned":
      return t("deck.issue.notOwned", { name: nameOf(issue.key), used: issue.used, owned: issue.owned });
    case "copy-limit":
      return t("deck.issue.copyLimit", { name: issue.name, count: issue.copies });
    case "sideboard-too-big":
      return t("deck.issue.sideboardTooBig", { count: issue.size, max: SIDEBOARD_MAX_SIZE });
    case "wrong-size":
      return t("deck.issue.wrongSize", { count: issue.size, size: issue.expected });
    case "mixed-editions":
      return t("deck.issue.mixedEditions", { editions: issue.editions.join(", ") });
  }
}

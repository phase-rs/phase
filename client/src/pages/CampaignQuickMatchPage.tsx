import { useEffect, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { useNavigate, useParams, useSearchParams } from "react-router";

import { useAudioContext } from "../audio/useAudioContext";
import { ScreenChrome } from "../components/chrome/ScreenChrome";
import { menuButtonClass } from "../components/menu/buttonStyles";
import { MenuPanel, MenuShell } from "../components/menu/MenuShell";
import { AI_DIFFICULTIES, type SelectableAiDifficulty } from "../constants/ai";
import { saveActiveGame, useGameStore } from "../stores/gameStore";
import { FORMAT_DEFAULTS } from "../stores/multiplayerStore";
import { CampaignObjectivesResult } from "../campaign/CampaignObjectivesList";
import { CampaignSpoilsPanel } from "../campaign/CampaignSpoilsPanel";
import { DEFAULT_DECK_FORMAT } from "../campaign/config/campaignConfig";
import { CampaignStatusBar } from "../campaign/CampaignStatusBar";
import { buildCatalog } from "../campaign/core/collection";
import { deckIssues, type DeckFormat } from "../campaign/core/deck";
import type { EnemyDeck } from "../campaign/core/enemyDeck";
import { difficultyMultiplier } from "../campaign/core/quickMatch";
import { useCampaignStore } from "../campaign/store/campaignStore";
import { useLimitedPools } from "../campaign/useLimitedPools";

const formatConfig = FORMAT_DEFAULTS.Limited;
const selectClass = "w-full rounded-lg border border-white/15 bg-black/40 px-3 py-2 text-sm text-white";

/** Quick match: deck → difficulty → enemy → play; also the result screen and the match-in-progress notice. */
export function CampaignQuickMatchPage() {
  const { t } = useTranslation("campaign");
  const { t: tMenu } = useTranslation("menu");
  const { id = "" } = useParams();
  const [searchParams] = useSearchParams();
  const resultId = searchParams.get("result");
  const navigate = useNavigate();
  useAudioContext("menu");

  const status = useCampaignStore((s) => s.status);
  const save = useCampaignStore((s) => s.saves.find((x) => x.id === id));
  const { pools } = useLimitedPools();
  const [deckId, setDeckId] = useState("");
  const [difficulty, setDifficulty] = useState<SelectableAiDifficulty | null>(null);
  const [enemy, setEnemy] = useState<EnemyDeck | null>(null);
  const [drawing, setDrawing] = useState(false);
  const [enemyFailed, setEnemyFailed] = useState(false);
  const [starting, setStarting] = useState(false);
  const [error, setError] = useState(false);
  const [spoilNotice, setSpoilNotice] = useState<{ name: string; completed: readonly string[] } | null>(null);

  useEffect(() => {
    void (async () => {
      const store = useCampaignStore.getState();
      if (store.status === "idle") await store.hydrate();
      await useCampaignStore.getState().expireStaleMatch(id);
    })();
  }, [id]);

  const catalog = useMemo(() => (pools ? buildCatalog(pools) : null), [pools]);
  const playable = useMemo(
    () => (save && catalog ? save.decks.filter((deck) => deckIssues(deck, save.inventory, catalog).length === 0) : []),
    [save, catalog],
  );
  const chosenDeckId = playable.some((d) => d.id === deckId) ? deckId : (playable[0]?.id ?? "");
  // The enemy is built for the format of the chosen deck.
  const chosenFormat = playable.find((d) => d.id === chosenDeckId)?.format ?? DEFAULT_DECK_FORMAT;
  const chosenDifficulty = difficulty ?? save?.quick.lastDifficulty ?? "Medium";
  const inProgress = save?.activeMatch ?? null;
  const canSetUp = !!save && !!pools && !inProgress && !resultId;

  async function drawEnemy() {
    setDrawing(true);
    setEnemyFailed(false);
    try {
      const drawn = await useCampaignStore.getState().drawEnemy(id, chosenFormat);
      setEnemy(drawn);
      setEnemyFailed(drawn === null);
    } catch (cause) {
      console.error("[campaign] could not draw an enemy:", cause);
      setEnemyFailed(true);
    } finally {
      setDrawing(false);
    }
  }

  // An enemy is drawn as soon as the screen can show one, and again when the deck's format changes.
  const [drawnFormat, setDrawnFormat] = useState<DeckFormat | null>(null);
  useEffect(() => {
    if (!canSetUp || playable.length === 0 || drawnFormat === chosenFormat) return;
    setDrawnFormat(chosenFormat);
    void drawEnemy();
    // eslint-disable-next-line react-hooks/exhaustive-deps -- once per format
  }, [canSetUp, drawnFormat, chosenFormat, playable.length]);

  async function play() {
    if (!enemy || !chosenDeckId) return;
    setStarting(true);
    setError(false);
    try {
      const launch = await useCampaignStore.getState().startMatch(id, { deckId: chosenDeckId, difficulty: chosenDifficulty, enemy });
      if (!launch) {
        setError(true);
        return;
      }
      saveActiveGame({
        id: launch.matchId,
        mode: "ai",
        difficulty: launch.difficulty,
        aiSeats: [{ difficulty: launch.difficulty, deckId: null }],
        formatConfig,
        campaign: launch,
      });
      useGameStore.setState({ gameId: launch.matchId });
      navigate(`/game/${launch.matchId}?mode=ai&format=Limited&players=2&source=campaign`, {
        state: { formatConfig, campaign: launch },
      });
    } catch (cause) {
      console.error("[campaign] could not start the match:", cause);
      setError(true);
    } finally {
      setStarting(false);
    }
  }

  async function giveUp() {
    if (!inProgress) return;
    await useCampaignStore.getState().settleMatch(id, {
      matchId: inProgress.id,
      result: "loss",
      abandoned: true,
      stats: null,
    });
    navigate(inProgress.tournament ? `/campaign/${id}/tournament` : `/campaign/${id}/quick?result=${inProgress.id}`);
  }

  const pendingSpoil = save?.pendingSpoils[0] ?? null;
  const record = resultId ? save?.history.find((r) => r.id === resultId) : undefined;
  const colorsText = (colors: readonly string[]) => colors.map((c) => t(`quick.colors.${c as "W"}`)).join(t("quick.colorJoin"));
  const bonus = (d: SelectableAiDifficulty) => Math.round((difficultyMultiplier(d) - 1) * 100);
  const missing = status === "ready" && !save;

  return (
    <div className="menu-scene relative flex min-h-screen flex-col overflow-hidden">
      <ScreenChrome onBack={() => navigate(`/campaign/${id}`)} />
      <div className="menu-scene__vignette" />
      <div className="relative z-10 flex flex-1 flex-col pt-16 sm:pt-20">
        <MenuShell eyebrow={save?.name ?? t("title")} title={t("quick.title")} description={t("quick.description")} layout="stacked" contentWidthClass="max-w-[760px]">
          {missing ? (
            <MenuPanel>
              <p className="text-sm text-white/70">{t("detail.notFound")}</p>
            </MenuPanel>
          ) : (
            <div className="flex flex-col gap-5">
              {save && (
                <MenuPanel>
                  <CampaignStatusBar save={save} />
                </MenuPanel>
              )}

              {resultId && (
                <MenuPanel>
                  {record ? (
                    <div className="flex flex-col gap-3">
                      <h2 className={`text-xl font-bold ${record.result === "win" ? "text-emerald-300" : "text-red-300"}`}>
                        {t(record.result === "win" ? "quick.result.win" : "quick.result.loss")}
                      </h2>
                      {record.abandoned && <p className="text-sm text-white/60">{t("quick.result.abandoned")}</p>}
                      <ul className="flex flex-col gap-1 text-sm text-white/80">
                        <li>{t("quick.result.base", { gold: record.gold.base })}</li>
                        {record.gold.firstWin > 0 && <li>{t("quick.result.firstWin", { gold: record.gold.firstWin })}</li>}
                        <li>{t("quick.result.multiplier", { value: record.gold.multiplier.toFixed(2) })}</li>
                        {record.gold.objectives > 0 && <li>{t("quick.result.objectives", { gold: record.gold.objectives })}</li>}
                        <li className="font-semibold text-amber-300">{t("quick.result.total", { gold: record.gold.total })}</li>
                      </ul>
                      {record.objectives.flatMap((o) =>
                        o.reward && "wildcard" in o.reward ? [t("quick.result.wildcard", { rarity: t(`rarity.${o.reward.wildcard}`) })] : [],
                      ).map((line) => (
                        <p key={line} className="text-sm text-amber-300">{line}</p>
                      ))}
                      <CampaignObjectivesResult outcomes={record.objectives} />
                      <p className="text-xs text-white/50">
                        {t("quick.result.against", { colors: colorsText(record.enemyColors), set: record.enemySet, difficulty: tMenu(`aiDifficulty.levels.${record.difficulty}`) })}
                      </p>
                      <div className="flex flex-wrap gap-2">
                        <button type="button" onClick={() => navigate(`/campaign/${id}/quick`)} className={menuButtonClass({ tone: "emerald", size: "sm" })}>
                          {t("quick.result.again")}
                        </button>
                        <button type="button" onClick={() => navigate(`/campaign/${id}`)} className={menuButtonClass({ tone: "slate", size: "sm" })}>
                          {t("quick.result.back")}
                        </button>
                      </div>
                    </div>
                  ) : (
                    <p className="text-sm text-white/60">{t("quick.result.notFound")}</p>
                  )}
                </MenuPanel>
              )}

              {spoilNotice && (
                <MenuPanel>
                  <p className="text-sm text-emerald-300">{t("quick.spoils.taken", { name: spoilNotice.name })}</p>
                  {spoilNotice.completed.map((set) => (
                    <p key={set} className="mt-1 text-sm text-amber-300">{t("quick.spoils.completed", { set })}</p>
                  ))}
                </MenuPanel>
              )}

              {pendingSpoil && (
                <MenuPanel>
                  <CampaignSpoilsPanel
                    key={pendingSpoil.matchId}
                    saveId={id}
                    offer={pendingSpoil}
                    onTaken={(name, completed) => setSpoilNotice({ name, completed })}
                  />
                </MenuPanel>
              )}

              {inProgress && !resultId && (
                <MenuPanel>
                  <h2 className="text-base font-semibold text-white">{t("quick.inProgress.title")}</h2>
                  <p className="mt-1 text-sm text-white/65">{t("quick.inProgress.body", { deck: inProgress.deckName })}</p>
                  <div className="mt-3 flex flex-wrap gap-2">
                    <button type="button" onClick={() => navigate(`/game/${inProgress.id}?mode=ai&format=Limited&players=2&source=campaign`)} className={menuButtonClass({ tone: "emerald", size: "sm" })}>
                      {t("quick.inProgress.resume")}
                    </button>
                    <button type="button" onClick={() => void giveUp()} className={menuButtonClass({ tone: "red", size: "sm" })}>
                      {t("quick.inProgress.giveUp")}
                    </button>
                  </div>
                </MenuPanel>
              )}

              {canSetUp && (
                <>
                  <MenuPanel>
                    <label className="mb-1 block text-sm font-semibold text-white" htmlFor="quick-deck">{t("quick.deck")}</label>
                    {playable.length === 0 ? (
                      <p className="text-sm text-white/60">{t("quick.noDecks")}</p>
                    ) : (
                      <select id="quick-deck" className={selectClass} value={chosenDeckId} onChange={(e) => setDeckId(e.target.value)}>
                        {playable.map((deck) => (
                          <option key={deck.id} value={deck.id}>{deck.name} ({t(`deck.formats.${deck.format}`)})</option>
                        ))}
                      </select>
                    )}
                    <label className="mb-1 mt-4 block text-sm font-semibold text-white" htmlFor="quick-difficulty">{t("quick.difficulty")}</label>
                    <select id="quick-difficulty" className={selectClass} value={chosenDifficulty} onChange={(e) => setDifficulty(e.target.value as SelectableAiDifficulty)}>
                      {AI_DIFFICULTIES.map(({ id: level }) => (
                        <option key={level} value={level}>
                          {tMenu(`aiDifficulty.levels.${level}`)} ({t("quick.goldBonus", { percent: `${bonus(level) >= 0 ? "+" : ""}${bonus(level)}` })})
                        </option>
                      ))}
                    </select>
                  </MenuPanel>

                  <MenuPanel>
                    <h2 className="text-base font-semibold text-white">{t("quick.enemy")}</h2>
                    {drawing && <p className="mt-1 text-sm text-white/60">{t("quick.drawing")}</p>}
                    {!drawing && enemy && (
                      <p className="mt-1 text-sm text-white/80">
                        {t("quick.enemyName", { colors: colorsText(enemy.colors) })} — {enemy.setCode}
                      </p>
                    )}
                    {!drawing && enemyFailed && <p className="mt-1 text-sm text-red-300">{t("quick.enemyFailed")}</p>}
                    <div className="mt-3 flex flex-wrap gap-2">
                      <button type="button" disabled={drawing || playable.length === 0} onClick={() => void drawEnemy()} className={menuButtonClass({ tone: "slate", size: "sm", disabled: drawing || playable.length === 0 })}>
                        {t("quick.drawAnother")}
                      </button>
                      <button type="button" disabled={!enemy || !chosenDeckId || starting} onClick={() => void play()} className={menuButtonClass({ tone: "emerald", size: "sm", disabled: !enemy || !chosenDeckId || starting })}>
                        {starting ? t("quick.starting") : t("quick.play")}
                      </button>
                    </div>
                    {error && <p className="mt-2 text-sm text-red-300">{t("quick.startError")}</p>}
                  </MenuPanel>
                </>
              )}
            </div>
          )}
        </MenuShell>
      </div>
    </div>
  );
}

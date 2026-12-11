import { useEffect, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { useNavigate, useParams } from "react-router";

import { useAudioContext } from "../audio/useAudioContext";
import { ScreenChrome } from "../components/chrome/ScreenChrome";
import { menuButtonClass } from "../components/menu/buttonStyles";
import { MenuPanel, MenuShell } from "../components/menu/MenuShell";
import { AI_DIFFICULTIES, DEFAULT_AI_DIFFICULTY, type SelectableAiDifficulty } from "../constants/ai";
import { saveActiveGame, useGameStore } from "../stores/gameStore";
import { FORMAT_DEFAULTS } from "../stores/multiplayerStore";
import { DEFAULT_DECK_FORMAT } from "../campaign/config/campaignConfig";
import { CampaignStatusBar } from "../campaign/CampaignStatusBar";
import { buildCatalog } from "../campaign/core/collection";
import { deckIssues, type DeckFormat } from "../campaign/core/deck";
import type { EnemyDeck } from "../campaign/core/enemyDeck";
import { useCampaignStore } from "../campaign/store/campaignStore";
import { useLimitedPools } from "../campaign/useLimitedPools";

const formatConfig = FORMAT_DEFAULTS.Limited;
const selectClass = "w-full rounded-lg border border-white/15 bg-black/40 px-3 py-2 text-sm text-white";

/** Training: deck → difficulty → enemy → play. Nothing of the match is written to the campaign. */
export function CampaignTrainingPage() {
  const { t } = useTranslation("campaign");
  const { t: tMenu } = useTranslation("menu");
  const { id = "" } = useParams();
  const navigate = useNavigate();
  useAudioContext("menu");

  const status = useCampaignStore((s) => s.status);
  const save = useCampaignStore((s) => s.saves.find((x) => x.id === id));
  const { pools } = useLimitedPools();
  const [deckId, setDeckId] = useState("");
  const [difficulty, setDifficulty] = useState<SelectableAiDifficulty>(DEFAULT_AI_DIFFICULTY);
  const [enemy, setEnemy] = useState<EnemyDeck | null>(null);
  const [drawing, setDrawing] = useState(false);
  const [enemyFailed, setEnemyFailed] = useState(false);
  const [starting, setStarting] = useState(false);
  const [error, setError] = useState(false);

  useEffect(() => {
    if (useCampaignStore.getState().status === "idle") void useCampaignStore.getState().hydrate();
  }, []);

  const catalog = useMemo(() => (pools ? buildCatalog(pools) : null), [pools]);
  const playable = useMemo(
    () => (save && catalog ? save.decks.filter((deck) => deckIssues(deck, save.inventory, catalog).length === 0) : []),
    [save, catalog],
  );
  const chosenDeckId = playable.some((d) => d.id === deckId) ? deckId : (playable[0]?.id ?? "");
  // The enemy is built for the format of the chosen deck.
  const chosenFormat = playable.find((d) => d.id === chosenDeckId)?.format ?? DEFAULT_DECK_FORMAT;
  const canSetUp = !!save && !!pools;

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
      const launch = await useCampaignStore.getState().startTraining(id, { deckId: chosenDeckId, difficulty, enemy });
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
      console.error("[campaign] could not start the training match:", cause);
      setError(true);
    } finally {
      setStarting(false);
    }
  }

  const colorsText = (colors: readonly string[]) => colors.map((c) => t(`quick.colors.${c as "W"}`)).join(t("quick.colorJoin"));
  const missing = status === "ready" && !save;

  return (
    <div className="menu-scene relative flex min-h-screen flex-col overflow-hidden">
      <ScreenChrome onBack={() => navigate(`/campaign/${id}`)} />
      <div className="menu-scene__vignette" />
      <div className="relative z-10 flex flex-1 flex-col pt-16 sm:pt-20">
        <MenuShell eyebrow={save?.name ?? t("title")} title={t("training.title")} description={t("training.description")} layout="stacked" contentWidthClass="max-w-[760px]">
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
              {canSetUp && (
                <>
                  <MenuPanel>
                    <label className="mb-1 block text-sm font-semibold text-white" htmlFor="training-deck">{t("quick.deck")}</label>
                    {playable.length === 0 ? (
                      <p className="text-sm text-white/60">{t("quick.noDecks")}</p>
                    ) : (
                      <select id="training-deck" className={selectClass} value={chosenDeckId} onChange={(e) => setDeckId(e.target.value)}>
                        {playable.map((deck) => (
                          <option key={deck.id} value={deck.id}>{deck.name} ({t(`deck.formats.${deck.format}`)})</option>
                        ))}
                      </select>
                    )}
                    <label className="mb-1 mt-4 block text-sm font-semibold text-white" htmlFor="training-difficulty">{t("quick.difficulty")}</label>
                    <select id="training-difficulty" className={selectClass} value={difficulty} onChange={(e) => setDifficulty(e.target.value as SelectableAiDifficulty)}>
                      {AI_DIFFICULTIES.map(({ id: level }) => (
                        <option key={level} value={level}>{tMenu(`aiDifficulty.levels.${level}`)}</option>
                      ))}
                    </select>
                    <p className="mt-3 text-xs text-white/55">{t("training.worthNothing")}</p>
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

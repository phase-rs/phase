import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { useLocation, useNavigate } from "react-router";

import type { JumpstartEdition, JumpstartOffer, JumpstartSeatThemes, JumpstartSelection } from "../adapter/engine-queries";
import { getSharedAdapter } from "../adapter/wasm-adapter";
import { useAudioContext } from "../audio/useAudioContext";
import { ScreenChrome } from "../components/chrome/ScreenChrome";
import { menuButtonClass } from "../components/menu/buttonStyles";
import { MenuPanel, MenuShell } from "../components/menu/MenuShell";
import { JumpstartIntro } from "../components/menu/JumpstartIntro.tsx";
import { AI_DIFFICULTIES, DEFAULT_AI_DIFFICULTY, type SelectableAiDifficulty } from "../constants/ai";
import { MenuSelect } from "../components/ui/MenuSelect";
import { FORMAT_DEFAULTS } from "../stores/multiplayerStore";
import { saveActiveGame, useGameStore } from "../stores/gameStore";

const formatConfig = FORMAT_DEFAULTS.Limited;
const botCounts = Array.from(
  { length: formatConfig.max_players - formatConfig.min_players + 1 },
  (_, index) => formatConfig.min_players + index - 1,
);

export function JumpstartPage() {
  const { t } = useTranslation("menu", { keyPrefix: "home.jumpstart" });
  const { t: tAi } = useTranslation("menu");
  const navigate = useNavigate();
  const location = useLocation();
  useAudioContext("menu");

  const [bots, setBots] = useState(botCounts[0]);
  const [difficulty, setDifficulty] = useState<SelectableAiDifficulty>(DEFAULT_AI_DIFFICULTY);
  const [editions, setEditions] = useState<JumpstartEdition[]>([]);
  const [editionOverride, setEditionOverride] = useState<string>();
  const [editionFailed, setEditionFailed] = useState(false);
  const [editionRequest, setEditionRequest] = useState(0);
  const edition = editionOverride ?? editions[0]?.id ?? "";
  const [dealt, setDealt] = useState<{ seed: number; edition: string; offer: JumpstartOffer } | null>(null);
  const [picks, setPicks] = useState<number[]>([]);
  const [intro, setIntro] = useState<JumpstartSeatThemes[] | null>(null);
  const [opening, setOpening] = useState(false);
  const [error, setError] = useState<string | null>(location.state?.setupError ?? null);

  useEffect(() => {
    let cancelled = false;
    getSharedAdapter().query("jumpstartEditions").then(
      (catalog) => { if (!cancelled) setEditions(catalog); },
      (cause: unknown) => {
        if (cancelled) return;
        console.error("Could not load Jumpstart editions:", cause);
        setEditionFailed(true);
      },
    );
    return () => { cancelled = true; };
  }, [editionRequest]);

  async function openBoosters() {
    if (!edition) return;
    setOpening(true);
    setError(null);
    try {
      const [seed] = crypto.getRandomValues(new Uint32Array(1));
      const offer = await getSharedAdapter().query("jumpstartOffer", seed, bots, edition);
      setDealt({ seed, edition, offer });
    } catch (cause) {
      console.error("Could not open Jumpstart boosters:", cause);
      setError(t("openFailed"));
    } finally {
      setOpening(false);
    }
  }

  function togglePick(index: number) {
    setPicks((selected) => {
      if (selected.includes(index)) return selected.filter((pick) => pick !== index);
      return selected.length < 2 ? [...selected, index] : selected;
    });
  }

  function showIntro() {
    if (!dealt || picks.length !== 2) return;
    const { edition, themes, opponents } = dealt.offer;
    if (!opponents || opponents.length !== bots) {
      startGame();
      return;
    }
    setIntro([{ edition, themes: [themes[picks[0]], themes[picks[1]]] }, ...opponents]);
  }

  function startGame() {
    if (!dealt || picks.length !== 2) return;
    const gameId = crypto.randomUUID();
    const jumpstart: JumpstartSelection = {
      seed: dealt.seed,
      bots,
      edition: dealt.edition,
      picks: [picks[0], picks[1]],
    };
    saveActiveGame({
      id: gameId,
      mode: "ai",
      difficulty,
      aiSeats: Array.from({ length: bots }, () => ({ difficulty, deckId: null })),
      formatConfig,
      jumpstart,
    });
    useGameStore.setState({ gameId });
    navigate(`/game/${gameId}?mode=ai&format=Limited&players=${dealt.offer.player_count}&source=jumpstart`, {
      state: { formatConfig, jumpstart },
    });
  }

  const goBack = () => {
    if (!dealt) {
      navigate("/");
      return;
    }
    setDealt(null);
    setPicks([]);
  };

  if (intro) return <JumpstartIntro seats={intro} onFinish={startGame} />;

  return (
    <div className="menu-scene relative flex min-h-screen flex-col">
      <ScreenChrome onBack={goBack} />
      <div className="menu-scene__vignette" />
      <div className="menu-scene__haze" />
      <MenuShell
        title={t("title")}
        eyebrow={dealt?.offer.edition.name}
        description={dealt ? t("chooseBoosters") : t("description")}
        layout="stacked"
        contentWidthClass="max-w-4xl"
      >
        {error && <p role="alert" className="mb-4 text-sm text-red-200">{error}</p>}
        {dealt ? (
          <>
            <div className="grid grid-cols-3 gap-2 sm:gap-5">
              {dealt.offer.themes.map((theme, index) => {
                const selected = picks.includes(index);
                return (
                  <button
                    key={theme.name}
                    type="button"
                    aria-pressed={selected}
                    disabled={picks.length === 2 && !selected}
                    onClick={() => togglePick(index)}
                    className={`min-w-0 rounded-card border p-1.5 text-center transition-colors focus-visible:outline-2 focus-visible:outline-amber-200 disabled:opacity-55 sm:p-3 ${
                      selected ? "border-amber-300 bg-amber-300/15" : "border-white/15 bg-slate-950/70 hover:border-white/40"
                    }`}
                  >
                    <div className="relative aspect-[5/7] overflow-hidden rounded-lg bg-slate-900">
                      <span aria-hidden="true" className="absolute inset-0 grid place-items-center bg-linear-to-br from-amber-950/25 to-slate-950 p-2 text-center font-semibold text-amber-100 sm:text-xl">
                        {theme.name}
                      </span>
                      {theme.image && (
                        <img
                          src={theme.image}
                          alt=""
                          className="relative h-full w-full object-contain"
                          onError={(event) => { event.currentTarget.hidden = true; }}
                        />
                      )}
                      {selected && (
                        <span aria-hidden="true" className="absolute right-1 top-1 rounded-full bg-amber-200 px-1.5 text-slate-950 sm:right-2 sm:top-2">
                          ✓
                        </span>
                      )}
                    </div>
                    <span className="mt-2 block break-words text-sm font-semibold text-white sm:text-base">{theme.name}</span>
                    <span className="block break-words text-xs text-slate-300">{t(`colors.${theme.color}`)}</span>
                  </button>
                );
              })}
            </div>
            <div className="mt-5 flex flex-wrap items-center justify-between gap-3">
              <p aria-live="polite" className="text-sm text-slate-300">{t("picked", { count: picks.length })}</p>
              <div className="flex flex-wrap items-center gap-2">
                <button type="button" onClick={goBack} className={menuButtonClass({ tone: "neutral", ghost: true })}>
                  {t("changeSetup")}
                </button>
                <button
                  type="button"
                  disabled={picks.length !== 2}
                  onClick={showIntro}
                  className={menuButtonClass({ tone: "amber", disabled: picks.length !== 2 })}
                >
                  {t("start")}
                </button>
              </div>
            </div>
          </>
        ) : (
          <MenuPanel className="max-w-xl">
            <form className="flex flex-wrap items-end gap-4" onSubmit={(event) => {
              event.preventDefault();
              void openBoosters();
            }}>
              <label className="grid basis-full gap-2 text-sm text-slate-200">
                {t("edition")}
                <select
                  value={edition}
                  onChange={(event) => setEditionOverride(event.target.value)}
                  disabled={opening || editions.length === 0}
                  className="min-h-11 w-full rounded-lg border border-white/15 bg-slate-900 px-3 text-white"
                >
                  {editions.length === 0 && <option value="">{t("loadingEditions")}</option>}
                  {editions.map((entry) => <option key={entry.id} value={entry.id}>{entry.name}</option>)}
                  {editions.length > 0 && <option value="free">{t("freeEdition")}</option>}
                </select>
                {edition === "free" && <span className="text-xs text-slate-300">{t("freeEditionHelp")}</span>}
              </label>
              {editionFailed && (
                <p role="alert" className="basis-full text-sm text-red-200">{t("editionsFailed")}</p>
              )}
              <label className="grid flex-1 gap-2 text-sm text-slate-200">
                {t("bots")}
                <select
                  value={bots}
                  onChange={(event) => setBots(Number(event.target.value))}
                  disabled={opening}
                  className="min-h-11 rounded-lg border border-white/15 bg-slate-900 px-3 text-white"
                >
                  {botCounts.map((count) => <option key={count} value={count}>{count}</option>)}
                </select>
              </label>
              <label className="grid flex-1 gap-2 text-sm text-slate-200">
                {t("difficulty")}
                <MenuSelect
                  ariaLabel={t("difficulty")}
                  label={tAi(`aiDifficulty.levels.${difficulty}`)}
                  selectedValue={difficulty}
                  items={AI_DIFFICULTIES.map((item) => ({ value: item.id, label: tAi(`aiDifficulty.levels.${item.id}`) }))}
                  onSelect={(value) => setDifficulty(value as SelectableAiDifficulty)}
                  disabled={opening}
                  menuLayout="dropdown"
                  fitContainer
                  wrapperClassName="w-full min-w-0"
                  className="min-h-11 rounded-lg border border-white/15 bg-slate-900 px-3 text-white"
                />
              </label>
              {editionFailed ? (
                <button
                  type="button"
                  onClick={() => {
                    setEditionFailed(false);
                    setEditionRequest((request) => request + 1);
                  }}
                  className={menuButtonClass({ tone: "amber" })}
                >
                  {t("retryEditions")}
                </button>
              ) : (
                <button
                  type="submit"
                  disabled={opening || !edition}
                  className={menuButtonClass({ tone: "amber", disabled: opening || !edition })}
                >
                  {t(opening ? "opening" : "open")}
                </button>
              )}
            </form>
          </MenuPanel>
        )}
      </MenuShell>
    </div>
  );
}

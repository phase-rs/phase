import { useState } from "react";
import { useTranslation } from "react-i18next";
import { useLocation, useNavigate } from "react-router";

import type { JumpstartOffer, JumpstartSelection } from "../adapter/engine-queries";
import { getSharedAdapter } from "../adapter/wasm-adapter";
import { useAudioContext } from "../audio/useAudioContext";
import { ScreenChrome } from "../components/chrome/ScreenChrome";
import { menuButtonClass } from "../components/menu/buttonStyles";
import { MenuPanel, MenuShell } from "../components/menu/MenuShell";
import { FORMAT_DEFAULTS } from "../stores/multiplayerStore";
import { saveActiveGame, useGameStore } from "../stores/gameStore";

const formatConfig = FORMAT_DEFAULTS.Limited;
const botCounts = Array.from(
  { length: formatConfig.max_players - formatConfig.min_players + 1 },
  (_, index) => formatConfig.min_players + index - 1,
);

export function JumpstartPage() {
  const { t } = useTranslation("menu", { keyPrefix: "home.jumpstart" });
  const navigate = useNavigate();
  const location = useLocation();
  useAudioContext("menu");

  const [bots, setBots] = useState(botCounts[0]);
  const [dealt, setDealt] = useState<{ seed: number; offer: JumpstartOffer } | null>(null);
  const [picks, setPicks] = useState<number[]>([]);
  const [opening, setOpening] = useState(false);
  const [error, setError] = useState<string | null>(location.state?.setupError ?? null);

  async function openBoosters() {
    setOpening(true);
    setError(null);
    try {
      const [seed] = crypto.getRandomValues(new Uint32Array(1));
      const offer = await getSharedAdapter().query("jumpstartOffer", seed, bots);
      setDealt({ seed, offer });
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

  function startGame() {
    if (!dealt || picks.length !== 2) return;
    const gameId = crypto.randomUUID();
    const jumpstart: JumpstartSelection = { seed: dealt.seed, bots, picks: [picks[0], picks[1]] };
    const difficulty = "Medium";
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

  return (
    <div className="menu-scene relative flex min-h-screen flex-col">
      <ScreenChrome onBack={goBack} />
      <div className="menu-scene__vignette" />
      <div className="menu-scene__haze" />
      <MenuShell
        title={t("title")}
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
                      <img
                        src={theme.image}
                        alt=""
                        className="h-full w-full object-contain"
                        onError={(event) => { event.currentTarget.hidden = true; }}
                      />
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
                  {t("changeBots")}
                </button>
                <button
                  type="button"
                  disabled={picks.length !== 2}
                  onClick={startGame}
                  className={menuButtonClass({ tone: "amber", disabled: picks.length !== 2 })}
                >
                  {t("start")}
                </button>
              </div>
            </div>
          </>
        ) : (
          <MenuPanel className="max-w-md">
            <form className="flex flex-wrap items-end gap-4" onSubmit={(event) => {
              event.preventDefault();
              void openBoosters();
            }}>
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
              <button type="submit" disabled={opening} className={menuButtonClass({ tone: "amber", disabled: opening })}>
                {t(opening ? "opening" : "open")}
              </button>
            </form>
          </MenuPanel>
        )}
      </MenuShell>
    </div>
  );
}

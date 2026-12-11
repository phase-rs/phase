import { useEffect, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { useNavigate, useParams } from "react-router";

import { useAudioContext } from "../audio/useAudioContext";
import { ScreenChrome } from "../components/chrome/ScreenChrome";
import { menuButtonClass } from "../components/menu/buttonStyles";
import { MenuPanel, MenuShell } from "../components/menu/MenuShell";
import { saveActiveGame, useGameStore } from "../stores/gameStore";
import { FORMAT_DEFAULTS } from "../stores/multiplayerStore";
import { CampaignStatusBar } from "../campaign/CampaignStatusBar";
import { TOURNAMENTS, TOURNAMENT_TIERS, type TournamentTier } from "../campaign/config/campaignConfig";
import { buildCatalog } from "../campaign/core/collection";
import { deckIssues } from "../campaign/core/deck";
import {
  daysUntilNextWeek,
  pendingRoundIndex,
  playerOpponentSeat,
  tierAvailable,
  tournamentChampion,
  weekIndex,
  weekStart,
  weeklyFormat,
} from "../campaign/core/tournament";
import type { Tournament } from "../campaign/core/types";
import { localDay, useCampaignStore } from "../campaign/store/campaignStore";
import { useLimitedPools } from "../campaign/useLimitedPools";

const formatConfig = FORMAT_DEFAULTS.Limited;
const selectClass = "w-full rounded-lg border border-white/15 bg-black/40 px-3 py-2 text-sm text-white";

/** The bracket so far: each round's tables and who won them. */
function Bracket({ current }: { current: Tournament }) {
  const { t } = useTranslation("campaign");
  const seatName = (seat: number) => current.seats[seat] ?? t("tournament.you");
  return (
    <div className="flex flex-col gap-3">
      {current.rounds.map((round, index) => (
        <section key={index} aria-label={t(`tournament.rounds.${index as 0}`)}>
          <h3 className="mb-1 text-sm font-semibold text-white">{t(`tournament.rounds.${index as 0}`)}</h3>
          <ul className="flex flex-col gap-1 text-sm text-white/80">
            {round.pairs.map((pair, table) => {
              const winner = round.winners[table];
              return (
                <li key={table}>
                  {pair.map((seat, i) => (
                    <span key={seat}>
                      {i > 0 && ` ${t("tournament.vs")} `}
                      <span className={seat === current.playerSeat ? "font-semibold text-amber-200" : ""}>{seatName(seat)}</span>
                    </span>
                  ))}
                  {winner !== undefined && <span className="text-emerald-300"> → {seatName(winner)} {t("tournament.winner")}</span>}
                </li>
              );
            })}
          </ul>
        </section>
      ))}
    </div>
  );
}

/** Tournaments: sign up in a tier, follow the bracket and play the rounds against the AI. */
export function CampaignTournamentPage() {
  const { t } = useTranslation("campaign");
  const { t: tMenu } = useTranslation("menu");
  const { id = "" } = useParams();
  const navigate = useNavigate();
  useAudioContext("menu");

  const status = useCampaignStore((s) => s.status);
  const save = useCampaignStore((s) => s.saves.find((x) => x.id === id));
  const { pools } = useLimitedPools();
  const [deckId, setDeckId] = useState("");
  const [busy, setBusy] = useState<TournamentTier | "round" | null>(null);
  const [message, setMessage] = useState<string | null>(null);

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
  const tournament = save?.tournament ?? null;
  const inProgress = save?.activeMatch ?? null;
  const missing = status === "ready" && !save;
  const editionName = (code: string) => pools?.[code]?.name ?? code;

  const now = new Date();
  const today = localDay(now);
  const thisWeek = weekStart(now);

  async function enter(tier: TournamentTier) {
    setBusy(tier);
    setMessage(null);
    try {
      const result = await useCampaignStore.getState().enterTournament(id, { tier, deckId: chosenDeckId });
      if (!result.ok) setMessage(t(`tournament.refusals.${result.reason}`));
    } catch (cause) {
      console.error("[campaign] could not enter the tournament:", cause);
      setMessage(t("tournament.startError"));
    } finally {
      setBusy(null);
    }
  }

  async function playRound() {
    setBusy("round");
    setMessage(null);
    try {
      const launch = await useCampaignStore.getState().startTournamentRound(id);
      if (!launch) {
        setMessage(t("tournament.startError"));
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
      console.error("[campaign] could not start the tournament match:", cause);
      setMessage(t("tournament.startError"));
    } finally {
      setBusy(null);
    }
  }

  async function giveUp() {
    if (!inProgress) return;
    await useCampaignStore.getState().settleMatch(id, { matchId: inProgress.id, result: "loss", abandoned: true, stats: null });
  }

  const seatName = (current: Tournament, seat: number) => current.seats[seat] ?? t("tournament.you");
  const roundName = (round: number) => t(`tournament.rounds.${round as 0}`);

  const finished = tournament?.status === "finished" ? tournament : null;
  const playing = tournament?.status === "playing" ? tournament : null;
  const round = playing ? pendingRoundIndex(playing) : null;
  const rivalSeat = playing ? playerOpponentSeat(playing) : null;

  return (
    <div className="menu-scene relative flex min-h-screen flex-col overflow-hidden">
      <ScreenChrome onBack={() => navigate(`/campaign/${id}`)} />
      <div className="menu-scene__vignette" />
      <div className="relative z-10 flex flex-1 flex-col pt-16 sm:pt-20">
        <MenuShell eyebrow={save?.name ?? t("title")} title={t("tournament.title")} description={t("tournament.description")} layout="stacked" contentWidthClass="max-w-[760px]">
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

              {message && (
                <MenuPanel>
                  <p role="alert" className="text-sm text-red-300">{message}</p>
                </MenuPanel>
              )}

              {finished && (
                <MenuPanel>
                  <h2 className="text-lg font-bold text-white">{t("tournament.finished.title")}</h2>
                  <p className={`mt-1 text-sm ${finished.placement === "champion" ? "text-emerald-300" : "text-white/80"}`}>
                    {t(`tournament.finished.placement.${finished.placement ?? "quarter"}`)}
                  </p>
                  <p className="mt-1 text-sm text-white/65">
                    {t("tournament.finished.champion_is", { name: tournamentChampion(finished) ?? t("tournament.you") })}
                  </p>
                  <p className="mt-2 text-sm font-semibold text-amber-300">
                    {finished.prize && (finished.prize.gold > 0 || finished.prize.boosters > 0)
                      ? t("tournament.finished.prize", { gold: finished.prize.gold })
                      : t("tournament.finished.prizeNone")}
                  </p>
                  {finished.prize && finished.prize.boosters > 0 && (
                    <p className="text-sm text-amber-300">
                      {t("tournament.finished.prizeBoosters", { count: finished.prize.boosters, edition: editionName(finished.prizeEdition) })}
                    </p>
                  )}
                  <div className="mt-3">
                    <Bracket current={finished} />
                  </div>
                  <button type="button" onClick={() => void useCampaignStore.getState().closeTournament(id)} className={menuButtonClass({ tone: "slate", size: "sm", className: "mt-3" })}>
                    {t("tournament.finished.close")}
                  </button>
                </MenuPanel>
              )}

              {playing && (
                <MenuPanel>
                  <h2 className="text-base font-semibold text-white">
                    {t(`tournament.tiers.${playing.tier}`)} — {playing.deckName}
                  </h2>
                  <p className="mt-1 text-xs text-white/50">{t("tournament.prizeEdition", { edition: editionName(playing.prizeEdition) })}</p>
                  <div className="mt-3">
                    <Bracket current={playing} />
                  </div>
                  {inProgress?.tournament ? (
                    <div className="mt-4">
                      <p className="text-sm font-semibold text-white">{t("tournament.inProgress.title")}</p>
                      <p className="text-sm text-white/65">{t("tournament.inProgress.body")}</p>
                      <div className="mt-2 flex flex-wrap gap-2">
                        <button type="button" onClick={() => navigate(`/game/${inProgress.id}?mode=ai&format=Limited&players=2&source=campaign`)} className={menuButtonClass({ tone: "emerald", size: "sm" })}>
                          {t("tournament.inProgress.resume")}
                        </button>
                        <button type="button" onClick={() => void giveUp()} className={menuButtonClass({ tone: "red", size: "sm" })}>
                          {t("tournament.inProgress.giveUp")}
                        </button>
                      </div>
                    </div>
                  ) : (
                    round !== null &&
                    rivalSeat !== null && (
                      <div className="mt-4">
                        <p className="text-sm text-white/80">{t("tournament.currentRound", { round: roundName(round), rival: seatName(playing, rivalSeat) })}</p>
                        <button type="button" disabled={busy !== null || !!inProgress} onClick={() => void playRound()} className={menuButtonClass({ tone: "emerald", size: "sm", className: "mt-2", disabled: busy !== null || !!inProgress })}>
                          {busy === "round" ? t("tournament.starting") : t("tournament.play")}
                        </button>
                      </div>
                    )
                  )}
                </MenuPanel>
              )}

              {!playing && save && (
                <>
                  <MenuPanel>
                    <label className="mb-1 block text-sm font-semibold text-white" htmlFor="tournament-deck">{t("tournament.deck")}</label>
                    {playable.length === 0 ? (
                      <p className="text-sm text-white/60">{t("tournament.noDecks")}</p>
                    ) : (
                      <select id="tournament-deck" className={selectClass} value={chosenDeckId} onChange={(e) => setDeckId(e.target.value)}>
                        {playable.map((deck) => (
                          <option key={deck.id} value={deck.id}>{deck.name} ({t(`deck.formats.${deck.format}`)})</option>
                        ))}
                      </select>
                    )}
                  </MenuPanel>

                  {TOURNAMENT_TIERS.map((tier) => {
                    const config = TOURNAMENTS[tier];
                    const weekly = config.period === "week";
                    const available = tierAvailable(save.tournamentDays, tier, today, thisWeek);
                    const canEnter = available && !!chosenDeckId && save.gold >= config.fee && !save.activeMatch && busy === null;
                    return (
                      <MenuPanel key={tier}>
                        <section aria-label={t(`tournament.tiers.${tier}`)}>
                          <h2 className="text-base font-semibold text-white">{t(`tournament.tiers.${tier}`)}</h2>
                          <ul className="mt-1 flex flex-col gap-0.5 text-sm text-white/75">
                            <li>{t("tournament.fee", { gold: config.fee })}</li>
                            <li>{t("tournament.prizes", config.prizes)}</li>
                            {config.boosters.champion > 0 && <li>{t("tournament.boosters", config.boosters)}</li>}
                            <li>{t("tournament.rivals", { difficulty: tMenu(`aiDifficulty.levels.${config.difficulty}`) })}</li>
                            {weekly && (
                              <>
                                <li>{t("tournament.format", { format: t(`tournament.formats.${weeklyFormat(weekIndex(now))}`) })}</li>
                                <li>{t("tournament.weeklyChanges", { count: daysUntilNextWeek(now) })}</li>
                              </>
                            )}
                            <li className={available ? "text-emerald-300" : "text-white/50"}>
                              {t(available ? (weekly ? "tournament.availableWeek" : "tournament.availableDay") : weekly ? "tournament.takenWeek" : "tournament.takenDay")}
                            </li>
                          </ul>
                          <button type="button" disabled={!canEnter} onClick={() => void enter(tier)} className={menuButtonClass({ tone: "amber", size: "sm", className: "mt-3", disabled: !canEnter })}>
                            {busy === tier ? t("tournament.entering") : t("tournament.enter")}
                          </button>
                        </section>
                      </MenuPanel>
                    );
                  })}
                </>
              )}
            </div>
          )}
        </MenuShell>
      </div>
    </div>
  );
}

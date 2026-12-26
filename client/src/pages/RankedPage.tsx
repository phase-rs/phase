import { useEffect, useState } from "react";
import { Link } from "react-router";

import { MenuPanel, MenuShell } from "../components/menu/MenuShell";
import { menuButtonClass } from "../components/menu/buttonStyles";
import { ShareResultPanel } from "../components/site/ShareResultPanel";
import { SiteNav } from "../components/site/SiteNav";
import {
  siteApi,
  SiteApiError,
  type SiteLeaderboard,
  type SiteRankMe,
  type SiteRankedTicket,
} from "../services/siteClient";

const QUEUES = [
  { id: "standard", label: "Standard" },
  { id: "pioneer", label: "Pioneer" },
  { id: "modern", label: "Modern" },
] as const;

export function RankedPage() {
  const [profile, setProfile] = useState<SiteRankMe | null>(null);
  const [leaderboard, setLeaderboard] = useState<SiteLeaderboard | null>(null);
  const [authMessage, setAuthMessage] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [ticket, setTicket] = useState<SiteRankedTicket | null>(null);
  const [busy, setBusy] = useState(false);

  const load = async () => {
    const [me, lb] = await Promise.all([siteApi.rankMe(), siteApi.leaderboard("standard")]);
    setProfile(me);
    setLeaderboard(lb);
  };

  useEffect(() => {
    let cancelled = false;
    siteApi
      .me()
      .then(() => {
        if (cancelled) return;
        load().catch((err: unknown) => {
          if (!cancelled) setError(err instanceof SiteApiError ? err.message : "Could not load ranked profile.");
        });
      })
      .catch((err: unknown) => {
        if (cancelled) return;
        setAuthMessage(
          err instanceof SiteApiError && err.status === 401
            ? "Sign in from the Play page to create a ranked ticket. Ranked is in preview: tickets and MMR are recorded, while live matchmaking is not connected yet."
            : "Could not reach the site API.",
        );
      });
    return () => {
      cancelled = true;
    };
  }, []);

  const findMatch = async (queueId: string) => {
    setBusy(true);
    setError(null);
    setNotice(null);
    try {
      // No deck passed: the server supplies the queue's premade loaner.
      const res = await siteApi.issueRankedTicket(queueId);
      setTicket(res);
      setNotice(
        res.placements_boost
          ? `Placement game — ${res.placements_remaining} placement games remaining in ${queueId}. MMR moves faster until you are placed.`
          : `Ranked ticket ready in ${queueId} at ${res.mmr} MMR.`,
      );
      await load().catch(() => undefined);
    } catch (err) {
      setError(err instanceof SiteApiError ? err.message : "Could not create a ranked ticket.");
    } finally {
      setBusy(false);
    }
  };

  const claim = async (season: number, queueId: string) => {
    setBusy(true);
    setError(null);
    setNotice(null);
    try {
      const res = await siteApi.claimReward(season, queueId);
      setNotice(`Claimed ${res.tier} season reward${res.cosmetic ? ` + ${res.cosmetic}` : ""}.`);
      await load().catch(() => undefined);
    } catch (err) {
      setError(err instanceof SiteApiError ? err.message : "Could not claim the season reward.");
    } finally {
      setBusy(false);
    }
  };

  return (
    <MenuShell
      eyebrow="Phase Site"
      title="Ranked"
      description="Three queues — Standard, Pioneer and Modern. Five placement games per queue. Decks play without Universes Beyond cards unless you opt in, and draft pick suggestions are always off in ranked."
      layout="stacked"
      contentWidthClass="max-w-[1180px]"
      compactTopPadding
    >
      <div className="flex w-full min-w-0 flex-col gap-4">
        <SiteNav />

        {authMessage && (
          <p className="rounded-[9px] border border-hairline bg-slate-950/48 p-3.5 text-sm leading-6 text-fg-muted">
            {authMessage}{" "}
            <Link to="/play" className="font-medium text-ember-text underline decoration-ember/35 underline-offset-2 hover:text-amber-200">
              Go to Play
            </Link>
          </p>
        )}
        {error && (
          <p
            role="alert"
            className="rounded-[9px] border border-red-500/30 bg-red-950/30 p-3 text-sm text-red-200"
          >
            {error}
          </p>
        )}
        {notice && (
          <p className="rounded-[9px] border border-emerald-500/25 bg-emerald-950/20 p-3 text-sm text-emerald-200">
            {notice}
          </p>
        )}

        <div className="grid min-w-0 grid-cols-1 gap-4 lg:grid-cols-[minmax(0,2fr)_minmax(0,1fr)]">
          <div className="min-w-0 space-y-3">
            {QUEUES.map((queue) => {
              const row = profile?.queues.find((entry) => entry.queue_id === queue.id);
              return (
                <MenuPanel key={queue.id} className="min-w-0 p-4">
                  <div className="flex flex-wrap items-start justify-between gap-3">
                    <div className="min-w-0">
                      <h2 className="text-base font-semibold text-fg">{queue.label}</h2>
                      {row ? (
                        <p className="mt-1 text-xs leading-5 text-fg-muted">
                          <strong className="text-ember-text">{row.rank}</strong> ·{" "}
                          <span className="tabular-nums">{row.mmr} MMR (peak {row.peak_mmr})</span> ·{" "}
                          <span className="tabular-nums">
                            {row.wins}W-{row.losses}L-{row.draws}D
                          </span>
                          {row.placements_remaining > 0 ? ` · ${row.placements_remaining} placement games left` : ""}
                        </p>
                      ) : (
                        <p className="mt-1 text-xs leading-5 text-fg-muted">
                          Unranked this season — your first 5 games are placement games.
                        </p>
                      )}
                    </div>
                    <button
                      type="button"
                      onClick={() => void findMatch(queue.id)}
                      disabled={busy || !profile}
                      title={profile ? undefined : "Sign in from the Play page to create a ticket"}
                      className={menuButtonClass({ tone: "amber", size: "sm", disabled: busy || !profile })}
                    >
                      Create ranked ticket
                    </button>
                  </div>
                  {row && row.season_reward_packs > 0 && (
                    <details className="mt-2 text-xs leading-5 text-fg-muted">
                      <summary className="cursor-pointer text-fg-muted hover:text-white">
                        Season reward (soft reset next season)
                      </summary>
                      <p className="mt-1">
                        {row.tier}
                        {row.season_reward_cosmetic ? ` + ${row.season_reward_cosmetic}` : ""}.{" "}
                        {profile && row.season < profile.season ? (
                          <button
                            type="button"
                            disabled={busy}
                            onClick={() => void claim(row.season, row.queue_id)}
                            className={menuButtonClass({ tone: "amber", size: "xs", disabled: busy })}
                          >
                            Claim season {row.season}
                          </button>
                        ) : (
                          "Claimable during the 7-day window after the season ends."
                        )}
                      </p>
                    </details>
                  )}
                </MenuPanel>
              );
            })}

            {ticket && (
              <MenuPanel className="min-w-0 p-4">
                <p className="break-words text-sm leading-6 text-fg-muted">
                  Current ticket:{" "}
                  <code className="break-all rounded bg-black/30 px-1 text-xs text-fg">
                    {ticket.ticket}
                  </code>{" "}
                  in {ticket.queue_id} — deck bucket {ticket.deck_bucket}, {ticket.rank}. Share this
                  ticket with an opponent; both players confirm the result to move MMR.
                </p>
              </MenuPanel>
            )}

            {leaderboard && (
              <MenuPanel className="min-w-0 p-4">
                <h2 className="text-base font-semibold text-fg">
                  Standard leaderboard — season {leaderboard.season}
                </h2>
                {leaderboard.players.length === 0 ? (
                  <p className="mt-1 text-xs leading-5 text-fg-muted">No games yet this season.</p>
                ) : (
                  <ol className="mt-2 space-y-1.5 text-sm">
                    {leaderboard.players.slice(0, 10).map((player, index) => (
                      <li
                        key={player.handle}
                        className="flex min-w-0 flex-wrap items-center justify-between gap-x-3 gap-y-0.5"
                      >
                        <span className="min-w-0 break-words">
                          <span className="tabular-nums text-fg-meta">{index + 1}.</span>{" "}
                          {player.display_name}{" "}
                          <span className="text-fg-meta">@{player.handle}</span>
                        </span>
                        <span className="shrink-0 text-xs tabular-nums text-fg-muted">
                          {player.rank} · {player.mmr} · {player.wins}W-{player.losses}L
                        </span>
                      </li>
                    ))}
                  </ol>
                )}
              </MenuPanel>
            )}
          </div>
          <div className="min-w-0 space-y-4">
            <ShareResultPanel />
            {profile && (
              <MenuPanel className="min-w-0 p-4 text-xs leading-5 text-fg-muted">
                <h2 className="text-sm font-semibold text-fg">How the ladder works</h2>
                <p className="mt-1">
                  5 placement games per queue. Bronze 800 → Silver 1000 → Gold 1200 → Platinum 1400 →
                  Diamond 1600 → Mythic 1800. Tier floors protect the first 20 games at a tier;
                  Mythic decays 25 per day after 6 inactive days. Next season:{" "}
                  {profile.soft_reset_formula}.
                </p>
              </MenuPanel>
            )}
          </div>
        </div>
      </div>
    </MenuShell>
  );
}

import { useEffect, useState } from "react";
import { Link } from "react-router";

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
        setAuthMessage(err instanceof SiteApiError && err.status === 401 ? "Sign in from the Play page to play ranked (premade deck supplied)." : "Could not reach the site API.");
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
      setNotice(`Claimed ${res.tier}: ${res.packs} ${res.set_code.toUpperCase()} season packs${res.cosmetic ? ` + ${res.cosmetic}` : ""}.`);
      await load().catch(() => undefined);
    } catch (err) {
      setError(err instanceof SiteApiError ? err.message : "Could not claim the season reward.");
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="min-h-screen bg-slate-950 text-slate-100">
      <SiteNav />
      <main className="mx-auto max-w-6xl space-y-5 px-4 py-6">
        <div>
          <h1 className="text-2xl font-bold text-white">Ranked</h1>
          <p className="mt-1 text-sm text-slate-400">
            Three queues: Standard, Pioneer and Modern. By default decks play without Universes
            Beyond cards; tick Allow Universes Beyond cards to opt in. Draft pick suggestions
            are always off in ranked. Matching is on deck contents and never splits the queue.
            A premade deck is supplied if you just want to click play.
          </p>
        </div>

        {authMessage && (
          <p className="rounded-lg border border-slate-700 bg-slate-900 p-4 text-sm text-slate-300">
            {authMessage} <Link to="/play" className="text-amber-300 underline">Go to Play</Link>
          </p>
        )}
        {error && (
          <p role="alert" className="rounded-lg border border-red-500/30 bg-red-950/30 p-3 text-sm text-red-200">
            {error}
          </p>
        )}
        {notice && <p className="rounded-lg border border-emerald-500/30 bg-emerald-950/20 p-3 text-sm text-emerald-200">{notice}</p>}

        <section className="grid gap-4 lg:grid-cols-[2fr_1fr]">
          <div className="space-y-3">
            {QUEUES.map((queue) => {
              const row = profile?.queues.find((entry) => entry.queue_id === queue.id);
              return (
                <article key={queue.id} className="rounded-xl border border-slate-800 bg-slate-900/60 p-4">
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <div>
                      <h2 className="text-lg font-semibold text-white">{queue.label}</h2>
                      {row ? (
                        <p className="text-sm text-slate-300">
                          <strong className="text-amber-300">{row.rank}</strong> · {row.mmr} MMR (peak {row.peak_mmr}) ·{" "}
                          {row.wins}W-{row.losses}L-{row.draws}D
                          {row.placements_remaining > 0 ? ` · ${row.placements_remaining} placement games left` : ""}
                        </p>
                      ) : (
                        <p className="text-sm text-slate-400">Unranked this season — your first 5 games are placement games.</p>
                      )}
                    </div>
                    <button
                      type="button"
                      onClick={() => void findMatch(queue.id)}
                      disabled={busy}
                      className="rounded-md bg-amber-400 px-3 py-1.5 text-sm font-semibold text-slate-950 hover:bg-amber-300 disabled:opacity-50"
                    >
                      Find ranked match — premade deck
                    </button>
                  </div>
                  {row && row.season_reward_packs > 0 && (
                    <details className="mt-2 text-xs text-slate-400">
                      <summary className="cursor-pointer text-slate-300">Season rewards (soft reset next season)</summary>
                      <p className="mt-1">
                        {row.tier}: {row.season_reward_packs} packs{row.season_reward_cosmetic ? ` + ${row.season_reward_cosmetic}` : ""}.{" "}
                        {profile && row.season < profile.season ? (
                          <button
                            type="button"
                            disabled={busy}
                            onClick={() => void claim(row.season, row.queue_id)}
                            className="rounded border border-amber-400/50 px-2 py-0.5 text-amber-300"
                          >
                            Claim season {row.season}
                          </button>
                        ) : (
                          "Claimable during the 7-day window after the season ends."
                        )}
                      </p>
                    </details>
                  )}
                </article>
              );
            })}

            {ticket && (
              <div className="rounded-xl border border-slate-800 bg-slate-900/50 p-4 text-sm text-slate-300">
                Current ticket: <code className="rounded bg-slate-800 px-1">{ticket.ticket}</code> in {ticket.queue_id} — deck bucket{" "}
                {ticket.deck_bucket}, {ticket.rank}. Share this ticket with your opponent; both players confirm the result to move MMR.
              </div>
            )}

            {leaderboard && (
              <section className="rounded-xl border border-slate-800 bg-slate-900/50 p-4">
                <h2 className="text-base font-semibold text-white">Standard leaderboard — season {leaderboard.season}</h2>
                {leaderboard.players.length === 0 ? (
                  <p className="mt-1 text-xs text-slate-400">No games yet this season.</p>
                ) : (
                  <ol className="mt-2 space-y-1 text-sm">
                    {leaderboard.players.slice(0, 10).map((player, index) => (
                      <li key={player.handle} className="flex items-center justify-between gap-2">
                        <span>
                          {index + 1}. {player.display_name} <span className="text-slate-500">@{player.handle}</span>
                        </span>
                        <span className="text-slate-400">
                          {player.rank} · {player.mmr} · {player.wins}W-{player.losses}L
                        </span>
                      </li>
                    ))}
                  </ol>
                )}
              </section>
            )}
          </div>
          <div className="space-y-4">
            <ShareResultPanel />
            {profile && (
              <section className="rounded-xl border border-slate-800 bg-slate-900/50 p-4 text-xs text-slate-400">
                <h2 className="text-sm font-semibold text-white">How the ladder works</h2>
                <p className="mt-1">
                  5 placement games per queue. Bronze 800 → Silver 1000 → Gold 1200 → Platinum 1400 → Diamond 1600 → Mythic 1800.
                  Tier floors protect the first 20 games at a tier; Mythic decays 25 per day after 6 inactive days. Next season:{" "}
                  {profile.soft_reset_formula}.
                </p>
              </section>
            )}
          </div>
        </section>
      </main>
    </div>
  );
}

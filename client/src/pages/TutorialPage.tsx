import { useEffect, useState } from "react";
import { Link } from "react-router";

import { SiteNav } from "../components/site/SiteNav";
import {
  siteApi,
  SiteApiError,
  type SiteCollection,
  type SiteEconomy,
  type SiteQuest,
} from "../services/siteClient";

export function TutorialPage() {
  return (
    <div className="min-h-screen bg-slate-950 text-slate-100">
      <SiteNav />
      <main className="mx-auto max-w-3xl px-4 py-8">
        <h1 className="text-2xl font-bold text-white">New player guide</h1>
        <p className="mt-2 text-sm text-slate-300">
          Phase Site is a fan-run Magic: The Gathering queue platform. You can play a real match in three clicks — without owning cards or
          building a deck.
        </p>

        <section className="mt-6 space-y-2 rounded-xl border border-slate-800 bg-slate-900/60 p-4 text-sm">
          <h2 className="text-lg font-semibold text-white">1. Press Play now</h2>
          <p className="text-slate-300">
            Open <Link to="/play" className="text-amber-300 underline">Play</Link>, pick any queueable format, and press{" "}
            <strong>Play now — free loaner deck</strong>. A complete legal deck is supplied automatically:
          </p>
          <ul className="list-disc space-y-1 pl-5 text-slate-300">
            <li>Static queues (Standard, Pioneer, Modern, Legacy, Vintage, Pauper) have curated competitive loaner decks.</li>
            <li>Rotating formats have a curated deck where a stock list exists, and a legal 60-Mountain loaner otherwise.</li>
            <li>You can also pick a specific loaner deck from the list with one click.</li>
          </ul>
        </section>

        <section className="mt-4 space-y-2 rounded-xl border border-slate-800 bg-slate-900/60 p-4 text-sm">
          <h2 className="text-lg font-semibold text-white">2. What is Spotlight?</h2>
          <p className="text-slate-300">
            Most formats share a weekly rotation. Three slots change every Monday at 00:00 UTC so every format gets airtime — including all
            150 Gatherling community formats alongside the usual constructed and limited formats. There is a fairness floor: if enough
            players vote for a format in a season, it is guaranteed a slot in that season's rotation. Voting is one click and needs no
            account.
          </p>
        </section>

        <section className="mt-4 space-y-2 rounded-xl border border-slate-800 bg-slate-900/60 p-4 text-sm">
          <h2 className="text-lg font-semibold text-white">3. Draft pick suggestions</h2>
          <p className="text-slate-300">
            Drafting for the first time? While you draft, a small panel scores each card in the pack (grade A–D, a 0–10 score and a one-line
            reason such as "on-color", "rare power" or "fills your 2-drop gap") and names the best pick plus a backup. It is advice only —
            you still choose the card.
          </p>
          <p className="text-slate-300">
            Suggestions are on by default for new players and can be turned off in <strong>Settings → Play → Draft pick suggestions</strong>.
            They are <strong>always off in ranked drafts</strong>, even if the setting is on.
          </p>
        </section>

        <section className="mt-4 space-y-2 rounded-xl border border-slate-800 bg-slate-900/60 p-4 text-sm">
          <h2 className="text-lg font-semibold text-white">4. Accounts, collection and Ranked</h2>
          <p className="text-slate-300">
            You never need an account to join a queue. Create a free handle-and-password account (no email) when you want:
          </p>
          <ul className="list-disc space-y-1 pl-5 text-slate-300">
            <li>A starter collection: 3 packs and wildcards on signup, plus daily quests and weekly match packs.</li>
            <li>Ranked queues for Standard, Pioneer and Modern with placement games, tiers from Bronze to Mythic, and season rewards.</li>
            <li>Leaderboards, friends and private challenge links.</li>
          </ul>
        </section>

        <section className="mt-4 space-y-2 rounded-xl border border-slate-800 bg-slate-900/60 p-4 text-sm">
          <h2 className="text-lg font-semibold text-white">5. Universes Beyond</h2>
          <p className="text-slate-300">
            Universes Beyond can be disabled for a queue. When you choose your setting, matchmaking only pairs you with players who chose the
            same Universes Beyond policy.
          </p>
        </section>

        <section className="mt-4 space-y-2 rounded-xl border border-slate-800 bg-slate-900/60 p-4 text-sm">
          <h2 className="text-lg font-semibold text-white">6. Share your result</h2>
          <p className="text-slate-300">
            Use the Share a result panel to generate a link with a preview card — paste it into Discord or a forum. Sharing works without an
            account.
          </p>
        </section>

        <p className="mt-6 text-xs text-slate-500">
          Unofficial fan-made project, not affiliated with or endorsed by Wizards of the Coast. Magic: The Gathering is a trademark of Wizards
          of the Coast. <Link to="/play" className="text-amber-300 underline">Back to Play</Link>
        </p>
      </main>
    </div>
  );
}

/** R5 — collection, packs, wildcards, quests and crafting. */
export function CollectionPage() {
  const [economy, setEconomy] = useState<SiteEconomy | null>(null);
  const [collection, setCollection] = useState<SiteCollection | null>(null);
  const [quests, setQuests] = useState<SiteQuest[]>([]);
  const [authMessage, setAuthMessage] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [craftName, setCraftName] = useState("");

  const refresh = async () => {
    const [econ, col, q] = await Promise.all([siteApi.economy(), siteApi.collection(), siteApi.quests()]);
    setEconomy(econ);
    setCollection(col);
    setQuests(q.quests);
  };

  useEffect(() => {
    let cancelled = false;
    siteApi
      .me()
      .then(async () => {
        if (cancelled) return;
        try {
          await refresh();
        } catch (err) {
          if (!cancelled) setError(err instanceof SiteApiError ? err.message : "Could not load your collection.");
        }
      })
      .catch((err: unknown) => {
        if (cancelled) return;
        setAuthMessage(err instanceof SiteApiError && err.status === 401 ? "Sign in from the Play page to open your collection." : "Could not reach the site API.");
      });
    return () => {
      cancelled = true;
    };
  }, []);

  const openPack = async (setCode: string) => {
    setBusy(true);
    setError(null);
    setNotice(null);
    try {
      const res = await siteApi.openPack(setCode);
      setNotice(`Opened ${setCode.toUpperCase()}: ${res.cards.map((card) => card.name).join(", ")}.`);
      await refresh();
    } catch (err) {
      setError(err instanceof SiteApiError ? err.message : "Could not open the pack.");
    } finally {
      setBusy(false);
    }
  };

  const craft = async (name: string) => {
    setBusy(true);
    setError(null);
    setNotice(null);
    try {
      const res = await siteApi.craft(name);
      setNotice(`Crafted ${res.card_name} (now ${res.copies} copies).`);
      setCraftName("");
      await refresh();
    } catch (err) {
      setError(err instanceof SiteApiError ? err.message : "Could not craft that card.");
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="min-h-screen bg-slate-950 text-slate-100">
      <SiteNav />
      <main className="mx-auto max-w-6xl space-y-5 px-4 py-6">
        <h1 className="text-2xl font-bold text-white">Collection</h1>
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

        {economy && (
          <section className="grid gap-4 sm:grid-cols-3">
            <div className="rounded-xl border border-slate-800 bg-slate-900/60 p-4">
              <h2 className="text-sm font-semibold text-white">Packs</h2>
              {economy.packs.length === 0 ? (
                <p className="mt-1 text-xs text-slate-400">No unopened packs. Win matches for weekly match packs.</p>
              ) : (
                <ul className="mt-2 space-y-1.5">
                  {economy.packs.map((pack) => (
                    <li key={pack.set_code} className="flex items-center justify-between gap-2 text-sm">
                      <span>
                        {pack.set_code.toUpperCase()} × {pack.count}
                      </span>
                      <button
                        type="button"
                        disabled={busy}
                        onClick={() => openPack(pack.set_code)}
                        className="rounded bg-amber-400 px-2 py-1 text-xs font-semibold text-slate-950 disabled:opacity-50"
                      >
                        Open pack
                      </button>
                    </li>
                  ))}
                </ul>
              )}
              <p className="mt-2 text-xs text-slate-400">
                Pack points: {economy.pack_points} · {economy.packs_to_next} points to the next pack
              </p>
            </div>
            <div className="rounded-xl border border-slate-800 bg-slate-900/60 p-4">
              <h2 className="text-sm font-semibold text-white">Wildcards</h2>
              <ul className="mt-2 grid grid-cols-2 gap-1 text-xs text-slate-300">
                {Object.entries(economy.wildcards).map(([rarity, count]) => (
                  <li key={rarity}>
                    {rarity}: <strong className="text-white">{count}</strong>
                  </li>
                ))}
              </ul>
              <form
                className="mt-3 flex gap-1"
                onSubmit={(event) => {
                  event.preventDefault();
                  if (craftName.trim()) void craft(craftName.trim());
                }}
              >
                <input
                  aria-label="Card name to craft"
                  value={craftName}
                  onChange={(event) => setCraftName(event.target.value)}
                  placeholder="Card name"
                  className="min-w-0 flex-1 rounded border border-slate-700 bg-slate-950 px-2 py-1 text-xs text-white"
                />
                <button type="submit" disabled={busy || !craftName.trim()} className="rounded border border-slate-700 px-2 py-1 text-xs text-slate-200 disabled:opacity-50">
                  Craft
                </button>
              </form>
            </div>
            <div className="rounded-xl border border-slate-800 bg-slate-900/60 p-4">
              <h2 className="text-sm font-semibold text-white">Today's quests</h2>
              <ul className="mt-2 space-y-1.5 text-xs text-slate-300">
                {quests.map((quest) => (
                  <li key={quest.slot}>
                    <span className="capitalize">{quest.counter.replace(/([A-Z])/g, " $1")}</span>: {quest.progress}/{quest.target}{" "}
                    {quest.claimed ? "✓" : ""}
                  </li>
                ))}
              </ul>
            </div>
          </section>
        )}

        {collection && (
          <section>
            <h2 className="text-lg font-semibold text-white">
              Cards owned <span className="text-sm font-normal text-slate-400">({collection.owned_unique} unique)</span>
            </h2>
            <ul className="mt-2 grid gap-1.5 sm:grid-cols-2 lg:grid-cols-3">
              {collection.cards.map((card) => (
                <li key={card.name} className="flex items-center justify-between gap-2 rounded-lg border border-slate-800 bg-slate-900/40 px-3 py-1.5 text-xs">
                  <span>
                    <span className="text-slate-100">{card.name}</span>{" "}
                    <span className="text-slate-500">
                      {card.rarity} × {card.copies}
                    </span>
                  </span>
                  <button
                    type="button"
                    disabled={busy}
                    onClick={() => void craft(card.name)}
                    className="rounded border border-slate-700 px-1.5 py-0.5 text-[0.68rem] text-slate-300 hover:bg-slate-800 disabled:opacity-50"
                  >
                    +1 wildcard
                  </button>
                </li>
              ))}
            </ul>
          </section>
        )}
      </main>
    </div>
  );
}

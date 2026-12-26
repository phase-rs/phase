import { useEffect, useMemo, useState } from "react";
import { Link } from "react-router";

import { SiteNav } from "../components/site/SiteNav";
import { siteApi, SiteApiError, type SiteCardsResponse } from "../services/siteClient";

export function TutorialPage() {
  return (
    <div className="min-h-screen bg-slate-950 text-slate-100">
      <SiteNav />
      <main className="mx-auto max-w-3xl px-4 py-8">
        <h1 className="text-2xl font-bold text-white">New player guide</h1>
        <p className="mt-2 text-sm text-slate-300">
          Phase Site is a fan-run Magic: The Gathering queue platform built around
          formats you can&apos;t find elsewhere. You can play a real match in three
          clicks — without owning cards or building a deck.
        </p>

        <section className="mt-6 space-y-2 rounded-xl border border-slate-800 bg-slate-900/60 p-4 text-sm">
          <h2 className="text-lg font-semibold text-white">1. Press Play</h2>
          <p className="text-slate-300">
            Open <Link to="/play" className="text-amber-300 underline">Play</Link>, pick a
            ready format (Heirloom is the house favourite), and press{" "}
            <strong>Play online — free loaner deck</strong> or{" "}
            <strong>Practice vs AI</strong>.
          </p>
          <ul className="list-disc space-y-1 pl-5 text-slate-300">
            <li>
              Only formats with at least 4 curated, legal loaner decks are featured or
              queueable. No basic-land placeholder decks exist.
            </li>
            <li>
              Online queues use the game server&apos;s real matchmaking. A Play prompt
              appears when an opponent is ready; you can practice against AI while
              waiting without leaving the queue.
            </li>
            <li>
              Practice vs AI starts a full local game immediately with the chosen
              loaner deck. Heirloom practice currently uses Legacy rules until the
              engine enforces the Heirloom price cap; online Heirloom stays off until
              then.
            </li>
            <li>
              Quick Match joins a format where someone is already waiting first, then
              favours the house format and the weekly featured rotation.
            </li>
          </ul>
        </section>

        <section className="mt-4 space-y-2 rounded-xl border border-slate-800 bg-slate-900/60 p-4 text-sm">
          <h2 className="text-lg font-semibold text-white">2. What is Spotlight?</h2>
          <p className="text-slate-300">
            The site leads with formats you can&apos;t easily find elsewhere. The
            featured rotation is intentionally small — about 12 formats — so players
            meet each other. The other 150+ formats remain in the library for
            browsing, private games and community voting. Heirloom is the{" "}
            <strong>House favourite</strong>, featured at least every other week, with
            a fixed Heirloom Night on Thursdays at 19:00 UTC.
          </p>
        </section>

        <section className="mt-4 space-y-2 rounded-xl border border-slate-800 bg-slate-900/60 p-4 text-sm">
          <h2 className="text-lg font-semibold text-white">3. Draft pick suggestions</h2>
          <p className="text-slate-300">
            While you draft, a small panel names the suggested pick and a one-line
            reason — advice only, you still choose. Suggestions are on by default for
            new players and can be turned off in{" "}
            <strong>Settings → Play → Draft pick suggestions</strong>. They are{" "}
            <strong>always off in ranked drafts</strong>, even if the setting is on.
          </p>
        </section>

        <section className="mt-4 space-y-2 rounded-xl border border-slate-800 bg-slate-900/60 p-4 text-sm">
          <h2 className="text-lg font-semibold text-white">4. Cards are free</h2>
          <p className="text-slate-300">
            Every card is available to everyone from the first minute. There are no
            packs, no wildcards, no crafting currency and no card-gating in the{" "}
            <Link to="/collection" className="text-amber-300 underline">
              card library
            </Link>
            . Create a handle-and-password account only if you want ranked queues and
            leaderboards.
          </p>
        </section>

        <section className="mt-4 space-y-2 rounded-xl border border-slate-800 bg-slate-900/60 p-4 text-sm">
          <h2 className="text-lg font-semibold text-white">5. Universes Beyond</h2>
          <p className="text-slate-300">
            This site plays without Universes Beyond cards by default. Public queues
            match you with decks that have none, and rooms you host reject them.
            Tick <strong>Allow Universes Beyond cards</strong> in your preferences to
            opt in. Matching is on deck contents, not a separate queue.</p>
        </section>

        <section className="mt-4 space-y-2 rounded-xl border border-slate-800 bg-slate-900/60 p-4 text-sm">
          <h2 className="text-lg font-semibold text-white">6. Share your result</h2>
          <p className="text-slate-300">
            Use the Share a result panel to generate a link with a preview card — paste
            it into Discord or a forum. Sharing works without an account.
          </p>
        </section>

        <p className="mt-6 text-xs text-slate-500">
          Unofficial fan-made project, not affiliated with or endorsed by Wizards of the
          Coast. Magic: The Gathering is a trademark of Wizards of the Coast.{" "}
          <Link to="/play" className="text-amber-300 underline">
            Back to Play
          </Link>
        </p>
      </main>
    </div>
  );
}

/** Free card library. No packs, wildcards, crafting or card gating. */
export function CollectionPage() {
  const [data, setData] = useState<SiteCardsResponse | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [search, setSearch] = useState("");
  const [rarity, setRarity] = useState("all");

  useEffect(() => {
    let cancelled = false;
    siteApi
      .cards()
      .then((res) => {
        if (!cancelled) setData(res);
      })
      .catch((err: unknown) => {
        if (cancelled) return;
        setError(err instanceof SiteApiError ? err.message : "Could not load the card library.");
      });
    return () => {
      cancelled = true;
    };
  }, []);

  const rarities = useMemo(() => {
    if (!data) return [] as string[];
    return Array.from(new Set(data.cards.map((c) => c.rarity))).sort();
  }, [data]);

  const visible = useMemo(() => {
    if (!data) return [];
    const needle = search.trim().toLowerCase();
    return data.cards.filter(
      (card) =>
        (rarity === "all" || card.rarity === rarity) &&
        (needle === "" ||
          card.name.toLowerCase().includes(needle) ||
          card.sets.some((set) => set.toLowerCase().includes(needle))),
    );
  }, [data, rarity, search]);

  return (
    <div className="min-h-screen bg-slate-950 text-slate-100">
      <SiteNav />
      <main className="mx-auto max-w-6xl space-y-5 px-4 py-6">
        <h1 className="text-2xl font-bold text-white">Card library</h1>
        <p className="max-w-3xl text-sm text-slate-300">
          Every card is free for everyone from the first minute. There are no packs,
          no wildcards, no crafting currency and no cards locked behind an account — no
          card-gating. Build any deck with any card.
        </p>
        {data && (
          <p className="text-xs text-slate-400">
            {data.total} cards in {data.sets.length} sets · {data.note}
          </p>
        )}
        {error && (
          <p
            role="alert"
            className="rounded-lg border border-red-500/30 bg-red-950/30 p-3 text-sm text-red-200"
          >
            {error}
          </p>
        )}

        <div className="flex flex-wrap items-center gap-2">
          <input
            type="search"
            aria-label="Search cards"
            placeholder="Search cards or set codes…"
            value={search}
            onChange={(event) => setSearch(event.target.value)}
            className="w-64 rounded-md border border-slate-700 bg-slate-950 px-3 py-1.5 text-sm text-white"
          />
          <select
            aria-label="Rarity"
            value={rarity}
            onChange={(event) => setRarity(event.target.value)}
            className="rounded-md border border-slate-700 bg-slate-950 px-2 py-1.5 text-sm text-white"
          >
            <option value="all">All rarities</option>
            {rarities.map((r) => (
              <option key={r} value={r}>
                {r}
              </option>
            ))}
          </select>
          <span className="text-xs text-slate-400" data-testid="card-count">
            {visible.length} shown
          </span>
        </div>

        {data && (
          <ul className="grid gap-1.5 sm:grid-cols-2 lg:grid-cols-3">
            {visible.slice(0, 600).map((card) => (
              <li
                key={card.name}
                className="flex items-center justify-between gap-2 rounded-lg border border-slate-800 bg-slate-900/40 px-3 py-1.5 text-xs"
              >
                <span>
                  <span className="text-slate-100">{card.name}</span>{" "}
                  <span className="text-slate-500">
                    {card.rarity} · {card.sets.join(", ")}
                  </span>
                </span>
                <span className="shrink-0 rounded bg-emerald-400/10 px-1.5 py-0.5 text-[0.62rem] font-semibold uppercase tracking-wide text-emerald-300">
                  Free · all copies
                </span>
              </li>
            ))}
          </ul>
        )}
        {data && visible.length > 600 && (
          <p className="text-xs text-slate-500">
            Showing the first 600 of {visible.length} matches; narrow the search to see
            the rest.
          </p>
        )}
      </main>
    </div>
  );
}

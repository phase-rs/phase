import { useEffect, useMemo, useState, type ReactNode } from "react";
import { Link } from "react-router";

import { MenuPanel, MenuShell } from "../components/menu/MenuShell";
import { SiteNav } from "../components/site/SiteNav";
import { siteApi, SiteApiError, type SiteCardsResponse } from "../services/siteClient";

function GuideSection({ title, children }: { title: string; children: ReactNode }) {
  return (
    <MenuPanel className="min-w-0 p-4 sm:p-5">
      <h2 className="text-base font-semibold text-fg">{title}</h2>
      <div className="mt-2 space-y-2 text-sm leading-6 text-fg-muted">{children}</div>
    </MenuPanel>
  );
}

export function TutorialPage() {
  return (
    <MenuShell
      eyebrow="Phase Site"
      title="New player guide"
      description="A fan-run Magic: The Gathering site for formats you can't find elsewhere. Play a real game in one click — without owning cards or building a deck."
      layout="stacked"
      compactTopPadding
    >
      <div className="flex w-full min-w-0 flex-col gap-5">
        <SiteNav />

        <div className="flex min-w-0 flex-col gap-3">
          <GuideSection title="1. Press Play">
            <p>
              Open <Link to="/play" className="font-medium text-ember-text underline decoration-ember/35 underline-offset-2 hover:text-amber-200">Play</Link>, pick a ready format (Heirloom is the house favourite), and choose{" "}
              <strong className="text-fg">Play online — free loaner deck</strong> to join the public queue with a curated loaner, or{" "}
              <strong className="text-fg">Practice vs AI</strong> to start a full game immediately.{" "}
              <strong className="text-fg">Quick Match</strong> picks a ready format for you: it joins the queue when an engine-supported online format is available, and otherwise starts a practice game.
            </p>
            <ul className="list-disc space-y-1 pl-4">
              <li>Only formats with at least 4 real, curated loaner decks are marked ready. No basic-land placeholder decks exist.</li>
              <li>Online matchmaking is live for engine-supported formats through the public queue. Wait as long as you like; after 45 seconds a practice game is offered while your queue entry stays open.</li>
              <li>Online Heirloom is not enabled yet because the engine does not enforce the $1.00 price cap. Heirloom practice uses Legacy rules, and the Play page says so.</li>
              <li>Decks with Universes Beyond cards are rejected in practice and excluded from online play unless you tick <strong className="text-fg">Allow Universes Beyond cards</strong>.</li>
            </ul>
          </GuideSection>

          <GuideSection title="2. What is Spotlight?">
            <p>
              The site leads with formats you can&apos;t easily find elsewhere. The weekly
              rotation is intentionally small — three slots — so players meet each other.
              The rest of the 165-format library stays available for browsing, private
              games and community votes.
            </p>
            <p>
              Heirloom is the <strong className="text-fg">house favourite</strong>: it rotates in
              at least every other week and has a fixed Heirloom Night on Thursdays at 19:00 UTC.
            </p>
          </GuideSection>

          <GuideSection title="3. Draft pick suggestions">
            <p>
              While you draft, a small panel names the suggested pick and a one-line reason —
              advice only, you always make the pick. Suggestions are on by default for new
              players and can be turned off in{" "}
              <strong className="text-fg">Settings → Play → Draft pick suggestions</strong>. They
              are <strong className="text-fg">always off in ranked drafts</strong>, even when the
              setting is on.
            </p>
          </GuideSection>

          <GuideSection title="4. Cards are free">
            <p>
              Every card is available to everyone from the first minute. There are no packs,
              wildcards, crafting currency or card-gating in the{" "}
              <Link to="/collection" className="font-medium text-ember-text underline decoration-ember/35 underline-offset-2 hover:text-amber-200">
                card library
              </Link>
              . A handle-and-password account is optional and only keeps your name for
              leaderboards; no email is needed.
            </p>
          </GuideSection>

          <GuideSection title="5. Universes Beyond">
            <p>
              This site plays without Universes Beyond cards by default. Practice and rooms
              check deck contents, and private rooms follow the host&apos;s setting. To opt in,
              tick <strong className="text-fg">Allow Universes Beyond cards</strong> on the Play
              page. It stays off until you choose it, and nothing widens silently.
            </p>
          </GuideSection>

          <GuideSection title="6. Share your result">
            <p>
              Use the <strong className="text-fg">Share a result</strong> panel on the Ranked page
              to generate a link with a preview card — paste it into Discord or a forum.
              Sharing works without an account.
            </p>
          </GuideSection>
        </div>

        <p className="max-w-3xl text-xs leading-5 text-fg-meta">
          Unofficial fan-made project, not affiliated with or endorsed by Wizards of the Coast.
          Magic: The Gathering is a trademark of Wizards of the Coast.{" "}
          <Link to="/play" className="font-medium text-ember-text underline decoration-ember/35 underline-offset-2 hover:text-amber-200">
            Back to Play
          </Link>
        </p>
      </div>
    </MenuShell>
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
    <MenuShell
      eyebrow="Phase Site"
      title="Card library"
      description="Every card is free for everyone from the first minute. No packs, no wildcards, no crafting currency and no cards locked behind an account."
      layout="stacked"
      contentWidthClass="max-w-[1180px]"
      compactTopPadding
    >
      <div className="flex w-full min-w-0 flex-col gap-4">
        <SiteNav />
        <MenuPanel className="min-w-0 p-4 sm:p-5">
          {data && (
            <p className="text-xs leading-5 text-fg-muted">
              {data.total} cards in {data.sets.length} sets · {data.note}
            </p>
          )}
          {error && (
            <p
              role="alert"
              className="rounded-[8px] border border-red-500/30 bg-red-950/30 p-3 text-sm text-red-200"
            >
              {error}
            </p>
          )}

          <div className="mt-2.5 flex flex-wrap items-center gap-2">
            <input
              type="search"
              aria-label="Search cards"
              placeholder="Search cards or set codes…"
              value={search}
              onChange={(event) => setSearch(event.target.value)}
              className="h-9 w-full min-w-0 rounded-[8px] border border-white/12 bg-slate-950/80 px-3 text-sm text-white outline-none transition-colors placeholder:text-fg-meta focus:border-white/25 sm:w-64"
            />
            <select
              aria-label="Rarity"
              value={rarity}
              onChange={(event) => setRarity(event.target.value)}
              className="h-9 rounded-[8px] border border-white/12 bg-slate-950/80 px-2.5 text-sm text-white outline-none focus:border-white/25"
            >
              <option value="all">All rarities</option>
              {rarities.map((r) => (
                <option key={r} value={r}>
                  {r}
                </option>
              ))}
            </select>
            <span className="text-xs tabular-nums text-fg-muted" data-testid="card-count">
              {visible.length} shown
            </span>
          </div>
        </MenuPanel>

        {data && (
          <ul className="grid min-w-0 grid-cols-1 gap-1.5 sm:grid-cols-2 lg:grid-cols-3">
            {visible.slice(0, 600).map((card) => (
              <li
                key={card.name}
                className="flex min-w-0 items-center justify-between gap-2 rounded-[9px] border border-hairline bg-slate-950/36 px-3 py-2 text-xs"
              >
                <span className="min-w-0 break-words">
                  <span className="text-fg">{card.name}</span>{" "}
                  <span className="text-fg-meta">
                    {card.rarity} · {card.sets.join(", ")}
                  </span>
                </span>
                <span className="shrink-0 rounded-badge border border-emerald-300/15 bg-emerald-400/10 px-1.5 py-0.5 text-[0.62rem] font-semibold uppercase tracking-wide text-emerald-300">
                  Free · all copies
                </span>
              </li>
            ))}
          </ul>
        )}
        {data && visible.length > 600 && (
          <p className="text-xs leading-5 text-fg-meta">
            Showing the first 600 of {visible.length} matches; narrow the search to see the rest.
          </p>
        )}
      </div>
    </MenuShell>
  );
}

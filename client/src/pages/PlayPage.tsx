import { useCallback, useEffect, useMemo, useState } from "react";
import { Link } from "react-router";

import { AccountPanel } from "../components/site/AccountPanel";
import { SiteNav } from "../components/site/SiteNav";
import {
  siteApi,
  SiteApiError,
  type PremadeDecksResponse,
  type QueueEntry,
  type SiteCatalogResponse,
  type SiteFormat,
  type SiteRotation,
  type SiteWeekSchedule,
} from "../services/siteClient";

type SourceTab = "spotlight" | "gatherling" | "usual" | "endstep";

const SOURCE_TABS: Array<{ id: SourceTab; label: string }> = [
  { id: "spotlight", label: "Spotlight" },
  { id: "gatherling", label: "Gatherling (150)" },
  { id: "usual", label: "Usual formats" },
  { id: "endstep", label: "Endstep originals" },
];

function messageOf(error: unknown): string {
  return error instanceof SiteApiError ? error.message : "Could not reach the site API. Try again in a moment.";
}

function inTab(format: SiteFormat, tab: SourceTab, staticQueueIds: string[]): boolean {
  switch (tab) {
    case "spotlight":
      return staticQueueIds.includes(format.id);
    case "gatherling":
      return format.source === "gatherling" || format.sources.includes("gatherling");
    case "usual":
      return format.sources.includes("usual");
    case "endstep":
      return format.source === "endstep" || format.sources.includes("endstep");
  }
}

function SlotCard({
  slot,
  format,
  busy,
  onInterest,
}: {
  slot: SiteWeekSchedule["slots"][number];
  format: SiteFormat | undefined;
  busy: boolean;
  onInterest: (formatId: string) => void;
}) {
  return (
    <li className="rounded-xl border border-slate-800 bg-slate-900/70 p-4">
      <div className="flex items-center justify-between gap-2">
        <h3 className="text-lg font-semibold text-white">{format?.name ?? slot.format_name ?? slot.format_id}</h3>
        {slot.floor && (
          <span className="rounded bg-emerald-400/15 px-2 py-0.5 text-[0.65rem] font-semibold uppercase tracking-wider text-emerald-300">
            Community floor
          </span>
        )}
      </div>
      <p className="mt-1 text-xs text-slate-400">{slot.reason}</p>
      <div className="mt-3 flex items-center justify-between gap-2 text-xs text-slate-400">
        <span>{slot.interest} interest vote{slot.interest === 1 ? "" : "s"}</span>
        <button
          type="button"
          onClick={() => onInterest(slot.format_id)}
          disabled={busy}
          className="rounded-md border border-slate-700 px-2 py-1 text-slate-200 hover:bg-slate-800 disabled:opacity-50"
        >
          Vote for {format?.name ?? slot.format_id}
        </button>
      </div>
    </li>
  );
}

export function PlayPage() {
  const [catalog, setCatalog] = useState<SiteCatalogResponse | null>(null);
  const [rotation, setRotation] = useState<SiteRotation | null>(null);
  const [selectedFormat, setSelectedFormat] = useState("standard");
  const [premades, setPremades] = useState<PremadeDecksResponse | null>(null);
  const [allowUniversesBeyond, setAllowUniversesBeyond] = useState(false);
  const [loading, setLoading] = useState(true);
  const [loadError, setLoadError] = useState<string | null>(null);

  const [tab, setTab] = useState<SourceTab>("spotlight");
  const [search, setSearch] = useState("");

  const [busyFormat, setBusyFormat] = useState<string | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);
  const [interestNote, setInterestNote] = useState<string | null>(null);
  const [entry, setEntry] = useState<QueueEntry | null>(null);
  const [joining, setJoining] = useState(false);

  const loadFailure = useCallback((error: unknown) => {
    setLoadError(messageOf(error));
    setLoading(false);
  }, []);

  const selectFormat = useCallback((formatId: string) => {
    setSelectedFormat(formatId);
    setPremades(null);
    setActionError(null);
    siteApi
      .premadeDecks(formatId)
      .then(setPremades)
      .catch(() => setPremades(null));
  }, []);

  useEffect(() => {
    let cancelled = false;
    Promise.all([siteApi.catalog(), siteApi.rotation(2), siteApi.premadeDecks("standard")])
      .then(([cat, rot, pre]) => {
        if (cancelled) return;
        setCatalog(cat);
        setRotation(rot);
        setPremades(pre);
        setLoading(false);
      })
      .catch((error: unknown) => {
        if (!cancelled) loadFailure(error);
      });
    return () => {
      cancelled = true;
    };
  }, [loadFailure]);

  // Poll the queue entry while waiting so a pairing shows up without a reload.
  const entryId = entry?.entry_id;
  const entryStatus = entry?.status;
  useEffect(() => {
    if (!entryId || entryStatus !== "waiting") return;
    const timer = window.setInterval(() => {
      siteApi
        .pollQueue(entryId)
        .then((next) => {
          if (next.status !== "waiting") setEntry(next);
        })
        .catch(() => {
          /* transient poll error: keep waiting */
        });
    }, 1500);
    return () => window.clearInterval(timer);
  }, [entryId, entryStatus]);

  const play = async (premadeId?: string) => {
    setActionError(null);
    setInterestNote(null);
    setJoining(true);
    try {
      const curated = premadeId ?? premades?.decks.find((deck) => !deck.fallback)?.id;
      const res = await siteApi.joinQueue({
        format_id: selectedFormat,
        universes_beyond: allowUniversesBeyond,
        ...(curated ? { deck: { kind: "premade" as const, premade_id: curated } } : {}),
      });
      setEntry(res);
    } catch (error) {
      setActionError(messageOf(error));
    } finally {
      setJoining(false);
    }
  };

  const vote = async (formatId: string) => {
    setBusyFormat(formatId);
    setInterestNote(null);
    setActionError(null);
    try {
      const res = await siteApi.interest(formatId);
      const name = catalog?.formats.find((format) => format.id === formatId)?.name ?? formatId;
      setInterestNote(
        res.meets_floor
          ? `${name} has ${res.count}/${res.floor_opt_ins} votes — it enters the rotation schedule for its season.`
          : `${name} has ${res.count}/${res.floor_opt_ins} votes this season. ${res.floor_opt_ins} puts it on the next season's rotation.`,
      );
      siteApi.rotation(2).then(setRotation).catch(() => undefined);
    } catch (error) {
      setActionError(messageOf(error));
    } finally {
      setBusyFormat(null);
    }
  };

  const selected = catalog?.formats.find((format) => format.id === selectedFormat);
  const visibleFormats = useMemo(() => {
    if (!catalog) return [];
    const needle = search.trim().toLowerCase();
    return catalog.formats.filter(
      (format) =>
        inTab(format, tab, catalog.static_queue_ids) &&
        (needle === "" ||
          format.name.toLowerCase().includes(needle) ||
          format.id.toLowerCase().includes(needle) ||
          format.description.toLowerCase().includes(needle)),
    );
  }, [catalog, search, tab]);

  const formatById = useCallback(
    (id: string) => catalog?.formats.find((format) => format.id === id),
    [catalog],
  );

  return (
    <div className="min-h-screen bg-slate-950 text-slate-100">
      <SiteNav />
      <main className="mx-auto max-w-6xl px-4 py-6">
        <section className="rounded-2xl border border-amber-400/20 bg-gradient-to-br from-slate-900 via-slate-900 to-amber-950/30 p-5">
          <p className="text-xs font-semibold uppercase tracking-[0.18em] text-amber-300">Play a queue</p>
          <h1 className="mt-1 text-2xl font-bold text-white sm:text-3xl">No deck building required.</h1>
          <p className="mt-2 max-w-3xl text-sm text-slate-300">
            Pick a format and press play: curated competitive loaner decks are ready for every Spotlight queue, and a legal loaner is
            generated for the rest. Build a deck later if you want. {catalog ? `${catalog.formats.length} formats are in the catalog, including ${catalog.gatherling_count} Gatherling community formats.` : ""}
          </p>

          {loading && <p className="mt-4 text-sm text-slate-400">Loading queues…</p>}
          {loadError && (
            <p role="alert" className="mt-4 rounded-md border border-red-500/30 bg-red-950/30 px-3 py-2 text-sm text-red-200">
              {loadError}
            </p>
          )}

          {!loading && !loadError && catalog && (
            <>
              <div className="mt-4 flex flex-wrap items-end gap-3">
                <label className="flex min-w-56 flex-1 flex-col text-xs text-slate-300">
                  Format
                  <select
                    aria-label="Format"
                    value={selectedFormat}
                    onChange={(event) => selectFormat(event.target.value)}
                    className="mt-1 rounded-md border border-slate-700 bg-slate-950 px-2 py-2 text-sm text-white"
                  >
                    {catalog.formats.map((format) => (
                      <option key={format.id} value={format.id} disabled={!format.queueable}>
                        {format.name}
                        {format.queueable ? "" : " (not queueable yet)"}
                      </option>
                    ))}
                  </select>
                </label>
                <label className="flex items-center gap-2 rounded-md border border-slate-700 bg-slate-950 px-3 py-2 text-xs text-slate-300">
                  <input
                    type="checkbox"
                    checked={allowUniversesBeyond}
                    onChange={(event) => setAllowUniversesBeyond(event.target.checked)}
                  />
                  Universes Beyond allowed (pairs only with the same choice)
                </label>
                <button
                  type="button"
                  onClick={() => play()}
                  disabled={joining || !selected?.queueable}
                  className="rounded-lg bg-amber-400 px-5 py-2.5 text-sm font-bold text-slate-950 hover:bg-amber-300 disabled:cursor-not-allowed disabled:opacity-50"
                >
                  {joining ? "Joining…" : "Play now — free loaner deck"}
                </button>
              </div>
              <p className="mt-2 text-xs text-slate-400">
                {selected?.queueable
                  ? `Playing ${selected.name}: ${selected.category}, ${selected.seats} seats. No deck needed.`
                  : `${selected?.name ?? "This format"} is cataloged but not queueable yet.`}
              </p>
              {actionError && (
                <p role="alert" className="mt-2 text-sm text-red-300">
                  {actionError}
                </p>
              )}
              {interestNote && <p className="mt-2 text-sm text-emerald-300">{interestNote}</p>}
              {entry && (
                <div data-testid="queue-status" className="mt-3 rounded-lg border border-slate-700 bg-slate-950/80 px-3 py-2 text-sm">
                  {entry.status === "waiting" && (
                    <>Waiting for an opponent in {formatById(entry.format_id)?.name ?? entry.format_id}… keep this tab open.</>
                  )}
                  {entry.status === "matched" && (
                    <>
                      Matched against <strong>{entry.opponent ?? "your opponent"}</strong> — table token{" "}
                      <code className="rounded bg-slate-800 px-1">{entry.match_token}</code>. Your deck was supplied for you
                      ({entry.deck_kind}).
                    </>
                  )}
                  {entry.status === "cancelled" && <>You left the queue.</>}
                  {entry.status === "waiting" && (
                    <button
                      type="button"
                      onClick={() => {
                        siteApi
                          .leaveQueue(entry.entry_id)
                          .then(() => setEntry({ ...entry, status: "cancelled" }))
                          .catch(() => undefined);
                      }}
                      className="ml-2 rounded border border-slate-700 px-2 py-0.5 text-xs text-slate-300 hover:bg-slate-800"
                    >
                      Leave queue
                    </button>
                  )}
                </div>
              )}
            </>
          )}
        </section>

        {!loading && !loadError && (
          <div className="mt-6 grid gap-6 lg:grid-cols-[2fr_1fr]">
            <div className="space-y-6">
              {rotation && (
                <section aria-label="Spotlight rotation">
                  <div className="flex flex-wrap items-baseline justify-between gap-2">
                    <h2 className="text-lg font-semibold text-white">This week's Spotlight</h2>
                    <span className="text-xs text-slate-400">
                      Rotates weekly on Monday 00:00 UTC · {rotation.floor_opt_ins} community votes put any format on the next schedule
                    </span>
                  </div>
                  <ul className="mt-3 grid gap-3 sm:grid-cols-3">
                    {rotation.current.slots.map((slot) => (
                      <SlotCard
                        key={slot.format_id}
                        slot={slot}
                        format={slot.format ?? formatById(slot.format_id)}
                        busy={busyFormat !== null}
                        onInterest={vote}
                      />
                    ))}
                  </ul>
                  {rotation.upcoming.length > 1 && (
                    <div className="mt-3 text-xs text-slate-400">
                      Next week:{" "}
                      {rotation.upcoming[1].slots
                        .map((slot) => slot.format_name ?? formatById(slot.format_id)?.name ?? slot.format_id)
                        .join(" · ")}
                    </div>
                  )}
                </section>
              )}

              {premades && (
                <section aria-label="Loaner decks">
                  <h2 className="text-lg font-semibold text-white">Ready-to-play decks for {selected?.name ?? selectedFormat}</h2>
                  <p className="text-xs text-slate-400">One click joins with a complete legal deck. No deck editor, no import.</p>
                  {premades.decks.length === 0 ? (
                    <p className="mt-2 rounded-lg border border-slate-800 bg-slate-900/60 p-3 text-sm text-slate-300">
                      No curated deck for this format yet — Play now supplies a 60-Mountain loaner whenever the format allows it.
                    </p>
                  ) : (
                    <ul className="mt-3 grid gap-3 sm:grid-cols-2">
                      {premades.decks.map((deck) => (
                        <li key={deck.id} className="rounded-xl border border-slate-800 bg-slate-900/60 p-3">
                          <div className="flex items-start justify-between gap-2">
                            <div>
                              <h3 className="font-semibold text-white">{deck.name}</h3>
                              <div className="text-xs text-slate-400">
                                {deck.difficulty} · {deck.archetype}
                                {deck.fallback ? " · generated loaner" : " · curated"}
                              </div>
                            </div>
                            <button
                              type="button"
                              onClick={() => play(deck.id)}
                              disabled={joining}
                              className="shrink-0 rounded-md bg-slate-100 px-2.5 py-1.5 text-xs font-semibold text-slate-950 hover:bg-white disabled:opacity-50"
                            >
                              Join with {deck.name}
                            </button>
                          </div>
                          <p className="mt-2 text-xs text-slate-300">{deck.plan}</p>
                          <p className="mt-1 text-[0.68rem] text-slate-500">
                            {deck.main.reduce((sum, item) => sum + item.count, 0)} main /{" "}
                            {deck.sideboard.reduce((sum, item) => sum + item.count, 0)} sideboard
                          </p>
                        </li>
                      ))}
                    </ul>
                  )}
                </section>
              )}

              {catalog && (
                <section aria-label="Format library">
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <h2 className="text-lg font-semibold text-white">Format library</h2>
                    <input
                      type="search"
                      aria-label="Search formats"
                      placeholder="Search formats…"
                      value={search}
                      onChange={(event) => setSearch(event.target.value)}
                      className="w-56 rounded-md border border-slate-700 bg-slate-950 px-3 py-1.5 text-sm text-white"
                    />
                  </div>
                  <div className="mt-2 flex flex-wrap gap-1" role="tablist" aria-label="Format source">
                    {SOURCE_TABS.map((item) => (
                      <button
                        key={item.id}
                        type="button"
                        role="tab"
                        aria-selected={tab === item.id}
                        onClick={() => setTab(item.id)}
                        className={`rounded-md px-2.5 py-1 text-xs ${
                          tab === item.id ? "bg-amber-400 font-semibold text-slate-950" : "bg-slate-900 text-slate-300 hover:bg-slate-800"
                        }`}
                      >
                        {item.label}
                      </button>
                    ))}
                    <span className="ml-auto self-center text-xs text-slate-400" data-testid="format-count">
                      {visibleFormats.length} shown
                    </span>
                  </div>
                  <ul className="mt-3 max-h-[32rem] space-y-1.5 overflow-auto pr-1">
                    {visibleFormats.map((format) => (
                      <li
                        key={format.id}
                        className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-slate-800/80 bg-slate-900/40 px-3 py-2"
                      >
                        <div className="min-w-0">
                          <div className="text-sm font-medium text-white">{format.name}</div>
                          <div className="truncate text-xs text-slate-400">
                            {format.category} · {format.seats} seats · {format.description}
                          </div>
                        </div>
                        <button
                          type="button"
                          disabled={!format.queueable}
                          onClick={() => {
                            selectFormat(format.id);
                            window.scrollTo({ top: 0, behavior: "smooth" });
                          }}
                          className="shrink-0 rounded-md border border-slate-700 px-2 py-1 text-xs text-slate-200 hover:bg-slate-800 disabled:cursor-not-allowed disabled:opacity-40"
                        >
                          {format.queueable ? "Choose" : "Not queueable yet"}
                        </button>
                      </li>
                    ))}
                  </ul>
                </section>
              )}
            </div>

            <aside className="space-y-4">
              <AccountPanel />
              <section className="rounded-xl border border-slate-800 bg-slate-900/50 p-4 text-sm">
                <h2 className="font-semibold text-white">New here?</h2>
                <ol className="mt-2 list-decimal space-y-1 pl-5 text-xs text-slate-300">
                  <li>Press <strong>Play now</strong> with any format — a loaner deck is supplied.</li>
                  <li>In a draft, the pick guide scores each card for your picks; turn it off in Settings if you prefer.</li>
                  <li>Hints are always off in ranked drafts.</li>
                  <li>Create an account only if you want a collection, quests, and ranked.</li>
                </ol>
                <Link to="/tutorial" className="mt-3 inline-block text-xs font-semibold text-amber-300 underline">
                  Open the new-player tutorial
                </Link>
              </section>
            </aside>
          </div>
        )}
      </main>
    </div>
  );
}

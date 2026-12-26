import { useCallback, useEffect, useMemo, useState } from "react";
import { Link, useNavigate } from "react-router";

import { AccountPanel } from "../components/site/AccountPanel";
import { SiteNav } from "../components/site/SiteNav";
import { FORMAT_DEFAULTS, useMultiplayerStore } from "../stores/multiplayerStore";
import { usePreferencesStore } from "../stores/preferencesStore";
import { useQueueStore } from "../stores/queueStore";
import { DEFAULT_MULTIPLAYER_SERVER_URL } from "../config/multiplayerServer";
import { launchAiGame } from "../services/aiGameLaunch";
import {
  loanerAiLaunch,
  onlineGameFormat,
  practiceGameFormat,
  saveLoanerAsActiveDeck,
} from "../services/loanerLaunch";
import {
  deckHasUniversesBeyond,
  loadUniversesBeyondCards,
  withUniversesBeyondPolicy,
} from "../services/universesBeyond";
import {
  siteApi,
  SiteApiError,
  type PremadeDeck,
  type PremadeDecksResponse,
  type SiteCatalogResponse,
  type SiteRotation,
  type SiteWeekSchedule,
} from "../services/siteClient";

type SourceTab = "spotlight" | "gatherling" | "usual" | "endstep";

const SOURCE_TABS: Array<{ id: SourceTab; label: string }> = [
  { id: "spotlight", label: "Spotlight" },
  { id: "gatherling", label: "Gatherling (150)" },
  { id: "usual", label: "More formats" },
  { id: "endstep", label: "Endstep originals" },
];

function messageOf(error: unknown): string {
  return error instanceof SiteApiError
    ? error.message
    : "Could not reach the site API. Try again in a moment.";
}

function inTab(format: SiteCatalogResponse["formats"][number], tab: SourceTab): boolean {
  switch (tab) {
    case "spotlight":
      return format.ready === true;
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
  onSelect,
}: {
  slot: SiteWeekSchedule["slots"][number];
  format: SiteCatalogResponse["formats"][number] | undefined;
  busy: boolean;
  onInterest: (formatId: string) => void;
  onSelect: (formatId: string) => void;
}) {
  const house = slot.reason.toLowerCase().includes("house favourite");
  return (
    <li className="rounded-xl border border-slate-800 bg-slate-900/70 p-4">
      <div className="flex items-center justify-between gap-2">
        <h3 className="text-lg font-semibold text-white">
          {format?.name ?? slot.format_name ?? slot.format_id}
        </h3>
        {house ? (
          <span className="rounded bg-amber-400/20 px-2 py-0.5 text-[0.65rem] font-semibold uppercase tracking-wider text-amber-200">
            House favourite
          </span>
        ) : slot.floor ? (
          <span className="rounded bg-emerald-400/15 px-2 py-0.5 text-[0.65rem] font-semibold uppercase tracking-wider text-emerald-300">
            Community floor
          </span>
        ) : null}
      </div>
      <p className="mt-1 text-xs text-slate-400">{slot.reason}</p>
      <div className="mt-3 flex flex-wrap items-center justify-between gap-2 text-xs text-slate-400">
        <span>
          {slot.interest} interest vote{slot.interest === 1 ? "" : "s"}
        </span>
        <span className="flex gap-1">
          <button
            type="button"
            onClick={() => onSelect(slot.format_id)}
            className="rounded-md border border-slate-700 px-2 py-1 text-slate-200 hover:bg-slate-800"
          >
            Play {format?.name ?? slot.format_id}
          </button>
          <button
            type="button"
            onClick={() => onInterest(slot.format_id)}
            disabled={busy}
            className="rounded-md border border-slate-700 px-2 py-1 text-slate-300 hover:bg-slate-800 disabled:opacity-50"
          >
            Vote
          </button>
        </span>
      </div>
    </li>
  );
}

export function PlayPage() {
  const navigate = useNavigate();
  const [catalog, setCatalog] = useState<SiteCatalogResponse | null>(null);
  const [rotation, setRotation] = useState<SiteRotation | null>(null);
  const [selectedFormat, setSelectedFormat] = useState("heirloom");
  const [premades, setPremades] = useState<PremadeDecksResponse | null>(null);
  const [loading, setLoading] = useState(true);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);
  const [actionNote, setActionNote] = useState<string | null>(null);
  const [busyFormat, setBusyFormat] = useState<string | null>(null);
  const [joining, setJoining] = useState(false);
  const [botOffer, setBotOffer] = useState(false);

  const [tab, setTab] = useState<SourceTab>("spotlight");
  const [search, setSearch] = useState("");

  const queueStatus = useQueueStore((s) => s.status);
  const queueFormat = useQueueStore((s) => s.format);
  const queueLeave = useQueueStore((s) => s.leave);
  const ubBanned = usePreferencesStore((s) => s.universesBeyondBanned);
  const setUbBanned = usePreferencesStore((s) => s.setUniversesBeyondBanned);

  // If nobody joins within ~45 seconds, offer a practice game while keeping
  // the queue entry open. The offer never auto-cancels the queue.
  useEffect(() => {
    if (queueStatus !== "queued") {
      setBotOffer(false);
      return;
    }
    const timer = window.setTimeout(() => setBotOffer(true), 45_000);
    return () => window.clearTimeout(timer);
  }, [queueStatus]);

  const selectFormat = useCallback((formatId: string) => {
    setSelectedFormat(formatId);
    setPremades(null);
    setActionError(null);
    setActionNote(null);
    siteApi
      .premadeDecks(formatId)
      .then(setPremades)
      .catch(() => setPremades(null));
  }, []);

  useEffect(() => {
    let cancelled = false;
    Promise.all([
      siteApi.catalog(),
      siteApi.rotation(2),
      siteApi.premadeDecks("heirloom"),
    ])
      .then(([cat, rot, pre]) => {
        if (cancelled) return;
        setCatalog(cat);
        setRotation(rot);
        setPremades(pre);
        setLoading(false);
      })
      .catch((error: unknown) => {
        if (cancelled) return;
        setLoadError(messageOf(error));
        setLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, []);

  const startingDeck = useCallback(
    (formatId: string, pre: PremadeDecksResponse | null, deckId?: string): PremadeDeck | null => {
      if (!pre || pre.format_id !== formatId) return null;
      return pre.decks.find((d) => d.id === deckId) ?? pre.decks[0] ?? null;
    },
    [],
  );

  const launchPractice = useCallback(
    (formatId: string, deck: PremadeDeck, keepQueue = false) => {
      setActionError(null);
      if (!keepQueue) queueLeave();
      const practiceFormat = practiceGameFormat(formatId);
      const launch = loanerAiLaunch(deck, practiceFormat);
      const baseConfig = FORMAT_DEFAULTS[launch.formatConfigKey] ?? FORMAT_DEFAULTS.Legacy;
      // Non-UB is the instance default; the Allow Universes Beyond opt-in
      // carries into practice as well as rooms.
      const formatConfig = withUniversesBeyondPolicy(
        baseConfig,
        usePreferencesStore.getState().universesBeyondBanned,
      );
      launchAiGame(navigate, {
        formatConfig: { ...formatConfig, max_players: 2 },
        resume: {
          difficulty: "Easy",
          aiSeats: [{ difficulty: "Easy", deckId: null, deckName: null }],
        },
        query: launch.query,
        launchDeck: launch.launchDeck,
      });
      setActionNote(
        onlineGameFormat(formatId)
          ? `Starting a practice game with ${deck.name}.`
          : "Heirloom practice uses Legacy rules for now: the engine does not enforce the Heirloom price cap yet. Online Heirloom is not enabled.",
      );
    },
    [navigate, queueLeave],
  );

  const launchOnline = useCallback(
    async (formatId: string, deck: PremadeDeck | null, forceAnyOpponent = false) => {
      const online = onlineGameFormat(formatId);
      if (!online) {
        setActionError(
          "Online play for this format is not wired to the game engine yet. Practice vs AI is available.",
        );
        return;
      }
      if (!deck) {
        setActionError("No curated loaner deck loaded for this format.");
        return;
      }
      setJoining(true);
      setActionError(null);
      setActionNote(null);
      try {
        const store = useMultiplayerStore.getState();
        const origin = store.hostingServer ?? DEFAULT_MULTIPLAYER_SERVER_URL;
        if (!origin) {
          setActionError("No multiplayer server is configured for this build.");
          return;
        }
        const ubNames = await loadUniversesBeyondCards();
        const deckHasUb = deckHasUniversesBeyond(deck, ubNames);
        const wantsClean = forceAnyOpponent
          ? false
          : usePreferencesStore.getState().universesBeyondBanned;
        if (wantsClean && deckHasUb) {
          setActionError(
            `${deck.name} contains a Universes Beyond card. Pick a UB-free loaner or tick "Allow Universes Beyond cards".`,
          );
          return;
        }
        const onlyFaceNoUb = wantsClean && !deckHasUb;
        saveLoanerAsActiveDeck(deck);
        const ok = await useQueueStore.getState().join(online, origin, {
          onlyFaceNoUb,
          deckHasUb,
        });
        if (ok) {
          setActionNote(
            onlyFaceNoUb
              ? `Searching for a ${online} opponent whose deck has no Universes Beyond cards, with ${deck.name}. Tick "Allow Universes Beyond cards" to meet any opponent.`
              : `Searching for a ${online} opponent with ${deck.name}. A Play button appears the moment a match is ready; you can practice vs AI while waiting.`,
          );
        } else {
          setActionError("Could not join the online queue. Check your connection and try again.");
        }
      } catch (error) {
        setActionError(error instanceof Error ? error.message : "Could not join the queue.");
      } finally {
        setJoining(false);
      }
    },
    [],
  );

  const quickMatch = useCallback(async () => {
    setActionError(null);
    setActionNote(null);
    setBusyFormat("quick");
    try {
      const excluded = (catalog?.formats ?? [])
        .filter((f) => !onlineGameFormat(f.id))
        .map((f) => f.id);
      const quick = await siteApi.quickMatch(excluded);
      const rec = quick.recommended;
      setSelectedFormat(rec.format_id);
      const pre = await siteApi.premadeDecks(rec.format_id);
      setPremades(pre);
      const deck = pre.decks[0] ?? null;
      setActionNote(`Quick Match picked ${rec.name}: ${rec.reason}.`);
      if (onlineGameFormat(rec.format_id)) {
        await launchOnline(rec.format_id, deck);
      } else if (deck) {
        launchPractice(rec.format_id, deck);
      }
    } catch (error) {
      setActionError(messageOf(error));
    } finally {
      setBusyFormat(null);
    }
  }, [catalog, launchOnline, launchPractice]);

  const vote = async (formatId: string) => {
    setBusyFormat(formatId);
    setActionNote(null);
    setActionError(null);
    try {
      const res = await siteApi.interest(formatId);
      const name = catalog?.formats.find((format) => format.id === formatId)?.name ?? formatId;
      setActionNote(
        res.meets_floor
          ? `${name} has ${res.count}/${res.floor_opt_ins} votes — it clears the community floor for its season.`
          : `${name} has ${res.count}/${res.floor_opt_ins} votes this season. ${res.floor_opt_ins} puts it on the next rotation ballot.`,
      );
      siteApi.rotation(2).then(setRotation).catch(() => undefined);
    } catch (error) {
      setActionError(messageOf(error));
    } finally {
      setBusyFormat(null);
    }
  };

  const selected = catalog?.formats.find((format) => format.id === selectedFormat);
  const selectedOnline = onlineGameFormat(selectedFormat);
  const selectedReady = selected?.ready === true;
  const minDecks = catalog?.min_curated_decks ?? 4;
  const firstDeck = startingDeck(selectedFormat, premades);
  const visibleFormats = useMemo(() => {
    if (!catalog) return [];
    const needle = search.trim().toLowerCase();
    return catalog.formats.filter(
      (format) =>
        inTab(format, tab) &&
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
          <p className="text-xs font-semibold uppercase tracking-[0.18em] text-amber-300">
            The place to play formats you can&apos;t find elsewhere
          </p>
          <h1 className="mt-1 text-2xl font-bold text-white sm:text-3xl">
            Heirloom is the house format. No deck building required.
          </h1>
          <p className="mt-2 max-w-3xl text-sm text-slate-300">
            Every ready format has at least {minDecks} real curated loaner decks — no basic-land
            placeholders. Online play uses real matchmaking; practice vs AI starts a full game
            immediately.{" "}
            {catalog
              ? `${catalog.formats.length} formats in the library, including ${catalog.gatherling_count} Gatherling community formats.`
              : ""}
          </p>

          {loading && <p className="mt-4 text-sm text-slate-400">Loading queues…</p>}
          {loadError && (
            <p
              role="alert"
              className="mt-4 rounded-md border border-red-500/30 bg-red-950/30 px-3 py-2 text-sm text-red-200"
            >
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
                      <option key={format.id} value={format.id}>
                        {format.name}
                        {format.ready
                          ? ` — ready (${format.curated_decks ?? 0} decks)`
                          : " — library only"}
                      </option>
                    ))}
                  </select>
                </label>
                <button
                  type="button"
                  onClick={() => void quickMatch()}
                  disabled={busyFormat !== null || joining}
                  className="rounded-lg border border-amber-300/40 bg-amber-400/10 px-4 py-2.5 text-sm font-semibold text-amber-200 hover:bg-amber-400/20 disabled:opacity-50"
                >
                  {busyFormat === "quick" ? "Finding a format…" : "Quick Match"}
                </button>
                {selectedReady && selectedOnline && (
                  <button
                    type="button"
                    onClick={() => firstDeck && void launchOnline(selectedFormat, firstDeck)}
                    disabled={joining || !firstDeck}
                    className="rounded-lg bg-amber-400 px-5 py-2.5 text-sm font-bold text-slate-950 hover:bg-amber-300 disabled:cursor-not-allowed disabled:opacity-50"
                  >
                    {joining ? "Joining online…" : "Play online — free loaner deck"}
                  </button>
                )}
                {selectedReady && firstDeck && (
                  <button
                    type="button"
                    onClick={() => launchPractice(selectedFormat, firstDeck)}
                    disabled={joining}
                    className="rounded-lg border border-slate-600 px-4 py-2.5 text-sm font-semibold text-slate-100 hover:bg-slate-800 disabled:opacity-50"
                  >
                    {selectedOnline ? "Practice vs AI" : "Play now — practice vs AI"}
                  </button>
                )}
              </div>
              <label className="mt-3 flex cursor-pointer items-start gap-2 rounded-lg border border-slate-800 bg-slate-950/50 px-3 py-2">
                <input
                  type="checkbox"
                  checked={!ubBanned}
                  onChange={(event) => setUbBanned(!event.target.checked)}
                  aria-label="Allow Universes Beyond cards"
                  className="mt-0.5 h-4 w-4 shrink-0 cursor-pointer accent-amber-400"
                />
                <span className="flex flex-col text-xs">
                  <span className="text-slate-200">Allow Universes Beyond cards</span>
                  <span className="text-slate-500">
                    Off by default — only face decks without Universes Beyond cards. Public queue
                    pairs on deck contents, not a separate queue; private rooms use the host&apos;s
                    setting.
                  </span>
                </span>
              </label>
              <p className="mt-2 text-xs text-slate-400">
                {!selected
                  ? ""
                  : !selectedReady
                    ? `${selected.name} is in the library with ${selected.curated_decks ?? 0}/${minDecks} curated decks. It is not featured, queued or Play-now enabled until it has ${minDecks} real decks.`
                    : selectedOnline
                      ? `${selected.name}: online queue + AI practice, ${selected.curated_decks} curated loaners.`
                      : `${selected.name}: ${selected.curated_decks} curated loaners. Online is not enabled for this format in the engine yet — practice uses Legacy rules until Heirloom price caps are enforced.`}
              </p>
              {actionError && (
                <p role="alert" className="mt-2 text-sm text-red-300">
                  {actionError}
                </p>
              )}
              {actionNote && (
                <p className="mt-2 text-sm text-emerald-300" data-testid="action-note">
                  {actionNote}
                </p>
              )}
              {queueStatus === "queued" && queueFormat && (
                <div
                  data-testid="queue-status"
                  className="mt-3 flex flex-wrap items-center gap-2 rounded-lg border border-slate-700 bg-slate-950/80 px-3 py-2 text-sm"
                >
                  <span>
                    Searching online in <strong>{queueFormat}</strong>… keep this tab open. A
                    Play prompt appears when an opponent is ready.
                    {botOffer ? " No opponent after 45s — play a bot game now; your queue stays open." : ""}
                  </span>
                  {firstDeck && (
                    <button
                      type="button"
                      onClick={() => launchPractice(selectedFormat, firstDeck, true)}
                      className={
                        botOffer
                          ? "rounded border border-amber-400/50 bg-amber-400/15 px-2 py-0.5 text-xs font-semibold text-amber-200 hover:bg-amber-400/25"
                          : "rounded border border-slate-700 px-2 py-0.5 text-xs text-slate-200 hover:bg-slate-800"
                      }
                    >
                      {botOffer ? "Play a bot game now (queue stays open)" : "Practice vs AI while waiting"}
                    </button>
                  )}
                  {botOffer && ubBanned && useQueueStore.getState().onlyFaceNoUb && firstDeck && (
                    <button
                      type="button"
                      onClick={() => {
                        queueLeave();
                        void launchOnline(selectedFormat, firstDeck, true);
                      }}
                      className="rounded border border-sky-400/50 bg-sky-400/10 px-2 py-0.5 text-xs text-sky-200 hover:bg-sky-400/20"
                    >
                      Widen search to any deck
                    </button>
                  )}
                  <button
                    type="button"
                    onClick={queueLeave}
                    className="rounded border border-slate-700 px-2 py-0.5 text-xs text-slate-300 hover:bg-slate-800"
                  >
                    Leave queue
                  </button>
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
                    <h2 className="text-lg font-semibold text-white">This week&apos;s Spotlight</h2>
                    <span className="text-xs text-slate-400">
                      House favourite {rotation.house_format_id ?? "heirloom"} guaranteed every
                      other week · Heirloom Night {rotation.heirloom_night?.weekday ?? "Thursday"}{" "}
                      {rotation.heirloom_night?.time_utc ?? "19:00"} UTC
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
                        onSelect={selectFormat}
                      />
                    ))}
                  </ul>
                  {rotation.upcoming.length > 1 && (
                    <div className="mt-3 text-xs text-slate-400">
                      Next week:{" "}
                      {rotation.upcoming[1].slots
                        .map(
                          (slot) =>
                            slot.format_name ??
                            formatById(slot.format_id)?.name ??
                            slot.format_id,
                        )
                        .join(" · ")}
                    </div>
                  )}
                </section>
              )}

              {premades && selectedReady && (
                <section aria-label="Loaner decks">
                  <h2 className="text-lg font-semibold text-white">
                    Ready-to-play decks for {selected?.name ?? selectedFormat}
                  </h2>
                  <p className="text-xs text-slate-400">
                    {premades.decks.length} curated, legal loaner decks. Online play saves the
                    chosen deck as your active deck automatically; no deck editor or import.
                  </p>
                  <ul className="mt-3 grid gap-3 sm:grid-cols-2">
                    {premades.decks.map((deck) => (
                      <li
                        key={deck.id}
                        className="rounded-xl border border-slate-800 bg-slate-900/60 p-3"
                      >
                        <div className="flex items-start justify-between gap-2">
                          <div>
                            <h3 className="font-semibold text-white">{deck.name}</h3>
                            <div className="text-xs text-slate-400">
                              {deck.difficulty} · {deck.archetype} · curated
                            </div>
                          </div>
                          <div className="flex shrink-0 flex-col gap-1">
                            {selectedOnline && (
                              <button
                                type="button"
                                onClick={() => void launchOnline(selectedFormat, deck)}
                                disabled={joining}
                                className="rounded-md bg-slate-100 px-2.5 py-1.5 text-xs font-semibold text-slate-950 hover:bg-white disabled:opacity-50"
                              >
                                Play online
                              </button>
                            )}
                            <button
                              type="button"
                              onClick={() => launchPractice(selectedFormat, deck)}
                              className="rounded-md border border-slate-600 px-2.5 py-1.5 text-xs font-semibold text-slate-200 hover:bg-slate-800"
                            >
                              Practice vs AI
                            </button>
                          </div>
                        </div>
                        <p className="mt-2 text-xs text-slate-300">{deck.plan}</p>
                        <p className="mt-1 text-[0.68rem] text-slate-500">
                          {deck.main.reduce((sum, item) => sum + item.count, 0)} main /{" "}
                          {(deck.sideboard ?? []).reduce((sum, item) => sum + item.count, 0)}{" "}
                          sideboard
                        </p>
                      </li>
                    ))}
                  </ul>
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
                  <p className="mt-1 text-xs text-slate-400">
                    {catalog.formats.filter((f) => f.ready).length} featured / ready ·{" "}
                    {catalog.formats.filter((f) => !f.ready).length} library-only (private games
                    and voting; no Play-now button until {minDecks} curated decks land).
                  </p>
                  <div
                    className="mt-2 flex flex-wrap gap-1"
                    role="tablist"
                    aria-label="Format source"
                  >
                    {SOURCE_TABS.map((item) => (
                      <button
                        key={item.id}
                        type="button"
                        role="tab"
                        aria-selected={tab === item.id}
                        onClick={() => setTab(item.id)}
                        className={`rounded-md px-2.5 py-1 text-xs ${
                          tab === item.id
                            ? "bg-amber-400 font-semibold text-slate-950"
                            : "bg-slate-900 text-slate-300 hover:bg-slate-800"
                        }`}
                      >
                        {item.label}
                      </button>
                    ))}
                    <span
                      className="ml-auto self-center text-xs text-slate-400"
                      data-testid="format-count"
                    >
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
                          <div className="text-sm font-medium text-white">
                            {format.name}
                            {format.ready ? (
                              <span className="ml-2 rounded bg-emerald-400/10 px-1.5 py-0.5 text-[0.6rem] font-semibold uppercase tracking-wide text-emerald-300">
                                Ready · {format.curated_decks} decks
                              </span>
                            ) : (
                              <span className="ml-2 rounded bg-slate-700/60 px-1.5 py-0.5 text-[0.6rem] font-semibold uppercase tracking-wide text-slate-400">
                                Library · {format.curated_decks ?? 0}/{minDecks}
                              </span>
                            )}
                          </div>
                          <div className="truncate text-xs text-slate-400">
                            {format.category} · {format.seats} seats · {format.description}
                          </div>
                        </div>
                        <button
                          type="button"
                          onClick={() => {
                            selectFormat(format.id);
                            window.scrollTo({ top: 0, behavior: "smooth" });
                          }}
                          className="shrink-0 rounded-md border border-slate-700 px-2 py-1 text-xs text-slate-200 hover:bg-slate-800"
                        >
                          {format.ready ? "Choose" : "View"}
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
                  <li>Pick a ready format, or press Quick Match.</li>
                  <li>Press Play — a curated loaner deck is supplied automatically.</li>
                  <li>No opponent? Practice vs AI while the queue keeps searching.</li>
                  <li>Every card is free; no packs, wildcards or crafting currency gate play.</li>
                  <li>In a draft, the pick guide is on by default and always off in ranked.</li>
                </ol>
                <Link
                  to="/tutorial"
                  className="mt-3 inline-block text-xs font-semibold text-amber-300 underline"
                >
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

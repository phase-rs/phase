import { useCallback, useEffect, useMemo, useState } from "react";
import { Link, useNavigate } from "react-router";

import { MenuPanel, MenuShell } from "../components/menu/MenuShell";
import { menuButtonClass } from "../components/menu/buttonStyles";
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
  const name = format?.name ?? slot.format_name ?? slot.format_id;
  return (
    <li className="flex min-w-0 flex-col rounded-[10px] border border-hairline bg-slate-950/48 p-3.5">
      <div className="flex flex-wrap items-start justify-between gap-1.5">
        <h3 className="min-w-0 break-words text-sm font-semibold leading-5 text-fg">{name}</h3>
        {house ? (
          <span className="shrink-0 rounded-badge border border-ember-soft/25 bg-ember/[0.12] px-2 py-0.5 text-[0.62rem] font-semibold uppercase tracking-wider text-ember-text">
            House favourite
          </span>
        ) : slot.floor ? (
          <span className="shrink-0 rounded-badge border border-emerald-300/20 bg-emerald-400/10 px-2 py-0.5 text-[0.62rem] font-semibold uppercase tracking-wider text-emerald-300">
            Community floor
          </span>
        ) : null}
      </div>
      <p className="mt-1.5 break-words text-xs leading-5 text-fg-muted">{slot.reason}</p>
      <div className="mt-3 flex flex-1 flex-wrap items-end justify-between gap-2">
        <span className="text-xs tabular-nums text-fg-meta">
          {slot.interest} vote{slot.interest === 1 ? "" : "s"}
        </span>
        <span className="flex flex-wrap gap-1.5">
          <button
            type="button"
            onClick={() => onSelect(slot.format_id)}
            className={menuButtonClass({ tone: "amber", size: "xs" })}
          >
            Play {name}
          </button>
          <button
            type="button"
            onClick={() => onInterest(slot.format_id)}
            disabled={busy}
            className={menuButtonClass({ tone: "neutral", size: "xs" })}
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
  const hostingServer = useMultiplayerStore((s) => s.hostingServer);
  const queueEnabled = useMultiplayerStore(
    (s) =>
      s.sourceStatus.get(s.hostingServer ?? DEFAULT_MULTIPLAYER_SERVER_URL)?.serverInfo
        ?.queueEnabled === true,
  );
  const queueOrigin = hostingServer ?? DEFAULT_MULTIPLAYER_SERVER_URL;

  // Ask the configured multiplayer server for its handshake so the page knows
  // whether it advertises a queue; tests and lobby-only servers simply skip it.
  useEffect(() => {
    if (!queueOrigin) return;
    const ensure = useMultiplayerStore.getState().ensureSubscriptionSocket;
    if (typeof ensure !== "function") return;
    let cancelled = false;
    void ensure(queueOrigin)?.catch(() => {
      if (!cancelled) return;
    });
    return () => {
      cancelled = true;
    };
  }, [queueOrigin]);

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
    async (formatId: string, deck: PremadeDeck, keepQueue = false) => {
      setActionError(null);
      if (!keepQueue) queueLeave();
      try {
        const ubNames = await loadUniversesBeyondCards();
        if (usePreferencesStore.getState().universesBeyondBanned && deckHasUniversesBeyond(deck, ubNames)) {
          setActionError(
            `${deck.name} contains a Universes Beyond card. Pick a UB-free loaner or tick "Allow Universes Beyond cards".`,
          );
          return false;
        }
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
        return true;
      } catch (error) {
        setActionError(error instanceof Error ? error.message : "Could not start a practice game.");
        return false;
      }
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
        return false;
      }
      if (!deck) {
        setActionError("No curated loaner deck loaded for this format.");
        return false;
      }
      setJoining(true);
      setActionError(null);
      setActionNote(null);
      try {
        const store = useMultiplayerStore.getState();
        const origin = store.hostingServer ?? DEFAULT_MULTIPLAYER_SERVER_URL;
        if (!origin) {
          setActionError("No multiplayer server is configured for this build.");
          return false;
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
          return false;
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
          return true;
        }
        setActionError("Could not join the online queue. Check your connection and try again.");
        return false;
      } catch (error) {
        setActionError(error instanceof Error ? error.message : "Could not join the queue.");
        return false;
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
      const excluded = queueEnabled
        ? (catalog?.formats ?? [])
            .filter((format) => onlineGameFormat(format.id) === null)
            .map((format) => format.id)
        : [];
      const quick = await siteApi.quickMatch(excluded);
      const rec = quick.recommended;
      setSelectedFormat(rec.format_id);
      const pre = await siteApi.premadeDecks(rec.format_id);
      setPremades(pre);
      const deck = pre.decks[0] ?? null;
      if (!deck) return;
      const online = onlineGameFormat(rec.format_id);
      if (queueEnabled && online) {
        const started = await launchOnline(rec.format_id, deck);
        if (started) {
          setActionNote(
            `Quick Match picked ${rec.name}: ${rec.reason}. Joining the ${online} queue with ${deck.name}.`,
          );
        }
      } else {
        const started = await launchPractice(rec.format_id, deck);
        if (started) {
          setActionNote(`Quick Match picked ${rec.name}: ${rec.reason}. Starting a practice game vs AI.`);
        }
      }
    } catch (error) {
      setActionError(messageOf(error));
    } finally {
      setBusyFormat(null);
    }
  }, [catalog, launchOnline, launchPractice, queueEnabled]);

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
  const onlineReady = queueEnabled && selectedReady && selectedOnline !== null && firstDeck !== null;
  const queueSummary = queueEnabled
    ? "Quick Match picks a ready format and joins the online queue with a free loaner; Practice vs AI starts instantly."
    : "Quick Match picks a ready format and starts a practice game vs AI on this server.";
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
    <MenuShell
      eyebrow="The place to play formats you can't find elsewhere"
      title="Heirloom is the house format. No deck building required."
      description={
        catalog
          ? `Every ready format has at least ${minDecks} curated loaner decks. ${queueSummary} ${catalog.formats.length} formats in the library, including ${catalog.gatherling_count} Gatherling community formats.`
          : `Every ready format has curated loaner decks, free cards and no deck building. ${queueSummary}`
      }
      layout="stacked"
      compactTopPadding
    >
      <div className="flex w-full min-w-0 flex-col gap-5">
        <SiteNav />
        <MenuPanel className="min-w-0 p-4 sm:p-5">
          {loading && <p className="text-sm text-fg-muted">Loading queues…</p>}
          {loadError && (
            <p
              role="alert"
              className="rounded-[8px] border border-red-500/30 bg-red-950/30 px-3 py-2 text-sm text-red-200"
            >
              {loadError}
            </p>
          )}

          {!loading && !loadError && catalog && (
            <>
              <div className="flex flex-wrap items-end gap-2.5">
                <label className="flex w-full min-w-0 flex-col text-xs text-fg-muted sm:max-w-sm sm:flex-1">
                  Format
                  <select
                    aria-label="Format"
                    value={selectedFormat}
                    onChange={(event) => selectFormat(event.target.value)}
                    className="mt-1.5 h-10 w-full min-w-0 rounded-[8px] border border-white/12 bg-slate-950/80 px-3 text-sm text-white outline-none transition-colors focus:border-white/25"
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
                  className={menuButtonClass({ tone: "amber", size: "sm", disabled: busyFormat !== null || joining })}
                >
                  {busyFormat === "quick" ? "Finding a format…" : "Quick Match"}
                </button>
                {selectedReady && firstDeck && (
                  <div className="flex flex-wrap items-center gap-2">
                    {onlineReady && (
                      <button
                        type="button"
                        onClick={() => void launchOnline(selectedFormat, firstDeck)}
                        disabled={joining}
                        className="inline-flex min-h-11 items-center justify-center rounded-[9px] border border-amber-300/30 bg-amber-400 px-4 py-2 text-sm font-bold text-slate-950 transition-colors hover:bg-amber-300 disabled:cursor-not-allowed disabled:opacity-50"
                      >
                        {joining ? "Joining queue…" : "Play online — free loaner deck"}
                      </button>
                    )}
                    <button
                      type="button"
                      onClick={() => void launchPractice(selectedFormat, firstDeck)}
                      disabled={joining}
                      className={
                        onlineReady
                          ? menuButtonClass({ tone: "neutral", size: "md" })
                          : "inline-flex min-h-11 items-center justify-center rounded-[9px] border border-amber-300/30 bg-amber-400 px-4 py-2 text-sm font-bold text-slate-950 transition-colors hover:bg-amber-300 disabled:cursor-not-allowed disabled:opacity-50"
                      }
                    >
                      {onlineReady ? "Practice vs AI" : "Play now — free loaner deck (vs AI)"}
                    </button>
                  </div>
                )}
              </div>
              <div className="mt-3 flex flex-wrap items-start gap-3">
                <label className="flex min-w-0 flex-1 cursor-pointer items-start gap-2.5 rounded-[9px] border border-hairline bg-black/22 px-3 py-2.5">
                  <input
                    type="checkbox"
                    checked={!ubBanned}
                    onChange={(event) => setUbBanned(!event.target.checked)}
                    aria-label="Allow Universes Beyond cards"
                    className="mt-0.5 h-4 w-4 shrink-0 cursor-pointer accent-amber-400"
                  />
                  <span className="flex min-w-0 flex-col text-xs">
                    <span className="font-medium text-fg">Allow Universes Beyond cards</span>
                    <span className="mt-0.5 leading-5 text-fg-muted">
                      Off by default — decks with Universes Beyond cards are rejected in practice and
                      rooms. Private rooms follow the host&apos;s setting.
                    </span>
                  </span>
                </label>
              </div>
              <p className="mt-2.5 text-xs leading-5 text-fg-muted">
                {!selected
                  ? ""
                  : !selectedReady
                    ? `${selected.name} is in the library with ${selected.curated_decks ?? 0}/${minDecks} curated decks. It is not featured or Play-now enabled until it has ${minDecks} real decks.`
                    : onlineReady
                      ? `${selected.name}: ${selected.curated_decks} curated loaners. Play online joins the public queue with a free loaner; Practice vs AI starts immediately.`
                      : `${selected.name}: ${selected.curated_decks} curated loaners. Play now starts a practice game vs AI${selectedOnline ? "; online matchmaking is unavailable right now" : selected.id === "heirloom" ? " (online Heirloom is not enabled yet)" : ""}.`}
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
                  className="mt-3 flex flex-wrap items-center gap-2 rounded-[9px] border border-hairline bg-slate-950/70 px-3 py-2 text-sm"
                >
                  <span className="min-w-0 text-fg-muted">
                    Searching online in <strong className="text-fg">{queueFormat}</strong>… keep this
                    tab open. A Play prompt appears when an opponent is ready.
                    {botOffer ? " No opponent after 45s — play a bot game now; your queue stays open." : ""}
                  </span>
                  {firstDeck && (
                    <button
                      type="button"
                      onClick={() => launchPractice(selectedFormat, firstDeck, true)}
                      className={menuButtonClass({
                        tone: botOffer ? "amber" : "neutral",
                        size: "xs",
                      })}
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
                      className={menuButtonClass({ tone: "blue", size: "xs" })}
                    >
                      Widen search to any deck
                    </button>
                  )}
                  <button
                    type="button"
                    onClick={queueLeave}
                    className={menuButtonClass({ tone: "neutral", size: "xs" })}
                  >
                    Leave queue
                  </button>
                </div>
              )}
            </>
          )}
        </MenuPanel>

        {!loading && !loadError && (
          <div className="grid min-w-0 grid-cols-1 gap-5 lg:grid-cols-[minmax(0,2fr)_minmax(0,1fr)]">
            <div className="min-w-0 space-y-7">
              {rotation && (
                <section aria-label="Spotlight rotation" className="min-w-0">
                  <h2 className="text-base font-semibold text-fg">This week&apos;s Spotlight</h2>
                  <p className="mt-1 max-w-2xl text-xs leading-5 text-fg-muted">
                    House favourite {rotation.house_format_id ?? "heirloom"} guaranteed every other
                    week · Heirloom Night {rotation.heirloom_night?.weekday ?? "Thursday"}{" "}
                    {rotation.heirloom_night?.time_utc ?? "19:00"} UTC
                  </p>
                  <ul className="mt-3 grid min-w-0 grid-cols-1 gap-3 sm:grid-cols-3">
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
                    <div className="mt-2.5 text-xs leading-5 text-fg-muted">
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
                <section aria-label="Loaner decks" className="min-w-0">
                  <h2 className="text-base font-semibold text-fg">
                    Ready-to-play decks for {selected?.name ?? selectedFormat}
                  </h2>
                  <p className="mt-1 text-xs leading-5 text-fg-muted">
                    {premades.decks.length} curated, legal loaner decks. Play now starts a practice
                    game vs AI with the chosen loaner; no deck editor or import.
                  </p>
                  <ul className="mt-3 grid min-w-0 grid-cols-1 gap-3 sm:grid-cols-2">
                    {premades.decks.map((deck) => (
                      <li
                        key={deck.id}
                        className="flex min-w-0 flex-col rounded-[10px] border border-hairline bg-slate-950/48 p-3.5"
                      >
                        <div className="flex flex-wrap items-start justify-between gap-2">
                          <div className="min-w-0">
                            <h3 className="break-words text-sm font-semibold text-fg">{deck.name}</h3>
                            <div className="mt-0.5 text-xs text-fg-muted">
                              {deck.difficulty} · {deck.archetype} · curated
                            </div>
                          </div>
                          <button
                            type="button"
                            onClick={() => launchPractice(selectedFormat, deck)}
                            className={menuButtonClass({ tone: "amber", size: "xs", className: "shrink-0" })}
                          >
                            Play now
                          </button>
                        </div>
                        <p className="mt-2 break-words text-xs leading-5 text-fg-muted">{deck.plan}</p>
                        <p className="mt-1.5 text-[0.68rem] tabular-nums text-fg-meta">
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
                <section aria-label="Format library" className="min-w-0">
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <h2 className="text-base font-semibold text-fg">Format library</h2>
                    <input
                      type="search"
                      aria-label="Search formats"
                      placeholder="Search formats…"
                      value={search}
                      onChange={(event) => setSearch(event.target.value)}
                      className="h-9 w-full min-w-0 rounded-[8px] border border-white/12 bg-slate-950/60 px-3 text-sm text-white outline-none transition-colors placeholder:text-fg-meta focus:border-white/25 sm:w-56"
                    />
                  </div>
                  <p className="mt-1 text-xs leading-5 text-fg-muted">
                    {catalog.formats.filter((f) => f.ready).length} ready ·{" "}
                    {catalog.formats.filter((f) => !f.ready).length} library-only (private games
                    and votes; no Play-now button until {minDecks} curated decks land).
                  </p>
                  <div
                    className="mt-2.5 flex flex-wrap items-center gap-1"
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
                        className={
                          tab === item.id
                            ? menuButtonClass({ tone: "amber", size: "xs" })
                            : menuButtonClass({ tone: "neutral", size: "xs", ghost: true })
                        }
                      >
                        {item.label}
                      </button>
                    ))}
                    <span
                      className="ml-auto self-center text-xs tabular-nums text-fg-meta"
                      data-testid="format-count"
                    >
                      {visibleFormats.length} shown
                    </span>
                  </div>
                  <ul className="mt-2.5 max-h-[32rem] space-y-1.5 overflow-auto pr-1">
                    {visibleFormats.map((format) => (
                      <li
                        key={format.id}
                        className="flex min-w-0 flex-wrap items-center justify-between gap-2 rounded-[9px] border border-hairline bg-slate-950/36 px-3 py-2"
                      >
                        <div className="min-w-0 flex-1">
                          <div className="flex flex-wrap items-center gap-x-2 gap-y-1 text-sm font-medium text-fg">
                            <span className="break-words">{format.name}</span>
                            {format.ready ? (
                              <span className="rounded-badge border border-emerald-300/15 bg-emerald-400/10 px-1.5 py-0.5 text-[0.62rem] font-semibold uppercase tracking-wide text-emerald-300">
                                Ready · {format.curated_decks} decks
                              </span>
                            ) : (
                              <span className="rounded-badge border border-white/10 bg-white/[0.04] px-1.5 py-0.5 text-[0.62rem] font-semibold uppercase tracking-wide text-fg-meta">
                                Library · {format.curated_decks ?? 0}/{minDecks}
                              </span>
                            )}
                          </div>
                          <div className="mt-0.5 truncate text-xs text-fg-muted">
                            {format.category} · {format.seats} seats · {format.description}
                          </div>
                        </div>
                        <button
                          type="button"
                          onClick={() => {
                            selectFormat(format.id);
                            window.scrollTo({ top: 0, behavior: "smooth" });
                          }}
                          className={menuButtonClass({ tone: "neutral", size: "xs", className: "shrink-0" })}
                        >
                          {format.ready ? "Choose" : "View"}
                        </button>
                      </li>
                    ))}
                  </ul>
                </section>
              )}
            </div>

            <aside className="min-w-0 space-y-4">
              <AccountPanel />
              <section className="rounded-[10px] border border-hairline bg-slate-950/48 p-4">
                <h2 className="text-sm font-semibold text-fg">New here?</h2>
                <ol className="mt-2 list-decimal space-y-1.5 pl-4 text-xs leading-5 text-fg-muted">
                  <li>Pick a ready format, or press Quick Match (Heirloom is the house favourite).</li>
                  {queueEnabled ? (
                    <>
                      <li>Play online joins the public queue with a free, curated loaner deck in formats the engine supports.</li>
                      <li>Practice vs AI starts a real game immediately — no wait, no deck building.</li>
                      <li>Heirloom online is not enabled yet; Heirloom practice uses Legacy rules until the engine enforces the price cap.</li>
                    </>
                  ) : (
                    <>
                      <li>Play now starts a real practice game vs AI with a free, curated loaner deck.</li>
                      <li>Online matchmaking is not connected on this server yet; Quick Match is practice-only here.</li>
                    </>
                  )}
                  <li>Every card is free — no packs, wildcards, crafting or quests — and accounts are optional.</li>
                  <li>In a draft the pick guide is on by default and always off in ranked.</li>
                </ol>
                <Link
                  to="/tutorial"
                  className="mt-3 inline-block text-xs font-semibold text-ember-text underline decoration-ember/35 underline-offset-2 hover:text-amber-200"
                >
                  Open the new-player guide
                </Link>
              </section>
            </aside>
          </div>
        )}
      </div>
    </MenuShell>
  );
}

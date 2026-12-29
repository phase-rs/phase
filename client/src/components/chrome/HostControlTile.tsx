import { useEffect, useMemo, useRef, useState } from "react";
import { useNavigate, useLocation } from "react-router";
import { useTranslation } from "react-i18next";
import type { TFunction } from "i18next";

import {
  hostedAiDeckSelection,
  useMultiplayerStore,
  type DeckChoice,
  type PlayerSlot,
  type SeatMutation,
  type SeatKind,
} from "../../stores/multiplayerStore";
import {
  candidateSeatDeck,
  submitCandidateSeatDeck,
  useAiDeckCatalog,
  type AiDeckCandidate,
} from "../../services/aiDeckCatalog";
import { applyPoolSelection, withCatalogSavedNames } from "../../services/randomPoolSelection";
import { usePoolFolderIndex } from "../../hooks/usePoolFolderIndex";
import { useHordeSeating } from "../../hooks/useHordeSeating";
import { usePreferencesStore } from "../../stores/preferencesStore";
import { formatJoinShare } from "../../services/serverDetection";
import { expandParsedDeck } from "../../services/deckParser";
import { captureSubmissionArtPreferences } from "../../services/deckSubmission";
import { deckListIdentityKey } from "../../multiplayer/deckListData";
import { formatSuppliesDeck } from "../../data/formatRegistry";
import { suppliedAiDeckChoice } from "../../services/pileSource";
import { aiDeckLabel } from "../menu/aiDeckLabel";
import { SelectField } from "../ui/SelectField";
import { copyText } from "../../services/copyText";

const AI_DIFFICULTIES = ["Easy", "Medium", "Hard", "VeryHard"] as const;
const RANDOM_DECK: DeckChoice = { type: "Random" };

type DeckOption = { id: string; label: string; choice: DeckChoice; source?: AiDeckCandidate };
/** `expectedKind` is the seat kind the server must still find when the assignment lands (upstream #10448):
 *  set for the host's Add AI and Fill With AI so a human who joined while the deck was prepared is kept. */
type AiAssignment = { slot: PlayerSlot; option: DeckOption; difficulty: string; expectedKind?: SeatKind; requestedDeckId?: string };

/** Public deck identity for matching catalog options against the published seat. */
export function deckChoiceKey(choice: DeckChoice): string {
  switch (choice.type) {
    case "Random":
      return "Random";
    case "Named":
      return `Named:${choice.data}`;
    case "DeckList":
      return deckListIdentityKey(choice.data);
  }
}

function seatLabel(kind: SeatKind, t: TFunction): string {
  switch (kind.type) {
    case "HostHuman":
      return t("hostControl.seatHost");
    case "JoinedHuman":
      return t("hostControl.seatPlayer");
    case "WaitingHuman":
      return t("hostControl.seatOpen");
    case "Ai":
      return t("hostControl.seatAi", { difficulty: kind.data.difficulty });
  }
}

function seatColor(kind: SeatKind): string {
  switch (kind.type) {
    case "HostHuman":
      return "text-amber-400";
    case "JoinedHuman":
      return "text-emerald-400";
    case "WaitingHuman":
      return "text-slate-500";
    case "Ai":
      return "text-cyan-400";
  }
}

function SeatRow({
  slot,
  minPlayers,
  seatCount,
  canEdit,
  busy,
  deckChoices,
  pickRandomAiDeck,
  hideDeckPicker,
  mutate,
  assign,
  isHordeSeat,
}: {
  slot: PlayerSlot;
  minPlayers: number;
  seatCount: number;
  canEdit: boolean;
  busy: boolean;
  deckChoices: DeckOption[];
  pickRandomAiDeck: () => DeckOption | null;
  hideDeckPicker: boolean;
  mutate: (mutation: SeatMutation) => void;
  assign: (assignments: AiAssignment[]) => void;
  /** True when Start would designate this seat as the self-piloting Horde. */
  isHordeSeat: boolean;
}) {
  const { t } = useTranslation(["common", "menu"]);
  const isOpen = slot.kind.type === "WaitingHuman";
  const kickLabel = slot.name || t("hostControl.fallbackPlayerName", { number: slot.playerId + 1 });
  const aiSeat = slot.kind.type === "Ai" ? slot.kind : null;
  const selectedDeckKey = aiSeat ? deckChoiceKey(aiSeat.data.deck) : "";
  const selectedId = useMultiplayerStore((state) => hostedAiDeckSelection(state.hostSession, slot));
  const matches = deckChoices.filter((option) => deckChoiceKey(option.choice) === selectedDeckKey);
  const selectedOption = selectedId === undefined
    ? (matches.length === 1 ? matches[0] : undefined)
    : matches.find((option) => option.id === selectedId);
  const teamLabel = slot.teamInfo
    ? t("hostControl.teamLabel", { number: slot.teamInfo.teamIndex + 1 })
    : null;
  return (
    <div className="py-1">
      <div className="flex items-center justify-between gap-2">
        <span className={`text-sm ${isOpen ? "italic text-slate-500" : "text-slate-300"}`}>
          {isOpen ? t("hostControl.waiting") : slot.name || t("hostControl.seatLabel", { id: slot.playerId })}
        </span>
        <span className="flex shrink-0 items-center gap-1">
          {teamLabel && (
            <span className="rounded border border-white/10 px-1.5 py-0.5 text-[0.65rem] font-medium text-slate-400">
              {teamLabel}
            </span>
          )}
          {isHordeSeat && (
            <span className="rounded border border-amber-500/30 bg-amber-500/10 px-1.5 py-0.5 text-[0.65rem] font-semibold text-amber-300">
              {t("hostControl.hordeSeat")}
            </span>
          )}
          <span className={`text-xs font-medium ${seatColor(slot.kind)}`}>
            {seatLabel(slot.kind, t)}
          </span>
        </span>
      </div>
      {canEdit && slot.playerId !== 0 && (
        <fieldset disabled={busy} className="mt-1 flex min-w-0 flex-wrap gap-1">
          {slot.kind.type === "WaitingHuman" && (
            <>
              <button
                type="button"
                disabled={deckChoices.length === 0}
                onClick={() => {
                  if (busy) return;
                  const option = pickRandomAiDeck();
                  if (option) assign([{ slot, option, difficulty: "Medium", expectedKind: { type: "WaitingHuman" } }]);
                }}
                className="rounded border border-cyan-500/20 px-2 py-0.5 text-xs text-cyan-300 disabled:cursor-not-allowed disabled:opacity-50"
              >
                {t("hostControl.addAi")}
              </button>
              {seatCount > minPlayers && (
                <button
                  type="button"
                  onClick={() => mutate({ type: "Remove", data: { seatIndex: slot.playerId } })}
                  className="rounded border border-white/10 px-2 py-0.5 text-xs text-slate-400"
                >
                  {t("hostControl.remove")}
                </button>
              )}
            </>
          )}
          {slot.kind.type === "Ai" && (
            <>
              <SelectField
                chevronSize="sm"
                value={slot.kind.data.difficulty}
                onChange={(e) =>
                  mutate({
                    type: "SetKind",
                    data: {
                      seatIndex: slot.playerId,
                      kind: {
                        type: "Ai",
                        data: {
                          difficulty: e.target.value,
                          deck: slot.kind.type === "Ai" ? slot.kind.data.deck : RANDOM_DECK,
                        },
                      },
                    },
                  })
                }
                className="rounded border border-white/10 bg-slate-950 px-1 py-0.5 text-xs text-slate-200"
              >
                {AI_DIFFICULTIES.map((difficulty) => (
                  <option key={difficulty} value={difficulty}>
                    {t(`menu:aiDifficulty.levels.${difficulty}`)}
                  </option>
                ))}
              </SelectField>
              {!hideDeckPicker && <SelectField
                chevronSize="sm"
                wrapperClassName="min-w-0 max-w-full"
                title={selectedOption?.label}
                value={selectedOption?.id ?? ""}
                onChange={(e) => {
                  const option = deckChoices.find(({ id }) => id === e.target.value);
                  if (!option || busy) return;
                  assign([{ slot, option, difficulty: aiSeat?.data.difficulty ?? "Medium", requestedDeckId: option.id }]);
                }}
                className="w-full rounded border border-white/10 bg-slate-950 px-1 py-0.5 text-xs text-slate-200"
              >
                {!selectedOption && <option value="" disabled>{t("hostControl.chooseDeck")}</option>}
                {deckChoices.map(({ id, label }) => (
                  <option
                    key={id}
                    value={id}
                  >
                    {label}
                  </option>
                ))}
              </SelectField>}
              {/* Both starts refuse a Horde table with no AI run, so the seat
                  the engine designates as the Horde stays AI and stays put. */}
              {!isHordeSeat && (
                <button
                  type="button"
                  onClick={() =>
                    mutate({
                      type: "SetKind",
                      data: { seatIndex: slot.playerId, kind: { type: "WaitingHuman" } },
                    })
                  }
                  className="rounded border border-white/10 px-2 py-0.5 text-xs text-slate-300"
                >
                  {t("hostControl.human")}
                </button>
              )}
              {!isHordeSeat && seatCount > minPlayers && (
                <button
                  type="button"
                  onClick={() => mutate({ type: "Remove", data: { seatIndex: slot.playerId } })}
                  className="rounded border border-white/10 px-2 py-0.5 text-xs text-slate-400"
                >
                  {t("hostControl.remove")}
                </button>
              )}
            </>
          )}
          {slot.kind.type === "JoinedHuman" && (
            <>
              <button
                type="button"
                onClick={() => {
                  if (busy) return;
                  if (!window.confirm(t("hostControl.kickConfirm", { name: kickLabel }))) return;
                  mutate({
                    type: "SetKind",
                    data: { seatIndex: slot.playerId, kind: { type: "WaitingHuman" } },
                  });
                }}
                className="rounded border border-amber-500/20 px-2 py-0.5 text-xs text-amber-300"
              >
                {t("hostControl.kick")}
              </button>
              <button
                type="button"
                disabled={deckChoices.length === 0}
                onClick={() => {
                  if (busy) return;
                  if (!window.confirm(t("hostControl.replaceConfirm", { name: kickLabel }))) {
                    return;
                  }
                  const option = pickRandomAiDeck();
                  if (option) assign([{ slot, option, difficulty: "Medium" }]);
                }}
                className="rounded border border-cyan-500/20 px-2 py-0.5 text-xs text-cyan-300 disabled:cursor-not-allowed disabled:opacity-50"
              >
                {t("hostControl.replaceAi")}
              </button>
            </>
          )}
        </fieldset>
      )}
    </div>
  );
}

/** Live hosting indicator: a pulsing emerald dot while a room is open and
 *  waiting, a calm slate dot while still connecting. */
function StatusDot({ connecting }: { connecting: boolean }) {
  if (connecting) {
    return <span className="h-2 w-2 shrink-0 rounded-full bg-slate-400" />;
  }
  return (
    <span className="relative flex h-2 w-2 shrink-0">
      <span className="absolute inline-flex h-full w-full animate-ping rounded-full bg-emerald-400 opacity-75" />
      <span className="relative inline-flex h-2 w-2 rounded-full bg-emerald-400" />
    </span>
  );
}

/** Sends of one unchanged publication's AI promotion: the first plus one retry after a rejection. */
const MAX_PROMOTION_ATTEMPTS = 2;

export function HostControlTile() {
  const [collapsed, setCollapsed] = useState(false);
  const [preparing, setPreparing] = useState(false);
  const removalPending = useMultiplayerStore((s) => (s.hostSession?.sleeveRemovals?.length ?? 0) > 0);
  const busy = preparing || removalPending;
  // Rejection completion is its own reactive signal: `setPreparing(false)` can batch
  // with the send's `setPreparing(true)` into no committed change, so the promotion
  // effect must not depend on the latch alone to see a rejected send.
  const [rejections, setRejections] = useState(0);
  const busyRef = useRef(false);
  const mounted = useRef(false);
  useEffect(() => {
    mounted.current = true;
    return () => { mounted.current = false; };
  }, []);
  const hostGameCode = useMultiplayerStore((s) => s.hostGameCode);
  const hostingStatus = useMultiplayerStore((s) => s.hostingStatus);
  const cancelHosting = useMultiplayerStore((s) => s.cancelHosting);
  const playerSlots = useMultiplayerStore((s) => s.playerSlots);
  const hostSession = useMultiplayerStore((s) => s.hostSession);
  const promotedPublication = useRef<{
    room: typeof hostSession; code: typeof hostGameCode; slots: typeof playerSlots;
    attempts: number; outcome: "pending" | "rejected";
  } | null>(null);
  const seatMutate = useMultiplayerStore((s) => s.seatMutate);
  const seatMutateAsync = useMultiplayerStore((s) => s.seatMutateAsync);
  const startLobbyWithCurrentPlayers = useMultiplayerStore(
    (s) => s.startLobbyWithCurrentPlayers,
  );
  const showToast = useMultiplayerStore((s) => s.showToast);
  const serverInfo = useMultiplayerStore((s) => s.serverInfo);
  const navigate = useNavigate();
  const location = useLocation();
  const { t } = useTranslation(["common", "menu"]);
  const { t: tMenu } = useTranslation("menu");

  // The reachable `<code>@<host>` join string, available only when the server
  // advertised a public URL (server-run hosting). P2P/broker hosts have no
  // such URL and share the bare code instead (handled below).
  const joinShare =
    hostGameCode && serverInfo?.publicUrl
      ? formatJoinShare(hostGameCode, serverInfo.publicUrl)
      : null;
  const aiDeckCatalog = useAiDeckCatalog({
    selectedFormat: hostSession?.formatConfig.format,
    selectedMatchType: hostSession?.matchType,
  });
  const aiPoolSelection = usePreferencesStore((s) => s.aiPoolSelection);
  // Reactive folder revision: the curated pool below recomputes when a deck
  // moves between folders instead of serving stale membership.
  const poolFolderIndex = usePoolFolderIndex();

  const isConnecting = hostingStatus === "connecting";
  const minPlayers = hostSession?.formatConfig.min_players ?? 2;
  // A supplied-deck format's AI seats submit nothing; the one empty entry feeds every deck consumer below.
  const suppliedFormat = hostSession ? formatSuppliesDeck(hostSession.formatConfig.format) : false;
  const deckChoices = useMemo<DeckOption[]>(
    () =>
      suppliedFormat
        ? [suppliedAiDeckChoice()]
        : aiDeckCatalog.candidates.map((candidate) => ({
            id: candidate.id,
            label: aiDeckLabel(candidate, tMenu),
            choice: {
              type: "DeckList" as const,
              data: candidateSeatDeck(candidate, expandParsedDeck(candidate.deck)),
            },
            source: candidate,
          })),
    [suppliedFormat, aiDeckCatalog.candidates, tMenu],
  );
  // The dropdown lists every legal deck (any of them can be pinned), but fresh
  // seats draw from the curated pool — falling back to the full catalog when
  // the selection matches nothing. The fallback flag is kept (not dropped):
  // live Fill-with-AI assignments would otherwise draw excluded decks with
  // no notice, contradicting the warn-plus-fallback setup surfaces.
  const poolResolution = useMemo(() => {
    if (suppliedFormat) return { choices: deckChoices, fellBack: false };
    const { pool, fellBack } = applyPoolSelection(
      withCatalogSavedNames(aiDeckCatalog.candidates),
      aiPoolSelection,
      poolFolderIndex,
    );
    const keep = new Set(pool.map((candidate) => candidate.id));
    return { choices: deckChoices.filter(({ id }) => keep.has(id)), fellBack };
  }, [suppliedFormat, deckChoices, aiDeckCatalog.candidates, aiPoolSelection, poolFolderIndex]);
  const poolChoices = poolResolution.choices;
  const poolFellBack = poolResolution.fellBack;
  // Pick a random format-legal deck for each fresh AI-seat assignment.
  // Previously this defaulted to `deckChoices[0]`, which meant every AI seat
  // got the same deck — uninteresting and exposed catalog ordering. The
  // engine's `DeckChoice::Random` can't be used here because it pulls from
  // `STARTER_DECKS` (Standard-format hardcoded list) and would produce an
  // illegal deck for any non-Standard format. `aiDeckCatalog.candidates` is
  // already filtered by `selectedFormat`, so picking from it gives a random
  // format-legal deck, further narrowed by the AI pool curation.
  const pickRandomAiDeck = (): DeckOption | null => {
    if (poolChoices.length === 0) return null;
    const idx = Math.floor(Math.random() * poolChoices.length);
    return poolChoices[idx];
  };
  // Used only for the dropdown's fallback/disabled state — buttons that
  // assign a deck call `pickRandomAiDeck()` per-seat instead.
  const haveAnyDeck = deckChoices.length > 0;
  const waitingSeats = playerSlots.filter((slot) => slot.kind.type === "WaitingHuman");
  const occupiedSeats = playerSlots.length - waitingSeats.length;
  const canEditSeats = hostingStatus === "waiting";
  // Horde Magic: the roster must sit on one contiguous run of AI seats, and
  // both start paths refuse a table with no such run rather than reassigning
  // a human seat. The host form reserves those seats, but a Discord-seeded
  // room, an older client, or flipping a Horde seat back to human can still
  // land here, so warn instead of letting Start fail unexplained. The engine
  // resolves which seats Start would designate under the live layout
  // (`FormatConfig::horde_seating`); `null` outside Horde or while pending.
  const { seating: hordeSeating } = useHordeSeating(
    hostSession?.formatConfig,
    playerSlots.map((slot) => slot.kind.type === "Ai"),
  );
  // The designated seats as player ids — the per-row Horde badge, so the
  // occupied Horde seats read as taken rather than as filler AI. The engine
  // reports seat positions; each maps to its slot's player id.
  const hordeSeatIds: ReadonlySet<number> = new Set(
    (hordeSeating?.designated_seats ?? []).flatMap((seat) => {
      const slot = playerSlots[seat];
      return slot ? [slot.playerId] : [];
    }),
  );
  const hordeNeedsAiRun = hordeSeating !== null && hordeSeating.anchor === null;
  // Live room with open seats → glow the panel to advertise it's waiting for the
  // table to fill. Drops the moment the room is full (or while still connecting).
  const awaitingPlayers = hostingStatus === "waiting" && waitingSeats.length > 0;
  const glow = awaitingPlayers ? " host-awaiting-glow" : "";

  // Preparation is fenced once against the published room. The transport's
  // subsequent mutation sequence retains its existing non-atomic semantics.
  const assignAi = (assignments: AiAssignment[], start = false, onRejected?: () => void) => {
    if (busyRef.current || removalPending || !canEditSeats || assignments.length === 0) return;
    busyRef.current = true;
    setPreparing(true);
    const room = hostSession;
    const code = hostGameCode;
    const topology = playerSlots.map((slot) => slot.playerId);
    const targets = assignments.map(({ slot }) => ({
      playerId: slot.playerId, name: slot.name, kind: JSON.stringify(slot.kind),
    }));
    void (async () => {
      try {
        const snapshot = captureSubmissionArtPreferences();
        const prepared = await Promise.all(assignments.map(async ({ slot, option, difficulty, expectedKind, requestedDeckId }) => {
          let localSleeve: string[] = [];
          const deck: DeckChoice = option.source
            ? {
                type: "DeckList",
                data: await submitCandidateSeatDeck(option.source, snapshot, requestedDeckId, (hashes) => {
                  localSleeve = hashes;
                }),
              }
            : option.choice;
          const mutation: SeatMutation = {
            type: "SetKind",
            data: {
              seatIndex: slot.playerId,
              ...(expectedKind ? { expectedKind } : {}),
              kind: { type: "Ai", data: { difficulty, deck } },
            },
          };
          return { mutation, localSleeve, requestedDeckId };
        }));
        const live = useMultiplayerStore.getState();
        if (!mounted.current || live.hostingStatus !== "waiting"
          || live.hostGameCode !== code || live.hostSession !== room
          || live.playerSlots.length !== topology.length
          || live.playerSlots.some((slot, index) => slot.playerId !== topology[index])
          || targets.some((expected) => {
            const target = live.playerSlots.find((candidate) => candidate.playerId === expected.playerId);
            return !target || JSON.stringify(target.kind) !== expected.kind || target.name !== expected.name;
          })) return;
        for (const { mutation, localSleeve, requestedDeckId } of prepared) {
          if (requestedDeckId === undefined) await seatMutateAsync(mutation, localSleeve);
          else await seatMutateAsync(mutation, localSleeve, requestedDeckId);
        }
        if (start) await seatMutateAsync({ type: "Start" });
      } catch (err) {
        onRejected?.();
        if (mounted.current) showToast(err instanceof Error ? err.message : String(err));
      } finally {
        busyRef.current = false;
        if (mounted.current) setPreparing(false);
      }
    })();
  };

  const mutate = (mutation: SeatMutation) => {
    if (!busyRef.current && !removalPending) seatMutate(mutation);
  };

  useEffect(() => {
    if (!canEditSeats || !haveAnyDeck || removalPending || busyRef.current) return;
    // Latch release wakes skipped publications. A sent promotion is not
    // resubmitted while transport has yet to publish its concrete decks; a
    // rejected one publishes nothing, so it is retried once with a fresh pick
    // and then waits for the next publication.
    const previous = promotedPublication.current;
    const attempts = previous?.room === hostSession && previous.code === hostGameCode
      && previous.slots === playerSlots ? previous.attempts : 0;
    if (attempts > 0 && (previous?.outcome === "pending" || attempts >= MAX_PROMOTION_ATTEMPTS)) return;
    const assignments: AiAssignment[] = [];
    for (const slot of playerSlots) {
      if (slot.kind.type !== "Ai" || slot.kind.data.deck.type === "DeckList") continue;
      const option = pickRandomAiDeck();
      if (option) assignments.push({ slot, option, difficulty: slot.kind.data.difficulty });
    }
    if (assignments.length === 0) return;
    const record: NonNullable<typeof promotedPublication.current> = {
      room: hostSession, code: hostGameCode, slots: playerSlots, attempts: attempts + 1, outcome: "pending",
    };
    promotedPublication.current = record;
    assignAi(assignments, false, () => {
      record.outcome = "rejected";
      if (mounted.current) setRejections((count) => count + 1);
    });
    // `pickRandomAiDeck` is intentionally omitted from deps — it closes over
    // `deckChoices` which is already a dep (via `haveAnyDeck`), and including
    // the function would cause an effect storm on every render.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [busy, rejections, canEditSeats, haveAnyDeck, hostGameCode, hostSession, playerSlots, seatMutate]);

  if (hostingStatus === "idle") {
    return null;
  }

  const fillWithAiAndStart = () => {
    if (busyRef.current || removalPending || !haveAnyDeck) return;
    const assignments: AiAssignment[] = [];
    for (const slot of waitingSeats) {
      const option = pickRandomAiDeck();
      if (!option) return;
      assignments.push({ slot, option, difficulty: "Medium", expectedKind: { type: "WaitingHuman" } });
    }
    assignAi(assignments, true);
  };

  // Position depends on surface. In-game (/game/:id is full-screen, no shell)
  // keeps the established top-right anchor — clear of the hand. On the menu
  // shell the top-right holds the chrome cluster and the centered action tiles
  // sit high, so the tile would cover them (e.g. the Draft card); there it
  // docks bottom-right instead, clear of both rail and content. The wrapper is
  // a content-sized, right-edge corner; width lives on the inner panel so the
  // collapsed pill can shrink to its content.
  const inGame = location.pathname.startsWith("/game/");
  const vAnchor = inGame
    ? "top-[calc(env(safe-area-inset-top)+4.75rem)] sm:top-[calc(env(titlebar-area-height,0px)+0.75rem)]"
    : "bottom-[calc(env(safe-area-inset-bottom)+4.75rem)] sm:bottom-3";
  const wrapper = `fixed right-3 z-40 flex justify-end ${vAnchor}`;

  // Collapsed: a status pill (live dot + room code + seat count) that reopens
  // the full panel on click — keeps the host control out of the way of content.
  if (collapsed) {
    return (
      <div className={wrapper}>
        <button
          type="button"
          onClick={() => setCollapsed(false)}
          aria-label={t("hostControl.expand")}
          className={`inline-flex items-center gap-2 rounded-full surface-card border border-hairline px-3 py-2 shadow-panel backdrop-blur-md transition-colors hover:border-hairline-hover${glow}`}
        >
          <StatusDot connecting={isConnecting} />
          {isConnecting ? (
            <span className="text-xs font-medium text-slate-400">{t("hostControl.connecting")}</span>
          ) : (
            <>
              <span className="font-mono text-xs tracking-wider text-emerald-400">{hostGameCode}</span>
              {playerSlots.length > 0 && (
                <span className="text-xs tabular-nums text-slate-400">
                  {occupiedSeats}/{playerSlots.length}
                </span>
              )}
            </>
          )}
          <svg viewBox="0 0 24 24" className="h-3 w-3 fill-current text-slate-500">
            <path d="M12 8.4 5.4 15l1.4 1.4L12 11.2l5.2 5.2 1.4-1.4z" />
          </svg>
        </button>
      </div>
    );
  }

  return (
    <div className={wrapper}>
      <div className={`w-[calc(100vw-1.5rem)] max-w-[20rem] surface-card rounded-panel border border-hairline shadow-panel backdrop-blur-md sm:w-72${glow}`}>
        {/* Header */}
        <div className="flex items-center justify-between gap-2 border-b border-hairline px-3 py-2">
          <button
            type="button"
            onClick={() => {
              if (joinShare) {
                // Server-run host: copy the reachable `<code>@<host>` join link.
                void copyText(joinShare).then((copied) => {
                  if (copied) showToast(t("hostControl.joinLinkCopied"));
                });
              } else if (location.pathname.startsWith("/game/") && hostGameCode) {
                // P2P host in-game: the bare code (friends join via direct code).
                void copyText(hostGameCode);
              } else {
                navigate("/multiplayer");
              }
            }}
            title={joinShare ? t("hostControl.copyJoinLink", { joinShare }) : undefined}
            className="flex min-w-0 items-center gap-2 text-xs text-slate-300 transition-colors hover:text-white"
          >
            <StatusDot connecting={isConnecting} />
            {isConnecting ? (
              <span className="font-medium text-slate-400">{t("hostControl.connecting")}</span>
            ) : (
              <>
                <span className="font-mono tracking-wider text-emerald-400">
                  {hostGameCode}
                </span>
                {hostSession && (
                  <span className="text-slate-500">
                    {hostSession.formatConfig.format}
                  </span>
                )}
              </>
            )}
          </button>
          <div className="flex shrink-0 items-center gap-1">
            <button
              type="button"
              onClick={() => setCollapsed(true)}
              aria-label={t("hostControl.collapse")}
              className="flex h-6 w-6 items-center justify-center rounded-full text-slate-500 transition-colors hover:bg-white/5 hover:text-white"
            >
              <svg viewBox="0 0 24 24" className="h-3.5 w-3.5 fill-current">
                <path d="M12 15.6 5.4 9l1.4-1.4L12 12.8l5.2-5.2L18.6 9z" />
              </svg>
            </button>
            <button
              type="button"
              onClick={(e) => {
                e.stopPropagation();
                cancelHosting();
                if (location.pathname.startsWith("/game/")) {
                  navigate("/multiplayer");
                }
              }}
              className="flex h-6 w-6 items-center justify-center rounded-full text-slate-500 transition-colors hover:bg-white/5 hover:text-rose-400"
              aria-label={t("hostControl.cancelHosting")}
            >
              ✕
            </button>
          </div>
        </div>

        {/* Seat list — read-only in Phase 1 */}
        {playerSlots.length > 0 && (
          <div className="px-3 py-2">
            {playerSlots.map((slot) => (
              <SeatRow
                key={slot.playerId}
                slot={slot}
                minPlayers={minPlayers}
                seatCount={playerSlots.length}
                canEdit={canEditSeats}
                busy={busy}
                deckChoices={deckChoices}
                pickRandomAiDeck={pickRandomAiDeck}
                hideDeckPicker={suppliedFormat}
                mutate={mutate}
                assign={assignAi}
                isHordeSeat={hordeSeatIds.has(slot.playerId)}
              />
            ))}
          </div>
        )}
        {canEditSeats && hostSession && (
          <div className="border-t border-hairline px-3 py-2">
            <div className="mb-2 text-xs uppercase tracking-wide text-slate-500">
              {t("hostControl.seatsOccupied", { occupied: occupiedSeats, total: playerSlots.length })}
            </div>
            {poolFellBack && (
              <div
                role="status"
                className="mb-2 rounded-lg border border-amber-500/30 bg-amber-500/10 px-2 py-1 text-[11px] text-amber-200"
              >
                {t("menu:randomPool.emptyWarning", { total: deckChoices.length })}
              </div>
            )}
            {hordeNeedsAiRun && (
              <div
                role="status"
                className="mb-2 rounded-lg border border-amber-500/30 bg-amber-500/10 px-2 py-1 text-[11px] text-amber-200"
              >
                {t("hostControl.hordeNeedsAiSeat")}
              </div>
            )}
            <div className="flex flex-wrap gap-2">
              {waitingSeats.length === 0 ? (
                <button
                  type="button"
                  disabled={busy}
                  onClick={() => mutate({ type: "Start" })}
                  className="rounded border border-emerald-500/20 px-2 py-1 text-xs font-medium text-emerald-300"
                >
                  {t("hostControl.startGame")}
                </button>
              ) : (
                <>
                  {occupiedSeats >= minPlayers && (
                    <button
                      type="button"
                      disabled={busy}
                      onClick={() => {
                        if (busyRef.current || removalPending) return;
                        void startLobbyWithCurrentPlayers().catch((err) => {
                          showToast(err instanceof Error ? err.message : String(err));
                        });
                      }}
                      className="rounded border border-emerald-500/20 px-2 py-1 text-xs font-medium text-emerald-300"
                    >
                      {t("hostControl.startNow")}
                    </button>
                  )}
                  <button
                    type="button"
                    onClick={fillWithAiAndStart}
                    disabled={busy || !haveAnyDeck}
                    className="rounded border border-cyan-500/20 px-2 py-1 text-xs font-medium text-cyan-300 disabled:cursor-not-allowed disabled:opacity-50"
                  >
                    {t("hostControl.fillWithAi")}
                  </button>
                </>
              )}
            </div>
          </div>
        )}
      </div>
    </div>
  );
}

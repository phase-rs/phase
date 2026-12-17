import { useEffect, useId, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";

import type { PairingView, SeatPublicView } from "../../adapter/draft-adapter";
import { isDraftPodWorkspacePhase, useMultiplayerDraftStore } from "../../stores/multiplayerDraftStore";
import type { DraftShellTopAction } from "../chrome/ShellContext";
import { menuButtonClass } from "../menu/buttonStyles";
import { PodIcon } from "./PodIcon";

const EMPTY_SEATS: Array<{ seat_index: number; display_name: string; is_bot: boolean; connected: boolean }> = [];

function winnerChoiceClass(selected: boolean): string {
  return menuButtonClass({
    tone: selected ? "emerald" : "neutral",
    size: "xs",
    className: "min-w-0 flex-1 justify-center px-2",
  });
}

/** A 44 x 44 touch target: `!` overrides the xs size's own min height. */
const TOUCH_TARGET_CLASS = "!min-h-11 min-w-11";

function nativeResultChoiceClass(selected: boolean): string {
  return menuButtonClass({
    tone: selected ? "emerald" : "neutral",
    size: "xs",
    className: `${TOUCH_TARGET_CLASS} flex-1 justify-center px-2`,
  });
}

const EMPTY_HOST_DRAFT_TOP_ACTIONS: readonly DraftShellTopAction[] = [];

export function useHostDraftTopActions({
  enabled,
  endDraftAction,
}: {
  enabled: boolean;
  endDraftAction: DraftShellTopAction;
}): readonly DraftShellTopAction[] {
  const { t } = useTranslation("draft");
  const role = useMultiplayerDraftStore((state) => state.role);
  const phase = useMultiplayerDraftStore((state) => state.phase);
  const paused = useMultiplayerDraftStore((state) => state.paused);
  const requestPause = useMultiplayerDraftStore((state) => state.requestPause);
  const requestResume = useMultiplayerDraftStore((state) => state.requestResume);
  const native = useMultiplayerDraftStore((state) => state.transport === "native");
  const fifoView = useMultiplayerDraftStore((state) => state.view?.flow === "FifoAsync");

  return useMemo(() => {
    if (!enabled || role !== "host") {
      return EMPTY_HOST_DRAFT_TOP_ACTIONS;
    }
    if (native) {
      // A native host's top row holds Pause/Resume alone, and only on a FIFO
      // view, the one flow its server pauses. It never ends the pod.
      if (!isDraftPodWorkspacePhase(phase) || !fifoView) return EMPTY_HOST_DRAFT_TOP_ACTIONS;
      return [
        {
          id: "pause-resume",
          label: paused ? t("hostControls.resumeDraft") : t("hostControls.pauseDraft"),
          tone: paused ? "emerald" : "neutral",
          onClick: paused ? requestResume : requestPause,
        },
      ];
    }
    if (isDraftPodWorkspacePhase(phase)) {
      return [
        {
          id: "pause-resume",
          label: paused ? t("hostControls.resumeDraft") : t("hostControls.pauseDraft"),
          tone: paused ? "emerald" : "neutral",
          onClick: paused ? requestResume : requestPause,
        },
        endDraftAction,
      ];
    }
    if (phase === "deckbuilding") {
      return [endDraftAction];
    }
    return EMPTY_HOST_DRAFT_TOP_ACTIONS;
  }, [enabled, endDraftAction, fifoView, native, paused, phase, requestPause, requestResume, role, t]);
}

// ── Override list ───────────────────────────────────────────────────────

/** One pairing's result choices: each seat that may be recorded as its winner, `null` a draw. */
interface ResultChoices {
  pairing: PairingView;
  winners: readonly (number | null)[];
}

/**
 * Each pairing's published result choices, each pressing its own result: a
 * seat's name is a choice only where that seat may win, and a draw is offered
 * only where the pairing takes one.
 */
function OverrideResultList({
  choices,
  choiceClass,
  overrideMatchResult,
}: {
  choices: readonly ResultChoices[];
  choiceClass: (selected: boolean) => string;
  overrideMatchResult: (matchId: string, winnerSeat: number | null) => void;
}) {
  const { t } = useTranslation(["draft", "tournament"]);
  return (
    <div className="flex flex-col gap-2">
      <div className="text-xs text-white/40">{t("hostControls.overrideResult")}</div>
      {choices.map(({ pairing: p, winners }) => {
        const seatAWon = p.winner_seat === p.seat_a;
        const seatBWon = p.winner_seat === p.seat_b;
        const drawn = p.status === "Complete" && p.winner_seat === null;

        return (
          <div key={p.match_id} className="flex flex-col gap-1">
            <div className="grid grid-cols-[minmax(0,1fr)_auto_minmax(0,1fr)] items-center gap-1 text-xs">
              {winners.includes(p.seat_a) ? (
                <button
                  onClick={() => overrideMatchResult(p.match_id, p.seat_a)}
                  aria-pressed={seatAWon}
                  className={choiceClass(seatAWon)}
                  title={p.name_a}
                >
                  {seatAWon && <span aria-hidden="true">✓</span>}
                  <span className="truncate">{p.name_a}</span>
                </button>
              ) : (
                <span className="truncate text-center text-white/60">{p.name_a}</span>
              )}
              <span className="px-1 text-[0.62rem] uppercase tracking-[0.14em] text-white/30">
                {t("standings.versus")}
              </span>
              {winners.includes(p.seat_b) ? (
                <button
                  onClick={() => overrideMatchResult(p.match_id, p.seat_b)}
                  aria-pressed={seatBWon}
                  className={choiceClass(seatBWon)}
                  title={p.name_b}
                >
                  {seatBWon && <span aria-hidden="true">✓</span>}
                  <span className="truncate">{p.name_b}</span>
                </button>
              ) : (
                <span className="truncate text-center text-white/60">{p.name_b}</span>
              )}
            </div>
            {winners.includes(null) && (
              <button
                onClick={() => overrideMatchResult(p.match_id, null)}
                aria-pressed={drawn}
                className={choiceClass(drawn)}
              >
                {drawn && <span aria-hidden="true">✓</span>}
                {t("tournament:report.drawOption")}
              </button>
            )}
            <div
              className="truncate text-[0.64rem] uppercase tracking-[0.14em] text-white/30"
              title={`${p.match_id} ${p.status}`}
            >
              {p.match_id} - {p.status}
            </div>
          </div>
        );
      })}
    </div>
  );
}

// ── Native host ─────────────────────────────────────────────────────────

/**
 * Where a native host's panel sits: the floating panel, the page's compact
 * mount, or `inline` -- a strip in the page's own flow, the space a desktop
 * Deck builder reserves for it so nothing covers the builder's footer.
 */
export type HostControlsPlacement = "floating" | "compact" | "inline";

const NO_PUBLISHED_SEATS: readonly SeatPublicView[] = [];
const NO_PAIRINGS: readonly PairingView[] = [];

const PANEL_CLASS =
  "fixed bottom-[calc(env(safe-area-inset-bottom)+5.25rem)] right-3 z-50 flex min-w-[180px] flex-col gap-2 rounded-[18px] border border-white/10 bg-black/18 p-3 shadow-[0_18px_54px_rgba(0,0,0,0.22)] backdrop-blur-md";
/** The inline strip: in the page's flow, never over it, and as short as its controls allow. */
const INLINE_PANEL_CLASS =
  "flex w-full shrink-0 flex-wrap items-start gap-2 rounded-[18px] border border-white/10 bg-black/18 px-3 py-2";
const HEADING_CLASS = "text-[0.68rem] uppercase tracking-[0.18em] text-white/40";
const SEAT_BUTTON_CLASS =
  "text-left px-2 py-1 text-xs text-red-400/70 hover:text-red-300 hover:bg-white/5 rounded transition-colors";
const NATIVE_SEAT_BUTTON_CLASS = `${SEAT_BUTTON_CLASS} ${TOUCH_TARGET_CLASS}`;

/**
 * A native host's controls: only the commands its server serves. Replace
 * with Bot, each pairing's result choices and Advance Round offer exactly the
 * host offers the store holds beside its view, on both placements; the
 * lobby's Replace offers sit on its seat cards instead, and the store holds
 * no offers once the attachment that published them has ended. Replace sits
 * behind a disclosure over the drafting and deck-building workspace (an open
 * list there would cover the host's own controls) and is open between
 * matches; Advance Round where the offers carry it. Every control keeps a
 * 44 x 44 target, since the floating panel is also a phone's between matches.
 * Never Kick and never End Draft: the native server serves neither.
 */
function NativeHostControls({
  draftTopActions,
  placement,
}: {
  draftTopActions: readonly DraftShellTopAction[];
  placement: HostControlsPlacement;
}) {
  const { t } = useTranslation("draft");
  const phase = useMultiplayerDraftStore((s) => s.phase);
  const seats = useMultiplayerDraftStore((s) => s.view?.seats ?? NO_PUBLISHED_SEATS);
  // The pairings of the same view the offers arrived with.
  const pairings = useMultiplayerDraftStore((s) => s.view?.pairings ?? NO_PAIRINGS);
  const offers = useMultiplayerDraftStore((s) => s.nativeReadings?.host_offers ?? null);
  const advanceRound = useMultiplayerDraftStore((s) => s.advanceRound);
  const overrideMatchResult = useMultiplayerDraftStore((s) => s.overrideMatchResult);
  const replaceSeatWithBot = useMultiplayerDraftStore((s) => s.replaceSeatWithBot);
  const [open, setOpen] = useState(false);
  const listId = useId();
  // The compact mount's collapsed button and the open panel's heading are
  // different elements, so a press unmounts the focused one. Focus follows
  // the press to the control now rendered; mounting never moves focus.
  const disclosureRef = useRef<HTMLButtonElement>(null);
  const pressed = useRef(false);
  useEffect(() => {
    if (!pressed.current) return;
    pressed.current = false;
    disclosureRef.current?.focus();
  }, [open]);
  const toggle = () => {
    pressed.current = true;
    setOpen((current) => !current);
  };

  // The lobby's seat cards carry its Replace offers; this panel shows them on
  // every other screen, in published seat order.
  const replaceable = offers === null || phase === "lobby"
    ? []
    : seats.filter((seat) => offers.replace_seats.includes(seat.seat_index));
  const overWorkspace = isDraftPodWorkspacePhase(phase) || phase === "deckbuilding";
  // Each offered pairing with the results the server takes for it, in the
  // published order; the view's pairing supplies its names and status.
  const resultChoices: ResultChoices[] = (offers?.override_results ?? []).flatMap(({ match_id, winner_seats }) => {
    const pairing = pairings.find((p) => p.match_id === match_id);
    return pairing === undefined ? [] : [{ pairing, winners: winner_seats }];
  });
  const showAdvanceRound = offers?.advance_round !== undefined;

  if (
    draftTopActions.length === 0
    && replaceable.length === 0
    && resultChoices.length === 0
    && !showAdvanceRound
  ) return null;

  const disclosure = overWorkspace && replaceable.length > 0;
  const listShown = replaceable.length > 0 && (!disclosure || open);
  const seatList = listShown && (
    <div
      id={listId}
      className={placement === "inline"
        ? "flex flex-wrap gap-1"
        : "flex max-h-[calc(100dvh-12rem)] flex-col gap-1 overflow-y-auto"}
    >
      {replaceable.map((seat) => (
        <button
          key={seat.seat_index}
          onClick={() => replaceSeatWithBot(seat.seat_index)}
          className={NATIVE_SEAT_BUTTON_CLASS}
        >
          {t("hostControls.replaceWithBot", {
            name: seat.display_name || t("lobby.seatNumber", { number: seat.seat_index + 1 }),
          })}
        </button>
      ))}
    </div>
  );

  if (placement === "compact" && disclosure && !open) {
    return (
      <button
        ref={disclosureRef}
        type="button"
        data-native-host-controls={placement}
        onClick={toggle}
        aria-expanded={false}
        aria-controls={listId}
        aria-label={t("hostControls.title")}
        title={t("hostControls.title")}
        className="fixed bottom-[calc(env(safe-area-inset-bottom)+5.25rem)] right-3 z-50 flex h-11 w-11 items-center justify-center rounded-full border border-white/10 bg-black/40 text-white/80 shadow-[0_18px_54px_rgba(0,0,0,0.22)] backdrop-blur-md"
      >
        <PodIcon className="h-6 w-6 opacity-70" />
      </button>
    );
  }

  const panelClass = placement === "inline"
    ? INLINE_PANEL_CLASS
    : placement === "compact"
      ? `${PANEL_CLASS} max-w-[calc(100vw-1.5rem)]`
      : `${PANEL_CLASS} min-[820px]:bottom-4 min-[820px]:right-4`;

  return (
    <div data-native-host-controls={placement} className={panelClass}>
      {disclosure ? (
        <button
          ref={disclosureRef}
          type="button"
          onClick={toggle}
          aria-expanded={open}
          aria-controls={listId}
          className={`${HEADING_CLASS} ${TOUCH_TARGET_CLASS} text-left hover:text-white/70`}
        >
          {t("hostControls.title")}
        </button>
      ) : (
        <div className={HEADING_CLASS}>{t("hostControls.title")}</div>
      )}

      {draftTopActions.map((action) => (
        <button
          key={action.id}
          onClick={action.onClick}
          disabled={action.disabled}
          className={menuButtonClass({
            tone: action.tone === "danger" ? "red" : action.tone,
            size: "sm",
            disabled: action.disabled,
          })}
        >
          {action.label}
        </button>
      ))}

      {showAdvanceRound && (
        <button
          onClick={advanceRound}
          className={menuButtonClass({ tone: "blue", size: "sm" })}
        >
          {t("hostControls.startNextRound")}
        </button>
      )}

      {resultChoices.length > 0 && (
        <OverrideResultList
          choices={resultChoices}
          choiceClass={nativeResultChoiceClass}
          overrideMatchResult={overrideMatchResult}
        />
      )}

      {seatList}
    </div>
  );
}

/**
 * A native host's controls as an inline strip: the space a desktop Deck
 * builder (the deck build, or the between-rounds editor) and the standings
 * between rounds reserve for them, so no host control covers the builder's
 * footer or its Submit. Renders nothing for a guest or a P2P pod, whose
 * panels the page mounts. The native top row holds no action on these
 * screens, so the strip carries none.
 */
export function NativeHostStrip() {
  const native = useMultiplayerDraftStore((s) => s.transport === "native");
  const role = useMultiplayerDraftStore((s) => s.role);
  const phase = useMultiplayerDraftStore((s) => s.phase);
  if (!native || role !== "host") return null;
  // Keyed by phase, as the page's mounts are: a phase change starts it collapsed.
  return <NativeHostControls key={`${phase}:inline`} draftTopActions={EMPTY_HOST_DRAFT_TOP_ACTIONS} placement="inline" />;
}

// ── Component ───────────────────────────────────────────────────────────

/**
 * Floating host-only control panel for tournament management.
 * Renders nothing when the local player is not the host. A native host's
 * panel offers only what its server serves (`NativeHostControls`); only that
 * panel reads `placement`.
 */
export function HostControls({
  draftTopActions,
  endDraftAction,
  placement = "floating",
}: {
  draftTopActions: readonly DraftShellTopAction[];
  endDraftAction: DraftShellTopAction;
  placement?: HostControlsPlacement;
}) {
  const { t } = useTranslation("draft");
  const native = useMultiplayerDraftStore((s) => s.transport === "native");
  const role = useMultiplayerDraftStore((s) => s.role);
  const phase = useMultiplayerDraftStore((s) => s.phase);
  const podPolicy = useMultiplayerDraftStore((s) => s.view?.pod_policy);
  const advanceRound = useMultiplayerDraftStore((s) => s.advanceRound);
  const pairings = useMultiplayerDraftStore((s) => s.pairings);
  const overrideMatchResult = useMultiplayerDraftStore(
    (s) => s.overrideMatchResult,
  );
  const replaceSeatWithBot = useMultiplayerDraftStore(
    (s) => s.replaceSeatWithBot,
  );
  const seats = useMultiplayerDraftStore((s) => s.view?.seats ?? EMPTY_SEATS);

  if (role !== "host") return null;
  // Keyed by phase and placement: a phase change, or a move between the
  // floating and compact mounts, remounts the native panel, so its
  // disclosure starts collapsed over the new screen.
  if (native) {
    return (
      <NativeHostControls
        key={`${phase}:${placement}`}
        draftTopActions={draftTopActions}
        placement={placement}
      />
    );
  }

  // Only show when there are contextual controls to display
  const showAdvanceRound =
    podPolicy === "Casual" && phase === "roundComplete";
  const showOverride =
    podPolicy === "Casual" &&
    (phase === "matchInProgress" || phase === "roundComplete") &&
    pairings.length > 0;
  const humanSeats = seats.filter((s) => !s.is_bot);
  const showKickReplace =
    humanSeats.length > 0 &&
    (phase === "matchInProgress" || phase === "roundComplete");
  const showEndDraft = ![
    "idle",
    "connecting",
    "complete",
    "error",
    "kicked",
    "hostLeft",
  ].includes(phase);
  const hasDraftEndAction = draftTopActions.some(
    (action) => action.id === "end-draft",
  );

  if (
    draftTopActions.length === 0 &&
    !showAdvanceRound &&
    !showOverride &&
    !showKickReplace &&
    !showEndDraft
  )
    return null;

  return (
    <div className={`${PANEL_CLASS} min-[820px]:bottom-4 min-[820px]:right-4`}>
      <div className={HEADING_CLASS}>
        {t("hostControls.title")}
      </div>

      {draftTopActions.map((action) => (
        <button
          key={action.id}
          onClick={action.onClick}
          disabled={action.disabled}
          className={menuButtonClass({
            tone: action.tone === "danger" ? "red" : action.tone,
            size: "sm",
            disabled: action.disabled,
            className: action.id === "end-draft" ? "mt-1" : undefined,
          })}
        >
          {action.label}
        </button>
      ))}

      {/* Advance Round — Casual mode only, when round is complete */}
      {showAdvanceRound && (
        <button
          onClick={advanceRound}
          className={menuButtonClass({ tone: "blue", size: "sm" })}
        >
          {t("hostControls.startNextRound")}
        </button>
      )}

      {/* Override match result — Casual mode, during matches */}
      {showOverride && (
        <OverrideResultList
          choices={pairings.map((pairing) => ({ pairing, winners: [pairing.seat_a, pairing.seat_b] }))}
          choiceClass={winnerChoiceClass}
          overrideMatchResult={overrideMatchResult}
        />
      )}

      {/* Kick + Replace with Bot — D-08 */}
      {showKickReplace && (
        <div className="flex flex-col gap-1">
          <div className="text-xs text-white/40">{t("hostControls.kickReplace")}</div>
          {humanSeats.map((s) => (
            <button
              key={s.seat_index}
              onClick={() => replaceSeatWithBot(s.seat_index)}
              className={SEAT_BUTTON_CLASS}
            >
              {t("hostControls.replaceWithBot", { name: s.display_name })}
            </button>
          ))}
        </div>
      )}

      {phase !== "drafting" && showEndDraft && !hasDraftEndAction && (
        <button
          onClick={endDraftAction.onClick}
          disabled={endDraftAction.disabled}
          className={menuButtonClass({
            tone: endDraftAction.tone === "danger" ? "red" : endDraftAction.tone,
            size: "sm",
            disabled: endDraftAction.disabled,
            className: "mt-1",
          })}
        >
          {endDraftAction.label}
        </button>
      )}
    </div>
  );
}

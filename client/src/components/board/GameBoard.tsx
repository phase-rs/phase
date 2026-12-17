import { memo, useLayoutEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { useTranslation } from "react-i18next";

import type { PlayerId } from "../../adapter/types.ts";
import type { MeasuredBox } from "../../hooks/useMeasuredChild.ts";
import { type MultiplayerBoardLayout, usePreferencesStore } from "../../stores/preferencesStore.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { useUiStore } from "../../stores/uiStore.ts";
import { usePerspectivePlayerId } from "../../hooks/usePlayerId.ts";
import { blockEditTargets, useBlockDraft } from "../../game/choiceDraft.ts";
import { useIsMobile } from "../../hooks/useIsMobile.ts";
import { useIsPhoneScreen } from "../../hooks/useIsPhoneScreen.ts";
import { sortCreaturesForBlockers } from "../../viewmodel/blockerSorting.ts";
import { deriveActivationAffordances } from "../../viewmodel/cardActionChoice.ts";
import {
  buildPlayerBattlefieldView,
  getBoardChoiceView,
  getBoardOpponentIds,
  getBattlefieldSacrificeChoice,
  getWaitingForObjectChoiceIds,
  getSeatCount,
  isSplitBoardActive,
  isOneOnOne,
  resolveFocusedOpponent,
} from "../../viewmodel/gameStateView.ts";
import { useStateDisplay } from "../../hooks/useStateDisplay.ts";
import { StateLight } from "../state/StateLight.tsx";
import { BoardInteractionContext } from "./BoardInteractionContext.tsx";
import { ArchenemyPanel } from "./ArchenemyPanel.tsx";
import { CombatLine } from "./CombatLine.tsx";
import { OpponentSeatPane } from "./OpponentSeatPane.tsx";
import { PlayerArea } from "./PlayerArea.tsx";
import { PlanechasePanel } from "./PlanechasePanel.tsx";
import { DraggableWidget } from "../flexlayout/DraggableWidget.tsx";
import type { LayoutRect } from "../flexlayout/gameLayout.ts";

const NO_RESERVE: MeasuredBox = { w: 0, h: 0 };

interface GameBoardProps {
  bounds?: LayoutRect;
  effectiveMultiplayerBoardLayout: MultiplayerBoardLayout;
  oppHud?: React.ReactNode;
  playerHud?: React.ReactNode;
  /** The seat whose command dock the page draws under that opponent's piles. */
  commandUnderPilesFor?: PlayerId | null;
  /** That dock's measured size: what the seat strip and the seat's own area keep clear for it. */
  commandReserve?: MeasuredBox & { reachesCreatures?: boolean };
  onKickPlayer?: (playerId: PlayerId) => void;
  onViewZone?: (
    zone: "graveyard" | "exile" | "library",
    playerId: PlayerId,
    launcher: HTMLButtonElement,
  ) => void;
  /** The page's background layer that the table wash is painted into, so the
   *  wash sits behind the hand, the slim bar and every control (the board row
   *  itself stacks above the hand row). Absent — a bare board in a test or a
   *  replay — keeps the wash inline in the board. */
  tableWashHost?: HTMLElement | null;
}

export const GameBoard = memo(function GameBoard({
  bounds,
  effectiveMultiplayerBoardLayout,
  oppHud,
  playerHud,
  commandUnderPilesFor = null,
  commandReserve = NO_RESERVE,
  onKickPlayer,
  onViewZone = () => {},
  tableWashHost = null,
}: GameBoardProps) {
  const { t } = useTranslation("game");
  const gameState = useGameStore((s) => s.gameState);
  const waitingFor = useGameStore((s) => s.waitingFor);
  const stateDisplay = useStateDisplay();
  const legalActionsByObject = useGameStore((s) => s.legalActionsByObject);
  const showOwnerPrintings = usePreferencesStore((s) => s.showOwnerPrintings);
  const blockerAssignments = useUiStore((s) => s.blockerAssignments);
  const myId = usePerspectivePlayerId();
  const { offer: blockOffer, assignments: draftAssignments, canAct: canActForWaitingState } = useBlockDraft();
  const pendingBlocker = useUiStore((s) => (blockOffer ? s.pendingBlocker : null));

  // Track which opponent is focused (expanded) in multiplayer
  const focusedOpponent = useUiStore((s) => s.focusedOpponent) as PlayerId | null;

  const opponents = useMemo(() => {
    return getBoardOpponentIds(gameState, myId);
  }, [gameState, myId]);

  const focusedId = resolveFocusedOpponent(focusedOpponent, opponents);
  const playerBattlefieldView = useMemo(
    () => buildPlayerBattlefieldView(gameState, myId, showOwnerPrintings),
    [gameState, myId, showOwnerPrintings],
  );
  const focusedBattlefieldView = useMemo(
    () => (focusedId == null ? null : buildPlayerBattlefieldView(gameState, focusedId, showOwnerPrintings)),
    [gameState, focusedId, showOwnerPrintings],
  );
  const opponentBattlefieldViews = useMemo(() => {
    return new Map(
      opponents.map((opponentId) => [
        opponentId,
        buildPlayerBattlefieldView(gameState, opponentId, showOwnerPrintings),
      ]),
    );
  }, [gameState, opponents, showOwnerPrintings]);
  const isMobile = useIsMobile();
  const isPhone = useIsPhoneScreen();
  const seatsRef = useRef<HTMLDivElement>(null);
  const [scrollEdges, setScrollEdges] = useState({ left: false, right: false });
  const [hasCommandDock, setHasCommandDock] = useState(false);
  const laneFloor = isMobile ? 140 : opponents.length > 3 && hasCommandDock ? 200 : 132;
  const splitBoardActive = isSplitBoardActive(effectiveMultiplayerBoardLayout, getSeatCount(gameState));
  useLayoutEffect(() => {
    const seats = seatsRef.current;
    if (!seats) return;
    const measure = () => {
      // Use the rendered dock so damage-only, emblem and compact docks
      // count exactly when CommandDock contributes a surface to the row.
      setHasCommandDock(!!seats.querySelector("[data-command-dock]"));
      const left = seats.scrollLeft > 1;
      const right = seats.scrollLeft + seats.clientWidth < seats.scrollWidth - 1;
      setScrollEdges((prev) => prev.left === left && prev.right === right ? prev : { left, right });
    };
    measure();
    seats.addEventListener("scroll", measure, { passive: true });
    const observer = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(measure);
    observer?.observe(seats);
    for (const cell of seats.querySelectorAll("[data-command-cell]")) observer?.observe(cell);
    return () => {
      observer?.disconnect();
      seats.removeEventListener("scroll", measure);
    };
  }, [splitBoardActive, laneFloor, opponents]);

  const sortedPlayerCreatures = useMemo(() => {
    if (splitBoardActive || !focusedBattlefieldView) return undefined;
    return sortCreaturesForBlockers(
      playerBattlefieldView.creatures,
      focusedBattlefieldView.creatures,
      blockerAssignments,
    );
  }, [splitBoardActive, playerBattlefieldView, focusedBattlefieldView, blockerAssignments]);

  const boardInteractionState = useMemo(() => {
    // THE single authority (viewmodel/cardActionChoice.ts). Computed BEFORE the
    // `!gameState?.objects` early return so both returns spread the same value and
    // no local shadow can exist: deleting the locals makes a stale shorthand key a
    // compile error (TS18004) instead of a silent board-wide regression.
    const affordances = deriveActivationAffordances(
      waitingFor,
      canActForWaitingState,
      legalActionsByObject,
      gameState?.objects,
    );
    const validTargetObjectIds = new Set<number>();
    const validAttackerIds = new Set<number>();
    const blockableAttackerIds = new Set<number>();
    const boardChoiceObjectIds = new Set<number>();
    const selectableSacrificeObjectIds = new Set<number>();
    const selectableManaCostCreatureIds = new Set<number>();
    const undoableTapObjectIds = new Set<number>();
    const committedAttackerIds = new Set<number>();
    const incomingAttackerCounts = new Map<number, number>();

    if (gameState?.combat?.attackers) {
      for (const attacker of gameState.combat.attackers) {
        committedAttackerIds.add(attacker.object_id);
        // Accumulate incoming-attack counts for permanent targets (Planeswalker,
        // Battle). Player targets are handled via HUD `underAttack` treatment.
        const t = attacker.attack_target;
        if (t.type === "Planeswalker" || t.type === "Battle") {
          incomingAttackerCounts.set(t.data, (incomingAttackerCounts.get(t.data) ?? 0) + 1);
        }
      }
    }

    // CR 605.3b: the engine publishes exactly the taps the live prompt lets
    // this viewer undo (`derived.undoable_mana_taps`), using the reducer's own
    // check — the prompt accepts `UntapLandForMana` and the tap's mana is still
    // in the pool — so the board never offers an undo the engine refuses.
    for (const objectId of gameState?.derived?.undoable_mana_taps ?? []) {
      undoableTapObjectIds.add(objectId);
    }

    if (waitingFor?.type === "DeclareAttackers") {
      for (const objectId of waitingFor.data.valid_attacker_ids ?? []) {
        validAttackerIds.add(objectId);
      }
    }

    // CR 509.1a: combat.rs::get_valid_block_targets_for_player keeps only
    // attackers this defender's blockers may legally block, so the offered
    // targets are already seat-scoped — an attacker aimed at another opponent
    // never appears in this player's own DeclareBlockers prompt. Only the edits
    // the engine's block-draft rooms still allow (or a held edge's removal)
    // are highlighted, for the pending blocker or for every offered blocker.
    if (blockOffer) {
      const sources = pendingBlocker === null ? blockOffer.prompt.data.valid_blocker_ids : [pendingBlocker];
      for (const blocker of sources) {
        for (const objectId of blockEditTargets(blockOffer, draftAssignments, blocker)) {
          blockableAttackerIds.add(objectId);
        }
      }
    }

    for (const objectId of getWaitingForObjectChoiceIds(waitingFor)) {
      validTargetObjectIds.add(objectId);
    }

    const sacrificeChoice = getBattlefieldSacrificeChoice(waitingFor);
    if (sacrificeChoice && canActForWaitingState) {
      for (const objectId of sacrificeChoice.objectIds) {
        selectableSacrificeObjectIds.add(objectId);
      }
    }

    const boardChoice = getBoardChoiceView(waitingFor, gameState?.objects, gameState?.allows_cancel_cast);
    if (boardChoice && canActForWaitingState) {
      for (const objectId of boardChoice.objectIds) {
        boardChoiceObjectIds.add(objectId);
      }
    }

    if (waitingFor?.type === "EquipTarget") {
      for (const objectId of waitingFor.data.valid_targets) {
        validTargetObjectIds.add(objectId);
      }
    }

    if (waitingFor?.type === "PayCost" && waitingFor.data.kind.type === "TapCreatures") {
      for (const objectId of waitingFor.data.choices) {
        selectableManaCostCreatureIds.add(objectId);
      }
    }

    if (!gameState?.objects) {
      return {
        ...affordances,
        blockableAttackerIds,
        boardChoiceObjectIds,
        committedAttackerIds,
        incomingAttackerCounts,
        selectableSacrificeObjectIds,
        selectableManaCostCreatureIds,
        showActivationRings: stateDisplay.priorityPauseLit,
        undoableTapObjectIds,
        validAttackerIds,
        validTargetObjectIds,
      };
    }

    return {
      ...affordances,
      blockableAttackerIds,
      boardChoiceObjectIds,
      committedAttackerIds,
      incomingAttackerCounts,
      selectableSacrificeObjectIds,
      selectableManaCostCreatureIds,
      showActivationRings: stateDisplay.priorityPauseLit,
      undoableTapObjectIds,
      validAttackerIds,
      validTargetObjectIds,
    };
  }, [
    blockOffer,
    canActForWaitingState,
    draftAssignments,
    gameState,
    legalActionsByObject,
    pendingBlocker,
    stateDisplay.priorityPauseLit,
    waitingFor,
  ]);

  if (!gameState) {
    return (
      <div className="flex flex-1 items-center justify-center">
        <span className="text-gray-500">{t("board.waitingForGame")}</span>
      </div>
    );
  }

  // 1v1 layout is a property of the game's seat count, not of how many
  // opponents are currently alive — eliminations would otherwise flip a
  // 3+ player game into the 1v1 inline-pill layout and cram the multi-tab
  // OpponentHud rail into PlayerArea's small `hud` slot.
  const is1v1 = isOneOnOne(gameState);
  // A split seat needs its three piles and header even with no permanents.
  // Keep those lanes reachable rather than painting one over the next.
  // Dense tablet lanes need room for two readable faces, a commander
  // and their gaps. Let the split band scroll before shrinking them again.
  const crowdedSplit = bounds && (bounds.width < (laneFloor + 4) * opponents.length + 4 || bounds.height < 400);
  // The table wash shows who the game is waiting on. It is decoration only, and
  // an ordinary priority window waits for the shared pause. When the page hands
  // over its backdrop it is painted there, behind the hand row and the docked
  // bar; a bare board (tests, replay) keeps it inline.
  const tableWash = (
    // Clipped to the board at the top and sides only: the wash carries on below
    // the board's bottom edge, under the hand and the bar, to the screen's
    // bottom (the page publishes that room as `--wash-below`).
    <div aria-hidden className="pointer-events-none absolute inset-0 z-0 [clip-path:inset(0_0_calc(-1*var(--wash-below,120px))_0)]">
      <StateLight
        act={stateDisplay.act}
        side={stateDisplay.light.side}
        tone={stateDisplay.priorityPauseLit && stateDisplay.act !== "none" ? stateDisplay.light.tone : null}
      />
    </div>
  );

  return (
    <BoardInteractionContext.Provider value={boardInteractionState}>
      <div data-tap-through data-battlefield-clip={bounds ? "" : undefined}
        className={`relative flex min-h-0 min-w-0 flex-1 flex-col ${bounds ? "overflow-clip" : ""}`}
        // Extend the clip into the existing header without changing the
        // content box. A clip-path here would also cut a fixed carried card.
        style={bounds && !splitBoardActive && !isMobile ? {
          marginTop: -bounds.y, paddingTop: bounds.y, "--hud-headroom": `${bounds.y}px`,
        } as React.CSSProperties : undefined}>
        {tableWashHost === null ? tableWash : createPortal(tableWash, tableWashHost)}
        <PlanechasePanel />
        <ArchenemyPanel />
        {/* Opponent area */}
        {is1v1 ? (
          opponents[0] != null ? (
            <PlayerArea
              battlefieldView={focusedBattlefieldView ?? undefined}
              playerId={opponents[0]}
              mode="focused"
              hud={oppHud}
              commandReserve={commandUnderPilesFor === opponents[0] ? commandReserve : null}
            />
          ) : (
            // 1v1 game where the sole opponent has been eliminated. The
            // GameOver modal mounts on the same state, but renders one
            // tick later; guard so we don't index `gameState.players`
            // with `undefined` in the interim.
            <div className="flex flex-1 items-center justify-center" />
          )
        ) : splitBoardActive ? (
          <div
            className="split-seat-band relative flex min-h-0 flex-col overflow-visible pt-[var(--game-split-safe-top,0px)]"
            // The header and band follow the screen scale as on main. Only the pile
            // and hand faces stay at main's size in dense lanes, whose tracks are too
            // narrow for scaled fans.
            style={{ "--split-face-scale": opponents.length > 3 ? 1 : "var(--screen-scale)" } as React.CSSProperties}
          >
            {opponents.length > 0 ? (
              <div
                className={`grid min-h-0 min-w-0 flex-1 items-stretch gap-1 px-1 ${crowdedSplit ? "overflow-auto overscroll-contain thin-scrollbar" : "overflow-visible"}`}
                ref={seatsRef}
                data-split-seats
                data-battlefield-clip={crowdedSplit ? "" : undefined}
                data-dense-split={opponents.length > 3 ? "" : undefined}
                style={{
                  gridTemplateColumns: `repeat(${opponents.length}, minmax(${crowdedSplit ? laneFloor : 0}px, 1fr))`,
                  // One explicit full-height row: an implicit auto row relies on
                  // `align-content` stretching to fill the band, which leaves empty
                  // bands above and below the panes at large viewports.
                  gridTemplateRows: crowdedSplit ? "minmax(176px, 1fr)" : "minmax(0, 1fr)",
                }}
              >
                {opponents.map((opponentId) => (
                  <OpponentSeatPane
                    key={opponentId}
                    playerId={opponentId}
                    battlefieldView={
                      opponentBattlefieldViews.get(opponentId)
                      ?? buildPlayerBattlefieldView(gameState, opponentId, showOwnerPrintings)
                    }
                    onKickPlayer={onKickPlayer}
                    onViewZone={onViewZone}
                  />
                ))}
              </div>
            ) : (
              <div className="flex flex-1 items-center justify-center">
                <span className="text-xs text-gray-600">{t("board.clickOpponent")}</span>
              </div>
            )}
            {crowdedSplit && !isPhone && (["left", "right"] as const).map((edge) => scrollEdges[edge] && (
              <button
                key={edge}
                type="button"
                className={`absolute top-1/2 z-30 flex size-11 -translate-y-1/2 items-center justify-center rounded-full border border-slate-400/60 bg-slate-950/90 text-2xl text-white shadow-lg hover:bg-slate-700 ${edge === "left" ? "left-1" : "right-1"}`}
                aria-label={t(edge === "left" ? "choiceOverlay.scrollLeft" : "choiceOverlay.scrollRight")}
                onClick={() => seatsRef.current?.scrollBy({ left: (edge === "left" ? -1 : 1) * (laneFloor + 4) })}
              >
                <span aria-hidden>{edge === "left" ? "‹" : "›"}</span>
              </button>
            ))}
          </div>
        ) : (
          <div
            data-focused-opponent=""
            className="relative flex min-h-0 flex-1 flex-col"
            // A basis of twice the tabs' extra height buys the opponent exactly the
            // height after the split that a larger nameplate would have taken.
            style={{ flexBasis: "calc(2 * var(--opponent-tabs-height, 0px) * (var(--screen-scale) - 1))" }}
          >
            {/* Keep opponent controls above overflowing command-zone cards.
                The multiplayer opponent HUD is the table-size-keyed widget —
                repositioning it stores under the "multiplayer" slot, distinct
                from the 1v1 opponent HUD (wired in PlayerArea). */}
            <DraggableWidget
              target={{ kind: "opponentHud", tableSize: "multiplayer" }}
              flexZone="opponentHud"
              // The command dock under the piles reaches down into this strip's
              // band at its right end: the tabs yield its width (they share what is left).
              className="relative z-40 shrink-0"
              style={commandReserve.w > 0 && commandUnderPilesFor != null ? { paddingRight: commandReserve.w + 8 } : undefined}
            >
              {oppHud}
            </DraggableWidget>
            {focusedId != null ? (
              <PlayerArea
                battlefieldView={focusedBattlefieldView ?? undefined}
                playerId={focusedId}
                mode="focused"
                commandReserve={commandUnderPilesFor === focusedId ? commandReserve : null}
              />
            ) : (
              <div className="flex flex-1 items-center justify-center">
                <span className="text-xs text-gray-600">{t("board.clickOpponent")}</span>
              </div>
            )}
          </div>
        )}

        <CombatLine />

        <PlayerArea
          battlefieldView={playerBattlefieldView}
          playerId={myId}
          mode="full"
          fitSeat={splitBoardActive}
          creatureOverride={sortedPlayerCreatures}
          hud={playerHud}
        />
      </div>
    </BoardInteractionContext.Provider>
  );
});

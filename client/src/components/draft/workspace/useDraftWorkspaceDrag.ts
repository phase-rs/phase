import { useCallback, useEffect, useMemo, useRef, useState, type ReactElement, type RefCallback } from "react";
import { useReducedMotion } from "framer-motion";
import { useTranslation } from "react-i18next";
import { useLiveAnnouncement } from "./useLiveAnnouncement";

import type { DraftCardInstance } from "../../../adapter/draft-adapter";
import type { PackCompatibilityActivation, PackDragController, PackDropSource } from "../PackDisplay";
import type {
  DraftInteractionGenerationCause,
  DraftPickDestination,
  DraftPickOutcome,
  DraftPickPlacementHint,
  PendingDraftPickIntent,
} from "../../../stores/draftStore";
import type { DraftZone } from "./types";
import type { ResolvedWorkspaceDestination, WorkspaceDropState } from "./workspacePlacement";

/** A mouse or pen drag starts after 4px of movement. */
const POINTER_MOVE_THRESHOLD_SQUARED = 16;
/** A touch drag keeps a wider threshold so a tap or scroll does not become a drag. */
const TOUCH_MOVE_THRESHOLD_SQUARED = 100;
/** How long the lifted card takes to fly to its landing slot or back to its origin. */
export const LIFTED_DRAG_SETTLE_MS = 150;
/** Extra time after the settle transition before the lifted card is retired anyway. */
const LIFTED_DRAG_SETTLE_GRACE_MS = 50;
/** Horizontal space between the cards of a multi-card lifted group. */
export const LIFTED_DRAG_GAP_PX = 4;

export interface DraftPickInteractionSnapshot {
  readonly interactionGeneration: number;
  readonly interactionGenerationCause: DraftInteractionGenerationCause;
  readonly pickInteractionLocked: boolean;
  readonly pendingPickIntent: PendingDraftPickIntent | null;
}

export interface DraftDropRequest {
  readonly requestToken: string;
  readonly interactionGeneration: number;
  readonly source: PackDropSource;
  readonly destination: DraftPickDestination;
  readonly placementHint?: DraftPickPlacementHint;
}

export interface DraftDropDispatch {
  readonly requestToken: string;
  readonly interactionGeneration: number;
  readonly outcome: Promise<DraftPickOutcome>;
}

interface UseDraftWorkspaceDragOptions {
  readonly enabled: boolean;
  readonly retainLastValidWorkspaceTarget?: boolean;
  readPickInteraction(): DraftPickInteractionSnapshot;
  subscribePickInteraction(listener: () => void): () => void;
  onDrop(request: DraftDropRequest): DraftDropDispatch;
  resolveCollapsedSideboardColumn(sourceInstanceId: string): number;
}

interface LedgerObservation extends DraftPickInteractionSnapshot {
  readonly order: number;
  readonly lockEpoch: number;
}

export interface TargetResolution {
  readonly zone: DraftZone;
  readonly column: number;
  readonly row: number | null;
}

interface ResolvedTarget extends TargetResolution {
  readonly board: RegisteredTarget | null;
  readonly columnTarget: RegisteredTarget | null;
  readonly collapsedTarget: RegisteredTarget | null;
  readonly rowElement: HTMLElement | null;
}

type DropDestination = Pick<TargetResolution, "zone" | "column"> & { readonly row?: number };

export interface WorkspaceDragPreviewImage {
  readonly src: string | null;
  readonly alt: string;
}

/** A viewport rectangle in CSS pixels. */
export interface DraftDragRect {
  readonly left: number;
  readonly top: number;
  readonly width: number;
  readonly height: number;
}

export interface WorkspaceDragSource {
  readonly kind: "workspace";
  readonly instanceIds: readonly [string];
  readonly cards: readonly [DraftCardInstance];
  readonly canonicalTarget: ResolvedWorkspaceDestination;
  /** The card's size when its element cannot be measured. */
  readonly previewWidth: number;
  readonly previewHeight: number;
  readonly previewImage?: WorkspaceDragPreviewImage;
  onDrop(target: DropDestination): boolean;
}

export type DraftDragSource = PackDropSource | WorkspaceDragSource;

/**
 * The lifted copy of the dragged card or cards.
 *
 * - `dragging`: it follows the pointer.
 * - `dropping`: it flies to the slot where the drop placed the card.
 * - `returning`: the drop did nothing, so it flies back to where it was picked up.
 */
export type LiftedDragPhase = "dragging" | "dropping" | "returning";

export interface DraftWorkspaceLiftedDrag {
  readonly token: number;
  readonly source: DraftDragSource;
  readonly phase: LiftedDragPhase;
  /** The size of one lifted card; a multi-card group lays them out in a row. */
  readonly cardWidth: number;
  readonly cardHeight: number;
  /** Where the pointer holds the group, measured from its top-left corner. */
  readonly grabX: number;
  readonly grabY: number;
  /** Where a workspace drop placed the card, while the lifted copy is `dropping`. */
  readonly landing: TargetResolution | null;
}

type PointerPhase = "pending" | "dragging" | "settling" | "retired";
type CompatibilitySuppression =
  | { readonly kind: "none" }
  | {
    readonly kind: "pointer-sequence";
    readonly pointerId: number;
    readonly pointerType: "mouse" | "pen" | "touch";
    readonly surface: "pack" | "workspace";
    readonly sourceInstanceId: string;
    readonly phase: "awaiting-click" | "awaiting-double-click";
  };

interface PointerSession {
  phase: PointerPhase;
  readonly pointerId: number;
  readonly pointerType: "mouse" | "pen" | "touch";
  readonly element: HTMLElement;
  readonly source: DraftDragSource;
  readonly requestToken: string;
  readonly startX: number;
  readonly startY: number;
  /** The grabbed element's rectangle at pointer down. */
  readonly grabRect: DraftDragRect;
  clientX: number;
  clientY: number;
  captureOwned: boolean;
  released: boolean;
  expectedLostCapture: boolean;
}

interface GeometryRefresh {
  readonly token: object;
  readonly handle: number;
  readonly generation: number;
  readonly session: PointerSession;
  readonly pointerId: number;
  readonly source: DraftDragSource;
  readonly clientX: number;
  readonly clientY: number;
}

function pointerSequenceSuppression(session: PointerSession): Exclude<CompatibilitySuppression, { readonly kind: "none" }> {
  return {
    kind: "pointer-sequence",
    pointerId: session.pointerId,
    pointerType: session.pointerType,
    surface: session.source.kind === "workspace" ? "workspace" : "pack",
    sourceInstanceId: session.source.kind === "workspace"
      ? session.source.instanceIds[0]
      : session.source.sourceInstanceId,
    phase: "awaiting-click",
  };
}

type Admission =
  | { readonly kind: "owned"; readonly lockEpoch: number; readonly lockTrueOrder: number; readonly expectedIntent: PendingDraftPickIntent }
  | { readonly kind: "unowned"; readonly observedOrder: number }
  | { readonly kind: "conflict"; readonly observedOrder: number; readonly reason: string };

interface Settlement {
  readonly requestToken: string;
  readonly generation: number;
  readonly source: PackDropSource;
  readonly admission: Exclude<Admission, { kind: "conflict" }>;
  outcome: DraftPickOutcome | null;
  unlocked: boolean;
  terminal: boolean;
}

/** The imperative state of the lifted card's element, kept outside React. */
interface LiftedMotion {
  readonly token: number;
  readonly cardWidth: number;
  readonly cardHeight: number;
  readonly grabX: number;
  readonly grabY: number;
  /** How far the grabbed card sits from the group's left edge. */
  readonly grabbedCardOffset: number;
  /** Where the grabbed card was picked up from, if it has to fly back. */
  readonly origin: DraftDragRect;
  /** The grabbed element; it is measured again when the card flies back. */
  readonly originElement: HTMLElement;
  pointerX: number;
  pointerY: number;
  frame: number | null;
  settleTimer: number | null;
  settling: boolean;
}

function targetsEqual(left: TargetResolution | null, right: TargetResolution | null): boolean {
  return left === right || (
    left !== null
    && right !== null
    && left.zone === right.zone
    && left.column === right.column
    && left.row === right.row
  );
}

interface RegisteredTarget {
  element: HTMLElement;
  zone: DraftZone;
  column: number | null;
  kind: "board" | "column" | "collapsed-sideboard";
}

function intentsEqual(left: PendingDraftPickIntent | null, right: PendingDraftPickIntent | null): boolean {
  if (left === right) return true;
  if (left === null || right === null || left.kind !== right.kind || left.destination !== right.destination) return false;
  if (left.kind === "auto-pick" || right.kind === "auto-pick") return left.kind === right.kind;
  return left.instanceIds.length === right.instanceIds.length
    && left.instanceIds.every((value, index) => value === right.instanceIds[index])
    && left.placementHint?.column === right.placementHint?.column
    && left.placementHint?.row === right.placementHint?.row;
}

function placementHint(target: TargetResolution): DraftPickPlacementHint {
  return {
    column: target.column,
    ...(target.row === null ? {} : { row: target.row }),
  };
}

function expectedIntent(source: PackDropSource, target: TargetResolution): PendingDraftPickIntent {
  const hint = placementHint(target);
  if (source.kind === "draft-effect") {
    return { kind: "draft-effect", instanceIds: source.instanceIds, destination: target.zone, placementHint: hint };
  }
  return { kind: "pick", instanceIds: source.instanceIds as readonly [string], destination: target.zone, placementHint: hint };
}

function clippedRect(element: HTMLElement): DOMRect | null {
  if (!element.isConnected) return null;
  const style = getComputedStyle(element);
  if (style.display === "none" || style.visibility === "hidden" || style.opacity === "0") return null;
  const rect = element.getBoundingClientRect();
  const viewport = window.visualViewport;
  const viewportLeft = viewport?.offsetLeft ?? 0;
  const viewportTop = viewport?.offsetTop ?? 0;
  const viewportRight = viewportLeft + (viewport?.width ?? window.innerWidth);
  const viewportBottom = viewportTop + (viewport?.height ?? window.innerHeight);
  const left = Math.max(rect.left, viewportLeft);
  const top = Math.max(rect.top, viewportTop);
  const right = Math.min(rect.right, viewportRight);
  const bottom = Math.min(rect.bottom, viewportBottom);
  if (right <= left || bottom <= top) return null;
  return { ...rect, left, top, right, bottom, width: right - left, height: bottom - top } as DOMRect;
}

const containsPoint = (rect: DOMRect, x: number, y: number) => x >= rect.left && x <= rect.right && y >= rect.top && y <= rect.bottom;

function intersectRects(left: DOMRect, right: DOMRect): DOMRect | null {
  const intersectionLeft = Math.max(left.left, right.left);
  const intersectionTop = Math.max(left.top, right.top);
  const intersectionRight = Math.min(left.right, right.right);
  const intersectionBottom = Math.min(left.bottom, right.bottom);
  if (intersectionRight <= intersectionLeft || intersectionBottom <= intersectionTop) return null;
  return {
    left: intersectionLeft,
    top: intersectionTop,
    right: intersectionRight,
    bottom: intersectionBottom,
    width: intersectionRight - intersectionLeft,
    height: intersectionBottom - intersectionTop,
    x: intersectionLeft,
    y: intersectionTop,
    toJSON: () => ({}),
  } as DOMRect;
}

export interface DraftWorkspaceDragController extends PackDragController {
  readonly announcement: string | ReactElement;
  readonly activeTarget: TargetResolution | null;
  /** The lifted card; it changes only when a drag starts, drops or ends. */
  readonly liftedDrag: DraftWorkspaceLiftedDrag | null;
  readonly geometryRevision: number;
  /** The lifted card's element; the controller moves it with the pointer outside React. */
  registerLiftedElement: RefCallback<HTMLElement>;
  /** The insertion placeholder at the drop target; a drop flies the lifted card to it. */
  registerDropPlaceholder: RefCallback<HTMLElement>;
  /** Flies a `dropping` lifted card to the slot where its card now renders. */
  landLiftedDrag(token: number, rect: DraftDragRect): void;
  handleWorkspacePointerDown(
    event: React.PointerEvent<HTMLElement>,
    source: WorkspaceDragSource,
    touchDragEnabled?: boolean,
  ): void;
  registerBoard(zone: DraftZone): RefCallback<HTMLElement>;
  registerColumn(zone: DraftZone, column: number): RefCallback<HTMLElement>;
  registerCollapsedSideboard: RefCallback<HTMLElement>;
  dropState(zone: DraftZone): WorkspaceDropState;
  invalidateGeometry(): void;
  dispose(): void;
}

/** The ids of the cards a drag lifts, in the order the lifted group shows them. */
export function liftedInstanceIds(source: DraftDragSource): readonly string[] {
  return source.kind === "workspace" ? source.instanceIds : source.cards.map((card) => card.instance_id);
}

function measuredRect(element: HTMLElement): DraftDragRect | null {
  if (!element.isConnected) return null;
  const { left, top, width, height } = element.getBoundingClientRect();
  return width > 0 && height > 0 ? { left, top, width, height } : null;
}

/** Places the lifted group so the point where it was grabbed stays under the pointer. */
function followTransform(motion: LiftedMotion): string {
  return `translate3d(${motion.pointerX - motion.grabX}px, ${motion.pointerY - motion.grabY}px, 0px)`;
}

type LiftedDragRelease =
  | { readonly phase: "dropping"; readonly target: TargetResolution }
  | { readonly phase: "returning" };

/** Whether a drop placeholder shows this drag's final target. */
function placeholderShows(element: HTMLElement, token: number, target: TargetResolution): boolean {
  const { dropPlaceholderToken, dropPlaceholderZone, dropPlaceholderColumn, dropPlaceholderRow } = element.dataset;
  return dropPlaceholderToken === String(token)
    && dropPlaceholderZone === target.zone
    && dropPlaceholderColumn === String(target.column)
    && dropPlaceholderRow === (target.row === null ? "" : String(target.row));
}

/** Places the grabbed card on a slot, scaled to the slot's width. */
function slotTransform(motion: LiftedMotion, slot: DraftDragRect): string {
  const scale = motion.cardWidth > 0 ? slot.width / motion.cardWidth : 1;
  return `translate3d(${slot.left - motion.grabbedCardOffset * scale}px, ${slot.top}px, 0px) scale(${scale})`;
}

export function useDraftWorkspaceDrag(options: UseDraftWorkspaceDragOptions): DraftWorkspaceDragController {
  const { t } = useTranslation("draft");
  const optionsRef = useRef(options);
  optionsRef.current = options;
  const [announcement, setAnnouncement] = useLiveAnnouncement();
  const [activeTarget, setActiveTarget] = useState<TargetResolution | null>(null);
  const [liftedDrag, setLiftedDrag] = useState<DraftWorkspaceLiftedDrag | null>(null);
  const [geometryRevision, setGeometryRevision] = useState(0);
  const reducedMotion = useReducedMotion() === true;
  const reducedMotionRef = useRef(reducedMotion);
  reducedMotionRef.current = reducedMotion;
  const activeTargetRef = useRef<TargetResolution | null>(null);
  const retainedTargetRef = useRef<ResolvedTarget | null>(null);
  const sessionRef = useRef<PointerSession | null>(null);
  const settlementRef = useRef<Settlement | null>(null);
  const suppressionRef = useRef<CompatibilitySuppression>({ kind: "none" });
  const targetsRef = useRef(new Map<string, RegisteredTarget>());
  const targetCallbacksRef = useRef(new Map<string, RefCallback<HTMLElement>>());
  const observerRef = useRef<ResizeObserver | null>(null);
  const geometryGenerationRef = useRef(0);
  const geometryRevisionRef = useRef(0);
  const pendingGeometryRefreshRef = useRef<GeometryRefresh | null>(null);
  const liftedTokenRef = useRef(0);
  const liftedMotionRef = useRef<LiftedMotion | null>(null);
  const liftedElementRef = useRef<HTMLElement | null>(null);
  const dropPlaceholderRef = useRef<HTMLElement | null>(null);
  const ledgerRef = useRef<LedgerObservation>({
    ...options.readPickInteraction(),
    order: 0,
    lockEpoch: 0,
  });

  const publishTarget = useCallback((target: TargetResolution | null) => {
    const previous = activeTargetRef.current;
    // Pointer moves inside one target publish nothing, so they never re-render.
    if (targetsEqual(previous, target)) return;
    activeTargetRef.current = target;
    setActiveTarget(target);
    if (target !== null && (previous?.zone !== target.zone || previous.column !== target.column)) {
      setAnnouncement(t("workspace.drag.target", {
        zone: t(`workspace.zone.${target.zone}`),
        column: target.column + 1,
      }));
    }
  }, [setAnnouncement, t]);

  const clearRetainedTarget = useCallback(() => {
    retainedTargetRef.current = null;
  }, []);

  const cancelPendingGeometryRefresh = useCallback(() => {
    const pending = pendingGeometryRefreshRef.current;
    if (pending !== null) {
      window.cancelAnimationFrame(pending.handle);
      if (pendingGeometryRefreshRef.current === pending) pendingGeometryRefreshRef.current = null;
    }
    geometryGenerationRef.current += 1;
  }, []);

  const stopLiftedMotion = useCallback((motion: LiftedMotion) => {
    if (motion.frame !== null) window.cancelAnimationFrame(motion.frame);
    if (motion.settleTimer !== null) window.clearTimeout(motion.settleTimer);
    motion.frame = null;
    motion.settleTimer = null;
  }, []);

  /** Retires the lifted card; a token retires it only if it is still that drag's card. */
  const clearLiftedDrag = useCallback((token?: number) => {
    const motion = liftedMotionRef.current;
    if (token !== undefined && motion?.token !== token) return;
    if (motion !== null) stopLiftedMotion(motion);
    liftedMotionRef.current = null;
    setLiftedDrag((current) => token === undefined || current?.token === token ? null : current);
  }, [stopLiftedMotion]);

  const writeFollowTransform = useCallback((motion: LiftedMotion) => {
    const element = liftedElementRef.current;
    if (element === null || motion.settling) return;
    element.style.transform = followTransform(motion);
  }, []);

  /** Moves the lifted card to the latest pointer position once per animation frame. */
  const scheduleFollow = useCallback((motion: LiftedMotion) => {
    if (motion.frame !== null || motion.settling || liftedElementRef.current === null) return;
    motion.frame = window.requestAnimationFrame(() => {
      if (liftedMotionRef.current !== motion) return;
      motion.frame = null;
      writeFollowTransform(motion);
    });
  }, [writeFollowTransform]);

  /**
   * Flies the lifted card so the grabbed card covers a slot, then retires it.
   * Without a slot it fades out where it is. Reduced motion skips the flight.
   */
  const settleLiftedMotion = useCallback((motion: LiftedMotion, slot: DraftDragRect | null) => {
    stopLiftedMotion(motion);
    const element = liftedElementRef.current;
    if (element === null || reducedMotionRef.current) {
      clearLiftedDrag(motion.token);
      return;
    }
    motion.settling = true;
    element.style.transition = `transform ${LIFTED_DRAG_SETTLE_MS}ms ease-out, opacity ${LIFTED_DRAG_SETTLE_MS}ms ease-out`;
    if (slot === null) {
      element.style.opacity = "0";
    } else {
      element.style.opacity = "";
      element.style.transform = slotTransform(motion, slot);
    }
    motion.settleTimer = window.setTimeout(
      () => clearLiftedDrag(motion.token),
      LIFTED_DRAG_SETTLE_MS + LIFTED_DRAG_SETTLE_GRACE_MS,
    );
  }, [clearLiftedDrag, stopLiftedMotion]);

  /**
   * Ends the lifted card's drag: it flies to the drop slot or back to its origin.
   *
   * A drop flies only to the placeholder of this drag's final target. React may
   * not have committed the placeholder of the target the pointer was released
   * on, so a placeholder showing another target is never the landing slot; the
   * card then fades where it is, and a workspace drop is flown to its committed
   * slot by `landLiftedDrag`.
   */
  const releaseLiftedDrag = useCallback((release: LiftedDragRelease) => {
    const motion = liftedMotionRef.current;
    if (motion === null || motion.settling) return;
    const token = motion.token;
    const landing = release.phase === "dropping" ? release.target : null;
    setLiftedDrag((current) => current?.token === token ? { ...current, phase: release.phase, landing } : current);
    const placeholder = dropPlaceholderRef.current;
    settleLiftedMotion(
      motion,
      release.phase === "dropping"
        ? placeholder !== null && placeholderShows(placeholder, token, release.target) ? measuredRect(placeholder) : null
        : measuredRect(motion.originElement) ?? motion.origin,
    );
  }, [settleLiftedMotion]);

  const landLiftedDrag = useCallback((token: number, rect: DraftDragRect) => {
    const motion = liftedMotionRef.current;
    if (motion === null || motion.token !== token || !motion.settling) return;
    settleLiftedMotion(motion, rect);
  }, [settleLiftedMotion]);

  const registerLiftedElement = useCallback<RefCallback<HTMLElement>>((element) => {
    liftedElementRef.current = element;
    const motion = liftedMotionRef.current;
    // The first frame already sits under the pointer; later moves are coalesced per frame.
    if (element !== null && motion !== null && !motion.settling) {
      element.style.transform = followTransform(motion);
    }
  }, []);

  const registerDropPlaceholder = useCallback<RefCallback<HTMLElement>>((element) => {
    dropPlaceholderRef.current = element;
  }, []);

  const releaseCapture = useCallback((session: PointerSession) => {
    if (session.released || !session.captureOwned) return;
    session.released = true;
    session.expectedLostCapture = true;
    if (!session.element.isConnected) return;
    try {
      session.element.releasePointerCapture(session.pointerId);
    } catch {
      session.captureOwned = false;
    }
  }, []);

  const retirePointer = useCallback((announceCancellation: boolean) => {
    const session = sessionRef.current;
    if (session === null || session.phase === "retired") return;
    cancelPendingGeometryRefresh();
    // A cancelled drag still owns its pointer sequence: the click that may trail
    // its release (Escape, pointercancel, lost capture, a release outside every
    // target) must not activate the card it was dragged from.
    if (session.phase === "dragging" && suppressionRef.current.kind === "none") {
      suppressionRef.current = pointerSequenceSuppression(session);
    }
    session.phase = "retired";
    releaseLiftedDrag({ phase: "returning" });
    clearRetainedTarget();
    releaseCapture(session);
    publishTarget(null);
    if (announceCancellation) setAnnouncement(t("workspace.drag.cancelled"));
    if (settlementRef.current === null) sessionRef.current = null;
  }, [cancelPendingGeometryRefresh, clearRetainedTarget, publishTarget, releaseCapture, releaseLiftedDrag, setAnnouncement, t]);

  const finishSettlement = useCallback(() => {
    const settlement = settlementRef.current;
    if (settlement === null || settlement.terminal || settlement.outcome === null) return;
    if (settlement.admission.kind === "owned" && !settlement.unlocked) return;
    settlement.terminal = true;
    clearRetainedTarget();
    settlement.source.onSettled({ kind: "outcome", outcome: settlement.outcome });
    if (settlement.outcome.status === "acknowledged") {
      setAnnouncement(t("workspace.drag.success", { card: settlement.source.cards.map((card) => card.name).join(", ") }));
    } else if (settlement.outcome.status === "rejected") {
      setAnnouncement(t("workspace.drag.rejected", { card: settlement.source.cards.map((card) => card.name).join(", ") }));
    }
    settlementRef.current = null;
    sessionRef.current = null;
  }, [clearRetainedTarget, setAnnouncement, t]);

  const conflictSettlement = useCallback(() => {
    const settlement = settlementRef.current;
    if (settlement === null || settlement.terminal) return;
    settlement.terminal = true;
    clearRetainedTarget();
    settlement.source.onSettled({ kind: "conflict" });
    settlementRef.current = null;
    sessionRef.current = null;
    publishTarget(null);
  }, [clearRetainedTarget, publishTarget]);

  const observeInteraction = useCallback(() => {
    const next = optionsRef.current.readPickInteraction();
    const previous = ledgerRef.current;
    const changed = next.interactionGeneration !== previous.interactionGeneration
      || next.pickInteractionLocked !== previous.pickInteractionLocked
      || !intentsEqual(next.pendingPickIntent, previous.pendingPickIntent);
    if (!changed) return;
    const observation: LedgerObservation = {
      ...next,
      order: previous.order + 1,
      lockEpoch: !previous.pickInteractionLocked && next.pickInteractionLocked
        ? previous.lockEpoch + 1
        : previous.lockEpoch,
    };
    ledgerRef.current = observation;

    const session = sessionRef.current;
    if (
      session !== null
      && session.phase !== "retired"
      && session.source.kind !== "workspace"
      && observation.interactionGeneration !== session.source.interactionGeneration
    ) {
      retirePointer(false);
    }

    const settlement = settlementRef.current;
    if (settlement === null || settlement.terminal) return;
    // The observation that releases this drop's own lock ends the drop when it
    // keeps the drop's generation, or when the store says its new generation is
    // the prompt an accepted selection installed in the same update. Any other
    // new generation is a replacement, which conflicts below. The dispatch's
    // outcome decides how an own unlock settles.
    if (
      settlement.admission.kind === "owned"
      && !observation.pickInteractionLocked
      && observation.pendingPickIntent === null
      && observation.order > settlement.admission.lockTrueOrder
      && (
        observation.interactionGeneration === settlement.generation
        || observation.interactionGenerationCause === "accepted-selection"
      )
    ) {
      settlement.unlocked = true;
      finishSettlement();
      return;
    }
    if (observation.interactionGeneration !== settlement.generation) {
      conflictSettlement();
      return;
    }
    if (settlement.admission.kind === "unowned") {
      if (observation.pickInteractionLocked || observation.pendingPickIntent !== null) conflictSettlement();
      return;
    }
    const owned = settlement.admission;
    if (observation.pickInteractionLocked) {
      if (observation.lockEpoch !== owned.lockEpoch || !intentsEqual(observation.pendingPickIntent, owned.expectedIntent)) conflictSettlement();
      return;
    }
    if (observation.order > owned.lockTrueOrder && observation.pendingPickIntent === null) {
      settlement.unlocked = true;
      finishSettlement();
    } else {
      conflictSettlement();
    }
  }, [conflictSettlement, finishSettlement, retirePointer]);

  useEffect(() => optionsRef.current.subscribePickInteraction(observeInteraction), [observeInteraction]);

  const resolveTarget = useCallback((x: number, y: number, source: DraftDragSource): ResolvedTarget | null => {
    const collapsed = targetsRef.current.get("collapsed-sideboard");
    if (collapsed !== undefined) {
      const rect = clippedRect(collapsed.element);
      if (rect !== null && containsPoint(rect, x, y)) {
        return {
          zone: "sideboard",
          column: Math.max(0, optionsRef.current.resolveCollapsedSideboardColumn(source.instanceIds[0])),
          row: null,
          board: null,
          columnTarget: null,
          collapsedTarget: collapsed,
          rowElement: null,
        };
      }
    }
    const candidates: ResolvedTarget[] = [];
    for (const board of targetsRef.current.values()) {
      if (board.kind !== "board") continue;
      const boardRect = clippedRect(board.element);
      if (boardRect === null || !containsPoint(boardRect, x, y)) continue;
      for (const column of targetsRef.current.values()) {
        if (column.kind !== "column" || column.zone !== board.zone || column.column === null) continue;
        const columnRect = clippedRect(column.element);
        if (columnRect === null) continue;
        const rect = intersectRects(columnRect, boardRect);
        if (rect === null || !containsPoint(rect, x, y)) continue;
        const rowElement = [...column.element.querySelectorAll<HTMLElement>("[data-board-row]")]
          .find((element) => {
            const rowRect = clippedRect(element);
            return rowRect !== null && containsPoint(rowRect, x, y);
          });
        const row = rowElement?.dataset.boardRow;
        candidates.push({
          zone: column.zone,
          column: column.column,
          row: row === undefined ? null : Number(row),
          board,
          columnTarget: column,
          collapsedTarget: null,
          rowElement: rowElement ?? null,
        });
      }
    }
    candidates.sort((left, right) => left.column - right.column
      || (left.zone === right.zone ? 0 : left.zone === "deck" ? -1 : 1));
    const resolved = candidates[0];
    return resolved ?? null;
  }, []);

  const validRetainedTarget = useCallback((): TargetResolution | null => {
    const target = retainedTargetRef.current;
    if (target === null) return null;
    if (target.collapsedTarget !== null) {
      if (
        targetsRef.current.get("collapsed-sideboard") !== target.collapsedTarget
        || clippedRect(target.collapsedTarget.element) === null
      ) {
        clearRetainedTarget();
        return null;
      }
      return { zone: target.zone, column: target.column, row: null };
    }
    if (target.board === null || target.columnTarget === null) {
      clearRetainedTarget();
      return null;
    }
    if (
      targetsRef.current.get(`board:${target.zone}`) !== target.board
      || targetsRef.current.get(`column:${target.zone}:${target.column}`) !== target.columnTarget
    ) {
      clearRetainedTarget();
      return null;
    }
    const boardRect = clippedRect(target.board.element);
    const columnRect = clippedRect(target.columnTarget.element);
    if (boardRect === null || columnRect === null || intersectRects(boardRect, columnRect) === null) {
      clearRetainedTarget();
      return null;
    }
    if (
      target.rowElement !== null
      && (
        !target.columnTarget.element.contains(target.rowElement)
        || target.rowElement.dataset.boardRow !== String(target.row)
        || clippedRect(target.rowElement) === null
      )
    ) {
      clearRetainedTarget();
      return null;
    }
    return { zone: target.zone, column: target.column, row: target.row };
  }, [clearRetainedTarget]);

  const resolveEffectiveTarget = useCallback((x: number, y: number, source: DraftDragSource): TargetResolution | null => {
    const target = resolveTarget(x, y, source);
    if (target !== null) {
      if (source.kind === "workspace" && optionsRef.current.retainLastValidWorkspaceTarget) {
        retainedTargetRef.current = target;
      }
      return { zone: target.zone, column: target.column, row: target.row };
    }
    if (source.kind !== "workspace" || !optionsRef.current.retainLastValidWorkspaceTarget) return null;
    return validRetainedTarget();
  }, [resolveTarget, validRetainedTarget]);

  const invalidateGeometry = useCallback(() => {
    const session = sessionRef.current;
    if (session?.phase !== "dragging" || pendingGeometryRefreshRef.current !== null) return;
    const generation = geometryGenerationRef.current + 1;
    geometryGenerationRef.current = generation;
    const token = {};
    const handle = window.requestAnimationFrame(() => {
      const refresh = pendingGeometryRefreshRef.current;
      if (
        refresh === null
        || refresh.token !== token
        || geometryGenerationRef.current !== refresh.generation
        || sessionRef.current !== refresh.session
        || sessionRef.current.pointerId !== refresh.pointerId
        || sessionRef.current.source !== refresh.source
        || sessionRef.current.phase !== "dragging"
      ) return;
      pendingGeometryRefreshRef.current = null;
      const target = resolveEffectiveTarget(refresh.clientX, refresh.clientY, refresh.source);
      publishTarget(target);
      geometryRevisionRef.current += 1;
      setGeometryRevision(geometryRevisionRef.current);
    });
    const refresh: GeometryRefresh = {
      token,
      handle,
      generation,
      session,
      pointerId: session.pointerId,
      source: session.source,
      clientX: session.clientX,
      clientY: session.clientY,
    };
    pendingGeometryRefreshRef.current = refresh;
  }, [publishTarget, resolveEffectiveTarget]);

  const classifyAdmission = useCallback((
    source: PackDropSource,
    dispatch: DraftDropDispatch,
    intent: PendingDraftPickIntent,
    pre: DraftPickInteractionSnapshot,
    marker: LedgerObservation,
  ): Admission => {
    const post = optionsRef.current.readPickInteraction();
    const observed = ledgerRef.current;
    if (dispatch.requestToken !== sessionRef.current?.requestToken) return { kind: "conflict", observedOrder: observed.order, reason: "token" };
    if (dispatch.interactionGeneration !== source.interactionGeneration || post.interactionGeneration !== source.interactionGeneration) return { kind: "conflict", observedOrder: observed.order, reason: "generation" };
    if (pre.pickInteractionLocked || pre.pendingPickIntent !== null) return { kind: "conflict", observedOrder: observed.order, reason: "preexisting" };
    if (
      post.pickInteractionLocked
      && intentsEqual(post.pendingPickIntent, intent)
      && observed.order > marker.order
      && observed.lockEpoch > marker.lockEpoch
      && observed.interactionGeneration === source.interactionGeneration
      && intentsEqual(observed.pendingPickIntent, intent)
    ) {
      return { kind: "owned", lockEpoch: observed.lockEpoch, lockTrueOrder: observed.order, expectedIntent: intent };
    }
    if (!post.pickInteractionLocked && post.pendingPickIntent === null && observed.interactionGeneration === source.interactionGeneration) {
      return { kind: "unowned", observedOrder: observed.order };
    }
    return { kind: "conflict", observedOrder: observed.order, reason: "intervening-observation" };
  }, []);

  const beginPointer = useCallback((
    event: React.PointerEvent<HTMLElement>,
    source: DraftDragSource,
    touchWorkspaceDragEnabled = false,
    touchPackDragEnabled = false,
  ) => {
    if (
      !optionsRef.current.enabled
      || !event.isPrimary
      || event.button !== 0
      || sessionRef.current !== null
      || (event.pointerType === "touch" && (
        source.kind === "workspace" ? !touchWorkspaceDragEnabled : !touchPackDragEnabled
      ))
    ) return;
    const snapshot = optionsRef.current.readPickInteraction();
    if (
      snapshot.pickInteractionLocked
      || snapshot.pendingPickIntent !== null
      || (source.kind !== "workspace" && snapshot.interactionGeneration !== source.interactionGeneration)
    ) return;
    suppressionRef.current = { kind: "none" };
    clearRetainedTarget();
    const element = event.currentTarget;
    const { left, top, width, height } = element.getBoundingClientRect();
    const session: PointerSession = {
      phase: "pending", pointerId: event.pointerId, pointerType: event.pointerType === "touch" ? "touch" : event.pointerType === "pen" ? "pen" : "mouse", element, source,
      requestToken: crypto.randomUUID(), startX: event.clientX, startY: event.clientY,
      grabRect: { left, top, width, height },
      clientX: event.clientX, clientY: event.clientY,
      captureOwned: false, released: false, expectedLostCapture: false,
    };
    sessionRef.current = session;
    try {
      element.setPointerCapture(session.pointerId);
      session.captureOwned = true;
    } catch {
      retirePointer(false);
    }
  }, [clearRetainedTarget, retirePointer]);
  const handlePointerDown = useCallback<PackDragController["handlePointerDown"]>(
    (event, source, allowTouchPackDrag = false) => beginPointer(event, source, false, allowTouchPackDrag),
    [beginPointer],
  );
  const handleWorkspacePointerDown = useCallback((
    event: React.PointerEvent<HTMLElement>,
    source: WorkspaceDragSource,
    touchDragEnabled = false,
  ) => beginPointer(event, source, touchDragEnabled), [beginPointer]);

  /** Lifts a copy of the grabbed card or cards, held where the pointer grabbed it. */
  const liftDrag = useCallback((session: PointerSession) => {
    const previous = liftedMotionRef.current;
    if (previous !== null) stopLiftedMotion(previous);
    const { source, grabRect } = session;
    const grabbedInstanceId = source.kind === "workspace" ? source.instanceIds[0] : source.sourceInstanceId;
    const grabbedIndex = Math.max(0, liftedInstanceIds(source).indexOf(grabbedInstanceId));
    const measured = grabRect.width > 0 && grabRect.height > 0;
    const cardWidth = measured ? grabRect.width : source.previewWidth;
    const cardHeight = measured ? grabRect.height : source.previewHeight;
    const grabbedCardOffset = grabbedIndex * (cardWidth + LIFTED_DRAG_GAP_PX);
    const grabbedX = measured ? session.startX - grabRect.left : cardWidth / 2;
    const grabY = measured ? session.startY - grabRect.top : cardHeight / 2;
    const grabX = grabbedCardOffset + grabbedX;
    liftedTokenRef.current += 1;
    const token = liftedTokenRef.current;
    liftedMotionRef.current = {
      token,
      cardWidth,
      cardHeight,
      grabX,
      grabY,
      grabbedCardOffset,
      origin: measured
        ? grabRect
        : { left: session.startX - grabbedX, top: session.startY - grabY, width: cardWidth, height: cardHeight },
      originElement: session.element,
      pointerX: session.clientX,
      pointerY: session.clientY,
      frame: null,
      settleTimer: null,
      settling: false,
    };
    setLiftedDrag({ token, source, phase: "dragging", cardWidth, cardHeight, grabX, grabY, landing: null });
  }, [stopLiftedMotion]);

  const handlePointerMove = useCallback<PackDragController["handlePointerMove"]>((event) => {
    const session = sessionRef.current;
    if (session === null || session.pointerId !== event.pointerId || session.phase === "settling" || session.phase === "retired") return;
    session.clientX = event.clientX;
    session.clientY = event.clientY;
    if (session.phase === "pending") {
      const dx = event.clientX - session.startX;
      const dy = event.clientY - session.startY;
      const threshold = session.pointerType === "touch" ? TOUCH_MOVE_THRESHOLD_SQUARED : POINTER_MOVE_THRESHOLD_SQUARED;
      if (dx * dx + dy * dy <= threshold) return;
      session.phase = "dragging";
      if (session.source.kind === "workspace" || session.pointerType === "touch") {
        suppressionRef.current = pointerSequenceSuppression(session);
      }
      setAnnouncement(t("workspace.drag.started", { card: session.source.cards.map((card) => card.name).join(", ") }));
      liftDrag(session);
    } else {
      const motion = liftedMotionRef.current;
      if (motion !== null && !motion.settling) {
        motion.pointerX = event.clientX;
        motion.pointerY = event.clientY;
        scheduleFollow(motion);
      }
    }
    cancelPendingGeometryRefresh();
    publishTarget(resolveEffectiveTarget(event.clientX, event.clientY, session.source));
  }, [cancelPendingGeometryRefresh, liftDrag, publishTarget, resolveEffectiveTarget, scheduleFollow, setAnnouncement, t]);

  const handlePointerUp = useCallback<PackDragController["handlePointerUp"]>((event) => {
    const session = sessionRef.current;
    if (session === null || session.pointerId !== event.pointerId || session.phase === "retired" || session.phase === "settling") return;
    cancelPendingGeometryRefresh();
    if (session.phase === "pending") {
      retirePointer(false);
      return;
    }
    if (session.source.kind === "workspace") {
      const interaction = optionsRef.current.readPickInteraction();
      if (
        !optionsRef.current.enabled
        || interaction.pickInteractionLocked
        || interaction.pendingPickIntent !== null
      ) {
        retirePointer(true);
        return;
      }
    }
    const target = resolveEffectiveTarget(event.clientX, event.clientY, session.source);
    publishTarget(target);
    if (target === null) {
      retirePointer(true);
      return;
    }
    if (session.source.kind !== "workspace" && session.pointerType !== "touch") {
      suppressionRef.current = pointerSequenceSuppression(session);
    }
    const motion = liftedMotionRef.current;
    if (motion !== null && !motion.settling) {
      motion.pointerX = event.clientX;
      motion.pointerY = event.clientY;
    }
    if (session.source.kind === "workspace") {
      session.phase = "settling";
      let moved = false;
      try {
        moved = session.source.onDrop({
          zone: target.zone,
          column: target.column,
          ...(target.row === null ? {} : { row: target.row }),
        });
        if (moved) {
          setAnnouncement(t("workspace.drag.moved", {
            card: session.source.cards.map((card) => card.name).join(", "),
          }));
        }
      } catch {
        setAnnouncement(t("workspace.drag.dispatchError", {
          card: session.source.cards.map((card) => card.name).join(", "),
        }));
      } finally {
        // A move lands in its new slot; a drop that moved nothing flies home.
        releaseLiftedDrag(moved ? { phase: "dropping", target } : { phase: "returning" });
        clearRetainedTarget();
        releaseCapture(session);
        session.phase = "retired";
        sessionRef.current = null;
        publishTarget(null);
      }
      return;
    }
    session.phase = "settling";
    const marker = ledgerRef.current;
    const pre = optionsRef.current.readPickInteraction();
    if (pre.pickInteractionLocked || pre.pendingPickIntent !== null || pre.interactionGeneration !== session.source.interactionGeneration) {
      session.phase = "retired";
      releaseLiftedDrag({ phase: "returning" });
      session.source.onSettled({ kind: "conflict" });
      releaseCapture(session);
      sessionRef.current = null;
      publishTarget(null);
      return;
    }
    // The pick lands asynchronously, so the lifted card flies to the placeholder it was dropped on.
    releaseLiftedDrag({ phase: "dropping", target });
    const intent = expectedIntent(session.source, target);
    let dispatch: DraftDropDispatch;
    try {
      session.source.onAdmission({
        kind: "dispatch",
        requestToken: session.requestToken,
        interactionGeneration: session.source.interactionGeneration,
      });
      dispatch = optionsRef.current.onDrop({
        requestToken: session.requestToken,
        interactionGeneration: session.source.interactionGeneration,
        source: session.source,
        destination: target.zone,
        placementHint: placementHint(target),
      });
    } catch {
      releaseCapture(session);
      session.phase = "retired";
      session.source.onSettled({ kind: "error" });
      setAnnouncement(t("workspace.drag.dispatchError", { card: session.source.cards.map((card) => card.name).join(", ") }));
      sessionRef.current = null;
      publishTarget(null);
      return;
    } finally {
      releaseCapture(session);
    }
    const admission = classifyAdmission(session.source, dispatch, intent, pre, marker);
    if (admission.kind === "conflict") {
      session.phase = "retired";
      session.source.onSettled({ kind: "conflict" });
      sessionRef.current = null;
      publishTarget(null);
      return;
    }
    settlementRef.current = {
      requestToken: session.requestToken,
      generation: session.source.interactionGeneration,
      source: session.source,
      admission,
      outcome: null,
      unlocked: admission.kind === "unowned",
      terminal: false,
    };
    void Promise.resolve(dispatch.outcome).then((outcome) => {
      const settlement = settlementRef.current;
      if (settlement === null || settlement.requestToken !== session.requestToken || settlement.terminal) return;
      const current = optionsRef.current.readPickInteraction();
      if (settlement.admission.kind === "unowned" && (current.interactionGeneration !== settlement.generation || current.pickInteractionLocked || current.pendingPickIntent !== null)) {
        conflictSettlement();
        return;
      }
      settlement.outcome = outcome;
      finishSettlement();
    }, () => {
      const settlement = settlementRef.current;
      if (settlement === null || settlement.requestToken !== session.requestToken || settlement.terminal) return;
      settlement.terminal = true;
      settlement.source.onSettled({ kind: "error" });
      setAnnouncement(t("workspace.drag.dispatchError", { card: settlement.source.cards.map((card) => card.name).join(", ") }));
      settlementRef.current = null;
      sessionRef.current = null;
      publishTarget(null);
    });
  }, [cancelPendingGeometryRefresh, classifyAdmission, clearRetainedTarget, conflictSettlement, finishSettlement, publishTarget, releaseCapture, releaseLiftedDrag, resolveEffectiveTarget, retirePointer, setAnnouncement, t]);

  const handlePointerCancel = useCallback<PackDragController["handlePointerCancel"]>((event) => {
    const session = sessionRef.current;
    if (session === null || session.pointerId !== event.pointerId) return;
    if (session.phase === "pending") retirePointer(false);
    else if (session.phase === "dragging") retirePointer(true);
  }, [retirePointer]);

  const handleLostPointerCapture = useCallback<PackDragController["handleLostPointerCapture"]>((event) => {
    const session = sessionRef.current;
    if (session === null || session.pointerId !== event.pointerId) return;
    session.captureOwned = false;
    if (session.expectedLostCapture || session.phase === "settling") return;
    if (session.phase === "pending") retirePointer(false);
    else if (session.phase === "dragging") retirePointer(true);
  }, [retirePointer]);

  const consumeCompatibilityActivation = useCallback((activation: PackCompatibilityActivation) => {
    const suppression = suppressionRef.current;
    if (suppression.kind === "none") return false;
    // Keyboard activation (`detail === 0`) is never a drag's trailing click: it
    // activates, and the drag's pointer click is still awaited and consumed.
    if (activation.detail === 0) return false;
    if (
      suppression.phase === "awaiting-double-click"
      && activation.kind === "double-click"
      && activation.detail !== 0
      && activation.pointerId === null
      && activation.surface === suppression.surface
      && activation.sourceInstanceId === suppression.sourceInstanceId
    ) {
      suppressionRef.current = { kind: "none" };
      return true;
    }
    // Before Safari 18.2 the trailing click is a plain MouseEvent, which
    // carries no pointer id. It is still this drag's click when it lands on the
    // drag's own surface and source (and pointer type, when it names one), so it
    // is consumed exactly as an identified click would be.
    if (
      suppression.phase === "awaiting-click"
      && activation.kind === "click"
      && activation.pointerId === null
      && activation.surface === suppression.surface
      && activation.sourceInstanceId === suppression.sourceInstanceId
      && (activation.pointerType === undefined || activation.pointerType === suppression.pointerType)
    ) {
      suppressionRef.current = { ...suppression, phase: "awaiting-double-click" };
      return true;
    }
    if (
      activation.pointerId === null
      || activation.pointerId !== suppression.pointerId
      || activation.pointerType !== suppression.pointerType
      || activation.surface !== suppression.surface
      || activation.sourceInstanceId !== suppression.sourceInstanceId
    ) {
      suppressionRef.current = { kind: "none" };
      return false;
    }
    suppressionRef.current = activation.kind === "double-click"
      ? { kind: "none" }
      : { ...suppression, phase: "awaiting-double-click" };
    return true;
  }, []);

  const registerTarget = useCallback((key: string, target: Omit<RegisteredTarget, "element">): RefCallback<HTMLElement> => {
    const existing = targetCallbacksRef.current.get(key);
    if (existing !== undefined) return existing;
    const callback: RefCallback<HTMLElement> = (element) => {
      const previous = targetsRef.current.get(key);
      if (previous !== undefined) observerRef.current?.unobserve(previous.element);
      if (element === null) targetsRef.current.delete(key);
      else {
        targetsRef.current.set(key, { ...target, element });
        observerRef.current?.observe(element);
      }
      if (previous?.element !== element) {
        cancelPendingGeometryRefresh();
        clearRetainedTarget();
        invalidateGeometry();
      }
    };
    targetCallbacksRef.current.set(key, callback);
    return callback;
  }, [cancelPendingGeometryRefresh, clearRetainedTarget, invalidateGeometry]);
  const registerBoard = useCallback((zone: DraftZone) => registerTarget(`board:${zone}`, { kind: "board", zone, column: null }), [registerTarget]);
  const registerColumn = useCallback((zone: DraftZone, column: number) => registerTarget(`column:${zone}:${column}`, { kind: "column", zone, column }), [registerTarget]);
  const registerCollapsedSideboard = useMemo(() => registerTarget("collapsed-sideboard", { kind: "collapsed-sideboard", zone: "sideboard", column: null }), [registerTarget]);
  const dispose = useCallback(() => {
    cancelPendingGeometryRefresh();
    retirePointer(false);
    conflictSettlement();
    clearRetainedTarget();
    clearLiftedDrag();
    for (const target of targetsRef.current.values()) observerRef.current?.unobserve(target.element);
    targetsRef.current.clear();
  }, [cancelPendingGeometryRefresh, clearLiftedDrag, clearRetainedTarget, conflictSettlement, retirePointer]);

  useEffect(() => {
    const observer = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(invalidateGeometry);
    const registeredTargets = targetsRef.current;
    observerRef.current = observer;
    for (const target of registeredTargets.values()) observer?.observe(target.element);
    const onGeometryChange = () => invalidateGeometry();
    window.addEventListener("scroll", onGeometryChange, true);
    window.addEventListener("resize", onGeometryChange);
    window.visualViewport?.addEventListener("resize", onGeometryChange);
    window.visualViewport?.addEventListener("scroll", onGeometryChange);
    return () => {
      window.removeEventListener("scroll", onGeometryChange, true);
      window.removeEventListener("resize", onGeometryChange);
      window.visualViewport?.removeEventListener("resize", onGeometryChange);
      window.visualViewport?.removeEventListener("scroll", onGeometryChange);
      for (const target of registeredTargets.values()) observer?.unobserve(target.element);
      observer?.disconnect();
      if (observerRef.current === observer) observerRef.current = null;
      cancelPendingGeometryRefresh();
      retirePointer(false);
      conflictSettlement();
      clearLiftedDrag();
    };
  }, [cancelPendingGeometryRefresh, clearLiftedDrag, conflictSettlement, invalidateGeometry, retirePointer]);

  // Escape cancels a held card, which flies back to where it was picked up.
  const holdingLiftedCard = liftedDrag?.phase === "dragging";
  useEffect(() => {
    if (!holdingLiftedCard) return;
    const cancelOnEscape = (event: KeyboardEvent) => {
      if (event.key !== "Escape" || sessionRef.current?.phase !== "dragging") return;
      event.preventDefault();
      retirePointer(true);
    };
    window.addEventListener("keydown", cancelOnEscape);
    return () => window.removeEventListener("keydown", cancelOnEscape);
  }, [holdingLiftedCard, retirePointer]);

  useEffect(() => {
    if (!options.enabled) retirePointer(false);
    if (!options.retainLastValidWorkspaceTarget) {
      clearRetainedTarget();
      if (sessionRef.current?.source.kind === "workspace") retirePointer(false);
    }
  }, [clearRetainedTarget, options.enabled, options.retainLastValidWorkspaceTarget, retirePointer]);

  const dropState = useCallback((zone: DraftZone): WorkspaceDropState => ({
    zoneActive: activeTargetRef.current?.zone === zone,
    column: activeTargetRef.current?.zone === zone ? activeTargetRef.current.column : null,
    row: activeTargetRef.current?.zone === zone ? activeTargetRef.current.row : null,
  }), []);

  return useMemo(() => ({
    announcement,
    activeTarget,
    liftedDrag,
    geometryRevision,
    registerLiftedElement,
    registerDropPlaceholder,
    landLiftedDrag,
    handlePointerDown,
    handleWorkspacePointerDown,
    handlePointerMove,
    handlePointerUp,
    handlePointerCancel,
    handleLostPointerCapture,
    consumeCompatibilityActivation,
    registerBoard,
    registerColumn,
    registerCollapsedSideboard,
    dropState,
    invalidateGeometry,
    dispose,
  }), [
    activeTarget, announcement, consumeCompatibilityActivation, dispose, dropState, geometryRevision,
    handleLostPointerCapture, handlePointerCancel, handlePointerDown, handlePointerMove,
    handleWorkspacePointerDown, landLiftedDrag, liftedDrag,
    handlePointerUp, invalidateGeometry, registerBoard, registerCollapsedSideboard, registerColumn,
    registerDropPlaceholder, registerLiftedElement,
  ]);
}

import { create } from "zustand";
import type { GameEvent, GameObject, GameState, LegalActionsResult, ObjectId, ReportedLife, Zone } from "../adapter/types";
import type { AnimationStep, PositionSnapshot } from "../animation/types";

/**
 * Life totals to show while an animation window is open.
 *
 * The engine commits one state snapshot per action, only once every step of that
 * action has played, so a snapshot-only readout holds still through a whole
 * combat and then jumps. Each entry here is an engine-reported
 * `LifeChanged.new_total` whose hit has already landed on screen, which lets the
 * readout tick per hit while staying engine-authoritative — no amount is ever
 * accumulated client-side.
 */
interface DisplayedLifeTotals {
  /**
   * The `gameStore.engineCommitEpoch` these totals were recorded under. A newer
   * committed snapshot supersedes them with no clearing step and no race against
   * the animation's own timers — the same epoch guard the mana-payment preview
   * uses in `game/manaPaymentPreview.ts`.
   */
  epoch: number;
  totals: Map<number, ReportedLife>;
  /**
   * Same lifetime as totals: commits invalidate the epoch; clears drop both maps.
   * A position is only comparable inside its own batch (the snapshot seq the
   * step was queued with), so each entry keeps both.
   */
  eventOrders: Map<number, { batch: number; order: number }>;
}

/** A creature's power and toughness as shown until the card that changes them
 *  has arrived on it, or lifted off it. */
export interface HeldPT {
  shown: GameObject;
  /** The committed object the hold is for: any other power or toughness shows at once. */
  committed: GameObject;
}

/** A step as queued, stamped with the `EngineSnapshot.seq` of the state it
 *  animates: once `gameStore.lastCommittedSeq` reaches it, that state (or a
 *  newer one that superseded it) has committed. */
export interface QueuedStep extends AnimationStep {
  snapshotSeq: number;
  /** The Director `play()` run this step belongs to. Absent for a direct enqueue. */
  runId?: number;
}

interface AnimationStoreState {
  queue: QueuedStep[];
  activeStep: QueuedStep | null;
  activeGeneration: number;
  presentationCancellationGeneration: number;
  isPlaying: boolean;
  positionRegistry: Map<number, DOMRect>;
  animationNewState: GameState | null;
  /** Batch announcements used to reserve the layout that this snapshot will draw. */
  animationNewEvents: readonly GameEvent[];
  animationLegalActionsByObject: LegalActionsResult["legalActionsByObject"];
  /** Draw replacements veil only hand surfaces, never a later zone's card. */
  drawVeils: ReadonlyMap<ObjectId, object>;
  displayedLife: DisplayedLifeTotals | null;
  /**
   * Objects the active step presents itself — e.g. the two cards a meld forge
   * lifts off the board — so their board cards hide until the step ends.
   * Step-scoped: every step change and queue clear resets it.
   */
  veiledObjectIds: ReadonlySet<number>;
  /**
   * Objects a card flight presents itself from launch to landing, so the
   * surfaces that render them hide until the flight releases them. Unlike
   * `veiledObjectIds`, a step change does not reset it, because a flight may
   * outlive its step. Only `clearQueue` resets it.
   */
  flightVeiledObjectIds: ReadonlySet<number>;
  /**
   * Which surfaces each flight veil hides. A flight holds only the surface a
   * card leaves, so an actionable card where it arrives is usable as soon as
   * it commits. A quiet removal and a pending cast (`"except-Stack"`, hiding
   * every surface except its stack entry) use the same scoped rule. Two quiet
   * removals keep `"all"`: a flight into Exile and an exile dissolve of a card
   * held by another permanent, because the card's ghost under its holder
   * mounts at commit while they still carry it.
   */
  flightVeilScopes: ReadonlyMap<number, ReadonlySet<FlightVeilScope>>;
  /** Display only: the game already has the new values. AttachLayer owns these. */
  heldPT: ReadonlyMap<ObjectId, HeldPT>;
  /** Whether the card VFX layer is mounted and initialised, so it presents
   *  steps as GL effects (the New style); Classic presents them otherwise. */
  cardVfxReady: boolean;
  /** Bumped whenever a pending-cast hold becomes visible. A hold can reveal
   *  itself (after its cast flight lands) without changing any veil it shares
   *  with the flight, so surfaces anchored to the hold re-read it on this tick. */
  pendingCastHoldShownAt: number;
  /**
   * The pace the Director last applied (speed preference × stack pressure), or
   * null when no run has been paced. Presentation reads this through
   * `usePresentationPace()`; the Director's clock reads it too.
   */
  pace: number | null;
  /**
   * The highest `snapshotSeq` handed to the presentation, kept after its steps
   * drain: a card flight may outlive its step and still owe its release to a
   * commit that is no longer queued here.
   */
  presentationSnapshotSeq: number;
  /**
   * The highest `snapshotSeq` whose commit this presentation will never see,
   * recorded when the dispatcher abandons in-flight work but keeps presenting
   * (a finished game). A veil hold at or below it settles on landing instead of
   * waiting for a commit that cannot come. Later snapshots carry higher stamps,
   * so a new session is unaffected.
   */
  abandonedSnapshotSeq: number;
}

/** An object-wide veil whose own hand card can finish its return flight. */
interface CancelledCastReturnVeil {
  readonly kind: "cancelled-cast-return";
  readonly complete: () => void;
}

export type FlightVeilScope = "all" | Zone | "except-Stack" | CancelledCastReturnVeil;

type FlightVeilState = Pick<AnimationStoreState, "flightVeiledObjectIds" | "flightVeilScopes">;

/** Whether the flight veil on `objectId` hides its surface in `zone`. A veil
 *  set directly through `flightVeiledObjectIds` (no scope record) hides every
 *  surface, matching the original object-wide hold. `"except-Stack"` hides
 *  every surface except the stack, and a full `"all"` hold still hides the
 *  stack while it lives. */
export function flightVeilCovers(state: FlightVeilState, objectId: ObjectId, zone?: Zone): boolean {
  return Boolean(flightVeilAt(state, objectId, zone));
}

/** Only the hand may interrupt a cancelled cast's return. A separate regular
 * hold on the same surface still requires full concealment. */
export function flightVeilAt(
  state: FlightVeilState,
  objectId: ObjectId,
  zone?: Zone,
): boolean | CancelledCastReturnVeil {
  const scopes = state.flightVeilScopes.get(objectId);
  if (!scopes) return state.flightVeiledObjectIds.has(objectId);
  let handReturn: CancelledCastReturnVeil | undefined;
  for (const scope of scopes) {
    if (typeof scope === "object") {
      if (zone !== "Hand") return true;
      handReturn = scope;
    } else if (zone === undefined || scope === "all" || scope === zone
      || (scope === "except-Stack" && zone !== "Stack")) {
      return true;
    }
  }
  return handReturn ?? false;
}

interface AnimationStoreActions {
  enqueueSteps: (steps: readonly AnimationStep[], snapshotSeq: number, runId?: number) => void;
  advanceStep: () => void;
  cancelPresentation: () => void;
  /** Set the one applied pace; null restores the speed preference. */
  setPace: (pace: number | null) => void;
  captureSnapshot: () => PositionSnapshot;
  registerPosition: (objectId: number, rect: DOMRect) => void;
  getPosition: (objectId: number) => DOMRect | undefined;
  setAnimationNewState: (state: GameState | null, actions?: LegalActionsResult["legalActionsByObject"], events?: readonly GameEvent[]) => void;
  holdDrawVeil: (id: ObjectId) => () => void;
  /** Show these power and toughness until the returned release. */
  holdPT: (id: ObjectId, hold: HeldPT) => () => void;
  /** Record an engine-reported life total whose hit has just landed on screen. */
  recordDisplayedLife: (
    members: readonly number[],
    reading: ReportedLife,
    engineCommitEpoch: number,
    sourceEventOrder: number,
    batchSeq: number,
  ) => void;
  /** Hide these objects' board cards for the rest of the active step. */
  veilObjects: (objectIds: readonly number[]) => void;
  /** Hide this object's card surfaces until its flight releases it. A `scope`
   *  limits the veil to the surfaces the flight is leaving. */
  veilFlight: (objectId: number, scope?: FlightVeilScope) => void;
  /** Release a flight veil (one scope, or all scopes when none is given). */
  unveilFlight: (objectId: number, scope?: FlightVeilScope) => void;
  setCardVfxReady: (ready: boolean) => void;
  /** Announce that a pending-cast hold is now drawn, so its anchors refresh. */
  notePendingCastHoldShown: () => void;
  /** Record that no snapshot handed to the presentation so far will commit. */
  abandonPendingSnapshotCommits: () => void;
  /** Drop every step. `keepFlightVeils` leaves the veils to their owners, for a
   *  clear that leaves effects still drawing: each releases its own on landing. */
  clearQueue: (options?: { keepFlightVeils?: boolean }) => void;
}

export type AnimationStore = AnimationStoreState & AnimationStoreActions;

const NO_VEILED_OBJECTS: ReadonlySet<number> = new Set();
const NO_FLIGHT_VEIL_SCOPES: ReadonlyMap<number, ReadonlySet<FlightVeilScope>> = new Map();

export const useAnimationStore = create<AnimationStore>()((set, get) => ({
  queue: [],
  activeStep: null,
  activeGeneration: 0,
  presentationCancellationGeneration: 0,
  isPlaying: false,
  positionRegistry: new Map(),
  animationNewState: null,
  animationNewEvents: [],
  animationLegalActionsByObject: undefined,
  drawVeils: new Map(),
  displayedLife: null,
  veiledObjectIds: NO_VEILED_OBJECTS,
  flightVeiledObjectIds: NO_VEILED_OBJECTS,
  flightVeilScopes: NO_FLIGHT_VEIL_SCOPES,
  heldPT: new Map(),
  cardVfxReady: false,
  pendingCastHoldShownAt: 0,
  pace: null,
  presentationSnapshotSeq: 0,
  abandonedSnapshotSeq: 0,

  enqueueSteps: (unstamped, snapshotSeq, runId) => {
    if (unstamped.length === 0) return;

    const steps = unstamped.map((step) => ({ ...step, snapshotSeq, runId }));
    const state = get();
    const { activeStep, queue } = state;
    // The newest snapshot the presentation has been handed, kept past the step
    // queue so a flight that outlives its step can still be settled on abandon.
    const presentationSnapshotSeq = Math.max(state.presentationSnapshotSeq, snapshotSeq);
    if (activeStep) {
      // Already animating — append to queue
      set({ queue: [...queue, ...steps], presentationSnapshotSeq });
    } else {
      // Nothing playing — promote first step immediately
      const [first, ...rest] = steps;
      set((state) => ({
        activeStep: first,
        activeGeneration: state.activeGeneration + 1,
        queue: rest,
        isPlaying: true,
        presentationSnapshotSeq,
      }));
    }
  },

  advanceStep: () => {
    const { queue } = get();
    if (queue.length > 0) {
      const [next, ...rest] = queue;
      set((state) => ({
        activeStep: next,
        activeGeneration: state.activeGeneration + 1,
        queue: rest,
        veiledObjectIds: NO_VEILED_OBJECTS,
      }));
    } else {
      set((state) => ({
        activeStep: null,
        activeGeneration: state.activeGeneration + 1,
        isPlaying: false,
        animationNewState: null,
        animationNewEvents: [],
        animationLegalActionsByObject: undefined,
        veiledObjectIds: NO_VEILED_OBJECTS,
        pace: null,
      }));
    }
  },

  cancelPresentation: () => set((state) => ({
    presentationCancellationGeneration: state.presentationCancellationGeneration + 1,
  })),

  setPace: (pace) => set({ pace }),

  captureSnapshot: () => {
    const snapshot: PositionSnapshot = new Map();
    const elements = document.querySelectorAll("[data-object-id]");
    for (const el of elements) {
      const id = Number(el.getAttribute("data-object-id"));
      if (!Number.isNaN(id)) {
        snapshot.set(id, el.getBoundingClientRect());
      }
    }
    return snapshot;
  },

  registerPosition: (objectId, rect) => {
    set((state) => {
      const newRegistry = new Map(state.positionRegistry);
      newRegistry.set(objectId, rect);
      return { positionRegistry: newRegistry };
    });
  },

  getPosition: (objectId) => get().positionRegistry.get(objectId),

  setAnimationNewState: (state, actions, events = []) => set({
    animationNewState: state, animationNewEvents: events, animationLegalActionsByObject: actions,
  }),

  holdDrawVeil: (id) => {
    const veil = {};
    set((state) => ({ drawVeils: new Map(state.drawVeils).set(id, veil) }));
    return () => set((state) => {
      if (state.drawVeils.get(id) !== veil) return state;
      const drawVeils = new Map(state.drawVeils);
      drawVeils.delete(id);
      return { drawVeils };
    });
  },

  holdPT: (id, hold) => {
    set((state) => ({ heldPT: new Map(state.heldPT).set(id, hold) }));
    return () => set((state) => {
      if (state.heldPT.get(id) !== hold) return state;
      const heldPT = new Map(state.heldPT);
      heldPT.delete(id);
      return { heldPT };
    });
  },

  recordDisplayedLife: (members, reading, engineCommitEpoch, sourceEventOrder, batchSeq) => {
    set((state) => {
      if (state.displayedLife && state.displayedLife.epoch > engineCommitEpoch) return state;
      // A commit landed since the last record, so those totals describe an older
      // snapshot and must not be carried forward beside this one.
      const previous = state.displayedLife?.epoch === engineCommitEpoch
        ? state.displayedLife
        : undefined;
      // Regrouped heads and delayed callbacks can land out of engine order.
      // Reject the whole side's stale reading before publishing any member.
      // Positions index one batch's event list, so a later batch (a larger queued
      // snapshot seq) always supersedes an earlier one, whichever epoch each beat
      // happened to be shown under.
      const isStale = (member: number) => {
        const seen = previous?.eventOrders.get(member);
        if (!seen) return false;
        return seen.batch > batchSeq || (seen.batch === batchSeq && seen.order > sourceEventOrder);
      };
      if (members.some(isStale)) return state;
      const totals = new Map(previous?.totals);
      const eventOrders = new Map(previous?.eventOrders);
      for (const member of members) {
        totals.set(member, reading);
        eventOrders.set(member, { batch: batchSeq, order: sourceEventOrder });
      }
      return { displayedLife: { epoch: engineCommitEpoch, totals, eventOrders } };
    });
  },

  veilObjects: (objectIds) => {
    set((state) => ({ veiledObjectIds: new Set([...state.veiledObjectIds, ...objectIds]) }));
  },

  veilFlight: (objectId, scope = "all") => {
    set((state) => {
      const existing = state.flightVeilScopes.get(objectId);
      const scopes = new Set(existing ?? []);
      scopes.add(scope);
      const flightVeilScopes = new Map(state.flightVeilScopes);
      flightVeilScopes.set(objectId, scopes);
      const flightVeiledObjectIds = existing?.size
        ? state.flightVeiledObjectIds
        : new Set([...state.flightVeiledObjectIds, objectId]);
      return { flightVeiledObjectIds, flightVeilScopes };
    });
  },

  unveilFlight: (objectId, scope) => {
    set((state) => {
      const existing = state.flightVeilScopes.get(objectId);
      const scopes = new Set(existing ?? []);
      if (scope === undefined) scopes.clear();
      else scopes.delete(scope);
      const flightVeilScopes = new Map(state.flightVeilScopes);
      if (scopes.size === 0) flightVeilScopes.delete(objectId);
      else flightVeilScopes.set(objectId, scopes);
      const flightVeiledObjectIds = new Set(state.flightVeiledObjectIds);
      if (scopes.size === 0) flightVeiledObjectIds.delete(objectId);
      else flightVeiledObjectIds.add(objectId);
      return { flightVeiledObjectIds, flightVeilScopes };
    });
  },

  setCardVfxReady: (ready) => set({ cardVfxReady: ready }),

  notePendingCastHoldShown: () => set((state) => ({
    pendingCastHoldShownAt: state.pendingCastHoldShownAt + 1,
  })),

  abandonPendingSnapshotCommits: () => set((state) => ({
    abandonedSnapshotSeq: Math.max(state.abandonedSnapshotSeq, state.presentationSnapshotSeq),
  })),

  clearQueue: (options) => set((state) => ({
    queue: [],
    activeStep: null,
    activeGeneration: state.activeGeneration + 1,
    presentationCancellationGeneration: state.presentationCancellationGeneration + 1,
    isPlaying: false,
    animationNewState: null,
    animationNewEvents: [],
    animationLegalActionsByObject: undefined,
    drawVeils: new Map(),
    displayedLife: null,
    veiledObjectIds: NO_VEILED_OBJECTS,
    flightVeiledObjectIds: options?.keepFlightVeils
      ? state.flightVeiledObjectIds
      : NO_VEILED_OBJECTS,
    flightVeilScopes: options?.keepFlightVeils
      ? state.flightVeilScopes
      : NO_FLIGHT_VEIL_SCOPES,
    pace: null,
  })),
}));

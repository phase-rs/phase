import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { StrictMode, useState } from "react";
import { afterEach, describe, expect, it, vi } from "vitest";

const motionState = vi.hoisted(() => ({ reduced: false }));

vi.mock("framer-motion", async (importOriginal) => ({
  ...await importOriginal<typeof import("framer-motion")>(),
  useReducedMotion: () => motionState.reduced,
}));

import type {
  DraftPickInteractionSnapshot,
  DraftDropDispatch,
  DraftDropRequest,
  WorkspaceDragSource,
} from "../workspace/useDraftWorkspaceDrag";
import { useDraftWorkspaceDrag } from "../workspace/useDraftWorkspaceDrag";
import type { PackDropAdmission, PackDropSettlement, PackDropSource } from "../PackDisplay";
import type { DraftPickOutcome } from "../../../stores/draftStore";

const card = {
  instance_id: "card-1", name: "Card One", set_code: "TST", collector_number: "1",
  rarity: "common", colors: [], cmc: 1, type_line: "Card",
};

function rect(left: number, top: number, right: number, bottom: number): DOMRect {
  return { left, top, right, bottom, width: right - left, height: bottom - top, x: left, y: top, toJSON: () => ({}) } as DOMRect;
}

function createWorkspaceSource(onDrop: WorkspaceDragSource["onDrop"]): WorkspaceDragSource {
  return {
    kind: "workspace",
    instanceIds: ["card-1"],
    cards: [card],
    canonicalTarget: { zone: "deck", column: 0, row: 0 },
    previewWidth: 146,
    previewHeight: 204,
    onDrop,
  };
}

function firePointerActivation(
  element: Element,
  type: "click" | "dblclick",
  { detail, pointerId, pointerType }: { detail: number; pointerId: number; pointerType: string },
) {
  fireEvent(element, new PointerEvent(type, { bubbles: true, detail, pointerId, pointerType }));
}

function createInteraction() {
  let snapshot: DraftPickInteractionSnapshot = { interactionGeneration: 1, interactionGenerationCause: "lifecycle", pickInteractionLocked: false, pendingPickIntent: null };
  const listeners = new Set<() => void>();
  return {
    read: () => snapshot,
    subscribe: (listener: () => void) => { listeners.add(listener); return () => listeners.delete(listener); },
    publish(next: DraftPickInteractionSnapshot) { snapshot = next; for (const listener of listeners) listener(); },
    listenerCount: () => listeners.size,
  };
}

function installGeometryHarness() {
  let nextFrame = 1;
  const frames = new Map<number, FrameRequestCallback>();
  const requestAnimationFrame = vi.fn((callback: FrameRequestCallback) => {
    const handle = nextFrame;
    nextFrame += 1;
    frames.set(handle, callback);
    return handle;
  });
  const cancelAnimationFrame = vi.fn();
  const observers: Array<{ emit(): void }> = [];
  class ControlledResizeObserver {
    constructor(private readonly callback: ResizeObserverCallback) {
      observers.push(this);
    }

    observe = vi.fn();
    unobserve = vi.fn();
    disconnect = vi.fn();
    emit() {
      this.callback([], this as unknown as ResizeObserver);
    }
  }
  vi.stubGlobal("requestAnimationFrame", requestAnimationFrame);
  vi.stubGlobal("cancelAnimationFrame", cancelAnimationFrame);
  vi.stubGlobal("ResizeObserver", ControlledResizeObserver);
  return { cancelAnimationFrame, frames, observers, requestAnimationFrame };
}

function Harness({ interaction, onDrop, onAdmission = vi.fn(), onSettled, expanded = false, enabled = true, retainLastValidWorkspaceTarget = false, targetPresent = true, targetVersion = 0, sourceOverride, workspaceSourceOverride, workspaceTouchEnabled = false, secondaryActivation, onController, liftedElement = false, placeholder = false, onRender }: {
  interaction: ReturnType<typeof createInteraction>;
  onDrop(request: DraftDropRequest): DraftDropDispatch;
  onAdmission?: (admission: PackDropAdmission) => void;
  onSettled: (result: PackDropSettlement) => void;
  expanded?: boolean;
  enabled?: boolean;
  retainLastValidWorkspaceTarget?: boolean;
  targetPresent?: boolean;
  targetVersion?: number;
  sourceOverride?: PackDropSource;
  workspaceSourceOverride?: WorkspaceDragSource;
  workspaceTouchEnabled?: boolean;
  secondaryActivation?: { readonly surface: "pack" | "workspace"; readonly sourceInstanceId: string };
  onController?(controller: ReturnType<typeof useDraftWorkspaceDrag>): void;
  /** Renders the lifted card's element, which the controller moves. */
  liftedElement?: boolean;
  /** Renders a drop placeholder for the controller to measure. */
  placeholder?: boolean;
  onRender?(): void;
}) {
  onRender?.();
  const [clicks, setClicks] = useState(0);
  const [doubleClicks, setDoubleClicks] = useState(0);
  const drag = useDraftWorkspaceDrag({
    enabled,
    retainLastValidWorkspaceTarget,
    readPickInteraction: interaction.read,
    subscribePickInteraction: interaction.subscribe,
    onDrop: onDrop as never,
    resolveCollapsedSideboardColumn: () => 2,
  });
  onController?.(drag);
  const source: PackDropSource = sourceOverride ?? {
    kind: "pick" as const,
    authorityId: "card-1",
    sourceInstanceId: "card-1",
    instanceIds: ["card-1"] as const,
    cards: [card],
    sourceIndices: [0],
    interactionGeneration: 1,
    previewWidth: 146,
    previewHeight: 204,
    previewImages: [],
    onAdmission,
    onSettled,
  };
  return (
    <div>
      <div
        data-testid="source"
        onPointerDown={(event) => workspaceSourceOverride
          ? drag.handleWorkspacePointerDown(event, workspaceSourceOverride, workspaceTouchEnabled)
          : drag.handlePointerDown(event, source)}
        onPointerMove={drag.handlePointerMove}
        onPointerUp={drag.handlePointerUp}
        onPointerCancel={drag.handlePointerCancel}
        onLostPointerCapture={drag.handleLostPointerCapture}
        onClick={(event) => {
          const pointerEvent = event.nativeEvent as PointerEvent;
          if (!drag.consumeCompatibilityActivation({
            kind: "click", detail: event.detail, pointerId: pointerEvent.pointerId ?? null,
            pointerType: pointerEvent.pointerType, surface: workspaceSourceOverride ? "workspace" : "pack",
            sourceInstanceId: workspaceSourceOverride?.instanceIds[0] ?? source.sourceInstanceId,
          })) setClicks((count) => count + 1);
        }}
        onDoubleClick={(event) => {
          const pointerEvent = event.nativeEvent as PointerEvent;
          if (!drag.consumeCompatibilityActivation({
            kind: "double-click", detail: event.detail, pointerId: pointerEvent.pointerId ?? null,
            pointerType: pointerEvent.pointerType, surface: workspaceSourceOverride ? "workspace" : "pack",
            sourceInstanceId: workspaceSourceOverride?.instanceIds[0] ?? source.sourceInstanceId,
          })) setDoubleClicks((count) => count + 1);
        }}
      />
      {secondaryActivation !== undefined && (
        <button
          type="button"
          data-testid="secondary-activation"
          onClick={(event) => {
            const pointerEvent = event.nativeEvent as PointerEvent;
            if (!drag.consumeCompatibilityActivation({
              kind: "click", detail: event.detail, pointerId: pointerEvent.pointerId ?? null,
              pointerType: pointerEvent.pointerType, ...secondaryActivation,
            })) setClicks((count) => count + 1);
          }}
        />
      )}
      {expanded ? (
        <>
          <div data-testid="deck-board" ref={drag.registerBoard("deck")} />
          <div data-testid="deck-column-0" ref={drag.registerColumn("deck", 0)}>
            <div data-testid="deck-column-0-row-0" data-board-row="0" />
            <div data-testid="deck-column-0-row-1" data-board-row="1" />
          </div>
          <div data-testid="deck-column-1" ref={drag.registerColumn("deck", 1)} />
          <div data-testid="sideboard-board" ref={drag.registerBoard("sideboard")} />
          <div data-testid="sideboard-column-0" ref={drag.registerColumn("sideboard", 0)} />
        </>
      ) : targetPresent && <div key={targetVersion} data-testid="target" ref={drag.registerCollapsedSideboard} />}
      <button type="button" onClick={drag.dispose}>dispose</button>
      {liftedElement && drag.liftedDrag !== null && (
        <div key={drag.liftedDrag.token} data-testid="lifted" ref={drag.registerLiftedElement} />
      )}
      {placeholder && (
        // Like the workspace, it shows the last target React committed for the drag.
        <div
          data-testid="placeholder"
          ref={drag.registerDropPlaceholder}
          data-drop-placeholder-token={drag.liftedDrag?.token}
          data-drop-placeholder-zone={drag.activeTarget?.zone}
          data-drop-placeholder-column={drag.activeTarget?.column}
          data-drop-placeholder-row={drag.activeTarget?.row ?? ""}
        />
      )}
      <output data-testid="clicks">{clicks}:{doubleClicks}</output>
      <output data-testid="announcement">{drag.announcement}</output>
      <output data-testid="deck-drop-state">{JSON.stringify(drag.dropState("deck"))}</output>
      <output data-testid="active-target">{JSON.stringify(drag.activeTarget)}</output>
      <output data-testid="geometry-revision">{drag.geometryRevision}</output>
      <output data-testid="preview">{drag.liftedDrag === null ? "" : JSON.stringify({
        ids: drag.liftedDrag.source.instanceIds,
        cards: drag.liftedDrag.source.cards.map((entry) => entry.instance_id),
        phase: drag.liftedDrag.phase,
      })}</output>
    </div>
  );
}

afterEach(() => {
  cleanup();
  motionState.reduced = false;
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

describe("useDraftWorkspaceDrag", () => {
  function startLiftedWorkspaceDrag(
    pointerId: number,
    { pointerType = "mouse" }: { pointerType?: "mouse" | "touch" } = {},
  ) {
    const source = screen.getByTestId("source");
    source.setPointerCapture = vi.fn();
    source.releasePointerCapture = vi.fn();
    source.getBoundingClientRect = () => rect(100, 200, 246, 404);
    fireEvent.pointerDown(source, { button: 0, clientX: 130, clientY: 250, isPrimary: true, pointerId, pointerType });
    fireEvent.pointerMove(source, { clientX: 140, clientY: 260, pointerId, pointerType });
    return source;
  }

  function liftedPhase(): string | undefined {
    const text = screen.getByTestId("preview").textContent;
    return text === null || text === "" ? undefined : (JSON.parse(text) as { phase: string }).phase;
  }

  it("lifts_a_copy_that_follows_the_pointer_with_its_grab_offset_once_per_frame", () => {
    const geometry = installGeometryHarness();
    render(
      <Harness
        interaction={createInteraction()}
        onDrop={vi.fn() as never}
        onSettled={vi.fn()}
        workspaceSourceOverride={createWorkspaceSource(vi.fn(() => true))}
        liftedElement
      />,
    );
    screen.getByTestId("target").getBoundingClientRect = () => rect(0, 0, 1000, 700);
    const source = startLiftedWorkspaceDrag(7);

    // Grabbed 30px right of and 50px below the card's corner, which stays at that offset.
    const lifted = screen.getByTestId("lifted");
    expect(lifted.style.transform).toBe("translate3d(110px, 210px, 0px)");
    expect(liftedPhase()).toBe("dragging");

    fireEvent.pointerMove(source, { clientX: 200, clientY: 300, pointerId: 7, pointerType: "mouse" });
    fireEvent.pointerMove(source, { clientX: 230, clientY: 320, pointerId: 7, pointerType: "mouse" });
    expect(geometry.requestAnimationFrame).toHaveBeenCalledOnce();
    expect(lifted.style.transform).toBe("translate3d(110px, 210px, 0px)");
    act(() => geometry.frames.get(1)!(0));
    expect(lifted.style.transform).toBe("translate3d(200px, 270px, 0px)");

    fireEvent.pointerMove(source, { clientX: 260, clientY: 330, pointerId: 7, pointerType: "mouse" });
    expect(geometry.requestAnimationFrame).toHaveBeenCalledTimes(2);
    act(() => geometry.frames.get(2)!(0));
    expect(lifted.style.transform).toBe("translate3d(230px, 280px, 0px)");
  });

  it("keeps_pointer_moves_inside_one_target_out_of_react_renders", () => {
    let renders = 0;
    render(
      <Harness
        interaction={createInteraction()}
        onDrop={vi.fn() as never}
        onSettled={vi.fn()}
        workspaceSourceOverride={createWorkspaceSource(vi.fn(() => true))}
        expanded
        liftedElement
        onRender={() => { renders += 1; }}
      />,
    );
    const source = screen.getByTestId("source");
    source.setPointerCapture = vi.fn();
    source.releasePointerCapture = vi.fn();
    screen.getByTestId("deck-board").getBoundingClientRect = () => rect(0, 0, 200, 200);
    screen.getByTestId("deck-column-0").getBoundingClientRect = () => rect(0, 0, 100, 200);
    screen.getByTestId("deck-column-1").getBoundingClientRect = () => rect(100, 0, 200, 200);

    fireEvent.pointerDown(source, { button: 0, clientX: 20, clientY: 20, isPrimary: true, pointerId: 8, pointerType: "mouse" });
    fireEvent.pointerMove(source, { clientX: 30, clientY: 30, pointerId: 8, pointerType: "mouse" });
    expect(screen.getByTestId("active-target")).toHaveTextContent('{"zone":"deck","column":0,"row":null}');
    const rendersAfterLift = renders;

    for (let step = 1; step <= 12; step += 1) {
      fireEvent.pointerMove(source, { clientX: 30 + step * 5, clientY: 30 + step * 10, pointerId: 8, pointerType: "mouse" });
    }
    expect(renders).toBe(rendersAfterLift);

    fireEvent.pointerMove(source, { clientX: 150, clientY: 60, pointerId: 8, pointerType: "mouse" });
    expect(screen.getByTestId("active-target")).toHaveTextContent('{"zone":"deck","column":1,"row":null}');
    expect(renders).toBeGreaterThan(rendersAfterLift);
    const rendersAfterRetarget = renders;
    fireEvent.pointerMove(source, { clientX: 160, clientY: 80, pointerId: 8, pointerType: "mouse" });
    fireEvent.pointerMove(source, { clientX: 190, clientY: 150, pointerId: 8, pointerType: "mouse" });
    expect(renders).toBe(rendersAfterRetarget);
  });

  it("starts_a_mouse_drag_after_4px_and_keeps_the_wider_touch_threshold", () => {
    render(
      <Harness
        interaction={createInteraction()}
        onDrop={vi.fn() as never}
        onSettled={vi.fn()}
        workspaceTouchEnabled
        workspaceSourceOverride={createWorkspaceSource(vi.fn(() => false))}
      />,
    );
    const source = screen.getByTestId("source");
    source.setPointerCapture = vi.fn();
    source.releasePointerCapture = vi.fn();
    screen.getByTestId("target").getBoundingClientRect = () => rect(0, 0, 100, 100);

    fireEvent.pointerDown(source, { button: 0, clientX: 10, clientY: 10, isPrimary: true, pointerId: 9, pointerType: "mouse" });
    fireEvent.pointerMove(source, { clientX: 14, clientY: 10, pointerId: 9, pointerType: "mouse" });
    expect(liftedPhase()).toBeUndefined();
    fireEvent.pointerMove(source, { clientX: 15, clientY: 10, pointerId: 9, pointerType: "mouse" });
    expect(liftedPhase()).toBe("dragging");
    fireEvent.pointerCancel(source, { pointerId: 9, pointerType: "mouse" });
    expect(liftedPhase()).toBeUndefined();

    fireEvent.pointerDown(source, { button: 0, clientX: 10, clientY: 10, isPrimary: true, pointerId: 10, pointerType: "touch" });
    fireEvent.pointerMove(source, { clientX: 20, clientY: 10, pointerId: 10, pointerType: "touch" });
    expect(liftedPhase()).toBeUndefined();
    fireEvent.pointerMove(source, { clientX: 21, clientY: 10, pointerId: 10, pointerType: "touch" });
    expect(liftedPhase()).toBe("dragging");
  });

  it.each(["workspace", "pack"] as const)("flies_a_dropped_%s_card_to_its_placeholder_and_retires_it_after_the_flight", (kind) => {
    installGeometryHarness();
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    let controller!: ReturnType<typeof useDraftWorkspaceDrag>;
    const onWorkspaceDrop = vi.fn(() => true);
    const onDrop = vi.fn((request: DraftDropRequest): DraftDropDispatch => ({
      requestToken: request.requestToken,
      interactionGeneration: 1,
      outcome: new Promise(() => undefined),
    }));
    render(
      <Harness
        interaction={createInteraction()}
        onDrop={onDrop}
        onSettled={vi.fn()}
        {...(kind === "workspace" ? { workspaceSourceOverride: createWorkspaceSource(onWorkspaceDrop) } : {})}
        liftedElement
        placeholder
        onController={(next) => { controller = next; }}
      />,
    );
    screen.getByTestId("target").getBoundingClientRect = () => rect(0, 0, 1000, 700);
    screen.getByTestId("placeholder").getBoundingClientRect = () => rect(500, 300, 573, 402);
    const source = startLiftedWorkspaceDrag(11);
    const lifted = screen.getByTestId("lifted");
    fireEvent.pointerUp(source, { clientX: 140, clientY: 260, pointerId: 11, pointerType: "mouse" });

    expect(kind === "workspace" ? onWorkspaceDrop : onDrop).toHaveBeenCalledOnce();
    expect(liftedPhase()).toBe("dropping");
    expect(lifted.style.transition).toBe("transform 150ms ease-out, opacity 150ms ease-out");
    // The grabbed card covers the placeholder, scaled to its width.
    expect(lifted.style.transform).toBe("translate3d(500px, 300px, 0px) scale(0.5)");

    if (kind === "workspace") {
      act(() => controller.landLiftedDrag(controller.liftedDrag!.token, { left: 600, top: 320, width: 146, height: 204 }));
      expect(lifted.style.transform).toBe("translate3d(600px, 320px, 0px) scale(1)");
    }
    act(() => vi.advanceTimersByTime(199));
    expect(liftedPhase()).toBe("dropping");
    act(() => vi.advanceTimersByTime(1));
    expect(liftedPhase()).toBeUndefined();
  });

  it.each(["workspace", "pack"] as const)("never_flies_a_%s_drop_released_between_rows_to_the_stale_row_placeholder", (kind) => {
    installGeometryHarness();
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    let controller!: ReturnType<typeof useDraftWorkspaceDrag>;
    const onWorkspaceDrop = vi.fn(() => true);
    const onDrop = vi.fn((request: DraftDropRequest): DraftDropDispatch => ({
      requestToken: request.requestToken,
      interactionGeneration: 1,
      outcome: new Promise(() => undefined),
    }));
    render(
      <Harness
        interaction={createInteraction()}
        onDrop={onDrop}
        onSettled={vi.fn()}
        {...(kind === "workspace" ? { workspaceSourceOverride: createWorkspaceSource(onWorkspaceDrop) } : {})}
        expanded
        liftedElement
        placeholder
        onController={(next) => { controller = next; }}
      />,
    );
    screen.getByTestId("deck-board").getBoundingClientRect = () => rect(0, 0, 200, 200);
    screen.getByTestId("deck-column-0").getBoundingClientRect = () => rect(0, 0, 100, 200);
    screen.getByTestId("deck-column-0-row-0").getBoundingClientRect = () => rect(0, 0, 100, 96);
    screen.getByTestId("deck-column-0-row-1").getBoundingClientRect = () => rect(0, 104, 100, 200);
    const placeholder = screen.getByTestId("placeholder");
    placeholder.getBoundingClientRect = () => rect(10, 20, 83, 122);
    const source = screen.getByTestId("source");
    source.setPointerCapture = vi.fn();
    source.releasePointerCapture = vi.fn();
    source.getBoundingClientRect = () => rect(300, 300, 446, 504);

    fireEvent.pointerDown(source, { button: 0, clientX: 330, clientY: 350, isPrimary: true, pointerId: 15, pointerType: "mouse" });
    fireEvent.pointerMove(source, { clientX: 50, clientY: 50, pointerId: 15, pointerType: "mouse" });
    expect(placeholder).toHaveAttribute("data-drop-placeholder-row", "0");
    const lifted = screen.getByTestId("lifted");
    const held = lifted.style.transform;
    // Released in the gap between the rows before the placeholder could follow.
    fireEvent.pointerUp(source, { clientX: 50, clientY: 100, pointerId: 15, pointerType: "mouse" });

    if (kind === "workspace") {
      expect(onWorkspaceDrop).toHaveBeenCalledWith({ zone: "deck", column: 0 });
    } else {
      expect(onDrop).toHaveBeenCalledWith(expect.objectContaining({ destination: "deck", placementHint: { column: 0 } }));
    }
    expect(liftedPhase()).toBe("dropping");
    expect(lifted.style.transform).toBe(held);
    expect(lifted.style.opacity).toBe("0");
    if (kind === "workspace") {
      // The committed card slot still receives the flight.
      act(() => controller.landLiftedDrag(controller.liftedDrag!.token, { left: 600, top: 320, width: 146, height: 204 }));
      expect(lifted.style.transform).toBe("translate3d(600px, 320px, 0px) scale(1)");
      expect(lifted.style.opacity).toBe("");
    }
    act(() => vi.advanceTimersByTime(200));
    expect(liftedPhase()).toBeUndefined();
  });

  it("flies_a_drop_to_the_placeholder_only_when_it_shows_the_released_row", () => {
    installGeometryHarness();
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    const onDrop = vi.fn((request: DraftDropRequest): DraftDropDispatch => ({
      requestToken: request.requestToken,
      interactionGeneration: 1,
      outcome: new Promise(() => undefined),
    }));
    render(<Harness interaction={createInteraction()} onDrop={onDrop} onSettled={vi.fn()} expanded liftedElement placeholder />);
    screen.getByTestId("deck-board").getBoundingClientRect = () => rect(0, 0, 200, 200);
    screen.getByTestId("deck-column-0").getBoundingClientRect = () => rect(0, 0, 100, 200);
    screen.getByTestId("deck-column-0-row-0").getBoundingClientRect = () => rect(0, 0, 100, 96);
    screen.getByTestId("deck-column-0-row-1").getBoundingClientRect = () => rect(0, 104, 100, 200);
    screen.getByTestId("placeholder").getBoundingClientRect = () => rect(10, 20, 83, 122);
    const source = screen.getByTestId("source");
    source.setPointerCapture = vi.fn();
    source.releasePointerCapture = vi.fn();
    source.getBoundingClientRect = () => rect(300, 300, 446, 504);

    fireEvent.pointerDown(source, { button: 0, clientX: 330, clientY: 350, isPrimary: true, pointerId: 16, pointerType: "mouse" });
    fireEvent.pointerMove(source, { clientX: 50, clientY: 50, pointerId: 16, pointerType: "mouse" });
    fireEvent.pointerUp(source, { clientX: 55, clientY: 60, pointerId: 16, pointerType: "mouse" });

    expect(onDrop).toHaveBeenCalledWith(expect.objectContaining({ placementHint: { column: 0, row: 0 } }));
    expect(screen.getByTestId("lifted").style.transform).toBe("translate3d(10px, 20px, 0px) scale(0.5)");
  });

  it.each([
    { source: "pack", ending: "Escape" },
    { source: "pack", ending: "valid drop" },
    { source: "workspace", ending: "Escape" },
    { source: "workspace", ending: "valid drop" },
  ] as const)("lets_keyboard_activation_between_a_$source drag $ending and_its_release_through_without_unfencing_the_trailing_click", async ({ source: kind, ending }) => {
    const onDrop = vi.fn((request: DraftDropRequest): DraftDropDispatch => ({
      requestToken: request.requestToken,
      interactionGeneration: 1,
      outcome: Promise.resolve({ status: "ignored", reason: "busy" }),
    }));
    render(
      <Harness
        interaction={createInteraction()}
        onDrop={onDrop}
        onSettled={vi.fn()}
        {...(kind === "workspace" ? { workspaceSourceOverride: createWorkspaceSource(() => false) } : {})}
      />,
    );
    const source = screen.getByTestId("source");
    source.setPointerCapture = vi.fn();
    source.releasePointerCapture = vi.fn();
    screen.getByTestId("target").getBoundingClientRect = () => rect(0, 0, 100, 100);

    fireEvent.pointerDown(source, { button: 0, clientX: 10, clientY: 10, isPrimary: true, pointerId: 1, pointerType: "mouse" });
    fireEvent.pointerMove(source, { clientX: 40, clientY: 40, pointerId: 1, pointerType: "mouse" });
    if (ending === "Escape") {
      fireEvent.keyDown(window, { key: "Escape" });
      // Space on the focused card while the mouse button is still held.
      fireEvent.click(source, { detail: 0 });
      expect(screen.getByTestId("clicks")).toHaveTextContent("1:0");
      fireEvent.pointerUp(source, { clientX: 40, clientY: 40, pointerId: 1, pointerType: "mouse" });
    } else {
      fireEvent.pointerUp(source, { clientX: 40, clientY: 40, pointerId: 1, pointerType: "mouse" });
      fireEvent.click(source, { detail: 0 });
      expect(screen.getByTestId("clicks")).toHaveTextContent("1:0");
    }
    firePointerActivation(source, "click", { detail: 1, pointerId: 1, pointerType: "mouse" });
    expect(screen.getByTestId("clicks")).toHaveTextContent("1:0");

    fireEvent.click(source, { detail: 0 });
    expect(screen.getByTestId("clicks")).toHaveTextContent("2:0");
    // A fresh press once the drop has settled.
    await act(async () => Promise.resolve());
    fireEvent.pointerDown(source, { button: 0, clientX: 10, clientY: 10, isPrimary: true, pointerId: 1, pointerType: "mouse" });
    fireEvent.pointerUp(source, { clientX: 10, clientY: 10, pointerId: 1, pointerType: "mouse" });
    firePointerActivation(source, "click", { detail: 1, pointerId: 1, pointerType: "mouse" });
    expect(screen.getByTestId("clicks")).toHaveTextContent("3:0");
  });

  it.each(["Escape", "pointercancel", "lost capture", "release outside every target"] as const)(
    "keeps_the_click_trailing_a_pack_drag_cancelled_by_%s_from_activating_the_card",
    (ending) => {
      render(<Harness interaction={createInteraction()} onDrop={vi.fn() as never} onSettled={vi.fn()} />);
      const source = screen.getByTestId("source");
      source.setPointerCapture = vi.fn();
      source.releasePointerCapture = vi.fn();
      screen.getByTestId("target").getBoundingClientRect = () => rect(0, 0, 100, 100);

      fireEvent.pointerDown(source, { button: 0, clientX: 10, clientY: 10, isPrimary: true, pointerId: 1, pointerType: "mouse" });
      fireEvent.pointerMove(source, { clientX: 40, clientY: 40, pointerId: 1, pointerType: "mouse" });
      expect(liftedPhase()).toBe("dragging");
      if (ending === "Escape") fireEvent.keyDown(window, { key: "Escape" });
      else if (ending === "pointercancel") fireEvent.pointerCancel(source, { pointerId: 1, pointerType: "mouse" });
      else if (ending === "lost capture") fireEvent.lostPointerCapture(source, { pointerId: 1, pointerType: "mouse" });
      fireEvent.pointerUp(source, { clientX: ending === "release outside every target" ? 900 : 40, clientY: 40, pointerId: 1, pointerType: "mouse" });
      expect(screen.getByTestId("announcement")).toHaveTextContent("Pick cancelled.");
      firePointerActivation(source, "click", { detail: 1, pointerId: 1, pointerType: "mouse" });
      expect(screen.getByTestId("clicks")).toHaveTextContent("0:0");

      // A fresh press, and keyboard activation, still activate the card.
      fireEvent.pointerDown(source, { button: 0, clientX: 10, clientY: 10, isPrimary: true, pointerId: 1, pointerType: "mouse" });
      fireEvent.pointerUp(source, { clientX: 10, clientY: 10, pointerId: 1, pointerType: "mouse" });
      firePointerActivation(source, "click", { detail: 1, pointerId: 1, pointerType: "mouse" });
      expect(screen.getByTestId("clicks")).toHaveTextContent("1:0");
      fireEvent.click(source, { detail: 0 });
      expect(screen.getByTestId("clicks")).toHaveTextContent("2:0");
    },
  );

  it.each(["invalid drop", "release outside every target", "pointercancel", "lost capture", "Escape"] as const)(
    "flies_the_lifted_card_back_to_its_origin_after_%s",
    (ending) => {
      installGeometryHarness();
      vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
      const onWorkspaceDrop = vi.fn(() => false);
      render(
        <Harness
          interaction={createInteraction()}
          onDrop={vi.fn() as never}
          onSettled={vi.fn()}
          workspaceSourceOverride={createWorkspaceSource(onWorkspaceDrop)}
          liftedElement
          placeholder
        />,
      );
      screen.getByTestId("target").getBoundingClientRect = () => rect(0, 0, 1000, 700);
      screen.getByTestId("placeholder").getBoundingClientRect = () => rect(500, 300, 573, 402);
      const source = startLiftedWorkspaceDrag(12);
      const lifted = screen.getByTestId("lifted");
      // The source slot is measured again, so a scrolled board still receives the card.
      source.getBoundingClientRect = () => rect(110, 180, 256, 384);

      if (ending === "invalid drop") fireEvent.pointerUp(source, { clientX: 140, clientY: 260, pointerId: 12, pointerType: "mouse" });
      else if (ending === "release outside every target") fireEvent.pointerUp(source, { clientX: 1010, clientY: 260, pointerId: 12, pointerType: "mouse" });
      else if (ending === "pointercancel") fireEvent.pointerCancel(source, { pointerId: 12, pointerType: "mouse" });
      else if (ending === "lost capture") fireEvent.lostPointerCapture(source, { pointerId: 12, pointerType: "mouse" });
      else fireEvent.keyDown(window, { key: "Escape" });

      expect(onWorkspaceDrop).toHaveBeenCalledTimes(ending === "invalid drop" ? 1 : 0);
      expect(liftedPhase()).toBe("returning");
      expect(lifted.style.transform).toBe("translate3d(110px, 180px, 0px) scale(1)");
      expect(screen.getByTestId("active-target")).toHaveTextContent("null");
      act(() => vi.advanceTimersByTime(200));
      expect(liftedPhase()).toBeUndefined();
    },
  );

  it("drops_and_cancels_without_a_flight_under_reduced_motion", () => {
    motionState.reduced = true;
    render(
      <Harness
        interaction={createInteraction()}
        onDrop={vi.fn() as never}
        onSettled={vi.fn()}
        workspaceSourceOverride={createWorkspaceSource(vi.fn(() => true))}
        liftedElement
        placeholder
      />,
    );
    screen.getByTestId("target").getBoundingClientRect = () => rect(0, 0, 1000, 700);
    screen.getByTestId("placeholder").getBoundingClientRect = () => rect(500, 300, 573, 402);

    const source = startLiftedWorkspaceDrag(13);
    expect(screen.getByTestId("lifted").style.transform).toBe("translate3d(110px, 210px, 0px)");
    fireEvent.pointerUp(source, { clientX: 140, clientY: 260, pointerId: 13, pointerType: "mouse" });
    expect(liftedPhase()).toBeUndefined();

    startLiftedWorkspaceDrag(14);
    expect(liftedPhase()).toBe("dragging");
    fireEvent.pointerCancel(source, { pointerId: 14, pointerType: "mouse" });
    expect(liftedPhase()).toBeUndefined();
  });

  it("coalesces_geometry_refreshes_without_clearing_the_active_workspace_target", () => {
    const geometry = installGeometryHarness();
    const interaction = createInteraction();
    render(
      <Harness
        interaction={interaction}
        onDrop={vi.fn() as never}
        onSettled={vi.fn()}
        workspaceSourceOverride={createWorkspaceSource(vi.fn(() => true))}
        expanded
      />,
    );
    const source = screen.getByTestId("source");
    source.setPointerCapture = vi.fn();
    source.releasePointerCapture = vi.fn();
    screen.getByTestId("deck-board").getBoundingClientRect = () => rect(0, 0, 200, 200);
    screen.getByTestId("deck-column-0").getBoundingClientRect = () => rect(0, 0, 100, 200);

    fireEvent.pointerDown(source, { button: 0, clientX: 10, clientY: 10, isPrimary: true, pointerId: 100, pointerType: "mouse" });
    fireEvent.pointerMove(source, { clientX: 50, clientY: 50, pointerId: 100, pointerType: "mouse" });
    expect(screen.getByTestId("active-target")).toHaveTextContent('{"zone":"deck","column":0,"row":null}');

    act(() => {
      geometry.observers.forEach((observer) => observer.emit());
      geometry.observers.forEach((observer) => observer.emit());
    });

    expect(geometry.requestAnimationFrame).toHaveBeenCalledOnce();
    expect(screen.getByTestId("active-target")).toHaveTextContent('{"zone":"deck","column":0,"row":null}');
    act(() => geometry.frames.get(1)!(0));
    expect(screen.getByTestId("geometry-revision")).toHaveTextContent("1");
    expect(screen.getByTestId("active-target")).toHaveTextContent('{"zone":"deck","column":0,"row":null}');
  });

  it("lets_direct_pointer_movement_and_pointer_up_beat_a_stale_geometry_frame", () => {
    const geometry = installGeometryHarness();
    const interaction = createInteraction();
    const onWorkspaceDrop = vi.fn(() => true);
    render(
      <Harness
        interaction={interaction}
        onDrop={vi.fn() as never}
        onSettled={vi.fn()}
        workspaceSourceOverride={createWorkspaceSource(onWorkspaceDrop)}
        expanded
      />,
    );
    const source = screen.getByTestId("source");
    source.setPointerCapture = vi.fn();
    source.releasePointerCapture = vi.fn();
    screen.getByTestId("deck-board").getBoundingClientRect = () => rect(0, 0, 200, 200);
    screen.getByTestId("deck-column-0").getBoundingClientRect = () => rect(0, 0, 100, 200);
    screen.getByTestId("sideboard-board").getBoundingClientRect = () => rect(220, 0, 420, 200);
    screen.getByTestId("sideboard-column-0").getBoundingClientRect = () => rect(220, 0, 320, 200);

    fireEvent.pointerDown(source, { button: 0, clientX: 10, clientY: 10, isPrimary: true, pointerId: 101, pointerType: "mouse" });
    fireEvent.pointerMove(source, { clientX: 50, clientY: 50, pointerId: 101, pointerType: "mouse" });
    act(() => geometry.observers.forEach((observer) => observer.emit()));
    fireEvent.pointerMove(source, { clientX: 270, clientY: 50, pointerId: 101, pointerType: "mouse" });
    act(() => geometry.frames.get(1)!(0));

    expect(screen.getByTestId("active-target")).toHaveTextContent('{"zone":"sideboard","column":0,"row":null}');
    expect(screen.getByTestId("preview")).toHaveTextContent('"phase":"dragging"');
    expect(screen.getByTestId("geometry-revision")).toHaveTextContent("0");
    fireEvent.pointerUp(source, { clientX: 270, clientY: 50, pointerId: 101, pointerType: "mouse" });
    expect(onWorkspaceDrop).toHaveBeenCalledWith({ zone: "sideboard", column: 0 });
    act(() => geometry.frames.get(1)!(0));
    expect(onWorkspaceDrop).toHaveBeenCalledOnce();
    expect(screen.getByTestId("geometry-revision")).toHaveTextContent("0");
  });

  it("invalidates_geometry_frames_for_terminal_lifecycle_events", () => {
    const actions = ["pointerUp", "pointerCancel", "lostPointerCapture", "dispose", "disable"] as const;
    for (const action of actions) {
      const geometry = installGeometryHarness();
      const interaction = createInteraction();
      const onWorkspaceDrop = vi.fn(() => true);
      const rendered = render(
        <Harness
          interaction={interaction}
          onDrop={vi.fn() as never}
          onSettled={vi.fn()}
          workspaceSourceOverride={createWorkspaceSource(onWorkspaceDrop)}
        />,
      );
      const source = screen.getByTestId("source");
      const target = screen.getByTestId("target");
      source.setPointerCapture = vi.fn();
      source.releasePointerCapture = vi.fn();
      target.getBoundingClientRect = () => rect(0, 0, 100, 100);
      fireEvent.pointerDown(source, { button: 0, clientX: 10, clientY: 10, isPrimary: true, pointerId: 102, pointerType: "mouse" });
      fireEvent.pointerMove(source, { clientX: 30, clientY: 30, pointerId: 102, pointerType: "mouse" });
      act(() => geometry.observers.forEach((observer) => observer.emit()));

      if (action === "pointerUp") fireEvent.pointerUp(source, { clientX: 30, clientY: 30, pointerId: 102, pointerType: "mouse" });
      else if (action === "pointerCancel") fireEvent.pointerCancel(source, { pointerId: 102, pointerType: "mouse" });
      else if (action === "lostPointerCapture") fireEvent.lostPointerCapture(source, { pointerId: 102, pointerType: "mouse" });
      else if (action === "dispose") fireEvent.click(screen.getByRole("button", { name: "dispose" }));
      else rendered.rerender(
        <Harness
          interaction={interaction}
          onDrop={vi.fn() as never}
          onSettled={vi.fn()}
          enabled={false}
          workspaceSourceOverride={createWorkspaceSource(onWorkspaceDrop)}
        />,
      );
      act(() => geometry.frames.get(1)!(0));

      expect(screen.getByTestId("preview")).toHaveTextContent("");
      expect(screen.getByTestId("active-target")).toHaveTextContent("null");
      expect(screen.getByTestId("geometry-revision")).toHaveTextContent("0");
      expect(onWorkspaceDrop).toHaveBeenCalledTimes(action === "pointerUp" ? 1 : 0);
      rendered.unmount();
    }
  });

  it("prevents_a_stale_geometry_frame_from_publishing_after_unmount", () => {
    const geometry = installGeometryHarness();
    const interaction = createInteraction();
    const consoleError = vi.spyOn(console, "error").mockImplementation(() => undefined);
    const rendered = render(
      <Harness
        interaction={interaction}
        onDrop={vi.fn() as never}
        onSettled={vi.fn()}
        workspaceSourceOverride={createWorkspaceSource(vi.fn(() => true))}
      />,
    );
    const source = screen.getByTestId("source");
    const target = screen.getByTestId("target");
    source.setPointerCapture = vi.fn();
    source.releasePointerCapture = vi.fn();
    target.getBoundingClientRect = () => rect(0, 0, 100, 100);
    fireEvent.pointerDown(source, { button: 0, clientX: 10, clientY: 10, isPrimary: true, pointerId: 104, pointerType: "mouse" });
    fireEvent.pointerMove(source, { clientX: 30, clientY: 30, pointerId: 104, pointerType: "mouse" });
    act(() => geometry.observers.forEach((observer) => observer.emit()));

    rendered.unmount();
    act(() => geometry.frames.get(1)!(0));
    expect(consoleError).not.toHaveBeenCalled();
  });

  it("rejects_detached_targets_and_replaces_stale_geometry_work_with_live_registration", () => {
    const geometry = installGeometryHarness();
    const interaction = createInteraction();
    const onWorkspaceDrop = vi.fn(() => true);
    const rendered = render(
      <Harness
        interaction={interaction}
        onDrop={vi.fn() as never}
        onSettled={vi.fn()}
        retainLastValidWorkspaceTarget
        targetVersion={0}
        workspaceSourceOverride={createWorkspaceSource(onWorkspaceDrop)}
      />,
    );
    const source = screen.getByTestId("source");
    source.setPointerCapture = vi.fn();
    source.releasePointerCapture = vi.fn();
    screen.getByTestId("target").getBoundingClientRect = () => rect(0, 0, 100, 100);
    fireEvent.pointerDown(source, { button: 0, clientX: 10, clientY: 10, isPrimary: true, pointerId: 103, pointerType: "mouse" });
    fireEvent.pointerMove(source, { clientX: 30, clientY: 30, pointerId: 103, pointerType: "mouse" });
    act(() => geometry.observers.forEach((observer) => observer.emit()));
    rendered.rerender(
      <Harness
        interaction={interaction}
        onDrop={vi.fn() as never}
        onSettled={vi.fn()}
        retainLastValidWorkspaceTarget
        targetVersion={1}
        workspaceSourceOverride={createWorkspaceSource(onWorkspaceDrop)}
      />,
    );
    screen.getByTestId("target").getBoundingClientRect = () => rect(0, 0, 100, 100);
    const frames = [...geometry.frames.entries()];
    act(() => frames.slice(0, -1).forEach(([, callback]) => callback(0)));
    expect(screen.getByTestId("geometry-revision")).toHaveTextContent("0");
    act(() => frames[frames.length - 1][1](0));
    expect(screen.getByTestId("geometry-revision")).toHaveTextContent("1");

    rendered.rerender(
      <Harness
        interaction={interaction}
        onDrop={vi.fn() as never}
        onSettled={vi.fn()}
        retainLastValidWorkspaceTarget
        targetPresent={false}
        workspaceSourceOverride={createWorkspaceSource(onWorkspaceDrop)}
      />,
    );
    fireEvent.pointerUp(source, { clientX: 30, clientY: 30, pointerId: 103, pointerType: "mouse" });
    expect(onWorkspaceDrop).not.toHaveBeenCalled();
  });

  it("retains_the_last_valid_workspace_target_through_an_invalid_pointer_position", () => {
    const interaction = createInteraction();
    const onWorkspaceDrop = vi.fn(() => true);
    render(
      <Harness
        interaction={interaction}
        onDrop={vi.fn() as never}
        onSettled={vi.fn()}
        retainLastValidWorkspaceTarget
        workspaceSourceOverride={createWorkspaceSource(onWorkspaceDrop)}
        expanded
      />,
    );
    const source = screen.getByTestId("source");
    source.setPointerCapture = vi.fn();
    source.releasePointerCapture = vi.fn();
    screen.getByTestId("deck-board").getBoundingClientRect = () => rect(0, 0, 200, 200);
    screen.getByTestId("deck-column-0").getBoundingClientRect = () => rect(0, 0, 100, 200);
    screen.getByTestId("deck-column-0-row-0").getBoundingClientRect = () => rect(0, 0, 100, 96);

    fireEvent.pointerDown(source, { button: 0, clientX: 20, clientY: 20, isPrimary: true, pointerId: 101, pointerType: "mouse" });
    fireEvent.pointerMove(source, { clientX: 50, clientY: 50, pointerId: 101, pointerType: "mouse" });
    fireEvent.pointerMove(source, { clientX: 250, clientY: 50, pointerId: 101, pointerType: "mouse" });

    expect(JSON.parse(screen.getByTestId("deck-drop-state").textContent!)).toEqual({
      zoneActive: true,
      column: 0,
      row: 0,
    });

    fireEvent.pointerUp(source, { clientX: 250, clientY: 50, pointerId: 101, pointerType: "mouse" });

    expect(onWorkspaceDrop).toHaveBeenCalledWith({ zone: "deck", column: 0, row: 0 });
  });

  it("does_not_retain_an_invalid_workspace_target_by_default", () => {
    const interaction = createInteraction();
    const onWorkspaceDrop = vi.fn(() => true);
    render(
      <Harness
        interaction={interaction}
        onDrop={vi.fn() as never}
        onSettled={vi.fn()}
        workspaceSourceOverride={createWorkspaceSource(onWorkspaceDrop)}
        expanded
      />,
    );
    const source = screen.getByTestId("source");
    source.setPointerCapture = vi.fn();
    source.releasePointerCapture = vi.fn();
    screen.getByTestId("deck-board").getBoundingClientRect = () => rect(0, 0, 200, 200);
    screen.getByTestId("deck-column-0").getBoundingClientRect = () => rect(0, 0, 100, 200);
    screen.getByTestId("deck-column-0-row-0").getBoundingClientRect = () => rect(0, 0, 100, 96);

    fireEvent.pointerDown(source, { button: 0, clientX: 20, clientY: 20, isPrimary: true, pointerId: 102, pointerType: "mouse" });
    fireEvent.pointerMove(source, { clientX: 50, clientY: 50, pointerId: 102, pointerType: "mouse" });
    fireEvent.pointerUp(source, { clientX: 250, clientY: 50, pointerId: 102, pointerType: "mouse" });

    expect(onWorkspaceDrop).not.toHaveBeenCalled();
  });

  it("retains_a_valid_column_gap_target_without_a_concrete_row", () => {
    const interaction = createInteraction();
    const onWorkspaceDrop = vi.fn(() => true);
    render(
      <Harness
        interaction={interaction}
        onDrop={vi.fn() as never}
        onSettled={vi.fn()}
        retainLastValidWorkspaceTarget
        workspaceSourceOverride={createWorkspaceSource(onWorkspaceDrop)}
        expanded
      />,
    );
    const source = screen.getByTestId("source");
    source.setPointerCapture = vi.fn();
    source.releasePointerCapture = vi.fn();
    screen.getByTestId("deck-board").getBoundingClientRect = () => rect(0, 0, 200, 200);
    screen.getByTestId("deck-column-0").getBoundingClientRect = () => rect(0, 0, 100, 200);
    screen.getByTestId("deck-column-0-row-0").getBoundingClientRect = () => rect(0, 0, 100, 96);
    screen.getByTestId("deck-column-0-row-1").getBoundingClientRect = () => rect(0, 104, 100, 200);

    fireEvent.pointerDown(source, { button: 0, clientX: 20, clientY: 20, isPrimary: true, pointerId: 103, pointerType: "mouse" });
    fireEvent.pointerMove(source, { clientX: 50, clientY: 100, pointerId: 103, pointerType: "mouse" });
    fireEvent.pointerMove(source, { clientX: 250, clientY: 100, pointerId: 103, pointerType: "mouse" });

    expect(JSON.parse(screen.getByTestId("deck-drop-state").textContent!)).toEqual({
      zoneActive: true,
      column: 0,
      row: null,
    });

    fireEvent.pointerUp(source, { clientX: 250, clientY: 100, pointerId: 103, pointerType: "mouse" });

    expect(onWorkspaceDrop).toHaveBeenCalledWith({ zone: "deck", column: 0 });
  });

  it("retains_a_collapsed_sideboard_target_until_release", () => {
    const interaction = createInteraction();
    const onWorkspaceDrop = vi.fn(() => true);
    render(
      <Harness
        interaction={interaction}
        onDrop={vi.fn() as never}
        onSettled={vi.fn()}
        retainLastValidWorkspaceTarget
        workspaceSourceOverride={createWorkspaceSource(onWorkspaceDrop)}
      />,
    );
    const source = screen.getByTestId("source");
    const target = screen.getByTestId("target");
    source.setPointerCapture = vi.fn();
    source.releasePointerCapture = vi.fn();
    target.getBoundingClientRect = () => rect(0, 0, 100, 100);

    fireEvent.pointerDown(source, { button: 0, clientX: 10, clientY: 10, isPrimary: true, pointerId: 105, pointerType: "mouse" });
    fireEvent.pointerMove(source, { clientX: 50, clientY: 50, pointerId: 105, pointerType: "mouse" });
    fireEvent.pointerUp(source, { clientX: 250, clientY: 50, pointerId: 105, pointerType: "mouse" });

    expect(onWorkspaceDrop).toHaveBeenCalledWith({ zone: "sideboard", column: 2 });
  });

  it("clears_a_retained_target_when_its_registration_is_replaced", () => {
    const interaction = createInteraction();
    const onWorkspaceDrop = vi.fn(() => true);
    const { rerender } = render(
      <Harness
        interaction={interaction}
        onDrop={vi.fn() as never}
        onSettled={vi.fn()}
        retainLastValidWorkspaceTarget
        targetVersion={0}
        workspaceSourceOverride={createWorkspaceSource(onWorkspaceDrop)}
      />,
    );
    const source = screen.getByTestId("source");
    source.setPointerCapture = vi.fn();
    source.releasePointerCapture = vi.fn();
    screen.getByTestId("target").getBoundingClientRect = () => rect(0, 0, 100, 100);

    fireEvent.pointerDown(source, { button: 0, clientX: 10, clientY: 10, isPrimary: true, pointerId: 106, pointerType: "mouse" });
    fireEvent.pointerMove(source, { clientX: 50, clientY: 50, pointerId: 106, pointerType: "mouse" });
    rerender(
      <Harness
        interaction={interaction}
        onDrop={vi.fn() as never}
        onSettled={vi.fn()}
        retainLastValidWorkspaceTarget
        targetVersion={1}
        workspaceSourceOverride={createWorkspaceSource(onWorkspaceDrop)}
      />,
    );
    fireEvent.pointerUp(source, { clientX: 250, clientY: 50, pointerId: 106, pointerType: "mouse" });

    expect(onWorkspaceDrop).not.toHaveBeenCalled();
  });

  it.each(["pick", "draft-effect"] as const)("does_not_retain_a_%s_pack_target", (kind) => {
    const interaction = createInteraction();
    const onDrop = vi.fn();
    const sourceOverride: PackDropSource = kind === "pick"
      ? {
        kind, authorityId: "card-1", sourceInstanceId: "card-1", instanceIds: ["card-1"], cards: [card], sourceIndices: [0],
        interactionGeneration: 1, previewWidth: 146, previewHeight: 204, previewImages: [], onAdmission: vi.fn(), onSettled: vi.fn(),
      }
      : {
        kind, authorityId: "effect", sourceInstanceId: "card-1", instanceIds: ["card-1", "card-2"], cards: [card, { ...card, instance_id: "card-2" }], sourceIndices: [0, 1],
        interactionGeneration: 1, previewWidth: 146, previewHeight: 204, previewImages: [], onAdmission: vi.fn(), onSettled: vi.fn(),
      };
    render(
      <Harness
        interaction={interaction}
        onDrop={onDrop as never}
        onSettled={vi.fn()}
        retainLastValidWorkspaceTarget
        sourceOverride={sourceOverride}
        expanded
      />,
    );
    const source = screen.getByTestId("source");
    source.setPointerCapture = vi.fn();
    source.releasePointerCapture = vi.fn();
    screen.getByTestId("deck-board").getBoundingClientRect = () => rect(0, 0, 200, 200);
    screen.getByTestId("deck-column-0").getBoundingClientRect = () => rect(0, 0, 100, 200);

    fireEvent.pointerDown(source, { button: 0, clientX: 20, clientY: 20, isPrimary: true, pointerId: 104, pointerType: "mouse" });
    fireEvent.pointerMove(source, { clientX: 50, clientY: 50, pointerId: 104, pointerType: "mouse" });
    fireEvent.pointerUp(source, { clientX: 250, clientY: 50, pointerId: 104, pointerType: "mouse" });

    expect(onDrop).not.toHaveBeenCalled();
  });

  it("moves_a_workspace_card_to_the_exact_column_without_dispatching_a_pick", () => {
    const interaction = createInteraction();
    const onDrop = vi.fn();
    const onWorkspaceDrop = vi.fn(() => true);
    const workspaceSource = createWorkspaceSource(onWorkspaceDrop);
    render(
      <Harness
        interaction={interaction}
        onDrop={onDrop as never}
        onSettled={vi.fn()}
        workspaceSourceOverride={workspaceSource}
        expanded
      />,
    );
    const source = screen.getByTestId("source");
    source.setPointerCapture = vi.fn();
    source.releasePointerCapture = vi.fn();
    screen.getByTestId("deck-board").getBoundingClientRect = () => rect(0, 0, 200, 200);
    screen.getByTestId("deck-column-0").getBoundingClientRect = () => rect(0, 0, 100, 200);
    screen.getByTestId("deck-column-1").getBoundingClientRect = () => rect(100, 0, 200, 200);
    screen.getByTestId("deck-column-0-row-0").getBoundingClientRect = () => rect(0, 0, 100, 96);
    screen.getByTestId("deck-column-0-row-1").getBoundingClientRect = () => rect(0, 104, 100, 200);

    fireEvent.pointerDown(source, { button: 0, clientX: 20, clientY: 20, isPrimary: true, pointerId: 1, pointerType: "mouse" });
    fireEvent.pointerMove(source, { clientX: 50, clientY: 150, pointerId: 1, pointerType: "mouse" });
    expect(onWorkspaceDrop).not.toHaveBeenCalled();
    fireEvent.pointerUp(source, { clientX: 50, clientY: 150, pointerId: 1, pointerType: "mouse" });

    expect(onWorkspaceDrop).toHaveBeenCalledWith({ zone: "deck", column: 0, row: 1 });
    expect(onDrop).not.toHaveBeenCalled();
    expect(screen.getByTestId("announcement")).toHaveTextContent("Moved Card One.");
  });

  it("moves_opted_in_touch_workspace_cards_across_zones_and_suppresses_the_drag_click", () => {
    const interaction = createInteraction();
    const onDrop = vi.fn();
    const onWorkspaceDrop = vi.fn(() => true);
    render(
      <Harness
        interaction={interaction}
        onDrop={onDrop as never}
        onSettled={vi.fn()}
        workspaceTouchEnabled
        workspaceSourceOverride={createWorkspaceSource(onWorkspaceDrop)}
        expanded
      />,
    );
    const source = screen.getByTestId("source");
    source.setPointerCapture = vi.fn();
    source.releasePointerCapture = vi.fn();
    screen.getByTestId("deck-board").getBoundingClientRect = () => rect(0, 0, 200, 200);
    screen.getByTestId("deck-column-0").getBoundingClientRect = () => rect(0, 0, 100, 200);
    screen.getByTestId("sideboard-board").getBoundingClientRect = () => rect(220, 0, 420, 200);
    screen.getByTestId("sideboard-column-0").getBoundingClientRect = () => rect(220, 0, 320, 200);

    fireEvent.pointerDown(source, { button: 0, clientX: 20, clientY: 20, isPrimary: true, pointerId: 91, pointerType: "touch" });
    expect(source.setPointerCapture).toHaveBeenCalledWith(91);
    fireEvent.pointerMove(source, { clientX: 270, clientY: 80, pointerId: 91, pointerType: "touch" });
    fireEvent.pointerUp(source, { clientX: 270, clientY: 80, pointerId: 91, pointerType: "touch" });
    firePointerActivation(source, "click", { detail: 1, pointerId: 91, pointerType: "touch" });

    expect(onWorkspaceDrop).toHaveBeenCalledWith({ zone: "sideboard", column: 0 });
    expect(onDrop).not.toHaveBeenCalled();
    expect(screen.getByTestId("clicks")).toHaveTextContent("0:0");

    fireEvent.pointerDown(source, { button: 0, clientX: 20, clientY: 20, isPrimary: true, pointerId: 92, pointerType: "touch" });
    fireEvent.pointerUp(source, { clientX: 20, clientY: 20, pointerId: 92, pointerType: "touch" });
    fireEvent.click(source, { detail: 1, pointerType: "touch" });

    expect(onWorkspaceDrop).toHaveBeenCalledOnce();
    expect(screen.getByTestId("clicks")).toHaveTextContent("1:0");
  });

  it("cancels_a_workspace_drop_when_the_pick_lock_changes_mid_drag", () => {
    const interaction = createInteraction();
    const onWorkspaceDrop = vi.fn(() => true);
    render(
      <Harness
        interaction={interaction}
        onDrop={vi.fn() as never}
        onSettled={vi.fn()}
        workspaceSourceOverride={createWorkspaceSource(onWorkspaceDrop)}
        expanded
      />,
    );
    const source = screen.getByTestId("source");
    source.setPointerCapture = vi.fn();
    source.releasePointerCapture = vi.fn();
    screen.getByTestId("deck-board").getBoundingClientRect = () => rect(0, 0, 200, 200);
    screen.getByTestId("deck-column-0").getBoundingClientRect = () => rect(0, 0, 100, 200);

    fireEvent.pointerDown(source, { button: 0, clientX: 20, clientY: 20, isPrimary: true, pointerId: 2, pointerType: "mouse" });
    fireEvent.pointerMove(source, { clientX: 50, clientY: 50, pointerId: 2, pointerType: "mouse" });
    act(() => interaction.publish({
      interactionGeneration: 1,
      interactionGenerationCause: "lifecycle",
      pickInteractionLocked: true,
      pendingPickIntent: { kind: "pick", instanceIds: ["other"], destination: "deck" },
    }));
    fireEvent.pointerUp(source, { clientX: 50, clientY: 50, pointerId: 2, pointerType: "mouse" });

    expect(onWorkspaceDrop).not.toHaveBeenCalled();
    expect(screen.getByTestId("preview")).toHaveTextContent("");
    expect(screen.getByTestId("announcement")).toHaveTextContent("Pick cancelled.");
  });

  it("publishes_rows_and_keeps_row_gaps_as_column_only_targets", async () => {
    const interaction = createInteraction();
    const onDrop = vi.fn((request: DraftDropRequest): DraftDropDispatch => ({
      requestToken: request.requestToken,
      interactionGeneration: 1,
      outcome: Promise.resolve({ status: "ignored", reason: "busy" }),
    }));
    render(
      <Harness
        interaction={interaction}
        onDrop={onDrop}
        onSettled={vi.fn()}
        expanded
      />,
    );
    const source = screen.getByTestId("source");
    source.setPointerCapture = vi.fn();
    source.releasePointerCapture = vi.fn();
    screen.getByTestId("deck-board").getBoundingClientRect = () => rect(0, 0, 200, 200);
    screen.getByTestId("deck-column-0").getBoundingClientRect = () => rect(0, 0, 100, 200);
    screen.getByTestId("deck-column-1").getBoundingClientRect = () => rect(100, 0, 200, 200);
    screen.getByTestId("deck-column-0-row-0").getBoundingClientRect = () => rect(0, 0, 100, 96);
    screen.getByTestId("deck-column-0-row-1").getBoundingClientRect = () => rect(0, 104, 100, 200);

    fireEvent.pointerDown(source, { button: 0, clientX: 10, clientY: 10, isPrimary: true, pointerId: 21, pointerType: "mouse" });
    fireEvent.pointerMove(source, { clientX: 50, clientY: 50, pointerId: 21, pointerType: "mouse" });
    expect(JSON.parse(screen.getByTestId("deck-drop-state").textContent!)).toEqual({
      zoneActive: true,
      column: 0,
      row: 0,
    });

    fireEvent.pointerMove(source, { clientX: 50, clientY: 150, pointerId: 21, pointerType: "mouse" });
    expect(JSON.parse(screen.getByTestId("deck-drop-state").textContent!)).toEqual({
      zoneActive: true,
      column: 0,
      row: 1,
    });

    fireEvent.pointerMove(source, { clientX: 50, clientY: 100, pointerId: 21, pointerType: "mouse" });
    expect(JSON.parse(screen.getByTestId("deck-drop-state").textContent!)).toEqual({
      zoneActive: true,
      column: 0,
      row: null,
    });
    fireEvent.pointerUp(source, { clientX: 50, clientY: 100, pointerId: 21, pointerType: "mouse" });
    await act(async () => Promise.resolve());
    expect(onDrop).toHaveBeenCalledWith(expect.objectContaining({
      destination: "deck",
      placementHint: { column: 0 },
    }));
  });

  it("publishes_preview_only_after_threshold_and_keeps_ordered_identity", async () => {
    const interaction = createInteraction();
    let resolveOutcome!: (value: { status: "ignored"; reason: "busy" }) => void;
    const secondCard = { ...card, instance_id: "card-2", name: "Card Two" };
    const sourceOverride: PackDropSource = {
      kind: "draft-effect",
      authorityId: "effect",
      sourceInstanceId: "card-1",
      instanceIds: ["card-1", "card-2"],
      cards: [card, secondCard],
      sourceIndices: [0, 1],
      interactionGeneration: 1,
      previewWidth: 146,
      previewHeight: 204,
      previewImages: [],
      onAdmission: vi.fn(),
      onSettled: vi.fn(),
    };
    const onDrop = vi.fn((request: DraftDropRequest): DraftDropDispatch => ({
      requestToken: request.requestToken,
      interactionGeneration: 1,
      outcome: new Promise((resolve) => { resolveOutcome = resolve; }),
    }));
    render(<Harness interaction={interaction} onDrop={onDrop} onSettled={vi.fn()} sourceOverride={sourceOverride} />);
    const source = screen.getByTestId("source");
    const target = screen.getByTestId("target");
    source.setPointerCapture = vi.fn();
    source.releasePointerCapture = vi.fn();
    target.getBoundingClientRect = () => rect(0, 0, 200, 200);

    fireEvent.pointerDown(source, { button: 0, clientX: 10, clientY: 10, isPrimary: true, pointerId: 2, pointerType: "mouse" });
    fireEvent.pointerMove(source, { clientX: 14, clientY: 10, pointerId: 2, pointerType: "mouse" });
    expect(screen.getByTestId("preview")).toHaveTextContent("");
    fireEvent.pointerMove(source, { clientX: 30, clientY: 30, pointerId: 2, pointerType: "mouse" });
    expect(JSON.parse(screen.getByTestId("preview").textContent!)).toEqual({
      ids: ["card-1", "card-2"],
      cards: ["card-1", "card-2"],
      phase: "dragging",
    });
    fireEvent.pointerMove(source, { clientX: 40, clientY: 45, pointerId: 2, pointerType: "mouse" });
    expect(JSON.parse(screen.getByTestId("preview").textContent!)).toMatchObject({ phase: "dragging" });
    fireEvent.pointerUp(source, { clientX: 40, clientY: 45, pointerId: 2, pointerType: "mouse" });
    expect(onDrop).toHaveBeenCalledWith(expect.objectContaining({ source: sourceOverride }));
    expect(screen.getByTestId("preview")).toHaveTextContent("");
    await act(async () => resolveOutcome({ status: "ignored", reason: "busy" }));
    expect(screen.getByTestId("preview")).toHaveTextContent("");
  });

  it("retires_a_session_when_pointer_capture_fails_and_allows_a_fresh_gesture", async () => {
    const interaction = createInteraction();
    const onAdmission = vi.fn();
    const onSettled = vi.fn();
    const onDrop = vi.fn((request) => ({
      requestToken: request.requestToken,
      interactionGeneration: 1,
      outcome: Promise.resolve({ status: "ignored" as const, reason: "busy" as const }),
    }));
    render(<Harness interaction={interaction} onDrop={onDrop as never} onAdmission={onAdmission} onSettled={onSettled} />);
    const source = screen.getByTestId("source");
    const target = screen.getByTestId("target");
    source.setPointerCapture = vi.fn()
      .mockImplementationOnce(() => { throw new Error("capture denied"); })
      .mockImplementationOnce(() => undefined);
    source.releasePointerCapture = vi.fn();
    target.getBoundingClientRect = () => rect(0, 0, 200, 200);

    fireEvent.pointerDown(source, { button: 0, clientX: 10, clientY: 10, isPrimary: true, pointerId: 3, pointerType: "mouse" });
    fireEvent.pointerMove(source, { clientX: 30, clientY: 30, pointerId: 3, pointerType: "mouse" });
    fireEvent.pointerUp(source, { clientX: 30, clientY: 30, pointerId: 3, pointerType: "mouse" });
    expect(screen.getByTestId("preview")).toHaveTextContent("");
    expect(onDrop).not.toHaveBeenCalled();
    expect(onAdmission).not.toHaveBeenCalled();

    fireEvent.pointerDown(source, { button: 0, clientX: 10, clientY: 10, isPrimary: true, pointerId: 4, pointerType: "mouse" });
    fireEvent.pointerMove(source, { clientX: 30, clientY: 30, pointerId: 4, pointerType: "mouse" });
    fireEvent.pointerUp(source, { clientX: 30, clientY: 30, pointerId: 4, pointerType: "mouse" });
    await act(async () => Promise.resolve());

    expect(source.setPointerCapture).toHaveBeenCalledTimes(2);
    expect(onDrop).toHaveBeenCalledTimes(1);
    expect(onAdmission).toHaveBeenCalledTimes(1);
    expect(onSettled).toHaveBeenCalledWith({ kind: "outcome", outcome: { status: "ignored", reason: "busy" } });
  });

  it("settles_owned_only_after_the_matching_unlock_and_total_outcome", async () => {
    const interaction = createInteraction();
    let resolveOutcome!: (value: { status: "acknowledged" }) => void;
    const outcome = new Promise<{ status: "acknowledged" }>((resolve) => { resolveOutcome = resolve; });
    const callOrder: string[] = [];
    const onAdmission = vi.fn(() => callOrder.push("admission"));
    const onSettled = vi.fn();
    const onDrop = vi.fn((request): DraftDropDispatch => {
      callOrder.push("drop");
      interaction.publish({ interactionGeneration: 1, interactionGenerationCause: "lifecycle", pickInteractionLocked: true, pendingPickIntent: { kind: "pick", instanceIds: ["card-1"], destination: "sideboard", placementHint: { column: 2 } } });
      return { requestToken: request.requestToken, interactionGeneration: 1, outcome };
    });
    render(<Harness interaction={interaction} onDrop={onDrop as never} onAdmission={onAdmission} onSettled={onSettled} />);
    const source = screen.getByTestId("source");
    const target = screen.getByTestId("target");
    source.setPointerCapture = vi.fn();
    source.releasePointerCapture = vi.fn((pointerId: number) => {
      fireEvent.lostPointerCapture(source, { pointerId, pointerType: "mouse" });
    });
    target.getBoundingClientRect = () => rect(0, 0, 200, 200);

    fireEvent.pointerDown(source, { button: 0, clientX: 10, clientY: 10, isPrimary: true, pointerId: 4, pointerType: "mouse" });
    fireEvent.pointerMove(source, { clientX: 30, clientY: 30, pointerId: 4, pointerType: "mouse" });
    fireEvent.pointerUp(source, { clientX: 30, clientY: 30, pointerId: 4, pointerType: "mouse" });
    expect(screen.getByTestId("preview")).toHaveTextContent("");
    expect(callOrder).toEqual(["admission", "drop"]);
    expect(onAdmission).toHaveBeenCalledWith(expect.objectContaining({ kind: "dispatch", interactionGeneration: 1 }));
    expect(source.releasePointerCapture).toHaveBeenCalledTimes(1);
    expect(onSettled).not.toHaveBeenCalled();

    await act(async () => resolveOutcome({ status: "acknowledged" }));
    expect(onSettled).not.toHaveBeenCalled();
    act(() => interaction.publish({ interactionGeneration: 1, interactionGenerationCause: "lifecycle", pickInteractionLocked: false, pendingPickIntent: null }));
    expect(onSettled).toHaveBeenCalledWith({ kind: "outcome", outcome: { status: "acknowledged" } });
  });

  it("settles_clean_unowned_without_waiting_for_a_lock_edge", async () => {
    const interaction = createInteraction();
    const onSettled = vi.fn();
    const onDrop = vi.fn((request) => ({
      requestToken: request.requestToken,
      interactionGeneration: 1,
      outcome: Promise.resolve({ status: "rejected" as const, reason: "invalid-request" as const }),
    }));
    render(<Harness interaction={interaction} onDrop={onDrop as never} onSettled={onSettled} />);
    const source = screen.getByTestId("source");
    const target = screen.getByTestId("target");
    source.setPointerCapture = vi.fn();
    source.releasePointerCapture = vi.fn();
    target.getBoundingClientRect = () => rect(0, 0, 200, 200);
    fireEvent.pointerDown(source, { button: 0, clientX: 10, clientY: 10, isPrimary: true, pointerId: 5, pointerType: "pen" });
    fireEvent.pointerMove(source, { clientX: 30, clientY: 30, pointerId: 5, pointerType: "pen" });
    fireEvent.pointerUp(source, { clientX: 30, clientY: 30, pointerId: 5, pointerType: "pen" });
    expect(screen.getByTestId("preview")).toHaveTextContent("");
    await act(async () => Promise.resolve());
    expect(onSettled).toHaveBeenCalledWith({ kind: "outcome", outcome: { status: "rejected", reason: "invalid-request" } });
  });

  it("rejects_a_public_conflict_before_dispatch_without_visual_admission", () => {
    const interaction = createInteraction();
    const onAdmission = vi.fn();
    const onDrop = vi.fn();
    const onSettled = vi.fn();
    render(<Harness interaction={interaction} onDrop={onDrop as never} onAdmission={onAdmission} onSettled={onSettled} />);
    const source = screen.getByTestId("source");
    const target = screen.getByTestId("target");
    source.setPointerCapture = vi.fn();
    source.releasePointerCapture = vi.fn();
    target.getBoundingClientRect = () => rect(0, 0, 100, 100);

    fireEvent.pointerDown(source, { button: 0, clientX: 5, clientY: 5, isPrimary: true, pointerId: 55, pointerType: "mouse" });
    fireEvent.pointerMove(source, { clientX: 20, clientY: 20, pointerId: 55, pointerType: "mouse" });
    act(() => interaction.publish({
      interactionGeneration: 1,
      interactionGenerationCause: "lifecycle",
      pickInteractionLocked: true,
      pendingPickIntent: { kind: "pick", instanceIds: ["other"], destination: "deck" },
    }));
    fireEvent.pointerUp(source, { clientX: 20, clientY: 20, pointerId: 55, pointerType: "mouse" });

    expect(screen.getByTestId("preview")).toHaveTextContent("");
    expect(onAdmission).not.toHaveBeenCalled();
    expect(onDrop).not.toHaveBeenCalled();
    expect(onSettled).toHaveBeenCalledWith({ kind: "conflict" });
  });

  it("retires_conflict_and_reports_callback_throw_once", () => {
    const interaction = createInteraction();
    const conflictSettled = vi.fn();
    const conflictDrop = vi.fn((request) => {
      interaction.publish({ interactionGeneration: 1, interactionGenerationCause: "lifecycle", pickInteractionLocked: true, pendingPickIntent: { kind: "pick", instanceIds: ["other"], destination: "deck" } });
      return { requestToken: request.requestToken, interactionGeneration: 1, outcome: Promise.resolve({ status: "ignored" as const, reason: "busy" as const }) };
    });
    const { unmount } = render(<Harness interaction={interaction} onDrop={conflictDrop as never} onSettled={conflictSettled} />);
    const source = screen.getByTestId("source");
    const target = screen.getByTestId("target");
    source.setPointerCapture = vi.fn(); source.releasePointerCapture = vi.fn();
    target.getBoundingClientRect = () => rect(0, 0, 100, 100);
    fireEvent.pointerDown(source, { button: 0, clientX: 5, clientY: 5, isPrimary: true, pointerId: 6, pointerType: "mouse" });
    fireEvent.pointerMove(source, { clientX: 20, clientY: 20, pointerId: 6, pointerType: "mouse" });
    fireEvent.pointerUp(source, { clientX: 20, clientY: 20, pointerId: 6, pointerType: "mouse" });
    expect(screen.getByTestId("preview")).toHaveTextContent("");
    expect(conflictSettled).toHaveBeenCalledWith({ kind: "conflict" });
    unmount();

    const clean = createInteraction();
    const errorSettled = vi.fn();
    render(<Harness interaction={clean} onDrop={(() => { throw new Error("boom"); }) as never} onSettled={errorSettled} />);
    const errorSource = screen.getByTestId("source");
    const errorTarget = screen.getByTestId("target");
    errorSource.setPointerCapture = vi.fn(); errorSource.releasePointerCapture = vi.fn();
    errorTarget.getBoundingClientRect = () => rect(0, 0, 100, 100);
    fireEvent.pointerDown(errorSource, { button: 0, clientX: 5, clientY: 5, isPrimary: true, pointerId: 7, pointerType: "mouse" });
    fireEvent.pointerMove(errorSource, { clientX: 20, clientY: 20, pointerId: 7, pointerType: "mouse" });
    fireEvent.pointerUp(errorSource, { clientX: 20, clientY: 20, pointerId: 7, pointerType: "mouse" });
    expect(screen.getByTestId("preview")).toHaveTextContent("");
    expect(errorSettled).toHaveBeenCalledWith({ kind: "error" });
    expect(screen.getByTestId("announcement")).toHaveTextContent("Could not submit Card One. Try again.");
  });

  it.each(["mouse", "pen"] as const)("suppresses_the_complete_successful_%s_pack_drag_click_double_click_sequence_until_a_new_pointer_down", async (pointerType) => {
    const interaction = createInteraction();
    const onDrop = vi.fn((request: DraftDropRequest): DraftDropDispatch => ({
      requestToken: request.requestToken,
      interactionGeneration: 1,
      outcome: Promise.resolve({ status: "ignored", reason: "busy" }),
    }));
    render(<Harness interaction={interaction} onDrop={onDrop} onSettled={vi.fn()} />);
    const source = screen.getByTestId("source");
    const target = screen.getByTestId("target");
    source.setPointerCapture = vi.fn();
    source.releasePointerCapture = vi.fn();
    target.getBoundingClientRect = () => rect(0, 0, 200, 200);

    fireEvent.pointerDown(source, { button: 0, clientX: 10, clientY: 10, isPrimary: true, pointerId: 20, pointerType });
    fireEvent.pointerMove(source, { clientX: 30, clientY: 30, pointerId: 20, pointerType });
    fireEvent.pointerUp(source, { clientX: 30, clientY: 30, pointerId: 20, pointerType });
    await act(async () => Promise.resolve());
    firePointerActivation(source, "click", { detail: 1, pointerId: 20, pointerType });
    firePointerActivation(source, "click", { detail: 2, pointerId: 20, pointerType });
    fireEvent(source, new MouseEvent("dblclick", { bubbles: true, detail: 2 }));
    expect(screen.getByTestId("clicks")).toHaveTextContent("0:0");

    fireEvent.pointerDown(source, { button: 0, clientX: 10, clientY: 10, isPrimary: true, pointerId: 21, pointerType: "mouse" });
    fireEvent.pointerUp(source, { clientX: 10, clientY: 10, pointerId: 21, pointerType: "mouse" });
    fireEvent.click(source);
    fireEvent.doubleClick(source);
    expect(screen.getByTestId("clicks")).toHaveTextContent("1:1");
  });

  it("captures_and_releases_a_pointer_for_a_stationary_mouse_click", () => {
    const interaction = createInteraction();
    render(<Harness interaction={interaction} onDrop={vi.fn() as never} onSettled={vi.fn()} />);
    const source = screen.getByTestId("source");
    source.setPointerCapture = vi.fn();
    source.releasePointerCapture = vi.fn();

    fireEvent.pointerDown(source, { button: 0, clientX: 10, clientY: 10, isPrimary: true, pointerId: 24, pointerType: "mouse" });
    expect(source.setPointerCapture).toHaveBeenCalledWith(24);
    fireEvent.pointerUp(source, { clientX: 10, clientY: 10, pointerId: 24, pointerType: "mouse" });
    fireEvent.click(source, { detail: 1, pointerType: "mouse" });

    expect(source.releasePointerCapture).toHaveBeenCalledWith(24);
    expect(screen.getByTestId("clicks")).toHaveTextContent("1:0");
  });

  it.each(["mouse", "pen"] as const)("does_not_swallow_keyboard_activation_after_one_%s_compatibility_click", async (pointerType) => {
    const interaction = createInteraction();
    const onDrop = vi.fn((request: DraftDropRequest): DraftDropDispatch => ({
      requestToken: request.requestToken,
      interactionGeneration: 1,
      outcome: Promise.resolve({ status: "ignored", reason: "busy" }),
    }));
    render(<Harness interaction={interaction} onDrop={onDrop} onSettled={vi.fn()} />);
    const source = screen.getByTestId("source");
    const target = screen.getByTestId("target");
    source.setPointerCapture = vi.fn();
    source.releasePointerCapture = vi.fn();
    target.getBoundingClientRect = () => rect(0, 0, 200, 200);

    fireEvent.pointerDown(source, { button: 0, clientX: 10, clientY: 10, isPrimary: true, pointerId: 22, pointerType });
    fireEvent.pointerMove(source, { clientX: 30, clientY: 30, pointerId: 22, pointerType });
    fireEvent.pointerUp(source, { clientX: 30, clientY: 30, pointerId: 22, pointerType });
    await act(async () => Promise.resolve());
    firePointerActivation(source, "click", { detail: 1, pointerId: 22, pointerType });
    expect(screen.getByTestId("clicks")).toHaveTextContent("0:0");

    fireEvent.click(source, { detail: 0 });
    expect(screen.getByTestId("clicks")).toHaveTextContent("1:0");
    fireEvent.click(source, { detail: 1, pointerType });
    expect(screen.getByTestId("clicks")).toHaveTextContent("2:0");
  });

  // A click with no pointer id on the drag's own surface and source is the
  // legacy (pre-Safari 18.2) trailing click: it is consumed like an identified
  // one. A click naming another pointer id or pointer type retires the token.
  it("passes_keyboard_activation_consumes_a_legacy_trailing_click_and_retires_tokens_for_mismatched_pointer_identity", async () => {
    const interaction = createInteraction();
    const onDrop = vi.fn((request: DraftDropRequest): DraftDropDispatch => ({
      requestToken: request.requestToken,
      interactionGeneration: 1,
      outcome: Promise.resolve({ status: "ignored", reason: "busy" }),
    }));
    render(<Harness interaction={interaction} onDrop={onDrop} onSettled={vi.fn()} />);
    const source = screen.getByTestId("source");
    const target = screen.getByTestId("target");
    source.setPointerCapture = vi.fn();
    source.releasePointerCapture = vi.fn();
    target.getBoundingClientRect = () => rect(0, 0, 200, 200);

    const drag = async (pointerId: number) => {
      fireEvent.pointerDown(source, { button: 0, clientX: 10, clientY: 10, isPrimary: true, pointerId, pointerType: "mouse" });
      fireEvent.pointerMove(source, { clientX: 30, clientY: 30, pointerId, pointerType: "mouse" });
      fireEvent.pointerUp(source, { clientX: 30, clientY: 30, pointerId, pointerType: "mouse" });
      await act(async () => Promise.resolve());
    };

    await drag(40);
    firePointerActivation(source, "click", { detail: 0, pointerId: 40, pointerType: "mouse" });
    await drag(41);
    fireEvent.click(source, { detail: 1, pointerType: "mouse" });
    await drag(42);
    firePointerActivation(source, "click", { detail: 1, pointerId: 43, pointerType: "mouse" });
    await drag(44);
    firePointerActivation(source, "click", { detail: 1, pointerId: 44, pointerType: "pen" });

    // Keyboard (40), mismatched id (42) and mismatched type (44) activate; the
    // legacy id-less click after drag 41 is that drag's own trailing click.
    expect(screen.getByTestId("clicks")).toHaveTextContent("3:0");
  });

  it.each([
    { surface: "workspace" as const, sourceInstanceId: "card-2", name: "workspace B" },
    { surface: "pack" as const, sourceInstanceId: "card-1", name: "pack" },
  ])("allows_a_stale_workspace_A_token_on_$name_and_retires_it", async (secondaryActivation) => {
    const interaction = createInteraction();
    render(
      <Harness
        interaction={interaction}
        onDrop={vi.fn() as never}
        onSettled={vi.fn()}
        workspaceSourceOverride={createWorkspaceSource(() => true)}
        secondaryActivation={secondaryActivation}
      />,
    );
    const source = screen.getByTestId("source");
    const target = screen.getByTestId("target");
    source.setPointerCapture = vi.fn();
    source.releasePointerCapture = vi.fn();
    target.getBoundingClientRect = () => rect(0, 0, 200, 200);

    fireEvent.pointerDown(source, { button: 0, clientX: 10, clientY: 10, isPrimary: true, pointerId: 50, pointerType: "mouse" });
    fireEvent.pointerMove(source, { clientX: 30, clientY: 30, pointerId: 50, pointerType: "mouse" });
    fireEvent.pointerUp(source, { clientX: 30, clientY: 30, pointerId: 50, pointerType: "mouse" });
    firePointerActivation(screen.getByTestId("secondary-activation"), "click", { detail: 1, pointerId: 50, pointerType: "mouse" });
    firePointerActivation(source, "click", { detail: 1, pointerId: 50, pointerType: "mouse" });

    expect(screen.getByTestId("clicks")).toHaveTextContent("2:0");
  });

  it("leaves_touch_activation_outside_drag_compatibility_suppression", () => {
    const interaction = createInteraction();
    const onDrop = vi.fn((request: DraftDropRequest): DraftDropDispatch => ({
      requestToken: request.requestToken,
      interactionGeneration: 1,
      outcome: Promise.resolve({ status: "ignored", reason: "busy" }),
    }));
    render(<Harness interaction={interaction} onDrop={onDrop} onSettled={vi.fn()} />);
    const source = screen.getByTestId("source");
    source.setPointerCapture = vi.fn();

    fireEvent.pointerDown(source, { button: 0, clientX: 10, clientY: 10, isPrimary: true, pointerId: 23, pointerType: "touch" });
    fireEvent.pointerMove(source, { clientX: 30, clientY: 30, pointerId: 23, pointerType: "touch" });
    fireEvent.pointerUp(source, { clientX: 30, clientY: 30, pointerId: 23, pointerType: "touch" });
    fireEvent.click(source, { detail: 1, pointerType: "touch" });

    expect(source.setPointerCapture).not.toHaveBeenCalled();
    expect(onDrop).not.toHaveBeenCalled();
    expect(screen.getByTestId("clicks")).toHaveTextContent("1:0");
  });

  it("keeps_touch_workspace_compatibility_activation_suppressed_after_a_no_target_drag_release", () => {
    const interaction = createInteraction();
    const onWorkspaceDrop = vi.fn(() => true);
    render(
      <Harness
        interaction={interaction}
        onDrop={vi.fn() as never}
        onSettled={vi.fn()}
        workspaceTouchEnabled
        workspaceSourceOverride={createWorkspaceSource(onWorkspaceDrop)}
      />,
    );
    const source = screen.getByTestId("source");
    const target = screen.getByTestId("target");
    source.setPointerCapture = vi.fn();
    source.releasePointerCapture = vi.fn();
    target.getBoundingClientRect = () => rect(100, 0, 300, 200);

    fireEvent.pointerDown(source, { button: 0, clientX: 10, clientY: 10, isPrimary: true, pointerId: 25, pointerType: "touch" });
    fireEvent.pointerMove(source, { clientX: 30, clientY: 30, pointerId: 25, pointerType: "touch" });
    fireEvent.pointerUp(source, { clientX: 30, clientY: 30, pointerId: 25, pointerType: "touch" });
    firePointerActivation(source, "click", { detail: 1, pointerId: 25, pointerType: "touch" });

    expect(onWorkspaceDrop).not.toHaveBeenCalled();
    expect(screen.getByTestId("clicks")).toHaveTextContent("0:0");
  });

  it("clips_expanded_columns_to_their_board_and_rejects_release_outside_the_board", async () => {
    const interaction = createInteraction();
    const onDrop = vi.fn((request: DraftDropRequest): DraftDropDispatch => ({
      requestToken: request.requestToken,
      interactionGeneration: 1,
      outcome: Promise.resolve({ status: "ignored", reason: "busy" }),
    }));
    render(<Harness interaction={interaction} onDrop={onDrop} onSettled={vi.fn()} expanded />);
    const source = screen.getByTestId("source");
    source.setPointerCapture = vi.fn();
    source.releasePointerCapture = vi.fn();
    screen.getByTestId("deck-board").getBoundingClientRect = () => rect(0, 0, 100, 100);
    screen.getByTestId("deck-column-0").getBoundingClientRect = () => rect(-100, 0, 20, 100);
    screen.getByTestId("deck-column-1").getBoundingClientRect = () => rect(80, 0, 200, 100);
    screen.getByTestId("sideboard-board").getBoundingClientRect = () => rect(300, 0, 400, 100);
    screen.getByTestId("sideboard-column-0").getBoundingClientRect = () => rect(300, 0, 400, 100);

    fireEvent.pointerDown(source, { button: 0, clientX: 10, clientY: 10, isPrimary: true, pointerId: 30, pointerType: "mouse" });
    fireEvent.pointerMove(source, { clientX: 90, clientY: 50, pointerId: 30, pointerType: "mouse" });
    fireEvent.pointerUp(source, { clientX: 90, clientY: 50, pointerId: 30, pointerType: "mouse" });
    await act(async () => Promise.resolve());
    expect(onDrop).toHaveBeenLastCalledWith(expect.objectContaining({ destination: "deck", placementHint: { column: 1 } }));

    fireEvent.pointerDown(source, { button: 0, clientX: 10, clientY: 10, isPrimary: true, pointerId: 31, pointerType: "mouse" });
    fireEvent.pointerMove(source, { clientX: 110, clientY: 50, pointerId: 31, pointerType: "mouse" });
    fireEvent.pointerUp(source, { clientX: 110, clientY: 50, pointerId: 31, pointerType: "mouse" });
    expect(screen.getByTestId("preview")).toHaveTextContent("");
    expect(onDrop).toHaveBeenCalledTimes(1);
  });

  it("rejects_inter_column_gaps_and_orders_only_overlapping_containing_columns", async () => {
    const interaction = createInteraction();
    const onDrop = vi.fn((request: DraftDropRequest): DraftDropDispatch => ({
      requestToken: request.requestToken,
      interactionGeneration: 1,
      outcome: Promise.resolve({ status: "ignored", reason: "busy" }),
    }));
    render(<Harness interaction={interaction} onDrop={onDrop} onSettled={vi.fn()} expanded />);
    const source = screen.getByTestId("source");
    source.setPointerCapture = vi.fn();
    source.releasePointerCapture = vi.fn();
    screen.getByTestId("deck-board").getBoundingClientRect = () => rect(0, 0, 200, 100);
    screen.getByTestId("deck-column-0").getBoundingClientRect = () => rect(0, 0, 40, 100);
    screen.getByTestId("deck-column-1").getBoundingClientRect = () => rect(160, 0, 200, 100);
    screen.getByTestId("sideboard-board").getBoundingClientRect = () => rect(300, 0, 400, 100);
    screen.getByTestId("sideboard-column-0").getBoundingClientRect = () => rect(300, 0, 400, 100);

    fireEvent.pointerDown(source, { button: 0, clientX: 0, clientY: 0, isPrimary: true, pointerId: 40, pointerType: "mouse" });
    fireEvent.pointerMove(source, { clientX: 100, clientY: 50, pointerId: 40, pointerType: "mouse" });
    expect(JSON.parse(screen.getByTestId("deck-drop-state").textContent!)).toEqual({
      zoneActive: false,
      column: null,
      row: null,
    });
    fireEvent.pointerUp(source, { clientX: 100, clientY: 50, pointerId: 40, pointerType: "mouse" });
    expect(onDrop).not.toHaveBeenCalled();

    fireEvent.pointerDown(source, { button: 0, clientX: 20, clientY: 20, isPrimary: true, pointerId: 41, pointerType: "mouse" });
    fireEvent.pointerMove(source, { clientX: 39, clientY: 50, pointerId: 41, pointerType: "mouse" });
    expect(JSON.parse(screen.getByTestId("deck-drop-state").textContent!)).toEqual({ zoneActive: true, column: 0, row: null });
    fireEvent.pointerUp(source, { clientX: 39, clientY: 50, pointerId: 41, pointerType: "mouse" });
    await act(async () => Promise.resolve());
    expect(onDrop).toHaveBeenLastCalledWith(expect.objectContaining({ destination: "deck", placementHint: { column: 0 } }));

    fireEvent.pointerDown(source, { button: 0, clientX: 180, clientY: 20, isPrimary: true, pointerId: 42, pointerType: "mouse" });
    fireEvent.pointerMove(source, { clientX: 161, clientY: 50, pointerId: 42, pointerType: "mouse" });
    expect(JSON.parse(screen.getByTestId("deck-drop-state").textContent!)).toEqual({ zoneActive: true, column: 1, row: null });
    fireEvent.pointerUp(source, { clientX: 161, clientY: 50, pointerId: 42, pointerType: "mouse" });
    await act(async () => Promise.resolve());
    expect(onDrop).toHaveBeenLastCalledWith(expect.objectContaining({ destination: "deck", placementHint: { column: 1 } }));

    screen.getByTestId("deck-column-1").getBoundingClientRect = () => rect(0, 0, 40, 100);
    screen.getByTestId("sideboard-board").getBoundingClientRect = () => rect(0, 0, 200, 100);
    screen.getByTestId("sideboard-column-0").getBoundingClientRect = () => rect(0, 0, 40, 100);
    fireEvent.pointerDown(source, { button: 0, clientX: 10, clientY: 10, isPrimary: true, pointerId: 43, pointerType: "mouse" });
    fireEvent.pointerMove(source, { clientX: 30, clientY: 30, pointerId: 43, pointerType: "mouse" });
    fireEvent.pointerUp(source, { clientX: 30, clientY: 30, pointerId: 43, pointerType: "mouse" });
    await act(async () => Promise.resolve());
    expect(onDrop).toHaveBeenLastCalledWith(expect.objectContaining({ destination: "deck", placementHint: { column: 0 } }));
  });

  it("handles_pending_up_and_invalid_release_without_submission_then_reaches_a_valid_drop", async () => {
    const interaction = createInteraction();
    const onAdmission = vi.fn();
    const onDrop = vi.fn((request: DraftDropRequest): DraftDropDispatch => ({
      requestToken: request.requestToken, interactionGeneration: 1,
      outcome: Promise.resolve({ status: "ignored", reason: "busy" }),
    }));
    render(<Harness interaction={interaction} onDrop={onDrop} onAdmission={onAdmission} onSettled={vi.fn()} />);
    const source = screen.getByTestId("source");
    const target = screen.getByTestId("target");
    source.setPointerCapture = vi.fn();
    source.releasePointerCapture = vi.fn();
    target.getBoundingClientRect = () => rect(0, 0, 100, 100);

    fireEvent.pointerDown(source, { button: 0, clientX: 5, clientY: 5, isPrimary: true, pointerId: 50, pointerType: "mouse" });
    fireEvent.pointerUp(source, { clientX: 5, clientY: 5, pointerId: 50, pointerType: "mouse" });
    fireEvent.pointerDown(source, { button: 0, clientX: 5, clientY: 5, isPrimary: true, pointerId: 51, pointerType: "mouse" });
    fireEvent.pointerMove(source, { clientX: 20, clientY: 20, pointerId: 51, pointerType: "mouse" });
    fireEvent.pointerUp(source, { clientX: 200, clientY: 200, pointerId: 51, pointerType: "mouse" });
    expect(screen.getByTestId("preview")).toHaveTextContent("");
    expect(onDrop).not.toHaveBeenCalled();
    expect(onAdmission).not.toHaveBeenCalled();

    fireEvent.pointerDown(source, { button: 0, clientX: 5, clientY: 5, isPrimary: true, pointerId: 52, pointerType: "mouse" });
    fireEvent.pointerMove(source, { clientX: 20, clientY: 20, pointerId: 52, pointerType: "mouse" });
    fireEvent.pointerUp(source, { clientX: 20, clientY: 20, pointerId: 52, pointerType: "mouse" });
    await act(async () => Promise.resolve());
    expect(onDrop).toHaveBeenCalledTimes(1);
    expect(onAdmission).toHaveBeenCalledTimes(1);
    expect(source.releasePointerCapture).toHaveBeenCalledTimes(3);
  });

  it("distinguishes_pending_dragging_and_settling_lost_capture", async () => {
    const interaction = createInteraction();
    let resolveOutcome!: (value: { status: "ignored"; reason: "busy" }) => void;
    const onSettled = vi.fn();
    const onDrop = vi.fn((request: DraftDropRequest): DraftDropDispatch => {
      fireEvent.lostPointerCapture(screen.getByTestId("source"), { pointerId: 62, pointerType: "mouse" });
      return {
        requestToken: request.requestToken, interactionGeneration: 1,
        outcome: new Promise((resolve) => { resolveOutcome = resolve; }),
      };
    });
    render(<Harness interaction={interaction} onDrop={onDrop} onSettled={onSettled} />);
    const sourceElement = screen.getByTestId("source");
    const target = screen.getByTestId("target");
    sourceElement.setPointerCapture = vi.fn();
    sourceElement.releasePointerCapture = vi.fn();
    target.getBoundingClientRect = () => rect(0, 0, 100, 100);

    fireEvent.pointerDown(sourceElement, { button: 0, clientX: 5, clientY: 5, isPrimary: true, pointerId: 60, pointerType: "mouse" });
    fireEvent.lostPointerCapture(sourceElement, { pointerId: 60, pointerType: "mouse" });
    expect(screen.getByTestId("preview")).toHaveTextContent("");
    expect(screen.getByTestId("announcement")).toHaveTextContent("");
    fireEvent.pointerDown(sourceElement, { button: 0, clientX: 5, clientY: 5, isPrimary: true, pointerId: 61, pointerType: "mouse" });
    fireEvent.pointerMove(sourceElement, { clientX: 20, clientY: 20, pointerId: 61, pointerType: "mouse" });
    fireEvent.lostPointerCapture(sourceElement, { pointerId: 61, pointerType: "mouse" });
    fireEvent.lostPointerCapture(sourceElement, { pointerId: 61, pointerType: "mouse" });
    expect(screen.getByTestId("preview")).toHaveTextContent("");
    expect(screen.getByTestId("announcement")).toHaveTextContent("Pick cancelled.");

    fireEvent.pointerDown(sourceElement, { button: 0, clientX: 5, clientY: 5, isPrimary: true, pointerId: 62, pointerType: "mouse" });
    fireEvent.pointerMove(sourceElement, { clientX: 20, clientY: 20, pointerId: 62, pointerType: "mouse" });
    fireEvent.pointerUp(sourceElement, { clientX: 20, clientY: 20, pointerId: 62, pointerType: "mouse" });
    expect(screen.getByTestId("preview")).toHaveTextContent("");
    await act(async () => resolveOutcome({ status: "ignored", reason: "busy" }));
    expect(onDrop).toHaveBeenCalledTimes(1);
    expect(onSettled).toHaveBeenCalledWith({ kind: "outcome", outcome: { status: "ignored", reason: "busy" } });
  });

  it("retires_on_cancel_generation_replacement_and_rejected_dispatch_with_positive_reach", async () => {
    const interaction = createInteraction();
    const onSettled = vi.fn();
    const rejectedDrop = vi.fn((request: DraftDropRequest): DraftDropDispatch => ({
      requestToken: request.requestToken, interactionGeneration: 1,
      outcome: Promise.reject(new Error("offline")),
    }));
    render(<Harness interaction={interaction} onDrop={rejectedDrop} onSettled={onSettled} />);
    const source = screen.getByTestId("source");
    const target = screen.getByTestId("target");
    source.setPointerCapture = vi.fn();
    source.releasePointerCapture = vi.fn();
    target.getBoundingClientRect = () => rect(0, 0, 100, 100);

    fireEvent.pointerDown(source, { button: 0, clientX: 5, clientY: 5, isPrimary: true, pointerId: 70, pointerType: "mouse" });
    fireEvent.pointerCancel(source, { pointerId: 70, pointerType: "mouse" });
    fireEvent.pointerDown(source, { button: 0, clientX: 5, clientY: 5, isPrimary: true, pointerId: 71, pointerType: "mouse" });
    fireEvent.pointerMove(source, { clientX: 20, clientY: 20, pointerId: 71, pointerType: "mouse" });
    fireEvent.pointerCancel(source, { pointerId: 71, pointerType: "mouse" });
    expect(screen.getByTestId("preview")).toHaveTextContent("");
    expect(screen.getByTestId("announcement")).toHaveTextContent("Pick cancelled.");
    fireEvent.pointerDown(source, { button: 0, clientX: 5, clientY: 5, isPrimary: true, pointerId: 72, pointerType: "mouse" });
    fireEvent.pointerMove(source, { clientX: 20, clientY: 20, pointerId: 72, pointerType: "mouse" });
    act(() => interaction.publish({ interactionGeneration: 2, interactionGenerationCause: "lifecycle", pickInteractionLocked: false, pendingPickIntent: null }));
    expect(screen.getByTestId("preview")).toHaveTextContent("");
    fireEvent.pointerUp(source, { clientX: 20, clientY: 20, pointerId: 72, pointerType: "mouse" });
    expect(rejectedDrop).not.toHaveBeenCalled();

    act(() => interaction.publish({ interactionGeneration: 1, interactionGenerationCause: "lifecycle", pickInteractionLocked: false, pendingPickIntent: null }));
    fireEvent.pointerDown(source, { button: 0, clientX: 5, clientY: 5, isPrimary: true, pointerId: 73, pointerType: "mouse" });
    fireEvent.pointerMove(source, { clientX: 20, clientY: 20, pointerId: 73, pointerType: "mouse" });
    fireEvent.pointerUp(source, { clientX: 20, clientY: 20, pointerId: 73, pointerType: "mouse" });
    await act(async () => Promise.resolve());
    expect(rejectedDrop).toHaveBeenCalledTimes(1);
    expect(onSettled).toHaveBeenCalledWith({ kind: "error" });
    expect(screen.getByTestId("announcement")).toHaveTextContent("Could not submit Card One. Try again.");
  });

  it("retires_pending_and_settling_work_on_disable_dispose_and_unmount", async () => {
    const interaction = createInteraction();
    let resolveOutcome!: (value: { status: "ignored"; reason: "busy" }) => void;
    const onSettled = vi.fn();
    const onDrop = vi.fn((request: DraftDropRequest): DraftDropDispatch => ({
      requestToken: request.requestToken, interactionGeneration: 1,
      outcome: new Promise((resolve) => { resolveOutcome = resolve; }),
    }));
    const rendered = render(<Harness interaction={interaction} onDrop={onDrop} onSettled={onSettled} />);
    const source = screen.getByTestId("source");
    const target = screen.getByTestId("target");
    source.setPointerCapture = vi.fn();
    source.releasePointerCapture = vi.fn();
    target.getBoundingClientRect = () => rect(0, 0, 100, 100);
    fireEvent.pointerDown(source, { button: 0, clientX: 5, clientY: 5, isPrimary: true, pointerId: 80, pointerType: "mouse" });
    rendered.rerender(<Harness interaction={interaction} onDrop={onDrop} onSettled={onSettled} enabled={false} />);
    expect(screen.getByTestId("preview")).toHaveTextContent("");
    fireEvent.pointerUp(source, { clientX: 20, clientY: 20, pointerId: 80, pointerType: "mouse" });
    expect(onDrop).not.toHaveBeenCalled();

    rendered.rerender(<Harness interaction={interaction} onDrop={onDrop} onSettled={onSettled} />);
    const freshSource = screen.getByTestId("source");
    const freshTarget = screen.getByTestId("target");
    freshSource.setPointerCapture = vi.fn(); freshSource.releasePointerCapture = vi.fn();
    freshTarget.getBoundingClientRect = () => rect(0, 0, 100, 100);
    fireEvent.pointerDown(freshSource, { button: 0, clientX: 5, clientY: 5, isPrimary: true, pointerId: 81, pointerType: "mouse" });
    fireEvent.pointerMove(freshSource, { clientX: 20, clientY: 20, pointerId: 81, pointerType: "mouse" });
    fireEvent.pointerUp(freshSource, { clientX: 20, clientY: 20, pointerId: 81, pointerType: "mouse" });
    fireEvent.click(screen.getByRole("button", { name: "dispose" }));
    expect(screen.getByTestId("preview")).toHaveTextContent("");
    expect(onSettled).toHaveBeenCalledWith({ kind: "conflict" });
    await act(async () => resolveOutcome({ status: "ignored", reason: "busy" }));
    expect(onSettled).toHaveBeenCalledTimes(1);
    rendered.unmount();
    expect(interaction.listenerCount()).toBe(0);
  });

  it("balances_listeners_observers_subscriptions_and_ref_replacement_in_strict_mode", () => {
    const interaction = createInteraction();
    const add = vi.spyOn(window, "addEventListener");
    const remove = vi.spyOn(window, "removeEventListener");
    const observe = vi.fn();
    const unobserve = vi.fn();
    const disconnect = vi.fn();
    const OriginalResizeObserver = globalThis.ResizeObserver;
    globalThis.ResizeObserver = class {
      observe = observe;
      unobserve = unobserve;
      disconnect = disconnect;
    } as unknown as typeof ResizeObserver;
    const onDrop = (request: DraftDropRequest): DraftDropDispatch => ({
      requestToken: request.requestToken, interactionGeneration: 1,
      outcome: Promise.resolve({ status: "ignored", reason: "busy" }),
    });
    const rendered = render(<StrictMode><Harness interaction={interaction} onDrop={onDrop} onSettled={vi.fn()} targetVersion={0} /></StrictMode>);
    expect(interaction.listenerCount()).toBe(1);
    rendered.rerender(<StrictMode><Harness interaction={interaction} onDrop={onDrop} onSettled={vi.fn()} targetVersion={1} /></StrictMode>);
    expect(unobserve).toHaveBeenCalled();
    rendered.unmount();
    expect(interaction.listenerCount()).toBe(0);
    expect(disconnect).toHaveBeenCalled();
    expect(add.mock.calls.filter(([type]) => type === "scroll")).toHaveLength(remove.mock.calls.filter(([type]) => type === "scroll").length);
    expect(add.mock.calls.filter(([type]) => type === "resize")).toHaveLength(remove.mock.calls.filter(([type]) => type === "resize").length);
    globalThis.ResizeObserver = OriginalResizeObserver;
    add.mockRestore();
    remove.mockRestore();
  });

  it("observes_pre_effect_targets_then_balances_replacement_and_cleanup", () => {
    const interaction = createInteraction();
    const observe = vi.fn();
    const unobserve = vi.fn();
    const disconnect = vi.fn();
    const OriginalResizeObserver = globalThis.ResizeObserver;
    globalThis.ResizeObserver = class {
      observe = observe;
      unobserve = unobserve;
      disconnect = disconnect;
    } as unknown as typeof ResizeObserver;
    const onDrop = (request: DraftDropRequest): DraftDropDispatch => ({
      requestToken: request.requestToken, interactionGeneration: 1,
      outcome: Promise.resolve({ status: "ignored", reason: "busy" }),
    });

    const rendered = render(<Harness interaction={interaction} onDrop={onDrop} onSettled={vi.fn()} targetVersion={0} />);
    const initialTarget = screen.getByTestId("target");
    expect(observe).toHaveBeenCalledTimes(1);
    expect(observe).toHaveBeenCalledWith(initialTarget);

    rendered.rerender(<Harness interaction={interaction} onDrop={onDrop} onSettled={vi.fn()} targetVersion={1} />);
    const replacementTarget = screen.getByTestId("target");
    expect(unobserve).toHaveBeenCalledWith(initialTarget);
    expect(observe).toHaveBeenCalledWith(replacementTarget);
    expect(observe).toHaveBeenCalledTimes(2);

    rendered.unmount();
    expect(unobserve).toHaveBeenCalledWith(replacementTarget);
    expect(disconnect).toHaveBeenCalledOnce();
    globalThis.ResizeObserver = OriginalResizeObserver;
  });

  describe("an owned drop whose interaction generation moves", () => {
    const ownedIntent = {
      kind: "pick", instanceIds: ["card-1"], destination: "sideboard", placementHint: { column: 2 },
    } as const;

    /** Drops `card-1` on the collapsed sideboard; the dispatch takes the lock with its own intent. */
    function dropOwned(
      interaction: ReturnType<typeof createInteraction>,
      outcome: Promise<DraftPickOutcome>,
      onSettled: (result: PackDropSettlement) => void,
    ) {
      const onDrop = vi.fn((request: DraftDropRequest): DraftDropDispatch => {
        interaction.publish({ interactionGeneration: 1, interactionGenerationCause: "lifecycle", pickInteractionLocked: true, pendingPickIntent: ownedIntent });
        return { requestToken: request.requestToken, interactionGeneration: 1, outcome };
      });
      const rendered = render(<Harness interaction={interaction} onDrop={onDrop as never} onSettled={onSettled} />);
      const source = screen.getByTestId("source");
      const target = screen.getByTestId("target");
      source.setPointerCapture = vi.fn();
      source.releasePointerCapture = vi.fn();
      target.getBoundingClientRect = () => rect(0, 0, 200, 200);
      fireEvent.pointerDown(source, { button: 0, clientX: 10, clientY: 10, isPrimary: true, pointerId: 4, pointerType: "mouse" });
      fireEvent.pointerMove(source, { clientX: 30, clientY: 30, pointerId: 4, pointerType: "mouse" });
      fireEvent.pointerUp(source, { clientX: 30, clientY: 30, pointerId: 4, pointerType: "mouse" });
      expect(onDrop).toHaveBeenCalledOnce();
      return { rendered, onDrop };
    }

    it("settles_an_owned_drop_on_its_outcome_when_its_unlock_moves_the_generation", async () => {
      // An accepted selection installs a new prompt in the same update that
      // releases the drop's lock; both orders of that update and the outcome.
      for (const order of ["unlock-first", "outcome-first"] as const) {
        const interaction = createInteraction();
        let resolveOutcome!: (value: { status: "acknowledged" }) => void;
        const outcome = new Promise<{ status: "acknowledged" }>((resolve) => { resolveOutcome = resolve; });
        const onSettled = vi.fn();
        dropOwned(interaction, outcome, onSettled);
        expect(onSettled).not.toHaveBeenCalled();

        const unlock = () => interaction.publish({ interactionGeneration: 2, interactionGenerationCause: "accepted-selection", pickInteractionLocked: false, pendingPickIntent: null });
        if (order === "unlock-first") {
          act(unlock);
          expect(onSettled).not.toHaveBeenCalled();
          await act(async () => resolveOutcome({ status: "acknowledged" }));
        } else {
          await act(async () => resolveOutcome({ status: "acknowledged" }));
          expect(onSettled).not.toHaveBeenCalled();
          act(unlock);
        }

        expect(onSettled).toHaveBeenCalledExactlyOnceWith({ kind: "outcome", outcome: { status: "acknowledged" } });
        expect(screen.getByTestId("announcement")).toHaveTextContent("Picked Card One.");
        cleanup();
      }
    });

    it("conflicts_an_owned_drop_when_the_generation_moves_before_its_unlock", () => {
      const interaction = createInteraction();
      const onSettled = vi.fn();
      dropOwned(interaction, new Promise(() => undefined), onSettled);
      // Admitted: a refused admission settles as soon as the pointer is released.
      expect(onSettled).not.toHaveBeenCalled();

      act(() => interaction.publish({ interactionGeneration: 2, interactionGenerationCause: "lifecycle", pickInteractionLocked: true, pendingPickIntent: ownedIntent }));

      expect(onSettled).toHaveBeenCalledExactlyOnceWith({ kind: "conflict" });
    });

    it("conflicts_an_owned_pending_drop_replaced_by_a_lifecycle_and_captures_the_next_drag", async () => {
      // A reset or a replacing start publishes a new generation with no lock and
      // no pending intent, the same shape as an accepted selection's prompt
      // advance; only the store's cause tells them apart.
      const interaction = createInteraction();
      let resolveOutcome!: (value: DraftPickOutcome) => void;
      const outcome = new Promise<DraftPickOutcome>((resolve) => { resolveOutcome = resolve; });
      const onSettled = vi.fn();
      const { rendered, onDrop } = dropOwned(interaction, outcome, onSettled);
      const source = screen.getByTestId("source");

      // Reach: the drop is admitted as owned and still pending, and it holds the
      // controller, so a pointer-down now captures nothing.
      expect(interaction.read()).toMatchObject({ pickInteractionLocked: true, pendingPickIntent: ownedIntent });
      expect(onSettled).not.toHaveBeenCalled();
      fireEvent.pointerDown(source, { button: 0, clientX: 10, clientY: 10, isPrimary: true, pointerId: 5, pointerType: "mouse" });
      expect(source.setPointerCapture).toHaveBeenCalledExactlyOnceWith(4);

      act(() => interaction.publish({ interactionGeneration: 2, interactionGenerationCause: "lifecycle", pickInteractionLocked: false, pendingPickIntent: null }));

      const nextSettled = vi.fn();
      rendered.rerender(
        <Harness
          interaction={interaction}
          onDrop={onDrop as never}
          onSettled={nextSettled}
          sourceOverride={{
            kind: "pick", authorityId: "card-2", sourceInstanceId: "card-2", instanceIds: ["card-2"], cards: [card],
            sourceIndices: [0], interactionGeneration: 2, previewWidth: 146, previewHeight: 204, previewImages: [],
            onAdmission: vi.fn(), onSettled: nextSettled,
          }}
        />,
      );
      fireEvent.pointerDown(source, { button: 0, clientX: 10, clientY: 10, isPrimary: true, pointerId: 6, pointerType: "mouse" });
      expect(source.setPointerCapture).toHaveBeenLastCalledWith(6);
      expect(onSettled).toHaveBeenCalledExactlyOnceWith({ kind: "conflict" });

      // The replaced drop's late outcome settles nothing and leaves the new drag live.
      await act(async () => resolveOutcome({ status: "ignored", reason: "stale" }));
      expect(onSettled).toHaveBeenCalledOnce();
      fireEvent.pointerMove(source, { clientX: 30, clientY: 30, pointerId: 6, pointerType: "mouse" });
      expect(screen.getByTestId("preview")).not.toHaveTextContent("");
      expect(nextSettled).not.toHaveBeenCalled();
    });
  });
});

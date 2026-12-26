import { readFileSync } from "node:fs";
import { resolve } from "node:path";

import { act, cleanup, fireEvent, render } from "@testing-library/react";
import { useRef, type ReactNode } from "react";
import { afterEach, beforeEach, describe, expect, it, vi, onTestFinished } from "vitest";

import type { GameEvent, GameObject, GameState, ObjectId, PlayerId } from "../../../adapter/types.ts";
import { CROSS_MS, CROSS_PICTURE_WAIT_MS, pictureOf, readPicture } from "../../../animation/controlCross.ts";
import { normalizeEvents } from "../../../animation/eventNormalizer.ts";
import { getSeatColor } from "../../../hooks/useSeatColor.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { buildGameObject, buildObjectMap } from "../../../test/factories/gameObjectFactory.ts";
import { buildGameState } from "../../../test/factories/gameStateFactory.ts";
import { useFitSeatZoom } from "../../board/useFitSeatZoom.ts";
import { ControlCrossLayer } from "../ControlCrossLayer.tsx";

const SEATS: PlayerId[] = [0, 1, 2];
let reducedMotion = false;
let picturesLoaded = true;
const motionListeners = new Set<() => void>();
let glowFades: Array<{ onfinish: (() => void) | null }> = [];

/** jsdom lays nothing out: an element titled `box:left,top,width,height` stands there. */
const boxOf = (element: Element) =>
  element.getAttribute("title")?.match(/^box:(.*)$/)?.[1].split(",").map(Number);

const originals = ([
  [HTMLElement.prototype, "animate"], [HTMLElement.prototype, "offsetWidth"], [HTMLElement.prototype, "offsetHeight"],
  [HTMLElement.prototype, "getBoundingClientRect"], [HTMLImageElement.prototype, "complete"],
  [HTMLImageElement.prototype, "naturalWidth"],
] as const).map(([target, key]) => ({ target, key, descriptor: Object.getOwnPropertyDescriptor(target, key) }));

function card(id: ObjectId, controller: PlayerId, extra: Partial<GameObject> = {}): GameObject {
  return buildGameObject({ id, controller, name: `Card ${id}`, zone: "Battlefield", incarnation: 1, ...extra });
}

function board(...objects: GameObject[]): GameState {
  return buildGameState({
    objects: buildObjectMap(...objects),
    battlefield: objects.filter((o) => o.zone === "Battlefield").map((o) => o.id),
    seat_order: SEATS,
  });
}

const changed = (id: ObjectId, from: PlayerId = 0, to: PlayerId = 1): GameEvent =>
  ({ type: "ControllerChanged", data: { object_id: id, old_controller: from, new_controller: to } });

interface TileProps {
  id: ObjectId;
  /** Where each seat's row is; by default each seat has its own. */
  top?: (controller: PlayerId) => number;
  grouped?: string;
  /** Whether the seat is held behind a fitting trial's still copy. */
  held?: boolean;
  tapAngle?: number;
  attached?: ObjectId;
  /** The seat on which the tile has only just mounted and still paints nothing. */
  fadingAt?: PlayerId;
  /** A seat the board dims for good, as it does one that is not on turn. */
  dimmedAt?: PlayerId;
}

function Tile({ id, top = (seat) => 500 - seat * 200, grouped, held, tapAngle, attached, fadingAt, dimmedAt }: TileProps) {
  const object = useGameStore((s) => s.gameState?.objects[id]);
  if (!object || object.zone !== "Battlefield") return null;
  const box = `box:${id * 200},${top(object.controller)},120,90`;
  const content = (
    <div
      key={object.controller}
      data-permanent-card={id}
      data-grouped-ids={grouped}
      data-tap-angle={tapAngle}
      title={box}
      style={object.controller === fadingAt ? { opacity: 0 } : undefined}
    >
      {grouped && <span data-permanent-count="pile">x3</span>}
      {grouped && (
        <>
          <span className="permanent-status-pill">Goaded<span className="permanent-status-count">x1</span></span>
          <span className="permanent-status-pill">Suspected</span>
        </>
      )}
      <img title={box} alt="" src={object.face_down ? "/back.png" : `/${object.name}.png`} />
      {attached !== undefined && <Tile id={attached} top={() => top(object.controller) + 20} />}
    </div>
  );
  if (held) return <div data-seat-held="" style={{ opacity: 0 }}>{content}</div>;
  return object.controller === dimmedAt ? <div style={{ opacity: 0.82 }}>{content}</div> : content;
}

const tile = (id: ObjectId = 1) => document.querySelector<HTMLElement>(`[data-permanent-card="${id}"]`)!;
const glide = "translate3d(0px, 150px, 0px)";
const flights = () => document.querySelectorAll<HTMLElement>("[data-control-cross]");
const glows = () => document.querySelectorAll<HTMLElement>("[data-control-glow]");
const pass = (ms: number) => act(() => vi.advanceTimersByTimeAsync(ms));
const commit = (gameState: GameState, events: GameEvent[], extra: Record<string, unknown> = {}) =>
  act(() => { useGameStore.setState({ gameState, events, eventsPresented: true, ...extra }); });

function show(before: GameState, tiles: TileProps[] = [{ id: 1 }], wrap = (tiles: ReactNode) => tiles) {
  act(() => { useGameStore.setState({ gameState: before, events: [], eventsPresented: false }); });
  return render(<>{wrap(tiles.map((props) => <Tile key={props.id} {...props} />))}<ControlCrossLayer /></>);
}

/** The flying card's centre and angle. */
function flying() {
  expect(flights()).toHaveLength(1);
  const element = flights()[0].firstElementChild as HTMLElement;
  const [, x, y, angle] = /translate\((-?[\d.]+)px, (-?[\d.]+)px\) rotate\((-?[\d.]+)deg\)/.exec(element.style.transform)!;
  return {
    x: Number(x) + Number.parseFloat(element.style.width) / 2,
    y: Number(y) + Number.parseFloat(element.style.height) / 2,
    angle: Number(angle),
  };
}

function expectAtRest() {
  expect(flights()).toHaveLength(0);
  expect(glows()).toHaveLength(0);
  for (const element of document.querySelectorAll<HTMLElement>("[data-permanent-card]")) {
    expect(element).not.toHaveAttribute("data-control-crossing");
    expect(element).not.toHaveAttribute("data-control-still");
    expect(element.getAttribute("style")).toBeNull();
  }
}

const shadowOf = (controller: PlayerId) => {
  const probe = document.createElement("div");
  const color = getSeatColor(controller, SEATS);
  probe.style.boxShadow = `0 0 0 3px ${color},0 0 30px 10px ${color}`;
  return probe.style.boxShadow;
};

beforeEach(() => {
  vi.useFakeTimers({
    toFake: ["setTimeout", "clearTimeout", "requestAnimationFrame", "cancelAnimationFrame", "performance"],
  });
  useGameStore.getState().reset();
  useGameStore.setState({ pendingUndoId: null });
  usePreferencesStore.setState({ animationSpeedMultiplier: 1 });
  reducedMotion = false;
  picturesLoaded = true;
  motionListeners.clear();
  glowFades = [];
  vi.spyOn(window, "matchMedia").mockImplementation((query) => ({
    media: query,
    get matches() { return reducedMotion; },
    addEventListener: (_type: string, listener: () => void) => { motionListeners.add(listener); },
    removeEventListener: (_type: string, listener: () => void) => { motionListeners.delete(listener); },
  }) as unknown as MediaQueryList);
  Object.defineProperties(HTMLElement.prototype, {
    animate: {
      configurable: true,
      value() {
        const animation = { onfinish: null, cancel: vi.fn() };
        glowFades.push(animation);
        return animation;
      },
    },
    offsetWidth: { configurable: true, get(this: HTMLElement) { return boxOf(this)?.[2] ?? 0; } },
    offsetHeight: { configurable: true, get(this: HTMLElement) { return boxOf(this)?.[3] ?? 0; } },
    getBoundingClientRect: {
      configurable: true,
      value(this: HTMLElement) {
        const [x = 0, y = 0, w = 0, h = 0] = boxOf(this) ?? [];
        return new DOMRect(x, y, w, h);
      },
    },
  });
  Object.defineProperties(HTMLImageElement.prototype, {
    complete: { configurable: true, get: () => picturesLoaded },
    naturalWidth: { configurable: true, get: () => (picturesLoaded ? 100 : 0) },
  });
});

afterEach(() => {
  cleanup();
  useGameStore.getState().reset();
  for (const { target, key, descriptor } of originals) {
    if (descriptor) Object.defineProperty(target, key, descriptor);
    else Reflect.deleteProperty(target, key);
  }
  Reflect.deleteProperty(document, "visibilityState");
  vi.useRealTimers();
  vi.restoreAllMocks();
});

describe("ControlCrossLayer", () => {
  it.each(["source", "destination"])("skips the flight when the %s is clipped by a scrollport", (clipped) => {
    const clipSource = clipped === "source";
    const { getByTestId } = show(board(card(1, 0)), undefined, (tiles) => (
      <div data-testid="scrollport" data-seat-rows-scroller="">{tiles}</div>
    ));
    // Both card boxes are inside the viewport, but this band only shows one of them.
    Object.defineProperty(getByTestId("scrollport"), "getBoundingClientRect", {
      value: () => new DOMRect(0, clipSource ? 300 : 500, 400, 90),
    });

    commit(board(card(1, 1)), [changed(1)]);

    expect(flights()).toHaveLength(0);
    expect(glows()).toHaveLength(clipSource ? 1 : 0);
    expect(tile()).not.toHaveAttribute("data-control-crossing");
  });

  it("keeps CSS paint and SVG references on a copy without borrowing board identities", () => {
    const source = document.createElement("div");
    source.title = "box:200,500,120,90";
    source.setAttribute("data-permanent-card", "1");
    source.setAttribute("data-tap-angle", "90");
    source.style.setProperty("--card-w", "120px");
    source.style.fontFamily = "monospace";
    source.innerHTML = `
      <div class="counted-keyword-strip"><span data-keyword-min-cells="2">Flying</span></div>
      <div data-status-fit="numeral" data-object-id="1">2</div>
      <div data-permanent-card="2" style="transform: rotate(12deg)">Attachment</div>
      <div data-permanent-count>x3</div><div data-pile-ring></div>
      <div data-attack-arrow></div><div data-tap-flash></div>
      <svg><defs><linearGradient id="paint"></linearGradient></defs><path fill="url(#paint)"/></svg>
    `;
    document.body.append(source);
    try {
      const captured = readPicture(source, 0.8);
      const { element } = pictureOf(captured);
      const another = pictureOf(captured).element;

      expect(element).toHaveAttribute("data-control-picture");
      expect(element).toHaveAttribute("data-tap-angle", "90");
      expect(element.style.getPropertyValue("--card-w")).toBe("120px");
      // The copy is detached, so it has no computed style: read what was written on it.
      expect([element.style.width, element.style.height, element.style.fontFamily, element.style.opacity])
        .toEqual(["120px", "90px", "monospace", "0.8"]);
      expect(element.querySelector(".counted-keyword-strip > [data-keyword-min-cells='2']")).toHaveTextContent("Flying");
      expect(element.querySelector("[data-status-fit='numeral']")).toHaveTextContent("2");
      expect(element).not.toHaveAttribute("data-permanent-card");
      expect(element.querySelector("[data-object-id], [data-permanent-card]")).toBeNull();
      expect(element.querySelector("[data-permanent-count], [data-pile-ring], [data-attack-arrow], [data-tap-flash]")).toBeNull();
      const id = element.querySelector("linearGradient")!.id;
      expect(id).not.toBe("paint");
      expect(id).not.toBe(another.querySelector("linearGradient")!.id);
      expect(element.querySelector("path")).toHaveAttribute("fill", `url(#${id})`);
    } finally {
      source.remove();
    }
  });

  it("lets the flying counter badge inherit unitless line-height", () => {
    const { getByTestId } = render(
      <div style={{ fontSize: "16px", lineHeight: 1.5 }}>
        <div data-testid="source">
          <span style={{ fontSize: "10px" }}>+1/+1 x2</span>
        </div>
      </div>,
    );
    // Simulate the browser's resolved line-height at the tile. jsdom has no layout.
    const computed = document.createElement("div").style;
    computed.fontSize = "16px";
    computed.lineHeight = "24px";
    vi.spyOn(window, "getComputedStyle").mockReturnValueOnce(computed);

    const { element } = pictureOf(readPicture(getByTestId("source"), 1));

    expect(element.style.lineHeight).toBe("");
    expect(element.style.fontSize).toBe("16px");
    expect(element.querySelector("span")?.style.fontSize).toBe("10px");
  });

  it.each([false, true])("only clones the landing when its face has changed (%s)", (newFace) => {
    show(board(card(1, 0)));
    const clone = vi.spyOn(Node.prototype, "cloneNode");
    const name = newFace ? "New face" : "Card 1";
    commit(board(card(1, 1, { name })), [changed(1)]);

    const tileCopies = clone.mock.contexts.filter((node) => node instanceof HTMLElement && node.hasAttribute("data-permanent-card"));
    expect(tileCopies).toHaveLength(newFace ? 2 : 1);
    expect(flights()[0].querySelector("img")).toHaveAttribute("src", `/${name}.png`);
  });

  it("crosses a copy from the old place to the new one and glows in the new controller's colour", async () => {
    show(board(card(1, 0)));
    commit(board(card(1, 1)), [changed(1)]);

    expect(flying()).toMatchObject({ x: 260, y: 545 });
    // The real tile is in its new place from the start, unpainted.
    expect(tile()).toHaveAttribute("data-control-crossing");
    expect(tile()).toHaveAttribute("data-control-still");

    await pass(230);
    expect(flying().y).toBeGreaterThan(345);
    expect(flying().y).toBeLessThan(545);
    expect(glows()).toHaveLength(0);

    await pass(260);
    expect(flights()).toHaveLength(0);
    expect(tile()).not.toHaveAttribute("data-control-crossing");
    expect(glows()).toHaveLength(1);
    expect(glows()[0].parentElement).toBe(tile());
    expect(glows()[0].style.boxShadow).toBe(shadowOf(1));

    act(() => glowFades[0].onfinish?.());
    expectAtRest();
  });

  it("turns from the old tile's angle to the new one's without a jump", async () => {
    const view = show(board(card(1, 0)), [{ id: 1, tapAngle: 90 }]);
    act(() => {
      useGameStore.setState({ gameState: board(card(1, 1)), events: [changed(1)], eventsPresented: true });
      view.rerender(<><Tile id={1} /><ControlCrossLayer /></>);
    });

    expect(flying().angle).toBe(90);
    await pass(230);
    expect(flying().angle).toBeGreaterThan(0);
    expect(flying().angle).toBeLessThan(90);
  });

  it.each<[string, GameState, GameState, GameEvent[], Record<string, unknown>?]>([
    ["no control event", board(card(1, 0)), board(card(1, 1)), []],
    ["an update that was not presented", board(card(1, 0)), board(card(1, 1)), [changed(1)], { eventsPresented: false }],
    ["a card that returned as a new object", board(card(1, 0)), board(card(1, 1, { incarnation: 2 })), [changed(1)]],
    ["a card that entered in this update", board(card(1, 0, { zone: "Exile" })), board(card(1, 1)), [changed(1)]],
    ["a card that moved zones in this update", board(card(1, 0)), board(card(1, 1)), [
      changed(1),
      { type: "ZoneChanged", data: { object_id: 1, from: "Battlefield", to: "Battlefield" } } as GameEvent,
    ]],
  ])("plays nothing for %s", (_name, before, after, events, extra) => {
    show(before);
    commit(after, events, extra);

    expectAtRest();
  });

  it("crosses several cards at once", () => {
    show(board(card(1, 0), card(2, 1)), [{ id: 1 }, { id: 2 }]);
    commit(board(card(1, 1), card(2, 0)), [changed(1), changed(2, 1, 0)]);

    expect(flights()).toHaveLength(2);
  });

  it("carries an attachment inside its host and never flies it a second time", () => {
    show(board(card(1, 0), card(2, 0)), [{ id: 1, attached: 2 }]);
    commit(board(card(1, 1), card(2, 1)), [changed(1), changed(2)]);

    expect(flights()).toHaveLength(1);
    expect(flights()[0].querySelectorAll("img")).toHaveLength(2);
  });

  it.each<[string, ObjectId, Partial<GameObject>, Partial<GameObject>]>([
    ["the host turns face down", 1, {}, { face_down: true }],
    ["the host turns face up", 1, { face_down: true }, { face_down: false }],
    ["the host transforms", 1, {}, { transformed: true }],
    ["the attachment turns face down", 2, {}, { face_down: true }],
  ])("unveils the landing when %s mid-flight", async (_case, id, before, after) => {
    const view = (controller: PlayerId, face: Partial<GameObject>) => board(
      card(1, controller, { attachments: [2], ...(id === 1 ? face : {}) }),
      card(2, 0, id === 2 ? face : {}),
    );
    show(view(0, before), [{ id: 1, attached: 2 }]);
    commit(view(1, before), [changed(1)]);
    await pass(100);
    expect(flights()).toHaveLength(1);
    expect(tile()).toHaveAttribute("data-control-crossing");

    commit(view(1, after), []);
    act(() => { vi.advanceTimersToNextFrame(); });

    expectAtRest();
  });

  it("only glows when the card's place does not change", () => {
    show(board(card(1, 0)), [{ id: 1, top: () => 300 }]);
    commit(board(card(1, 1)), [changed(1)]);

    expect(flights()).toHaveLength(0);
    expect(tile()).not.toHaveAttribute("data-control-crossing");
    expect(glows()).toHaveLength(1);
  });

  it("takes one card out of a pile without the pile's counts, onto a pile it leaves painted", () => {
    show(board(card(1, 0)), [{ id: 1, grouped: "1 2 3" }]);
    commit(board(card(1, 1)), [changed(1)]);

    expect(flights()).toHaveLength(1);
    expect(flights()[0].textContent).not.toContain("x3");
    // "Goaded x1" is one of the pile, perhaps not this card; a status without a count is every card's.
    expect(flights()[0].textContent).not.toContain("Goaded");
    expect(flights()[0].textContent).toContain("Suspected");
    expect(tile()).not.toHaveAttribute("data-control-crossing");
  });

  it("keeps the counted statuses when the whole pile crosses", () => {
    show(board(card(1, 0), card(2, 0)), [{ id: 1, grouped: "1 2" }]);
    commit(board(card(1, 1), card(2, 1)), [changed(1), changed(2)]);

    expect(flights()).toHaveLength(1);
    expect(flights()[0].textContent).toContain("Goaded");
  });

  function SharedLandingPile({ splitLast = false }: { splitLast?: boolean }) {
    const objects = useGameStore((s) => s.gameState?.objects);
    const members = [2, 3];
    const arrived = members.filter((id) => objects?.[id]?.controller === 1 && !(splitLast && id === 3));
    return (
      <>
        <Tile id={1} grouped={[1, ...arrived].join(" ")} />
        {members.filter((id) => !arrived.includes(id)).map((id) => <Tile key={id} id={id} />)}
      </>
    );
  }

  const betweenFlights = 160;
  async function startSharedFlights() {
    commit(board(card(1, 1), card(2, 0), card(3, 0)), []);
    const view = render(<><SharedLandingPile /><ControlCrossLayer /></>);
    commit(board(card(1, 1), card(2, 1), card(3, 0)), [changed(2)]);
    await pass(betweenFlights);
    commit(board(card(1, 1), card(2, 1), card(3, 1)), [changed(3)]);

    expect(flights()).toHaveLength(2);
    expect(tile()).toHaveAttribute("data-grouped-ids", "1 2 3");
    expect(tile()).toHaveAttribute("data-control-still");
    return view;
  }

  it("keeps the shared landing still on the frame the first flight lands", async () => {
    await startSharedFlights();
    const landing = tile();

    await pass(CROSS_MS - betweenFlights);
    expect(flights()).toHaveLength(2);
    act(() => { vi.advanceTimersToNextFrame(); });
    expect(flights()).toHaveLength(1);
    expect(flights()[0]).toHaveAttribute("data-control-cross", "3");
    expect(landing).toHaveAttribute("data-control-still");

    const setAttribute = vi.spyOn(landing, "setAttribute");
    await pass(32);
    expect(setAttribute).not.toHaveBeenCalledWith("data-control-still", "");

    await pass(betweenFlights);
    expect(flights()).toHaveLength(0);
    expect(landing).not.toHaveAttribute("data-control-still");
  });

  it("keeps a pressed shared landing still when one flight is interrupted", async () => {
    await startSharedFlights();
    const landing = tile();
    landing.style.transform = glide;

    fireEvent.pointerDown(landing.querySelector("img")!);
    expect(flights()).toHaveLength(0);
    commit(board(card(1, 1), card(3, 1)), []);
    expect(landing).toHaveAttribute("data-control-still");
    act(() => { vi.advanceTimersToNextFrame(); });
    expect(landing).toHaveAttribute("data-control-still");

    landing.style.transform = "none";
    act(() => { vi.advanceTimersToNextFrame(); });
    expect(landing).not.toHaveAttribute("data-control-still");
  });

  it("keeps the original landing still when the second flight retargets in the same frame", async () => {
    const view = await startSharedFlights();
    const landing = tile();
    landing.style.transform = glide;

    view.rerender(<><SharedLandingPile splitLast /><ControlCrossLayer /></>);
    act(() => { vi.advanceTimersToNextFrame(); });

    expect(flights()).toHaveLength(2);
    expect(landing).toHaveAttribute("data-grouped-ids", "1 2");
    expect(landing).toHaveAttribute("data-control-still");
    expect(tile(3)).toHaveAttribute("data-control-still");
  });

  it.each([2, 7])("flies up to six of %i separated members from one picture of the old pile", (count) => {
    vi.stubGlobal("innerWidth", 2000);
    onTestFinished(() => {
      vi.unstubAllGlobals();
    });
    const members = Array.from({ length: count }, (_, i) => i + 2);
    function Pile() {
      const objects = useGameStore((s) => s.gameState?.objects);
      const separate = members.filter((id) => objects?.[id]?.controller === 1);
      const grouped = [1, ...members.filter((id) => !separate.includes(id))].join(" ");
      return <><Tile id={1} grouped={grouped} />{separate.map((id) => <Tile key={id} id={id} />)}</>;
    }
    commit(board(card(1, 0), ...members.map((id) => card(id, 0))), []);
    render(<><Pile /><ControlCrossLayer /></>);
    const capture = vi.spyOn(tile(), "cloneNode");

    commit(board(card(1, 0), ...members.map((id) => card(id, 1))), members.map((id) => changed(id)));

    expect([...flights()].map((flight) => flight.dataset.controlCross)).toEqual(members.slice(0, 6).map(String));
    expect(glows()).toHaveLength(Math.max(0, count - 6));
    expect(capture).toHaveBeenCalledOnce();
    for (const flight of flights()) {
      expect(flight.firstElementChild).toHaveStyle({ transform: "translate(200px, 500px) rotate(0deg) scale(1)" });
      expect(flight.textContent).not.toContain("Goaded");
    }
    expect(tile()).not.toHaveAttribute("data-control-crossing");
  });

  it("takes the card's picture from a held seat as painted", () => {
    show(board(card(1, 0)), [{ id: 1, held: true }]);
    commit(board(card(1, 1)), [changed(1)]);

    expect(flights()).toHaveLength(1);
    const picture = (flights()[0].firstElementChild as HTMLElement).firstElementChild as HTMLElement;
    expect(picture.style.opacity).toBe("1");
  });

  it("flies the card it saw while the new tile is still fading in", () => {
    show(board(card(1, 0)), [{ id: 1, fadingAt: 1 }]);
    commit(board(card(1, 1)), [changed(1)]);

    expect(flights()).toHaveLength(1);
    const picture = (flights()[0].firstElementChild as HTMLElement).firstElementChild as HTMLElement;
    expect(picture.style.opacity).toBe("1");
  });

  it("lands on a dimmed seat as soon as the flight is over", async () => {
    show(board(card(1, 0)), [{ id: 1, dimmedAt: 1 }]);
    commit(board(card(1, 1)), [changed(1)]);

    await pass(490);
    expect(flights()).toHaveLength(0);
    expect(glows()).toHaveLength(1);
  });

  it("crosses at most six cards at once and only glows the rest", () => {
    const ids = [1, 2, 3, 4, 5, 6, 7];
    // Seven tiles 200 px apart: the screen is wide enough to show them all.
    vi.stubGlobal("innerWidth", 1600);
    onTestFinished(() => {
      vi.unstubAllGlobals();
    });
    show(board(...ids.map((id) => card(id, 0))), ids.map((id) => ({ id })));
    commit(board(...ids.map((id) => card(id, 1))), ids.map((id) => changed(id)));

    expect(flights()).toHaveLength(6);
    expect(glows()).toHaveLength(1);
  });

  it("reveals the landing tile before its pointer press handler runs", async () => {
    show(board(card(1, 0)));
    commit(board(card(1, 1)), [changed(1)]);

    const layer = flights()[0];
    expect(layer).toHaveAttribute("inert");
    expect(layer.style.pointerEvents).toBe("none");
    expect(tile()).toHaveAttribute("data-control-crossing");
    const pressed = vi.fn(() => tile().hasAttribute("data-control-crossing"));
    tile().addEventListener("pointerdown", pressed);
    fireEvent.pointerDown(tile().querySelector("img")!);
    expect(pressed).toHaveReturnedWith(false);
    expect(flights()).toHaveLength(0);
    await pass(16);
    expect(tile()).not.toHaveAttribute("data-control-still");
    const clicked = vi.fn();
    tile().addEventListener("click", clicked);
    tile().dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true }));
    expect(clicked).toHaveBeenCalledOnce();
  });

  function holdSeatCopy() {
    const cover = document.createElement("div");
    cover.dataset.seatHold = "";
    // Seat fitting keeps the veil on its picture but removes the live lookup.
    const copy = tile().cloneNode(true) as HTMLElement;
    copy.removeAttribute("data-permanent-card");
    cover.append(copy);
    tile().parentElement!.after(cover);
    return { copy, cover };
  }

  function FittedSeat({ children }: { children: ReactNode }) {
    const ref = useRef<HTMLDivElement>(null);
    useFitSeatZoom(ref, true, "1");
    // The card's mocked right edge is past its seat's, so the first fit leaves it zoomed.
    return (
      <div data-play-surface="1" title="box:0,0,250,650">
        <div ref={ref} title="box:0,0,250,650">
          <div data-battlefield-row="creatures" title="box:0,0,250,650">{children}</div>
        </div>
      </div>
    );
  }

  it.each(["the live tile", "a held seat copy"])("keeps the landing tile still after pressing %s during the glide", async (target) => {
    const onCopy = target === "a held seat copy";
    const withAttachment = (controller: PlayerId) => board(card(1, controller, { attachments: [2] }), card(2, 0));
    if (onCopy) {
      show(withAttachment(0), [{ id: 1, attached: 2 }], (tiles) => <FittedSeat>{tiles}</FittedSeat>);
      await pass(5000);
    } else {
      show(board(card(1, 0)));
    }
    commit(onCopy ? withAttachment(1) : board(card(1, 1)), [changed(1)]);
    const landing = tile();
    landing.style.transform = glide;
    let pressed = landing;
    if (onCopy) {
      tile(2).style.transform = glide;
      tile(2).dataset.tapAngle = "12";
      landing.parentElement!.setAttribute("data-expanded-groups", "1");
      // The flight is waiting for the landing tile's inline glide to finish when the trial starts.
      await pass(910);
      const copy = document.querySelector<HTMLElement>("[data-seat-hold] [data-board-surface]");
      expect(copy).toHaveAttribute("data-control-crossing");
      expect(copy).toHaveAttribute("data-control-still");
      expect(copy?.style.transform).toBe(glide);
      pressed = copy!;
      vi.spyOn(document, "elementFromPoint").mockReturnValue(landing.querySelector("img"));
    }

    fireEvent.pointerDown(pressed.querySelector("img")!);

    expect(flights()).toHaveLength(0);
    expect(pressed).not.toHaveAttribute("data-control-crossing");
    expect(pressed).toHaveAttribute("data-control-still");
    if (onCopy) {
      const attachment = pressed.querySelector<HTMLElement>("[data-board-surface]");
      expect(attachment).toHaveAttribute("data-control-still");
      expect(attachment).toHaveAttribute("data-tap-angle", "12");
      expect(attachment).not.toHaveAttribute("data-permanent-card");
      expect(attachment?.style.transform).toBe(glide);
    }
    expect(landing).not.toHaveAttribute("data-control-crossing");
    expect(landing).toHaveAttribute("data-control-still");
    await pass(100);
    expect(landing).toHaveAttribute("data-control-still");
    expect(glows()).toHaveLength(0);

    if (onCopy) tile(2).style.transform = "none";
    landing.style.transform = "none";
    await pass(16);
    expect(landing).not.toHaveAttribute("data-control-still");
  });

  it("unveils a card in a held seat when its flight ends", async () => {
    show(board(card(1, 0)), [{ id: 1, held: true }]);
    commit(board(card(1, 1)), [changed(1)]);
    const { cover, copy } = holdSeatCopy();

    await pass(100);
    expect(flights()).toHaveLength(1);
    expect(copy).toHaveAttribute("data-control-crossing");

    await pass(CROSS_MS);
    expect(flights()).toHaveLength(0);
    expect(cover).toBeInTheDocument();
    expect(copy).not.toHaveAttribute("data-control-crossing");
  });

  it("gives up waiting for the landing picture after 1.5 s and glows", async () => {
    show(board(card(1, 0)));
    // Subscribed after the layer: the old tile's picture is read while it is still there.
    const off = useGameStore.subscribe(() => {
      picturesLoaded = false;
      off();
    });
    commit(board(card(1, 1)), [changed(1)]);

    const limit = CROSS_MS + CROSS_PICTURE_WAIT_MS;
    await pass(limit - 30);
    expect(flights()).toHaveLength(1);
    expect(tile()).toHaveAttribute("data-control-crossing");

    await pass(60);
    expect(flights()).toHaveLength(0);
    expect(glows()).toHaveLength(1);
  });

  it("keeps the old picture until the tile on the new side has its own", async () => {
    show(board(card(1, 0)));
    // Subscribed after the layer: the old tile's picture is read while it is still there.
    const off = useGameStore.subscribe(() => {
      picturesLoaded = false;
      off();
    });
    commit(board(card(1, 1)), [changed(1)]);

    await pass(600);
    expect(flights()).toHaveLength(1);
    expect(tile()).toHaveAttribute("data-control-crossing");

    picturesLoaded = true;
    await pass(20);
    expect(flights()).toHaveLength(0);
    expect(tile()).not.toHaveAttribute("data-control-crossing");
  });

  it("shows a face-down card as its back and reads no name", () => {
    const hidden = { face_down: true, name: "Secret Name" };
    show(board(card(1, 0, hidden)));
    commit(board(card(1, 1, hidden)), [changed(1)]);

    expect(flights()).toHaveLength(1);
    expect(flights()[0].querySelector("img")!.getAttribute("src")).toBe("/back.png");
    expect(flights()[0].outerHTML).not.toContain("Secret Name");
  });

  const stops: Array<[string, () => void]> = [
    ["speed zero", () => usePreferencesStore.setState({ animationSpeedMultiplier: 0 })],
    ["reduced motion", () => {
      reducedMotion = true;
      for (const listener of [...motionListeners]) listener();
    }],
    ["a hidden tab", () => {
      Object.defineProperty(document, "visibilityState", { configurable: true, value: "hidden" });
      document.dispatchEvent(new Event("visibilitychange"));
    }],
    ["a takeback", () => useGameStore.setState({ rewindCount: useGameStore.getState().rewindCount + 1 })],
    ["a pending undo", () => useGameStore.setState({ pendingUndoId: 1 })],
    ["a new game", () => useGameStore.setState({
      gameSessionGeneration: useGameStore.getState().gameSessionGeneration + 1,
    })],
    ["the card leaving", () => useGameStore.setState({
      gameState: board(card(1, 1, { zone: "Graveyard" })), events: [],
    })],
  ];

  describe.each(stops)("on %s", (_name, stop) => {
    it.each([["in the air", 100], ["glowing", 600]])("ends at once while %s", async (_phase, at) => {
      show(board(card(1, 0)));
      commit(board(card(1, 1)), [changed(1)]);
      await pass(at);

      act(() => stop());

      expectAtRest();
    });

    it("releases a pressed tile even while the glide is still running", () => {
      show(board(card(1, 0)));
      commit(board(card(1, 1)), [changed(1)]);
      const landing = tile();
      landing.style.transform = glide;
      fireEvent.pointerDown(landing);

      act(() => stop());

      expect(landing).not.toHaveAttribute("data-control-still");
    });
  });

  it.each(["unmounting", "changing sides again"])("releases the pressed tile when %s", (ending) => {
    const view = show(board(card(1, 0)));
    commit(board(card(1, 1)), [changed(1)]);
    const landing = tile();
    landing.style.transform = glide;
    fireEvent.pointerDown(landing);

    if (ending === "unmounting") view.unmount();
    else commit(board(card(1, 2)), [changed(1, 1, 2)]);

    expect(landing).not.toHaveAttribute("data-control-still");
  });

  it("starts over when the card changes sides again", async () => {
    show(board(card(1, 0)));
    commit(board(card(1, 1)), [changed(1)]);
    await pass(100);
    commit(board(card(1, 2)), [changed(1, 1, 2)]);

    // From the second seat's row, not from where the first flight had got to.
    expect(flying()).toMatchObject({ x: 260, y: 345 });
    await pass(500);
    expect(glows()).toHaveLength(1);
    expect(glows()[0].style.boxShadow).toBe(shadowOf(2));
  });

  it.each<[string, () => void]>([
    ["reduced motion", () => { reducedMotion = true; }],
    ["speed zero", () => usePreferencesStore.setState({ animationSpeedMultiplier: 0 })],
  ])("neither moves nor glows under %s", (_name, set) => {
    set();
    show(board(card(1, 0)));
    commit(board(card(1, 1)), [changed(1)]);

    expectAtRest();
  });

  it("holds the update back for no beat of its own", () => {
    expect(normalizeEvents([changed(1)])).toEqual([]);
  });

  describe("stylesheet", () => {
    const css = readFileSync(resolve(process.cwd(), "src/index.css"), "utf8").replace(/\/\*[\s\S]*?\*\//g, "");

    it("keeps the still rules out of the seat-fit probe", () => {
      const rules = [...css.matchAll(/([^{}]+)\{([^{}]*)\}/g)].filter(([, selectors]) => selectors.includes("[data-control-still]"));
      const selectors = rules.flatMap(([, list]) => list.split(",").map((selector) => selector.trim()).filter(Boolean));
      expect(selectors.length).toBeGreaterThanOrEqual(8);
      for (const selector of selectors) expect(selector).toContain(":not([data-seat-fit-probe] *)");
    });

    it("hides a crossing tile with opacity alone, not visibility", () => {
      const rule = /\[data-control-crossing\]\s*\{([^}]*)\}/.exec(css);
      expect(rule?.[1]).toContain("opacity: 0");
      expect(rule?.[1]).not.toMatch(/visibility|pointer-events|display/);
    });
  });
});

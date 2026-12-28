import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { useCornerPressGuard } from "../useCornerPressGuard";

const act = vi.fn();
function Panel({ press, keys = false, confirmation = false }: { press: string; keys?: boolean; confirmation?: boolean }) {
  return (
    <div {...useCornerPressGuard()}>
      <button data-corner-slot="main" data-corner-press={press} {...(keys ? { "data-corner-guard-keys": "" } : {})} {...(confirmation ? { "data-corner-confirmation": "" } : {})} onClick={() => act(press)}><span data-corner-label="">{press}</span></button>
    </div>
  );
}
const label = () => screen.getByRole("button").firstElementChild as HTMLElement;
const down = () => fireEvent.pointerDown(label());
const click = (detail = 1) => fireEvent.click(label(), { detail });

/** The label's crossfade, as the motion hook runs it: an opacity animation at `progress`. jsdom has no animations. */
function fading(progress: number | null, keyframes: Keyframe[] = [{ opacity: 0 }, { opacity: 1 }]) {
  const animation = {
    playState: progress === null ? "finished" : "running",
    effect: { getComputedTiming: () => ({ progress }), getKeyframes: () => keyframes },
  } as unknown as Animation;
  Object.assign(label(), { getAnimations: () => [animation] });
}

describe("useCornerPressGuard", () => {
  beforeEach(() => act.mockClear());
  afterEach(() => cleanup());

  it("drops a click whose button changed action while the pointer was down", () => {
    const view = render(<Panel press="pass" />);
    down();
    view.rerender(<Panel press="endTurn" />);
    click();
    expect(act).not.toHaveBeenCalled();
    // The next whole press on the new button works.
    down();
    click();
    expect(act).toHaveBeenCalledExactlyOnceWith("endTurn");
  });

  it("drops a press made while the crossfade still hides the new words, and takes one made later in the movement", () => {
    const view = render(<Panel press="pass" />);
    view.rerender(<Panel press="endTurn" />);
    fading(0.49);
    down();
    click();
    expect(act).not.toHaveBeenCalled();
    fading(0.5);
    down();
    click();
    expect(act).toHaveBeenCalledExactlyOnceWith("endTurn");
  });

  it("takes a press at once when no crossfade runs: a new action on the first draw, after a resize, or with no animations", () => {
    const view = render(<Panel press="pass" />);
    view.rerender(<Panel press="endTurn" />);
    down();
    click();
    expect(act).toHaveBeenCalledExactlyOnceWith("endTurn");
    act.mockClear();
    // A finished fade, and a running movement that only slides the button, hide no words either.
    for (const scene of [() => fading(null), () => fading(0.1, [{ transform: "none" }, { transform: "scale(2)" }])]) {
      scene();
      down();
      click();
    }
    expect(act).toHaveBeenCalledTimes(2);
  });

  it("takes a press over a picture that is in the second half of its fade", () => {
    const { container } = render(<Panel press="endTurn" />);
    const layer = document.createElement("div");
    layer.className = "corner-action-fading";
    const picture = document.createElement("div");
    picture.style.opacity = "0.4";
    picture.getBoundingClientRect = () => ({ left: 0, top: 0, right: 100, bottom: 40 }) as DOMRect;
    let progress = 0.49;
    picture.getAnimations = () => [{ effect: { getComputedTiming: () => ({ progress }) } } as unknown as Animation];
    layer.append(picture);
    container.firstElementChild!.append(layer);
    down();
    click();
    expect(act).not.toHaveBeenCalled();
    progress = 0.5;
    down();
    click();
    expect(act).toHaveBeenCalledExactlyOnceWith("endTurn");
  });

  it("drops a press that lands on a picture of an old button still fading out, and takes one once it has gone", () => {
    const { container } = render(<Panel press="endTurn" />);
    const layer = document.createElement("div");
    layer.className = "corner-action-fading";
    const picture = document.createElement("div");
    layer.append(picture);
    container.firstElementChild!.append(layer);
    const box = (left: number, top: number): DOMRect => ({ left, top, right: left + 100, bottom: top + 40, width: 100, height: 40, x: left, y: top, toJSON: () => ({}) });
    picture.getBoundingClientRect = () => box(10, 10);
    const press = (x: number, y: number) => {
      fireEvent.pointerDown(label(), { clientX: x, clientY: y });
      click();
    };
    picture.style.opacity = "0.4";
    press(50, 30);
    expect(act).not.toHaveBeenCalled();
    // Beside the picture, or once its words have gone (opacity 0 from the half), the press acts.
    press(500, 30);
    picture.style.opacity = "0";
    press(50, 30);
    expect(act).toHaveBeenCalledTimes(2);
  });

  it("takes a press over the fading picture of the same button (only its look changed), and still drops one over another action's picture", () => {
    const { container } = render(<Panel press="endTurn" />);
    const layer = document.createElement("div");
    layer.className = "corner-action-fading";
    const picture = document.createElement("div");
    picture.dataset.cornerWas = "endTurn";
    picture.innerHTML = '<span data-corner-label="">endTurn</span>';
    picture.style.opacity = "0.4";
    picture.getBoundingClientRect = () => ({ left: 10, top: 10, right: 110, bottom: 50, width: 100, height: 40, x: 10, y: 10, toJSON: () => ({}) });
    layer.append(picture);
    container.firstElementChild!.append(layer);
    const press = () => {
      fireEvent.pointerDown(label(), { clientX: 50, clientY: 30 });
      click();
    };
    press();
    expect(act).toHaveBeenCalledExactlyOnceWith("endTurn");
    act.mockClear();
    // The same place, now showing a different action's picture: the press is dropped.
    picture.dataset.cornerWas = "payOffer";
    picture.innerHTML = '<span data-corner-label="">payOffer</span>';
    press();
    expect(act).not.toHaveBeenCalled();
  });

  it("drops the second click of a double click that landed on another action", () => {
    const view = render(<Panel press="endTurn" />);
    down();
    click(1);
    view.rerender(<Panel press="stopPassing" />);
    down();
    click(2);
    expect(act).toHaveBeenCalledExactlyOnceWith("endTurn");
  });

  it("drops every later click of a fast run on another action that is no confirmation", () => {
    const view = render(<Panel press="endTurn" />);
    down();
    click(1);
    view.rerender(<Panel press="stopPassing" />);
    for (const detail of [2, 3, 4]) {
      down();
      click(detail);
    }
    expect(act).toHaveBeenCalledExactlyOnceWith("endTurn");
  });

  it("keeps dropping a fast run after one of its clicks lands beside the buttons", () => {
    // A disabled corner button takes no pointer events, so a click on it lands on the panel.
    const view = render(<Panel press="endTurn" />);
    const panel = view.container.firstElementChild!;
    down();
    click(1);
    view.rerender(<Panel press="stopPassing" />);
    fireEvent.pointerDown(panel);
    fireEvent.click(panel, { detail: 2 });
    down();
    click(3);
    expect(act).toHaveBeenCalledExactlyOnceWith("endTurn");
  });

  it("spends one click of a fast run on a confirmation, and takes the next one only once its words show", () => {
    const view = render(<Panel press="attackNone" />);
    down();
    click(1);
    view.rerender(<Panel press="attackNoneConfirm" confirmation />);
    fading(0.1);
    for (const detail of [2, 3]) {
      down();
      click(detail);
    }
    expect(act).toHaveBeenCalledExactlyOnceWith("attackNone");
    fading(0.5);
    down();
    click(4);
    expect(act.mock.calls).toEqual([["attackNone"], ["attackNoneConfirm"]]);
  });

  it("does not carry the click spent on a confirmation over to the action that follows it", () => {
    const view = render(<Panel press="attackNone" />);
    down();
    click(1);
    view.rerender(<Panel press="attackNoneConfirm" confirmation />);
    down();
    click(2);
    view.rerender(<Panel press="pass" />);
    down();
    click(3);
    expect(act).toHaveBeenCalledExactlyOnceWith("attackNone");
  });

  it("does not count a click beside the buttons as the one spent on a confirmation", () => {
    const view = render(<Panel press="attackNone" />);
    const panel = view.container.firstElementChild!;
    down();
    click(1);
    view.rerender(<Panel press="attackNoneConfirm" confirmation />);
    fireEvent.pointerDown(panel);
    fireEvent.click(panel, { detail: 2 });
    down();
    click(3);
    expect(act).toHaveBeenCalledExactlyOnceWith("attackNone");
  });

  it("spends a click again each time the confirmation is armed anew within one fast run", () => {
    const view = render(<Panel press="attackNone" />);
    const press = (detail: number) => {
      down();
      click(detail);
    };
    press(1);
    view.rerender(<Panel press="attackNoneConfirm" confirmation />);
    press(2);
    // It timed out: the next click arms it again.
    view.rerender(<Panel press="attackNone" />);
    press(3);
    view.rerender(<Panel press="attackNoneConfirm" confirmation />);
    press(4);
    expect(act.mock.calls).toEqual([["attackNone"], ["attackNone"]]);
    press(5);
    expect(act).toHaveBeenLastCalledWith("attackNoneConfirm");
  });

  it("leaves keyboard clicks alone", () => {
    render(<Panel press="endTurn" />);
    fading(0.1);
    click(0);
    expect(act).toHaveBeenCalledExactlyOnceWith("endTurn");
  });

  it("drops keyboard clicks on an opted-in button while its words are hidden, and takes one after the half", () => {
    render(<Panel press="attackNone" keys />);
    fading(0.25);
    click(0);
    click(0);
    expect(act).not.toHaveBeenCalled();
    fading(0.5);
    click(0);
    expect(act).toHaveBeenCalledExactlyOnceWith("attackNone");
  });
});

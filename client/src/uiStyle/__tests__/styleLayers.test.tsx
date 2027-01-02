import { act, cleanup, fireEvent, render, screen, waitForElementToBeRemoved } from "@testing-library/react";
import { MemoryRouter, useNavigate } from "react-router";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { UiStylePicker } from "../../components/settings/UiStylePicker";
import { usePreferencesStore } from "../../stores/preferencesStore";
import ArcadeHomeMenu from "../ArcadeHomeMenu";
import { RouteTransition } from "../RouteTransition";
import { SelectFx } from "../SelectFx";
import type { ArcadeStyle } from "../uiStyle";

const STYLES: ArcadeStyle[] = ["versus", "empress", "dungeon", "crimson"];
const ENTRIES = [
  { key: "setup", title: "Play vs AI", description: "Solo match", to: "/setup", disabled: false },
  { key: "online", title: "Play Online", description: "Host or join", to: "/multiplayer", disabled: true },
  { key: "decks", title: "Decks", description: "Your lists", to: "/my-decks", disabled: false },
];

beforeEach(() => vi.useFakeTimers());
afterEach(() => {
  cleanup();
  vi.useRealTimers();
});

function Go({ to }: { to: string }) {
  const navigate = useNavigate();
  return <button onClick={() => void navigate(to)}>go {to}</button>;
}

describe("RouteTransition", () => {
  // Framer Motion never reports an exit as finished under a faked clock.
  it.each(STYLES)("covers a screen change in the %s style, then opens and removes itself", async (style) => {
    vi.useRealTimers();
    render(<MemoryRouter><RouteTransition style={style} /><Go to="/draft" /></MemoryRouter>);
    expect(screen.queryByTestId("route-transition")).toBeNull();
    fireEvent.click(screen.getByText("go /draft"));
    expect(screen.getByTestId("route-transition").textContent).toBe("Draft");
    await waitForElementToBeRemoved(() => screen.queryByTestId("route-transition"), { timeout: 5000 });
  });

  it("opens at the player's animation speed", async () => {
    vi.useRealTimers();
    const lasts = async (animationSpeedMultiplier: number) => {
      usePreferencesStore.setState({ animationSpeedMultiplier });
      render(<MemoryRouter><RouteTransition style="versus" /><Go to="/draft" /></MemoryRouter>);
      const start = performance.now();
      fireEvent.click(screen.getByText("go /draft"));
      await waitForElementToBeRemoved(() => screen.queryByTestId("route-transition"), { timeout: 5000 });
      cleanup();
      return performance.now() - start;
    };
    const quick = await lasts(0.4);
    const slow = await lasts(2);
    usePreferencesStore.setState({ animationSpeedMultiplier: 1 });
    // 0.7 s at normal speed.
    expect(slow).toBeGreaterThan(1200);
    expect(quick).toBeLessThan(slow / 2);
  });

  it("leaves a match to its own splash, and ignores a change of query alone", () => {
    render(<MemoryRouter initialEntries={["/draft"]}><RouteTransition style="versus" /><Go to="/game/1?mode=ai" /><Go to="/draft?tab=2" /></MemoryRouter>);
    fireEvent.click(screen.getByText("go /draft?tab=2"));
    expect(screen.queryByTestId("route-transition")).toBeNull();
    fireEvent.click(screen.getByText("go /game/1?mode=ai"));
    expect(screen.queryByTestId("route-transition")).toBeNull();
  });
});

describe("SelectFx", () => {
  it("bursts on a pressed control, not on bare ground or a disabled one", () => {
    const { container } = render(<><SelectFx /><button>on</button><button disabled>off</button><p>text</p></>);
    const bursts = () => container.querySelectorAll(".fx-select").length;
    fireEvent.pointerDown(screen.getByText("text"));
    fireEvent.pointerDown(screen.getByText("off"));
    expect(bursts()).toBe(0);
    fireEvent.pointerDown(screen.getByText("on"));
    expect(bursts()).toBe(1);
    act(() => { vi.advanceTimersByTime(500); });
    expect(bursts()).toBe(0);
  });
});

describe("ArcadeHomeMenu", () => {
  it.each(STYLES)("offers every destination in the %s style and moves with the arrow keys", (style) => {
    render(<MemoryRouter><ArcadeHomeMenu style={style} entries={ENTRIES} /></MemoryRouter>);
    for (const { title } of ENTRIES) expect(screen.getByRole("button", { name: title })).toBeTruthy();
    expect((screen.getByRole("button", { name: "Play Online" }) as HTMLButtonElement).disabled).toBe(true);
    fireEvent.focus(screen.getByRole("button", { name: "Decks" }));
    expect(screen.getByRole("heading", { name: "Decks" })).toBeTruthy();
    fireEvent.keyDown(screen.getByRole("button", { name: "Decks" }), { key: "ArrowDown" });
    expect(document.activeElement).toBe(screen.getByRole("button", { name: "Play vs AI" }));
    // Play Online is off, so the next stop is Decks.
    fireEvent.keyDown(screen.getByRole("button", { name: "Play vs AI" }), { key: "ArrowDown" });
    expect(document.activeElement).toBe(screen.getByRole("button", { name: "Decks" }));
  });
});

describe("the ring menu", () => {
  const places = () => screen.getAllByRole("listitem").map((item) => item.style.getPropertyValue("--rx"));
  const show = () => render(<MemoryRouter><ArcadeHomeMenu style="dungeon" entries={ENTRIES} /></MemoryRouter>);

  it("stays still under a pointer, so a press lands on what was pointed at", () => {
    show();
    const before = places();
    const decks = screen.getByRole("button", { name: "Decks" });
    decks.matches = () => false;
    fireEvent.pointerEnter(decks, { pointerType: "mouse" });
    fireEvent.focus(decks);
    expect(screen.getByRole("heading", { name: "Decks" })).toBeTruthy();
    expect(places()).toEqual(before);
  });

  it("turns to the item reached with the keyboard", () => {
    show();
    const before = places();
    const decks = screen.getByRole("button", { name: "Decks" });
    decks.matches = () => true;
    fireEvent.focus(decks);
    expect(places()).not.toEqual(before);
  });
});

describe("UiStylePicker", () => {
  it("offers the default first and reports a choice by click or arrow key", () => {
    const onChange = vi.fn();
    render(<UiStylePicker value="classic" onChange={onChange} />);
    const options = screen.getAllByRole("radio");
    expect(options).toHaveLength(5);
    expect(options[0].getAttribute("aria-checked")).toBe("true");
    fireEvent.click(options[2]);
    expect(onChange).toHaveBeenLastCalledWith("empress");
    fireEvent.keyDown(options[0], { key: "ArrowRight" });
    expect(onChange).toHaveBeenLastCalledWith("versus");
  });
});

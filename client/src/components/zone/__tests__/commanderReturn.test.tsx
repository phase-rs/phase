// @vitest-environment jsdom
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { act, cleanup, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameEvent, GameObject, Zone } from "../../../adapter/types.ts";
import { clearCardLandings } from "../../../animation/cardLanding.ts";
import { presentEffect } from "../../../animation/choreography/index.ts";
import { normalizeEvents } from "../../../animation/eventNormalizer.ts";
import { createCardVfxPresenter } from "../../../animation/presenters/cardVfx.ts";
import type { ClassicPresenter } from "../../../animation/presenters/types.ts";
import { cancelPresentationTails } from "../../../animation/presentationTail.ts";
import { useAnimationStore } from "../../../stores/animationStore.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { buildLegalActionsResult, gameStateFactory } from "../../../test/factories/gameStateFactory.ts";
import { setGameStoreForTest } from "../../../test/helpers/gameStoreHelpers.ts";
import { CommandDock } from "../CommandDock.tsx";

const images = vi.hoisted(() => ({ src: "/commander.png" as string | null, isLoading: false }));
vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardImage: () => images,
}));
vi.mock("../../../hooks/useEngineCardData.ts", () => ({
  useLocalizedCardName: (name: string) => name,
}));

const COMMANDER = gameObjectFactory.commander().planeswalker().named("First Commander")
  .params({ commander_tax: 2, incarnation: 2 });
const PARTNER = gameObjectFactory.commander().named("Second Commander").params({ incarnation: 2 });
const state = gameStateFactory.withPlayers(0, 1).commander().priority(0);

function stage(...moves: [GameObject, Zone][]) {
  const home = moves.map(([card]) => card);
  const before = moves.map(([card, zone]) => zone === "Command" ? card : { ...card, zone, incarnation: 1 });
  const pre = state.withObjects(...before).build({ command_zone: before.filter(c => c.zone === "Command").map(c => c.id) });
  const post = state.withObjects(...home).build({ command_zone: home.map(({ id }) => id) });
  const events: GameEvent[] = moves.filter(([, from]) => from !== "Command").map(([{ id, owner }, from]) => ({
    type: "ZoneChanged",
    data: { object_id: id, from, to: "Command", record: { owner } },
  }));
  setGameStoreForTest({ gameState: pre, lastCommittedSeq: 0, presentedEvents: null });
  const dock = () => <div data-testid="dock-port"><CommandDock playerId={0} isMirrored={false} /></div>;
  const { rerender } = render(dock());
  return (reduceMotion = false) => {
    act(() => {
      useAnimationStore.getState().setAnimationNewState(post);
      const { animationSpeedMultiplier: pace, vfxQuality } = usePreferencesStore.getState();
      for (const step of normalizeEvents(events, { preEventState: pre, postEventState: post })) {
        const context = {
          stepEffects: step.effects, owningStepMs: step.duration * pace, snapshotSeq: 1, pace, vfxQuality, reduceMotion,
          classic: {} as ClassicPresenter, cardVfx: createCardVfxPresenter(() => null),
        };
        for (const effect of step.effects) presentEffect(effect, context);
      }
      useGameStore.getState().commitEngineSnapshot({ state: post, seq: 1, legalResult: buildLegalActionsResult() }, {
        presentedEvents: events,
      });
    });
    return () => rerender(dock());
  };
}

function art(name: string): HTMLElement {
  return screen.getByRole("img", { name }).closest<HTMLElement>("[data-commander-return-art]")!;
}

function supplyImage(name: string, decode: () => Promise<void> = async () => {}) {
  Object.defineProperties(screen.getByRole("img", { name }), {
    complete: { value: true }, naturalWidth: { value: 488 }, decode: { value: decode },
  });
}

function delayImage(name: string) {
  let resolveLate!: () => void;
  const late = new Promise<void>((resolve) => { resolveLate = resolve; });
  supplyImage(name, () => late);
  return resolveLate;
}

async function advance(ms: number) {
  await act(async () => vi.advanceTimersByTimeAsync(ms));
}

// The DOM doesn't paint pseudo-elements. Match the line's rule against the actual tile.
const style = document.createElement("style");
style.textContent = readFileSync(join(__dirname, "../commanderReturn.css"), "utf8");

function lineRule(picture: HTMLElement) {
  return Array.from(style.sheet!.cssRules).find((rule): rule is CSSStyleRule =>
    rule instanceof CSSStyleRule && rule.selectorText.endsWith("::after")
    && rule.style.animation.includes("commander-return-line")
    && picture.parentElement!.matches(rule.selectorText.slice(0, -"::after".length)));
}

function hasLine(picture: HTMLElement) {
  return lineRule(picture) !== undefined;
}

const originalAnimation = useAnimationStore.getState();
const originalPrefs = usePreferencesStore.getState();
const originalGame = useGameStore.getState();
beforeEach(() => {
  document.head.append(style);
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "requestAnimationFrame", "cancelAnimationFrame", "performance"] });
  vi.spyOn(document, "hidden", "get").mockReturnValue(false);
  vi.stubGlobal("matchMedia", (query: string) => ({
    media: query, matches: false, addEventListener() {}, removeEventListener() {},
    addListener() {}, removeListener() {},
  }));
  vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockReturnValue(new DOMRect(10, 10, 80, 112));
  usePreferencesStore.setState({ animationSpeedMultiplier: 1, vfxQuality: "full", commandZoneDisplay: "inline" });
  images.src = "/commander.png";
  images.isLoading = false;
});

afterEach(() => {
  cleanup();
  clearCardLandings();
  cancelPresentationTails();
  style.remove();
  usePreferencesStore.setState(originalPrefs);
  useGameStore.setState(originalGame);
  useAnimationStore.setState(originalAnimation);
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

describe("a commander returning to its tile", () => {
  it.each(["Battlefield", "Graveyard", "Exile", "Hand", "Library"] as const)(
    "runs the blue line on the committed tile from %s and restores its normal dim look",
    async (from) => {
      const commander = COMMANDER.build();
      const commit = stage([commander, from]);
      expect(screen.queryByRole("button")).not.toBeInTheDocument();
      commit();
      const card = screen.getByRole("button", { name: /First Commander/ });
      const picture = art(commander.name);
      const tax = screen.getByText("Tax: +2");
      expect(card).toContainElement(picture);
      expect(picture).not.toBeVisible();
      expect(hasLine(picture)).toBe(false);
      expect(card).toBeVisible();
      expect(tax).toBeVisible();
      expect(picture.nextElementSibling).toBeVisible();
      supplyImage(commander.name);
      await advance(40);
      expect(picture).toBeVisible();
      expect(getComputedStyle(picture).animation).toContain("commander-return-wipe");
      expect(hasLine(picture)).toBe(true);
      expect(tax).toHaveAttribute("data-commander-return-glow", "pop");
      await advance(400);
      expect(art(commander.name)).toBe(picture);
      expect(picture).toBeVisible();
      expect(hasLine(picture)).toBe(false);
      expect(getComputedStyle(picture).animation).not.toContain("commander-return-wipe");
      expect(picture.nextElementSibling).toHaveClass("bg-gray-900/50");
      expect(tax).not.toHaveAttribute("data-commander-return-glow");
    },
  );

  it.each([1, 0.5])("scales the wipe, line, glow and pop together at speed %s", async (speed) => {
    usePreferencesStore.setState({ animationSpeedMultiplier: speed });
    const commander = COMMANDER.build();
    stage([commander, "Graveyard"])();
    const picture = art(commander.name);
    const tax = screen.getByText("Tax: +2");
    supplyImage(commander.name);
    await advance(32); // decode on the first frame, start on the second
    const duration = 350 * speed;
    // jsdom doesn't inherit custom properties or apply media rules. Check the
    // common ancestor and the matching CSSOM rules, including the pseudo-element.
    const tile = picture.parentElement!.closest<HTMLElement>('[style*="--commander-return-duration"]')!;
    expect(tile).toContainElement(tax);
    expect(tile.style.getPropertyValue("--commander-return-duration")).toBe(`${duration}ms`);
    const time = "var(--commander-return-duration)";
    expect(getComputedStyle(picture).animation).toContain(`commander-return-wipe ${time}`);
    expect(lineRule(picture)?.style.animation).toContain(`commander-return-line ${time}`);
    expect(getComputedStyle(tax).animation).toContain(`commander-return-glow ${time}`);
    const media = Array.from(style.sheet!.cssRules).find(rule => rule.type === CSSRule.MEDIA_RULE) as CSSMediaRule;
    const pop = Array.from(media.cssRules).find((rule): rule is CSSStyleRule =>
      rule instanceof CSSStyleRule && tax.matches(rule.selectorText));
    expect(pop?.style.animation).toContain(`commander-return-glow ${time}`);
    expect(pop?.style.animation).toContain(`commander-return-pop calc(${time} * 0.14)`);
    await advance(duration + 29);
    expect(hasLine(picture)).toBe(true);
    expect(tax).toHaveAttribute("data-commander-return-glow", "pop");
    await advance(1);
    expect(hasLine(picture)).toBe(false);
    expect(tax).not.toHaveAttribute("data-commander-return-glow");
    expect(tile.style.getPropertyValue("--commander-return-duration")).toBe("");
  });

  it("starts both partners' blue wipes together, after both images decode", async () => {
    const first = COMMANDER.build();
    const second = PARTNER.build();
    const commit = stage([first, "Graveyard"], [second, "Exile"]);
    commit();
    supplyImage(first.name);
    const resolveLate = delayImage(second.name);
    await advance(496);
    for (const { name } of [first, second]) expect(art(name)).not.toBeVisible();
    resolveLate();
    await advance(15);
    for (const { name } of [first, second]) expect(hasLine(art(name))).toBe(false);
    await advance(1);
    for (const { name } of [first, second]) expect(hasLine(art(name))).toBe(true);
    expect(screen.getByRole("button", { name: /Second Commander/ })).toHaveAttribute("data-commander-return-glow", "pop");
  });

  it.each(["reduced motion", "context.reduceMotion", "minimal effects"] as const)("lights only the tax for %s", async (mode) => {
    if (mode === "reduced motion") {
      vi.stubGlobal("matchMedia", (query: string) => ({
        media: query, matches: query === "(prefers-reduced-motion: reduce)",
        addEventListener() {}, removeEventListener() {}, addListener() {}, removeListener() {},
      }));
    } else if (mode === "minimal effects") usePreferencesStore.setState({ vfxQuality: "minimal" });
    const commander = COMMANDER.build();
    stage([commander, "Hand"])(mode === "context.reduceMotion");
    const picture = art(commander.name);
    const tax = screen.getByText("Tax: +2");
    expect(picture).not.toHaveAttribute("data-commander-phase");
    expect(picture).toBeVisible();
    expect(tax).toHaveAttribute("data-commander-return-glow", "still");
    expect(screen.getByRole("button")).not.toHaveAttribute("data-commander-return-glow");
    supplyImage(commander.name);
    await advance(40);
    expect(hasLine(picture)).toBe(false);
    expect(tax).toHaveAttribute("data-commander-return-glow", "still");
    await advance(400);
    expect(tax).not.toHaveAttribute("data-commander-return-glow");
  });

  it("shows the picture at one second and never starts a late line", async () => {
    usePreferencesStore.setState({ animationSpeedMultiplier: 0.5 });
    const commander = COMMANDER.build();
    stage([commander, "Graveyard"])();
    const picture = art(commander.name);
    const tax = screen.getByText("Tax: +2");
    const resolveLate = delayImage(commander.name);
    await advance(999);
    expect(picture).not.toBeVisible();
    expect(tax).toBeVisible();
    expect(tax).not.toHaveAttribute("data-commander-return-glow");
    await advance(1);
    expect(picture).not.toHaveAttribute("data-commander-phase");
    expect(picture).toBeVisible();
    expect(tax).toHaveAttribute("data-commander-return-glow", "still");
    resolveLate();
    await advance(40);
    expect(hasLine(picture)).toBe(false);
    expect(picture).toBeVisible();
    expect(tax).toHaveAttribute("data-commander-return-glow", "still");
    await advance(350);
    expect(tax).not.toHaveAttribute("data-commander-return-glow");
  });

  it.each([800, 1_001])("keeps the skeleton visible and shares the decode deadline with a %i ms lookup", async (ms) => {
    images.isLoading = true;
    images.src = null;
    const commander = COMMANDER.build();
    const refresh = stage([commander, "Library"])();
    const picture = screen.getByRole("button").querySelector<HTMLElement>("[data-commander-return-art]")!;
    await advance(ms);
    expect(picture.firstElementChild).toBeVisible();
    expect(picture.dataset.commanderPhase).toBe(ms < 1_000 ? "waiting" : undefined);

    images.isLoading = false;
    images.src = "/commander.png";
    refresh();
    supplyImage(commander.name);
    await advance(40);
    expect(art(commander.name)).toBeVisible();
    expect(hasLine(picture)).toBe(ms < 1_000);
  });

  it("shows the name immediately and lights only the tax without a picture", async () => {
    images.src = null;
    const commander = COMMANDER.build();
    stage([commander, "Library"])();
    // jsdom's nwsapi expands :has(img) using the first class as an unescaped
    // selector. Give it a simple prefix without removing the fallback's text-[9px].
    const fallback = screen.getByTestId("card-art-fallback");
    const label = fallback.querySelector<HTMLElement>('[role="img"]')!;
    label.className = `fallback-name ${label.className}`;
    const picture = art(commander.name);
    expect(fallback).toBeVisible();
    expect(picture).toHaveTextContent(commander.name);
    expect(picture).not.toHaveAttribute("data-commander-phase");
    expect(screen.getByText("Tax: +2")).toHaveAttribute("data-commander-return-glow", "still");
    await advance(40);
    expect(hasLine(picture)).toBe(false);
  });

  it("runs the line on the returning commander's closed compact thumbnail", async () => {
    usePreferencesStore.setState({ commandZoneDisplay: "compact" });
    const commander = COMMANDER.build();
    stage([commander, "Graveyard"])();
    expect(screen.getByRole("button")).toHaveAttribute("aria-expanded", "false");
    supplyImage(commander.name);
    await advance(40);
    expect(hasLine(art(commander.name))).toBe(true);
  });

  it("keeps the closed thumbnail still when only its hidden partner returns", async () => {
    usePreferencesStore.setState({ commandZoneDisplay: "compact" });
    const first = COMMANDER.build();
    const commit = stage([first, "Command"], [PARTNER.build(), "Exile"]);
    const picture = art(first.name);
    supplyImage(first.name);
    commit();
    expect(screen.getByRole("button")).toHaveAttribute("aria-expanded", "false");
    expect(screen.getByText("×2")).toBeVisible();
    expect(picture).toBeVisible();
    expect(picture).not.toHaveAttribute("data-commander-phase");
    await advance(40);
    expect(art(first.name)).toBe(picture);
    expect(hasLine(picture)).toBe(false);
    expect(document.querySelector("[data-commander-return-glow]")).toBeNull();
  });

  it("does not flash the closed compact thumbnail in tax-only mode", () => {
    usePreferencesStore.setState({ commandZoneDisplay: "compact", vfxQuality: "minimal" });
    const commander = COMMANDER.build();
    stage([commander, "Hand"])();
    expect(screen.getByRole("button")).toHaveAttribute("aria-expanded", "false");
    expect(art(commander.name)).toBeVisible();
    expect(document.querySelector("[data-commander-return-glow]")).toBeNull();
  });

  it("skips a tile scrolled fully above the dock's visible band", async () => {
    const commander = COMMANDER.build();
    const commit = stage([commander, "Exile"]);
    const port = screen.getByTestId("dock-port");
    port.style.overflowY = "auto";
    port.getBoundingClientRect = () => new DOMRect(10, 122, 80, 112);
    commit();
    const picture = art(commander.name);
    expect(picture).toBeVisible();
    supplyImage(commander.name);
    await advance(40);
    expect(hasLine(picture)).toBe(false);
    expect(document.querySelector("[data-commander-return-glow]")).toBeNull();
  });

  it.each(["instant", "hidden tab", "stack"] as const)("leaves the tile untouched: %s", async (mode) => {
    // Prove the same tile normally gets both cues before checking the exclusion.
    const commander = COMMANDER.build();
    stage([commander, "Hand"])();
    supplyImage(commander.name);
    await advance(40);
    expect(hasLine(art(commander.name))).toBe(true);
    expect(screen.getByText("Tax: +2")).toHaveAttribute("data-commander-return-glow", "pop");
    await advance(400);
    cleanup();

    if (mode === "instant") usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
    if (mode === "hidden tab") vi.spyOn(document, "hidden", "get").mockReturnValue(true);
    stage([commander, mode === "stack" ? "Stack" : "Hand"])();
    const picture = art(commander.name);
    expect(picture).toBeVisible();
    expect(document.querySelector("[data-commander-return-glow]")).toBeNull();
    supplyImage(commander.name);
    await advance(40);
    expect(picture).not.toHaveAttribute("data-commander-phase");
    expect(document.querySelector("[data-commander-return-glow]")).toBeNull();
  });
});

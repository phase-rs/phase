import { act, cleanup, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameEvent, GameObject, Zone } from "../../../adapter/types.ts";
import { clearCardLandings } from "../../../animation/cardLanding.ts";
import { rememberCommanderReturn } from "../../../animation/commanderReturn.ts";
import { cancelPresentationTails } from "../../../animation/presentationTail.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { buildLegalActionsResult, gameStateFactory } from "../../../test/factories/gameStateFactory.ts";
import { setGameStoreForTest } from "../../../test/helpers/gameStoreHelpers.ts";
import { CommanderCardZone } from "../CommanderCardZone.tsx";

const images = vi.hoisted(() => ({ src: "/commander.png" as string | null }));
vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardImage: () => ({ src: images.src, isLoading: false }),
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
  const away = moves.map(([card, zone]) => ({ ...card, zone, incarnation: 1 }));
  const post = state.withObjects(...home).build({ command_zone: home.map(({ id }) => id) });
  const events: GameEvent[] = moves.map(([{ id }, from]) => ({
    type: "ZoneChanged",
    data: { object_id: id, from, to: "Command", record: { entered_incarnation: 2 } },
  }));
  setGameStoreForTest({ gameState: state.withObjects(...away).build(), lastCommittedSeq: 0, presentedEvents: null });
  render(<CommanderCardZone playerId={0} />);
  for (const event of events) rememberCommanderReturn(event, post, 1, false);
  return () => act(() => {
    useGameStore.getState().commitEngineSnapshot({ state: post, seq: 1, legalResult: buildLegalActionsResult() }, {
      presentedEvents: events,
    });
  });
}

function art(name: string): HTMLElement {
  return screen.getByRole("img", { name }).closest<HTMLElement>("[data-commander-return-art]")!;
}

function supplyImage(name: string, decode: () => Promise<void> = async () => {}) {
  Object.defineProperties(screen.getByRole("img", { name }), {
    complete: { value: true }, naturalWidth: { value: 488 }, decode: { value: decode },
  });
}

async function advance(ms: number) {
  await act(async () => vi.advanceTimersByTimeAsync(ms));
}

const originalPrefs = usePreferencesStore.getState();
const originalGame = useGameStore.getState();
beforeEach(() => {
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "requestAnimationFrame", "cancelAnimationFrame", "performance"] });
  vi.spyOn(document, "hidden", "get").mockReturnValue(false);
  vi.stubGlobal("matchMedia", (query: string) => ({
    media: query, matches: false, addEventListener() {}, removeEventListener() {},
    addListener() {}, removeListener() {},
  }));
  usePreferencesStore.setState({ animationSpeedMultiplier: 1, vfxQuality: "full" });
  images.src = "/commander.png";
});

afterEach(() => {
  cleanup();
  clearCardLandings();
  cancelPresentationTails();
  delete document.documentElement.dataset.commanderPhase;
  usePreferencesStore.setState(originalPrefs);
  useGameStore.setState(originalGame);
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

describe("a commander returning to its tile", () => {
  it.each(["Battlefield", "Graveyard", "Exile", "Hand", "Library"] as const)(
    "starts on the committed tile from %s and leaves its normal dim look",
    async (from) => {
      const commander = COMMANDER.build();
      const commit = stage([commander, from]);
      expect(screen.queryByRole("button")).not.toBeInTheDocument();
      commit();
      const card = screen.getByRole("button", { name: /First Commander/ });
      const picture = art(commander.name);
      const tax = screen.getByText("Tax: +2");
      expect(card).toContainElement(picture);
      expect(picture).toHaveAttribute("data-commander-phase", "waiting");
      expect(picture.nextElementSibling).toHaveClass("bg-gray-900/50");
      supplyImage(commander.name);
      await advance(40);
      expect(picture).toHaveAttribute("data-commander-phase", "fade");
      expect(tax).toHaveAttribute("data-commander-return-glow", "pop");
      await advance(400);
      expect(art(commander.name)).toBe(picture);
      expect(picture).not.toHaveAttribute("data-commander-phase");
      expect(picture.nextElementSibling).toHaveClass("bg-gray-900/50");
      expect(tax).not.toHaveAttribute("data-commander-return-glow");
    },
  );

  it("starts both partners' blue wipes together, after both images decode", async () => {
    document.documentElement.dataset.commanderPhase = "line";
    const first = COMMANDER.build();
    const second = PARTNER.build();
    const commit = stage([first, "Graveyard"], [second, "Exile"]);
    commit();
    let resolveLate!: () => void;
    const late = new Promise<void>((resolve) => { resolveLate = resolve; });
    supplyImage(first.name);
    supplyImage(second.name, () => late);
    await advance(500);
    expect(art(first.name)).toHaveAttribute("data-commander-phase", "waiting");
    expect(art(second.name)).toHaveAttribute("data-commander-phase", "waiting");
    resolveLate();
    await advance(40);
    for (const { name } of [first, second]) expect(art(name)).toHaveAttribute("data-commander-phase", "line");
    expect(screen.getByRole("button", { name: /Second Commander/ })).toHaveAttribute("data-commander-return-glow", "pop");
  });

  it.each(["reduced motion", "minimal effects", "instant"] as const)("respects %s", async (mode) => {
    if (mode === "reduced motion") {
      vi.stubGlobal("matchMedia", (query: string) => ({
        media: query, matches: query === "(prefers-reduced-motion: reduce)",
        addEventListener() {}, removeEventListener() {}, addListener() {}, removeListener() {},
      }));
    } else if (mode === "minimal effects") usePreferencesStore.setState({ vfxQuality: "minimal" });
    else usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
    const commander = COMMANDER.build();
    stage([commander, "Hand"])();
    const picture = art(commander.name);
    const tax = screen.getByText("Tax: +2");
    expect(picture).not.toHaveAttribute("data-commander-phase");
    if (mode === "instant") expect(tax).not.toHaveAttribute("data-commander-return-glow");
    else expect(tax).toHaveAttribute("data-commander-return-glow", "still");
    await advance(400);
    expect(tax).not.toHaveAttribute("data-commander-return-glow");
  });

  it("reveals the tile at the deadline without phasing in a late picture", async () => {
    const commander = COMMANDER.build();
    stage([commander, "Graveyard"])();
    const picture = art(commander.name);
    const tax = screen.getByText("Tax: +2");
    await advance(999);
    expect(picture).toHaveAttribute("data-commander-phase", "waiting");
    expect(tax).toBeVisible();
    expect(tax).not.toHaveAttribute("data-commander-return-glow");
    await advance(1);
    expect(picture).not.toHaveAttribute("data-commander-phase");
    expect(picture).toBeVisible();
    expect(tax).toHaveAttribute("data-commander-return-glow", "still");
    supplyImage(commander.name);
    await advance(40);
    expect(picture).not.toHaveAttribute("data-commander-phase");
    expect(picture).toBeVisible();
    expect(tax).toHaveAttribute("data-commander-return-glow", "still");
  });

  it("gives a missing picture back to main's plain fallback at the deadline", async () => {
    images.src = null;
    const commander = COMMANDER.build();
    stage([commander, "Library"])();
    const picture = art(commander.name);
    expect(picture).toHaveAttribute("data-commander-phase", "waiting");
    await advance(1_000);
    expect(picture).not.toHaveAttribute("data-commander-phase");
    expect(screen.getByTestId("card-art-fallback")).toHaveTextContent(commander.name);
  });

  it("does not claim a return from the stack", async () => {
    const commander = COMMANDER.build();
    stage([commander, "Stack"])();
    supplyImage(commander.name);
    await advance(40);
    expect(art(commander.name)).not.toHaveAttribute("data-commander-phase");
    expect(screen.getByText("Tax: +2")).not.toHaveAttribute("data-commander-return-glow");
  });
});

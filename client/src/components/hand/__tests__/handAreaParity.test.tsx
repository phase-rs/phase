import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { CompanionInfo, GameAction, GameObject, GameState, Player } from "../../../adapter/types.ts";
import { UNPLAYABLE_ROSE_EDGE } from "../../../animation/unplayableCard.ts";
import { dispatchAction } from "../../../game/dispatch.ts";
import type { HandAreaSection } from "../../../hooks/useHandArea.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import { gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { gameStateFactory, playerFactory } from "../../../test/factories/gameStateFactory.ts";
import { setGameStoreForTest } from "../../../test/helpers/gameStoreHelpers.ts";
import { ZONE_THEME } from "../../../viewmodel/zoneAffordance.ts";
import { HandBadge } from "../HandBadge.tsx";
import { MobileHandDrawer } from "../MobileHandDrawer.tsx";
import { PlayerHand } from "../PlayerHand.tsx";

vi.mock("../../../game/dispatch.ts", () => ({
  dispatchAction: vi.fn(async () => undefined),
  dispatchActionWithOutcome: vi.fn(async () => ({ status: "applied" })),
}));
vi.mock("../../../hooks/useCardImage.ts", () => ({ useCardImage: () => ({ src: null }) }));

const cast = (id: number): GameAction => ({ type: "CastSpell", data: { object_id: id, card_id: id, targets: [] } });
const playLand = (id: number): GameAction => ({ type: "PlayLand", data: { object_id: id, card_id: id } });

const bears = gameObjectFactory.creature().withId(11).params({ card_id: 11 }).named("Grizzly Bears").inHand().build();
const island = gameObjectFactory.land().withId(12).params({ card_id: 12 }).named("Island").inHand().build();
// "You may cast this card from exile."
const griffin = gameObjectFactory.creature(3, 3).withId(401).params({ card_id: 401 }).named("Misthollow Griffin").inExile().build();
// "Flashback {2}{U}"
const thinkTwice = gameObjectFactory.instant().withId(402).params({ card_id: 402 }).named("Think Twice").inGraveyard().build();
const lurrus: CompanionInfo = { card: { card: { name: "Lurrus of the Dream-Den" }, count: 1 }, used: false };

interface Source {
  /** The cards both surfaces show for it: object ids, or "companion". */
  shown: string[];
  objects?: GameObject[];
  player?: Partial<Player>;
  state?: Partial<GameState>;
  actions: GameAction[];
}

const SOURCES: Record<HandAreaSection, Source> = {
  exile: { shown: ["401"], objects: [griffin], state: { exile: [401] }, actions: [cast(401)] },
  hand: { shown: ["11", "12"], objects: [bears, island], player: { hand: [11, 12] }, actions: [cast(11), playLand(12)] },
  graveyard: { shown: ["402"], objects: [thinkTwice], player: { graveyard: [402] }, actions: [cast(402)] },
  companion: { shown: ["companion"], player: { companion: lurrus }, actions: [{ type: "CompanionToHand" }] },
};
const SECTIONS = Object.keys(SOURCES) as HandAreaSection[];

// Castable from places the hand area does not show.
const libraryTop = gameObjectFactory.land().withId(501).params({ card_id: 501 }).named("Island").inLibrary().build();
const commander = gameObjectFactory.creature().commander().withId(502).params({ card_id: 502 })
  .named("Isamaru, Hound of Konda").inCommandZone().build();

function seed(sections: HandAreaSection[], { player, discarding = false, withoutAction }: {
  player?: Partial<Player>;
  discarding?: boolean;
  withoutAction?: GameAction["type"];
} = {}) {
  const sources = sections.map((section) => SOURCES[section]);
  const legalActions = [...sources.flatMap((source) => source.actions), playLand(501), cast(502)]
    .filter((action) => action.type !== withoutAction);
  const factory = gameStateFactory
    .withPlayers(playerFactory.withId(0).withLibrary(501).build(Object.assign({}, ...sources.map((source) => source.player), player)), 1)
    .withObjects(...sources.flatMap((source) => source.objects ?? []), libraryTop, commander);
  setGameStoreForTest({
    gameState: (discarding ? factory.discardToHandSize({ cards: [11] }) : factory.priority())
      .build(Object.assign({}, ...sources.map((source) => source.state))),
    gameMode: "local",
    pendingUndoId: null,
    spellCosts: {},
    legalActions,
    legalActionsByObject: Object.fromEntries(legalActions.flatMap((action) =>
      "data" in action && "object_id" in action.data ? [[action.data.object_id, [action]]] : [])),
  });
}

const openDrawer = () => {
  useUiStore.getState().setMobileHandOpen(true);
  render(<MobileHandDrawer />);
};
const drawerOpen = () => useUiStore.getState().mobileHandOpen;
const drawerButton = (id: number) => screen.getByRole("dialog").querySelector<HTMLElement>(`[data-drawer-card="${id}"]`)!;

/** What each surface shows, sorted. */
function shownCards() {
  render(<PlayerHand />);
  openDrawer();
  const fan = Array.from(
    document.querySelectorAll<HTMLElement>("[data-hand-card], [data-zone-fan-card], [data-companion-fan-card]"),
    (card) => card.dataset.objectId ?? "companion",
  );
  const drawer = Array.from(
    screen.getByRole("dialog").querySelectorAll<HTMLElement>("[data-drawer-slot], [data-drawer-wing]"),
    (slot) => slot.querySelector<HTMLElement>("[data-object-id]")?.dataset.objectId ?? slot.dataset.drawerWing,
  );
  return { fan: fan.sort(), drawer: drawer.sort() };
}

beforeEach(() => {
  vi.clearAllMocks();
  useUiStore.setState(useUiStore.getInitialState());
  usePreferencesStore.setState({ handSort: "none" });
});

afterEach(() => {
  cleanup();
  usePreferencesStore.setState(usePreferencesStore.getInitialState());
});

describe("the hand area and the full-hand drawer", () => {
  it("show the same cards", () => {
    seed(SECTIONS);
    const expected = SECTIONS.flatMap((section) => SOURCES[section].shown).sort();
    expect(shownCards()).toEqual({ fan: expected, drawer: expected });
  });

  it.each(SECTIONS)("both show the %s cards on their own", (section) => {
    seed([section]);
    const expected = [...SOURCES[section].shown].sort();
    expect(shownCards()).toEqual({ fan: expected, drawer: expected });
  });

  it("leave out a companion that was already put into the hand", () => {
    seed(SECTIONS, { player: { companion: { ...lurrus, used: true } } });
    const expected = ["11", "12", "401", "402"];
    expect(shownCards()).toEqual({ fan: expected, drawer: expected });
  });
});

describe("the full-hand drawer", () => {
  it.each([
    { zone: "exile", id: 401 },
    { zone: "graveyard", id: 402 },
  ] as const)("marks a castable $zone card with its zone and casts it", ({ zone, id }) => {
    seed(SECTIONS);
    openDrawer();
    const { ring, cardBorder, overlayCard } = ZONE_THEME[zone];
    const card = drawerButton(id);
    expect(card).toHaveClass(ring);
    expect(card).not.toHaveClass("ring-cyan-400");
    expect(card.querySelector(`[class*="${cardBorder}"]`)).toHaveClass(overlayCard);
    expect(drawerButton(11)).not.toHaveClass(ring);

    fireEvent.click(card);
    expect(dispatchAction).toHaveBeenCalledExactlyOnceWith(cast(id));
    expect(drawerOpen()).toBe(false);
  });

  it("puts the companion into the hand", () => {
    seed(SECTIONS);
    openDrawer();
    fireEvent.click(screen.getByRole("button", { name: "Pay {3}: Put Lurrus of the Dream-Den into your hand" }));
    expect(dispatchAction).toHaveBeenCalledExactlyOnceWith({ type: "CompanionToHand" });
    expect(drawerOpen()).toBe(false);
  });

  it("refuses the companion while the engine does not offer it", () => {
    seed(SECTIONS, { withoutAction: "CompanionToHand" });
    openDrawer();
    const companion = screen.getByRole("button", { name: "Companion: Lurrus of the Dream-Den" });
    expect(companion).not.toHaveClass(ZONE_THEME.companion.ring);
    fireEvent.click(companion);
    expect(companion).toHaveClass(UNPLAYABLE_ROSE_EDGE);
    expect(dispatchAction).not.toHaveBeenCalled();
    expect(drawerOpen()).toBe(true);
  });

  it("opens from the badge when the companion is all there is", () => {
    seed(["companion"]);
    render(<HandBadge />);
    const badge = screen.queryByRole("button");
    expect(badge?.textContent).toBe("Hand 0+1");
    fireEvent.click(badge!);
    expect(drawerOpen()).toBe(true);
  });

  it("counts and reorders the hand cards alone", () => {
    seed(SECTIONS);
    openDrawer();
    expect(screen.getByText(/^Hand \(2\)/)).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Move Grizzly Bears later" }));
    expect(dispatchAction).toHaveBeenCalledExactlyOnceWith({ type: "ReorderHand", data: { order: [12, 11] } }, 0);
  });

  it("casts nothing from the graveyard during a discard", () => {
    seed(SECTIONS, { discarding: true });
    openDrawer();
    const card = drawerButton(402);
    fireEvent.click(card);
    expect(dispatchAction).not.toHaveBeenCalled();
    expect(drawerOpen()).toBe(true);
    // Both are shadows: the zone ring would paint over the refusal edge.
    expect(card).toHaveClass(UNPLAYABLE_ROSE_EDGE);
    expect(card).not.toHaveClass(ZONE_THEME.graveyard.ring);
  });
});

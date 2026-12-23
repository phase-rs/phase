import { useRef, useState } from "react";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameAction, GameObject, WaitingFor } from "../../../adapter/types.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../../stores/multiplayerStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import {
  buildGameObjectWithCoreTypes,
  buildObjectMap,
  gameObjectFactory,
} from "../../../test/factories/gameObjectFactory.ts";
import {
  buildGameState,
  buildManaPaymentWaitingFor,
  buildPendingCast,
  buildPlayers,
  buildPriorityWaitingFor,
  buildTargetSelectionProgress,
  buildTargetSelectionSlot,
  buildTargetSelectionWaitingFor,
  buildTriggerTargetSelectionWaitingFor,
} from "../../../test/factories/gameStateFactory.ts";
import { TARGET_MARK } from "../../../viewmodel/boardAffordance.ts";
import { ZoneViewer } from "../ZoneViewer.tsx";

vi.mock("../../card/CardImage.tsx", () => ({
  CardImage: ({
    cardName,
    oracleId,
    faceDown,
  }: {
    cardName: string;
    oracleId?: string;
    faceDown?: boolean;
  }) => (
    <div
      aria-label={faceDown ? "Face-down card" : cardName}
      data-testid="card-image"
      data-oracle-id={faceDown ? "" : oracleId ?? ""}
      data-face-down={String(!!faceDown)}
    />
  ),
}));

const targetDispatch = vi.fn();

vi.mock("../../../hooks/useGameDispatch.ts", () => ({
  useGameDispatch: () => targetDispatch,
}));

function makeObject(overrides: Partial<GameObject> = {}): GameObject {
  return buildGameObjectWithCoreTypes(["Sorcery"], {
    id: 7,
    card_id: 700,
    zone: "Graveyard",
    name: "Flame Jab",
    mana_cost: { type: "Cost", shards: ["Red"], generic: 0 },
    keywords: ["Retrace"],
    color: ["Red"],
    base_keywords: ["Retrace"],
    base_color: ["Red"],
    entered_battlefield_turn: null,
    ...overrides,
  });
}

function makeCastAction(objectId: number): GameAction {
  return {
    type: "CastSpell",
    data: { object_id: objectId, card_id: 700, targets: [] },
  };
}

const SOL_RING_ABILITIES: GameObject["abilities"] = [{
  kind: "Activated", is_mana_ability: true, cost: { type: "Tap" },
  description: "{T}: Add {C}{C}.",
  effect: { type: "Mana", produced: { type: "Fixed", colors: ["Colorless", "Colorless"] } },
}];

function makeSolRing(): GameObject {
  return buildGameObjectWithCoreTypes(["Artifact"], {
    id: 30, card_id: 300, zone: "Library", name: "Sol Ring",
    mana_cost: { type: "Cost", shards: [], generic: 1 },
    color: [], base_color: [], abilities: SOL_RING_ABILITIES,
    display_visible_to_viewer: true, entered_battlefield_turn: null,
  });
}

function plotEnablers(): GameObject[] {
  return [
    buildGameObjectWithCoreTypes(["Creature"], {
      id: 80, zone: "Battlefield", name: "Fblthp, Lost on the Range",
      card_types: { supertypes: ["Legendary"], core_types: ["Creature"], subtypes: ["Homunculus"] },
      mana_cost: { type: "Cost", shards: ["Blue", "Blue"], generic: 1 },
      power: 1, toughness: 1, base_power: 1, base_toughness: 1,
      color: ["Blue"], base_color: ["Blue"],
      keywords: [{ Ward: { type: "Mana", data: { type: "Cost", shards: [], generic: 2 } } }],
      base_keywords: [{ Ward: { type: "Mana", data: { type: "Cost", shards: [], generic: 2 } } }],
      static_definitions: [
        {
          mode: "MayLookAtTopOfLibrary",
          affected: { type: "Typed", type_filters: [], controller: "You", properties: [] },
          modifications: [], description: "You may look at the top card of your library any time.",
        },
        {
          mode: "TopOfLibraryHasPlot", affected: { type: "Any" }, modifications: [],
          description: "The top card of your library has plot. The plot cost is equal to its mana cost.",
        },
        {
          mode: "TopOfLibraryPlotPermission",
          affected: { type: "Typed", type_filters: [{ Non: "Land" }], controller: null, properties: [] },
          modifications: [], description: "You may plot nonland cards from the top of your library.",
        },
      ],
    }),
    buildGameObjectWithCoreTypes(["Land"], {
      id: 81, zone: "Battlefield", name: "Plains",
      card_types: { supertypes: ["Basic"], core_types: ["Land"], subtypes: ["Plains"] },
      mana_cost: { type: "NoCost" }, color: [], base_color: [],
      abilities: [{
        kind: "Activated", cost: { type: "Tap" }, is_mana_ability: true,
        description: "{T}: Add {W}.", effect: { type: "Mana", produced: { type: "Fixed", colors: ["White"] } },
      }],
    }),
  ];
}

function makeState(object: GameObject, battlefieldObjects: GameObject[] = []) {
  return buildGameState({
    active_player: 0,
    priority_player: 0,
    players: buildPlayers([
      { id: 0, graveyard: [object.id] },
      { id: 1 },
    ]),
    objects: buildObjectMap(object, ...battlefieldObjects),
    battlefield: battlefieldObjects.map((object) => object.id),
    exile: [],
    stack: [],
    waiting_for: buildPriorityWaitingFor(),
  });
}

function ActionCloseFocusHarness() {
  const [open, setOpen] = useState(false);
  const launcherRef = useRef<HTMLButtonElement | null>(null);
  const fallbackRef = useRef<HTMLButtonElement | null>(null);
  const returnFocusRef = useRef<HTMLElement | SVGElement | null>(null);
  const launcherExists = useGameStore(
    (state) => (state.gameState?.players[0]?.graveyard.length ?? 0) > 0,
  );

  return (
    <>
      {launcherExists && (
        <button
          ref={launcherRef}
          type="button"
          onClick={() => {
            returnFocusRef.current = launcherRef.current;
            setOpen(true);
          }}
        >
          Graveyard pile
        </button>
      )}
      <button ref={fallbackRef} type="button">
        Game menu
      </button>
      {open && (
        <ZoneViewer
          zone="graveyard"
          playerId={0}
          returnFocusRef={returnFocusRef}
          onPrepareActionClose={() => {
            returnFocusRef.current = fallbackRef.current;
          }}
          onClose={() => setOpen(false)}
        />
      )}
    </>
  );
}

describe("ZoneViewer", () => {
  const dispatch = vi.fn(async () => []);

  beforeEach(() => {
    const object = makeObject();
    const action = makeCastAction(object.id);
    const gameState = makeState(object);
    targetDispatch.mockClear();
    dispatch.mockClear();
    useGameStore.setState({
      gameState,
      waitingFor: gameState.waiting_for,
      legalActions: [action],
      legalActionsByObject: { [String(object.id)]: [action] },
      spellCosts: {},
      dispatch,
      gameMode: "ai",
    });
    useUiStore.setState({
      inspectedObjectId: null,
      previewSticky: false,
      pendingAbilityChoice: null,
      debugInteractionMode: false,
    });
  });

  afterEach(() => {
    cleanup();
  });

  it("dispatches an engine-provided graveyard CastSpell action", () => {
    const prepareActionClose = vi.fn();
    render(
      <ZoneViewer
        zone="graveyard"
        playerId={0}
        onClose={vi.fn()}
        onPrepareActionClose={prepareActionClose}
      />,
    );

    // The castable card carries the purple "playable" affordance instead of a
    // labeled button; clicking the card itself routes through handleCast and
    // auto-dispatches the lone CastSpell action.
    fireEvent.click(screen.getByTestId("card-image"));

    expect(dispatch).toHaveBeenCalledTimes(1);
    expect(dispatch).toHaveBeenCalledWith(
      expect.objectContaining({ type: "CastSpell" }),
    );
    expect(prepareActionClose).toHaveBeenCalledTimes(1);
    expect(prepareActionClose.mock.invocationCallOrder[0]).toBeLessThan(
      dispatch.mock.invocationCallOrder[0],
    );
  });

  it("hands action-close focus to a durable target before an async final-card snapshot", async () => {
    let resolveDispatch!: (events: never[]) => void;
    dispatch.mockImplementationOnce(
      () =>
        new Promise<never[]>((resolve) => {
          resolveDispatch = resolve;
        }),
    );
    render(<ActionCloseFocusHarness />);
    fireEvent.click(screen.getByRole("button", { name: "Graveyard pile" }));
    const dialog = screen.getByRole("dialog", { name: /Graveyard/ });
    await waitFor(() => expect(dialog).toHaveFocus());

    fireEvent.click(screen.getByTestId("card-image"));
    await waitFor(() => expect(dialog).not.toBeInTheDocument());
    const gameMenu = screen.getByRole("button", { name: "Game menu" });
    expect(gameMenu).toHaveFocus();

    const current = useGameStore.getState().gameState!;
    act(() => {
      useGameStore.setState({
        gameState: {
          ...current,
          objects: {},
          players: current.players.map((player) =>
            player.id === 0 ? { ...player, graveyard: [] } : player,
          ),
        },
      });
      resolveDispatch([]);
    });

    expect(
      screen.queryByRole("button", { name: "Graveyard pile" }),
    ).not.toBeInTheDocument();
    expect(gameMenu).toHaveFocus();
    expect(document.body).not.toHaveFocus();
  });

  it("closes a held-back preview request with the viewer and does not bring it back when the refusal ends", () => {
    vi.useFakeTimers();
    try {
      render(<ActionCloseFocusHarness />);
      fireEvent.click(screen.getByRole("button", { name: "Graveyard pile" }));
      // Another surface's refusal holds previews back; the pointer rests on the viewer's card.
      act(() => {
        useUiStore.getState().suppressCardReturnPreview("other-surface-refusal");
        useUiStore.getState().requestInspect(7, undefined, "hover", "cursor");
      });
      expect(useUiStore.getState().deliberateInspection).toMatchObject({ id: 7 });

      fireEvent.click(screen.getByTestId("card-image"));
      expect(screen.queryByRole("dialog", { name: /Graveyard/ })).not.toBeInTheDocument();

      act(() => useUiStore.getState().releaseCardReturnPreview("other-surface-refusal"));
      act(() => vi.advanceTimersByTime(500));
      expect(useUiStore.getState().inspectedObjectId).toBeNull();
      expect(useUiStore.getState().deliberateInspection).toBeNull();
    } finally {
      vi.useRealTimers();
    }
  });

  it("identifies visible zone cards for contextual errors", () => {
    render(<ZoneViewer zone="graveyard" playerId={0} onClose={vi.fn()} />);

    expect(screen.getByTestId("card-image").parentElement).toHaveAttribute("data-object-id", "7");
  });

  it("keeps debug card actions inside the zone viewer focus authority", async () => {
    const onClose = vi.fn();
    useUiStore.setState({ debugInteractionMode: true });
    render(<ZoneViewer zone="graveyard" playerId={0} onClose={onClose} />);

    const dialog = screen.getByRole("dialog", { name: /Graveyard/ });
    await waitFor(() => expect(dialog).toHaveFocus());
    const card = within(dialog).getByRole("button", { name: "Flame Jab" });
    vi.spyOn(card, "getBoundingClientRect").mockReturnValue({
      bottom: 340,
      height: 140,
      left: 120,
      right: 220,
      top: 200,
      width: 100,
      x: 120,
      y: 200,
      toJSON: () => ({}),
    });
    fireEvent.click(card);

    const menu = screen.getByRole("menu");
    expect(dialog).not.toContainElement(menu);
    expect(menu).toHaveStyle({ left: "170px", top: "270px" });
    const firstMenuItem = within(menu).getAllByRole("menuitem")[0];
    expect(firstMenuItem).toHaveFocus();

    fireEvent.keyDown(firstMenuItem, { key: "Escape" });

    expect(screen.queryByRole("menu")).not.toBeInTheDocument();
    expect(onClose).not.toHaveBeenCalled();
    await waitFor(() => expect(card).toHaveFocus());
  });

  it("does not expose an inert visible card as a button", () => {
    useGameStore.setState({ legalActions: [], legalActionsByObject: {} });
    render(<ZoneViewer zone="graveyard" playerId={0} onClose={vi.fn()} />);

    expect(screen.queryByRole("button", { name: "Flame Jab" })).not.toBeInTheDocument();
    expect(screen.getByLabelText("Flame Jab")).toBeInTheDocument();
  });

  describe("graveyard organizer", () => {
    const basicLand = (id: number, name: string) =>
      gameObjectFactory.land().named(name).withId(id).inGraveyard()
        .params({ card_types: { supertypes: ["Basic"], subtypes: [name] } }).build();
    const creature = gameObjectFactory.creature(2, 2).named("Grizzly Bears").withId(11).inGraveyard()
      .withCost(["Green"], 1).colored("Green").params({ card_types: { subtypes: ["Bear"] } }).build();
    const land = basicLand(12, "Forest");
    const sorcery = makeObject({ id: 13, name: "Flame Jab" });
    const ids = [creature.id, land.id, sorcery.id];
    // Flame Jab's retrace costs {R} and a land card discarded from hand.
    const landInHand = { ...basicLand(16, "Mountain"), zone: "Hand" as const };
    const redSource = { ...basicLand(17, "Mountain"), zone: "Battlefield" as const };

    function seed(zone: "graveyard" | "exile") {
      const base = makeState(creature);
      // Retrace casts Flame Jab from a graveyard, not from exile.
      const actions = zone === "graveyard" ? [makeCastAction(sorcery.id)] : [];
      const objects = [creature, land, sorcery].map((object) =>
        zone === "exile" ? { ...object, zone: "Exile" as const } : object,
      );
      const gameState = {
        ...base,
        objects: buildObjectMap(...objects, landInHand, redSource),
        battlefield: [redSource.id],
        exile: zone === "exile" ? ids : [],
        players: [
          {
            ...base.players[0],
            graveyard: zone === "graveyard" ? ids : [],
            hand: [landInHand.id],
          },
          base.players[1],
        ],
      };
      useGameStore.setState({
        gameState,
        waitingFor: gameState.waiting_for,
        legalActions: actions,
        legalActionsByObject: actions.length > 0 ? { [String(sorcery.id)]: actions } : {},
      });
    }

    const shownNames = () =>
      screen.queryAllByTestId("card-image").map((card) => card.getAttribute("aria-label"));
    const openOrganizer = () =>
      fireEvent.click(screen.getByRole("button", { name: "Organize graveyard" }));
    const choose = (label: RegExp, value: string) =>
      fireEvent.change(screen.getByLabelText(label), { target: { value } });

    beforeEach(() => {
      usePreferencesStore.setState({ graveyardSort: "none" });
    });
    afterEach(() => {
      usePreferencesStore.setState({ graveyardSort: "none" });
    });

    /** Puts `card` on top of player 0's graveyard, which the engine stores last. */
    function addToGraveyard(card: GameObject) {
      const { gameState } = useGameStore.getState();
      useGameStore.setState({
        gameState: {
          ...gameState!,
          objects: { ...gameState!.objects, ...buildObjectMap(card) },
          players: gameState!.players.map((player) =>
            player.id === 0 ? { ...player, graveyard: [...player.graveyard, card.id] } : player,
          ),
        },
      });
    }

    it("lists the most recently added card first", () => {
      seed("graveyard");
      render(<ZoneViewer zone="graveyard" playerId={0} onClose={vi.fn()} />);
      expect(shownNames()).toEqual(["Flame Jab", "Forest", "Grizzly Bears"]);
      expect(useGameStore.getState().gameState!.players[0].graveyard).toEqual(ids);

      act(() => addToGraveyard(basicLand(15, "Island")));
      expect(shownNames()).toEqual(["Island", "Flame Jab", "Forest", "Grizzly Bears"]);
    });

    it("keeps the newest first among cards a sort ties", () => {
      seed("graveyard");
      addToGraveyard(basicLand(15, "Island"));
      render(<ZoneViewer zone="graveyard" playerId={0} onClose={vi.fn()} />);
      openOrganizer();
      choose(/Sort/, "type");

      expect(shownNames()).toEqual(["Grizzly Bears", "Island", "Forest", "Flame Jab"]);
    });

    it("casts the card shown first when it is clicked", () => {
      seed("graveyard");
      render(<ZoneViewer zone="graveyard" playerId={0} onClose={vi.fn()} />);
      fireEvent.click(screen.getAllByTestId("card-image")[0]);

      expect(dispatch).toHaveBeenCalledExactlyOnceWith(makeCastAction(sorcery.id));
    });

    it("sorts the shown cards without reordering the graveyard, and remembers the sort", () => {
      seed("graveyard");
      const { unmount } = render(<ZoneViewer zone="graveyard" playerId={0} onClose={vi.fn()} />);
      expect(shownNames()).toEqual(["Flame Jab", "Forest", "Grizzly Bears"]);

      openOrganizer();
      choose(/Sort/, "type");

      expect(shownNames()).toEqual(["Grizzly Bears", "Forest", "Flame Jab"]);
      expect(useGameStore.getState().gameState!.players[0].graveyard).toEqual(ids);

      unmount();
      render(<ZoneViewer zone="graveyard" playerId={0} onClose={vi.fn()} />);
      expect(shownNames()).toEqual(["Grizzly Bears", "Forest", "Flame Jab"]);
    });

    it.each([
      ["creatures", ["Grizzly Bears"]],
      ["lands", ["Forest"]],
      ["nonland", ["Flame Jab", "Grizzly Bears"]],
      // Of these, the engine offers an action for Flame Jab alone.
      ["playable", ["Flame Jab"]],
    ])("shows only the cards the %s filter keeps, and says how many", (filter, expected) => {
      seed("graveyard");
      render(<ZoneViewer zone="graveyard" playerId={0} onClose={vi.fn()} />);
      expect(screen.getByRole("dialog", { name: "Graveyard (3)" })).toBeInTheDocument();
      openOrganizer();
      choose(/^Show/, filter);

      expect(shownNames()).toEqual(expected);
      expect(
        screen.getByRole("dialog", { name: `Graveyard (${expected.length} of 3)` }),
      ).toBeInTheDocument();
    });

    it("can clear a filter that hides every card", () => {
      seed("graveyard");
      // Flame Jab is a sorcery, so nothing here is playable on the opponent's turn.
      useGameStore.setState({
        gameState: { ...useGameStore.getState().gameState!, active_player: 1 },
        legalActions: [],
        legalActionsByObject: {},
      });
      render(<ZoneViewer zone="graveyard" playerId={0} onClose={vi.fn()} />);
      openOrganizer();
      choose(/^Show/, "playable");

      expect(shownNames()).toEqual([]);
      expect(screen.getByText("No cards match this filter")).toBeInTheDocument();

      choose(/^Show/, "none");
      expect(shownNames()).toEqual(["Flame Jab", "Forest", "Grizzly Bears"]);
    });

    // Assault // Battery: Assault {R} Sorcery "Assault deals 2 damage to any target." //
    // Battery {3}{G} Sorcery "Create a 3/3 green Elephant creature token."
    // Divination {2}{U} Sorcery "Draw two cards."
    it("sorts a split card by the engine's mana value, both halves combined (CR 202.3d)", () => {
      const assault = gameObjectFactory.named("Assault").sorcery().withId(21).inGraveyard()
        .withCost(["Red"]).colored("Red").params({
          back_face: {
            name: "Battery",
            power: null,
            toughness: null,
            card_types: { supertypes: [], core_types: ["Sorcery"], subtypes: [] },
            mana_cost: { type: "Cost", shards: ["Green"], generic: 3 },
            keywords: [],
            abilities: [],
            color: ["Green"],
            layout_kind: "Split",
          },
        }).build();
      const divination = gameObjectFactory.named("Divination").sorcery().withId(22).inGraveyard()
        .withCost(["Blue"], 2).colored("Blue").build();
      const base = makeState(assault);
      // Divination resolved first, then Assault.
      const gameState = {
        ...base,
        objects: buildObjectMap(assault, divination),
        players: [{ ...base.players[0], graveyard: [divination.id, assault.id] }, base.players[1]],
        // The engine's CR 202.3d value: {R} + {3}{G} = 5 in the graveyard, {2}{U} = 3.
        derived: { mana_values: { [assault.id]: 5, [divination.id]: 3 } },
      };
      useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });
      render(<ZoneViewer zone="graveyard" playerId={0} onClose={vi.fn()} />);
      expect(shownNames()).toEqual(["Assault", "Divination"]);

      openOrganizer();
      choose(/Sort/, "cmc");

      // Reading only Assault's own {R} would put it first, as 1 against 3.
      expect(shownNames()).toEqual(["Divination", "Assault"]);
    });

    it("starts unfiltered each time the viewer opens", () => {
      seed("graveyard");
      const { unmount } = render(<ZoneViewer zone="graveyard" playerId={0} onClose={vi.fn()} />);
      openOrganizer();
      choose(/^Show/, "lands");
      expect(shownNames()).toEqual(["Forest"]);

      unmount();
      render(<ZoneViewer zone="graveyard" playerId={0} onClose={vi.fn()} />);
      expect(shownNames()).toEqual(["Flame Jab", "Forest", "Grizzly Bears"]);
    });

    it("drops the scroll arrow once the cards left all fit", async () => {
      // The test DOM has no layout: give each card 200px in a 500px strip.
      const scrollWidth = vi.spyOn(HTMLElement.prototype, "scrollWidth", "get")
        .mockImplementation(function (this: HTMLElement) { return this.children.length * 200; });
      const clientWidth = vi.spyOn(HTMLElement.prototype, "clientWidth", "get").mockReturnValue(500);
      try {
        seed("graveyard");
        render(<ZoneViewer zone="graveyard" playerId={0} onClose={vi.fn()} />);
        expect(screen.getByRole("button", { name: "Scroll right" })).toBeInTheDocument();

        openOrganizer();
        choose(/^Show/, "lands");
        await waitFor(() =>
          expect(screen.queryByRole("button", { name: "Scroll right" })).not.toBeInTheDocument(),
        );
      } finally {
        scrollWidth.mockRestore();
        clientWidth.mockRestore();
      }
    });

    /** A prompt step, or Priority, for `waitingFor`'s player. */
    const arrive = (
      waitingFor: WaitingFor,
      legalActionsByObject: Record<string, GameAction[]> = {},
    ) => act(() => useGameStore.setState({ waitingFor, legalActions: [], legalActionsByObject }));
    const targets = (...objectIds: number[]) => objectIds.map((id) => ({ Object: id }));

    it("shows every card again at each step of a prompt, and keeps the sort (Grim Discovery)", () => {
      // "Return target creature card from your graveyard to your hand." and
      // "Return target land card from your graveyard to your hand."
      // The engine chooses a lone legal target itself, so each step has two.
      const secondCreature = gameObjectFactory.creature(1, 1).named("Llanowar Elves").withId(14)
        .inGraveyard().withCost(["Green"]).colored("Green")
        .params({ card_types: { subtypes: ["Elf", "Druid"] } }).build();
      const secondLand = basicLand(15, "Island");
      const creatureTargets = targets(creature.id, secondCreature.id);
      const landTargets = targets(land.id, secondLand.id);
      const everyName = ["Flame Jab", "Forest", "Grizzly Bears", "Island", "Llanowar Elves"];
      const target_slots = [creatureTargets, landTargets].map((legal_targets) =>
        buildTargetSelectionSlot({ legal_targets }),
      );
      const step = (current_slot: 0 | 1) =>
        buildTargetSelectionWaitingFor({
          data: {
            player: 0,
            pending_cast: buildPendingCast(),
            target_slots,
            selection: buildTargetSelectionProgress({
              current_slot,
              selected_slots: current_slot === 0 ? [] : targets(creature.id),
              current_legal_targets: current_slot === 0 ? creatureTargets : landTargets,
            }),
          },
        });
      usePreferencesStore.setState({ graveyardSort: "name" });
      seed("graveyard");
      const { objects, players, ...rest } = useGameStore.getState().gameState!;
      useGameStore.setState({
        gameState: {
          ...rest,
          objects: { ...objects, ...buildObjectMap(secondCreature, secondLand) },
          players: players.map((player) =>
            player.id === 0
              ? { ...player, graveyard: [...ids, secondCreature.id, secondLand.id] }
              : player,
          ),
        },
      });
      arrive(step(0));
      render(<ZoneViewer zone="graveyard" playerId={0} onClose={vi.fn()} />);
      openOrganizer();
      choose(/^Show/, "creatures");
      expect(shownNames()).toEqual(["Grizzly Bears", "Llanowar Elves"]);
      arrive(step(1));
      expect(shownNames()).toEqual(everyName);
    });

    it("shows every card again when a trigger asks for a target, and when a second one does", () => {
      const trigger = () =>
        buildTriggerTargetSelectionWaitingFor({
          data: {
            player: 0,
            target_slots: [buildTargetSelectionSlot({ legal_targets: targets(...ids) })],
            selection: buildTargetSelectionProgress({ current_legal_targets: targets(...ids) }),
          },
        });
      seed("graveyard");
      render(<ZoneViewer zone="graveyard" playerId={0} onClose={vi.fn()} />);
      openOrganizer();
      choose(/^Show/, "lands");
      expect(shownNames()).toEqual(["Forest"]);

      arrive(trigger());
      expect(shownNames()).toEqual(["Flame Jab", "Forest", "Grizzly Bears"]);
      choose(/^Show/, "lands");
      expect(shownNames()).toEqual(["Forest"]);

      arrive(trigger());
      expect(shownNames()).toEqual(["Flame Jab", "Forest", "Grizzly Bears"]);
    });

    it("keeps the filter while browsing through priority and the opponent's prompts", () => {
      seed("graveyard");
      render(<ZoneViewer zone="graveyard" playerId={0} onClose={vi.fn()} />);
      openOrganizer();
      choose(/^Show/, "lands");

      arrive(buildManaPaymentWaitingFor({ data: { player: 1 } }));
      expect(shownNames()).toEqual(["Forest"]);
      arrive(buildPriorityWaitingFor());
      expect(shownNames()).toEqual(["Forest"]);

      // So does one chosen during your own prompt about something else: the
      // viewer is only being browsed, so it stays open when that prompt ends.
      const players = [{ Player: 0 }, { Player: 1 }];
      arrive(
        buildTriggerTargetSelectionWaitingFor({
          data: {
            player: 0,
            target_slots: [buildTargetSelectionSlot({ legal_targets: players })],
            selection: buildTargetSelectionProgress({ current_legal_targets: players }),
          },
        }),
      );
      choose(/^Show/, "creatures");
      arrive(buildPriorityWaitingFor());
      expect(shownNames()).toEqual(["Grizzly Bears"]);
    });

    it("counts a card that can pay for delve as playable", () => {
      seed("graveyard");
      render(<ZoneViewer zone="graveyard" playerId={0} onClose={vi.fn()} />);
      openOrganizer();
      // The other two are already chosen, so the engine no longer offers them.
      arrive(buildManaPaymentWaitingFor({ data: { player: 0, convoke_mode: "Delve" } }), {
        [land.id]: [
          { type: "TapForConvoke", data: { object_id: land.id, mana_type: "Colorless" } },
        ],
      });
      choose(/^Show/, "playable");
      expect(shownNames()).toEqual(["Forest"]);
    });

    it("keeps Tab on the open controls", async () => {
      const user = userEvent.setup();
      seed("graveyard");
      render(
        <>
          <button type="button">Behind the viewer</button>
          <ZoneViewer zone="graveyard" playerId={0} onClose={vi.fn()} />
        </>,
      );
      const trigger = screen.getByRole("button", { name: "Organize graveyard" });
      expect(trigger).toHaveAttribute("aria-haspopup", "dialog");
      await user.click(trigger);
      const controls = screen.getByRole("dialog", { name: "Organize graveyard" });
      await waitFor(() => expect(controls.firstElementChild).toHaveFocus());

      await user.tab();
      expect(screen.getByLabelText(/Sort/)).toHaveFocus();
      await user.tab();
      expect(screen.getByLabelText(/^Show/)).toHaveFocus();
      await user.tab();
      expect(screen.getByLabelText(/Sort/)).toHaveFocus();
      await user.tab({ shift: true });
      expect(screen.getByLabelText(/^Show/)).toHaveFocus();
    });

    /** The viewer over the pile button that launched it, as GamePage mounts it. */
    function LaunchedViewer({ open }: { open: boolean }) {
      const launcherRef = useRef<HTMLButtonElement>(null);
      return (
        <>
          <button ref={launcherRef} type="button">Graveyard pile</button>
          {open && (
            <ZoneViewer zone="graveyard" playerId={0} onClose={vi.fn()} returnFocusRef={launcherRef} />
          )}
        </>
      );
    }

    it("keeps focus in the viewer when the graveyard empties under the open controls", async () => {
      const user = userEvent.setup();
      seed("graveyard");
      render(<LaunchedViewer open />);
      await waitFor(() => expect(screen.getByRole("dialog", { name: /Graveyard \(/ })).toHaveFocus());
      await user.click(screen.getByRole("button", { name: "Organize graveyard" }));
      choose(/^Show/, "lands");
      act(() => screen.getByLabelText(/Sort/).focus());

      const current = useGameStore.getState().gameState!;
      act(() =>
        useGameStore.setState({
          // Exiled, as by "Exile target player's graveyard."
          gameState: {
            ...current,
            objects: buildObjectMap(
              landInHand,
              redSource,
              ...[creature, land, sorcery].map((card) => ({ ...card, zone: "Exile" as const })),
            ),
            exile: ids,
            players: current.players.map((player) => ({ ...player, graveyard: [] })),
          },
          legalActions: [],
          legalActionsByObject: {},
        }),
      );

      expect(screen.queryByLabelText(/Sort/)).not.toBeInTheDocument();
      const viewer = screen.getByRole("dialog", { name: "Graveyard (0)" });
      await waitFor(() => expect(viewer).toContainElement(document.activeElement as HTMLElement));
    });

    it("returns focus to the launcher when the viewer closes under the open controls", async () => {
      const user = userEvent.setup();
      seed("graveyard");
      const { rerender } = render(<LaunchedViewer open />);
      await user.click(screen.getByRole("button", { name: "Organize graveyard" }));
      act(() => screen.getByLabelText(/Sort/).focus());

      rerender(<LaunchedViewer open={false} />);
      await waitFor(() =>
        expect(screen.getByRole("button", { name: "Graveyard pile" })).toHaveFocus(),
      );
    });

    it("never organizes exile, where the order could identify a face-down card", () => {
      usePreferencesStore.setState({ graveyardSort: "name" });
      seed("exile");
      render(<ZoneViewer zone="exile" playerId={0} onClose={vi.fn()} />);

      expect(shownNames()).toEqual(["Grizzly Bears", "Forest", "Flame Jab"]);
      expect(screen.queryByRole("button", { name: "Organize graveyard" })).not.toBeInTheDocument();
    });

    it("never organizes a library, which is shown in library order", () => {
      usePreferencesStore.setState({ graveyardSort: "name" });
      const library = [creature, land].map((card) => ({
        ...card, zone: "Library" as const, display_visible_to_viewer: true,
      }));
      const base = makeState(creature);
      useGameStore.setState({
        gameState: {
          ...base,
          objects: buildObjectMap(...library),
          players: [
            { ...base.players[0], graveyard: [], library: library.map((card) => card.id) },
            base.players[1],
          ],
        },
        legalActions: [],
        legalActionsByObject: {},
      });
      render(<ZoneViewer zone="library" playerId={0} onClose={vi.fn()} />);

      expect(shownNames()).toEqual(["Grizzly Bears", "Forest"]);
      expect(screen.queryByRole("button", { name: "Organize graveyard" })).not.toBeInTheDocument();
    });

    it("keeps the keys that work its controls from the game's shortcuts", async () => {
      const user = userEvent.setup();
      const gameShortcuts = vi.fn();
      window.addEventListener("keydown", gameShortcuts);
      try {
        seed("graveyard");
        render(<ZoneViewer zone="graveyard" playerId={0} onClose={vi.fn()} />);
        await waitFor(() => expect(screen.getByRole("dialog", { name: /Graveyard \(/ })).toHaveFocus());
        const trigger = screen.getByRole("button", { name: "Organize graveyard" });
        for (const key of ["{Enter}", " "]) {
          act(() => trigger.focus());
          await user.keyboard(key);
          expect(screen.getByLabelText(/Sort/)).toBeInTheDocument();
          await user.keyboard("{Escape}");
          expect(screen.queryByLabelText(/Sort/)).not.toBeInTheDocument();
        }
        expect(gameShortcuts).not.toHaveBeenCalled();
      } finally {
        window.removeEventListener("keydown", gameShortcuts);
      }
    });

    it("is reachable by keyboard, and Escape closes it before the viewer", async () => {
      const user = userEvent.setup();
      const onClose = vi.fn();
      seed("graveyard");
      render(<ZoneViewer zone="graveyard" playerId={0} onClose={onClose} />);
      const viewer = screen.getByRole("dialog", { name: /Graveyard \(/ });
      await waitFor(() => expect(viewer).toHaveFocus());

      const trigger = screen.getByRole("button", { name: "Organize graveyard" });
      trigger.focus();
      await user.keyboard("{Enter}");
      await user.tab();
      expect(screen.getByLabelText(/Sort/)).toHaveFocus();

      await user.keyboard("{Escape}");
      expect(screen.queryByLabelText(/Sort/)).not.toBeInTheDocument();
      expect(trigger).toHaveFocus();
      expect(onClose).not.toHaveBeenCalled();

      // Also while focus is back on the panel behind the open controls.
      await user.keyboard("{Enter}");
      trigger.focus();
      await user.keyboard("{Escape}");
      expect(screen.queryByLabelText(/Sort/)).not.toBeInTheDocument();
      expect(onClose).not.toHaveBeenCalled();

      await user.keyboard("{Escape}");
      expect(onClose).toHaveBeenCalledTimes(1);
    });
  });

  it("resolves graveyard card art via printed_ref oracle_id, not name", () => {
    // Regression: a transformed / DFC / back-face card (e.g. a transformed
    // planeswalker) has a back-face name that isn't a scryfall-data key, so the
    // legacy name-only lookup failed and rendered the oversized broken-image
    // fallback ("huge, no art"). The viewer must use the engine's printed_ref
    // (oracle_id) like every other object-rendering surface.
    const pw = makeObject({
      id: 42,
      name: "Ral, Leyline Prodigy",
      card_types: { supertypes: [], core_types: ["Planeswalker"], subtypes: ["Ral"] },
      transformed: true,
      printed_ref: { oracle_id: "ral-oracle-id", face_name: "Ral, Leyline Prodigy" },
    });
    useGameStore.setState({ gameState: makeState(pw) });

    render(<ZoneViewer zone="graveyard" playerId={0} onClose={vi.fn()} />);

    expect(screen.getByTestId("card-image").getAttribute("data-oracle-id")).toBe(
      "ral-oracle-id",
    );
  });

  it("shows only the engine-revealed library cards, omitting unrevealed ones", () => {
    // Rust projects identity visibility per object. Real names alone never make
    // a library card render in the viewer.
    const revealed = makeObject({
      id: 20,
      zone: "Library",
      name: "Llanowar Elves",
      display_visible_to_viewer: true,
      keywords: [],
      base_keywords: [],
    });
    // Real names, but no engine display projection → must be filtered out.
    const unrevealedA = makeObject({ id: 21, zone: "Library", name: "Black Lotus" });
    const unrevealedB = makeObject({ id: 22, zone: "Library", name: "Mox Sapphire" });
    const base = makeState(revealed);
    const gameState = {
      ...base,
      objects: buildObjectMap(revealed, unrevealedA, unrevealedB),
      players: [
        { ...base.players[0], graveyard: [], library: [revealed.id, unrevealedA.id, unrevealedB.id] },
        base.players[1],
      ],
    };

    useGameStore.setState({
      gameState,
      waitingFor: gameState.waiting_for,
      legalActions: [],
      legalActionsByObject: {},
      spellCosts: {},
      dispatch,
      gameMode: "ai",
    });

    render(<ZoneViewer zone="library" playerId={0} onClose={vi.fn()} />);

    // Only the one revealed card renders; the unrevealed real-named cards are
    // omitted (no card-backs) — the leak-safe "just the revealed" behavior.
    expect(screen.getAllByTestId("card-image")).toHaveLength(1);
    expect(screen.getByLabelText("Llanowar Elves")).toBeInTheDocument();
    expect(screen.queryByLabelText("Black Lotus")).not.toBeInTheDocument();
    expect(screen.queryByLabelText("Mox Sapphire")).not.toBeInTheDocument();
  });

  it.each([0, 1])("dispatches the engine-surfaced play-from-top action for seat %i", (libraryOwner) => {
    // CR 401.5 + CR 118.9: with a TopOfLibraryCastPermission active (Future
    // Sight, Bolas's Citadel, Mystic Forge, …) the engine surfaces a play/cast
    // action on the revealed top. The viewer dispatches it just like a
    // graveyard/exile cast — no library-specific permission inspection.
    const revealed = makeObject({
      id: 30,
      zone: "Library",
      owner: libraryOwner,
      controller: libraryOwner,
      name: "Mystic Sanctuary",
      display_visible_to_viewer: true,
      keywords: [],
      base_keywords: [],
    });
    const unrevealed = makeObject({ id: 31, zone: "Library", name: "Sol Ring" });
    const action = makeCastAction(revealed.id);
    const base = makeState(revealed);
    const gameState = {
      ...base,
      objects: buildObjectMap(revealed, unrevealed),
      players: base.players.map((player) =>
        player.id === libraryOwner
          ? { ...player, graveyard: [], library: [revealed.id, unrevealed.id] }
          : player,
      ),
    };

    useGameStore.setState({
      gameState,
      waitingFor: gameState.waiting_for,
      legalActions: [action],
      legalActionsByObject: { [String(revealed.id)]: [action] },
      spellCosts: {},
      dispatch,
      gameMode: "ai",
    });

    render(<ZoneViewer zone="library" playerId={libraryOwner} onClose={vi.fn()} />);
    fireEvent.click(screen.getByLabelText("Mystic Sanctuary"));

    expect(dispatch).toHaveBeenCalledTimes(1);
    expect(dispatch).toHaveBeenCalledWith(
      expect.objectContaining({ type: "CastSpell" }),
    );
  });

  it("dispatches the engine-surfaced plot activation for a revealed library top (Fblthp, Lost on the Range)", () => {
    const top = makeSolRing();
    // Runtime plot is appended after Sol Ring's printed mana ability.
    const plot: GameAction = {
      type: "ActivateAbility",
      data: { source_id: top.id, ability_index: 1 },
    };
    const base = makeState(top, plotEnablers());
    const gameState = {
      ...base,
      players: [{ ...base.players[0], graveyard: [], library: [top.id] }, base.players[1]],
    };

    useGameStore.setState({
      gameState,
      waitingFor: gameState.waiting_for,
      legalActions: [plot],
      legalActionsByObject: { [String(top.id)]: [plot] },
      spellCosts: {},
      dispatch,
      gameMode: "ai",
    });

    render(<ZoneViewer zone="library" playerId={0} onClose={vi.fn()} />);
    fireEvent.click(screen.getByTitle("Activate from Library: Sol Ring"));

    expect(dispatch).toHaveBeenCalledTimes(1);
    expect(dispatch).toHaveBeenCalledWith(plot);
  });


  describe("activation confirmation runtime-granted exception", () => {
    afterEach(() => {
      usePreferencesStore.setState({ confirmActivations: false });
      useUiStore.setState({ pendingAbilityChoice: null });
    });

    it.each([false, true])("dispatches entry-less plot with confirmation %s", (confirmActivations) => {
      const top = makeSolRing();
      const action: GameAction = {
        type: "ActivateAbility", data: { source_id: top.id, ability_index: 1 },
      };
      const base = makeState(top, plotEnablers());
      const gameState = {
        ...base,
        players: [{ ...base.players[0], graveyard: [], library: [top.id] }, base.players[1]],
      };
      useGameStore.setState({
        gameState, waitingFor: gameState.waiting_for,
        legalActions: [action], legalActionsByObject: { [top.id]: [action] },
        spellCosts: {}, dispatch, gameMode: "ai",
      });
      usePreferencesStore.setState({ confirmActivations });
      render(<ZoneViewer zone="library" playerId={0} onClose={vi.fn()} />);
      fireEvent.click(screen.getByTitle("Activate from Library: Sol Ring"));
      expect(dispatch).toHaveBeenCalledExactlyOnceWith(action);
      expect(useUiStore.getState().pendingAbilityChoice).toBeNull();
    });
  });
  it("offers a graveyard activated ability (Unearth) alongside casts", () => {
    const object = makeObject({ abilities: [] });
    const unearth: GameAction = {
      type: "ActivateAbility",
      data: { source_id: object.id, ability_index: 0 },
    };
    useGameStore.setState({
      legalActions: [unearth],
      legalActionsByObject: { [String(object.id)]: [unearth] },
    });

    render(<ZoneViewer zone="graveyard" playerId={0} onClose={vi.fn()} />);
    fireEvent.click(screen.getByTitle("Activate from Graveyard: Flame Jab"));

    expect(dispatch).toHaveBeenCalledWith(unearth);
  });

  it.each([
    { wait: "Priority", waitingFor: buildPriorityWaitingFor() },
    {
      wait: "Delve",
      waitingFor: buildManaPaymentWaitingFor({ data: { player: 0, convoke_mode: "Delve" } }),
    },
    { wait: "ordinary ManaPayment", waitingFor: buildManaPaymentWaitingFor() },
  ])("uses the graveyard action surface appropriate for $wait", ({ wait, waitingFor }) => {
    const object = buildGameObjectWithCoreTypes(["Artifact"], {
      id: 7,
      zone: "Graveyard",
      name: "Jack-o'-Lantern",
      abilities: [
        {
          kind: "Activated",
          description: "{1}, {T}, Sacrifice this artifact: Exile up to one target card from a graveyard. Draw a card.",
        },
        {
          kind: "Activated",
          description: "{1}, Exile this card from your graveyard: Add one mana of any color.",
          is_mana_ability: true,
          activation_zone: "Graveyard",
          effect: {
            type: "Mana",
            produced: {
              type: "AnyOneColor",
              count: { type: "Fixed", value: 1 },
              color_options: ["White", "Blue", "Black", "Red", "Green"],
            },
          },
        },
      ],
    });
    const mana: GameAction = {
      type: "ActivateAbility",
      data: { source_id: object.id, ability_index: 1 },
    };
    const delve: GameAction = {
      type: "TapForConvoke",
      data: { object_id: object.id, mana_type: "Colorless" },
    };
    useGameStore.setState({
      gameState: { ...makeState(object), waiting_for: waitingFor },
      waitingFor,
      legalActions: [],
      legalActionsByObject: { [object.id]: [wait === "Delve" ? delve : mana] },
    });
    const onClose = vi.fn();
    render(<ZoneViewer zone="graveyard" playerId={0} onClose={onClose} />);

    const title = "Activate from Graveyard: Jack-o'-Lantern";
    if (wait === "Priority") {
      fireEvent.click(screen.getByTitle(title));
      expect(dispatch).toHaveBeenCalledExactlyOnceWith(mana);
      expect(targetDispatch).not.toHaveBeenCalled();
      expect(onClose).toHaveBeenCalledTimes(1);
      return;
    }
    expect(screen.queryByTitle(title)).not.toBeInTheDocument();
    fireEvent.click(screen.getByLabelText("Jack-o'-Lantern"));
    expect(dispatch).not.toHaveBeenCalled();
    expect(onClose).not.toHaveBeenCalled();
    if (wait === "Delve") {
      expect(targetDispatch).toHaveBeenCalledExactlyOnceWith(delve);
    } else {
      expect(targetDispatch).not.toHaveBeenCalled();
    }
  });

  it("shows the owner's own top under a continuous look (Future Sight) and keeps it castable", () => {
    // Future Sight / Bolas's Citadel / Oracle of Mul Daya grant
    // `can_look_at_top_of_library` — a continuous static that exposes the OWNER's
    // top WITHOUT adding it to revealed_cards/private_look. The modal must still
    // show that top (and the engine-surfaced play action), mirroring the pile.
    const top = makeObject({
      id: 50,
      zone: "Library",
      name: "Future Sight Top",
      display_visible_to_viewer: true,
      keywords: [],
      base_keywords: [],
    });
    const buried = makeObject({ id: 51, zone: "Library", name: "Buried Secret" });
    const action = makeCastAction(top.id);
    const base = makeState(top);
    const gameState = {
      ...base,
      objects: buildObjectMap(top, buried),
      players: [
        {
          ...base.players[0],
          graveyard: [],
          library: [top.id, buried.id],
          can_look_at_top_of_library: true,
        },
        base.players[1],
      ],
    };

    useGameStore.setState({
      gameState,
      waitingFor: gameState.waiting_for,
      legalActions: [action],
      legalActionsByObject: { [String(top.id)]: [action] },
      spellCosts: {},
      dispatch,
      gameMode: "ai",
    });

    render(<ZoneViewer zone="library" playerId={0} onClose={vi.fn()} />);

    // Only the looked-at top renders; the buried card (real name, not visible to
    // the viewer) is omitted.
    expect(screen.getAllByTestId("card-image")).toHaveLength(1);
    expect(screen.getByLabelText("Future Sight Top")).toBeInTheDocument();
    expect(screen.queryByLabelText("Buried Secret")).not.toBeInTheDocument();

    // The engine-surfaced play-from-top action stays reachable through the modal.
    fireEvent.click(screen.getByLabelText("Future Sight Top"));
    expect(dispatch).toHaveBeenCalledTimes(1);
    expect(dispatch).toHaveBeenCalledWith(
      expect.objectContaining({ type: "CastSpell" }),
    );
  });

  it("shows an opponent's publicly-revealed library top with no castable affordance, hiding the rest", () => {
    // CR 701.20b: an opponent's library top revealed to all players (their own
    // Oracle of Mul Daya / a public RevealTop) is visible to this viewer via
    // `revealed_cards`, but the viewer has NO play permission — legalActionsByObject
    // is empty and clicking is inert. The rest of the opponent's library is NOT
    // in revealed_cards, so it must not leak even though raw state carries names.
    const revealed = makeObject({
      id: 40,
      owner: 1,
      controller: 1,
      zone: "Library",
      name: "Courser of Kruphix",
      display_visible_to_viewer: true,
      keywords: [],
      base_keywords: [],
    });
    const unrevealed = makeObject({
      id: 41,
      owner: 1,
      controller: 1,
      zone: "Library",
      name: "Lightning Bolt",
    });
    const base = makeState(revealed);
    const gameState = {
      ...base,
      objects: buildObjectMap(revealed, unrevealed),
      players: [
        { ...base.players[0], graveyard: [] },
        { ...base.players[1], graveyard: [], library: [revealed.id, unrevealed.id] },
      ],
    };

    useGameStore.setState({
      gameState,
      waitingFor: gameState.waiting_for,
      legalActions: [],
      legalActionsByObject: {},
      spellCosts: {},
      dispatch,
      gameMode: "ai",
    });

    render(<ZoneViewer zone="library" playerId={1} onClose={vi.fn()} />);

    // Only the publicly-revealed card shows; the unrevealed opponent card (real
    // name in raw state) is filtered out — no leak.
    expect(screen.getAllByTestId("card-image")).toHaveLength(1);
    expect(screen.getByLabelText("Courser of Kruphix")).toBeInTheDocument();
    expect(screen.queryByLabelText("Lightning Bolt")).not.toBeInTheDocument();

    // No play permission → clicking the revealed opponent card is inert.
    fireEvent.click(screen.getByLabelText("Courser of Kruphix"));
    expect(dispatch).not.toHaveBeenCalled();
  });

  it("dispatches a CastSpell for an opponent-owned exiled card the viewer may play", () => {
    // Hostage Taker / Gonti / Thief of Sanity: the card is owned by the
    // opponent (player 1) and sits in their exile pile, but the engine granted
    // the viewer (player 0) permission to play it — surfaced as a CastSpell in
    // legalActionsByObject. The viewer must honor the engine's authority even
    // though the pile is not the viewer's own. Regression guard for the removed
    // client-side `isMyZone` ownership gate.
    const object = makeObject({
      id: 9,
      owner: 1,
      controller: 1,
      zone: "Exile",
      name: "Gonti, Lord of Luxury",
      keywords: [],
      base_keywords: [],
    });
    const action = makeCastAction(object.id);
    const base = makeState(object);
    const gameState = {
      ...base,
      objects: buildObjectMap(object),
      exile: [object.id],
      players: [
        { ...base.players[0], graveyard: [] },
        { ...base.players[1], graveyard: [] },
      ],
    };

    useGameStore.setState({
      gameState,
      waitingFor: gameState.waiting_for,
      legalActions: [action],
      legalActionsByObject: { [String(object.id)]: [action] },
      spellCosts: {},
      dispatch,
      gameMode: "ai",
    });

    render(<ZoneViewer zone="exile" playerId={1} onClose={vi.fn()} />);
    fireEvent.click(screen.getByTestId("card-image"));

    expect(dispatch).toHaveBeenCalledTimes(1);
    expect(dispatch).toHaveBeenCalledWith(
      expect.objectContaining({ type: "CastSpell" }),
    );
  });

  it("shows an engine-provided time-counter count on a visible exiled card", () => {
    const exiled = makeObject({ zone: "Exile", name: "Rift Bolt" });
    const base = makeState(exiled);
    const gameState = {
      ...base,
      objects: buildObjectMap(exiled),
      players: base.players.map((player) => ({ ...player, graveyard: [] })),
      exile: [exiled.id],
      derived: {
        counter_display: {
          [String(exiled.id)]: { pills: [{ counter: "time", count: 3 }] },
        },
      },
    };
    useGameStore.setState({
      gameState,
      waitingFor: gameState.waiting_for,
      legalActions: [],
      legalActionsByObject: {},
      spellCosts: {},
      dispatch,
      gameMode: "ai",
    });

    render(<ZoneViewer zone="exile" playerId={0} onClose={vi.fn()} />);

    expect(screen.getByLabelText("3")).toBeInTheDocument();
  });

  it("does not expose a time-counter badge for a face-down exiled card", () => {
    const hidden = makeObject({
      zone: "Exile",
      name: "Secret Suspend Card",
      face_down: true,
    });
    const base = makeState(hidden);
    const gameState = {
      ...base,
      objects: buildObjectMap(hidden),
      players: base.players.map((player) => ({ ...player, graveyard: [] })),
      exile: [hidden.id],
      derived: {
        counter_display: {
          [String(hidden.id)]: { pills: [{ counter: "time", count: 3 }] },
        },
      },
    };
    useGameStore.setState({
      gameState,
      waitingFor: gameState.waiting_for,
      legalActions: [],
      legalActionsByObject: {},
      spellCosts: {},
      dispatch,
      gameMode: "ai",
    });

    render(<ZoneViewer zone="exile" playerId={0} onClose={vi.fn()} />);

    expect(screen.getByLabelText("Face-down card")).toBeInTheDocument();
    expect(screen.queryByLabelText("Secret Suspend Card")).not.toBeInTheDocument();
    expect(screen.queryByLabelText("3")).not.toBeInTheDocument();
  });

  it("renders a time counter without labeling a non-Suspend card as suspended", () => {
    const exiled = makeObject({
      zone: "Exile",
      name: "Timebug",
      keywords: [],
      base_keywords: [],
    });
    const base = makeState(exiled);
    const gameState = {
      ...base,
      objects: buildObjectMap(exiled),
      players: base.players.map((player) => ({ ...player, graveyard: [] })),
      exile: [exiled.id],
      derived: {
        counter_display: {
          [String(exiled.id)]: { pills: [{ counter: "time", count: 2 }] },
        },
      },
    };
    useGameStore.setState({
      gameState,
      waitingFor: gameState.waiting_for,
      legalActions: [],
      legalActionsByObject: {},
      spellCosts: {},
      dispatch,
      gameMode: "ai",
    });

    render(<ZoneViewer zone="exile" playerId={0} onClose={vi.fn()} />);

    expect(screen.getByLabelText("2")).toBeInTheDocument();
    expect(screen.queryByText(/suspend/i)).not.toBeInTheDocument();
  });

  describe("delve from a shared graveyard", () => {
    const delveTap: GameAction = {
      type: "TapForConvoke",
      data: { object_id: 7, mana_type: "Colorless" },
    };

    function seatOneDelving({ withAction }: { withAction: boolean }) {
      const object = makeObject();
      const gameState = buildGameState({
        active_player: 1,
        priority_player: 1,
        players: buildPlayers([{ id: 0, graveyard: [object.id] }, { id: 1 }]),
        objects: buildObjectMap(object),
        battlefield: [],
        exile: [],
        stack: [],
        waiting_for: buildManaPaymentWaitingFor({
          data: { player: 1, convoke_mode: "Delve" },
        }),
        derived: { shared_piles: { library: 0, graveyard: 0 } },
      });
      useGameStore.setState({
        gameState,
        waitingFor: gameState.waiting_for,
        legalActions: withAction ? [delveTap] : [],
        legalActionsByObject: withAction ? { "7": [delveTap] } : {},
        gameMode: "online",
      });
      useMultiplayerStore.setState({ activePlayerId: 1 });
    }

    afterEach(() => {
      useMultiplayerStore.setState({ activePlayerId: null });
    });

    it("offers the engine's delve action to the seat that is not the holder", () => {
      seatOneDelving({ withAction: true });
      render(<ZoneViewer zone="graveyard" playerId={0} onClose={vi.fn()} />);

      fireEvent.click(screen.getByTestId("card-image"));

      expect(targetDispatch).toHaveBeenCalledWith(delveTap);
    });

    it("rings the graveyard card while its delve chooser is open (Flame Jab)", () => {
      seatOneDelving({ withAction: true });
      render(<ZoneViewer zone="graveyard" playerId={0} onClose={vi.fn()} />);
      const ring = () => document.querySelector('[data-ability-choice-ring="true"]');
      expect(ring()).toBeNull();

      act(() => useUiStore.getState().setPendingAbilityChoice({ objectId: 7, actions: [delveTap] }));
      expect(ring()).toHaveClass("shadow-[0_0_0_2px_#67e8f9,0_0_14px_4px_rgba(103,232,249,0.55)]");
      expect(document.querySelector('[data-object-id="7"]')).toContainElement(ring() as HTMLElement);

      act(() => useUiStore.getState().setPendingAbilityChoice(null));
      expect(ring()).toBeNull();
    });

    it("offers nothing for a card the engine reports no delve action for", () => {
      seatOneDelving({ withAction: false });
      render(<ZoneViewer zone="graveyard" playerId={0} onClose={vi.fn()} />);

      expect(screen.getByTestId("card-image")).toBeInTheDocument();
      fireEvent.click(screen.getByTestId("card-image"));

      expect(targetDispatch).not.toHaveBeenCalled();
    });
  });
});

describe("ZoneViewer legal-target mark", () => {
  const classes = (value: string) => value.split(" ");
  const bear = buildGameObjectWithCoreTypes(["Creature"], {
    id: 20, card_id: 200, zone: "Graveyard", name: "Runeclaw Bear",
    mana_cost: { type: "Cost", shards: ["Green"], generic: 1 },
    power: 2, toughness: 2, base_power: 2, base_toughness: 2,
    color: ["Green"], base_color: ["Green"], entered_battlefield_turn: null,
  });
  const bolt = buildGameObjectWithCoreTypes(["Instant"], {
    id: 21, card_id: 210, zone: "Graveyard", name: "Lightning Bolt",
    mana_cost: { type: "Cost", shards: ["Red"], generic: 0 },
    color: ["Red"], base_color: ["Red"], entered_battlefield_turn: null,
  });

  function seat(waitingFor: WaitingFor, legalActionsByObject: Record<string, GameAction[]> = {}) {
    const gameState = buildGameState({
      active_player: 0,
      priority_player: 0,
      players: buildPlayers([{ id: 0, graveyard: [bear.id, bolt.id] }, { id: 1 }]),
      objects: buildObjectMap(bear, bolt),
      battlefield: [],
      exile: [],
      stack: [],
      waiting_for: waitingFor,
    });
    useGameStore.setState({
      gameState, waitingFor, legalActions: Object.values(legalActionsByObject).flat(), legalActionsByObject,
      spellCosts: {}, gameMode: "ai",
    });
  }
  /** Raise Dead: "Return target creature card from your graveyard to your hand." */
  const raiseDead = (...ids: number[]) => {
    const legal = ids.map((id) => ({ Object: id }));
    return buildTargetSelectionWaitingFor({
      data: {
        player: 0,
        pending_cast: buildPendingCast(),
        target_slots: [buildTargetSelectionSlot({ legal_targets: legal })],
        selection: buildTargetSelectionProgress({ current_legal_targets: legal }),
      },
    });
  };
  // The viewer renders in a portal on document.body, outside the render container.
  const card = (id: number) => document.body.querySelector<HTMLElement>(`[role=dialog] [data-object-id="${id}"]`)!;

  afterEach(() => {
    cleanup();
  });

  it("rings a legal card in the battlefield's lime and leaves an illegal one unmarked", () => {
    seat(raiseDead(bear.id));
    render(<ZoneViewer zone="graveyard" playerId={0} onClose={vi.fn()} />);

    expect(card(bear.id)).toHaveClass(...classes(TARGET_MARK));
    expect(card(bear.id)).not.toHaveClass("ring-amber-400/60");
    expect(card(bolt.id)).not.toHaveClass("ring-lime-300");
    expect(card(bolt.id)).not.toHaveClass("ring-4");
  });

  it("keeps main's cyan ring for a Delve card (CR 702.66), not the target ring", () => {
    const delve: GameAction = { type: "TapForConvoke", data: { object_id: bear.id, mana_type: "Colorless" } };
    seat(buildManaPaymentWaitingFor({ data: { player: 0, convoke_mode: "Delve" } }), { [String(bear.id)]: [delve] });
    render(<ZoneViewer zone="graveyard" playerId={0} onClose={vi.fn()} />);

    expect(card(bear.id)).toHaveClass("ring-2", "ring-cyan-400");
    expect(card(bear.id)).not.toHaveClass("ring-lime-300");
  });

  it("keeps main's purple playable overlay on a castable card, not the target ring", () => {
    const cast: GameAction = { type: "CastSpell", data: { object_id: bolt.id, card_id: bolt.card_id, targets: [] } };
    seat(buildPriorityWaitingFor(), { [String(bolt.id)]: [cast] });
    render(<ZoneViewer zone="graveyard" playerId={0} onClose={vi.fn()} />);

    expect(card(bolt.id).querySelector(".ring-purple-400\\/70")).not.toBeNull();
    expect(card(bolt.id)).not.toHaveClass("ring-lime-300");
  });
});

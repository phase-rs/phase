import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { CardPrinting, GameObject, StackEntryDisplay } from "../../../adapter/types.ts";
import type { OwnerImageFace } from "../../../hooks/useCardImage.ts";
import { useCardImage } from "../../../hooks/useCardImage.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { buildCommanderGameObject, buildGameObject, buildObjectMap } from "../../../test/factories/gameObjectFactory.ts";
import { buildGameState, buildPlayers, buildStackEntry } from "../../../test/factories/gameStateFactory.ts";
import { StackEntry } from "../../stack/StackEntry.tsx";
import { CommandDock } from "../CommandDock.tsx";
import { BossCardZone, CommanderCardZone, ConspiracyCardZone } from "../CommanderCardZone.tsx";
import { CommandZone } from "../CommandZone.tsx";

const imageMock = vi.hoisted(() => ({
  mode: "compact" as "compact" | "inline",
  results: new Map<string, {
    src: string | null;
    isLoading: boolean;
    isRotated: boolean;
    isFlip: boolean;
    rungs?: { small: string; normal: string };
    advanceFailedSource?: (src: string) => void;
    ownerFace?: OwnerImageFace;
  }>(),
}));

vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardImage: vi.fn((name: string) => imageMock.results.get(name) ?? {
    src: null,
    isLoading: false,
    isRotated: false,
    isFlip: false,
  }),
}));

vi.mock("../../../hooks/useResolvedCommandZoneDisplay.ts", () => ({
  useResolvedCommandZoneDisplay: () => imageMock.mode,
}));

vi.mock("../../../hooks/usePlayerId.ts", async (importOriginal) => {
  // Spread the real module (the command zone's glow pause reads the real
  // semantic-actor helper) so pure helpers added later (e.g.
  // resolveDeclareAttackersOwner, consumed by the attacker controls) keep
  // working; only the seat/authorization reads stay mocked.
  const actual = await importOriginal<typeof import("../../../hooks/usePlayerId.ts")>();
  return {
    ...actual,
    getPlayerId: () => 0,
    useCanActForWaitingState: () => true,
    usePlayerId: () => 0,
    usePerspectivePlayerId: () => 0,
  };
});

vi.mock("../../../hooks/useIsMobile.ts", () => ({ useIsMobile: () => false }));
vi.mock("../../../hooks/useIsCompactHeight.ts", () => ({ useIsCompactHeight: () => false }));
vi.mock("../../../hooks/useSeatColor.ts", () => ({ useSeatColor: () => "#fff" }));
vi.mock("../../../hooks/useCardHover.ts", () => ({
  useCardHover: () => ({ handlers: {}, firedRef: { current: false } }),
}));

function seed(objects: GameObject[], options: { commandZone?: number[]; stack?: unknown[] } = {}) {
  const gameState = buildGameState({
    objects: buildObjectMap(...objects),
    players: buildPlayers([0, 1]),
    command_zone: options.commandZone ?? [],
    stack: (options.stack ?? []) as never,
  });
  act(() => {
    useGameStore.setState({
      gameState,
      waitingFor: gameState.waiting_for,
      legalActions: [],
      legalActionsByObject: {},
      spellCosts: {},
    });
  });
}

function installedResult(prefix: string, advanceFailedSource = vi.fn()) {
  return {
    src: `${prefix}-normal.png`,
    isLoading: false,
    isRotated: false,
    isFlip: false,
    rungs: { small: `${prefix}-small.png`, normal: `${prefix}-normal.png` },
    advanceFailedSource,
  };
}

beforeEach(() => {
  imageMock.mode = "compact";
  imageMock.results.clear();
});

afterEach(() => {
  cleanup();
  useGameStore.getState().reset();
  vi.clearAllMocks();
});

describe("visual-pack stack and command surfaces", () => {
  it("binds a live stack source to its current face and advances the exact normal rung", () => {
    const advance = vi.fn();
    const source = buildGameObject({
      id: 42,
      card_id: 42,
      zone: "Stack",
      name: "Current DFC Face",
      transformed: true,
      printed_ref: { oracle_id: "dfc-oracle", face_name: "Current DFC Face" },
    });
    const entry = buildStackEntry({
      id: 77,
      source_id: source.id,
      controller: 0,
      kind: {
        type: "Spell",
        data: { card_id: source.card_id, actual_mana_spent: 0 },
      },
    });
    seed([source], { stack: [entry] });
    imageMock.results.set(source.name, installedResult("stack", advance));

    const { rerender } = render(
      <StackEntry
        entry={entry}
        index={0}
        isTop
        cardSize={{ width: 120, height: 168 }}
      />,
    );
    expect(vi.mocked(useCardImage)).toHaveBeenCalledWith(
      source.name,
      expect.objectContaining({
        faceIndex: 1,
        oracleId: "dfc-oracle",
        faceName: "Current DFC Face",
      }),
    );
    const image = screen.getByAltText(source.name);
    expect(image).toHaveAttribute("srcset", "stack-small.png 146w, stack-normal.png 488w");
    fireEvent.error(image);
    expect(advance).toHaveBeenCalledWith("stack-normal.png");

    imageMock.results.set(source.name, installedResult("stack-next"));
    rerender(
      <StackEntry
        entry={entry}
        index={0}
        isTop
        cardSize={{ width: 120, height: 168 }}
      />,
    );
    expect(screen.getByAltText(source.name)).toHaveAttribute("src", "stack-next-normal.png");

    imageMock.results.set(source.name, {
      src: null,
      isLoading: false,
      isRotated: false,
      isFlip: false,
    });
    rerender(
      <StackEntry
        entry={entry}
        index={0}
        isTop
        cardSize={{ width: 120, height: 168 }}
      />,
    );
    expect(screen.getByRole("img", { name: source.name })).toHaveTextContent(source.name);
  });

  it("uses only the captured token identity for a detached stack source", () => {
    const entry = buildStackEntry({
      id: 78,
      source_id: 900,
      controller: 0,
      kind: {
        type: "TriggeredAbility",
        data: {
          source_id: 900,
          source_name: "Detached Servo",
          ability: { targets: [] },
        },
      },
    });
    const details: StackEntryDisplay = {
      source_name: "Detached Servo",
      kind_label: "Triggered",
      token_image_ref: {
        scryfall_id: "detached-printing",
        scryfall_oracle_id: "detached-oracle",
        face_name: "Servo",
        preset_id: "servo-preset",
      },
    };
    seed([], { stack: [entry] });
    imageMock.results.set("Detached Servo", installedResult("detached"));

    render(
      <StackEntry
        entry={entry}
        details={details}
        index={0}
        isTop
        cardSize={{ width: 120, height: 168 }}
      />,
    );
    expect(vi.mocked(useCardImage)).toHaveBeenCalledWith(
      "Detached Servo",
      expect.objectContaining({
        isToken: true,
        tokenImageRef: expect.objectContaining({ scryfall_id: "detached-printing" }),
        oracleId: undefined,
      }),
    );
  });

  it("keeps compact and full commander requests on the same complete identity", () => {
    const advance = vi.fn();
    const commander = buildCommanderGameObject({
      name: "Commander Current Face",
      transformed: true,
      printed_ref: { oracle_id: "commander-oracle", face_name: "Commander Current Face" },
    });
    seed([commander], { commandZone: [commander.id] });
    imageMock.results.set(commander.name, installedResult("commander", advance));

    const { rerender } = render(<CommandDock playerId={0} isMirrored={false} />);
    const compact = screen.getByAltText(commander.name);
    expect(compact).toHaveAttribute(
      "srcset",
      "commander-small.png 146w, commander-normal.png 488w",
    );
    fireEvent.error(compact);
    expect(advance).toHaveBeenCalledWith("commander-normal.png");
    expect(vi.mocked(useCardImage)).toHaveBeenCalledWith(
      commander.name,
      expect.objectContaining({
        faceIndex: 1,
        oracleId: "commander-oracle",
        faceName: "Commander Current Face",
      }),
    );

    imageMock.results.set(commander.name, {
      src: null,
      isLoading: false,
      isRotated: false,
      isFlip: false,
    });
    rerender(<CommandDock playerId={0} isMirrored={false} />);
    expect(screen.getByRole("img", { name: commander.name })).toHaveTextContent(
      commander.name,
    );

    cleanup();
    vi.mocked(useCardImage).mockClear();
    advance.mockClear();
    imageMock.results.set(commander.name, installedResult("commander", advance));
    const { rerender: rerenderFull } = render(<CommanderCardZone playerId={0} />);
    const full = screen.getByAltText(commander.name);
    expect(full).toHaveAttribute(
      "srcset",
      "commander-small.png 146w, commander-normal.png 488w",
    );
    expect(vi.mocked(useCardImage)).toHaveBeenCalledWith(
      commander.name,
      expect.objectContaining({
        faceIndex: 1,
        oracleId: "commander-oracle",
        faceName: "Commander Current Face",
      }),
    );
    fireEvent.error(full);
    expect(advance).toHaveBeenCalledWith("commander-normal.png");

    imageMock.results.set(commander.name, installedResult("commander-next"));
    rerenderFull(<CommanderCardZone playerId={0} />);
    expect(screen.getByAltText(commander.name)).toHaveAttribute(
      "src",
      "commander-next-normal.png",
    );

    imageMock.results.set(commander.name, {
      src: null,
      isLoading: false,
      isRotated: false,
      isFlip: false,
    });
    rerenderFull(<CommanderCardZone playerId={0} />);
    expect(screen.getByRole("img", { name: commander.name })).toHaveTextContent(
      commander.name,
    );
  });

  it("keeps emblem source provenance on an art crop without a normal ladder", () => {
    const advance = vi.fn();
    const emblem = buildGameObject({
      id: 700,
      zone: "Command",
      owner: 0,
      controller: 0,
      name: "Emblem",
      is_emblem: true,
      emblem_source: {
        name: "Source Walker",
        printed_ref: { oracle_id: "walker-oracle", face_name: "Source Walker" },
      },
      static_definitions: [{ description: "You have no maximum hand size." }],
    });
    seed([emblem], { commandZone: [emblem.id] });
    imageMock.results.set("Source Walker", {
      ...installedResult("emblem", advance),
      rungs: undefined,
    });

    render(<CommandZone playerId={0} />);
    expect(vi.mocked(useCardImage)).toHaveBeenCalledWith(
      "Source Walker",
      expect.objectContaining({
        size: "art_crop",
        oracleId: "walker-oracle",
        faceName: "Source Walker",
      }),
    );
    const image = screen.getByAltText("Source Walker");
    expect(image).not.toHaveAttribute("srcset");
    fireEvent.error(image);
    expect(advance).toHaveBeenCalledWith("emblem-normal.png");
  });
});

it("checks each stack, dock, and command image independently before showing its foil", () => {
  function project(
    object: GameObject, id: string, oracle: string, set_code: string, collector_number: string,
    resolved_finish: CardPrinting["resolved_finish"], rung: "normal" | "art_crop" = "normal", query?: string,
  ) {
    const printing = { set_code, collector_number, resolved_finish };
    const printed_ref = { oracle_id: oracle, face_name: object.name };
    const src = `https://cards.scryfall.io/${rung}/front/${id[0]}/${id[1]}/${id}.jpg${query ? `?${query}` : ""}`;
    imageMock.results.set(object.name, {
      src, isLoading: false, isRotated: false, isFlip: false,
      ownerFace: { oracleId: oracle, printingId: id, printing, faceIndex: 0, generation: id, source: { kind: "remote", src } },
    });
    return { ...object, printing, printed_ref };
  }
  const witness = project(buildGameObject({ id: 41, name: "Eternal Witness", zone: "Stack" }),
    "39704000-65d3-4d39-849e-a3b617376bbc", "30b24e8e-3b0e-4d8e-90f3-f66eb7c1858c",
    "cmm", "286", { foil: "standard" }, "normal", "1783915632");
  const commander = project(buildCommanderGameObject({ id: 42, name: "Squall, SeeD Mercenary" }),
    "51df7137-8bfc-4140-b436-88834bd78b73", "e2348e0e-eeca-47b5-9417-bf4470ec29bb",
    "fin", "547", { foil: "surge" }, "normal", "1783906439");
  const conspiracy = project(buildGameObject({ id: 43, name: "Advantageous Proclamation", zone: "Command", is_conspiracy: true }),
    "f8c37fe8-43b3-454e-a70b-5b0d0f396a33", "86373537-7424-416a-8d89-cc38f6538458",
    "cns", "1", { foil: "standard" });
  // The native Boss pool is nonfoil. A projected treatment here exercises
  // the shared renderer when a newer source supplies a finished Boss.
  const boss = project(buildGameObject({ id: 44, name: "Krang, Dimension X Overlord", zone: "Command" }),
    "8742baf6-2bf9-48ac-af68-6427704b3593", "d63579be-52d9-469d-8976-60c16b73bc93",
    "tmc", "8", "etched");
  const garruk = project(buildGameObject({ id: 45, name: "Garruk, Cursed Huntsman" }),
    "abef512f-8f1d-4257-b16f-c0eed58670ec", "e0cef79c-ad47-4cbc-9d73-a913e487ccb7",
    "eld", "191", { foil: "standard" }, "art_crop", "1783932597");
  const emblem = buildGameObject({
    id: 46, zone: "Command", name: "Emblem", is_emblem: true,
    emblem_source: { name: garruk.name, printing: garruk.printing, printed_ref: garruk.printed_ref },
    static_definitions: [{ description: "Creatures you control get +3/+3 and have trample." }],
  });
  const entry = buildStackEntry({
    id: 47, source_id: witness.id, controller: 0,
    kind: { type: "Spell", data: { card_id: witness.card_id, actual_mana_spent: 0 } },
  });
  seed([witness, commander, conspiracy, boss, emblem], { stack: [entry], commandZone: [42, 43, 44, 46] });
  const state = useGameStore.getState().gameState!;
  useGameStore.setState({
    gameState: { ...state, derived: { ...state.derived, horde: { horde_seat_ids: [0], hero_player_ids: [1], deployed_boss_ids: [44] } } },
  });
  const complete = (name: string, expected: string | null) => {
    const node = screen.getByAltText(name);
    const src = imageMock.results.get(name)!.src!;
    expect(node).toHaveAttribute("src", src);
    expect(node.nextElementSibling?.hasAttribute("data-card-foil") ?? false).toBe(false);
    Object.defineProperties(node, {
      decode: { value: undefined }, currentSrc: { value: src }, complete: { value: true },
      naturalWidth: { value: 488 }, naturalHeight: { value: 680 },
    });
    fireEvent.load(node);
    expect(node.nextElementSibling?.getAttribute("data-card-foil") ?? null).toBe(expected);
  };
  const dock = render(<CommandDock playerId={0} isMirrored={false} />);
  complete(commander.name, "surge");
  dock.unmount();

  const surfaces = () => (
    <>
      <StackEntry entry={entry} index={0} isTop cardSize={{ width: 120, height: 168 }} />
      <CommanderCardZone playerId={0} />
      <ConspiracyCardZone playerId={0} />
      <BossCardZone playerId={0} />
      <CommandZone playerId={0} />
    </>
  );
  const { container, rerender } = render(surfaces());
  complete(witness.name, "standard");
  complete(commander.name, "surge");
  complete(conspiracy.name, "standard");
  complete(boss.name, "etched");
  complete(garruk.name, "standard");
  for (const result of imageMock.results.values()) result.ownerFace = undefined;
  act(() => {
    const current = useGameStore.getState().gameState!;
    useGameStore.setState({
      gameState: { ...current, objects: Object.fromEntries(Object.entries(current.objects).map(([id, object]) => [
        id, { ...object, printing: null, ...(object.emblem_source ? { emblem_source: { ...object.emblem_source, printing: null } } : {}) },
      ])) },
    });
  });
  rerender(surfaces());
  expect(container.querySelector("[data-card-foil]")).toBeNull();
});

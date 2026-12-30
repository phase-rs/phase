import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import type { GameObject, LayoutKind, StackEntry as StackEntryType } from "../../../adapter/types.ts";
import { LONG_PRESS_DELAY_MS } from "../../../hooks/useLongPress.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import { buildGameObject, buildObjectMap } from "../../../test/factories/gameObjectFactory.ts";
import { buildGameState, buildStackEntry } from "../../../test/factories/gameStateFactory.ts";
import { GameLogPanel } from "../../log/GameLogPanel.tsx";
import { StackEntry } from "../../stack/StackEntry.tsx";
import { ArtCropCard } from "../ArtCropCard.tsx";
import { GameCardPreview } from "../GameCardPreview.tsx";

// The image names the face it was asked for, so a title over the wrong face's art fails.
vi.mock("../../../services/scryfall.ts", async (importOriginal) => {
  const asset = (face: string) => ({
    src: `https://img.example/${encodeURIComponent(face)}.jpg`,
    isRotated: false,
    semantic: { oracleId: "o", faceIndex: 0, alias: "a" },
  });
  return {
    ...(await importOriginal<typeof import("../../../services/scryfall.ts")>()),
    fetchCardImageAssetByOracleId: async (_oracleId: string, faceName: string) => asset(faceName),
    fetchCardImageAsset: async (name: string, faceIndex: number) => asset(`${name}#${faceIndex}`),
    loadScryfallData: async () => null,
  };
});
vi.mock("../../../hooks/useEngineCardData.ts", async (importOriginal) => ({
  ...(await importOriginal<object>()),
  useEngineCardData: () => null,
  useCardParseDetails: () => null,
  useCardRulings: () => [],
}));

const ORACLE_ID = "c0957e5e-c71b-439c-931c-9f55d2f76ace";
const FABLE = "Fable of the Mirror-Breaker";
const REFLECTION = "Reflection of Kiki-Jiki";
const ID = 101;

function twoFaced(up: string, other: string, layout: LayoutKind = "Transform", overrides: Partial<GameObject> = {}): GameObject {
  return buildGameObject({
    id: ID,
    zone: "Battlefield",
    name: up,
    printed_ref: { oracle_id: ORACLE_ID, face_name: up },
    back_face: {
      name: other,
      power: null,
      toughness: null,
      card_types: { supertypes: [], core_types: ["Enchantment"], subtypes: [] },
      mana_cost: { type: "NoCost" },
      keywords: [],
      abilities: [],
      color: [],
      printed_ref: { oracle_id: ORACLE_ID, face_name: other },
      layout_kind: layout,
    },
    ...overrides,
  });
}
const fable = () => twoFaced(FABLE, REFLECTION);
const reflection = () => twoFaced(REFLECTION, FABLE, "Transform", { transformed: true });

function show(object: GameObject) {
  act(() => useGameStore.setState({
    gameState: buildGameState({ objects: buildObjectMap(object), battlefield: [object.id] }),
    spellCosts: {},
  }));
}

function faces(root: ParentNode | null) {
  return [...(root?.querySelectorAll("img") ?? [])].map((image) => [
    image.getAttribute("alt"),
    decodeURIComponent(image.getAttribute("src")?.match(/([^/]+)\.jpg/)?.[1] ?? ""),
  ]);
}
const previewFaces = () => faces(document.querySelector("[data-card-preview]"));
const expectPreview = (face: string, art = face) => waitFor(() => expect(previewFaces()).toEqual([[face, art]]));

const chapterTwo: StackEntryType = buildStackEntry({
  id: 900,
  source_id: ID,
  kind: {
    type: "TriggeredAbility",
    data: { source_id: ID, source_name: FABLE, ability: { targets: [] }, description: "Chapter 2" },
  },
} as never);
const chapterDetails = { source_name: FABLE, kind_label: "Triggered ability", targets: [] };

function renderChapter() {
  return render(
    <>
      <StackEntry entry={chapterTwo} details={chapterDetails} index={0} isTop cardSize={{ width: 100, height: 140 }} />
      <GameCardPreview />
    </>,
  );
}
const stackCard = () => document.querySelector<HTMLElement>('[data-stack-entry="900"]')!;

function clickLogged(name: string) {
  useGameStore.setState({
    logHistory: [{
      seq: 0, turn: 1, phase: "PreCombatMain", category: "Zone",
      segments: [{ type: "CardName", value: { object_id: ID, name } }],
      presentation: { importance: "Essential", tone: "Informational", boundary: "None", visibility: "Public" },
    }],
  });
  render(<><GameLogPanel /><GameCardPreview /></>);
  fireEvent.click(screen.getByRole("button", { name }));
}

function previewNamed(name: string) {
  render(<GameCardPreview />);
  act(() => useUiStore.getState().inspectObjectSticky(ID, name));
}

afterEach(() => {
  cleanup();
  act(() => useUiStore.getState().dismissPreview());
  useGameStore.setState({ gameState: null, logHistory: [] });
  usePreferencesStore.setState({ cardPreviewMode: "follow" });
});

describe("a preview shows the face its surface names", () => {
  it.each([[fable, REFLECTION], [reflection, FABLE]])("DFC badge previews the face that is not up", async (build, other) => {
    const object = build();
    show(object);
    render(<><ArtCropCard objectId={ID} /><GameCardPreview /></>);

    fireEvent.mouseEnter(await screen.findByRole("button", { name: /dfc/i }));
    await expectPreview(other);

    fireEvent.mouseLeave(screen.getByRole("button", { name: /dfc/i }));
    await expectPreview(object.name);
  });

  it("log link previews the logged face after the permanent transformed", async () => {
    show(reflection());
    clickLogged(FABLE);
    await expectPreview(FABLE);
  });

  it("log link previews the logged half of a modal double-faced card", async () => {
    show(twoFaced("Bala Ged Sanctuary", "Bala Ged Recovery", "Modal"));
    clickLogged("Bala Ged Recovery");
    await expectPreview("Bala Ged Recovery");
  });

  it("log link for the face now up previews that face", async () => {
    show(reflection());
    clickLogged(REFLECTION);
    await expectPreview(REFLECTION);
  });

  it("a chapter ability keeps its Saga's art and preview after the source transformed", async () => {
    show(reflection());
    renderChapter();
    await waitFor(() => expect(faces(stackCard())).toEqual([[FABLE, FABLE]]));

    fireEvent.click(stackCard());
    await expectPreview(FABLE);
  });

  it("a long press on a chapter ability previews its Saga after the source transformed", async () => {
    show(reflection());
    renderChapter();
    vi.useFakeTimers();
    try {
      fireEvent.pointerDown(stackCard(), { button: 0, isPrimary: true, pointerId: 1, pointerType: "touch" });
      act(() => vi.advanceTimersByTime(LONG_PRESS_DELAY_MS));
    } finally {
      vi.useRealTimers();
    }
    await expectPreview(FABLE);
  });

  it("an open chapter preview stays on the Saga when the source transforms under it", async () => {
    show(fable());
    renderChapter();
    fireEvent.click(stackCard());
    await expectPreview(FABLE);

    show(reflection());

    await waitFor(() => expect(faces(stackCard())).toEqual([[FABLE, FABLE]]));
    await expectPreview(FABLE);
  });

  it("an open permanent preview follows the permanent when it transforms", async () => {
    show(fable());
    render(<GameCardPreview />);
    act(() => useUiStore.getState().inspectObject(ID));
    await expectPreview(FABLE);

    show(reflection());

    await expectPreview(REFLECTION);
  });

  it.each([
    ["is released", () => fireEvent.keyUp(window, { key: "Control" })],
    ["leaves the window with Ctrl+Tab", () => fireEvent.blur(window)],
  ])("Ctrl switches a named face to the one now up until it %s", async (_how, letGo) => {
    show(reflection());
    clickLogged(FABLE);
    await expectPreview(FABLE);
    expect(screen.getByText("Hold Ctrl for back face")).toBeInTheDocument();

    fireEvent.keyDown(window, { key: "Control" });
    await expectPreview(REFLECTION);
    letGo();
    await expectPreview(FABLE);
  });
});

describe("a name that is not another printed face changes nothing", () => {
  it.each<[string, GameObject, string]>([
    ["a flip card's lower half", twoFaced("Akki Lavarunner", "Tok-Tok, Volcano Born", "Flip"), "Tok-Tok, Volcano Born"],
    ["an adventure half", twoFaced("Bonecrusher Giant", "Stomp", "Adventure"), "Stomp"],
    ["a split half", twoFaced("Fire", "Ice", "Split"), "Ice"],
    ["a token back without its own printing", {
      ...twoFaced("Incubator", "Phyrexian Token"),
      printed_ref: null,
      back_face: { ...twoFaced("Incubator", "Phyrexian Token").back_face!, printed_ref: null, layout_kind: null },
    }, "Phyrexian Token"],
  ])("%s", async (_label, object, logged) => {
    show(object);
    clickLogged(logged);
    const art = object.printed_ref ? object.name : `${object.name}#0`;
    await waitFor(() => expect(previewFaces()).toEqual([[object.name, art]]));
  });

  it("a chapter ability never draws the stored face of a source that is now face down", async () => {
    show(twoFaced("", FABLE, "Transform", { face_down: true, printed_ref: null }));
    renderChapter();
    await waitFor(() => expect(faces(stackCard()).map(([, art]) => art)).not.toContain(""));
    expect(faces(stackCard())).not.toContainEqual([FABLE, FABLE]);
  });

  it("an unrelated name", async () => {
    show(fable());
    previewNamed("Pithing Needle");
    await expectPreview(FABLE);
  });

  it("a face-down permanent keeps its hidden face hidden", async () => {
    show({ ...twoFaced("", FABLE), face_down: true, printed_ref: null });
    previewNamed(FABLE);
    await waitFor(() => expect(previewFaces().map(([alt]) => alt)).toEqual(["Card back"]));
  });
});

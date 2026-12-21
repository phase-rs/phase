import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, describe, expect, it } from "vitest";

import "../../../i18n";
import type { GameObject, GameState } from "../../../adapter/types";
import { useGameStore } from "../../../stores/gameStore";
import { useMultiplayerStore } from "../../../stores/multiplayerStore";
import { usePreferencesStore } from "../../../stores/preferencesStore";
import { gameObjectFactory } from "../../../test/factories/gameObjectFactory";
import { buildGameState } from "../../../test/factories/gameStateFactory";
import { PermanentStatuses } from "../PermanentStatuses";

afterEach(async () => {
  cleanup();
  useGameStore.setState({ gameState: null });
  await act(async () => { usePreferencesStore.getState().setLanguage("en"); });
});

describe("PermanentStatuses", () => {
  it("names goaded, suspected and solved Case state directly from the wire", () => {
    const object = gameObjectFactory.enchantment().onBattlefield().params({
      goaded_by: [0, 2, 4],
      is_suspected: true,
      case_state: { is_solved: true, solve_condition: null },
    }).build();
    render(<PermanentStatuses object={object} />);
    const trigger = screen.getByRole("button", { name: `Statuses of ${object.name}` });
    expect(trigger).toHaveTextContent("GoadedSuspectedCase solved");
    fireEvent.click(trigger);
    // Seats are named like every other surface names them (the viewer is "You"), never by engine id.
    expect(within(screen.getByRole("dialog")).getByText("Goaded by You, Opp 3, and Opp 5")).toBeVisible();
    expect(within(screen.getByRole("dialog")).getByText("Case solved")).toBeVisible();
  });

  it("names seat-zero goaders without identifying spectators as that seat", () => {
    const { gameMode } = useGameStore.getState();
    const { playerNames, isSpectator } = useMultiplayerStore.getState();
    useGameStore.setState({ gameMode: "spectate" });
    useMultiplayerStore.setState({ playerNames: new Map([[0, "Alice"]]), isSpectator: false });
    try {
      const object = gameObjectFactory.creature().onBattlefield().params({ goaded_by: [0] }).build();
      render(<PermanentStatuses object={object} />);
      fireEvent.click(screen.getByRole("button", { name: `Statuses of ${object.name}` }));
      const list = within(screen.getByRole("dialog"));
      expect(list.getByText("Goaded by Alice")).toBeVisible();

      act(() => useMultiplayerStore.setState({ playerNames: new Map() }));
      expect(list.getByText("Goaded by Seat 1")).toBeVisible();

      act(() => useGameStore.setState({ gameMode: "local" }));
      expect(list.getByText("Goaded by You")).toBeVisible();
    } finally {
      act(() => {
        useGameStore.setState({ gameMode });
        useMultiplayerStore.setState({ playerNames, isSpectator });
      });
    }
  });

  it.each([
    { goaders: [1, 2], en: "Alice and Bob", de: "Alice und Bob", renamed: "Alice und Zoë" },
    { goaders: [1, 2, 3], en: "Alice, Bob, and Carol", de: "Alice, Bob und Carol", renamed: "Alice, Zoë und Carol" },
  ])("localizes goaders $goaders and updates names in the open list", async ({ goaders, en, de, renamed }) => {
    const previousNames = useMultiplayerStore.getState().playerNames;
    const playerNames = new Map([[1, "Alice"], [2, "Bob"], [3, "Carol"]]);
    useMultiplayerStore.setState({ playerNames });
    try {
      const object = gameObjectFactory.creature().onBattlefield().params({ goaded_by: goaders }).build();
      render(<PermanentStatuses object={object} />);
      fireEvent.click(screen.getByRole("button", { name: `Statuses of ${object.name}` }));
      const list = within(screen.getByRole("dialog"));
      expect(list.getByText(`Goaded by ${en}`)).toBeVisible();

      await act(async () => { usePreferencesStore.getState().setLanguage("de"); });
      expect(list.getByText(`Angestachelt von ${de}`)).toBeVisible();

      act(() => useMultiplayerStore.setState({ playerNames: new Map(playerNames).set(2, "Zoë") }));
      expect(list.getByText(`Angestachelt von ${renamed}`)).toBeVisible();
      expect(list.queryByText(`Angestachelt von ${de}`)).not.toBeInTheDocument();
    } finally {
      act(() => useMultiplayerStore.setState({ playerNames: previousNames }));
    }
  });

  it("does not infer suspected, goaded or solved from abilities or card types", () => {
    const object = gameObjectFactory.creature().onBattlefield().params({ keywords: ["Menace"], is_suspected: false, goaded_by: [] }).build();
    const { rerender } = render(<PermanentStatuses object={object} />);
    expect(screen.queryByRole("button")).not.toBeInTheDocument();
    rerender(<PermanentStatuses object={{ ...object, case_state: { is_solved: false, solve_condition: null } }} />);
    expect(screen.getByRole("button", { name: `Statuses of ${object.name}` })).toHaveTextContent("Case unsolved");
    expect(screen.queryByText("Case solved")).not.toBeInTheDocument();
  });

  it("keeps the full Ring-bearer name in a tapped card's status details", () => {
    const object = gameObjectFactory.creature().onBattlefield().tapped().build();
    useGameStore.setState({ gameState: buildGameState({ ring_bearer: { [object.controller]: object.id } }) });
    render(<PermanentStatuses object={object} />);
    const trigger = screen.getByRole("button", { name: `Statuses of ${object.name}` });
    expect(within(trigger).getByText("Ring-bearer", { exact: true })).toBeVisible();
    fireEvent.click(trigger);
    expect(within(screen.getByRole("dialog", { name: `Statuses of ${object.name}` })).getByText("Ring-bearer")).toBeVisible();
  });

  it("keeps additional engine statuses accessible without a wide strip over adjacent seats", () => {
    const object = gameObjectFactory.creature().onBattlefield().tapped().params({
      phase_status: { status: "PhasedOut", cause: "Directly" },
      has_summoning_sickness: true,
      paired_with: 42,
      class_level: 3,
    }).build();
    useGameStore.setState({ gameState: buildGameState({
      ring_bearer: { [object.controller]: object.id },
      derived: { cant_be_blocked: [object.id] },
    }) });
    render(<PermanentStatuses object={object} />);
    const trigger = screen.getByRole("button", { name: `Statuses of ${object.name}` });
    expect(within(trigger).getByText("Ring-bearer", { exact: true })).toBeVisible();
    fireEvent.click(trigger);
    const list = within(screen.getByRole("dialog"));
    for (const name of ["Phased out", "Ring-bearer", "Can't be blocked", "Paired", "Class level 3"]) expect(list.getByText(name)).toBeVisible();
    for (const shownByTheCard of ["Summoning sickness", "Tapped", "Copy"]) expect(list.queryByText(shownByTheCard)).not.toBeInTheDocument();
  });

  it("names the public source of a temporary can't-be-blocked state, and only when one is given", () => {
    const object = gameObjectFactory.creature().onBattlefield().build();
    const source = gameObjectFactory.creature().named("Test Equipment").params({ id: object.id + 1 }).build();
    const gameState = buildGameState({
      objects: { [source.id]: source },
      derived: { temporary_cant_be_blocked: { [object.id]: source.id } },
    });
    useGameStore.setState({ gameState });
    render(<PermanentStatuses object={object} />);
    const trigger = screen.getByRole("button", { name: `Statuses of ${object.name}` });
    fireEvent.click(trigger);
    expect(within(screen.getByRole("dialog")).getByText("(from Test Equipment)")).toBeVisible();
    fireEvent.keyDown(screen.getByRole("dialog"), { key: "Escape" });
    fireEvent.keyUp(trigger, { key: "Escape" });
    act(() => useGameStore.setState({
      gameState: { ...gameState, derived: { cant_be_blocked: [object.id] } },
    }));
    fireEvent.click(trigger);
    expect(within(screen.getByRole("dialog")).getByText("Can't be blocked")).toBeVisible();
    expect(screen.getByRole("dialog")).not.toHaveTextContent("(from");
  });

  it("names the partner of a paired permanent and never prints its object id", () => {
    const partner = gameObjectFactory.creature(2, 2).onBattlefield().named("Grizzly Bears").params({ id: 42 }).build();
    const object = gameObjectFactory.creature().onBattlefield().params({ id: 7, paired_with: 42 }).build();
    const gameState = buildGameState({ objects: { 7: object, 42: partner } });
    useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });
    try {
      const { rerender } = render(<PermanentStatuses object={object} />);
      const trigger = screen.getByRole("button", { name: `Statuses of ${object.name}` });
      fireEvent.click(trigger);
      const list = within(screen.getByRole("dialog"));
      expect(list.getByText("Grizzly Bears")).toBeVisible();
      expect(screen.getByRole("dialog")).not.toHaveTextContent("42");
      // A partner the state no longer holds is left unnamed rather than shown as a number.
      fireEvent.keyDown(screen.getByRole("dialog"), { key: "Escape" });
      fireEvent.keyUp(trigger, { key: "Escape" });
      act(() => { useGameStore.setState({ gameState: buildGameState({ objects: { 7: object } }) }); });
      rerender(<PermanentStatuses object={{ ...object }} />);
      fireEvent.click(trigger);
      expect(screen.getByRole("dialog")).toHaveTextContent("Paired");
      expect(screen.getByRole("dialog")).not.toHaveTextContent("42");
    } finally {
      useGameStore.setState({ gameState: null });
    }
  });

  it("hides the Case and Class state of a face-down permanent and keeps its public statuses (CR 708.2)", () => {
    const state = { case_state: { is_solved: true, solve_condition: null }, class_level: 2, goaded_by: [1] };
    const faceUp = gameObjectFactory.creature().onBattlefield().params(state).build();
    const { rerender } = render(<PermanentStatuses object={faceUp} />);
    // Precondition: face up, the same object names all three.
    expect(screen.getByRole("button", { name: `Statuses of ${faceUp.name}` })).toHaveTextContent("GoadedCase solvedClass level 2");
    rerender(<PermanentStatuses object={{ ...faceUp, face_down: true }} />);
    const trigger = screen.getByRole("button", { name: "Statuses of Face-down card" });
    expect(trigger).toHaveTextContent("Goaded");
    expect(trigger).not.toHaveTextContent("Case");
    expect(trigger).not.toHaveTextContent("Class");
  });

  it("updates status names when the locale changes without changing engine data", async () => {
    const object = gameObjectFactory.creature().onBattlefield().params({ is_suspected: true, goaded_by: [3] }).build();
    render(<PermanentStatuses object={object} />);
    expect(screen.getByRole("button", { name: `Statuses of ${object.name}` })).toHaveTextContent("Suspected");
    await act(async () => { usePreferencesStore.getState().setLanguage("de"); });
    expect(await screen.findByRole("button", { name: `${object.name}: Status` })).toHaveTextContent("AngestacheltVerdächtigt");
    expect(screen.queryByText("Suspected")).not.toBeInTheDocument();
  });

  it.each<{ name: string; params: Partial<GameObject>; derived?: GameState["derived"] }>([
    { name: "Suspected", params: { is_suspected: true } },
    { name: "Paired", params: { paired_with: 3 } },
    { name: "Can't be blocked", params: {}, derived: { cant_be_blocked: [2] } },
    { name: "Phased out", params: { phase_status: { status: "PhasedOut", cause: "Directly" } } },
    { name: "Case solved", params: { case_state: { is_solved: true, solve_condition: null } } },
    { name: "Case unsolved", params: { case_state: { is_solved: false, solve_condition: null } } },
  ])("counts $name only on affected members", ({ name, params, derived }) => {
    const first = gameObjectFactory.creature().onBattlefield().named("Grizzly Bears").withId(1).build();
    const second = { ...first, ...params, id: 2 };
    const third = { ...first, id: 3 };
    useGameStore.setState({ gameState: buildGameState({ objects: { 1: first, 2: second, 3: third }, derived }) });
    render(<PermanentStatuses object={first} memberIds={[1, 2, 3]} />);
    const trigger = screen.getByRole("button", { name: `Statuses of Grizzly Bears: ${name}, 1 of 3` });
    expect(trigger).toHaveTextContent(`${name} ×1`);
    fireEvent.click(trigger);
    const row = screen.getByRole("listitem");
    expect(within(row).getByText("1 of 3")).toBeVisible();
    expect(within(row).getByText(/^Grizzly Bears #2/)).toBeVisible();
  });

  it.each([
    { otherLevel: undefined, count: 1, name: "Class level 3", text: /III ×1$/ },
    { otherLevel: 2, count: 2, name: "Class level", text: /^Class level ×2$/ },
  ])("shows a numeral alongside the count only for a shared Class level ($name)", ({ otherLevel, count, name, text }) => {
    const first = gameObjectFactory.enchantment().onBattlefield().named("Barbarian Class").withId(1)
      .params({ class_level: 3 }).build();
    const second = { ...first, id: 2, class_level: otherLevel };
    const third = { ...first, id: 3, class_level: undefined };
    useGameStore.setState({ gameState: buildGameState({ objects: { 1: first, 2: second, 3: third } }) });
    render(<PermanentStatuses object={first} memberIds={[1, 2, 3]} />);
    const trigger = screen.getByRole("button", { name: `Statuses of Barbarian Class: ${name}, ${count} of 3` });
    expect(trigger).toHaveTextContent(text);
  });

  it("does not promote a counted Ring-bearer over statuses that fit in the strip", () => {
    const first = gameObjectFactory.creature().onBattlefield().named("Grizzly Bears").withId(1)
      .params({ goaded_by: [0] }).build();
    const second = { ...first, id: 2, is_suspected: true, paired_with: 3 };
    const third = { ...first, id: 3 };
    useGameStore.setState({ gameState: buildGameState({
      objects: { 1: first, 2: second, 3: third },
      ring_bearer: { [second.controller]: second.id },
    }) });
    render(<PermanentStatuses object={first} memberIds={[1, 2, 3]} />);
    const trigger = screen.getByRole("button", { name: /^Statuses of Grizzly Bears:/ });
    expect(within(trigger).getByText("Goaded", { exact: true })).toBeVisible();
    expect(within(trigger).getByText("Suspected", { exact: true })).toBeVisible();
    expect(within(trigger).queryByText("Ring-bearer", { exact: true })).not.toBeInTheDocument();
    fireEvent.click(trigger);
    expect(within(screen.getByRole("dialog")).getByText("Ring-bearer", { exact: true })).toBeVisible();
  });

  it("describes the affected copy and goader on focus without losing the count in the name", () => {
    const first = gameObjectFactory.creature().onBattlefield().named("Grizzly Bears").withId(1).build();
    const second = { ...first, id: 2, goaded_by: [0] };
    useGameStore.setState({ gameState: buildGameState({ objects: { 1: first, 2: second } }) });
    render(<PermanentStatuses object={first} memberIds={[1, 2]} />);
    const trigger = screen.getByRole("button", { name: "Statuses of Grizzly Bears: Goaded, 1 of 2" });
    act(() => trigger.focus());
    expect(trigger).toHaveAccessibleName("Statuses of Grizzly Bears: Goaded, 1 of 2");
    expect(trigger).toHaveAccessibleDescription(/Grizzly Bears #2 — Goaded by You/);
  });

  it.each([
    { count: 1, wording: "1 karta z 6" },
    { count: 2, wording: "2 karty z 6" },
    { count: 5, wording: "5 kart z 6" },
  ])("uses the Polish plural for $wording in the trigger and the list", async ({ count, wording }) => {
    await act(async () => { usePreferencesStore.getState().setLanguage("pl"); });
    const members = Array.from({ length: 6 }, (_, i) => gameObjectFactory.creature().onBattlefield()
      .named("Grizzly Bears").withId(i + 1).params({ goaded_by: i < count ? [0] : [] }).build());
    useGameStore.setState({ gameState: buildGameState({ objects: Object.fromEntries(members.map((member) => [member.id, member])) }) });
    render(<PermanentStatuses object={members[5]} memberIds={members.map((member) => member.id)} />);
    const trigger = screen.getByRole("button", { name: `Stany karty Grizzly Bears: Podjudzony, ${wording}` });
    expect(trigger).toHaveTextContent(`Podjudzony ×${count}`);
    fireEvent.click(trigger);
    const list = within(screen.getByRole("dialog", { name: "Grizzly Bears: stany" }));
    expect(list.getByText(wording)).toBeVisible();
    expect(list.getAllByText(/^Grizzly Bears nr \d+ — Podjudzony przez/)).toHaveLength(count);
  });
});

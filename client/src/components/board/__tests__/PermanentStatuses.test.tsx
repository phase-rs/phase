import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, describe, expect, it } from "vitest";

import "../../../i18n";
import type { GameObject, PermanentStatusView } from "../../../adapter/types";
import { useGameStore } from "../../../stores/gameStore";
import { useMultiplayerStore } from "../../../stores/multiplayerStore";
import { usePreferencesStore } from "../../../stores/preferencesStore";
import { gameObjectFactory } from "../../../test/factories/gameObjectFactory";
import { gameStateFactory } from "../../../test/factories/gameStateFactory";
import { PermanentStatuses } from "../PermanentStatuses";

function statusView(battlefield_statuses: Record<number, PermanentStatusView[]>, ...objects: GameObject[]) {
  return gameStateFactory.withObjects(...objects).build({ derived: { battlefield_statuses } });
}

afterEach(async () => {
  cleanup();
  useGameStore.setState({ gameState: null });
  await act(async () => { usePreferencesStore.getState().setLanguage("en"); });
});

describe("PermanentStatuses", () => {
  it("names goaded, suspected and solved Case state directly from the wire", () => {
    // Opalescence makes the solved Case a creature that can be goaded and suspected.
    const object = gameObjectFactory.creature(2, 2).onBattlefield().named("Case of the Stashed Skeleton")
      .params({ card_types: { core_types: ["Enchantment", "Creature"], subtypes: ["Case"] } }).build();
    useGameStore.setState({ gameState: statusView({ [object.id]: [
      { kind: "goaded", players: [0, 2, 4] }, { kind: "suspected" }, { kind: "solved" },
    ] }, object) });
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
      const object = gameObjectFactory.creature().onBattlefield().named("Grizzly Bears").build();
      useGameStore.setState({ gameState: statusView({ [object.id]: [{ kind: "goaded", players: [0] }] }, object) });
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
      const object = gameObjectFactory.creature().onBattlefield().named("Grizzly Bears").build();
      useGameStore.setState({ gameState: statusView({ [object.id]: [{ kind: "goaded", players: goaders }] }, object) });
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
    const object = gameObjectFactory.enchantment().onBattlefield().named("Case of the Stashed Skeleton")
      .params({ case_state: { is_solved: false, solve_condition: null } }).build();
    useGameStore.setState({ gameState: statusView({}, object) });
    render(<PermanentStatuses object={object} />);
    expect(screen.queryByRole("button")).not.toBeInTheDocument();
    act(() => useGameStore.setState({ gameState: statusView({ [object.id]: [{ kind: "case" }] }, object) }));
    expect(screen.getByRole("button", { name: `Statuses of ${object.name}` })).toHaveTextContent("Case unsolved");
    expect(screen.queryByText("Case solved")).not.toBeInTheDocument();
  });

  it("keeps the full Ring-bearer name in a tapped card's status details", () => {
    const object = gameObjectFactory.creature().onBattlefield().tapped().build();
    useGameStore.setState({ gameState: statusView({ [object.id]: [{ kind: "ring_bearer" }] }, object) });
    render(<PermanentStatuses object={object} />);
    const trigger = screen.getByRole("button", { name: `Statuses of ${object.name}` });
    expect(within(trigger).getByText("Ring-bearer", { exact: true })).toBeVisible();
    fireEvent.click(trigger);
    expect(within(screen.getByRole("dialog", { name: `Statuses of ${object.name}` })).getByText("Ring-bearer")).toBeVisible();
  });

  it("keeps additional engine statuses accessible without a wide strip over adjacent seats", () => {
    // Opalescence animates the Class before it gains the creature-only statuses.
    const object = gameObjectFactory.creature(1, 1).onBattlefield().tapped().named("Barbarian Class")
      .params({ card_types: { core_types: ["Enchantment", "Creature"], subtypes: ["Class"] }, has_summoning_sickness: true }).build();
    useGameStore.setState({ gameState: statusView({ [object.id]: [
      { kind: "goaded", players: [0] }, { kind: "ring_bearer" }, { kind: "cant_be_blocked" },
      { kind: "paired", partner_name: "Wingcrafter" }, { kind: "class_level", level: 3 },
    ] }, object) });
    render(<PermanentStatuses object={object} />);
    const trigger = screen.getByRole("button", { name: `Statuses of ${object.name}` });
    expect(within(trigger).getByText("Ring-bearer", { exact: true })).toBeVisible();
    fireEvent.click(trigger);
    const list = within(screen.getByRole("dialog"));
    for (const name of ["Goaded", "Ring-bearer", "Can't be blocked", "Paired", "Class level 3"]) expect(list.getByText(name)).toBeVisible();
    for (const shownByTheCard of ["Summoning sickness", "Tapped", "Copy"]) expect(list.queryByText(shownByTheCard)).not.toBeInTheDocument();
  });

  it("names the public source of a temporary can't-be-blocked state, and only when one is given", () => {
    const object = gameObjectFactory.creature().onBattlefield().named("Grizzly Bears").build();
    const gameState = statusView({ [object.id]: [{ kind: "cant_be_blocked", source_name: "Rogue's Passage" }] }, object);
    useGameStore.setState({ gameState });
    render(<PermanentStatuses object={object} />);
    const trigger = screen.getByRole("button", { name: `Statuses of ${object.name}` });
    fireEvent.click(trigger);
    expect(within(screen.getByRole("dialog")).getByText("(from Rogue's Passage)")).toBeVisible();
    fireEvent.keyDown(screen.getByRole("dialog"), { key: "Escape" });
    fireEvent.keyUp(trigger, { key: "Escape" });
    act(() => useGameStore.setState({
      gameState: statusView({ [object.id]: [{ kind: "cant_be_blocked" }] }, object),
    }));
    fireEvent.click(trigger);
    expect(within(screen.getByRole("dialog")).getByText("Can't be blocked")).toBeVisible();
    expect(screen.getByRole("dialog")).not.toHaveTextContent("(from");
  });

  it("names the partner of a paired permanent and never prints its object id", () => {
    const partner = gameObjectFactory.creature(2, 2).onBattlefield().named("Grizzly Bears").params({ id: 42, paired_with: 7 }).build();
    const object = gameObjectFactory.creature(1, 1).onBattlefield().named("Wingcrafter").params({ id: 7, paired_with: 42 }).build();
    const gameState = statusView({ [object.id]: [{ kind: "paired", partner_name: partner.name }] }, object, partner);
    useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });
    try {
      render(<PermanentStatuses object={object} />);
      const trigger = screen.getByRole("button", { name: `Statuses of ${object.name}` });
      fireEvent.click(trigger);
      const list = within(screen.getByRole("dialog"));
      expect(list.getByText("Grizzly Bears")).toBeVisible();
      expect(screen.getByRole("dialog")).not.toHaveTextContent("42");
      // The row, not the live partner object, decides whether a name is public.
      fireEvent.keyDown(screen.getByRole("dialog"), { key: "Escape" });
      fireEvent.keyUp(trigger, { key: "Escape" });
      // Ixidron can turn the Bears face down without breaking the pair.
      act(() => useGameStore.setState({
        gameState: statusView({ [object.id]: [{ kind: "paired" }] }, object, { ...partner, face_down: true }),
      }));
      fireEvent.click(trigger);
      expect(screen.getByRole("dialog")).toHaveTextContent("Paired");
      expect(screen.getByRole("dialog")).toHaveTextContent("Face-down card");
      expect(screen.getByRole("dialog")).not.toHaveTextContent(partner.name);
      expect(screen.getByRole("dialog")).not.toHaveTextContent("42");
    } finally {
      useGameStore.setState({ gameState: null });
    }
  });

  it.each([
    { name: "Barbarian Class", raw: { class_level: 1 }, row: { kind: "class_level", level: 1 }, label: "Class level 1" },
    { name: "Case of the Stashed Skeleton", raw: { case_state: { is_solved: true, solve_condition: null } }, row: { kind: "solved" }, label: "Case solved" },
  ] satisfies { name: string; raw: Partial<GameObject>; row: PermanentStatusView; label: string }[])(
    "names $label on a face-down $name only when it has the row", ({ name, raw, row, label }) => {
      // Opalescence animates the enchantment, then Ixidron turns it face down without resetting its designation.
      const object = gameObjectFactory.creature(2, 2).onBattlefield().named(name)
        .params({ ...raw, face_down: true }).build();
      const goaded: PermanentStatusView = { kind: "goaded", players: [1] };
      useGameStore.setState({ gameState: statusView({ [object.id]: [goaded, row] }, object) });
      render(<PermanentStatuses object={object} />);
      const trigger = screen.getByRole("button", { name: "Statuses of Face-down card" });
      expect(trigger).toHaveTextContent(`Goaded${label}`);
      act(() => useGameStore.setState({ gameState: statusView({ [object.id]: [goaded] }, object) }));
      expect(trigger).toHaveTextContent(/^Goaded$/);
    },
  );

  it("updates status names when the locale changes without changing engine data", async () => {
    const object = gameObjectFactory.creature().onBattlefield().named("Grizzly Bears").build();
    useGameStore.setState({ gameState: statusView({ [object.id]: [
      { kind: "goaded", players: [3] }, { kind: "suspected" },
    ] }, object) });
    render(<PermanentStatuses object={object} />);
    expect(screen.getByRole("button", { name: `Statuses of ${object.name}` })).toHaveTextContent("Suspected");
    await act(async () => { usePreferencesStore.getState().setLanguage("de"); });
    expect(await screen.findByRole("button", { name: `${object.name}: Status` })).toHaveTextContent("AngestacheltVerdächtigt");
    expect(screen.queryByText("Suspected")).not.toBeInTheDocument();
  });

  it.each<{ name: string; row: PermanentStatusView }>([
    { name: "Suspected", row: { kind: "suspected" } },
    { name: "Paired", row: { kind: "paired", partner_name: "Wingcrafter" } },
    { name: "Can't be blocked", row: { kind: "cant_be_blocked" } },
    { name: "Phased out", row: { kind: "phased_out" } },
    { name: "Case solved", row: { kind: "solved" } },
    { name: "Case unsolved", row: { kind: "case" } },
  ])("counts $name only on affected members", ({ name, row: status }) => {
    const isCase = status.kind === "solved" || status.kind === "case";
    const first = (isCase
      ? gameObjectFactory.enchantment().named("Case of the Stashed Skeleton").params({ card_types: { subtypes: ["Case"] } })
      : gameObjectFactory.creature().named("Grizzly Bears")).onBattlefield().withId(1).build();
    const second = { ...first, id: 2 };
    const third = { ...first, id: 3 };
    const statuses: Record<number, PermanentStatusView[]> = { 2: [status] };
    if (isCase) {
      const other: PermanentStatusView = { kind: status.kind === "solved" ? "case" : "solved" };
      statuses[1] = [other];
      statuses[3] = [other];
    }
    useGameStore.setState({ gameState: statusView(statuses, first, second, third) });
    render(<PermanentStatuses object={first} memberIds={[1, 2, 3]} />);
    const trigger = screen.getByRole("button", { name: new RegExp(`^Statuses of ${first.name}:.*${name}, 1 of 3`) });
    expect(trigger).toHaveTextContent(`${name} ×1`);
    fireEvent.click(trigger);
    const count = within(screen.getByRole("dialog")).getByText("1 of 3");
    expect(count).toBeVisible();
    expect(within(count.closest("li")!).getByText(`${first.name} #2`, { exact: false })).toBeVisible();
  });

  it.each([
    { otherLevel: undefined, count: 1, name: "Class level 3", text: /III ×1$/ },
    { otherLevel: 2, count: 2, name: "Class level", text: /^Class level ×2$/ },
  ])("shows a numeral alongside the count only for a shared Class level ($name)", ({ otherLevel, count, name, text }) => {
    const first = gameObjectFactory.enchantment().onBattlefield().named("Barbarian Class").withId(1).build();
    const second = { ...first, id: 2 };
    const third = { ...first, id: 3 };
    const statuses: Record<number, PermanentStatusView[]> = {
      1: [{ kind: "class_level", level: 3 }],
    };
    if (otherLevel !== undefined) {
      statuses[2] = [{ kind: "class_level", level: otherLevel }];
    }
    useGameStore.setState({ gameState: statusView(statuses, first, second, third) });
    render(<PermanentStatuses object={first} memberIds={[1, 2, 3]} />);
    const trigger = screen.getByRole("button", { name: `Statuses of Barbarian Class: ${name}, ${count} of 3` });
    expect(trigger).toHaveTextContent(text);
  });

  it("does not promote a counted Ring-bearer over statuses that fit in the strip", () => {
    const first = gameObjectFactory.creature().onBattlefield().named("Grizzly Bears").withId(1).build();
    const second = { ...first, id: 2 };
    const third = { ...first, id: 3 };
    const partner = gameObjectFactory.creature(1, 1).onBattlefield().named("Wingcrafter").withId(4).build();
    useGameStore.setState({ gameState: statusView({
      1: [{ kind: "goaded", players: [0] }],
      2: [{ kind: "suspected" }, { kind: "ring_bearer" }, { kind: "paired", partner_name: partner.name }],
    }, first, second, third, partner) });
    render(<PermanentStatuses object={first} memberIds={[1, 2, 3]} />);
    const trigger = screen.getByRole("button", { name: /^Statuses of Grizzly Bears:/ });
    expect(within(trigger).getByText("Goaded", { exact: true })).toBeVisible();
    expect(within(trigger).getByText("Suspected", { exact: true })).toBeVisible();
    expect(within(trigger).queryByText("Ring-bearer", { exact: true })).not.toBeInTheDocument();
    fireEvent.click(trigger);
    expect(within(screen.getByRole("dialog")).getByText("Ring-bearer", { exact: true })).toBeVisible();
  });

  it.each([
    { language: "en", names: ["Alex", "Alex"], goaders: [[1], [2]], shown: ["Goaded by Alex (Seat 2)", "Goaded by Alex (Seat 3)"] },
    { language: "de", names: ["Alex", "Alex"], goaders: [[1], [2]], shown: ["Angestachelt von Alex (Platz 2)", "Angestachelt von Alex (Platz 3)"] },
    { language: "en", names: ["Alex", "Sam"], goaders: [[1], [2]], shown: ["Goaded by Alex", "Goaded by Sam"] },
    { language: "en", names: ["Alex", "Alex"], goaders: [[1, 2], [1, 2]], shown: ["Goaded by Alex (Seat 2) and Alex (Seat 3)"] },
    // One goader for both: still not clear which Alex without the seat.
    { language: "en", names: ["Alex", "Alex"], goaders: [[2], [2]], shown: ["Goaded by Alex (Seat 3)"] },
  ])("tells $names apart in a group's list ($language, $goaders)", async ({ language, names, goaders, shown }) => {
    const previousNames = useMultiplayerStore.getState().playerNames;
    await act(async () => { usePreferencesStore.getState().setLanguage(language as "en" | "de"); });
    useMultiplayerStore.setState({ playerNames: new Map(names.map((name, i) => [i + 1, name])) });
    try {
      const first = gameObjectFactory.creature().onBattlefield().named("Grizzly Bears").withId(1).build();
      const second = { ...first, id: 2 };
      useGameStore.setState({ gameState: statusView(
        Object.fromEntries(goaders.map((players, i) => [i + 1, [{ kind: "goaded", players } as PermanentStatusView]])),
        first, second,
      ) });
      render(<PermanentStatuses object={first} memberIds={[1, 2]} />);
      fireEvent.click(screen.getByRole("button"));
      const rows = within(screen.getByRole("dialog")).getAllByRole("listitem");
      expect(rows).toHaveLength(1);
      const lines = shown.length === 1 ? shown : shown.map((line, i) => `Grizzly Bears ${language === "de" ? "Nr. " : "#"}${i + 1} — ${line}`);
      expect(rows[0]).toHaveTextContent(new RegExp(`${lines.map((line) => line.replace(/[()]/g, "\\$&")).join("")}$`));
    } finally {
      act(() => useMultiplayerStore.setState({ playerNames: previousNames }));
    }
  });

  it("describes the affected copy and goader on focus without losing the count in the name", () => {
    const first = gameObjectFactory.creature().onBattlefield().named("Grizzly Bears").withId(1).build();
    const second = { ...first, id: 2 };
    useGameStore.setState({ gameState: statusView({ 2: [{ kind: "goaded", players: [0] }] }, first, second) });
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
      .named("Grizzly Bears").withId(i + 1).build());
    const goaded: PermanentStatusView = { kind: "goaded", players: [0] };
    useGameStore.setState({ gameState: statusView(
      Object.fromEntries(members.slice(0, count).map(({ id }) => [id, [goaded]])),
      ...members,
    ) });
    render(<PermanentStatuses object={members[5]} memberIds={members.map((member) => member.id)} />);
    const trigger = screen.getByRole("button", { name: `Stany karty Grizzly Bears: Podjudzony, ${wording}` });
    expect(trigger).toHaveTextContent(`Podjudzony ×${count}`);
    fireEvent.click(trigger);
    const list = within(screen.getByRole("dialog", { name: "Grizzly Bears: stany" }));
    expect(list.getByText(wording)).toBeVisible();
    expect(list.getAllByText(/^Grizzly Bears nr \d+ — Podjudzony przez/)).toHaveLength(count);
  });
});

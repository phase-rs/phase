import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import i18n from "i18next";
import { act, createRef, type RefObject, useState } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import "../../../i18n";
import type { AttackTarget, GameState, ObjectId, UnblockedAttackPreview } from "../../../adapter/types.ts";
import german from "../../../i18n/locales/de/game.json";
import polish from "../../../i18n/locales/pl/game.json";
import { AttackTargetPicker } from "../AttackTargetPicker.tsx";
import { useGameStore } from "../../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../../stores/multiplayerStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import {
  buildGameObjectWithCoreTypes,
  buildObjectMap,
  gameObjectFactory,
} from "../../../test/factories/gameObjectFactory.ts";
import { buildFormatConfig, buildGameState, buildPlayers, gameStateFactory } from "../../../test/factories/gameStateFactory.ts";
import { setGameStoreForTest } from "../../../test/helpers/gameStoreHelpers.ts";

const P1: AttackTarget = { type: "Player", data: 1 };
const P2: AttackTarget = { type: "Player", data: 2 };
const TARGETS: AttackTarget[] = [P1, P2];
const ATTACKERS: ObjectId[] = [101, 102, 103];

function makeCreature(id: ObjectId, name: string) {
  return buildGameObjectWithCoreTypes(["Creature"], {
    id,
    name,
    color: ["Red"],
    base_color: ["Red"],
    power: 1,
    toughness: 1,
    base_power: 1,
    base_toughness: 1,
  });
}

function makeState() {
  return buildGameState({
    players: buildPlayers([0, 1, 2]),
    seat_order: [0, 1, 2],
    objects: buildObjectMap(
      makeCreature(101, "Goblin"),
      makeCreature(102, "Goblin"),
      makeCreature(103, "Goblin"),
    ),
  });
}

function makeMixedState() {
  return buildGameState({
    players: buildPlayers([0, 1, 2]),
    seat_order: [0, 1, 2],
    objects: buildObjectMap(
      makeCreature(101, "Goblin"),
      makeCreature(102, "Elf"),
      makeCreature(103, "Dragon"),
    ),
  });
}

function renderPicker() {
  const onConfirm = vi.fn();
  const onCancel = vi.fn();
  render(
    <AttackTargetPicker
      validTargets={TARGETS}
      selectedAttackers={ATTACKERS}
      onConfirm={onConfirm}
      onCancel={onCancel}
    />,
  );
  return { onConfirm, onCancel };
}

/** Closes on Cancel, the way ActionButton does, so the unmount cleanup runs. */
function PickerWithCancel({ openerRef }: { openerRef?: RefObject<HTMLButtonElement | null> }) {
  const [open, setOpen] = useState(true);
  return open ? (
    <AttackTargetPicker
      validTargets={TARGETS}
      selectedAttackers={ATTACKERS}
      openerRef={openerRef}
      onConfirm={vi.fn()}
      onCancel={() => setOpen(false)}
    />
  ) : null;
}

function enterDistribute() {
  fireEvent.click(screen.getByRole("button", { name: "Distribute" }));
}

/** The engine's per-attacker unblocked projection, the same value for each of `ATTACKERS`. */
function previewsFor(preview: UnblockedAttackPreview): Record<string, UnblockedAttackPreview> {
  return Object.fromEntries(ATTACKERS.map((id) => [String(id), preview]));
}

function attackTotals() {
  return within(screen.getByRole("list", { name: "Attack totals" }));
}

describe("AttackTargetPicker", () => {
  beforeEach(() => {
    // Opponents fall back to "Opp N" labels with an empty name map.
    useMultiplayerStore.setState({ activePlayerId: 0, playerNames: new Map() });
    useGameStore.setState({ gameState: makeState() });
    usePreferencesStore.setState({ showOwnerPrintings: true });
  });

  afterEach(() => {
    cleanup();
    usePreferencesStore.setState(usePreferencesStore.getInitialState());
  });

  // Its caller sits in the action rail, which a player can drag or resize: a
  // transformed ancestor would place the `fixed` overlay against the rail.
  it("mounts on the game board column, outside the rail that renders it", () => {
    const column = document.body.appendChild(document.createElement("div"));
    column.setAttribute("data-game-board-column", "");
    try {
      const rail = column.appendChild(document.createElement("div"));
      render(
        <AttackTargetPicker validTargets={TARGETS} selectedAttackers={ATTACKERS} onConfirm={vi.fn()} onCancel={vi.fn()} />,
        { container: rail },
      );
      const dialog = screen.getByRole("dialog", { name: "Choose Attack Target" });
      expect(rail.contains(dialog)).toBe(false);
      expect(column.contains(dialog)).toBe(true);
    } finally {
      cleanup();
      column.remove();
    }
  });

  it("takes focus on mount, and Cancel returns it to the opener ref it was never focused on", () => {
    const opener = document.body.appendChild(document.createElement("button"));
    try {
      const openerRef = createRef<HTMLButtonElement>();
      openerRef.current = opener;

      render(<PickerWithCancel openerRef={openerRef} />);
      expect(screen.getByRole("dialog", { name: "Choose Attack Target" })).toHaveFocus();
      expect(opener).not.toHaveFocus();

      fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
      expect(opener).toHaveFocus();
    } finally {
      opener.remove();
    }
  });

  it("leaves focus where the player moved it when Cancel closes the dialog", () => {
    const elsewhere = document.body.appendChild(document.createElement("button"));
    try {
      elsewhere.textContent = "Elsewhere";
      // A real opener, so there is something that could take focus back.
      const openerRef = createRef<HTMLButtonElement>();
      openerRef.current = document.body.appendChild(document.createElement("button"));
      render(<PickerWithCancel openerRef={openerRef} />);
      elsewhere.focus();
      expect(elsewhere).toHaveFocus();

      fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
      expect(elsewhere).toHaveFocus();
      openerRef.current.remove();
    } finally {
      elsewhere.remove();
    }
  });

  it("Cancel without an opener ref restores nothing", () => {
    render(<PickerWithCancel />);
    expect(screen.getByRole("dialog", { name: "Choose Attack Target" })).toHaveFocus();

    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    expect(document.body).toHaveFocus();
  });

  it("keeps focus off the opener when the dialog closes on submit", () => {
    const opener = document.body.appendChild(document.createElement("button"));
    try {
      const openerRef = createRef<HTMLButtonElement>();
      openerRef.current = opener;
      // Focused first, so restoring on every unmount would bring focus back here.
      opener.focus();

      const onConfirm = vi.fn();
      const { unmount } = render(
        <AttackTargetPicker
          validTargets={TARGETS}
          selectedAttackers={ATTACKERS}
          openerRef={openerRef}
          onConfirm={onConfirm}
          onCancel={vi.fn()}
        />,
      );
      fireEvent.click(screen.getByRole("button", { name: /Attack Opp 2 \(Player — 20 life\) with 3 creatures/ }));
      expect(onConfirm).toHaveBeenCalled();

      unmount();
      expect(opener).not.toHaveFocus();
    } finally {
      opener.remove();
    }
  });

  it("keeps Attack All mode working (one click sends every attacker to a target)", () => {
    const { onConfirm } = renderPicker();
    fireEvent.click(screen.getByRole("button", { name: /Attack Opp 2 \(Player — 20 life\) with 3 creatures/ }));
    expect(onConfirm).toHaveBeenCalledWith([
      [101, P1],
      [102, P1],
      [103, P1],
    ]);
  });

  it("renders the target name in the German singular Attack All label", async () => {
    const oldLanguage = usePreferencesStore.getState().language;
    i18n.addResourceBundle("de", "game", german, true, true);
    try {
      await act(async () => { usePreferencesStore.getState().setLanguage("de"); });
      useMultiplayerStore.setState({ playerNames: new Map([[1, "Marlene"]]) });
      render(
        <AttackTargetPicker
          validTargets={TARGETS}
          selectedAttackers={[ATTACKERS[0]]}
          onConfirm={vi.fn()}
          onCancel={vi.fn()}
        />,
      );

      expect(screen.getByRole("button", {
        name: "Marlene (Spieler — 20 Leben) mit 1 Kreatur angreifen",
      })).toBeInTheDocument();
    } finally {
      cleanup();
      await act(async () => { usePreferencesStore.getState().setLanguage(oldLanguage); });
      await vi.waitFor(() => expect(i18n.language).toBe(oldLanguage));
    }
  });

  it.each(["<b>Ann</b>", "<0>Ann</0>", "a < b", "Tom & Jerry"])(
    "renders %s literally for both player and card targets in Attack All",
    (name) => {
      const attackers = ATTACKERS.map((id) =>
        gameObjectFactory.creature(1, 1).onBattlefield().ownedBy(0).withId(id).named("Goblin").build(),
      );
      const walker = gameObjectFactory.planeswalker().onBattlefield().controlledBy(1).withId(201).named(name).build();
      setGameStoreForTest({
        gameState: gameStateFactory.withPlayers(0, 1, 2).withObjects(...attackers, walker).build(),
      });
      useMultiplayerStore.setState({ playerNames: new Map([[1, name]]) });
      render(
        <AttackTargetPicker
          validTargets={[P1, { type: "Planeswalker", data: walker.id }]}
          selectedAttackers={ATTACKERS}
          onConfirm={vi.fn()}
          onCancel={vi.fn()}
        />,
      );

      expect(screen.getByRole("button", { name: /Attack .* \(Player/ }).textContent).toBe(
        `Attack ${name} (Player — 20 life) with 3 creatures`,
      );
      expect(screen.getByRole("button", { name: /Attack .* \(Planeswalker/ }).textContent).toBe(
        `Attack ${name} (Planeswalker) with 3 creatures`,
      );
    },
  );

  it("updates player names after mount while preserving the live life total", () => {
    const planeswalker = buildGameObjectWithCoreTypes(["Planeswalker"], {
      id: 201,
      name: "Jace",
      card_types: { supertypes: [], core_types: ["Planeswalker"], subtypes: [] },
    });
    const battle = buildGameObjectWithCoreTypes(["Battle"], {
      id: 202,
      name: "Jace",
      card_types: { supertypes: [], core_types: ["Battle"], subtypes: [] },
    });
    const state = makeState();
    state.objects = { ...state.objects, 201: planeswalker, 202: battle };
    state.players = state.players.map((player) =>
      player.id === 1 ? { ...player, life: 37 } : player,
    );
    useGameStore.setState({ gameState: state });
    render(
      <AttackTargetPicker
        validTargets={[P1, { type: "Planeswalker", data: 201 }, { type: "Battle", data: 202 }]}
        selectedAttackers={ATTACKERS}
        onConfirm={vi.fn()}
        onCancel={vi.fn()}
      />,
    );

    expect(screen.getByRole("button", { name: /Opp 2 \(Player — 37 life\)/ })).toBeInTheDocument();
    const walkerLabel = screen.getByText("Jace (Planeswalker)");
    act(() => {
      useMultiplayerStore.setState({ activePlayerId: 0, playerNames: new Map([[1, "Jace"]]) });
    });
    expect(screen.getByText("Jace (Planeswalker)")).toBe(walkerLabel);
    expect(screen.getByRole("button", { name: /Jace \(Player — 37 life\)/ })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: /Jace \(Planeswalker\)/ })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: /Jace \(Battle\)/ })).toBeInTheDocument();

    act(() => {
      useGameStore.setState({
        gameState: { ...state, players: state.players.map((player) => player.id === 1 ? { ...player, life: 12 } : player) },
      });
    });
    expect(screen.getByRole("button", { name: /Jace \(Player — 12 life\)/ })).toBeInTheDocument();
  });

  it("disables Confirm until Unassigned is empty, then even-splits across targets", () => {
    const { onConfirm } = renderPicker();
    enterDistribute();

    // Everything starts Unassigned → Confirm is gated.
    const gated = screen.getByRole("button", { name: /Assign 3 more/ });
    expect(gated).toBeDisabled();

    // Even split of 3 across 2 targets → 2 to the first, 1 to the second.
    fireEvent.click(screen.getByRole("button", { name: "Even Split All" }));

    const confirm = screen.getByRole("button", { name: /Declare 3 Attackers/ });
    expect(confirm).not.toBeDisabled();
    fireEvent.click(confirm);

    expect(onConfirm).toHaveBeenCalledTimes(1);
    expect(onConfirm).toHaveBeenCalledWith([
      [101, P1],
      [102, P1],
      [103, P2],
    ]);
  });

  it("even-splits all attackers globally instead of front-loading each singleton stack", () => {
    useGameStore.setState({ gameState: makeMixedState() });
    const { onConfirm } = renderPicker();
    enterDistribute();

    fireEvent.click(screen.getByRole("button", { name: "Even Split All" }));
    fireEvent.click(screen.getByRole("button", { name: /Declare 3 Attackers/ }));

    expect(onConfirm).toHaveBeenCalledWith([
      [101, P1],
      [102, P1],
      [103, P2],
    ]);
  });

  it("renders ∞ for an unbounded-pile attacker stack while a non-pile stack keeps ×N (CR 733.2a)", () => {
    // Two same-size, distinct-name groups; only pile membership differs, so the
    // badge (∞ vs ×2) is decided solely by derived.unbounded_pile. Dropping the
    // combat.ts thread OR the StackLabel ternary regresses ∞ → ×2 and this fails.
    // Reachable: an ∞-pile member that untaps on a later turn can be declared an
    // attacker (the pile is a persistent object-id snapshot, not a live tapped filter).
    useGameStore.setState({
      gameState: buildGameState({
        players: buildPlayers([0, 1, 2]),
        seat_order: [0, 1, 2],
        objects: buildObjectMap(
          makeCreature(101, "Goblin"),
          makeCreature(102, "Goblin"),
          makeCreature(201, "Elf"),
          makeCreature(202, "Elf"),
        ),
        derived: { unbounded_pile: [101, 102] },
      }),
    });
    render(
      <AttackTargetPicker
        validTargets={TARGETS}
        selectedAttackers={[101, 102, 201, 202]}
        onConfirm={vi.fn()}
        onCancel={vi.fn()}
      />,
    );
    enterDistribute();

    // Pile stack (Goblin) reads ∞; non-pile stack (Elf) of the same count keeps ×2.
    expect(screen.getAllByText("∞").length).toBeGreaterThan(0);
    expect(screen.getAllByText("×2").length).toBeGreaterThan(0);
  });

  it("renders counter chips from the engine projection, never the raw counters map (CR 122.1)", () => {
    // The raw map and the projection DISAGREE on every axis: a differing count, a row the map
    // does not carry at all, and a map entry the projection dropped. Only a StackLabel reading
    // `derived.counter_display` can satisfy all three, so any reintroduced `obj.counters` read
    // (or a join back to it) fails here.
    const goblin = makeCreature(101, "Goblin");
    useGameStore.setState({
      gameState: buildGameState({
        players: buildPlayers([0, 1, 2]),
        seat_order: [0, 1, 2],
        objects: buildObjectMap({ ...goblin, counters: { charge: 99, stun: 2 } }),
        derived: {
          counter_display: {
            "101": {
              // Row order is the engine's, not this file's: `counter_display_views` runs the
              // `Unbounded` pass first, then the `Finite` one through a `BTreeMap`, so
              // `Unbounded` rows lead and each class is ordered by `CounterType`'s DECLARATION
              // `Ord` — where `Lore` precedes `Generic(_)`. No assertion below depends on it
              // (order is pinned engine-side), but a fixture in a different order than the
              // engine can ever emit is a false picture of the frame this site receives.
              pills: [
                // CR 122.1: a zero-count UNBOUNDED row IS a shape the engine emits — the
                // unbounded pass publishes its live count with no zero filter, so this is the
                // `0 → 1` case. It must still render (as ∞), which is what fails if this site
                // ever reintroduces a `count > 0` filter over the projected rows.
                { counter: "quest", count: 0, magnitude: "Unbounded" },
                // CR 122.1: engine-supplied row with NO entry in the raw map, so it is
                // unreachable by any client-side derivation from `obj.counters`. Count is
                // nonzero on purpose: the FINITE pass of `counter_display_views` runs
                // `positive_counter_entries`, so a zero-count Finite row is a shape the engine
                // provably never emits.
                { counter: "lore", count: 3 },
                { counter: "charge", count: 4 },
              ],
            },
          },
        },
      }),
    });
    render(
      <AttackTargetPicker
        validTargets={TARGETS}
        selectedAttackers={[101]}
        onConfirm={vi.fn()}
        onCancel={vi.fn()}
      />,
    );
    enterDistribute();

    // Projection count wins over the raw map's disagreeing count.
    expect(screen.getAllByText("charge x4").length).toBeGreaterThan(0);
    expect(screen.queryAllByText("charge x99")).toHaveLength(0);
    // Projection-only row renders even though the raw map has no such key.
    expect(screen.getAllByText("lore x3").length).toBeGreaterThan(0);
    // Zero-count unbounded row survives to the screen as ∞ — a `count > 0` filter deletes it.
    expect(screen.getAllByText("quest ∞").length).toBeGreaterThan(0);
    // Raw-map-only entry the projection dropped must NOT render.
    expect(screen.queryAllByText("stun x2")).toHaveLength(0);
  });

  it("visibly distinguishes two same-named stacks that differ only in counter magnitude (CR 733.2a)", () => {
    // The MED regression: `groupKey` splits these two attackers because their engine counter
    // rows differ, but with a raw-map-fed StackLabel both stacks render an IDENTICAL name and
    // an IDENTICAL `charge x1` chip — a split with no visible cause. The counters maps are
    // byte-identical, so the ONLY channel that can tell them apart is the projection's
    // `magnitude`.
    const a = makeCreature(101, "Goblin");
    const b = makeCreature(102, "Goblin");
    useGameStore.setState({
      gameState: buildGameState({
        players: buildPlayers([0, 1, 2]),
        seat_order: [0, 1, 2],
        objects: buildObjectMap(
          { ...a, counters: { charge: 1 } },
          { ...b, counters: { charge: 1 } },
        ),
        derived: {
          counter_display: {
            "101": { pills: [{ counter: "charge", count: 1, magnitude: "Unbounded" }] },
            "102": { pills: [{ counter: "charge", count: 1 }] },
          },
        },
      }),
    });
    render(
      <AttackTargetPicker
        validTargets={TARGETS}
        selectedAttackers={[101, 102]}
        onConfirm={vi.fn()}
        onCancel={vi.fn()}
      />,
    );
    enterDistribute();

    // Two separate stacks, each rendering its own chip, and the two chips DIFFER.
    expect(screen.getAllByText("charge ∞").length).toBeGreaterThan(0);
    expect(screen.getAllByText("charge x1").length).toBeGreaterThan(0);
  });

  it("steppers claim the lowest-id unassigned member deterministically", () => {
    const { onConfirm } = renderPicker();
    enterDistribute();

    fireEvent.click(screen.getByRole("button", { name: /Assign one to Opp 2/ }));
    fireEvent.click(screen.getByRole("button", { name: /Assign one to Opp 2/ }));
    fireEvent.click(screen.getByRole("button", { name: /Assign one to Opp 3/ }));

    fireEvent.click(screen.getByRole("button", { name: /Declare 3 Attackers/ }));
    expect(onConfirm).toHaveBeenCalledWith([
      [101, P1],
      [102, P1],
      [103, P2],
    ]);
  });

  it("shows a compact life projection and lethal state for each assigned opponent", () => {
    const state = makeState();
    state.players = state.players.map((player) =>
      player.id === 1 ? { ...player, life: 2 } : player,
    );
    useGameStore.setState({
      gameState: {
        ...state,
        derived: { unblocked_attack_previews: previewsFor({ damage: 1, life_loss_by_target: { "Player-1": 1, "Player-2": 1 } }) },
      },
    });
    renderPicker();
    enterDistribute();

    fireEvent.click(screen.getByRole("button", { name: /Assign one to Opp 2/ }));
    expect(screen.getAllByText("Opp 2 (Player — 2 → 1)").length).toBeGreaterThan(0);

    fireEvent.click(screen.getByRole("button", { name: /Assign one to Opp 2/ }));
    expect(screen.getAllByText("Opp 2 (Player — 2 → 0 · Lethal)").length).toBeGreaterThan(0);
  });

  it("shows the engine's unbounded life as ∞ with no projection or lethal state", () => {
    const state = makeState();
    state.players = state.players.map((player) =>
      player.id === 1 ? { ...player, life: 2 } : player,
    );
    useGameStore.setState({
      gameState: {
        ...state,
        derived: {
          life_magnitude: { 1: "Unbounded" },
          unblocked_attack_previews: previewsFor({ damage: 1, life_loss_by_target: { "Player-1": 1, "Player-2": 1 } }),
        },
      },
    });
    renderPicker();
    enterDistribute();

    fireEvent.click(screen.getByRole("button", { name: /Assign one to Opp 2/ }));
    fireEvent.click(screen.getByRole("button", { name: /Assign one to Opp 2/ }));

    expect(screen.getAllByText("Opp 2 (Player — ∞ life)").length).toBeGreaterThan(0);
    // The totals still show without a life projection.
    expect(attackTotals().getByText("2 attackers · 2 damage")).toBeInTheDocument();
    expect(screen.queryAllByText(/Lethal/)).toHaveLength(0);
    expect(screen.getAllByText("Opp 3 (Player — 20 life)").length).toBeGreaterThan(0);
  });

  it("totals each target's assigned attackers and engine-projected damage", () => {
    const state = makeState();
    useGameStore.setState({
      gameState: {
        ...state,
        derived: { unblocked_attack_previews: previewsFor({ damage: 3, life_loss_by_target: { "Player-1": 3, "Player-2": 3 } }) },
      },
    });
    renderPicker();
    enterDistribute();

    fireEvent.click(screen.getByRole("button", { name: /Assign one to Opp 2/ }));
    fireEvent.click(screen.getByRole("button", { name: /Assign one to Opp 2/ }));

    const totals = attackTotals().getAllByRole("listitem");
    expect(totals).toHaveLength(2);
    expect(within(totals[0]).getByText("Opp 2 (Player — 20 → 14)")).toBeInTheDocument();
    expect(within(totals[0]).getByText("2 attackers · 6 damage")).toBeInTheDocument();
    expect(within(totals[1]).getByText("Opp 3 (Player — 20 life)")).toBeInTheDocument();
    expect(within(totals[1]).getByText("0 attackers · 0 damage")).toBeInTheDocument();
  });

  it("projects life from the engine's life loss, not from damage or power (CR 120.3b)", () => {
    // Infect-shaped preview: the attacker deals damage but causes no life loss.
    const state = makeState();
    state.players = state.players.map((player) =>
      player.id === 1 ? { ...player, life: 2 } : player,
    );
    useGameStore.setState({
      gameState: {
        ...state,
        derived: { unblocked_attack_previews: previewsFor({ damage: 1, life_loss_by_target: { "Player-1": 0, "Player-2": 0 } }) },
      },
    });
    renderPicker();
    enterDistribute();

    fireEvent.click(screen.getByRole("button", { name: /Assign one to Opp 2/ }));

    // Reach guard: the attacker is counted toward Opp 2 with its damage.
    expect(attackTotals().getByText("1 attacker · 1 damage")).toBeInTheDocument();
    expect(attackTotals().getByText("Opp 2 (Player — 2 life)")).toBeInTheDocument();
    expect(screen.queryAllByText(/→/)).toHaveLength(0);
  });

  it("uses the engine life-loss projection for each assigned target", () => {
    const preview = {
      damage: 3,
      life_loss_by_target: { "Player-1": 0, "Player-2": 3 },
    };
    useGameStore.setState({
      gameState: {
        ...makeState(),
        derived: { unblocked_attack_previews: previewsFor(preview) },
      },
    });
    renderPicker();
    enterDistribute();

    fireEvent.click(screen.getByRole("button", { name: /Assign one to Opp 2/ }));
    fireEvent.click(screen.getByRole("button", { name: /Assign one to Opp 3/ }));

    expect(attackTotals().getByText("Opp 2 (Player — 20 life)")).toBeInTheDocument();
    expect(attackTotals().getByText("Opp 3 (Player — 20 → 17)")).toBeInTheDocument();
  });

  it("totals planeswalker targets without a life projection", () => {
    const planeswalker = buildGameObjectWithCoreTypes(["Planeswalker"], {
      id: 201,
      name: "Jace Beleren",
      controller: 1,
      owner: 1,
      card_types: { supertypes: [], core_types: ["Planeswalker"], subtypes: [] },
    });
    const state = makeState();
    useGameStore.setState({
      gameState: {
        ...state,
        objects: { ...state.objects, 201: planeswalker },
        derived: { unblocked_attack_previews: previewsFor({ damage: 3, life_loss_by_target: { "Player-1": 3, "Planeswalker-201": 0 } }) },
      },
    });
    render(
      <AttackTargetPicker
        validTargets={[P1, { type: "Planeswalker", data: 201 }]}
        selectedAttackers={ATTACKERS}
        onConfirm={vi.fn()}
        onCancel={vi.fn()}
      />,
    );
    enterDistribute();

    fireEvent.click(screen.getByRole("button", { name: /Assign one to Jace Beleren/ }));

    const jace = attackTotals().getByText("Jace Beleren (Planeswalker)").closest("li");
    expect(jace).not.toBeNull();
    expect(within(jace as HTMLElement).getByText("1 attacker · 3 damage")).toBeInTheDocument();
    // The player's projection is untouched by an attack on its planeswalker.
    expect(attackTotals().getByText("Opp 2 (Player — 20 life)")).toBeInTheDocument();
  });

  it("keeps the desktop column header unprojected and moves the projection to the totals", () => {
    const state = makeState();
    state.players = state.players.map((player) =>
      player.id === 1 ? { ...player, life: 2 } : player,
    );
    useGameStore.setState({
      gameState: {
        ...state,
        derived: { unblocked_attack_previews: previewsFor({ damage: 1, life_loss_by_target: { "Player-1": 1, "Player-2": 1 } }) },
      },
    });
    renderPicker();
    enterDistribute();

    fireEvent.click(screen.getByRole("button", { name: /Assign one to Opp 2/ }));

    const header = screen.getByRole("columnheader", { name: /Opp 2/ });
    expect(within(header).getByText("Opp 2 (Player — 2 life)")).toBeInTheDocument();
    expect(attackTotals().getByText("Opp 2 (Player — 2 → 1)")).toBeInTheDocument();
  });

  it("'-1' releases the highest-id member back to Unassigned", () => {
    const { onConfirm } = renderPicker();
    enterDistribute();

    // Send the whole stack to Opp 2, then pull one back and place it on Opp 3.
    fireEvent.click(screen.getByRole("button", { name: /Send all to Opp 2/ }));
    fireEvent.click(screen.getByRole("button", { name: /Remove one from Opp 2/ }));
    fireEvent.click(screen.getByRole("button", { name: /Assign one to Opp 3/ }));

    fireEvent.click(screen.getByRole("button", { name: /Declare 3 Attackers/ }));
    expect(onConfirm).toHaveBeenCalledWith([
      [101, P1],
      [102, P1],
      [103, P2],
    ]);
  });

  it("'send all to target' assigns the whole stack at once", () => {
    const { onConfirm } = renderPicker();
    enterDistribute();

    fireEvent.click(screen.getByRole("button", { name: /Send all to Opp 2/ }));
    fireEvent.click(screen.getByRole("button", { name: /Declare 3 Attackers/ }));

    expect(onConfirm).toHaveBeenCalledWith([
      [101, P1],
      [102, P1],
      [103, P1],
    ]);
  });

  it("regroups live printing rows without losing per-object assignments on unchanged state", () => {
    const state = makeState();
    for (const id of ATTACKERS) {
      state.objects[id].printing = { set_code: "own", collector_number: id === 103 ? "2" : "1" };
      state.objects[id].printed_ref = { oracle_id: "oracle-a", face_name: state.objects[id].name };
    }
    useGameStore.setState({ gameState: state });
    const { onConfirm } = renderPicker();
    enterDistribute();
    expect(document.querySelectorAll("tbody > tr")).toHaveLength(2);
    // First A member (101) goes to P1; B (103) goes to P2 before regrouping.
    fireEvent.click(screen.getAllByRole("button", { name: /Assign one to Opp 2/ })[0]);
    fireEvent.click(screen.getAllByRole("button", { name: /Assign one to Opp 3/ })[1]);
    act(() => usePreferencesStore.getState().setShowOwnerPrintings(false));
    expect(document.querySelectorAll("tbody > tr")).toHaveLength(1);
    expect(screen.getAllByText("×3")).toHaveLength(2);
    act(() => usePreferencesStore.getState().setShowOwnerPrintings(true));
    expect(document.querySelectorAll("tbody > tr")).toHaveLength(2);
    expect(screen.getAllByText("×2")).toHaveLength(2);
    // The remaining A member (102) goes to P2; all three original IDs must survive.
    fireEvent.click(screen.getAllByRole("button", { name: /Assign one to Opp 3/ })[0]);
    fireEvent.click(screen.getByRole("button", { name: /Declare 3 Attackers/ }));
    expect(onConfirm).toHaveBeenCalledExactlyOnceWith([[101, P1], [102, P2], [103, P2]]);
    expect(useGameStore.getState().gameState).toBe(state);
  });

  describe("teammate labels", () => {
    function teamPickerState(derived?: GameState["derived"]) {
      return buildGameState({
        players: buildPlayers([0, 1, 2, 3]),
        seat_order: [0, 1, 2, 3],
        objects: buildObjectMap(
          makeCreature(101, "Goblin"),
          makeCreature(102, "Goblin"),
          makeCreature(103, "Goblin"),
        ),
        format_config: buildFormatConfig({ format: "TwoHeadedGiant", team_based: true }),
        ...(derived === undefined ? {} : { derived }),
      });
    }

    it("labels an engine-declared non-pair teammate as Ally", () => {
      // Seat 2 is seat 0's teammate only per the engine projection — seat
      // arithmetic would call it an opponent.
      useGameStore.setState({ gameState: teamPickerState({ teammates: { 0: [2], 2: [0] } }) });
      renderPicker();
      expect(screen.getByRole("button", { name: /Attack Ally \(Player — 20 life\) with 3 creatures/ })).toBeInTheDocument();
      // Reach guard: the undeclared pair seat keeps its opponent name.
      expect(screen.getByRole("button", { name: /Attack Opp 2 \(Player — 20 life\) with 3 creatures/ })).toBeInTheDocument();
    });

    it("falls back to the opponent name for a derived-absent pair seat", () => {
      // Pair seat 1 is absent from the projection: opponent name, not Ally.
      useGameStore.setState({ gameState: teamPickerState({ teammates: { 0: [], 1: [] } }) });
      renderPicker();
      expect(screen.getByRole("button", { name: /Attack Opp 2 \(Player — 20 life\) with 3 creatures/ })).toBeInTheDocument();
      expect(screen.queryByRole("button", { name: /Ally/ })).not.toBeInTheDocument();
    });

    it("falls back to the opponent name when derived membership is missing", () => {
      // Pair seat 1 with no projection at all: absent means no teammates.
      useGameStore.setState({ gameState: teamPickerState() });
      renderPicker();
      expect(screen.getByRole("button", { name: /Attack Opp 2 \(Player — 20 life\) with 3 creatures/ })).toBeInTheDocument();
      expect(screen.queryByRole("button", { name: /Ally/ })).not.toBeInTheDocument();
    });
  });
});

// Engine-authoritative per-attacker legal targets (CR 508.1a–d): the picker is
// pure presentation over the `valid_attack_targets_by_attacker` map — it offers
// only engine-provided legal targets and does NO client-side legality. `P1` =
// player id 1 (labeled "Opp 2"); `P2` = player id 2 (labeled "Opp 3").
describe("AttackTargetPicker — per-attacker legal targets", () => {
  function renderWithMap(
    selected: ObjectId[],
    byAttacker: Record<string, AttackTarget[]>,
    aggregate: AttackTarget[] = TARGETS,
  ) {
    const onConfirm = vi.fn();
    const onCancel = vi.fn();
    render(
      <AttackTargetPicker
        validTargets={aggregate}
        validTargetsByAttacker={byAttacker}
        selectedAttackers={selected}
        onConfirm={onConfirm}
        onCancel={onCancel}
      />,
    );
    return { onConfirm, onCancel };
  }

  beforeEach(() => {
    useMultiplayerStore.setState({ activePlayerId: 0, playerNames: new Map() });
    useGameStore.setState({ gameState: makeState() });
  });

  afterEach(() => cleanup());

  it("Attack All offers only targets EVERY selected attacker can legally attack (intersection)", () => {
    // 101 may attack both players; 102 only Opp 2 (player 1). The intersection
    // is {Opp 2}, so Opp 3 must NOT be offered as an attack-all target.
    const { onConfirm } = renderWithMap([101, 102], { "101": [P1, P2], "102": [P1] });

    const common = screen.getByRole("button", { name: /Attack Opp 2 \(Player — 20 life\) with 2 creatures/ });
    expect(common).toBeInTheDocument();
    // Discriminating: aggregate exposes Opp 3, but it is illegal for 102, so the
    // intersection hides it. Reverting to aggregate would render this button.
    expect(screen.queryByRole("button", { name: /Attack Opp 3 \(Player — 20 life\) with 2 creatures/ })).toBeNull();

    fireEvent.click(common);
    expect(onConfirm).toHaveBeenCalledWith([[101, P1], [102, P1]]);
  });

  it("Attack All shows the no-common-target hint when the selected attackers share no target", () => {
    // Disjoint legal sets → empty intersection.
    renderWithMap([101, 102], { "101": [P1], "102": [P2] });
    expect(screen.getByText("No shared target — switch to Distribute to aim each attacker.")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /Attack Opp 2 .* with 2 creatures/ })).toBeNull();
    expect(screen.queryByRole("button", { name: /Attack Opp 3 .* with 2 creatures/ })).toBeNull();
  });

  it("distribute: an attacker's illegal target column exposes no stepper (splits incompatible same-name stacks)", () => {
    // Three Goblins. 101/102 may attack both; 103 only Opp 2 (player 1). 103's
    // differing legal set must split it into its own stack, and Opp 3's stepper
    // must appear only for the {101,102} stack — never for 103.
    renderWithMap([101, 102, 103], { "101": [P1, P2], "102": [P1, P2], "103": [P1] });
    enterDistribute();

    // Opp 2 (P1) is legal for both stacks → two steppers (desktop matrix only;
    // the mobile accordion is collapsed). Opp 3 (P2) is legal only for the
    // {101,102} stack → exactly one stepper. Reverting the split / per-bucket
    // enforcement would render two Opp 3 steppers over the aggregate.
    expect(screen.getAllByRole("button", { name: /Assign one to Opp 2/ }).length).toBe(2);
    expect(screen.getAllByRole("button", { name: /Assign one to Opp 3/ }).length).toBe(1);
  });

  it("distribute: even-split respects each attacker's own bucket, never assigning an illegal target", () => {
    // 101 may attack both; 102 only Opp 3 (player 2). A global even split would
    // put 101→Opp 2 and 102→Opp 2, but Opp 2 is illegal for 102 — per-bucket
    // splitting must instead land 102 on its only legal target (Opp 3).
    const { onConfirm } = renderWithMap([101, 102], { "101": [P1, P2], "102": [P2] });
    enterDistribute();

    fireEvent.click(screen.getByRole("button", { name: "Even Split All" }));
    const confirm = screen.getByRole("button", { name: /Declare 2 Attackers/ });
    expect(confirm).not.toBeDisabled();
    fireEvent.click(confirm);

    expect(onConfirm).toHaveBeenCalledWith([[101, P1], [102, P2]]);
  });

  it("legacy payload (no per-attacker map) falls back to the aggregate for every attacker", () => {
    // With no map the picker treats the aggregate list as each attacker's legal
    // set — both targets remain offered in Attack All.
    const onConfirm = vi.fn();
    render(
      <AttackTargetPicker
        validTargets={TARGETS}
        selectedAttackers={[101, 102]}
        onConfirm={onConfirm}
        onCancel={vi.fn()}
      />,
    );
    expect(screen.getByRole("button", { name: /Attack Opp 2 \(Player — 20 life\) with 2 creatures/ })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: /Attack Opp 3 \(Player — 20 life\) with 2 creatures/ })).toBeInTheDocument();
  });

  describe("Horde seats (no life total)", () => {
    function makeHordeState(librarySize: number, hordeCreatures: number) {
      const state = makeState();
      state.players = state.players.map((player) =>
        player.id === 1
          ? {
              ...player,
              // Frozen starting value — the labels below must never show it.
              life: 100,
              has_no_life_total: true,
              library: Array.from({ length: librarySize }, (_, n) => 500 + n),
            }
          : player,
      );
      if (hordeCreatures > 0) {
        const creatures = Array.from({ length: hordeCreatures }, (_, i) =>
          gameObjectFactory.creature().onBattlefield().controlledBy(1).withId(201 + i).build(),
        );
        state.objects = { ...state.objects, ...buildObjectMap(...creatures) };
        state.battlefield = creatures.map((c) => c.id);
      }
      return state;
    }

    it("labels a Horde seat by deck count instead of life", () => {
      useGameStore.setState({ gameState: makeHordeState(34, 0) });
      renderPicker();

      expect(
        screen.getByRole("button", { name: /Attack Opp 2 \(Horde — 34 cards\) with 3 creatures/ }),
      ).toBeInTheDocument();
    });

    it("shows the current deck count with no mill projection for a Horde seat", () => {
      // Mill replacements (Bruvac doubles) apply in the engine pipeline after
      // the pre-replacement preview this draft reads, so any client-side mill
      // projection can contradict the engine result. The picker shows the
      // deck count only — no `N → M`, no mills claim, no Lethal.
      const state = makeHordeState(3, 2);
      useGameStore.setState({
        gameState: {
          ...state,
          derived: { unblocked_attack_previews: previewsFor({ damage: 2, life_loss_by_target: { "Player-1": 2, "Player-2": 2 } }) },
        },
      });
      renderPicker();
      enterDistribute();

      fireEvent.click(screen.getByRole("button", { name: /Assign one to Opp 2/ }));
      fireEvent.click(screen.getByRole("button", { name: /Assign one to Opp 2/ }));
      expect(screen.getAllByText("Opp 2 (Horde — 3 cards)").length).toBeGreaterThan(0);
      expect(screen.queryAllByText(/→/).length).toBe(0);
      expect(screen.queryAllByText(/mills/).length).toBe(0);
      expect(screen.queryAllByText(/Lethal/)).toHaveLength(0);
      // The engine-previewed damage totals still show beneath the label.
      expect(attackTotals().getByText("2 attackers · 4 damage")).toBeInTheDocument();
    });

    it("shows each Horde deck count with no projection in a two-Horde game", () => {
      // Two-Horde shape: BOTH seats 1 and 2 are Horde seats. Assigning lethal
      // damage to seat 1's two-card deck must not produce any mill outcome —
      // the other deck still holds cards and the side survives.
      const state = makeHordeState(2, 0);
      state.players = state.players.map((player) =>
        player.id === 2
          ? {
              ...player,
              life: 100,
              has_no_life_total: true,
              library: Array.from({ length: 30 }, (_, n) => 700 + n),
            }
          : player,
      );
      useGameStore.setState({
        gameState: {
          ...state,
          derived: { unblocked_attack_previews: previewsFor({ damage: 2, life_loss_by_target: { "Player-1": 2, "Player-2": 2 } }) },
        },
      });
      renderPicker();
      enterDistribute();

      // Reach guard: the second Horde deck is really in the scenario.
      expect(screen.getAllByText("Opp 3 (Horde — 30 cards)").length).toBeGreaterThan(0);

      fireEvent.click(screen.getByRole("button", { name: /Assign one to Opp 2/ }));
      expect(screen.getAllByText("Opp 2 (Horde — 2 cards)").length).toBeGreaterThan(0);
      expect(screen.queryAllByText(/→/).length).toBe(0);
      expect(screen.queryAllByText(/mills/).length).toBe(0);
      expect(screen.queryAllByText(/Lethal/)).toHaveLength(0);
    });
  });
});

describe("AttackTargetPicker — Polish target totals", () => {
  it("resolves every Polish plural form without falling back to English", () => {
    // i18next resolves Polish counts to `_one` (1), `_few` (2–4) and `_many` (0, 5+); a missing
    // form falls back to `fallbackLng: "en"`, not to `_other`.
    i18n.addResourceBundle("pl", "game", polish, true, true);
    const t = i18n.getFixedT("pl", "game");
    const total = (count: number) => t("attackTargetPicker.targetTotal", { count, damage: 3 });

    expect([0, 1, 2, 5].map(total)).toEqual([
      "0 atakujących · obrażenia: 3",
      "1 atakujący · obrażenia: 3",
      "2 atakujących · obrażenia: 3",
      "5 atakujących · obrażenia: 3",
    ]);
  });
});

describe("AttackTargetPicker — Polish Attack All plural forms", () => {
  afterEach(async () => {
    cleanup();
    usePreferencesStore.setState(usePreferencesStore.getInitialState());
    await vi.waitFor(() => expect(i18n.language).toBe("en"));
  });

  it.each([
    { count: 1, buttonName: "Atakuj Michał (Gracz — 20 życia) 1 stworem" },
    { count: 2, buttonName: "Atakuj z 2 stworami — cel: Michał (Gracz — 20 życia)" },
    { count: 5, buttonName: "Atakuj z 5 stworami — cel: Michał (Gracz — 20 życia)" },
    { count: 22, buttonName: "Atakuj z 22 stworami — cel: Michał (Gracz — 20 życia)" },
  ])("renders the Polish Attack All label for $count creatures", async ({ count, buttonName }) => {
    await act(async () => { usePreferencesStore.getState().setLanguage("pl"); });
    await vi.waitFor(() => expect(i18n.language).toBe("pl"));
    useMultiplayerStore.setState({ activePlayerId: 0, playerNames: new Map([[1, "Michał"]]) });
    const selectedAttackers: ObjectId[] = Array.from({ length: count }, (_, index) => 101 + index);
    useGameStore.setState({
      gameState: buildGameState({
        players: buildPlayers([0, 1, 2]),
        seat_order: [0, 1, 2],
        objects: buildObjectMap(...selectedAttackers.map((id) => makeCreature(id, "Goblin"))),
      }),
    });

    render(
      <AttackTargetPicker
        validTargets={TARGETS}
        selectedAttackers={selectedAttackers}
        onConfirm={vi.fn()}
        onCancel={vi.fn()}
      />,
    );

    expect(screen.getByRole("button", { name: buttonName })).toBeInTheDocument();
  });
});

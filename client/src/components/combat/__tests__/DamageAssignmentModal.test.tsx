import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { InteractionChoiceId, InteractionDamageAssignmentMode, InteractionId, InteractionResponseSpec, InteractionSubmission, ViewerInteraction } from "../../../adapter/generated/interaction";
import type { CombatDamageAssignmentMode, CombatDamageSplit, GameAction, GameObject, WaitingFor } from "../../../adapter/types.ts";
import { dispatchActionWithOutcome, reportActionError } from "../../../game/dispatch.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { buildGameObjectWithCoreTypes, buildObjectMap, gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { buildGameState } from "../../../test/factories/gameStateFactory.ts";
import { BlockerDamageAssignmentModal, DamageAssignmentModal } from "../DamageAssignmentModal.tsx";

vi.mock("../../../game/dispatch.ts", () => ({
  dispatchActionWithOutcome: vi.fn(),
  reportActionError: vi.fn(),
}));

function creature(id: number, name: string, power: number, toughness: number): GameObject {
  return buildGameObjectWithCoreTypes(["Creature"], {
    id,
    card_id: id,
    owner: id === 10 ? 0 : 1,
    controller: id === 10 ? 0 : 1,
    zone: "Battlefield",
    name,
    power,
    toughness,
    mana_cost: { type: "Cost", shards: [], generic: 0 },
    base_power: power,
    base_toughness: toughness,
    timestamp: 1,
    entered_battlefield_turn: 1,
  });
}

function setObjects(objects: GameObject[], normalTotal?: number) {
  useGameStore.setState({
    gameState: buildGameState({
      objects: buildObjectMap(...objects),
      derived: normalTotal === undefined ? undefined : { combat_damage_normal_total: normalTotal },
    }),
  });
}

function setCombatObjects() {
  const objects = [
    creature(10, "Rampager", 4, 4),
    creature(20, "Guard A", 3, 3),
    creature(21, "Guard B", 3, 3),
  ];
  useGameStore.setState({
    gameState: buildGameState({ objects: buildObjectMap(...objects) }),
  });
}

type DamageWaitingFor = Extract<WaitingFor, { type: "AssignCombatDamage" }>;
type DamagePrompt = DamageWaitingFor["data"];
type DamageAction = Extract<GameAction, { type: "AssignCombatDamage" }>;
type DamageSpec = Extract<InteractionResponseSpec, { type: "assignDamage" }>;

const modeLabels = {
  Normal: "Assign damage normally",
  AsThoughUnblocked: "Assign damage as though unblocked",
} satisfies Record<CombatDamageAssignmentMode, string>;

const submissionModes = {
  Normal: "normal",
  AsThoughUnblocked: "asThoughUnblocked",
} satisfies Record<CombatDamageAssignmentMode, InteractionDamageAssignmentMode>;

const expectedModes = {
  loneWolfBlocked: ["AsThoughUnblocked", "Normal"],
  bearsDoubleBlocked: ["Normal"],
  lastBlockerGone: ["AsThoughUnblocked", "Normal"],
  bandingBlocker: ["AsThoughUnblocked", "Normal"],
} as const satisfies Record<string, readonly CombatDamageAssignmentMode[]>;

type CombatBoard = keyof typeof expectedModes;
type PromptSubmissions<Board, Prompt, Action, Spec extends InteractionResponseSpec> = {
  board: Board;
  prompt: Prompt;
  responseSpec: Spec;
  candidateIds: InteractionChoiceId[];
  cases: { action: Action; submission: InteractionSubmission }[];
};

const submissions = JSON.parse(readFileSync(resolve(
  dirname(fileURLToPath(import.meta.url)),
  "../../../../../fixtures/adapter-contract/combat_damage_submissions.json",
), "utf8")) as PromptSubmissions<CombatBoard, DamageWaitingFor, DamageAction, DamageSpec>[];

function damageInteraction(
  prompt: DamagePrompt,
  spec: DamageSpec,
  candidateIds: InteractionChoiceId[],
  interactionId: InteractionId,
): ViewerInteraction {
  const { total } = spec.data;
  return {
    waitingForKind: { code: "assignDamage", simultaneous: null, terminal: false },
    authorizedSubmitters: [prompt.player],
    canSubmit: true,
    autoPassRecommended: false,
    opportunities: [{
      interactionId,
      response: {
        type: "schema",
        data: {
          spec,
          candidates: candidateIds.map((id) => ({ id, surfaces: [], status: { type: "available" } })),
        },
      },
      surfaces: [{
        type: "object",
        data: {
          role: "source", reference: String(prompt.attacker_id), index: null,
          name: null, zone: "battlefield", controller: null, power: null, tapped: null,
        },
      }],
      progress: { selected: 0, minimum: total, maximum: total, aggregate: 0, confirmable: total === 0 },
    }],
    attachmentFans: {},
    attachmentViews: {},
    availability: { type: "inputRequired" },
  };
}

const playerTarget = { type: "Player", data: 1 } as const;
const planeswalkerTarget = { type: "Planeswalker", data: 30 } as const;
const battleTarget = { type: "Battle", data: 31 } as const;

const lethalFirstTitle = "Assign lethal damage to each blocker in order, then the rest";
const standardSuggestion: CombatDamageSplit = {
  assignments: [[20, 2], [21, 3]],
  trample_damage: 5,
  controller_damage: 0,
};

function renderDamagePrompt(
  overrides: Partial<DamagePrompt> = {},
  suggestion?: CombatDamageSplit,
  normalTotal = overrides.total_damage ?? 10,
) {
  const data: DamagePrompt = {
    player: 0,
    attacker_id: 10,
    total_damage: 10,
    blockers: [
      { blocker_id: 20, lethal_minimum: 2 },
      { blocker_id: 21, lethal_minimum: 3 },
    ],
    trample: "Standard",
    defending_player: 1,
    attack_target: playerTarget,
    ...overrides,
  };
  useGameStore.setState({
    gameState: buildGameState({
      objects: buildObjectMap(
        creature(10, "Rampager", data.total_damage, 4),
        creature(20, "Guard A", 3, 3),
        creature(21, "Guard B", 3, 3),
        buildGameObjectWithCoreTypes(["Planeswalker"], { id: 30, name: "Jace Beleren" }),
        buildGameObjectWithCoreTypes(["Battle"], { id: 31, name: "Invasion of Zendikar" }),
      ),
      derived: {
        attack_targets: { [data.attacker_id]: data.attack_target },
        combat_damage_normal_total: normalTotal,
        combat_damage_suggestion: suggestion,
      },
    }),
  });
  render(<DamageAssignmentModal data={data} />);
}

function button(name: string) {
  return screen.getByRole("button", { name });
}

function confirmDamage(assignments: [number, number][], trample = 0, controller = 0) {
  const confirm = button("Assign Damage");
  expect(confirm).toBeEnabled();
  fireEvent.click(confirm);
  expect(dispatchActionWithOutcome).toHaveBeenCalledExactlyOnceWith({
    type: "AssignCombatDamage",
    data: { mode: "Normal", assignments, trample_damage: trample, controller_damage: controller },
  });
}

describe("DamageAssignmentModal", () => {
  beforeEach(() => {
    vi.mocked(dispatchActionWithOutcome).mockReset();
    vi.mocked(dispatchActionWithOutcome).mockResolvedValue({ status: "applied" });
    vi.mocked(reportActionError).mockReset();
    setCombatObjects();
  });

  afterEach(() => {
    cleanup();
    useGameStore.setState({ gameState: null, viewerInteraction: null });
  });

  describe("shared combat damage submissions", () => {
    it("covers each printed board and every mode offered on it exactly once", () => {
      expect(submissions.map(({ board }) => board).sort()).toEqual(Object.keys(expectedModes).sort());
      for (const { board, prompt, responseSpec, cases } of submissions) {
        expect(prompt.data.assignment_modes?.slice().sort()).toEqual(expectedModes[board]);
        expect(responseSpec.data.modes.slice().sort()).toEqual(expectedModes[board].map(
          (mode) => submissionModes[mode],
        ).sort());
        expect(cases.map(({ action }) => action.data.mode).sort()).toEqual(expectedModes[board]);
      }
    });

    it.each(submissions.flatMap(({ board, prompt, responseSpec, candidateIds, cases }) => cases.map(({ action, submission }) => ({
      board, prompt, responseSpec, candidateIds, action, submission, mode: action.data.mode,
      suggestion: cases.find(({ action }) => action.data.mode === "Normal")?.action.data,
    }))))("dispatches $mode on $board", ({ board, prompt, responseSpec, candidateIds, action, submission, mode, suggestion }) => {
      const { data } = prompt;
      const attacker = gameObjectFactory.creature(2, 2).onBattlefield().ownedBy(0)
        .named(board === "bearsDoubleBlocked" ? "Grizzly Bears" : "Lone Wolf")
        .withId(data.attacker_id).build();
      const blockers = data.blockers.map(({ blocker_id }) => gameObjectFactory
        .creature(1, board === "bandingBlocker" ? 1 : 4).onBattlefield().ownedBy(1)
        .named(board === "bandingBlocker" ? "Benalish Hero" : "Horned Turtle")
        .withId(blocker_id).build());
      useGameStore.setState({
        viewerInteraction: damageInteraction(data, responseSpec, candidateIds, submission.interactionId),
        gameState: buildGameState({
          objects: buildObjectMap(attacker, ...blockers),
          waiting_for: prompt,
          derived: {
            attack_targets: { [data.attacker_id]: data.attack_target },
            combat_damage_normal_total: responseSpec.data.total,
            combat_damage_suggestion: suggestion,
          },
        }),
      });
      render(<DamageAssignmentModal data={data} />);

      const offered = expectedModes[board];
      if (offered.length > 1) {
        expect(screen.getAllByRole("radio")).toHaveLength(offered.length);
        for (const expected of offered) {
          expect(screen.getByRole("radio", { name: modeLabels[expected] })).toBeEnabled();
        }
        expect(screen.getByRole("radio", { name: modeLabels.Normal })).toBeChecked();
        if (board === "lastBlockerGone") {
          expect(screen.getByRole("heading", { name: "No Combat Damage to Assign" })).toBeInTheDocument();
        }
        if (blockers.length > 0) {
          expect(button(lethalFirstTitle)).toBeEnabled();
          fireEvent.click(screen.getAllByRole("button", { name: "+" })[0]);
          expect(screen.getByText(/Remaining: 1/)).toBeInTheDocument();
        }
        fireEvent.click(screen.getByRole("radio", { name: modeLabels.AsThoughUnblocked }));
        expect(screen.getByRole("heading", { name: "Assign Damage" })).toBeInTheDocument();
        expect(screen.queryByRole("button", { name: "+" })).not.toBeInTheDocument();
        expect(screen.queryByRole("button", { name: lethalFirstTitle })).not.toBeInTheDocument();
        expect(screen.queryByText(/Remaining:/)).not.toBeInTheDocument();
        if (mode === "Normal") {
          fireEvent.click(screen.getByRole("radio", { name: modeLabels.Normal }));
          if (board === "lastBlockerGone") {
            expect(screen.getByRole("heading", { name: "No Combat Damage to Assign" })).toBeInTheDocument();
          }
          if (blockers.length > 0) expect(screen.getByText(/Remaining: 1/)).toBeInTheDocument();
        }
        expect(screen.getByRole("radio", { name: modeLabels[mode] })).toBeChecked();
      } else {
        expect(screen.queryByRole("radio")).not.toBeInTheDocument();
      }

      if (action.data.assignments.length > 0) {
        const increments = screen.getAllByRole("button", { name: "+" });
        for (const [id, amount] of action.data.assignments) {
          const index = data.blockers.findIndex(({ blocker_id }) => blocker_id === id);
          const alreadyAssigned = offered.length > 1 && index === 0 ? 1 : 0;
          for (let i = alreadyAssigned; i < amount; i++) fireEvent.click(increments[index]);
        }
      } else {
        expect(screen.queryByRole("button", { name: "+" })).not.toBeInTheDocument();
        expect(screen.queryByRole("button", { name: lethalFirstTitle })).not.toBeInTheDocument();
        expect(screen.queryByText(/Remaining:/)).not.toBeInTheDocument();
      }

      expect(submission.response.type).toBe("assignDamage");
      if (submission.response.type === "assignDamage") {
        expect(submission.response.data.mode).toBe(submissionModes[mode]);
      }
      expect(dispatchActionWithOutcome).not.toHaveBeenCalled();
      const confirm = button("Assign Damage");
      expect(confirm).toBeEnabled();
      fireEvent.click(confirm);
      fireEvent.click(confirm);
      expect(dispatchActionWithOutcome).toHaveBeenCalledExactlyOnceWith(action);
    });

    it.each(["matching schema", "state without interaction"])("uses the ordinary total from %s", (authority) => {
      const fixture = submissions.find(({ board }) => board === "bearsDoubleBlocked");
      if (!fixture) throw new Error("Missing the ordinary damage fixture");
      const { prompt, responseSpec, candidateIds, cases: [{ action, submission }] } = fixture;
      const data = { ...prompt.data, total_damage: 3 };
      const waiting_for = { ...prompt, data };
      if (authority === "matching schema") {
        const current = damageInteraction(data, responseSpec, candidateIds, submission.interactionId);
        const stale = damageInteraction(
          { ...data, attacker_id: 99 },
          { ...responseSpec, data: { ...responseSpec.data, total: 1 } },
          candidateIds,
          "prior.0.1" as InteractionId,
        );
        useGameStore.setState({
          gameState: buildGameState({ waiting_for }),
          viewerInteraction: { ...current, opportunities: [...stale.opportunities, ...current.opportunities] },
        });
      } else {
        useGameStore.setState({
          gameState: buildGameState({
            waiting_for,
            derived: { combat_damage_normal_total: responseSpec.data.total },
          }),
          viewerInteraction: null,
        });
      }
      render(<DamageAssignmentModal data={data} />);

      expect(screen.getByRole("heading", { name: "Assign 2 Combat Damage" })).toBeInTheDocument();
      expect(button("Assign Damage")).toBeDisabled();
      for (const increment of screen.getAllByRole("button", { name: "+" })) fireEvent.click(increment);
      expect(button("Assign Damage")).toBeEnabled();
      fireEvent.click(button("Assign Damage"));
      expect(dispatchActionWithOutcome).toHaveBeenCalledExactlyOnceWith(action);
    });

    it.each(["stale schema", "no interaction"])("uses the state's zero ordinary total with %s", (interaction) => {
      const fixture = submissions.find(({ board }) => board === "lastBlockerGone");
      if (!fixture) throw new Error("Missing the empty damage fixture");
      const { prompt, responseSpec, candidateIds, cases: [{ submission }] } = fixture;
      const { data } = prompt;
      useGameStore.setState({
        gameState: buildGameState({
          waiting_for: prompt,
          derived: { combat_damage_normal_total: responseSpec.data.total },
        }),
        viewerInteraction: interaction === "stale schema"
          ? damageInteraction(
            data,
            { ...responseSpec, data: { ...responseSpec.data, total: data.total_damage } },
            candidateIds,
            submission.interactionId,
          )
          : null,
      });
      render(<DamageAssignmentModal data={data} />);

      expect(screen.getByRole("radio", { name: modeLabels.Normal })).toBeChecked();
      expect(screen.getByRole("heading", { name: "No Combat Damage to Assign" })).toBeInTheDocument();
      expect(button("Assign Damage")).toBeEnabled();
      fireEvent.click(screen.getByRole("radio", { name: modeLabels.AsThoughUnblocked }));
      expect(screen.getByRole("heading", { name: "Assign Damage" })).toBeInTheDocument();
      fireEvent.click(screen.getByRole("radio", { name: modeLabels.Normal }));
      confirmDamage([]);
    });

    it("offers a quantity-neutral bypass when the attacked planeswalker leaves combat", () => {
      setObjects([creature(10, "Lone Wolf", 2, 2), creature(20, "Beast", 3, 3)], 2);
      render(<DamageAssignmentModal data={{
        player: 0,
        attacker_id: 10,
        total_damage: 2,
        blockers: [{ blocker_id: 20, lethal_minimum: 3 }],
        assignment_modes: ["Normal", "AsThoughUnblocked"],
        trample: null,
        defending_player: 1,
        attack_target: planeswalkerTarget,
      }} />);

      expect(screen.getByRole("heading", { name: "Assign 2 Combat Damage" })).toBeInTheDocument();
      expect(button("Assign Damage")).toBeDisabled();
      fireEvent.click(button("Assign the remaining 2 damage to Beast"));
      expect(button("Assign Damage")).toBeEnabled();

      fireEvent.click(screen.getByRole("radio", { name: modeLabels.AsThoughUnblocked }));
      expect(screen.getByRole("heading", { name: "Assign Damage" })).toBeInTheDocument();
      fireEvent.click(button("Assign Damage"));
      expect(dispatchActionWithOutcome).toHaveBeenCalledExactlyOnceWith({
        type: "AssignCombatDamage",
        data: { mode: "AsThoughUnblocked", assignments: [], trample_damage: 0, controller_damage: 0 },
      });
    });

    it("requires the engine's total to confirm an ordinary split", () => {
      const fixture = submissions.find(({ board }) => board === "lastBlockerGone");
      if (!fixture) throw new Error("Missing the empty damage fixture");
      const { prompt } = fixture;
      useGameStore.setState({
        gameState: buildGameState({ waiting_for: prompt }),
        viewerInteraction: null,
      });
      render(<DamageAssignmentModal data={prompt.data} />);

      fireEvent.click(screen.getByRole("radio", { name: modeLabels.AsThoughUnblocked }));
      expect(button("Assign Damage")).toBeEnabled();
      fireEvent.click(screen.getByRole("radio", { name: modeLabels.Normal }));
      const confirm = button("Assign Damage");
      expect(confirm).toBeDisabled();
      fireEvent.click(confirm);
      expect(dispatchActionWithOutcome).not.toHaveBeenCalled();
    });

    it("treats an older prompt with no mode list as normal-only", () => {
      renderDamagePrompt({}, standardSuggestion);
      expect(screen.queryByRole("radio")).not.toBeInTheDocument();
      fireEvent.click(button(lethalFirstTitle));
      confirmDamage(standardSuggestion.assignments, standardSuggestion.trample_damage);
    });

    it("does not create a mode for an explicit empty offer", () => {
      renderDamagePrompt({ assignment_modes: [] }, standardSuggestion);
      expect(screen.queryByRole("radio")).not.toBeInTheDocument();
      expect(button("Assign Damage")).toBeDisabled();
    });
  });

  it("allows a trampler with insufficient damage for all blockers to assign no excess", () => {
    renderDamagePrompt({
      total_damage: 4,
      blockers: [
        { blocker_id: 20, lethal_minimum: 3 },
        { blocker_id: 21, lethal_minimum: 3 },
      ],
    });

    const assignButton = screen.getByRole("button", { name: "Assign Damage" });
    const incrementButtons = screen.getAllByRole("button", { name: "+" });

    expect(assignButton).toBeDisabled();

    fireEvent.click(incrementButtons[0]);
    fireEvent.click(incrementButtons[0]);
    fireEvent.click(incrementButtons[1]);
    fireEvent.click(incrementButtons[1]);

    expect(assignButton).toBeEnabled();

    fireEvent.click(assignButton);

    expect(dispatchActionWithOutcome).toHaveBeenCalledWith({
      type: "AssignCombatDamage",
      data: {
        mode: "Normal",
        assignments: [
          [20, 2],
          [21, 2],
        ],
        trample_damage: 0,
        controller_damage: 0,
      },
    });
  });

  describe("engine-suggested damage", () => {
    it("applies the Standard trample suggestion exactly", () => {
      renderDamagePrompt({}, standardSuggestion);
      fireEvent.click(button(lethalFirstTitle));
      confirmDamage(standardSuggestion.assignments, standardSuggestion.trample_damage, standardSuggestion.controller_damage);
    });

    it("applies the trample-over-planeswalkers suggestion exactly", () => {
      const suggestion: CombatDamageSplit = {
        assignments: [[20, 2], [21, 3]],
        trample_damage: 3,
        controller_damage: 2,
      };
      renderDamagePrompt({
        attack_target: planeswalkerTarget,
        trample: "OverPlaneswalkers",
        pw_loyalty: 3,
        pw_controller: 1,
      }, suggestion);
      fireEvent.click(button(lethalFirstTitle));
      confirmDamage(suggestion.assignments, suggestion.trample_damage, suggestion.controller_damage);
    });

    it("splits an unblocked trample-over-planeswalkers attacker between the planeswalker and its controller", () => {
      renderDamagePrompt({
        blockers: [],
        total_damage: 7,
        attack_target: planeswalkerTarget,
        trample: "OverPlaneswalkers",
        pw_loyalty: 3,
        pw_controller: 1,
      }, { assignments: [], trample_damage: 3, controller_damage: 4 }, 7);
      expect(screen.getByText("PW Controller (Trample Over PW)")).toBeInTheDocument();
      fireEvent.click(button(lethalFirstTitle));
      confirmDamage([], 3, 4);
    });

    it("replaces a conflicting draft and is idempotent", () => {
      renderDamagePrompt({
        attack_target: planeswalkerTarget,
        trample: "OverPlaneswalkers",
        pw_loyalty: 8,
        pw_controller: 1,
      }, standardSuggestion);
      const [guardA, , planeswalker, controller] = screen.getAllByRole("button", { name: "+" });
      for (const increment of [guardA, guardA, guardA, planeswalker, controller]) {
        fireEvent.click(increment);
      }

      const fill = button(lethalFirstTitle);
      const clearController = button("Clear damage assigned to PW Controller (Trample Over PW)");
      expect(clearController).toBeEnabled();
      expect(button("Assign Damage")).toBeDisabled();
      fireEvent.click(fill);
      expect(button("Assign Damage")).toBeEnabled();
      expect(clearController).toBeDisabled();
      fireEvent.click(fill);
      confirmDamage(standardSuggestion.assignments, standardSuggestion.trample_damage, standardSuggestion.controller_damage);
    });

    it("matches suggestion entries to blocker IDs regardless of entry order", () => {
      renderDamagePrompt({}, {
        ...standardSuggestion,
        assignments: [[21, 3], [20, 2]],
      });
      fireEvent.click(button(lethalFirstTitle));
      confirmDamage([[20, 2], [21, 3]], 5);
    });

    it("offers a touch-sized shortcut with a destination-neutral label and title", () => {
      renderDamagePrompt({}, standardSuggestion);
      const fill = button(lethalFirstTitle);
      expect(fill).toHaveTextContent("Lethal first");
      expect(fill).toHaveAttribute("title", lethalFirstTitle);
      expect(fill).toHaveClass("!min-h-11", "min-w-11");
    });

    it("hides an empty suggestion for a zero-blocker prompt without trample", () => {
      renderDamagePrompt({ blockers: [], trample: null, total_damage: 3 }, {
        assignments: [],
        trample_damage: 0,
        controller_damage: 0,
      }, 0);
      expect(screen.queryByRole("button", { name: lethalFirstTitle })).not.toBeInTheDocument();
    });

    it("hides controller spillover when the prompt still requires planeswalker loyalty", () => {
      renderDamagePrompt({
        attack_target: planeswalkerTarget,
        trample: "OverPlaneswalkers",
        pw_loyalty: 3,
        pw_controller: 1,
      }, {
        assignments: [[20, 2], [21, 3]],
        trample_damage: 0,
        controller_damage: 5,
      });
      expect(screen.queryByRole("button", { name: lethalFirstTitle })).not.toBeInTheDocument();
    });

    it("hides the shortcut when the engine sends no suggestion", () => {
      renderDamagePrompt();
      expect(screen.queryByText("Lethal first")).not.toBeInTheDocument();
      expect(screen.queryByRole("button", { name: lethalFirstTitle })).not.toBeInTheDocument();
    });
  });

  describe("row shortcuts", () => {
    it.each([
      { target: planeswalkerTarget, name: "Jace Beleren" },
      { target: battleTarget, name: "Invasion of Zendikar" },
      { target: playerTarget, name: "Defending Player" },
    ])("names the live $target.type in the Standard trample row and shortcuts", ({ target, name }) => {
      renderDamagePrompt({ attack_target: target });
      const label = `${name} (Trample)`;

      expect(screen.getByText(label)).toBeInTheDocument();
      expect(button(`Clear damage assigned to ${label}`)).toBeInTheDocument();
      expect(button(`Assign the remaining 10 damage to ${label}`)).toBeInTheDocument();
    });

    it("uses the lethal minimum, caps at remaining damage and disables lethal when satisfied or exhausted", () => {
      renderDamagePrompt({
        total_damage: 4,
        blockers: [
          { blocker_id: 20, lethal_minimum: 2 },
          { blocker_id: 21, lethal_minimum: 3 },
          { blocker_id: 22, lethal_minimum: 1 },
          { blocker_id: 23, lethal_minimum: 0 },
        ],
      });
      const lethalA = button("Assign lethal damage to Guard A");
      const lethalB = button("Assign lethal damage to Guard B");
      const lethalC = button("Assign lethal damage to Object 22");
      expect(button("Assign lethal damage to Object 23")).toBeDisabled();
      fireEvent.click(lethalA);
      expect(lethalA).toBeDisabled();
      fireEvent.click(lethalB);
      expect(lethalB).toBeDisabled();
      expect(lethalC).toBeDisabled();
      confirmDamage([[20, 2], [21, 2], [22, 0], [23, 0]]);
    });

    it("keeps an above-lethal value and clears another blocker row", () => {
      renderDamagePrompt({ total_damage: 5 });
      const [guardA, guardB] = screen.getAllByRole("button", { name: "+" });
      const clearB = button("Clear damage assigned to Guard B");
      expect(clearB).toBeDisabled();
      fireEvent.click(guardB);
      for (let i = 0; i < 3; i++) fireEvent.click(guardA);
      const lethalA = button("Assign lethal damage to Guard A");
      expect(lethalA).toBeDisabled();
      fireEvent.click(lethalA);
      fireEvent.click(clearB);
      expect(clearB).toBeDisabled();
      fireEvent.click(button("Assign the remaining 2 damage to Guard A"));
      confirmDamage([[20, 5], [21, 0]]);
    });

    it("clears the trample and controller rows", () => {
      renderDamagePrompt({
        attack_target: planeswalkerTarget,
        trample: "OverPlaneswalkers",
        pw_loyalty: 3,
        pw_controller: 1,
      });
      fireEvent.click(button("Assign lethal damage to Guard A"));
      fireEvent.click(button("Assign lethal damage to Guard B"));
      const [, , planeswalker] = screen.getAllByRole("button", { name: "+" });
      for (let i = 0; i < 3; i++) fireEvent.click(planeswalker);
      fireEvent.click(button("Assign the remaining 2 damage to PW Controller (Trample Over PW)"));
      const clearTrample = button("Clear damage assigned to Planeswalker (loyalty: 3)");
      const clearController = button("Clear damage assigned to PW Controller (Trample Over PW)");
      fireEvent.click(clearTrample);
      expect(clearTrample).toBeDisabled();
      fireEvent.click(clearController);
      expect(clearController).toBeDisabled();
      fireEvent.click(button("Assign the remaining 5 damage to Guard B"));
      confirmDamage([[20, 2], [21, 8]]);
    });
  });

  describe("assign the remaining damage", () => {
    // Colossal Dreadmaw (6/6): "Trample (This creature can deal excess combat damage to the
    // player or planeswalker it's attacking.)" blocked by Grizzly Bears (2/2).
    function renderDreadmawBlockedByBears() {
      setObjects([creature(10, "Colossal Dreadmaw", 6, 6), creature(20, "Grizzly Bears", 2, 2)], 6);
      render(
        <DamageAssignmentModal
          data={{
            player: 0,
            attacker_id: 10,
            total_damage: 6,
            blockers: [{ blocker_id: 20, lethal_minimum: 2 }],
            trample: "Standard",
            defending_player: 1,
            attack_target: { type: "Player", data: 1 },
          }}
        />,
      );
    }

    it("dumps the excess on the defending player once every blocker has lethal", () => {
      renderDreadmawBlockedByBears();

      // Reach guard: the shortcut's name tracks the live remaining amount.
      expect(
        screen.getByRole("button", { name: "Assign the remaining 6 damage to Defending Player (Trample)" }),
      ).toBeEnabled();

      const bearsIncrement = screen.getAllByRole("button", { name: "+" })[0];
      fireEvent.click(bearsIncrement);
      fireEvent.click(bearsIncrement);
      fireEvent.click(
        screen.getByRole("button", { name: "Assign the remaining 4 damage to Defending Player (Trample)" }),
      );

      // With nothing left to divide, every shortcut is disabled.
      const shortcuts = screen.getAllByRole("button", { name: /^Assign the remaining/ });
      expect(shortcuts).toHaveLength(2);
      for (const shortcut of shortcuts) expect(shortcut).toBeDisabled();

      const assignButton = screen.getByRole("button", { name: "Assign Damage" });
      expect(assignButton).toBeEnabled();
      fireEvent.click(assignButton);

      expect(dispatchActionWithOutcome).toHaveBeenCalledWith({
        type: "AssignCombatDamage",
        data: { mode: "Normal", assignments: [[20, 2]], trample_damage: 4, controller_damage: 0 },
      });
    });

    it("only moves points and leaves CR 702.19b lethal ordering to the gate", () => {
      renderDreadmawBlockedByBears();

      fireEvent.click(
        screen.getByRole("button", { name: "Assign the remaining 6 damage to Defending Player (Trample)" }),
      );

      const assignButton = screen.getByRole("button", { name: "Assign Damage" });
      expect(assignButton).toBeDisabled();
      fireEvent.click(assignButton);
      expect(dispatchActionWithOutcome).not.toHaveBeenCalled();
    });

    it("fills the planeswalker controller row under trample over planeswalkers", () => {
      // Thrasta, Tempest's Roar (7/7, "Trample, haste" / "Trample over planeswalkers")
      // attacking Jace Beleren (loyalty 3), blocked by Grizzly Bears.
      setObjects([
        creature(10, "Thrasta, Tempest's Roar", 7, 7),
        creature(20, "Grizzly Bears", 2, 2),
      ], 7);
      render(
        <DamageAssignmentModal
          data={{
            player: 0,
            attacker_id: 10,
            total_damage: 7,
            blockers: [{ blocker_id: 20, lethal_minimum: 2 }],
            trample: "OverPlaneswalkers",
            defending_player: 1,
            attack_target: { type: "Planeswalker", data: 30 },
            pw_loyalty: 3,
            pw_controller: 1,
          }}
        />,
      );

      const [bearsIncrement, planeswalkerIncrement] = screen.getAllByRole("button", { name: "+" });
      fireEvent.click(bearsIncrement);
      fireEvent.click(bearsIncrement);
      fireEvent.click(planeswalkerIncrement);
      fireEvent.click(planeswalkerIncrement);
      fireEvent.click(planeswalkerIncrement);
      fireEvent.click(
        screen.getByRole("button", { name: "Assign the remaining 2 damage to PW Controller (Trample Over PW)" }),
      );
      fireEvent.click(screen.getByRole("button", { name: "Assign Damage" }));

      expect(dispatchActionWithOutcome).toHaveBeenCalledWith({
        type: "AssignCombatDamage",
        data: { mode: "Normal", assignments: [[20, 2]], trample_damage: 3, controller_damage: 2 },
      });
    });

    it("is shared by the banding blocker division modal", () => {
      // CR 510.1d + CR 702.22k: Hill Giant (3/3) blocking a band of Benalish Hero
      // ("Banding (...)") and Grizzly Bears.
      setObjects([
        creature(40, "Hill Giant", 3, 3),
        creature(50, "Benalish Hero", 1, 1),
        creature(51, "Grizzly Bears", 2, 2),
      ]);
      render(
        <BlockerDamageAssignmentModal
          data={{ player: 0, blocker_id: 40, total_damage: 3, attackers: [50, 51] }}
        />,
      );

      fireEvent.click(
        screen.getByRole("button", { name: "Assign the remaining 3 damage to Benalish Hero" }),
      );
      fireEvent.click(screen.getByRole("button", { name: "Assign Damage" }));

      expect(dispatchActionWithOutcome).toHaveBeenCalledWith({
        type: "AssignBlockerDamage",
        data: {
          assignments: [
            [50, 3],
            [51, 0],
          ],
        },
      });
    });

    it("clears a banding assignment before moving the damage to another attacker", () => {
      render(
        <BlockerDamageAssignmentModal
          data={{ player: 0, blocker_id: 10, total_damage: 3, attackers: [20, 21] }}
        />,
      );
      fireEvent.click(button("Assign the remaining 3 damage to Guard A"));
      const clear = button("Clear damage assigned to Guard A");
      fireEvent.click(clear);
      expect(clear).toBeDisabled();
      fireEvent.click(button("Assign the remaining 3 damage to Guard B"));
      fireEvent.click(button("Assign Damage"));
      expect(dispatchActionWithOutcome).toHaveBeenCalledExactlyOnceWith({
        type: "AssignBlockerDamage",
        data: { assignments: [[20, 0], [21, 3]] },
      });
    });
  });

  describe("engine refusal", () => {
    // Thrasta, Tempest's Roar (7/7, "Trample, haste" / "Trample over planeswalkers") attacks
    // Jace Beleren; Lightning Bolt ("Lightning Bolt deals 3 damage to any target.") removes Jace
    // from combat, then Grizzly Bears blocks. The engine still publishes the trample-over-
    // planeswalkers prompt with Jace's controller and no loyalty, and no live attack target.
    function renderThrastaAfterJaceDeparts() {
      const prompt: DamageWaitingFor = {
        type: "AssignCombatDamage",
        data: {
          player: 0,
          attacker_id: 10,
          total_damage: 7,
          blockers: [{ blocker_id: 20, lethal_minimum: 2 }],
          trample: "OverPlaneswalkers",
          defending_player: 1,
          attack_target: planeswalkerTarget,
          pw_controller: 1,
        },
      };
      useGameStore.setState({
        gameState: buildGameState({
          objects: buildObjectMap(
            creature(10, "Thrasta, Tempest's Roar", 7, 7),
            creature(20, "Grizzly Bears", 2, 2),
          ),
          waiting_for: prompt,
          derived: {
            attack_targets: {},
            combat_damage_normal_total: 7,
            combat_damage_suggestion: { assignments: [[20, 2]], trample_damage: 0, controller_damage: 5 },
          },
        }),
      });
      render(<DamageAssignmentModal data={prompt.data} />);
    }

    it("shows the departed-planeswalker division again with its draft after the engine refuses it", async () => {
      const refusal = new Error("Combat damage division names the defending player twice");
      vi.mocked(dispatchActionWithOutcome).mockResolvedValueOnce({ status: "refused", error: refusal });
      renderThrastaAfterJaceDeparts();

      // 2 to the Bears, 2 to the departed planeswalker's row and 3 to its controller: the
      // advisory gate allows it, and the engine validator refuses it.
      fireEvent.click(button("Assign lethal damage to Grizzly Bears"));
      const [, planeswalkerIncrement] = screen.getAllByRole("button", { name: "+" });
      fireEvent.click(planeswalkerIncrement);
      fireEvent.click(planeswalkerIncrement);
      fireEvent.click(button("Assign the remaining 3 damage to PW Controller (Trample Over PW)"));
      const refusedAction: DamageAction = {
        type: "AssignCombatDamage",
        data: { mode: "Normal", assignments: [[20, 2]], trample_damage: 2, controller_damage: 3 },
      };
      const confirm = button("Assign Damage");
      expect(confirm).toBeEnabled();
      fireEvent.click(confirm);
      fireEvent.click(confirm);
      expect(screen.queryByRole("button", { name: "Assign Damage" })).not.toBeInTheDocument();
      expect(dispatchActionWithOutcome).toHaveBeenCalledExactlyOnceWith(refusedAction);

      // The refusal is reported and the modal returns with the refused draft.
      expect(await screen.findByRole("button", { name: "Assign Damage" })).toBeEnabled();
      expect(reportActionError).toHaveBeenCalledExactlyOnceWith(refusal, refusedAction);
      expect(screen.getByText(/Remaining: 0/)).toBeInTheDocument();

      // Clearing the planeswalker row frees exactly its 2 damage: the Bears' 2 and the
      // controller's 3 survived the refusal.
      fireEvent.click(button("Clear damage assigned to Planeswalker (loyalty: 0)"));
      fireEvent.click(button("Assign the remaining 2 damage to PW Controller (Trample Over PW)"));
      const applied = Promise.resolve({ status: "applied" } as const);
      vi.mocked(dispatchActionWithOutcome).mockReturnValueOnce(applied);
      fireEvent.click(button("Assign Damage"));
      expect(dispatchActionWithOutcome).toHaveBeenLastCalledWith({
        type: "AssignCombatDamage",
        data: { mode: "Normal", assignments: [[20, 2]], trample_damage: 0, controller_damage: 5 },
      });
      expect(dispatchActionWithOutcome).toHaveBeenCalledTimes(2);
      await act(async () => {
        await applied;
      });
      expect(screen.queryByRole("button", { name: "Assign Damage" })).not.toBeInTheDocument();
      expect(reportActionError).toHaveBeenCalledOnce();
    });

    it("keeps a superseded division hidden without reporting it", async () => {
      const superseded = Promise.resolve({ status: "superseded", cause: "later-board" } as const);
      vi.mocked(dispatchActionWithOutcome).mockReturnValueOnce(superseded);
      renderThrastaAfterJaceDeparts();

      fireEvent.click(button(lethalFirstTitle));
      fireEvent.click(button("Assign Damage"));
      expect(dispatchActionWithOutcome).toHaveBeenCalledExactlyOnceWith({
        type: "AssignCombatDamage",
        data: { mode: "Normal", assignments: [[20, 2]], trample_damage: 0, controller_damage: 5 },
      });
      await act(async () => {
        await superseded;
      });
      expect(screen.queryByRole("button", { name: "Assign Damage" })).not.toBeInTheDocument();
      expect(reportActionError).not.toHaveBeenCalled();
    });

    it("shows a refused banding division again with its draft", async () => {
      // CR 510.1d + CR 702.22k: Hill Giant (3/3) blocking a band of Benalish Hero
      // ("Banding (...)") and Grizzly Bears.
      setObjects([
        creature(40, "Hill Giant", 3, 3),
        creature(50, "Benalish Hero", 1, 1),
        creature(51, "Grizzly Bears", 2, 2),
      ]);
      const refusal = new Error("The engine refused the division");
      vi.mocked(dispatchActionWithOutcome).mockResolvedValueOnce({ status: "refused", error: refusal });
      render(
        <BlockerDamageAssignmentModal
          data={{ player: 0, blocker_id: 40, total_damage: 3, attackers: [50, 51] }}
        />,
      );

      fireEvent.click(button("Assign the remaining 3 damage to Benalish Hero"));
      fireEvent.click(button("Assign Damage"));
      expect(screen.queryByRole("button", { name: "Assign Damage" })).not.toBeInTheDocument();
      const action: GameAction = { type: "AssignBlockerDamage", data: { assignments: [[50, 3], [51, 0]] } };
      expect(dispatchActionWithOutcome).toHaveBeenCalledExactlyOnceWith(action);

      fireEvent.click(await screen.findByRole("button", { name: "Assign Damage" }));
      expect(reportActionError).toHaveBeenCalledExactlyOnceWith(refusal, action);
      expect(dispatchActionWithOutcome).toHaveBeenCalledTimes(2);
      expect(dispatchActionWithOutcome).toHaveBeenLastCalledWith(action);
    });
  });
});

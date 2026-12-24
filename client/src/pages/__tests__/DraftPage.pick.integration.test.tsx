// @vitest-environment happy-dom

import type { ReactNode } from "react";
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { MemoryRouter } from "react-router";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type {
  DraftCardInstance,
  DraftPlayerView,
  FifoEffectOptions,
  FifoPlayerView,
} from "../../adapter/draft-adapter";
import type * as WasmAdapterModule from "../../adapter/wasm-adapter";
import { DRAFT_WORKSPACE_PREFERENCES_KEY } from "../../constants/storage";
import { createDefaultDraftWorkspacePreferences } from "../../components/draft/workspace/workspacePreferences";

const wasm = vi.hoisted(() => ({
  ...(() => {
    Object.assign(globalThis, {
      __DEFAULT_MULTIPLAYER_SERVER_URL__: "wss://lobby.phase-rs.dev/ws",
      __TELEMETRY_URL__: "",
    });
    return {};
  })(),
  default: vi.fn(async () => undefined),
  start_quick_draft: vi.fn(),
  load_card_database: vi.fn((_cardData: Uint8Array) => 0),
  set_draft_pick_enhancements: vi.fn(),
  submit_pick: vi.fn(),
  submit_pick_with_draft_effect: vi.fn(),
  submit_deck: vi.fn(),
  auto_pick: vi.fn(),
  suggest_deck: vi.fn(),
  export_draft_session: vi.fn(() => "session"),
  local_fifo_select: vi.fn(),
  local_fifo_auto_select: vi.fn(),
  local_fifo_submit_deck: vi.fn(),
  resolve_deck_registration: vi.fn((_json: string): unknown => null),
}));

const persistence = vi.hoisted(() => ({
  cleanupQuickDraftLifecycle: vi.fn(async () => undefined),
  drainQuickDraftPersistence: vi.fn(async () => undefined),
  inspectActiveQuickDraftLifecycle: vi.fn(async () => null),
  loadDraftRun: vi.fn(async () => null),
  loadQuickDraftSession: vi.fn(async () => null),
  persistQuickDraftSnapshot: vi.fn(async () => undefined),
  publishInitialDraftMatch: vi.fn(async () => undefined),
  publishStagedDraftMatch: vi.fn(async () => undefined),
  recordDraftMatchResult: vi.fn(async () => null),
  runLimits: vi.fn(() => ({ maxWins: 1, maxLosses: 1 })),
}));

const formatGate = vi.hoisted(() => ({
  evaluate: vi.fn<WasmAdapterModule.WasmAdapter["evaluateDeckFormatGate"]>(),
}));

vi.mock("@wasm/draft", () => wasm);
vi.mock("../../adapter/wasm-adapter", async (importOriginal) => ({
  ...await importOriginal<typeof WasmAdapterModule>(),
  getSharedAdapter: () => ({ evaluateDeckFormatGate: formatGate.evaluate }),
}));
vi.mock("../../services/quickDraftPersistence", () => persistence);
vi.mock("../../services/engineRuntime", () => ({
  ensureCardDatabase: vi.fn(async () => 0),
  ensureCardLocale: vi.fn(async () => new Map()),
  getCardFaceData: vi.fn(async () => null),
  getCardParseDetails: vi.fn(async () => null),
  getCardRulings: vi.fn(async () => []),
}));
vi.mock("../../hooks/useCardImage", () => ({ useCardImage: () => ({ src: null, isLoading: false }) }));
vi.mock("../../components/chrome/ScreenChrome", () => ({ ScreenChrome: () => null }));
vi.mock("../../components/menu/MenuShell", () => ({ MenuShell: ({ children }: { children: ReactNode }) => <>{children}</> }));
vi.mock("../../components/draft/DraftSteps", () => ({ DraftSteps: () => null }));
vi.mock("../../components/card/HoverCardPreview", () => ({ HoverCardPreview: () => null }));
vi.mock("../../components/draft/BotDifficultySelector", () => ({ BotDifficultySelector: () => null }));
vi.mock("../../components/draft/CubeSetupPanel", () => ({ CubeSetupPanel: () => null }));
vi.mock("../../components/draft/SetSelector", () => ({ SetSelector: () => null }));
vi.mock("../../components/draft/LimitedDeckBuilder", () => ({ LimitedDeckBuilder: () => null }));
vi.mock("../../components/draft/SealedPackOpening", () => ({ SealedPackOpening: () => null }));
vi.mock("../../components/draft/DraftIntro", () => ({
  DraftIntro: ({ onContinue }: { onContinue(): void }) => <button type="button" onClick={onContinue}>Continue</button>,
}));

import { useDraftStore } from "../../stores/draftStore";
import { resolveDeckRegistrationFake } from "../../test/helpers/draftWorkspaceEngineFake";
import { DraftPage } from "../DraftPage";

function card(instanceId: string): DraftCardInstance {
  return {
    instance_id: instanceId, name: instanceId, set_code: "TST", collector_number: instanceId,
    rarity: "common", colors: [], cmc: 1, type_line: "Card",
  };
}

/**
 * Cogwork Librarian (CNS #58), whose Oracle text the engine reads as its one
 * additional-pick draft effect:
 *   Draft this card face up.
 *   As you draft a card, you may draft an additional card from that booster
 *   pack. If you do, put this card into that booster pack.
 */
function cogworkLibrarian(): DraftCardInstance {
  return {
    instance_id: "cogwork", name: "Cogwork Librarian", set_code: "CNS", collector_number: "58",
    rarity: "common", colors: [], cmc: 4, type_line: "Artifact Creature — Construct",
    draft_effect: "additional_pick",
  };
}

/** The engine-issued id of the session a started Quick draft carries. */
const SESSION_ID = "local-0123456789abcdef";
/** The live prompt of the started draft's head. */
const STARTED_PROMPT = { session_id: SESSION_ID, seat: 0, generation: 3 };

/** Seat 0's FIFO record: a held head under the started prompt, taking one card a step. */
function fifoRecord(effects: FifoEffectOptions | null = null): FifoPlayerView {
  return {
    state: { session_id: SESSION_ID, revision: 1, paused: null, review_clock: null },
    progress: { completed_steps: 0, round_completed_steps: 0 },
    queue_count: 1,
    head: { pack_id: 0, opening_seat: 0, round: 0, original_size: 14 },
    prompt_id: STARTED_PROMPT,
    requirements: { picks: 1, burns: 0 },
    effects,
    clock: null,
  };
}

/**
 * Seat 0's view of a started local FIFO draft: a literal that passes the
 * client's FIFO wire check. It keeps the started prompt unless `fifo` replaces
 * part of the record, as the engine's answer to an accepted selection does.
 */
function view({ pool = [], pack = [card("picked")], effects = null, fifo = {} }: { pool?: DraftCardInstance[]; pack?: DraftCardInstance[]; effects?: FifoEffectOptions | null; fifo?: Partial<FifoPlayerView> } = {}): DraftPlayerView {
  return {
    status: "Drafting", kind: "Quick", launch_capability: "None", distribution: "PickAndPass", commanders_required: 0, pool, current_pack: pack, draft_effects: [],
    pool_groups: {
      color_groups: [], type_groups: [], cmc_groups: [], rarity_groups: [],
      type_filter_options: [], color_filter_options: [],
      color_counts: { white: 0, blue: 0, black: 0, red: 0, green: 0 },
      workspace_capabilities: { rarity_group_order: null },
      workspace_row_classification: { creature_instance_ids: [], noncreature_instance_ids: [] },
    },
    seats: [], current_pack_number: 1, pick_number: 1, pass_direction: "Left",
    cards_per_pack: 14, required_pick_count: 1, pick_selection_mode: "Direct", pick_steps_per_pack: 14, pack_count: 3, min_deck_size: 40, addable_cards: [],
    timer_remaining_ms: null, standings: [], current_round: 0, next_pairing_round: 1, tournament_format: "Swiss",
    pod_policy: "Casual", pairings: [], match_config: { match_type: "Bo1" },
    flow: "FifoAsync",
    fifo: { ...fifoRecord(effects), ...fifo },
  } as DraftPlayerView;
}

/**
 * The engine's answer to an accepted selection that empties seat 0's queue:
 * the head pack passed on with no pack behind it, so draft-core clears the
 * prompt, and the record holds no head and no prompt.
 */
function drained(pool: DraftCardInstance[]): DraftPlayerView {
  return view({ pool, pack: [], fifo: { queue_count: 0, head: null, prompt_id: null } });
}

/** The selection the store sent the local FIFO runtime on its `call`th select. */
function selection(call = 0): unknown {
  return JSON.parse(wasm.local_fifo_select.mock.calls[call]![1] as string);
}

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((resolvePromise) => { resolve = resolvePromise; });
  return { promise, resolve };
}

async function renderDraft(initialView = view()) {
  wasm.start_quick_draft.mockReturnValue({ owner: 7, view: initialView });
  await useDraftStore.getState().startDraft("pool", "TST", "Test", 2);
  expect(fetch).toHaveBeenCalledWith(__CARD_DATA_URL__);
  expect(new TextDecoder().decode(wasm.load_card_database.mock.lastCall![0])).toBe("{}");
  render(<MemoryRouter><DraftPage /></MemoryRouter>);
  fireEvent.click(screen.getByRole("button", { name: "Continue" }));
  await screen.findByTestId("pack-sequence");
}

function prepareDrag(instanceId = "picked") {
  const source = document.querySelector<HTMLElement>(`[data-instance-id="${instanceId}"]`)!;
  const target = document.querySelector<HTMLElement>('[data-drop-target="collapsed-sideboard"]')!;
  expect(source).not.toBeNull();
  expect(target).not.toBeNull();
  const sideboard = target.closest('section[data-zone="sideboard"]');
  expect(sideboard).not.toBeNull();
  expect(sideboard).toContainElement(target);
  source.setPointerCapture = vi.fn();
  source.releasePointerCapture = vi.fn();
  target.getBoundingClientRect = () => ({
    left: 0, top: 0, right: 300, bottom: 300, width: 300, height: 300,
    x: 0, y: 0, toJSON: () => ({}),
  } as DOMRect);
  return { source, target, release: source.releasePointerCapture as ReturnType<typeof vi.fn> };
}

function dragToTarget(source: HTMLElement, target: HTMLElement) {
  fireEvent.pointerDown(source, { button: 0, clientX: 10, clientY: 10, isPrimary: true, pointerId: 12, pointerType: "mouse" });
  expect(source.setPointerCapture).toHaveBeenCalledWith(12);
  fireEvent.pointerMove(source, { clientX: 30, clientY: 30, pointerId: 12, pointerType: "mouse" });
  expect(target).toHaveAttribute("data-drop-state", "active");
  fireEvent.pointerUp(source, { clientX: 30, clientY: 30, pointerId: 12, pointerType: "mouse" });
}

describe("DraftPage production pick integration", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    formatGate.evaluate.mockReset();
    wasm.resolve_deck_registration.mockImplementation((json) => resolveDeckRegistrationFake(JSON.parse(json)));
    useDraftStore.getState().reset();
    vi.stubGlobal("fetch", vi.fn<typeof fetch>(async (input) => {
      expect(input).toBe(__CARD_DATA_URL__);
      return new Response("{}", {
        status: 200,
        headers: { "Content-Type": "application/json" },
      });
    }));
    localStorage.setItem(DRAFT_WORKSPACE_PREFERENCES_KEY, JSON.stringify({
      ...createDefaultDraftWorkspacePreferences(), explicitView: "board", sideboardCollapsed: true,
    }));
  });

  afterEach(() => {
    cleanup();
    useDraftStore.getState().reset();
    vi.unstubAllGlobals();
    localStorage.clear();
  });

  it("drags_a_rendered_pack_card_through_the_real_store_to_the_collapsed_sideboard_column", async () => {
    const result = deferred<DraftPlayerView>();
    wasm.local_fifo_select.mockReturnValue(result.promise);
    await renderDraft();
    const { source, target, release } = prepareDrag();

    dragToTarget(source, target);
    await waitFor(() => expect(wasm.local_fifo_select).toHaveBeenCalledOnce());
    expect(wasm.local_fifo_select.mock.calls[0]![0]).toBe(7);
    expect(selection()).toEqual({
      prompt_id: STARTED_PROMPT,
      picked_card_instance_ids: ["picked"],
      burned_card_instance_ids: [],
      effect_card_instance_ids: [],
    });
    expect(release).toHaveBeenCalledTimes(1);
    expect(useDraftStore.getState()).toMatchObject({ pickInteractionLocked: true });
    expect(useDraftStore.getState().workspaceState?.placements.picked).toBeUndefined();

    await act(async () => result.resolve(drained([card("picked")])));
    await waitFor(() => expect(useDraftStore.getState().workspaceState?.placements.picked).toMatchObject({ zone: "sideboard", column: 0 }));
    // The engine cleared the prompt with the drained queue, and the pack
    // surface cleared the departing card with it: the page announces the pick
    // and waits for the next pack.
    expect(useDraftStore.getState()).toMatchObject({
      interactionGenerationCause: "accepted-selection", pickInteractionLocked: false, pendingPickIntent: null,
    });
    expect(await screen.findByText("Picked picked.")).toBeInTheDocument();
    expect(screen.getByText("Waiting for next pack...")).toBeInTheDocument();
    expect(document.querySelector('[data-instance-id="picked"]')).toBeNull();
    expect(document.querySelector('[data-visual-state="failure-restored"]')).toBeNull();
  });

  it("settles_a_drag_whose_accepted_selection_advances_the_prompt_as_picked", async () => {
    const result = deferred<DraftPlayerView>();
    wasm.local_fifo_select.mockReturnValue(result.promise);
    await renderDraft();
    const { source, target } = prepareDrag();
    dragToTarget(source, target);
    await waitFor(() => expect(useDraftStore.getState().pickInteractionLocked).toBe(true));
    const generation = useDraftStore.getState().interactionGeneration;

    const advanced = view({ pool: [card("picked")], pack: [card("next")] }) as DraftPlayerView & { fifo: FifoPlayerView };
    await act(async () => result.resolve({
      ...advanced,
      fifo: { ...advanced.fifo, prompt_id: { ...STARTED_PROMPT, generation: STARTED_PROMPT.generation + 1 } },
    } as DraftPlayerView));

    expect(useDraftStore.getState()).toMatchObject({
      interactionGenerationCause: "accepted-selection", pickInteractionLocked: false, pendingPickIntent: null,
    });
    expect(useDraftStore.getState().interactionGeneration).toBeGreaterThan(generation);
    await waitFor(() => expect(useDraftStore.getState().workspaceState?.placements.picked).toMatchObject({ zone: "sideboard", column: 0 }));
    expect(await screen.findByText("Picked picked.")).toBeInTheDocument();
    expect(document.querySelector('[data-visual-state="failure-restored"]')).toBeNull();
  });

  it("joins_owned_unlock_with_explicit_rejection_without_inserting_or_leaving", async () => {
    const result = deferred<DraftPlayerView>();
    wasm.local_fifo_select.mockReturnValue(result.promise);
    await renderDraft();
    const { source, target, release } = prepareDrag();
    dragToTarget(source, target);
    expect(useDraftStore.getState().pickInteractionLocked).toBe(true);

    await act(async () => result.resolve(view()));
    await waitFor(() => expect(document.querySelector('[data-instance-id="picked"]')?.getAttribute("data-visual-state")).toBe("failure-restored"));
    expect(release).toHaveBeenCalledTimes(1);
    expect(useDraftStore.getState().workspaceState?.placements.picked).toBeUndefined();
    expect(document.querySelector('[data-visual-state="leaving"]')).toBeNull();
  });

  it("settles_clean_unowned_busy_without_a_lock_edge_or_failure_state", async () => {
    // Simulate format admission at its adapter boundary to isolate pick sequencing.
    formatGate.evaluate.mockResolvedValueOnce({ compatible: true, reasons: [] });
    const submission = deferred<DraftPlayerView>();
    wasm.local_fifo_submit_deck.mockReturnValue(submission.promise);
    await renderDraft();
    const privateOperation = useDraftStore.getState().submitDeck();
    expect(formatGate.evaluate).toHaveBeenCalledOnce();
    expect(formatGate.evaluate).toHaveBeenCalledWith({
      main_deck: [], sideboard: [], commander: [], companion: [], planar_deck: [],
      scheme_deck: [], signature_spell: [], draft_set_codes: [],
      min_deck_size: 40, selected_format: "Limited", selected_match_type: "Bo1", player_count: 2,
    });
    await waitFor(() => expect(wasm.local_fifo_submit_deck).toHaveBeenCalledOnce());
    expect(formatGate.evaluate.mock.invocationCallOrder[0])
      .toBeLessThan(wasm.local_fifo_submit_deck.mock.invocationCallOrder[0]!);
    const { source, target, release } = prepareDrag();
    dragToTarget(source, target);

    await waitFor(() => expect(document.querySelector('[data-instance-id="picked"]')?.getAttribute("data-visual-state")).toBe("selected"));
    expect(wasm.local_fifo_select).not.toHaveBeenCalled();
    expect(release).toHaveBeenCalledTimes(1);
    expect(useDraftStore.getState()).toMatchObject({ pickInteractionLocked: false, pendingPickIntent: null });
    expect(useDraftStore.getState().workspaceState?.placements.picked).toBeUndefined();

    submission.resolve(view());
    await privateOperation;
  });

  it("rejects_format_gate_before_the_draft_lease_and_releases_busy_for_a_real_pick", async () => {
    formatGate.evaluate.mockResolvedValueOnce({ compatible: false, reasons: ["fixture format rejection"] });
    await renderDraft();
    const workspaceBefore = useDraftStore.getState().workspaceState;
    const viewBefore = useDraftStore.getState().view;

    await expect(useDraftStore.getState().submitDeck()).rejects.toThrow("fixture format rejection");
    expect(formatGate.evaluate).toHaveBeenCalledOnce();
    expect(formatGate.evaluate).toHaveBeenCalledWith({
      main_deck: [], sideboard: [], commander: [], companion: [], planar_deck: [],
      scheme_deck: [], signature_spell: [], draft_set_codes: [],
      min_deck_size: 40, selected_format: "Limited", selected_match_type: "Bo1", player_count: 2,
    });
    expect(wasm.local_fifo_submit_deck).not.toHaveBeenCalled();
    expect(useDraftStore.getState().workspaceState).toBe(workspaceBefore);
    expect(useDraftStore.getState().view).toBe(viewBefore);
    expect(useDraftStore.getState()).toMatchObject({ phase: "drafting", pickInteractionLocked: false, pendingPickIntent: null });

    wasm.local_fifo_select.mockReturnValue(drained([card("picked")]));
    const { source, target, release } = prepareDrag();
    dragToTarget(source, target);
    await waitFor(() => expect(wasm.local_fifo_select).toHaveBeenCalledOnce());
    expect(selection()).toMatchObject({ prompt_id: STARTED_PROMPT, picked_card_instance_ids: ["picked"] });
    await waitFor(() => expect(useDraftStore.getState().workspaceState?.placements.picked).toMatchObject({ zone: "sideboard", column: 0 }));
    expect(release).toHaveBeenCalledTimes(1);
    expect(useDraftStore.getState()).toMatchObject({ pickInteractionLocked: false, pendingPickIntent: null });
    expect(wasm.local_fifo_submit_deck).not.toHaveBeenCalled();
  });

  const preExistingPicked = { ...card("picked"), cmc: 0 };

  it.each([
    ["pre-existing", [preExistingPicked], [preExistingPicked], "sideboard"],
    ["duplicate", [], [card("picked"), card("picked")], undefined],
    ["missing", [], [card("other")], undefined],
    ["unchanged", [card("existing")], [card("existing")], undefined],
  ] as const)("rejects_%s_adapter_acknowledgment_through_the_real_page", async (label, beforePool, afterPool, existingZone) => {
    const pack = [label === "pre-existing" ? preExistingPicked : card("picked")];
    // The board groups by color, and a colorless card's column is the last of six. A drag to the
    // collapsed sideboard keeps the column a card already has; a new card starts in the first.
    const column = label === "pre-existing" ? 5 : 0;
    wasm.local_fifo_select.mockReturnValue(view({ pool: [...afterPool], pack }));
    await renderDraft(view({ pool: [...beforePool], pack }));
    if (label === "pre-existing") {
      expect(useDraftStore.getState().workspaceState?.placements.picked).toMatchObject({ zone: "sideboard", column });
    }
    const workspaceBefore = useDraftStore.getState().workspaceState;
    const intents: unknown[] = [];
    const unsubscribe = useDraftStore.subscribe((state) => {
      if (state.pendingPickIntent !== null) intents.push(state.pendingPickIntent);
    });
    const { source, target, release } = prepareDrag();

    dragToTarget(source, target);
    await waitFor(() => expect(wasm.local_fifo_select).toHaveBeenCalledOnce());
    expect(selection()).toMatchObject({ picked_card_instance_ids: ["picked"] });
    await waitFor(() => expect(document.querySelector('[data-instance-id="picked"]')?.getAttribute("data-visual-state")).toBe("failure-restored"));
    unsubscribe();

    expect(intents).toContainEqual({ kind: "pick", instanceIds: ["picked"], destination: "sideboard", placementHint: { column } });
    expect(release).toHaveBeenCalledTimes(1);
    expect(useDraftStore.getState()).toMatchObject({ pickInteractionLocked: false, pendingPickIntent: null });
    expect(useDraftStore.getState().workspaceState).toBe(workspaceBefore);
    expect(useDraftStore.getState().workspaceState?.placements.picked?.zone).toBe(existingZone);
    expect(document.querySelector('[data-visual-state="leaving"]')).toBeNull();
  });

  it("rejects_partial_two_card_effect_atomically_through_the_real_page", async () => {
    const librarian = cogworkLibrarian();
    const first = card("first");
    const second = card("second");
    // CR 905.2c: the Librarian is drafted face up; using it takes one card
    // plus its additional card, the two picks the engine publishes.
    const effects = { card_instance_ids: ["cogwork"], requirements: [{ picks: 2, burns: 0 }] };
    const initialView = view({ pool: [librarian], pack: [first, second], effects });
    wasm.local_fifo_select.mockReturnValue(view({ pool: [librarian, first], pack: [first, second], effects }));
    await renderDraft(initialView);
    const workspaceBefore = useDraftStore.getState().workspaceState;
    fireEvent.click(screen.getByRole("checkbox", { name: "Cogwork Librarian" }));
    fireEvent.click(screen.getByRole("button", { name: "first" }));
    // A partial selection, one card where the engine publishes two, is refused
    // before it reaches the engine.
    fireEvent.click(screen.getByRole("button", { name: "Pick first to Deck" }));
    expect(wasm.local_fifo_select).not.toHaveBeenCalled();
    expect(useDraftStore.getState().workspaceState).toBe(workspaceBefore);
    fireEvent.click(screen.getByRole("button", { name: "second" }));
    const { source, target, release } = prepareDrag("first");

    dragToTarget(source, target);
    await waitFor(() => expect(wasm.local_fifo_select).toHaveBeenCalledOnce());
    expect(selection()).toEqual({
      prompt_id: STARTED_PROMPT,
      picked_card_instance_ids: ["first", "second"],
      burned_card_instance_ids: [],
      effect_card_instance_ids: ["cogwork"],
    });
    await waitFor(() => expect(document.querySelector('[data-instance-id="first"]')?.getAttribute("data-visual-state")).toBe("failure-restored"));

    expect(document.querySelector('[data-instance-id="second"]')).toHaveAttribute("data-visual-state", "failure-restored");
    expect(release).toHaveBeenCalledTimes(1);
    expect(useDraftStore.getState()).toMatchObject({ pickInteractionLocked: false, pendingPickIntent: null });
    expect(useDraftStore.getState().workspaceState).toBe(workspaceBefore);
    expect(useDraftStore.getState().workspaceState?.placements.first).toBeUndefined();
    expect(useDraftStore.getState().workspaceState?.placements.second).toBeUndefined();
    expect(document.querySelector('[data-visual-state="leaving"]')).toBeNull();
  });

  it("ignores_a_stale_adapter_result_after_synchronous_lifecycle_replacement", async () => {
    await renderDraft();
    wasm.local_fifo_select.mockImplementation(() => {
      useDraftStore.getState().reset();
      return drained([card("picked")]);
    });
    const { source, target, release } = prepareDrag();

    dragToTarget(source, target);
    await waitFor(() => expect(wasm.local_fifo_select).toHaveBeenCalledOnce());
    expect(selection()).toMatchObject({ picked_card_instance_ids: ["picked"] });
    await waitFor(() => expect(useDraftStore.getState().phase).toBe("setup"));

    expect(release).toHaveBeenCalledTimes(1);
    expect(useDraftStore.getState()).toMatchObject({ workspaceState: null, pickInteractionLocked: false, pendingPickIntent: null });
    expect(document.querySelector('[data-visual-state="failure-restored"]')).toBeNull();
    expect(document.querySelector('[data-visual-state="leaving"]')).toBeNull();
  });

  it("keeps_a_new_generation_authoritative_when_the_old_adapter_result_arrives", async () => {
    const oldResult = deferred<DraftPlayerView>();
    wasm.local_fifo_select.mockReturnValue(oldResult.promise);
    await renderDraft();
    const { source, target, release } = prepareDrag();
    dragToTarget(source, target);
    await waitFor(() => expect(useDraftStore.getState().pickInteractionLocked).toBe(true));
    const oldGeneration = useDraftStore.getState().interactionGeneration;

    act(() => useDraftStore.getState().reset());
    const replacementGeneration = useDraftStore.getState().interactionGeneration;
    expect(replacementGeneration).toBeGreaterThan(oldGeneration);
    expect(useDraftStore.getState()).toMatchObject({ workspaceState: null, pickInteractionLocked: false, pendingPickIntent: null });

    await act(async () => oldResult.resolve(drained([card("picked")])));
    expect(release).toHaveBeenCalledTimes(1);
    expect(useDraftStore.getState()).toMatchObject({ interactionGeneration: replacementGeneration, pickInteractionLocked: false, pendingPickIntent: null });
    expect(useDraftStore.getState().workspaceState).toBeNull();

    wasm.start_quick_draft.mockReturnValue({ owner: 7, view: view({ pack: [card("replacement")] }) });
    await act(async () => useDraftStore.getState().startDraft("pool", "TST", "Replacement", 2));
    expect(document.querySelector('[data-instance-id="replacement"]')).not.toBeNull();
    expect(useDraftStore.getState().view?.current_pack?.map((entry) => entry.instance_id)).toEqual(["replacement"]);
    expect(useDraftStore.getState().workspaceState?.placements.replacement).toBeUndefined();
    expect(useDraftStore.getState().workspaceState?.placements.picked).toBeUndefined();
    expect(document.querySelector('[data-instance-id="replacement"]')).not.toHaveAttribute("data-visual-state", "failure-restored");
    expect(document.querySelector('[data-visual-state="leaving"]')).toBeNull();
  });

  it("renders_a_started_quick_drafts_own_progress_and_queue", async () => {
    const width = window.innerWidth;
    const height = window.innerHeight;
    Object.defineProperty(window, "innerWidth", { configurable: true, writable: true, value: 1440 });
    Object.defineProperty(window, "innerHeight", { configurable: true, writable: true, value: 900 });
    try {
      // The seat's own position: 16 steps in all, 2 of them this round. A
      // reader of the wrong field fills 14 pips and counts 17; a reader of the
      // legacy `pick_number` shows Pick 1, no pips and no queue.
      await renderDraft({
        ...view(),
        current_pack_number: 1,
        pick_number: 0,
        pack_pick_steps: [14, 14, 14],
        fifo: { ...fifoRecord(), progress: { completed_steps: 16, round_completed_steps: 2 }, queue_count: 3 },
      } as DraftPlayerView);

      expect(document.querySelector("[data-draft-progress]")).not.toBeNull();
      expect(useDraftStore.getState().runtime).toEqual({ kind: "local-fifo", owner: 7 });
      expect(screen.getByText("Pack 2 Pick 3")).toBeInTheDocument();
      expect(screen.getByText("3 packs in your queue")).toBeInTheDocument();
      // The two classes a filled pip carries; no pip carries a bare `bg-amber-400`.
      const pips = [...document.querySelectorAll('[data-pack-number="2"][data-pick-number]')];
      const filled = pips.filter((pip) => (
        pip.classList.contains("bg-amber-400/50") || pip.classList.contains("bg-amber-400/90")
      ));
      expect(filled).toHaveLength(2);
      const counter = document.querySelector("[data-draft-progress-counter]");
      expect(counter?.children[0]?.textContent).toBe("3");
      expect(counter?.children[1]?.textContent).toBe("/14");
    } finally {
      Object.defineProperty(window, "innerWidth", { configurable: true, writable: true, value: width });
      Object.defineProperty(window, "innerHeight", { configurable: true, writable: true, value: height });
    }
  });
});

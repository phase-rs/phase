import { WIRE_PROTOCOL_VERSION as GENERATED_VERSION } from "../../generated/protocol-versions";
import { describe, it, expect } from "vitest";

import {
  LOBBY_PROTOCOL_VERSION,
  MIN_LOBBY_PROTOCOL_FOR_DANDAN,
  MIN_LOBBY_PROTOCOL_FOR_EMPEROR,
  MIN_LOBBY_PROTOCOL_FOR_EMPEROR_COMMANDER,
  MIN_LOBBY_PROTOCOL_FOR_STAR_COMMANDER,
  MIN_LOBBY_PROTOCOL_FOR_FREEFORM_FORMATS,
  MIN_LOBBY_PROTOCOL_FOR_MULTI_HEADED_GIANT,
  MIN_LOBBY_PROTOCOL_FOR_STAR,
  lobbyProtocolRequiredForFormat,
} from "../../adapter/ws-adapter";
import type {
  ActivationPhyrexianIntent,
  EndContinuousEffectOffer,
  GameAction,
  PendingCast,
  TakebackEvent,
} from "../../adapter/types";
import { buildGameState, recommendedPassView } from "../../test/factories/gameStateFactory";
import { passTurnEnvelopes } from "../../test/factories/passTurnEnvelopes";
import {
  WIRE_PROTOCOL_VERSION,
  decodeWireMessage,
  encodeWireMessage,
  legalActionsFromWire,
  legalActionsToWire,
  takebackEventFromWire,
  takebackEventToWire,
  validateMessage,
} from "../protocol";
import type { P2PMessage } from "../protocol";

describe("numeric P2P completion identities", () => {
  it.each([
    "action", "interaction", "state_update", "state_withheld", "state_ack",
    "action_rejected", "action_failed", "action_noop", "preview_mana_payment",
    "mana_payment_preview", "mana_payment_preview_rejected", "mana_payment_preview_failed",
  ])("validates IDs on %s without requiring IDs on legacy frames", async (type) => {
    for (const field of ["requestId", "completedRequestId"]) {
      for (const id of [{ id: 1 }, [1], null, "1", 0, -1, 1.5, Number.MAX_SAFE_INTEGER + 1]) {
        const bytes = await encodeWireMessage({ type, [field]: id } as unknown as P2PMessage);
        await expect(decodeWireMessage(bytes)).rejects.toThrow(`${field} must be a positive safe integer`);
      }
      for (const id of [1, Number.MAX_SAFE_INTEGER]) {
        const frame = { type, [field]: id };
        await expect(decodeWireMessage(await encodeWireMessage(frame as P2PMessage))).resolves.toEqual(frame);
      }
    }
    await expect(decodeWireMessage(await encodeWireMessage({ type } as P2PMessage))).resolves.toEqual({ type });
  });

  it("keeps interaction-preview string identities separate", async () => {
    const frame: P2PMessage = {
      type: "interaction_preview", requestId: "preview-1", answer: { type: "failed", message: "Unavailable" },
    };
    await expect(decodeWireMessage(await encodeWireMessage(frame))).resolves.toEqual(frame);
  });
});

const viewerInteractionWithProducedMana = {
  waitingForKind: { simultaneous: null, terminal: false, code: "choose" },
  authorizedSubmitters: [1],
  canSubmit: true,
  autoPassRecommended: false,
  opportunities: [{
    interactionId: "interaction-1",
    response: {
      type: "exactChoices",
      data: { choices: [{
        id: "choice-1",
        status: { type: "available" },
        surfaces: [
          { type: "action", data: { code: "tapLandForMana", actionId: "action-1" } },
          { type: "mana", data: { role: "producedMana", index: 0, symbols: ["G"], restrictions: [] } },
        ],
      }] },
    },
    surfaces: [],
    progress: { selected: 0, minimum: 1, maximum: 1, aggregate: null, confirmable: false },
  }],
  availability: { type: "inputRequired" },
} as never;

/**
 * An allocation whose segments are UNEQUAL and whose `choice_id` order is NOT
 * the candidate publication order, so a sort or a canonicalisation anywhere on
 * the wire path is caught rather than coinciding with the input.
 */
export const HOSTILE_PREVIEW_REQUEST = {
  requestId: "preview-req-1",
  interactionId: "interaction-1",
  response: {
    type: "shortcut",
    data: {
      decision: { type: "fixed", data: { iterations: 6 } },
      pins: [{
        group: 0,
        choiceIds: ["choice-c", "choice-a", "choice-b"],
        amounts: [
          { choiceId: "choice-c", amount: 3 },
          { choiceId: "choice-a", amount: 1 },
          { choiceId: "choice-b", amount: 2 },
        ],
      }],
    },
  },
} as never;

const PREVIEW_ANSWER = {
  requestId: "preview-req-1",
  interactionId: "interaction-1",
  status: { type: "confirmable" },
  progress: { selected: 3, minimum: 1, maximum: 3, aggregate: 6, confirmable: true },
  outcome: "advanced",
  summaries: ["confirmAvailable", "progress"],
} as never;

describe("lobby capability floor for the Dandan format", () => {
  it("requires the frozen Dandan floor for a lobby frame naming the format", () => {
    expect(lobbyProtocolRequiredForFormat("Dandan")).toBe(16);
    expect(MIN_LOBBY_PROTOCOL_FOR_DANDAN).toBe(16);
    expect(MIN_LOBBY_PROTOCOL_FOR_DANDAN).toBeLessThanOrEqual(LOBBY_PROTOCOL_VERSION);
  });

  it("reads the floor per format, not as a constant", () => {
    expect(lobbyProtocolRequiredForFormat("Freeform")).toBe(MIN_LOBBY_PROTOCOL_FOR_FREEFORM_FORMATS);
    expect(lobbyProtocolRequiredForFormat("Star")).toBe(30);
    expect(MIN_LOBBY_PROTOCOL_FOR_STAR).toBe(30);
    expect(MIN_LOBBY_PROTOCOL_FOR_STAR).toBeLessThanOrEqual(LOBBY_PROTOCOL_VERSION);
    expect(lobbyProtocolRequiredForFormat("ThreeHeadedGiant")).toBe(30);
    expect(lobbyProtocolRequiredForFormat("FourHeadedGiant")).toBe(30);
    expect(MIN_LOBBY_PROTOCOL_FOR_MULTI_HEADED_GIANT).toBe(30);
    expect(MIN_LOBBY_PROTOCOL_FOR_MULTI_HEADED_GIANT).toBeLessThanOrEqual(LOBBY_PROTOCOL_VERSION);
    expect(lobbyProtocolRequiredForFormat("Emperor")).toBe(31);
    expect(MIN_LOBBY_PROTOCOL_FOR_EMPEROR).toBe(31);
    expect(MIN_LOBBY_PROTOCOL_FOR_EMPEROR).toBeLessThanOrEqual(LOBBY_PROTOCOL_VERSION);
    expect(lobbyProtocolRequiredForFormat("StarCommander")).toBe(32);
    expect(MIN_LOBBY_PROTOCOL_FOR_STAR_COMMANDER).toBe(32);
    expect(MIN_LOBBY_PROTOCOL_FOR_STAR_COMMANDER).toBeLessThanOrEqual(LOBBY_PROTOCOL_VERSION);
    expect(lobbyProtocolRequiredForFormat("EmperorCommander")).toBe(32);
    expect(MIN_LOBBY_PROTOCOL_FOR_EMPEROR_COMMANDER).toBe(32);
    expect(MIN_LOBBY_PROTOCOL_FOR_EMPEROR_COMMANDER).toBeLessThanOrEqual(LOBBY_PROTOCOL_VERSION);
    expect(lobbyProtocolRequiredForFormat("Standard")).toBeNull();
  });
});

describe("encodeWireMessage / decodeWireMessage", () => {
  it("uses the generated P2P wire protocol", () => {
    expect(WIRE_PROTOCOL_VERSION).toBe(GENERATED_VERSION);
  });

  it("defaults shortcut actions for a legacy payload created before the additive field", () => {
    expect(legalActionsFromWire({ legalActions: [] }).manaPaymentShortcutActions).toEqual([]);
  });

  // CR 118.3 — matrix row 20: the acting-player "can't pay this cost right now"
  // read-out must survive the P2P host->guest wire. Omit it from either
  // projection helper and a P2P guest silently loses the read-out; because the
  // field is OPTIONAL, `type-check` stays green, so this round-trip is the only
  // instrument that catches it.
  it("round-trips the CR 118.3 activation-block read-out host->guest", () => {
    const activationBlockReasons = {
      "408": [
        { ability_index: 0, type: "CostNotPayableNow" as const },
        { ability_index: 1, type: "CostNotPayableNow" as const },
      ],
    };

    const wire = legalActionsToWire({
      actions: [],
      autoPassRecommended: false,
      activationBlockReasons,
    });
    // Guard the HOST half separately: a `legalActionsToWire` that dropped the
    // field would still round-trip to `undefined` below and could be read as an
    // absent-field pass.
    expect(wire.activationBlockReasons).toEqual(activationBlockReasons);

    expect(legalActionsFromWire(wire).activationBlockReasons).toEqual(activationBlockReasons);
  });

  // The absent direction: a v45 peer sends no field at all. It must hydrate to
  // `undefined` (the store applies its own `?? {}` default) rather than throwing.
  it("hydrates an absent activation-block read-out without crashing", () => {
    expect(legalActionsFromWire({ legalActions: [] }).activationBlockReasons).toBeUndefined();
  });

  // The reaction-aware Pass turn facts ride inside `viewerInteraction`. Both are
  // optional, so `type-check` stays green if a hop drops them; this is the P2P
  // host->guest instrument (an encoded JSON message, as on the wire).
  it("round-trips the Pass turn hold and cancel facts host->guest", () => {
    // The controller's real held envelope: reason and the controlled seat to cancel.
    const { viewerInteraction } = passTurnEnvelopes.delegatedController;

    const wire = legalActionsToWire({ actions: [], autoPassRecommended: false, viewerInteraction });
    const hydrated = legalActionsFromWire(JSON.parse(JSON.stringify(wire)));

    expect(viewerInteraction.passTurnResponseTo).toBeDefined();
    expect(hydrated.viewerInteraction).toEqual(viewerInteraction);
  });

  it("keeps the Pass turn facts absent when the host published none", () => {
    const wire = legalActionsToWire({ actions: [], autoPassRecommended: false, viewerInteraction: recommendedPassView("t") });
    const hydrated = legalActionsFromWire(JSON.parse(JSON.stringify(wire)));

    expect(hydrated.viewerInteraction?.passTurnResponseTo).toBeUndefined();
    expect(hydrated.viewerInteraction?.passTurnCancelSeats).toBeUndefined();
  });

  it("preserves the engine-authored pay-to-end offer order and display payload", () => {
    const first: EndContinuousEffectOffer = {
      type: "EndContinuousEffect",
      data: {
        group: 8,
        source_name: "Calming Licid",
        cost: { type: "Cost", shards: ["W"], generic: 0 },
      },
    };
    const second: EndContinuousEffectOffer = {
      type: "EndContinuousEffect",
      data: {
        group: 13,
        source_name: "Convulsing Licid",
        cost: { type: "Cost", shards: ["R"], generic: 0 },
      },
    };

    expect(
      legalActionsFromWire({
        legalActions: [first, second],
        endContinuousEffectOffers: [second, first],
      }).endContinuousEffectOffers,
    ).toEqual([second, first]);
  });

  // (a) Round-trip across P2PMessage variants.
  const variants: P2PMessage[] = [
    { type: "ping", timestamp: 12345 },
    { type: "pong", timestamp: 12345 },
    { type: "concede" },
    { type: "match_concede" },
    { type: "disconnect", reason: "Page closed" },
    { type: "kick", reason: "Removed" },
    { type: "host_left", reason: "Host left" },
    { type: "player_kicked", playerId: 2, reason: "Removed" },
    { type: "player_conceded", playerId: 1, reason: "Conceded" },
    { type: "player_disconnected", playerId: 1 },
    { type: "player_reconnected", playerId: 1 },
    { type: "game_paused", reason: "Player disconnected" },
    { type: "game_resumed" },
    { type: "lobby_progress", joined: 1, total: 3 },
    { type: "emote", emote: "🔥" },
    { type: "reconnect", playerToken: "token-123", wireProtocolVersion: WIRE_PROTOCOL_VERSION },
    { type: "state_ack", revision: 17 },
    { type: "reconnect_rejected", reason: "Unknown token" },
    {
      type: "action_rejected",
      rejection: {
        code: "action_not_allowed",
        disposition: "unavailable",
        message: "Player kicked",
        related_object_ids: [],
      },
    },
    { type: "action_failed", message: "Host failed to submit action" },
    { type: "action_noop" },
    { type: "mana_payment_preview", requestId: 4, sourceIds: [12] },
    {
      type: "mana_payment_preview_rejected",
      requestId: 4,
      rejection: {
        code: "not_your_priority",
        disposition: "unavailable",
        message: "Not your turn",
        related_object_ids: [],
      },
    },
    { type: "mana_payment_preview_failed", requestId: 4, message: "Preview unavailable" },
    {
      type: "action",
      senderPlayerId: 0,
      action: { type: "PassPriority" },
    },
    {
      type: "action",
      senderPlayerId: 0,
      action: {
        type: "SetPriorityPassingMode",
        data: { mode: "SkipLowUseWindows" },
      },
    },
    {
      type: "action",
      senderPlayerId: 0,
      action: { type: "TapForConvoke", data: { object_id: 42, mana_type: "Green" } },
    },
    {
      type: "preview_mana_payment",
      requestId: 4,
      action: { type: "PassPriority" },
    },
    {
      type: "preview_interaction",
      request: HOSTILE_PREVIEW_REQUEST,
    },
    {
      type: "interaction_preview",
      requestId: "preview-req-1",
      answer: { type: "preview", preview: PREVIEW_ANSWER },
    },
    {
      type: "interaction_preview",
      requestId: "preview-req-1",
      answer: { type: "failed", message: "Game paused" },
    },
    {
      type: "action",
      senderPlayerId: 0,
      action: { type: "ChooseMeldPair", data: { source_id: 42, partner_id: 43 } },
    },
    {
      type: "action",
      senderPlayerId: 0,
      action: {
        type: "ChooseEntryAttackTarget",
        data: { target: { type: "Battle", data: 44 } },
      },
    },
    {
      type: "game_setup",
      wireProtocolVersion: WIRE_PROTOCOL_VERSION,
      assignedPlayerId: 1,
      playerToken: "token-123",
      state: buildGameState({
        priority_passing_modes: { 1: "SkipLowUseWindows" },
        derived: {
          planechase: {
            can_roll: true,
            current_roll_cost: { type: "NoCost" },
            planar_deck_count: 1,
          },
        },
      }),
      events: [],
      legalActions: [{ type: "RollPlanarDie" }],
      manaPaymentShortcutActions: [],
      viewerInteraction: viewerInteractionWithProducedMana,
    },
    {
      type: "state_update",
      state: buildGameState(),
      events: [],
      legalActions: [],
      manaPaymentShortcutActions: [],
      viewerInteraction: viewerInteractionWithProducedMana,
    },
    {
      type: "reconnect_ack",
      wireProtocolVersion: WIRE_PROTOCOL_VERSION,
      assignedPlayerId: 1,
      state: buildGameState({
        derived: {
          planechase: {
            active_plane: 7,
            can_roll: false,
            current_roll_cost: { type: "NoCost" },
            planar_deck_count: 1,
          },
        },
      }),
      legalActions: [{ type: "RollPlanarDie" }],
      manaPaymentShortcutActions: [],
      viewerInteraction: viewerInteractionWithProducedMana,
    },
  ];

  it.each(variants)("round-trips %j", async (msg) => {
    const bytes = await encodeWireMessage(msg);
    const out = await decodeWireMessage(bytes);
    expect(out).toEqual(msg);
  });

  // CR 601.2a + CR 601.2b: an announced graveyard permission's digest travels
  // as a string, so a value above 2^53 survives JSON between JavaScript peers
  // bit for bit (a JSON number would have lost its low bits).
  it("round-trips an announced graveyard permission with a digest above 2^53", async () => {
    const digest = (2n ** 60n + 1n).toString(16).padStart(16, "0");
    expect(Number.parseInt(digest, 16)).toBeGreaterThan(Number.MAX_SAFE_INTEGER);
    const msg: P2PMessage = {
      type: "state_update",
      state: buildGameState({
        waiting_for: {
          type: "CastingVariantChoice",
          data: {
            player: 0,
            object_id: 7,
            card_id: 7,
            options: [
              {
                variant: { type: "Blitz" },
                face: "Current",
                mana_cost: { type: "Cost", shards: ["Green"], generic: 3 },
                authority: {
                  announcement: {
                    permission: { source: 3, grant: { type: "Static", index: 1 } },
                    grant_digest: digest,
                    slot_type: "Creature",
                  },
                  frequency: "OncePerTurnPerPermanentType",
                },
              },
            ],
          },
        },
      }),
      events: [],
      legalActions: [],
      manaPaymentShortcutActions: [],
      viewerInteraction: viewerInteractionWithProducedMana,
    };
    const out = await decodeWireMessage(await encodeWireMessage(msg));
    expect(out).toEqual(msg);
    const decoded = out as Extract<P2PMessage, { type: "state_update" }>;
    const waiting = decoded.state.waiting_for;
    if (waiting.type !== "CastingVariantChoice") throw new Error("menu lost");
    expect(waiting.data.options[0].authority?.announcement.grant_digest).toBe(digest);
  });

  // CR 113.2c + CR 601.2b: each option names the keyword instance it pays, and
  // the elected instance travels with the paused cast.
  it("round-trips the alternative-cost keyword instance", async () => {
    const lierFlashback = { Flashback: { type: "Mana", data: { type: "SelfManaCost" } } };
    const msg: P2PMessage = {
      type: "state_update",
      state: buildGameState({
        waiting_for: {
          type: "CastingVariantChoice",
          data: {
            player: 0,
            object_id: 7,
            card_id: 7,
            options: [
              {
                variant: { type: "Flashback" },
                face: "Current",
                mana_cost: { type: "Cost", shards: ["Blue"], generic: 3 },
                alternative_cost_keyword: lierFlashback,
              },
            ],
          },
        },
      }),
      events: [],
      legalActions: [],
      manaPaymentShortcutActions: [],
      viewerInteraction: viewerInteractionWithProducedMana,
    };
    const out = await decodeWireMessage(await encodeWireMessage(msg));
    expect(out).toEqual(msg);
    const decoded = out as Extract<P2PMessage, { type: "state_update" }>;
    const waiting = decoded.state.waiting_for;
    if (waiting.type !== "CastingVariantChoice") throw new Error("menu lost");
    expect(waiting.data.options[0].alternative_cost_keyword).toEqual(lierFlashback);
  });

  it("round-trips monarch-bounded exile links", async () => {
    const msg: P2PMessage = {
      type: "state_update",
      state: buildGameState({
        exile_links: [
          {
            exiled_id: 12,
            source_id: 34,
            kind: {
              UntilOpponentBecomesMonarch: {
                return_zone: "Battlefield",
                controller: 0,
              },
            },
          },
        ],
      }),
      events: [],
      legalActions: [],
      manaPaymentShortcutActions: [],
      viewerInteraction: viewerInteractionWithProducedMana,
    };
    const bytes = await encodeWireMessage(msg);
    await expect(decodeWireMessage(bytes)).resolves.toEqual(msg);
  });

  it("round-trips nonempty resolution-cast receipts and legacy empty cleanup", async () => {
    const nonempty: P2PMessage = {
      type: "state_update",
      state: buildGameState({
        waiting_for: {
          type: "CastOffer",
          data: {
            player: 0,
            kind: {
              type: "GraveyardPaidCast",
              hit_card: 17,
              cast_transformed: false,
              // CR 608.2c + CR 601.2a: a populated gains-modifications rider —
              // the typed modifications AND the printed spell-quality predicate
              // must survive the wire round trip.
              enters_with_modifications: {
                modifications: [{ type: "AddKeyword", keyword: "Haste" }],
                cast_filter: {
                  type: "Typed",
                  type_filters: [{ type: "Creature" }],
                },
              },
              graveyard_replacement: {
                type: "Library",
                position: { type: "BeneathTop", depth: { type: "Fixed", value: 2 } },
              },
              cleanup: {
                source_id: 11,
                face_policy: {
                  filter: { type: "Any" },
                  source_id: 11,
                  controller: 0,
                  constraint: null,
                },
                exiled_misses: [],
                reject_action: { type: "RemainExiled" },
                success_action: { type: "BottomMisses" },
                delayed_trigger_receipts: [{ token: 31, instance: 32, source_id: 11 }],
              },
            },
          },
        },
      }),
      events: [],
      legalActions: [],
      manaPaymentShortcutActions: [],
      viewerInteraction: viewerInteractionWithProducedMana,
    };
    const legacyEmpty: P2PMessage = {
      ...nonempty,
      state: buildGameState({
        waiting_for: {
          type: "CastOffer",
          data: {
            player: 0,
            kind: {
              type: "GraveyardPaidCast",
              hit_card: 17,
              cast_transformed: false,
              graveyard_replacement: {
                type: "Library",
                position: { type: "RandomWithinTop", n: { type: "Fixed", value: 3 } },
              },
              cleanup: {
                source_id: 11,
                face_policy: {
                  filter: { type: "Any" },
                  source_id: 11,
                  controller: 0,
                  constraint: null,
                },
                exiled_misses: [],
                reject_action: { type: "RemainExiled" },
                success_action: { type: "BottomMisses" },
              },
            },
          },
        },
      }),
    };

    // FreeCastWindow — a populated rider on the window carrier, with the
    // optional offer fields (remaining_casts / remaining_mv_budget /
    // member_pool) omitted; the round trip must keep the populated values and
    // keep the omitted values omitted.
    const windowMessage: P2PMessage = {
      ...nonempty,
      state: buildGameState({
        waiting_for: {
          type: "CastOffer",
          data: {
            player: 0,
            kind: {
              type: "FreeCastWindow",
              candidates: [17, 18],
              face_policy: {
                filter: { type: "Any" },
                source_id: 11,
                controller: 0,
                constraint: null,
              },
              zones: ["Exile"],
              enters_with_modifications: {
                modifications: [{ type: "AddKeyword", keyword: "Haste" }],
                cast_filter: {
                  type: "Typed",
                  type_filters: [{ type: "Creature" }],
                },
                duration: "UntilEndOfTurn",
              },
            },
          },
        },
      }),
    };

    for (const message of [nonempty, legacyEmpty, windowMessage]) {
      const bytes = await encodeWireMessage(message);
      await expect(decodeWireMessage(bytes)).resolves.toEqual(message);
    }
  });

  // (b) Tiny messages take FORMAT_RAW.
  it("ping uses FORMAT_RAW (0x00) — too small for gzip to win", async () => {
    const bytes = await encodeWireMessage({ type: "ping", timestamp: 1 });
    expect(bytes[0]).toBe(0x00);
  });

  // (c) Large messages take FORMAT_GZIP and produce a smaller-than-raw payload.
  // Don't assert on a specific compression ratio — DEFLATE tuning varies.
  it("large messages take FORMAT_GZIP and shrink relative to raw JSON", async () => {
    const bigPayload = "x".repeat(2000);
    const msg = {
      type: "action",
      senderPlayerId: 0,
      action: { type: "PassPriority", padding: bigPayload },
    } as unknown as P2PMessage;
    const bytes = await encodeWireMessage(msg);
    expect(bytes[0]).toBe(0x01); // FORMAT_GZIP
    const rawSize = new TextEncoder().encode(JSON.stringify(msg)).length;
    expect(bytes.length).toBeLessThan(rawSize);
  });

  // (d) Unknown version byte rejects cleanly.
  it("rejects unknown version byte", async () => {
    const bytes = new Uint8Array([0xff, 0x01, 0x02]);
    await expect(decodeWireMessage(bytes)).rejects.toThrow(/unknown wire format/);
  });

  it("rejects empty payload", async () => {
    await expect(decodeWireMessage(new Uint8Array())).rejects.toThrow(/empty/);
  });

  // (e) Compressed payload still gates through validateMessage so unknown
  // message types are rejected, not silently passed through.
  it("decode runs validateMessage — unknown type rejected", async () => {
    const fake = { type: "definitely_not_a_real_type", x: 1 };
    const json = JSON.stringify(fake);
    const stream = new Blob([new TextEncoder().encode(json)])
      .stream()
      .pipeThrough(new CompressionStream("gzip"));
    const gz = new Uint8Array(await new Response(stream).arrayBuffer());
    const bytes = new Uint8Array(1 + gz.length);
    bytes[0] = 0x01;
    bytes.set(gz, 1);
    await expect(decodeWireMessage(bytes)).rejects.toThrow(/Invalid message type/);
  });

  /**
   * Row 6's paired demonstration that the allowlist is load-bearing: the two
   * new types are accepted by `validateMessage` while a neighbouring
   * near-miss name is not, so the round-trips above are not passing through a
   * validator that accepts everything.
   */
  it("gates the two new preview types on VALID_TYPES", () => {
    expect(validateMessage({ type: "preview_interaction", request: HOSTILE_PREVIEW_REQUEST }))
      .toMatchObject({ type: "preview_interaction" });
    expect(validateMessage({
      type: "interaction_preview",
      requestId: "preview-req-1",
      answer: { type: "failed", message: "x" },
    })).toMatchObject({ type: "interaction_preview" });
    expect(() => validateMessage({ type: "preview_interactions" }))
      .toThrow(/Invalid message type/);
    expect(() => validateMessage({ type: "interaction_previewed" }))
      .toThrow(/Invalid message type/);
  });

  it("validates saying_result delivery values and rejects unknown ones", () => {
    for (const delivery of [undefined, "withheld", "no-op", "advanced"] as const) {
      const msg = {
        type: "saying_result",
        payment: 1,
        seq: 1,
        accepted: true,
        ...(delivery !== undefined ? { delivery } : {}),
      };
      expect(validateMessage(msg)).toEqual(msg);
    }
    expect(() => validateMessage({
      type: "saying_result",
      payment: 1,
      seq: 1,
      accepted: true,
      delivery: "applied",
    })).toThrow(/saying_result delivery/);
  });

  it("validates completedSayings on state_update / state_withheld and ackedSayings on state_ack", () => {
    const validUpdate = {
      type: "state_update",
      revision: 2,
      state: {},
      events: [],
      completedSayings: [
        { payment: 7, seq: 1 },
        { payment: 7, seq: 2, delivery: "advanced" },
      ],
    };
    expect(validateMessage(validUpdate)).toEqual(validUpdate);

    const validWithheld = {
      type: "state_withheld",
      revision: 2,
      completedSayings: [{ payment: 7, seq: 0, delivery: "withheld" }],
    };
    expect(validateMessage(validWithheld)).toEqual(validWithheld);

    const validAck = {
      type: "state_ack",
      revision: 2,
      ackedSayings: [{ payment: 7, seq: 1 }],
    };
    expect(validateMessage(validAck)).toEqual(validAck);

    expect(() => validateMessage({
      type: "state_update",
      revision: 2,
      state: {},
      events: [],
      completedSayings: "bad",
    })).toThrow(/completedSayings must be an array/);

    expect(() => validateMessage({
      type: "state_update",
      revision: 2,
      state: {},
      events: [],
      completedSayings: [{ payment: -1, seq: 1 }],
    })).toThrow(/completedSayings payment and seq/);

    expect(() => validateMessage({
      type: "state_withheld",
      revision: 2,
      completedSayings: [{ payment: 1, seq: 1, delivery: "no-op" }],
    })).toThrow(/completedSayings delivery/);

    expect(() => validateMessage({
      type: "state_ack",
      revision: 2,
      ackedSayings: "bad",
    })).toThrow(/ackedSayings must be an array/);

    expect(() => validateMessage({
      type: "state_ack",
      revision: 2,
      ackedSayings: [{ payment: 1, seq: 1.5 }],
    })).toThrow(/ackedSayings payment and seq/);
  });

  it("accepts the durable terminal receipt tag and rejects a near miss", () => {
    const result = {
      key: "session-key",
      lease: { sessionKey: "session-key", hostIncarnation: "host-1" },
      recipient: 1,
      revision: 7,
      terminalId: "terminal-1:recipient:1",
      finalStateCommitment: `sha256:${"0".repeat(64)}`,
      display: { winner: 0, reason: "Game complete" },
    };
    expect(validateMessage({ type: "terminal_result_receipt", result, authority: result.lease }))
      .toMatchObject({ type: "terminal_result_receipt", result });
    expect(() => validateMessage({ type: "terminal_result_receipts" }))
      .toThrow(/Invalid message type/);
  });

  /**
   * Row 7, P2P half, at the real wire format: a decoder that does not know the
   * tag throws rather than passing it through. The KNOWN tag on the identical
   * path in the same test is the positive control — without it this could be a
   * decoder that rejects everything.
   */
  it("refuses an unknown preview-shaped tag while the known one decodes", async () => {
    const known: P2PMessage = { type: "preview_interaction", request: HOSTILE_PREVIEW_REQUEST };
    await expect(decodeWireMessage(await encodeWireMessage(known))).resolves.toEqual(known);

    const unknown = { type: "preview_interaction_v2", request: HOSTILE_PREVIEW_REQUEST };
    const json = new TextEncoder().encode(JSON.stringify(unknown));
    const bytes = new Uint8Array(1 + json.length);
    bytes[0] = 0x00;
    bytes.set(json, 1);
    await expect(decodeWireMessage(bytes)).rejects.toThrow(/Invalid message type/);
  });
});

// CR 602.2b + CR 601.2g-h: an activation's payment mode and a manually paid
// activation's Phyrexian announcement/payment records are engine-authored
// payload the P2P wire carries untouched. These are transport contracts; the
// engine's reducer tests own the rules outcomes.
describe("manual activation payment payload on the P2P wire", () => {
  const autoActivation: GameAction = {
    type: "ActivateAbility",
    data: { source_id: 21, ability_index: 1 },
  };
  const manualActivation: GameAction = {
    type: "ActivateAbility",
    data: { source_id: 21, ability_index: 1, payment_mode: { type: "Manual" } },
  };

  it("keeps the Auto and Manual siblings of one activation distinct in legal actions", () => {
    const wire = legalActionsToWire({
      actions: [autoActivation, manualActivation],
      autoPassRecommended: false,
    });
    expect(wire.legalActions).toEqual([autoActivation, manualActivation]);
    expect(legalActionsFromWire(wire).actions).toEqual([autoActivation, manualActivation]);
  });

  // CR 605.3a: a land tap whose mana ability has a mana cost (Overflowing
  // Basin's "{1}, {T}: Add {G}{U}.") has the same Auto and Manual siblings.
  const landTapSelection: Extract<GameAction, { type: "TapLandForMana" }>["data"]["selection"] = {
    source: { object_id: 9, incarnation: 0 },
    ability_index: 0,
    mana_type: "Green",
    output: { type: "Concrete", data: "Green" },
    atomic_combination: ["Green", "Blue"],
    restrictions: [],
    penalty: "None",
    taps_for_mana: [],
  };
  const autoLandTap: GameAction = {
    type: "TapLandForMana",
    data: { selection: landTapSelection },
  };
  const manualLandTap: GameAction = {
    type: "TapLandForMana",
    data: { selection: landTapSelection, payment_mode: { type: "Manual" } },
  };

  it("keeps the Auto and Manual siblings of one land tap distinct in legal actions", () => {
    const wire = legalActionsToWire({
      actions: [autoLandTap, manualLandTap],
      autoPassRecommended: false,
    });
    expect(wire.legalActions).toEqual([autoLandTap, manualLandTap]);
    expect(legalActionsFromWire(wire).actions).toEqual([autoLandTap, manualLandTap]);
  });

  const pendingActivation = (intent?: ActivationPhyrexianIntent): PendingCast =>
    ({
      object_id: 21,
      card_id: 21,
      ability: { targets: [] },
      cost: { type: "Cost", shards: ["PhyrexianBlack"], generic: 1 },
      activation_ability_index: 0,
      ...(intent ? { activation_phyrexian_intent: intent } : {}),
    }) as unknown as PendingCast;

  const intents: Array<[string, ActivationPhyrexianIntent | undefined]> = [
    ["no announcement", undefined],
    [
      "a native announcement only",
      { native_choices: [{ shard_index: 0, shard: "PhyrexianBlack", choice: { type: "PayLife" } }] },
    ],
    [
      "a native announcement and a distinct indexed payment selection",
      {
        native_choices: [{ shard_index: 0, shard: "PhyrexianBlack", choice: { type: "PayMana" } }],
        payment_choices: [{ shard_index: 0, shard: "PhyrexianBlack", choice: { type: "PayLife" } }],
      },
    ],
    [
      "a grant-only payment selection with no native symbol",
      {
        native_choices: [],
        payment_choices: [{ shard_index: 1, shard: "Black", choice: { type: "PayLife" } }],
      },
    ],
  ];

  it.each(intents)("round-trips a paused manual activation with %s", async (_label, intent) => {
    const msg: P2PMessage = {
      type: "state_update",
      state: buildGameState({
        waiting_for: {
          type: "OrderCostReductions",
          data: {
            player: 0,
            reductions: [],
            outcomes: [],
            pending_cast: pendingActivation(intent),
          },
        },
      }),
      events: [],
      legalActions: [],
      manaPaymentShortcutActions: [],
      viewerInteraction: viewerInteractionWithProducedMana,
    };
    const out = await decodeWireMessage(await encodeWireMessage(msg));
    expect(out).toEqual(msg);
    const decoded = out as Extract<P2PMessage, { type: "state_update" }>;
    const waiting = decoded.state.waiting_for;
    if (waiting.type !== "OrderCostReductions") throw new Error("prompt lost");
    expect(waiting.data.pending_cast.activation_phyrexian_intent).toEqual(intent);
  });

  it("round-trips a modal activation's Manual mode across the mode prompt", async () => {
    const msg: P2PMessage = {
      type: "state_update",
      state: buildGameState({
        waiting_for: {
          type: "AbilityModeChoice",
          data: {
            player: 0,
            modal: { min_choices: 1, max_choices: 1, mode_count: 2, mode_descriptions: ["a", "b"] },
            source_id: 21,
            mode_abilities: [],
            is_activated: true,
            ability_index: 0,
            activation_payment_mode: { type: "Manual" },
            unavailable_modes: [{ index: 0, reason: "NoLegalTarget" }],
          },
        } as never,
      }),
      events: [],
      legalActions: [manualActivation],
      manaPaymentShortcutActions: [],
      viewerInteraction: viewerInteractionWithProducedMana,
    };
    const out = await decodeWireMessage(await encodeWireMessage(msg));
    expect(out).toEqual(msg);
    const decoded = out as Extract<P2PMessage, { type: "state_update" }>;
    const waiting = decoded.state.waiting_for;
    if (waiting.type !== "AbilityModeChoice") throw new Error("prompt lost");
    expect(waiting.data.activation_payment_mode).toEqual({ type: "Manual" });
    expect(waiting.data.unavailable_modes).toEqual([{ index: 0, reason: "NoLegalTarget" }]);
  });
});

describe("validateMessage", () => {
  it("accepts known types", () => {
    expect(validateMessage({ type: "concede" })).toEqual({ type: "concede" });
  });
  it("rejects missing type", () => {
    expect(() => validateMessage({ foo: "bar" })).toThrow(/missing type/);
  });
  it("rejects unknown type", () => {
    expect(() => validateMessage({ type: "nope" })).toThrow(/Invalid message type/);
  });

  it("rejects raw unbound match concessions", () => {
    expect(() => validateMessage({ type: "concede_match" })).toThrow(/Invalid message type/);
  });
});

describe("takeback frames", () => {
  const frames: P2PMessage[] = [
    { type: "request_takeback" },
    { type: "respond_takeback", approve: false },
    { type: "cancel_takeback" },
    { type: "takeback_requested", requester: 1, requesterName: "Guest", voters: [0, 2] },
    { type: "takeback_resolved", resolution: "withdrawn", resolvedBy: 2 },
    { type: "request_rejected", reason: "No takeback request is pending" },
  ];

  it.each(frames)("validateMessage admits $type", (frame) => {
    expect(validateMessage(frame)).toEqual(frame);
  });

  it.each(["request_takebacks", "takeback_resolve"])("validateMessage rejects the neighbour %s", (type) => {
    expect(() => validateMessage({ type })).toThrow(/Invalid message type/);
  });

  const events: TakebackEvent[] = [
    { type: "takebackRequested", requester: 0, requesterName: "Host", voters: [1, 2] },
    { type: "takebackResolved", resolution: "approved", resolvedBy: null },
    { type: "requestRejected", reason: "Only the players asked to approve this takeback may respond" },
  ];

  it.each(events)("$type survives the wire mapping", (event) => {
    expect(takebackEventFromWire(takebackEventToWire(event))).toEqual(event);
  });

  it("maps each event to its frame", () => {
    expect(events.map(takebackEventToWire)).toEqual([
      { type: "takeback_requested", requester: 0, requesterName: "Host", voters: [1, 2] },
      { type: "takeback_resolved", resolution: "approved", resolvedBy: null },
      { type: "request_rejected", reason: "Only the players asked to approve this takeback may respond" },
    ]);
  });
});

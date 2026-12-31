import { createStore, del, get, set } from "idb-keyval";
import type { GameState } from "../adapter/types";
import { parseWebSocketUrl } from "../config/multiplayerServer";

/**
 * Recipient-scoped terminal delivery issued by the Full server. This is kept
 * separate from normal game persistence: a terminal frame must never be
 * mistaken for an engine snapshot that can be resumed.
 */
export interface FullTerminalDelivery {
  key: { game_code: string; generation: number };
  terminalRevision: number;
  deliveryId: string;
  credential: string;
  display: {
    winner: number | null;
    reason: string;
    rankedResult?: unknown;
  };
  finalView?: GameState;
}

/** Who a retained delivery is for: the endpoint that issued it and the seat's Full player token, as given. */
export interface FullTerminalRecipient {
  readonly endpoint: string;
  readonly playerToken: string;
}

/**
 * Every retained delivery is bound to its recipient: the endpoint that issued
 * it and the seat's Full player token. Its record is named by that endpoint's
 * stored form, that token and the delivery's key, and its stored value names
 * both beside the delivery. Records stored in either earlier form (without an
 * endpoint, or with an endpoint but no recipient) live under other names,
 * which no operation here reads, writes, migrates or deletes.
 */
const FULL_TERMINAL_RECIPIENT_PREFIX = "phase-full-terminal-recipient:";
let terminalStore: ReturnType<typeof createStore> | undefined;

function getTerminalStore(): ReturnType<typeof createStore> {
  if (!terminalStore) {
    terminalStore = createStore("phase-full-terminal", "phase-full-terminal");
  }
  return terminalStore;
}

/** A retained delivery, the stored form of the endpoint that issued it, and its recipient's token. */
interface BoundTerminalRecord {
  endpoint: string;
  recipient: string;
  delivery: FullTerminalDelivery;
}

/**
 * The one stored and compared form of an endpoint: a `ws:`/`wss:` address as
 * the URL parser serializes it (path and query kept, so two servers sharing an
 * origin stay apart), any other address exactly as given, and `null` for the
 * empty address, which binds nothing. Each stored form maps to itself.
 */
function issuerOf(address: string): string | null {
  if (address === "") return null;
  return parseWebSocketUrl(address)?.href ?? address;
}

/** The stored forms a recipient binds under; null when its endpoint or its token is empty, which binds nothing. */
function boundRecipientOf(recipient: FullTerminalRecipient): { issuer: string; token: string } | null {
  const issuer = issuerOf(recipient.endpoint);
  if (issuer === null || recipient.playerToken === "") return null;
  return { issuer, token: recipient.playerToken };
}

/** The record name of one recipient's delivery for one key; distinct tuples never share a name. */
function recordName(
  bound: { issuer: string; token: string },
  key: FullTerminalDelivery["key"],
): string {
  return FULL_TERMINAL_RECIPIENT_PREFIX
    + JSON.stringify([bound.issuer, bound.token, key.game_code, key.generation]);
}

function isObjectRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

/** Whether a stored value is a valid delivery bound to `bound`'s endpoint and recipient under `key`. */
function isBoundRecordOf(
  value: unknown,
  bound: { issuer: string; token: string },
  key: FullTerminalDelivery["key"],
): value is BoundTerminalRecord {
  return isObjectRecord(value)
    && value.endpoint === bound.issuer
    && value.recipient === bound.token
    && isValidFullTerminalDelivery(value.delivery)
    && value.delivery.key.game_code === key.game_code
    && value.delivery.key.generation === key.generation;
}

/** A player record the result screen reads: seat identity, life, elimination. */
function isTerminalPlayerRecord(value: unknown): boolean {
  if (!isObjectRecord(value)) return false;
  return typeof value.id === "number"
    && Number.isInteger(value.id)
    && value.id >= 0
    && typeof value.life === "number"
    && Number.isFinite(value.life)
    && (value.is_eliminated === undefined || typeof value.is_eliminated === "boolean");
}

function isObjectId(value: unknown): boolean {
  return typeof value === "number" && Number.isInteger(value);
}

/**
 * The resolved ability a stack entry exposes. The stack renderer walks
 * `targets` and the nested `sub_ability` chain, and reads `source_card_id` and
 * `description` for the entry label, so those are the fields admission
 * guarantees before the view can be retained, published, or rendered.
 */
function isTerminalAbilityRecord(value: unknown): boolean {
  if (!isObjectRecord(value)) return false;
  return Array.isArray(value.targets)
    && (value.sub_ability === undefined || value.sub_ability === null || isTerminalAbilityRecord(value.sub_ability))
    && (value.else_ability === undefined || value.else_ability === null || isTerminalAbilityRecord(value.else_ability))
    && (value.description === undefined || typeof value.description === "string")
    && (value.selected_mode_labels === undefined
      || (Array.isArray(value.selected_mode_labels)
        && value.selected_mode_labels.every((label) => typeof label === "string")))
    && (value.source_card_id === undefined || isObjectId(value.source_card_id));
}

/** One frozen combat-damage assignment of a pre-M10 `CombatDamage` entry. */
function isTerminalCombatDamageAssignment(value: unknown): boolean {
  if (!isObjectRecord(value) || !isObjectRecord(value.source) || !isObjectRecord(value.target)) {
    return false;
  }
  if (!isObjectId(value.source.object_id) || typeof value.amount !== "number") return false;
  if (typeof value.target.type !== "string") return false;
  switch (value.target.type) {
    case "Object": {
      const data = value.target.data;
      return isObjectRecord(data) && isObjectId(data.object_id);
    }
    case "Player":
      return isObjectId(value.target.data);
    default:
      return false;
  }
}

/**
 * The typed kind the stack renderer switches on (`StackEntry.tsx`,
 * `stackTargets.ts`). Every variant carries a `data` payload; the variants the
 * renderer dereferences have their payload fields checked here as well.
 */
function isTerminalStackEntryKind(value: unknown): boolean {
  if (!isObjectRecord(value) || typeof value.type !== "string" || !isObjectRecord(value.data)) {
    return false;
  }
  const data = value.data;
  switch (value.type) {
    case "Spell":
      return isObjectId(data.card_id)
        && (data.ability === undefined || isTerminalAbilityRecord(data.ability));
    case "ActivatedAbility":
      return isObjectId(data.source_id) && isTerminalAbilityRecord(data.ability);
    case "TriggeredAbility":
      return isObjectId(data.source_id)
        && isTerminalAbilityRecord(data.ability)
        && (data.description === undefined || typeof data.description === "string")
        && (data.source_name === undefined || typeof data.source_name === "string")
        && (data.provenance === undefined || isObjectRecord(data.provenance));
    case "KeywordAction":
      return isObjectRecord(data.action);
    case "CombatDamage":
      return (data.sub_step === "FirstStrike" || data.sub_step === "Regular")
        && Array.isArray(data.assignments)
        && data.assignments.every(isTerminalCombatDamageAssignment);
    default:
      return false;
  }
}

/** A stack entry the board renders: identity, controller, and a typed kind. */
function isTerminalStackEntry(value: unknown): boolean {
  if (!isObjectRecord(value)) return false;
  return isObjectId(value.id)
    && isObjectId(value.source_id)
    && isObjectId(value.controller)
    && isTerminalStackEntryKind(value.kind);
}

/**
 * Validates the final Full state a terminal delivery carries: the typed player
 * records the result screen labels and the top-level collections GamePage
 * renders behind it. A delivery whose view fails this contract is rejected as
 * a whole by `isValidFullTerminalDelivery`, so it can never be retained,
 * acknowledged, or installed as the live game state.
 */
export function isValidFinalView(value: unknown): value is GameState {
  if (!isObjectRecord(value)) return false;
  const state = value as Partial<GameState>;
  const waitingFor = state.waiting_for;
  return Array.isArray(state.players)
    && state.players.length > 0
    && state.players.every(isTerminalPlayerRecord)
    && typeof state.turn_number === "number"
    && Number.isInteger(state.turn_number)
    && typeof state.active_player === "number"
    && typeof state.priority_player === "number"
    && typeof state.phase === "string"
    && Array.isArray(state.battlefield)
    && state.battlefield.every(isObjectId)
    && Array.isArray(state.stack)
    && state.stack.every(isTerminalStackEntry)
    && (state.resolving_stack_entry === undefined
      || isTerminalStackEntry(state.resolving_stack_entry))
    && Array.isArray(state.exile)
    && state.exile.every(isObjectId)
    && isObjectRecord(state.objects)
    && isObjectRecord(waitingFor)
    && typeof waitingFor.type === "string";
}

/** A legacy state snapshot is never a terminal delivery capability. */
export function isValidFullTerminalDelivery(value: unknown): value is FullTerminalDelivery {
  if (!value || typeof value !== "object" || Array.isArray(value)) return false;
  const delivery = value as Partial<FullTerminalDelivery>;
  const key = delivery.key;
  const display = delivery.display;
  if (!key || typeof key !== "object" || Array.isArray(key) || !display || typeof display !== "object" || Array.isArray(display)) {
    return false;
  }
  return typeof key.game_code === "string"
    && key.game_code.length > 0
    && typeof key.generation === "number"
    && Number.isSafeInteger(key.generation)
    && key.generation > 0
    && typeof delivery.terminalRevision === "number"
    && Number.isSafeInteger(delivery.terminalRevision)
    && delivery.terminalRevision >= 0
    && typeof delivery.deliveryId === "string"
    && delivery.deliveryId.length > 0
    && typeof delivery.credential === "string"
    && delivery.credential.length > 0
    && typeof display.reason === "string"
    && (typeof display.winner === "number" || display.winner === null)
    && (delivery.finalView === undefined || isValidFinalView(delivery.finalView));
}

/**
 * Commits a delivery, bound to the endpoint it came over and to its recipient,
 * before normal websocket session state is cleared. Equal deliveries are
 * idempotent; a different terminal for the same endpoint, recipient and key
 * must use the explicit replacement operation below. Another endpoint's or
 * another recipient's delivery under the same key is a separate record, which
 * this neither reads nor replaces. An empty endpoint or token retains nothing.
 */
export async function commitFullTerminalDelivery(
  recipient: FullTerminalRecipient,
  delivery: FullTerminalDelivery,
): Promise<boolean> {
  const bound = boundRecipientOf(recipient);
  if (bound === null || !isValidFullTerminalDelivery(delivery)) return false;
  const name = recordName(bound, delivery.key);
  try {
    const existing = await get<unknown>(name, getTerminalStore());
    if (existing) {
      return isBoundRecordOf(existing, bound, delivery.key)
        && existing.delivery.deliveryId === delivery.deliveryId
        && existing.delivery.credential === delivery.credential;
    }
    const record: BoundTerminalRecord = { endpoint: bound.issuer, recipient: bound.token, delivery };
    await set(name, record, getTerminalStore());
    return true;
  } catch {
    return false;
  }
}

/**
 * The delivery retained for `key` from `recipient.endpoint`, the endpoint the
 * caller will send its credential to, for `recipient.playerToken`, the seat
 * the caller asks for. A delivery another endpoint issued or another
 * recipient received, or one stored in an earlier form, is never returned.
 */
export async function loadFullTerminalDelivery(
  recipient: FullTerminalRecipient,
  key: FullTerminalDelivery["key"],
): Promise<FullTerminalDelivery | null> {
  const bound = boundRecipientOf(recipient);
  if (bound === null) return null;
  try {
    const stored = await get<unknown>(recordName(bound, key), getTerminalStore());
    return isBoundRecordOf(stored, bound, key) ? stored.delivery : null;
  } catch {
    return null;
  }
}

/**
 * Replaces a stale cached delivery bound to `recipient` only after its
 * endpoint has issued a newer tuple.
 */
export async function replaceFullTerminalDelivery(
  recipient: FullTerminalRecipient,
  delivery: FullTerminalDelivery,
): Promise<boolean> {
  const bound = boundRecipientOf(recipient);
  if (bound === null || !isValidFullTerminalDelivery(delivery)) return false;
  try {
    const name = recordName(bound, delivery.key);
    const stored = await get<unknown>(name, getTerminalStore());
    const existing = isBoundRecordOf(stored, bound, delivery.key) ? stored.delivery : undefined;
    const retainsSameAuthority = existing?.deliveryId === delivery.deliveryId
      && existing.credential === delivery.credential;
    const replacement = delivery.finalView === undefined && retainsSameAuthority
      && existing.finalView !== undefined
      ? { ...delivery, finalView: existing.finalView }
      : delivery;
    const record: BoundTerminalRecord = { endpoint: bound.issuer, recipient: bound.token, delivery: replacement };
    await set(name, record, getTerminalStore());
    return true;
  } catch {
    return false;
  }
}

/**
 * Removes the delivery for `key` bound to `recipient`; no other endpoint's or
 * recipient's record, and none stored in an earlier form.
 */
export async function clearFullTerminalDelivery(
  recipient: FullTerminalRecipient,
  key: FullTerminalDelivery["key"],
): Promise<void> {
  const bound = boundRecipientOf(recipient);
  if (bound === null) return;
  try {
    await del(recordName(bound, key), getTerminalStore());
  } catch {
    // A terminal result is durable best-effort browser state. Server delivery
    // remains the authority and can be re-read with its credential.
  }
}

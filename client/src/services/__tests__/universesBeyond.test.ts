import { describe, expect, it } from "vitest";

import type { FormatConfig } from "../../adapter/types";
import {
  roomUniversesBeyondMismatch,
  universesBeyondPolicyOf,
  withUniversesBeyondPolicy,
} from "../universesBeyond";

function config(universes_beyond?: "allowed" | "banned"): FormatConfig {
  return {
    format: "Commander",
    starting_life: 40,
    min_players: 2,
    max_players: 4,
    deck_size: { type: "Exactly", data: 100 },
    singleton: true,
    command_zone: true,
    commander_damage_threshold: 21,
    poison_counter_threshold: 10,
    range_of_influence: null,
    team_based: false,
    sideboard_policy: { type: "Forbidden" },
    uses_commander: true,
    default_deck_copy_limit: { type: "UpTo", data: 1 },
    allow_debug_actions: false,
    ...(universes_beyond === undefined ? {} : { universes_beyond }),
  };
}

describe("withUniversesBeyondPolicy", () => {
  it("sets banned/allowed without mutating its input", () => {
    const allowed = config();
    const banned = withUniversesBeyondPolicy(allowed, true);
    expect(banned.universes_beyond).toBe("banned");
    expect(allowed.universes_beyond).toBeUndefined();
    expect(withUniversesBeyondPolicy(banned, false).universes_beyond).toBe("allowed");
    // Everything else is carried over unchanged.
    expect(banned.format).toBe(allowed.format);
    expect(banned.starting_life).toBe(allowed.starting_life);
  });
});

describe("universesBeyondPolicyOf", () => {
  it("treats absent and null as allowed and only banned as banned", () => {
    expect(universesBeyondPolicyOf(undefined)).toBe("allowed");
    expect(universesBeyondPolicyOf(null)).toBe("allowed");
    expect(universesBeyondPolicyOf(config())).toBe("allowed");
    expect(universesBeyondPolicyOf(config("allowed"))).toBe("allowed");
    expect(universesBeyondPolicyOf(config("banned"))).toBe("banned");
  });
});

describe("roomUniversesBeyondMismatch", () => {
  it("blocks only a banned player from a room that allows Universes Beyond", () => {
    expect(roomUniversesBeyondMismatch(config("allowed"), true)).toBe(true);
    expect(roomUniversesBeyondMismatch(config(), true)).toBe(true);
    expect(roomUniversesBeyondMismatch(null, true)).toBe(true);
    expect(roomUniversesBeyondMismatch(undefined, true)).toBe(true);
    // Banned room + banned player: matched.
    expect(roomUniversesBeyondMismatch(config("banned"), true)).toBe(false);
    // A player who allows UB may join a banned room (the room's rule applies).
    expect(roomUniversesBeyondMismatch(config("banned"), false)).toBe(false);
    expect(roomUniversesBeyondMismatch(config("allowed"), false)).toBe(false);
  });
});

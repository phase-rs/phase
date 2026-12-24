/**
 * ∞-channel cross-seam pin. The token golden is ENGINE-EMITTED by
 * `combo_infinite_pile::real_4p_object_growth_accept_writes_infinite_pile`, driving a REAL
 * 4-player dump through the REAL APNAP accept. Regenerate with
 * `UPDATE_WIRE_GOLDEN=1 cargo test -p phase-engine --test integration <fn>`. Never hand-edit them.
 * The life golden is emitted by `life_magnitude_display::own_life_growth_reads_unbounded_until_the_step_ends`
 * at its take frame and regenerates with the same command.
 * Every existing client test that touches these channels hand-writes its own `derived` block, so
 * this file is the only place the engine's wire shape and the client's readers meet.
 * The token golden is captured after the take, whose ∞ display stands until the step ends; if the
 * engine stopped writing it, the golden would regenerate empty and every assertion below would red.
 * The `unbounded_pile → Set` hop is performed here rather than by `gameStateView.ts`, because
 * driving that function would require committing a whole `GameState`; the ids, the field name and
 * the value encoding — the parts that actually differ across the language boundary — are
 * engine-authored.
 */
import { renderHook } from "@testing-library/react";
import { describe, expect, it } from "vitest";

import type {
  DerivedViews,
  GameObject,
  ObjectId,
  ResourceAxis,
  ResourceAxisTag,
  UnboundedFamily,
} from "../../adapter/types";
import { familyOf, UNBOUNDED_FAMILY_FOR_TEST } from "../../components/hud/HudBadges";
import { pillsOf, useCounterDisplay } from "../../hooks/useCounterDisplay";
import { lifeReadout } from "../../hooks/useDisplayedLife";
import { buildGameObject } from "../../test/factories/gameObjectFactory";
import { buildGameState } from "../../test/factories/gameStateFactory";
import familyTags from "../../test/fixtures/unbounded-family-tags.json";
import lifeWire from "../../test/fixtures/unbounded-life-wire.json";
import tokenWire from "../../test/fixtures/unbounded-token-wire.json";
import { setGameStoreForTest } from "../../test/helpers/gameStoreHelpers";
import { groupByName } from "../battlefieldProps";

const saproling = (id: ObjectId, tapped: boolean): GameObject =>
  buildGameObject({ id, name: "Saproling", tapped, card_id: 0, controller: 0, owner: 0 });

describe("unbounded ∞ wire seam (engine-emitted goldens)", () => {
  // RESIDUAL: this closes the ID/shape half only — the TS-side `GameObject`s are factory-built, so
  // the test cannot see an engine/client group-PARTITION mismatch, and `isUnboundedPile`'s
  // `members.every(...)` (`battlefieldProps.ts`) degrades such a mismatch silently to `×N` rather
  // than failing, which is exactly the user's symptom class.

  it("emits populated ∞ channels and omits the empty ones", () => {
    // (1) reach-guard: the engine emitted a populated pile, so the group assertions below are
    // not run against an empty set.
    expect(tokenWire.unbounded_pile).toEqual([402, 403, 404, 406, 407, 411]);
    // (3) omit-when-empty.
    expect("counter_display" in tokenWire).toBe(false);
    // (4) the exact row and badge shapes, so a field left on one side reds.
    expect(tokenWire.unbounded_resources).toEqual([
      { axis: "TokensCreated", player: 0 },
      { axis: "Casts", player: 0 },
    ]);
    expect(tokenWire.unbounded_families).toEqual([
      { player: 0, family: "tokens" },
      { player: 0, family: "casts" },
    ]);
  });

  it("pins EVERY axis tag to the same family in both languages", () => {
    // F4 — the TOTAL cross-language grouping guard. `unbounded-family-tags.json` is emitted by
    // `derived_views::tests::family_tag_table_matches_the_client_golden` from the engine's
    // `family_of` over one representative per `ResourceAxis` tag. Without this, the offer modal
    // (which still maps axes client-side via `familyOf`) and the HUD badge (which now reads the
    // engine's families) could group the same axis differently and nothing would notice.
    //
    // MUTATIONS: rename a Rust variant or drop `rename_all` ⇒ the golden regenerates with
    // different values ⇒ the per-key comparison reds. Change one Rust `family_of` arm ⇒ that key
    // diverges. Rename a TS literal ⇒ the `Record` typecheck reds AND this reds. Add an 18th axis
    // ⇒ TS's exhaustive `Record<ResourceAxisTag, …>` breaks the build, and until the Rust
    // representative list is extended the key sets differ ⇒ this reds.
    const golden = familyTags as Record<string, UnboundedFamily>;
    expect(Object.keys(golden).sort()).toEqual(Object.keys(UNBOUNDED_FAMILY_FOR_TEST).sort());
    for (const [tag, family] of Object.entries(golden)) {
      expect(UNBOUNDED_FAMILY_FOR_TEST[tag as ResourceAxisTag]).toBe(family);
    }
  });

  it("drives the real groupByName pile predicate off engine ids", () => {
    const unboundedPileIds: ReadonlySet<ObjectId> = new Set(tokenWire.unbounded_pile);
    const objects: GameObject[] = [
      ...[402, 403, 404, 406, 407, 411].map((id) => saproling(id, true)),
      ...[408, 409, 410].map((id) => saproling(id, false)),
      buildGameObject({
        id: 401,
        name: "Witherbloom, the Balancer",
        tapped: true,
        card_id: 9001,
        controller: 0,
        owner: 0,
      }),
    ];

    const groups = groupByName(objects, new Set(), unboundedPileIds, undefined, false);
    const groupOf = (id: ObjectId) => {
      const group = groups.find((g) => g.ids.includes(id));
      expect(group, `no group contains ${id}`).toBeDefined();
      return group!;
    };

    // NEGATIVES FIRST, POSITIVE LAST — deliberate. A failing `expect` throws and skips the rest of
    // the `it`, and the regression class this file exists to catch (the engine stops emitting the
    // pile) reds the POSITIVE. Asserting the negatives first keeps them observable as the paired
    // control in that same run instead of being skipped by the positive's throw.
    //
    // (5) paired NEGATIVE from the SAME groupByName call: same name, differs only on `tapped`.
    expect(groupOf(408).ids).toEqual([408, 409, 410]);
    expect(groupOf(408).isUnboundedPile).toBe(false);
    // (6) free third negative: tapped, but not a pile member — so it is not "everything tapped".
    expect(groupOf(401).isUnboundedPile).toBe(false);
    // (4) paired POSITIVE: the tapped Saprolings the engine named.
    expect(groupOf(402).ids).toEqual([402, 403, 404, 406, 407, 411]);
    expect(groupOf(402).isUnboundedPile).toBe(true);
  });

  it("decodes the unit axis shape through the real familyOf", () => {
    // A unit variant is a bare string on the wire.
    expect(familyOf(tokenWire.unbounded_resources[0].axis as ResourceAxis)).toBe("tokens");
  });

  // The zustand v5 hazard the hook's shape exists to avoid: v5 has no shallow default, so the
  // selector result IS React's `getSnapshot` return, compared with `Object.is`. An allocating
  // selector returns a fresh ref on every store read and trips the getSnapshot cache. `tsc`
  // cannot see it; this asserts the referential stability directly.
  it("returns a referentially STABLE value across re-renders (zustand v5 getSnapshot)", () => {
    // COMPOSED: no engine golden carries a counter row.
    setGameStoreForTest({
      gameState: buildGameState({
        derived: {
          counter_display: { 405: { pills: [{ counter: "charge", count: 4, magnitude: "Unbounded" }] } },
        } as unknown as DerivedViews,
      }),
    });
    const marked = renderHook(() => useCounterDisplay(405));
    const firstMarked = marked.result.current;
    marked.rerender();
    expect(marked.result.current).toBe(firstMarked);

    // The dominant no-row case must be stable too — that is what the module constants are for.
    const bare = renderHook(() => useCounterDisplay(404));
    const firstBare = bare.result.current;
    bare.rerender();
    expect(bare.result.current).toBe(firstBare);
    expect(pillsOf(bare.result.current)).toBe(pillsOf(firstBare));
  });

  it("reads the engine-emitted life magnitude through lifeReadout", () => {
    expect(lifeWire).toEqual({ life_magnitude: { "0": "Unbounded" } });
    const gameState = buildGameState({ derived: lifeWire as unknown as DerivedViews });
    expect(lifeReadout(gameState, 0)).toEqual({ magnitude: "Unbounded" });
    expect(lifeReadout(gameState, 1)).toEqual({ magnitude: "Finite", life: 20 });
  });
});

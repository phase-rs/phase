import { expect, it } from "vitest";
import type { TriggerContextEvent, Zone } from "../../adapter/types.ts";
import i18n from "../../i18n";
import { SUPPORTED_LNGS } from "../../i18n/resources.ts";
import { formatTriggerContext, isTriggerContextDisplay } from "../triggerContext.ts";

const zoe = "\u2068Zoë\u2069";

const destinations: Record<Zone, [string, string]> = {
  Battlefield: ["entered the battlefield", " onto the battlefield"],
  Graveyard: ["went to the graveyard", ""],
  Exile: ["was exiled", " into exile"],
  Hand: ["went to its owner's hand", " into its owner's hand"],
  Library: ["went to the library", " into the library"],
  Command: ["went to the command zone", " into the command zone"],
  Stack: ["was put on the stack", " onto the stack"],
};

it.each(SUPPORTED_LNGS)("formats every trigger context in %s", lng => {
  const t = i18n.getFixedT(lng, "game");
  const check = (event: TriggerContextEvent, expected: string, player?: number, own?: number) => {
    const row = player === undefined ? { event } : { event, player };
    const result = formatTriggerContext(row, t, own, () => "Zoë");
    expect(result).toBeTruthy();
    expect(result).not.toMatch(/triggerContext|{{|}}|undefined|null/);
    if (lng === "en") expect(result).toBe(expected);
    else expect(result).not.toEqual(expected);
    for (const word of ["Zoë", "Memnite", "Opt", "Grizzly Bears"]) {
      if (expected.includes(word)) expect(result).toContain(word);
    }
  };
  for (const to of Object.keys(destinations) as Zone[]) {
    const [move, mill] = destinations[to];
    for (const [card, name] of [
      [{ type: "Named", data: "Memnite" }, "Memnite"],
      [{ type: "Unknown" }, "An object"],
      [{ type: "Hidden" }, "A hidden card"],
    ] as const) {
      check({ type: "ZoneChanged", data: { card, from: null, to } }, `${name} ${move}`, 0);
    }
    check({ type: "Milled", data: { to } }, `${zoe} milled a card${mill}`, 0);
    check({ type: "Milled", data: { to } }, `You milled a card${mill}`, 0, 0);
  }
  for (const own of [0, 1, undefined]) {
    const who = own === 0 ? "You" : zoe;
    for (const spell of ["Opt", null]) {
      check({ type: "SpellCast", data: { spell } }, `${who} cast ${spell ?? "a spell"}`, 0, own);
    }
    check({ type: "CardsRevealed", data: { cards: { type: "Named", data: "Opt" } } }, `${who} revealed Opt`, 0, own);
    for (const data of [1, 2, 5]) {
      check({ type: "CardsRevealed", data: { cards: { type: "Count", data } } }, `${who} revealed ${data} card${data === 1 ? "" : "s"}`, 0, own);
    }
    for (const kind of ["Combat", "Noncombat"] as const) {
      const hit = `dealt 2 ${kind === "Combat" ? "combat " : ""}damage to`;
      check({ type: "DamageDealt", data: { kind, amount: 2, source: "Memnite", recipient: { type: "Player" } } },
        `Memnite ${hit} ${own === 0 ? "you" : zoe}`, 0, own);
      for (const data of [null, "Grizzly Bears"]) {
        check({ type: "DamageDealt", data: { kind, amount: 2, source: null, recipient: { type: "Object", data } } },
          `A source ${hit} ${data ?? "an object"}`, undefined, own);
      }
    }
  }
  check({ type: "AbilityActivated", data: { source: null } }, "An ability was activated", 1);
  check({ type: "AbilityActivated", data: { source: "Prodigal Sorcerer" } }, "An ability of Prodigal Sorcerer was activated", 1);
  for (const [type, subject, base] of [
    ["VehicleCrewed", "Permanent", "A vehicle was crewed"],
    ["VehicleCrewed", "CostOnly", "The crew cost was paid"],
    ["Saddled", "Permanent", "A permanent was saddled"],
    ["Saddled", "CostOnly", "The saddle cost was paid"],
  ] as const) {
    for (const creatures of [0, 1, 2, 5]) {
      check({ type, data: { subject, creatures } },
        base + (creatures === 0 ? "" : ` by ${creatures} creature${creatures === 1 ? "" : "s"}`));
    }
  }
});

it.each(SUPPORTED_LNGS)("keeps both names literal in %s", lng => {
  const t = i18n.getFixedT(lng, "game");
  const player = "Zoë {R} {{count}} $&";
  const card = "星 $& {{player}} {R}";
  const result = formatTriggerContext({ player: 1, event: {
    type: "SpellCast", data: { spell: card },
  } }, t, 0, () => player);
  expect(result).toContain(player);
  expect(result).toContain(card);
  expect(formatTriggerContext({ player: 1, event: {
    type: "CardsRevealed", data: { cards: { type: "Count", data: 2 } },
  } }, t, 0, () => player)).toContain(player);
});

it("rejects unsupported or malformed events without rendering saved text", () => {
  const hit = { source: null, recipient: { type: "Player" }, amount: 2, kind: "Combat" };
  const move = { card: { type: "Hidden" }, from: null, to: "Hand" };
  const rows = [
    null, undefined, { label: "legacy" }, { event: { type: "Future", data: {} } },
    { event: { type: "DamageDealt", data: hit } },
    ...[{ kind: "Unknown" }, { amount: -1 }, { amount: 2 ** 32 }, { amount: 1.5 }, { source: "" },
      { recipient: { type: "Player", data: 0 } }, { recipient: { type: "Object", data: null } },
    ].map(patch => ({ player: 1, event: { type: "DamageDealt", data: { ...hit, ...patch } } })),
    ...[{ from: "" }, { to: null }, { card: { type: "Hidden", data: "secret" } }, { card: { type: "Named" } }]
      .map(patch => ({ player: 1, event: { type: "ZoneChanged", data: { ...move, ...patch } } })),
    { player: 0, event: { type: "Milled", data: { to: "Other" } } },
    { player: 0, object_id: 1, event: { type: "Milled", data: { to: "Exile" } } },
    { player: 1, event: { type: "CardsRevealed", data: { cards: { type: "Count", data: 0 } } } },
    { player: 1, event: { type: "AbilityActivated", data: { source: 1 } } },
    { event: { type: "Saddled", data: { subject: "Other", creatures: 1 } } },
    { event: { type: "VehicleCrewed", data: { subject: "Permanent", creatures: -1 } } },
  ];
  for (const row of rows) {
    expect(isTriggerContextDisplay(row)).toBe(false);
    expect(formatTriggerContext(row, i18n.getFixedT("en", "game"), 0, () => "Zoë")).toBeNull();
  }
});

it.each([
  ["Ada\u202E", "Ada"],
  ["Ada\u2069\u202E", "Ada"],
  ["\u202A\u202B\u202C\u202D\u202EAda\u2066\u2067\u2068\u2069", "Ada"],
  ["\uE0001\uE001Ada\uE0000\uE001", "\uE0001\uE001Ada\uE0000\uE001"],
])("keeps the player name %j from reordering the sentence", (name, shown) => {
  const event = { type: "SpellCast", data: { spell: "Opt" } };
  expect(formatTriggerContext({ player: 1, event }, i18n.getFixedT("en", "game"), 0, () => name))
    .toBe(`\u2068${shown}\u2069 cast Opt`);
});

it.each([
  ["en", 1, "A source dealt 1 damage to an object"],
  ["en", 2, "A source dealt 2 damage to an object"],
  ["en", 5, "A source dealt 5 damage to an object"],
  ["pl", 1, "Obiekt otrzymuje 1 obrażenie od nieznanego źródła"],
  ["pl", 2, "Obiekt otrzymuje 2 obrażenia od nieznanego źródła"],
  ["pl", 5, "Obiekt otrzymuje 5 obrażeń od nieznanego źródła"],
  ["fr", 1, "Une source a infligé 1 blessure à un objet"],
  ["fr", 2, "Une source a infligé 2 blessures à un objet"],
  ["fr", 5, "Une source a infligé 5 blessures à un objet"],
  ["de", 2, "Eine Quelle hat einem Objekt 2 Schaden zugefügt"],
  ["es", 2, "Una fuente hizo 2 de daño a un objeto"],
  ["it", 2, "Una fonte ha inflitto 2 danni a un oggetto"],
  ["pt", 2, "Uma fonte causou 2 de dano a um objeto"],
  ["ja", 2, "発生源がオブジェクトに2点のダメージを与えた"],
  ["zh", 2, "一个来源对一个物件造成了2点伤害"],
] as const)("inflects anonymous damage in %s at %i", (lng, amount, expected) => {
  const event = { type: "DamageDealt", data: {
    kind: "Noncombat", amount, source: null, recipient: { type: "Object", data: null },
  } };
  expect(formatTriggerContext({ event }, i18n.getFixedT(lng, "game"), 0, () => "Ada")).toBe(expected);
});

it.each([
  ["en", 1, "Memnite dealt 1 combat damage to you"],
  ["en", 2, "Memnite dealt 2 combat damage to you"],
  ["en", 5, "Memnite dealt 5 combat damage to you"],
  ["pl", 1, "Otrzymujesz 1 obrażenie bojowe od Memnite"],
  ["pl", 2, "Otrzymujesz 2 obrażenia bojowe od Memnite"],
  ["pl", 5, "Otrzymujesz 5 obrażeń bojowych od Memnite"],
  ["fr", 1, "Memnite vous a infligé 1 blessure de combat"],
  ["fr", 2, "Memnite vous a infligé 2 blessures de combat"],
  ["fr", 5, "Memnite vous a infligé 5 blessures de combat"],
] as const)("addresses the damaged seat in %s at %i", (lng, amount, expected) => {
  const event = { type: "DamageDealt", data: {
    kind: "Combat", amount, source: "Memnite", recipient: { type: "Player" },
  } };
  expect(formatTriggerContext({ player: 1, event }, i18n.getFixedT(lng, "game"), 1, () => "Ada")).toBe(expected);
});

it("says in German that a card was milled when it goes to exile instead", () => {
  const event = { type: "Milled", data: { to: "Exile" } };
  const format = (player: number) =>
    formatTriggerContext({ player, event }, i18n.getFixedT("de", "game"), 0, () => "Zoë");
  expect(format(0)).toBe("Du hast eine Karte gemillt, die ins Exil geschickt wurde");
  expect(format(1)).toBe(`${zoe} hat eine Karte gemillt, die ins Exil geschickt wurde`);
});

it("inflects Polish reveals and identifies the mill destination", () => {
  const format = (event: TriggerContextEvent, player = 0) =>
    formatTriggerContext({ player, event }, i18n.getFixedT("pl", "game"), 0, () => "Zoë");
  for (const [data, cards] of [[1, "1 kartę"], [2, "2 karty"], [5, "5 kart"]] as const) {
    const event = { type: "CardsRevealed", data: { cards: { type: "Count", data } } } as const;
    expect(format(event)).toBe(`Ujawniasz ${cards}`);
    expect(format(event, 1)).toBe(`${zoe} ujawnia ${cards}`);
  }
  expect(format({ type: "SpellCast", data: { spell: "Opt" } })).toBe("Rzucasz Opt");
  expect(format({ type: "Milled", data: { to: "Exile" } })).toBe("Mielisz kartę, która trafia na wygnanie");
});

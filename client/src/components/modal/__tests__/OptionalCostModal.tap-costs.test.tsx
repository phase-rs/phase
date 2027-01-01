import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { I18nextProvider } from "react-i18next";
import { capturedKicker } from "../../../adapter/__tests__/kickerFixture";
import { capturedDeclaration } from "../../../adapter/__tests__/buybackFixture";
import i18n from "../../../i18n";
import { OptionalCostModal } from "../../../pages/GamePage";
import { useGameStore } from "../../../stores/gameStore";

const { dispatch, imageRequest, inspectHoverProps } = vi.hoisted(() => ({
  dispatch: vi.fn(),
  imageRequest: vi.fn(() => ({ isLoading: true })),
  inspectHoverProps: vi.fn(() => ({})),
}));
vi.mock("../../../hooks/useCardImage.ts", () => ({ useCardImage: imageRequest }));
vi.mock("../../../hooks/useInspectHoverProps.ts", () => ({ useInspectHoverProps: () => inspectHoverProps }));
vi.mock("../../../hooks/useGameDispatch.ts", () => ({ useGameDispatch: () => dispatch }));
afterEach(() => {
  cleanup();
  vi.clearAllMocks();
  useGameStore.setState({ waitingFor: null, gameState: null, viewerInteraction: null });
});

function publish({ wait, view }: ReturnType<typeof capturedDeclaration>, opportunity?: unknown, identity = "wait.1") {
  act(() => useGameStore.setState({
    waitingFor: wait,
    gameState: { objects: {}, derived: { choice_presentation: view, waiting_for_identity: identity } } as never,
    viewerInteraction: opportunity !== undefined ? { opportunities: [{ interactionId: opportunity }] } as never : null,
  }));
}
const button = (name: string | RegExp) => screen.getByRole("button", { name });
const payload = (index: number) => ({ type: "DecideOptionalCost", data: { index } });

type Frame = ReturnType<typeof capturedDeclaration>;
const taps = ["TeamworkCrossover", "ConspireDiscovery"] as const;
describe.each(taps)("%s", name => {
  const teamwork = name === "TeamworkCrossover";
  const fresh = () => capturedDeclaration(name);
  const yes = teamwork ? "Use teamwork 2" : "Conspire";
  const no = teamwork ? "Continue without teamwork" : "Continue without conspiring";
  const detail = teamwork ? "Tap any number of creatures you control with total power 2 or more" : "Tap two untapped creatures you control that each share a color with this spell";
  function show(frame: Frame, opportunity?: unknown) {
    cleanup();
    vi.clearAllMocks();
    publish(frame, opportunity);
    render(<OptionalCostModal />);
  }
  function positive() {
    show(fresh());
    expect(screen.getByText(yes + "?")).toBeInTheDocument();
    expect(button(yes)).toHaveAccessibleDescription(detail);
    expect(button(no)).toBeEnabled();
  }

  const declarations: [NonNullable<Parameters<typeof capturedDeclaration>[0]>, number][] = teamwork ? [
    ["TeamworkBeast", 1], ["TeamworkCrossover", 2], ["TeamworkHeroic", 3], ["Teamwork", 4],
    ["TeamworkHeroes", 5], ["TeamworkOwner", 2], ["TeamworkDelegated", 2], ["TeamworkRecast", 2],
  ] : [
    ["Conspire", 0], ["ConspireDiscovery", 0], ["ConspireOwner", 0], ["ConspireDelegated", 0], ["ConspireRecast", 0],
  ];
  it.each(declarations)("declaration_words %s", (name, power) => {
    const yes = teamwork ? `Use teamwork ${power}` : "Conspire";
    const detail = teamwork ? `Tap any number of creatures you control with total power ${power} or more`
      : "Tap two untapped creatures you control that each share a color with this spell";
    for (const reverse of [false, true]) for (const [index, label] of [yes, no].entries()) {
      const f = capturedDeclaration(name);
      if (reverse) f.view!.outcomes.reverse();
      show(f, f.view!.interaction_id);
      expect(screen.getByText(yes + "?")).toBeInTheDocument();
      expect(button(yes)).toHaveAccessibleDescription(detail);
      expect(button(no)).not.toHaveAccessibleDescription();
      expect(button(no)).toBeEnabled();
      expect(button(label)).not.toHaveFocus();
      expect(dispatch).not.toHaveBeenCalled();
      expect(screen.getAllByRole("button").filter(b => b !== button("Close")))
        .toEqual(reverse ? [button(no), button(yes)] : [button(yes), button(no)]);
      expect(screen.getByText(f.view!.source!.name)).toBeInTheDocument();
      expect(inspectHoverProps).toHaveBeenCalledWith(f.wait.data.pending_cast.object_id);
      fireEvent.click(button(label));
      expect(dispatch).toHaveBeenCalledExactlyOnceWith(payload(index));
    }
  });

  function legacy(f: Frame, opportunity?: unknown, labels = ["Pay Activate", "Skip"]) {
    for (const [i, label] of [...labels, "Close"].entries()) {
      show(f, opportunity);
      expect(screen.queryByText(detail)).toBeNull();
      const source = f.view?.source?.name;
      if (typeof source === "string" && source.trim()) expect(screen.queryByText(source)).toBeNull();
      expect(screen.queryByText(yes + "?")).toBeNull();
      expect(inspectHoverProps).not.toHaveBeenCalled();
      expect(imageRequest).not.toHaveBeenCalled();
      if (labels[0] === "Pay Activate") expect(screen.getByText("Pay additional cost: Activate?")).toBeInTheDocument();
      fireEvent.click(button(label));
      expect(dispatch).toHaveBeenCalledExactlyOnceWith(i === 2 ? { type: "CancelCast" } : payload(i));
    }
  }

  it("invalid_declaration", () => {
    const edits: ((f: Frame) => void)[] = [
      f => { f.view = undefined; },
      f => Reflect.deleteProperty(f.view!, "question"),
      f => Reflect.deleteProperty(f.view!.question, "family"),
      f => Reflect.deleteProperty(f.view!.question, "type"),
      f => Object.assign(f.view!.question, { type: "Unknown" }),
      f => Object.assign(f.view!.question, { cost: null }),
      f => Object.assign(f.view!.question, { extra: true }),
      f => Reflect.deleteProperty(f.wait.data, "origin"),
      f => Object.assign(f.wait.data, { origin: "Bargain" }),
      f => Object.assign(f.wait.data, { gift_kind: { type: "Card" } }),
      f => Reflect.deleteProperty(f.wait.data, "times_kicked"),
      ...[1, -1, 0.5, null].map(times_kicked => (f: Frame) => Object.assign(f.wait.data, { times_kicked })),
      f => Reflect.deleteProperty(f.view!, "outcomes"),
      f => Object.assign(f.view!, { outcomes: null }),
      f => Object.assign(f.view!.outcomes[0], { tone: null }),
      f => Object.assign(f.view!.outcomes[1], { answer: { type: "Accept" } }),
      f => { f.view!.outcomes[0] = null as never; },
      f => f.view!.outcomes.pop(),
      f => Reflect.deleteProperty(f.view!.outcomes[0], "answer"),
      f => Reflect.deleteProperty(f.view!.outcomes[0], "label"),
      f => Reflect.deleteProperty(f.view!.outcomes[0], "tone"),
      f => Object.assign(f.view!.outcomes[0], { answer: null }),
      f => Object.assign(f.view!.outcomes[0], { label: null }),
      f => f.view!.outcomes.push(f.view!.outcomes[0]),
      f => { f.view!.outcomes[1] = f.view!.outcomes[0]; },
      f => Object.assign(f.view!.outcomes[0].answer, { type: "Unknown" }),
      f => Object.assign(f.view!.outcomes[0].label, { type: "Decline" }),
      f => Object.assign(f.view!.outcomes[0], { tone: "safe" }),
      f => Object.assign(f.view!.outcomes[0], { remembered_label: {} }),
      f => Object.assign(f.view!, { default_answer: { type: "Accept" } }),
    ];
    for (const name of ["Capsize", "Agate", "Spree0", "Arco0", "Bargain", "CasualtyJoin", teamwork ? "Conspire" : "Teamwork"] as const)
      edits.push(f => { f.view!.question = capturedDeclaration(name).view!.question; });
    for (const edit of edits) {
      positive();
      const f = fresh();
      edit(f);
      legacy(f);
      positive();
    }
  }, 30000);

  it("checks the declaration family and wait metadata", () => {
    function parts(f: Frame) {
      const q = f.view!.question;
      const c = f.wait.data.cost;
      if (q.type !== "PayKeywordCost" || q.family.type !== "Once" || c.type !== "Optional") throw Error();
      return { family: q.family, cost: c.data };
    }
    const edits: ((p: ReturnType<typeof parts>) => void)[] = [
      p => Reflect.deleteProperty(p.family, "cost"),
      p => Reflect.deleteProperty(p.family, "type"),
      p => teamwork ? Reflect.deleteProperty(p.family.cost, "power") : Object.assign(p.family.cost, { power: 2 }),
      p => Object.assign(p.family, { keyword: "Casualty" }),
      p => Object.assign(p.family.cost, { type: "Unknown" }),
      ...[null, "2", true, 0, -1, 1.5, 2 ** 53, 2 ** 32].map(power =>
        (p: ReturnType<typeof parts>) => Object.assign(p.family.cost, { power })),
      p => Reflect.deleteProperty(p.family.cost, "type"),
      p => Object.assign(p.family, { type: "Unknown" }),
      p => Object.assign(p.family.cost, { type: "Offspring" }),
      p => Object.assign(p.family.cost, { cost: {} }),
      p => Object.assign(p.family, { declared: 0 }),
      p => Object.assign(p.family, { next_total: 1 }),
      p => { p.cost.printed_additional_cost_ordinal = 0; },
      p => Object.assign(p.family, { extra: true }),
      p => Object.assign(p.family.cost, { extra: true }),
    ];
    for (const edit of edits) {
      positive();
      const f = fresh();
      edit(parts(f));
      legacy(f);
      positive();
    }
    const f = fresh();
    const { cost } = parts(f);
    cost.repeatable = false;
    Object.assign(cost, { printed_additional_cost_ordinal: null });
    show(f);
    expect(button(yes)).toBeEnabled();
    cost.repeatable = true;
    legacy(f, undefined, ["Pay Activate You'll be asked again so you can pay it multiple times.", "Cast without paying Finish casting now with 0 payments."]);
    positive();
    const again = fresh();
    parts(again).cost.repeatable = true;
    again.wait.data.times_kicked = 1;
    legacy(again, undefined, ["Pay Activate again", "Done — finish casting (paid 1×) Stop paying this additional cost and pay the total cost."]);
    expect(screen.getByText("Additional cost — paid 1×. Pay Activate again?")).toBeInTheDocument();
    positive();
    const gift = capturedDeclaration("GiftTreasure");
    gift.view = fresh().view;
    legacy(gift, undefined, ["Promise a Treasure", "Cast without promising"]);
  }, 30000);

  it("accepts the largest engine threshold and never derives power from the payment", () => {
    if (!teamwork) {
      const f = fresh();
      const q = f.view!.question;
      if (q.type !== "PayKeywordCost" || q.family.type !== "Once") throw Error();
      Object.assign(q.family.cost, { power: 2147483647 });
      legacy(f);
      return;
    }
    const f = fresh();
    const q = f.view!.question;
    if (q.type !== "PayKeywordCost" || q.family.type !== "Once" || q.family.cost.type !== "Teamwork") throw Error();
    q.family.cost.power = 2147483647;
    show(f);
    expect(button("Use teamwork 2147483647")).toHaveAccessibleDescription("Tap any number of creatures you control with total power 2147483647 or more");
    q.family.cost.power = 2147483648;
    legacy(f);
  });

  it("uses the bound source name without changing the declaration", () => {
    const f = fresh();
    f.view!.source!.name = "Renamed source";
    show(f, f.view!.interaction_id);
    expect(screen.getByText("Renamed source")).toBeInTheDocument();
    expect(screen.getByText(yes + "?")).toBeInTheDocument();
    expect(button(yes)).toHaveAccessibleDescription(detail);
    expect(button(no)).toBeEnabled();
    expect(inspectHoverProps).toHaveBeenCalledWith(f.wait.data.pending_cast.object_id);
  });

  it("keeps the captured hidden offer on both legacy answers without a source", () => {
    const f = capturedDeclaration(teamwork ? "TeamworkHidden" : "ConspireHidden");
    expect(f.view).toBeUndefined();
    legacy(f, f.interaction!.opportunities[0].interactionId);
    expect(screen.queryByText(yes + "?")).toBeNull();
    expect(screen.queryByText(teamwork ? "Crossover Collaboration" : "Ghastly Discovery")).toBeNull();
  });

  it("keeps Burst Lightning's kicker answers with and without a tap-family donor", () => {
    const frame = { ...capturedKicker("Burst"), interaction: undefined };
    for (const [index, label] of [/^Kick/, /^Continue/].entries()) {
      show(frame);
      fireEvent.click(button(label));
      expect(dispatch).toHaveBeenCalledExactlyOnceWith(payload(index));
    }
    for (const view of [undefined, fresh().view]) legacy({ ...frame, view }, undefined, [
      "Pay 4 — kick it Adds a kicker to this spell.",
      "Cast without kicking Finish casting now with 0 kickers — the spell still resolves.",
    ]);
  });

  it("neighbors", () => {
    for (const [key, labels] of [
      ["GiftTreasure", ["Promise a Treasure", "Cast without promising"]],
      ["Behold", ["Pay Activate", "Skip"]], ["Offering", ["Pay Sacrifice", "Skip"]],
      ["Linked", ["Pay Sacrifice", "Skip"]], ["GrantedTap", ["Pay Activate", "Skip"]],
      ["CompetingTap", ["Pay Activate", "Skip"]], ["ModalTap", ["Pay Activate", "Skip"]],
      ["Bargain", ["Pay Sacrifice", "Skip"]], ["CasualtyJoin", ["Pay Sacrifice", "Skip"]],
    ] as const) {
      const frame = capturedDeclaration(key);
      if (key === "Bargain" || key === "CasualtyJoin") {
        show(frame);
        expect(button(key === "Bargain" ? "Bargain this spell" : "Pay casualty 2")).toBeEnabled();
      } else expect(frame.view).toBeUndefined();
      legacy({ ...frame, view: undefined }, undefined, [...labels]);
      // Independent games can reuse both IDs. Challenge the origin with the other family.
      const donor = frame.wait.data.origin === "Teamwork" ? capturedDeclaration("ConspireDiscovery")
        : frame.wait.data.origin === "Conspire" ? capturedDeclaration("TeamworkCrossover") : fresh();
      legacy({ ...frame, view: donor.view }, donor.view!.interaction_id, [...labels]);
    }
  }, 30000);

  it.each([
    ["Capsize", "Pay buyback", "Pay 3", "Skip"],
    ["Agate", "Pay offspring", "Pay 1 R", "Skip"],
    ["Arco0", "Pay squad once", "Pay 2 You'll be asked again so you can pay it multiple times.", "Cast without paying Finish casting now with 0 payments."],
    ["Spree1", "Pay once more (2 total)", "Pay R again", "Done — finish casting (paid 1×) Stop paying this additional cost and pay the total cost."],
  ] as const)("neighbors %s", (key, label, pay, skip) => {
    const frame = capturedDeclaration(key);
    show(frame);
    expect(button(label)).toBeEnabled();
    for (const view of [undefined, fresh().view]) legacy({ ...frame, view }, undefined, [pay, skip]);
  });

  it("binding_bytes", () => {
    for (const id of ["", "  ", 7, "a".repeat(257), "é".repeat(129)]) {
      const f = fresh();
      Object.assign(f.view!, { interaction_id: id });
      legacy(f, id);
      legacy(f);
    }
    for (const id of ["a".repeat(256), "é".repeat(128), undefined]) {
      const f = fresh();
      Object.assign(f.view!, { interaction_id: id });
      for (const opportunity of [id, undefined]) {
        show(f, opportunity);
        expect(button(yes)).toBeInTheDocument();
      }
      legacy(f, "other");
    }
    for (const invalid of ["", " ", {}, 0, 1.5, 2 ** 53, 99]) {
      const f = fresh();
      Object.assign(f.view!.source!, typeof invalid === "number" ? { object_id: invalid } : { name: invalid });
      legacy(f);
    }
    for (const missing of ["source", "object_id"] as const) {
      const f = fresh();
      const name = f.view!.source!.name;
      Reflect.deleteProperty(missing === "source" ? f.view! : f.view!.source!, missing);
      show(f);
      expect(button(yes)).toHaveAccessibleDescription(detail);
      expect(screen.queryByText(name)).toBeNull();
      expect(imageRequest).not.toHaveBeenCalled();
      expect(inspectHoverProps).not.toHaveBeenCalled();
    }
    for (const source of [null, { name: "Missing", object_id: null }]) {
      const f = fresh();
      f.view!.source = source;
      show(f);
      expect(button(yes)).toBeInTheDocument();
      expect(screen.queryByText("Missing")).toBeNull();
      expect(imageRequest).not.toHaveBeenCalled();
      expect(inspectHoverProps).not.toHaveBeenCalled();
    }
  }, 30000);

  it.each(["Enter", " "])("held_and_abort %s", key => {
    for (const [i, label] of [yes, no].entries()) {
      const f = fresh();
      show(f);
      const row = button(label);
      row.focus();
      fireEvent.keyDown(row, { key });
      fireEvent.click(row, { detail: 0 });
      expect(dispatch).toHaveBeenCalledExactlyOnceWith(payload(i));
      dispatch.mockClear();
      const next = capturedDeclaration(teamwork ? "TeamworkRecast" : "ConspireRecast");
      publish(next, next.view!.interaction_id);
      const changed = button(label);
      expect(changed).not.toBe(row);
      changed.focus();
      fireEvent.keyDown(changed, { key, repeat: true });
      fireEvent.click(changed, { detail: 0 });
      expect(dispatch).not.toHaveBeenCalled();
      fireEvent.keyUp(changed, { key });
      fireEvent.keyDown(changed, { key });
      fireEvent.keyUp(changed, { key });
      fireEvent.click(changed, { detail: 0 });
      expect(dispatch).toHaveBeenCalledExactlyOnceWith(payload(i));
      show(f);
      if (i) fireEvent.keyDown(window, { key: "Escape" });
      else fireEvent.click(button("Close"));
      expect(dispatch).toHaveBeenCalledExactlyOnceWith({ type: "CancelCast" });
    }
  });
});
const words = [["de", ["Teamwork N nutzen?", "Teamwork N nutzen", "Tappe beliebig viele Kreaturen, die du kontrollierst und die zusammen Stärke N oder mehr haben", "Ohne Teamwork fortfahren"],
  ["Verschwören?", "Verschwören", "Tappe zwei ungetappte Kreaturen, die du kontrollierst und die jeweils eine Farbe mit diesem Zauberspruch gemeinsam haben", "Ohne Verschwören fortfahren"]],
  ["en", ["Use teamwork N?", "Use teamwork N", "Tap any number of creatures you control with total power N or more", "Continue without teamwork"],
  ["Conspire?", "Conspire", "Tap two untapped creatures you control that each share a color with this spell", "Continue without conspiring"]],
  ["es", ["¿Usar colaboración N?", "Usar colaboración N", "Gira cualquier cantidad de criaturas que controlas con una fuerza total de N o más", "Continuar sin colaboración"],
  ["¿Conspirar?", "Conspirar", "Gira dos criaturas enderezadas que controlas y que compartan cada una un color con este hechizo", "Continuar sin conspirar"]],
  ["fr", ["Utiliser le travail d’équipe N ?", "Utiliser le travail d’équipe N", "Engagez n’importe quel nombre de créatures que vous contrôlez dont la force totale est supérieure ou égale à N", "Continuer sans travail d’équipe"],
  ["Conspiration ?", "Conspiration", "Engagez deux créatures dégagées que vous contrôlez qui partagent chacune une couleur avec ce sort", "Continuer sans conspiration"]],
  ["it", ["Usare lavoro di squadra N?", "Usa lavoro di squadra N", "TAPpa un qualsiasi numero di creature che controlli con forza totale pari o superiore a N", "Continua senza lavoro di squadra"],
  ["Cospirare?", "Cospira", "TAPpa due creature STAPpate che controlli che condividano ciascuna un colore con questa magia", "Continua senza cospirare"]],
  ["ja", ["チームワークNを使う？", "チームワークNを使う", "あなたがコントロールしている望む数のクリーチャーを、パワーの合計がN以上になるようにタップする", "チームワークを使わずに続ける"],
  ["共謀する？", "共謀する", "あなたがコントロールしていてそれぞれこの呪文と共通の色を持つアンタップ状態のクリーチャー２体をタップする", "共謀せずに続ける"]],
  ["pl", ["Użyć teamwork N?", "Użyj teamwork N", "Przekręć dowolną liczbę stworów pod twoją kontrolą o łącznej sile co najmniej N", "Kontynuuj bez teamwork"],
  ["Użyć conspire?", "Użyj conspire", "Przekręć dwa odkręcone stwory pod twoją kontrolą, z których każdy ma wspólny kolor z tym czarem", "Kontynuuj bez conspire"]],
  ["pt", ["Usar trabalho em equipe N?", "Usar trabalho em equipe N", "Vire qualquer número de criaturas que você controla com poder total igual ou superior a N", "Continuar sem trabalho em equipe"],
  ["Conspirar?", "Conspirar", "Vire duas criaturas desviradas que você controla e que tenham, cada uma, uma cor em comum com esta mágica", "Continuar sem conspirar"]],
  ["zh", ["使用团队合作N？", "使用团队合作N", "横置任意数量由你操控且力量总和为N或以上的生物", "不使用团队合作并继续"],
  ["协力？", "协力", "横置两个由你操控且各自与此咒语有共通颜色的未横置生物", "不协力并继续"]]] as const;
it.each(words)("literal_locales %s", async (lng, team, conspire) => {
  const local = i18n.cloneInstance({ lng, fallbackLng: false });
  await local.changeLanguage(lng);
  for (const [name, power] of [["TeamworkBeast", "1"], ["TeamworkCrossover", "2"], ["TeamworkHeroic", "3"], ["Teamwork", "4"], ["TeamworkHeroes", "5"], ["Conspire", ""]] as const) {
    cleanup();
    publish(capturedDeclaration(name));
    render(<I18nextProvider i18n={local}><OptionalCostModal /></I18nextProvider>);
    const [title, accept, description, decline] = (power ? team : conspire).map(text => text.replace("N", power));
    expect(screen.getByText(title)).toBeInTheDocument();
    expect(button(accept)).toHaveAccessibleDescription(description);
    expect(button(decline)).not.toHaveAccessibleDescription();
  }
});

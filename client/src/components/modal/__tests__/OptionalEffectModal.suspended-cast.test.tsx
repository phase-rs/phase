import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { I18nextProvider } from "react-i18next";
import { afterEach, expect, it, vi } from "vitest";
import type { ChoicePresentation, WaitingFor } from "../../../adapter/types";
import i18n from "../../../i18n";
import { gameObjectFactory } from "../../../test/factories/gameObjectFactory";
import { OptionalEffectModalContent } from "../OptionalEffectModal";

vi.mock("../../../hooks/useCardImage.ts", () => ({ useCardImage: () => ({ src: null, isLoading: false }) }));
const inspect = vi.hoisted(() => vi.fn(() => ({})));
vi.mock("../../../hooks/useInspectHoverProps.ts", () => ({ useInspectHoverProps: () => inspect }));
afterEach(() => { cleanup(); inspect.mockClear(); });

function offer(name = "Ancestral Vision") {
  const waitingFor: Extract<WaitingFor, { type: "OptionalEffectChoice" }> = {
    type: "OptionalEffectChoice",
    data: { player: 1, source_id: 7, source_display_name: name, decision_subject_id: 7 },
  };
  const presentation: ChoicePresentation = {
    source: { name, object_id: 7 },
    trigger_events: [], done_steps: [], later_steps: [], default_answer: null,
    question: { type: "CastWithoutPaying", card: { name, object_id: 7 } },
    outcomes: [
      { answer: { type: "Accept" }, label: { type: "CastWithoutPaying", answer: { type: "Accept" } }, tone: "neutral", remembered_label: null },
      { answer: { type: "Decline" }, label: { type: "CastWithoutPaying", answer: { type: "Decline" } }, tone: "neutral", remembered_label: null },
    ],
  };
  const objects = { 7: gameObjectFactory.named(name).withId(7).build() };
  return { waitingFor, presentation, submitter: 1, objects, dispatch: vi.fn() };
}

const copy = {
  en: ["Cast Ancestral Vision without paying its mana cost?", "Cast Ancestral Vision", "Leave Ancestral Vision in exile"],
  de: ["Ancestral Vision wirken, ohne seine Manakosten zu bezahlen?", "Ancestral Vision wirken", "Ancestral Vision im Exil lassen"],
  es: ["¿Lanzar Ancestral Vision sin pagar su coste de maná?", "Lanzar Ancestral Vision", "Dejar Ancestral Vision en el exilio"],
  fr: ["Lancer Ancestral Vision sans payer son coût de mana ?", "Lancer Ancestral Vision", "Laisser Ancestral Vision en exil"],
  it: ["Vuoi lanciare Ancestral Vision senza pagare il suo costo di mana?", "Lancia Ancestral Vision", "Lascia Ancestral Vision in esilio"],
  ja: ["Ancestral Visionをマナ・コストを支払うことなく唱えますか？", "Ancestral Visionを唱える", "Ancestral Visionを追放領域に残す"],
  pl: ["Rzucić Ancestral Vision bez płacenia kosztu many?", "Rzuć Ancestral Vision", "Zostaw Ancestral Vision na wygnaniu"],
  pt: ["Conjurar Ancestral Vision sem pagar seu custo de mana?", "Conjurar Ancestral Vision", "Deixar Ancestral Vision no exílio"],
  zh: ["不支付法术力费用施放Ancestral Vision吗？", "施放Ancestral Vision", "将Ancestral Vision留在放逐区"],
};
const button = (label: string) => screen.getAllByRole("button").find(node => node.textContent === label)!;

it.each(Object.entries(copy))("names the spell in both title sizes and answers in %s", async (lng, [title, yes, no]) => {
  const local = i18n.cloneInstance({ lng, fallbackLng: false });
  await local.changeLanguage(lng);
  const props = offer();
  const accept = lng === "en";
  if (accept) {
    Object.assign(props, { submitter: 0, objects: undefined });
    Object.assign(props.waitingFor.data, { description: null });
  }
  render(<I18nextProvider i18n={local}><OptionalEffectModalContent {...props} /></I18nextProvider>);
  expect(screen.getByRole("heading", { level: 2 }).textContent).toBe(title);
  expect(document.querySelector('[aria-current="step"]')?.textContent).toBe(title);
  expect(screen.getByRole("img", { name: "Ancestral Vision" })).toBeInTheDocument();
  expect(inspect).toHaveBeenCalledWith(7);
  for (const label of [yes, no]) expect(button(label)).toHaveClass("bg-white/5");
  fireEvent.click(button(accept ? yes : no));
  expect(props.dispatch).toHaveBeenCalledExactlyOnceWith({ type: "DecideOptionalEffect", data: { accept } });
});

it("substitutes the card in the supplied subtitle", () => {
  const props = offer();
  props.waitingFor.data.description = "When the last time counter is removed from ~, you may play it.";
  render(<OptionalEffectModalContent {...props} />);
  const title = screen.getByRole("heading", { level: 2 });
  expect(title.textContent).toBe(copy.en[0]);
  expect(title.nextElementSibling?.textContent).toBe("When the last time counter is removed from Ancestral Vision, you may play it.");
});

function enableRemember(props: ReturnType<typeof offer>, player = 1, source_id = 7) {
  props.waitingFor.data.may_trigger_key = { player, source_id, origin: { type: "Printed", trigger_index: 1 } };
  props.presentation.outcomes[0].remembered_label = { type: "AlwaysAccept" };
  props.presentation.outcomes[1].remembered_label = { type: "AlwaysDecline" };
}

it.each(["Accept", "Decline"] as const)("isolates literal names and remembers %s", type => {
  const name = "{{card}} {U} $t(common:cancel)";
  const props = offer(name);
  enableRemember(props);
  render(<OptionalEffectModalContent {...props} />);
  for (const node of [screen.getByRole("heading", { level: 2 }), button(`Cast ${name}`), button(`Leave ${name} in exile`)]) {
    expect(node.querySelector("bdi")?.textContent).toBe(name);
  }
  fireEvent.click(screen.getByRole("checkbox"));
  fireEvent.click(button(type === "Accept" ? "Always accept" : "Always decline"));
  expect(props.dispatch).toHaveBeenCalledExactlyOnceWith({
    type: "DecideOptionalEffectAndRemember", data: { choice: { type }, scope: { type: "ExactInstance" } },
  });
});

const corrupt: Record<string, (p: ReturnType<typeof offer>) => void> = {
  blank: p => Object.assign(p, offer("   ")),
  submitter: p => p.submitter = 256,
  extraCardField: p => Object.assign(p.presentation.question, { card: { name: "Ancestral Vision", object_id: 7, cost: 0 } }),
  mismatchedSource: p => {
    Object.assign(p, { objects: undefined });
    p.waitingFor.data.decision_subject_id = 8;
    Object.assign(p.presentation.question, { card: { name: "Ancestral Vision", object_id: 8 } });
  },
  card: p => Object.assign(p.presentation.question, { card: null }),
  name: p => {
    p.objects[7].name = "Other";
    Object.assign(p.presentation.question, { card: { name: "Other", object_id: 7 } });
  },
  extra: p => Object.assign(p.presentation.question, { cost: "0" }),
  source: p => p.presentation.source = null,
  detached: p => {
    p.presentation.source!.object_id = null;
    Object.assign(p.waitingFor.data, { decision_subject_id: null });
    Object.assign(p.presentation.question, { card: { name: "Ancestral Vision", object_id: null } });
    Object.assign(p, { objects: undefined });
  },
  subject: p => p.waitingFor.data.decision_subject_id = 8,
  missing: p => Object.assign(p, { objects: {} }),
  preview: p => p.objects[7].name = "Other",
  previewId: p => p.objects[7].id = 8,
  description: p => Object.assign(p.waitingFor.data, { description: {} }),
  answer: p => p.presentation.outcomes[0].label = { type: "CastWithoutPaying", answer: { type: "Decline" } },
  move: p => p.presentation.outcomes[1].label = { type: "MoveCard", answer: { type: "Decline" } },
  reverse: p => p.presentation.question = { type: "Generic", description: null },
  keyPlayer: p => enableRemember(p, 0),
  keySource: p => enableRemember(p, 1, 8),
};
it.each(Object.entries(corrupt))("discards the whole projection for invalid %s", (_, change) => {
  const props = offer();
  change(props);
  render(<OptionalEffectModalContent {...props} />);
  expect(document.querySelector('[aria-current="step"]')).toBeNull();
  expect(screen.getByRole("heading", { level: 2 })).not.toHaveTextContent("without paying");
  expect(button("Yes")).toBeInTheDocument();
  fireEvent.click(button("No"));
  expect(props.dispatch).toHaveBeenCalledExactlyOnceWith({ type: "DecideOptionalEffect", data: { accept: false } });
});

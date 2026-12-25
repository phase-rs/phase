import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import type { DraftCardInstance, DraftPickLogEntry } from "../../../adapter/draft-adapter";
import { formatDraftPickLog } from "../../../services/draftPickLogExport";

const copyText = vi.hoisted(() => vi.fn(async (_text: string) => true));
vi.mock("../../../services/copyText", () => ({ copyText }));
vi.mock("../DraftCardTile", () => ({ DraftCardTile: ({ name }: { name: string }) => <span>{name}</span> }));

import { PickLogControl } from "../PickLogControl";

function card(name: string, set_code = "ISD"): DraftCardInstance {
  return { instance_id: name, name, set_code, collector_number: "1", rarity: "common", colors: [], cmc: 1, type_line: "" };
}
const log: DraftPickLogEntry[] = [
  { pack_number: 0, pick_number: 0, offered: [card("Alpha"), card("Beta")], picked_card_instance_ids: ["Beta"] },
  { pack_number: 0, pick_number: 1, offered: [card("Gamma")], picked_card_instance_ids: ["Gamma"] },
  { pack_number: 1, pick_number: 0, offered: [card("Delta", "DKA")], picked_card_instance_ids: ["Delta"] },
];

function renderOpened(loadPickLog: () => Promise<DraftPickLogEntry[]>) {
  render(<PickLogControl loadPickLog={loadPickLog} triggerClassName="" />);
  fireEvent.click(screen.getByRole("button", { name: "Pick Log" }));
}

describe("PickLogControl", () => {
  afterEach(cleanup);

  it("steps through each booster and marks what was taken", async () => {
    renderOpened(async () => log);
    const first = await screen.findByRole("list", { name: "Pack 1, pick 1" });
    const [alpha, beta] = within(first).getAllByRole("listitem");
    expect(alpha).toHaveTextContent(/^Alpha$/);
    expect(beta).toHaveTextContent("BetaPicked");
    expect(screen.getByRole("button", { name: "Previous pick" })).toBeDisabled();

    fireEvent.click(screen.getByRole("button", { name: "Next pick" }));
    expect(screen.getByRole("list", { name: "Pack 1, pick 2" })).toHaveTextContent("Gamma");
    fireEvent.change(screen.getByRole("combobox", { name: "Pick to review" }), { target: { value: "2" } });
    expect(screen.getByRole("list", { name: "Pack 2, pick 1" })).toHaveTextContent("Delta");
    expect(screen.getByRole("button", { name: "Next pick" })).toBeDisabled();

    fireEvent.click(screen.getByRole("button", { name: "Copy log" }));
    expect(await screen.findByRole("button", { name: "Copied" })).toBeInTheDocument();
    expect(copyText).toHaveBeenCalledExactlyOnceWith(formatDraftPickLog(log));
  });

  it("says when a draft recorded no picks, and when the log cannot be read", async () => {
    renderOpened(async () => []);
    expect(await screen.findByText("No picks were recorded for this draft.")).toBeInTheDocument();
    cleanup();
    renderOpened(async () => { throw new Error("closed"); });
    expect(await screen.findByRole("alert")).toHaveTextContent("The pick log is unavailable right now.");
  });
});

describe("formatDraftPickLog", () => {
  it("writes each booster with an arrow at the card taken", () => {
    expect(formatDraftPickLog(log).split("\n")).toEqual([
      "------ ISD ------", "",
      "Pack 1 pick 1:", "    Alpha", "--> Beta", "",
      "Pack 1 pick 2:", "--> Gamma", "",
      "------ DKA ------", "",
      "Pack 2 pick 1:", "--> Delta", "",
    ]);
  });
});

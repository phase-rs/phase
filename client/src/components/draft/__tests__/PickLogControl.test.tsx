import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import type { DraftCardInstance, DraftPickLogCard, DraftPickLogEntry } from "../../../adapter/draft-adapter";
import { formatDraftPickLog } from "../../../services/draftPickLogExport";

const copyText = vi.hoisted(() => vi.fn(async (_text: string) => true));
vi.mock("../../../services/copyText", () => ({ copyText }));
vi.mock("../DraftCardTile", () => ({ DraftCardTile: ({ card }: { card: { name: string } }) => <span>{card.name}</span> }));

import { PickLogControl } from "../PickLogControl";

function offeredCard(
  name: string,
  selection: DraftPickLogCard["selection"],
  instanceId = name,
  set_code = "ISD",
): DraftPickLogCard {
  const card: DraftCardInstance = {
    instance_id: instanceId, name, set_code, collector_number: "1", rarity: "common", colors: [], cmc: 1, type_line: "",
  };
  return { card, selection };
}

const log: DraftPickLogEntry[] = [
  {
    pack_number: 0,
    pick_number: 0,
    offered: [offeredCard("Alpha", "passed"), offeredCard("Beta", "picked")],
  },
  {
    pack_number: 0,
    pick_number: 1,
    offered: [offeredCard("Gamma", "picked")],
  },
  {
    pack_number: 1,
    pick_number: 0,
    offered: [offeredCard("Delta", "picked", "Delta", "DKA")],
  },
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

  it("renders engine-provided classifications identically in dialog and export for duplicate names and multiple picks", async () => {
    const multiPickLog: DraftPickLogEntry[] = [
      {
        pack_number: 0,
        pick_number: 0,
        offered: [
          offeredCard("Grizzly Bears", "picked", "bears-1"),
          offeredCard("Grizzly Bears", "passed", "bears-2"),
          offeredCard("Lightning Bolt", "picked", "bolt-1"),
        ],
      },
    ];
    renderOpened(async () => multiPickLog);
    const list = await screen.findByRole("list", { name: "Pack 1, pick 1" });
    const [bears1, bears2, bolt] = within(list).getAllByRole("listitem");
    expect(bears1).toHaveAttribute("data-picked", "true");
    expect(bears1).toHaveTextContent("Grizzly BearsPicked");
    expect(bears2).not.toHaveAttribute("data-picked");
    expect(bears2).toHaveTextContent(/^Grizzly Bears$/);
    expect(bolt).toHaveAttribute("data-picked", "true");
    expect(bolt).toHaveTextContent("Lightning BoltPicked");

    expect(formatDraftPickLog(multiPickLog)).toBe(
      "------ ISD ------\n\nPack 1 pick 1:\n--> Grizzly Bears\n    Grizzly Bears\n--> Lightning Bolt\n\n",
    );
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
  it("writes each booster with an arrow at the card taken and terminates the final pick block", () => {
    const exported = formatDraftPickLog(log);
    expect(exported.split("\n")).toEqual([
      "------ ISD ------", "",
      "Pack 1 pick 1:", "    Alpha", "--> Beta", "",
      "Pack 1 pick 2:", "--> Gamma", "",
      "------ DKA ------", "",
      "Pack 2 pick 1:", "--> Delta", "", "",
    ]);
    expect(exported.endsWith("\n\n")).toBe(true);
    expect(formatDraftPickLog([])).toBe("");
  });

  it("matches a Drafty / Magic Online pick reader on every pick including the final one", () => {
    const exported = formatDraftPickLog(log);
    // Drafty's MTGO reader matches each pick block through its terminating blank line (`\n\n`).
    const mtgoPickPattern = /^Pack (\d+) pick (\d+):\n((?:(?:--> | {4})[^\n]+\n)+)\n/gm;
    const parsed = [...exported.matchAll(mtgoPickPattern)].map((match) => {
      const cards = match[3]!.trimEnd().split("\n").map((line) => ({
        picked: line.startsWith("--> "),
        name: line.slice(4),
      }));
      return { pack: Number(match[1]), pick: Number(match[2]), cards };
    });
    expect(parsed).toEqual([
      { pack: 1, pick: 1, cards: [{ picked: false, name: "Alpha" }, { picked: true, name: "Beta" }] },
      { pack: 1, pick: 2, cards: [{ picked: true, name: "Gamma" }] },
      { pack: 2, pick: 1, cards: [{ picked: true, name: "Delta" }] },
    ]);
  });
});

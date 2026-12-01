import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { getCardPrintings, type PrintingEntry } from "../../../services/scryfall";
import { DeckCardContextMenu } from "../DeckCardContextMenu";

vi.mock("../../../services/scryfall", async (original) => ({
  ...await original<typeof import("../../../services/scryfall")>(),
  getCardPrintings: vi.fn(),
}));

afterEach(cleanup);

it("offers Normal and Foil without alternate art for the catalog's Seal of Cleansing", async () => {
  const name = "Seal of Cleansing";
  const seal: PrintingEntry = {
    id: "fa7e69e8-a527-44b8-a8d8-79e09b92c7b2", set: "ema", set_name: "Eternal Masters",
    collector_number: "26", finishes: ["nonfoil", "foil"], games: ["paper", "mtgo"],
    released_at: "2016-06-10", border_color: "black", frame_effects: [], full_art: false, faces: [],
  };
  vi.mocked(getCardPrintings).mockResolvedValueOnce([seal]);
  const onFinish = vi.fn();
  render(<DeckCardContextMenu
    x={20} y={20} cardName={name} entry={{ name, count: 1 }}
    oracleId="a75dbe70-7e3e-446f-9a76-9fbb414f2e7c"
    hasAlternates={false} hasOverride={false}
    onChooseArt={vi.fn()} onClearOverride={vi.fn()} onClose={vi.fn()} onFinish={onFinish}
  />);

  expect(await screen.findByRole("menuitemradio", { name: "Normal" })).toBeChecked();
  expect(screen.queryByRole("menuitem", { name: "Choose Art…" })).not.toBeInTheDocument();
  fireEvent.click(screen.getByRole("menuitemradio", { name: "Foil" }));
  expect(onFinish).toHaveBeenCalledWith("foil", { setCode: "ema", collectorNumber: "26" });
});

it("shows CMM 612 Pearl Medallion's Etched finish as fixed", async () => {
  const name = "Pearl Medallion";
  vi.mocked(getCardPrintings).mockResolvedValueOnce([{
    id: "33eec8c7-0391-4d9d-a388-d4bbd11abf03", set: "cmm", set_name: "Commander Masters",
    collector_number: "612", finishes: ["etched"], games: ["paper", "mtgo"],
    released_at: "2023-08-04", border_color: "black", frame_effects: [], full_art: false, faces: [],
  }]);
  const onFinish = vi.fn();
  render(<DeckCardContextMenu
    x={20} y={20} cardName={name}
    entry={{ name, count: 1, sourcePrinting: { setCode: "cmm", collectorNumber: "612" } }}
    oracleId="19015380-1332-4960-8cc6-0732009525a2"
    hasAlternates hasOverride={false}
    onChooseArt={vi.fn()} onClearOverride={vi.fn()} onClose={vi.fn()} onFinish={onFinish}
  />);

  const etched = await screen.findByRole("menuitemradio", { name: "Etched" });
  expect(etched).toBeChecked();
  expect(etched).toBeDisabled();
  expect(screen.getAllByRole("menuitemradio")).toEqual([etched]);
  fireEvent.click(etched);
  expect(onFinish).not.toHaveBeenCalled();
});

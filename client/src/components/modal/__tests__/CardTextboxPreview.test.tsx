import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { useCardImage } from "../../../hooks/useCardImage.ts";
import { CardTextboxPreview } from "../CardTextboxPreview.tsx";

vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardImage: vi.fn(() => ({ src: null, isLoading: true })),
}));

const mockUseCardImage = vi.mocked(useCardImage);

afterEach(() => {
  cleanup();
  vi.clearAllMocks();
});

describe("CardTextboxPreview art fallback (issue #6156)", () => {
  it("stays absent while the lookup is in flight", () => {
    mockUseCardImage.mockReturnValue({
      src: null,
      isLoading: true,
      isRotated: false,
      isFlip: false,
    });

    const { container } = render(<CardTextboxPreview cardName="Banana" />);

    // Absent rather than a flashed band — the modal shouldn't jitter.
    expect(container).toBeEmptyDOMElement();
  });

  it("names the card when the lookup settles with no art", () => {
    mockUseCardImage.mockReturnValue({
      src: null,
      isLoading: false,
      isRotated: false,
      isFlip: false,
    });

    render(<CardTextboxPreview cardName="Banana" />);

    // Previously this returned null, erasing the identification band from the
    // choice modals for exactly the cards hardest to identify.
    expect(screen.getByRole("img", { name: "Banana" })).toBeInTheDocument();
    expect(screen.getByText("Banana")).toBeInTheDocument();
  });

  it("falls back to the named strip when the resolved art fails to load", () => {
    // Requested by maintainer review: the artError branch existed but no
    // onError handler could ever set it, so the branch was unreachable.
    mockUseCardImage.mockReturnValue({
      src: "https://example.invalid/banana.png",
      isLoading: false,
      isRotated: false,
      isFlip: false,
    });

    render(<CardTextboxPreview cardName="Banana" />);

    const img = document.querySelector("img");
    expect(img).not.toBeNull();

    fireEvent.error(img!);

    expect(screen.getByRole("img", { name: "Banana" })).toBeInTheDocument();
    expect(document.querySelector("img")).toBeNull();
  });
});

it("shows foil on the admitted textbox image until it fails", () => {
  const name = "Eternal Witness";
  const oracleId = "30b24e8e-3b0e-4d8e-90f3-f66eb7c1858c";
  const printingId = "39704000-65d3-4d39-849e-a3b617376bbc";
  const src = `https://cards.scryfall.io/normal/front/3/9/${printingId}.jpg?1783915632`;
  const printing = { set_code: "cmm", collector_number: "286", resolved_finish: { foil: "standard" } } as const;
  const printed_ref = { oracle_id: oracleId, face_name: name };
  const image = { src, isLoading: false, isRotated: false, isFlip: false };
  const ownerFace = { printing, oracleId, printingId, faceIndex: 0, generation: printingId, source: { kind: "remote", src } } as const;

  mockUseCardImage.mockReturnValue({ ...image, ownerFace });
  const { container } = render(<CardTextboxPreview cardName={name} ownerPrinting={printing} ownerPrintedRef={printed_ref} />);
  const node = container.querySelector("img")!;

    expect(node).toHaveAttribute("src", src);
    expect(node.nextElementSibling?.hasAttribute("data-card-foil") ?? false).toBe(false);
    Object.defineProperties(node, {
      decode: { value: undefined }, currentSrc: { value: src, configurable: true },
      complete: { value: true, configurable: true },
      naturalWidth: { value: 488, configurable: true }, naturalHeight: { value: 680, configurable: true },
    });
    fireEvent.load(node);
    expect(node.nextElementSibling).toHaveAttribute("data-card-foil", "standard");

  Object.defineProperties(node, {
    complete: { value: true }, naturalWidth: { value: 0 }, naturalHeight: { value: 0 },
  });
  fireEvent.error(node);
  expect(screen.getByRole("img", { name })).toHaveTextContent(name);
  expect(container.querySelector("[data-card-foil]")).toBeNull();
});

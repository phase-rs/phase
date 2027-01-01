import { act, fireEvent, render, screen } from "@testing-library/react";
import { expect, it, vi } from "vitest";
import { DecodedCardImage } from "../DecodedCardImage.tsx";

it("ignores the obsolete decode after an error and a retry at the same URL", async () => {
  const onReady = vi.fn();
  const onFailure = vi.fn();
  render(<DecodedCardImage src="/llanowar-elves.jpg" alt="Llanowar Elves"
    fallback={<span>Card back</span>} onReady={onReady} onFailure={onFailure} />);
  const image = screen.getByAltText("Llanowar Elves");
  let resolveFirst!: () => void;
  let resolveRetry!: () => void;
  const first = new Promise<void>((resolve) => { resolveFirst = resolve; });
  const retry = new Promise<void>((resolve) => { resolveRetry = resolve; });
  const decode = vi.fn().mockReturnValueOnce(first).mockReturnValueOnce(retry);
  Object.defineProperty(image, "decode", { value: decode });

  fireEvent.load(image);
  fireEvent.error(image);
  fireEvent.load(image);
  await act(async () => { resolveFirst(); await first; });
  expect(screen.getByText("Card back")).toBeInTheDocument();
  expect(image).toHaveStyle({ opacity: "0" });
  expect(onFailure).toHaveBeenCalledTimes(1);
  expect(onReady).not.toHaveBeenCalled();

  await act(async () => { resolveRetry(); await retry; });
  expect(screen.queryByText("Card back")).not.toBeInTheDocument();
  expect(onReady).toHaveBeenCalledExactlyOnceWith(image);
});

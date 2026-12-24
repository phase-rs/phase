import { act } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, render, screen } from "@testing-library/react";

import { TargetsIllegalNoticeLayer } from "../TargetsIllegalNoticeLayer.tsx";
import {
  resetTargetsIllegalCues,
  showTargetsIllegalCue,
  showTargetsIllegalNotice,
} from "../../../animation/targetsIllegalCues.ts";
import { GAME_Z_LAYER } from "../../../constants/ui.ts";

const RECT = { left: 180, top: 90, width: 120, height: 168 };

function rect(left: number, top: number, width: number, height: number): DOMRect {
  return {
    x: left,
    y: top,
    left,
    top,
    width,
    height,
    right: left + width,
    bottom: top + height,
    toJSON: () => ({}),
  } as DOMRect;
}

function layerElement() {
  return document.querySelector<HTMLElement>("[data-targets-illegal-notice-layer]")!;
}

beforeEach(() => {
  vi.useFakeTimers();
  resetTargetsIllegalCues();
});

afterEach(() => {
  cleanup();
  resetTargetsIllegalCues();
  vi.useRealTimers();
});

describe("TargetsIllegalNoticeLayer", () => {
  it("places a notice from viewport coordinates in the paint-contained layer's own box", () => {
    render(<TargetsIllegalNoticeLayer />);
    const layer = layerElement();
    layer.getBoundingClientRect = () => rect(100, 50, 800, 600);
    expect(layer.className).toContain("pointer-events-none");
    expect(layer.className).toContain("fixed");
    expect(layer.className).toContain("inset-0");
    expect(layer.className).toContain(GAME_Z_LAYER.boardChoiceGrid);
    expect(layer).toHaveAttribute("aria-hidden", "true");

    act(() => {
      showTargetsIllegalNotice(42, RECT, 1);
    });

    const notice = layer.querySelector<HTMLElement>("[data-targets-illegal-notice]")!;
    expect(notice.style.left).toBe("80px");
    expect(notice.style.top).toBe("40px");
    expect(notice.style.width).toBe("120px");
    expect(notice.style.height).toBe("168px");
    expect(screen.getByText("All targets illegal")).toBeInTheDocument();
    const mark = screen.getByText("All targets illegal").closest('[aria-hidden="true"]')!;
    expect(mark.className).not.toContain("rounded-[8px]");
    expect(mark.className).not.toContain("border-[rgba(255,255,255,0.55)]");
  });

  it("removes the notice when its 1200 ms lifetime ends, whatever its pace", () => {
    render(<TargetsIllegalNoticeLayer />);

    act(() => {
      showTargetsIllegalNotice(42, RECT, 0.5);
    });
    expect(screen.getByText("All targets illegal")).toBeInTheDocument();

    act(() => {
      vi.advanceTimersByTime(600);
    });
    expect(screen.getByText("All targets illegal")).toBeInTheDocument();

    act(() => {
      vi.advanceTimersByTime(599);
    });
    expect(screen.getByText("All targets illegal")).toBeInTheDocument();

    act(() => {
      vi.advanceTimersByTime(1);
    });
    expect(screen.queryByText("All targets illegal")).toBeNull();
  });

  it("renders no notice for a slot cue", () => {
    render(<TargetsIllegalNoticeLayer />);

    act(() => {
      showTargetsIllegalCue({ key: "bolt-slot", objectId: 42, mode: "slot" });
    });

    expect(layerElement().querySelector("[data-targets-illegal-notice]")).toBeNull();
    expect(screen.queryByText("All targets illegal")).toBeNull();
  });
});

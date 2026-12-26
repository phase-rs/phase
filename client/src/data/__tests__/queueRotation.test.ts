import { describe, expect, it } from "vitest";

import {
  ROTATING_QUEUE_FORMATS,
  STATIC_QUEUE_FORMATS,
  rotatingQueueFormat,
} from "../queueRotation";

const WEEK_MS = 7 * 24 * 60 * 60 * 1000;

describe("weekly queue rotation", () => {
  it("always offers three static constructed queues", () => {
    expect(STATIC_QUEUE_FORMATS).toEqual(["Standard", "Pioneer", "Modern"]);
  });

  it("starts at Premodern and advances once per week", () => {
    expect(rotatingQueueFormat(new Date(0))).toBe("Premodern");
    expect(rotatingQueueFormat(new Date(WEEK_MS))).toBe("Pauper");
  });

  it("wraps after the rotating list length", () => {
    const wrapped = new Date(ROTATING_QUEUE_FORMATS.length * WEEK_MS);
    expect(rotatingQueueFormat(wrapped)).toBe("Premodern");
  });
});

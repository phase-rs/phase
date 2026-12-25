import { Color, type Points, Scene } from "three";
import { describe, expect, it } from "vitest";

import type { EffectHost } from "../cardVfxScene.ts";
import { createLandingDust, dustColor, landingDustKind } from "../landingDust.ts";

function host(): EffectHost {
  return {
    scene: new Scene(),
    backTexture: null,
    placeholderTexture: null as never,
    canvasOrigin: () => new DOMRectReadOnly(0, 0, 800, 600),
  };
}

const POSE = { x: 300, y: 400, w: 63, h: 88, angleDeg: 0 };

describe("landing dust", () => {
  it("V4-4: plain dust for no colour, tinted toward the card's colours otherwise", () => {
    const plain = dustColor(null);
    expect(dustColor([]).equals(plain)).toBe(true);

    const red = dustColor(["Red"]);
    const blue = dustColor(["Blue"]);
    expect(red.equals(plain)).toBe(false);
    expect(red.r).toBeGreaterThan(blue.r);
    expect(blue.b).toBeGreaterThan(red.b);
    // Two colours sit between the two single-colour tints.
    const both = dustColor(["Red", "Blue"]);
    expect(both.r).toBeLessThan(red.r);
    expect(both.r).toBeGreaterThan(blue.r);
    expect(red).toBeInstanceOf(Color);
  });

  it("V4-5: the dust runs for its life scaled by pace, then removes itself from the scene", () => {
    const effectHost = host();
    const dust = createLandingDust(effectHost, POSE, ["Green"], 2, 1);
    expect(effectHost.scene.children.map((child) => child.name)).toEqual(["landing-dust"]);

    expect(dust.update(1000)).toBe(true);
    // 0.7 s of life at pace 2 is 1.4 s.
    expect(dust.update(2300)).toBe(true);
    expect(dust.update(2500)).toBe(false);

    dust.dispose(false);
    expect(effectHost.scene.children).toHaveLength(0);
  });

  it("V4-6: the warm-up declares one dust mesh, built as the effect builds it", () => {
    const [warm] = landingDustKind.warmUp(host());
    expect(warm.name).toBe("landing-dust-warmup");
    expect(warm.type).toBe("Points");
  });

  it("V4-7: raises the requested 70, 110 or 150 specks, 110 by default", () => {
    for (const specks of [70, 110, 150]) {
      const effectHost = host();
      createLandingDust(effectHost, POSE, null, 1, 1, specks);
      const points = effectHost.scene.getObjectByName("landing-dust") as Points;
      expect(points.geometry.getAttribute("position").count).toBe(specks);
    }

    const defaultHost = host();
    createLandingDust(defaultHost, POSE, null, 1, 1);
    const defaultPoints = defaultHost.scene.getObjectByName("landing-dust") as Points;
    expect(defaultPoints.geometry.getAttribute("position").count).toBe(110);
  });

  it("samples the dust around the landing footprint with outward velocities", () => {
    const effectHost = host();
    const pose = { x: 300, y: 400, w: 120, h: 90, angleDeg: 0 };
    createLandingDust(effectHost, pose, null, 1, 1, 150);
    const points = effectHost.scene.getObjectByName("landing-dust") as Points;
    const positions = points.geometry.getAttribute("position");
    const velocities = points.geometry.getAttribute("aVel");
    const xs: number[] = [];
    const ys: number[] = [];
    for (let i = 0; i < positions.count; i += 1) {
      const x = positions.getX(i);
      const y = -positions.getY(i);
      xs.push(x);
      ys.push(y);
      expect(Math.abs(x - pose.x)).toBeLessThanOrEqual(pose.w / 2 + 1e-6);
      expect(Math.abs(y - pose.y)).toBeLessThanOrEqual(pose.h / 2 + 1e-6);
      expect(Math.hypot(velocities.getX(i), velocities.getY(i))).toBeGreaterThan(0);
      const dx = x - pose.x;
      const dy = positions.getY(i) + pose.y;
      expect(velocities.getX(i) * dx > 0 || velocities.getY(i) * dy > 0).toBe(true);
    }
    expect(Math.max(...xs) - Math.min(...xs)).toBeGreaterThan(pose.w * 0.9);
    expect(Math.max(...ys) - Math.min(...ys)).toBeGreaterThan(pose.h * 0.9);
  });
});

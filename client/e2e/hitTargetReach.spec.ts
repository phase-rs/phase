/// <reference lib="dom" />
import { expect, test } from "@playwright/test";

import { installReach, type ReachWindow } from "./hitTargetReach";

// Regression tests for the reference's measure, independent of HUD layout.
test("44px reach rejects fractional shortfalls, gaps and covered ends, with ancestor scale", async ({ page }) => {
  await page.setViewportSize({ width: 800, height: 600 });
  await page.setContent(`<style>
    body { margin: 0 }
    button { position: absolute; margin: 0; padding: 0; border: 0; box-sizing: border-box }
    #split::after { content: ""; position: absolute; left: 0; right: 0; top: 30px; bottom: -24px }
    .tile::after { content: ""; position: absolute; left: 0; right: 0; top: -6px; bottom: -6px }
    .before::before { content: ""; position: absolute; inset: -6px 0 }
  </style>
  <button id="short-tall" style="left: 10px; top: 100.75px; width: 60px; height: 43.5px"></button>
  <button id="full-tall" style="left: 100px; top: 100.75px; width: 60px; height: 44px"></button>
  <button id="short-wide" style="left: 200.75px; top: 100px; width: 43.5px; height: 60px"></button>
  <button id="full-wide" style="left: 300.75px; top: 100px; width: 44px; height: 60px"></button>
  <button id="split" style="left: 400px; top: 100px; width: 60px; height: 26px"></button>
  <button id="nearly-tall" style="left: 500px; top: 100.75px; width: 60px; height: 43.984375px"></button>
  <button class="tile" id="tile-short" style="left: 10px; top: 300.75px; width: 60px; height: 31.5px"></button>
  <button class="tile" id="tile-nearly" style="left: 100px; top: 300.75px; width: 60px; height: 31.984375px"></button>
  <button class="tile" id="tile-full" style="left: 200px; top: 300.75px; width: 60px; height: 34px; border: 1px solid"></button>
  <div style="position: absolute; left: 300px; top: 300px; transform: scale(0.90625); transform-origin: 0 0">
    <button class="tile" id="tile-shrunk" style="left: 0; top: 10px; width: 60px; height: 36px"></button>
  </div>
  <div style="position: absolute; left: 400px; top: 300px; transform: scale(2); transform-origin: 0 0">
    <button class="tile" id="tile-grown" style="left: 0; top: 10px; width: 30px; height: 10px"></button>
  </div>
  <button id="covered-tall" style="left: 600px; top: 100.75px; width: 60px; height: 44px"></button>
  <div style="position: absolute; left: 600px; top: 144.25px; width: 60px; height: 0.5px"></div>
  <button id="covered-wide" style="left: 600.75px; top: 300px; width: 44px; height: 60px"></button>
  <div style="position: absolute; left: 600.75px; top: 300px; width: 0.5px; height: 60px"></div>
  <button class="before" id="before-full" style="left: 10px; top: 450px; width: 60px; height: 34px; border: 1px solid"></button>
  <button class="tile" id="fractional-padding" style="left: 100px; top: 450px; box-sizing: content-box; width: 58px; height: 31px; padding: 0.5px; border: 1px solid"></button>
  <div style="position: absolute; left: 201px; top: 450px; width: 43px; height: 60px; overflow: hidden">
    <button id="clipped-wide" style="left: -1px; top: 0; width: 44px; height: 60px"></button>
  </div>
  <div style="position: absolute; left: 250px; top: 450px; width: 43px; height: 60px; overflow: hidden; border: 1px solid">
    <button id="clipped-in-border" style="left: -1px; top: 0; width: 44px; height: 60px"></button>
  </div>`);
  await page.evaluate(installReach);
  // Compare the three measurements; a failing target also returns `why` for diagnosis.
  const reachOf = async (id: string) => {
    const { centre, wide, tall } = await page.locator(`#${id}`).evaluate((button) => (window as unknown as ReachWindow).reachOf(button));
    return { centre, wide, tall };
  };
  const full = { centre: true, wide: true, tall: true };
  const shortTall = { centre: true, wide: true, tall: false };
  const shortWide = { centre: true, wide: false, tall: true };
  expect(await reachOf("short-tall")).toEqual(shortTall);
  expect(await reachOf("nearly-tall")).toEqual(shortTall);
  expect(await reachOf("full-tall")).toEqual(full);
  expect(await reachOf("short-wide")).toEqual(shortWide);
  expect(await reachOf("full-wide")).toEqual(full);
  expect(await page.evaluate(() => document.elementFromPoint(430, 140)?.id)).toBe("split");
  expect(await page.evaluate(() => document.elementFromPoint(430, 128)?.id)).not.toBe("split");
  expect(await reachOf("split")).toEqual(shortTall);
  expect(await reachOf("tile-short")).toEqual(shortTall);
  expect(await reachOf("tile-nearly")).toEqual(shortTall);
  expect(await reachOf("tile-full")).toEqual(full);
  expect(await reachOf("tile-shrunk")).toEqual(shortTall);
  expect(await reachOf("tile-grown")).toEqual(full);
  expect(await reachOf("before-full")).toEqual(full);
  expect(await reachOf("fractional-padding")).toEqual(full);
  expect(await page.evaluate(() => document.elementFromPoint(630, 144.5)?.id)).not.toBe("covered-tall");
  expect(await reachOf("covered-tall")).toEqual(shortTall);
  expect(await page.evaluate(() => document.elementFromPoint(601, 330)?.id)).not.toBe("covered-wide");
  expect(await reachOf("covered-wide")).toEqual(shortWide);
  // One pixel lost to an ancestor's clip is not reach.
  expect(await reachOf("clipped-wide")).toEqual(shortWide);
  expect(await reachOf("clipped-in-border")).toEqual(shortWide);
});

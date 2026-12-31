/// <reference lib="dom" />

import { expect, test } from "@playwright/test";

import { PATTERNS, sleeveSvg } from "../src/services/sleeves";

test("every sleeve pattern renders as an image on black and white fields", async ({ page }) => {
  for (const pattern of PATTERNS) {
    for (const color of ["#000000", "#ffffff"]) {
      const url = sleeveSvg(pattern, color);
      expect(url).toBeDefined();
      expect(sleeveSvg(pattern, color.toUpperCase())).toBe(url);
      const { width, height, field, accent } = await page.evaluate(async (src) => {
        const image = document.createElement("img");
        document.body.append(image);
        image.src = src;
        await image.decode();
        const canvas = document.createElement("canvas");
        canvas.width = image.naturalWidth;
        canvas.height = image.naturalHeight;
        const ctx = canvas.getContext("2d")!;
        ctx.drawImage(image, 0, 0);
        image.remove();
        return {
          width: canvas.width,
          height: canvas.height,
          field: ctx.getImageData(244, 30, 1, 1).data[0],
          accent: ctx.getImageData(244, 54, 1, 1).data[0],
        };
      }, url!);
      expect([width, height]).toEqual([488, 680]);
      expect(field).toBe(color === "#000000" ? 0 : 255);
      expect(Math.abs(accent - field)).toBeGreaterThan(40);
    }
  }
  expect(sleeveSvg("Lattice", "#171e2a")).toContain("url(%23weave)");
  expect(sleeveSvg("Panel", "invalid")).toBeUndefined();
});

test("a pattern and custom color selected in Settings appear on the AI match library", { tag: "@smoke" }, async ({ page }) => {
  // Momir supplies both decks, so the match only needs the five snow basics.
  const snowBasics = Object.fromEntries(["Plains", "Island", "Swamp", "Mountain", "Forest"].map((subtype) => {
    const name = `Snow-Covered ${subtype}`;
    return [name.toLowerCase(), {
      name,
      mana_cost: { type: "NoCost" },
      card_type: { supertypes: ["Basic", "Snow"], core_types: ["Land"], subtypes: [subtype] },
      keywords: [],
      abilities: [],
      triggers: [],
      static_abilities: [],
      replacements: [],
    }];
  }));
  await page.route("**/card-data.json", (route) => route.fulfill({ json: snowBasics }));
  await page.goto("/setup?format=Momir");
  await page.getByRole("button", { name: "Settings", exact: true }).first().click();
  const settings = page.getByRole("dialog", { name: "Settings", exact: true });
  await settings.getByRole("button", { name: "Visual", exact: true }).click();
  const patterns = settings.getByRole("radiogroup", { name: "Profile sleeve", exact: true });
  const lattice = patterns.getByRole("radio", { name: "Lattice", exact: true });
  await lattice.click();
  const color = "#214365";
  await settings.getByRole("button", { name: "Custom color", exact: true }).click();
  const hex = settings.getByRole("textbox", { name: "Hex color", exact: true });
  await hex.fill(color);
  await hex.press("Enter");
  const expectedBack = sleeveSvg("Lattice", color)!;
  await expect(lattice.locator("img")).toHaveAttribute("src", expectedBack);
  await settings.getByRole("button", { name: "Close Settings", exact: true }).click();
  await expect(settings).toBeHidden();
  await page.getByRole("main").getByRole("button", { name: "Start Match", exact: true }).click();
  const back = page.locator('[data-library-pile="0"]').getByRole("button", { name: /^Library \(/ }).locator(`img[src="${expectedBack}"]`);
  await expect(back).toBeVisible();
  await expect.poll(() => back.evaluate((image: HTMLImageElement) => image.naturalWidth)).toBe(488);
});

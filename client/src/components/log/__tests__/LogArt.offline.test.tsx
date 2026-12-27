import { cleanup, render, waitFor } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";

import { loadScryfallData } from "../../../services/scryfall.ts";
import { canonicalDescriptors } from "../../../services/visualPacks/browser/descriptors.ts";
import type { VisualRepositoryRequest } from "../../../services/visualPacks/repository.ts";
import { decodeCandidateKey, packId } from "../../../services/visualPacks/types.ts";
import { useConnectivityStore } from "../../../stores/connectivityStore.ts";
import { LogArt } from "../LogArt.tsx";

const resolve = vi.hoisted(() => vi.fn());
vi.mock("../../../services/visualPacks/repository.ts", () => ({
  visualPackRepository: { currentRevision: () => "0", subscribe: () => () => {}, resolve },
}));

afterEach(() => {
  cleanup();
  useConnectivityStore.setState({ forcedOffline: false });
  vi.unstubAllGlobals();
});

it("shows the installed crop for a named back face without going online", async () => {
  const front = "Delver of Secrets";
  const back = "Insectile Aberration";
  const deckLibrary = packId("deck_library");
  const card = {
    oracle_id: "c9cad430-6ea6-4a8e-9976-4de9ed370634",
    name: `${front} // ${back}`,
    face_names: [front.toLowerCase(), back.toLowerCase()],
    faces: [{ art_crop: "/remote-front.jpg" }, { art_crop: "/remote-back.jpg" }],
    layout: "transform", mana_cost: "{U}", cmc: 1, type_line: "Creature — Human Wizard",
    colors: ["U"], color_identity: ["U"], keywords: [],
  };
  const assets = canonicalDescriptors(deckLibrary, {
    oracleId: card.oracle_id,
    name: card.name,
    faces: [{ name: front, images: card.faces[0] }, { name: back, images: card.faces[1] }],
  });
  // Deck Library resolves these semantic aliases, not the legacy numeric face keys.
  resolve.mockImplementation(async ({ groups, allowRemote }: VisualRepositoryRequest) => {
    const keys = new Set(groups.filter((group) => group.packId === deckLibrary).flatMap((group) => group.requested));
    const asset = !allowRemote && assets.find((candidate) => candidate.candidateKeys.some((key) => {
      const [kind] = decodeCandidateKey(key);
      return (kind === "oracle_face" || kind === "name_face") && keys.has(key);
    }));
    return {
      revision: "0",
      sources: asset
        ? [{ kind: "installed", src: asset.sourceUrl.replace("remote-", "installed-") }]
        : [{ kind: "fallback", src: null }],
    };
  });
  const fetchData = vi.fn().mockResolvedValueOnce(Response.json({
    [card.oracle_id]: card, [front.toLowerCase()]: card,
  }));
  vi.stubGlobal("fetch", fetchData);
  vi.stubGlobal("IntersectionObserver", undefined);
  await loadScryfallData();
  useConnectivityStore.setState({ forcedOffline: true, browserOnline: true });

  const { container } = render(<LogArt name={back} />);
  await waitFor(() => expect(container.querySelector("img")).toHaveAttribute("src", "/installed-back.jpg"));
  expect(fetchData).toHaveBeenCalledTimes(1);
});

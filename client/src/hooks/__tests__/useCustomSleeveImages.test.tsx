import { act, renderHook, waitFor } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";

import { CUSTOM_SLEEVES_CHANGED_EVENT, listCustomSleeves } from "../../services/customSleeves";
import { useCustomSleeveImages } from "../useCustomSleeveImages";

vi.mock("../../services/customSleeves", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../services/customSleeves")>(),
  listCustomSleeves: vi.fn(),
}));

afterEach(() => vi.restoreAllMocks());

it("reuses URLs across focus and rename, revoking only removed images and on teardown", async () => {
  const create = vi.spyOn(URL, "createObjectURL").mockReturnValueOnce("blob:first").mockReturnValueOnce("blob:second");
  const revoke = vi.spyOn(URL, "revokeObjectURL").mockImplementation(() => {});
  const first = { hash: "first", name: "First", shareable: false, image: new Blob() };
  const second = { hash: "second", name: null, shareable: undefined, image: new Blob() };
  const list = vi.mocked(listCustomSleeves);
  list.mockResolvedValue([first, second]);
  const { result, unmount } = renderHook(useCustomSleeveImages);
  const expected = [
    { hash: "first", name: "First", shareable: false, url: "blob:first" },
    { hash: "second", name: null, shareable: undefined, url: "blob:second" },
  ];
  await waitFor(() => expect(result.current).toEqual(expected));

  await act(async () => { window.dispatchEvent(new Event("focus")); });
  expect(list).toHaveBeenCalledTimes(2);
  expect(result.current).toEqual(expected);
  expect(create).toHaveBeenCalledTimes(2);
  expect(revoke).not.toHaveBeenCalled();

  list.mockResolvedValue([{ ...second, name: "Renamed", shareable: true }]);
  await act(async () => { window.dispatchEvent(new Event(CUSTOM_SLEEVES_CHANGED_EVENT)); });
  expect(result.current).toEqual([{ ...expected[1], name: "Renamed", shareable: true }]);
  expect(create).toHaveBeenCalledTimes(2);
  expect(revoke.mock.calls).toEqual([["blob:first"]]);
  unmount();
  expect(revoke.mock.calls).toEqual([["blob:first"], ["blob:second"]]);
});

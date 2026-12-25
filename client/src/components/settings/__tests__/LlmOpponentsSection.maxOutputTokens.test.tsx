import "../../../test/helpers/persistedStorage";

import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { LLM_ENDPOINTS_KEY } from "../../../constants/storage";
import type * as LlmClient from "../../../services/llm/llmClient";
import type { LlmProviderCatalogEntry } from "../../../services/llm/types";
import { useLlmStore } from "../../../stores/llmStore";
import { LlmOpponentsSection } from "../LlmOpponentsSection";

const { query, executeLlmRequest } = vi.hoisted(() => ({
  query: vi.fn(),
  executeLlmRequest: vi.fn(),
}));

vi.mock("../../../adapter/wasm-adapter", () => ({ getSharedAdapter: () => ({ query }) }));
vi.mock("../../../services/llm/llmClient", async (importOriginal) => ({
  ...(await importOriginal<typeof LlmClient>()),
  executeLlmRequest,
}));
vi.mock("../../../services/llm/catalog", () => ({
  loadProviderCatalog: async () => [
    {
      provider: "OpenAi", value: "OpenAi", displayName: "OpenAI", defaultModel: "gpt-5",
      defaultBaseUrl: null, requiresApiKey: true, apiKeyUrl: "", models: [],
      decisionContexts: ["selfContained"], defaultMaxOutputTokens: 3210,
    },
    {
      provider: "Jev", value: "Jev", displayName: "Jev (TypeSafe)", defaultModel: "jev-latest",
      defaultBaseUrl: null, requiresApiKey: true, apiKeyUrl: "", models: [],
      decisionContexts: ["selfContained"],
    },
  ] satisfies LlmProviderCatalogEntry[],
}));

const LIMIT = "Max output tokens";
const CONNECTED_PROMPT = "Connected. Use this as your default opponent?";
const store = useLlmStore.getState;

afterEach(cleanup);
beforeEach(() => {
  query.mockReset();
  executeLlmRequest.mockReset();
  useLlmStore.setState(useLlmStore.getInitialState());
});

function addProfile(maxOutputTokens: number | null = null) {
  return store().addProfile({ provider: "OpenAi", model: "gpt-5", apiKey: "sk-test", maxOutputTokens });
}

function expectLimits(...expected: [string, number | null][]) {
  const rows = expected.map(([id, maxOutputTokens]) => ({ id, maxOutputTokens }));
  expect(store().profiles).toMatchObject(rows);
  expect(JSON.parse(localStorage.getItem(LLM_ENDPOINTS_KEY)!).state.profiles).toMatchObject(rows);
}

function edit(field: HTMLElement, value: string) {
  fireEvent.change(field, { target: { value } });
}

function testButton() {
  return screen.getByRole("button", { name: "Test connection" });
}

describe("max output tokens", () => {
  it("persists each profile's limit across reload and provider switches until cleared", async () => {
    const first = addProfile();
    const second = addProfile(8000);
    const view = render(<LlmOpponentsSection />);
    expect(screen.queryByLabelText(LIMIT)).toBeNull();
    const [field, other] = await screen.findAllByLabelText(LIMIT);
    expect(field).toHaveValue("");
    expect(field).toHaveAccessibleDescription(/3210/);
    expect(other).toHaveValue("8000");
    edit(field, "8192");
    fireEvent.blur(field);
    expectLimits([first, 8192], [second, 8000]);
    expect(store().profiles[0].apiKey).toBe("sk-test");

    view.unmount();
    await useLlmStore.persist.rehydrate();
    render(<LlmOpponentsSection />);
    expect((await screen.findAllByLabelText(LIMIT))[0]).toHaveValue("8192");
    const provider = screen.getAllByRole("button", { name: "Provider" })[0];
    fireEvent.click(provider);
    fireEvent.click(await screen.findByRole("option", { name: "Jev (TypeSafe)" }));
    expect(provider).toHaveTextContent("Jev (TypeSafe)");
    expect(screen.getByLabelText(LIMIT)).toHaveValue("8000");
    expectLimits([first, 8192], [second, 8000]);

    fireEvent.click(provider);
    fireEvent.click(await screen.findByRole("option", { name: "OpenAI" }));
    const [restored, unchanged] = screen.getAllByLabelText(LIMIT);
    expect(restored).toHaveValue("8192");
    edit(restored, "");
    fireEvent.blur(restored);
    expectLimits([first, null], [second, 8000]);
    expect(restored).toHaveAccessibleDescription(/3210/);
    expect(unchanged).toHaveValue("8000");
  });

  it("commits only a complete positive u32 or an empty field", async () => {
    const id = addProfile(8000);
    render(<LlmOpponentsSection />);
    const field = await screen.findByLabelText(LIMIT);
    edit(field, "1");
    expectLimits([id, 8000]);
    for (const raw of ["1,", "1,5", "1.5", "1.0", "1e3", "-1", "0", " ", "4294967296", "9".repeat(400)]) {
      edit(field, raw);
      fireEvent.keyDown(field, { key: "Enter" });
      fireEvent.blur(field);
      expect(field).toHaveValue(raw);
      expect(field).toHaveAttribute("aria-invalid", "true");
      expect(screen.getByRole("alert")).toBeVisible();
      expect(testButton()).toBeDisabled();
      expectLimits([id, 8000]);
    }
    for (const limit of [1, 16001, 4294967295]) {
      edit(field, String(limit));
      fireEvent.keyDown(field, { key: "Enter" });
      expectLimits([id, limit]);
      expect(testButton()).toBeEnabled();
      expect(screen.queryByRole("alert")).toBeNull();
    }
  });

  it("discards malformed stored limits while keeping the profiles", async () => {
    const values = [1.5, 4294967296, null, 0, -1, "123", 4294967295];
    const profiles = values.map((maxOutputTokens, i) => ({ id: `p${i}`, maxOutputTokens }));
    localStorage.setItem(LLM_ENDPOINTS_KEY, JSON.stringify({ version: 1, state: { profiles } }));
    await useLlmStore.persist.rehydrate();
    expectLimits(["p0", null], ["p1", null], ["p2", null], ["p3", null],
      ["p4", null], ["p5", null], ["p6", 4294967295]);
  });

  it("validates limits on profile creation and update", () => {
    const id = addProfile(1.5);
    expectLimits([id, null]);
    store().updateProfile(id, { maxOutputTokens: 8000 });
    expectLimits([id, 8000]);
    store().updateProfile(id, { maxOutputTokens: 4294967296 });
    expectLimits([id, null]);
  });
});

describe("connection test output limit", () => {
  async function startProbe(maxOutputTokens: number | null) {
    query.mockReset().mockResolvedValueOnce({ request: { url: "https://api.example" } })
      .mockResolvedValueOnce({ ok: true });
    let finish!: () => void;
    const pending = new Promise<void>((resolve) => { finish = resolve; });
    executeLlmRequest.mockReset().mockImplementationOnce(async () => {
      await pending;
      return { status: 200, body: "{}" };
    });
    fireEvent.click(testButton());
    await waitFor(() => expect(executeLlmRequest).toHaveBeenCalledOnce());
    expect(query).toHaveBeenCalledExactlyOnceWith("buildLlmProbeRequest", expect.any(String));
    expect(JSON.parse(query.mock.calls[0][1])).toMatchObject({ provider: "OpenAi", maxOutputTokens });
    const signal: AbortSignal = executeLlmRequest.mock.calls[0][1].signal;
    expect(signal.aborted).toBe(false);
    return {
      signal,
      async reply() {
        await act(async () => { finish(); });
        expect(query).toHaveBeenLastCalledWith("validateLlmProbeResponse", "OpenAi", 200, "{}");
        expect(query).toHaveBeenCalledTimes(2);
        expect(executeLlmRequest).toHaveBeenCalledOnce();
      },
    };
  }

  it("tests the focused draft once without waiting for blur", async () => {
    const id = addProfile();
    render(<LlmOpponentsSection />);
    const field = await screen.findByLabelText(LIMIT);
    field.focus();
    edit(field, "8000");
    const probe = await startProbe(8000);
    expect(field).toHaveFocus();
    expectLimits([id, 8000]);
    fireEvent.blur(field);
    expect(probe.signal.aborted).toBe(false);
    await probe.reply();
    expect(screen.getByText("Connected.")).toBeVisible();
    expect(screen.getByText(CONNECTED_PROMPT)).toBeVisible();

    edit(field, "1,5");
    expect(testButton()).toBeDisabled();
    expect(screen.queryByText("Connected.")).toBeNull();
    expect(screen.queryByText(CONNECTED_PROMPT)).toBeNull();
  });

  it("abandons a pending probe when cleared and tests the default next", async () => {
    const id = addProfile();
    render(<LlmOpponentsSection />);
    const field = await screen.findByLabelText(LIMIT);
    edit(field, "8192");
    fireEvent.blur(field);
    const probe = await startProbe(8192);
    edit(field, "");
    fireEvent.blur(field);
    expectLimits([id, null]);
    expect(probe.signal.aborted).toBe(true);
    await probe.reply();
    expect(screen.getByText(/Sends one real request/)).toBeVisible();
    expect(screen.queryByText("Connected.")).toBeNull();

    const next = await startProbe(null);
    await next.reply();
    expect(screen.getByText("Connected.")).toBeVisible();
  });
});

// @vitest-environment jsdom
import { expect, it, vi } from "vitest";

const invoke = vi.hoisted(() => {
  vi.stubGlobal("__TAURI_INTERNALS__", {});
  return vi.fn();
});
let emit: (state: object) => void;
vi.mock("@tauri-apps/api/core", () => ({ invoke }));
vi.mock("@tauri-apps/api/event", () => ({
  listen: async (_: string, handler: (event: object) => void) => {
    emit = (payload) => handler({ payload });
    return () => {};
  },
}));
import { api, command, subscribe } from "./bridge";

it("names the connection the interface shows in every request", async () => {
  const sent = async () => {
    await api("POST", "/actions/bark-test");
    return invoke.mock.lastCall?.[1].connectionRevision;
  };
  expect(await sent()).toBeUndefined();
  expect(invoke.mock.lastCall?.[1]).not.toHaveProperty("connectionRevision");

  invoke.mockResolvedValueOnce({ connection_revision: 0 });
  await command("get_state");
  expect(await sent()).toBe(0);

  const states: object[] = [];
  await subscribe((state) => states.push(state));
  emit({ connection_revision: 2 });
  expect(states).toHaveLength(1);
  expect(await sent()).toBe(2);

  // A reply that was already on its way describes the connection before that.
  invoke.mockResolvedValueOnce({ connection_revision: 1 });
  await command("get_state");
  expect(await sent()).toBe(2);
});

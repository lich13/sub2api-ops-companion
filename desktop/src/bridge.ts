import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type { AppUpdateSnapshot, ViewState, Preferences } from "./types";
import { bridgeFailure, BridgeError } from "./bridgeError";

type Commands = {
  get_state: [[], ViewState];
  refresh: [[], void];
  disconnect: [[], void];
  background: [[], void];
  get_app_update_state: [[], AppUpdateSnapshot];
  start_app_update: [[], AppUpdateSnapshot];
  cancel_app_update: [[], AppUpdateSnapshot];
  install_app_update: [[], AppUpdateSnapshot];
  connect: [[{ baseUrl: string; apiKey: string; name?: string }], void];
  save_connection_profile: [[{ baseUrl: string; name: string }], void];
  remove_connection: [[{ baseUrl: string }], void];
  preferences: [
    [
      {
        recordColumns?: string[] | null;
        modelTestConcurrency?: number | null;
        modelTestPreferences?: Preferences["model_test_preferences"];
      },
    ],
    void,
  ];
  open_authorization_url: [[{ url: string }], void];
  open_sub2api_release: [[{ url: string }], void];
  api_request: [
    [
      {
        method: string;
        path: string;
        body: unknown;
        idempotencyKey?: string;
        connectionRevision?: number;
      },
    ],
    unknown,
  ];
};
export type CommandName = keyof Commands;

const native = "__TAURI_INTERNALS__" in window;
// The connection the interface shows. It goes with every request, so that one
// made before a switch cannot reach the new instance. An older `get_state`
// reply may arrive after a newer event, and revisions only ever grow.
let shownConnection: number | undefined;
function showConnection({ connection_revision }: ViewState) {
  if (connection_revision !== undefined)
    shownConnection = Math.max(shownConnection ?? 0, connection_revision);
}

export const preview = !native && import.meta.env.DEV;
export async function command<K extends CommandName>(
  name: K,
  ...parameters: Commands[K][0]
): Promise<Commands[K][1]> {
  const args = parameters[0] ?? {};
  try {
    if (native) {
      const reply = await invoke<Commands[K][1]>(name, args);
      if (name === "get_state") showConnection(reply as ViewState);
      return reply;
    }
    if (import.meta.env.DEV && preview) {
      const demo = await import("./preview");
      return (await demo.run(name, args)) as Commands[K][1];
    }
    throw new Error("请在 Sub2Ops 客户端中打开");
  } catch (error) {
    const failure = bridgeFailure(error);
    throw failure ? new BridgeError(failure) : error;
  }
}
export async function subscribe(
  callback: (state: ViewState) => void,
): Promise<() => void> {
  if (native)
    return listen<ViewState>("ops-state", (event) => {
      showConnection(event.payload);
      callback(event.payload);
    });
  if (import.meta.env.DEV) {
    const demo = await import("./preview");
    return demo.subscribe(callback);
  }
  return () => {};
}
export function api<T>(
  method: string,
  path: string,
  body?: unknown,
  idempotencyKey?: string,
) {
  return command("api_request", {
    method,
    path,
    body: body ?? null,
    ...(idempotencyKey ? { idempotencyKey } : {}),
    ...(shownConnection !== undefined
      ? { connectionRevision: shownConnection }
      : {}),
  }) as Promise<T>;
}

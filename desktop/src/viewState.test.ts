import { describe, expect, it } from "vitest";
import { serverCapabilities } from "./capabilities";
import { mergeIncomingState, noteIncomingState } from "./viewState";
import type { Account, ViewState } from "./types";

const account = (id: number): Account => ({
  id,
  name: `Fixture ${id}`,
  priority: id,
  platform: "openai",
  type: "oauth",
  status: "active",
  schedulable: true,
  available: true,
  group_ids: [1],
  blockers: [],
  version: "a".repeat(64),
  operation_versions: {},
  last_success_at: null,
  last_error_at: null,
  last_error_id: null,
  last_error_code: null,
  last_error_status: null,
  error_message: "",
  success_after_error: false,
  model_detection: { status: "idle", interval_minutes: 30 },
});

const view = (revision: number, accounts: Account[]): ViewState => ({
  foreground: true,
  connected: true,
  online: true,
  error: "",
  connection_revision: 1,
  snapshot_revision: revision,
  preferences: {
    base_url: "https://fixture.invalid",
    model_test_preferences: {
      "https://fixture.invalid:1": { sample_count: 1 },
    },
  },
  snapshot: {
    observed_at: "2026-10-01T03:00:00Z",
    accounts,
    groups: [],
    errors: [],
    recoveries: [],
  },
});

describe("mergeIncomingState", () => {
  it("returns the previous state for an identical same-revision event", () => {
    const prev = view(7, [account(1)]);
    expect(mergeIncomingState(prev, view(7, [account(1)]))).toBe(prev);
  });

  it("keeps the previous snapshot and takes any changed field at the same revision", () => {
    const prev = view(7, [account(1)]);
    const next = view(7, [account(1)]);
    next.preferences.model_test_preferences = {
      "https://fixture.invalid:1": { sample_count: 3 },
    };
    const merged = mergeIncomingState(prev, next);
    expect(merged).not.toBe(prev);
    expect(merged.snapshot).toBe(prev.snapshot);
    expect(merged.preferences).toBe(next.preferences);
  });

  it("shares unchanged accounts and replaces one whose nested field changed", () => {
    const prev = view(7, [account(1), account(2)]);
    const changed = account(2);
    changed.model_detection = { status: "idle", interval_minutes: 60 };
    const merged = mergeIncomingState(prev, view(8, [account(1), changed]));
    expect(merged.snapshot!.accounts[0]).toBe(prev.snapshot!.accounts[0]);
    expect(merged.snapshot!.accounts[1]).toBe(changed);
  });

  it("keeps the groups, recoveries and preferences a new revision did not change", () => {
    const filled = (revision: number, calledAt: string): ViewState => {
      const next = view(revision, [account(1)]);
      next.snapshot!.groups = [
        {
          id: 1,
          name: "Fixture group",
          platform: "openai",
          account_id: 1,
          account_name: "Fixture 1",
          called_at: calledAt,
          model: "fixture-model",
          upstream_model: "fixture-model",
          recent_accounts: [
            {
              log_id: 1,
              account_id: 1,
              account_name: "Fixture 1",
              called_at: calledAt,
              model: "fixture-model",
              upstream_model: "fixture-model",
            },
          ],
        },
      ];
      next.snapshot!.recoveries = [
        {
          id: 5,
          account_id: 1,
          account_name: "Fixture 1",
          model_id: "fixture-model",
          test_completed_at: null,
          recovered_at: null,
          legacy: false,
        },
      ];
      return next;
    };
    const prev = filled(7, "2026-10-01T03:00:00Z");
    const same = mergeIncomingState(prev, filled(8, "2026-10-01T03:00:00Z"));
    expect(same.snapshot_revision).toBe(8);
    expect(same.preferences).toBe(prev.preferences);
    expect(same.snapshot!.groups).toBe(prev.snapshot!.groups);
    expect(same.snapshot!.recoveries).toBe(prev.snapshot!.recoveries);

    const called = filled(9, "2026-10-01T03:00:05Z");
    const merged = mergeIncomingState(same, called);
    expect(merged.snapshot!.groups).toBe(called.snapshot!.groups);
    expect(merged.snapshot!.recoveries).toBe(prev.snapshot!.recoveries);
  });

  it("takes the incoming state as is after a connection change", () => {
    const prev = view(7, [account(1)]);
    const next = { ...view(7, [account(1)]), connection_revision: 2 };
    expect(mergeIncomingState(prev, next)).toBe(next);
  });
});

describe("noteIncomingState", () => {
  it("negotiates the settlement capability from the view state and drops it when disconnected", () => {
    noteIncomingState({ ...view(1, []), settlement: true });
    expect(serverCapabilities().settlement).toBe(true);
    noteIncomingState(view(2, []));
    expect(serverCapabilities().settlement).toBe(false);
    noteIncomingState({ ...view(3, []), settlement: true });
    noteIncomingState({ ...view(3, []), settlement: true, connected: false });
    expect(serverCapabilities().settlement).toBe(false);
  });
});

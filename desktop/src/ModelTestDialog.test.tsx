// @vitest-environment jsdom
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import ModelTestDialog from "./ModelTestDialog";
import { api } from "./bridge";
import type { Account } from "./types";

vi.mock("./bridge", () => ({ api: vi.fn() }));
vi.mock("./mobile", () => ({ useBackAction: vi.fn() }));

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });

const account: Account = {
  id: 101,
  name: "Fixture account",
  priority: 50,
  platform: "openai",
  type: "oauth",
  status: "active",
  schedulable: true,
  available: true,
  group_ids: [13],
  blockers: [],
  version: "a".repeat(64),
  operation_versions: { model_test: "c".repeat(64) },
  last_success_at: null,
  last_error_at: null,
  last_error_id: null,
  last_error_code: null,
  last_error_status: null,
  error_message: "",
  success_after_error: false,
};

let root: Root;
let container: HTMLDivElement;

beforeEach(() => {
  vi.clearAllMocks();
  container = document.createElement("div");
  document.body.append(container);
  root = createRoot(container);
  vi.mocked(api).mockImplementation(async (_method, path) => {
    if (path.endsWith("/model-detection"))
      return {
        version: "d".repeat(64),
        verdict_mode: "strict",
        degraded_model_id: "gpt-5.6-luna",
      } as never;
    if (path === "/lm-detector/fingerprint-bank")
      return fingerprintBank as never;
    if (path === "/accounts/101/models?purpose=model_test") {
      return [
        "gpt-5.6-sol",
        "gpt-5.6-terra",
        "gpt-5.6-luna",
        "gpt-6.1-sol",
        "gpt-6-sol",
        "gpt-6-luna",
        "gpt-6-astra",
        "codex-auto-review",
      ].map((id) => ({ id, display_name: id, type: "model" })) as never;
    }
    if (path === "/accounts/101/model-tests/latest") return null as never;
    throw new Error(`unexpected ${path}`);
  });
});

afterEach(async () => {
  await act(async () => root.unmount());
  container.remove();
  vi.useRealTimers();
});

describe("ModelTestDialog candidates", () => {
  it("manually refreshes without replacing the selected model after a temporary failure", async () => {
    await act(async () =>
      root.render(
        <ModelTestDialog
          account={account}
          online
          close={() => {}}
          report={vi.fn()}
        />,
      ),
    );
    await settle();
    const select = container.querySelector<HTMLSelectElement>(
      '[aria-label="测试模型"]',
    )!;
    await act(async () => {
      select.value = "gpt-6-astra";
      select.dispatchEvent(new Event("change", { bubbles: true }));
    });
    const original = vi.mocked(api).getMockImplementation()!;
    vi.mocked(api).mockImplementation((method, path, body) =>
      path.endsWith("refresh=true")
        ? Promise.reject(new Error("目录暂不可用"))
        : original(method, path, body),
    );
    await act(async () =>
      container
        .querySelector<HTMLButtonElement>('[aria-label="刷新模型列表"]')!
        .click(),
    );
    expect(api).toHaveBeenCalledWith(
      "GET",
      "/accounts/101/models?purpose=model_test&refresh=true",
    );
    expect(select.value).toBe("gpt-6-astra");
    expect(container.textContent).toContain("目录暂不可用");
    expect(
      [...container.querySelectorAll<HTMLButtonElement>("button")].find(
        (button) => button.textContent?.trim() === "开始测试",
      )?.disabled,
    ).toBe(false);
  });

  it("requests and renders the current account upstream directory candidates", async () => {
    await act(async () =>
      root.render(
        <ModelTestDialog
          account={account}
          online
          close={() => {}}
          report={() => {}}
        />,
      ),
    );
    await act(async () => Promise.resolve());
    expect(vi.mocked(api).mock.calls).toContainEqual([
      "GET",
      "/accounts/101/models?purpose=model_test",
    ]);
    expect(
      container.querySelectorAll('select[aria-label="测试模型"] option'),
    ).toHaveLength(8);
    expect(container.querySelector("button")?.hasAttribute("disabled")).toBe(
      false,
    );
  });

  it("keeps the header and actions outside the scrollable content", async () => {
    await act(async () =>
      root.render(
        <ModelTestDialog
          account={account}
          online
          close={() => {}}
          report={() => {}}
        />,
      ),
    );
    const dialog = container.querySelector<HTMLElement>(".model-test-dialog")!;
    const content = dialog.children[1];
    expect(dialog.firstElementChild?.tagName).toBe("HEADER");
    expect(dialog.lastElementChild?.tagName).toBe("FOOTER");
    expect(
      content.contains(
        container.querySelector('select[aria-label="测试模型"]'),
      ),
    ).toBe(true);
    expect(
      content.contains(container.querySelector(".fingerprint-status")),
    ).toBe(true);
  });

  it("disables start and offers retry when candidate loading fails", async () => {
    vi.mocked(api).mockImplementation(async (_method, path) => {
      if (path.endsWith("/model-detection"))
        return {
          version: "d".repeat(64),
          verdict_mode: "strict",
          degraded_model_id: "gpt-5.6-luna",
        } as never;
      if (path === "/lm-detector/fingerprint-bank")
        return fingerprintBank as never;
      if (path === "/accounts/101/models?purpose=model_test")
        throw new Error("目录失败");
      if (path === "/accounts/101/model-tests/latest")
        return {
          id: "f".repeat(32),
          status: "completed",
          requested_model: "retired-model",
          forwarded_model: "retired-model",
          returned_models: [],
          completed_groups: 3,
          valid_groups: 0,
          attempts: 3,
          duration_ms: 200,
        } as never;
      throw new Error("unexpected " + path);
    });
    await act(async () =>
      root.render(
        <ModelTestDialog
          account={account}
          online
          close={() => {}}
          report={() => {}}
        />,
      ),
    );
    await act(async () => Promise.resolve());
    expect(container.querySelector('[role="alert"]')?.textContent).toContain(
      "目录失败",
    );
    const model = container.querySelector<HTMLSelectElement>(
      'select[aria-label="测试模型"]',
    )!;
    expect(model.value).toBe("retired-model");
    expect(model.textContent).not.toContain("当前不可用");
    expect(container.textContent).not.toContain(
      "所选模型不在当前账号上游模型目录中",
    );
    const start = [...container.querySelectorAll("button")].find(
      (button) =>
        button.textContent?.includes("重新测试") ||
        button.textContent?.includes("开始测试"),
    );
    expect(start).toBeTruthy();
    expect(start).toHaveProperty("disabled", true);
    const retry = [...container.querySelectorAll("button")].find((button) =>
      button.textContent?.includes("重试"),
    );
    expect(retry).toBeTruthy();
    await act(async () => retry!.click());
    expect(
      vi
        .mocked(api)
        .mock.calls.some(
          (call) => call[1] === "/accounts/101/models?purpose=model_test",
        ),
    ).toBe(true);
  });

  it("keeps an unavailable latest model visible and prevents starting a test", async () => {
    const original = vi.mocked(api).getMockImplementation()!;
    const latest = {
      id: "f".repeat(32),
      status: "completed",
      requested_model: "retired-model",
      forwarded_model: "retired-model",
      returned_models: [],
      completed_groups: 3,
      valid_groups: 0,
      attempts: 3,
      duration_ms: 200,
    };
    vi.mocked(api).mockImplementation(async (method, path, body) => {
      if (path.endsWith("/latest")) return latest as never;
      if (path === "/accounts/101/models?purpose=model_test")
        return [
          { id: "current-model", display_name: "Current model", type: "model" },
        ] as never;
      return original(method, path, body);
    });

    await act(async () =>
      root.render(
        <ModelTestDialog
          account={account}
          online
          close={() => {}}
          report={() => {}}
        />,
      ),
    );
    await settle();

    const model = container.querySelector<HTMLSelectElement>(
      'select[aria-label="测试模型"]',
    )!;
    expect(model.value).toBe("retired-model");
    expect(model.textContent).toContain("retired-model（当前不可用）");
    expect(container.textContent).toContain("当前账号上游模型目录");
    const start = [
      ...container.querySelectorAll<HTMLButtonElement>("button"),
    ].find(
      (button) =>
        button.textContent?.includes("重新测试") ||
        button.textContent?.includes("开始测试"),
    )!;
    expect(start.disabled).toBe(true);
    await act(async () => start.click());
    expect(
      vi
        .mocked(api)
        .mock.calls.some(
          ([method, path]) =>
            method === "POST" && path === "/accounts/101/model-tests",
        ),
    ).toBe(false);
  });

  it("keeps the selected draft when a candidate reload fails", async () => {
    await act(async () =>
      root.render(
        <ModelTestDialog
          account={account}
          online
          close={() => {}}
          report={() => {}}
        />,
      ),
    );
    await settle();
    const model = container.querySelector<HTMLSelectElement>(
      'select[aria-label="测试模型"]',
    )!;
    await act(async () => {
      model.value = "gpt-6-astra";
      model.dispatchEvent(new Event("change", { bubbles: true }));
    });

    const original = vi.mocked(api).getMockImplementation()!;
    vi.mocked(api).mockImplementation(async (method, path, body) => {
      if (path === "/accounts/101/models?purpose=model_test")
        throw new Error("目录暂不可用");
      return original(method, path, body);
    });
    await act(async () =>
      root.render(
        <ModelTestDialog
          account={account}
          online={false}
          close={() => {}}
          report={() => {}}
        />,
      ),
    );
    const offlineModel = container.querySelector<HTMLSelectElement>(
      'select[aria-label="测试模型"]',
    )!;
    expect(offlineModel.textContent).not.toContain("当前不可用");
    expect(container.textContent).not.toContain(
      "所选模型不在当前账号上游模型目录中",
    );
    await act(async () =>
      root.render(
        <ModelTestDialog
          account={account}
          online
          close={() => {}}
          report={() => {}}
        />,
      ),
    );
    await settle();

    const reloadedModel = container.querySelector<HTMLSelectElement>(
      'select[aria-label="测试模型"]',
    )!;
    expect(reloadedModel.value).toBe("gpt-6-astra");
    expect(reloadedModel.textContent).not.toContain("当前不可用");
    expect(container.textContent).not.toContain(
      "所选模型不在当前账号上游模型目录中",
    );
    expect(container.textContent).toContain("目录暂不可用");
  });

  it("waits for a candidate reread before marking a saved model unavailable", async () => {
    const latest = {
      id: "f".repeat(32),
      status: "completed",
      requested_model: "retired-model",
      forwarded_model: "retired-model",
      returned_models: [],
      completed_groups: 3,
      valid_groups: 0,
      attempts: 3,
      duration_ms: 200,
    };
    let reload = false;
    let resolveModels!: (value: unknown) => void;
    const pendingModels = new Promise((resolve) => {
      resolveModels = resolve;
    });
    vi.mocked(api).mockImplementation(async (_method, path) => {
      if (path.endsWith("/model-detection"))
        return {
          version: "d".repeat(64),
          verdict_mode: "strict",
          degraded_model_id: "gpt-5.6-luna",
        } as never;
      if (path === "/lm-detector/fingerprint-bank")
        return fingerprintBank as never;
      if (path === "/accounts/101/model-tests/latest") return latest as never;
      if (path === "/accounts/101/models?purpose=model_test") {
        return (
          reload
            ? pendingModels
            : [
                {
                  id: "current-model",
                  display_name: "Current model",
                  type: "model",
                },
              ]
        ) as never;
      }
      throw new Error("unexpected " + path);
    });

    await act(async () =>
      root.render(
        <ModelTestDialog
          account={account}
          online
          close={() => {}}
          report={() => {}}
        />,
      ),
    );
    await settle();
    reload = true;
    await act(async () =>
      root.render(
        <ModelTestDialog
          account={account}
          online={false}
          close={() => {}}
          report={() => {}}
        />,
      ),
    );
    await act(async () =>
      root.render(
        <ModelTestDialog
          account={account}
          online
          close={() => {}}
          report={() => {}}
        />,
      ),
    );
    await settle();

    const loadingModel = container.querySelector<HTMLSelectElement>(
      'select[aria-label="测试模型"]',
    )!;
    expect(loadingModel.value).toBe("retired-model");
    expect(loadingModel.textContent).not.toContain("当前不可用");
    expect(container.textContent).not.toContain(
      "所选模型不在当前账号上游模型目录中",
    );
    const start = [
      ...container.querySelectorAll<HTMLButtonElement>("button"),
    ].find(
      (button) =>
        button.textContent?.includes("重新测试") ||
        button.textContent?.includes("开始测试"),
    )!;
    expect(start.disabled).toBe(true);

    await act(async () => resolveModels([]));
    await settle();
    const emptyModel = container.querySelector<HTMLSelectElement>(
      'select[aria-label="测试模型"]',
    )!;
    expect(emptyModel.textContent).toContain("retired-model（当前不可用）");
    expect(container.textContent).toContain(
      "所选模型不在当前账号上游模型目录中",
    );
    expect(start.disabled).toBe(true);
  });

  it("ignores a late candidate response after switching accounts", async () => {
    const otherAccount = {
      ...account,
      id: 202,
      name: "Other fixture account",
      version: "b".repeat(64),
    };
    let resolveOldModels!: (value: unknown) => void;
    const oldModels = new Promise((resolve) => {
      resolveOldModels = resolve;
    });
    vi.mocked(api).mockImplementation(async (_method, path) => {
      if (path.endsWith("/model-detection"))
        return {
          version: "d".repeat(64),
          verdict_mode: "strict",
          degraded_model_id: "gpt-5.6-luna",
        } as never;
      if (path === "/lm-detector/fingerprint-bank")
        return fingerprintBank as never;
      if (path === "/accounts/101/models?purpose=model_test")
        return oldModels as never;
      if (path === "/accounts/101/model-tests/latest") return null as never;
      if (path === "/accounts/202/models?purpose=model_test")
        return [
          {
            id: "new-account-model",
            display_name: "New account model",
            type: "model",
          },
        ] as never;
      if (path === "/accounts/202/model-tests/latest") return null as never;
      throw new Error("unexpected " + path);
    });

    await act(async () =>
      root.render(
        <ModelTestDialog
          account={account}
          online
          close={() => {}}
          report={() => {}}
        />,
      ),
    );
    await act(async () =>
      root.render(
        <ModelTestDialog
          account={otherAccount}
          online
          close={() => {}}
          report={() => {}}
        />,
      ),
    );
    await settle();
    const model = container.querySelector<HTMLSelectElement>(
      'select[aria-label="测试模型"]',
    )!;
    expect(container.textContent).toContain("Other fixture account");
    expect(model.value).toBe("new-account-model");

    await act(async () =>
      resolveOldModels([
        {
          id: "stale-account-model",
          display_name: "Stale account model",
          type: "model",
        },
      ]),
    );
    await settle();
    expect(model.value).toBe("new-account-model");
    expect(model.textContent).not.toContain("stale-account-model");
  });

  it("ignores a late poll response after going offline and reconnecting", async () => {
    vi.useFakeTimers();
    const original = vi.mocked(api).getMockImplementation()!;
    const job = {
      id: "poll-job-101",
      status: "running",
      requested_model: "gpt-6-luna",
      forwarded_model: "gpt-6-luna",
      returned_models: [],
      completed_groups: 0,
      valid_groups: 0,
      attempts: 1,
      duration_ms: 0,
    };
    let poll = 0;
    let resolveLate!: (value: unknown) => void;
    const latePoll = new Promise((resolve) => {
      resolveLate = resolve;
    });
    vi.mocked(api).mockImplementation(async (method, path, body) => {
      if (path.endsWith("/latest")) return job as never;
      if (path === `/model-tests/${job.id}`) {
        poll += 1;
        if (poll === 1) return latePoll as never;
        return {
          ...job,
          status: "completed",
          completed_groups: 3,
          valid_groups: 3,
          attempts: 3,
          duration_ms: 300,
        } as never;
      }
      return original(method, path, body);
    });

    let online = true;
    await act(async () =>
      root.render(
        <ModelTestDialog
          account={account}
          online={online}
          close={() => {}}
          report={() => {}}
        />,
      ),
    );
    await settle();
    await act(async () => {
      await vi.advanceTimersByTimeAsync(35);
    });
    expect(poll).toBe(1);
    online = false;
    await act(async () =>
      root.render(
        <ModelTestDialog
          account={account}
          online={online}
          close={() => {}}
          report={() => {}}
        />,
      ),
    );
    online = true;
    await act(async () =>
      root.render(
        <ModelTestDialog
          account={account}
          online={online}
          close={() => {}}
          report={() => {}}
        />,
      ),
    );
    await settle();
    await act(async () => {
      await vi.advanceTimersByTimeAsync(35);
    });
    expect(poll).toBe(2);
    expect(
      container.querySelector(".model-test-status")?.textContent,
    ).toContain("已完成");

    await act(async () =>
      resolveLate({
        ...job,
        status: "running",
        completed_groups: 0,
        valid_groups: 0,
      }),
    );
    await settle();
    expect(
      container.querySelector(".model-test-status")?.textContent,
    ).toContain("已完成");
  });

  it("continues polling a running test when a failed model directory is retried", async () => {
    vi.useFakeTimers();
    const original = vi.mocked(api).getMockImplementation()!;
    const job = {
      id: "fixture-running",
      status: "running",
      requested_model: "gpt-6-luna",
      forwarded_model: "gpt-6-luna",
      returned_models: [],
      completed_groups: 0,
      valid_groups: 0,
      attempts: 1,
      duration_ms: 0,
    };
    let reads = 0;
    let polls = 0;
    vi.mocked(api).mockImplementation(async (method, path, body) => {
      if (path.endsWith("/latest")) return job as never;
      if (path.startsWith("/accounts/101/models?purpose=model_test")) {
        if (++reads === 1) throw new Error("目录失败");
        return [{ id: "gpt-6-luna" }] as never;
      }
      if (path === `/model-tests/${job.id}`) {
        polls += 1;
        return (
          polls === 1
            ? job
            : {
                ...job,
                status: "completed",
                completed_groups: 3,
                valid_groups: 3,
              }
        ) as never;
      }
      return original(method, path, body);
    });
    await act(async () =>
      root.render(
        <ModelTestDialog
          account={account}
          online
          close={vi.fn()}
          report={vi.fn()}
        />,
      ),
    );
    await settle();
    await act(async () => {
      await vi.advanceTimersByTimeAsync(35);
    });
    expect(polls).toBe(1);
    const retry = [
      ...container.querySelectorAll<HTMLButtonElement>("button"),
    ].find((button) => button.textContent === "重试")!;
    await act(async () => retry.click());
    expect(reads).toBe(2);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(2000);
    });
    expect(polls).toBe(2);
    expect(
      container.querySelector(".model-test-status")?.textContent,
    ).toContain("已完成");
    await act(async () => {
      await vi.advanceTimersByTimeAsync(4000);
    });
    expect(polls).toBe(2);
  });

  it.each(["switch", "close"] as const)(
    "discards an outstanding poll after %s",
    async (action) => {
      vi.useFakeTimers();
      const original = vi.mocked(api).getMockImplementation()!;
      const job = {
        id: "fixture-old",
        status: "running",
        requested_model: "gpt-6-luna",
        returned_models: [],
        completed_groups: 0,
        valid_groups: 0,
        attempts: 1,
        duration_ms: 0,
      };
      let resolvePoll!: (value: unknown) => void;
      const pending = new Promise((resolve) => {
        resolvePoll = resolve;
      });
      vi.mocked(api).mockImplementation(async (method, path, body) => {
        if (path === "/accounts/101/model-tests/latest") return job as never;
        if (path === `/model-tests/${job.id}`) return pending as never;
        if (path === "/accounts/202/models?purpose=model_test")
          return [
            { id: "fixture-new", display_name: "New", type: "model" },
          ] as never;
        if (path === "/accounts/202/model-tests/latest") return null as never;
        return original(method, path, body);
      });
      const report = vi.fn();
      await act(async () =>
        root.render(
          <ModelTestDialog
            account={account}
            online
            close={() => root.render(null)}
            report={report}
          />,
        ),
      );
      await settle();
      await act(async () => {
        await vi.advanceTimersByTimeAsync(35);
      });
      if (action === "switch") {
        await act(async () =>
          root.render(
            <ModelTestDialog
              account={{ ...account, id: 202 }}
              online
              close={vi.fn()}
              report={report}
            />,
          ),
        );
      } else {
        await act(async () =>
          container
            .querySelector<HTMLButtonElement>(
              'button[aria-label="关闭模型测试"]',
            )!
            .click(),
        );
      }
      await settle();
      await act(async () => resolvePoll({ ...job, status: "completed" }));
      expect(container.querySelector(".model-test-status")).toBeNull();
      await act(async () => {
        await vi.advanceTimersByTimeAsync(4000);
      });
      expect(
        vi
          .mocked(api)
          .mock.calls.filter(([, path]) => path === `/model-tests/${job.id}`),
      ).toHaveLength(1);
      if (action === "switch")
        expect(
          container.querySelector<HTMLSelectElement>(
            'select[aria-label="测试模型"]',
          )!.value,
        ).toBe("fixture-new");
      else expect(container.textContent).toBe("");
      expect(report).not.toHaveBeenCalled();
    },
  );

  it("ignores candidate responses after the dialog is unmounted", async () => {
    let resolveModels!: (value: unknown) => void;
    const pendingModels = new Promise((resolve) => {
      resolveModels = resolve;
    });
    const report = vi.fn();
    const close = vi.fn(() => root.render(null));
    vi.mocked(api).mockImplementation(async (_method, path) => {
      if (path.endsWith("/model-detection"))
        return {
          version: "d".repeat(64),
          verdict_mode: "strict",
          degraded_model_id: "gpt-5.6-luna",
        } as never;
      if (path === "/lm-detector/fingerprint-bank")
        return fingerprintBank as never;
      if (path === "/accounts/101/models?purpose=model_test")
        return pendingModels as never;
      if (path === "/accounts/101/model-tests/latest") return null as never;
      throw new Error("unexpected " + path);
    });
    await act(async () =>
      root.render(
        <ModelTestDialog
          account={account}
          online
          close={close}
          report={report}
        />,
      ),
    );
    await act(async () =>
      container
        .querySelector<HTMLButtonElement>('button[aria-label="关闭模型测试"]')!
        .click(),
    );
    expect(close).toHaveBeenCalledOnce();
    await act(async () =>
      resolveModels([
        { id: "late-model", display_name: "Late model", type: "model" },
      ]),
    );
    await settle();
    expect(container.textContent).toBe("");
    expect(report).not.toHaveBeenCalled();
  });

  it("submits the selected concurrency and preserves the exact requested model", async () => {
    const save = vi.fn();
    await act(async () =>
      root.render(
        <ModelTestDialog
          account={account}
          online
          close={() => {}}
          report={() => {}}
          preference={{ sample_count: 3 }}
          concurrency={2}
          saveConcurrency={save}
        />,
      ),
    );
    const slots = container.querySelector<HTMLSelectElement>(
      'select[aria-label="测试并发"]',
    )!;
    expect(slots.value).toBe("2");
    await act(async () => {
      slots.value = "3";
      slots.dispatchEvent(new Event("change", { bubbles: true }));
    });
    expect(save).toHaveBeenCalledWith(3);
    vi.mocked(api).mockResolvedValueOnce({
      id: "f".repeat(32),
      status: "completed",
      requested_model: "gpt-5.6-sol",
      forwarded_model: "gpt-5.6-sol",
      returned_models: [],
      completed_groups: 3,
      valid_groups: 0,
      attempts: 3,
      duration_ms: 12,
    } as never);
    const start = [...container.querySelectorAll("button")].find((button) =>
      button.textContent?.includes("开始测试"),
    )!;
    await act(async () => start.click());
    expect(
      vi.mocked(api).mock.calls.find(([method]) => method === "POST")?.[2],
    ).toMatchObject({
      model_id: "gpt-5.6-sol",
      concurrency: 3,
      sample_count: 3,
    });
  });

  it("offers and submits no more concurrency than there are groups, keeping the saved choice", async () => {
    const save = vi.fn();
    await act(async () =>
      root.render(
        <ModelTestDialog
          account={account}
          online
          close={() => {}}
          report={() => {}}
          concurrency={3}
          saveConcurrency={save}
        />,
      ),
    );
    await settle();
    const slots = container.querySelector<HTMLSelectElement>(
        'select[aria-label="测试并发"]',
      )!,
      samples = container.querySelector<HTMLSelectElement>(
        'select[aria-label="采样组数"]',
      )!;
    expect(samples.value).toBe("1");
    expect([...slots.options].map((o) => o.value)).toEqual(["1"]);
    const start = [...container.querySelectorAll("button")].find((button) =>
      button.textContent?.includes("开始测试"),
    )!;
    vi.mocked(api).mockRejectedValueOnce(new Error("fixture rejected"));
    await act(async () => start.click());
    expect(
      vi.mocked(api).mock.calls.find(([method]) => method === "POST")?.[2],
    ).toMatchObject({ concurrency: 1, sample_count: 1 });
    expect(save).not.toHaveBeenCalled();
    await act(async () => {
      samples.value = "3";
      samples.dispatchEvent(new Event("change", { bubbles: true }));
    });
    expect(slots.value).toBe("3");
    expect(slots.options).toHaveLength(3);
  });

  it("allows a conflicted task to be cancelled", async () => {
    const original = vi.mocked(api).getMockImplementation()!;
    const job = {
      id: "f".repeat(32),
      status: "needs_confirmation",
      requested_model: "gpt-6-luna",
      forwarded_model: "gpt-6-luna",
      returned_models: [],
      completed_groups: 0,
      valid_groups: 0,
      attempts: 0,
      duration_ms: 0,
    };
    vi.mocked(api).mockImplementation(async (method, path, body) => {
      if (path.endsWith("/latest")) return job as never;
      if (path.endsWith("/cancel"))
        return { ...job, status: "cancelled" } as never;
      return original(method, path, body);
    });
    await act(async () =>
      root.render(
        <ModelTestDialog
          account={account}
          online
          close={() => {}}
          report={() => {}}
        />,
      ),
    );
    const cancel = [...container.querySelectorAll("button")].find(
      (button) => button.textContent === "取消任务",
    )!;
    expect(cancel).toBeTruthy();
    await act(async () => cancel.click());
    expect(container.textContent).toContain("已停止");
    expect(
      vi.mocked(api).mock.calls.filter(([method]) => method === "POST"),
    ).toHaveLength(1);
  });

  it("restores the previous model and shows provider terminal diagnostics without launching a request", async () => {
    const original = vi.mocked(api).getMockImplementation()!;
    const job = {
      id: "f".repeat(32),
      status: "completed",
      requested_model: "gpt-6-luna",
      forwarded_model: "gpt-6-luna",
      returned_models: [],
      completed_groups: 3,
      valid_groups: 0,
      attempts: 3,
      duration_ms: 200,
      groups: [
        {
          index: 1,
          status: "completed",
          attempts: 1,
          ttft_ms: null,
          duration_ms: 200,
          diagnostics: {
            first_event_type: "response.created",
            last_event_type: "response.incomplete",
            output_tokens: 4096,
            reasoning_tokens: 3890,
            max_output_tokens: 4096,
            end_reason: "max_output_tokens",
          },
        },
      ],
    };
    vi.mocked(api).mockImplementation(async (method, path, body) =>
      path.endsWith("/latest") ? (job as never) : original(method, path, body),
    );
    await act(async () =>
      root.render(
        <ModelTestDialog
          account={account}
          online
          close={() => {}}
          report={() => {}}
        />,
      ),
    );
    expect(
      container.querySelector<HTMLSelectElement>(
        'select[aria-label="测试模型"]',
      )!.value,
    ).toBe("gpt-6-luna");
    expect(container.textContent).toContain("response.incomplete");
    expect(container.textContent).toContain("4096 / 4096");
    expect(container.textContent).toContain("3890");
    expect(
      vi.mocked(api).mock.calls.every(([method]) => method === "GET"),
    ).toBe(true);
  });

  it("does not replace a user selection with a delayed previous result", async () => {
    const original = vi.mocked(api).getMockImplementation()!;
    let resolveLatest!: (value: unknown) => void;
    const delayed = new Promise((resolve) => {
      resolveLatest = resolve;
    });
    vi.mocked(api).mockImplementation(async (method, path, body) =>
      path.endsWith("/latest")
        ? ((await delayed) as never)
        : original(method, path, body),
    );
    await act(async () =>
      root.render(
        <ModelTestDialog
          account={account}
          online
          close={() => {}}
          report={() => {}}
        />,
      ),
    );
    const model = container.querySelector<HTMLSelectElement>(
      'select[aria-label="测试模型"]',
    )!;
    await act(async () => {
      model.value = "gpt-6-astra";
      model.dispatchEvent(new Event("change", { bubbles: true }));
    });
    await act(async () =>
      resolveLatest({
        id: "f".repeat(32),
        status: "completed",
        requested_model: "gpt-6-luna",
        forwarded_model: "gpt-6-luna",
        returned_models: [],
        completed_groups: 3,
        valid_groups: 0,
        attempts: 3,
        duration_ms: 200,
      }),
    );
    expect(model.value).toBe("gpt-6-astra");
    expect(
      vi.mocked(api).mock.calls.every(([method]) => method === "GET"),
    ).toBe(true);
  });

  it("shows one-group verification progress and the final 1/1 result while polling an existing task", async () => {
    vi.useFakeTimers();
    const original = vi.mocked(api).getMockImplementation()!;
    const job = {
      id: "f".repeat(32),
      status: "running",
      requested_model: "gpt-6-luna",
      forwarded_model: "gpt-6-luna",
      returned_models: [],
      planned_groups: 1,
      completed_groups: 0,
      valid_groups: 0,
      attempts: 1,
      duration_ms: 0,
      groups: [
        {
          index: 1,
          status: "running",
          attempts: 1,
          ttft_ms: null,
          duration_ms: null,
        },
      ],
    };
    let polls = 0;
    vi.mocked(api).mockImplementation(async (method, path, body) => {
      if (path.endsWith("/latest")) return job as never;
      if (path === `/model-tests/${job.id}`) {
        polls += 1;
        return {
          ...job,
          status: polls === 1 ? "handling" : "completed",
          completed_groups: 1,
          valid_groups: 1,
          completion_reason: "automatic_degradation",
          report: { used_outputs: 1, prediction_name: "Fixture prediction" },
          groups: [{ ...job.groups[0], status: "completed", duration_ms: 900 }],
        } as never;
      }
      return original(method, path, body);
    });
    await act(async () =>
      root.render(
        <ModelTestDialog
          account={account}
          online
          close={() => {}}
          report={() => {}}
        />,
      ),
    );
    const validGroups = () =>
      [...container.querySelectorAll("dt")].find(
        (node) => node.textContent === "采样",
      )?.nextElementSibling?.textContent;
    expect(
      container.querySelector(".model-test-status")?.textContent,
    ).toContain("0/1 组");
    expect(validGroups()).toBe("0 / 1 组有效");
    await act(async () => {
      await vi.advanceTimersByTimeAsync(35);
    });
    expect(
      container.querySelector(".model-test-status")?.textContent,
    ).toContain("1/1 组");
    expect(validGroups()).toBe("1 / 1 组有效");
    await act(async () => {
      await vi.advanceTimersByTimeAsync(80);
    });
    expect(
      container.querySelector(".model-test-status")?.textContent,
    ).toContain("已完成");
    expect(container.textContent).toContain("判定降智");
    expect(validGroups()).toBe("1 / 1 组有效");
    expect(
      container.querySelectorAll(".model-test-groups > details"),
    ).toHaveLength(1);
    expect(container.textContent).not.toContain("1/3");
    expect(
      vi.mocked(api).mock.calls.every(([method]) => method === "GET"),
    ).toBe(true);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(5000);
    });
    expect(polls).toBe(2);
  });

  it("shows only the recheck reason when a degraded account remains degraded", async () => {
    const original = vi.mocked(api).getMockImplementation()!;
    const job = {
      id: "e".repeat(32),
      status: "completed",
      requested_model: "gpt-6-luna",
      forwarded_model: "gpt-6-luna",
      returned_models: [],
      completed_groups: 1,
      valid_groups: 1,
      attempts: 1,
      duration_ms: 150,
      completion_reason: "automatic_degradation",
      automatic_disposition: {
        kind: "recheck",
        status: "still_degraded",
        mark_cleared: false,
        reason: "仍符合降智特征",
      },
    };
    vi.mocked(api).mockImplementation(async (method, path, body) =>
      path.endsWith("/latest") ? (job as never) : original(method, path, body),
    );
    await act(async () =>
      root.render(
        <ModelTestDialog
          account={account}
          online
          close={() => {}}
          report={() => {}}
        />,
      ),
    );
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(container.textContent).toContain("仍符合降智特征");
    expect(container.textContent).not.toContain("标记已保存");
    expect(container.textContent).not.toContain("标记待核对");
    expect(container.textContent).not.toContain("停调度");
  });
});
const fingerprintBank = {
  version: {
    revision: "fixture-revision",
    sha256: "fixture-sha256",
    analyzer_version: "lmfpd-0.4.0",
  },
  source: "bundled",
  status: "idle",
  models: [
    { id: "gpt-6-luna", name: "GPT-6 Luna" },
    { id: "gpt-6-astra", name: "GPT-6 Astra / GPT-6.1 Sol" },
  ],
};

async function settle() {
  await act(async () => {
    await Promise.resolve();
    await Promise.resolve();
  });
}

describe("account verdict policy", () => {
  const mode = () =>
    container.querySelector<HTMLSelectElement>('[aria-label="判定模式"]')!;
  const target = () =>
    container.querySelector<HTMLInputElement>('[aria-label="降智模型"]')!;
  const start = () =>
    [...container.querySelectorAll<HTMLButtonElement>("footer button")].find(
      (button) => button.textContent?.includes("开始测试"),
    )!;
  async function changeMode(value: string) {
    await act(async () => {
      mode().value = value;
      mode().dispatchEvent(new Event("change", { bubbles: true }));
    });
  }
  async function changeTarget(value: string) {
    await act(async () => {
      Object.getOwnPropertyDescriptor(
        HTMLInputElement.prototype,
        "value",
      )!.set!.call(target(), value);
      target().dispatchEvent(new Event("input", { bubbles: true }));
    });
  }
  it("saves selection immediately, disables start while saving, and retains settings after reopening", async () => {
    const original = vi.mocked(api).getMockImplementation()!;
    let stored = {
      version: "d".repeat(64),
      verdict_mode: "strict",
      degraded_model_id: "gpt-5.6-luna",
    };
    let resolve!: () => void;
    vi.mocked(api).mockImplementation(async (method, path, body) => {
      if (!path.endsWith("/model-detection"))
        return original(method, path, body);
      if (method === "PUT") {
        await new Promise<void>((done) => {
          resolve = done;
        });
        stored = { ...stored, ...(body as object), version: "e".repeat(64) };
      }
      return stored as never;
    });
    await act(async () =>
      root.render(
        <ModelTestDialog
          account={account}
          online
          close={vi.fn()}
          report={vi.fn()}
        />,
      ),
    );
    await changeMode("relaxed");
    expect(target().value).toBe("gpt-5.6-luna");
    expect(
      [...target().list!.options].map((o) => [o.value, o.textContent]),
    ).toEqual([["gpt-6-luna", "GPT-6 Luna"]]);
    expect(start().disabled).toBe(true);
    expect(api).toHaveBeenCalledWith("PUT", "/accounts/101/model-detection", {
      expected_version: "d".repeat(64),
      verdict_mode: "relaxed",
      degraded_model_id: "gpt-5.6-luna",
    });
    await act(async () => resolve());
    expect(start().disabled).toBe(false);
    await act(async () =>
      root.render(
        <ModelTestDialog
          key="reopen-policy"
          account={account}
          online
          close={vi.fn()}
          report={vi.fn()}
        />,
      ),
    );
    expect(mode().value).toBe("relaxed");
    expect(target().value).toBe("gpt-5.6-luna");
  });
  it.each(["Enter", "blur"])(
    "saves target on %s and preserves a rejected draft for retry",
    async (event) => {
      const original = vi.mocked(api).getMockImplementation()!;
      let rejected = true;
      vi.mocked(api).mockImplementation(async (method, path, body) => {
        if (!path.endsWith("/model-detection"))
          return original(method, path, body);
        if (method === "PUT" && rejected)
          throw new Error("检测设置已变化，请重新读取");
        return {
          version: "d".repeat(64),
          verdict_mode: "relaxed",
          degraded_model_id: "gpt-5.6-luna",
          ...(method === "PUT" ? (body as object) : {}),
        } as never;
      });
      await act(async () =>
        root.render(
          <ModelTestDialog
            account={account}
            online
            close={vi.fn()}
            report={vi.fn()}
          />,
        ),
      );
      await changeTarget("gpt-6-luna");
      expect(start().disabled).toBe(true);
      expect(
        vi.mocked(api).mock.calls.some(([method]) => method === "PUT"),
      ).toBe(false);
      await act(async () =>
        target().dispatchEvent(
          event === "Enter"
            ? new KeyboardEvent("keydown", { key: "Enter", bubbles: true })
            : new FocusEvent("focusout", { bubbles: true }),
        ),
      );
      expect(target().value).toBe("gpt-6-luna");
      expect(start().disabled).toBe(true);
      expect(container.textContent).toContain("检测设置已变化");
      rejected = false;
      await act(async () =>
        [...container.querySelectorAll<HTMLButtonElement>("button")]
          .find((button) => button.textContent === "重试")!
          .click(),
      );
      expect(start().disabled).toBe(false);
      expect(target().value).toBe("gpt-6-luna");
    },
  );
});

describe("Key model test preference", () => {
  it("prefers the saved detection model over a completed historical test", async () => {
    const original = vi.mocked(api).getMockImplementation()!;
    vi.mocked(api).mockImplementation(async (method, path, body) => {
      if (path.endsWith("/model-detection"))
        return {
          version: "d".repeat(64),
          model_override: "gpt-6-astra",
        } as never;
      if (path.endsWith("/latest"))
        return {
          id: "fixture-previous",
          status: "completed",
          requested_model: "gpt-6-luna",
          returned_models: [],
          completed_groups: 1,
          valid_groups: 1,
          duration_ms: 10,
        } as never;
      return original(method, path, body);
    });
    await act(async () =>
      root.render(
        <ModelTestDialog
          account={{ ...account, type: "apikey" }}
          online
          close={() => {}}
          report={vi.fn()}
        />,
      ),
    );
    await settle();
    expect(
      container.querySelector<HTMLSelectElement>(
        'select[aria-label="测试模型"]',
      )!.value,
    ).toBe("gpt-6-astra");
    const start = [...container.querySelectorAll("button")].find((button) =>
      button.textContent?.includes("重新测试"),
    )!;
    vi.mocked(api).mockResolvedValueOnce({
      id: "fixture-new",
      status: "completed",
      requested_model: "gpt-6-astra",
      returned_models: [],
      completed_groups: 1,
      valid_groups: 1,
      duration_ms: 10,
    } as never);
    await act(async () => start.click());
    expect(
      vi.mocked(api).mock.calls.find(([method]) => method === "POST")?.[2],
    ).toMatchObject({ model_id: "gpt-6-astra" });
  });

  it("preserves a manual model selection when the detection preference arrives late", async () => {
    const original = vi.mocked(api).getMockImplementation()!;
    let resolve!: (value: unknown) => void;
    const pending = new Promise((done) => {
      resolve = done;
    });
    vi.mocked(api).mockImplementation(async (method, path, body) =>
      path.endsWith("/model-detection")
        ? (pending as never)
        : original(method, path, body),
    );
    await act(async () =>
      root.render(
        <ModelTestDialog
          account={{ ...account, type: "apikey" }}
          online
          close={() => {}}
          report={vi.fn()}
        />,
      ),
    );
    const model = container.querySelector<HTMLSelectElement>(
      'select[aria-label="测试模型"]',
    )!;
    await act(async () => {
      model.value = "gpt-6-sol";
      model.dispatchEvent(new Event("change", { bubbles: true }));
    });
    const start = [...container.querySelectorAll("button")].find((button) =>
      button.textContent?.includes("开始测试"),
    )!;
    expect(start.disabled).toBe(true);
    await act(async () =>
      resolve({ version: "d".repeat(64), model_override: "gpt-6-astra" }),
    );
    expect(model.value).toBe("gpt-6-sol");
    expect(start.disabled).toBe(false);
  });
});

describe("manual preferences and reports", () => {
  it("keeps manual preferences apart from automatic history and saves only accepted submissions", async () => {
    const savePreference = vi.fn();
    let reject = true;
    const original = vi.mocked(api).getMockImplementation()!;
    const result = {
      id: "fixture-lm",
      status: "completed",
      requested_model: "gpt-6-sol",
      returned_models: [],
      completed_groups: 1,
      valid_groups: 1,
      attempts: 1,
      duration_ms: 10,
    };
    vi.mocked(api).mockImplementation(async (method, path, body) => {
      if (path.endsWith("/latest"))
        return { ...result, automatic: true, planned_groups: 3 } as never;
      if (method === "POST" && path.endsWith("/model-tests")) {
        if (reject) throw new Error("fixture rejected");
        return result as never;
      }
      return original(method, path, body);
    });
    const props = {
      account,
      online: true,
      close: vi.fn(),
      report: vi.fn(),
      preference: { sample_count: 1 as const },
      savePreference,
    };
    await act(async () => root.render(<ModelTestDialog {...props} />));
    await settle();
    expect(savePreference).not.toHaveBeenCalled();
    const count = container.querySelector<HTMLSelectElement>(
      'select[aria-label="采样组数"]',
    )!;
    expect(count.value).toBe("1");
    await act(async () => {
      count.value = "3";
      count.dispatchEvent(new Event("change", { bubbles: true }));
      container
        .querySelector<HTMLInputElement>(".lm-probe-option input")!
        .click();
    });
    const submit = [...container.querySelectorAll("footer button")].find((b) =>
      b.textContent?.includes("重新测试"),
    ) as HTMLButtonElement;
    await act(async () => submit.click());
    expect(savePreference).not.toHaveBeenCalled();
    reject = false;
    await act(async () => submit.click());
    expect(savePreference).toHaveBeenCalledWith({ sample_count: 3 });
    const sent = vi
      .mocked(api)
      .mock.calls.filter(
        ([method, path]) => method === "POST" && path.endsWith("/model-tests"),
      )
      .at(-1)?.[2];
    expect(sent).toMatchObject({
      sample_count: 3,
      tokenizer_probe: true,
      concurrency: 1,
    });
    expect(sent).not.toHaveProperty("engine");
    await act(async () =>
      root.render(
        <ModelTestDialog
          key="reopen"
          {...props}
          preference={{ sample_count: 3 }}
        />,
      ),
    );
    await settle();
    expect(
      container.querySelector<HTMLInputElement>(".lm-probe-option input")!
        .checked,
    ).toBe(false);
  });
  it("shows only five candidates with three decimal scores and missing confidence", async () => {
    const original = vi.mocked(api).getMockImplementation()!;
    const names = [
      "gpt-6-astra/6.1-sol",
      "claude-opus-5",
      "gpt-6-sol",
      "grok-4",
      "deepseek-v4",
      "qwen-3",
    ];
    vi.mocked(api).mockImplementation(async (method, path, body) =>
      path.endsWith("/latest")
        ? ({
            id: "fixture-lm",
            status: "completed",
            requested_model: "gpt-6-sol",
            returned_models: [],
            planned_groups: 1,
            completed_groups: 1,
            valid_groups: 1,
            attempts: 1,
            duration_ms: 10,
            report: {
              decision: "partial",
              prediction_name: names[0],
              merged_class: true,
              probability: null,
              used_outputs: 1,
              results: names.map((name, i) => ({
                model: name,
                display_name: name,
                score: i === 1 ? null : 2.83452 - i * 0.1,
                probability: i === 2 ? 0.123456 : null,
              })),
            },
          } as never)
        : original(method, path, body),
    );
    await act(async () =>
      root.render(
        <ModelTestDialog
          account={account}
          online
          close={vi.fn()}
          report={vi.fn()}
        />,
      ),
    );
    await settle();
    expect(
      container.querySelectorAll('.lm-candidates [role="row"]'),
    ).toHaveLength(6);
    expect(container.textContent).toContain("初步判断");
    expect(container.textContent).toContain("合并类别，无法区分");
    expect(container.textContent).toContain("2.835");
    expect(container.textContent).not.toContain("0.0%");
    expect(container.textContent).toContain("12.35%");
    expect(container.querySelector(".lm-expand")).toBeNull();
    expect(container.textContent).not.toContain("qwen-3");
  });

  const facts = () =>
    Object.fromEntries(
      [...container.querySelectorAll(".lm-fingerprint-result dl > div")].map(
        (row) => [...row.children].map((cell) => cell.textContent),
      ),
    );
  async function openLatest(latest: object) {
    const original = vi.mocked(api).getMockImplementation()!;
    vi.mocked(api).mockImplementation(async (method, path, body) =>
      path.endsWith("/latest")
        ? (latest as never)
        : original(method, path, body),
    );
    await act(async () =>
      root.render(
        <ModelTestDialog
          account={account}
          online
          close={vi.fn()}
          report={vi.fn()}
        />,
      ),
    );
    await settle();
  }
  const finished = {
    id: "fixture-lm",
    status: "completed",
    requested_model: "gpt-6-sol",
    forwarded_model: "gpt-6-sol",
    returned_models: ["gpt-6-sol"],
    planned_groups: 3,
    completed_groups: 3,
    valid_groups: 3,
    attempts: 3,
    duration_ms: 12300,
  };

  it("gives a compatible-mode bank's verdict and details like any other, marked", async () => {
    await openLatest({
      ...finished,
      classification: {
        outcome: "degraded",
        basis: "sample_family",
        group_indexes: [2],
      },
      report: {
        decision: "scored",
        prediction: "gpt-6-sol",
        prediction_name: "GPT-6 Sol",
        probability: 0.81,
        used_outputs: 3,
      },
      bank_version: {
        revision: "c".repeat(40),
        compat: { exact: false, sdk: "0.4.0", upstream_sdk: "0.5.0" },
      },
      groups: [
        {
          index: 1,
          status: "completed",
          expected: 320,
          attempts: 2,
          duration_ms: 7000,
          report: {
            decision: "partial",
            prediction_name: "GPT-6 Sol",
            probability: 0.5,
            diagnostics: [{ parsed_numbers: 318, minimum_numbers: 150 }],
          },
        },
        {
          index: 2,
          status: "failed",
          attempts: 1,
          error: "上游连接中断",
          uncertain: true,
        },
      ],
    });
    expect(facts()).toMatchObject({
      结论: "判定降智兼容模式",
      采样: "3 / 3 组有效",
      判定模式: "严格模式",
      判定依据: "第 2 组跨家族",
      预测模型: "GPT-6 Sol",
      置信度: "81.00%",
      耗时: "12.3s",
    });
    const [scored, failed] = container.querySelectorAll<HTMLDetailsElement>(
      ".model-test-groups details",
    );
    expect(scored.open).toBe(false);
    for (const text of [
      "评分状态初步排名",
      "有效整数318 / 至少 150",
      "目标整数320",
      "已派发2 次",
      "50.00%",
      "7.0s",
    ])
      expect(scored.textContent).toContain(text);
    expect(failed.open).toBe(true);
    expect(failed.textContent).toContain("上游连接中断");
    expect(failed.textContent).toContain("上游结果未知，未自动重放。");
    expect(
      container.querySelector(".fingerprint-status")!.textContent,
    ).toContain("本轮使用ccccccc · 兼容模式");
  });

  it.each([
    [true, "无法确定"],
    [false, "无法判定"],
  ])(
    "tells a merged class (%s) from a result that decides nothing, with the reason",
    async (merged_class, verdict) => {
      await openLatest({
        ...finished,
        classification: { outcome: "unavailable", reason: "保留原状态" },
        report: { decision: "scored", used_outputs: 3, merged_class },
      });
      expect(facts()).toMatchObject({ 结论: verdict, 原因: "保留原状态" });
    },
  );

  it("opens a record of the removed engine without naming it", async () => {
    await openLatest({
      ...finished,
      engine: "modeltrace",
      planned_groups: undefined,
      completed_groups: 1,
      valid_groups: 1,
      completion_reason: "automatic_degradation",
      automatic_disposition: {
        basis: "first_group",
        marked: true,
        schedule_verified: true,
      },
      report: {
        prediction_name: "gpt-6-luna",
        probability: 0.9,
        used_outputs: 1,
      },
      bank_version: { revision: "d".repeat(40), analyzer_version: 1 },
    });
    expect(facts()).toMatchObject({
      结论: "判定降智",
      采样: "1 / 3 组有效样本不足，置信度低",
      判定依据: "首组",
      预测模型: "gpt-6-luna",
      置信度: "90.00%",
    });
    expect(container.textContent).toContain("标记已保存 · 停调度已确认");
    expect(container.textContent).not.toMatch(/model ?trace/i);
  });
});

describe("additional API Key platforms", () => {
  it.each(["anthropic", "grok", "deepseek"])(
    "offers no detection engine and exposes safe retry for %s",
    async (platform) => {
      const latest = {
        id: "fixture-retry",
        account_id: account.id,
        status: "completed",
        requested_model: "gpt-6-sol",
        forwarded_model: "gpt-6-sol",
        returned_models: [],
        planned_groups: 3,
        completed_groups: 2,
        valid_groups: 2,
        attempts: 5,
        duration_ms: 10,
        can_retry: true,
      };
      const original = vi.mocked(api).getMockImplementation()!;
      vi.mocked(api).mockImplementation(async (method, path, body) => {
        if (path.endsWith("/latest")) return latest as never;
        if (path.endsWith("/model-detection"))
          return { version: "d".repeat(64), model_id: "gpt-6-sol" } as never;
        if (path.endsWith("/retry"))
          return { ...latest, can_retry: false } as never;
        return original(method, path, body);
      });
      await act(async () =>
        root.render(
          <ModelTestDialog
            account={{ ...account, platform, type: "apikey" }}
            online
            close={vi.fn()}
            report={vi.fn()}
          />,
        ),
      );
      await settle();
      expect(container.querySelector('[aria-label="检测源"]')).toBeNull();
      const retry = [
        ...container.querySelectorAll<HTMLButtonElement>("footer button"),
      ].find((b) => b.textContent?.includes("重试失败组"))!;
      expect(retry.disabled).toBe(false);
      await act(async () => retry.click());
      expect(api).toHaveBeenCalledWith(
        "POST",
        "/model-tests/fixture-retry/retry",
        expect.objectContaining({ request_id: expect.any(String) }),
      );
    },
  );
});

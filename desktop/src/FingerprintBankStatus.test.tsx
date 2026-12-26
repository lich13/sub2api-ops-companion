// @vitest-environment jsdom
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import FingerprintBankStatus from "./FingerprintBankStatus";
import { api } from "./bridge";

vi.mock("./bridge", () => ({ api: vi.fn() }));

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });

const path = "/lm-detector/fingerprint-bank";
const exact = { exact: true, sdk: "0.4.0", upstream_sdk: "0.4.0" };
const bank = (overrides: Record<string, unknown> = {}) => ({
  version: {
    revision: "current-revision-1234",
    sha256: "current-sha256",
    analyzer_version: "lmfpd-0.4.0",
    compat: exact,
  },
  source: "bundled",
  status: "idle",
  checked_at: null,
  synced_at: null,
  result: null,
  error: "",
  models: [
    { id: "gpt-6-sol", name: "GPT-6 Sol" },
    { id: "gpt-6-astra", name: "GPT-6 Astra / GPT-6.1 Sol" },
  ],
  ...overrides,
});
const remote = (overrides: Record<string, unknown> = {}) =>
  bank({
    version: { ...bank().version, revision: "updated-revision-9999" },
    source: "remote",
    checked_at: "2026-10-06T01:00:00Z",
    synced_at: "2026-10-05T01:00:00Z",
    result: "up-to-date",
    ...overrides,
  });

let container: HTMLDivElement;
let root: Root;

beforeEach(() => {
  vi.resetAllMocks();
  container = document.createElement("div");
  document.body.append(container);
  root = createRoot(container);
});

afterEach(async () => {
  await act(async () => root.unmount());
  container.remove();
  vi.useRealTimers();
});

const facts = () =>
  Object.fromEntries(
    [...container.querySelectorAll("dt")].map((term) => [
      term.textContent,
      term.nextElementSibling?.textContent,
    ]),
  );
const button = (label: string) =>
  [...container.querySelectorAll("button")].find(
    (node) => node.textContent === label,
  )!;

describe("fingerprint bank status", () => {
  it("shows the bundled bank, its models and the version a task used", async () => {
    vi.mocked(api).mockResolvedValue(bank() as never);
    const onModels = vi.fn();
    await act(async () =>
      root.render(
        <FingerprintBankStatus
          online
          taskVersion={{
            revision: "task-revision-5678",
            compat: { ...exact, exact: false },
          }}
          onModels={onModels}
        />,
      ),
    );
    expect(container.querySelector("strong")!.textContent).toBe(
      "LM Detector 指纹库",
    );
    expect(facts()).toEqual({
      来源: "内置",
      版本: "current",
      检查时间: "—",
      更新结果: "—",
      更新时间: "—",
      评分算法: "与上游一致",
      本轮使用: "task-re · 兼容模式",
    });
    expect(
      [...container.querySelectorAll<HTMLElement>("[title]")].map((node) => [
        node.title,
        node.textContent,
      ]),
    ).toEqual([
      ["gpt-6-sol", "GPT-6 Sol"],
      ["gpt-6-astra", "GPT-6 Astra / GPT-6.1 Sol"],
    ]);
    expect(onModels).toHaveBeenCalledWith(bank().models);
    expect(vi.mocked(api).mock.calls).toEqual([["GET", path]]);
  });

  it("explains compatible mode", async () => {
    vi.mocked(api).mockResolvedValue(
      remote({
        version: { ...bank().version, compat: { exact: false, sdk: "0.4.0" } },
      }) as never,
    );
    await act(async () => root.render(<FingerprintBankStatus online />));
    expect(facts()["评分算法"]).toBe(
      "兼容模式 · 上游 SDK 未知，本版 SDK 0.4.0",
    );
    expect(container.textContent).toContain(
      "上游为这份指纹数据评分所用的算法文件或 SDK 版本与本版不同，或版本无从确认；本版仍可读取并评分：检测与报告照常，结果标注“兼容模式”，自动处置暂停；升级服务端后恢复。",
    );
  });

  it("restores the bundled bank only where a downloaded one is in use", async () => {
    vi.mocked(api).mockResolvedValueOnce(remote() as never);
    await act(async () => root.render(<FingerprintBankStatus online />));
    expect(facts()).toMatchObject({
      来源: "已更新",
      版本: "updated",
      检查时间: "10-06 09:00:00",
      更新结果: "已是最新",
      更新时间: "10-05 09:00:00",
    });
    expect(button("恢复内置").disabled).toBe(false);
    vi.mocked(api).mockRejectedValueOnce(new Error("指纹库正在更新"));
    await act(async () => button("恢复内置").click());
    expect(container.querySelector('[role="alert"]')!.textContent).toBe(
      "指纹库正在更新",
    );
    expect(facts()["来源"]).toBe("已更新");
    vi.mocked(api).mockResolvedValueOnce(bank() as never);
    await act(async () => button("恢复内置").click());
    expect(vi.mocked(api).mock.calls.at(-1)).toEqual([
      "POST",
      `${path}/restore`,
      {},
    ]);
    expect(facts()).toMatchObject({ 来源: "内置", 更新结果: "—" });
    expect(container.querySelector('[role="alert"]')).toBeNull();
    expect(button("恢复内置").disabled).toBe(true);
    expect(button("一键更新").disabled).toBe(false);
  });

  it("follows an update to its end and shows why one failed apart from the result", async () => {
    vi.useFakeTimers();
    vi.mocked(api)
      .mockResolvedValueOnce(remote() as never)
      .mockResolvedValueOnce(remote({ status: "syncing" }) as never)
      .mockResolvedValueOnce(remote({ status: "syncing" }) as never)
      .mockResolvedValueOnce(
        remote({ result: "failed", error: "指纹库连接失败" }) as never,
      );
    await act(async () => root.render(<FingerprintBankStatus online />));
    await act(async () => button("一键更新").click());
    expect(facts()["更新结果"]).toBe("检查中");
    expect(button("一键更新").disabled).toBe(true);
    expect(button("恢复内置").disabled).toBe(true);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(2000);
    });
    expect(facts()["更新结果"]).toBe("检查失败");
    expect(container.querySelector('[role="alert"]')!.textContent).toBe(
      "指纹库连接失败",
    );
    expect(button("一键更新").disabled).toBe(false);
    expect(vi.mocked(api).mock.calls).toEqual([
      ["GET", path],
      ["POST", `${path}/sync`, {}],
      ["GET", path],
      ["GET", path],
    ]);
  });
});

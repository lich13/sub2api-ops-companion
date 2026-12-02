// @vitest-environment jsdom
import { act } from "react";
import { createRoot } from "react-dom/client";
import { describe, expect, it, vi } from "vitest";
import { errorMessage } from "./bridgeError";
import AccountStatus, { remainingRestriction } from "./AccountStatus";
import { ProxyQualityReport } from "./ProxyDialogs";
import { resolvedUsageWindows, type Account, type UsageWindow } from "./types";

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });

const baseAccount = (overrides: Partial<Account> = {}): Account => ({
  id: 17,
  name: "Fixture account",
  priority: 50,
  platform: "openai",
  type: "oauth",
  status: "active",
  schedulable: false,
  available: false,
  group_ids: [],
  blockers: [
    {
      code: "rate_limit_reset_at",
      label: "上游限流",
      until: "2026-10-16T00:05:00.000Z",
    },
  ],
  recoverable: false,
  version: "fixture-version",
  operation_versions: {},
  last_success_at: null,
  last_error_at: "2026-10-16T00:00:00.000Z",
  last_error_id: 71,
  last_error_code: "rate_limit_exceeded",
  last_error_status: 429,
  error_message: "Fixture upstream rate limit",
  success_after_error: false,
  ...overrides,
});

describe("W1/W2 regressions", () => {
  it("extracts readable text from plain BridgeFailure objects instead of [object Object]", () => {
    expect(
      errorMessage({
        kind: "api",
        status: 502,
        message: "上游网关异常",
        code: "bad_gateway",
      }),
    ).toBe("上游网关异常");
    expect(errorMessage(new Error("Error: 连接超时"))).toBe("连接超时");
    expect(errorMessage("Error: 请求失败")).toBe("请求失败");
  });

  it("resolves usage windows from usage.windows first, then legacy usage_windows, then []", () => {
    const nested: UsageWindow[] = [
      {
        key: "codex_5h",
        label: "5h",
        status: "known",
        source: "live",
        used_percent: 42,
        reset_at: null,
        observed_at: null,
      },
    ];
    const legacy: UsageWindow[] = [
      {
        key: "codex_7d",
        label: "7d",
        status: "known",
        source: "live",
        used_percent: 18,
        reset_at: null,
        observed_at: null,
      },
    ];
    expect(
      resolvedUsageWindows(
        baseAccount({
          usage: {
            branch: "openai_oauth",
            today: null,
            actions: [],
            windows: nested,
            reset_credits: null,
          },
          usage_windows: legacy,
        }),
      ),
    ).toEqual(nested);
    expect(
      resolvedUsageWindows(
        baseAccount({ usage: undefined, usage_windows: legacy }),
      ),
    ).toEqual(legacy);
    expect(
      resolvedUsageWindows(
        baseAccount({ usage: undefined, usage_windows: undefined }),
      ),
    ).toEqual([]);
  });

  it("shows waiting refresh wording once a restriction deadline passes", () => {
    const deadline = "2026-10-16T00:00:00.000Z";
    expect(remainingRestriction(deadline, Date.parse(deadline) + 1000)).toBe(
      "等待状态刷新",
    );
  });

  it("toggles inline status reason on touch-friendly help button click", async () => {
    vi.useFakeTimers();
    vi.setSystemTime(Date.parse("2026-10-16T00:00:00.000Z"));
    const host = document.createElement("div");
    const root = createRoot(host);
    try {
      await act(async () =>
        root.render(<AccountStatus account={baseAccount()} />),
      );
      const help = host.querySelector<HTMLButtonElement>(
        ".account-status-help",
      );
      expect(help).not.toBeNull();
      expect(help?.getAttribute("aria-expanded")).toBe("false");
      expect(host.querySelector(".account-status-reason")).toBeNull();

      await act(async () => help!.click());
      expect(help?.getAttribute("aria-expanded")).toBe("true");
      const reason = host.querySelector(".account-status-reason");
      expect(reason?.textContent).toContain("Fixture upstream rate limit");

      await act(async () => help!.click());
      expect(help?.getAttribute("aria-expanded")).toBe("false");
      expect(host.querySelector(".account-status-reason")).toBeNull();
    } finally {
      await act(async () => root.unmount());
      vi.useRealTimers();
    }
  });

  it("maps fail quality item status to bad class instead of unstyled fail", async () => {
    const host = document.createElement("div");
    const root = createRoot(host);
    document.body.append(host);
    try {
      await act(async () =>
        root.render(
          <ProxyQualityReport
            name="fixture"
            close={() => {}}
            result={{
              score: 0,
              grade: "F",
              summary: "fail",
              exit_ip: "",
              country: "",
              base_latency_ms: null,
              items: [
                {
                  target: "https://example.invalid",
                  status: "fail",
                  http_status: 403,
                  latency_ms: 12,
                  message: "blocked",
                },
              ],
            }}
          />,
        ),
      );
      const badge = document.body.querySelector(".proxy-badge");
      expect(badge?.classList.contains("bad")).toBe(true);
      expect(badge?.classList.contains("fail")).toBe(false);
    } finally {
      await act(async () => root.unmount());
      host.remove();
    }
  });
});

// @vitest-environment jsdom
import { beforeEach, expect, it, vi } from "vitest";
import { api as request } from "../../bridge";
import { BridgeError } from "../../bridgeError";
import SettlementCenter from "../SettlementCenter";
import {
  resetSettlementPreview,
  settlementPreview,
} from "../settlementPreview";
import { click, flush, renderRoot } from "../test-utils";

vi.mock("../../bridge", () => ({ api: vi.fn(), preview: true }));

const bridge = vi.mocked(request);
const dom = renderRoot();
const notify = vi.fn();

const send = (method: string, path: string, body = {}) =>
  settlementPreview(method, `/settlement${path}`, body);
const card = () =>
  dom.host!.querySelector<HTMLElement>('article[aria-label="Codex 团队"]');
const dialog = () => dom.host!.querySelector<HTMLElement>('[role="dialog"]');
function press(root: HTMLElement | null, label: string) {
  const found = [...(root?.querySelectorAll("button") ?? [])].find(
    (node) => node.textContent?.trim() === label,
  );
  if (!found) throw new Error(`no button ${label}`);
  return click(found);
}

beforeEach(async () => {
  resetSettlementPreview();
  // The group's open period is settled, so it waits for a renewal.
  const preview = send("POST", "/previews", { ids: [203, 204] }) as {
    id: string;
  };
  send("POST", "/settlements", { preview_id: preview.id });
  notify.mockClear();
  bridge.mockReset();
  bridge.mockImplementation(async (method, path, body) =>
    settlementPreview(method, path, (body ?? {}) as Record<string, unknown>),
  );
  await dom.render(
    <SettlementCenter online active back={() => {}} notify={notify} />,
  );
  await flush();
});

it("renews a settled group from its card", async () => {
  expect(card()?.textContent).toContain("已结算／待续费");
  await press(card(), "整组续费");
  await press(dialog(), "确认整组续费");
  await flush();
  expect(dialog()).toBeNull();
  expect(notify).toHaveBeenCalledWith("账号组已续费");
  expect(card()?.textContent).toContain("当期总成本");
});

it("gives way to the confirmation of a void and shows a refused one on the page", async () => {
  await press(card(), "管理账号组");
  await press(dialog(), "整组作废");
  expect(dom.host!.querySelectorAll('[role="dialog"]')).toHaveLength(1);
  expect(dialog()?.textContent).toContain("作废「Codex 团队 · ");
  const answer = bridge.getMockImplementation()!;
  bridge.mockImplementation(async (method, path, body) => {
    if (path.endsWith("/void"))
      throw new BridgeError({
        code: "conflict",
        status: 409,
        message: "账号组结算已变化，请刷新",
      });
    return answer(method, path, body);
  });
  await press(dialog(), "确认");
  await flush();
  expect(dialog()).toBeNull();
  expect(dom.host!.querySelector('[role="alert"]')?.textContent).toContain(
    "账号组结算已变化，请刷新",
  );
  expect(notify).toHaveBeenCalledWith("账号组结算已变化，请刷新");
});

it("archives a settled group and frees its accounts", async () => {
  await press(card(), "管理账号组");
  await press(dialog(), "归档");
  expect(dialog()?.textContent).toContain(
    "Codex 团队 1 号、Codex 团队 2 号 将恢复为待配置",
  );
  await press(dialog(), "确认");
  await flush();
  expect(dialog()).toBeNull();
  expect(card()).toBeNull();
});

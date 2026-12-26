// @vitest-environment jsdom
import { beforeEach, expect, it, vi } from "vitest";
import { api as request } from "../../bridge";
import { buttonIn } from "../accounts/testContext";
import { pickCsvFile } from "../files";
import SettlementCenter from "../SettlementCenter";
import {
  resetSettlementPreview,
  settlementPreview,
} from "../settlementPreview";
import { advance, click, renderRoot } from "../test-utils";

vi.mock("../../bridge", () => ({ api: vi.fn(), preview: true }));
vi.mock("../files", async (original) => ({
  ...(await original<typeof import("../files")>()),
  pickCsvFile: vi.fn(async () => ({ name: "usage.csv", content: "a,b\n" })),
}));

const dom = renderRoot();
const notify = vi.fn();
const card = () =>
  dom.host!.querySelector<HTMLElement>('article[aria-label="Codex 团队"]')!;
const dialogs = () => [
  ...dom.host!.querySelectorAll<HTMLElement>('[role="dialog"]'),
];
/** The sheet on top. */
const dialog = () => dialogs().at(-1)!;

beforeEach(async () => {
  vi.useFakeTimers();
  resetSettlementPreview();
  notify.mockClear();
  vi.mocked(request).mockImplementation(async (method, path, body) =>
    settlementPreview(method, path, (body ?? {}) as Record<string, unknown>),
  );
  await dom.render(
    <SettlementCenter online active back={() => {}} notify={notify} />,
  );
  await advance(0);
});

it("settles a whole group on its bill; the review outlasts the poll that follows", async () => {
  await click(buttonIn(card(), "整组结算"));
  await advance(0);
  await click(dialog().querySelector("summary")!);
  await click(buttonIn(dialog(), "选择文件"));
  await advance(0);
  expect(pickCsvFile).toHaveBeenCalled();
  await click(buttonIn(dialog(), "确认分摊依据"));
  await advance(0);
  expect(dialog().textContent).toContain("已设账单依据");
  await click(buttonIn(dialog(), "确认结算"));
  expect(dialogs()).toHaveLength(2);

  await advance(10_000);
  expect(dialogs()).toHaveLength(2);
  await click(buttonIn(dialog(), "确认出单"));
  await advance(0);
  expect(dialogs()).toEqual([]);
  expect(notify).toHaveBeenLastCalledWith("已保存");
  expect(card().textContent).toContain("待续费");
  expect(buttonIn(card(), "整组续费")).toBeTruthy();
});

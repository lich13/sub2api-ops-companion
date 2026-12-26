import type { Page } from "@playwright/test";
import { expect, test, type DemoServer } from "./demo.fixture";

async function loginAsAdmin(page: Page, demo: DemoServer, theme: "light" | "dark" = "light") {
  await page.goto(`${demo.origin}/settlement/sso/start?token=demo-1&user_id=1&theme=${theme}`);
  await expect(page.getByRole("heading", { name: "结算中心" })).toBeVisible();
  await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
}

async function assertNoHorizontalOverflow(page: Page) {
  const dimensions = await page.evaluate(() => ({
    viewport: window.innerWidth,
    document: document.documentElement.scrollWidth,
    body: document.body.scrollWidth,
    shells: [...document.querySelectorAll<HTMLElement>(".table-shell")]
      .filter((el) => el.clientWidth > 0)
      .map((el) => ({ client: el.clientWidth, scroll: el.scrollWidth })),
    dialogs: [...document.querySelectorAll<HTMLElement>("dialog[open]")]
      .filter((el) => el.clientWidth > 0)
      .map((el) => ({ client: el.clientWidth, scroll: el.scrollWidth })),
  }));
  expect(dimensions.document, "document should fit the viewport").toBeLessThanOrEqual(dimensions.viewport);
  expect(dimensions.body, "body should fit the viewport").toBeLessThanOrEqual(dimensions.viewport);
  for (const shell of dimensions.shells) {
    expect(shell.scroll, "table-shell should not scroll horizontally").toBeLessThanOrEqual(shell.client + 1);
  }
  for (const dialog of dimensions.dialogs) {
    expect(dialog.scroll, "open dialog should not scroll horizontally").toBeLessThanOrEqual(dialog.client + 1);
  }
}

test("admin can reach settlement controls at desktop and narrow widths in both themes", async ({ page, demo }) => {
  const variants = [
    { width: 1440, height: 900, theme: "light" as const },
    { width: 1440, height: 900, theme: "dark" as const },
    { width: 768, height: 900, theme: "light" as const },
    { width: 768, height: 900, theme: "dark" as const },
    { width: 390, height: 844, theme: "light" as const },
    { width: 390, height: 844, theme: "dark" as const },
    { width: 375, height: 667, theme: "light" as const },
    { width: 375, height: 667, theme: "dark" as const },
    { width: 360, height: 640, theme: "light" as const },
    { width: 360, height: 640, theme: "dark" as const },
  ];

  for (const variant of variants) {
    await page.setViewportSize({ width: variant.width, height: variant.height });
    await loginAsAdmin(page, demo, variant.theme);

    const versionBadge = page.locator(".topbar .app-version");
    await expect(versionBadge).toBeVisible();
    await expect(versionBadge).toHaveText(/^v\d+\.\d+\.\d+$/);
    const headingBox = await page.getByRole("heading", { name: "结算中心" }).boundingBox();
    const versionBox = await versionBadge.boundingBox();
    const brandBox = await page.locator(".topbar .brand").boundingBox();
    const rightBox = await page.locator(".topbar .header-right").boundingBox();
    expect(headingBox).not.toBeNull();
    expect(versionBox).not.toBeNull();
    expect(brandBox).not.toBeNull();
    expect(rightBox).not.toBeNull();
    expect(versionBox!.height).toBeLessThanOrEqual(20);
    expect(Math.abs((versionBox!.y + versionBox!.height / 2) - (headingBox!.y + headingBox!.height / 2))).toBeLessThanOrEqual(6);
    expect(brandBox!.x + brandBox!.width).toBeLessThanOrEqual(rightBox!.x);

    const navigation = page.getByRole("navigation", { name: "结算导航" });
    await expect(navigation.getByRole("button", { name: "账号成本" })).toBeVisible();
    await expect(navigation.getByRole("button", { name: "我的账单" })).toBeVisible();
    await expect(navigation.getByRole("button", { name: "管理" })).toBeVisible();

    const accountRow = page.locator(".accounts-table tbody tr").filter({ hasText: "OpenAI Plus" });
    const settle = accountRow.getByRole("button", { name: "结算", exact: true });
    await expect(settle).toBeVisible();
    const bounds = await settle.boundingBox();
    expect(bounds).not.toBeNull();
    expect(bounds!.x).toBeGreaterThanOrEqual(0);
    expect(bounds!.x + bounds!.width).toBeLessThanOrEqual(variant.width);

    const grokRow = page.locator(".accounts-table tbody tr").filter({ hasText: "Grok Super" });
    const confirmBox = await grokRow.getByRole("button", { name: "确认起点", exact: true }).boundingBox();
    const editBox = await grokRow.getByRole("button", { name: "修改成本" }).boundingBox();
    const renewBox = await grokRow.getByRole("button", { name: "结算", exact: true }).boundingBox();
    const detailBox = await grokRow.getByRole("button", { name: /周期明细/ }).boundingBox();
    const rowActionsBox = await grokRow.locator(".action-cell .row-actions").boundingBox();
    expect(confirmBox).not.toBeNull();
    expect(editBox).not.toBeNull();
    expect(renewBox).not.toBeNull();
    expect(detailBox).not.toBeNull();
    expect(rowActionsBox).not.toBeNull();
    expect(Math.abs(confirmBox!.y - editBox!.y)).toBeLessThanOrEqual(4);
    expect(confirmBox!.x + confirmBox!.width).toBeLessThanOrEqual(editBox!.x + 1);
    expect(renewBox!.x + renewBox!.width).toBeLessThanOrEqual(variant.width);
    expect(detailBox!.x + detailBox!.width).toBeLessThanOrEqual(variant.width);
    expect(rowActionsBox!.height).toBeLessThanOrEqual(80);
    await assertNoHorizontalOverflow(page);
  }

  await page.route("**/settlement/api/v1/bootstrap", async (route) => {
    const response = await route.fetch();
    const json = await response.json();
    await route.fulfill({
      response,
      json: {
        ...json,
        me: {
          ...json.me,
          name: "组织运营结算中心超长管理员名称验证_admin_super_long_identifier@example.invalid",
        },
      },
    });
  });

  for (const width of [768, 761, 361]) {
    await page.setViewportSize({ width, height: 900 });
    await loginAsAdmin(page, demo, "light");
    await expect(page.locator(".topbar .identity-name")).toBeVisible();
    const brandBox = await page.locator(".topbar .brand").boundingBox();
    const rightBox = await page.locator(".topbar .header-right").boundingBox();
    expect(brandBox).not.toBeNull();
    expect(rightBox).not.toBeNull();
    expect(brandBox!.x + brandBox!.width).toBeLessThanOrEqual(rightBox!.x);
    if (width >= 761) {
      const badgeBox = await page.locator(".topbar .identity small").boundingBox();
      expect(badgeBox).not.toBeNull();
      expect(badgeBox!.height).toBeLessThanOrEqual(24);
    }
    await assertNoHorizontalOverflow(page);
  }
  await page.unroute("**/settlement/api/v1/bootstrap");
});

test("admin settles an account cycle and voids the resulting settlement", async ({ page, demo }) => {
  await loginAsAdmin(page, demo);

  const accountRow = page.locator(".accounts-table tbody tr").filter({ hasText: "OpenAI Plus" });
  await accountRow.getByRole("button", { name: "结算", exact: true }).click();

  let dialog = page.getByRole("dialog");
  await expect(dialog.getByRole("heading", { name: /结算预览/ })).toBeVisible();
  const settle = dialog.getByRole("button", { name: "确认结算", exact: true });
  await expect(settle).toBeEnabled();
  await settle.click();
  await expect(dialog).toHaveCount(0);

  await page.getByRole("navigation", { name: "结算导航" }).getByRole("button", { name: "管理" }).click();
  await page.getByRole("button", { name: "全部订单", exact: true }).click();
  const rawSummary = page.locator(".raw-orders > summary");
  const rawChevron = page.locator(".raw-orders > summary > svg");
  await expect(rawChevron).toBeVisible();
  const rawSummaryBox = await rawSummary.boundingBox();
  const rawChevronBox = await rawChevron.boundingBox();
  expect(rawSummaryBox).not.toBeNull();
  expect(rawChevronBox).not.toBeNull();
  expect(rawChevronBox!.x).toBeGreaterThan(rawSummaryBox!.x + rawSummaryBox!.width - 36);
  await page.getByRole("button", { name: "操作记录", exact: true }).click();
  await expect(page.locator(".audit-list details > summary > svg").first()).toBeVisible();
  await page.getByRole("button", { name: "周期", exact: true }).click();
  let cycleRow = page.locator(".history-table tbody tr").filter({ hasText: "OpenAI Plus" });
  await expect(cycleRow).toContainText("已结算");
  await cycleRow.getByRole("button", { name: "作废", exact: true }).click();

  dialog = page.getByRole("dialog");
  await expect(dialog).toContainText(/作废.*本次结算/);
  await dialog.getByRole("button", { name: "确认", exact: true }).click();
  await expect(dialog).toHaveCount(0);

  cycleRow = page.locator(".history-table tbody tr").filter({ hasText: "OpenAI Plus" });
  await expect(cycleRow.getByRole("button", { name: "结算", exact: true })).toBeVisible();
});

test("admin records a note when settling a netting balance", async ({ page, demo }) => {
  await loginAsAdmin(page, demo);
  await page.getByRole("navigation", { name: "结算导航" }).getByRole("button", { name: "我的账单" }).click();

  const pendingBalance = page.locator(".netting-bill").filter({ hasText: "净应付" }).first();
  await expect(pendingBalance.getByRole("button", { name: "确认转账", exact: true })).toBeVisible();
  await pendingBalance.getByRole("button", { name: "确认转账", exact: true }).click();

  const note = "browser-e2e-netting-note";
  let dialog = page.getByRole("dialog");
  await dialog.getByLabel("备注（选填）").fill(note);
  await dialog.getByRole("button", { name: "确认", exact: true }).click();
  await expect(dialog).toHaveCount(0);

  const settledBalance = page.locator(".netting-bill").filter({ hasText: "转账结清" }).first();
  await expect(settledBalance).toBeVisible();
  await settledBalance.getByRole("button", { name: /明细/ }).click();
  dialog = page.getByRole("dialog");
  await expect(dialog.getByRole("heading", { name: "对冲明细" })).toBeVisible();
  await expect(dialog).toContainText(`备注：${note}`);
});

test("failed account deletion can be retried successfully from the management view", async ({ page, demo }) => {
  await loginAsAdmin(page, demo);

  const accountRow = page.locator(".accounts-table tbody tr").filter({ hasText: "OpenAI Plus" });
  await accountRow.getByRole("button", { name: "结算", exact: true }).click();
  const dialog = page.getByRole("dialog");
  await expect(dialog.getByRole("heading", { name: /结算预览/ })).toBeVisible();
  await dialog.getByLabel("出单后删除账号").check();
  await expect(dialog.locator(".deletion-targets")).toHaveCount(0);
  await expect(dialog.getByLabel(/确认删除以上/)).toHaveCount(0);
  await dialog.getByRole("button", { name: "确认结算", exact: true }).click();
  await expect(dialog).toHaveCount(0);

  await page.getByRole("navigation", { name: "结算导航" }).getByRole("button", { name: "管理" }).click();
  await page.getByRole("button", { name: "账号删除", exact: true }).click();
  const deletionRow = page.locator(".deletion-row").filter({ hasText: "OpenAI Plus" });
  await expect(deletionRow).toContainText("删除未完成", { timeout: 45_000 });
  await deletionRow.getByRole("button", { name: "重试删除", exact: true }).click();

  await expect(page.getByRole("dialog")).toHaveCount(0);
  await expect(page.getByText("暂无待处理删除", { exact: true })).toBeVisible({ timeout: 45_000 });
});

test("admin creates and reconfigures an account group without retired first-period prompts", async ({ page, demo }) => {
  await loginAsAdmin(page, demo);

  await page.getByRole("button", { name: "新建账号组", exact: true }).click();
  let dialog = page.getByRole("dialog");
  await expect(dialog.getByRole("heading", { name: "新建账号组" })).toBeVisible();
  const groupName = "E2E_供应商账号组_OpenAI_Claude_共享额度池_超长名称校验";
  await dialog.getByLabel("账号组名称").fill(groupName);
  await dialog.getByLabel("本期准确总成本（元）").fill("18.00");
  await dialog.getByRole("button", { name: "全选", exact: true }).click();
  await dialog.getByRole("button", { name: "保存", exact: true }).click();
  await expect(dialog).toHaveCount(0);

  const group = page.locator(".vendor-group").filter({ hasText: groupName });
  await expect(group).toContainText("进行中");
  await expect(group).toContainText("¥18.00");
  await expect(group).not.toContainText("待配置首期");
  await group.locator("summary").click();
  const groupBox = await group.boundingBox();
  const actionsBox = await group.locator(".vendor-actions").boundingBox();
  expect(groupBox).not.toBeNull();
  expect(actionsBox).not.toBeNull();
  expect(Math.abs(actionsBox!.width - (groupBox!.width - 2))).toBeLessThanOrEqual(2);
  await group.getByRole("button", { name: "管理账号组", exact: true }).click();

  dialog = page.getByRole("dialog");
  await expect(dialog.getByRole("heading", { name: "账号组管理" })).toBeVisible();
  await expect(dialog).not.toContainText("配置首期");
  await page.setViewportSize({ width: 360, height: 640 });
  const headAmountBox = await dialog.locator(".allocation-head > strong.amount").first().boundingBox();
  const periodBtnBox = await dialog.locator(".vendor-period-row > button").first().boundingBox();
  expect(headAmountBox).not.toBeNull();
  expect(headAmountBox!.height).toBeLessThanOrEqual(28);
  expect(periodBtnBox).not.toBeNull();
  expect(periodBtnBox!.height).toBeLessThanOrEqual(34);
  await assertNoHorizontalOverflow(page);
  await page.setViewportSize({ width: 1440, height: 900 });
  await dialog.getByRole("button", { name: "整组配置", exact: true }).click();
  await dialog.getByLabel("本期准确总成本（元）").fill("24.00");
  await dialog.getByRole("button", { name: "保存", exact: true }).click();
  await expect(dialog).toHaveCount(0);
  await expect(group).toContainText("¥24.00");
});

test("admin settles an account group directly from local consumption, auto-archives on group delete, and restores via group void", async ({ page, demo }) => {
  await loginAsAdmin(page, demo);

  const groupName = "E2E_本地消费直出与归档恢复组";
  await page.getByRole("button", { name: "新建账号组", exact: true }).click();
  let dialog = page.getByRole("dialog");
  const startInput = dialog.getByLabel("共同起点（北京时间）");
  const nowLocal = await startInput.inputValue();
  const startMs = Date.parse(`${nowLocal.length === 16 ? `${nowLocal}:00` : nowLocal}+08:00`) - 5 * 24 * 3600 * 1000;
  const startIso = new Date(startMs + 8 * 3600 * 1000).toISOString().slice(0, 19);
  await dialog.getByLabel("账号组名称").fill(groupName);
  await dialog.getByLabel("本期准确总成本（元）").fill("20.00");
  await startInput.fill(startIso);
  await dialog.getByRole("button", { name: "全选", exact: true }).click();
  await dialog.getByRole("button", { name: "保存", exact: true }).click();
  await expect(dialog).toHaveCount(0);

  const group = page.locator(".vendor-group").filter({ hasText: groupName });
  await expect(group).toContainText("进行中");
  await group.locator("summary").click();
  await group.getByRole("button", { name: "整组结算", exact: true }).click();

  dialog = page.getByRole("dialog");
  await expect(dialog.getByRole("heading", { name: /结算预览/ })).toBeVisible();
  await expect(dialog.locator("details.vendor-bill")).not.toHaveAttribute("open", "");
  const settleGroup = dialog.getByRole("button", { name: "确认结算", exact: true });
  await expect(settleGroup).toBeEnabled();
  await expect(dialog.locator(".allocation-list")).toContainText("时雨");
  await expect(dialog.locator(".allocation-list")).not.toContainText("林予");
  await expect(dialog.locator(".allocation-list")).not.toContainText("小舟");

  const groupRenew = dialog.getByLabel("结算后整组续费");
  const groupDelete = dialog.getByLabel("出单后删除整组账号");
  await groupRenew.check();
  await expect(groupRenew).toBeChecked();
  await groupDelete.check();
  await expect(groupDelete).toBeChecked();
  await expect(groupRenew).not.toBeChecked();

  await settleGroup.click();
  await expect(dialog).toHaveCount(0);
  await expect(group).toHaveCount(0);

  // Wait for the demo deletion worker to finish its attempt, then recover the archived group via 整组作废.
  await page.getByRole("navigation", { name: "结算导航" }).getByRole("button", { name: "管理" }).click();
  await page.getByRole("button", { name: "账号删除", exact: true }).click();
  await expect(page.locator(".deletion-row").filter({ hasText: "待配置账号" })).toContainText("删除未完成", { timeout: 45_000 });
  await page.getByRole("button", { name: "周期", exact: true }).click();
  const settledGroupRow = page.locator(".history-table tbody tr").filter({ hasText: groupName }).first();
  await expect(settledGroupRow).toContainText("已结算");
  await settledGroupRow.getByRole("button", { name: "整组作废", exact: true }).click();
  dialog = page.getByRole("dialog");
  await dialog.getByRole("button", { name: "确认", exact: true }).click();
  await expect(dialog).toHaveCount(0);

  await page.getByRole("navigation", { name: "结算导航" }).getByRole("button", { name: "账号成本" }).click();
  await expect(page.locator(".vendor-group").filter({ hasText: groupName })).toContainText("进行中");

  // Tall form modal on a short 360x480 mobile viewport keeps both .modal-footer .form-error and action buttons visible without scrolling.
  await page.setViewportSize({ width: 360, height: 480 });
  await page.getByRole("button", { name: "新建账号组", exact: true }).click();
  dialog = page.getByRole("dialog");
  const modalBody = dialog.locator(".modal-body");
  const overflowsVertically = await modalBody.evaluate((el) => el.scrollHeight > el.clientHeight && el.scrollTop === 0);
  expect(overflowsVertically).toBe(true);
  await dialog.getByLabel("账号组名称").fill("E2E_窄屏吸底报错校验");
  await dialog.getByLabel("本期准确总成本（元）").fill("10.00");
  await dialog.getByRole("button", { name: "保存", exact: true }).click();
  const stickyError = dialog.locator(".modal-footer .form-error");
  await expect(stickyError).toContainText("请选择待配置账号");
  const errBox = await stickyError.boundingBox();
  const saveBox = await dialog.locator(".modal-footer button.primary").boundingBox();
  expect(errBox).not.toBeNull();
  expect(saveBox).not.toBeNull();
  expect(errBox!.y).toBeGreaterThanOrEqual(0);
  expect(errBox!.y + errBox!.height).toBeLessThanOrEqual(480);
  expect(saveBox!.y + saveBox!.height).toBeLessThanOrEqual(480);
  await dialog.getByRole("button", { name: "取消", exact: true }).click();
});

test("primary and danger buttons keep semantic backgrounds on hover in light and dark themes", async ({ page, demo }) => {
  await page.emulateMedia({ reducedMotion: "reduce" });
  await loginAsAdmin(page, demo, "light");

  // Create and settle a vendor group (without renewing/deleting) so VendorManager renders a real .button.danger ("确认归档").
  const groupName = "E2E_悬停对比度校验组";
  await page.getByRole("button", { name: "新建账号组", exact: true }).click();
  let dialog = page.getByRole("dialog");
  const startInput = dialog.getByLabel("共同起点（北京时间）");
  const nowLocal = await startInput.inputValue();
  const startMs = Date.parse(`${nowLocal.length === 16 ? `${nowLocal}:00` : nowLocal}+08:00`) - 5 * 24 * 3600 * 1000;
  const startIso = new Date(startMs + 8 * 3600 * 1000).toISOString().slice(0, 19);
  await dialog.getByLabel("账号组名称").fill(groupName);
  await dialog.getByLabel("本期准确总成本（元）").fill("10.00");
  await startInput.fill(startIso);
  await dialog.getByRole("button", { name: "全选", exact: true }).click();
  await dialog.getByRole("button", { name: "保存", exact: true }).click();
  await expect(dialog).toHaveCount(0);

  const contrastRatio = async (fgCss: string, bgCss: string) =>
    page.evaluate(
      ([fg, bg]) => {
        const toRgb = (css: string) => {
          const c = document.createElement("canvas");
          c.width = 1;
          c.height = 1;
          const ctx = c.getContext("2d")!;
          ctx.fillStyle = css;
          ctx.fillRect(0, 0, 1, 1);
          const [r, g, b] = ctx.getImageData(0, 0, 1, 1).data;
          return [r, g, b];
        };
        const lum = ([r, g, b]: number[]) => {
          const lin = [r, g, b].map((v) => {
            const s = v / 255;
            return s <= 0.03928 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4;
          });
          return 0.2126 * lin[0] + 0.7152 * lin[1] + 0.0722 * lin[2];
        };
        const l1 = lum(toRgb(fg));
        const l2 = lum(toRgb(bg));
        return (Math.max(l1, l2) + 0.05) / (Math.min(l1, l2) + 0.05);
      },
      [fgCss, bgCss],
    );

  const group = page.locator(".vendor-group").filter({ hasText: groupName });
  await group.locator("summary").click();
  await group.getByRole("button", { name: "整组结算", exact: true }).click();
  dialog = page.getByRole("dialog");
  const settleGroup = dialog.getByRole("button", { name: "确认结算", exact: true });
  await expect(settleGroup).toBeEnabled();
  await settleGroup.click();
  await expect(dialog).toHaveCount(0);

  // Real toast icon contrast in light mode (dark --toast-bg must pair with high-contrast --toast-accent).
  const toast = page.locator(".toast");
  await expect(toast).toBeVisible();
  const toastStyle = await toast.evaluate((el) => ({
    fg: getComputedStyle(el.querySelector("svg")!).color,
    bg: getComputedStyle(el).backgroundColor,
  }));
  expect(
    await contrastRatio(toastStyle.fg, toastStyle.bg),
    "light .toast svg contrast must be >= 4.5:1",
  ).toBeGreaterThanOrEqual(4.5);

  const resolveVar = async (cssVar: string) =>
    page.evaluate((name) => {
      const probe = document.createElement("span");
      probe.style.backgroundColor = `var(${name})`;
      document.body.append(probe);
      const color = getComputedStyle(probe).backgroundColor;
      probe.remove();
      return color;
    }, cssVar);

  for (const theme of ["light", "dark"] as const) {
    await loginAsAdmin(page, demo, theme);
    const accentBg = await resolveVar("--accent");
    const dangerBg = await resolveVar("--danger");
    const hoverBg = await resolveVar("--hover");

    // 1. Real .button.primary and plain .button inside settlement modal.
    const accountRow = page.locator(".accounts-table tbody tr").filter({ hasText: "OpenAI Plus" });
    await accountRow.getByRole("button", { name: "结算", exact: true }).click();
    dialog = page.getByRole("dialog");
    const primaryBtn = dialog.getByRole("button", { name: "确认结算", exact: true });
    await expect(primaryBtn).toBeEnabled();
    await primaryBtn.hover();
    const primaryHover = await primaryBtn.evaluate((el) => ({
      fg: getComputedStyle(el).color,
      bg: getComputedStyle(el).backgroundColor,
      filter: getComputedStyle(el).filter,
    }));
    expect(primaryHover.bg, `${theme} .button.primary:hover must keep --accent`).toBe(accentBg);
    expect(primaryHover.bg).not.toBe(hoverBg);
    expect(primaryHover.filter).toContain("brightness(0.95)");
    expect(
      await contrastRatio(primaryHover.fg, primaryHover.bg),
      `${theme} .button.primary:hover text contrast must be >= 4.5:1`,
    ).toBeGreaterThanOrEqual(4.5);

    const cancelBtn = dialog.getByRole("button", { name: "取消", exact: true });
    await cancelBtn.hover();
    const cancelHoverBg = await cancelBtn.evaluate((el) => getComputedStyle(el).backgroundColor);
    expect(cancelHoverBg, `${theme} plain .button:hover must use --hover`).toBe(hoverBg);
    await cancelBtn.click();
    await expect(dialog).toHaveCount(0);

    // 2. Real .button.danger inside VendorManager archive confirmation panel.
    const settledGroup = page.locator(".vendor-group").filter({ hasText: groupName });
    await settledGroup.locator("summary").click();
    await settledGroup.getByRole("button", { name: "管理账号组", exact: true }).click();
    dialog = page.getByRole("dialog");
    await expect(dialog.getByRole("heading", { name: "账号组管理" })).toBeVisible();
    const vendorCard = dialog.locator(".allocation").filter({ hasText: groupName });
    await vendorCard.getByRole("button", { name: "归档", exact: true }).click();
    const dangerBtn = dialog.getByRole("button", { name: "确认归档", exact: true });
    await expect(dangerBtn).toBeVisible();
    await dangerBtn.hover();
    const dangerHover = await dangerBtn.evaluate((el) => ({
      fg: getComputedStyle(el).color,
      bg: getComputedStyle(el).backgroundColor,
      filter: getComputedStyle(el).filter,
    }));
    expect(dangerHover.bg, `${theme} .button.danger:hover must keep --danger`).toBe(dangerBg);
    expect(dangerHover.bg).not.toBe(hoverBg);
    expect(dangerHover.filter).toContain("brightness(0.95)");
    expect(
      await contrastRatio(dangerHover.fg, dangerHover.bg),
      `${theme} .button.danger:hover text contrast must be >= 4.5:1`,
    ).toBeGreaterThanOrEqual(4.5);
    await dialog.getByRole("button", { name: "取消", exact: true }).click();
    await dialog.getByRole("button", { name: "关闭" }).click();
    await expect(dialog).toHaveCount(0);

    // 3. Real WCAG AA >= 4.5:1 contrast check on .form-error and inactive .segments buttons.

    await page.getByRole("button", { name: "新建账号组", exact: true }).click();
    dialog = page.getByRole("dialog");
    await dialog.getByLabel("账号组名称").fill("对比度校验");
    await dialog.getByLabel("本期准确总成本（元）").fill("10.00");
    await dialog.getByRole("button", { name: "保存", exact: true }).click();
    const formError = dialog.locator(".modal-footer .form-error");
    await expect(formError).toBeVisible();
    const errStyle = await formError.evaluate((el) => ({
      fg: getComputedStyle(el).color,
      bg: getComputedStyle(el).backgroundColor,
    }));
    expect(
      await contrastRatio(errStyle.fg, errStyle.bg),
      `${theme} .form-error contrast must be >= 4.5:1`,
    ).toBeGreaterThanOrEqual(4.5);
    await dialog.getByRole("button", { name: "取消", exact: true }).click();
    await expect(dialog).toHaveCount(0);

    await page.getByRole("navigation", { name: "结算导航" }).getByRole("button", { name: "管理" }).click();
    const segStyle = await page.locator(".segments button:not(.active)").first().evaluate((el) => ({
      fg: getComputedStyle(el).color,
      bg: getComputedStyle(el.parentElement!).backgroundColor,
    }));
    expect(
      await contrastRatio(segStyle.fg, segStyle.bg),
      `${theme} inactive .segments button contrast must be >= 4.5:1`,
    ).toBeGreaterThanOrEqual(4.5);
  }
});

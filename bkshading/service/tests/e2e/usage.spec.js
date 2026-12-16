// @ts-check
// shading#43 (the fleet rule airuleset#1450): every control of the panel is recorded generically
// by its data-role, and the service answers the per-control usage at GET /api/usage. Playwright
// runs with navigator.webdriver, so its uses are automation: kept apart, left out of the default
// summary, visible with ?include=automation.
const { test, expect } = require("@playwright/test");
const {
  PANEL,
  consoleGate,
  neutraliseServiceWorker,
  DISABLE_WS,
  blockApi,
  waitForApp,
  pushState,
  makeFixture,
} = require("./next-helpers");

// The recorder's control selector, verbatim from bkshading/panel/src/behave/usage.rs
// (CONTROL_SELECTOR): what the panel counts as a control is what this test checks.
const CONTROL_SELECTOR =
  "button, input, select, textarea, a[href], summary, [role=button], [role=tab], [role=radio], " +
  "[role=checkbox], [role=switch], [role=menuitem], [role=option]";

test.beforeEach(async ({ page }) => {
  await neutraliseServiceWorker(page);
});

/** Every control whose id would be missing or only its camera card's (not a control id). */
async function unkeyedControls(page) {
  return page.evaluate((sel) => {
    const all = [...document.querySelectorAll(sel)];
    const bad = all
      .map((el) => {
        const owner = el.closest("[data-role]");
        return { html: el.outerHTML.slice(0, 160), role: owner && owner.getAttribute("data-role") };
      })
      .filter((c) => !c.role || c.role === "camera-block");
    return { total: all.length, bad };
  }, CONTROL_SELECTOR);
}

test("every control of the panel has a data-role of its own, console clean (shading#43)", async ({ page }) => {
  const gate = consoleGate(page);
  await page.addInitScript(DISABLE_WS);
  await blockApi(page);
  await page.goto(PANEL);
  await waitForApp(page);
  // A controllable cambox camera and an offline Orange (its warning overlay and Bluetooth row).
  const fx = makeFixture();
  const orange = JSON.parse(JSON.stringify(fx.cameras[0]));
  orange.id = "cam3";
  orange.label = "Cam 3";
  orange.transport = "sbc-relay";
  orange.control = "camera-offline";
  orange.state.online = false;
  orange.state.bluetooth = { transport: "rest", address: null, supported: true, pairing: null };
  fx.cameras.push(orange);
  await pushState(page, fx);
  const cam1 = page.locator('[data-role="camera-block"][data-id="cam1"]');
  await expect(cam1).toBeVisible();

  const checks = [];
  checks.push(await unkeyedControls(page));
  // Open what is hidden until used: the SYS pane, a value's slider, the #14 popup, the
  // Bluetooth dialog.
  await cam1.locator('[data-role="pane-sys"]').click();
  checks.push(await unkeyedControls(page));
  await cam1.locator('[data-role="pane-exp"]').click();
  await cam1.locator('.row [role="button"]').first().click();
  checks.push(await unkeyedControls(page));
  const warn = page.locator('[data-role="camera-block"][data-id="cam3"] [data-role="control-warn"]');
  if (await warn.count()) {
    await warn.click();
    checks.push(await unkeyedControls(page));
    await page.keyboard.press("Escape");
  }
  const ble = page.locator('[data-role="camera-block"][data-id="cam3"] [data-role="ble-open"]');
  await expect(ble).toHaveCount(1);
  await ble.click();
  checks.push(await unkeyedControls(page));

  for (const c of checks) {
    expect(c.total, "the panel rendered its controls").toBeGreaterThan(20);
    expect(c.bad, `controls without their own data-role: ${JSON.stringify(c.bad)}`).toEqual([]);
  }
  gate.assertClean();
});

test("a used control shows up in GET /api/usage, as automation only, console clean (shading#43)", async ({ page }) => {
  const gate = consoleGate(page);
  await page.goto(PANEL);
  const cam1 = page.locator('[data-role="camera-block"][data-id="cam1"]');
  const sys = cam1.locator('[data-role="pane-sys"]');
  await expect(sys).toBeVisible({ timeout: 15000 });
  await sys.click();

  // The periodic flush (5 s) posts it; Playwright's uses are automation.
  await expect
    .poll(
      async () => {
        const s = await (await page.request.get("/api/usage?include=automation")).json();
        const row = (s.automation || []).find((r) => r.control === "pane-sys" && r.cam === "cam1");
        return row ? row.count : 0;
      },
      { timeout: 15000, intervals: [250] },
    )
    .toBeGreaterThan(0);
  const auto = (await (await page.request.get("/api/usage?include=automation")).json()).automation;
  const row = auto.find((r) => r.control === "pane-sys" && r.cam === "cam1");
  expect(row.page).toBe("/");
  expect(row.days).toBe(1);
  expect(row.first).toBeLessThanOrEqual(row.last);

  // The default summary is the operators' only: every use in this run is automation.
  const plain = await (await page.request.get("/api/usage")).json();
  expect(plain.retentionDays).toBe(400);
  expect(plain.automation).toBeUndefined();
  expect(plain.controls).toEqual([]);

  // A page that is hidden hands its queue to sendBeacon at once (no wait for the 5 s flush).
  await cam1.locator('[data-role="pane-exp"]').click();
  const beacon = page.waitForRequest(
    (r) => r.url().endsWith("/api/usage") && r.method() === "POST" && (r.postData() || "").includes("pane-exp"),
    { timeout: 2000 },
  );
  await page.evaluate(() => {
    Object.defineProperty(document, "visibilityState", { value: "hidden", configurable: true });
    document.dispatchEvent(new Event("visibilitychange", { bubbles: true }));
  });
  const req = await beacon;
  expect(req.resourceType()).toBe("ping");
  gate.assertClean();
});

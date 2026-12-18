// @ts-check
// Real-browser E2E of the card's alert line: the red shutter alert (shading#47, the config's
// expected_shutter against the camera's read shutter) and the last camera value changed outside
// shading (shading#46, the relay's outsideChanges). Fixtures through `window.shadingPush`, then the
// real service against the stub relay; every test ends on a clean console.
const { test, expect } = require("@playwright/test");
const {
  PANEL,
  STUB,
  consoleGate,
  neutraliseServiceWorker,
  DISABLE_WS,
  blockApi,
  waitForApp,
  pushState,
  makeFixture,
} = require("./next-helpers");

test.beforeEach(async ({ page }) => {
  await neutraliseServiceWorker(page);
});

/** The cam1 fixture with the shading#46/#47 fields set. */
function withAlerts({ mismatch = false, expected = null, shutter = 60, changes = [] } = {}) {
  const agg = makeFixture({ shutter });
  const cam = agg.cameras[0];
  cam.expectedShutter = expected;
  cam.shutterMismatch = mismatch;
  cam.state.outsideChanges = changes;
  return agg;
}

/** The card's and its control rows' rects (layout-shift probe). */
async function geometry(page) {
  return page.evaluate(() =>
    [...document.querySelectorAll('[data-role="camera-block"], [data-role="camera-block"] .row, [data-role="camera-block"] .foot')].map((el) => {
      const r = el.getBoundingClientRect();
      return [Math.round(r.top * 10) / 10, Math.round(r.height * 10) / 10];
    })
  );
}

test("the shutter alert and the last outside change show in the card without moving it, console clean (shading#46, #47)", async ({ page }) => {
  const gate = consoleGate(page);
  await page.addInitScript(DISABLE_WS);
  await blockApi(page);
  await page.goto(PANEL);
  await waitForApp(page);
  const shutter = page.locator('[data-role="shutter-alert"]');
  const outside = page.locator('[data-role="outside-change"]');

  await pushState(page, withAlerts());
  await expect(page.locator('[data-role="camera-block"]')).toHaveCount(1);
  await expect(page.locator('[data-role="alerts"]')).toBeVisible();
  await expect(shutter).toBeHidden();
  await expect(outside).toBeHidden();
  const before = await geometry(page);

  // 12.12. cam6: the iris went back to f/3.7, then ISO 1250 -> 1000, with no shading write.
  const at = new Date(2026, 11, 12, 18, 36, 1).getTime();
  await pushState(
    page,
    withAlerts({
      mismatch: true,
      expected: 100,
      shutter: 60,
      changes: [
        { key: "aperture", from: 4.0, to: 3.7, atMs: at - 4000, ageMs: 184000 },
        { key: "iso", from: 1250, to: 1000, atMs: at, ageMs: 180000 },
      ],
    })
  );
  await expect(shutter).toBeVisible();
  await expect(shutter).toHaveText("Uzávierka 1/60 — má byť 1/100");
  await expect(shutter).toHaveCSS("color", /rgb\(255, 143, 153\)/); // --bad-text (dark mode)
  // The age is the relay's own (monotonic) count: a handheld's wall clock may be days off.
  await expect(outside).toHaveText("Zmenené mimo shadingu pred 3 min: ISO 1250 → 1000");
  // The tooltip lists every kept change, newest first.
  await expect(outside).toHaveAttribute("title", "pred 3 min: ISO 1250 → 1000\npred 3 min: clona f/4.0 → f/3.7");
  expect(await geometry(page), "the alert line is always there: nothing moves").toEqual(before);

  // The camera back on the expected shutter: the red alert goes, the last change stays. A change
  // without `ageMs` (no relay sends that) shows the relay's clock in the browser's local time.
  await pushState(page, withAlerts({ expected: 100, shutter: 100, changes: [{ key: "iso", from: 1250, to: 1000, atMs: at }] }));
  await expect(shutter).toBeHidden();
  await expect(outside).toHaveText("Zmenené mimo shadingu o 18:36:01: ISO 1250 → 1000");
  gate.assertClean();
});

test("the real service raises the shutter alert from its config and passes the relay's outside changes, console clean (shading#46, #47)", async ({ page }) => {
  const gate = consoleGate(page);
  const shutter = page.locator('[data-role="shutter-alert"]');
  const outside = page.locator('[data-role="outside-change"]');
  try {
    await page.goto(PANEL);
    await expect(page.locator('[data-role="online"]')).toHaveText("online", { timeout: 15000 });
    // e2e-config.toml: expected_shutter = 50, the stub reads 50.
    await expect(shutter).toBeHidden();
    await expect(outside).toBeHidden();
    const cams = await (await page.request.get("/api/cameras")).json();
    expect(cams.cameras[0].expectedShutter).toBe(50);
    expect(cams.cameras[0].shutterMismatch).toBe(false);

    const state = await (await page.request.get(`${STUB}/api/state`)).json();
    const at = new Date(2026, 11, 12, 18, 36, 1).getTime();
    await page.request.post(`${STUB}/__state`, {
      data: {
        params: { ...state.params, shutter: 60 },
        outsideChanges: [{ key: "shutter", from: 50, to: 60, atMs: at, ageMs: 5000 }],
      },
    });
    await expect(shutter).toHaveText("Uzávierka 1/60 — má byť 1/50", { timeout: 15000 });
    await expect(outside).toHaveText("Zmenené mimo shadingu pred chvíľou: uzávierka 1/50 → 1/60");

    await page.request.post(`${STUB}/__reset`);
    await expect(shutter).toBeHidden({ timeout: 15000 });
    await expect(outside).toBeHidden();
  } finally {
    await page.request.post(`${STUB}/__reset`);
  }
  gate.assertClean();
});

/** cam1 reading `displays`, the venue expecting `expected`, the service's verdict `mismatch`. */
function withLut(displays, expected, mismatch) {
  const agg = withAlerts({ expected: 100, shutter: 100 });
  const cam = agg.cameras[0];
  // A 0.2.31 relay also sent `preset`. A preset is not a LUT (owner 16.12.2026): never shown.
  cam.state.lut = { displays, preset: "default", selected: null };
  cam.expectedDisplayLut = expected;
  cam.lutMismatch = mismatch;
  return agg;
}

test("a camera whose display LUT is off shows the red LUT alert and the SYS LUT line without moving the card, console clean (shading#47)", async ({ page }) => {
  const gate = consoleGate(page);
  await page.addInitScript(DISABLE_WS);
  await blockApi(page);
  await page.goto(PANEL);
  await waitForApp(page);
  const lut = page.locator('[data-role="lut-alert"]');
  const info = page.locator('[data-role="lut-info"]');

  await pushState(page, withLut({ HDMI: true, LCD: true }, { HDMI: true }, false));
  await expect(page.locator('[data-role="camera-block"]')).toHaveCount(1);
  await expect(lut).toBeHidden();
  const before = await geometry(page);

  // 12.12.: the HDMI LUT was not the venue's.
  await pushState(page, withLut({ HDMI: false, LCD: true }, { HDMI: true }, true));
  await expect(lut).toBeVisible();
  await expect(lut).toHaveText("LUT na HDMI vypnutá — má byť zapnutá");
  await expect(lut).toHaveCSS("color", /rgb\(255, 143, 153\)/); // --bad-text, like the shutter alert
  expect(await geometry(page), "the alert line is always there: nothing moves").toEqual(before);

  // The SYS pane says what the camera reads, without moving the card.
  await page.locator('[data-role="pane-sys"]').click();
  await expect(info).toBeVisible();
  await expect(info).toHaveText("LUT: HDMI vypnutá, LCD zapnutá");
  expect(await geometry(page), "the SYS LUT line moves nothing").toEqual(before);

  // Back on: the alert goes, the SYS line follows.
  await pushState(page, withLut({ HDMI: true, LCD: true }, { HDMI: true }, false));
  await expect(lut).toBeHidden();
  await expect(info).toHaveText("LUT: HDMI zapnutá, LCD zapnutá");
  gate.assertClean();
});

test("the real service raises the LUT alert from its config when the relay reads the HDMI LUT off, console clean (shading#47)", async ({ page }) => {
  const gate = consoleGate(page);
  const lut = page.locator('[data-role="lut-alert"]');
  try {
    await page.goto(PANEL);
    await expect(page.locator('[data-role="online"]')).toHaveText("online", { timeout: 15000 });
    // e2e-config.toml: expected_display_lut = { HDMI = true }, the stub reads HDMI on.
    await expect(lut).toBeHidden();
    const cams = await (await page.request.get("/api/cameras")).json();
    expect(cams.cameras[0].expectedDisplayLut).toEqual({ HDMI: true });
    expect(cams.cameras[0].lutMismatch).toBe(false);

    await page.request.post(`${STUB}/__state`, {
      // `preset` as a 0.2.31 relay sent it: ignored, a preset is not a LUT (owner 16.12.2026).
      data: { lut: { displays: { HDMI: false, LCD: true }, preset: "default", selected: null } },
    });
    await expect(lut).toHaveText("LUT na HDMI vypnutá — má byť zapnutá", { timeout: 15000 });
    const after = await (await page.request.get("/api/cameras")).json();
    expect(after.cameras[0].lutMismatch).toBe(true);

    await page.request.post(`${STUB}/__reset`);
    await expect(lut).toBeHidden({ timeout: 15000 });
  } finally {
    await page.request.post(`${STUB}/__reset`);
  }
  gate.assertClean();
});

test("the SYS LUT line names the Bluetooth LUT kind, the REST on/off per display, and says when it cannot be read, console clean (shading#47)", async ({ page }) => {
  const gate = consoleGate(page);
  await page.addInitScript(DISABLE_WS);
  await blockApi(page);
  await page.goto(PANEL);
  await waitForApp(page);
  const info = page.locator('[data-role="lut-info"]');

  // Live cam4 18.12.2026 (Bluetooth Orange): 1.15 selected 2 = Film to Video, enabled.
  const ble = withAlerts({ expected: 100, shutter: 100 });
  ble.cameras[0].state.lut = { displays: { ble: true }, selected: 2 };
  await pushState(page, ble);
  await expect(page.locator('[data-role="camera-block"]')).toHaveCount(1);
  const before = await geometry(page);
  await page.locator('[data-role="pane-sys"]').click();
  await expect(info).toBeVisible();
  await expect(info).toHaveText("LUT: Film to Video, zapnutá");
  await expect(info).toHaveAttribute("title", "LUT: Film to Video, zapnutá");

  // A REST camera sends no LUT name: on/off per display only.
  await pushState(page, withLut({ HDMI: true }, {}, false));
  await expect(info).toHaveText("LUT: HDMI zapnutá");

  // A 6K that 404s the LUT endpoints (or an older relay): no `lut` at all.
  const none = withAlerts({ expected: 100, shutter: 100 });
  none.cameras[0].state.lut = null;
  await pushState(page, none);
  await expect(info).toHaveText("LUT: nevie zistiť");
  expect(await geometry(page), "the LUT line moves nothing").toEqual(before);
  gate.assertClean();
});

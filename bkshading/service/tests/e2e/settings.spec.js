// @ts-check
// shading#98: the venue's default shutter, chosen in the panel. Runs on the presets instance
// (:8775): three cameras, each on its OWN stub relay, no expected shutter in the config. What is
// stored outlives a test, so every test ends with "Nestrážiť", which is what the config says too.
const { test, expect } = require("@playwright/test");
const { consoleGate, neutraliseServiceWorker, waitForApp } = require("./next-helpers");

const SVC = "http://127.0.0.1:8775";
const STUBS = ["http://127.0.0.1:8772", "http://127.0.0.1:8773", "http://127.0.0.1:8774"];

const role = (page, r) => page.locator(`[data-role="${r}"]`);
const shutter = (page, value) => page.locator(`[data-role="settings-shutter"][data-value="${value}"]`);
const pressed = (page) => page.locator('[data-role="settings-shutter"][aria-pressed="true"]');
const alerts = (page) => page.locator('[data-role="shutter-alert"]:visible');
const store = (request, value) => request.put(`${SVC}/api/settings`, { data: { expectedShutter: value } });

/** How many writes the cameras' relays got (the record outlives `/__reset`). */
async function writes(request) {
  let n = 0;
  for (const stub of STUBS) n += (await (await request.get(`${stub}/__recorded`)).json()).length;
  return n;
}

test.beforeEach(async ({ page, request }) => {
  await neutraliseServiceWorker(page);
  await store(request, null);
  // SNV, 23.12.2026: every camera runs 1/60.
  for (const stub of STUBS) {
    await request.post(`${stub}/__reset`);
    const { params } = await (await request.get(`${stub}/api/state`)).json();
    await request.post(`${stub}/__state`, { data: { params: { ...params, shutter: 60 } } });
  }
  await expect
    .poll(async () => (await (await request.get(`${SVC}/api/cameras`)).json()).cameras.map((c) => c.state?.params.shutter), { timeout: 10000 })
    .toEqual([60, 60, 60]);
});

test.afterEach(async ({ request }) => {
  await store(request, null);
  for (const stub of STUBS) await request.post(`${stub}/__reset`);
});

test("the default shutter is chosen in the settings: the red lines of every panel follow at once, it survives a reload and no camera is written, console clean (shading#98)", async ({ page, context, request }) => {
  const gate = consoleGate(page);
  const before = await writes(request);
  await page.goto(`${SVC}/`);
  await waitForApp(page);
  await expect(role(page, "camera-block")).toHaveCount(3);
  await expect(alerts(page)).toHaveCount(0);

  const other = await context.newPage();
  const otherGate = consoleGate(other);
  await neutraliseServiceWorker(other);
  await other.goto(`${SVC}/`);
  await waitForApp(other);
  await role(other, "settings-open").click();
  await expect(pressed(other)).toHaveText("Nestrážiť");

  await role(page, "settings-open").click();
  await expect(role(page, "settings")).toBeVisible();
  await expect(role(page, "settings-shutter")).toHaveText(["1/50", "1/60", "1/100", "1/120", "Nestrážiť"]);
  await expect(pressed(page)).toHaveText("Nestrážiť");
  await expect(role(page, "settings")).toContainText("Kamera s inou uzávierkou svieti na karte načerveno.");

  await shutter(page, "100").click();
  await expect(role(page, "settings-note")).toHaveText("Uložené: kamery majú mať uzávierku 1/100.");
  await expect(pressed(page)).toHaveText("1/100");
  for (const p of [page, other]) {
    await expect(alerts(p)).toHaveText(Array(3).fill("Uzávierka 1/60 — má byť 1/100"));
  }
  // The other panel's open sheet shows the same choice.
  await expect(pressed(other)).toHaveText("1/100");

  await shutter(page, "60").click();
  await expect(role(page, "settings-note")).toHaveText("Uložené: kamery majú mať uzávierku 1/60.");
  for (const p of [page, other]) await expect(alerts(p)).toHaveCount(0);

  // Escape closes; a reload shows what the service holds.
  await page.keyboard.press("Escape");
  await expect(role(page, "settings")).toBeHidden();
  await page.reload();
  await waitForApp(page);
  await role(page, "settings-open").click();
  await expect(pressed(page)).toHaveText("1/60");
  await expect(role(page, "settings-note")).toHaveText("");

  await shutter(page, "off").click();
  await expect(role(page, "settings-note")).toHaveText("Uložené: uzávierka sa nestráži.");
  await role(page, "settings-close").click();
  await expect(role(page, "settings")).toBeHidden();
  expect(await writes(request), "the setting writes to no camera").toBe(before);
  gate.assertClean();
  otherGate.assertClean();
});

test("a save the service refuses keeps the old value pressed and says so; an unusual value has its own button; the settings take the place of another sheet, console clean (shading#98)", async ({ page, request }) => {
  const gate = consoleGate(page);
  await store(request, 96);
  const wheel = (v) => ({ red: v, green: v, blue: v, luma: v });
  const color = {
    lift: wheel(0), gamma: wheel(0), gain: wheel(1), offset: wheel(0),
    contrast: { adjust: 1, pivot: 0.5 }, hue: 0, saturation: 1, lumaMix: 1, active: true,
  };
  await request.post(`${STUBS[0]}/__state`, { data: { color } });
  await page.goto(`${SVC}/`);
  await waitForApp(page);
  await role(page, "color-open").click();
  await expect(page.locator(".app")).toHaveClass(/with-colors/);
  await role(page, "settings-open").click();
  await expect(page.locator(".app")).not.toHaveClass(/with-colors/);
  await expect(role(page, "settings-shutter")).toHaveText(["1/50", "1/60", "1/96", "1/100", "1/120", "Nestrážiť"]);
  await expect(pressed(page)).toHaveText("1/96");

  await page.route("**/api/settings", (route) =>
    route.request().method() === "PUT" ? route.fulfill({ json: { error: "malformed" } }) : route.continue()
  );
  await shutter(page, "60").click();
  await expect(role(page, "settings-note")).toHaveText("Neuložené: služba túto hodnotu neprijala. Platí pôvodná hodnota.");
  await expect(role(page, "settings-note")).toHaveClass(/\bbad\b/);
  await expect(pressed(page)).toHaveText("1/96");
  await expect(shutter(page, "60")).toBeEnabled();

  // No answer at all is told apart from a refusal.
  await page.unroute("**/api/settings");
  await page.route("**/api/settings", (route) => route.fulfill({ contentType: "text/plain", body: "offline-fixture" }));
  await shutter(page, "60").click();
  await expect(role(page, "settings-note")).toHaveText("Služba neodpovedala, skús to znova.");
  await expect(pressed(page)).toHaveText("1/96");

  // A sheet that could not read anything offers nothing, and recovers on its own: here another
  // panel's change. A camera with its own shutter in the config is named.
  await role(page, "settings-close").click();
  await role(page, "settings-open").click();
  await expect(role(page, "settings-note")).toHaveText("Služba neodpovedala, skús to znova.");
  await expect(role(page, "settings-shutter")).toHaveCount(0);
  await page.unroute("**/api/settings");
  await page.route("**/api/settings", (route) =>
    route.fulfill({ json: { expectedShutter: 50, source: "panel", ownCameras: ["cam2"] } })
  );
  await store(request, 50);
  await expect(pressed(page)).toHaveText("1/50");
  await expect(role(page, "settings-note")).toHaveText("");
  await expect(role(page, "settings-own")).toHaveText("Neplatí pre kamery s vlastnou uzávierkou: Cam 2.");
  gate.assertClean();
});

test("on a phone the settings are in the menu and fit the screen, console clean (shading#98)", async ({ page }) => {
  const gate = consoleGate(page);
  await page.setViewportSize({ width: 390, height: 844 });
  await page.goto(`${SVC}/`);
  await waitForApp(page);
  await role(page, "menu-key").click();
  await role(page, "settings-open").click();
  await expect(role(page, "settings-shutter")).toHaveCount(5);
  const fits = await role(page, "settings").evaluate((d) => d.scrollWidth <= d.clientWidth && d.getBoundingClientRect().right <= window.innerWidth);
  expect(fits).toBe(true);
  gate.assertClean();
});

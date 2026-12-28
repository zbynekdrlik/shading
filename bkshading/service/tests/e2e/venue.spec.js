// @ts-check
// shading#136: one line under the header says the scene and whether it is live, at a venue whose
// Companion is asked for them, and one more the stage lights (the instance of e2e-fresh-config.toml; its stub relay plays Companion).
const fs = require("fs");
const path = require("path");
const { test, expect } = require("@playwright/test");
const { consoleGate, neutraliseServiceWorker, waitForApp, PANEL } = require("./next-helpers");

const SVC = "http://127.0.0.1:8787";
const COMPANION = "http://127.0.0.1:8786";

const line = (page) => page.locator('[data-role="venue"]');
const lights = (page) => page.locator('[data-role="lights"]');
const says = (request, variables) => request.post(`${COMPANION}/__variable`, { data: variables });

test.afterEach(async ({ request }) => {
  await request.put(`${SVC}/api/grade`, { data: { sceneLook: false } });
  await says(request, { live: "0", scena: "", lights: null });
  await request.put(`${SVC}/api/state`, { data: { state: "on" } });
});

test("the panel says the scene and whether it is live, also an unknown one and none, console clean (shading#136)", async ({ page, request }, info) => {
  const gate = consoleGate(page);
  await page.setViewportSize({ width: 390, height: 844 });
  await neutraliseServiceWorker(page);
  await says(request, { live: "1", scena: "kazen" });
  await page.goto(`${SVC}/`);
  await waitForApp(page);
  await expect(line(page)).toHaveText("Scéna: kázeň · vysiela sa", { timeout: 10000 });
  await page.screenshot({ path: info.outputPath("venue.png") });
  const wide = await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
  expect(wide).toBeLessThanOrEqual(0);

  await says(request, { live: "0", scena: "chvaly" });
  await expect(line(page)).toHaveText("Scéna: chvály · nevysiela sa", { timeout: 10000 });
  // A word the service does not know is shown as it is.
  await says(request, { scena: "krst" });
  await expect(line(page)).toHaveText("Scéna: krst · nevysiela sa", { timeout: 10000 });
  await says(request, { scena: "" });
  await expect(line(page)).toHaveText("Scéna: zatiaľ žiadna · nevysiela sa", { timeout: 10000 });
  await says(request, { scena: null });
  await expect(line(page)).toHaveText("Scéna: neznáma, Companion neodpovedá", { timeout: 10000 });
  // Switched off the service asks nobody, so there is nothing to say.
  await request.put(`${SVC}/api/state`, { data: { state: "off" } });
  await expect(line(page)).toBeHidden({ timeout: 10000 });
  await request.put(`${SVC}/api/state`, { data: { state: "on" } });
  await expect(line(page)).toBeVisible({ timeout: 10000 });
  gate.assertClean();
});

test("the panel says the stage lights in words, on a phone and on a wide screen, console clean (shading#136)", async ({ page, request }, info) => {
  const gate = consoleGate(page);
  const text = fs.readFileSync(path.join(__dirname, "../fixtures/lights.json"), "utf8");
  const shows = async (change) => {
    const answer = JSON.parse(text);
    change(answer);
    await says(request, { lights: JSON.stringify(answer) });
  };
  await page.setViewportSize({ width: 390, height: 844 });
  await neutraliseServiceWorker(page);
  await says(request, { live: "1", scena: "kazen" });
  await shows((a) => { a.zones.background_bars.flashing = false; });
  await page.goto(`${SVC}/`);
  await waitForApp(page);
  await expect(lights(page)).toHaveText("Svetlá: pastor 70 % · chváliči zhasnutí · pozadie modré", { timeout: 10000 });
  await expect(line(page)).toHaveText("Scéna: kázeň · vysiela sa");
  const [above, below] = [await line(page).boundingBox(), await lights(page).boundingBox()];
  expect(below.y).toBeGreaterThanOrEqual(above.y + above.height);

  // The longest words there are.
  await shows((a) => {
    a.zones.pastor.flashing = true;
    a.zones.worship.strength_avg = 1;
    a.zones.worship.flashing = true;
    a.zones.background_bars.colour = [0, 1, 1];
    a.zones.background_pars = { live: true, strength_avg: 1, colour: [1, 0.8, 0.55], kelvin: null, flashing: true };
  });
  const longest = "Svetlá: pastor 70 %, bliká · chváliči 100 %, bliká · pozadie tyrkysové a teplé biele, bliká";
  await expect(lights(page)).toHaveText(longest, { timeout: 10000 });
  for (const width of [390, 1366]) {
    await page.setViewportSize({ width, height: 844 });
    await page.screenshot({ path: info.outputPath(`lights-${width}.png`) });
    const wide = await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
    expect(wide).toBeLessThanOrEqual(0);
  }

  // The lighting program is off, then its computer.
  const unknown = "Svetlá: neznáme, ovládanie svetiel neodpovedá";
  await shows((a) => {
    a.live = false;
    for (const zone of Object.values(a.zones)) Object.assign(zone, { live: false, strength_avg: null });
  });
  await expect(lights(page)).toHaveText(unknown, { timeout: 10000 });
  await shows(() => {});
  await expect(lights(page)).toHaveText("Svetlá: pastor 70 % · chváliči zhasnutí · pozadie modré, bliká", { timeout: 10000 });
  await says(request, { lights: null });
  await expect(lights(page)).toHaveText(unknown, { timeout: 10000 });
  await expect(line(page)).toHaveText("Scéna: kázeň · vysiela sa");
  await request.put(`${SVC}/api/state`, { data: { state: "off" } });
  await expect(lights(page)).toBeHidden({ timeout: 10000 });
  gate.assertClean();
});

test("without a scene address in the configuration there is no such line, console clean (shading#136)", async ({ page }) => {
  const gate = consoleGate(page);
  await neutraliseServiceWorker(page);
  await page.goto(PANEL);
  await waitForApp(page);
  const answered = () => page.waitForResponse((r) => r.url().endsWith("/api/grade") && r.ok());
  expect(await (await answered()).json()).not.toHaveProperty("venue");
  // By the next answer the page has shown the first.
  await answered();
  await expect(line(page)).toHaveCount(1);
  await expect(line(page)).toBeHidden();
  await expect(lights(page)).toHaveCount(1);
  await expect(lights(page)).toBeHidden();
  // And no scene that could change.
  await expect(page.locator('[data-role="scene-look"]')).toHaveAttribute("hidden", "");
  gate.assertClean();
});

test("the look at the colours after a change of scene is switched on in the settings, off at first and kept, console clean (shading#136)", async ({ page, request }, info) => {
  const gate = consoleGate(page);
  await page.setViewportSize({ width: 390, height: 844 });
  await neutraliseServiceWorker(page);
  const role = (r) => page.locator(`[data-role="${r}"]`);
  const kept = async () => (await (await request.get(`${SVC}/api/grade`)).json()).sceneLook;
  const settings = async () => {
    await page.goto(`${SVC}/`);
    await waitForApp(page);
    await expect(line(page)).toBeVisible({ timeout: 10000 });
    // Behind the menu key on a phone.
    await page.evaluate(() => document.querySelector('[data-role="settings-open"]').click());
    await expect(role("settings")).toBeVisible();
  };
  await settings();
  await expect(role("scene-look-switch")).toHaveText("Po zmene scény raz doladiť farby");
  await expect(role("scene-look-switch")).toHaveAttribute("aria-pressed", "false");
  expect(await kept()).toBe(false);
  await role("scene-look-switch").click();
  await expect(role("scene-look-switch")).toHaveAttribute("aria-pressed", "true");
  expect(await kept()).toBe(true);
  await role("scene-look").scrollIntoViewIfNeeded();
  await page.screenshot({ path: info.outputPath("scene-look.png") });
  const wide = await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
  expect(wide).toBeLessThanOrEqual(0);

  await settings();
  await expect(role("scene-look-switch")).toHaveAttribute("aria-pressed", "true", { timeout: 10000 });
  await role("scene-look-switch").click();
  await expect(role("scene-look-switch")).toHaveAttribute("aria-pressed", "false");
  expect(await kept()).toBe(false);
  gate.assertClean();
});

// @ts-check
// shading#83: the colour wheels. Runs on the presets instance (:8775): cam1, cam2 and cam4, each
// on its OWN write-applying stub relay, with the tally of the first stub. cam1 reports the colour
// corrector (ProRes, so it does not act yet), cam4 too; cam2 is an older relay without it.
const { test, expect } = require("@playwright/test");
const { consoleGate, neutraliseServiceWorker, waitForApp } = require("./next-helpers");

const SVC = "http://127.0.0.1:8775";
const STUBS = { cam1: "http://127.0.0.1:8772", cam2: "http://127.0.0.1:8773", cam4: "http://127.0.0.1:8774" };

const wheel = (v) => ({ red: v, green: v, blue: v, luma: v });
const neutral = (active) => ({
  lift: wheel(0), gamma: wheel(0), gain: wheel(1), offset: wheel(0),
  contrast: { adjust: 1, pivot: 0.5 }, hue: 0, saturation: 1, lumaMix: 1, active,
});

const role = (page, r) => page.locator(`[data-role="${r}"]`);
const block = (page, id) => page.locator(`[data-role="camera-block"][data-id="${id}"]`);
const farby = (page, id) => block(page, id).locator('[data-role="color-open"]');
const setState = (request, id, data) => request.post(`${STUBS[id]}/__state`, { data });

/** The colour parts of every write the camera's relay got from the `from`-th on (the record outlives `/__reset`). */
async function colorWrites(request, id, from = 0) {
  const all = await (await request.get(`${STUBS[id]}/__recorded`)).json();
  return all.slice(from).map((w) => w.color);
}
const count = async (request, id) => (await colorWrites(request, id)).length;

test.beforeEach(async ({ page, request }) => {
  await neutraliseServiceWorker(page);
  for (const id of Object.keys(STUBS)) await request.post(`${STUBS[id]}/__reset`);
  await setState(request, "cam1", { color: neutral(false) });
  await setState(request, "cam4", { color: neutral(true) });
});

test.afterEach(async ({ request }) => {
  for (const id of Object.keys(STUBS)) await request.post(`${STUBS[id]}/__reset`);
});

async function open(page, id) {
  await page.goto(`${SVC}/`);
  await waitForApp(page);
  await expect(farby(page, id)).toBeVisible({ timeout: 10000 });
  await farby(page, id).click();
  await expect(role(page, "colors")).toBeVisible();
}

/** The centre and the radius of a wheel on screen. */
async function geometry(page, key) {
  const w = role(page, `color-${key}-wheel`);
  await w.scrollIntoViewIfNeeded();
  const b = await w.boundingBox();
  return { x: b.x + b.width / 2, y: b.y + b.height / 2, r: b.width / 2 };
}

test("a wheel drag writes at most ten a second, the last value last, and the camera's value stays on it; every control has its own role, console clean (shading#83)", async ({ page, request }, info) => {
  const gate = consoleGate(page);
  await page.setViewportSize({ width: 1600, height: 1000 });
  await open(page, "cam4");
  await expect(role(page, "colors-camera")).toHaveText("Cam 4");
  // The camera without the corrector has no button.
  await expect(block(page, "cam2")).toBeVisible();
  await expect(farby(page, "cam2")).toHaveCount(0);
  await expect(role(page, "codec-notice")).toHaveText("");

  const from = await count(request, "cam4");
  const g = await geometry(page, "lift");
  await page.mouse.move(g.x + 5, g.y + 5);
  await page.mouse.down();
  const t0 = Date.now();
  for (let i = 1; i <= 60; i++) {
    await page.mouse.move(g.x + 5, g.y + 5 - (g.r * 0.5 * i) / 60);
    await page.waitForTimeout(15);
  }
  await page.mouse.up();
  const took = Date.now() - t0;
  // Half a radius up: red to 0.25 (the mouse lands on whole pixels), the average of the three kept.
  await expect(role(page, "color-lift-rgb")).toHaveText(/^R 0,25 · G -0,1[23] · B -0,1[23]$/);
  await expect
    .poll(async () => Math.abs((await colorWrites(request, "cam4", from)).at(-1).lift.red - 0.25))
    .toBeLessThan(0.004);
  const writes = await colorWrites(request, "cam4", from);
  expect(writes.length).toBeGreaterThan(3);
  expect(writes.length).toBeLessThanOrEqual(Math.ceil(took / 100) + 2);
  for (const w of writes) expect(Object.keys(w)).toEqual(["lift"]);
  // The point followed the hand and stays there after the next polls.
  await page.waitForTimeout(4500);
  await expect(role(page, "color-lift-rgb")).toHaveText(/^R 0,25 · G -0,1[23] · B -0,1[23]$/);
  const p = await role(page, "color-lift-point").boundingBox();
  expect(Math.abs(p.y + p.height / 2 - (g.y - g.r * 0.5))).toBeLessThan(3);

  // A touch alone changes nothing.
  const still = await count(request, "cam4");
  const gamma = await geometry(page, "gamma");
  await page.mouse.click(gamma.x + gamma.r * 0.6, gamma.y);
  await page.waitForTimeout(300);
  expect(await count(request, "cam4")).toBe(still);

  // The luma slider, the knobs, the keyboard.
  await role(page, "color-gain-luma").fill("2.5");
  await expect.poll(async () => (await colorWrites(request, "cam4")).at(-1)).toEqual({ gain: { luma: 2.5 } });
  await expect(role(page, "color-gain-luma-val")).toHaveText("2,50");
  await role(page, "color-contrast").fill("1.8");
  await expect.poll(async () => (await colorWrites(request, "cam4")).at(-1)).toEqual({ contrast: { adjust: 1.8 } });
  await role(page, "color-saturation").fill("0.5");
  await expect.poll(async () => (await colorWrites(request, "cam4")).at(-1)).toEqual({ saturation: 0.5 });
  await role(page, "color-hue").fill("-0.25");
  await expect.poll(async () => (await colorWrites(request, "cam4")).at(-1)).toEqual({ hue: -0.25 });
  await role(page, "color-gamma-wheel").press("ArrowUp");
  await expect
    .poll(async () => (await colorWrites(request, "cam4")).at(-1))
    .toEqual({ gamma: { red: 0.02, green: -0.01, blue: -0.01 } });

  // Every control of the sheet is its own in the usage log.
  const bad = await page.evaluate(() => {
    const sel = document.documentElement.getAttribute("data-usage-controls") || "";
    return [...document.querySelectorAll(`[data-role="colors"] :is(${sel})`)]
      .filter((el) => !el.getAttribute("data-role"))
      .map((el) => el.outerHTML.slice(0, 120));
  });
  expect(bad).toEqual([]);

  await page.screenshot({ path: process.env.WHEELS_SHOT || info.outputPath("wheels.png") });

  // One wheel's reset leaves the others; the reset of all clears them.
  await role(page, "color-lift-reset").click();
  await expect(role(page, "color-lift-rgb")).toHaveText("R 0,00 · G 0,00 · B 0,00");
  await expect(role(page, "color-gain-luma-val")).toHaveText("2,50");
  await expect.poll(async () => (await colorWrites(request, "cam4")).at(-1)).toEqual({ lift: wheel(0) });
  await role(page, "color-reset-all").click();
  await expect(role(page, "color-gain-luma-val")).toHaveText("1,00");
  await expect(role(page, "color-contrast-val")).toHaveText("1,00");
  await expect.poll(async () => (await colorWrites(request, "cam4")).at(-1)).toEqual({ reset: true });
  // Nothing went to the other cameras.
  expect((await colorWrites(request, "cam1")).filter(Boolean)).toEqual([]);
  gate.assertClean();
});

test("the last value of a drag is written even when the wheels are closed at once, console clean (shading#83)", async ({ page, request }) => {
  const gate = consoleGate(page);
  await open(page, "cam4");
  await request.post(`${STUBS.cam4}/__write`, { data: { delayMs: 400 } });
  const g = await geometry(page, "offset");
  await page.mouse.move(g.x, g.y);
  await page.mouse.down();
  await page.mouse.move(g.x + g.r * 0.2, g.y);
  await page.waitForTimeout(150);
  await page.mouse.move(g.x, g.y - g.r * 0.4);
  await page.mouse.up();
  await page.keyboard.press("Escape");
  await expect(role(page, "colors")).toHaveCount(0);
  await expect(farby(page, "cam4")).toBeFocused();
  // The mouse lands on whole pixels: 0.4 of the radius up is red 0.2 to about a pixel (0.006).
  await expect
    .poll(async () => Math.abs(((await colorWrites(request, "cam4")).at(-1)?.offset?.red ?? 9) - 0.2))
    .toBeLessThan(0.01);
  const { offset } = (await colorWrites(request, "cam4")).at(-1);
  expect(offset.green).toBe(offset.blue);
  expect(offset.green).toBeLessThan(0);
  gate.assertClean();
});

test("a value set elsewhere shows while another control is in use, and a touch alone leaves a value beyond the rim, console clean (shading#83)", async ({ page, request }) => {
  const gate = consoleGate(page);
  await open(page, "cam4");
  await role(page, "color-gain-luma").fill("2.5");
  await expect(role(page, "color-gain-luma-val")).toHaveText("2,50");
  await expect.poll(async () => (await colorWrites(request, "cam4")).at(-1)).toEqual({ gain: { luma: 2.5 } });
  await page.waitForTimeout(500);
  // Another device sets the gain and the lift (beyond the wheel's rim) while this one drags the
  // hue, whose writes keep the shown values held.
  const far = { red: 1.8, green: -0.9, blue: -0.9, luma: 0 };
  await setState(request, "cam4", { color: { ...neutral(true), gain: { ...wheel(1), luma: 0.5 }, lift: far } });
  await expect(async () => {
    const hue = await role(page, "color-hue").inputValue();
    await role(page, "color-hue").fill(hue === "0.3" ? "0.2" : "0.3");
    await expect(role(page, "color-gain-luma-val")).toHaveText("0,50", { timeout: 300 });
  }).toPass({ timeout: 10000, intervals: [100] });

  await expect(role(page, "color-lift-rgb")).toHaveText("R 1,80 · G -0,90 · B -0,90");
  await page.waitForTimeout(500);
  const from = await count(request, "cam4");
  const g = await geometry(page, "lift");
  await role(page, "color-lift-wheel").evaluate((el) =>
    el.addEventListener("pointerdown", (e) => (window.__press = { id: e.pointerId, x: e.clientX, y: e.clientY })),
  );
  await page.mouse.move(g.x, g.y);
  await page.mouse.down();
  // A finger's touch may send a move of nothing.
  await role(page, "color-lift-wheel").evaluate((el) => {
    const at = window.__press;
    el.dispatchEvent(
      new PointerEvent("pointermove", { pointerId: at.id, isPrimary: true, bubbles: true, clientX: at.x, clientY: at.y }),
    );
  });
  await page.waitForTimeout(400);
  await page.mouse.up();
  expect(await count(request, "cam4")).toBe(from);
  await expect(role(page, "color-lift-rgb")).toHaveText("R 1,80 · G -0,90 · B -0,90");
  gate.assertClean();
});

test("with ProRes a notice offers Blackmagic RAW; it asks first, names a refusal, and is off in program, console clean (shading#83)", async ({ page, request }) => {
  const gate = consoleGate(page);
  await open(page, "cam1");
  const notice = role(page, "codec-notice");
  await expect(notice).toHaveText("Farby sa v obraze prejavia iba s kodekom Blackmagic RAW.");
  const calls = async () => (await request.get(`${STUBS.cam1}/__codec`)).json();

  // A wheel never switches the codec.
  await role(page, "color-gain-luma").fill("1.5");
  await expect.poll(async () => (await colorWrites(request, "cam1")).at(-1)).toEqual({ gain: { luma: 1.5 } });
  expect(await calls()).toBe(0);

  // Asked first; "Zrušiť" does nothing.
  await role(page, "codec-switch").click();
  await expect(notice).toContainText("na chvíľu preblikne");
  await role(page, "codec-switch-no").click();
  await expect(role(page, "codec-switch")).toBeVisible();
  await expect(role(page, "colors")).toBeFocused();
  expect(await calls()).toBe(0);

  // The camera records: the relay refuses, the panel says why.
  await request.post(`${STUBS.cam1}/__codec`, { data: { refuse: "recording" } });
  await role(page, "codec-switch").click();
  await role(page, "codec-switch-yes").click();
  await expect(notice).toHaveText("Kamera nahráva: kodek sa počas nahrávania neprepína.");
  expect(await calls()).toBe(1);

  // The refusal belongs to that moment: once the camera is offline, the line says that.
  await setState(request, "cam1", { online: false, color: null });
  await expect(notice).toHaveText("Kamera teraz farby nehlási.", { timeout: 10000 });
  await setState(request, "cam1", { online: true, color: neutral(false) });
  await expect(notice).toHaveText("Farby sa v obraze prejavia iba s kodekom Blackmagic RAW.", { timeout: 10000 });

  // In program the switch is off (and the service refuses it on its own).
  await request.post(`${STUBS.cam1}/__tally`, { data: { pgm: 1 } });
  await expect(role(page, "codec-switch")).toBeDisabled({ timeout: 10000 });
  const direct = await (await request.post(`${SVC}/api/cameras/cam1/raw-codec`)).json();
  expect(direct).toEqual({ ok: false, refusal: "in-program" });
  expect(await calls()).toBe(1);
  await request.post(`${STUBS.cam1}/__tally`, { data: { pgm: 0 } });
  await expect(role(page, "codec-switch")).toBeEnabled({ timeout: 10000 });

  // Switched: the notice goes.
  await request.post(`${STUBS.cam1}/__codec`, { data: { refuse: null } });
  await role(page, "codec-switch").click();
  await role(page, "codec-switch-yes").click();
  await expect(notice).toHaveText("");
  await expect(role(page, "codec-switch")).toBeHidden();
  gate.assertClean();
});

test("a value the camera did not take is named and goes back; an offline camera turns the wheels off and nothing in its card moves, console clean (shading#83)", async ({ page, request }) => {
  const gate = consoleGate(page);
  await open(page, "cam4");
  await request.post(`${STUBS.cam4}/__write`, { data: { refuse: true, reason: "camera-kept-value" } });
  await role(page, "color-gain-luma").fill("3");
  await expect(role(page, "colors-trouble")).toHaveText("Kamera zápis prijala, ale ponechala si pôvodnú hodnotu");
  await expect(role(page, "color-gain-luma-val")).toHaveText("1,00");

  const rows = block(page, "cam4").locator(".rows");
  const pill = block(page, "cam4").locator(".pane-pill");
  const before = [await rows.boundingBox(), await pill.boundingBox()];
  await setState(request, "cam4", { online: false, color: null });
  await expect(block(page, "cam4")).toHaveClass(/disabled/, { timeout: 10000 });
  await expect(role(page, "codec-notice")).toHaveText("Kamera teraz farby nehlási.");
  await expect(role(page, "color-reset-all")).toBeDisabled();
  await expect(role(page, "color-gain-luma")).toBeDisabled();
  await expect(farby(page, "cam4")).toBeDisabled();
  expect([await rows.boundingBox(), await pill.boundingBox()]).toEqual(before);
  await role(page, "colors-close").click();
  await expect(role(page, "colors")).toHaveCount(0);
  gate.assertClean();
});

test("a preset stores the colours and gives them back, console clean (shading#83)", async ({ page, request }) => {
  const gate = consoleGate(page);
  const url = `${SVC}/api/presets/Farby`;
  await request.delete(url);
  await setState(request, "cam4", { color: { ...neutral(true), saturation: 0.4 } });
  await page.goto(`${SVC}/`);
  await waitForApp(page);
  await expect
    .poll(async () => (await (await request.put(url)).json()).saved?.cameras.cam4?.color?.saturation, { timeout: 10000 })
    .toBe(0.4);
  await setState(request, "cam4", { color: neutral(true) });
  await role(page, "presets-open").click();
  await page.locator('[data-role="preset-row"][data-name="Farby"] [data-role="preset-recall-all"]').click();
  await expect(page.locator('[data-role="preset-result"][data-id="cam4"]')).toHaveText("Cam 4: nastavené");
  const last = (await colorWrites(request, "cam4")).at(-1);
  expect(last.saturation).toBe(0.4);
  expect(last.lift).toEqual(wheel(0));
  await request.delete(url);
  gate.assertClean();
});

test("on a phone the wheels fit without sideways scrolling and no notice moves them, console clean (shading#83)", async ({ page, request }, info) => {
  const gate = consoleGate(page);
  await page.setViewportSize({ width: 390, height: 844 });
  await open(page, "cam1");
  const over = await role(page, "colors").evaluate((el) => {
    const box = el.getBoundingClientRect();
    const out = [...el.querySelectorAll("button:not([hidden]), input, .wheel, .wrgb, .kval")]
      .filter((c) => c.getBoundingClientRect().right > box.right + 0.5 || c.getBoundingClientRect().left < box.left - 0.5)
      .map((c) => c.getAttribute("data-role"));
    return { sideways: el.scrollWidth - el.clientWidth, out };
  });
  expect(over).toEqual({ sideways: 0, out: [] });
  // The wheels stay under the finger whatever the lines above them say.
  const top = () =>
    role(page, "colors").evaluate((el) => {
      const cut = [...el.querySelectorAll(".codec, .ctrouble")].filter((c) => c.scrollHeight > c.clientHeight);
      const wheels = el.querySelector(".wheels").getBoundingClientRect().top;
      return { wheels: Math.round(wheels - el.getBoundingClientRect().top + el.scrollTop), cut: cut.length };
    });
  await expect(role(page, "codec-switch")).toBeVisible();
  const start = await top();
  expect(start.cut).toBe(0);
  await page.screenshot({ path: info.outputPath("wheels-phone.png") });
  await role(page, "codec-switch").click();
  await expect(role(page, "codec-switch-yes")).toBeVisible();
  expect(await top()).toEqual(start);
  await request.post(`${STUBS.cam1}/__codec`, { data: { refuse: "no-raw-codec" } });
  await role(page, "codec-switch-yes").click();
  await expect(role(page, "codec-notice")).toHaveText("Kamera pri tomto rozlíšení a snímkovaní Blackmagic RAW neponúka.");
  expect(await top()).toEqual(start);
  await request.post(`${STUBS.cam1}/__write`, { data: { refuse: true, reason: "camera-kept-value" } });
  await role(page, "color-gain-luma").fill("3");
  await expect(role(page, "colors-trouble")).not.toHaveText("");
  expect(await top()).toEqual(start);
  await request.post(`${STUBS.cam1}/__write`, { data: { refuse: false } });
  await setState(request, "cam1", { color: neutral(true) });
  await expect(role(page, "codec-notice")).toHaveText("", { timeout: 10000 });
  expect(await top()).toEqual(start);
  gate.assertClean();
});

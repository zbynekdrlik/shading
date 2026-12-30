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

/** A wheel's three fields as one text. */
async function rgb(page, key) {
  const v = async (c) => role(page, `color-${key}-${c}`).inputValue();
  return `R ${await v("red")} · G ${await v("green")} · B ${await v("blue")}`;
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
  // Half a radius of the hand up is a quarter of the wheel: red to 0.025, the average kept.
  await expect.poll(() => rgb(page, "lift")).toMatch(/^R 0,02[456] · G -0,01[23] · B -0,01[23]$/);
  await expect
    .poll(async () => Math.abs((await colorWrites(request, "cam4", from)).at(-1).lift.red - 0.025))
    .toBeLessThan(0.002);
  const writes = await colorWrites(request, "cam4", from);
  expect(writes.length).toBeGreaterThan(3);
  expect(writes.length).toBeLessThanOrEqual(Math.ceil(took / 100) + 2);
  for (const w of writes) expect(Object.keys(w)).toEqual(["lift"]);
  // The point went half as far as the hand and stays there after the next polls.
  await page.waitForTimeout(4500);
  await expect.poll(() => rgb(page, "lift")).toMatch(/^R 0,02[456] · G -0,01[23] · B -0,01[23]$/);
  const p = await role(page, "color-lift-point").boundingBox();
  expect(Math.abs(p.y + p.height / 2 - (g.y - g.r * 0.25))).toBeLessThan(3);

  // A touch alone changes nothing.
  const still = await count(request, "cam4");
  const gamma = await geometry(page, "gamma");
  await page.mouse.click(gamma.x + gamma.r * 0.6, gamma.y);
  await page.waitForTimeout(300);
  expect(await count(request, "cam4")).toBe(still);

  // The luma slider, the knobs, the keyboard.
  await role(page, "color-gain-luma").fill("1.25");
  await expect.poll(async () => (await colorWrites(request, "cam4")).at(-1)).toEqual({ gain: { luma: 1.25 } });
  await expect(role(page, "color-gain-luma-val")).toHaveValue("1,250");
  await role(page, "color-contrast").fill("1.8");
  await expect.poll(async () => (await colorWrites(request, "cam4")).at(-1)).toEqual({ contrast: { adjust: 1.8 } });
  await role(page, "color-saturation").fill("0.5");
  await expect.poll(async () => (await colorWrites(request, "cam4")).at(-1)).toEqual({ saturation: 0.5 });
  await role(page, "color-hue").fill("-0.25");
  await expect.poll(async () => (await colorWrites(request, "cam4")).at(-1)).toEqual({ hue: -0.25 });
  await role(page, "color-gamma-wheel").press("ArrowUp");
  await expect
    .poll(async () => (await colorWrites(request, "cam4")).at(-1))
    .toEqual({ gamma: { red: 0.002, green: -0.001, blue: -0.001 } });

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
  await expect.poll(() => rgb(page, "lift")).toMatch("R 0,000 · G 0,000 · B 0,000");
  await expect(role(page, "color-gain-luma-val")).toHaveValue("1,250");
  await expect.poll(async () => (await colorWrites(request, "cam4")).at(-1)).toEqual({ lift: wheel(0) });
  await role(page, "color-reset-all").click();
  await expect(role(page, "color-gain-luma-val")).toHaveValue("1,000");
  await expect(role(page, "color-contrast-val")).toHaveValue("1,000");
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
  // 0.4 of the radius up is a fifth of the wheel: red 0.02.
  await expect
    .poll(async () => Math.abs(((await colorWrites(request, "cam4")).at(-1)?.offset?.red ?? 9) - 0.02))
    .toBeLessThan(0.002);
  const { offset } = (await colorWrites(request, "cam4")).at(-1);
  expect(offset.green).toBe(offset.blue);
  expect(offset.green).toBeLessThan(0);
  gate.assertClean();
});

test("a value set elsewhere shows while another control is in use, and a touch alone leaves a value beyond the rim, console clean (shading#83)", async ({ page, request }) => {
  const gate = consoleGate(page);
  await open(page, "cam4");
  await role(page, "color-gain-luma").fill("1.25");
  await expect(role(page, "color-gain-luma-val")).toHaveValue("1,250");
  await expect.poll(async () => (await colorWrites(request, "cam4")).at(-1)).toEqual({ gain: { luma: 1.25 } });
  await page.waitForTimeout(500);
  // Another device sets the gain and the lift (beyond the wheel's rim) while this one drags the
  // hue, whose writes keep the shown values held.
  const far = { red: 1.8, green: -0.9, blue: -0.9, luma: 0 };
  await setState(request, "cam4", { color: { ...neutral(true), gain: { ...wheel(1), luma: 0.5 }, lift: far } });
  await expect(async () => {
    const hue = await role(page, "color-hue").inputValue();
    await role(page, "color-hue").fill(hue === "0.3" ? "0.2" : "0.3");
    await expect(role(page, "color-gain-luma-val")).toHaveValue("0,500", { timeout: 300 });
  }).toPass({ timeout: 10000, intervals: [100] });

  await expect.poll(() => rgb(page, "lift")).toMatch("R 1,800 · G -0,900 · B -0,900");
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
  await expect.poll(() => rgb(page, "lift")).toMatch("R 1,800 · G -0,900 · B -0,900");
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
  await role(page, "color-gain-luma").fill("1.4");
  await expect(role(page, "colors-trouble")).toHaveText("Kamera zápis prijala, ale ponechala si pôvodnú hodnotu");
  await expect(role(page, "color-gain-luma-val")).toHaveValue("1,000");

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
  const written = (await colorWrites(request, "cam4")).at(-1);
  expect(written.saturation).toBe(0.4);
  expect(written.lift).toEqual(wheel(0));
  await request.delete(url);
  gate.assertClean();
});

const last = async (request, id) => (await colorWrites(request, id)).at(-1);

// The look the owner approved on cam5: its values live in the third decimal.
const APPROVED = {
  ...neutral(true),
  lift: { red: -0.0025, green: 0, blue: 0.005, luma: 0 },
  gamma: { red: 0.008, green: 0, blue: -0.008, luma: 0 },
  gain: { red: 1.004, green: 1, blue: 0.996, luma: 1 },
};

for (const [where, size] of [["the desk", { width: 1600, height: 1000 }], ["a phone", { width: 390, height: 844 }]]) {
  test(`every number can be typed, on ${where}: comma, dot, minus, the camera's whole range, Escape, and a new state meanwhile, console clean (shading#83)`, async ({ page, request }) => {
    const gate = consoleGate(page);
    await page.setViewportSize(size);
    await open(page, "cam4");
    const type = async (r, text) => {
      await role(page, r).click();
      await page.keyboard.type(text);
    };

    // The click selects the old number; Enter writes only the typed part.
    await type("color-lift-red", "0,25");
    await page.keyboard.press("Enter");
    await expect.poll(() => last(request, "cam4")).toEqual({ lift: { red: 0.25 } });
    await expect(role(page, "color-lift-red")).toHaveValue("0,250");
    await expect(role(page, "colors")).toBeFocused();
    // Leaving the field writes too; the minus and the dot.
    await type("color-offset-blue", "-7.5");
    await page.keyboard.press("Tab");
    await expect.poll(() => last(request, "cam4")).toEqual({ offset: { blue: -7.5 } });
    // Beyond the slider's span, inside the camera's range.
    await type("color-gain-luma-val", "12");
    await page.keyboard.press("Enter");
    await expect.poll(() => last(request, "cam4")).toEqual({ gain: { luma: 12 } });
    await expect(role(page, "color-gain-luma-val")).toHaveValue("12,000");
    for (const [r, text, body] of [
      ["color-contrast-val", "1,4", { contrast: { adjust: 1.4 } }],
      ["color-saturation-val", "0.6", { saturation: 0.6 }],
      ["color-hue-val", "-0,3", { hue: -0.3 }],
    ]) {
      await type(r, text);
      await page.keyboard.press("Enter");
      await expect.poll(() => last(request, "cam4")).toEqual(body);
    }

    // From here nothing may be written: visiting a field, Escape, out of range, no number.
    const from = await count(request, "cam4");
    await role(page, "color-gamma-green").click();
    await page.keyboard.press("Tab");
    await type("color-gamma-green", "1,5");
    await page.keyboard.press("Escape");
    await expect(role(page, "color-gamma-green")).toHaveValue("0,000");
    await expect(role(page, "colors")).toBeVisible();
    await type("color-gamma-green", "4,01");
    await page.keyboard.press("Enter");
    const range = role(page, "color-gamma-green-range");
    await expect(range).toHaveText("Zadaj číslo od -4 do 4");
    await expect(role(page, "color-gamma-green")).toBeFocused();
    await expect(role(page, "color-gamma-green")).toHaveValue("4,01");
    const [bubble, sheet] = [await range.boundingBox(), await role(page, "colors").boundingBox()];
    expect(bubble.x).toBeGreaterThanOrEqual(sheet.x);
    expect(bubble.x + bubble.width).toBeLessThanOrEqual(sheet.x + sheet.width);
    // Left with it: the old number is back and the range is named for a while.
    await page.keyboard.press("Tab");
    await expect(role(page, "color-gamma-green")).toHaveValue("0,000");
    await expect(range).toBeVisible();
    await expect(range).toBeHidden({ timeout: 10000 });
    await type("color-hue-val", "abc");
    await page.keyboard.press("Tab");
    await expect(role(page, "color-hue-val")).toHaveValue("-0,300");
    expect(await count(request, "cam4")).toBe(from);

    // A new state does not reach the field being typed in, only the others.
    await type("color-gamma-green", "-0,");
    await setState(request, "cam4", { color: { ...neutral(true), gamma: { ...wheel(0), green: 1.5, red: 1.1 } } });
    await expect(role(page, "color-gamma-red")).toHaveValue("1,100", { timeout: 10000 });
    await expect(role(page, "color-gamma-green")).toHaveValue("-0,");
    await page.keyboard.type("75");
    await page.keyboard.press("Enter");
    await expect.poll(() => last(request, "cam4")).toEqual({ gamma: { green: -0.75 } });
    await expect(role(page, "color-gamma-green")).toHaveValue("-0,750");

    // The camera goes offline over a refused number: neither it nor its message stays.
    await type("color-gamma-green", "9");
    await page.keyboard.press("Enter");
    await expect(range).toBeVisible();
    await setState(request, "cam4", { online: false, color: null });
    await expect(role(page, "color-gamma-green")).toBeDisabled({ timeout: 10000 });
    await expect(range).toBeHidden();
    await expect(role(page, "color-gamma-green")).toHaveValue("-0,750");
    gate.assertClean();
  });

  test(`contrast, saturation and hue have their own reset and "Vrátiť" brings the look back, on ${where}, console clean (shading#83)`, async ({ page, request }) => {
    const gate = consoleGate(page);
    await page.setViewportSize(size);
    const look = {
      ...neutral(true), lift: { red: 0.2, green: -0.1, blue: -0.1, luma: 0.05 }, gain: { ...wheel(1), luma: 1.5 },
      contrast: { adjust: 1.4, pivot: 0.4 }, hue: 0.3, saturation: 0.6,
    };
    const { active, ...values } = look;
    await setState(request, "cam4", { color: look });
    await open(page, "cam4");
    const undo = role(page, "color-undo");
    const reset = role(page, "color-reset-all");
    await expect(role(page, "color-saturation-val")).toHaveValue("0,600", { timeout: 10000 });
    await expect(undo).toBeHidden();
    await expect(reset).toHaveText("Vynulovať farby");
    const place = await role(page, "color-lift-wheel").boundingBox();

    // A second tap does not lose the look, and the camera's own report neither.
    await reset.click();
    await expect.poll(() => last(request, "cam4")).toEqual({ reset: true });
    await expect(role(page, "color-lift-red")).toHaveValue("0,000");
    await expect(undo).toBeVisible();
    await reset.click();
    await page.waitForTimeout(4500);
    expect(await role(page, "color-lift-wheel").boundingBox()).toEqual(place);
    await undo.click();
    await expect.poll(() => last(request, "cam4")).toEqual(values);
    await expect(role(page, "color-lift-red")).toHaveValue("0,200");
    await expect(undo).toBeHidden();
    await expect(role(page, "colors")).toBeFocused();

    // The step back did not get through: it is offered again.
    await reset.click();
    await expect.poll(() => last(request, "cam4")).toEqual({ reset: true });
    await page.waitForTimeout(500);
    await request.post(`${STUBS.cam4}/__write`, { data: { refuse: true, reason: "camera-kept-value" } });
    await undo.click();
    await expect(role(page, "colors-trouble")).not.toHaveText("");
    await expect(undo).toBeVisible();
    await request.post(`${STUBS.cam4}/__write`, { data: { refuse: false } });
    await undo.click();
    await expect(role(page, "color-lift-red")).toHaveValue("0,200");
    await expect(role(page, "colors-trouble")).toHaveText("", { timeout: 10000 });
    await expect(undo).toBeHidden();

    // A number begun after the reset is dropped by "Vrátiť", not written.
    await reset.click();
    await expect.poll(() => last(request, "cam4")).toEqual({ reset: true });
    const before = await count(request, "cam4");
    await role(page, "color-hue-val").click();
    await page.keyboard.type("1");
    await undo.click();
    await expect.poll(() => last(request, "cam4")).toEqual(values);
    expect(await count(request, "cam4")).toBe(before + 1);
    await expect(role(page, "color-hue-val")).toHaveValue("0,300");
    await reset.click();
    await expect(undo).toBeVisible();
    await role(page, "color-hue-val").click();
    await page.keyboard.type("99");
    await page.keyboard.press("Enter");
    await expect(role(page, "color-hue-val-range")).toBeVisible();
    await undo.click();
    await expect(role(page, "color-hue-val-range")).toBeHidden();
    await expect(role(page, "color-hue-val")).toHaveValue("0,300");

    // The next change ends it, and so does one from elsewhere, and closing the sheet.
    await reset.click();
    await expect(undo).toBeVisible();
    await role(page, "color-hue").fill("0.2");
    await expect(undo).toBeHidden();
    await reset.click();
    await expect(undo).toBeVisible();
    await expect.poll(() => last(request, "cam4")).toEqual({ reset: true });
    await page.waitForTimeout(500);
    await setState(request, "cam4", { color: look });
    await expect(role(page, "color-saturation-val")).toHaveValue("0,600", { timeout: 10000 });

    for (const [k, body, shown] of [
      ["contrast", { contrast: { adjust: 1, pivot: 0.5 } }, "1,000"],
      ["saturation", { saturation: 1 }, "1,000"],
      ["hue", { hue: 0 }, "0,000"],
    ]) {
      await role(page, `color-${k}-reset`).click();
      await expect.poll(() => last(request, "cam4")).toEqual(body);
      await expect(role(page, `color-${k}-val`)).toHaveValue(shown);
    }
    await expect(role(page, "color-gain-luma-val")).toHaveValue("1,500");
    await reset.click();
    await expect(undo).toBeVisible();
    await page.waitForTimeout(500);
    await setState(request, "cam4", { color: { ...neutral(true), saturation: 0.9 } });
    await expect(undo).toBeHidden({ timeout: 10000 });
    await reset.click();
    await expect(undo).toBeVisible();
    await role(page, "colors-close").click();
    await farby(page, "cam4").click();
    await expect(role(page, "colors")).toBeVisible();
    await expect(undo).toBeHidden();
    gate.assertClean();
  });
}

for (const [where, size] of [["the desk", { width: 1600, height: 1000 }], ["a phone", { width: 390, height: 844 }]]) {
  test(`the third decimal is shown, fits and can be typed, on ${where}, console clean (shading#83)`, async ({ page, request }, info) => {
    const gate = consoleGate(page);
    await page.setViewportSize(size);
    await setState(request, "cam4", { color: APPROVED });
    await open(page, "cam4");
    await expect(role(page, "color-lift-blue")).toHaveValue("0,005", { timeout: 10000 });
    await expect(role(page, "color-gamma-blue")).toHaveValue("-0,008");
    await expect(role(page, "color-gain-red")).toHaveValue("1,004");
    await expect(role(page, "color-gain-blue")).toHaveValue("0,996");
    await role(page, "colors").evaluate((el) => el.scrollTo(0, el.querySelector(".wheels").offsetTop));
    await page.screenshot({ path: info.outputPath("approved.png") });

    // Visiting a field writes nothing; the typed third decimal is written as it is.
    const from = await count(request, "cam4");
    await role(page, "color-lift-red").click();
    await page.keyboard.press("Tab");
    await page.waitForTimeout(300);
    expect(await count(request, "cam4")).toBe(from);
    await role(page, "color-offset-green").click();
    await page.keyboard.type("0,005");
    await page.keyboard.press("Enter");
    await expect.poll(() => last(request, "cam4")).toEqual({ offset: { green: 0.005 } });
    await expect(role(page, "color-offset-green")).toHaveValue("0,005");

    // No number is cut in its field.
    for (const v of [-0.125, -0.008]) {
      await setState(request, "cam4", {
        color: { ...neutral(true), lift: wheel(v), gamma: wheel(v), offset: wheel(v), hue: v, gain: wheel(15.875), contrast: { adjust: 1.888, pivot: 0.5 } },
      });
      await expect(role(page, "color-offset-luma-val")).toHaveValue(`${v}`.replace(".", ","), { timeout: 10000 });
      const cut = await page.evaluate(() =>
        [...document.querySelectorAll(".colors .num")].filter((e) => e.scrollWidth > e.clientWidth).map((e) => e.dataset.role),
      );
      expect(cut).toEqual([]);
    }
    gate.assertClean();
  });
}

test("a typed number is written before the control that is touched next, also when the browser keeps the focus in the field, console clean (shading#83)", async ({ page, request }) => {
  const gate = consoleGate(page);
  await open(page, "cam4");
  // The service has polled this test's state, not the one before it.
  await expect.poll(() => rgb(page, "lift"), { timeout: 10000 }).toBe("R 0,000 · G 0,000 · B 0,000");
  const from = await count(request, "cam4");
  // An iPhone does not move the focus to a tapped button.
  await page.evaluate(() => document.addEventListener("mousedown", (e) => e.preventDefault(), true));
  await role(page, "color-lift-red").focus();
  await page.keyboard.type("0,6");
  const g = await geometry(page, "lift");
  await page.mouse.move(g.x, g.y);
  await page.mouse.down();
  await page.mouse.move(g.x, g.y - g.r * 0.1);
  await page.mouse.up();
  await expect.poll(async () => (await last(request, "cam4")).lift.green).toBeDefined();
  // The drag goes on from the typed value: its average (0.2) stays.
  const { lift } = await last(request, "cam4");
  expect(Math.abs((lift.red + lift.green + lift.blue) / 3 - 0.2)).toBeLessThan(0.002);

  await role(page, "color-hue-val").focus();
  await page.keyboard.type("0,5");
  await role(page, "color-reset-all").click();
  await expect.poll(() => last(request, "cam4")).toEqual({ reset: true });
  await expect(role(page, "color-hue-val")).toHaveValue("0,000");
  await role(page, "color-undo").click();
  await expect.poll(async () => (await last(request, "cam4")).hue).toBe(0.5);
  await expect(role(page, "color-hue-val")).toHaveValue("0,500");
  expect(await count(request, "cam4")).toBeGreaterThan(from);

  // Closing writes it as well.
  await role(page, "color-saturation-val").focus();
  await page.keyboard.type("0,7");
  await role(page, "colors-close").click();
  await expect.poll(async () => (await last(request, "cam4")).saturation).toBe(0.7);
  gate.assertClean();
});

for (const [where, size] of [["a phone", { width: 390, height: 844 }], ["a tablet", { width: 768, height: 1024 }], ["a computer", { width: 1600, height: 1000 }]]) {
  test(`the brightness of a wheel has its own reset, which leaves its colour, on ${where}, console clean (shading#83)`, async ({ page, request }, info) => {
    const gate = consoleGate(page);
    await page.setViewportSize(size);
    const tuned = { red: 0.2, green: -0.1, blue: -0.1, luma: 0.05 };
    const look = { ...neutral(true), lift: tuned, gain: { red: 1.1, green: 1, blue: 0.9, luma: 1.5 } };
    await setState(request, "cam4", { color: look });
    await open(page, "cam4");
    await expect(role(page, "color-lift-luma-val")).toHaveValue("0,050");
    // Only now does the page show this look and not the one of the test before.
    const before = await rgb(page, "lift");
    await expect(role(page, "color-lift-reset")).toHaveAttribute("title", "Vynulovať celé koliesko");
    for (const key of ["lift", "gamma", "gain", "offset"]) {
      const reset = role(page, `color-${key}-luma-reset`);
      await expect(reset).toHaveAttribute("title", "Vynulovať jas");
      const box = await reset.boundingBox();
      expect(Math.min(box.width, box.height)).toBeGreaterThanOrEqual(44);
      // The slider beside it stays long enough for a finger.
      expect((await role(page, `color-${key}-luma`).boundingBox()).width).toBeGreaterThanOrEqual(80);
    }
    await role(page, "color-lift-luma-reset").click();
    await expect.poll(() => last(request, "cam4")).toEqual({ lift: { luma: 0 } });
    await expect(role(page, "color-lift-luma-val")).toHaveValue("0,000");
    expect(await rgb(page, "lift")).toBe(before);
    await role(page, "color-gain-luma-reset").click();
    await expect.poll(() => last(request, "cam4")).toEqual({ gain: { luma: 1 } });
    const has = (await (await request.get(`${STUBS.cam4}/api/state`)).json()).color;
    expect(has.lift).toEqual({ ...tuned, luma: 0 });
    expect(has.gain).toEqual({ ...look.gain, luma: 1 });
    await page.screenshot({ path: info.outputPath("luma-reset.png") });
    expect(await role(page, "colors").evaluate((el) => el.scrollWidth - el.clientWidth)).toBe(0);
    gate.assertClean();
  });
}

test("on a phone the wheels fit without sideways scrolling and no notice moves them, console clean (shading#83)", async ({ page, request }, info) => {
  const gate = consoleGate(page);
  await page.setViewportSize({ width: 390, height: 844 });
  await open(page, "cam1");
  const over = await role(page, "colors").evaluate((el) => {
    const box = el.getBoundingClientRect();
    const out = [...el.querySelectorAll("button:not([hidden]), input, .wheel, .wrgb")]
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
  // No number is cut in its field, the longest ones neither.
  await setState(request, "cam1", {
    color: { ...neutral(false), lift: { ...wheel(-1.88), luma: -2 }, gamma: wheel(-3.88), gain: wheel(15.88), offset: wheel(-7.88), hue: -0.88 },
  });
  await expect(role(page, "color-offset-luma-val")).toHaveValue("-7,880", { timeout: 10000 });
  const cut = await page.evaluate(() =>
    [...document.querySelectorAll(".colors .num")].filter((e) => e.scrollWidth > e.clientWidth).map((e) => e.dataset.role),
  );
  expect(cut).toEqual([]);
  await role(page, "codec-switch").click();
  await expect(role(page, "codec-switch-yes")).toBeVisible();
  expect(await top()).toEqual(start);
  await request.post(`${STUBS.cam1}/__codec`, { data: { refuse: "no-raw-codec" } });
  await role(page, "codec-switch-yes").click();
  await expect(role(page, "codec-notice")).toHaveText("Kamera pri tomto rozlíšení a snímkovaní Blackmagic RAW neponúka.");
  expect(await top()).toEqual(start);
  await request.post(`${STUBS.cam1}/__write`, { data: { refuse: true, reason: "camera-kept-value" } });
  await role(page, "color-gain-luma").fill("1.4");
  await expect(role(page, "colors-trouble")).not.toHaveText("");
  expect(await top()).toEqual(start);
  await request.post(`${STUBS.cam1}/__write`, { data: { refuse: false } });
  await setState(request, "cam1", { color: neutral(true) });
  await expect(role(page, "codec-notice")).toHaveText("", { timeout: 10000 });
  expect(await top()).toEqual(start);
  gate.assertClean();
});

test("on a tablet no number of the wheels is cut in its field, console clean (shading#83)", async ({ page, request }, info) => {
  const gate = consoleGate(page);
  await page.setViewportSize({ width: 768, height: 1024 });
  await open(page, "cam1");
  await setState(request, "cam1", {
    color: { ...neutral(true), lift: { ...wheel(-1.888), luma: -2 }, gamma: wheel(-3.888), gain: wheel(15.888), offset: wheel(-7.888), hue: -0.888 },
  });
  await expect(role(page, "color-offset-blue")).toHaveValue("-7,888", { timeout: 10000 });
  const cut = () =>
    page.evaluate(() =>
      [...document.querySelectorAll(".colors .num")].filter((e) => e.scrollWidth > e.clientWidth).map((e) => e.dataset.role),
    );
  const sideways = () => role(page, "colors").evaluate((el) => el.scrollWidth - el.clientWidth);
  await page.screenshot({ path: info.outputPath("wheels-tablet.png") });
  for (const width of [768, 841, 900, 1024, 1100, 1201, 1366]) {
    await page.setViewportSize({ width, height: 1024 });
    expect(await cut(), `${width} px`).toEqual([]);
    expect(await sideways(), `${width} px`).toBe(0);
  }
  gate.assertClean();
});

for (const [where, size] of [["the desk", { width: 1536, height: 730 }], ["a phone", { width: 390, height: 844 }]]) {
  test(`minus and plus move every number by one small step and quick presses add up, on ${where}, console clean (shading#147)`, async ({ page, request }, info) => {
    const gate = consoleGate(page);
    await page.setViewportSize(size);
    await open(page, "cam4");
    // Not the look of the test before any more.
    await expect(role(page, "color-lift-red")).toHaveValue("0,000", { timeout: 10000 });
    // The camera's old report is within the step; no press may be lost to it.
    for (let i = 0; i < 7; i++) await role(page, "color-lift-red-inc").click();
    await expect(role(page, "color-lift-red")).toHaveValue("0,014");
    await expect.poll(() => last(request, "cam4")).toEqual({ lift: { red: 0.014 } });
    await role(page, "color-lift-red-dec").click();
    await expect.poll(() => last(request, "cam4")).toEqual({ lift: { red: 0.012 } });
    for (const [r, body] of [
      ["color-gain-luma-inc", { gain: { luma: 1.01 } }],
      ["color-gamma-blue-dec", { gamma: { blue: -0.005 } }],
      ["color-contrast-inc", { contrast: { adjust: 1.01 } }],
      ["color-saturation-dec", { saturation: 0.99 }],
      ["color-hue-inc", { hue: 0.01 }],
    ]) {
      await role(page, r).click();
      await expect.poll(() => last(request, "cam4")).toEqual(body);
    }
    // After the camera's own reports the values stand.
    await page.waitForTimeout(4500);
    await expect(role(page, "color-lift-red")).toHaveValue("0,012");
    // A finger's size, nothing cut off sideways.
    const box = await role(page, "color-lift-red-inc").boundingBox();
    expect(Math.min(box.width, box.height)).toBeGreaterThanOrEqual(43.5);
    const wide = await role(page, "colors").evaluate((el) => el.scrollWidth - el.clientWidth);
    expect(wide).toBeLessThanOrEqual(0);
    const cut = await role(page, "color-gain-red").evaluate((el) => el.scrollWidth - el.clientWidth);
    expect(cut).toBeLessThanOrEqual(0);
    await page.screenshot({ path: info.outputPath("steps.png") });
    gate.assertClean();
  });
}

test("the colours go to another camera with one press and back with one, its white stays, console clean (shading#146)", async ({ page, request }) => {
  const gate = consoleGate(page);
  await setState(request, "cam4", { color: APPROVED });
  await setState(request, "cam1", { color: { ...neutral(true), saturation: 0.8 } });
  await open(page, "cam1");
  await expect(role(page, "color-saturation-val")).toHaveValue("0,800", { timeout: 10000 });
  await role(page, "colors-close").click();
  await farby(page, "cam4").click();
  await expect(role(page, "color-gain-red")).toHaveValue("1,004", { timeout: 10000 });
  // cam2 reports no colours, so it is not offered.
  await expect(role(page, "color-give-cam1")).toHaveText("Cam 1");
  await expect(role(page, "color-give-cam2")).toHaveCount(0);
  const from = (await (await request.get(`${STUBS.cam1}/__recorded`)).json()).length;
  await role(page, "color-give-cam1").click();
  await expect(role(page, "color-given")).toHaveText("Farby má aj Cam 1");
  await expect.poll(async () => (await last(request, "cam1"))?.gain?.red).toBe(1.004);
  const got = (await (await request.get(`${STUBS.cam1}/__recorded`)).json()).slice(from);
  expect(got).toHaveLength(1);
  for (const key of ["iso", "kelvin", "tint", "shutter", "apertureNorm"]) expect(got[0][key] ?? null).toBeNull();
  await role(page, "color-give-back").click();
  await expect(role(page, "color-given")).toHaveText("Cam 1 má späť svoje farby");
  await expect.poll(async () => (await last(request, "cam1")).saturation).toBe(0.8);
  await expect(role(page, "color-give-back")).toBeHidden();
  gate.assertClean();
});

test("a preset gives one camera's colours to another and says which camera has some, console clean (shading#146)", async ({ page, request }) => {
  const gate = consoleGate(page);
  const url = `${SVC}/api/presets/Vzhlad`;
  await request.delete(url);
  await setState(request, "cam4", { color: APPROVED });
  await page.goto(`${SVC}/`);
  await waitForApp(page);
  await expect
    .poll(async () => {
      const { cam1, cam4 } = (await (await request.put(url)).json()).saved?.cameras ?? {};
      return [cam1?.color?.saturation, cam4?.color?.gain?.red];
    }, { timeout: 10000 })
    .toEqual([1, 1.004]);
  await role(page, "presets-open").click();
  const row = page.locator('[data-role="preset-row"][data-name="Vzhlad"]');
  await expect(row.locator(".pcams")).toHaveText("cam1 bez farieb, cam2 bez farieb, cam4 s farbami");
  const from = (await (await request.get(`${STUBS.cam1}/__recorded`)).json()).length;
  await row.locator('[data-role="preset-look"]').selectOption({ label: "Iba farby z Cam 4" });
  await row.locator('[data-role="preset-camera"]').selectOption("cam1");
  await row.locator('[data-role="preset-recall-one"]').click();
  await expect(page.locator('[data-role="preset-result"][data-id="cam1"]')).toHaveText("Cam 1: nastavené");
  const got = (await (await request.get(`${STUBS.cam1}/__recorded`)).json()).slice(from);
  expect(got).toHaveLength(1);
  expect(got[0].color.gain.red).toBe(1.004);
  expect(got[0].iso ?? null).toBeNull();
  expect(got[0].kelvin ?? null).toBeNull();
  await request.delete(url);
  gate.assertClean();
});

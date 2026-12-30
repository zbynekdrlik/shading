// @ts-check
// shading#90: the automatic grader on the skin helper's instance (`skin-cameras.js`): the real
// detector on picture files that follow the white balance of the stub relays.
const { test, expect } = require("@playwright/test");
const { consoleGate, neutraliseServiceWorker, waitForApp } = require("./next-helpers");
const {
  SVC,
  STUBS,
  role,
  block,
  button,
  relay,
  writes,
  play,
  setBalance,
  stopPlaying,
} = require("./skin-cameras");

const wheel = (v) => ({ red: v, green: v, blue: v, luma: v });
const corrector = (active) => ({
  lift: wheel(0),
  gamma: wheel(0),
  gain: wheel(1),
  offset: wheel(0),
  contrast: { adjust: 1, pivot: 0.5 },
  hue: 0,
  saturation: 1,
  lumaMix: 1,
  active,
});
const color = async (request, id) => (await (await request.get(`${STUBS[id]}/api/state`)).json()).color;
/** The writes since [`ready`]: a stub keeps those of earlier tests. */
let earlier = 0;
const sentTo = async (request) => (await writes(request, "cam1")).slice(earlier);
const program = (request, pgm) => request.post(`${STUBS.cam1}/__tally`, { data: { pgm } });

const onAir = (request) =>
  expect.poll(async () => (await (await request.get(`${SVC}/api/cameras/cam1/grade`)).json()).onAir).toBe(true);

/** Too blue for the portrait beyond doubt: at 3800 K its skin has just the look's strength of colour. */
const BLUE = 3200;

/** Both cameras with a relay at rest, cam1 with its corrector, cam2 in program. */
async function ready(request, { raw = true, kelvin = BLUE } = {}) {
  await request.post(`${STUBS.cam1}/__state`, { data: { color: corrector(raw) } });
  await setBalance(request, "cam1", kelvin, 0);
  await program(request, 2);
  // A value the service reads only after the mode was pressed would count as a hand's.
  await expect
    .poll(async () => {
      const seen = (await (await request.get(`${SVC}/api/cameras`)).json()).cameras.find((c) => c.id === "cam1");
      return seen.state.params.kelvin;
    })
    .toBe(kelvin);
  earlier = (await writes(request, "cam1")).length;
}

async function reset(request) {
  for (const id of Object.keys(STUBS)) {
    await request.put(`${SVC}/api/cameras/${id}/grade`, { data: { mode: "off", look: "film-warm", strength: 100, ride: false } });
  }
  await request.delete(`${SVC}/api/looks/${encodeURIComponent("Kázeň")}`);
}

test.beforeEach(async ({ page, request }) => {
  test.setTimeout(180000);
  await neutraliseServiceWorker(page);
  await reset(request);
  for (const url of Object.values(STUBS)) await request.post(`${url}/__reset`);
});

test.afterEach(async ({ request }) => {
  await reset(request);
  await stopPlaying();
});

async function open(page, mode) {
  await page.goto(`${SVC}/`);
  await waitForApp(page);
  await expect(button(page, "cam1")).toBeEnabled({ timeout: 10000 });
  await button(page, "cam1").click();
  await expect(role(page, "skin")).toBeVisible();
  await expect(role(page, "grade-mode-off")).toHaveAttribute("aria-pressed", "true");
  if (mode) {
    await role(page, `grade-mode-${mode}`).click();
    await expect(role(page, `grade-mode-${mode}`)).toHaveAttribute("aria-pressed", "true");
  }
}

/** One press for one suggestion (shading#152). */
const suggest = (page) => role(page, "grade-suggest").click();

const status = (page, word, timeout = 40000) =>
  expect(role(page, "grade-headline")).toHaveAttribute("data-status", word, { timeout });

test("a proposal says what it changes and why, one press writes it, undo gives it back, console clean (shading#90)", async ({ page, request }, info) => {
  const gate = consoleGate(page);
  await page.setViewportSize({ width: 1600, height: 1100 });
  await ready(request);
  const light = play(request);
  await open(page, "propose");
  // Nothing by itself.
  await status(page, "ready");
  await page.waitForTimeout(6000);
  await status(page, "ready");
  await expect(role(page, "grade-apply")).toBeDisabled();
  await suggest(page);
  await status(page, "proposal");
  await expect(role(page, "skin-apply")).toBeHidden();
  await expect(role(page, "grade-headline")).toHaveText("Mám návrh.");
  await expect(role(page, "grade-proposal")).toContainText(`Farba pleti: Kelvin ${BLUE} → `);
  await expect(role(page, "grade-proposal")).toContainText("sýtosť 1 → 1,1");
  await expect(button(page, "cam1")).toHaveText("Návrh");
  await page.screenshot({ path: info.outputPath("grade-propose.png") });
  expect(await sentTo(request)).toEqual([]);

  // It stays as it is in another light and when the face is gone, and can be used then.
  const text = await role(page, "grade-proposal").textContent();
  for (const other of [[1.1, 0.9, 0.7], [0, 0, 0]]) {
    light.cam1 = other;
    await page.waitForTimeout(6000);
    await status(page, "proposal");
    await expect(role(page, "grade-proposal")).toHaveText(text || "");
  }
  light.cam1 = [1, 1, 1];
  await role(page, "grade-apply").click();
  await expect.poll(async () => (await relay(request, "cam1")).kelvin).toBeGreaterThan(BLUE);
  expect((await color(request, "cam1")).saturation).toBe(1.1);
  expect((await sentTo(request)).length).toBe(1);
  await expect(role(page, "grade-log")).toContainText("Použitý návrh.");

  await role(page, "grade-undo").click();
  await expect.poll(async () => (await relay(request, "cam1")).kelvin).toBe(BLUE);
  expect((await color(request, "cam1")).saturation).toBe(1);
  await expect(role(page, "grade-undo")).toBeDisabled();
  await status(page, "ready");

  // In program the same press asks first, and "no" writes nothing.
  await program(request, 1);
  await suggest(page);
  await status(page, "proposal");
  const before = (await sentTo(request)).length;
  await role(page, "grade-apply").click();
  await expect(role(page, "grade-question")).toHaveText("Kamera je v programe, zmenu uvidia všetci. Zapísať?");
  await role(page, "grade-cancel").click();
  await expect(role(page, "grade-question")).toBeHidden();
  expect((await sentTo(request)).length).toBe(before);

  // Every control of the sheet is its own in the usage log.
  const bad = await role(page, "skin").evaluate((el) =>
    [...el.querySelectorAll("button, select, input")].filter((b) => !b.getAttribute("data-role")).map((b) => b.outerHTML),
  );
  expect(bad).toEqual([]);
  gate.assertClean();
});

test("automatic writes nothing in program and goes in small steps else, also with the panel closed, a hand does not stop it, and one press puts the look back, console clean (shading#90)", async ({ page, request }, info) => {
  const gate = consoleGate(page);
  await page.setViewportSize({ width: 1600, height: 1100 });
  await ready(request, { kelvin: 4100 });
  await program(request, 1);
  play(request);
  await open(page, "auto");
  await expect(button(page, "cam1")).toHaveText("Auto");
  const count = async () => (await sentTo(request)).length;
  await status(page, "locked");
  await expect(role(page, "grade-headline")).toHaveText("Farby sú zamknuté.");
  expect(await count()).toBe(0);
  await program(request, 2);
  await expect.poll(count, { timeout: 60000 }).toBeGreaterThan(0);
  await expect(role(page, "grade-why")).toContainText("Idem po malých krokoch");
  await page.screenshot({ path: info.outputPath("grade-auto.png") });

  // Nobody watches any more: the preview's viewers time out after 10 seconds.
  await page.goto("about:blank");
  await page.waitForTimeout(12000);
  const alone = await count();
  await expect.poll(count, { timeout: 40000 }).toBeGreaterThan(alone);
  const sent = await sentTo(request);
  for (const w of sent) {
    expect([w.iso, w.shutter, w.apertureNorm, w.apertureStep, w.fps, w.autoWb].filter((v) => v != null)).toEqual([]);
  }
  const kelvins = [4100, ...sent.map((w) => w.kelvin).filter(Boolean)];
  for (let i = 1; i < kelvins.length; i++) {
    expect(Math.abs(kelvins[i] - kelvins[i - 1])).toBeLessThanOrEqual(100);
  }

  // Somebody turns the kelvin on the camera itself.
  await setBalance(request, "cam1", 6500, 0);
  // It stays on and measures afresh, and says in its log what happened.
  const logged = async () => JSON.stringify((await (await request.get(`${SVC}/api/cameras/cam1/grade`)).json()).log);
  await expect.poll(logged).toContain('"event":"hand"');
  const after = await count();
  await page.goto(`${SVC}/`);
  await waitForApp(page);
  await expect(button(page, "cam1")).toHaveText("Auto");
  await button(page, "cam1").click();
  await expect(role(page, "grade-log")).toContainText("Niekto zmenil kameru ručne, meriam znova.");
  await expect.poll(count, { timeout: 60000 }).toBeGreaterThan(after);

  // On air the way back to the look asks first.
  await program(request, 1);
  await onAir(request);
  await role(page, "grade-stop").click();
  await expect(role(page, "grade-question")).toBeVisible();
  // It is off already, whatever the answer.
  await expect(role(page, "grade-mode-off")).toHaveAttribute("aria-pressed", "true");
  await role(page, "grade-confirm").click();
  // With the panel's own reason beside it, should the write not get there.
  const restored = async () => [(await relay(request, "cam1")).kelvin, await role(page, "skin-trouble").textContent()];
  await expect.poll(restored).toEqual([4800, ""]);
  const look = await color(request, "cam1");
  expect(look.contrast.adjust).toBe(1.1);
  expect(look.gamma).toMatchObject({ red: 0.008, blue: -0.008 });
  await expect(button(page, "cam1")).toHaveText("Pleť");
  gate.assertClean();
});

test("while the colours are locked one press looks at them anew and one press takes it back, console clean (shading#90)", async ({ page, request }, info) => {
  const gate = consoleGate(page);
  await page.setViewportSize({ width: 390, height: 844 });
  await ready(request);
  // At rest it would look like after a power cycle, and the service gives the colours of before back.
  await request.post(`${STUBS.cam1}/__state`, { data: { color: { ...corrector(true), saturation: 1.05 } } });
  play(request);
  await page.goto(`${SVC}/`);
  await waitForApp(page);
  await expect(role(page, "reassess")).toBeHidden();
  await program(request, 1);
  await onAir(request);
  await request.put(`${SVC}/api/cameras/cam1/grade`, { data: { mode: "auto" } });
  await expect(role(page, "reassess")).toBeVisible();
  await expect(role(page, "reassess-text")).toHaveText("Farby sú počas vysielania zamknuté.");
  await expect(role(page, "reassess-undo")).toBeDisabled();
  await page.waitForTimeout(15000);
  expect(await sentTo(request)).toEqual([]);

  await role(page, "reassess-start").click();
  const text = role(page, "reassess-text");
  await expect(text).toHaveAttribute("data-state", "moving", { timeout: 25000 });
  await expect(role(page, "reassess-start")).toBeDisabled();
  await page.screenshot({ path: info.outputPath("reassess.png") });
  await expect(text).toHaveAttribute("data-state", /done|timeout/, { timeout: 70000 });
  const has = async () => (await relay(request, "cam1")).kelvin;
  expect(await has()).toBeGreaterThan(BLUE);
  const sent = (await sentTo(request)).length;
  await page.waitForTimeout(8000);
  expect((await sentTo(request)).length).toBe(sent);

  await role(page, "reassess-undo").click();
  await expect(text).toHaveText("Farby sú vrátené späť.");
  expect(await has()).toBe(BLUE);
  await expect(role(page, "reassess-undo")).toBeDisabled();
  const wide = await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
  expect(wide).toBeLessThanOrEqual(0);
  gate.assertClean();
});

test("without Blackmagic RAW it says so and changes only the white balance, a look is saved and chosen, console clean (shading#90)", async ({ page, request }) => {
  const gate = consoleGate(page);
  await page.setViewportSize({ width: 1600, height: 1100 });
  await ready(request, { raw: false });
  const light = play(request);
  await open(page, "propose");
  await suggest(page);
  await status(page, "proposal");
  await expect(role(page, "grade-proposal")).not.toContainText("sýtosť");

  await role(page, "grade-look").selectOption({ label: "Prirodzený" });
  await expect.poll(async () => (await (await request.get(`${SVC}/api/cameras/cam1/grade`)).json()).look).toBe("natural");
  await role(page, "grade-strength").fill("40");
  await expect(role(page, "grade-strength-text")).toHaveText("40 %");
  await expect.poll(async () => (await (await request.get(`${SVC}/api/cameras/cam1/grade`)).json()).strength).toBe(40);

  await status(page, "ready");
  await role(page, "grade-look-name").fill("Kázeň");
  await role(page, "grade-look-save").click();
  await expect(role(page, "grade-look").locator("option")).toHaveText(["Živý prenos", "Filmový teplý", "Prirodzený", "Kázeň"]);
  await role(page, "grade-look").selectOption("Kázeň");
  await role(page, "grade-strength").fill("100");
  await suggest(page);
  await status(page, "in-look");

  light.cam1 = [0.25, 0.35, 1.1];
  await page.waitForTimeout(8000);
  await suggest(page);
  await status(page, "coloured-light");
  await expect(role(page, "grade-headline")).toHaveText("Čakám: na tvár svieti farebné svetlo.");
  await expect(role(page, "grade-apply")).toBeDisabled();

  await role(page, "grade-look-delete").click();
  await expect(role(page, "grade-look").locator("option")).toHaveText(["Živý prenos", "Filmový teplý", "Prirodzený"]);
  await expect(role(page, "grade-look")).toHaveValue("film-warm");

  // A camera that went away can still be read about and switched off.
  await request.post(`${STUBS.cam1}/__state`, { data: { online: false } });
  await status(page, "camera-offline");
  await role(page, "skin-close").click();
  await expect(button(page, "cam1")).toBeEnabled();
  await button(page, "cam1").click();
  await role(page, "grade-mode-off").click();
  await expect(button(page, "cam1")).toHaveText("Pleť");
  await expect(button(page, "cam1")).toBeDisabled();
  await request.post(`${STUBS.cam1}/__state`, { data: { online: true } });
  await expect(button(page, "cam1")).toBeEnabled({ timeout: 10000 });
  gate.assertClean();
});

test("on a phone it fits without sideways scrolling and no text moves the buttons, console clean (shading#90)", async ({ page, request }, info) => {
  const gate = consoleGate(page);
  await page.setViewportSize({ width: 390, height: 844 });
  await ready(request);
  const light = play(request, { cam1: [0, 0, 0] });
  await open(page, "propose");
  await status(page, "ready");
  await suggest(page);
  await status(page, "no-face");
  const place = () =>
    role(page, "skin").evaluate((el) => {
      const box = el.getBoundingClientRect();
      const shown = [...el.querySelectorAll("button, p, strong, select, input, ul")].filter((c) => c.getClientRects().length);
      const out = shown.filter((c) => {
        const r = c.getBoundingClientRect();
        return r.right > box.right + 0.5 || r.left < box.left - 0.5;
      });
      const top = (r) => {
        const b = el.querySelector(`[data-role="${r}"]`).getBoundingClientRect();
        return Math.round(b.top - box.top + el.scrollTop);
      };
      return { sideways: el.scrollWidth - el.clientWidth, out: out.length, apply: top("grade-apply"), look: top("grade-look") };
    });
  const start = await place();
  expect(start).toMatchObject({ sideways: 0, out: 0 });
  light.cam1 = [1, 1, 1];
  await status(page, "proposal");
  expect(await place()).toEqual(start);
  await page.screenshot({ path: info.outputPath("grade-phone.png") });
  await program(request, 1);
  await page.waitForTimeout(1500);
  await role(page, "grade-apply").click();
  await expect(role(page, "grade-question")).toBeVisible();
  expect(await place()).toEqual(start);
  await role(page, "grade-cancel").click();
  await role(page, "grade-mode-auto").click();
  await expect(role(page, "grade-stop")).toBeVisible();
  expect((await place()).sideways).toBe(0);
  await role(page, "grade-log").scrollIntoViewIfNeeded();
  await page.screenshot({ path: info.outputPath("grade-phone-auto.png") });
  gate.assertClean();
});

test("the brightness of the face follows by itself also in program, a hand on the wheel ends it and a press starts it again, console clean (shading#130)", async ({ page, request }, info) => {
  const gate = consoleGate(page);
  await page.setViewportSize({ width: 1600, height: 1100 });
  await ready(request, { kelvin: 4500 });
  // Colours of its own: to a camera without any the service gives back those of the test before.
  await request.post(`${STUBS.cam1}/__state`, { data: { color: { ...corrector(true), lift: { ...wheel(0), red: 0.01 } } } });
  await program(request, 1);
  const light = play(request, { wheel: true });
  await open(page, "propose");
  const ride = role(page, "grade-ride");
  const says = role(page, "grade-ride-says");
  // Only for the automatic, and off until somebody wants it.
  await expect(ride).toBeDisabled();
  await role(page, "grade-mode-auto").click();
  await expect(ride).toBeEnabled();
  await expect(ride).toHaveAttribute("aria-pressed", "false");
  await expect(says).toBeEmpty();
  await ride.click();
  await expect(ride).toHaveAttribute("aria-pressed", "true");
  await expect(says).toHaveText(/^(Jas tváre|Tvár je)/);

  // Into the shadow: the wheel goes up in small steps, and nothing else is written on air.
  earlier = (await writes(request, "cam1")).length;
  const wheelNow = async () => (await color(request, "cam1")).gamma.luma;
  light.cam1 = [0.5, 0.5, 0.5];
  await expect.poll(wheelNow, { timeout: 20000 }).toBeGreaterThan(0.08);
  await page.screenshot({ path: info.outputPath("grade-ride.png") });
  const sent = (await sentTo(request)).map((w) => w.color);
  let last = sent[0].gamma.luma;
  for (const c of sent) {
    expect(Object.keys(c).filter((k) => c[k] != null && !["gamma", "saturation"].includes(k))).toEqual([]);
    expect(Object.keys(c.gamma).filter((k) => c.gamma[k] != null)).toEqual(["luma"]);
    expect(Math.abs(c.gamma.luma - last)).toBeLessThanOrEqual(0.0101);
    last = c.gamma.luma;
  }

  // Somebody turns the wheel at the camera, when no step is under way: one would write over it. "Not
  // moving" is not enough: when the readings run short it holds half way and goes on with the next
  // ones. The service itself is asked, because the page is up to a second late.
  await expect
    .poll(async () => (await (await request.get(`${SVC}/api/cameras/cam1/grade`)).json()).ride, { timeout: 40000, intervals: [100] })
    .toMatch(/^(steady|iso-up)$/);
  const now = await color(request, "cam1");
  // The picture stays as it is: the service reads the camera every 2 s, and would see the darker face
  // before the wheel and ride against the hand.
  const still = 0.5 * (1 + (0.9 / 0.5) * now.gamma.luma);
  Object.assign(light, { wheel: false, cam1: [still, still, still] });
  await request.post(`${STUBS.cam1}/__state`, { data: { color: { ...now, gamma: { ...now.gamma, luma: -0.03 } } } });
  await expect(says).toContainText("Jas niekto nastavil ručne", { timeout: 15000 });
  await expect(ride).toHaveAttribute("aria-pressed", "false");
  await page.waitForTimeout(3000);
  expect(await wheelNow()).toBe(-0.03);
  Object.assign(light, { wheel: true, cam1: [0.5, 0.5, 0.5] });
  await ride.click();
  await expect(ride).toHaveAttribute("aria-pressed", "true");
  await expect.poll(wheelNow, { timeout: 20000 }).toBeGreaterThan(0);
  await ride.click();
  await expect(ride).toHaveAttribute("aria-pressed", "false");
  await expect(says).toBeEmpty();
  gate.assertClean();
});

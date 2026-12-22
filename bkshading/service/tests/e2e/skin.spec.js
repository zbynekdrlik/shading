// @ts-check
// shading#85: the skin helper, against the real detector. The service instance (:8777) is the build
// without `ndi`, whose cameras show picture files; `skin-cameras.js` plays the cameras.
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

test.beforeEach(async ({ page, request }) => {
  test.setTimeout(120000);
  await neutraliseServiceWorker(page);
  for (const url of Object.values(STUBS)) await request.post(`${url}/__reset`);
  await request.delete(`${SVC}/api/skin/reference`);
});

test.afterEach(stopPlaying);

async function open(page, id) {
  await page.goto(`${SVC}/`);
  await waitForApp(page);
  await expect(button(page, id)).toBeEnabled({ timeout: 10000 });
  await button(page, id).click();
  await expect(role(page, "skin")).toBeVisible();
}

const status = (page, word, timeout = 20000) =>
  expect(role(page, "skin")).toHaveAttribute("data-status", word, { timeout });

test("a green face is named, one press writes kelvin and tint, it is measured again, and undo gives the old values back, console clean (shading#85)", async ({ page, request }, info) => {
  const gate = consoleGate(page);
  await page.setViewportSize({ width: 1600, height: 1000 });
  await setBalance(request, "cam1", 4500, -45);
  play(request);
  await open(page, "cam1");
  await expect(role(page, "skin-camera")).toHaveText("Cam 1");
  // The camera without a picture has no button.
  await expect(block(page, "handheld")).toBeVisible();
  await expect(button(page, "handheld")).toHaveCount(0);

  await status(page, "proposal");
  await expect(role(page, "skin-headline")).toHaveText(/^Pleť je (trochu |výrazne )?do zelena\.$/);
  await expect(role(page, "skin-advice")).toContainText("tint -45 → -30");
  await expect(role(page, "skin-advice")).toContainText("menej zelený");
  await expect(role(page, "skin-undo")).toBeDisabled();
  await expect(role(page, "skin-undo-to")).toHaveText("");
  await page.screenshot({ path: process.env.SKIN_SHOT || info.outputPath("skin.png") });
  // Nothing was written by itself.
  const before = (await writes(request, "cam1")).length;
  await page.waitForTimeout(2500);
  expect((await writes(request, "cam1")).length).toBe(before);

  await role(page, "skin-apply").click();
  await expect.poll(async () => (await relay(request, "cam1")).tint).toBe(-30);
  const sent = (await writes(request, "cam1")).slice(before);
  expect(sent.length).toBe(1);
  expect(sent[0].tint).toBe(-30);
  expect(sent[0].kelvin % 50).toBe(0);
  await expect(role(page, "skin-undo-to")).toHaveText("4500 K, tint -45");
  // The old picture says nothing about the new balance.
  await status(page, "measuring");
  await expect(role(page, "skin-apply")).toBeDisabled();

  // Pressed until it is good; the way back is one press per step.
  let presses = 1;
  for (; presses < 6; presses++) {
    await expect(role(page, "skin")).toHaveAttribute("data-status", /^(proposal|good)$/, { timeout: 20000 });
    if ((await role(page, "skin").getAttribute("data-status")) === "good") break;
    const { tint } = await relay(request, "cam1");
    await role(page, "skin-apply").click();
    await expect.poll(async () => (await relay(request, "cam1")).tint).not.toBe(tint);
    await status(page, "measuring");
  }
  await status(page, "good");
  await expect(role(page, "skin-headline")).toHaveText("Pleť je v bežnom rozsahu.");
  await expect(role(page, "skin-apply")).toBeDisabled();
  for (let i = 0; i < presses; i++) {
    await expect(role(page, "skin-undo")).toBeEnabled();
    const to = (await role(page, "skin-undo-to").textContent()) || "";
    await role(page, "skin-undo").click();
    // The next press leads one step further, or nowhere.
    await expect(role(page, "skin-undo-to")).not.toHaveText(to);
    await expect(role(page, "skin-undo")).toBeEnabled({ enabled: i < presses - 1 });
  }
  await expect.poll(async () => (await relay(request, "cam1")).tint).toBe(-45);
  expect((await relay(request, "cam1")).kelvin).toBe(4500);
  // Nothing went to the other camera.
  expect(await relay(request, "cam2")).toMatchObject({ kelvin: 5600, tint: 0 });

  // Every control of the sheet is its own in the usage log.
  const bad = await role(page, "skin").evaluate((el) =>
    [...el.querySelectorAll("button")].filter((b) => !b.getAttribute("data-role")).map((b) => b.outerHTML),
  );
  expect(bad).toEqual([]);
  gate.assertClean();
});

test("the skin of one camera becomes the reference and another camera is brought to it, console clean (shading#85)", async ({ page, request }) => {
  const gate = consoleGate(page);
  await setBalance(request, "cam1", 4500, 0);
  await setBalance(request, "cam2", 5600, 0);
  play(request);
  await open(page, "cam1");
  await expect(role(page, "skin-reference")).toHaveText("Bez vzoru: porovnávam s bežnou farbou pleti.");
  await expect(role(page, "skin-reference-clear")).toBeDisabled();
  await status(page, "good");
  await role(page, "skin-reference-set").click();
  await expect(role(page, "skin-reference")).toHaveText(/^Vzor: Cam 1, \d+\.\d+\. \d\d:\d\d$/);
  await expect(role(page, "skin-advice")).toHaveText("Sedí so vzorom.");

  // The other camera is warmer: without a reference that would pass as a tanned face.
  await role(page, "skin-close").click();
  await expect(role(page, "skin")).toHaveCount(0);
  await expect(button(page, "cam1")).toBeFocused();
  await button(page, "cam2").click();
  await expect(role(page, "skin-camera")).toHaveText("Cam 2");
  await status(page, "proposal");
  await expect(role(page, "skin-advice")).toContainText("chladnejší");
  await expect(async () => {
    if (await role(page, "skin-apply").isEnabled()) await role(page, "skin-apply").click();
    await expect(role(page, "skin")).toHaveAttribute("data-status", "good", { timeout: 1000 });
  }).toPass({ timeout: 40000 });
  const { kelvin, tint } = await relay(request, "cam2");
  expect(Math.abs(kelvin - 4500)).toBeLessThanOrEqual(200);
  expect(Math.abs(tint)).toBeLessThanOrEqual(5);

  await role(page, "skin-reference-clear").click();
  await expect(role(page, "skin-reference")).toHaveText("Bez vzoru: porovnávam s bežnou farbou pleti.");
  gate.assertClean();
});

test("without a readable face there is only the reason, and a write the camera refuses is named, console clean (shading#85)", async ({ page, request }) => {
  const gate = consoleGate(page);
  await setBalance(request, "cam1", 4500, 0);
  const light = play(request, { cam1: [0.25, 0.35, 1.1] });
  await open(page, "cam1");
  const only = async (word, text) => {
    await status(page, word);
    await expect(role(page, "skin-headline")).toHaveText(text);
    await expect(role(page, "skin-apply")).toBeDisabled();
  };
  await only("coloured-light", "Na tvár svieti farebné svetlo.");
  await expect(role(page, "skin-reference-set")).toBeDisabled();
  light.cam1 = [0.15, 0.15, 0.15];
  await only("too-dark", "Tvár je príliš tmavá.");
  light.cam1 = [3, 3, 3];
  await only("overexposed", "Tvár je presvetlená.");
  light.cam1 = [0, 0, 0];
  await only("no-face", "V obraze nevidím tvár.");

  light.cam1 = [1, 1, 1];
  await setBalance(request, "cam1", 4500, -45);
  await status(page, "proposal");
  await request.post(`${STUBS.cam1}/__write`, { data: { refuse: true, reason: "camera-kept-value" } });
  await role(page, "skin-apply").click();
  await expect(role(page, "skin-trouble")).toHaveText("Kamera zápis prijala, ale ponechala si pôvodnú hodnotu");
  expect((await relay(request, "cam1")).tint).toBe(-45);
  // Nothing changed, so there is nothing to go back to.
  await expect(role(page, "skin-undo")).toBeDisabled();

  // A refused way back stays there to be pressed again.
  await request.post(`${STUBS.cam1}/__write`, { data: { refuse: false } });
  await role(page, "skin-apply").click();
  await expect(role(page, "skin-undo-to")).toHaveText("4500 K, tint -45");
  await request.post(`${STUBS.cam1}/__write`, { data: { refuse: true, reason: "camera-kept-value" } });
  await role(page, "skin-undo").click();
  await expect(role(page, "skin-trouble")).toHaveText("Kamera zápis prijala, ale ponechala si pôvodnú hodnotu");
  await expect(role(page, "skin-undo")).toBeEnabled();
  await expect(role(page, "skin-undo-to")).toHaveText("4500 K, tint -45");
  gate.assertClean();
});

test("it asks only while it is open, the two sheets replace each other, Escape closes, console clean (shading#85)", async ({ page, request }) => {
  const gate = consoleGate(page);
  // Tall enough that the wheels do not cover the card's buttons.
  await page.setViewportSize({ width: 1600, height: 1200 });
  play(request);
  const asked = [];
  page.on("request", (r) => {
    if (/\/api\/cameras\/[^/]+\/skin$/.test(r.url())) asked.push(r.url());
  });
  const wheel = (v) => ({ red: v, green: v, blue: v, luma: v });
  const color = { lift: wheel(0), gamma: wheel(0), gain: wheel(1), offset: wheel(0), active: true };
  await request.post(`${STUBS.cam1}/__state`, { data: { color } });
  await page.goto(`${SVC}/`);
  await waitForApp(page);
  await expect(button(page, "cam1")).toBeEnabled({ timeout: 10000 });
  await page.waitForTimeout(2500);
  expect(asked).toEqual([]);
  await button(page, "cam1").click();
  await expect.poll(() => asked.length).toBeGreaterThan(1);
  const farby = block(page, "cam1").locator('[data-role="color-open"]');
  await expect(farby).toBeVisible({ timeout: 10000 });
  await farby.click();
  await expect(role(page, "colors")).toBeVisible();
  await expect(role(page, "skin")).toHaveCount(0);
  await page.waitForTimeout(500);
  const then = asked.length;
  await page.waitForTimeout(2500);
  expect(asked.length).toBe(then);
  await button(page, "cam1").click();
  await expect(role(page, "colors")).toHaveCount(0);
  await expect(role(page, "skin")).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(role(page, "skin")).toHaveCount(0);
  await expect(button(page, "cam1")).toBeFocused();
  gate.assertClean();
});

test("on a phone it fits without sideways scrolling and no text moves the buttons, console clean (shading#85)", async ({ page, request }, info) => {
  const gate = consoleGate(page);
  await page.setViewportSize({ width: 390, height: 844 });
  await setBalance(request, "cam1", 4500, -45);
  const light = play(request, { cam1: [0, 0, 0] });
  await open(page, "cam1");
  await status(page, "no-face");
  const place = () =>
    role(page, "skin").evaluate((el) => {
      const box = el.getBoundingClientRect();
      const out = [...el.querySelectorAll("button, p, strong")].filter((c) => {
        const r = c.getBoundingClientRect();
        return r.right > box.right + 0.5 || r.left < box.left - 0.5;
      });
      const apply = el.querySelector('[data-role="skin-apply"]').getBoundingClientRect();
      return { sideways: el.scrollWidth - el.clientWidth, out: out.length, apply: Math.round(apply.top - box.top + el.scrollTop) };
    });
  const start = await place();
  expect(start).toMatchObject({ sideways: 0, out: 0 });
  light.cam1 = [1, 1, 1];
  await status(page, "proposal");
  expect(await place()).toEqual(start);
  await page.screenshot({ path: info.outputPath("skin-phone.png") });
  gate.assertClean();
});

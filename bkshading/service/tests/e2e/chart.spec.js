// @ts-check
// shading#86: matching the cameras with the colour chart, on the instance whose cameras show
// picture files (`skin-cameras.js`): the pictures are drawn here, the reading, the solving and the
// writes to the stub relays are the real ones.
const { test, expect } = require("@playwright/test");
const { consoleGate, neutraliseServiceWorker, waitForApp } = require("./next-helpers");
const { SVC, STUBS, role, block, relay, writes, play, setBalance, stopPlaying } = require("./skin-cameras");

const [W, H] = [640, 360];
/** The published patches (docs/CONTRACT.md), row by row. */
const PATCHES = [
  [115, 82, 68], [194, 150, 130], [98, 122, 157], [87, 108, 67], [133, 128, 177], [103, 189, 170],
  [214, 126, 44], [80, 91, 166], [193, 90, 99], [94, 60, 108], [157, 188, 64], [224, 163, 46],
  [56, 61, 150], [70, 148, 73], [175, 54, 60], [231, 199, 31], [187, 86, 149], [8, 133, 161],
  [243, 243, 242], [200, 200, 200], [160, 160, 160], [122, 122, 121], [85, 85, 85], [52, 52, 52],
];

/** A picture of a dim hall with charts, each `{x, y, step}`: the brown patch's middle. */
function hall(charts) {
  const px = Buffer.alloc(W * H * 3);
  for (let i = 0; i < W * H; i++) {
    const [x, y] = [i % W, Math.floor(i / W)];
    let c = [30 + x / 16, 26 + y / 12, 34 + (x + y) / 20];
    for (const { x: x0, y: y0, step } of charts) {
      const [u, v] = [(x - x0) / step, (y - y0) / step];
      if (u > -0.7 && u < 5.7 && v > -0.7 && v < 3.7) {
        const [a, b] = [Math.min(5, Math.max(0, Math.round(u))), Math.min(3, Math.max(0, Math.round(v)))];
        const patch = Math.abs(u - a) < 0.4 && Math.abs(v - b) < 0.4;
        c = patch ? PATCHES[b * 6 + a].map((p) => p * 0.88) : [16, 16, 16];
      }
    }
    for (let k = 0; k < 3; k++) px[i * 3 + k] = Math.round(c[k]);
  }
  return Buffer.concat([Buffer.from(`P6\n${W} ${H}\n255\n`), px]);
}
const CHART = { x: 230, y: 130, step: 36 };
const ONE = hall([CHART]);
const opener = (page, id) => block(page, id).locator('[data-role="chart-open"]');

test.beforeEach(async ({ page, request }) => {
  test.setTimeout(120000);
  await neutraliseServiceWorker(page);
  for (const url of Object.values(STUBS)) await request.post(`${url}/__reset`);
  // On the reference camera this forgets everything.
  for (const id of ["cam1", "cam2", "cam1"]) {
    await request.post(`${SVC}/api/cameras/${id}/chart/forget`, { data: {} });
  }
  await request.post(`${STUBS.cam1}/__tally`, { data: { pgm: 9 } });
});

test.afterEach(stopPlaying);

async function open(page, id) {
  await expect(opener(page, id)).toBeEnabled({ timeout: 10000 });
  await block(page, id).locator('[data-role="pane-sys"]').click();
  await opener(page, id).click();
  await expect(role(page, "chart-camera")).toHaveText(id === "cam1" ? "Cam 1" : "Cam 2");
}

const status = (page, word) =>
  expect(role(page, "chart")).toHaveAttribute("data-status", word, { timeout: 25000 });

/**
 * The card shows the relay's balance: only then the service judges by it (`/api/cameras` asks the
 * relay itself and is ahead of that).
 */
async function seen(page, id, kelvin, tint) {
  const value = (r) => block(page, id).locator(`[data-role="${r}"]`);
  await expect(value("kelvin-val")).toHaveText(`${kelvin} K`, { timeout: 10000 });
  await expect(value("tint-val")).toHaveText(tint > 0 ? `+${tint}` : `${tint}`, { timeout: 10000 });
}

/** The same for what the relay was set to last. */
async function seenNow(page, request, id) {
  const { kelvin, tint } = await relay(request, id);
  await seen(page, id, kelvin, tint);
}

async function measure(page) {
  await role(page, "chart-read").click();
  await status(page, "reading");
  await expect(role(page, "chart-read")).toBeDisabled();
}

/** Taps the four corner patches of `chart`. */
async function tapCorners(page, { x, y, step }) {
  const box = await role(page, "chart-picture").boundingBox();
  for (const [a, b] of [[5, 3], [0, 0], [5, 0], [0, 3]]) {
    await page.mouse.click(box.x + ((x + a * step) / W) * box.width, box.y + ((y + b * step) / H) * box.height);
  }
}

test("one camera becomes the reference, the other is matched to it, checked and taken back, console clean (shading#86)", async ({ page, request }, info) => {
  const gate = consoleGate(page);
  await page.setViewportSize({ width: 1600, height: 1000 });
  await setBalance(request, "cam1", 4500, 0);
  await setBalance(request, "cam2", 5600, 10);
  play(request, {}, { cam1: ONE, cam2: ONE });
  await page.goto(`${SVC}/`);
  await waitForApp(page);
  await seen(page, "cam1", 4500, 0);
  await seen(page, "cam2", 5600, 10);
  // A camera without a picture has no button.
  await expect(opener(page, "handheld")).toHaveCount(0);

  await open(page, "cam1");
  await status(page, "idle");
  await expect(role(page, "chart-state")).toHaveText("Vzor zatiaľ nie je.");
  await expect(role(page, "chart-next")).toContainText("Potom stlač „Odmerať“");
  await expect(role(page, "chart-reference")).toBeDisabled();
  await page.screenshot({ path: info.outputPath("chart-start.png") });
  const height = (await role(page, "chart").boundingBox()).height;
  await measure(page);
  await status(page, "read");
  await expect(role(page, "chart-outline")).toHaveCount(1);
  await expect(role(page, "chart-headline")).toHaveText("Šedé políčka sú naozaj šedé.");
  await expect(role(page, "chart-apply")).toBeDisabled();
  await role(page, "chart-reference").click();
  await expect(role(page, "chart-headline")).toHaveText("Hotovo, táto kamera je vzor.");
  await expect(role(page, "chart-state")).toHaveText(/^Vzor: Cam 1, \d+\.\d+\. \d\d:\d\d\.$/);

  // The other camera's sheet takes the place of this one.
  await open(page, "cam2");
  await expect(role(page, "chart")).toHaveCount(1);
  await measure(page);
  await status(page, "read");
  await expect(role(page, "chart-headline")).toHaveText("Farby sú zreteľne iné než na Cam 1.");
  await expect(role(page, "chart-proposal")).toContainText("Biela: Kelvin 5600 →");
  expect((await role(page, "chart").boundingBox()).height).toBe(height);
  await page.screenshot({ path: process.env.CHART_SHOT || info.outputPath("chart.png") });
  const before = (await writes(request, "cam2")).length;
  const others = (await writes(request, "cam1")).length;
  await role(page, "chart-apply").click();
  await expect(role(page, "chart-headline")).toHaveText("Zapísané.");
  expect((await writes(request, "cam2")).length).toBe(before + 1);
  const first = await relay(request, "cam2");
  expect(first.kelvin).toBeLessThan(5000);

  // Measured again until it fits. The way back is one step: what the last press replaced.
  let replaced = { kelvin: 5600, tint: 10 };
  for (let i = 0; i < 3; i++) {
    await seenNow(page, request, "cam2");
    await page.waitForTimeout(600);
    await measure(page);
    await status(page, "read");
    if (await role(page, "chart-apply").isDisabled()) break;
    replaced = await relay(request, "cam2");
    await role(page, "chart-apply").click();
    await status(page, "changed");
  }
  await expect(role(page, "chart-next")).toHaveText("Hotovo, netreba nič meniť. Pokračuj ďalšou kamerou.");
  await expect(role(page, "chart-headline")).toHaveText(/^Farby sú (takmer rovnaké|veľmi podobné) ako na Cam 1\.$/);
  const now = await relay(request, "cam2");
  // Four steps of 50 K: less than an eye tells side by side.
  expect(Math.abs(1e6 / now.kelvin - 1e6 / 4500)).toBeLessThan(10);
  expect(Math.abs(now.tint)).toBeLessThanOrEqual(3);
  await expect(role(page, "chart-state")).toContainText("Táto kamera je zladená");
  await page.screenshot({ path: info.outputPath("chart-done.png") });

  await role(page, "chart-undo").click();
  await expect.poll(async () => (await relay(request, "cam2")).kelvin).toBe(replaced.kelvin);
  expect((await relay(request, "cam2")).tint).toBe(replaced.tint);
  await expect(role(page, "chart-undo")).toBeDisabled();
  // Nothing went to the reference camera.
  expect((await writes(request, "cam1")).length).toBe(others);
  // Every control of the sheet is its own in the usage log.
  const bad = await role(page, "chart").evaluate((el) =>
    [...el.querySelectorAll("button")].filter((b) => !b.getAttribute("data-role")).map((b) => b.outerHTML),
  );
  expect(bad).toEqual([]);
  gate.assertClean();
});

test("without a chart it says so, with two the corners are tapped in, console clean (shading#86)", async ({ page, request }) => {
  const gate = consoleGate(page);
  await setBalance(request, "cam1", 4500, 0);
  const left = { x: 60, y: 120, step: 40 };
  const pictures = {};
  play(request, {}, pictures);
  await page.goto(`${SVC}/`);
  await waitForApp(page);
  await seen(page, "cam1", 4500, 0);
  await open(page, "cam1");
  // The portrait.
  await measure(page);
  await status(page, "not-found");
  await expect(role(page, "chart-next")).toContainText("štyroch rohových políčok");
  // Pointing at a place without a chart does not make one; a lost point can be cleared.
  await role(page, "chart-picture").click({ position: { x: 20, y: 20 } });
  await expect(role(page, "chart-point")).toHaveCount(1);
  await role(page, "chart-clear").click();
  await expect(role(page, "chart-point")).toHaveCount(0);
  await tapCorners(page, { x: 200, y: 100, step: 40 });
  await status(page, "not-a-chart");

  pictures.cam1 = hall([left, { x: 380, y: 120, step: 40 }]);
  await page.waitForTimeout(1500);
  await measure(page);
  await status(page, "several");
  await tapCorners(page, left);
  await status(page, "read");
  await expect(role(page, "chart-outline")).toHaveCount(1);
  gate.assertClean();
});

test("on air and before another reference it asks first, the sheets replace each other, Escape closes, console clean (shading#86)", async ({ page, request }) => {
  const gate = consoleGate(page);
  // Both cards stand beside the sheet.
  await page.setViewportSize({ width: 1600, height: 1000 });
  await setBalance(request, "cam1", 4500, 0);
  await setBalance(request, "cam2", 5600, 0);
  play(request, {}, { cam1: ONE, cam2: ONE });
  await page.goto(`${SVC}/`);
  await waitForApp(page);
  await seen(page, "cam1", 4500, 0);
  await seen(page, "cam2", 5600, 0);
  await open(page, "cam1");
  await measure(page);
  await status(page, "read");
  await role(page, "chart-reference").click();
  await expect(role(page, "chart-headline")).toHaveText("Hotovo, táto kamera je vzor.");
  await request.post(`${STUBS.cam1}/__tally`, { data: { pgm: 2 } });
  await open(page, "cam2");
  await measure(page);
  await status(page, "read");
  await role(page, "chart-apply").click();
  await expect(role(page, "chart-question")).toBeVisible();
  expect((await relay(request, "cam2")).kelvin).toBe(5600);
  await role(page, "chart-cancel").click();
  await expect(role(page, "chart-question")).toBeHidden();
  await role(page, "chart-apply").click();
  await role(page, "chart-confirm").click();
  await expect(role(page, "chart-headline")).toHaveText("Zapísané.");
  expect((await relay(request, "cam2")).kelvin).toBeLessThan(5000);

  await seenNow(page, request, "cam2");
  await page.waitForTimeout(600);
  await measure(page);
  await status(page, "read");
  await role(page, "chart-reference").click();
  await expect(role(page, "chart-question")).toContainText("Vzor je Cam 1.");
  await role(page, "chart-confirm").click();
  await expect(role(page, "chart-state")).toContainText("Vzor: Cam 2");

  await block(page, "cam2").locator('[data-role="skin-open"]').click();
  await expect(role(page, "chart")).toHaveCount(0);
  await opener(page, "cam2").click();
  await expect(role(page, "skin")).toHaveCount(0);
  await role(page, "chart-forget").click();
  await expect(role(page, "chart-question")).toContainText("Všetky kamery");
  await role(page, "chart-confirm").click();
  await expect(role(page, "chart-state")).toHaveText("Vzor zatiaľ nie je.");
  await page.keyboard.press("Escape");
  await expect(role(page, "chart")).toHaveCount(0);
  await expect(opener(page, "cam2")).toBeFocused();
  gate.assertClean();
});

test("on a phone it fits without sideways scrolling and no text moves the buttons, console clean (shading#86)", async ({ page, request }, info) => {
  const gate = consoleGate(page);
  await page.setViewportSize({ width: 390, height: 844 });
  await setBalance(request, "cam1", 5600, 10);
  const pictures = { cam1: ONE };
  play(request, {}, pictures);
  await page.goto(`${SVC}/`);
  await waitForApp(page);
  await seen(page, "cam1", 5600, 10);
  await open(page, "cam1");
  await measure(page);
  await status(page, "read");
  const at = async (r) => (await role(page, r).boundingBox()).y;
  const buttons = await at("chart-read");
  await page.screenshot({ path: process.env.CHART_PHONE_SHOT || info.outputPath("chart-phone.png") });
  const wide = await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth);
  expect(wide).toBeLessThanOrEqual(0);
  for (const r of ["chart-read", "chart-apply", "chart-undo", "chart-reference"]) {
    const box = await role(page, r).boundingBox();
    expect(box.x >= 0 && box.x + box.width <= 390, r).toBe(true);
    expect(box.height, r).toBeGreaterThanOrEqual(40);
  }
  // No status moves the buttons, and these texts need no scrolling, not-found the longest of them.
  for (const word of ["reading", "read", "not-found"]) {
    if (word === "not-found") {
      delete pictures.cam1;
      await page.waitForTimeout(1500);
    }
    if (word !== "read") await role(page, "chart-read").click();
    await status(page, word);
    expect(await at("chart-read")).toBe(buttons);
    const over = await role(page, "chart-next").evaluate((el) => {
      const say = /** @type {HTMLElement} */ (el.parentElement);
      return say.scrollHeight - say.clientHeight;
    });
    expect(over).toBeLessThanOrEqual(0);
  }
  gate.assertClean();
});

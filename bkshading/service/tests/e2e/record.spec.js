// @ts-check
// shading#87: recording on the cameras' cards. The service on :8775 with three cameras, each on its
// OWN stub relay that starts and stops like the real one. No camera with a card was read yet: what
// the camera itself does is the relay's test against the fake camera (relay/tests/it/record_87.rs).
const { test, expect } = require("@playwright/test");
const { consoleGate, neutraliseServiceWorker, waitForApp, DISABLE_WS } = require("./next-helpers");

const SVC = "http://127.0.0.1:8775";
const STUBS = { cam1: "http://127.0.0.1:8772", cam2: "http://127.0.0.1:8773", cam4: "http://127.0.0.1:8774" };
const ALL = Object.keys(STUBS);
/** Where the pictures for the ticket go; none are taken without it. */
const SHOTS = process.env.BKSHADING_SHOTS;

const says = (state, seconds = 7560) => ({
  recording: {
    state,
    card: { name: "CAM", remainingSeconds: seconds, remainingBytes: 1, totalBytes: 2 },
    noCard: false,
  },
});
const NO_CARD = { recording: { state: "idle", card: null, noCard: true } };

const set = (request, id, state) => request.post(`${STUBS[id]}/__state`, { data: state });
const presses = async (request, id) => (await request.get(`${STUBS[id]}/__record`)).json();
const stopAll = (request) => request.post(`${SVC}/api/record/stop`, { data: { confirm: true } });

const block = (page, id) => page.locator(`[data-role="camera-block"][data-id="${id}"]`);
const line = (page, id) => block(page, id).locator('[data-role="record"]');
const what = (page, id) => block(page, id).locator('[data-role="record-what"]');
const more = (page, id) => block(page, id).locator('[data-role="record-more"]');
const role = (page, name) => page.locator(`[data-role="${name}"]`);

async function open(page, width = 1600, height = 1000) {
  const gate = consoleGate(page);
  await page.setViewportSize({ width, height });
  await neutraliseServiceWorker(page);
  await page.goto(`${SVC}/`);
  await waitForApp(page);
  await expect(what(page, "cam1")).toHaveText("Nenahráva", { timeout: 10000 });
  return gate;
}

async function shot(page, name) {
  if (SHOTS) await page.screenshot({ path: `${SHOTS}/${name}.png` });
}

/** Every strip and card line: where it stands and how high it is. */
const boxes = (page) =>
  page.evaluate(() =>
    [...document.querySelectorAll('[data-role="record-strip"], [data-role="camera-block"], [data-role="record"], .rec-btn')]
      .filter((el) => !el.classList.contains("rec-btn") || el.closest(".rec-strip"))
      .map((el) => {
        const r = el.getBoundingClientRect();
        return [r.left, r.top, r.width, r.height].map((v) => Math.round(v * 10) / 10);
      }),
  );

/** Nothing sticks out of its button or line, and the page does not scroll sideways. */
async function expectFits(page) {
  const over = await page.evaluate(() =>
    [...document.querySelectorAll(".rec-btn, .rec .what")]
      .filter((el) => el.scrollWidth > el.clientWidth + 1)
      .map((el) => el.textContent),
  );
  expect(over, "cut off").toEqual([]);
  const sum = await role(page, "record-summary").evaluate((el) => el.scrollHeight - el.clientHeight);
  expect(sum, "the summary is cut off").toBeLessThanOrEqual(1);
  expect(await page.evaluate(() => document.documentElement.scrollWidth - innerWidth)).toBeLessThanOrEqual(0);
}

test.beforeEach(async ({ request }) => {
  for (const id of ALL) {
    await request.post(`${STUBS[id]}/__reset`);
    await set(request, id, says("idle"));
  }
  await stopAll(request);
  for (const id of ALL) await request.post(`${STUBS[id]}/__record`, { data: {} });
});

test.afterEach(async ({ request }) => {
  for (const id of ALL) await request.post(`${STUBS[id]}/__record`, { data: {} });
  await stopAll(request);
  for (const id of ALL) await request.post(`${STUBS[id]}/__reset`);
});

test("one press starts every camera, a stop needs a second one, nothing moves (shading#87)", async ({ page, request }) => {
  const gate = await open(page);
  await expect(role(page, "record-summary")).toHaveText("Nenahráva žiadna kamera");
  await expect(more(page, "cam1")).toHaveText("Na karte je miesto na 2 h 6 min");
  await expectFits(page);
  const before = await boxes(page);
  await shot(page, "idle-desktop");

  await role(page, "record-start-all").click();
  await expect(role(page, "record-summary")).toHaveText("Nahráva 3 z 3");
  for (const id of ALL) {
    expect(await presses(request, id)).toEqual(["start"]);
    await expect(line(page, id)).toHaveAttribute("data-tone", "recording");
    await expect(what(page, id)).toHaveText(/^NAHRÁVA 0:00:\d\d$/);
    await expect(more(page, id)).toHaveText("Na karte ešte 2 h 6 min");
  }
  await expect(what(page, "cam1")).toHaveText(/^NAHRÁVA 0:00:0[3-9]$/, { timeout: 9000 });
  expect(await boxes(page)).toEqual(before);
  await expectFits(page);
  await shot(page, "recording-desktop");

  const stop = role(page, "record-stop-all");
  await stop.dblclick();
  await expect(stop).toHaveText("Naozaj zastaviť?");
  await expectFits(page);
  expect(await presses(request, "cam1"), "a double tap is one press").toEqual(["start"]);
  await expect(stop, "it forgets the first press").toHaveText("■ Zastaviť všetky", { timeout: 7000 });
  await stop.click();
  await page.waitForTimeout(700);
  await stop.click();
  await expect(role(page, "record-summary")).toHaveText("Nenahráva žiadna kamera");
  for (const id of ALL) expect(await presses(request, id)).toEqual(["start", "stop"]);
  expect(await boxes(page)).toEqual(before);
  gate.assertClean();
});

test("a camera that does not record is an alarm in the strip and on its card (shading#87)", async ({ page, request }) => {
  await set(request, "cam2", NO_CARD);
  const gate = await open(page);
  await expect(more(page, "cam2")).toHaveText("Bez karty");
  const before = await boxes(page);
  await role(page, "record-start-all").click();
  await expect(line(page, "cam2")).toHaveAttribute("data-tone", "alarm");
  await expect(what(page, "cam2")).toHaveText("⚠ NENAHRÁVA");
  await expect(role(page, "record-summary")).toHaveText("⚠ NENAHRÁVA: Cam 2 (bez karty) · Nahráva 2 z 3");
  await expect(role(page, "record-result")).toHaveText("Nezapnuté: Cam 2 bez karty");
  await expect(role(page, "record-strip")).toHaveClass(/alarm/);
  await expect(line(page, "cam1")).toHaveAttribute("data-tone", "recording");

  // A camera that stops on its own while the others go on, and one whose card is nearly full.
  await set(request, "cam1", says("recording", 700));
  await set(request, "cam4", { online: false, recording: null });
  await expect(role(page, "record-summary")).toHaveText(
    "⚠ NENAHRÁVA: Cam 2 (bez karty) · NEVIEME, ČI NAHRÁVA: Cam 4 · KONČÍ KARTA: Cam 1 (11 min) · Nahráva 1 z 3",
    { timeout: 15000 },
  );
  await expect(what(page, "cam4")).toHaveText("⚠ NEVIEME");
  await expect(line(page, "cam1")).toHaveAttribute("data-tone", "low");
  await expect(more(page, "cam1")).toHaveText("⚠ Na karte už len 11 min");
  expect(await boxes(page)).toEqual(before);
  await expectFits(page);
  await shot(page, "alarm-desktop");
  for (const width of [1010, 820]) {
    await page.setViewportSize({ width, height: 1000 });
    await expectFits(page);
  }
  await page.setViewportSize({ width: 1600, height: 1000 });

  // The card goes in: another try from the camera's own line.
  await set(request, "cam2", says("idle"));
  await expect(more(page, "cam2")).toHaveText("Mala by nahrávať", { timeout: 6000 });
  await block(page, "cam2").locator('[data-role="record-start"]').click();
  await expect(line(page, "cam2")).toHaveAttribute("data-tone", "recording");
  // The one that is gone is let be: its stop, pressed twice.
  const stop = block(page, "cam4").locator('[data-role="record-stop"]');
  await stop.click();
  await expect(stop).toHaveText("Naozaj?");
  await expectFits(page);
  await page.waitForTimeout(700);
  await stop.click();
  await expect(line(page, "cam4")).toHaveAttribute("data-tone", "quiet", { timeout: 8000 });
  await expect(what(page, "cam4")).toHaveText("Nevieme, či nahráva");
  expect(await presses(request, "cam1"), "the others were left alone").toEqual(["start"]);
  gate.assertClean();
});

test("a slow camera holds up no other, and a page that lost the service claims nothing (shading#87)", async ({ page, request }) => {
  await page.addInitScript(DISABLE_WS);
  await request.post(`${STUBS.cam4}/__record`, { data: { delayMs: 5000 } });
  const gate = await open(page);
  await role(page, "record-start-all").click();
  await expect(line(page, "cam1")).toHaveAttribute("data-tone", "recording", { timeout: 4500 });
  await expect(what(page, "cam4")).toHaveText("Zapínam nahrávanie…");
  await expect(role(page, "record-start-all")).toBeDisabled();
  await expect(what(page, "cam4")).toHaveText(/^NAHRÁVA/, { timeout: 9000 });
  await expect(role(page, "record-start-all")).toBeEnabled();

  await page.route("**/api/cameras", (r) => r.fulfill({ status: 200, contentType: "text/plain", body: "gone" }));
  await expect(what(page, "cam1")).toHaveText("Nevieme, či nahráva", { timeout: 12000 });
  await expect(line(page, "cam1")).toHaveAttribute("data-tone", "quiet");
  await expect(role(page, "record-summary")).toHaveText(/^Nevieme/);
  gate.assertClean();
});

test("on a phone the strip stays in sight and everything fits (shading#87)", async ({ page, request }) => {
  const gate = await open(page, 390, 844);
  const before = await boxes(page);
  await expectFits(page);
  await shot(page, "idle-phone");
  await role(page, "record-start-all").click();
  await expect(role(page, "record-summary")).toHaveText("Nahráva 3 z 3");
  await expect(what(page, "cam1")).toHaveText(/^NAHRÁVA 0:00:0[3-9]$/, { timeout: 9000 });
  expect(await boxes(page)).toEqual(before);
  await expectFits(page);
  await shot(page, "recording-phone");

  await set(request, "cam2", NO_CARD);
  await expect(role(page, "record-summary")).toHaveText("⚠ NENAHRÁVA: Cam 2 (bez karty) · Nahráva 2 z 3", { timeout: 8000 });
  expect(await boxes(page)).toEqual(before);
  await expectFits(page);
  await block(page, "cam2").scrollIntoViewIfNeeded();
  const strip = await role(page, "record-strip").boundingBox();
  expect(strip && strip.y >= 0 && strip.y < 200, "the alarm is in sight with the page scrolled").toBeTruthy();
  for (const name of ["record-start-all", "record-stop-all"]) {
    expect((await role(page, name).boundingBox())?.height, name).toBeGreaterThanOrEqual(44);
  }
  await shot(page, "alarm-phone");
  const stopAll = await role(page, "record-stop-all").boundingBox();
  await set(request, "cam1", says("recording", 700));
  await set(request, "cam4", { online: false, recording: null });
  await expect(role(page, "record-summary")).toHaveText(/NEVIEME.*KONČÍ KARTA.*Nahráva 1 z 3$/, { timeout: 15000 });
  expect(await role(page, "record-stop-all").boundingBox(), "a longer alarm moves no button").toEqual(stopAll);
  await expectFits(page);
  gate.assertClean();
});

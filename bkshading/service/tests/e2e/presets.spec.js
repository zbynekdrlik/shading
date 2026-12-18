// @ts-check
// shading#69: presets. The service on :8775 has three cameras (cam1, cam2, cam4), each on its OWN
// write-applying stub relay (:8772, :8773, :8774, --apply-writes --apply-aperture), and follows the
// tally the first stub serves at /tally. A preset is a whole scene: one name stores every camera's
// iris, ISO, shutter and white balance, and a recall gives each target camera ITS OWN values,
// onto the cameras selected on the cards, onto one camera, or onto all. A camera in PGM keeps its
// iris until the operator confirms it for that camera.
const { test, expect } = require("@playwright/test");
const { consoleGate, neutraliseServiceWorker, waitForApp } = require("./next-helpers");

const SVC = "http://127.0.0.1:8775";
const STUBS = { cam1: "http://127.0.0.1:8772", cam2: "http://127.0.0.1:8773", cam4: "http://127.0.0.1:8774" };
const GRID = [2.8, 4.0, 5.2, 8.0];
const av = (f) => 2 * Math.log2(f);

/** The scene stored in the preset: each camera its own values. */
const SCENE = {
  cam1: { f: 4.0, iso: 400, kelvin: 5600, tint: 2, shutter: 50 },
  cam2: { f: 8.0, iso: 800, kelvin: 4300, tint: -3, shutter: 100 },
  cam4: { f: 2.8, iso: 200, kelvin: 3200, tint: 0, shutter: 60 },
};
/** What every camera shows after the scene changed (before the recall). */
const CHANGED = { f: 5.2, iso: 100, kelvin: 6500, tint: 5, shutter: 125 };

async function setCamera(request, id, v) {
  const params = {
    apertureAv: av(v.f),
    apertureNorm: GRID.indexOf(v.f) / (GRID.length - 1),
    iso: v.iso,
    kelvin: v.kelvin,
    tint: v.tint,
    shutter: v.shutter,
    fps100: 6000,
    sensorFps100: 6000,
    focusDistance: null,
    irisRangePos: 0.5,
  };
  await request.post(`${STUBS[id]}/__state`, { data: { params } });
}

async function writes(request, id) {
  return (await request.get(`${STUBS[id]}/__recorded`)).json();
}

const block = (page, id) => page.locator(`[data-role="camera-block"][data-id="${id}"]`);
const iso = (page, id) => block(page, id).locator('[data-role="iso-val"]');

test.beforeEach(async ({ page, request }) => {
  await neutraliseServiceWorker(page);
  for (const id of Object.keys(STUBS)) {
    await request.post(`${STUBS[id]}/__reset`);
    await setCamera(request, id, SCENE[id]);
  }
  const list = await (await request.get(`${SVC}/api/presets`)).json();
  for (const p of list.presets) await request.delete(`${SVC}/api/presets/${encodeURIComponent(p.name)}`);
});

test.afterEach(async ({ request }) => {
  for (const id of Object.keys(STUBS)) await request.post(`${STUBS[id]}/__reset`);
});

/** Waits until every card shows `scene`'s ISO (the service polls every 2 s). */
async function shows(page, scene) {
  for (const id of Object.keys(STUBS)) {
    const want = String(scene[id] ? scene[id].iso : scene.iso);
    await expect(iso(page, id)).toHaveText(want, { timeout: 10000 });
  }
}

/** The last recall's result line of camera `id`. */
const resultLine = (page, id) => page.locator(`[data-role="preset-result"][data-id="${id}"]`);

async function openPresets(page) {
  await page.locator('[data-role="presets-open"]').click();
  await expect(page.locator('[data-role="presets"]')).toBeVisible();
}

async function closePresets(page) {
  await page.locator('[data-role="presets-close"]').click();
  await expect(page.locator('[data-role="presets"]')).toBeHidden();
}

test("save a scene, recall it onto 2 selected cameras, onto one, onto all; a PGM camera keeps its iris until confirmed, console clean (shading#69)", async ({ page, request }) => {
  const gate = consoleGate(page);
  await page.goto(`${SVC}/`);
  await waitForApp(page);
  await shows(page, SCENE);

  // Save the scene.
  await openPresets(page);
  await page.locator('[data-role="preset-name"]').fill("Kázeň");
  await page.locator('[data-role="preset-save"]').click();
  await expect(page.locator('[data-role="preset-note"]')).toHaveText("Uložený preset „Kázeň“: 3 kamery");
  const row = page.locator('[data-role="preset-row"][data-name="Kázeň"]');
  await expect(row).toBeVisible();
  // Nothing selected yet: "onto the selected" is off.
  await expect(row.locator('[data-role="preset-recall-selected"]')).toBeDisabled();
  await closePresets(page);

  // The scene changes on every camera.
  for (const id of Object.keys(STUBS)) await setCamera(request, id, CHANGED);
  await shows(page, CHANGED);
  const before = {};
  for (const id of Object.keys(STUBS)) before[id] = (await writes(request, id)).length;

  // Select cam1 and cam4 on their cards.
  await block(page, "cam1").locator('[data-role="select"]').click();
  await block(page, "cam4").locator('[data-role="select"]').click();
  await expect(block(page, "cam1")).toHaveClass(/selected/);
  await expect(block(page, "cam2")).not.toHaveClass(/selected/);
  await expect(block(page, "cam4").locator('[data-role="select"]')).toHaveAttribute("aria-pressed", "true");

  // Recall onto the selected: cam1 and cam4 get THEIR OWN values, cam2 nothing.
  await openPresets(page);
  await expect(row.locator('[data-role="preset-recall-selected"]')).toHaveText("Na vybrané (2)");
  await row.locator('[data-role="preset-recall-selected"]').click();
  await expect(resultLine(page, "cam1")).toHaveText("Cam 1: nastavené");
  await expect(resultLine(page, "cam4")).toHaveText("Cam 4: nastavené");
  await expect(resultLine(page, "cam2")).toHaveCount(0);
  const w1 = (await writes(request, "cam1")).slice(before.cam1);
  const w4 = (await writes(request, "cam4")).slice(before.cam4);
  expect(w1).toHaveLength(1);
  expect(w1[0]).toMatchObject({ iso: 400, kelvin: 5600, tint: 2, shutter: 50 });
  expect(w1[0].apertureNorm).toBeCloseTo(1 / 3, 6);
  expect(w4[0]).toMatchObject({ iso: 200, kelvin: 3200, tint: 0, shutter: 60, apertureNorm: 0 });
  expect((await writes(request, "cam2")).length).toBe(before.cam2);
  await closePresets(page);
  // The cards read the cameras back.
  await expect(iso(page, "cam1")).toHaveText("400");
  await expect(iso(page, "cam4")).toHaveText("200");
  await expect(iso(page, "cam2")).toHaveText("100");

  // Recall onto ONE camera: cam2.
  await openPresets(page);
  await row.locator('[data-role="preset-camera"]').selectOption("cam2");
  await row.locator('[data-role="preset-recall-one"]').click();
  await expect(resultLine(page, "cam2")).toHaveText("Cam 2: nastavené");
  await expect(page.locator('[data-role="preset-result"]')).toHaveCount(1);
  const w2 = (await writes(request, "cam2")).slice(before.cam2);
  expect(w2).toHaveLength(1);
  expect(w2[0]).toMatchObject({ iso: 800, kelvin: 4300, tint: -3, shutter: 100, apertureNorm: 1 });
  await closePresets(page);
  await expect(iso(page, "cam2")).toHaveText("800");

  // The scene changes again and cam1 goes LIVE (PGM).
  for (const id of Object.keys(STUBS)) await setCamera(request, id, CHANGED);
  await shows(page, CHANGED);
  await request.post(`${STUBS.cam1}/__tally`, { data: { pgm: 1, pvw: 2 } });
  await expect(block(page, "cam1")).toHaveAttribute("data-tally", "pgm");
  const mark = (await writes(request, "cam1")).length;

  // Recall onto ALL: cam1 gets everything but its iris; the panel says why and offers the confirm.
  await openPresets(page);
  await row.locator('[data-role="preset-recall-all"]').click();
  await expect(resultLine(page, "cam1")).toHaveText(/^Cam 1: nastavené okrem: clona — kamera je v PGM/);
  await expect(resultLine(page, "cam2")).toHaveText("Cam 2: nastavené");
  await expect(resultLine(page, "cam4")).toHaveText("Cam 4: nastavené");
  await expect(resultLine(page, "cam1")).toHaveAttribute("data-outcome", "partial");
  const pgmWrite = (await writes(request, "cam1")).slice(mark);
  expect(pgmWrite).toHaveLength(1);
  expect(pgmWrite[0]).toMatchObject({ iso: 400, kelvin: 5600 });
  expect(pgmWrite[0].apertureNorm).toBeNull();
  await expect(block(page, "cam1").locator('[data-role="fnum"]')).toContainText("5.2");

  // The operator confirms cam1's iris: only cam1 is written, only its aperture; the other
  // cameras' lines of the recall stay on screen.
  const confirm = resultLine(page, "cam1").locator('[data-role="preset-confirm-pgm"]');
  await expect(confirm).toHaveText("Zmeniť clonu aj na Cam 1 (je v PGM)");
  const others = { cam2: (await writes(request, "cam2")).length, cam4: (await writes(request, "cam4")).length };
  await confirm.click();
  await expect(resultLine(page, "cam1")).toHaveText("Cam 1: nastavené");
  await expect(page.locator('[data-role="preset-result"]')).toHaveCount(3);
  await expect(resultLine(page, "cam2")).toHaveText("Cam 2: nastavené");
  const confirmed = (await writes(request, "cam1")).slice(mark + 1);
  expect(confirmed).toHaveLength(1);
  expect(confirmed[0].apertureNorm).toBeCloseTo(1 / 3, 6);
  expect(confirmed[0].iso).toBeNull();
  expect(confirmed[0].kelvin).toBeNull();
  expect((await writes(request, "cam2")).length).toBe(others.cam2);
  expect((await writes(request, "cam4")).length).toBe(others.cam4);
  await closePresets(page);
  await expect(block(page, "cam1").locator('[data-role="fnum"]')).toContainText("4.0");

  // The preset survives in the service and is deleted with two presses.
  await openPresets(page);
  await row.locator('[data-role="preset-delete"]').click();
  await expect(row.locator('[data-role="preset-delete"]')).toHaveText("Naozaj zmazať?");
  await row.locator('[data-role="preset-delete"]').click();
  await expect(row).toHaveCount(0);
  await expect(page.locator('[data-role="preset-note"]')).toHaveText("Zmazaný preset „Kázeň“");
  gate.assertClean();
});

test("a camera offline at the recall is skipped and named, the others are written; an empty name is refused, console clean (shading#69)", async ({ page, request }) => {
  const gate = consoleGate(page);
  await page.goto(`${SVC}/`);
  await waitForApp(page);
  await shows(page, SCENE);
  await openPresets(page);
  await page.locator('[data-role="preset-save"]').click();
  await expect(page.locator('[data-role="preset-note"]')).toHaveText("Zadaj názov presetu (najviac 40 znakov).");
  await page.locator('[data-role="preset-name"]').fill("Spev");
  await page.locator('[data-role="preset-save"]').click();
  await expect(page.locator('[data-role="preset-note"]')).toHaveText("Uložený preset „Spev“: 3 kamery");
  await closePresets(page);

  await request.post(`${STUBS.cam2}/__state`, { data: { online: false } });
  await expect(block(page, "cam2")).toHaveClass(/disabled/, { timeout: 10000 });
  const before = (await writes(request, "cam2")).length;
  await openPresets(page);
  await page.locator('[data-role="preset-row"][data-name="Spev"] [data-role="preset-recall-all"]').click();
  await expect(resultLine(page, "cam2")).toHaveText("Cam 2: vynechaná — kamera nie je pripojená");
  await expect(resultLine(page, "cam2")).toHaveAttribute("data-outcome", "skipped");
  await expect(resultLine(page, "cam1")).toHaveText("Cam 1: nastavené");
  await expect(resultLine(page, "cam4")).toHaveText("Cam 4: nastavené");
  expect((await writes(request, "cam2")).length).toBe(before);
  gate.assertClean();
});

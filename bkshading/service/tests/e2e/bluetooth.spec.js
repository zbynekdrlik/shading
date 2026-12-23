// @ts-check
// Real-browser E2E of the handheld camera's connection (shading#45, the owner-approved redesign of
// 15.12.2026, docs/mockups/ble-connection-v1.html): the block's connection row (USB-C kábel /
// Bluetooth + the camera, pripojená / odpojená), the dialog "Spojenie kamery …" with the
// USB-C | Bluetooth choice, the cameras in range from the relay's scan, "Pripojiť" for a paired
// camera, the inline 6-digit code step for an unpaired one ("Spárovať a pripojiť", the wrong-code
// state), and the operator's own camera names. The real service (:8779) forwards every action to
// its own stub relay (:8778, --bluetooth), which answers like the real relay. Every test ends on a
// clean console.
const { test, expect } = require("@playwright/test");
const { consoleGate, neutraliseServiceWorker } = require("./next-helpers");

const BLE_PANEL = "http://127.0.0.1:8779/";
const BLE_STUB = "http://127.0.0.1:8778";
const POCKET_4K = "B4:E3:F9:4B:12:08";
const POCKET_6K = "7C:9E:BD:00:11:22";
// A switch restarts the relay: the stub is away 3 s (BLE_RESTART_S), then the service's next 2 s
// poll brings its state back.
const AFTER_RESTART = { timeout: 12000 };

// The panel's own Bluetooth log lines (every action and its answer), printed when a test fails:
// a CI-only failure is otherwise blind to what the dialog sent.
let panelLog = [];

test.beforeEach(async ({ page, request }) => {
  panelLog = [];
  const t0 = Date.now();
  page.on("console", (m) => {
    if (m.text().includes("[bluetooth]")) panelLog.push(`+${Date.now() - t0} ms ${m.text()}`);
  });
  await neutraliseServiceWorker(page);
  await request.post(`${BLE_STUB}/__reset`);
});

test.afterEach(async ({ request }, testInfo) => {
  if (testInfo.status !== testInfo.expectedStatus) {
    console.log(`panel Bluetooth log of "${testInfo.title}":\n${panelLog.join("\n")}`);
    console.log(`stub saw: ${JSON.stringify(await seen(request))}`);
  }
  await request.post(`${BLE_STUB}/__reset`);
});

/** The block of camera `id`. */
const block = (page, id) => page.locator(`[data-role="camera-block"][data-id="${id}"]`);
/** The dialog's row of the camera at `address`. */
const row = (dialog, address) => dialog.locator(`[data-role="ble-camera-row"][data-address="${address}"]`);
/** What reached the stub relay. */
const seen = async (request) => (await request.get(`${BLE_STUB}/__ble`)).json();

/** Opens the cam3 dialog and its Bluetooth side; waits for the scan's two rows. */
async function openBluetooth(page) {
  await block(page, "cam3").locator('[data-role="ble-open"]').click();
  const dialog = page.locator('[data-role="ble-dialog"]');
  await expect(dialog).toBeVisible();
  await dialog.locator('[data-role="ble-way-ble"]').click();
  await expect(dialog.locator('[data-role="ble-camera-row"]')).toHaveCount(2);
  return dialog;
}

// The owner, 23.12.2026: the row stood above the values and pushed them out of line.
test("the connection row is the card's last one: the values of all cameras stand at one height (shading#45)", async ({ page }) => {
  const gate = consoleGate(page);
  await page.setViewportSize({ width: 1600, height: 900 });
  await page.goto(BLE_PANEL);
  const [orange, cable] = [block(page, "cam3"), block(page, "cam2")];
  await expect(orange.locator('[data-role="ble-open"]')).toBeVisible({ timeout: 15000 });
  await expect(cable.locator('[data-role="ble-open"]')).toHaveCount(0);
  const top = async (card, role) => {
    const [own, box] = [await card.boundingBox(), await card.locator(`[data-role="${role}"]`).boundingBox()];
    return Math.round(box.y - own.y);
  };
  for (const role of ["iso-inc", "aperture-inc"]) {
    expect(await top(orange, role), role).toBe(await top(cable, role));
  }
  expect(await top(orange, "ble-open")).toBeGreaterThan(await top(orange, "aperture-inc"));
  gate.assertClean();
});

test("the block's connection row opens the dialog; a paired camera connects with Pripojiť (shading#45)", async ({ page, request }) => {
  const gate = consoleGate(page);
  await page.goto(BLE_PANEL);
  const orange = block(page, "cam3");
  // Frame A: the row says the way, the live dot and the cable.
  const link = orange.locator('[data-role="ble-open"]');
  await expect(link.locator('[data-role="ble-link-way"]')).toHaveText("USB-C kábel");
  await expect(link.locator('[data-role="ble-link-dot"]')).toHaveText("pripojená");
  await expect(link.locator('[data-role="ble-link-dot"]')).toHaveClass(/\bon\b/);
  await expect(link.locator('[data-role="ble-link-sub"]')).toHaveText("kábel z Orange Pi do kamery");
  // A cambox block never offers it (the owner's exception is the gimbal handheld only).
  await expect(block(page, "cam2")).toBeVisible();
  await expect(block(page, "cam2").locator('[data-role="ble-open"]')).toHaveCount(0);

  await link.click();
  const dialog = page.locator('[data-role="ble-dialog"]');
  await expect(dialog.locator('[data-role="ble-title"]')).toHaveText("Spojenie kamery Cam 3");
  // The Orange runs USB-C: that side is chosen, nothing to switch, no scan yet.
  await expect(dialog.locator('[data-role="ble-way-usb"]')).toHaveAttribute("aria-checked", "true");
  await expect(dialog.locator('[data-role="ble-usb-note"]')).toContainText("USB-C káblom");
  await expect(dialog.locator('[data-role="ble-to-usb"]')).toBeHidden();
  expect(await seen(request)).toEqual([]);

  // Frame B: Bluetooth scans; "Hľadám…" while it runs, then the cameras in range.
  await dialog.locator('[data-role="ble-way-ble"]').click();
  await expect(dialog.locator('[data-role="ble-way-ble"]')).toHaveAttribute("aria-checked", "true");
  const scan = dialog.locator('[data-role="ble-scan"]');
  await expect(scan).toHaveText("Hľadám…");
  await expect(scan).toBeDisabled();
  await expect(dialog.locator('[data-role="ble-scanning"]')).toHaveText("Hľadám ďalšie kamery…");
  await expect(dialog.locator('[data-role="ble-camera-row"]')).toHaveCount(2);
  await expect(scan).toHaveText("↻ Hľadať znova");
  await expect(scan).toBeEnabled();
  await expect(dialog.locator('[data-role="ble-scanning"]')).toBeHidden();
  const k4 = row(dialog, POCKET_4K);
  await expect(k4.locator('[data-role="ble-camera-name"]')).toHaveText("Pocket Cinema Camera 4K");
  await expect(k4.locator('[data-role="ble-badge"]')).toHaveText("spárovaná");
  await expect(k4.locator('[data-role="ble-signal"]')).toHaveAttribute("data-n", "4");
  const k6 = row(dialog, POCKET_6K);
  await expect(k6.locator('[data-role="ble-badge"]')).toHaveText("nespárovaná");
  await expect(k6.locator('[data-role="ble-camera-sub"]')).toHaveText("ešte nepoužitá");
  await expect(k6.locator('[data-role="ble-signal"]')).toHaveAttribute("data-n", "2");

  // A paired camera: tap, then Pripojiť switches the Orange at once (no pairing).
  await k4.locator('[data-role="ble-camera-pick"]').click();
  await expect(k4.locator('[data-role="ble-connect-strip"]')).toContainText(
    "Prepnúť ručný Orange Pi na túto kameru cez Bluetooth."
  );
  await k4.locator('[data-role="ble-connect"]').click();
  await expect(dialog.locator('[data-role="ble-note"]')).toHaveText(
    "Orange sa reštartuje a prejde na Bluetooth (asi 10 sekúnd)."
  );
  // The relay restarts: the dialog stays and waits, nothing can be sent meanwhile.
  const status = dialog.locator('[data-role="ble-status"]');
  await expect(status).toHaveText("Orange sa reštartuje alebo neodpovedá, čakám…");
  await expect(scan).toBeDisabled();
  // Back: a fresh scan puts the camera in use first, green, "používa sa".
  await expect(status).toBeHidden(AFTER_RESTART);
  await expect(dialog.locator('[data-role="ble-camera-row"]').first()).toHaveAttribute("data-address", POCKET_4K, AFTER_RESTART);
  await expect(k4.locator('[data-role="ble-badge"]')).toHaveText("používa sa", AFTER_RESTART);
  await expect(k4).toHaveClass(/\bused\b/);
  await expect(k4.locator('[data-role="ble-camera-sub"]')).toHaveText("pripojená");
  // Frame D: the block names the camera.
  await expect(link.locator('[data-role="ble-link-way"]')).toHaveText("Bluetooth");
  await expect(link.locator('[data-role="ble-link-sub"]')).toHaveText("Pocket Cinema Camera 4K");

  const calls = await seen(request);
  expect(calls.map((c) => c[0])).toEqual(["/api/ble/scan", "/api/transport", "/api/ble/scan"]);
  expect(calls[1][1]).toEqual({ transport: "ble", bleAddress: POCKET_4K });

  await dialog.locator('[data-role="ble-close"]').click();
  await expect(dialog).toBeHidden();
  gate.assertClean();
});

test("an unpaired camera pairs by the code inline; a wrong code turns red and a new code works (shading#45)", async ({ page, request }) => {
  const gate = consoleGate(page);
  await page.goto(BLE_PANEL);
  const dialog = await openBluetooth(page);
  const k6 = row(dialog, POCKET_6K);
  // Frame C: tapping the unpaired camera starts the pairing at once (the camera shows its code).
  await k6.locator('[data-role="ble-camera-pick"]').click();
  const strip = k6.locator('[data-role="ble-pair-strip"]');
  await expect(strip).toContainText("Na kamere otvor menu Bluetooth.");
  await expect(strip).toContainText("Zadaj 6-miestny kód z displeja kamery.");
  await expect(strip.locator('[data-role="ble-pair-wait"]')).toContainText("Kamera čaká na kód ešte");
  const send = strip.locator('[data-role="ble-pair-send"]');
  await expect(send).toHaveText("Spárovať a pripojiť");
  const code = strip.locator('[data-role="ble-code"]');
  await code.fill("4820");
  await expect(send).toBeDisabled();
  await expect(strip.locator('[data-role="ble-code-box"]').nth(1)).toHaveText("8");
  await code.fill("654321");
  await expect(send).toBeEnabled();
  await send.click();
  // Frame C2: the camera refused the code.
  await expect(strip.locator('[data-role="ble-code-error"]')).toHaveText("✕ Nesprávny kód, skús znova");
  await expect(strip.locator(".code")).toHaveClass(/\bbad\b/);
  await expect(strip).toContainText("Kód sa na kamere po chvíli zmení – opíš aktuálny z displeja.");
  // The pairing started again by itself: the camera shows a fresh code; the new one pairs.
  await expect(strip.locator('[data-role="ble-pair-wait"]')).toContainText("Kamera čaká na kód ešte");
  await code.fill("123456");
  await expect(strip.locator('[data-role="ble-code-error"]')).toBeHidden();
  await send.click();
  // Paired and connected in one go: the relay restarts on Bluetooth with this camera.
  await expect(dialog.locator('[data-role="ble-status"]')).toHaveText(
    "Orange sa reštartuje alebo neodpovedá, čakám…",
    AFTER_RESTART
  );
  await expect(k6.locator('[data-role="ble-badge"]')).toHaveText("používa sa", AFTER_RESTART);
  await expect(dialog.locator('[data-role="ble-camera-row"]').first()).toHaveAttribute("data-address", POCKET_6K);
  const link = block(page, "cam3").locator('[data-role="ble-open"]');
  await expect(link.locator('[data-role="ble-link-way"]')).toHaveText("Bluetooth");
  await expect(link.locator('[data-role="ble-link-sub"]')).toHaveText("Pocket Cinema Camera 6K");

  const calls = (await seen(request)).filter((c) => c[0] !== "/api/ble/scan");
  expect(calls).toEqual([
    ["/api/ble/pair", { address: POCKET_6K, connect: true }],
    ["/api/ble/pin", { pin: "654321" }],
    ["/api/ble/pair", { address: POCKET_6K, connect: true }],
    ["/api/ble/pin", { pin: "123456" }],
  ]);
  gate.assertClean();
});

test("Zrušiť ends the pairing on the Orange; the Orange goes back to the USB-C cable (shading#45)", async ({ page, request }) => {
  const gate = consoleGate(page);
  await page.goto(BLE_PANEL);
  let dialog = await openBluetooth(page);
  const k6 = row(dialog, POCKET_6K);
  await k6.locator('[data-role="ble-camera-pick"]').click();
  await expect(k6.locator('[data-role="ble-pair-wait"]')).toContainText("Kamera čaká na kód ešte");
  await k6.locator('[data-role="ble-pair-cancel"]').click();
  await expect(k6.locator('[data-role="ble-pair-strip"]')).toHaveCount(0);
  await expect.poll(async () => (await seen(request)).map((c) => c[0])).toContain("/api/ble/cancel");

  // Connect the paired 4K, then back to the cable from the USB-C side.
  const k4 = row(dialog, POCKET_4K);
  await k4.locator('[data-role="ble-camera-pick"]').click();
  await k4.locator('[data-role="ble-connect"]').click();
  await expect(k4.locator('[data-role="ble-badge"]')).toHaveText("používa sa", AFTER_RESTART);
  await dialog.locator('[data-role="ble-way-usb"]').click();
  await expect(dialog.locator('[data-role="ble-usb-note"]')).toContainText("cez Bluetooth");
  await dialog.locator('[data-role="ble-to-usb"]').click();
  await expect(dialog.locator('[data-role="ble-note"]')).toHaveText(
    "Orange sa reštartuje a prejde na USB-C kábel (asi 10 sekúnd)."
  );
  const link = block(page, "cam3").locator('[data-role="ble-open"]');
  await expect(link.locator('[data-role="ble-link-way"]')).toHaveText("USB-C kábel", AFTER_RESTART);
  await expect(dialog.locator('[data-role="ble-to-usb"]')).toBeHidden();
  // Closing the dialog with a pairing running cancels it too.
  await dialog.locator('[data-role="ble-close"]').click();
  dialog = await openBluetooth(page);
  await row(dialog, POCKET_6K).locator('[data-role="ble-camera-pick"]').click();
  await expect(row(dialog, POCKET_6K).locator('[data-role="ble-pair-wait"]')).toContainText("Kamera čaká na kód ešte");
  await dialog.locator('[data-role="ble-close"]').click();
  await expect
    .poll(async () => (await seen(request)).filter((c) => c[0] === "/api/ble/cancel").length)
    .toBe(2);
  gate.assertClean();
});

test("a pairing record from before the tap never swallows Zrušiť's cancel (shading#45, CI run 49530575682)", async ({ page, request }) => {
  // The relay keeps its last pairing record: here the 6K's `paired` from a minute ago (an earlier
  // pairing whose bond is gone, or the previous test's pairing still in the service's cached
  // state). The panel took that old record for this tap's outcome, closed its pairing and sent no
  // cancel, while the relay's new pairing kept its rw window open.
  const gate = consoleGate(page);
  const initial = await (await request.get(`${BLE_STUB}/api/state`)).json();
  await request.post(`${BLE_STUB}/__state`, {
    data: {
      bluetooth: {
        ...initial.bluetooth,
        pairing: { phase: "paired", address: POCKET_6K, error: null, ageMs: 60000 },
      },
    },
  });
  // The service polled the old record (two polls: the first may still be on its way) before the
  // page opens, so its first push carries it.
  const gets = async () => (await (await request.get(`${BLE_STUB}/__gets`)).json()).gets;
  const before = await gets();
  await expect.poll(gets).toBeGreaterThan(before + 1);
  await page.goto(BLE_PANEL);
  const dialog = await openBluetooth(page);
  const k6 = row(dialog, POCKET_6K);
  await k6.locator('[data-role="ble-camera-pick"]').click();
  await expect(k6.locator('[data-role="ble-pair-wait"]')).toContainText("Kamera čaká na kód ešte");
  await k6.locator('[data-role="ble-pair-cancel"]').click();
  await expect(k6.locator('[data-role="ble-pair-strip"]')).toHaveCount(0);
  await expect.poll(async () => (await seen(request)).map((c) => c[0])).toContain("/api/ble/cancel");
  await expect
    .poll(async () => (await (await request.get(`${BLE_STUB}/api/state`)).json()).bluetooth.pairing)
    .toMatchObject({ phase: "failed", error: "canceled" });
  gate.assertClean();
});

test("a camera gets the operator's own name, shown in the list and on the block, kept by the Orange (shading#45)", async ({ page, request }) => {
  const gate = consoleGate(page);
  await page.goto(BLE_PANEL);
  const dialog = await openBluetooth(page);
  const k4 = row(dialog, POCKET_4K);
  // Pencil, then Zrušiť: nothing changes.
  await k4.locator('[data-role="ble-rename"]').click();
  await k4.locator('[data-role="ble-name-input"]').fill("nie");
  await k4.locator('[data-role="ble-name-cancel"]').click();
  await expect(k4.locator('[data-role="ble-name-input"]')).toHaveCount(0);
  await expect(k4.locator('[data-role="ble-camera-name"]')).toHaveText("Pocket Cinema Camera 4K");
  // Pencil, then Uložiť: the custom name replaces the advertised one, which stays below.
  await k4.locator('[data-role="ble-rename"]').click();
  await k4.locator('[data-role="ble-name-input"]').fill("cam5");
  await k4.locator('[data-role="ble-name-save"]').click();
  await expect(k4.locator('[data-role="ble-camera-name"]')).toHaveText("cam5");
  await expect(k4.locator('[data-role="ble-camera-sub"]')).toHaveText("Pocket Cinema Camera 4K · spárovaná s týmto Orange");
  // Connected, the block's row names it "cam5".
  await k4.locator('[data-role="ble-camera-pick"]').click();
  await k4.locator('[data-role="ble-connect"]').click();
  const link = block(page, "cam3").locator('[data-role="ble-open"]');
  await expect(link.locator('[data-role="ble-link-sub"]')).toHaveText("cam5", AFTER_RESTART);
  // The name lives on the Orange: a fresh page and a fresh scan still show it.
  await page.reload();
  await block(page, "cam3").locator('[data-role="ble-open"]').click();
  const again = page.locator('[data-role="ble-dialog"]');
  await expect(again.locator('[data-role="ble-way-ble"]')).toHaveAttribute("aria-checked", "true");
  await expect(row(again, POCKET_4K).locator('[data-role="ble-camera-name"]')).toHaveText("cam5");
  // An empty name brings the advertised one back.
  await row(again, POCKET_4K).locator('[data-role="ble-rename"]').click();
  await row(again, POCKET_4K).locator('[data-role="ble-name-input"]').fill("");
  await row(again, POCKET_4K).locator('[data-role="ble-name-save"]').click();
  await expect(row(again, POCKET_4K).locator('[data-role="ble-camera-name"]')).toHaveText("Pocket Cinema Camera 4K");
  await expect(block(page, "cam3").locator('[data-role="ble-link-sub"]')).toHaveText("Pocket Cinema Camera 4K");
  const names = (await seen(request)).filter((c) => c[0] === "/api/ble/name").map((c) => c[1]);
  expect(names).toEqual([
    { address: POCKET_4K, name: "cam5" },
    { address: POCKET_4K, name: "" },
  ]);
  gate.assertClean();
});

test("a pairing the camera refuses before any code is not a wrong code and never loops (shading#45)", async ({ page, request }) => {
  const gate = consoleGate(page);
  await request.post(`${BLE_STUB}/__ble`, { data: { rejectNoPin: true } });
  await page.goto(BLE_PANEL);
  const dialog = await openBluetooth(page);
  const k6 = row(dialog, POCKET_6K);
  await k6.locator('[data-role="ble-camera-pick"]').click();
  const strip = k6.locator('[data-role="ble-pair-strip"]');
  // The reason in words, no red code, no automatic second pairing.
  await expect(strip.locator('[data-role="ble-pair-wait"]')).toContainText("menu Bluetooth", AFTER_RESTART);
  await expect(strip.locator('[data-role="ble-code-error"]')).toBeHidden();
  await page.waitForTimeout(3000);
  const pairs = (await seen(request)).filter((c) => c[0] === "/api/ble/pair");
  expect(pairs).toHaveLength(1);
  // "Spárovať a pripojiť" starts it again on the operator's click.
  await strip.locator('[data-role="ble-pair-send"]').click();
  await expect(strip.locator('[data-role="ble-pair-wait"]')).toContainText("Kamera čaká na kód ešte", AFTER_RESTART);
  expect((await seen(request)).filter((c) => c[0] === "/api/ble/pair")).toHaveLength(2);
  await dialog.locator('[data-role="ble-close"]').click();
  gate.assertClean();
});

test("closing the dialog right after tapping an unpaired camera still cancels the pairing (shading#45)", async ({ page, request }) => {
  const gate = consoleGate(page);
  await page.goto(BLE_PANEL);
  const dialog = await openBluetooth(page);
  await row(dialog, POCKET_6K).locator('[data-role="ble-camera-pick"]').click();
  // Before the relay's state reached the panel.
  await expect.poll(async () => (await seen(request)).map((c) => c[0])).toContain("/api/ble/pair");
  await dialog.locator('[data-role="ble-close"]').click();
  await expect(dialog).toBeHidden();
  await expect
    .poll(async () => (await seen(request)).filter((c) => c[0] === "/api/ble/cancel").length)
    .toBe(1);
  const state = await (await request.get(`${BLE_STUB}/api/state`)).json();
  expect(state.bluetooth.pairing).toMatchObject({ phase: "failed", error: "canceled" });
  gate.assertClean();
});

test("Zrušiť while the pair request is still on its way cancels after it, never before (shading#45)", async ({ page, request }) => {
  const gate = consoleGate(page);
  await page.goto(BLE_PANEL);
  const dialog = await openBluetooth(page);
  // The relay takes the pair request 1.5 s late: a cancel sent at once would arrive first.
  await request.post(`${BLE_STUB}/__ble`, { data: { pairDelayMs: 1500 } });
  const k6 = row(dialog, POCKET_6K);
  await k6.locator('[data-role="ble-camera-pick"]').click();
  await k6.locator('[data-role="ble-pair-cancel"]').click();
  await expect
    .poll(async () => (await seen(request)).filter((c) => c[0] !== "/api/ble/scan").map((c) => c[0]), { timeout: 8000 })
    .toEqual(["/api/ble/pair", "/api/ble/cancel"]);
  await expect
    .poll(async () => (await (await request.get(`${BLE_STUB}/api/state`)).json()).bluetooth.pairing)
    .toMatchObject({ phase: "failed", error: "canceled" });
  gate.assertClean();
});

test("closing the dialog while the pair request is still on its way cancels after it (shading#45)", async ({ page, request }) => {
  const gate = consoleGate(page);
  await page.goto(BLE_PANEL);
  const dialog = await openBluetooth(page);
  await request.post(`${BLE_STUB}/__ble`, { data: { pairDelayMs: 1500 } });
  await row(dialog, POCKET_6K).locator('[data-role="ble-camera-pick"]').click();
  await dialog.locator('[data-role="ble-close"]').click();
  await expect
    .poll(async () => (await seen(request)).filter((c) => c[0] !== "/api/ble/scan").map((c) => c[0]), { timeout: 8000 })
    .toEqual(["/api/ble/pair", "/api/ble/cancel"]);
  await expect
    .poll(async () => (await (await request.get(`${BLE_STUB}/api/state`)).json()).bluetooth.pairing)
    .toMatchObject({ phase: "failed", error: "canceled" });
  gate.assertClean();
});

test("the camera in use with its link down and no bond can be paired again by tapping it (shading#45, owner 15.12.2026)", async ({ page, request }) => {
  // The owner's case: the Orange was set to cam5 over Bluetooth, its bond was lost, the block said
  // "odpojená", the row "používa sa" – and tapping the row did nothing.
  await request.post(`${BLE_STUB}/__ble`, {
    data: { scan: [{ address: POCKET_4K, name: "Pocket Cinema Camera 4K", rssi: -55, paired: false }] },
  });
  await request.post(`${BLE_STUB}/__state`, {
    data: {
      online: false,
      bluetooth: { transport: "ble", address: POCKET_4K, supported: true, pairing: null },
    },
  });
  const gate = consoleGate(page);
  await page.goto(BLE_PANEL);
  const link = block(page, "cam3").locator('[data-role="ble-open"]');
  await expect(link.locator('[data-role="ble-link-dot"]')).toHaveText("odpojená");
  await link.click();
  const dialog = page.locator('[data-role="ble-dialog"]');
  await expect(dialog.locator('[data-role="ble-way-ble"]')).toHaveAttribute("aria-checked", "true");
  const k4 = row(dialog, POCKET_4K);
  await expect(k4.locator('[data-role="ble-badge"]')).toHaveText("používa sa");
  await k4.locator('[data-role="ble-camera-pick"]').click();
  // The tap starts the pairing at once: the code step opens under the row.
  const strip = k4.locator('[data-role="ble-pair-strip"]');
  await expect(strip).toContainText("Zadaj 6-miestny kód z displeja kamery.");
  await strip.locator('[data-role="ble-code"]').fill("123456");
  await strip.locator('[data-role="ble-pair-send"]').click();
  await expect
    .poll(async () => (await seen(request)).filter((c) => c[0] !== "/api/ble/scan"))
    .toEqual([
      ["/api/ble/pair", { address: POCKET_4K, connect: true }],
      ["/api/ble/pin", { pin: "123456" }],
    ]);
  gate.assertClean();
});

test("after the code the block reads pripája sa until the camera is linked (shading#45, owner 15.12.2026)", async ({ page, request }) => {
  // The owner: after the code the block said "odpojená", then "pripojená"; it must say it connects.
  const gate = consoleGate(page);
  await page.goto(BLE_PANEL);
  const dialog = await openBluetooth(page);
  const k6 = row(dialog, POCKET_6K);
  await k6.locator('[data-role="ble-camera-pick"]').click();
  const strip = k6.locator('[data-role="ble-pair-strip"]');
  await expect(strip.locator('[data-role="ble-pair-wait"]')).toContainText("Kamera čaká na kód ešte");
  // The stub's camera is offline from here: the Orange restarts and has not reached it yet.
  await request.post(`${BLE_STUB}/__state`, { data: { online: false } });
  await strip.locator('[data-role="ble-code"]').fill("123456");
  await strip.locator('[data-role="ble-pair-send"]').click();
  const dot = block(page, "cam3").locator('[data-role="ble-open"]').locator('[data-role="ble-link-dot"]');
  await expect(dot).toHaveText("pripája sa", AFTER_RESTART);
  await expect(dot).toHaveClass(/\bwait\b/);
  await expect(k6.locator('[data-role="ble-badge"]')).toHaveText("používa sa", AFTER_RESTART);
  // The camera answers: linked.
  await request.post(`${BLE_STUB}/__state`, { data: { online: true } });
  await expect(dot).toHaveText("pripojená", AFTER_RESTART);
  await expect(dot).toHaveClass(/\bon\b/);
  gate.assertClean();
});

test("the code goes to the Orange once: more taps and Enter send nothing until the relay answers the pairing (shading#45, live 16.12.2026)", async ({ page, request }) => {
  // Live cam4-shading: one pairing got two PIN posts 1.7 s apart (both 202) and the camera refused.
  // The 202 came back at once while the panel's state still read waiting-for-pin (the next push is
  // ~2 s away), so the button was live again for a second tap.
  const gate = consoleGate(page);
  await page.goto(BLE_PANEL);
  const dialog = await openBluetooth(page);
  const k6 = row(dialog, POCKET_6K);
  await k6.locator('[data-role="ble-camera-pick"]').click();
  const strip = k6.locator('[data-role="ble-pair-strip"]');
  await expect(strip.locator('[data-role="ble-pair-wait"]')).toContainText("Kamera čaká na kód ešte");
  const send = strip.locator('[data-role="ble-pair-send"]');
  const code = strip.locator('[data-role="ble-code"]');
  await code.fill("123456");
  await expect(send).toBeEnabled();
  await send.click();
  // The operator taps again and presses Enter while the panel still shows the camera waiting.
  for (let i = 0; i < 6; i++) {
    await send.click({ force: true });
    await code.press("Enter");
    await page.waitForTimeout(250);
  }
  await expect(send).toBeDisabled();
  await expect(dialog.locator('[data-role="ble-status"]')).toHaveText(
    "Orange sa reštartuje alebo neodpovedá, čakám…",
    AFTER_RESTART
  );
  await expect(k6.locator('[data-role="ble-badge"]')).toHaveText("používa sa", AFTER_RESTART);
  const pins = (await seen(request)).filter((c) => c[0] === "/api/ble/pin");
  expect(pins).toEqual([["/api/ble/pin", { pin: "123456" }]]);
  gate.assertClean();
});

test("a code the Orange refused can be sent again (shading#45)", async ({ page, request }) => {
  const gate = consoleGate(page);
  await page.goto(BLE_PANEL);
  const dialog = await openBluetooth(page);
  const k6 = row(dialog, POCKET_6K);
  await k6.locator('[data-role="ble-camera-pick"]').click();
  const strip = k6.locator('[data-role="ble-pair-strip"]');
  await expect(strip.locator('[data-role="ble-pair-wait"]')).toContainText("Kamera čaká na kód ešte");
  // The relay refuses the first PIN (409 not-waiting-for-pin) while the phase stays: nothing was
  // taken, so the same code may go again.
  await request.post(`${BLE_STUB}/__ble`, { data: { pinLate: true } });
  const send = strip.locator('[data-role="ble-pair-send"]');
  await strip.locator('[data-role="ble-code"]').fill("123456");
  await send.click();
  await expect(dialog.locator('[data-role="ble-note"]')).toHaveText("Kamera teraz kód nečaká. Spusti párovanie znova.");
  await expect(send).toBeEnabled();
  await send.click();
  await expect(k6.locator('[data-role="ble-badge"]')).toHaveText("používa sa", AFTER_RESTART);
  const pins = (await seen(request)).filter((c) => c[0] === "/api/ble/pin");
  expect(pins).toHaveLength(2);
  gate.assertClean();
});

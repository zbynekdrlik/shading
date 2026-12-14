// @ts-check
// Real-browser E2E of the Orange's Bluetooth controls (shading#45, owner ROZHODNUTÉ 14.12.2026:
// "vo webke zadáme heslo a bežíme"): on a handheld block the operator switches the Orange to
// Bluetooth, picks the camera, pairs it by typing the PIN the camera shows, and the panel follows
// the relay's progress. The real service (:8779) forwards every action to its own stub relay
// (:8778, --bluetooth), which answers like the real relay. Every test ends on a clean console.
const { test, expect } = require("@playwright/test");
const { consoleGate, neutraliseServiceWorker } = require("./next-helpers");

const BLE_PANEL = "http://127.0.0.1:8779/";
const BLE_STUB = "http://127.0.0.1:8778";
const POCKET_4K = "B4:E3:F9:4B:12:08";
// A switch restarts the relay: the stub is away 3 s (BLE_RESTART_S), then the service's next 2 s
// poll brings its state back.
const AFTER_RESTART = { timeout: 10000 };

test.beforeEach(async ({ page, request }) => {
  await neutraliseServiceWorker(page);
  await request.post(`${BLE_STUB}/__reset`);
});

test.afterEach(async ({ request }) => {
  await request.post(`${BLE_STUB}/__reset`);
});

/** The block of camera `id`. */
const block = (page, id) => page.locator(`[data-role="camera-block"][data-id="${id}"]`);

test("an Orange switches to Bluetooth and pairs by the PIN typed on the web, console clean (shading#45)", async ({ page, request }) => {
  const gate = consoleGate(page);
  await page.goto(BLE_PANEL);
  const orange = block(page, "cam3");
  const open = orange.locator('[data-role="ble-open"]');
  await expect(open).toBeVisible();
  await expect(open).toHaveText("USB-C");
  // A cambox block never offers Bluetooth (the owner's exception is the gimbal handheld only).
  await expect(block(page, "cam2")).toBeVisible();
  await expect(block(page, "cam2").locator('[data-role="ble-open"]')).toBeHidden();

  await open.click();
  const dialog = page.locator('[data-role="ble-dialog"]');
  await expect(dialog).toBeVisible();
  await expect(dialog.locator('[data-role="ble-camera-label"]')).toHaveText("Cam 3");
  await expect(dialog.locator('[data-role="ble-transport"]')).toHaveText("Teraz: USB-C kábel");
  // No camera address yet: nothing to pair.
  await expect(dialog.locator('[data-role="ble-pair"]')).toBeDisabled();
  await expect(dialog.locator('[data-role="ble-pin-form"]')).toBeHidden();

  // Two Pockets in range: the panel offers the choice.
  await dialog.locator('[data-role="ble-on"]').click();
  await expect(dialog.locator('[data-role="ble-note"]')).toContainText("Nablízku je viac kamier");
  const choices = dialog.locator('[data-role="ble-camera"]');
  await expect(choices).toHaveCount(2);
  await expect(choices.first()).toHaveText(`Pocket Cinema Camera 4K (${POCKET_4K})`);
  await choices.first().click();
  await expect(dialog.locator('[data-role="ble-note"]')).toHaveText(
    "Orange sa reštartuje a prejde na Bluetooth (asi 10 sekúnd)."
  );
  await expect(choices).toHaveCount(0);
  // The relay restarts (the stub answers no state for 3 s): the dialog stays, says it waits, keeps
  // the note and sends nothing meanwhile (review finding 5).
  const status = dialog.locator('[data-role="ble-status"]');
  await expect(status).toHaveText("Orange sa reštartuje alebo neodpovedá, čakám…");
  await expect(status).toHaveAttribute("data-tone", "wait");
  await expect(dialog).toBeVisible();
  await expect(dialog.locator('[data-role="ble-note"]')).toContainText("Orange sa reštartuje a prejde na Bluetooth");
  await expect(dialog.locator('[data-role="ble-pair"]')).toBeDisabled();
  await expect(dialog.locator('[data-role="ble-off"]')).toBeDisabled();
  // Back: the next push shows the Orange on Bluetooth, on the block and in the dialog.
  await expect(dialog.locator('[data-role="ble-transport"]')).toHaveText(`Teraz: Bluetooth (kamera ${POCKET_4K})`, AFTER_RESTART);
  await expect(open).toHaveText("Bluetooth", AFTER_RESTART);

  // Pair: the camera shows its PIN, the operator types it here.
  await expect(status).toBeHidden();
  await dialog.locator('[data-role="ble-pair"]').click();
  await expect(status).toContainText("Čakám na kód z kamery");
  await expect(status).toHaveAttribute("data-tone", "wait");
  const form = dialog.locator('[data-role="ble-pin-form"]');
  await expect(form).toBeVisible();
  const send = form.locator('[data-role="ble-pin-send"]');
  await form.locator('[data-role="ble-pin"]').fill("12345");
  await expect(send).toBeDisabled();
  await form.locator('[data-role="ble-pin"]').fill("123456");
  await expect(send).toBeEnabled();
  await send.click();
  await expect(status).toHaveText("Spárované");
  await expect(status).toHaveAttribute("data-tone", "ok");
  await expect(form).toBeHidden();

  // What reached the relay: the switch (scan, then the chosen camera), the pairing, the PIN.
  const seen = await (await request.get(`${BLE_STUB}/__ble`)).json();
  expect(seen).toEqual([
    ["/api/transport", { transport: "ble", bleAddress: null }],
    ["/api/transport", { transport: "ble", bleAddress: POCKET_4K }],
    ["/api/ble/pair", { address: null }], // typed by the service
    ["/api/ble/pin", { pin: "123456" }],
  ]);

  await dialog.locator('[data-role="ble-close"]').click();
  await expect(dialog).toBeHidden();
  gate.assertClean();
});

test("a wrong PIN says so in Slovak and the pairing can be repeated; the Orange goes back to USB-C (shading#45)", async ({ page, request }) => {
  const gate = consoleGate(page);
  // One camera in range: the switch takes it without a choice.
  await request.post(`${BLE_STUB}/__ble`, { data: { scan: [{ address: POCKET_4K, name: "Pocket Cinema Camera 4K" }] } });
  await page.goto(BLE_PANEL);
  const orange = block(page, "cam3");
  await orange.locator('[data-role="ble-open"]').click();
  const dialog = page.locator('[data-role="ble-dialog"]');
  await dialog.locator('[data-role="ble-on"]').click();
  await expect(dialog.locator('[data-role="ble-camera"]')).toHaveCount(0);
  await expect(dialog.locator('[data-role="ble-transport"]')).toHaveText(`Teraz: Bluetooth (kamera ${POCKET_4K})`, AFTER_RESTART);

  const status = dialog.locator('[data-role="ble-status"]');
  const pin = dialog.locator('[data-role="ble-pin"]');
  await dialog.locator('[data-role="ble-pair"]').click();
  await expect(status).toContainText("Čakám na kód z kamery");
  await pin.fill("654321");
  await dialog.locator('[data-role="ble-pin-send"]').click();
  await expect(status).toContainText("Chyba: kamera kód neprijala");
  await expect(status).toHaveAttribute("data-tone", "bad");
  await expect(pin).toHaveValue("");

  await dialog.locator('[data-role="ble-pair"]').click();
  await expect(status).toContainText("Čakám na kód z kamery");
  await pin.fill("123 456");
  await dialog.locator('[data-role="ble-pin-send"]').click();
  await expect(status).toHaveText("Spárované");

  await dialog.locator('[data-role="ble-off"]').click();
  await expect(status).toHaveText("Orange sa reštartuje alebo neodpovedá, čakám…");
  await expect(dialog.locator('[data-role="ble-note"]')).toHaveText(
    "Orange sa reštartuje a prejde na USB-C kábel (asi 10 sekúnd)."
  );
  await expect(dialog.locator('[data-role="ble-transport"]')).toHaveText("Teraz: USB-C kábel", AFTER_RESTART);
  await expect(orange.locator('[data-role="ble-open"]')).toHaveText("USB-C");
  gate.assertClean();
});

test("a PIN that reaches the relay after it stopped waiting is a note, never a console error (shading#45)", async ({ page, request }) => {
  const gate = consoleGate(page);
  await request.post(`${BLE_STUB}/__ble`, { data: { scan: [{ address: POCKET_4K, name: "Pocket Cinema Camera 4K" }] } });
  await page.goto(BLE_PANEL);
  await block(page, "cam3").locator('[data-role="ble-open"]').click();
  const dialog = page.locator('[data-role="ble-dialog"]');
  await dialog.locator('[data-role="ble-on"]').click();
  await expect(dialog.locator('[data-role="ble-transport"]')).toHaveText(`Teraz: Bluetooth (kamera ${POCKET_4K})`, AFTER_RESTART);
  await dialog.locator('[data-role="ble-pair"]').click();
  await expect(dialog.locator('[data-role="ble-status"]')).toContainText("Čakám na kód z kamery");
  // The relay's 120 s ran out just before the PIN arrived: it answers 409, the service 200.
  await request.post(`${BLE_STUB}/__ble`, { data: { pinLate: true } });
  await dialog.locator('[data-role="ble-pin"]').fill("123456");
  await dialog.locator('[data-role="ble-pin-send"]').click();
  await expect(dialog.locator('[data-role="ble-note"]')).toHaveText(
    "Kamera teraz kód nečaká. Spusti párovanie znova."
  );
  const seen = await (await request.get(`${BLE_STUB}/__ble`)).json();
  expect(seen[seen.length - 1]).toEqual(["/api/ble/pin", { pin: "123456" }]);
  gate.assertClean();
});

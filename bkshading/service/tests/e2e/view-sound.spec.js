// @ts-check
// The sound of the program on the page /view (shading#148), with the tone of vswitcher's stand-in. In
// Google Chrome, which decodes it as on the operator's computer.
const { test, expect } = require("@playwright/test");
const { consoleGate } = require("./next-helpers");
const { VIEW, startSwitcher } = require("./view-helpers");

test.use({ channel: "chrome" });

let switcher;
test.beforeEach(async () => {
  switcher = await startSwitcher();
});
test.afterEach(() => switcher.stop());

const stats = (page) => page.evaluate(() => window.__listen && window.__listen());
const listening = async () => (await switcher.look()).listening;

test("the key turns the sound of the program on and off, with its volume", async ({ page }) => {
  const gate = consoleGate(page);
  await page.goto(`${VIEW}/view`);
  const key = page.getByTestId("view-listen");
  await expect(page.getByTestId("view-field")).toHaveCount(15);
  // silent until somebody asks for it, and vswitcher makes no sound for nobody
  await expect(key).toHaveAttribute("aria-pressed", "false");
  await expect(page.getByTestId("view-volume")).toHaveCount(0);
  expect(await listening()).toBe(0);

  await key.click();
  await expect(key).toHaveAttribute("aria-pressed", "true");
  await expect.poll(async () => (await stats(page))?.played ?? 0).toBeGreaterThan(50);
  const playing = await stats(page);
  expect(playing.error).toBeFalsy();
  expect(playing.level).toBeGreaterThan(-60);
  expect(playing.gain).toBeCloseTo(1, 5);
  await expect(page.getByTestId("view-unheard")).toHaveCount(0);
  await page.getByTestId("view-volume").fill("0");
  await expect.poll(async () => (await stats(page)).gain).toBe(0);
  await page.getByTestId("view-volume").fill("1");
  await expect.poll(async () => (await stats(page)).gain).toBeGreaterThan(3.9);

  await key.click();
  await expect(key).toHaveAttribute("aria-pressed", "false");
  await expect.poll(listening).toBe(0);
  gate.assertClean();
});

test("says why there is no sound, and goes on by itself", async ({ page }) => {
  const gate = consoleGate(page);
  await switcher.noSound("Z mixu nič neprichádza");
  await page.goto(`${VIEW}/view`);
  await page.getByTestId("view-listen").click();
  const why = page.getByTestId("view-unheard");
  await expect(why).toHaveText("Z mixu nič neprichádza");
  await switcher.noSound(null);
  await expect(why).toHaveCount(0);
  await expect.poll(async () => (await stats(page)).played).toBeGreaterThan(20);
  await switcher.stop();
  await expect(why).toHaveText("Zvuk neprichádza, vswitcher neodpovedá.");
  switcher = await startSwitcher();
  await expect(why).toHaveCount(0);
  gate.assertClean();
});

test("the large window has no sound of its own", async ({ page }) => {
  const gate = consoleGate(page);
  await page.goto(`${VIEW}/view-big`);
  await expect(page.getByTestId("view-field")).toHaveCount(1);
  await expect(page.getByTestId("view-listen")).toHaveCount(0);
  gate.assertClean();
});

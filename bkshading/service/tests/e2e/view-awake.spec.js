// @ts-check
// The page /view keeps the screen on while it shows the picture (shading#82): the operator watches it
// for hours without a touch. The lock is wstack-view's; here it is checked that this page has it.
const { test, expect } = require("@playwright/test");
const { consoleGate } = require("./next-helpers");
const { VIEW, playFilm } = require("./view-helpers");

test.use({ channel: "chrome" });

test("asks the browser to keep the screen on once the picture is there", async ({ page }) => {
  const gate = consoleGate(page);
  await page.addInitScript(() => {
    window.locks = [];
    const request = navigator.wakeLock.request.bind(navigator.wakeLock);
    navigator.wakeLock.request = (kind) => {
      window.locks.push(kind);
      return request(kind);
    };
  });
  await page.goto(`${VIEW}/view`);
  await expect(page.getByTestId("view-notice")).toHaveCount(1);
  expect(await page.evaluate(() => window.locks)).toEqual([]);
  const film = playFilm();
  try {
    await expect(page.getByTestId("view-notice")).toHaveCount(0);
    await expect.poll(() => page.evaluate(() => window.locks[0])).toBe("screen");
    film.assertPlays();
  } finally {
    await film.stop();
  }
  gate.assertClean();
});

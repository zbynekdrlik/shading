// @ts-check
// shading#144: the page before its program runs. The loader is wstack-page's; the words and the key
// are ours (panel/index.html).
const { test, expect } = require("@playwright/test");
const { PANEL, consoleGate, neutraliseServiceWorker, waitForApp } = require("./next-helpers");

test("a program that does not come is said, and the key loads the page again", async ({ page }) => {
  await neutraliseServiceWorker(page);
  const gate = consoleGate(page);
  await page.route("**/*.wasm", (route) => route.fulfill({ status: 503, body: "" }));
  await page.goto(PANEL);
  await expect(page.getByTestId("load-error")).toBeVisible();
  await expect(page.getByTestId("load-error")).toContainText("Panel sa nenačítal.");
  await expect(page.locator("#loading")).toBeHidden();
  // The failure stands in the console too: the browser's own line and the loader's.
  expect(gate.problems.length).toBeGreaterThan(0);
  for (const line of gate.problems) expect(line).toMatch(/503|the page did not load/);

  await page.unroute("**/*.wasm");
  gate.problems.length = 0;
  await page.getByRole("button", { name: "Skúsiť znova" }).click();
  await waitForApp(page);
  await expect(page.getByTestId("load-error")).toHaveCount(0);
  await expect(page.locator("#loading")).toHaveCount(0);
  gate.assertClean();
});

test("a loader that does not come is said too", async ({ page }) => {
  await neutraliseServiceWorker(page);
  await page.route("**/wstack-load.js", (route) => route.fulfill({ status: 503, body: "" }));
  await page.goto(PANEL);
  await expect(page.getByTestId("load-error")).toBeVisible();
  await expect(page.locator("#loading")).toBeHidden();
});

// @ts-check
// shading#68: a panel opened with ?panel=<name> keeps the name in its browser, sends it with its
// 2 s beat, and the service reports it: GET /api/panels lists it, GET /api/status carries
// panels.<name>.live (dcontroller's readiness reads it). A hidden page is not live at once.
const { test, expect } = require("@playwright/test");
const { consoleGate, neutraliseServiceWorker, waitForApp } = require("./next-helpers");

test.beforeEach(async ({ page }) => {
  await neutraliseServiceWorker(page);
});

async function status(request) {
  return (await request.get("/api/status")).json();
}

test("a named panel is live in /api/status, keeps its name after a reload, and a hidden page is not live, console clean (shading#68)", async ({ page, request }) => {
  const gate = consoleGate(page);
  await page.goto("/?panel=Grading-PP");
  await waitForApp(page);
  await expect(page.locator("html")).toHaveAttribute("data-panel-name", "grading-pp");
  const id = await page.locator("html").getAttribute("data-panel-id");
  expect(id).toBeTruthy();

  await expect
    .poll(async () => (await status(request)).panels?.["grading-pp"]?.live, { timeout: 10000 })
    .toBe(true);
  // The socket opens after the first beat: the next beat (2 s) says so.
  await expect
    .poll(
      async () => {
        const list = (await (await request.get("/api/panels")).json()).panels;
        return list.find((p) => p.panel === id);
      },
      { timeout: 10000 },
    )
    .toMatchObject({ name: "grading-pp", visible: true, live: true, wsOpen: true });

  // The page goes hidden: its beat says so at once, the panel is no longer live.
  await page.evaluate(() => {
    Object.defineProperty(Document.prototype, "visibilityState", { get: () => "hidden", configurable: true });
    document.dispatchEvent(new Event("visibilitychange", { bubbles: true }));
  });
  await expect
    .poll(async () => (await status(request)).panels?.["grading-pp"]?.live, { timeout: 5000 })
    .toBe(false);

  // A reload without the parameter keeps the name (the notebook's shortcut needs it once).
  await page.goto("/");
  await waitForApp(page);
  await expect(page.locator("html")).toHaveAttribute("data-panel-name", "grading-pp");
  expect(await page.evaluate(() => localStorage.getItem("shading.panel"))).toBe("grading-pp");
  const id2 = await page.locator("html").getAttribute("data-panel-id");
  await expect
    .poll(
      async () => {
        const list = (await (await request.get("/api/panels")).json()).panels;
        return list.find((p) => p.panel === id2)?.name;
      },
      { timeout: 10000 },
    )
    .toBe("grading-pp");

  // An empty parameter forgets it.
  await page.goto("/?panel=");
  await waitForApp(page);
  await expect(page.locator("html")).not.toHaveAttribute("data-panel-name", /.*/);
  expect(await page.evaluate(() => localStorage.getItem("shading.panel"))).toBeNull();
  gate.assertClean();
});

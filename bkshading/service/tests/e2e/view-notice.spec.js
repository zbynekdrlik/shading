// @ts-check
// What the page /view says when a browser cannot show the picture (shading#82).
const { test, expect } = require("@playwright/test");
const { consoleGate } = require("./next-helpers");
const { VIEW, playFilm } = require("./view-helpers");

// a name that is not this machine's own: only https would make a page there secure
test.use({ launchOptions: { args: ["--host-resolver-rules=MAP shading.test 127.0.0.1"] } });

test("says that the page needs https", async ({ page }) => {
  const gate = consoleGate(page);
  const sockets = [];
  page.on("websocket", (ws) => sockets.push(ws.url()));
  await page.goto(`${VIEW.replace("127.0.0.1", "shading.test")}/view`);
  const notice = page.getByTestId("view-notice");
  await expect(notice).toHaveAttribute("data-why", "insecure");
  await expect(notice).toContainText("https://");
  const ofPicture = sockets.filter((url) => !url.endsWith("/api/view/layout"));
  expect(ofPicture, "it makes nobody encode").toEqual([]);
  gate.assertClean();
});

// Playwright's own Chromium has WebCodecs and no H.264.
test("says that the browser cannot decode the picture", async ({ page }) => {
  const gate = consoleGate(page);
  const film = playFilm();
  try {
    await page.goto(`${VIEW}/view?stats`);
    await expect(page.getByTestId("view-notice")).toHaveAttribute("data-why", "codec");
    await expect(page.getByTestId("view-notice")).toContainText("nevie dekódovať formát");
    await expect(page.getByTestId("view-decoder")).toHaveText("žiadny");
    film.assertPlays();
  } finally {
    await film.stop();
  }
  gate.assertClean();
});

test("says that the service has no picture to give, and the panel is as before", async ({ page }) => {
  const gate = consoleGate(page);
  await page.goto("/view");
  await expect(page.getByTestId("view-notice")).toHaveAttribute("data-why", "not-set-up");
  // the browser itself writes the refused sockets into the console, and the page's question why (a GET
  // of the picture's address), and nothing else may be there
  expect(gate.problems.length).toBeGreaterThan(0);
  for (const problem of gate.problems) {
    expect(problem).toMatch(
      /^error: (WebSocket connection to '.*\/api\/view\/(ws|layout)' failed: .* 404$|Failed to load resource: .* 404 )/
    );
  }
  const panel = await page.context().newPage();
  const panelGate = consoleGate(panel);
  await panel.goto("/");
  await expect(panel.locator(".app")).toBeVisible();
  panelGate.assertClean();
});

// @ts-check
// The editor of the shading picture's layout on /view and the panel's key that opens the page
// (shading#82), against a stand-in for vswitcher. In Google Chrome, for the test with a picture.
const { test, expect } = require("@playwright/test");
const { consoleGate, neutraliseServiceWorker, DISABLE_WS, blockApi, waitForApp, pushState, makeFixture } = require("./next-helpers");
const { VIEW, playFilm, shownNumber, startSwitcher } = require("./view-helpers");

test.use({
  channel: "chrome",
  // a name that is not this machine's own, so a page there is not secure
  launchOptions: { args: ["--host-resolver-rules=MAP shading.test 127.0.0.1"] },
});

let switcher;
test.beforeEach(async () => {
  switcher = await startSwitcher();
});
test.afterEach(() => switcher.stop());

const field = (page, place) => page.locator(`[data-testid="view-field"][data-place="${place}"]`);
const menu = (page) => page.getByTestId("view-menu");
const choice = (page, name) => menu(page).getByRole("button", { name, exact: true });
const chosen = (page, group) => page.getByTestId(group).locator('[aria-pressed="true"]');

async function open(page, url = `${VIEW}/view`) {
  await page.goto(url);
  await expect(page.getByTestId("view-field")).toHaveCount(15);
}

/** Whether two boxes have more than a rounded pixel in common. */
function overlap(a, b) {
  const both = (start, size) => Math.min(a[start] + a[size], b[start] + b[size]) - Math.max(a[start], b[start]);
  return both("x", "width") > 1 && both("y", "height") > 1;
}

test("edits a lower field, and a second page follows", async ({ page, context }) => {
  const gate = consoleGate(page);
  const second = await context.newPage();
  const secondGate = consoleGate(second);
  await open(page);
  await open(second);

  // the settings come beside the field, over the other side
  await field(page, "2.1").click();
  await expect(menu(page)).toContainText("Pole vľavo dole");
  await expect(field(page, "2.1")).toHaveAttribute("aria-pressed", "true");
  await expect(page.getByTestId("view-source").getByRole("button")).toHaveText([
    "Cam 1", "Cam 2", "Cam 3", "Cam 4", "Cam 5", "Cam 6", "Cam 7", "PGM", "Grading",
  ]);
  await expect(chosen(page, "view-divide")).toHaveText("2 × 2");
  await expect(chosen(page, "view-source")).toHaveText("Cam 2");
  await expect(chosen(page, "view-false-color")).toHaveText("Vypnuté");
  const area = await page.getByTestId("view-fields").boundingBox();
  const box = await menu(page).boundingBox();
  expect(box.x).toBeGreaterThan(area.x + area.width / 2);

  await choice(page, "1 × 1").click();
  await expect(page.getByTestId("view-field")).toHaveCount(12);
  await expect(second.getByTestId("view-field")).toHaveCount(12);
  await expect(chosen(page, "view-divide")).toHaveText("1 × 1");
  // its row and column are gone, so the settings are those of the field that stayed
  await expect(field(page, "2.0")).toHaveAttribute("aria-pressed", "true");
  await choice(page, "Grading").click();
  await expect(chosen(page, "view-source")).toHaveText("Grading");
  await choice(page, "ARRI").click();
  await expect(chosen(page, "view-false-color")).toHaveText("ARRI");
  await expect(field(second, "2.0")).toHaveText("GRADING · Cam 3 · FC ARRI");
  await expect(second.getByTestId("view-menu")).toHaveCount(0);

  // the Stream Deck chooses another camera, and another page divides
  await switcher.command("grading", { source: "cam7" });
  await expect(field(page, "2.0")).toHaveText("GRADING · Cam 7 · FC ARRI");
  await expect(field(second, "0.0")).toHaveText("GRADING · Cam 7");
  await field(second, "3.4").click();
  await choice(second, "2 × 2").click();
  await expect(field(page, "3.3")).toHaveText("Cam 5");
  await expect(field(second, "3.3")).toHaveAttribute("aria-pressed", "true");

  const { said, connected, layout } = await switcher.look();
  expect(connected).toBe(1);
  expect(said.map((m) => m.name || m.type)).toEqual(["hello", "divide", "field", "false-color", "divide"]);
  expect(layout.areas[2]).toMatchObject({ cols: 1, rows: 1, fields: [{ source: "grading", falseColor: "arri" }] });

  // the same again asks for nothing; the field, Esc and the cross close the settings
  await choice(page, "ARRI").click();
  await field(page, "2.0").click();
  await expect(menu(page)).toHaveCount(0);
  await field(page, "3.0").click();
  await expect(menu(page)).toHaveCount(1);
  await page.keyboard.press("Escape");
  await expect(menu(page)).toHaveCount(0);
  await field(page, "3.0").click();
  await page.getByTestId("view-close").click();
  await expect(menu(page)).toHaveCount(0);
  expect((await switcher.look()).said).toHaveLength(5);

  await Promise.all([page.close(), second.close()]);
  await expect.poll(async () => (await switcher.look()).connected).toBe(0);
  gate.assertClean();
  secondGate.assertClean();
});

test("the settings still open after many clicks from field to field (shading#124)", async ({ page }) => {
  const gate = consoleGate(page);
  await open(page);
  // As fast as the page draws: from a lower field, whose settings have the sources, to an upper one,
  // whose settings have none, and closed again.
  await page.evaluate(async () => {
    const drawn = () => new Promise((done) => requestAnimationFrame(() => setTimeout(done)));
    const click = async (place) => {
      document.querySelector(`[data-testid="view-field"][data-place="${place}"]`).click();
      await drawn();
    };
    for (let round = 0; round < 150; round++) {
      for (const place of ["2.1", "0.0", "3.4", "2.0", "2.0"]) await click(place);
    }
  });
  await expect(menu(page)).toHaveCount(0);
  await field(page, "3.0").click();
  await expect(menu(page)).toContainText("Pole vpravo dole");
  gate.assertClean();
});

test("an upper field has only its false colour, also on a page without https", async ({ page }) => {
  const gate = consoleGate(page);
  await open(page, `${VIEW.replace("127.0.0.1", "shading.test")}/view`);
  await expect(page.getByTestId("view-notice")).toHaveAttribute("data-why", "insecure");
  await expect(field(page, "1.0")).toHaveText("GRADING · Cam 3 · FC RED Video");
  await field(page, "1.0").click();
  await expect(menu(page)).toContainText("Pole vpravo hore");
  await expect(menu(page)).toContainText("Obraz sa prepína na Stream Decku.");
  await expect(page.getByTestId("view-divide")).toHaveCount(0);
  await expect(page.getByTestId("view-source")).toHaveCount(0);
  expect(overlap(await menu(page).boundingBox(), await field(page, "1.0").boundingBox())).toBe(false);
  await choice(page, "Spektrum").click();
  await expect(field(page, "1.0")).toHaveText("GRADING · Cam 3 · FC Spektrum");
  await choice(page, "Vypnuté").click();
  await expect(field(page, "1.0")).toHaveText("GRADING · Cam 3");
  gate.assertClean();
});

test("a field takes an own LUT of vswitcher, and a word nobody here knows is shown as it is (shading#132)", async ({ page }) => {
  const gate = consoleGate(page);
  await open(page);
  const colors = page.getByTestId("view-false-color");
  await field(page, "0.0").click();
  // none there, as with an older vswitcher
  await expect(colors.getByRole("button")).toHaveText(["Vypnuté", "RED Video", "ARRI", "Spektrum"]);
  await switcher.command("luts", { luts: [{ id: "warm", name: "Look 709", points: 33 }, { id: "log", name: "Film", points: 65 }] });
  await expect(colors.getByRole("button")).toHaveText(["Vypnuté", "RED Video", "ARRI", "Spektrum", "Look 709", "Film"]);
  await choice(page, "Look 709").click();
  await expect(chosen(page, "view-false-color")).toHaveText("Look 709");
  await expect(field(page, "0.0")).toHaveText("GRADING · Cam 3 · LUT Look 709");
  expect((await switcher.look()).layout.areas[0].fields[0].falseColor).toBe("lut:warm");
  // a small field has no room for the name
  await field(page, "2.0").click();
  await choice(page, "Film").click();
  await expect(field(page, "2.0")).toHaveText("Cam 1 · LUT");

  // a newer vswitcher's own word: seen, and still there after a change of something else
  await switcher.command("false-color", { view: "shading", area: 2, field: 0, falseColor: "zebra" });
  await expect(colors.locator(".view-foreign")).toHaveText("zebra");
  await expect(chosen(page, "view-false-color")).toHaveCount(0);
  const said = (await switcher.look()).said.length;
  await choice(page, "Cam 4").click();
  await expect(field(page, "2.0")).toHaveText("Cam 4 · FC");
  const after = await switcher.look();
  expect(after.said.slice(said).map((m) => m.name)).toEqual(["field"]);
  expect(after.layout.areas[2].fields[0].falseColor).toBe("zebra");
  await choice(page, "Vypnuté").click();
  await expect(colors.locator(".view-foreign")).toHaveCount(0);
  await expect(field(page, "2.0")).toHaveText("Cam 4");
  gate.assertClean();
});

test("the fields lie on the picture whatever the window's shape", async ({ page }) => {
  const gate = consoleGate(page);
  const film = playFilm();
  try {
    for (const [width, height] of [[1000, 900], [1500, 500], [1280, 720], [900, 520]]) {
      await page.setViewportSize({ width, height });
      await open(page);
      await expect(page.getByTestId("view-notice")).toHaveCount(0);
      // vswitcher draws the names into the picture
      await expect(field(page, "2.1")).toHaveText("");
      const canvas = await page.getByTestId("view-canvas").evaluate((c) => [c.width, c.height]);
      const scale = Math.min(width / canvas[0], height / canvas[1]);
      const [w, h] = canvas.map((side) => side * scale);
      const [left, top] = [(width - w) / 2, (height - h) / 2];
      const at = async (place, x, y, side) => {
        const box = await field(page, place).boundingBox();
        for (const [is, want] of [[box.x, left + w * x], [box.y, top + h * y], [box.width, w * side], [box.height, h * side]]) {
          expect(Math.abs(is - want), `${place} at ${width}x${height}`).toBeLessThan(1);
        }
      };
      await at("0.0", 0, 0, 1 / 2);
      await at("2.3", 1 / 4, 3 / 4, 1 / 4);
      await at("3.5", 5 / 6, 4 / 6, 1 / 6);
      // a click into the picture itself, on camera 5 in the middle of the nine
      await page.mouse.click(left + w * 0.75, top + h * 0.75);
      await expect(chosen(page, "view-source")).toHaveText("Cam 5");
      const settings = await menu(page).boundingBox();
      expect(overlap(settings, await field(page, "3.4").boundingBox())).toBe(false);
      expect(settings.y).toBeGreaterThanOrEqual(top);
      expect(settings.y + settings.height).toBeLessThanOrEqual(top + h);
      // nothing in them has to be scrolled to
      expect(await menu(page).evaluate((m) => m.scrollHeight - m.clientHeight)).toBeLessThanOrEqual(0);
    }
    film.assertPlays();
  } finally {
    await film.stop();
  }
  gate.assertClean();
});

test("says when a change was not done and never shows it as done", async ({ page }) => {
  const gate = consoleGate(page);
  await open(page);
  await field(page, "2.0").click();
  await switcher.mode("refuses");
  await choice(page, "1 × 1").click();
  await expect(page.getByTestId("view-failure")).toHaveText("Pole vľavo dole, políčko 1: vswitcher zmenu odmietol.");
  await expect(chosen(page, "view-divide")).toHaveText("2 × 2");
  await expect(page.getByTestId("view-field")).toHaveCount(15);

  // it says nothing more: the change waits, then the layout is not known any more
  await switcher.mode("silent");
  const answered = page.waitForResponse(/\/api\/view\/command$/);
  await choice(page, "3 × 3").click();
  await expect(choice(page, "3 × 3")).toHaveAttribute("aria-busy", "true");
  await expect(chosen(page, "view-divide")).toHaveText("2 × 2");
  await expect(page.getByTestId("view-away")).toHaveText("vswitcher neodpovedá, rozloženie sa teraz nedá meniť.");
  await expect(page.getByTestId("view-field")).toHaveCount(0);
  await expect(menu(page)).toHaveCount(0);
  // its failure speaks of the layout, and there is none
  await answered;
  await expect(page.getByTestId("view-failure")).toHaveCount(0);

  // and back, with what it really has
  await switcher.mode("well");
  await expect(page.getByTestId("view-field")).toHaveCount(20);
  await expect(page.getByTestId("view-away")).toHaveCount(0);
  await expect(chosen(page, "view-divide")).toHaveText("3 × 3");
  const unconfirmed = "Pole vľavo dole, políčko 1: vswitcher zmenu nepotvrdil. Platí rozloženie, ktoré vidíš.";
  await expect(page.getByTestId("view-failure")).toHaveText(unconfirmed);

  await switcher.mode("no-results");
  await choice(page, "ARRI").click();
  await expect(chosen(page, "view-false-color")).toHaveText("ARRI");
  await expect(page.getByTestId("view-failure")).toHaveCount(0);
  // one change at a time
  await expect(choice(page, "Spektrum")).toHaveAttribute("aria-disabled", "true");
  await expect(page.getByTestId("view-failure")).toHaveText(unconfirmed);
  await expect(choice(page, "Spektrum")).toHaveAttribute("aria-disabled", "false");

  // the operator does not wait for the answer: it comes also without the settings
  await choice(page, "RED Video").click();
  await page.keyboard.press("Escape");
  await expect(menu(page)).toHaveCount(0);
  await expect(page.getByTestId("view-failure")).toHaveText(unconfirmed);
  // at another field it still says which one it was about, and goes with the next click
  await field(page, "3.0").click();
  await expect(page.getByTestId("view-failure")).toHaveCount(0);
  await choice(page, "2 × 2").click();
  await page.keyboard.press("Escape");
  await field(page, "0.0").click();
  await expect(menu(page).getByTestId("view-failure")).toContainText("Pole vpravo dole, políčko 1: ");
  gate.assertClean();
});

test("finds a service again whose machine went dark", async ({ page }) => {
  const gate = consoleGate(page);
  let sockets = 0;
  let dark = false;
  await page.routeWebSocket(/\/api\/view\/layout$/, (ws) => {
    sockets += 1;
    const service = ws.connectToServer();
    service.onMessage((message) => dark || ws.send(message));
  });
  await open(page);
  dark = true;
  await expect(page.getByTestId("view-away")).toHaveText("Bez spojenia so službou, rozloženie sa teraz nedá meniť.");
  await expect(page.getByTestId("view-field")).toHaveCount(0);
  dark = false;
  await expect(page.getByTestId("view-field")).toHaveCount(15);
  expect(sockets).toBeGreaterThan(1);
  gate.assertClean();
});

test("the panel's key opens the page in a window of its own, once", async ({ page }) => {
  const gate = consoleGate(page);
  await page.goto(`${VIEW}/`);
  const key = page.locator('[data-role="view-open"]');
  const [popup] = await Promise.all([page.waitForEvent("popup"), key.click()]);
  await expect(popup).toHaveURL(`${VIEW}/view`);
  await expect(popup.getByTestId("view-field")).toHaveCount(15);
  // again: the same window as it is, not a new or a reloaded one
  await popup.evaluate(() => (window.here = true));
  await key.click();
  await page.waitForTimeout(500);
  expect(page.context().pages()).toHaveLength(2);
  expect(await popup.evaluate(() => window.here)).toBe(true);
  await popup.close();
  await Promise.all([page.waitForEvent("popup"), key.click()]);
  gate.assertClean();
});

test("the large window has its own picture and one source, beside the multiview (shading#150)", async ({ page }) => {
  const gate = consoleGate(page);
  const film = playFilm(process.env.VIEW_BIG_SOCKET);
  try {
    await page.goto(`${VIEW}/`);
    const small = page.locator('[data-role="view-open"]');
    const key = page.locator('[data-role="view-big-open"]');
    const [multiview] = await Promise.all([page.waitForEvent("popup"), small.click()]);
    const [big] = await Promise.all([page.waitForEvent("popup"), key.click()]);
    const bigGate = consoleGate(big);
    await expect(big).toHaveURL(`${VIEW}/view-big`);
    await expect(big).toHaveTitle("Shading — veľký obraz");
    await expect(multiview.getByTestId("view-field")).toHaveCount(15);
    await expect.poll(() => shownNumber(big)).toBeGreaterThan(0);
    await expect(big.getByTestId("view-notice")).toHaveCount(0);
    // only this window's picture is there
    await expect(multiview.getByTestId("view-notice")).toHaveCount(1);

    await expect(big.getByTestId("view-field")).toHaveCount(1);
    await field(big, "0.0").click();
    await expect(menu(big)).toContainText("Veľký obraz");
    await expect(big.getByTestId("view-divide")).toHaveCount(0);
    await expect(big.getByTestId("view-source").getByRole("button")).toHaveText([
      "Cam 1", "Cam 2", "Cam 3", "Cam 4", "Cam 5", "Cam 6", "Cam 7", "PGM", "PVW", "Grading",
    ]);
    await expect(chosen(big, "view-source")).toHaveText("Grading");
    const before = (await switcher.look()).layout;
    await choice(big, "Cam 4").click();
    await expect(chosen(big, "view-source")).toHaveText("Cam 4");
    await choice(big, "ARRI").click();
    await expect(chosen(big, "view-false-color")).toHaveText("ARRI");
    const after = await switcher.look();
    expect(after.big.areas[0].fields).toEqual([{ source: "cam4", falseColor: "arri" }]);
    expect(after.layout).toEqual(before);

    // again: the same window as it is, and the other one stays
    await key.click();
    await page.waitForTimeout(500);
    expect(page.context().pages()).toHaveLength(3);
    // a vswitcher before 1.13.0
    await switcher.command("views", { views: { shading: before } });
    await expect(big.getByTestId("view-away")).toHaveText("Tento vswitcher tu nemá obraz pre shading, treba jeho novšiu verziu.");
    await expect(multiview.getByTestId("view-field")).toHaveCount(15);
    film.assertPlays();
    bigGate.assertClean();
  } finally {
    await film.stop();
  }
  gate.assertClean();
});

test("the panel's key leads to the [tls] name, and is absent without vswitcher", async ({ page }) => {
  const gate = consoleGate(page);
  await neutraliseServiceWorker(page);
  await page.addInitScript(DISABLE_WS);
  await page.addInitScript(() => {
    window.opened = [];
    window.open = (...args) => (window.opened.push(args), null);
  });
  await blockApi(page);
  await page.goto("/");
  await waitForApp(page);
  await pushState(page, makeFixture());
  await expect(page.locator('[data-role="camera-block"]')).toHaveCount(1);
  const key = page.locator('[data-role="view-open"]');
  await expect(key).toBeHidden();
  await pushState(page, { ...makeFixture(), view: { secureUrl: "https://shading.example.org/view" } });
  await key.click();
  const opened = await page.evaluate(() => window.opened);
  expect(opened).toEqual([["https://shading.example.org/view", "shading-view", expect.stringContaining("popup")]]);
  gate.assertClean();
});

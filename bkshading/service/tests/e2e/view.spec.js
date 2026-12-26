// @ts-check
// The page /view (shading#82) with a real H.264 stream through the real service. In Google Chrome:
// Playwright's own Chromium has no H.264 decoder.
const net = require("net");
const { test, expect } = require("@playwright/test");
const { consoleGate } = require("./next-helpers");
const { VIEW, playFilm, shownNumber } = require("./view-helpers");

test.use({ channel: "chrome" });

let film;
test.beforeEach(() => {
  film = playFilm();
});
test.afterEach(() => film.stop());

/**
 * The picture moves from its first one on: the canvas shows several of the film's numbers well
 * before the next key picture, which comes after three seconds.
 */
async function expectMoving(page) {
  await expect(page.getByTestId("view-notice")).toHaveCount(0);
  const seen = new Set();
  await expect
    .poll(async () => seen.add(await shownNumber(page)).size, { intervals: [70], timeout: 2000 })
    .toBeGreaterThan(5);
  const numbers = [...seen].filter((n) => n > 0);
  // the film's ninety pictures follow each other, so a wrongly read number would stand out
  expect(Math.max(...numbers) - Math.min(...numbers)).toBeLessThan(90);
}

test("shows the moving picture and its numbers", async ({ page }) => {
  const gate = consoleGate(page);
  await page.goto(`${VIEW}/view`);
  await expect(page).toHaveTitle("Shading — obraz zo strižne");
  await expectMoving(page);

  // from edge to edge
  const box = await page.getByTestId("view-canvas").boundingBox();
  expect(box).toEqual({ x: 0, y: 0, ...page.viewportSize() });

  await expect(page.getByTestId("view-stats")).toHaveCount(0);
  await page.getByTestId("view-info").click();
  await expect(page.getByTestId("view-stream")).toHaveText("1280×720 · avc1.640029");
  await expect(page.getByTestId("view-decoder")).toHaveText(/^(grafická karta|procesor \(softvér\))$/);
  await expect(page.getByTestId("view-lost")).toHaveText(/^\d+$/);
  const delay = async () => parseFloat(await page.getByTestId("view-delay").innerText());
  await expect.poll(delay).toBeGreaterThan(0);
  expect(await delay()).toBeLessThan(2000);
  const { version } = await (await page.request.get(`${VIEW}/api/version`)).json();
  await expect(page.getByTestId("view-version")).toHaveText(`v${version}`);
  await page.keyboard.press("i");
  await expect(page.getByTestId("view-stats")).toHaveCount(0);

  film.assertPlays();
  gate.assertClean();
});

test("goes on by itself when the program or the service was away", async ({ page }) => {
  const gate = consoleGate(page);
  const sockets = [];
  // how many messages of the service do not get through
  let lose = 0;
  let answers = 0;
  await page.routeWebSocket(/\/api\/view\/ws$/, (ws) => {
    const service = ws.connectToServer();
    ws.onMessage((message) => {
      // the page answers each picture, by which the service measures the line (shading#118)
      if (message[0] === "S".charCodeAt(0)) answers += 1;
      service.send(message);
    });
    service.onMessage((message) => (lose > 0 ? lose-- : ws.send(message)));
    // the third is the one after the silence, and it gets everything
    if (sockets.push(ws) === 3) lose = 0;
  });
  await page.goto(`${VIEW}/view?stats`);
  await expectMoving(page);
  expect(answers).toBeGreaterThan(5);

  await film.stop();
  await expect(page.getByTestId("view-notice")).toHaveAttribute("data-why", "no-program");
  await expect(page.getByTestId("view-notice")).toContainText("nebeží program");
  // the whole reason, for whoever looks after it
  await expect(page.getByTestId("view-notice")).toHaveAttribute(
    "title",
    new RegExp(`^${process.env.VIEW_SOCKET}: .*\\(os error \\d+\\)$`)
  );
  film = playFilm();
  await expectMoving(page);

  await sockets[0].close();
  await expect.poll(() => sockets.length).toBe(2);
  await expectMoving(page);

  const lost = async () => Number(await page.getByTestId("view-lost").innerText());
  const before = await lost();
  // Few enough that the service does not take it for a narrow line: after 150 ms without an answer
  // it would wait for these, and no real connection loses a message and lives (shading#118).
  lose = 3;
  await expect.poll(lost).toBeGreaterThanOrEqual(before + 2);
  await expectMoving(page);

  // a service whose machine went dark closes nothing
  lose = Infinity;
  await expect(page.getByTestId("view-notice")).toHaveAttribute("data-why", "stalled");
  await expect.poll(() => sockets.length, { timeout: 15000 }).toBe(3);
  await expectMoving(page);

  film.assertPlays();
  gate.assertClean();
});

test("goes over to the software decoder when the hardware one fails", async ({ page }) => {
  const gate = consoleGate(page);
  // a browser that promises a hardware decoder, which then breaks at every picture
  await page.addInitScript(() => {
    const Real = window.VideoDecoder;
    window.brokenDecoders = 0;
    window.VideoDecoder = class extends Real {
      static async isConfigSupported(config) {
        return { supported: true, config };
      }
      configure(config) {
        if (config.hardwareAcceleration !== "prefer-hardware") return super.configure(config);
        window.brokenDecoders += 1;
        return super.configure({ codec: "vp8" });
      }
    };
  });
  await page.goto(`${VIEW}/view?stats`);
  await expect(page.getByTestId("view-decoder")).toHaveText("procesor (softvér)");
  await expectMoving(page);
  expect(await page.evaluate(() => window.brokenDecoders)).toBe(2);
  film.assertPlays();
  gate.assertClean();
});

test("starts a decoder anew that gives nothing back", async ({ page }) => {
  const gate = consoleGate(page);
  // the first decoder takes the pictures and gives none back
  await page.addInitScript(() => {
    const Real = window.VideoDecoder;
    window.decoders = 0;
    window.VideoDecoder = class extends Real {
      constructor(init) {
        super(init);
        this.stuck = ++window.decoders === 1;
      }
      decode(chunk) {
        if (!this.stuck) super.decode(chunk);
      }
    };
  });
  await page.goto(`${VIEW}/view?stats`);
  await expect.poll(() => page.evaluate(() => window.decoders)).toBeGreaterThan(1);
  await expectMoving(page);
  const lost = async () => Number(await page.getByTestId("view-lost").innerText());
  await expect.poll(lost).toBeGreaterThan(8);
  film.assertPlays();
  gate.assertClean();
});

// the strih of 23.12.2026 replaced its decoder twice a second and showed three pictures a second
for (const [what, start, each] of [["starts slowly", 700, 0], ["is too slow", 300, 100]]) {
  test(`stays with a decoder that ${what}`, async ({ page }) => {
    const gate = consoleGate(page);
    await page.addInitScript(([start, each]) => {
      const Real = window.VideoDecoder;
      window.decoders = 0;
      window.VideoDecoder = class extends Real {
        constructor(init) {
          super(init);
          window.decoders += 1;
          this.queue = new Promise((ready) => setTimeout(ready, start));
        }
        decode(chunk) {
          this.queue = this.queue.then(async () => {
            if (each) await new Promise((done) => setTimeout(done, each));
            if (this.state === "configured") super.decode(chunk);
          });
        }
        flush() {
          return (this.queue = this.queue.then(() => super.flush()));
        }
      };
    }, [start, each]);
    await page.goto(`${VIEW}/view?stats`);
    await expectMoving(page);
    // it goes on so, and does not fall behind more and more
    await page.waitForTimeout(4000);
    await expectMoving(page);
    const delay = parseFloat(await page.getByTestId("view-delay").innerText());
    expect(delay).toBeLessThan(2000);
    expect(await page.evaluate(() => window.decoders)).toBe(1);
    film.assertPlays();
    gate.assertClean();
  });
}

test("gives up a connection that is never answered", async ({ page }) => {
  const gate = consoleGate(page);
  const held = [];
  const mute = net.createServer((socket) => held.push(socket.on("error", () => {})));
  await new Promise((resolve) => mute.listen(0, "127.0.0.1", () => resolve(null)));
  try {
    const { port } = /** @type {net.AddressInfo} */ (mute.address());
    await page.addInitScript((port) => {
      const Real = window.WebSocket;
      let first = true;
      window.WebSocket = class extends Real {
        constructor(url) {
          const isHeld = first && String(url).endsWith("/api/view/ws");
          super(isHeld ? `ws://127.0.0.1:${port}/` : url);
          if (isHeld) first = false;
        }
      };
    }, port);
    await page.goto(`${VIEW}/view`);
    await expect.poll(() => held.length).toBe(1);
    await expect(page.getByTestId("view-notice")).toHaveCount(0, { timeout: 15000 });
    await expectMoving(page);
  } finally {
    held.forEach((socket) => socket.destroy());
    mute.close();
  }
  film.assertPlays();
  // the browser's own lines about the connection that was given up and about the page's question why
  // (a GET of the same address, which is no WebSocket: 400), and nothing else
  expect(gate.problems).toEqual([
    expect.stringContaining("closed before the connection is established"),
    expect.stringMatching(/^error: Failed to load resource: .* 400 /),
  ]);
});

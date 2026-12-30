// @ts-check
// Shared helpers of the page /view (shading#82).
const { spawn } = require("child_process");
const path = require("path");
const { expect } = require("@playwright/test");

/** The service with `[vswitcher]` (playwright.config.js). */
const VIEW = "http://127.0.0.1:8783";
/**
 * Three seconds of the moving test picture, encoded by a real card at 1280x720 (H.264 High). Only
 * the first is a key picture, as from the card. Recorded with `bkshading/picture/examples/film.rs`, which also plays it.
 */
const FILM = path.join(__dirname, "fixtures", "test-picture.film");

/** Starts the stand-in for `bkshading-picture`: the film round and round on one of the program's sockets. */
function playFilm(socket = process.env.VIEW_SOCKET) {
  const bin = process.env.BKSHADING_FILM_BIN;
  if (!bin) {
    throw new Error("BKSHADING_FILM_BIN must point to the built example `film` of bkshading-picture");
  }
  const film = spawn(bin, ["replay", FILM, String(socket)], { stdio: "inherit" });
  let ended = null;
  const exit = new Promise((resolve) => {
    film.on("error", (e) => resolve((ended = e.message)));
    film.on("exit", (code) => resolve((ended = `exit code ${code}`)));
  });
  return {
    assertPlays() {
      expect(ended, "the film plays").toBeNull();
    },
    async stop() {
      film.kill("SIGKILL");
      await exit;
    },
  };
}

/** Starts vswitcher's stand-in (bkshading/service/tests/it/fake_vswitcher.rs) with a fresh layout. */
async function startSwitcher() {
  const bin = process.env.BKSHADING_FAKE_VSWITCHER_BIN;
  if (!bin) {
    throw new Error("BKSHADING_FAKE_VSWITCHER_BIN must point to the built example `fake_vswitcher` of bkshading");
  }
  const address = String(process.env.VSWITCHER_ADDRESS);
  const program = spawn(bin, [address], { stdio: "inherit" });
  const exit = new Promise((resolve) => program.on("close", resolve));
  const post = async (path, body) => {
    const answer = await fetch(`http://${address}/test/${path}`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify(body),
    });
    expect(answer.status).toBe(200);
  };
  const look = async () => (await fetch(`http://${address}/test/said`)).json();
  await expect.poll(() => look().then(() => true, () => false)).toBe(true);
  return {
    /** What it was told, how many are connected, and its layouts. */
    look,
    /** A command of another client, such as the Stream Deck. */
    command: (name, args) => post("command", { name, args }),
    mode: (mode) => post("mode", mode),
    /** Why there is no sound of the program, as vswitcher says it; null = a tone. */
    noSound: (why) => post("no-sound", why),
    async stop() {
      program.kill("SIGKILL");
      await exit;
    },
  };
}

/** The number in the picture on the canvas: 32 squares, white for 1 (bkshading/picture/src/pattern.rs). */
function shownNumber(page) {
  return page.getByTestId("view-canvas").evaluate((canvas) => {
    if (canvas.width !== 1280) return 0;
    // read from a copy: Chrome warns when the page's own canvas is read often
    const copy = new OffscreenCanvas(32 * 24, 1).getContext("2d", { willReadFrequently: true });
    copy.drawImage(canvas, -48, -196);
    const row = copy.getImageData(0, 0, 32 * 24, 1).data;
    let number = 0;
    for (let bit = 0; bit < 32; bit++) number = number * 2 + (row[(bit * 24 + 12) * 4] > 127 ? 1 : 0);
    return number;
  });
}

module.exports = { VIEW, playFilm, startSwitcher, shownNumber };

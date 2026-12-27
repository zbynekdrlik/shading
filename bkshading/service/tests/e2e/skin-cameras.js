// @ts-check
// Plays the cameras of the instance on :8777 (skin.spec.js, grade.spec.js, chart.spec.js): the build without `ndi`
// shows picture files, and these write each file as the camera would show the portrait with the
// white balance its stub relay has now.
const fs = require("fs");
const path = require("path");

const SVC = "http://127.0.0.1:8777";
const STUBS = { cam1: "http://127.0.0.1:8776", cam2: "http://127.0.0.1:8789" };
const PORTRAIT = fs.readFileSync(path.join(__dirname, "..", "fixtures", "skin", "bluford.ppm"));
/** `P6`, a size of three digits each way, 255: 15 bytes for every picture here. */
const HEADER = "P6\n320 180\n255\n".length;

const role = (page, r) => page.locator(`[data-role="${r}"]`);
const block = (page, id) => page.locator(`[data-role="camera-block"][data-id="${id}"]`);
const button = (page, id) => block(page, id).locator('[data-role="skin-open"]');
const relay = async (request, id) => (await (await request.get(`${STUBS[id]}/api/state`)).json()).params;
const writes = async (request, id) => (await request.get(`${STUBS[id]}/__recorded`)).json();

/** Shows the picture on camera `id`, every pixel times `gain`. */
function show(id, gain, picture) {
  const out = Buffer.from(picture);
  for (let i = HEADER; i < out.length; i++) out[i] = Math.min(255, Math.round(out[i] * gain[(i - HEADER) % 3]));
  const file = path.join(__dirname, `.skin-${id}.ppm`);
  fs.writeFileSync(`${file}.tmp`, out);
  fs.renameSync(`${file}.tmp`, file);
}

/** What a white balance does to the picture, by cam5's measured response; right at 4500 K, 0. */
function gains({ kelvin, tint }) {
  const mired = 1e6 / kelvin - 1e6 / 4500;
  return [Math.exp(-0.00141 * mired + 0.002 * tint), 1, Math.exp(0.00249 * mired + 0.003 * tint)];
}

let cameras = null;
/**
 * The cameras: each picture (the portrait, or `pictures[id]`) follows its relay's white balance,
 * times the light on it. With `light.wheel` the luma of the gamma wheel makes it brighter as well.
 */
function play(request, light = {}, pictures = {}) {
  const tick = async () => {
    for (const id of Object.keys(STUBS)) {
      const { params, color } = await (await request.get(`${STUBS[id]}/api/state`)).json();
      const g = gains(params);
      // 0.9 of luma per 1.0 of the wheel (cam5), on a face of about 0.5.
      const wheel = light.wheel && color ? 1 + (0.9 / 0.5) * color.gamma.luma : 1;
      const l = (light[id] || [1, 1, 1]).map((v) => v * wheel);
      show(id, g.map((v, i) => v * l[i]), pictures[id] || PORTRAIT);
    }
  };
  const run = { on: true };
  run.done = (async () => {
    while (run.on) {
      await tick();
      await new Promise((r) => setTimeout(r, 150));
    }
  })();
  cameras = run;
  return light;
}

const setBalance = (request, id, kelvin, tint) =>
  relay(request, id).then((params) =>
    request.post(`${STUBS[id]}/__state`, { data: { params: { ...params, kelvin, tint } } }),
  );

/** Ends [`play`]. */
async function stopPlaying() {
  if (cameras) {
    cameras.on = false;
    await cameras.done;
    cameras = null;
  }
}

module.exports = { SVC, STUBS, role, block, button, relay, writes, play, setBalance, stopPlaying };

// @ts-check
// Playwright config for the bkshading operator-panel E2E (issue 1304; the Leptos panel at / since
// shading#16's switch). The webServers, all managed + torn down by Playwright: the stdlib stub relay,
// the built bkshading service (pointed at the stub via e2e-config.toml), a service with one preview
// camera whose NDI feed is absent (e2e-preview-config.toml, issue 808), one with three cameras for
// ARRANGE and the card layouts (e2e-arrange-config.toml), and one with a self-registering handheld.
// Chromium only, one worker — keep the CI budget small. Every instance gets a fresh --layout-file in
// the temp dir, so a run never writes a layout next to the committed configs and always starts in
// number order.
const fs = require("fs");
const os = require("os");
const path = require("path");
const { defineConfig, devices } = require("@playwright/test");

const STUB_PORT = 8781;
const SVC_PORT = 8780;
// issue 808: a second service instance with ONE preview camera whose NDI feed is absent
// (e2e-preview-config.toml); panel.spec.js addresses it by absolute URL.
const PREVIEW_SVC_PORT = 8782;
// shading#16: three cameras on the stub, for ARRANGE (arrange.spec.js) and the card layouts.
const ARRANGE_SVC_PORT = 8784;
// issue 808 (owner 28.10.2026): a self-registration instance whose one camera is a handheld
// (`register:<id>`, e2e-register-next-config.toml); panel-next.spec.js announces the stub to it.
const REGISTER_NEXT_SVC_PORT = 8785;
// shading#27: a service on its OWN write-applying stub relay (e2e-fresh-config.toml), so a test can
// hold that service's pump poll in flight while a write lands (fresh-view.spec.js).
const FRESH_STUB_PORT = 8786;
const FRESH_SVC_PORT = 8787;
// shading#45: a service on its OWN Bluetooth stub relay (e2e-ble-config.toml), for the Orange's
// USB-C / Bluetooth switch and the web pairing (bluetooth.spec.js).
const BLE_STUB_PORT = 8778;
const BLE_SVC_PORT = 8779;
// shading#69: a service with three cameras, each on its OWN write-applying stub relay, for the
// presets (presets.spec.js); the first stub also serves the tally.
const PRESET_STUB_PORTS = [8772, 8773, 8774];
const PRESET_SVC_PORT = 8775;
// shading#85: the skin helper on the binary built without `ndi`, whose cameras show picture files.
const SKIN_STUB_PORTS = [8776, 8789];
const SKIN_SVC_PORT = 8777;
// shading#82: a service with `[vswitcher]`, whose picture the view specs give it themselves
// (view-helpers.js): each starts and stops the program's stand-in on this socket.
const VIEW_SVC_PORT = 8783;
// Its vswitcher (examples/fake_vswitcher.rs), which view-editor.spec.js starts and stops.
const VSWITCHER_PORT = 8771;
const LAYOUT_DIR = fs.mkdtempSync(path.join(os.tmpdir(), "bkshading-e2e-layout-"));
const layout = (name) => path.join(LAYOUT_DIR, `${name}.json`);
// shading#43: each instance its own usage log (the default would be ONE file beside every layout).
const usage = (name) => path.join(LAYOUT_DIR, `${name}-usage.jsonl`);
const BIN = process.env.BKSHADING_BIN;
if (!BIN) {
  throw new Error("BKSHADING_BIN must point to the built bkshading service binary");
}
const PICTURE_BIN = process.env.BKSHADING_PICTURE_BIN;
if (!PICTURE_BIN) {
  throw new Error("BKSHADING_PICTURE_BIN must point to a bkshading built with --no-default-features");
}
const stub = path.resolve(__dirname, "..", "stub_relay.py");
const config = path.resolve(__dirname, "e2e-config.toml");
const previewConfig = path.resolve(__dirname, "e2e-preview-config.toml");
const arrangeConfig = path.resolve(__dirname, "e2e-arrange-config.toml");
const registerNextConfig = path.resolve(__dirname, "e2e-register-next-config.toml");
const freshConfig = path.resolve(__dirname, "e2e-fresh-config.toml");
const bleConfig = path.resolve(__dirname, "e2e-ble-config.toml");
const presetsConfig = path.resolve(__dirname, "e2e-presets-config.toml");
const skinConfig = path.resolve(__dirname, "e2e-skin-config.toml");

// The workers inherit it; they load this file again and would make a directory of their own.
process.env.VIEW_SOCKET ||= path.join(LAYOUT_DIR, "picture.sock");
process.env.VIEW_BIG_SOCKET ||= path.join(LAYOUT_DIR, "big.sock");
process.env.VSWITCHER_ADDRESS = `127.0.0.1:${VSWITCHER_PORT}`;
const viewConfig = path.join(LAYOUT_DIR, "view.toml");
fs.writeFileSync(
  viewConfig,
  `bind = "127.0.0.1:${VIEW_SVC_PORT}"
[vswitcher]
address = "http://${process.env.VSWITCHER_ADDRESS}"
picture_socket = ${JSON.stringify(process.env.VIEW_SOCKET)}
big_picture_socket = ${JSON.stringify(process.env.VIEW_BIG_SOCKET)}
`
);

module.exports = defineConfig({
  testDir: ".",
  timeout: 45000,
  fullyParallel: false,
  workers: 1,
  reporter: "line",
  use: {
    baseURL: `http://127.0.0.1:${SVC_PORT}`,
    trace: "off",
  },
  projects: [{ name: "chromium", use: { ...devices["Desktop Chrome"] } }],
  webServer: [
    {
      command: `python3 ${stub} --port ${STUB_PORT}`,
      url: `http://127.0.0.1:${STUB_PORT}/__recorded`,
      reuseExistingServer: false,
      timeout: 20000,
    },
    {
      command: `${BIN} --config ${config} --layout-file ${layout("main")} --usage-file ${usage("main")}`,
      url: `http://127.0.0.1:${SVC_PORT}/api/version`,
      reuseExistingServer: false,
      timeout: 30000,
    },
    {
      command: `${BIN} --config ${previewConfig} --layout-file ${layout("preview")} --usage-file ${usage("preview")}`,
      url: `http://127.0.0.1:${PREVIEW_SVC_PORT}/api/version`,
      reuseExistingServer: false,
      timeout: 30000,
    },
    {
      command: `${BIN} --config ${arrangeConfig} --layout-file ${layout("arrange")} --usage-file ${usage("arrange")}`,
      url: `http://127.0.0.1:${ARRANGE_SVC_PORT}/api/version`,
      reuseExistingServer: false,
      timeout: 30000,
    },
    {
      command: `${BIN} --config ${registerNextConfig} --layout-file ${layout("register-next")} --usage-file ${usage("register-next")}`,
      url: `http://127.0.0.1:${REGISTER_NEXT_SVC_PORT}/api/version`,
      reuseExistingServer: false,
      timeout: 30000,
    },
    {
      command: `python3 ${stub} --port ${FRESH_STUB_PORT} --apply-writes`,
      url: `http://127.0.0.1:${FRESH_STUB_PORT}/__recorded`,
      reuseExistingServer: false,
      timeout: 20000,
    },
    {
      command: `${BIN} --config ${freshConfig} --layout-file ${layout("fresh")} --usage-file ${usage("fresh")}`,
      url: `http://127.0.0.1:${FRESH_SVC_PORT}/api/version`,
      reuseExistingServer: false,
      timeout: 30000,
    },
    {
      command: `python3 ${stub} --port ${BLE_STUB_PORT} --bluetooth`,
      url: `http://127.0.0.1:${BLE_STUB_PORT}/__recorded`,
      reuseExistingServer: false,
      timeout: 20000,
    },
    {
      command: `${BIN} --config ${bleConfig} --layout-file ${layout("ble")} --usage-file ${usage("ble")}`,
      url: `http://127.0.0.1:${BLE_SVC_PORT}/api/version`,
      reuseExistingServer: false,
      timeout: 30000,
    },
    ...PRESET_STUB_PORTS.map((port) => ({
      command: `python3 ${stub} --port ${port} --apply-writes --apply-aperture`,
      url: `http://127.0.0.1:${port}/__recorded`,
      reuseExistingServer: false,
      timeout: 20000,
    })),
    {
      command: `${BIN} --config ${presetsConfig} --layout-file ${layout("presets")} --usage-file ${usage("presets")}`,
      url: `http://127.0.0.1:${PRESET_SVC_PORT}/api/version`,
      reuseExistingServer: false,
      timeout: 30000,
    },
    ...SKIN_STUB_PORTS.map((port) => ({
      command: `python3 ${stub} --port ${port} --apply-writes`,
      url: `http://127.0.0.1:${port}/__recorded`,
      reuseExistingServer: false,
      timeout: 20000,
    })),
    {
      command: `${PICTURE_BIN} --config ${skinConfig} --layout-file ${layout("skin")} --usage-file ${usage("skin")}`,
      url: `http://127.0.0.1:${SKIN_SVC_PORT}/api/version`,
      reuseExistingServer: false,
      timeout: 30000,
    },
    {
      command: `${BIN} --config ${viewConfig} --layout-file ${layout("view")} --usage-file ${usage("view")}`,
      url: `http://127.0.0.1:${VIEW_SVC_PORT}/api/version`,
      reuseExistingServer: false,
      timeout: 30000,
    },
  ],
});

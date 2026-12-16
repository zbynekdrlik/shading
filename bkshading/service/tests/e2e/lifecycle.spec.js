// @ts-check
// shading#44: the panel records its own page lifecycle (hidden, visible, socket open/closed,
// freeze, resume, pagehide, stall) and the service lists it at GET /api/panel/lifecycle (and logs
// one journal line per event). 12.12.2026 the grading notebook's panel went silent at 17:09:35 and
// nothing could say whether it was hidden, frozen or had lost its socket.
const { test, expect } = require("@playwright/test");
const { PANEL, consoleGate, neutraliseServiceWorker } = require("./next-helpers");

test.beforeEach(async ({ page }) => {
  await neutraliseServiceWorker(page);
});

/** This page's event kinds, in the service's order. */
async function kindsOf(page, id) {
  const list = await (await page.request.get("/api/panel/lifecycle")).json();
  return list.events.filter((e) => e.panel === id).map((e) => e.kind);
}

/** Sets the page's visibility and dispatches the event the way the browser does (it bubbles). */
async function setVisibility(page, state) {
  await page.evaluate((s) => {
    Object.defineProperty(document, "visibilityState", { value: s, configurable: true });
    document.dispatchEvent(new Event("visibilitychange", { bubbles: true }));
  }, state);
}

test("hidden/visible and a socket drop reach GET /api/panel/lifecycle, console clean (shading#44)", async ({ page }) => {
  const gate = consoleGate(page);
  /** @type {import("@playwright/test").WebSocketRoute | null} */
  let socket = null;
  // The real service behind the route; the test can close the page's side (a socket drop).
  await page.routeWebSocket(/\/ws$/, (ws) => {
    ws.connectToServer();
    socket = ws;
  });
  await page.goto(PANEL);
  const id = await (
    await page.waitForFunction(() => document.documentElement.getAttribute("data-panel-id"), null, {
      timeout: 15000,
    })
  ).jsonValue();
  expect(id).toMatch(/^[0-9a-f]{12}$/);

  // The start and the socket's first open are sent at once.
  await expect
    .poll(() => kindsOf(page, id), { timeout: 15000, intervals: [250] })
    .toEqual(["start", "ws-open"]);

  // Hidden: the queue goes by sendBeacon (it outlives a page about to be frozen).
  const beacon = page.waitForRequest(
    (r) =>
      r.resourceType() === "ping" &&
      r.url().endsWith("/api/panel/lifecycle") &&
      (r.postData() || "").includes('"hidden"'),
    { timeout: 3000 },
  );
  await setVisibility(page, "hidden");
  await beacon;
  await setVisibility(page, "visible");
  await expect
    .poll(() => kindsOf(page, id), { timeout: 5000, intervals: [100] })
    .toEqual(["start", "ws-open", "hidden", "visible"]);

  // The socket drops: recorded, and the reconnect's open after it.
  expect(socket).not.toBeNull();
  await /** @type {any} */ (socket).close();
  await expect
    .poll(() => kindsOf(page, id), { timeout: 10000, intervals: [100] })
    .toEqual(["start", "ws-open", "hidden", "visible", "ws-closed", "ws-open"]);

  // Chrome freezes the page (Page Lifecycle) and resumes it: the freeze goes by sendBeacon, both
  // reach the service. Synthetic events: CDP Page.setWebLifecycleState refuses to freeze a
  // visible page (headless Chromium is always visible).
  const frozen = page.waitForRequest(
    (r) =>
      r.resourceType() === "ping" &&
      r.url().endsWith("/api/panel/lifecycle") &&
      (r.postData() || "").includes('"freeze"'),
    { timeout: 3000 },
  );
  await page.evaluate(() => document.dispatchEvent(new Event("freeze")));
  await frozen;
  await page.evaluate(() => document.dispatchEvent(new Event("resume")));
  await expect
    .poll(() => kindsOf(page, id), { timeout: 10000, intervals: [100] })
    .toEqual(["start", "ws-open", "hidden", "visible", "ws-closed", "ws-open", "freeze", "resume"]);

  // Each event carries its page age, in the page's order, placed on the service's clock.
  const events = (await (await page.request.get("/api/panel/lifecycle")).json()).events.filter(
    (e) => e.panel === id,
  );
  for (let i = 1; i < events.length; i++) {
    expect(events[i].ageMs).toBeGreaterThanOrEqual(events[i - 1].ageMs);
  }
  for (const e of events) {
    expect(e.atMs).toBeLessThanOrEqual(e.receivedMs);
    expect(e.client).toBe("127.0.0.1");
  }
  gate.assertClean();
});

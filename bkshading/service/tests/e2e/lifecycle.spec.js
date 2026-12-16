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

/** This page's events, in the service's order. */
async function eventsOf(page, id) {
  const list = await (await page.request.get("/api/panel/lifecycle")).json();
  return list.events.filter((e) => e.panel === id);
}

/** This page's event kinds, in the service's order. */
async function kindsOf(page, id) {
  return (await eventsOf(page, id)).map((e) => e.kind);
}

/** The page's id, once the panel set it. */
async function panelId(page) {
  const id = await (
    await page.waitForFunction(() => document.documentElement.getAttribute("data-panel-id"), null, {
      timeout: 15000,
    })
  ).jsonValue();
  expect(id).toMatch(/^[0-9a-f]{12}$/);
  return id;
}

/** Whether a request is this endpoint's normal POST (not a sendBeacon, not the list's GET). */
function isSend(request) {
  return (
    request.method() === "POST" &&
    request.resourceType() === "fetch" &&
    request.url().endsWith("/api/panel/lifecycle")
  );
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
  const id = await panelId(page);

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
  const beforeHide = Date.now();
  await setVisibility(page, "hidden");
  await beacon;
  const afterBeacon = Date.now();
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

  // Each event carries its page age and its own rising seq, in the page's order.
  const events = await eventsOf(page, id);
  for (let i = 1; i < events.length; i++) {
    expect(events[i].ageMs).toBeGreaterThanOrEqual(events[i - 1].ageMs);
    expect(events[i].seq).toBeGreaterThan(events[i - 1].seq);
  }
  for (const e of events) expect(e.client).toBe("127.0.0.1");
  // Placed on the service's clock: the hidden event lands between the test's own clock reads
  // around the hide (the service and the test share this machine's clock; 1 s of slack).
  const hidden = events.find((e) => e.kind === "hidden");
  expect(hidden.atMs).toBeGreaterThanOrEqual(beforeHide - 1000);
  expect(hidden.atMs).toBeLessThanOrEqual(afterBeacon + 1000);
  gate.assertClean();
});

test("a late tick is a stall, a wall-clock jump past the monotonic one a sleep, console clean (shading#44)", async ({
  page,
}) => {
  const gate = consoleGate(page);
  // Both page clocks get a test-set offset, read at every call (the panel reads them through
  // wasm-bindgen at call time). A jump of BOTH = a tick that came late (a frozen or throttled
  // page); a jump of the wall clock ONLY = a suspended machine (its monotonic clock stood still).
  // Not Playwright's page.clock: with it installed the page's time did not flow between the
  // test's own polls (probed 16.12.2026), so no tick ran at all.
  await page.addInitScript(() => {
    const shift = { mono: 0, wall: 0 };
    /** @type {any} */ (window).__clockShift = shift;
    const perfNow = Performance.prototype.now;
    Performance.prototype.now = function () {
      return perfNow.call(this) + shift.mono;
    };
    const dateNow = Date.now;
    Date.now = () => dateNow() + shift.wall;
  });
  await page.goto(PANEL);
  const id = await panelId(page);
  await expect
    .poll(() => kindsOf(page, id), { timeout: 15000, intervals: [250] })
    .toContain("ws-open");
  // The watch compares a tick with the one before: let the first ticks (every 500 ms) run, or the
  // jump lands before there is anything to compare with.
  await page.waitForFunction(() => performance.now() > 1500);

  await page.evaluate(() => {
    const shift = /** @type {any} */ (window).__clockShift;
    shift.mono += 20000;
    shift.wall += 20000;
  });
  await expect
    .poll(async () => (await eventsOf(page, id)).find((e) => e.kind === "stall"), {
      timeout: 15000,
      intervals: [250],
    })
    .toBeTruthy();
  const stall = (await eventsOf(page, id)).find((e) => e.kind === "stall");
  expect(stall.stalledMs).toBeGreaterThanOrEqual(20000);
  expect(Math.abs(stall.wallGapMs - stall.stalledMs)).toBeLessThan(2000);
  expect((await eventsOf(page, id)).some((e) => e.kind === "sleep")).toBe(false);

  await page.evaluate(() => {
    /** @type {any} */ (window).__clockShift.wall += 3_600_000;
  });
  await expect
    .poll(async () => (await eventsOf(page, id)).find((e) => e.kind === "sleep"), {
      timeout: 15000,
      intervals: [250],
    })
    .toBeTruthy();
  const sleep = (await eventsOf(page, id)).find((e) => e.kind === "sleep");
  expect(sleep.wallGapMs).toBeGreaterThanOrEqual(3_600_000);
  expect(sleep.stalledMs).toBeLessThan(5000);
  gate.assertClean();
});

test("a send that cannot reach the service keeps its events and delivers each once (shading#44)", async ({
  page,
}) => {
  const gate = consoleGate(page);
  // The outage: every normal POST fails. 'aborted' is the shape Chromium logs nothing for (a
  // 503 or 'failed' would put "Failed to load resource" in the console; probed 16.12.2026).
  let outage = true;
  let failed = 0;
  await page.route("**/api/panel/lifecycle", (route) => {
    if (outage && isSend(route.request())) {
      failed += 1;
      return route.abort("aborted");
    }
    return route.continue();
  });
  const socketOpen = page.waitForEvent("console", {
    predicate: (m) => m.text().startsWith("[lifecycle] ws-open"),
    timeout: 15000,
  });
  await page.goto(PANEL);
  const id = await panelId(page);
  await socketOpen;
  await expect.poll(() => failed, { timeout: 15000, intervals: [100] }).toBeGreaterThan(0);
  await page.evaluate(() => document.dispatchEvent(new Event("resume")));
  // The retry (every 5 s) fails too; nothing reached the service.
  await expect.poll(() => failed, { timeout: 15000, intervals: [100] }).toBeGreaterThan(1);
  expect(await kindsOf(page, id)).toEqual([]);

  outage = false;
  await expect
    .poll(() => kindsOf(page, id), { timeout: 15000, intervals: [250] })
    .toEqual(["start", "ws-open", "resume"]);
  // Delivered once: a later send adds only the new event.
  await page.evaluate(() => document.dispatchEvent(new Event("resume")));
  await expect
    .poll(() => kindsOf(page, id), { timeout: 15000, intervals: [250] })
    .toEqual(["start", "ws-open", "resume", "resume"]);
  const seqs = (await eventsOf(page, id)).map((e) => e.seq);
  expect(new Set(seqs).size).toBe(seqs.length);
  gate.assertClean();
});

test("a freeze while a send hangs beacons its events too, the service stores each once (shading#44)", async ({
  page,
}) => {
  const gate = consoleGate(page);
  // The first POST hangs (held here) while Chrome freezes the page.
  /** @type {null | (() => void)} */
  let release = null;
  let held = 0;
  /** @type {any} */
  let heldAnswer = null;
  await page.route("**/api/panel/lifecycle", async (route) => {
    if (held === 0 && isSend(route.request())) {
      held += 1;
      await new Promise((r) => {
        release = () => r(undefined);
      });
      // The service's own answer to the late POST: it must name the beaconed events duplicates.
      const response = await route.fetch();
      heldAnswer = await response.json();
      return route.fulfill({ response });
    }
    return route.continue();
  });
  await page.goto(PANEL);
  const id = await panelId(page);
  await expect.poll(() => held, { timeout: 15000, intervals: [100] }).toBe(1);
  const frozen = page.waitForRequest(
    (r) =>
      r.resourceType() === "ping" &&
      r.url().endsWith("/api/panel/lifecycle") &&
      (r.postData() || "").includes('"freeze"'),
    { timeout: 3000 },
  );
  await page.evaluate(() => document.dispatchEvent(new Event("freeze")));
  const beacon = JSON.parse((await frozen).postData() || "{}");
  // The held POST's event (the start) rides the beacon, before the freeze.
  const sent = beacon.events.map((/** @type {any} */ e) => e.kind);
  expect(sent[0]).toBe("start");
  expect(sent[sent.length - 1]).toBe("freeze");
  await expect
    .poll(() => kindsOf(page, id), { timeout: 5000, intervals: [100] })
    .toEqual(sent);

  // The held POST now reaches the service too: nothing is stored twice (the socket's open may
  // come after the freeze, so the list is compared by seq).
  /** @type {any} */ (release)();
  await page.evaluate(() => document.dispatchEvent(new Event("resume")));
  await expect
    .poll(async () => (await kindsOf(page, id)).includes("resume"), {
      timeout: 15000,
      intervals: [100],
    })
    .toBe(true);
  // The held POST reached the service after the beacon: its events were skipped as resends.
  await expect.poll(() => heldAnswer, { timeout: 15000, intervals: [100] }).not.toBeNull();
  expect(heldAnswer.duplicates, JSON.stringify(heldAnswer)).toBeGreaterThanOrEqual(1);
  const events = await eventsOf(page, id);
  const seqs = events.map((e) => e.seq);
  expect(new Set(seqs).size, `stored twice: ${JSON.stringify(seqs)}`).toBe(seqs.length);
  const beaconSeqs = beacon.events.map((/** @type {any} */ e) => e.seq);
  expect(events.filter((e) => beaconSeqs.includes(e.seq)).map((e) => e.kind)).toEqual(sent);
  gate.assertClean();
});

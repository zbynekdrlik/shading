---
paths:
  - "bkshading/picture/**"
  - "bkshading/service/src/view.rs"
  - "bkshading/service/src/view/**"
  - "bkshading/service/src/preview/wall.rs"
  - "bkshading/service/src/preview/switcher_source.rs"
  - "bkshading/service/tests/it/fake_vswitcher.rs"
  - "bkshading/proto/src/view.rs"
  - "bkshading/panel/src/view/**"
  - "bkshading/panel/src/behave/view*.rs"
  - "systemd/bkshading-picture.service"
---

# The shading picture: card, program, service, `/view` (shading#82)

**The way of the large picture is `wstack-view`'s (shading#126), in all three programs:** its feature
`card` in `picture/src/main.rs`, `serve` in `service/src/view.rs`, `page` in `panel/src/view/mod.rs`. A fault
there is mended in wstack (a ticket there), and vswitcher's own page gets it too. Ours: the previews, the layout
and its editor, the words (`behave/view.rs`), the test picture.

vswitcher's share -> `bkshading-picture` (encodes on the card) -> unix socket -> service (`view.rs`)
-> WebSocket -> page `/view` (WebCodecs, canvas). The connection is the wish to watch: the service is
connected only while a page is open, and the program touches the share only while it is connected.

**The previews (shading#109) go another way through the same program:** `vswitcher/previews` ->
`card/previews.rs` (raw, one picture for each question) -> `previews.sock` -> `view/previews.rs` ->
`preview/wall.rs`; the places of the cameras come over the connection of `view/switcher.rs`. A camera's
worker asks the wall, and takes NDI only when the wall says `Elsewhere` (`preview/switcher_source.rs`).
With `[preview] ndi = false` (shading#116) there is no NDI behind it: `NoSource`, and the panel says so.
Program and service keep the rate between them: the wall waits a little longer than a preview's period,
because a picture that comes a moment too soon is dropped by the worker and halves the rate.
The previews' picture is 3840x1080 RGBA, 16.6 MB: without `memory.rs` glibc kept them in the threads'
heaps, 330 MB after 95 s (shading#114). Read `RssAnon` of the service after a change on this path.

**A viewer whose line is too narrow (shading#118)** gets the small stream (`picture-small.sock`, a second
encoder), its rate set by the slowest of them; `serve/pace.rs` in wstack-view decides from the page's
answers, and its simulated lines are the place to try a change. A client for a measurement has to answer (`Ask::Seen`), or it
is served as an old page: whole and late.

- **The feature `card` is off in every default build.** Build it alone
  (`cargo build -p bkshading-picture --features card`), never together with the service: cargo would
  join the features.
- **A refused WebSocket of the page is followed by a GET of the same address** (that is how it learns why),
  and Chrome writes both into the console: 404 without `[vswitcher]`, 400 where the service is there.
- **Card tests are not in CI** (a runner has no card). They need an NVIDIA card with Vulkan video and
  `ffmpeg`, and fail without them:
  `cargo test -p bkshading-picture --features card --test card -- --test-threads 2`.
  A machine with only the driver's compute packages has no Vulkan: it lacks the GL packages of the
  same driver version. Unpack them anywhere and set `LD_LIBRARY_PATH` and `VK_DRIVER_FILES`, the latter
  to a copy of the ICD file (`vulkan/icd.d`, not `vulkansc`) that names `libEGL_nvidia.so.0`: the GLX one finds no driver without a screen.
- **A deploy brings both programs of the release**, the service and `/usr/local/bin/bkshading-picture`, also when
  the latter's code did not change: camera-box's check on the strih compares their versions (1.5.0 forgot it, shading#133).
- **Measure without vswitcher:** `bkshading-picture test-picture` in one terminal,
  `bkshading-picture serve --share bkshading/test --socket <file>` in another, then `/view?stats`, or
  `cargo run -p bkshading-picture --example film -- measure <file> 300`.
- **The E2E film** `bkshading/service/tests/e2e/fixtures/test-picture.film` holds the socket's own
  messages (`wstack_view::message`), with one key picture at the start as the card makes them, so a change of the message format needs a new one: `film record <socket> 90 <file>` with
  `test-picture --width 1280 --height 720` and `serve --bit-rate 1`. Only ever the test picture: the
  repo is public.
- **Playwright's Chromium decodes no H.264.** `view.spec.js` uses `channel: "chrome"`;
  `view-notice.spec.js` uses the bundled one for exactly that.
- **The sound (shading#148)** is `wstack-listen`'s: `send` in `view/listen.rs`, `play` in `panel/src/view/sound.rs`.
  `window.__listen()` in the page tells how it plays. The stand-in plays `tests/it/tone.packets`, one second of
  the simulator's tone (each packet after its length, `u16` little endian).
- **`/view-big` (shading#150) is the same code with another `ViewPlace`** (panel) and `Which` (service): view
  `shading-big`, one area over the whole picture. `Layout::is_whole` gives it a source and no division; by its
  place alone it would be an upper area, whose source is the Stream Deck's.
- **The layout goes another way:** vswitcher's WebSocket API -> `view/switcher.rs` -> `/api/view/layout`
  -> the editor. It works without a picture and without https, and shows only what vswitcher confirmed.
- **A decoder needs time before its first picture** (190 ms on the strih, software): pictures wait meanwhile,
  and a page that replaced it for that never showed anything. `Flow` in wstack-view's `rules.rs` has the rule.
- **vswitcher's simulator** runs on dev1 at port 8780 (no pictures). Whoever tries commands there puts
  the view `shading` back. The E2E wants 8780 for itself: on dev1 run it from a copy of `tests/` with
  another number. The tests use `tests/it/fake_vswitcher.rs`, also as the example `fake_vswitcher`.
- H.264 from this card says `max_num_reorder_frames = 0` in its parameter sets, which is why a decoder
  gives each picture back at once. Check it again when the encoder crate or the profile changes.

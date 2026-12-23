---
paths:
  - "bkshading/picture/**"
  - "bkshading/service/src/view.rs"
  - "bkshading/panel/src/view/**"
  - "bkshading/panel/src/behave/view.rs"
  - "systemd/bkshading-picture.service"
---

# The shading picture: card, program, service, `/view` (shading#82)

vswitcher's share -> `bkshading-picture` (encodes on the card) -> unix socket -> service (`view.rs`)
-> WebSocket -> page `/view` (WebCodecs, canvas). The connection is the wish to watch: the service is
connected only while a page is open, and the program touches the share only while it is connected.

- **The feature `card` is off in every default build.** Build it alone
  (`cargo build -p bkshading-picture --features card`), never together with the service: cargo would
  join the features.
- **Card tests are not in CI** (a runner has no card). They need an NVIDIA card with Vulkan video and
  `ffmpeg`, and fail without them:
  `cargo test -p bkshading-picture --features card --test card -- --test-threads 2`.
  A machine with only the driver's compute packages has no Vulkan: it lacks the GL packages of the
  same driver version. Unpack them anywhere and set `VK_DRIVER_FILES` and `LD_LIBRARY_PATH`.
- **Measure without vswitcher:** `bkshading-picture test-picture` in one terminal,
  `bkshading-picture serve --share bkshading/test --socket <file>` in another, then `/view?stats`, or
  `cargo run -p bkshading-picture --example film -- measure <file> 300`.
- **The E2E film** `bkshading/service/tests/e2e/fixtures/test-picture.film` holds the socket's own
  messages, with one key picture at the start as the card makes them, so a change of the message format needs a new one: `film record <socket> 90 <file>` with
  `test-picture --width 1280 --height 720` and `serve --bit-rate 1`. Only ever the test picture: the
  repo is public.
- **Playwright's Chromium decodes no H.264.** `view.spec.js` uses `channel: "chrome"`;
  `view-notice.spec.js` uses the bundled one for exactly that.
- H.264 from this card says `max_num_reorder_frames = 0` in its parameter sets, which is why a decoder
  gives each picture back at once. Check it again when the encoder crate or the profile changes.

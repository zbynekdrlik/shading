//! The panel's behaviour as pure, natively tested rules (fohmixer-ui's `behave`): the components
//! only render them and wire them to the browser.
//!
//! - `steppers` + `holds`: the six steppers, their ends and the optimistic hold of a tap;
//! - `slider`: the slider a tap on a value opens, and what its release writes (shading#24);
//! - `look`: the per-device card layout and colour mode (shading#24);
//! - `bluetooth`: the Orange's USB-C / Bluetooth switch and the web pairing (shading#45), in Slovak;
//! - `block`: a block's online, registration and fps-vs-grab lines;
//! - `alerts`: the shutter alert (shading#47) and the last outside change (shading#46), in Slovak;
//! - `color`: the colour wheels and their paced writes (shading#83);
//! - `control_info`: why a camera cannot be controlled (shading#14), in Slovak;
//! - `refusal`: why a write was not applied (shading#17), in Slovak;
//! - `preview`: when a block fetches its NDI frame and what it shows meanwhile;
//! - `arrange_drag` + `arrange_edit`: ARRANGE (shading#16);
//! - `tls`: the service's HTTPS line in the top bar (shading#41);
//! - `usage`: which events are a use of a control, and the queue posted to the service (shading#43);
//! - `lifecycle`: the page's transitions queued for the service, and the stall check (shading#44);
//! - `skin`: the skin helper's sentences and its drawn scope, in Slovak (shading#85);
//! - `venue`: the scene of the event and whether it is live, in Slovak (shading#136);
//! - `grade`: what the automatic grader does and why it waits, in Slovak (shading#90);
//! - `chart`: matching the cameras with the colour chart, step by step in Slovak (shading#86);
//! - `presence`: the panel's name and its beat (shading#68);
//! - `presets`: the preset dialog's targets and the recall's result lines, in Slovak (shading#69);
//! - `settings`: the settings sheet's choices and sentences, in Slovak (shading#98);
//! - `view`: the page `/view` with the switcher's picture: what is decoded, its delay, and why there
//!   is none, in Slovak (shading#82);
//! - `view_layout`: the editor of that picture's layout: the fields, their names and the sentences,
//!   in Slovak (shading#82);
//! - `view_link`: where the panel's button opens that page (shading#82).

pub mod alerts;
pub mod arrange_drag;
pub mod arrange_edit;
pub mod block;
pub mod bluetooth;
pub mod chart;
pub mod color;
pub mod control_info;
pub mod grade;
pub mod holds;
pub mod lifecycle;
pub mod look;
pub mod presence;
pub mod presets;
pub mod preview;
pub mod refusal;
pub mod settings;
pub mod skin;
pub mod slider;
pub mod steppers;
pub mod tls;
pub mod usage;
pub mod venue;
pub mod view;
pub mod view_layout;
pub mod view_link;
